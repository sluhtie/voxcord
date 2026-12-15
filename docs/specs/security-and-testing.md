# Specification: Security, Threat Model & Testing Strategy

**Scope:** All layers (0–3), CI/offset distribution, plugin ecosystem, and development testing.

---

## 1. Threat Model

Because a client mod executes with the same user privileges as Discord, security flaws can immediately cause severe impact (account takeover via token theft, arbitrary code execution, or account suspension).

| Threat | Attack Vector | Mandatory Voxcord Control |
|---|---|---|
| **1. RCE via tampered `offsets.json`** | Compromised update server or MITM supplies malicious patch addresses | **Ed25519 signature verification** against a compiled-in public key + build SHA-256 match + mandatory local `verify_bytes` and section-bounds checks |
| **2. Token stealers in third-party plugins** | Malicious user plugin reads auth headers, `READY` payloads, or logs and exfiltrates them | Strict capability model; auth/billing/MFA endpoints & `Authorization` headers are inaccessible to plugins; automatic **token redaction** across APIs and logs; `network:external` restricted to explicit host allowlists |
| **3. Telemetry / crash leakage to Discord** | Voxcord-triggered fault uploads stack traces mentioning `libvoxcord` to Sentry/`errmon` | `NoTrack` blocks `/science`, `/metrics`, Sentry & `errmon` by default; `catch_unwind` at every FFI boundary |
| **4. Local IPC hijacking** | Another local process on a multi-user machine sends commands to `voxcord-core` | Unix socket mode `0600` or Windows named pipe with user-SID DACL + ephemeral 256-bit session token (`ipc.token`) |
| **5. Account bans from selfbot behavior** | Plugins automate messaging, mass DMs, API scraping, or abusive actions | Strict project/store policy (aligned with Vencord): no automation/selfbot APIs in SDK, rate-limit compliance, client-side enhancements only |
| **6. Boot-loop lockout after update/bug** | Broken hook or plugin crashes Discord immediately on launch | Automatic Safe Mode after 2 failed launches (`boot.lock`), `Shift` hotkey override, `VOXCORD_DISABLE=1`, per-hook graceful degradation |

---

## 2. Token & PII Redaction Rules

All output written to log files, IPC log streams, diagnostic bundles, and every payload crossing into `voxcord-js` passes through a centralized **redaction filter**:

- **Always redacted (replaced with `[REDACTED]`):**
  - HTTP headers: `Authorization`, `Cookie`, `Set-Cookie`, `X-Discord-MFA-Authorization`.
  - Discord token patterns (Base64 user-ID + timestamp + HMAC token shapes and `mfa.*` tokens).
  - Sensitive fields in `READY` payloads exposed to plugins (`user.email`, `user.phone`, `analytics_token`).
- **Diagnostic Support Bundles (`diagnostics.exportBundle`):** Include only Voxcord version, Phoenix build version & SHA-256, OS/architecture, hook states, enabled plugin IDs (no private plugin storage), and redacted logs.

---

## 3. Cryptographic Signing Pipeline for `offsets.json`

1. **Key Management:** The Ed25519 signing private key lives exclusively inside a protected CI release environment (GitHub Environment Secret with required review gate). The corresponding public key is compiled into `voxcord-core`.
2. **Key Rotation:** `voxcord-core` embeds a keyset indexed by key ID (`kid`), enabling planned key rotation without breaking existing installations.
3. **Offline & Failure Handling:** If the offset server is unreachable, Voxcord uses the last locally verified `offsets.json` from `Voxcord/offsets/`. If signature verification fails, the downloaded file is discarded and a security warning is surfaced in `voxcord-ui`.

---

## 4. Testing Strategy (Zero Risk to Real Discord Accounts)

We never run automated CI tests against real Discord accounts or live servers. Quality assurance is structured across **four tiers**:

### Tier 1: Unit & Property Tests (Rust & TypeScript)
- `voxcord-net`: Round-trip tests for `zlib-stream` and `zstd-stream` (including dropped, modified, and injected frames without stream corruption), ETF codec (explicitly testing 64-bit Snowflake precision), and `resume_gateway_url` rewriting.
- `voxcord-state`: LRU eviction, SQLite persistence, and redaction filters.
- `voxcord-theme`: TOML parser, color conversion, `[palette]` cycle detection, and CSS importer fixtures.
- `voxcord-js`: Capability enforcement (`PermissionError`), 25 ms watchdog interruption, circuit breaker, and heap memory limits.

### Tier 2: `voxcord-mock-discord` (Deterministic Integration Harness)
A lightweight local Rust server (`crates/voxcord-mock-discord`) simulating both Discord REST and Gateway protocols:
- Supports `encoding=json` & `encoding=etf`, `compress=zlib-stream` & `compress=zstd-stream`, `HELLO`/`IDENTIFY`/`READY` (including `resume_gateway_url`), `HEARTBEAT`, `RESUME`, `MESSAGE_CREATE`, `MESSAGE_DELETE`, `MESSAGE_UPDATE`, `/science`, and `/channels/:id/typing`.
- **Used for:**
  1. Phase 0 (`Exp 0.1`): Direct test target for the real Phoenix client launched with `LIBDISCORD_*`.
  2. CI (Phase 1+): Fully automated offline end-to-end tests for `NoTrack`, `MessageLogger`, `SilentTyping`, `voxcord-state`, and QuickJS plugins.

### Tier 3: Offline `sigscan` & Hook Backend Tests
- `tools/sigscan` and the hook backend are tested in GitHub Actions against tiny synthetic Rust test binaries compiled on macOS ARM64 and Windows x64, validating XRef resolution, byte verification, trampoline relocation, and `catch_unwind` isolation.
- Genuine Discord binaries are **never** committed to the repository or uploaded to public CI artifacts.

### Tier 4: Pre-Release Manual Smoke Checklist (macOS & Windows)
- [ ] Clean Phoenix launch with Voxcord (Stable).
- [ ] Login and session persistence across restarts.
- [ ] Voice call + DAVE E2EE working cleanly.
- [ ] `NoTrack` verified (0 successful `/science` or Sentry uploads in proxy logs).
- [ ] Safe Mode triggers cleanly (`Shift` hotkey + simulated double crash).
- [ ] Theme live reload works without stalls or flicker.
- [ ] Uninstaller leaves a clean, update-capable Discord installation.
