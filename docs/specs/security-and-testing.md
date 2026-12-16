# Specification: Security, Threat Model & Testing Strategy

**Scope:** All layers (0–3), CI/offset distribution, plugin ecosystem, and development testing.

---

## 1. Threat Model

Because a client mod executes with the same user privileges as Discord, security flaws can immediately cause severe impact (account takeover via token theft, arbitrary code execution, or account suspension).

| Threat | Attack Vector | Mandatory Voxcord Control |
|---|---|---|
| **1. Patching the wrong code** | A new Discord build moves functions; today's scanners (or, later, a tampered remote `offsets.json`) point at the wrong address | Today: no remote offsets; targets are found by scanning the installed build and patched **only after an exact prologue-byte match**. Planned with the offset feed: **Ed25519 signature verification** against a compiled-in public key + build SHA-256 match + section-bounds checks |
| **2. Token stealers in third-party plugins** | Malicious user plugin reads auth headers, `READY` payloads, or logs and exfiltrates them | Strict capability model; auth/billing/MFA endpoints & `Authorization` headers are inaccessible to plugins; automatic **token redaction** across APIs and logs; `network:external` restricted to explicit host allowlists |
| **3. Telemetry / crash leakage to Discord** | Voxcord-triggered fault uploads stack traces mentioning `libvoxcord` to Sentry/`errmon` | `NoTrack` blocks `/science`, `/metrics`, Sentry & `errmon` by default; Rust panics are caught at the Windows DLL entry point (`catch_unwind`) |
| **4. Local IPC / panel hijacking** | Another local process sends commands to the running Voxcord session or its settings-panel server | IPC bound to `127.0.0.1` only + fresh 256-bit session token in `ipc.token` (`0600` on Unix), constant-time comparison; the panel server (`127.0.0.1:18445`) requires a per-session `X-Voxcord-Token` embedded only in the panel page, and serves nothing outside the embedded panel |
| **5. Local CA misuse** | The per-machine CA private key (`<data_dir>/certs/ca.key`) is copied and used to intercept the user's TLS traffic | CA is unique per machine, trusted for the current user only (never machine-wide), only added through the OS consent prompt (`voxcord ca install`), and removed with `voxcord ca uninstall` / `voxcord uninstall` |
| **6. Account bans from selfbot behavior** | Plugins automate messaging, mass DMs, API scraping, or abusive actions | Strict project/store policy (aligned with Vencord): no automation/selfbot APIs in SDK, rate-limit compliance, client-side enhancements only |
| **7. Boot-loop lockout after update/bug** | Broken hook or plugin crashes on launch | Automatic Safe Mode after 3 failed starts (`boot.lock`), `VOXCORD_SAFE_MODE=1` override, prologue checks that skip a hook on mismatch, plugins off by default, and starting Discord without Voxcord always works (its files are never modified) |

---

## 2. Token & PII Redaction Rules

Log output and every payload crossing into `voxcord-js` pass through a centralized **redaction filter**:

- **Always redacted (replaced with `[REDACTED]`):**
  - HTTP headers: `Authorization`, `Cookie`, `Set-Cookie`, `X-Discord-MFA-Authorization`.
  - Discord token patterns (Base64 user-ID + timestamp + HMAC token shapes and `mfa.*` tokens).
  - Sensitive fields in `READY` payloads exposed to plugins (`user.email`, `user.phone`, `analytics_token`).
- **Diagnostic Support Bundles (planned, `diagnostics.exportBundle`):** will include only Voxcord version, Phoenix build version & SHA-256, OS/architecture, hook states, enabled plugin IDs (no private plugin storage), and redacted logs. Until then, `voxcord doctor` prints a token-free summary for bug reports.

---

## 3. Cryptographic Signing Pipeline for `offsets.json` (Planned, Phase 4)

> Not implemented yet — Voxcord currently loads no remote offsets (see threat 1).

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
  - CI: fully automated offline end-to-end tests for `NoTrack`, `MessageLogger`, `SilentTyping`, `voxcord-state`, and QuickJS plugins. (It was also planned as a Phase 0 target for Phoenix via `LIBDISCORD_*`, which Stable builds reject — see [Exp 0.1](../recon/exp-0.1-results.md).)

### Tier 3: Offline Scanner & Hook Backend Tests
- **Today:** the Windows PE64 scanner (`voxcord-win-native/src/pe_scan.rs`) and the Mana catalog patcher are unit-tested against synthetic in-memory buffers in CI.
- **Planned:** tests of the Mach-O scanner and both hook backends against tiny synthetic test binaries compiled on macOS ARM64 and Windows x64 (XRef resolution, byte verification, trampoline relocation).
- Genuine Discord binaries are **never** committed to the repository or uploaded to public CI artifacts.

### Tier 4: Pre-Release Manual Smoke Checklist (macOS & Windows)
- [ ] Fresh install from the DMG / Setup.exe, **Patch Discord**, then the Voxcord icon starts Discord with Voxcord (Stable); Discord's own icon starts it without Voxcord and never triggers Discord's boot fallback.
- [ ] Login and session persistence across restarts.
- [ ] Voice call + DAVE E2EE working cleanly.
- [ ] `NoTrack` verified (0 successful `/science` or Sentry uploads in proxy logs).
- [ ] Safe Mode triggers cleanly (3 failed starts or `VOXCORD_SAFE_MODE=1`).
- [ ] Applying a theme from Settings → Voxcord → Themes restarts Discord with the new colors; **Reset** restores stock colors.
- [ ] **Remove** / the Windows uninstaller leaves a clean, update-capable Discord (no certificate trust, no background service, no Voxcord copy of Discord).
