# Experiment 0.5 Results: Telemetry, Anti-Tamper & Updater Audit

> **Date:** December 15, 2026  
> **Target Build:** Discord Phoenix `2.0.101321` (`sha=5738c3cb341ccc1627c2b0a4b3d43728f0d813f7`)  
> **Platforms Audited:** **macOS ARM64** (`aarch64-apple-darwin`) **AND Windows x64** (`x86_64-pc-windows-msvc`) — **Full Cross-Platform Parity Confirmed**  
> **Method:** Strictly read-only inspection of binary strings, embedded route/source paths, crash helper binary, and launcher/packaging config files (`launcher_settings.toml`, `discord-packaging.json`).

---

## 1. Canonical Phase 1 `NoTrack` Blocklist (macOS + Windows)

Phoenix embeds rich client analytics, field telemetry, and crash-reporting pipelines across both platforms (`209` analytics/crash `.rs` modules identified in `libdiscord`). To ensure user privacy and prevent crash/stack-trace leakage, **`NoTrack` is enabled by default in Layer 1 (`voxcord-net`)** and intercepts the following endpoints locally with valid HTTP success responses (avoiding client retry storms):

| Category | Host / Route Pattern | Local Synthetic Response | Confirmed On |
|---|---|---|---|
| **Client Analytics** | `POST https://discord.com/api/v*/science` (`routes/science.rs`) | `204 No Content` | macOS + Windows |
| **Client Metrics v2** | `POST https://discord.com/api/v*/metrics/v2` (and `/metrics`) | `204 No Content` | macOS + Windows |
| **Sentry Crash & Error Ingest** | `POST https://*.ingest.us.sentry.io/*` (`o64374.ingest.us.sentry.io`) & `*.sentry.io` | `200 OK` `{"id":"00000000000000000000000000000000"}` | macOS + Windows |
| **Cloudflare K2 Telemetry Pipeline** | `POST https://*.k2.cloudflarestorage.com/produce` *(RTC/device/engine telemetry & crash feed)* | `200 OK` `{}` | macOS + Windows |
| **Debug Log Uploads** *(opt-in toggle, blocked by default)* | `POST https://discord.com/api/v*/debug-logs/*` (`routes/debug_logs.rs`) | `204 No Content` | macOS + Windows |

> **Critical New Discovery:** Without this audit, `*.k2.cloudflarestorage.com/produce` (a Cloudflare K2/R2 telemetry ingestion endpoint carrying `desktop-macos` / `desktop-windows` device, engine, and RTC telemetry) would have been missed by a traditional Electron-era `/science` + Sentry-only blocklist.

### Crash Handler (`Discord Helper (Crash Handler)`)
- On macOS (`~7.35 MB`) and Windows (`Discord Helper (Crash Handler).exe`), the helper communicates with the main process over local IPC (`crash-reporter`, `errmon_fp`, `sentry_event_id`) and uploads crash reports through Sentry / `errmon`.
- Because `voxcord-net` intercepts Sentry and Cloudflare K2 endpoints cleanly when Phoenix runs via `--proxy-server`, crash payloads from modded sessions are prevented from leaving the device.

---

## 2. Anti-Tamper & Code-Signature Check Inventory

Read-only inspection of `phoenix-2.0.101321` revealed:

| Check Type | Present in `2.0.101321`? | Observed Behavior |
|---|---|---|
| **Anti-Debug (`PT_DENY_ATTACH`, `P_TRACED`)** | **No** (`0` occurrences) | No anti-debugger traps observed on macOS. |
| **Self-Terminating Integrity Check** | **No** | No binary self-check causing crashes or forced exits. |
| **Krisp Host Signature Check (`SecStaticCodeCheckValidity` / `krisp::host_check`)** | **Yes** (inside media core) | Verifies official Discord Developer ID (`53Q6R32WPB` on macOS). Under **Proxy Mode (`--proxy-server`)**, the binary stays untouched and **Krisp works natively**. Under **macOS APFS Clone Mode (Path B)**, Krisp cleanly falls back to Standard Noise Suppression without crashing. |

---

## 3. Updater (`exediff`) & Distribution Coexistence

### 3.1 Verified Configuration Files
- **Windows (`%LOCALAPPDATA%\Discord\launcher_settings.toml`):**
  ```toml
  distribution = "phoenix"
  ```
  Allows `voxcord-installer` / launcher to cleanly detect whether the user has Phoenix or Electron active (and respect switching back to Electron).
- **Windows (`%LOCALAPPDATA%\Discord\phoenix-<ver>\discord-packaging.json`):**
  Declares `"channel": "stable"`, `"platform": "win"`, `"runtime_executable": "Discord.exe"`, `"helpers"` (`Discord Helper (Crash Handler).exe`, `discord_media.exe`), and SHA-256 `"preserved"` file hashes.
- **macOS (`/Applications/Discord.app/Contents/Resources/launcher.conf`):**
  Declares `channel = "stable"`, `executable = "Discord"`, `version = "0.1.3"`.
- **Both Platforms:** Update feed is `https://updates.discord.com/`, backed by local SQLite `installer.db` and `exediff` binary delta patches (`exediff-prefetch`).

### 3.2 Coexistence Rules (Locked for Phase 1)
1. **Zero In-Place Modifications (macOS + Windows Proxy Mode):** Because `--proxy-server` launches the **unmodified** Phoenix executable from its latest `phoenix-<ver>` folder, Discord's `exediff` delta updates continue working identically to stock Discord. Voxcord's launcher automatically selects the highest semver `phoenix-*` directory on each launch.
2. **macOS APFS Clone Isolation (Path B, Phase 2):** Running an APFS clone from outside `~/Library/Application Support/discord/` causes Phoenix to automatically set `install=standalone` and disable its internal updater (`updater on=false`), leaving the official Discord installation completely untouched for `exediff`.
3. **Never Block `updates.discord.com` by Default:** Allowing official Discord updates ensures security patches and protocol compatibility stay current (an opt-in "pause updates" option may be considered later).

---

## 4. Bonus Cross-Platform Verification (Mana Theme Catalog Parity)
Read-only verification on Windows `phoenix-2.0.101321\Discord.exe` confirmed **100% parity** with macOS for the embedded Mana theme catalog:
- **4 built-in themes:** `dark`, `light`, `midnight`, `darker`
- **Token counts per theme (identical on macOS & Windows):**
  - `colors`: **752**
  - `shadows`: **16**
  - `high_contrast`: **205**
