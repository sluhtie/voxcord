//! Protocol-driven state mirror for Discord Phoenix (`voxcord-state`).
//!
//! Because Phoenix has no inspectable JS Flux stores, `voxcord-state` mirrors
//! Discord entities (messages, users, channels, guilds, voice states, and
//! sanitized `current_user` metadata) from Gateway events and REST responses
//! into bounded in-memory LRU caches with optional SQLite persistence.
//!
//! All Discord Snowflakes are stored internally as `u64` and serialized strictly
//! as decimal strings when exposed across JSON/JavaScript boundaries so 64-bit
//! IDs never lose precision in IEEE-754 doubles.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::Path;
use std::sync::{Arc, Mutex};

use lru::LruCache;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Errors returned by [`StateMirror`].
#[derive(Debug, Error)]
pub enum StateError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Configuration bounds for [`StateMirror`].
#[derive(Debug, Clone)]
pub struct StateConfig {
    /// Maximum number of messages kept in the in-memory LRU cache.
    pub max_messages: usize,
    /// Maximum number of users kept in the in-memory LRU cache.
    pub max_users: usize,
}

impl Default for StateConfig {
    fn default() -> Self {
        Self {
            max_messages: 20_000,
            max_users: 10_000,
        }
    }
}

/// Sanitized representation of a Discord user.
/// Sensitive fields (`email`, `phone`, `token`, `mfa_enabled`) are never stored.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CachedUser {
    pub id: String,
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_name: Option<String>,
    #[serde(default)]
    pub bot: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
}

/// Cached Discord message preserving original JSON payload for plugin inspection.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedMessage {
    pub id: String,
    pub channel_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<String>,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<CachedUser>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edited_timestamp: Option<String>,
    /// Raw sanitized message JSON for faithful reconstruction (e.g., `MessageLogger`).
    pub raw: Value,
}

/// Minimal cached Discord channel descriptor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedChannel {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guild_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: u64,
}

/// Minimal cached Discord guild descriptor.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedGuild {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// Cached voice state entry keyed by `(guild_id, user_id)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedVoiceState {
    pub guild_id: String,
    pub user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<String>,
    #[serde(default)]
    pub self_mute: bool,
    #[serde(default)]
    pub self_deaf: bool,
}

/// Snapshot statistics useful for diagnostics and UI dashboards.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StateStats {
    pub messages: usize,
    pub users: usize,
    pub channels: usize,
    pub guilds: usize,
    pub voice_states: usize,
    pub has_current_user: bool,
}

struct InnerState {
    messages: LruCache<(u64, u64), CachedMessage>,
    users: LruCache<u64, CachedUser>,
    channels: HashMap<u64, CachedChannel>,
    guilds: HashMap<u64, CachedGuild>,
    voice_states: HashMap<(u64, u64), CachedVoiceState>,
    current_user: Option<CachedUser>,
    sqlite: Option<Connection>,
}

/// Thread-safe, shareable protocol state mirror.
#[derive(Clone)]
pub struct StateMirror {
    inner: Arc<Mutex<InnerState>>,
}

impl Default for StateMirror {
    fn default() -> Self {
        Self::new(StateConfig::default())
    }
}

impl StateMirror {
    /// Creates an in-memory-only [`StateMirror`].
    pub fn new(config: StateConfig) -> Self {
        let msg_cap = NonZeroUsize::new(config.max_messages.max(1)).expect("non-zero");
        let user_cap = NonZeroUsize::new(config.max_users.max(1)).expect("non-zero");
        Self {
            inner: Arc::new(Mutex::new(InnerState {
                messages: LruCache::new(msg_cap),
                users: LruCache::new(user_cap),
                channels: HashMap::new(),
                guilds: HashMap::new(),
                voice_states: HashMap::new(),
                current_user: None,
                sqlite: None,
            })),
        }
    }

    /// Creates a [`StateMirror`] backed by an optional SQLite database for message history.
    pub fn with_sqlite(config: StateConfig, db_path: impl AsRef<Path>) -> Result<Self, StateError> {
        let conn = Connection::open(db_path)?;
        init_sqlite_schema(&conn)?;
        let mirror = Self::new(config);
        {
            let mut guard = mirror.inner.lock().expect("state lock poisoned");
            guard.sqlite = Some(conn);
        }
        Ok(mirror)
    }

    /// Ingests a Gateway dispatch event (`t`, `d`) to keep all mirrored stores up to date.
    pub fn ingest_gateway_event(&self, event_name: &str, data: &Value) {
        let mut guard = self.inner.lock().expect("state lock poisoned");
        match event_name {
            "READY" => {
                if let Some(user_val) = data.get("user") {
                    if let Some(user) = parse_sanitized_user(user_val) {
                        if let Ok(uid) = user.id.parse::<u64>() {
                            guard.users.put(uid, user.clone());
                        }
                        guard.current_user = Some(user);
                    }
                }
                if let Some(guilds) = data.get("guilds").and_then(Value::as_array) {
                    for g in guilds {
                        ingest_guild(&mut guard, g);
                    }
                }
                if let Some(priv_channels) = data.get("private_channels").and_then(Value::as_array)
                {
                    for ch in priv_channels {
                        ingest_channel(&mut guard, ch, None);
                    }
                }
                if let Some(users) = data.get("users").and_then(Value::as_array) {
                    for u in users {
                        if let Some(user) = parse_sanitized_user(u) {
                            if let Ok(uid) = user.id.parse::<u64>() {
                                guard.users.put(uid, user);
                            }
                        }
                    }
                }
            }
            "GUILD_CREATE" | "GUILD_UPDATE" => {
                ingest_guild(&mut guard, data);
            }
            "GUILD_DELETE" => {
                if let Some(gid) = parse_snowflake(data.get("id")) {
                    guard.guilds.remove(&gid);
                }
            }
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" => {
                let gid = data.get("guild_id").and_then(snowflake_str);
                ingest_channel(&mut guard, data, gid);
            }
            "CHANNEL_DELETE" => {
                if let Some(cid) = parse_snowflake(data.get("id")) {
                    guard.channels.remove(&cid);
                }
            }
            "MESSAGE_CREATE" => {
                ingest_message(&mut guard, data);
            }
            "MESSAGE_UPDATE" => {
                update_message(&mut guard, data);
            }
            "USER_UPDATE" => {
                if let Some(user) = parse_sanitized_user(data) {
                    if let Ok(uid) = user.id.parse::<u64>() {
                        guard.users.put(uid, user.clone());
                    }
                    if guard
                        .current_user
                        .as_ref()
                        .is_some_and(|cur| cur.id == user.id)
                    {
                        guard.current_user = Some(user);
                    }
                }
            }
            "VOICE_STATE_UPDATE" => {
                ingest_voice_state(&mut guard, data);
            }
            _ => {}
        }
    }

    /// Ingests a REST `GET /channels/:id/messages` JSON array response.
    pub fn ingest_rest_messages(&self, messages: &[Value]) {
        let mut guard = self.inner.lock().expect("state lock poisoned");
        for msg in messages {
            ingest_message(&mut guard, msg);
        }
    }

    /// Looks up a cached message by `(channel_id, message_id)` decimal snowflake strings.
    /// Falls back to SQLite when configured and not present in the in-memory LRU.
    pub fn get_message(&self, channel_id: &str, message_id: &str) -> Option<CachedMessage> {
        let cid = channel_id.parse::<u64>().ok()?;
        let mid = message_id.parse::<u64>().ok()?;
        let mut guard = self.inner.lock().expect("state lock poisoned");
        if let Some(msg) = guard.messages.get(&(cid, mid)).cloned() {
            return Some(msg);
        }
        if let Some(conn) = guard.sqlite.as_ref() {
            let raw_str: Option<String> = conn
                .query_row(
                    "SELECT raw_json FROM messages WHERE channel_id = ?1 AND message_id = ?2",
                    params![cid as i64, mid as i64],
                    |row| row.get(0),
                )
                .ok();
            if let Some(raw_str) = raw_str {
                if let Ok(raw) = serde_json::from_str::<Value>(&raw_str) {
                    if let Some(msg) = parse_message(&raw) {
                        guard.messages.put((cid, mid), msg.clone());
                        return Some(msg);
                    }
                }
            }
        }
        None
    }

    /// Looks up a cached user by decimal snowflake string.
    pub fn get_user(&self, user_id: &str) -> Option<CachedUser> {
        let uid = user_id.parse::<u64>().ok()?;
        let mut guard = self.inner.lock().expect("state lock poisoned");
        guard.users.get(&uid).cloned()
    }

    /// Looks up a cached channel by decimal snowflake string.
    pub fn get_channel(&self, channel_id: &str) -> Option<CachedChannel> {
        let cid = channel_id.parse::<u64>().ok()?;
        let guard = self.inner.lock().expect("state lock poisoned");
        guard.channels.get(&cid).cloned()
    }

    /// Looks up a cached guild by decimal snowflake string.
    pub fn get_guild(&self, guild_id: &str) -> Option<CachedGuild> {
        let gid = guild_id.parse::<u64>().ok()?;
        let guard = self.inner.lock().expect("state lock poisoned");
        guard.guilds.get(&gid).cloned()
    }

    /// Returns the sanitized current user from `READY`, if available.
    pub fn current_user(&self) -> Option<CachedUser> {
        let guard = self.inner.lock().expect("state lock poisoned");
        guard.current_user.clone()
    }

    /// Returns snapshot counts across all mirrored stores.
    pub fn stats(&self) -> StateStats {
        let guard = self.inner.lock().expect("state lock poisoned");
        StateStats {
            messages: guard.messages.len(),
            users: guard.users.len(),
            channels: guard.channels.len(),
            guilds: guard.guilds.len(),
            voice_states: guard.voice_states.len(),
            has_current_user: guard.current_user.is_some(),
        }
    }
}

fn init_sqlite_schema(conn: &Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS messages (
             channel_id INTEGER NOT NULL,
             message_id INTEGER NOT NULL,
             content TEXT NOT NULL,
             raw_json TEXT NOT NULL,
             updated_at INTEGER NOT NULL DEFAULT (unixepoch()),
             PRIMARY KEY (channel_id, message_id)
         );",
    )
}

fn snowflake_str(v: &Value) -> Option<String> {
    match v {
        Value::String(s) if !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()) => {
            Some(s.clone())
        }
        Value::Number(n) => n.as_u64().map(|u| u.to_string()),
        _ => None,
    }
}

fn parse_snowflake(v: Option<&Value>) -> Option<u64> {
    v.and_then(snowflake_str)?.parse::<u64>().ok()
}

/// Parses a Discord user object while stripping sensitive personal/auth fields.
fn parse_sanitized_user(v: &Value) -> Option<CachedUser> {
    let id = snowflake_str(v.get("id")?)?;
    let username = v
        .get("username")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let global_name = v
        .get("global_name")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let bot = v.get("bot").and_then(Value::as_bool).unwrap_or(false);
    let avatar = v
        .get("avatar")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Some(CachedUser {
        id,
        username,
        global_name,
        bot,
        avatar,
    })
}

fn parse_message(v: &Value) -> Option<CachedMessage> {
    let id = snowflake_str(v.get("id")?)?;
    let channel_id = snowflake_str(v.get("channel_id")?)?;
    let guild_id = v.get("guild_id").and_then(snowflake_str);
    let content = v
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let author = v.get("author").and_then(parse_sanitized_user);
    let timestamp = v
        .get("timestamp")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let edited_timestamp = v
        .get("edited_timestamp")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Some(CachedMessage {
        id,
        channel_id,
        guild_id,
        content,
        author,
        timestamp,
        edited_timestamp,
        raw: v.clone(),
    })
}

fn persist_message(conn: &Connection, cid: u64, mid: u64, msg: &CachedMessage) {
    if let Ok(raw_json) = serde_json::to_string(&msg.raw) {
        if let Err(err) = conn.execute(
            "INSERT INTO messages (channel_id, message_id, content, raw_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, unixepoch())
             ON CONFLICT(channel_id, message_id) DO UPDATE SET
               content = excluded.content,
               raw_json = excluded.raw_json,
               updated_at = unixepoch()",
            params![cid as i64, mid as i64, msg.content, raw_json],
        ) {
            tracing::warn!(error = %err, "failed to persist message to sqlite");
        }
    }
}

fn ingest_message(state: &mut InnerState, v: &Value) {
    let Some(msg) = parse_message(v) else {
        return;
    };
    if let Some(ref author) = msg.author {
        if let Ok(uid) = author.id.parse::<u64>() {
            state.users.put(uid, author.clone());
        }
    }
    if let (Ok(cid), Ok(mid)) = (msg.channel_id.parse::<u64>(), msg.id.parse::<u64>()) {
        if let Some(conn) = state.sqlite.as_ref() {
            persist_message(conn, cid, mid, &msg);
        }
        state.messages.put((cid, mid), msg);
    }
}

fn update_message(state: &mut InnerState, v: &Value) {
    let Some(cid) = parse_snowflake(v.get("channel_id")) else {
        return;
    };
    let Some(mid) = parse_snowflake(v.get("id")) else {
        return;
    };
    if let Some(existing) = state.messages.get_mut(&(cid, mid)) {
        if let Some(content) = v.get("content").and_then(Value::as_str) {
            existing.content = content.to_string();
        }
        if let Some(ts) = v.get("edited_timestamp").and_then(Value::as_str) {
            existing.edited_timestamp = Some(ts.to_string());
        }
        if let (Some(dst), Some(src)) = (existing.raw.as_object_mut(), v.as_object()) {
            for (k, val) in src {
                dst.insert(k.clone(), val.clone());
            }
        }
        let snapshot = existing.clone();
        if let Some(conn) = state.sqlite.as_ref() {
            persist_message(conn, cid, mid, &snapshot);
        }
    } else {
        ingest_message(state, v);
    }
}

fn ingest_guild(state: &mut InnerState, v: &Value) {
    let Some(id_str) = v.get("id").and_then(snowflake_str) else {
        return;
    };
    let Ok(gid) = id_str.parse::<u64>() else {
        return;
    };
    let name = v
        .get("name")
        .or_else(|| v.get("properties").and_then(|p| p.get("name")))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let icon = v
        .get("icon")
        .or_else(|| v.get("properties").and_then(|p| p.get("icon")))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    state.guilds.insert(
        gid,
        CachedGuild {
            id: id_str.clone(),
            name,
            icon,
        },
    );

    if let Some(channels) = v.get("channels").and_then(Value::as_array) {
        for ch in channels {
            ingest_channel(state, ch, Some(id_str.clone()));
        }
    }
    if let Some(members) = v.get("members").and_then(Value::as_array) {
        for m in members {
            if let Some(user) = m.get("user").and_then(parse_sanitized_user) {
                if let Ok(uid) = user.id.parse::<u64>() {
                    state.users.put(uid, user);
                }
            }
        }
    }
    if let Some(vs) = v.get("voice_states").and_then(Value::as_array) {
        for entry in vs {
            let mut merged = entry.clone();
            if let Some(obj) = merged.as_object_mut() {
                obj.entry("guild_id".to_string())
                    .or_insert_with(|| Value::String(id_str.clone()));
            }
            ingest_voice_state(state, &merged);
        }
    }
}

fn ingest_channel(state: &mut InnerState, v: &Value, guild_id: Option<String>) {
    let Some(id_str) = v.get("id").and_then(snowflake_str) else {
        return;
    };
    let Ok(cid) = id_str.parse::<u64>() else {
        return;
    };
    let kind = v.get("type").and_then(Value::as_u64).unwrap_or(0);
    let name = v.get("name").and_then(Value::as_str).map(ToOwned::to_owned);
    let gid = v.get("guild_id").and_then(snowflake_str).or(guild_id);
    state.channels.insert(
        cid,
        CachedChannel {
            id: id_str,
            guild_id: gid,
            name,
            kind,
        },
    );
}

fn ingest_voice_state(state: &mut InnerState, v: &Value) {
    let Some(gid_str) = v.get("guild_id").and_then(snowflake_str) else {
        return;
    };
    let Some(uid_str) = v.get("user_id").and_then(snowflake_str) else {
        return;
    };
    let (Ok(gid), Ok(uid)) = (gid_str.parse::<u64>(), uid_str.parse::<u64>()) else {
        return;
    };
    let channel_id = v.get("channel_id").and_then(snowflake_str);
    if channel_id.is_none() {
        state.voice_states.remove(&(gid, uid));
        return;
    }
    state.voice_states.insert(
        (gid, uid),
        CachedVoiceState {
            guild_id: gid_str,
            user_id: uid_str,
            channel_id,
            self_mute: v.get("self_mute").and_then(Value::as_bool).unwrap_or(false),
            self_deaf: v.get("self_deaf").and_then(Value::as_bool).unwrap_or(false),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ready_strips_sensitive_user_fields_and_preserves_snowflakes() {
        let state = StateMirror::default();
        state.ingest_gateway_event(
            "READY",
            &json!({
                "user": {
                    "id": "1346069614634864772",
                    "username": "alice",
                    "global_name": "Alice",
                    "email": "secret@example.com",
                    "phone": "+123456789",
                    "token": "mfa.SHOULD_NEVER_STORE"
                },
                "guilds": [{
                    "id": "999999999999999999",
                    "name": "Test Guild",
                    "channels": [{ "id": "888888888888888888", "name": "general", "type": 0 }]
                }]
            }),
        );

        let cur = state.current_user().expect("current_user populated");
        assert_eq!(cur.id, "1346069614634864772");
        assert_eq!(cur.username, "alice");
        let serialized = serde_json::to_string(&cur).unwrap();
        assert!(!serialized.contains("secret@example.com"));
        assert!(!serialized.contains("SHOULD_NEVER_STORE"));

        assert_eq!(
            state.get_guild("999999999999999999").unwrap().name,
            "Test Guild"
        );
        assert_eq!(
            state
                .get_channel("888888888888888888")
                .unwrap()
                .name
                .as_deref(),
            Some("general")
        );
    }

    #[test]
    fn message_create_update_and_lru_eviction() {
        let state = StateMirror::new(StateConfig {
            max_messages: 2,
            max_users: 10,
        });
        for i in 1..=3u64 {
            state.ingest_gateway_event(
                "MESSAGE_CREATE",
                &json!({
                    "id": format!("{}", 1000 + i),
                    "channel_id": "555",
                    "content": format!("msg {i}"),
                    "author": { "id": "42", "username": "bob", "bot": false }
                }),
            );
        }
        // Message 1001 should have been evicted by LRU cap=2
        assert!(state.get_message("555", "1001").is_none());
        assert_eq!(state.get_message("555", "1002").unwrap().content, "msg 2");
        assert_eq!(state.get_message("555", "1003").unwrap().content, "msg 3");

        state.ingest_gateway_event(
            "MESSAGE_UPDATE",
            &json!({
                "id": "1003",
                "channel_id": "555",
                "content": "msg 3 edited"
            }),
        );
        assert_eq!(
            state.get_message("555", "1003").unwrap().content,
            "msg 3 edited"
        );
    }

    #[test]
    fn sqlite_fallback_recovers_evicted_messages() {
        let db =
            std::env::temp_dir().join(format!("voxcord-state-test-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&db);

        let state = StateMirror::with_sqlite(
            StateConfig {
                max_messages: 1,
                max_users: 10,
            },
            &db,
        )
        .unwrap();

        state.ingest_gateway_event(
            "MESSAGE_CREATE",
            &json!({
                "id": "2001",
                "channel_id": "777",
                "content": "persisted original",
                "author": { "id": "99", "username": "carol" }
            }),
        );
        state.ingest_gateway_event(
            "MESSAGE_CREATE",
            &json!({
                "id": "2002",
                "channel_id": "777",
                "content": "newer message"
            }),
        );

        // Evicted from RAM LRU (cap=1), recovered cleanly from SQLite!
        let recovered = state
            .get_message("777", "2001")
            .expect("recovered from sqlite");
        assert_eq!(recovered.content, "persisted original");

        let _ = std::fs::remove_file(&db);
        let _ = std::fs::remove_file(format!("{}-wal", db.display()));
        let _ = std::fs::remove_file(format!("{}-shm", db.display()));
    }
}
