<div align="center">

<a href="https://github.com/sluhtie/voxcord">
  <img src="assets/banner.svg" alt="Voxcord — Native client mod, plugins & Mana themes for Discord Phoenix" width="100%">
</a>

<br/>

<p>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0-6366F1?style=for-the-badge" alt="License: GPL-3.0"></a>
  <img src="https://img.shields.io/badge/Status-Phase%200%20%E2%80%94%20Architecture%20%26%20Recon-FF6B4A?style=for-the-badge" alt="Status: Phase 0">
  <img src="https://img.shields.io/badge/Target-Discord%20Phoenix-8B5CF6?style=for-the-badge" alt="Target: Discord Phoenix">
  <img src="https://img.shields.io/badge/Platforms-macOS%20%7C%20Windows-1E293B?style=for-the-badge" alt="Platforms: macOS | Windows">
  <img src="https://img.shields.io/badge/Built%20with-Rust%20%2B%20TypeScript-0F172A?style=for-the-badge" alt="Built with Rust + TypeScript">
</p>

<p>
  <strong>Ein nativer Open-Source-Client-Mod für Discord Phoenix (Rust &amp; GPUI).</strong><br/>
  Userplugins in TypeScript, Mana-Design-Themes, Privacy-Schutz und Update-Resilienz — im Geiste von <a href="https://github.com/Vendicated/Vencord">Vencord</a>, von Grund auf neu für Discords nativen Client entworfen.
</p>

<p>
  <a href="docs/PLAN.md"><strong>Architekturplan</strong></a> ·
  <a href="docs/architecture/overview.md"><strong>System-Architektur</strong></a> ·
  <a href="docs/specs/plugin-api.md"><strong>Plugin-API</strong></a> ·
  <a href="docs/specs/theme-format.md"><strong>Theme-Format</strong></a> ·
  <a href="docs/recon/phase-0-runbook.md"><strong>Phase-0-Runbook</strong></a>
</p>

</div>

---

## Warum Voxcord?

Mit **Discord Phoenix** verabschiedet sich Discord von Electron, Chromium-DOM, CSS und React und setzt auf eine einzelne, statisch gelinkte **Rust-Binary** mit **GPUI** (Zed-Fork) und dem Design-System **Mana**. Bestehende Electron-Mods wie Vencord lassen sich deshalb nicht einfach portieren.

**Voxcord** löst dieses Problem mit einer klaren Trennung aus update-stabilen und nativen Schichten:

| Säule | Ansatz in Voxcord |
|---|---|
| **Update-stabile Daten-Schicht** | Protokoll-Interception für REST & Gateway (`zlib`/`zstd`, ETF/JSON, `resume_gateway_url`) plus eigener State-Mirror (`voxcord-state`) und standardmäßig aktives `NoTrack` — unabhängig vom Binary-Layout. |
| **Sandboxed TypeScript-Plugins** | Eingebettete **QuickJS**-Runtime mit `@voxcord/types`, deklarativen Manifest-Capabilities, 25-ms-Watchdog und strikter Token-Redaction. Kein Node.js beim Endnutzer nötig. |
| **Mana-Themes ohne CSS** | Deklaratives **TOML-Theme-Format** für Mana-Design-Tokens, Live-Reload und ein eingebauter **CSS-Variablen-Importer** für bestehende Vencord-/BetterDiscord-Themes. |
| **Sicherheit & Crash-Schutz** | Ed25519-signierte `offsets.json` + lokale Byte-Signaturprüfung, automatischer **Safe-Mode** nach Fehlstarts, Graceful Degradation und `exediff`-schonende Loader für **macOS (ARM64)** & **Windows (x64)**. |

---

## Architektur auf einen Blick

| Schicht | Crates | Verantwortung | Update-Stabilität |
|---|---|---|---|
| **0 · Loader & Safe-Mode** | `voxcord-installer`, `voxcord-loader` | Windows DLL-Proxy, macOS Proxy/APFS-Clone, Multi-Channel, `exediff`-Schutz, Safe-Mode | Mittel |
| **1 · Netzwerk & State** | `voxcord-net`, `voxcord-state` | REST/Gateway-Pipeline, `NoTrack` & Sentry-Blocker, LRU/SQLite State-Mirror | **Hoch** |
| **2 · Native Hooks & Themes** | `voxcord-core`, `voxcord-theme` | Ed25519-signierte Offsets, Rust-ABI-sichere Data-/VTable-Hooks, Mana-Theme-Engine | Niedrig *(mit Fallback)* |
| **3 · Plugin-Runtime & UI** | `voxcord-js`, `voxcord-ui`, `@voxcord/types` | QuickJS-Worker, Capabilities, Token-Redaction, GPUI-Begleitfenster über lokales IPC | **Hoch** |

---

## Dokumentation

Das Projekt folgt einem **Docs-First-Ansatz** — Architektur, Sicherheitsmodell und Machbarkeits-Tests werden sauber spezifiziert, bevor Code entsteht:

### Master-Plan & Übersicht
- **[docs/PLAN.md](docs/PLAN.md)** — Vision, 4-Schichten-Architektur, Repo-Layout, 5-Phasen-Roadmap und Risiko-Matrix.

### Architektur
- **[docs/architecture/overview.md](docs/architecture/overview.md)** — Gesamtarchitektur, Prozess-/Thread-Topologie, IPC-Protokoll & Dateisystem-Layout.
- **[docs/architecture/layer-0-loader.md](docs/architecture/layer-0-loader.md)** — Plattform-Loader (Windows / macOS / Linux), `exediff`-Updater-Koexistenz & Safe-Mode.
- **[docs/architecture/layer-1-network-state.md](docs/architecture/layer-1-network-state.md)** — Proxy vs. In-Process, Gateway-Kompression/Encoding/Resume, `voxcord-state` & `NoTrack`.
- **[docs/architecture/layer-2-hooks-themes.md](docs/architecture/layer-2-hooks-themes.md)** — Rust-ABI-Hooking (ARM64 & x64), `sigscan`, signierte `offsets.json` & Mana-Themes.
- **[docs/architecture/ci-and-workflows.md](docs/architecture/ci-and-workflows.md)** — Geplante GitHub Actions Workflows (CI-Matrix, Security-Audit, Release, Offset-CI).

### Spezifikationen
- **[docs/specs/plugin-api.md](docs/specs/plugin-api.md)** — `.vxplugin`-Format, `manifest.json`, Capabilities, `@voxcord/types`, QuickJS-Limits & CLI-Workflow.
- **[docs/specs/theme-format.md](docs/specs/theme-format.md)** — TOML-Theme-Schema, Mana-Token-Referenz, CSS-Variablen-Importer & Live-Reload.
- **[docs/specs/security-and-testing.md](docs/specs/security-and-testing.md)** — Threat-Model, Token-/PII-Redaction, Ed25519-Verifikation & Mock-Discord-Test-Harness.

### Reverse Engineering & Phase 0
- **[docs/recon/phoenix-2.0.101321.md](docs/recon/phoenix-2.0.101321.md)** — Technische Analyse des macOS-Referenz-Builds `phoenix-2.0.101321`.
- **[docs/recon/phase-0-runbook.md](docs/recon/phase-0-runbook.md)** — Schritt-für-Schritt-Testprotokoll & Go/No-Go-Kriterien (`Exp 0.1`–`Exp 0.5`).

---

## Roadmap

- [x] **Phase 0a — Architektur & Spezifikation:** Vollständige Doku, Threat-Model, Plugin- & Theme-Specs, Repo-Setup.
- [ ] **Phase 0b — Machbarkeits-Tests (`Exp 0.1`–`0.5`):** `LIBDISCORD_*`-Proxy-Test, macOS Resign/Keychain-Test, Windows DLL-Proxy-PoC, Mana-Token-Disassembly.
- [ ] **Phase 1 — MVP:** Cargo-Workspace, Loader & Safe-Mode (macOS + Windows), Schicht 1 + `voxcord-state`, QuickJS-Runtime, GPUI-Begleitfenster, erste 5 Plugins (`NoTrack`, `MessageLogger`, `SilentTyping`, `Experiments`, `ClientThemeUnlock`).
- [ ] **Phase 2 — Theme-Engine:** Mana-Token-Hooks, TOML-Themes, Vencord/BD-CSS-Importer, Live-Reload & Token-Inspektor.
- [ ] **Phase 3 — Native UI-Integration:** Settings-Tab direkt in Phoenix, Kontextmenü-, Chatbar- & Badge-Slots.
- [ ] **Phase 4 — Automatisierung & Ökosystem:** Automatisierte Ed25519-Offset-CI, Cross-Platform-Installer & Community-Store.

---

## Mitwirken, Sicherheit & rechtlicher Hinweis

- **Beitragen:** Siehe [CONTRIBUTING.md](CONTRIBUTING.md).
- **Sicherheitslücken:** Bitte privat melden — siehe [SECURITY.md](SECURITY.md).
- **Nutzungsbedingungen:** Client-Mods verstoßen gegen Discords Terms of Service. Voxcord lehnt Selfbot-, Automatisierungs- oder API-Missbrauchs-Features strikt ab und konzentriert sich auf rein clientseitige Verbesserungen.
- **Keine proprietären Dateien:** Dieses Repository enthält und verteilt keinerlei Binärdateien, Assets oder Code von Discord. Alle Modifikationen erfolgen ausschließlich lokal beim Nutzer.

---

<div align="center">
  <sub>Lizenziert unter der <a href="LICENSE">GNU General Public License v3.0 (GPL-3.0)</a> · Nicht affiliiert mit Discord Inc.</sub>
</div>
