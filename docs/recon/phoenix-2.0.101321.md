# Recon-Bericht: Discord Phoenix `2.0.101321` (macOS ARM64)

> **Datum der Analyse:** 15. Dezember 2026  
> **Methode:** Rein lesende Inspektion der lokal installierten App (`ls`, `PlistBuddy`, `file`, `otool`, `codesign`, `nm`, `strings`) — keine Modifikation, keine Distribution von Binaries.  
> **Hinweis:** Phoenix befindet sich im Nitro-Frühzugriff mit sehr häufigen Builds. Alle Details sind vor Verwendung gegen den jeweils aktuellen Build erneut zu verifizieren.

---

## 1. Installations- & Launcher-Aufbau

### 1.1 Launcher (`/Applications/Discord.app`)
- **Größe:** ~17 MB (`CFBundleVersion = 0.0.427`)
- **Funktion:** Reiner Bootstrap-Launcher / Updater, der die jeweils aktive Discord-Version (Electron oder Phoenix) startet.
- **`Contents/Resources/launcher.conf`:**
  ```toml
  channel = "stable"
  executable = "Discord"
  version = "0.1.3"
  ```
- **`Contents/Helpers/updater_bootstrap` (~12 MB):** Rust-Binary (u. a. `winit-0.30.13`, `accesskit_winit`, `tokio-1.51.1`, `clap-2.34.0`).

### 1.2 Aktiver Phoenix-Build
- **Pfad:** `~/Library/Application Support/discord/phoenix-2.0.101321/Discord.app`
- **Gesamtgröße Bundle:** ~797 MB
- **Bundle-ID:** `com.hnc.Discord` (`CFBundleShortVersionString = 2.0.101321`, `LSMinimumSystemVersion = 13.0`)
- **Laufende Prozesse:**
  - `Discord` (~415 MB RSS im Betrieb)
  - `Discord Helper (Crash Handler)` (~4 MB RSS)
- **Zusätzlicher Speicherpfad:** `~/Library/Application Support/com.discord.libdiscord.storage.discord/` (u. a. `secrets.lock`).

---

## 2. Bundle-Inhalt & gelinkte Komponenten

### 2.1 Hauptbinary (`Contents/MacOS/Discord`)
- **Größe:** 340.215.984 Bytes (~340 MB)
- **Typ:** Statisch gelinkte, vollständig **gestrippte** Rust-Binary (keine Symbol-Tabelle via `nm -U`).
- **System-Frameworks (`otool -L`):** `Metal`, `QuartzCore`, `CoreText`, `IOSurface`, `VideoToolbox`, `AudioToolbox`, `Security`, `Network`, `CFNetwork`, `UserNotifications`, `IOKit`, `ColorSync`, `libc++.1.dylib`.

### 2.2 Bundled Frameworks (`Contents/Frameworks/`)
- `Chromium Embedded Framework.framework` + 4 Helper-Apps (`GPU`, `Plugin`, `Renderer`, `Helper`) — genutzt für Embedded Web / Activities (`discord-desktop-cef`), **nicht** für die Haupt-UI.
- `libdiscord_media_core.dylib` (~48 MB) — Voice/Video/Media-Engine.
- `libdiscord_app_intents.dylib` (~144 KB)
- `libdiscord_webauthn_signals.dylib` (~75 KB)

---

## 3. Identifizierter Tech-Stack (aus String-Analyse)

Aus rund 1,1 Mio. Strings in der Hauptbinary ließen sich ~295 Drittanbieter-Crates und ~5.583 First-Party-`.rs`-Pfade extrahieren:

### 3.1 UI & Rendering
- **GPUI-Fork:** `gpui-pre` / `desktop/vendor/gpui-base` (Zed-Editor UI-Framework), gerendert via **Metal** (`wgpu-30.0.1`, `taffy-0.15.1`, `tiny-skia-0.12.0`, `resvg`/`usvg-0.50.0`, `accesskit-0.25.2`).
- **Design-System „Mana“:** `mana-gpui`, `mana-gpui-tokens` (`mana_gpui_tokens::tokens::Elevation`, `mana_gpui_tokens::density::Density`).
- **Kein JS-Runtime in der Haupt-UI:** Keine eingebettete V8/QuickJS/Hermes/Lua/Rhai/Wasmtime-Engine im Hauptprozess.

### 3.2 Netzwerk, Kompression, Persistenz & Telemetrie
- **HTTP / WebSocket / TLS:** `reqwest-0.12.28` & `0.13.5`, `tokio-1.54.1`, `tokio-tungstenite-0.30.0`, `rustls-0.23.46`, `rustls-platform-verifier-0.7.1`, `web-transport-proto-0.2.8`.
- **Kompression & Serialisierung:** `zstd-0.14.3`, `zune-inflate-0.2.54`, `serde-1.0.229`, `serde_json-1.0.154`, First-Party `crates/proto`.
- **Lokale Persistenz:** `rusqlite-0.40.2`, `rusty-leveldb-4.0.2`.
- **Updater / Diffing:** First-Party `crates/exediff`, `discord_updater/updater_client`.
- **Crash- & Error-Monitoring:** `sentry-0.49.5`, `minidumper-0.10.1`, First-Party `crates/errmon`, `crates/crash`, `crates/analytics`.

### 3.3 First-Party-Modulstruktur (Auszug aus ~5.500 `.rs`-Pfaden)
Hauptwurzel: `ld_desktop_src/misc/incubator/libdiscord/`
- `desktop/` (~3.625 Dateien): u. a. `discord-desktop-chat-model`, `discord-desktop-message-row`, `discord-desktop-markup`, `discord-desktop-user-settings`, `discord-desktop-devtools`, `mana-gpui-tokens`, `vendor/gpui-base`.
- `crates/` (~1.752 Dateien): u. a. `gateway`, `experiments`, `analytics`, `auth`, `identity`, `proto`, `ops-chat`, `search`, `exediff`, `errmon`, `crash`, `net-trace`, `runtime-modules`.
- `media_engine/` (~84 Dateien): Audio/Video-Komponenten, `Krisp`.

---

## 4. Code-Signing & Sicherheit (macOS)

- **Authority / TeamIdentifier:** Discord Developer ID (`53Q6R32WPB`).
- **Flags:** **Hardened Runtime** aktiv.
- **Entitlements:**
  - Kein `com.apple.security.cs.allow-dyld-environment-variables`.
  - Kein `com.apple.security.cs.disable-library-validation`.
  - Restriktive `keychain-access-groups` (inkl. Login-Token und persistenter DAVE-E2EE-Schlüssel).
- **Konsequenz:** `DYLD_INSERT_LIBRARIES` wird vom Kernel ignoriert; einfaches Ad-hoc-Resigning bricht Zugriff auf bestehende Discord-Keychain-Einträge (Details in `Exp 0.2` zu testen).

---

## 5. Gefundene Umgebungsvariablen & Interessante Strings

### 5.1 Umgebungsvariablen (im Stable-Build noch ungetestet!)
- **Netzwerk / Endpunkte:** `LIBDISCORD_API_BASE`, `LIBDISCORD_GATEWAY_URL`, `LIBDISCORD_WEB_ORIGIN`, `LIBDISCORD_ENV`, `LIBDISCORD_REMOTE_AUTH_URL`, `LIBDISCORD_RTC_LATENCY_URL`
- **Netzwerk-Trace / Debug:** `LIBDISCORD_NET_WATCH`, `LIBDISCORD_NET_CAPTURE_AT_LAUNCH`, `DISCORD_DESKTOP_CDP_SOCKET`, `DISCORD_DESKTOP_LOG`, `DISCORD_DESKTOP_SPAN_FILTER`
- **Sonstiges:** `DISCORD_HOOK_DIR`, `DISCORD_USER_DATA_DIR`, `LIBDISCORD_ACCESS_TOKEN`, `DISCORD_DEBUG_OVERLAY`

### 5.2 Theme- & Devtools-Anker
- **Devtools:** `discord_desktop_devtools::ui::devtools::sidebar::DevToolsSidebar`, `discord_desktop_devtools::nav::bug_reporter::picker::ElementPick`, `panels::appearance_randomizer`.
- **Theme-Strings:** `client_theme`, `custom_user_theme`, `gradient_theme`, `theme_preset`.
- **Gefundene semantische Token-Namen (Beispiele):** `background-hover`, `background-active`, `background-secondary`, `text-hover`, `text-active`, `text-muted`, `text-primary`, `text-secondary`, `interactive-muted`, `header-primary`.

---

## 6. Offene Fragen (übergeben an Phase 0)

1. Wertet der Stable-Build `LIBDISCORD_API_BASE` und `LIBDISCORD_GATEWAY_URL` tatsächlich aus — und akzeptiert er `http://127.0.0.1` / `ws://127.0.0.1`?
2. Welches Encoding (`json` / `etf` / `protobuf`) und welche Kompression (`zlib-stream` / `zstd-stream`) nutzt Phoenix am Gateway?
3. Wie verhält sich macOS Phoenix nach lokalem Resigning (mit eigenem lokalem Zertifikat) bzgl. Login, Keychain und Voice/DAVE?
4. Wie ist das Windows-Pendant (`phoenix-<ver>` auf Windows x64) exakt aufgebaut (DLL-Imports, Signing, Updater)?
5. Wie speichert `mana-gpui-tokens` Farbwerte im Speicher (statische Tabelle vs. dynamischer Resolver)?
