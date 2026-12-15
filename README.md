<div align="center">

<a href="https://github.com/sluhtie/voxcord">
  <img src="assets/banner.svg" alt="Voxcord — Native client mod, plugins & Mana themes for Discord Phoenix" width="100%">
</a>

<br/>

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0-6366F1?style=for-the-badge" alt="License: GPL-3.0"></a>
  <a href="https://github.com/sluhtie/voxcord/actions/workflows/docs-check.yml"><img src="https://img.shields.io/github/actions/workflow/status/sluhtie/voxcord/docs-check.yml?branch=main&style=for-the-badge&label=Docs%20%26%20Hygiene" alt="Docs & Hygiene CI"></a>
  <img src="https://img.shields.io/badge/Status-Phase%200%20%E2%80%94%20Architecture%20%26%20Recon-FF6B4A?style=for-the-badge" alt="Status: Phase 0">
  <img src="https://img.shields.io/badge/Platforms-macOS%20%7C%20Windows-1E293B?style=for-the-badge" alt="Platforms: macOS | Windows">
  <img src="https://img.shields.io/badge/Built%20with-Rust%20%2B%20TypeScript-0F172A?style=for-the-badge" alt="Built with Rust + TypeScript">
</p>

<p>
  <strong>A native open-source client mod for Discord Phoenix (Rust &amp; GPUI).</strong><br/>
  TypeScript user plugins, Mana design themes, privacy protection, and update resilience — inspired by <a href="https://github.com/Vendicated/Vencord">Vencord</a>, architected from scratch for Discord's native desktop client.
</p>

<p>
  <a href="docs/PLAN.md"><strong>Master Plan</strong></a> ·
  <a href="docs/architecture/overview.md"><strong>Architecture</strong></a> ·
  <a href="docs/specs/plugin-api.md"><strong>Plugin API</strong></a> ·
  <a href="docs/specs/theme-format.md"><strong>Theme Format</strong></a> ·
  <a href="docs/recon/phase-0-runbook.md"><strong>Phase 0 Runbook</strong></a>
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

## Architecture at a Glance

| Layer | Crates | Responsibilities | Update Resilience |
|---|---|---|---|
| **0 · Loader & Safe Mode** | `voxcord-installer`, `voxcord-loader` | Windows DLL proxy, macOS proxy/APFS clone, multi-channel discovery, `exediff` safety, Safe Mode | Medium |
| **1 · Network & State** | `voxcord-net`, `voxcord-state` | REST/Gateway pipeline, `NoTrack` & Sentry blocker, LRU/SQLite state mirror | **High** |
| **2 · Native Hooks & Themes** | `voxcord-core`, `voxcord-theme` | Ed25519-signed offsets, Rust-ABI-safe data/vtable hooks, Mana theme engine | Low *(graceful fallback)* |
| **3 · Plugin Runtime & UI** | `voxcord-js`, `voxcord-ui`, `@voxcord/types` | QuickJS worker, capabilities, token redaction, GPUI companion window over authenticated IPC | **High** |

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

### Reverse Engineering & Phase 0
- **[docs/recon/phoenix-2.0.101321.md](docs/recon/phoenix-2.0.101321.md)** — Technical recon report of macOS reference build `phoenix-2.0.101321`.
- **[docs/recon/phase-0-runbook.md](docs/recon/phase-0-runbook.md)** — Step-by-step experimental runbook and go/no-go criteria (`Exp 0.1`–`Exp 0.5`).

---

## Roadmap

- [x] **Phase 0a — Architecture & Specs:** Complete modular documentation, threat model, plugin & theme specs, repository setup.
- [ ] **Phase 0b — Feasibility Experiments (`Exp 0.1`–`0.5`):** `LIBDISCORD_*` proxy test, macOS resign/keychain test, Windows DLL proxy PoC, Mana token disassembly.
- [ ] **Phase 1 — MVP:** Cargo workspace, loader & Safe Mode (macOS + Windows), Layer 1 + `voxcord-state`, QuickJS runtime, GPUI companion UI, first 5 built-in plugins (`NoTrack`, `MessageLogger`, `SilentTyping`, `Experiments`, `ClientThemeUnlock`).
- [ ] **Phase 2 — Theme Engine:** Mana token hooks, TOML themes, Vencord/BD CSS importer, live reload, and token inspector.
- [ ] **Phase 3 — Native UI Integration:** Native settings tab inside Phoenix, context menu, chat bar, and badge slots.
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
