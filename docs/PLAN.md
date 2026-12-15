# Voxcord — Architektur- & Entwicklungsplan

> **Status:** Phase 0 — Dokumentation & Machbarkeits-Tests  
> **Stand:** 15. Dezember 2026  
> **Referenz-Build:** Discord Phoenix `2.0.101321` (macOS ARM64)  
> **Start-Plattformen:** macOS (ARM64) & Windows (x64) parallel (Linux architektonisch vorbereitet)  
> **Lizenz:** GPL-3.0

---

## 1. Vision & Zielsetzung

**Voxcord** ist ein Open-Source-Client-Mod für **Discord Phoenix** (Discords neuen, in Rust geschriebenen Desktop-Client). Ziel ist es, das Ökosystem und den Funktionsumfang von [Vencord](https://github.com/Vendicated/Vencord) — Userplugins, Themes, Privacy-Verbesserungen und Quality-of-Life-Features — auf die neue native Architektur zu übertragen.

### Warum Vencord nicht einfach portiert werden kann

| Eigenschaft | Alter Client (Electron) | Discord Phoenix (Rust) |
|---|---|---|
| Laufzeit | Chromium + Node.js | Eine statisch gelinkte Rust-Binary (~340 MB) |
| UI-Framework | React + DOM + CSS | **GPUI** (Zed-Fork `gpui-pre`) + Design-System **Mana** (Metal / wgpu) |
| State-Layer | Zugängliche JS/Flux-Stores (`MessageStore`, `UserStore`, …) | Kompilierter Rust-State + lokale SQLite-/LevelDB-Datenbanken |
| Erweiterbarkeit | JS-Bundle + Webpack-Module zur Laufzeit patchen | Keine JS-Engine, kein DOM, kein CSS; alle Funktionssymbole gestrippt |
| Modding-Paradigma | Regex-Patching auf JS-Quelltext + CSS-Injection | Natives Modding (Code-Injection, Signatur-Scanning, Data-/ABI-Hooks, Protokoll-Interception) |

Von Vencords technischer Basis (Webpack-Patcher, CSS-Injection) lässt sich nichts direkt übernehmen. Voxcord wird deshalb als mehrschichtiger nativer Mod-Loader konzipiert — mit einer **update-resistenten Protokoll- und State-Schicht**, einer **vorsichtig designten Native-Hook-/Theme-Schicht** und einer **sandboxed TypeScript/JavaScript-Plugin-Runtime** für die Community.

---

## 2. Dokumentations-Landkarte

Dieser Plan ist das zentrale Steuerungsdokument. Alle technischen Details sind in modulare Fachdokumente ausgelagert:

| Bereich | Dokument | Inhalt |
|---|---|---|
| **Architektur** | [architecture/overview.md](architecture/overview.md) | 4-Schichten-Modell, Datenflüsse, IPC-Protokoll, Dateisystem-Layout |
| | [architecture/layer-0-loader.md](architecture/layer-0-loader.md) | Windows DLL-Proxy, macOS Proxy/Dylib-Pfad, Linux `LD_PRELOAD`, `exediff`-Updater, Safe-Mode |
| | [architecture/layer-1-network-state.md](architecture/layer-1-network-state.md) | Proxy vs. In-Process, Gateway (`zstd`/`zlib`, ETF/Protobuf, `resume_gateway_url`), `voxcord-state`, `NoTrack` |
| | [architecture/layer-2-hooks-themes.md](architecture/layer-2-hooks-themes.md) | Rust-ABI-Realität, ARM64/x64 Hooking, Sigscan, Ed25519-`offsets.json`, Mana-Themes |
| | [architecture/ci-and-workflows.md](architecture/ci-and-workflows.md) | Geplante GitHub Actions Workflows (CI-Matrix macOS/Windows, Security-Audit, Offset-CI, Releases) |
| **Spezifikationen** | [specs/plugin-api.md](specs/plugin-api.md) | Manifest, Capabilities, `@voxcord/types`, QuickJS-Worker, Timeouts, Bundle-Pipeline |
| | [specs/theme-format.md](specs/theme-format.md) | TOML/JSON-Schema, Mana-Tokens, CSS-Importer, Live-Reload |
| | [specs/security-and-testing.md](specs/security-and-testing.md) | Threat-Model, Token-Redaction, Ed25519-Verifikation, Mock-Discord-Test-Harness |
| **Recon & Tests** | [recon/phoenix-2.0.101321.md](recon/phoenix-2.0.101321.md) | Vollständiger Befundbericht des macOS-Builds `2.0.101321` |
| | [recon/phase-0-runbook.md](recon/phase-0-runbook.md) | Konkrete Testanleitung & Go/No-Go-Kriterien für `Exp 0.1`–`Exp 0.5` |

---

## 3. Zusammenfassung der Phoenix-Analyse (Build `2.0.101321`, macOS)

Details siehe [recon/phoenix-2.0.101321.md](recon/phoenix-2.0.101321.md). Die wichtigsten architekturbestimmenden Fakten:

- **Launcher + versionierte Builds:** `/Applications/Discord.app` (~17 MB, Rust/winit `v0.1.3`) lädt versionierte Phoenix-Builds nach `~/Library/Application Support/discord/phoenix-<version>/Discord.app`. In den Strings findet sich das Crate `exediff` — Discords Updater arbeitet also sehr wahrscheinlich mit binären Delta-Patches.
- **Monolithische, gestrippte Binary:** `Contents/MacOS/Discord` ist ~340 MB groß, statisch gelinkt und vollständig gestrippt. UI basiert auf `gpui-pre` (Metal/wgpu, `taffy`, `accesskit`) und dem Design-System **Mana** (`mana-gpui`, `mana-gpui-tokens`). CEF ist nur für Activities/Embedded Apps dabei.
- **Netzwerk & Persistenz:** In der Binary sind `reqwest`, `tokio-tungstenite`, `rustls` + `rustls-platform-verifier`, `zstd`, `zune-inflate`, `crates/proto`, `rusqlite`, `rusty-leveldb` und `sentry`/`errmon` enthalten.
- **macOS Code-Signing:** Hardened Runtime, Developer ID (`53Q6R32WPB`), keine dyld/library-validation Entitlements, eingeschränkte `keychain-access-groups` (inkl. Login-Token & DAVE E2EE-Schlüssel). `DYLD_INSERT_LIBRARIES` ist blockiert; Ad-hoc-Resigning bricht den bestehenden Keychain-Zugriff.
- **Starke Reverse-Engineering-Anker:** ~5.500 First-Party `.rs`-Pfade (`ld_desktop_src/misc/incubator/libdiscord/...`), Rust-Typnamen (`gpui::view::ViewElement<...>`) und Mana-Token-Strings sind im Binary-Image erhalten.
- **Umgebungsvariablen (noch ungetestet im Stable-Build):** `LIBDISCORD_API_BASE`, `LIBDISCORD_GATEWAY_URL`, `LIBDISCORD_WEB_ORIGIN`, `LIBDISCORD_ENV`, `DISCORD_DESKTOP_CDP_SOCKET`, `DISCORD_HOOK_DIR`, `DISCORD_USER_DATA_DIR`.

---

## 4. Architektur-Übersicht: Das 4-Schichten-Modell

Voxcord trennt strikt zwischen **update-stabilen** und **build-abhängigen** Schichten (Details: [architecture/overview.md](architecture/overview.md)):

```mermaid
flowchart TD
    subgraph S3["Schicht 3: Plugin-Runtime, SDK & UI"]
        Plugins["Sandboxed TS/JS Plugins (QuickJS Worker)"]
        SDK["@voxcord/types + Manifest/Capabilities"]
        UI["Voxcord Settings UI (GPUI-Begleitfenster / später integriert)"]
    end

    subgraph S2["Schicht 2: Native Hooks & Theme-Engine"]
        Sigscan["Signierte offsets.json (Ed25519) + Runtime-Verifier"]
        Hooks["Data-/VTable-/ABI-Hooks (ARM64 + x64)"]
        Themes["Mana-Token-Overrides & CSS-Importer"]
    end

    subgraph S1["Schicht 1: Protokoll- & State-Schicht"]
        Net["REST & Gateway Interception (ETF/JSON/zstd/resume)"]
        State["voxcord-state (LRU/SQLite State-Mirror)"]
        NoTrack["NoTrack & Sentry/Errmon-Blocker"]
    end

    subgraph S0["Schicht 0: Loader, Installer & Safe-Mode"]
        Win["Windows: DLL-Proxy (version.dll)"]
        Mac["macOS: Proxy-Launcher / Re-Sign Copy"]
        Safe["Safe-Mode, Boot-Counter & exediff-Schutz"]
    end

    Phoenix["Discord Phoenix (macOS ARM64 & Windows x64)"]

    S3 <-->|IPC / Bridge| S2
    S3 <-->|Capability-gated API| S1
    S2 --> S0
    S1 --> S0
    S0 --> Phoenix
```

| Schicht | Crates | Kernverantwortung | Update-Stabilität |
|---|---|---|---|
| **Schicht 0** | `voxcord-installer`, `voxcord-loader` | Build-Erkennung (Stable/PTB/Canary), Injection/Launch, Schutz gegen `exediff`-Konflikte, Safe-Mode | Mittel (OS-/Launcher-abhängig) |
| **Schicht 1** | `voxcord-net`, `voxcord-state` | REST/Gateway-Interception (inkl. `zstd`/`zlib`, ETF/JSON/Protobuf, `resume_gateway_url`), eigener State-Mirror, `NoTrack` | **Hoch** (Protokoll-basiert) |
| **Schicht 2** | `voxcord-core`, `voxcord-theme` | Ed25519-signierte Offsets, Runtime-Signaturprüfung, Rust-ABI-sichere Hooks/Data-Patches, Mana-Theme-Engine | **Niedrig** (build-abhängig, mit Graceful Degradation) |
| **Schicht 3** | `voxcord-js`, `voxcord-ui`, `@voxcord/types` | QuickJS-Worker mit Timeouts & Capabilities, Token-Redaction, GPUI-Begleitfenster über authentifizierten IPC | **Hoch** (eigene API-Grenze) |

### Zentrale Architekturentscheidungen

1. **Paralleler Start auf macOS & Windows:**
   - **Windows (x64):** DLL-Proxying (`version.dll` / `dbghelp.dll`) lässt die originale Phoenix-`.exe` unangetastet → kein `exediff`-Updater-Konflikt, einfachste Code-Injection, größter Zielmarkt.
   - **macOS (ARM64):** Direkt auf dem Entwicklungsrechner verfügbar. Zwei Pfade werden in Phase 0 evaluiert: (A) minimal-invasiver Proxy-Launcher über `LIBDISCORD_*` ohne Resign für Schicht 1+3, (B) isolierte Bundle-Kopie + `LC_LOAD_DYLIB` für vollständige Schicht-2-Hooks (ohne das Original-Bundle für `exediff` zu beschädigen).
2. **Eigener State-Mirror (`voxcord-state`):** Weil Phoenix keine JS-Flux-Stores besitzt, spiegelt `voxcord-state` relevante Entitäten (Nachrichten-Cache, User, Kanäle, Guilds) aus dem Datenstrom in einen schnellen In-Memory-LRU + optionalen lokalen SQLite-Cache.
3. **Sicherheit & Vertrauen (GPL-3.0):**
   - Remote-`offsets.json` werden mit **Ed25519** signiert und lokal zusätzlich gegen Byte-Muster verifiziert (verhindert RCE über kompromittierte Offset-Server).
   - Plugins deklarieren Capabilities im `manifest.json`; Discord-Tokens und sensible Header werden vor jeder Plugin-API und in allen Diagnose-Logs automatisch geschwärzt.
4. **Rust-ABI-Realismus:** Statt fragiler C-Hooks auf beliebige interne `extern "Rust"`-Funktionen priorisiert Schicht 2 **Data-Patches** (z. B. Mana-Token-Tabellen im Speicher), **VTable-/FFI-Grenzen** und register-bewusste Trampoline mit sauberem Fallback, falls eine Signatur nach einem Update nicht mehr passt.
5. **Offline-Testbarkeit:** Ein eigener **Mock-Discord-Server** (Fake REST + Fake Gateway mit `zlib`/`zstd` + ETF/JSON) testet Schicht 1 und Schicht 3 deterministisch in CI — ganz ohne echten Discord-Account.

---

## 5. Geplante Repository-Struktur

```text
voxcord/
├── Cargo.toml                      # Rust Workspace (macOS ARM64 + Windows x64 + Linux)
├── LICENSE                         # GNU GPL v3.0
├── README.md
├── docs/                           # Architektur, Spezifikationen, Recon & Runbooks
│   ├── PLAN.md
│   ├── architecture/
│   ├── specs/
│   └── recon/
├── crates/
│   ├── voxcord-installer/          # Build-Discovery, Windows/macOS/Linux-Setup, Auto-Re-Patch
│   ├── voxcord-loader/             # Plattform-Entry (Win Proxy-DLL / macOS dylib / Linux so)
│   ├── voxcord-core/               # Hook-Engine, Ed25519-Offset-Loader, Safe-Mode, IPC-Server
│   ├── voxcord-net/                # Lokaler Proxy & Protokoll-Pipeline (REST/Gateway/NoTrack)
│   ├── voxcord-state/              # In-Memory-LRU & SQLite State-Mirror (Messages/Users/Guilds)
│   ├── voxcord-theme/              # Mana-Token-Overrides, TOML-Parser, CSS-Importer, Live-Reload
│   ├── voxcord-js/                 # QuickJS-Worker (rquickjs), Capabilities, Timeouts, Bridge
│   ├── voxcord-ui/                 # Begleitfenster (Open-Source GPUI) + IPC-Client
│   └── voxcord-mock-discord/       # Mock REST & Gateway Server für automatisierte Tests
├── sdk/
│   ├── types/                      # @voxcord/types TypeScript-Definitionen
│   ├── cli/                        # Build/Pack-Tool für `.vxplugin`-Pakete
│   └── template/                   # Starter-Vorlage für Userplugins
├── plugins/                        # Eingebaute Standard-Plugins (TypeScript)
│   ├── no-track/
│   ├── message-logger/
│   ├── silent-typing/
│   ├── experiments/
│   └── client-theme-unlock/
└── tools/
    └── sigscan/                    # Offline-Analyzer: Phoenix-Binary → signierte offsets.json
```

---

## 6. Phasenplan & Meilensteine

### Phase 0: Dokumentation, Erkundung & Go/No-Go (AKTUELL)
Vollständige Testanleitung siehe [recon/phase-0-runbook.md](recon/phase-0-runbook.md).

- [x] Vollständige Architektur-, Spezifikations- und Recon-Dokumentation unter `docs/` anlegen.
- [ ] **Exp 0.1 — `LIBDISCORD_*`-Umgebungsvariablen (macOS & Windows):** Test gegen lokalen Dummy-Server (HTTP/HTTPS, WebSocket, TLS/Pinning, `resume_gateway_url`, Kompression & Encoding-Format erfassen).
- [ ] **Exp 0.2 — macOS Resign & Dylib-Injection:** Isolierte Kopie von `phoenix-2.0.101321/Discord.app` mit Test-Dylib (`LC_LOAD_DYLIB`) testen; Verhalten von Login, Keychain, Voice/DAVE und Crash-Handler protokollieren.
- [ ] **Exp 0.3 — Windows Phoenix Recon & DLL-Proxy-PoC:** Windows-Installation analysieren (Verzeichnisstruktur, Updater, Signing, Strings) und minimalen `version.dll`-Proxy laden.
- [ ] **Exp 0.4 — Disassembly-PoC & Sigscan:** Über `.rs`-Pfad-Strings in Ghidra/Binary Ninja (macOS ARM64 & Windows x64) Gateway-Dispatch und Mana-Token-Auflösung lokalisieren und ein reproduzierbares `sigscan`-Skript bauen.
- [ ] **Exp 0.5 — Anti-Tamper, `exediff` & Telemetrie-Audit:** Integritätsprüfungen, Updater-Verhalten bei veränderten Dateien und Sentry/`errmon`-Endpunkte verifizieren.

**Exit-Kriterium Phase 0:** Dokumentierte Ergebnisse für macOS & Windows, klare Entscheidung für Schicht 1 (Proxy vs. In-Process) und bestätigte Injection-Pfade für beide Plattformen.

---

### Phase 1: MVP — Lauffähiger Kern, Daten-Schicht & Plugin-Runtime
- [ ] Cargo-Workspace, GPL-3.0-Lizenz, CI-Pipeline (macOS + Windows) und `voxcord-mock-discord` aufsetzen.
- [ ] Schicht 0 auf **Windows** (DLL-Proxy) und **macOS** (gemäß Phase-0-Ergebnis) inkl. **Safe-Mode**, Boot-Counter und Multi-Channel-Erkennung.
- [ ] Schicht 1 (`voxcord-net` + `voxcord-state`): REST/Gateway-Interception (mit Kompression/Encoding/Resume-Handling), State-Mirror und verpflichtendem **`NoTrack`** (Analytics & Sentry blockiert).
- [ ] Schicht 3 (`voxcord-js` + `@voxcord/types`): QuickJS-Worker, Manifest/Capabilities, Timeout-Guard, Token-Redaction, `.vxplugin`-Loader.
- [ ] Begleitfenster (`voxcord-ui`) über authentifiziertes lokales IPC für Plugin-Verwaltung, Settings, Status & Diagnose-Logs.
- [ ] Erste 5 Standard-Plugins: `NoTrack`, `MessageLogger`, `SilentTyping`, `Experiments`, `ClientThemeUnlock`.

**Exit-Kriterium Phase 1:** Voxcord läuft stabil auf macOS und Windows gegen Phoenix, überlebt Neustarts/Safe-Mode und führt eigene TypeScript-Plugins gegen Live- und Mock-Gateway aus.

---

### Phase 2: Theme-Engine (`voxcord-theme`)
- [ ] Schicht-2-Infrastruktur: Ed25519-signierte `offsets.json` + Runtime-Signaturprüfung + Graceful Degradation.
- [ ] Mana-Token-Override (bevorzugt Data-Patch / Token-Resolver-Hook) auf macOS ARM64 und Windows x64.
- [ ] Voxcord-Theme-Format (TOML/JSON), Token-Katalog und Validierung.
- [ ] Vencord-/BetterDiscord-CSS-Variablen-Importer (`.theme.css` → `.toml`).
- [ ] Live-Reload via File-Watcher + Theme-Manager im Begleitfenster.

**Exit-Kriterium Phase 2:** Farbpaletten lassen sich live per TOML oder importierter `.theme.css` auf beiden Plattformen auf die Phoenix-Oberfläche anwenden.

---

### Phase 3: Native UI-Integration
- [ ] Eigener „Voxcord“-Bereich direkt in `discord_desktop_user_settings`.
- [ ] Deklarative Plugin-UI-API: Kontextmenü-Einträge, Chatbar-Buttons, Custom-Badges.
- [ ] Ausgewählte, wartbare Visibility-/Layout-Toggles (als Ersatz für typische CSS-Hide-Snippets).

---

### Phase 4: Automatisierung & Ökosystem
- [ ] **Automatisierte Offset-CI:** Erkennung neuer Phoenix-Builds (Stable, PTB, Canary; macOS + Windows + Linux) → automatischer `sigscan`-Lauf → Test → Ed25519-signierte Veröffentlichung der `offsets.json`.
- [ ] **Cross-Platform-Installer:** Ein-Klick-GUI/CLI-Installer mit Auto-Re-Patch, Backup/Restore und sauberer Deinstallation.
- [ ] **Community-Ökosystem:** Kuratierte Plugin- & Theme-Registry, Entwickler-Docs, `@voxcord/cli` zum Entwickeln & Verpacken eigener Plugins.

---

## 7. Risiken & Gegenmaßnahmen

| Risiko | Schwere | Gegenmaßnahme |
|---|---|---|
| **Hoher Update-Takt** (Build `101321`) | Hoch | Schicht 1 vom Binary-Layout entkoppeln; Graceful Degradation bei unbekanntem Build; automatisierte Offset-CI |
| **Delta-Updater (`exediff`) bricht durch Binary-Patching** | Hoch | Windows: Original-`.exe` via DLL-Proxy unangetastet lassen; macOS: isolierte Kopie oder Proxy-Launcher statt In-Place-Patch |
| **Rust-ABI-Instabilität bei Native Hooks** | Hoch | Data-/VTable-/FFI-Hooks statt fragiler `extern "Rust"`-Funktionshooks; zwingende Byte-Signaturprüfung vor Patch |
| **Security: Malicious Plugins / kompromittierte Offsets** | Hoch | Ed25519-Signatur auf `offsets.json`; Manifest-Capabilities; strikte Token-Redaction in API & Logs |
| **Crash-Telemetrie an Discord** | Hoch | `NoTrack` (Blockade von `/science`, Sentry, `errmon`) standardmäßig aktiv; Safe-Mode nach Fehlstart |
| **Discord ToS / Account-Bans** | Mittel–Hoch | Strikte Policy gegen Selfbots & automatisierte Aktionen (wie Vencord); rein clientseitige Modifikationen |
| **Rechtliches** | Mittel | Keine Distribution von Discord-Dateien/-Assets; lokales Patching; Clean-Room-Code; GPL-3.0 *(Hinweis: § 69e UrhG erlaubt Interoperabilitäts-Analyse unter Bedingungen — keine Rechtsberatung)* |

---

## 8. Festgelegte Entscheidungen

- **Lizenz:** **GNU GPL v3.0** (wie Vencord — maximale Transparenz und Vertrauen im Modding-Ökosystem).
- **Start-Plattformen:** **macOS (ARM64) und Windows (x64) parallel** (Linux architektonisch von Anfang an sauber mitgeplant).
- **Vorgehensweise:** Zuerst vollständige Architektur- und Spezifikationsdokumentation in `docs/`, danach Phase-0-Experimente, danach erst Code-Implementierung.

---

## 9. Quellen & Referenzen

- [Discord Support: Discord Phönix mit Nitro-Frühzugriff](https://support.discord.com/hc/de/articles/45653406599575-So-probierst-du-Discord-Ph%C3%B6nix-mit-Nitro-Fr%C3%BChzugriff-aus#h_what_is_discord_phoenix)
- [Vencord (GitHub)](https://github.com/Vendicated/Vencord)
- [Basic Tutorials: Discord Phoenix Launches](https://basic-tutorials.com/news/discord-phoenix-launches-heres-how-to-activate-the-new-rust-client/)
- [Mantbyte: Project Phoenix, Rust and GPUI](https://mantbyte.github.io/tech/2026/11/19/discord-project-phoenix-rust-gpui.html)
- [RustCord: Discord Rust client guide](https://rustcord.net/guides/discord-rust-client/)
- [TweakTown: Discord rolls out Phoenix](https://www.tweaktown.com/news/115248/discord-starts-rolling-out-its-rust-based-phoenix-client-promising-lower-ram-and-cpu-usage/index.html)
