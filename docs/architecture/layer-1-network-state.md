# Layer 1: Data, Protocol & State Layer

**Crates:** `voxcord-net`, `voxcord-state`  
**Core Advantage:** Bound to Discord's wire protocol rather than binary layouts — survives routine Discord updates intact.

---

## 1. Two Transport Modes (Decided in Phase 0)

Layer 1 exposes a uniform internal interface (`NetInterceptor`) so plugins and `voxcord-state` work identically regardless of how traffic is captured:

### Mode A: Local TLS-Terminating Proxy via `--proxy-server` (Preferred — Confirmed on macOS & Windows in `Exp 0.1`)
- **Activation:** Launch the **unmodified, officially signed** Phoenix binary with `--proxy-server=http://127.0.0.1:<port>` (and optional `--proxy-bypass-list`).
- **Why not `LIBDISCORD_*` or `HTTPS_PROXY`?** Confirmed on **both macOS ARM64 and Windows x64** in [Exp 0.1](../recon/exp-0.1-results.md): Stable Phoenix (`2.0.101321`) is built without `libdiscord-dev`'s `dev` feature and immediately exits with code `78` if `LIBDISCORD_API_BASE` is set; `HTTPS_PROXY` env vars are ignored in favor of OS network settings (`SCDynamicStore` on macOS, `Internet Options` on Windows). By contrast, `--proxy-server` is natively honored by `net::proxy` for **both** REST (`discord.com:443`) and Gateway (`gateway.discord.gg:443`) traffic across platforms.
- **Advantages:** Identical across macOS and Windows, zero binary patching, zero native hooks required, preserves official signatures, OS credential stores, DAVE E2EE, Krisp noise suppression, and `exediff` updater compatibility.
- **TLS & Trust Model (verified on macOS & Windows in `Exp 0.1`):**
  - Phoenix uses `rustls-platform-verifier` (`verification::apple` on macOS, `verification::windows` on Windows) with **no certificate pinning** (`SSL_CERT_FILE` is ignored on macOS).
  - Voxcord generates a unique per-machine local CA (ECDSA P-256, never shared across installs) and installs it with explicit user consent into the **per-user OS trust store** (macOS Login Keychain / Windows `CurrentUser\Root`).
  - The local proxy binds strictly to `127.0.0.1` (never `0.0.0.0`), dynamically mints leaf certificates only for Discord hostnames (`discord.com`, `*.discord.gg`, `*.sentry.io`, etc.) while blindly tunneling unrelated hosts, and validates upstream Discord certificates with rustls' safe defaults (TLS 1.2 / 1.3).

### Mode B: In-Process Interception (Fallback / Complement)
- Fallback only if Discord later introduces certificate pinning or removes `--proxy-server` support:
- Hook `libdiscord`'s networking/gateway dispatch layer (via Layer 2) and route decoded requests/events through the exact same `voxcord-net` pipeline.

---

## 2. Gateway Pipeline: Compression, Encoding & Resume

Discord desktop clients do not speak raw uncompressed JSON on the Gateway. Phoenix's binary includes `zstd-0.14.3`, `zune-inflate`, `tokio-tungstenite`, and `crates/proto`. `voxcord-net` must therefore handle the full wire protocol cleanly:

```mermaid
flowchart LR
    Phoenix["Phoenix Client"] <-->|"WS (zlib/zstd + ETF/JSON)"| ClientSide["1. Stream Decompress & Decode"]
    ClientSide --> Router["2. Event Pipeline (NoTrack → State → Plugins)"]
    Router --> UpstreamSide["3. Re-Encode & Stream Compress"]
    UpstreamSide <-->|"WSS (Original Params)"| DiscordGW["Discord Gateway"]
```

### 2.1 Streaming Compression (`zlib-stream` & `zstd-stream`)
- Under `compress=zlib-stream` or `compress=zstd-stream`, **all** WebSocket messages share a continuous compression context (sliding dictionary/window).
- Dropping or rewriting individual frames in place corrupts the shared compression state and causes immediate client decompression failures.
- **Design:** `voxcord-net` maintains **two independent** streaming contexts per session:
  1. `upstream_decompressor` + `upstream_compressor` (Discord side)
  2. `client_compressor` + `client_decompressor` (Phoenix side)
- This allows plugins to `drop`, `modify`, `replaceWith`, or synthetically `inject` arbitrary events cleanly without desynchronizing either stream.

### 2.2 Encoding Formats (JSON, ETF, Protobuf)
- On WebSocket handshake, `voxcord-net` inspects query parameters (e.g., `?v=10&encoding=etf&compress=zstd-stream`).
- **Codec Support:**
  - `encoding=json`: Direct `serde_json` decoding.
  - `encoding=etf` (Erlang External Term Format): Full Rust ETF codec preserving 64-bit Snowflakes as **strings** across the JS bridge (**never** IEEE-754 `f64`, which loses precision above 53 bits).
  - `encoding=protobuf` (planned, only if Phoenix starts using Protobuf on the Gateway): either a dedicated Protobuf codec or transparent negotiation with upstream. Not implemented.

### 2.3 Sequence Numbers (`s`) & `resume_gateway_url`
- **`resume_gateway_url`:** In the `READY` dispatch payload, Discord provides `d.resume_gateway_url` (e.g., `wss://gateway-us-east1-b.discord.gg`). Because Phoenix is launched with `--proxy-server`, reconnects to that host also arrive at the local proxy via `CONNECT` (it matches `*.discord.gg`), so **no rewrite is needed**; `voxcord-net` only logs the captured URL. (A rewrite would only be required for the in-process fallback, Mode B.)
- **Sequence Numbers (`s`):** Not implemented yet. When a plugin drops an event, client-facing sequence numbers are not renumbered; keeping them consistent across dropped events remains an open item.

---

## 3. REST Pipeline & Always-On `NoTrack`

Every outgoing HTTP request passes through the built-in privacy/safety stage before any user plugin runs:

### 3.1 `NoTrack` & Crash Telemetry Blocker (Enabled by Default — Audited in `Exp 0.5`)
Intercepts and responds locally with valid HTTP success responses (`204 No Content` / `200 OK`):
- `POST /api/v*/science` (analytics / experiment telemetry — `204 No Content`)
- `POST /api/v*/metrics/v2` & `/api/v*/metrics` (client performance telemetry — `204 No Content`)
- `POST https://*.ingest.us.sentry.io/*` (`o64374.ingest.us.sentry.io`) & `*.sentry.io` (Sentry/`errmon` crash reports — `200 OK {"id":"00000000000000000000000000000000"}`)
- `POST https://*.k2.cloudflarestorage.com/produce` (Cloudflare K2 device/engine/RTC telemetry pipeline discovered in [Exp 0.5](../recon/exp-0.5-results.md) — `200 OK {}`)
- `POST /api/v*/debug-logs/*` (debug log uploads — `204 No Content`, configurable)
- **Important:** Requests receive valid HTTP responses locally (not abrupt connection resets) so Phoenix does not enter retry storms.

### 3.2 REST Interception for Plugins
- Plugins with capability `http:intercept` may match specific methods and routes (e.g., `POST /channels/:id/typing` for `SilentTyping`).
- **Immutable Endpoint Denylist:** Authentication, billing, MFA, and account security endpoints (`/auth/*`, `/users/@me/mfa/*`, `/billing/*`) as well as the `Authorization` header are **never** readable or modifiable by user plugins.

---

## 4. State Mirror (`voxcord-state`)

Because Phoenix lacks inspectable JS Flux stores like Electron/Vencord, `voxcord-state` provides a fast, read-only state mirror for plugins.

### 4.1 Mirrored Entities

| Store | Primary Key | Populated From | Storage Strategy |
|---|---|---|---|
| `messages` | `(channel_id, message_id)` | `MESSAGE_CREATE`, `MESSAGE_UPDATE`, `GET /channels/:id/messages` | In-memory LRU (default 20,000 messages) + optional SQLite (`state.sqlite`) for `MessageLogger` |
| `users` | `user_id` | `READY`, `GUILD_CREATE`, `MESSAGE_CREATE`, `USER_UPDATE` | In-memory LRU (default 10,000 users) |
| `channels` | `channel_id` | `READY`, `GUILD_CREATE`, `CHANNEL_*` | In-memory HashMap |
| `guilds` | `guild_id` | `READY`, `GUILD_*` | In-memory HashMap |
| `voice_states` | `(guild_id, user_id)` | `VOICE_STATE_UPDATE` | In-memory HashMap |
| `current_user` | — | `READY` (stripped of sensitive fields like email/phone/token) | In-memory |

### 4.2 Snowflakes & Memory Bounds
- All Discord Snowflake IDs are stored as `u64` in Rust and exposed strictly as **strings** to JavaScript.
- Bounded memory: the LRU caches are capped by entry count (`StateConfig`: 20,000 messages, 10,000 users by default). A byte budget and a retention policy for the SQLite cache are not implemented.

### 4.3 Future Enhancement (Phase 2/3): Optional Read-Only Local DB Adapters
Strings show `rusqlite-0.40.2` and `rusty-leveldb-4.0.2` inside Phoenix. If historical messages or settings are stored unencrypted in local cache DBs, `voxcord-state` may add an optional read-only adapter — while keeping the protocol-driven state mirror as the primary update-stable source of truth.

---

## 5. Built-in Layer 1 Features & Plugins

`NoTrack` is built into `voxcord-net` (always on unless `--disable-notrack` or `config.toml` turns it off). The built-in plugins are **off by default** and only run once enabled (Discord → Settings → Voxcord → Plugins, or `voxcord plugins enable <id>`):

| Plugin | Layer 1 Mechanism |
|---|---|
| **`MessageLogger`** | Intercepts `MESSAGE_DELETE`, retrieves the original content from `voxcord-state`, and rewrites the event into a marked `MESSAGE_UPDATE` |
| **`SilentTyping`** | Drops outgoing `POST /api/v*/channels/:id/typing` |
| **`LocalNicknames`** | Applies local display nicknames to selected user IDs in incoming messages |
| **`CleanLinks`** | Strips tracking query parameters (`utm_*`, `fbclid`, `gclid`, …) from links in incoming messages |
| **`NoReplyMention`** | Disables the automatic ping when replying (`http:intercept` body modification) |

Planned but not started: `Experiments` (client experiment flags) and `ClientThemeUnlock` (Discord's built-in `client_theme` flags).
