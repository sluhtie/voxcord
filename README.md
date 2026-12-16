<div align="center">

<a href="https://github.com/sluhtie/voxcord">
  <img src="assets/banner.svg" alt="Voxcord — Native client mod, plugins & Mana themes for Discord Phoenix" width="100%">
</a>

<br/>

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0-6366F1?style=for-the-badge" alt="License: GPL-3.0"></a>
  <a href="https://github.com/sluhtie/voxcord/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/sluhtie/voxcord/ci.yml?branch=main&style=for-the-badge&label=Rust%20CI" alt="Rust CI"></a>
  <a href="https://github.com/sluhtie/voxcord/actions/workflows/security-audit.yml"><img src="https://img.shields.io/github/actions/workflow/status/sluhtie/voxcord/security-audit.yml?branch=main&style=for-the-badge&label=Security%20Audit" alt="Security Audit CI"></a>
  <a href="https://github.com/sluhtie/voxcord/actions/workflows/docs-check.yml"><img src="https://img.shields.io/github/actions/workflow/status/sluhtie/voxcord/docs-check.yml?branch=main&style=for-the-badge&label=Docs%20%26%20Hygiene" alt="Docs & Hygiene CI"></a>
  <img src="https://img.shields.io/badge/Platforms-macOS%20%7C%20Windows-1E293B?style=for-the-badge" alt="Platforms: macOS | Windows">
</p>

<p>
  <strong>A native open-source client mod for Discord Phoenix (Rust &amp; GPUI).</strong><br/>
  Sandboxed plugins, Mana design themes, privacy protection, and update resilience — inspired by <a href="https://github.com/Vendicated/Vencord">Vencord</a>, architected from scratch for Discord's native desktop client.
</p>

<p>
  <a href="#install-beta"><strong>Install</strong></a> ·
  <a href="#build-from-source--cli"><strong>Build from Source</strong></a> ·
  <a href="docs/PLAN.md"><strong>Master Plan</strong></a> ·
  <a href="docs/architecture/overview.md"><strong>Architecture</strong></a> ·
  <a href="docs/specs/plugin-api.md"><strong>Plugin API</strong></a>
</p>

</div>

> [!IMPORTANT]
> **Voxcord is discontinued and this repository is archived.** It gets no more updates, so it will stop working as Discord updates its native client.
>
> If you're looking for a client mod for Discord Phoenix, use **[Sunbird](https://github.com/sunbird-tools/sunbird)** ([sunbird.tools](https://sunbird.tools/)). It is actively maintained, runs on Windows, macOS, Linux, Android and iOS, and has a plugin catalog and themes that can restyle Discord's elements, not just its colors.
>
> **Already using Voxcord?** Open the Voxcord app and click **Settings → Remove**. That stops Voxcord and removes its background service, its certificate (and the system's trust in it) and Voxcord's copy of Discord. On Windows it also restores your Discord shortcuts. Tick the checkbox to delete your Voxcord settings too. Then delete the app: on macOS, move Voxcord from Applications to the Trash and remove it under **System Settings → Privacy & Security → Full Disk Access**; on Windows, use **Settings → Apps → Installed apps → Voxcord → Uninstall**.
>
> The code stays available under the GPL-3.0 for reference.

---

## Why Voxcord?

With **Discord Phoenix**, Discord is replacing Electron, the Chromium DOM, CSS, and React with a single statically linked **Rust binary** powered by **GPUI** (Zed fork) and the **Mana** design system. Existing Electron client mods like Vencord cannot be ported directly.

**Voxcord** solves this through a strict separation between update-resilient protocol layers and native hooking layers:

| Pillar | Voxcord Approach |
|---|---|
| **Update-Resilient Data Layer** | Protocol-level REST & Gateway interception (`zlib`/`zstd`, ETF/JSON) through a local proxy, backed by a lightweight state mirror (`voxcord-state`) and always-on `NoTrack` — decoupled from binary layouts. |
| **Sandboxed Plugins** | Embedded **QuickJS** runtime with `@voxcord/types` typings, declarative manifest capabilities, a 25 ms watchdog budget, and strict token redaction. Plugins are **opt-in** (all off by default). End users do not need Node.js installed. |
| **Mana Themes Without CSS** | Declarative **TOML theme format** targeting Mana design tokens, one-click apply from Discord's own settings (Discord restarts with the new colors), and a built-in **CSS variable importer** for existing Vencord and BetterDiscord themes. |
| **Security & Crash Resilience** | The original Discord installation is never modified. Native hook targets are found by scanning the running Discord build and verified against exact bytes before anything is patched (Ed25519-signed offset feeds are planned for Phase 4). Automatic **Safe Mode** after 3 failed starts, per-user local CA, **macOS (Apple Silicon)** & **Windows (x64)** in parallel. |

---

## Install (Beta)

> **Voxcord 0.1.0 is a beta.** The installers are not code-signed yet, so your OS warns on first launch (see step 2). Client modifications violate Discord's Terms of Service — use Voxcord at your own risk.

**Requirements:** Discord's new native desktop client (**Phoenix**) installed, and a Mac with **Apple Silicon** or a **Windows x64** PC. On Linux only the command-line tool is available (see [Build from Source](#build-from-source--cli)).

1. **Download** the installer from [GitHub Releases](https://github.com/sluhtie/voxcord/releases):
   - **macOS:** `Voxcord-<version>-macos-arm64.dmg` — open it and drag **Voxcord** into **Applications**. Do this *before* patching: Voxcord's background service must point to the app's final location.
   - **Windows:** `Voxcord-Setup-<version>-windows-x64.exe` — run it. Setup installs for your user account only (no administrator rights) into `%LOCALAPPDATA%\Programs\Voxcord` and adds a **Voxcord** entry to the Start menu.
2. **First launch of the unsigned beta:**
   - **macOS:** open Voxcord once. When macOS blocks it, go to **System Settings → Privacy & Security** and click **Open Anyway**.
   - **Windows:** if SmartScreen appears, click **More info → Run anyway**.
   - **macOS, if Voxcord shows "Allow access to Discord":** newer macOS versions protect Discord's data folder, so Voxcord needs **Full Disk Access** to start Discord with your account. Click **Open Settings**, turn on **Voxcord** (or click **+** and choose it in Applications) and choose **Quit & Reopen** if macOS asks. Voxcord only reads Discord's folder. Voxcord releases are always signed with the same (self-signed) certificate, so macOS keeps this permission across Voxcord updates.
3. Open **Voxcord** and click **Patch Discord** (one time). Voxcord creates a certificate on your computer and asks your OS to trust it for your user account (macOS asks for your password or Touch ID; Windows shows a security warning you confirm). The certificate is unique to your computer and never leaves it. You can close the Voxcord app afterwards.
4. **Start Discord:**
   - **Windows:** open Discord as usual — from the Start menu, desktop, Windows startup, or the Voxcord icon. **Patch Discord** routes your Discord shortcuts and startup entry through Voxcord (keeping Discord's icon) so Discord always starts directly with Voxcord (no double launch, no restart).
   - **macOS:** open Discord with the **Voxcord** icon (keep it in your Dock: right-click → **Options → Keep in Dock**). It starts Discord directly with Voxcord. Discord opened from its own icon runs without Voxcord; the Voxcord app then offers **Restart with Voxcord**. To start Discord with Voxcord at login, turn on **Settings → Open Discord when I log in** in the app (and turn off Discord's own autostart). Clicking the Voxcord icon while Discord runs with Voxcord opens the Voxcord window.
5. In Discord, open **Settings** and scroll down the sidebar to the **Voxcord** section (**Voxcord**, **Plugins**, **Themes**). All plugins start **off** — turn on the ones you want under **Plugins**. Applying a theme under **Themes** restarts Discord with the new colors. The same **Plugins** and **Themes** settings are also in the Voxcord app itself, so they stay available even when a brand-new Discord version doesn't show the Voxcord section yet.

**Updates**

Voxcord keeps itself up to date. Its background service checks GitHub Releases every few hours and installs a newer version automatically while Discord isn't running through Voxcord. The installer is verified against the release's `SHA256SUMS.txt` before it runs. You can turn this off in the app under **Settings → Automatic updates**, which also shows when an update is available and lets you install it right away. When Discord updates itself, Voxcord adapts on the next start. If Voxcord doesn't support that Discord version yet, Discord still starts with Voxcord's privacy features and plugins (the app then shows *Voxcord is active (limited)*) until a Voxcord update arrives.

**How it works**

- Patching installs a small, invisible Voxcord background service that starts when you log in (macOS: a LaunchAgent `dev.voxcord.agent`; Windows: a "Voxcord" entry in your user's startup programs). It starts Discord with Voxcord when you click the Voxcord icon and installs Voxcord updates. It never closes a running Discord by itself: Discord counts a start that is interrupted as failed, and after a few of those it switches back to its previous desktop client. If that already happened, Voxcord switches Discord back to the new client the next time it starts it.
- Your Discord installation is never modified:
  - **macOS:** Voxcord runs Discord from its own copy of the app. The first time, macOS may ask for your login password so this copy can use your saved Discord sign-in (choose **Always Allow**). Krisp noise suppression falls back to Discord's standard noise suppression in this copy. Because Voxcord starts this copy, macOS asks for Discord's permissions in **Voxcord's** name: microphone, camera, screen recording for Go Live, and keyboard input monitoring for push-to-talk and global keybinds. Allow what you'd allow Discord.
  - **Windows:** the in-Discord integration uses `voxcord_win_native.dll`, which ships with Voxcord. Discord's program binaries stay untouched; **Patch Discord** only updates your per-user Discord shortcuts (Start menu, desktop, taskbar) and startup entry (`HKCU\...\Run\Discord`) to launch through Voxcord, backed up in `win_launch_backup.json` and automatically maintained across Discord updates without restarting Discord.

**Repair & Remove**

- Something not working? Open the Voxcord app and click **Settings → Repair** — it re-applies everything (certificate trust, background service, Windows Discord shortcuts/startup, and, on macOS, Voxcord's copy of Discord).
- To go back to plain Discord, open the Voxcord app and click **Settings → Remove**. This stops Voxcord and removes the background service, the certificate trust, restores all original Discord shortcuts and startup entries on Windows, and removes Voxcord's copy of Discord on macOS; tick the checkbox to also delete your Voxcord settings. Discord is back to normal.
- Then delete the app itself: on **macOS**, drag **Voxcord** from Applications to the Trash; on **Windows**, use **Settings → Apps → Installed apps → Voxcord → Uninstall** (the uninstaller also runs the removal, but keeps your Voxcord settings unless you deleted them with **Remove**).

---

## Build from Source & CLI

For developers and for Linux. Everything the app does is available through the `voxcord` command-line tool.

**Prerequisites:** a stable Rust toolchain; on macOS the Xcode Command Line Tools (`clang` builds the in-Discord settings library); on Windows the MSVC toolchain.

```bash
# 1. Offline test suite (unit + mock-Discord E2E tests — no Discord account needed)
cargo test --workspace

# 2. Check your Discord install, config, certificate trust, and plugins
cargo run --bin voxcord -- doctor

# 3. One-time: create the per-machine CA and let your OS trust it (undo with `ca uninstall`)
cargo run --bin voxcord -- ca install

# 4. Windows only: build the in-Discord integration DLL that `run --themed` loads
cargo build -p voxcord-win-native

# 5. Plugins are off by default — enable the ones you want
cargo run --bin voxcord -- plugins list
cargo run --bin voxcord -- plugins enable dev.voxcord.silent-typing

# 6. Pick a theme (5 built-in) or import a Vencord/BetterDiscord .theme.css
cargo run --bin voxcord -- themes list
cargo run --bin voxcord -- themes use voxcord-obsidian
cargo run --bin voxcord -- themes import path/to/your.theme.css -o themes/your-theme.toml

# 7. Run Discord through Voxcord: settings inside Discord + the active theme (macOS & Windows)
cargo run --bin voxcord -- run --themed    # add --quit-running-discord to restart an open Discord
#    Plain `run` = proxy, NoTrack and plugins only, with the unmodified, officially signed Discord.

# 8. While running, and to clean up
cargo run --bin voxcord -- status
cargo run --bin voxcord -- stop
cargo run --bin voxcord -- uninstall       # --purge also deletes config and data
```

Run these from the repository root so the built-in `plugins/` and `themes/` are found. The desktop app is built with `cargo build --bin voxcord --bin voxcord-app` (it drives the `voxcord` binary next to it; `voxcord-app --background` is the background service that **Patch Discord** registers). Installers are produced by [`packaging/macos/build-dmg.sh`](packaging/macos/build-dmg.sh) and [`packaging/windows/voxcord.iss`](packaging/windows/voxcord.iss).

<details>
<summary><strong>CLI reference</strong></summary>

| Command | Purpose |
|---|---|
| `voxcord doctor [--channel <c>] [--plugins-dir <dir>] [--json]` | Discord install, config, CA, session and plugin overview |
| `voxcord ca install` / `ca status [--json]` / `ca uninstall` | Create the CA and make the OS trust it / check / remove the trust |
| `voxcord ca init` / `ca path` | Only create the CA / print its path |
| `voxcord config init` / `config show` | Write the default `config.toml` / print the active config |
| `voxcord plugins [list] [--plugins-dir <dir>]` | List plugins, their state and capabilities |
| `voxcord plugins enable <id>` / `plugins disable <id>` | Toggle a plugin (applied live to a running session) |
| `voxcord themes list` / `themes use <id>` | List themes / select the active theme |
| `voxcord themes apply [<id or file>] [--channel <c>] [--single-variant]` | Apply a theme now (macOS: rebuilds Voxcord's copy of Discord) |
| `voxcord themes validate <file>` / `themes import <css> [-o <out>]` | Check a `.toml` theme / convert a `.theme.css` |
| `voxcord run [--themed] [--quit-running-discord] [--channel <c>] [--port <p>] [--plugins-dir <dir>] [--no-launch] [--disable-notrack] [--phoenix-bin <path>]` | Start Voxcord and Discord |
| `voxcord status` / `voxcord stop` | Query / stop a running session |
| `voxcord uninstall [--purge]` | Stop, remove the CA trust and Voxcord's copy of Discord (`--purge`: also config and data) |

Environment: `VOXCORD_SAFE_MODE=1` forces Safe Mode, `RUST_LOG` controls logging, `VOXCORD_SIGN_IDENTITY` picks the macOS code-signing identity for Voxcord's copy of Discord.

**Where Voxcord keeps its files:** macOS `~/Library/Application Support/dev.voxcord.Voxcord/`; Windows `%APPDATA%\voxcord\Voxcord\config\` (config) and `%LOCALAPPDATA%\voxcord\Voxcord\data\` (everything else); Linux `~/.config/voxcord/` and `~/.local/share/voxcord/`.

</details>

---

## Architecture at a Glance

| Layer | Crates | Status | Responsibilities |
|---|---|---|---|
| **0 · Core & Launcher** | [`voxcord-core`](crates/voxcord-core), [`voxcord-launcher`](crates/voxcord-launcher) | **Implemented** | Multi-channel Phoenix discovery (macOS & Windows), `config.toml` persistence, Safe Mode boot counter (`boot.lock`), authenticated local JSON-RPC IPC (`ipc.token`), per-machine CA with OS trust (`ca install`), zero-patch `--proxy-server` launch, `stop` / `uninstall` |
| **1 · Network & State** | [`voxcord-net`](crates/voxcord-net), [`voxcord-state`](crates/voxcord-state) | **Implemented** | Local TLS proxy (`127.0.0.1`), `NoTrack` (`/science`, `/metrics/v2`, Sentry, Cloudflare K2), `zstd-stream`/`zlib-stream` + JSON/ETF codecs, LRU/SQLite state mirror |
| **2 · Theme Engine & Scanners** | [`voxcord-theme`](crates/voxcord-theme), [`themes/`](themes), [`tools/sigscan`](tools/sigscan/macho_sigscan.py) | **Implemented** | TOML theme schema v1, hex/`rgb()`/`hsl()` → `0xRRGGBBAA` compiler, Vencord/BetterDiscord `.theme.css` importer, 5 built-in themes (`voxcord-obsidian`, `catppuccin-mocha`, `dracula`, `nord`, `rose-pine`), safe exact-length Mana catalog patcher (macOS: Voxcord's isolated APFS copy of Discord; Windows: in memory — original `Discord.app` / `Discord.exe` never modified), runtime Mach-O ARM64 & PE64 x64 scanners |
| **3 · Plugin Runtime, UI & Native Settings** | [`voxcord-js`](crates/voxcord-js), [`voxcord-ui`](crates/voxcord-ui), [`native/macos`](native/macos/voxcord_settings.m), [`voxcord-win-native`](crates/voxcord-win-native), [`voxcord-mock-discord`](crates/voxcord-mock-discord), [`sdk/types`](sdk/types/index.d.ts), [`plugins/`](plugins) | **Implemented** | Sandboxed QuickJS worker (`32 MiB` heap, `25 ms` watchdog, circuit breaker, capability checks, `ctx.storage`, live toggle, `eval` disabled), native **Voxcord** category in Discord's settings sidebar (`Voxcord`, `Plugins`, `Themes`, each with its own native icon) + in-window panel (`WKWebView` on macOS, Edge `WebView2` on Windows, backed by a loopback-only token-authenticated `voxcord-ui` server), 5 built-in plugins (`MessageLogger`, `SilentTyping`, `LocalNicknames`, `CleanLinks`, `NoReplyMention`), all **off by default**, offline E2E harness |
| **App & Packaging** | [`voxcord-app`](crates/voxcord-app), [`packaging/`](packaging) | **Beta** | Desktop app that drives the `voxcord` CLI: health checklist, one-click **Patch Discord** / **Repair** / **Remove**, live metrics; the Voxcord icon starts Discord with Voxcord (background service for starts at login and updates); macOS DMG and per-user Windows installer |

---

## Documentation

Voxcord follows a **docs-first workflow** — architecture, threat modeling, and feasibility experiments are specified before writing production code:

### Master Plan & Overview
- **[docs/PLAN.md](docs/PLAN.md)** — Vision, 4-layer architecture, repository layout, 5-phase roadmap, and risk matrix.

### Architecture
- **[docs/architecture/overview.md](docs/architecture/overview.md)** — Runtime topology, IPC contract, and filesystem layout.
- **[docs/architecture/layer-0-loader.md](docs/architecture/layer-0-loader.md)** — How Voxcord starts Discord on macOS and Windows, updater coexistence, Safe Mode, and uninstall.
- **[docs/architecture/layer-1-network-state.md](docs/architecture/layer-1-network-state.md)** — Local proxy, gateway compression/encoding, `voxcord-state`, and `NoTrack`.
- **[docs/architecture/layer-2-hooks-themes.md](docs/architecture/layer-2-hooks-themes.md)** — Rust ABI realities, runtime scanning & hooks (ARM64 & x64), Mana theme patching, and the planned signed offset database.
- **[docs/architecture/ci-and-workflows.md](docs/architecture/ci-and-workflows.md)** — GitHub Actions workflows (active: CI, security audit, docs check, release; planned: offset pipeline).

### Specifications
- **[docs/specs/plugin-api.md](docs/specs/plugin-api.md)** — Plugin package format, `manifest.json`, capabilities, `@voxcord/types`, QuickJS limits, and what is implemented today.
- **[docs/specs/theme-format.md](docs/specs/theme-format.md)** — TOML theme schema, Mana tokens, and CSS variable importer.
- **[docs/specs/security-and-testing.md](docs/specs/security-and-testing.md)** — Threat model, token/PII redaction, and `voxcord-mock-discord` test harness.

### Reverse Engineering & Phase 0 Results
- **[docs/recon/phase-0-results.md](docs/recon/phase-0-results.md)** — Final Phase 0 Go/No-Go Summary locking the cross-platform architecture.
- **[docs/recon/phoenix-2.0.101321.md](docs/recon/phoenix-2.0.101321.md)** — Technical recon report of reference build `phoenix-2.0.101321`.
- **[docs/recon/exp-0.1-results.md](docs/recon/exp-0.1-results.md)** — macOS & Windows `--proxy-server` + `rustls-platform-verifier` parity results.
- **[docs/recon/exp-0.2-results.md](docs/recon/exp-0.2-results.md)** — macOS APFS clone + `LC_LOAD_DYLIB` + Keychain/Krisp findings.
- **[docs/recon/exp-0.4-results.md](docs/recon/exp-0.4-results.md)** — Mana theme table layout (`4 × 752` `u32` RGBA) & Mach-O `sigscan` prototype.
- **[docs/recon/exp-0.5-results.md](docs/recon/exp-0.5-results.md)** — Canonical `NoTrack` telemetry blocklist & `exediff` updater audit (macOS & Windows).
- **[docs/recon/phase-0-runbook.md](docs/recon/phase-0-runbook.md)** — Step-by-step experimental runbook (`Exp 0.1`–`Exp 0.5`).

---

## Roadmap

- [x] **Phase 0 — Architecture, Recon & Feasibility (`Exp 0.1`–`0.5`):** Modular docs, cross-platform `--proxy-server` parity (macOS + Windows), macOS APFS clone PoC, Mana theme table layout & `sigscan`, canonical `NoTrack` telemetry audit.
- [x] **Phase 1a — Core Rust Workspace & Plugin Runtime:** `voxcord-state` (LRU + SQLite), `voxcord-net` (TLS proxy, `NoTrack`, `zstd`/`zlib`, JSON/ETF), `voxcord-js` (sandboxed QuickJS worker, capabilities, 25 ms watchdog, circuit breaker, `ctx.storage`, live plugin toggle), `voxcord-launcher` CLI, `voxcord-mock-discord` E2E suite, 4 built-in plugins (`MessageLogger`, `SilentTyping`, `LocalNicknames`, `CleanLinks`), cross-platform Rust CI (`macos-15`, `windows-latest`, `ubuntu-latest`) & `security-audit` workflow.
- [x] **Phase 1b — Config Persistence, Safe Mode, Authenticated IPC & Settings Backend:** `voxcord-core` (`config.toml`, `boot.lock` Safe Mode guard, per-session bearer-authenticated JSON-RPC IPC, `voxcord status`, live `plugins enable/disable`), and `voxcord-ui` (local-only authenticated settings backend with live metrics, plugin toggles & CSS-to-TOML importer — originally a standalone browser dashboard, now served only to the in-Discord settings panel).
- [x] **Phase 2a — Theme Engine & CSS Importer:** `voxcord-theme` (TOML schema v1, `#RGB`/`rgb()`/`hsl()` → packed `0xRRGGBBAA` compiler, Vencord/BetterDiscord `.theme.css` variable importer, sample themes under `themes/`).
- [x] **Phase 2b — Theme Application & Release Pipeline:** Verified against live Discord Phoenix (`phoenix-2.0.101321`), theme discovery, theme manager + CSS saver (in the settings panel), zero-`unsafe` exact-length embedded Mana JSON catalog patcher on isolated macOS APFS clones, `NoReplyMention` plugin (`http:intercept` body modification), and an automated release workflow.
- [x] **Phase 3 (macOS & Windows Native Settings Integration):** Parity across **macOS ARM64** (`native/macos/voxcord_settings.m` + `WKWebView`) and **Windows x64** (`crates/voxcord-win-native` + Edge `WebView2`). Both platforms inject the native **Voxcord** category (`Voxcord`, `Plugins`, `Themes`, each with verified native Discord icons) into Discord Phoenix's live GPUI User Settings sidebar above `Log Out`. `Vec<SidebarListEntry>::push` is found by scanning the running build (`us-logout` string → code reference) on both platforms; `drop_in_place::<SidebarListEntry>` (used to prevent double highlights) is scanned on Windows and prologue-verified at a build-specific address on macOS. On macOS, Discord runs from an isolated APFS clone; on Windows, `voxcord_win_native.dll` loads via `CREATE_SUSPENDED` + `LoadLibraryW` from Voxcord's own directory and patches the Mana theme catalog in RAM before `main()` runs — leaving `Discord.exe` untouched on disk. Both platforms auto-theme the embedded panel to match the active Mana theme and support switching between native rows, `Escape`, and the embedded close button.
- [x] **Desktop App & Installers (0.1.0 Beta):** `voxcord-app` (one-click **Patch Discord**, **Repair**, **Remove**, live metrics) as Discord's launcher (the Voxcord icon starts Discord with Voxcord) plus a background service, `voxcord ca install` / `stop` / `uninstall`, macOS DMG and per-user Windows installer built by the release workflow (draft pre-release with `SHA256SUMS`).

> **Branch note:** a fully **native, GPUI-rendered** settings-content prototype (no `WKWebView` — Discord's own renderer draws the Voxcord pages, with click-to-toggle plugins and click-to-apply themes) lives on the [`native-settings`](https://github.com/sluhtie/voxcord/tree/native-settings) branch, with its own `docs/recon/phase-3b-native-content.md`. It is parked as a research track; `main` ships the embeddable-panel approach.

- [ ] **Phase 4 — Automation & Ecosystem:** Automated Ed25519-signed offset pipeline, code-signed installers with auto-update, and a community plugin & theme registry.

---

## Contributing, Security & Legal Notice

- **Contributing:** See [CONTRIBUTING.md](CONTRIBUTING.md).
- **Security Vulnerabilities:** Please report privately — see [SECURITY.md](SECURITY.md).
- **Terms of Service:** Client modifications violate Discord's Terms of Service. Voxcord strictly rejects selfbot, automation, or API abuse features and focuses exclusively on client-side enhancements.
- **No Proprietary Files:** This repository does not contain or distribute any Discord binaries, assets, or proprietary code. All modifications are performed strictly locally on the user's machine.

---

<div align="center">
  <sub>Licensed under the <a href="LICENSE">GNU General Public License v3.0 (GPL-3.0)</a> · Not affiliated with Discord Inc.</sub>
</div>
