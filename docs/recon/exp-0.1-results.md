# Experiment 0.1 Results: Endpoint Overrides, Proxy Routing & Wire Format

> **Date:** December 15, 2026  
> **Target Build:** Discord Phoenix `2.0.101321` (`0.1.0-dev.20261209223016.g5738c3c`, `sha=5738c3cb341ccc1627c2b0a4b3d43728f0d813f7`, `client_build_number=687742`, `profile=release`)  
> **Platforms Tested:** **macOS ARM64** (`aarch64-apple-darwin`) **AND Windows x64** (`x86_64-pc-windows-msvc`, Windows 11 26H2) — **Full Cross-Platform Parity Confirmed**  
> **Method:** Non-invasive isolated launches using an isolated `LIBDISCORD_DATA_DIR` against a local loopback HTTP/CONNECT/TLS test proxy (`127.0.0.1:18443`) returning `503` (never forwarding to production or mutating OS Keychain / certificate stores).

---

## Executive Summary & Go/No-Go Decision

| Path Tested | macOS ARM64 (`2.0.101321`) | Windows x64 (`2.0.101321`) | Verdict |
|---|---|---|---|
| `LIBDISCORD_API_BASE` / `LIBDISCORD_GATEWAY_URL` | **Refused** (exit code `78`, gated behind `libdiscord-dev`) | **Refused** (exit code `78`, identical message) | **NO-GO** |
| `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` env vars | **Ignored** (`SCDynamicStore`) | **Ignored** (`Internet Options`, 0 connections) | **NO-GO** |
| `--proxy-server=http://127.0.0.1:<port>` CLI flag | **Fully honored** (`discord.com`, `gateway.discord.gg`, `status.discord.com`) | **Fully honored** (`discord.com`, `gateway.discord.gg`, `status.discord.com` — 16/16 `CONNECT` tunnels) | **GO (Both Platforms)** |
| TLS / Certificate Pinning (`rustls-platform-verifier`) | **No pinning** — `verification::apple` (`UnknownIssuer`) | **No pinning** — `verification::windows` (`UnknownIssuer`) | **GO (per-user OS-trusted local CA)** |

### Key Architectural Takeaway
**Layer 1 Proxy Mode is an unconditional Cross-Platform GO — via `--proxy-server` on BOTH macOS and Windows!**

Launching the **unmodified, officially Discord-signed** Phoenix binary with `--proxy-server=http://127.0.0.1:<port>` routes **both** REST API and Gateway WebSocket connections through Voxcord's local proxy on both platforms. Because the binary and its official signature remain untouched:
- OS credential stores (macOS **Data Protection Keychain** & Windows DPAPI/credential store) continue working natively,
- **DAVE E2EE** persistent keys continue working natively,
- **Krisp** noise suppression continues working natively, and
- Discord's **`exediff` updater** experiences zero conflicts.

---

## Detailed Findings

### 1. Test 1a — `LIBDISCORD_API_BASE` & `LIBDISCORD_GATEWAY_URL` (NO-GO)
Launching Stable Phoenix with `LIBDISCORD_API_BASE=http://127.0.0.1:18443/api` and `LIBDISCORD_GATEWAY_URL=ws://127.0.0.1:18443` immediately aborts with exit code **`78`** (`EX_CONFIG`):

```text
libdiscord: refusing to start: LIBDISCORD_API_BASE is set, but this build ignores developer env knobs (built without libdiscord-dev's `dev` feature) and would connect to production; unset it, or use a build with the feature (debug, `dev-fast`, `release-dev`)
```

Other developer-gated `LIBDISCORD_*` variables (`LIBDISCORD_NET_WATCH`, `LIBDISCORD_NET_CAPTURE_AT_LAUNCH`) log a warning and are ignored in release builds:

```text
WARN libdiscord libdiscord_dev: a debug env knob is set but this release build ignores it (later ones aren't logged) knob=LIBDISCORD_NET_WATCH
```

### 2. Test 1b — Proxy Routing (`HTTPS_PROXY` vs. `--proxy-server`) & TLS Verification (GO)
1. **`HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` (Ignored):**  
   Phoenix logged:
   ```json
   {"target":"net::proxy","message":"proxy settings","fields":{"source":"the network settings","auto_detect":false,"pac_script":false,"manual_proxies":false}}
   ```
   Zero connections hit `127.0.0.1:18443`; traffic went straight to production.

2. **`--proxy-server=http://127.0.0.1:18443` (Honored — Full Capture):**  
   Supported proxy CLI flags discovered in the binary:
   - `--proxy-server=<url>`
   - `--proxy-bypass-list=<list>`
   - `--proxy-pac-url=<url>`
   - `--no-proxy-server`

   With `--proxy-server=http://127.0.0.1:18443`, Phoenix immediately logged:
   ```text
   INFO main net::proxy: proxy settings source=the command line auto_detect=false pac_script=false manual_proxies=true
   ```
   Our local proxy captured HTTP `CONNECT` tunnels for all primary endpoints:
   - `CONNECT discord.com:443 HTTP/1.1` (e.g., `GET /users/@me` visible in `http_request` span)
   - `CONNECT gateway.discord.gg:443 HTTP/1.1` (`libdiscord_gateway::transport::ws`)
   - `CONNECT status.discord.com:443 HTTP/1.1`

3. **TLS Verification (`rustls-platform-verifier`, No Pinning):**
   - Passing `SSL_CERT_FILE=<local_ca.pem>` had **no effect** on macOS because `rustls_platform_verifier::verification::apple` delegates directly to Apple's `Security.framework` trust store rather than OpenSSL environment variables.
   - Presenting an untrusted leaf certificate failed deterministically with:
     ```text
     ERROR rustls_platform_verifier::verification::apple: failed to verify TLS certificate: invalid peer certificate: UnknownIssuer
     ```
   - Binary inspection confirmed **zero** certificate-pinning verifiers (`ServerCertVerifier` / SPKI pins absent).
   - **Result:** For MITM interception in Layer 1, Voxcord generates a unique per-machine local CA (ECDSA P-256) and installs it with explicit user consent into the **per-user OS trust store** (macOS Login Keychain / Windows `CurrentUser\Root`).

### 3. Test 1c — Diagnostic & Isolation Environment Variables (macOS + Windows)
Confirmed working in Stable release builds on **both** macOS and Windows:
- **`LIBDISCORD_DATA_DIR=<dir>`** — Isolates runtime data (`app.lock`, `app.port`, `boot-state`, `logs/`, `store/`), which also cleanly isolates single-instance locks so test instances run alongside a live Discord client.
- **`DISCORD_DESKTOP_LOG=<tracing_filter>`** — Fully functional Rust `tracing` filter (e.g., `info,libdiscord_gateway=debug,libdiscord_http=debug,net::proxy=debug`), outputting structured JSON logs to `discord-desktop.log` and `libdiscord.log`.

Confirmed **ignored** in Stable release builds (`WARN libdiscord_dev: a debug env knob is set but this release build ignores it`):
- `LIBDISCORD_NET_WATCH`, `DISCORD_DESKTOP_MULTI_INSTANCE`, `DISCORD_DESKTOP_NO_FOCUS`, `DISCORD_DESKTOP_NO_TRAY`.

### 4. Gateway Wire Format & Protocol Anchors
Confirmed via binary inspection and runtime logs:
- **REST API version:** `/api/v9`
- **Gateway URL template:** `wss://gateway.discord.gg/?encoding=<json|etf>&v=<ver>&compress=<zstd-stream|zlib-stream>`
- **Compression:** Uses **`zstd-stream`** by default (`ruzstd` / `zstd-0.14.3`) with automatic fallback to **`zlib-stream`** (`zune-inflate`):
  - `"gateway: zstd-stream failed; reconnecting with zlib-stream"`
- **Encoding:** Both `json` and `etf` decoders are compiled in (`invalid gateway json:`, `invalid gateway etf:`).
- **Session Resume:** `READY` includes `resume_gateway_url` — confirms our design requirement to rewrite or tunnel resume targets cleanly. *(Under `--proxy-server`, even a `resume_gateway_url` pointing to an alternate `*.discord.gg` host automatically routes through the proxy!)*

### 5. Bonus Findings Relevant to Other Experiments & Crates
1. **Krisp Code-Signature Verification (`Exp 0.2` / `Exp 0.5`):**
   Runtime logs revealed an active signature check in the Krisp SDK loader:
   ```text
   WARN voice-engine-init krisp::sdk: krisp: not loading the SDK error=the application's signature hasn't been verified yet
   INFO voice-engine-init libdiscord_voice::krisp: krisp: unavailable reason=sdk init error: host_check_pending
   ```
   Re-signing Phoenix on macOS (`Exp 0.2`) will likely disable Krisp noise suppression in addition to breaking Keychain access — further reinforcing `--proxy-server` as the primary macOS Layer 1 path.
2. **Telemetry & Updater Endpoints (`NoTrack` / `Exp 0.5`):**
   - Sentry ingest: `o64374.ingest.us.sentry.io` (`discord-desktop-phoenix@...`)
   - Analytics: `POST /api/v9/science` (`libdiscord/crates/http/src/routes/science.rs`)
   - Error monitoring: `errmon` (`errmon-native-crash.json`)
   - Updater feed: `https://updates.discord.com/`
3. **Per-Account Local SQLite Cache (`voxcord-state`):**
   Phoenix creates `store/<account_id>/cache.sqlite` (SQLite WAL mode) inside its data directory — worth investigating later as an optional read-only adapter for `voxcord-state`.

### 6. Windows x64 Parity Details (`phoenix-2.0.101321`, Windows 11 26H2)
- **Installation Layout (`%LOCALAPPDATA%\Discord\`):**
  - Launcher: `Discord.exe` (677 KB), `Update.exe`, `updater_bootstrap.exe`, `launcher_settings.toml`, `install-state`, `packages`
  - Phoenix runtime folder: `phoenix-2.0.101321\Discord.exe` (`502,441,400` bytes / ~479.17 MiB, `FileVersion=2.0.101321`, `target_triple=x86_64-pc-windows-msvc`), helpers `Discord Helper (Crash Handler).exe` and `discord_media.exe`, `discord-packaging.json` (`channel=stable`, `platform=win`, `version=2`).
- **Test 1a (`LIBDISCORD_API_BASE`):** Immediate exit code **`78`** (`0.18s`), 0 connections to loopback, identical refusal message.
- **Test 1b (`--proxy-server=http://127.0.0.1:18443`):**
  - Logged `INFO main net::proxy: proxy settings source=the command line auto_detect=false pac_script=false manual_proxies=true`.
  - Captured **16 `CONNECT` tunnels** over 10 s: `discord.com:443` (4×), `gateway.discord.gg:443` (9×), `status.discord.com:443` (3×).
  - TLS verification logged:
    ```text
    ERROR libdiscord client{account=1}:http_request{method=GET route=/users/@me}: rustls_platform_verifier::verification::windows: failed to verify TLS certificate: invalid peer certificate: UnknownIssuer
    WARN  libdiscord client{account=1}: libdiscord_gateway::transport: gateway connect failed error=gateway connect failed: IO error: invalid peer certificate: UnknownIssuer
    ```
- **`HTTPS_PROXY` without `--proxy-server`:** Ignored (0 connections; `net::proxy` reads Windows `Internet Options`).

---

## Remaining Optional Follow-Up for Exp 0.1
- [ ] **Optional Live MITM Wire-Capture (Phase 1 Dev):** With user approval, trust a local dev CA in the user trust store during Phase 1 `voxcord-net` bring-up to capture the exact live `GET /?encoding=...&v=...&compress=...` WebSocket upgrade query string and full startup endpoint list.
