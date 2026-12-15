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
  TypeScript user plugins, Mana design themes, privacy protection, and update resilience — inspired by <a href="https://github.com/Vendicated/Vencord">Vencord</a>, architected from scratch for Discord's native desktop client.
</p>

<p>
  <a href="#quick-start"><strong>Quick Start</strong></a> ·
  <a href="docs/PLAN.md"><strong>Master Plan</strong></a> ·
  <a href="docs/architecture/overview.md"><strong>Architecture</strong></a> ·
  <a href="docs/specs/plugin-api.md"><strong>Plugin API</strong></a> ·
  <a href="docs/recon/phase-0-results.md"><strong>Phase 0 Results</strong></a>
</p>

</div>

---

## Why Voxcord?

With **Discord Phoenix**, Discord is replacing Electron, the Chromium DOM, CSS, and React with a single statically linked **Rust binary** powered by **GPUI** (Zed fork) and the **Mana** design system. Existing Electron client mods like Vencord cannot be ported directly.

**Voxcord** solves this through a strict separation between update-resilient protocol layers and native hooking layers:

| Pillar | Voxcord Approach |
|---|---|
| **Update-Resilient Data Layer** | Protocol-level REST & Gateway interception (`zlib`/`zstd`, ETF/JSON, `resume_gateway_url`) backed by a lightweight state mirror (`voxcord-state`) and always-on `NoTrack` — decoupled from binary layouts. |
| **Sandboxed TypeScript Plugins** | Embedded **QuickJS** runtime with `@voxcord/types`, declarative manifest capabilities, a 25 ms watchdog budget, and strict token redaction. End users do not need Node.js installed. |
| **Mana Themes Without CSS** | Declarative **TOML theme format** targeting Mana design tokens, live reload, and a built-in **CSS variable importer** for existing Vencord and BetterDiscord themes. |
| **Security & Crash Resilience** | Ed25519-signed `offsets.json` with local byte-signature verification, automatic **Safe Mode** after failed launches, graceful degradation, and `exediff`-safe loaders targeting **macOS (ARM64)** & **Windows (x64)** in parallel. |

---

## Quick Start

Voxcord's **Layer 1 Proxy & Plugin Runtime** launches the **unmodified, officially signed** Discord Phoenix client via `--proxy-server` on both **macOS ARM64** and **Windows x64** — preserving OS credential stores, DAVE E2EE, Krisp noise suppression, and Discord's `exediff` updater.

```bash
# 1. Run the full offline test suite (unit + mock Discord E2E tests — no Discord account needed)
cargo test --workspace

# 2. Inspect your local Discord Phoenix installation, config, and built-in plugins
cargo run --bin voxcord -- doctor

# 3. Initialize config.toml and your unique per-machine local CA
cargo run --bin voxcord -- config init
cargo run --bin voxcord -- ca init

# 4. List, validate, or import Mana themes (Vencord/BetterDiscord .theme.css supported)
cargo run --bin voxcord -- themes list
cargo run --bin voxcord -- themes import path/to/your.theme.css -o imported.toml

# 5. Start Voxcord (NoTrack + voxcord-state + QuickJS plugins + authenticated IPC) and launch Phoenix
cargo run --bin voxcord -- run

# 6. (macOS opt-in) Apply a Mana theme to a safe isolated APFS clone (never modifies original Discord)
cargo run --bin voxcord -- themes apply voxcord-obsidian
cargo run --bin voxcord -- run --themed   # VOXCORD settings appear inside Discord's own settings

# 7. Query live session metrics or toggle plugins while running
cargo run --bin voxcord -- status
cargo run --bin voxcord -- plugins disable dev.voxcord.silent-typing
```

---

## Architecture at a Glance

| Layer | Crates | Status | Responsibilities |
|---|---|---|---|
| **0 · Core & Launcher** | [`voxcord-core`](crates/voxcord-core), [`voxcord-launcher`](crates/voxcord-launcher) | **Implemented** | Multi-channel Phoenix discovery (macOS & Windows), `config.toml` persistence, Safe Mode boot counter (`boot.lock`), authenticated local JSON-RPC IPC (`ipc.token`), per-machine CA setup, zero-patch `--proxy-server` launch |
| **1 · Network & State** | [`voxcord-net`](crates/voxcord-net), [`voxcord-state`](crates/voxcord-state) | **Implemented** | Local TLS proxy (`127.0.0.1`), `NoTrack` (`/science`, `/metrics/v2`, Sentry, Cloudflare K2), `zstd-stream`/`zlib-stream` + JSON/ETF codecs, LRU/SQLite state mirror |
| **2 · Theme Engine & Sigscan** | [`voxcord-theme`](crates/voxcord-theme), [`themes/`](themes), [`tools/sigscan`](tools/sigscan/macho_sigscan.py) | **Implemented** | TOML theme schema v1, `0xRRGGBBAA` & HSLA compiler, Vencord/BetterDiscord `.theme.css` importer, 5 built-in themes (`voxcord-obsidian`, `catppuccin-mocha`, `dracula`, `nord`, `rose-pine`), safe exact-length Mana catalog applier for isolated macOS APFS clones (`themes apply`, 1-click Dashboard apply & Discord auto-restart), Mach-O ARM64 `sigscan` |
| **3 · Plugin Runtime, UI & Native Settings** | [`voxcord-js`](crates/voxcord-js), [`voxcord-ui`](crates/voxcord-ui), [`native/macos`](native/macos/voxcord_settings.m), [`voxcord-mock-discord`](crates/voxcord-mock-discord), [`sdk/types`](sdk/types/index.d.ts), [`plugins/`](plugins) | **Implemented** | Sandboxed QuickJS worker (`32 MiB` heap, `25 ms` watchdog, circuit breaker, capability checks, `ctx.storage`, live toggle, `eval` disabled), embedded native macOS Settings sidebar category (`Voxcord`: `Voxcord`, `Plugins`, `Themes`, each with its own native icon) + in-window `WKWebView` panel on isolated APFS clones (backed by a loopback-only, token-authenticated `voxcord-ui` server), 5 built-in plugins (`MessageLogger`, `SilentTyping`, `LocalNicknames`, `CleanLinks`, `NoReplyMention`), all **off by default** (opt-in via Settings → Plugins or `voxcord plugins enable`), offline E2E harness |

---

## Documentation

Voxcord follows a **docs-first workflow** — architecture, threat modeling, and feasibility experiments are thoroughly specified before writing production code:

### Master Plan & Overview
- **[docs/PLAN.md](docs/PLAN.md)** — Vision, 4-layer architecture, repository layout, 5-phase roadmap, and risk matrix.

### Architecture
- **[docs/architecture/overview.md](docs/architecture/overview.md)** — System architecture, process/thread topology, IPC contract, and filesystem layout.
- **[docs/architecture/layer-0-loader.md](docs/architecture/layer-0-loader.md)** — Platform loaders (Windows / macOS / Linux), `exediff` updater coexistence, and Safe Mode.
- **[docs/architecture/layer-1-network-state.md](docs/architecture/layer-1-network-state.md)** — Proxy vs. in-process hooks, gateway compression/encoding/resume, `voxcord-state`, and `NoTrack`.
- **[docs/architecture/layer-2-hooks-themes.md](docs/architecture/layer-2-hooks-themes.md)** — Rust ABI hooking (ARM64 & x64), `sigscan`, Ed25519-signed `offsets.json`, and Mana themes.
- **[docs/architecture/ci-and-workflows.md](docs/architecture/ci-and-workflows.md)** — Planned GitHub Actions workflows (cross-platform CI, security audit, releases, automated offset pipeline).

### Specifications
- **[docs/specs/plugin-api.md](docs/specs/plugin-api.md)** — `.vxplugin` package format, `manifest.json`, capabilities, `@voxcord/types`, QuickJS limits, and CLI workflow.
- **[docs/specs/theme-format.md](docs/specs/theme-format.md)** — TOML theme schema, Mana token catalog, CSS variable importer, and live reload.
- **[docs/specs/security-and-testing.md](docs/specs/security-and-testing.md)** — Threat model, token/PII redaction, Ed25519 verification, and `voxcord-mock-discord` test harness.

### Reverse Engineering & Phase 0 Results
- **[docs/recon/phase-0-results.md](docs/recon/phase-0-results.md)** — Final Phase 0 Go/No-Go Summary locking the cross-platform architecture.
- **[docs/recon/phoenix-2.0.101321.md](docs/recon/phoenix-2.0.101321.md)** — Technical recon report of reference build `phoenix-2.0.101321`.
- **[docs/recon/exp-0.1-results.md](docs/recon/exp-0.1-results.md)** — macOS & Windows `--proxy-server` + `rustls-platform-verifier` parity results.
- **[docs/recon/exp-0.2-results.md](docs/recon/exp-0.2-results.md)** — macOS APFS clone + `LC_LOAD_DYLIB` + Keychain/Krisp findings.
- **[docs/recon/exp-0.4-results.md](docs/recon/exp-0.4-results.md)** — Mana writable `__DATA` theme table (`4 × 752` `u32` RGBA) & Mach-O `sigscan` prototype.
- **[docs/recon/exp-0.5-results.md](docs/recon/exp-0.5-results.md)** — Canonical `NoTrack` telemetry blocklist & `exediff` updater audit (macOS & Windows).
- **[docs/recon/phase-0-runbook.md](docs/recon/phase-0-runbook.md)** — Step-by-step experimental runbook (`Exp 0.1`–`Exp 0.5`).

---

## Roadmap

- [x] **Phase 0 — Architecture, Recon & Feasibility (`Exp 0.1`–`0.5`):** Modular docs, cross-platform `--proxy-server` parity (macOS + Windows), macOS APFS clone PoC, Mana writable table layout & `sigscan`, canonical `NoTrack` telemetry audit.
- [x] **Phase 1a — Core Rust Workspace & Plugin Runtime:** `voxcord-state` (LRU + SQLite), `voxcord-net` (TLS proxy, `NoTrack`, `zstd`/`zlib`, JSON/ETF), `voxcord-js` (sandboxed QuickJS worker, capabilities, 25 ms watchdog, circuit breaker, `ctx.storage`, live plugin toggle), `voxcord-launcher` CLI, `voxcord-mock-discord` E2E suite, 4 built-in plugins (`MessageLogger`, `SilentTyping`, `LocalNicknames`, `CleanLinks`), cross-platform Rust CI (`macos-15`, `windows-latest`, `ubuntu-latest`) & `security-audit` workflow.
- [x] **Phase 1b — Config Persistence, Safe Mode, Authenticated IPC & Settings Backend:** `voxcord-core` (`config.toml`, `boot.lock` Safe Mode guard, per-session bearer-authenticated JSON-RPC IPC, `voxcord status`, live `plugins enable/disable`), and `voxcord-ui` (local-only authenticated settings backend with live metrics, plugin toggles & CSS-to-TOML importer — originally a standalone browser dashboard, now served only to the in-Discord settings panel).
- [x] **Phase 2a — Theme Engine & CSS Importer:** `voxcord-theme` (TOML schema v1, `#RGB`/`rgb()`/`hsl()` → packed `0xRRGGBBAA` compiler, Vencord/BetterDiscord `.theme.css` variable importer, sample themes under `themes/`).
- [x] **Phase 2b — Theme Application & Release Pipeline:** Verified against live Discord Phoenix (`phoenix-2.0.101321`), theme discovery & watcher, theme manager + CSS saver (in the settings panel), zero-`unsafe` exact-length embedded Mana JSON catalog applier on isolated macOS APFS clones (`themes apply` + `run --themed`), `NoReplyMention` plugin (`http:intercept` body modification), and automated cross-platform Release workflow (`.github/workflows/release.yml`).
- [x] **Phase 3 (macOS Settings Integration):** Native **Voxcord** category (`Voxcord`, `Plugins`, `Themes`, each with its own native Discord icon) injected directly into Discord Phoenix's live GPUI User Settings sidebar above `Log Out` via dynamic RVA resolution (`us-logout` → `Vec<SidebarListEntry>::push`) + embedded settings panel (`WKWebView`) inside Discord's `NSWindow`, seated **flush as the content pane** (no floating card) and styled to match Discord Phoenix (Mana "darker"). The panel **auto-detects Discord's settings modal at runtime** — it captures its own window (no Screen Recording permission) and locates the bright card against the dimmed backdrop — so it fits **any window size and resolution** with zero hard-coded geometry, tracks live window resizing, and hides itself only when the modal actually closes. The panel is also **auto-themed**: the UI server resolves the active Voxcord theme's Mana colors and injects them into the panel's palette, so it matches the themed Discord it sits inside (any built-in theme — Obsidian, Dracula, Nord, Catppuccin, Rosé Pine — not just stock blurple). This is the approach on `main`: it lets us design the Voxcord settings pages freely as HTML. Next: polish the page designs.

> **Branch note:** a fully **native, GPUI-rendered** settings-content prototype (no `WKWebView` — Discord's own renderer draws the Voxcord pages, with click-to-toggle plugins and click-to-apply themes) lives on the [`native-settings`](https://github.com/sluhtie/voxcord/tree/native-settings) branch, with its own `docs/recon/phase-3b-native-content.md`. It is parked as a research track; `main` ships the embeddable-panel approach.
- [ ] **Phase 4 — Automation & Ecosystem:** Automated Ed25519 offset CI, cross-platform installer, and community registry.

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
