//! Always-on `NoTrack` privacy blocker, immutable security denylist, and token redaction.
//!
//! Blocklist rules are grounded in Phase 0 Experiment 0.5 telemetry audits across
//! macOS ARM64 and Windows x64 (`docs/recon/exp-0.5-results.md`).

use std::collections::HashMap;

/// Synthetic HTTP response returned locally for blocked telemetry endpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntheticResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

/// Configuration for the built-in `NoTrack` privacy stage.
#[derive(Debug, Clone)]
pub struct NoTrackConfig {
    pub enabled: bool,
    pub block_science: bool,
    pub block_metrics: bool,
    pub block_sentry: bool,
    pub block_cloudflare_k2: bool,
    pub block_debug_logs: bool,
}

impl Default for NoTrackConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            block_science: true,
            block_metrics: true,
            block_sentry: true,
            block_cloudflare_k2: true,
            block_debug_logs: true,
        }
    }
}

/// Returns `true` if `host` is a Discord or telemetry hostname that `voxcord-net`
/// should TLS-intercept. All unrelated hosts are blindly TCP-tunneled untouched.
pub fn should_intercept_host(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    let h = h.split(':').next().unwrap_or(&h);
    matches!(
        h,
        "discord.com"
            | "ptb.discord.com"
            | "canary.discord.com"
            | "discordapp.com"
            | "gateway.discord.gg"
            | "status.discord.com"
    ) || h.ends_with(".discord.gg")
        || h.ends_with(".discord.com")
        || h.ends_with(".sentry.io")
        || h.ends_with(".k2.cloudflarestorage.com")
}

/// Evaluates whether an outgoing request should be blocked by `NoTrack`.
/// Always responds with valid HTTP success payloads so Phoenix never enters retry storms.
pub fn check_notrack(
    cfg: &NoTrackConfig,
    host: &str,
    method: &str,
    path: &str,
) -> Option<SyntheticResponse> {
    if !cfg.enabled {
        return None;
    }
    let h = host.to_ascii_lowercase();
    let h = h.split(':').next().unwrap_or(&h);
    let path_only = path.split('?').next().unwrap_or(path);

    // 1. Sentry / errmon crash ingest
    if cfg.block_sentry && (h.ends_with(".ingest.us.sentry.io") || h.ends_with(".sentry.io")) {
        return Some(SyntheticResponse {
            status: 200,
            content_type: "application/json",
            body: br#"{"id":"00000000000000000000000000000000"}"#.to_vec(),
        });
    }

    // 2. Cloudflare K2 device/engine/RTC telemetry pipeline (discovered in Exp 0.5)
    if cfg.block_cloudflare_k2
        && h.ends_with(".k2.cloudflarestorage.com")
        && path_only.starts_with("/produce")
    {
        return Some(SyntheticResponse {
            status: 200,
            content_type: "application/json",
            body: b"{}".to_vec(),
        });
    }

    // 3. Discord REST telemetry routes
    if method.eq_ignore_ascii_case("POST") {
        let stripped = strip_api_prefix(path_only);
        if cfg.block_science && (stripped == "/science" || stripped.starts_with("/science/")) {
            return Some(SyntheticResponse {
                status: 204,
                content_type: "text/plain",
                body: Vec::new(),
            });
        }
        if cfg.block_metrics
            && (stripped == "/metrics"
                || stripped == "/metrics/v2"
                || stripped.starts_with("/metrics/"))
        {
            return Some(SyntheticResponse {
                status: 204,
                content_type: "text/plain",
                body: Vec::new(),
            });
        }
        if cfg.block_debug_logs
            && (stripped == "/debug-logs" || stripped.starts_with("/debug-logs/"))
        {
            return Some(SyntheticResponse {
                status: 204,
                content_type: "text/plain",
                body: Vec::new(),
            });
        }
    }

    None
}

/// Immutable security denylist: auth, MFA, and billing routes are NEVER exposed to plugins.
pub fn is_immutable_sensitive_route(path: &str) -> bool {
    let path_only = path.split('?').next().unwrap_or(path);
    let stripped = strip_api_prefix(path_only);
    stripped.starts_with("/auth/")
        || stripped == "/auth"
        || stripped.starts_with("/users/@me/mfa")
        || stripped.starts_with("/users/@me/billing")
        || stripped.starts_with("/billing/")
        || stripped == "/billing"
        || stripped.starts_with("/oauth2/authorize")
}

/// Strips `/api/v9`, `/api/v10`, or `/api` prefix from a Discord REST path.
pub fn strip_api_prefix(path: &str) -> &str {
    if let Some(rest) = path.strip_prefix("/api/v") {
        if let Some(slash) = rest.find('/') {
            return &rest[slash..];
        }
    }
    path.strip_prefix("/api").unwrap_or(path)
}

/// Header names whose values must NEVER be exposed to user plugins or diagnostic logs.
const SENSITIVE_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-discord-mfa-authorization",
    "x-fingerprint",
];

/// Returns a cloned header map with all sensitive auth/session header values redacted.
pub fn redact_headers(headers: &HashMap<String, String>) -> HashMap<String, String> {
    headers
        .iter()
        .map(|(k, v)| {
            let lower = k.to_ascii_lowercase();
            if SENSITIVE_HEADERS.contains(&lower.as_str()) {
                (k.clone(), "[REDACTED]".to_string())
            } else {
                (k.clone(), v.clone())
            }
        })
        .collect()
}

/// Redacts Discord token-like strings from arbitrary log output.
pub fn redact_log_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for token in input.split_inclusive(char::is_whitespace) {
        let trimmed = token
            .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '_' && c != '-');
        if looks_like_discord_token(trimmed) {
            out.push_str("[REDACTED_TOKEN]");
            if let Some(ws) = token.chars().last().filter(|c| c.is_whitespace()) {
                out.push(ws);
            }
        } else {
            out.push_str(token);
        }
    }
    out
}

fn looks_like_discord_token(s: &str) -> bool {
    if s.starts_with("mfa.") && s.len() > 24 {
        return true;
    }
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 3
        && parts[0].len() >= 18
        && parts[1].len() >= 5
        && parts[2].len() >= 20
        && parts.iter().all(|p| {
            p.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notrack_blocks_all_exp05_endpoints() {
        let cfg = NoTrackConfig::default();

        assert_eq!(
            check_notrack(&cfg, "discord.com", "POST", "/api/v9/science")
                .unwrap()
                .status,
            204
        );
        assert_eq!(
            check_notrack(&cfg, "discord.com", "POST", "/api/v9/metrics/v2")
                .unwrap()
                .status,
            204
        );
        assert_eq!(
            check_notrack(
                &cfg,
                "o64374.ingest.us.sentry.io",
                "POST",
                "/api/4512273212899328/envelope/"
            )
            .unwrap()
            .status,
            200
        );
        assert_eq!(
            check_notrack(
                &cfg,
                "c61286f0e8f34f8abfd58b0f2d440f99.k2.cloudflarestorage.com",
                "POST",
                "/produce"
            )
            .unwrap()
            .status,
            200
        );
        assert_eq!(
            check_notrack(&cfg, "discord.com", "POST", "/api/v9/debug-logs/upload")
                .unwrap()
                .status,
            204
        );
        // Regular chat traffic must pass through untouched
        assert!(
            check_notrack(&cfg, "discord.com", "POST", "/api/v9/channels/123/messages").is_none()
        );
    }

    #[test]
    fn immutable_denylist_blocks_auth_mfa_and_billing() {
        assert!(is_immutable_sensitive_route("/api/v9/auth/login"));
        assert!(is_immutable_sensitive_route("/api/v9/users/@me/mfa/totp"));
        assert!(is_immutable_sensitive_route(
            "/api/v9/billing/subscriptions"
        ));
        assert!(!is_immutable_sensitive_route("/api/v9/channels/123/typing"));
    }

    #[test]
    fn redacts_tokens_and_auth_headers() {
        let mut h = HashMap::new();
        h.insert(
            "Authorization".into(),
            "mfa.super_secret_token_value_1234567890".into(),
        );
        h.insert("User-Agent".into(), "Discord".into());
        let redacted = redact_headers(&h);
        assert_eq!(redacted["Authorization"], "[REDACTED]");
        assert_eq!(redacted["User-Agent"], "Discord");

        let fake_token = format!("{}.{}.{}", "A".repeat(24), "B".repeat(6), "C".repeat(27));
        let msg = format!("Bearer {fake_token}");
        let redacted_msg = redact_log_text(&msg);
        assert!(!redacted_msg.contains("AAAAAA"));
        assert!(redacted_msg.contains("[REDACTED_TOKEN]"));
    }
}
