# Voxcord — Architecture & Development Plan

> **Status:** Phases 0–3 Complete; Phase 3b (macOS native settings content) landed and in active polish. 8-crate Rust workspace, authenticated IPC, Safe Mode, Companion UI, QuickJS plugins, TOML theme engine + CSS importer, isolated APFS clone with stable signing, and a **native VOXCORD settings category whose pages are drawn by Discord's own GPUI renderer** (no WebView). Cross-platform CI & security audit active.  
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
        UI["Voxcord Settings UI (GPUI Companion / Later Native)"]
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
| **Layer 3** | `voxcord-js`, `voxcord-ui`, `@voxcord/types` | QuickJS worker with timeouts & capabilities, token redaction, GPUI companion window over authenticated IPC | **High** (owned API boundary) |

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
│   ├── voxcord-ui/                 # Companion window (open-source GPUI) + IPC client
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

### Phase 0: Documentation, Recon & Go/No-Go ✅ COMPLETE
Full experimental instructions live in [recon/phase-0-runbook.md](recon/phase-0-runbook.md); results in [recon/phase-0-results.md](recon/phase-0-results.md).

- [x] Author complete architecture, specification, workflow, and recon documentation under `docs/`.
- [x] **Exp 0.1 — `LIBDISCORD_*` & `--proxy-server`:** macOS + Windows parity confirmed — env vars ignored, but `--proxy-server=http://127.0.0.1:<port>` intercepts REST + Gateway with no cert pinning.
- [x] **Exp 0.2 — macOS Re-Sign & Dylib Injection:** isolated APFS clone + `LC_LOAD_DYLIB` + local re-sign works; malloc self-reexec pass identified.
- [x] **Exp 0.3 — Windows Phoenix Recon:** build/layout parity confirmed (DLL-sideloading PoC intentionally not pursued).
- [x] **Exp 0.4 — Disassembly PoC & `sigscan`:** writable `__DATA` Mana table (`4 × 752` `u32` RGBA) + Mach-O `sigscan` prototype.
- [x] **Exp 0.5 — Anti-Tamper, `exediff` & Telemetry Audit:** no anti-debug traps; canonical `NoTrack` blocklist enumerated.

**Phase 0 Exit Criteria — met:** zero-patch `--proxy-server` transport chosen for Layer 1; injection paths confirmed for macOS.

---

### Phase 1: MVP — Working Core, Data Layer & Plugin Runtime ✅ COMPLETE
- [x] Bootstrap Cargo workspace, CI pipelines (macOS + Windows + Linux), and `voxcord-mock-discord`.
- [x] Layer 0 (macOS, zero-patch `--proxy-server`) with **Safe Mode**, `boot.lock` counter, and multi-channel discovery.
- [x] Layer 1 (`voxcord-net` + `voxcord-state`): REST/Gateway interception (`zstd`/`zlib`, JSON/ETF, resume), state mirror, and always-on **`NoTrack`** (analytics, Sentry & Cloudflare K2 blocked).
- [x] Layer 3 (`voxcord-js` + `@voxcord/types`): QuickJS worker, manifest capabilities, 25 ms timeout guard, token redaction, circuit breaker, `ctx.storage`.
- [x] Companion window (`voxcord-ui`) over authenticated local IPC for plugin toggles, settings, status, and redacted logs.
- [x] Built-in plugins: `NoTrack`, `MessageLogger`, `SilentTyping`, `LocalNicknames`, `CleanLinks`, `NoReplyMention`.

**Phase 1 Exit Criteria — met:** Voxcord runs against live Phoenix on macOS, survives crashes via Safe Mode, and executes plugins against live & mock gateways. (Windows DLL loader deferred; macOS proxy path is the primary target.)

---

### Phase 2: Theme Engine (`voxcord-theme`) ✅ COMPLETE
- [x] Mana token overrides via safe, exact-length `__DATA` catalog patch on macOS ARM64 (isolated APFS clone; original Discord untouched).
- [x] Voxcord theme format (TOML schema v1), token catalog, and validation (`themes validate`).
- [x] Vencord/BetterDiscord CSS variable importer (`.theme.css` → `.toml`).
- [x] Live reload via filesystem watcher + theme manager (1-click apply & auto-restart) in `voxcord-ui`.
- [ ] Layer 2 Ed25519-signed `offsets.json` + runtime signature verification (deferred to Phase 4 automation; offsets are currently resolved dynamically at launch via string/function-table anchors).

**Phase 2 Exit Criteria — met (macOS):** arbitrary palettes apply live across the Phoenix UI via TOML or imported `.theme.css`.

---

### Phase 3: Native UI Integration ✅ COMPLETE (macOS) + Phase 3b landed
- [x] Dedicated **VOXCORD** category (`Voxcord`, `Plugins`, `Themes`) injected directly into Discord Phoenix's live GPUI User Settings sidebar above `Log Out` (hooked `Vec<SidebarListEntry>::push`, dynamically resolved).
- [x] **Phase 3b — native content pages:** Voxcord's settings pages are drawn by **Discord's own GPUI renderer** (no WebView). Our click routes Discord's content-render to a hooked function and substitutes per-tab Voxcord text at the single point Discord supplies the page string — native dynamic Plugin/Theme lists without reconstructing a GPUI element tree. Redraw forced via a key-window round-trip; clone signed with a stable Apple Development identity (no keychain re-prompt). See [recon/phase-3b-native-content.md](recon/phase-3b-native-content.md).
- [x] Live per-plugin on/off state + **click-to-toggle** on the native Plugins page, and **click-to-apply** themes on the native Themes page (native text markers `●`/`○`, content hit-testing → `/api/plugins/toggle` live or `/api/themes/apply` rebuild-and-restart).
- [ ] Declarative plugin UI API: context menu items, chat bar buttons, custom badges.
- [ ] Windows native settings integration (macOS-first; the proxy/plugin/theme layers already run cross-platform).

> **Tooling note:** native UI reverse engineering uses an on-demand decompiler (`radare2` + `r2ghidra`, targeted `pdg` per function) plus an automated macOS test loop (synthetic clicks/scrolls via CGEvent, window screenshots via `screencapture`). All injection is on the isolated APFS clone; the original signed Discord is never modified.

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
