# Recon Report: Discord Phoenix `2.0.101321` (macOS ARM64)

> **Analysis Date:** December 15, 2026  
> **Method:** Read-only inspection of a locally installed macOS build (`ls`, `PlistBuddy`, `file`, `otool`, `codesign`, `nm`, `strings`) — no binary modifications, no redistribution of Discord files.  
> **Note:** Phoenix is in Nitro Early Access with frequent builds. Re-verify all findings against the latest build before relying on specific details.

---

## 1. Installation & Launcher Layout

### 1.1 Launcher (`/Applications/Discord.app`)
- **Size:** ~17 MB (`CFBundleVersion = 0.0.427`)
- **Role:** Bootstrap launcher and updater responsible for fetching and launching the active Discord version (Electron or Phoenix).
- **`Contents/Resources/launcher.conf`:**
  ```toml
  channel = "stable"
  executable = "Discord"
  version = "0.1.3"
  ```
- **`Contents/Helpers/updater_bootstrap` (~12 MB):** Rust binary (`winit-0.30.13`, `accesskit_winit`, `tokio-1.51.1`, `clap-2.34.0`).

### 1.2 Active Phoenix Build
- **Path:** `~/Library/Application Support/discord/phoenix-2.0.101321/Discord.app`
- **Total Bundle Size:** ~797 MB
- **Bundle ID:** `com.hnc.Discord` (`CFBundleShortVersionString = 2.0.101321`, `LSMinimumSystemVersion = 13.0`)
- **Running Processes:**
  - `Discord` (~415 MB RSS during active use)
  - `Discord Helper (Crash Handler)` (~4 MB RSS)
- **Additional Storage Path:** `~/Library/Application Support/com.discord.libdiscord.storage.discord/` (contains `secrets.lock`).

---

## 2. Bundle Contents & Linked Components

### 2.1 Main Binary (`Contents/MacOS/Discord`)
- **Size:** 340,215,984 bytes (~340 MB)
- **Format:** Statically linked, completely **stripped** Rust binary (no local symbol table via `nm -U`).
- **System Frameworks (`otool -L`):** `Metal`, `QuartzCore`, `CoreText`, `IOSurface`, `VideoToolbox`, `AudioToolbox`, `Security`, `Network`, `CFNetwork`, `UserNotifications`, `IOKit`, `ColorSync`, `libc++.1.dylib`.

### 2.2 Bundled Frameworks (`Contents/Frameworks/`)
- `Chromium Embedded Framework.framework` + 4 helper apps (`GPU`, `Plugin`, `Renderer`, `Helper`) — used strictly for embedded web content / Activities (`discord-desktop-cef`), **not** for the primary UI.
- `libdiscord_media_core.dylib` (~48 MB) — Voice/Video media engine.
- `libdiscord_app_intents.dylib` (~144 KB)
- `libdiscord_webauthn_signals.dylib` (~75 KB)

---

## 3. Identified Tech Stack (String Analysis)

From ~1.1M strings in the main binary, ~295 third-party crates and ~5,583 first-party `.rs` source paths were extracted:

### 3.1 UI & Rendering
- **GPUI Fork:** `gpui-pre` / `desktop/vendor/gpui-base` (Zed editor UI framework), rendered via **Metal** (`wgpu-30.0.1`, `taffy-0.15.1`, `tiny-skia-0.12.0`, `resvg`/`usvg-0.50.0`, `accesskit-0.25.2`).
- **Design System ("Mana"):** `mana-gpui`, `mana-gpui-tokens` (`mana_gpui_tokens::tokens::Elevation`, `mana_gpui_tokens::density::Density`).
- **No JS Engine in Main UI:** No embedded V8, QuickJS, Hermes, Lua, Rhai, or Wasmtime runtime in the main process.

### 3.2 Networking, Compression, Storage & Telemetry
- **HTTP / WebSocket / TLS:** `reqwest-0.12.28` & `0.13.5`, `tokio-1.54.1`, `tokio-tungstenite-0.30.0`, `rustls-0.23.46`, `rustls-platform-verifier-0.7.1`, `web-transport-proto-0.2.8`.
- **Compression & Serialization:** `zstd-0.14.3`, `zune-inflate-0.2.54`, `serde-1.0.229`, `serde_json-1.0.154`, first-party `crates/proto`.
- **Local Storage:** `rusqlite-0.40.2`, `rusty-leveldb-4.0.2`.
- **Updater / Diffing:** First-party `crates/exediff`, `discord_updater/updater_client`.
- **Crash & Error Monitoring:** `sentry-0.49.5`, `minidumper-0.10.1`, first-party `crates/errmon`, `crates/crash`, `crates/analytics`.

### 3.3 First-Party Module Layout (Sample of ~5,500 `.rs` Paths)
Root prefix: `ld_desktop_src/misc/incubator/libdiscord/`
- `desktop/` (~3,625 files): e.g., `discord-desktop-chat-model`, `discord-desktop-message-row`, `discord-desktop-markup`, `discord-desktop-user-settings`, `discord-desktop-devtools`, `mana-gpui-tokens`, `vendor/gpui-base`.
- `crates/` (~1,752 files): e.g., `gateway`, `experiments`, `analytics`, `auth`, `identity`, `proto`, `ops-chat`, `search`, `exediff`, `errmon`, `crash`, `net-trace`, `runtime-modules`.
- `media_engine/` (~84 files): audio/video components, `Krisp`.

---

## 4. Code Signing & Security (macOS)

- **Authority / TeamIdentifier:** Discord Developer ID (`53Q6R32WPB`).
- **Flags:** **Hardened Runtime** enabled.
- **Entitlements:**
  - No `com.apple.security.cs.allow-dyld-environment-variables`.
  - No `com.apple.security.cs.disable-library-validation`.
  - Restricted `keychain-access-groups` (login token and persistent DAVE E2EE keys).
- **Implication:** `DYLD_INSERT_LIBRARIES` is ignored by macOS; ad-hoc re-signing breaks access to Discord's existing Keychain entries (to be tested in `Exp 0.2`).

---

## 5. Observed Environment Variables & Notable Anchors

### 5.1 Environment Variables (Untested in Stable)
- **Networking / Endpoints:** `LIBDISCORD_API_BASE`, `LIBDISCORD_GATEWAY_URL`, `LIBDISCORD_WEB_ORIGIN`, `LIBDISCORD_ENV`, `LIBDISCORD_REMOTE_AUTH_URL`, `LIBDISCORD_RTC_LATENCY_URL`
- **Tracing / Diagnostics:** `LIBDISCORD_NET_WATCH`, `LIBDISCORD_NET_CAPTURE_AT_LAUNCH`, `DISCORD_DESKTOP_CDP_SOCKET`, `DISCORD_DESKTOP_LOG`, `DISCORD_DESKTOP_SPAN_FILTER`
- **Misc:** `DISCORD_HOOK_DIR`, `DISCORD_USER_DATA_DIR`, `LIBDISCORD_ACCESS_TOKEN`, `DISCORD_DEBUG_OVERLAY`

### 5.2 Theme & Devtools Anchors
- **Devtools:** `discord_desktop_devtools::ui::devtools::sidebar::DevToolsSidebar`, `discord_desktop_devtools::nav::bug_reporter::picker::ElementPick`, `panels::appearance_randomizer`.
- **Theme Strings:** `client_theme`, `custom_user_theme`, `gradient_theme`, `theme_preset`.
- **Sample Semantic Token Names:** `background-hover`, `background-active`, `background-secondary`, `text-hover`, `text-active`, `text-muted`, `text-primary`, `text-secondary`, `interactive-muted`, `header-primary`.

---

## 6. Open Questions Handed Off to Phase 0

1. Does Stable Phoenix actually honor `LIBDISCORD_API_BASE` and `LIBDISCORD_GATEWAY_URL`, and does it allow `http://127.0.0.1` / `ws://127.0.0.1`?
2. Which encoding (`json` / `etf` / `protobuf`) and compression (`zlib-stream` / `zstd-stream`) does Phoenix negotiate on the Gateway?
3. How does macOS Phoenix behave after local re-signing (with a persistent local certificate) regarding login, Keychain, and Voice/DAVE?
4. What does the Windows Phoenix build (`phoenix-<ver>` on Windows x64) look like (DLL imports, signing, updater)?
5. How does `mana-gpui-tokens` store color values in memory (static table vs. dynamic resolver function)?
