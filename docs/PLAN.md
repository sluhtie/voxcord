# Voxcord — Architecture & Development Plan

> **Status:** Phases 0–3 implemented (macOS). 8-crate Rust workspace, authenticated IPC, Safe Mode, QuickJS plugins, TOML theme engine + CSS importer, isolated APFS clone + Mana theme applier, and a native **VOXCORD** settings category whose pages are shown via an **embedded panel (`WKWebView`)** seated inside Discord's settings — the approach `main` builds, chosen so the pages can be designed freely as HTML. Cross-platform CI & security audit active.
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
| | [architecture/layer-0-loader.md](architecture/layer-0-loader.md) | Windows DLL proxy, macOS proxy/dylib paths, Linux `LD_PRELOAD`, `exediff` updater safety, Safe Mode |
| | [architecture/layer-1-network-state.md](architecture/layer-1-network-state.md) | Proxy vs. in-process hooks, gateway (`zstd`/`zlib`, ETF/Protobuf, `resume_gateway_url`), `voxcord-state`, `NoTrack` |
| | [architecture/layer-2-hooks-themes.md](architecture/layer-2-hooks-themes.md) | Rust ABI realities, ARM64/x64 hooking, `sigscan`, Ed25519-signed `offsets.json`, Mana themes |
| | [architecture/ci-and-workflows.md](architecture/ci-and-workflows.md) | Planned GitHub Actions workflows (macOS/Windows CI matrix, security audits, releases, automated offset pipeline) |
| **Specifications** | [specs/plugin-api.md](specs/plugin-api.md) | Manifest, capabilities, `@voxcord/types`, QuickJS worker, timeouts, bundle pipeline |
| | [specs/theme-format.md](specs/theme-format.md) | TOML/JSON schema, Mana tokens, CSS variable importer, live reload |
| | [specs/security-and-testing.md](specs/security-and-testing.md) | Threat model, token/PII redaction, Ed25519 verification, `voxcord-mock-discord` harness |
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
        Sigscan["Signed offsets.json (Ed25519) + Runtime Verifier"]
        Hooks["Data / VTable / ABI Hooks (ARM64 + x64)"]
        Themes["Mana Token Overrides & CSS Importer"]
    end

    subgraph S1["Layer 1: Protocol & State Layer"]
        Net["REST & Gateway Interception (ETF/JSON/zstd/resume)"]
        State["voxcord-state (LRU/SQLite State Mirror)"]
        NoTrack["NoTrack & Sentry/Errmon Blocker"]
    end

    subgraph S0["Layer 0: Loader, Installer & Safe Mode"]
        Win["Windows: DLL Proxy (version.dll)"]
        Mac["macOS: Proxy Launcher / Re-Signed Copy"]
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
| **Layer 0** | `voxcord-installer`, `voxcord-loader` | Build discovery (Stable/PTB/Canary), injection/launch, `exediff` updater protection, Safe Mode | Medium (OS/launcher dependent) |
| **Layer 1** | `voxcord-net`, `voxcord-state` | REST/Gateway interception (`zstd`/`zlib`, ETF/JSON/Protobuf, `resume_gateway_url`), state mirror, `NoTrack` | **High** (protocol-bound) |
| **Layer 2** | `voxcord-core`, `voxcord-theme` | Ed25519-signed offsets, runtime byte verification, Rust-ABI-safe hooks/data patches, Mana theme engine | **Low** (build-dependent, graceful fallback) |
| **Layer 3** | `voxcord-js`, `voxcord-ui`, `@voxcord/types` | QuickJS worker with timeouts & capabilities, token redaction, in-Discord settings panel backed by a loopback server over authenticated IPC | **High** (owned API boundary) |

### Key Architectural Decisions

1. **Parallel Start on macOS & Windows:**
   - **Windows (x64):** DLL proxying (`version.dll` / `dbghelp.dll`) leaves the original Phoenix `.exe` completely unmodified — zero `exediff` updater conflicts, straightforward injection, largest user base.
   - **macOS (ARM64):** Both paths empirically confirmed GO on macOS Stable (`2.0.101321`): (A) **zero-patch proxy launcher** via `--proxy-server=http://127.0.0.1:<port>` + per-user OS-trusted local CA for Layers 1+3 (preserves Discord's signature, Keychain, DAVE, and Krisp), and (B) **isolated APFS clone + `LC_LOAD_DYLIB` + local cert** for full Layers 0–3 native hooks (`Exp 0.2` confirmed clean execution, graceful Login Keychain fallback, auto-disabled updater, and Standard Noise Suppression fallback for Krisp).
2. **Dedicated State Mirror (`voxcord-state`):** Because Phoenix has no inspectable JS Flux stores, `voxcord-state` mirrors key entities (messages, users, channels, guilds) from traffic into a bounded in-memory LRU + optional SQLite store.
3. **Security & Trust (GPL-3.0):**
   - Remote `offsets.json` files are **Ed25519-signed** and locally verified against byte patterns before patching (preventing RCE via compromised offset servers).
   - Plugins declare explicit capabilities in `manifest.json`; Discord auth tokens and sensitive headers are stripped before reaching plugin APIs or diagnostic logs.
4. **Rust ABI Realism:** Rather than brittle C hooks on arbitrary `extern "Rust"` internal functions, Layer 2 prioritizes **data patches** (e.g., Mana token tables in memory), **vtable/FFI boundaries**, and register-aware trampolines with graceful per-hook fallback.
5. **Offline Testability:** A dedicated **mock Discord server** (`voxcord-mock-discord`, fake REST + fake Gateway with `zlib`/`zstd` + ETF/JSON) tests Layers 1 and 3 deterministically in CI — without risking real Discord accounts.

---

## 5. Planned Repository Structure

```text
voxcord/
├── Cargo.toml                      # Rust workspace (macOS ARM64 + Windows x64 + Linux)
├── LICENSE                         # GNU GPL v3.0
├── README.md
├── docs/                           # Architecture, specifications, recon & runbooks
│   ├── PLAN.md
│   ├── architecture/
│   ├── specs/
│   └── recon/
├── crates/
│   ├── voxcord-installer/          # Build discovery, Windows/macOS/Linux setup, auto re-patch
│   ├── voxcord-loader/             # Platform entry (Win proxy DLL / macOS dylib / Linux so)
│   ├── voxcord-core/               # Hook engine, Ed25519 offset loader, Safe Mode, IPC server
│   ├── voxcord-net/                # Local proxy & protocol pipeline (REST/Gateway/NoTrack)
│   ├── voxcord-state/              # In-memory LRU & SQLite state mirror (messages/users/guilds)
│   ├── voxcord-theme/              # Mana token overrides, TOML parser, CSS importer, live reload
│   ├── voxcord-js/                 # QuickJS worker (rquickjs), capabilities, timeouts, bridge
│   ├── voxcord-ui/                 # Loopback backend + page for the in-Discord settings panel
│   └── voxcord-mock-discord/       # Mock REST & Gateway server for automated testing
├── sdk/
│   ├── types/                      # @voxcord/types TypeScript definitions
│   ├── cli/                        # Build/packaging tool for `.vxplugin` archives
│   └── template/                   # Starter template for community user plugins
├── plugins/                        # Built-in core plugins (TypeScript)
│   ├── no-track/
│   ├── message-logger/
│   ├── silent-typing/
│   ├── experiments/
│   └── client-theme-unlock/
└── tools/
    └── sigscan/                    # Offline analyzer: Phoenix binary → signed offsets.json
```

---

## 6. Roadmap & Milestones

### Phase 0: Documentation, Recon & Go/No-Go (CURRENT)
Full experimental instructions live in [recon/phase-0-runbook.md](recon/phase-0-runbook.md).

- [x] Author complete architecture, specification, workflow, and recon documentation under `docs/`.
- [ ] **Exp 0.1 — `LIBDISCORD_*` Environment Variables (macOS & Windows):** Test against a local dummy server (HTTP/HTTPS, WebSocket, TLS/pinning, `resume_gateway_url`, compression & encoding format capture).
- [ ] **Exp 0.2 — macOS Re-Sign & Dylib Injection:** Test an isolated APFS clone of `phoenix-2.0.101321/Discord.app` with a probe dylib (`LC_LOAD_DYLIB`); record login, Keychain, Voice/DAVE, and crash-handler behavior.
- [ ] **Exp 0.3 — Windows Phoenix Recon & DLL Proxy PoC:** Inspect the Windows Phoenix installation (layout, updater, signing, strings) and validate a minimal `version.dll` proxy loader.
- [ ] **Exp 0.4 — Disassembly PoC & `sigscan`:** Locate Gateway dispatch and Mana token resolution in Ghidra/Binary Ninja (macOS ARM64 & Windows x64) via `.rs` string anchors and build a reproducible `sigscan` prototype.
- [ ] **Exp 0.5 — Anti-Tamper, `exediff` & Telemetry Audit:** Check for integrity checks, updater behavior around modified files, and enumerate all Sentry/`errmon`/analytics endpoints.

**Phase 0 Exit Criteria:** Documented results for macOS & Windows, clear transport decision for Layer 1 (proxy vs. in-process), and confirmed injection paths for both platforms.

---

### Phase 1: MVP — Working Core, Data Layer & Plugin Runtime
- [ ] Bootstrap Cargo workspace, CI pipelines (macOS + Windows), and `voxcord-mock-discord`.
- [ ] Layer 0 on **Windows** (DLL proxy) and **macOS** (per Phase 0 outcome) with **Safe Mode**, boot counter, and multi-channel discovery.
- [ ] Layer 1 (`voxcord-net` + `voxcord-state`): REST/Gateway interception (compression/encoding/resume), state mirror, and always-on **`NoTrack`** (analytics & Sentry blocked).
- [ ] Layer 3 (`voxcord-js` + `@voxcord/types`): QuickJS worker, manifest capabilities, 25 ms timeout guard, token redaction, `.vxplugin` loader.
- [x] Settings UI over authenticated local IPC (plugin toggles, themes, status) — shipped as the in-Discord embedded panel; the separate companion window / standalone browser dashboard was dropped.
- [ ] First 5 built-in plugins: `NoTrack`, `MessageLogger`, `SilentTyping`, `Experiments`, `ClientThemeUnlock`.

**Phase 1 Exit Criteria:** Voxcord runs reliably on macOS and Windows against Phoenix, survives crashes via Safe Mode, and executes custom TypeScript plugins against both live and mock gateways.

---

### Phase 2: Theme Engine (`voxcord-theme`)
- [ ] Layer 2 infrastructure: Ed25519-signed `offsets.json` + runtime signature verification + graceful degradation.
- [ ] Mana token overrides (data patch or resolver hook) on macOS ARM64 and Windows x64.
- [ ] Voxcord theme format (TOML/JSON), full token catalog, and validation.
- [ ] Vencord/BetterDiscord CSS variable importer (`.theme.css` → `.toml`).
- [ ] Live reload via filesystem watcher + theme manager & token inspector in `voxcord-ui`.

**Phase 2 Exit Criteria:** Arbitrary color palettes apply live across the Phoenix UI via TOML or imported `.theme.css` on both platforms.

---

### Phase 3: Native UI Integration
- [x] Dedicated **Voxcord** section (`Voxcord`, `Plugins`, `Themes`) injected into Discord Phoenix's User Settings sidebar above `Log Out` on both **macOS ARM64** and **Windows x64** (hooked `Vec<SidebarListEntry>::push`, dynamically resolved via Mach-O / PE64 scanners), with its own native Discord icons (Sparkles, PuzzlePiece, PaintbrushThin). The icon index is verified against anchor rows of the running build, with a fallback to a borrowed icon.
- [x] Embedded Voxcord settings pages via a `WKWebView` panel on macOS (isolated APFS clone) and an owned borderless Edge `WebView2` host on Windows x64 (`crates/voxcord-win-native`, loaded via `CREATE_SUSPENDED` + `LoadLibraryW` with zero disk modification to `Discord.exe` and in-memory RAM Mana theming). **`main` approach** — pages are designed as HTML for full control.
- [x] **Runtime modal auto-detection:** the panel captures its own Discord window (via `CGWindowListCreateImage` — no Screen Recording permission needed) and locates the settings card by its dimmed backdrop, so it fits the content area **exactly on any window size / resolution**, tracks live window resizing (suppressing false-close during the transient GPUI re-layout), and hides only on a real modal close (backdrop/ESC/navigation). No hard-coded, per-screen geometry.
- [x] **Auto-theme the embedded panel:** the UI server resolves the active theme's Mana tokens and injects a `--dc-*` palette override into the served HTML, so the panel matches the themed Discord (works for every built-in theme via per-var token fallbacks; stock look when no theme is applied). Panel content background now equals Discord's settings content background to the pixel.
- [x] **Exact content-area fit:** the sidebar column is a fixed ~256pt width (measured constant across sizes), not scaled — the panel no longer overlaps the sidebar on smaller windows.
- [x] **Native-looking frame:** Discord-matched scrollbar (thin `#66676f` thumb, seamless gutter), rounded right corners like the modal card, and a header bar (page title + working close "X" that sends Escape to Discord) with a divider; content scrolls below it so the scrollbar starts under the divider, as on Discord's own pages. (Discord's native header keeps showing the last real page title for our injected category, so the panel draws its own.)
- [x] **Correct sidebar selection:** the clicked VOXCORD row highlights immediately (synthetic hover round-trip makes GPUI re-render the sidebar), and Discord's previously selected category is un-highlighted while a Voxcord page is shown. For a category with sub-pages (an expanded `tag 5` group such as "Account") the hook pushes only the group's own header row, unselected, and disposes of the rest via Discord's own `drop_in_place::<SidebarListEntry>` (prologue-verified), so no leaks and no double free. Clicking that row still navigates natively.
- [x] Voxcord overview page: live metrics as **KPI cards** (only the metrics; Plugins and Themes are not repeated there and live on their own pages). A 6-column grid with two wide headline cards (NoTrack blocked, cached messages) and three network cards (HTTP intercepted, gateway events, events modified). Each card has an accent icon chip and thousands separators. The card surface derives from the theme palette, and narrow panes fall back to two cards per row.
- [ ] Polish the embedded page designs (plugins, themes, settings) to read fully Discord-native.
- [ ] Declarative plugin UI API: context menu items, chat bar buttons, custom badges.
- [ ] (Research, `native-settings` branch) fully GPUI-native content: Discord renders the Voxcord pages itself, with click-to-toggle plugins and click-to-apply themes. Parked due to update fragility.

---

### Phase 4: Automation & Ecosystem
- [ ] **Automated Offset CI:** Detects new Phoenix builds (Stable, PTB, Canary; macOS + Windows + Linux) → runs `tools/sigscan` → verifies unique hits → publishes Ed25519-signed `offsets.json` automatically loaded by clients.
- [ ] **Cross-Platform Installer:** One-click GUI/CLI installer with auto re-patch, backup/restore, and clean uninstallation.
- [ ] **Community Ecosystem:** Curated plugin & theme registry, developer documentation, and `@voxcord/cli` for building and packaging user plugins.

---

## 7. Risks & Mitigations

| Risk | Severity | Mitigation |
|---|---|---|
| **Rapid Phoenix update cadence** (build `101321`) | High | Decouple Layer 1 from binary layouts; graceful degradation on unknown builds; automated offset CI |
| **Delta updater (`exediff`) broken by binary patching** | High | Windows: keep original `.exe` untouched via DLL proxy; macOS: isolated APFS clone or proxy launcher instead of in-place patching |
| **Rust ABI instability for native hooks** | High | Prefer data/vtable/FFI hooks over brittle `extern "Rust"` function hooks; mandatory byte verification before patching |
| **Security: malicious plugins / compromised offsets** | High | Ed25519 signatures on `offsets.json`; manifest capabilities; strict token redaction across APIs and logs |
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
