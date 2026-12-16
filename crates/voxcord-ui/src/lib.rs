//! Local-only backend for Voxcord's in-Discord settings panel (`voxcord-ui`).
//!
//! The native settings integration mounts a web view inside Discord's settings modal (`WKWebView`
//! on macOS, `WebView2` on Windows) and loads the page from this server (`/?embedded=1&tab=…`).
//! There is no standalone browser dashboard: `/` without `embedded=1` returns 404.
//!
//! Security model:
//! - Strictly bound to `127.0.0.1` (never `0.0.0.0`).
//! - API mutations & reads require a per-session 256-bit `X-Voxcord-Token` header
//!   embedded only in the loopback HTML document served to the panel.
//! - Talks to the running Voxcord instance over `voxcord-core`'s authenticated IPC.

use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

use voxcord_core::{IpcClient, VoxcordConfig};
use voxcord_theme::{discover_themes, import_css_theme, ThemeDocument};

const DASHBOARD_HTML: &str = include_str!("dashboard.html");

#[derive(Debug, Error)]
pub enum UiError {
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("random generation error: {0}")]
    Random(String),
}

/// Configuration for [`start_ui_server`].
#[derive(Debug, Clone)]
pub struct UiConfig {
    /// Loopback port (`0` selects an ephemeral port). Always binds to `127.0.0.1`.
    pub port: u16,
    /// Path to `ipc.token` of the running Voxcord session.
    pub ipc_token_path: PathBuf,
    /// Path to persistent `config.toml` updated on plugin & theme changes.
    pub config_path: PathBuf,
    /// Directories scanned for available `.toml` themes (later entries override earlier ones).
    pub themes_dirs: Vec<PathBuf>,
    /// User-writable themes directory where imported themes are saved.
    pub user_themes_dir: PathBuf,
}

/// Running handle to the local settings-panel server.
pub struct RunningUiServer {
    pub addr: SocketAddr,
    pub ui_token: String,
    shutdown_tx: watch::Sender<bool>,
    task: tokio::task::JoinHandle<()>,
}

impl RunningUiServer {
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub async fn shutdown(self) {
        let _ = self.shutdown_tx.send(true);
        let _ = self.task.await;
    }
}

struct SharedUi {
    token: String,
    /// Panel HTML with the session token filled in; the theme `<style>` placeholder is
    /// substituted per request (see [`render_panel_html`]).
    html: String,
    ipc_token_path: PathBuf,
    config_path: PathBuf,
    themes_dirs: Vec<PathBuf>,
    user_themes_dir: PathBuf,
}

/// Builds a `<style>` block that overrides the embedded panel's `--dc-*` palette with the ACTIVE
/// Voxcord theme's resolved colors, so the in-Discord settings panel matches the themed Discord it
/// is mounted inside instead of looking like stock (grey + blurple) Discord. Returns an empty
/// string when no theme is applied or it can't be compiled (then the panel keeps the stock look).
///
/// Each `--dc-*` var maps to a short fallback list of Mana tokens; the first one the theme defines
/// wins, so partial themes still get as much coverage as they provide.
fn build_embedded_theme_style(config_path: &Path, themes_dirs: &[PathBuf]) -> String {
    let Some(active) = VoxcordConfig::load_or_default(config_path)
        .ok()
        .and_then(|c| c.active_theme)
    else {
        return String::new();
    };
    let Some(entry) = discover_themes(themes_dirs)
        .into_iter()
        .find(|t| t.id == active)
    else {
        return String::new();
    };
    let Ok(compiled) = ThemeDocument::load_from_file(&entry.path).and_then(|d| d.compile()) else {
        return String::new();
    };
    let tokens = &compiled.resolved_tokens;

    let mut decls = String::new();
    let mut add = |var: &str, names: &[&str]| {
        if let Some(hex) = names
            .iter()
            .find_map(|n| tokens.get(*n).map(|c| c.to_hex()))
        {
            decls.push_str(var);
            decls.push(':');
            decls.push_str(&hex);
            decls.push(';');
        }
    };

    // Backgrounds: the settings CONTENT area is `background-base-low` (the sidebar is one step
    // darker, `-lower`); inputs/code one step darker again.
    add(
        "--dc-bg",
        &[
            "background-base-low",
            "chat-background",
            "background-base-lower",
        ],
    );
    add(
        "--dc-input",
        &[
            "background-base-lower",
            "background-base-lowest",
            "background-base-low",
        ],
    );
    add("--dc-divider", &["border-subtle"]);
    // Text.
    add("--dc-text", &["text-strong", "text-default"]);
    add("--dc-text-2", &["text-default", "text-strong"]);
    add("--dc-muted", &["text-subtle", "text-muted"]);
    add("--dc-faint", &["text-muted", "text-subtle"]);
    // Accent (blurple -> theme accent) and the "on" toggle color.
    add(
        "--dc-brand",
        &[
            "text-brand",
            "background-brand",
            "control-primary-background-default",
        ],
    );
    add(
        "--dc-brand-hover",
        &[
            "control-primary-background-hover",
            "interactive-accent-background-active",
        ],
    );
    add("--dc-green", &["background-feedback-positive"]);
    add("--dc-off", &["text-muted"]);

    if decls.is_empty() {
        return String::new();
    }
    format!("<style id=\"voxcord-embedded-theme\">:root{{{decls}}}</style>")
}

/// Renders the panel page with the CURRENT active theme's palette. Computed per request (not once
/// at server start): applying a theme restarts Discord but not this process, so a cached style
/// would leave the reopened panel in the previous theme's colors. Cheap: one config read plus a
/// scan/compile of the theme `.toml` files.
fn render_panel_html(shared: &SharedUi) -> String {
    let theme_style = build_embedded_theme_style(&shared.config_path, &shared.themes_dirs);
    shared
        .html
        .replace("<!--__VOXCORD_THEME_VARS__-->", &theme_style)
}

/// Starts the settings-panel server bound strictly to `127.0.0.1:<port>`.
pub async fn start_ui_server(config: UiConfig) -> Result<RunningUiServer, UiError> {
    let mut raw = [0u8; 32];
    getrandom::getrandom(&mut raw).map_err(|e| UiError::Random(e.to_string()))?;
    let mut token = String::with_capacity(64);
    for b in raw {
        token.push_str(&format!("{b:02x}"));
    }

    let listener = TcpListener::bind(SocketAddr::new(
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        config.port,
    ))
    .await?;
    let addr = listener.local_addr()?;

    let shared = Arc::new(SharedUi {
        html: DASHBOARD_HTML.replace("__VOXCORD_UI_TOKEN__", &token),
        token: token.clone(),
        ipc_token_path: config.ipc_token_path,
        config_path: config.config_path,
        themes_dirs: config.themes_dirs,
        user_themes_dir: config.user_themes_dir,
    });

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        tracing::info!(url = %format!("http://{addr}"), "voxcord-ui settings-panel server listening");
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    if let Ok((stream, _)) = accepted {
                        let shared = shared.clone();
                        tokio::spawn(async move {
                            let _ = handle_http(stream, shared).await;
                        });
                    }
                }
            }
        }
    });

    Ok(RunningUiServer {
        addr,
        ui_token: token,
        shutdown_tx,
        task,
    })
}

async fn handle_http(mut stream: TcpStream, shared: Arc<SharedUi>) -> io::Result<()> {
    let mut buf = Vec::with_capacity(2048);
    let mut byte = [0u8; 1];
    while buf.len() < 65536 {
        if stream.read(&mut byte).await? == 0 {
            return Ok(());
        }
        buf.push(byte[0]);
        if buf.ends_with(b"\r\n\r\n") {
            break;
        }
    }

    let mut hdrs = [httparse::EMPTY_HEADER; 32];
    let mut req = httparse::Request::new(&mut hdrs);
    if req.parse(&buf).is_err() {
        return Ok(());
    }
    let method = req.method.unwrap_or("GET");
    let raw_path = req.path.unwrap_or("/");
    let path = raw_path.split('?').next().unwrap_or(raw_path);

    let mut content_len = 0usize;
    let mut provided_token = String::new();
    for h in req.headers {
        if h.name.eq_ignore_ascii_case("content-length") {
            content_len = String::from_utf8_lossy(h.value).trim().parse().unwrap_or(0);
        } else if h.name.eq_ignore_ascii_case("x-voxcord-token") {
            provided_token = String::from_utf8_lossy(h.value).trim().to_string();
        }
    }

    let mut body = vec![0u8; content_len.min(256 * 1024)];
    if !body.is_empty() {
        stream.read_exact(&mut body).await?;
    }

    // The page is only for the embedded in-Discord panel; a plain browser visit gets 404.
    let embedded = raw_path
        .split_once('?')
        .map(|(_, q)| q.split('&').any(|kv| kv == "embedded=1"))
        .unwrap_or(false);
    if method == "GET" && path == "/" && embedded {
        let html = render_panel_html(&shared);
        return write_resp(
            &mut stream,
            200,
            "text/html; charset=utf-8",
            html.as_bytes(),
        )
        .await;
    }

    // Nothing else is served outside the API (no standalone browser dashboard).
    if !path.starts_with("/api/") {
        return write_json(&mut stream, 404, &json!({ "error": "not found" })).await;
    }

    // All /api/* endpoints require the per-session X-Voxcord-Token header
    if !constant_time_eq(provided_token.as_bytes(), shared.token.as_bytes()) {
        return write_json(&mut stream, 401, &json!({ "error": "unauthorized" })).await;
    }

    match (method, path) {
        ("GET", "/api/status") => match IpcClient::from_token_file(&shared.ipc_token_path) {
            Ok(client) => match client.call("voxcord.status", Value::Null).await {
                Ok(v) => write_json(&mut stream, 200, &v).await,
                Err(e) => write_json(&mut stream, 503, &json!({ "error": e.to_string() })).await,
            },
            Err(e) => write_json(&mut stream, 503, &json!({ "error": e.to_string() })).await,
        },
        ("GET", "/api/plugins") => match IpcClient::from_token_file(&shared.ipc_token_path) {
            Ok(client) => match client.call("plugins.list", Value::Null).await {
                Ok(v) => write_json(&mut stream, 200, &v).await,
                Err(e) => write_json(&mut stream, 503, &json!({ "error": e.to_string() })).await,
            },
            Err(e) => write_json(&mut stream, 503, &json!({ "error": e.to_string() })).await,
        },
        ("POST", "/api/plugins/toggle") => {
            let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let Some(id) = payload.get("id").and_then(Value::as_str) else {
                return write_json(&mut stream, 400, &json!({ "error": "missing id" })).await;
            };
            let Some(enabled) = payload.get("enabled").and_then(Value::as_bool) else {
                return write_json(&mut stream, 400, &json!({ "error": "missing enabled" })).await;
            };
            if let Ok(mut cfg) = VoxcordConfig::load_or_default(&shared.config_path) {
                cfg.set_plugin_enabled(id, enabled);
                let _ = cfg.save_atomic(&shared.config_path);
            }
            match IpcClient::from_token_file(&shared.ipc_token_path) {
                Ok(client) => {
                    match client
                        .call(
                            "plugins.setEnabled",
                            json!({ "id": id, "enabled": enabled }),
                        )
                        .await
                    {
                        Ok(v) => write_json(&mut stream, 200, &v).await,
                        Err(e) => {
                            write_json(&mut stream, 500, &json!({ "error": e.to_string() })).await
                        }
                    }
                }
                Err(e) => write_json(&mut stream, 503, &json!({ "error": e.to_string() })).await,
            }
        }
        ("GET", "/api/themes") => {
            let themes = discover_themes(&shared.themes_dirs);
            let active = VoxcordConfig::load_or_default(&shared.config_path)
                .ok()
                .and_then(|c| c.active_theme);
            write_json(
                &mut stream,
                200,
                &json!({ "active_theme": active, "themes": themes }),
            )
            .await
        }
        ("POST", "/api/themes/apply") => {
            let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let Some(id) = payload
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return write_json(&mut stream, 400, &json!({ "error": "missing theme id" })).await;
            };
            let restart = payload
                .get("restart")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            match IpcClient::from_token_file(&shared.ipc_token_path) {
                Ok(client) => {
                    match client
                        .call("themes.apply", json!({ "id": id, "restart": restart }))
                        .await
                    {
                        Ok(v) => write_json(&mut stream, 200, &v).await,
                        Err(e) => {
                            write_json(&mut stream, 500, &json!({ "error": e.to_string() })).await
                        }
                    }
                }
                Err(e) => write_json(&mut stream, 503, &json!({ "error": e.to_string() })).await,
            }
        }
        ("POST", "/api/themes/reset") => {
            let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let restart = payload
                .get("restart")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            match IpcClient::from_token_file(&shared.ipc_token_path) {
                Ok(client) => {
                    match client
                        .call("themes.reset", json!({ "restart": restart }))
                        .await
                    {
                        Ok(v) => write_json(&mut stream, 200, &v).await,
                        Err(e) => {
                            write_json(&mut stream, 500, &json!({ "error": e.to_string() })).await
                        }
                    }
                }
                Err(e) => write_json(&mut stream, 503, &json!({ "error": e.to_string() })).await,
            }
        }
        ("POST", "/api/themes/import-css") => {
            let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            let css = payload.get("css").and_then(Value::as_str).unwrap_or("");
            let save = payload
                .get("save")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let report = import_css_theme(css, "imported-theme");
            match report.theme.to_toml_string() {
                Ok(toml) => {
                    let mut saved_path: Option<String> = None;
                    if save {
                        let safe_id: String = report
                            .theme
                            .meta
                            .id
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                            .collect();
                        let filename = if safe_id.is_empty() {
                            "imported-theme.toml".to_string()
                        } else {
                            format!("{safe_id}.toml")
                        };
                        if fs::create_dir_all(&shared.user_themes_dir).is_ok() {
                            let dest = shared.user_themes_dir.join(filename);
                            if fs::write(&dest, &toml).is_ok() {
                                saved_path = Some(dest.display().to_string());
                            }
                        }
                    }
                    write_json(
                        &mut stream,
                        200,
                        &json!({
                            "id": report.theme.meta.id,
                            "name": report.theme.meta.name,
                            "mapped_tokens": report.mapped_tokens,
                            "unmapped_count": report.unmapped_variables.len(),
                            "skipped_rules": report.skipped_rules,
                            "saved_path": saved_path,
                            "toml": toml
                        }),
                    )
                    .await
                }
                Err(e) => write_json(&mut stream, 500, &json!({ "error": e.to_string() })).await,
            }
        }
        _ => write_json(&mut stream, 404, &json!({ "error": "not found" })).await,
    }
}

async fn write_json(stream: &mut TcpStream, status: u16, value: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec());
    write_resp(stream, status, "application/json", &body).await
}

async fn write_resp(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn get_panel(addr: SocketAddr) -> String {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /?embedded=1&tab=plugins HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        out
    }

    #[tokio::test]
    async fn settings_panel_server_serves_embedded_page_and_enforces_token() {
        let dir = std::env::temp_dir().join(format!("voxcord-ui-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let srv = start_ui_server(UiConfig {
            port: 0,
            ipc_token_path: dir.join("ipc.token"),
            config_path: dir.join("config.toml"),
            themes_dirs: vec![dir.join("themes")],
            user_themes_dir: dir.join("themes"),
        })
        .await
        .unwrap();

        // 1. Panel HTML served only to the embedded panel (/?embedded=1); no theme yet -> stock look
        let out1 = get_panel(srv.addr).await;
        assert!(out1.starts_with("HTTP/1.1 200 OK"));
        assert!(out1.contains("embed-topbar"));
        assert!(!out1.contains("voxcord-embedded-theme"));

        // 1a. A theme applied while the server keeps running is picked up on the next page load
        fs::create_dir_all(dir.join("themes")).unwrap();
        fs::write(
            dir.join("themes").join("sample.toml"),
            "schema_version = 1\n[meta]\nid = \"sample\"\nname = \"Sample\"\nbase = \"darker\"\n[tokens]\nbackground-base-low = \"#112233\"\n",
        )
        .unwrap();
        let cfg = VoxcordConfig {
            active_theme: Some("sample".to_string()),
            ..VoxcordConfig::default()
        };
        cfg.save_atomic(&dir.join("config.toml")).unwrap();
        let out1a = get_panel(srv.addr).await;
        assert!(out1a.contains("voxcord-embedded-theme"));
        assert!(out1a.contains("--dc-bg:#112233;"));

        // 1b. No standalone browser dashboard: plain / is 404
        let mut s1b = TcpStream::connect(srv.addr).await.unwrap();
        s1b.write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .unwrap();
        let mut out1b = String::new();
        s1b.read_to_string(&mut out1b).await.unwrap();
        assert!(out1b.starts_with("HTTP/1.1 404"));

        // 2. Unauthorized API request rejected with 401
        let mut s2 = TcpStream::connect(srv.addr).await.unwrap();
        s2.write_all(b"GET /api/status HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await
            .unwrap();
        let mut out2 = String::new();
        s2.read_to_string(&mut out2).await.unwrap();
        assert!(out2.starts_with("HTTP/1.1 401 Unauthorized"));

        // 3. Authenticated CSS importer endpoint succeeds
        let body =
            r#"{"css":":root { --background-primary: #1e1e2e; --brand-experiment: #6366f1; }"}"#;
        let req3 = format!(
            "POST /api/themes/import-css HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Voxcord-Token: {}\r\nContent-Length: {}\r\n\r\n{}",
            srv.ui_token,
            body.len(),
            body
        );
        let mut s3 = TcpStream::connect(srv.addr).await.unwrap();
        s3.write_all(req3.as_bytes()).await.unwrap();
        let mut out3 = String::new();
        s3.read_to_string(&mut out3).await.unwrap();
        assert!(out3.starts_with("HTTP/1.1 200 OK"));
        assert!(out3.contains("background-base-low"));

        srv.shutdown().await;
        let _ = fs::remove_dir_all(&dir);
    }
}
