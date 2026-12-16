# Voxcord — Architecture & Development Plan

> **Status:** Phases 0–3 implemented on **macOS ARM64 and Windows x64**; first public release **0.1.0 (Beta)** ships a desktop app with installers. 10-crate Rust workspace: authenticated IPC, Safe Mode, QuickJS plugins (opt-in), TOML theme engine + CSS importer, Mana theme patching (macOS: isolated APFS clone; Windows: in memory), and a native **Voxcord** settings category whose pages are shown via an **embedded panel** (`WKWebView` on macOS, `WebView2` on Windows) seated inside Discord's settings — the approach `main` builds, chosen so the pages can be designed freely as HTML. Cross-platform CI & security audit active.
>
> **Branch:** a fully native, GPUI-rendered settings-content prototype (no `WKWebView`) lives on the `native-settings` branch (see its `docs/recon/phase-3b-native-content.md`); `main` ships the embeddable-panel approach.  
> **Date:** December 15, 2026  
> **Reference Build:** Discord Phoenix `2.0.101321` (macOS ARM64)  
> **Initial Target Platforms:** macOS (ARM64) & Windows (x64) in parallel (Linux architecturally planned)  
> **License:** GPL-3.0

---

## 1. Vision & Goals

**Voxcord** is an open-source client modification for **Discord Phoenix** (Discord's new desktop client written in Rust). The goal is to bring the ecosystem and capabilities of [Vencord](https://github.com/Vendicated/Vencord) — user plugins, themes, privacy protections, and quality-of-life features — to Discord's new native architecture.

### Why Vencord Cannot Be Ported Directly

| Characteristic | Legacy Client (Electron) | Discord Phoenix (Rust) |
|---|---|---|
| Runtime | Chromium + Node.js | Single statically linked Rust binary (~340 MB) |
| UI Framework | React + DOM + CSS | **GPUI** (Zed fork `gpui-pre`) + **Mana** design system (Metal / wgpu) |
| State Layer | Inspectable JS/Flux stores (`MessageStore`, `UserStore`, …) | Compiled Rust state + local SQLite/LevelDB storage |
| Extensibility | Runtime JS bundle & Webpack module patching | No JS engine, no DOM, no CSS; all function symbols stripped |
| Modding Paradigm | Regex patching on JS sources + CSS injection | Native modding (code injection, signature scanning, data/ABI hooks, protocol interception) |

None of Vencord's underlying mechanics (Webpack patching, CSS injection) carry over. Voxcord is therefore architected as a layered native mod loader combining an **update-resilient protocol and state layer**, a **defensively engineered native hook and theme layer**, and a **sandboxed TypeScript/JavaScript plugin runtime** for the community.

---

## 2. Documentation Map

This master plan is the central coordination document. Detailed engineering specifications live in modular documents:

| Area | Document | Scope |
|---|---|---|
| **Architecture** | [architecture/overview.md](architecture/overview.md) | 4-layer model, data flows, IPC protocol, filesystem layout |
| | [architecture/layer-0-loader.md](architecture/layer-0-loader.md) | How Discord is started on Windows and macOS (proxy launch, `--themed` integration), Linux outlook, `exediff` updater safety, Safe Mode, uninstall |
| | [architecture/layer-1-network-state.md](architecture/layer-1-network-state.md) | Proxy vs. in-process hooks, gateway (`zstd`/`zlib`, ETF/Protobuf, `resume_gateway_url`), `voxcord-state`, `NoTrack` |
| | [architecture/layer-2-hooks-themes.md](architecture/layer-2-hooks-themes.md) | Rust ABI realities, ARM64/x64 hooking, runtime scanning & `sigscan`, Mana theme patching, planned Ed25519-signed `offsets.json` |
| | [architecture/ci-and-workflows.md](architecture/ci-and-workflows.md) | GitHub Actions workflows (active: CI matrix, security audit, docs check, installer release; planned: automated offset pipeline) |
| **Specifications** | [specs/plugin-api.md](specs/plugin-api.md) | Manifest, capabilities, `@voxcord/types`, QuickJS worker, timeouts, bundle pipeline |
| | [specs/theme-format.md](specs/theme-format.md) | TOML schema, Mana tokens, CSS variable importer |
| | [specs/security-and-testing.md](specs/security-and-testing.md) | Threat model, token/PII redaction, local CA, planned Ed25519 verification, `voxcord-mock-discord` harness |
| **Recon & Tests** | [recon/phoenix-2.0.101321.md](recon/phoenix-2.0.101321.md) | Complete technical recon report for macOS build `2.0.101321` |
| | [recon/phase-0-runbook.md](recon/phase-0-runbook.md) | Step-by-step experimental runbook & go/no-go criteria for `Exp 0.1`–`Exp 0.5` |
| | [recon/exp-0.1-results.md](recon/exp-0.1-results.md) | Empirical results for `Exp 0.1` (**macOS ARM64 & Windows x64**): `--proxy-server` GO on both platforms, `LIBDISCORD_*` NO-GO |
| | [recon/exp-0.2-results.md](recon/exp-0.2-results.md) | Empirical results for `Exp 0.2` (macOS ARM64): APFS clone + `LC_LOAD_DYLIB` GO, Keychain fallback & Krisp trade-off |
| | [recon/exp-0.4-results.md](recon/exp-0.4-results.md) | Static analysis & `sigscan` results for `Exp 0.4` (macOS ARM64): writable `__DATA` Mana table (`4 × 752` `u32` RGBA), pure data patch GO |
| | [recon/exp-0.5-results.md](recon/exp-0.5-results.md) | Telemetry, anti-tamper & updater audit for `Exp 0.5` (**macOS ARM64 & Windows x64**): canonical `NoTrack` blocklist & `exediff` coexistence |
| | [recon/phase-0-results.md](recon/phase-0-results.md) | **Phase 0 Final Go/No-Go Summary** locking cross-platform architecture for Phase 1 |

---

## 3. Summary of Phoenix Analysis (Build `2.0.101321`, macOS)

Full details are documented in [recon/phoenix-2.0.101321.md](recon/phoenix-2.0.101321.md). Key findings shaping the architecture:

- **Launcher + Versioned Builds:** `/Applications/Discord.app` (~17 MB, Rust/winit `v0.1.3`) downloads and launches versioned Phoenix builds under `~/Library/Application Support/discord/phoenix-<version>/Discord.app`. The `exediff` crate is present in strings, strongly indicating binary delta updates.
- **Monolithic Stripped Binary:** `Contents/MacOS/Discord` is ~340 MB, statically linked, and fully stripped. The UI runs on `gpui-pre` (Metal/wgpu, `taffy`, `accesskit`) and the **Mana** design system (`mana-gpui`, `mana-gpui-tokens`). CEF is bundled strictly for embedded web content (Activities/Apps).
- **Networking & Storage:** Strings show `reqwest`, `tokio-tungstenite`, `rustls` + `rustls-platform-verifier`, `zstd`, `zune-inflate`, `crates/proto`, `rusqlite`, `rusty-leveldb`, and `sentry`/`errmon`.
- **macOS Code Signing:** Hardened Runtime, Developer ID (`53Q6R32WPB`), no `dyld`/library-validation entitlements, and restricted `keychain-access-groups` (covering login tokens and DAVE E2EE persistent keys). `DYLD_INSERT_LIBRARIES` is blocked; ad-hoc re-signing breaks existing Keychain access.
- **Strong Reverse-Engineering Anchors:** ~5,500 first-party `.rs` source paths (`ld_desktop_src/misc/incubator/libdiscord/...`), Rust type names (`gpui::view::ViewElement<...>`), and Mana token strings remain intact in the binary.
- **Proxy & Diagnostic Knobs (verified in `Exp 0.1`):** `LIBDISCORD_API_BASE` / `LIBDISCORD_GATEWAY_URL` are gated behind `libdiscord-dev` in Stable (exit code `78`), and `HTTPS_PROXY` env vars are ignored — **however**, `--proxy-server=http://127.0.0.1:<port>` is natively honored for both REST and Gateway traffic with no certificate pinning (`rustls-platform-verifier`). `DISCORD_DESKTOP_MULTI_INSTANCE=1`, `LIBDISCORD_DATA_DIR`, and `DISCORD_DESKTOP_LOG` also work in Stable.

---

## 4. Architecture Overview: The 4-Layer Model

Voxcord draws a hard boundary between **update-resilient** layers and **build-dependent** layers (see [architecture/overview.md](architecture/overview.md)):

```mermaid
flowchart TD
    subgraph S3["Layer 3: Plugin Runtime, SDK & UI"]
        Plugins["Sandboxed TS/JS Plugins (QuickJS Worker)"]
        SDK["@voxcord/types + Manifest/Capabilities"]
        UI["Voxcord Settings (VOXCORD category + embedded panel inside Discord)"]
    end

    subgraph S2["Layer 2: Native Hooks & Theme Engine"]
        Sigscan["Runtime Scanners + Prologue Verification (signed offsets.json planned)"]
        Hooks["Data / VTable / ABI Hooks (ARM64 + x64)"]
        Themes["Mana Token Overrides & CSS Importer"]
    end

    subgraph S1["Layer 1: Protocol & State Layer"]
        Net["REST & Gateway Interception (ETF/JSON/zstd/resume)"]
        State["voxcord-state (LRU/SQLite State Mirror)"]
        NoTrack["NoTrack & Sentry/Errmon Blocker"]
    end

    subgraph S0["Layer 0: Loader, Installer & Safe Mode"]
        Win["Windows: Proxy Launch / In-Memory DLL (--themed)"]
        Mac["macOS: Proxy Launch / Re-Signed APFS Copy (--themed)"]
        Safe["Safe Mode, Boot Counter & exediff Safety"]
    end

    Phoenix["Discord Phoenix (macOS ARM64 & Windows x64)"]

    S3 <-->|IPC / Bridge| S2
    S3 <-->|Capability-Gated API| S1
    S2 --> S0
    S1 --> S0
    S0 --> Phoenix
```

| Layer | Crates | Core Responsibilities | Update Resilience |
|---|---|---|---|
| **Layer 0** | `voxcord-launcher`, `voxcord-core`, `voxcord-app` | Build discovery (Stable/PTB/Canary), CA trust, launch (proxy / `--themed` integration), Voxcord icon as Discord launcher + background service, `exediff` updater protection, Safe Mode, stop & uninstall | Medium (OS/launcher dependent) |
| **Layer 1** | `voxcord-net`, `voxcord-state` | REST/Gateway interception (`zstd`/`zlib`, ETF/JSON), state mirror, `NoTrack` | **High** (protocol-bound) |
| **Layer 2** | `voxcord-theme`, `voxcord-win-native`, `native/macos`, `voxcord-launcher` (`macos_native.rs`) | Runtime scanning + prologue verification (Ed25519-signed offsets planned), Rust-ABI-safe hooks/data patches, Mana theme patching | **Low** (build-dependent, graceful fallback) |
| **Layer 3** | `voxcord-js`, `voxcord-ui`, `@voxcord/types` | QuickJS worker with timeouts & capabilities, token redaction, in-Discord settings panel backed by a loopback server over authenticated IPC | **High** (owned API boundary) |

### Key Architectural Decisions

1. **Parallel Start on macOS & Windows:**
   - **Windows (x64):** plain `voxcord run` uses the zero-patch `--proxy-server` launch (Layers 1+3). `voxcord run --themed` adds the settings integration and themes: `voxcord_win_native.dll` is loaded from Voxcord's own folder via `CREATE_SUSPENDED` + `LoadLibraryW`, and the Mana catalog is patched in memory — nothing is written into Discord's directory and `Discord.exe` stays untouched on disk (zero `exediff` conflicts). The originally planned `version.dll` proxy was never built.
   - **macOS (ARM64):** Both paths empirically confirmed GO on macOS Stable (`2.0.101321`): (A) **zero-patch proxy launcher** via `--proxy-server=http://127.0.0.1:<port>` + per-user OS-trusted local CA for Layers 1+3 (preserves Discord's signature, Keychain, DAVE, and Krisp), and (B) **isolated APFS clone + `LC_LOAD_DYLIB` + local cert** for full Layers 0–3 native hooks (`Exp 0.2` confirmed clean execution, graceful Login Keychain fallback, auto-disabled updater, and Standard Noise Suppression fallback for Krisp).
2. **Dedicated State Mirror (`voxcord-state`):** Because Phoenix has no inspectable JS Flux stores, `voxcord-state` mirrors key entities (messages, users, channels, guilds) from traffic into a bounded in-memory LRU + optional SQLite store.
3. **Security & Trust (GPL-3.0):**
   - Today, native targets are located by scanning the running build and verified against exact prologue bytes before patching. Remote `offsets.json` files will be **Ed25519-signed** and locally verified before use (planned, Phase 4).
   - Plugins declare explicit capabilities in `manifest.json`; Discord auth tokens and sensitive headers are stripped before reaching plugin APIs or diagnostic logs.
4. **Rust ABI Realism:** Rather than brittle C hooks on arbitrary `extern "Rust"` internal functions, Layer 2 prioritizes **data patches** (e.g., Mana token tables in memory), **vtable/FFI boundaries**, and register-aware trampolines with graceful per-hook fallback.
5. **Offline Testability:** A dedicated **mock Discord server** (`voxcord-mock-discord`, fake REST + fake Gateway with `zlib`/`zstd` + ETF/JSON) tests Layers 1 and 3 deterministically in CI — without risking real Discord accounts.

---

## 5. Repository Structure

```text
voxcord/
├── Cargo.toml                      # Rust workspace (10 crates; macOS ARM64 + Windows x64 + Linux)
├── LICENSE                         # GNU GPL v3.0
├── README.md
├── assets/                         # Banner, icons, app icon
├── docs/                           # Architecture, specifications, recon & runbooks
│   ├── PLAN.md
│   ├── architecture/
│   ├── specs/
│   └── recon/
├── crates/
│   ├── voxcord-core/               # config.toml, Safe Mode boot counter, authenticated IPC
│   ├── voxcord-net/                # Local TLS proxy & protocol pipeline (REST/Gateway/NoTrack)
│   ├── voxcord-state/              # In-memory LRU & SQLite state mirror (messages/users/guilds)
│   ├── voxcord-theme/              # TOML themes, color compiler, CSS importer, Mana catalog patcher
│   ├── voxcord-js/                 # QuickJS worker (rquickjs), capabilities, timeouts, bridge
│   ├── voxcord-ui/                 # Loopback backend + page for the in-Discord settings panel
│   ├── voxcord-launcher/           # `voxcord` CLI: discovery, CA trust, run/stop/uninstall, macOS clone
│   ├── voxcord-win-native/         # Windows: voxcord_win_native.dll (sidebar hook, WebView2 panel, theming)
│   ├── voxcord-app/                # Desktop app + login background service, both driving the CLI
│   └── voxcord-mock-discord/       # Mock REST & Gateway server for automated testing
├── native/
│   └── macos/                      # voxcord_settings.m — settings dylib for Voxcord's copy of Discord
├── packaging/
│   ├── macos/                      # build-dmg.sh → Voxcord.app + DMG
│   └── windows/                    # voxcord.iss (Inno Setup, per-user installer)
├── sdk/
│   └── types/                      # @voxcord/types TypeScript definitions
├── plugins/                        # Built-in plugins (JavaScript, all off by default)
│   ├── clean-links/
│   ├── local-nicknames/
│   ├── message-logger/
│   ├── no-reply-mention/
│   └── silent-typing/
├── themes/                         # Built-in TOML themes (5)
└── tools/
    └── sigscan/                    # Offline Mach-O analyzer (macho_sigscan.py)
```

A plugin SDK CLI (`sdk/cli`), a plugin starter template (`sdk/template`), and the `.vxplugin` package format are planned (Phase 4).

---

## 6. Roadmap & Milestones

### Phase 0: Documentation, Recon & Go/No-Go (DONE)
Full experimental instructions live in [recon/phase-0-runbook.md](recon/phase-0-runbook.md); results in [recon/phase-0-results.md](recon/phase-0-results.md).

- [x] Author complete architecture, specification, workflow, and recon documentation under `docs/`.
- [x] **Exp 0.1 — `LIBDISCORD_*` Environment Variables (macOS & Windows):** Test against a local dummy server (HTTP/HTTPS, WebSocket, TLS/pinning, `resume_gateway_url`, compression & encoding format capture). → `LIBDISCORD_*` NO-GO, `--proxy-server` GO on both platforms.
- [x] **Exp 0.2 — macOS Re-Sign & Dylib Injection:** Test an isolated APFS clone of `phoenix-2.0.101321/Discord.app` with a probe dylib (`LC_LOAD_DYLIB`); record login, Keychain, Voice/DAVE, and crash-handler behavior.
- [x] **Exp 0.3 — Windows Phoenix Recon & Loader Strategy:** Inspect the Windows Phoenix installation (layout, updater, signing, strings). → Proxy launcher chosen; no `version.dll` proxy (the later Windows settings integration loads a DLL from Voxcord's own folder instead).
- [x] **Exp 0.4 — Disassembly PoC & `sigscan`:** Locate Mana token resolution via `.rs` string anchors and build a reproducible `sigscan` prototype.
- [x] **Exp 0.5 — Anti-Tamper, `exediff` & Telemetry Audit:** Check for integrity checks, updater behavior around modified files, and enumerate all Sentry/`errmon`/analytics endpoints.

**Phase 0 Exit Criteria:** Documented results for macOS & Windows, clear transport decision for Layer 1 (proxy vs. in-process), and confirmed injection paths for both platforms.

---

### Phase 1: MVP — Working Core, Data Layer & Plugin Runtime
- [x] Bootstrap Cargo workspace, CI pipelines (macOS + Windows + Linux), and `voxcord-mock-discord`.
- [x] Layer 0 on **Windows** and **macOS** (zero-patch `--proxy-server` launcher per Phase 0 outcome) with **Safe Mode**, boot counter, and multi-channel discovery.
- [x] Layer 1 (`voxcord-net` + `voxcord-state`): REST/Gateway interception (compression/encoding), state mirror, and always-on **`NoTrack`** (analytics & Sentry blocked).
- [x] Layer 3 (`voxcord-js` + `@voxcord/types`): QuickJS worker, manifest capabilities, 25 ms timeout guard, token redaction.
- [ ] `.vxplugin` package loader (plugins currently load from plain `manifest.json` + `index.js` folders).
- [x] Settings UI over authenticated local IPC (plugin toggles, themes, status) — shipped as the in-Discord embedded panel; the separate companion window / standalone browser dashboard was dropped.
- [x] 5 built-in plugins: `MessageLogger`, `SilentTyping`, `LocalNicknames`, `CleanLinks`, `NoReplyMention` — all off by default (opt-in). `NoTrack` ships built into `voxcord-net` instead of as a plugin.
- [ ] `Experiments` and `ClientThemeUnlock` plugins (not started).

**Phase 1 Exit Criteria:** Voxcord runs reliably on macOS and Windows against Phoenix, survives crashes via Safe Mode, and executes custom plugins against both live and mock gateways.

---

### Phase 2: Theme Engine (`voxcord-theme`)
- [ ] Layer 2 infrastructure: Ed25519-signed `offsets.json` + runtime signature verification + graceful degradation. (Today: runtime scanning + prologue verification.)
- [x] Mana token overrides on macOS ARM64 (catalog patch in the isolated APFS clone) and Windows x64 (catalog patch in memory).
- [x] Voxcord theme format (TOML) and validation.
- [ ] Full token catalog document.
- [x] Vencord/BetterDiscord CSS variable importer (`.theme.css` → `.toml`).
- [x] Theme manager in the settings panel (apply restarts Discord with the new colors).
- [ ] Live reload via filesystem watcher and a token inspector.

**Phase 2 Exit Criteria:** Arbitrary color palettes apply across the Phoenix UI via TOML or imported `.theme.css` on both platforms.

---

### Phase 3: Native UI Integration
- [x] Dedicated **Voxcord** section (`Voxcord`, `Plugins`, `Themes`) injected into Discord Phoenix's User Settings sidebar above `Log Out` on both **macOS ARM64** and **Windows x64** (hooked `Vec<SidebarListEntry>::push`, dynamically resolved via Mach-O / PE64 scanners), with its own native Discord icons (Sparkles, PuzzlePiece, PaintbrushThin). The icon index is verified against anchor rows of the running build, with a fallback to a borrowed icon.
- [x] Embedded Voxcord settings pages via a `WKWebView` panel on macOS (isolated APFS clone) and an owned borderless Edge `WebView2` host on Windows x64 (`crates/voxcord-win-native`, loaded via `CREATE_SUSPENDED` + `LoadLibraryW` with zero disk modification to `Discord.exe` and in-memory RAM Mana theming). **`main` approach** — pages are designed as HTML for full control.
- [x] **Runtime modal auto-detection (macOS):** the panel captures its own Discord window (via `CGWindowListCreateImage` — no Screen Recording permission needed) and locates the settings card by its dimmed backdrop, so it fits the content area **exactly on any window size / resolution**, tracks live window resizing (suppressing false-close during the transient GPUI re-layout), and hides only on a real modal close (backdrop/ESC/navigation). No hard-coded, per-screen geometry. (Windows computes the panel rect from the window size with calibrated constants.)
- [x] **Auto-theme the embedded panel:** the UI server resolves the active theme's Mana tokens and injects a `--dc-*` palette override into the served HTML, so the panel matches the themed Discord (works for every built-in theme via per-var token fallbacks; stock look when no theme is applied). Panel content background now equals Discord's settings content background to the pixel.
- [x] **Exact content-area fit:** the sidebar column is a fixed ~256pt width (measured constant across sizes), not scaled — the panel no longer overlaps the sidebar on smaller windows.
- [x] **Native-looking frame:** Discord-matched scrollbar (thin `#66676f` thumb, seamless gutter), rounded right corners like the modal card, and a header bar (page title + working close "X" that sends Escape to Discord) with a divider; content scrolls below it so the scrollbar starts under the divider, as on Discord's own pages. (Discord's native header keeps showing the last real page title for our injected category, so the panel draws its own.)
- [x] **Correct sidebar selection:** the clicked Voxcord row highlights immediately (synthetic hover round-trip makes GPUI re-render the sidebar), and Discord's previously selected category is un-highlighted while a Voxcord page is shown. For a category with sub-pages (an expanded `tag 5` group such as "Account") the hook pushes only the group's own header row, unselected, and disposes of the rest via Discord's own `drop_in_place::<SidebarListEntry>` (prologue-verified), so no leaks and no double free. Clicking that row still navigates natively.
- [x] Voxcord overview page: live metrics as **KPI cards** (only the metrics; Plugins and Themes are not repeated there and live on their own pages). A 6-column grid with two wide headline cards (NoTrack blocked, cached messages) and three network cards (HTTP intercepted, gateway events, events modified). Each card has an accent icon chip and thousands separators. The card surface derives from the theme palette, and narrow panes fall back to two cards per row.
- [ ] Polish the embedded page designs (plugins, themes, settings) to read fully Discord-native.
- [ ] Declarative plugin UI API: context menu items, chat bar buttons, custom badges.
- [ ] (Research, `native-settings` branch) fully GPUI-native content: Discord renders the Voxcord pages itself, with click-to-toggle plugins and click-to-apply themes. Parked due to update fragility.

---

### Phase 4: Automation & Ecosystem
- [ ] **Automated Offset CI:** Detects new Phoenix builds (Stable, PTB, Canary; macOS + Windows + Linux) → runs `tools/sigscan` → verifies unique hits → publishes Ed25519-signed `offsets.json` automatically loaded by clients.
- [x] **Desktop App & Installers (0.1.0 Beta):** `voxcord-app` with one-click **Patch Discord** / **Repair** / **Remove** and the Voxcord icon as Discord's launcher, a login background service (`voxcord-app --background`) for starts and updates; macOS DMG and per-user Windows installer; `voxcord uninstall [--purge]`.
- [x] **Self-update:** the background service checks GitHub Releases every 6 h and installs newer versions while no Voxcord session runs; the installer is verified against `SHA256SUMS.txt`. The app shows available updates and can turn automatic updates off. Plugin and theme settings are also in the app (Plugins / Themes tabs), so Voxcord stays usable when a new Discord build is not supported yet.
- [ ] **Installer follow-ups:** code signing / notarization, and signing the release checksums (Ed25519) so updates are verified against a key embedded in the app rather than only against GitHub.
- [ ] **Community Ecosystem:** Curated plugin & theme registry, developer documentation, and `@voxcord/cli` for building and packaging user plugins.

---

## 7. Risks & Mitigations

| Risk | Severity | Mitigation |
|---|---|---|
| **Rapid Phoenix update cadence** (build `101321`) | High | Decouple Layer 1 from binary layouts; graceful degradation on unknown builds; automated offset CI |
| **Delta updater (`exediff`) broken by binary patching** | High | Windows: original `.exe` untouched (proxy launch; `--themed` patches only in memory); macOS: isolated APFS clone or proxy launcher instead of in-place patching |
| **Rust ABI instability for native hooks** | High | Prefer data/vtable/FFI hooks over brittle `extern "Rust"` function hooks; mandatory byte verification before patching |
| **Security: malicious plugins / compromised offsets** | High | Prologue verification before every patch; Ed25519 signatures on `offsets.json` (planned); manifest capabilities; opt-in plugins; strict token redaction across APIs and logs |
| **Crash telemetry leaks to Discord** | High | `NoTrack` (blocking `/science`, Sentry, `errmon`) active by default; Safe Mode after failed starts |
| **Discord ToS / account bans** | Medium–High | Strict policy prohibiting selfbots & user automation (aligned with Vencord); strictly client-side enhancements |
| **Legal boundaries** | Medium | Never distribute Discord binaries, assets, or code; local-only patching; clean-room implementation; GPL-3.0 *(Note: Interoperability reverse-engineering exemptions exist in jurisdictions such as the EU Software Directive / § 69e UrhG — this is not legal advice.)* |

---

## 8. Locked Decisions

- **License:** **GNU GPL v3.0** (matching Vencord — maximum transparency and community trust for a client mod).
- **Initial Platforms:** **macOS (ARM64) and Windows (x64) in parallel** (Linux designed in from day one).
- **Execution Order:** Complete modular documentation first, execute Phase 0 experiments next, then begin Phase 1 implementation.

---

## 9. References

- [Discord Support: Trying Discord Phoenix with Nitro Early Access](https://support.discord.com/hc/en-us/articles/45653406599575)
- [Vencord (GitHub)](https://github.com/Vendicated/Vencord)
- [Basic Tutorials: Discord Phoenix Launches](https://basic-tutorials.com/news/discord-phoenix-launches-heres-how-to-activate-the-new-rust-client/)
- [Mantbyte: Project Phoenix, Rust and GPUI](https://mantbyte.github.io/tech/2026/11/19/discord-project-phoenix-rust-gpui.html)
- [RustCord: Discord Rust client guide](https://rustcord.net/guides/discord-rust-client/)
- [TweakTown: Discord rolls out Phoenix](https://www.tweaktown.com/news/115248/discord-starts-rolling-out-its-rust-based-phoenix-client-promising-lower-ram-and-cpu-usage/index.html)
