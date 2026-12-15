# Experiment 0.1 Results: Endpoint Overrides, Proxy Routing & Wire Format

> **Date:** December 15, 2026  
> **Target Build:** Discord Phoenix `2.0.101321` (`0.1.0-dev.20261209223016.g5738c3c`, `client_build_number=687742`, `profile=release`)  
> **Platform Tested:** macOS ARM64 (`aarch64-apple-darwin`) — *Windows x64 parity test pending*  
> **Method:** Non-invasive isolated launches using `DISCORD_DESKTOP_MULTI_INSTANCE=1` + isolated `LIBDISCORD_DATA_DIR` against a local loopback HTTP/CONNECT/TLS test proxy (`127.0.0.1:18443`) returning `503` (never forwarding to production or mutating Keychain/system trust settings).

---

## Executive Summary & Go/No-Go Decision

| Path Tested | Result (macOS Stable `2.0.101321`) | Verdict |
|---|---|---|
| `LIBDISCORD_API_BASE` / `LIBDISCORD_GATEWAY_URL` | **Refused at startup** (exit code `78`) — gated behind `libdiscord-dev`'s `dev` feature | **NO-GO** |
| `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` env vars | **Ignored** — `net::proxy` defaults to OS `SCDynamicStore` (`State:/Network/Global/Proxies`) | **NO-GO** |
| `--proxy-server=http://127.0.0.1:<port>` CLI flag | **Fully honored** for REST (`discord.com:443`), Gateway (`gateway.discord.gg:443`), and `status.discord.com:443` | **GO** |
| Certificate Pinning (`rustls-platform-verifier`) | **No pinning detected** — delegates strictly to Apple `Security.framework` (OS Trust Store); `SSL_CERT_FILE` ignored on macOS | **GO (with per-user OS-trusted local CA)** |

### Key Architectural Takeaway
**Layer 1 Proxy Mode is a GO — via `--proxy-server` rather than `LIBDISCORD_*`!**

Launching the **unmodified, officially Discord-signed** Phoenix binary with `--proxy-server=http://127.0.0.1:<port>` routes **both** REST API and Gateway WebSocket connections through Voxcord's local proxy. Because the binary and its Developer ID signature remain untouched:
- macOS **Login Keychain** (auth tokens) continues to work natively,
- **DAVE E2EE** persistent keys continue to work natively,
- **Krisp** noise suppression continues to work natively (see bonus finding below!), and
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

### 3. Test 1c — Diagnostic & Isolation Environment Variables (Working in Stable!)
Confirmed working in Stable release builds:
- **`DISCORD_DESKTOP_MULTI_INSTANCE=1`** — Allows launching an isolated second Phoenix instance alongside a running Discord client.
- **`LIBDISCORD_DATA_DIR=<dir>`** — Isolates runtime data (`app.lock`, `app.port`, `boot-state`, `logs/`, `store/`).
- **`DISCORD_DESKTOP_NO_FOCUS=1` & `DISCORD_DESKTOP_NO_TRAY=1`** — Prevents stealing window focus or creating a tray icon during automated tests.
- **`DISCORD_DESKTOP_LOG=<tracing_filter>`** — Fully functional Rust `tracing` filter (e.g., `info,libdiscord_gateway=trace,libdiscord_http=trace,net::proxy=debug`), outputting structured JSON logs to `discord-desktop.log` and `libdiscord.log`.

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

---

## Remaining Follow-Ups for Exp 0.1
- [ ] **Optional macOS Live MITM Verification:** With user approval, trust a temporary test CA in Login Keychain (and remove it immediately after) to observe the exact decrypted `GET /?encoding=...&v=...&compress=...` WebSocket upgrade query string and full startup endpoint list.
- [ ] **Windows x64 Parity Check:** Repeat `--proxy-server=http://127.0.0.1:18443` against the Windows Phoenix executable and confirm `rustls-platform-verifier` honors `CurrentUser\Root` without pinning.
