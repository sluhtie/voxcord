# Voxcord — Architektur- & Entwicklungsplan

> **Status:** Entwurf (Phase 0 — Vorbereitung)  
> **Stand:** 15. Dezember 2026  
> **Referenz-Build:** Discord Phoenix `2.0.101321` (macOS, ARM64)

---

## 1. Vision & Zielsetzung

**Voxcord** ist ein Client-Mod für **Discord Phoenix** (Discords neuen, in Rust geschriebenen Desktop-Client). Ziel ist es, das Ökosystem und den Funktionsumfang von [Vencord](https://github.com/Vendicated/Vencord) — Userplugins, Themes, Privacy-Verbesserungen und Quality-of-Life-Features — auf die neue native Architektur zu übertragen.

### Warum Vencord nicht einfach portiert werden kann

| Eigenschaft | Alter Client (Electron) | Discord Phoenix (Rust) |
|---|---|---|
| Laufzeit | Chromium + Node.js | Eine statisch gelinkte Rust-Binary (~340 MB) |
| UI-Framework | React + DOM + CSS | **GPUI** (Zed-Fork `gpui-pre`) + Design-System **Mana** (Metal / wgpu) |
| Erweiterbarkeit | JS-Bundle + Webpack-Module zur Laufzeit patchen | Keine JS-Engine, kein DOM, kein CSS; alle Symbole gestrippt |
| Modding-Paradigma | Regex-Patching auf JS-Quelltext + CSS-Injection | Natives Modding (Code-Injection, Signatur-Scanning, Inline-Hooks, Protokoll-Interception) |

Das bedeutet: Von Vencords technischer Basis (Webpack-Patcher, CSS-Injection) lässt sich nichts direkt übernehmen. Voxcord muss architektonisch eher wie ein moderner nativer Mod-Loader konzipiert werden — kombiniert mit einer stabilen, update-resistenten Daten-Schicht und einer eingebetteten TypeScript/JavaScript-Plugin-Runtime für die Community.

---

## 2. Technische Analyse von Discord Phoenix (Build `2.0.101321`)

Die folgenden Erkenntnisse stammen aus einer rein lesenden Analyse der lokal installierten macOS-Version von Discord Phoenix:

### 2.1 Installations- & Update-Architektur
- `/Applications/Discord.app` (~17 MB) ist lediglich ein **Rust/winit-Launcher & Updater** (`v0.1.3`, `Resources/launcher.conf`, `Helpers/updater_bootstrap`).
- Die eigentlichen versionierten Phoenix-Builds liegen unter:  
  `~/Library/Application Support/discord/phoenix-<version>/Discord.app`  
  (z. B. `phoenix-2.0.101321`, insgesamt ~797 MB inkl. Frameworks).
- Der Launcher lädt Updates selbstständig nach und startet die jeweils aktive Version. Der Wechsel zwischen Electron und Phoenix erfolgt derzeit über ein Setting im Client (aktuell im Nitro-Frühzugriff).

### 2.2 Binary & UI-Stack
- **Hauptbinary:** `Contents/MacOS/Discord` (~340 MB), statisch gelinkt, vollständig gestrippt (keine Funktionssymbole).
- **UI-Engine:** Discord-eigener Fork von Zeds GPUI (`gpui-pre`) auf Basis von **Metal** (macOS) bzw. **wgpu/naga**, Layout über **taffy**, Accessibility über **accesskit**.
- **Design-System („Mana“):** Interne Crates wie `mana-gpui` und `mana-gpui-tokens` steuern Farben, Elevation und Density über semantische Tokens (`background-primary`, `background-hover`, `background-active`, `text-primary`, `text-secondary`, `text-muted`, `interactive-muted`, `header-primary` usw.).
- **Embedded Web (CEF):** `Chromium Embedded Framework.framework` ist vorhanden, wird aber ausschließlich für eingebettete Web-Inhalte (Activities / Apps, `discord-desktop-cef`) genutzt — nicht für die Haupt-UI.
- **Weitere Frameworks:** `libdiscord_media_core.dylib` (~48 MB), `libdiscord_app_intents.dylib`, `libdiscord_webauthn_signals.dylib`.

### 2.3 Sicherheit & Code-Signing (macOS)
- Signiert mit Discords **Developer ID** (Team `53Q6R32WPB`) und **Hardened Runtime**.
- Keine Entitlements für `allow-dyld-environment-variables` oder `disable-library-validation` → `DYLD_INSERT_LIBRARIES` wird von macOS blockiert.
- Eingeschränkte `keychain-access-groups` (u. a. für Login-Token und persistente **DAVE**-Schlüssel für Ende-zu-Ende-Verschlüsselung in Voice/Video).
- **Konsequenz:** Ein Ad-hoc-Resign auf macOS bricht den Zugriff auf Discords bestehende Schlüsselbund-Einträge. Ob Login und DAVE nach einem Resign in einem eigenen Keychain-Eintrag sauber neu angelegt werden können, muss in Phase 0 getestet werden.

### 2.4 Reverse-Engineering-Ankerpunkte
Obwohl die Binary gestrippt ist, enthält sie wertvolle textuelle Anker, die sich für automatisches Signatur-Scanning über Builds hinweg eignen:
- **~5.500 First-Party `.rs`-Dateipfade** im String-Segment, z. B.:
  - `ld_desktop_src/misc/incubator/libdiscord/desktop/...` (~3.625 Pfade)
  - `ld_desktop_src/misc/incubator/libdiscord/crates/...` (~1.752 Pfade)
  - `ld_desktop_src/misc/incubator/libdiscord/media_engine/...` (~84 Pfade)
- **Rust-Typnamen** in Strings (u. a. durch `std::any::type_name` / Tracing / GPUI), z. B.:
  - `gpui::view::ViewElement<discord_desktop_user_settings::...>`
  - `mana_gpui_tokens::tokens::Elevation`, `mana_gpui_tokens::density::Density`
- **Interne Devtools:** Umfangreiches Crate `discord-desktop-devtools` (Sidebar, Element-Picker, Appearance-Randomizer, Experiment/Offer-Panels).
- **Bestehende Theme-Infrastruktur:** Referenzen auf `client_theme`, `custom_user_theme`, `gradient_theme`, `theme_preset`.

### 2.5 Interessante Umgebungsvariablen (noch ungetestet im Stable-Build)
In der Binary wurden u. a. folgende Variablennamen gefunden:
- `LIBDISCORD_API_BASE`
- `LIBDISCORD_GATEWAY_URL`
- `LIBDISCORD_WEB_ORIGIN`
- `LIBDISCORD_ENV`
- `LIBDISCORD_NET_WATCH` / `LIBDISCORD_NET_CAPTURE_AT_LAUNCH`
- `DISCORD_DESKTOP_CDP_SOCKET`
- `DISCORD_HOOK_DIR`
- `DISCORD_USER_DATA_DIR`

Falls `LIBDISCORD_API_BASE` und `LIBDISCORD_GATEWAY_URL` im regulären Stable-Build ausgewertet werden, öffnet das einen **minimal-invasiven Proxy-Pfad** für Schicht 1 — komplett ohne Binary-Patching oder macOS-Resigning.

---

## 3. Systemarchitektur: Das 4-Schichten-Modell

Voxcord trennt bewusst zwischen **update-stabilen** Schichten (Protokoll, Plugin-API) und **build-abhängigen** Schichten (Loader, Native Hooks).

```mermaid
flowchart TD
    subgraph S3["Schicht 3: Plugin-Runtime & UI"]
        Plugins["TS/JS Userplugins (QuickJS)"]
        SDK["@voxcord/types SDK"]
        UI["Voxcord Settings UI (GPUI-Begleitfenster / später integriert)"]
    end

    subgraph S2["Schicht 2: Native Hooks & Theme-Engine"]
        Sigscan["Sigscan & Offset-Resolver (offsets.json)"]
        Hooks["Inline-Hooks (ARM64 / x86_64)"]
        Themes["Mana-Token-Overrides & CSS-Importer"]
    end

    subgraph S1["Schicht 1: Daten- & Protokoll-Schicht"]
        Net["Gateway & REST Interception (Proxy oder In-Process Hook)"]
        NoTrack["NoTrack / Sentry-Filter"]
    end

    subgraph S0["Schicht 0: Loader & Installer"]
        Loader["Plattform-Loader (Win DLL / Linux LD_PRELOAD / macOS)"]
        SafeMode["Safe-Mode & Crash-Recovery"]
        Updater["Auto-Re-Patch nach Phoenix-Updates"]
    end

    Phoenix["Discord Phoenix Binary"]

    S3 --> S2
    S3 --> S1
    S2 --> S0
    S1 --> S0
    S0 --> Phoenix
```

| Schicht | Aufgabe | Übersteht Discord-Updates? |
|---|---|---|
| **Schicht 0 — Loader & Installer** | Findet Phoenix-Builds, injiziert Voxcord, re-patcht nach Updates, Safe-Mode | Mittel (hängt am Launcher/OS) |
| **Schicht 1 — Daten-Schicht** | Fängt Gateway-Events & HTTP-Requests ab und modifiziert sie | **Hoch** (hängt am Discord-Protokoll) |
| **Schicht 2 — Native Hooks** | Überschreibt Mana-Theme-Tokens, injiziert UI-Elemente in GPUI | **Niedrig** (braucht Offsets/Signaturen pro Build) |
| **Schicht 3 — Plugin-Runtime** | Führt TypeScript-Plugins isoliert in QuickJS aus, stellt stabile API bereit | **Hoch** (eigene API-Grenze) |

---

### 3.1 Schicht 0: Loader, Installer & Safe-Mode (`voxcord-installer`, `voxcord-loader`)

#### Plattform-Strategien
1. **Windows (einfachster Pfad, größter Markt):**
   - **DLL-Proxying:** Eine eigene Proxy-DLL unter dem Namen einer Systembibliothek (z. B. `version.dll` oder `dbghelp.dll`) neben die Phoenix-Executable legen. Alle Original-Exports werden an die echte System-DLL weitergeleitet, während `DllMain` asynchron `voxcord-core` initialisiert.
   - Alternative/Ergänzung: Wrapper im Launcher-Pfad.
2. **Linux:**
   - `LD_PRELOAD` über ein Wrapper-Skript / angepasste `.desktop`-Datei. Kein Signatur-Problem.
3. **macOS (schwierigster Pfad):**
   - **Pfad A (Proxy-Only, falls `LIBDISCORD_*` funktioniert):** Ein leichtgewichtiger Launcher startet das unveränderte, original signierte `Discord.app` mit gesetzten Umgebungsvariablen gegen einen lokalen Voxcord-Proxy. Kein Resign, kein Keychain-Bruch — deckt Schicht 1 + Schicht 3 ab, aber nicht Schicht 2 (Native UI/Theme-Hooks).
   - **Pfad B (Vollständiges Modding):** Kopie des Phoenix-Bundles anlegen, `LC_LOAD_DYLIB` für `libvoxcord.dylib` einfügen (z. B. via `insert_dylib` / `macho`), Hardened-Runtime-Flags anpassen und ad-hoc (oder mit lokalem User-Zertifikat) neu signieren. Umgang mit Keychain/DAVE wird in Phase 0 geklärt.

#### Update-Resilienz & Safe-Mode
- **Auto-Re-Patch:** Der Installer/Watcher erkennt neue `phoenix-<version>`-Verzeichnisse und wendet den Loader automatisch erneut an.
- **Crash-Schutz (Safe-Mode):**
  - Beim Start wird ein Boot-Marker geschrieben und nach stabilem Lauf (z. B. 10 Sekunden ohne Crash) wieder gelöscht.
  - Schlägt der Start zweimal hintereinander fehl oder hält der User `Shift` beim Start gedrückt, bootet Voxcord im **Safe-Mode** (nur Schicht 0 + NoTrack, alle Plugins und Native Hooks deaktiviert) und zeigt einen Hinweis im Begleitfenster.
- **Unbekannter Build:** Findet `voxcord-core` für einen brandneuen Phoenix-Build keine gültigen Offsets, fallen Schicht-2-Hooks sauber zurück (Graceful Degradation), statt den Client zum Absturz zu bringen.

---

### 3.2 Schicht 1: Daten- & Protokoll-Schicht (`voxcord-net`)

Schicht 1 ist das strategische Rückgrat von Voxcord, weil sie unabhängig von GPUI-Interna funktioniert und einen überraschend großen Teil der beliebtesten Vencord-Plugins ermöglicht.

#### Zwei Implementierungswege
- **Weg A — Lokaler HTTP/WebSocket-Proxy (bevorzugt, falls `LIBDISCORD_*` im Stable-Build aktiv):**
  - Lokaler TLS/HTTP- + WebSocket-Proxy (`tokio`, `hyper`, `tokio-tungstenite`) auf `127.0.0.1`.
  - Kein Eingriff in die Binary für Schicht 1 nötig; funktioniert plattformübergreifend identisch.
- **Weg B — In-Process Network/Gateway-Interception (Fallback / Ergänzung):**
  - Hooks auf Gateway-Dispatch / WebSocket-Frame-Handler und REST-Client-Layer innerhalb von `libdiscord` (über Schicht 2 / Sigscan).

#### Kern-Funktionen auf Schicht 1
- **NoTrack & Crash-Schutz (Pflicht ab Tag 1):** Blockieren von `/api/v*/science`, Telemetrie-Endpunkten und Sentry/Error-Reporting (`errmon`), damit durch Voxcord verursachte Abstürze oder Abweichungen niemals an Discord gemeldet werden.
- **MessageLogger:** `MESSAGE_DELETE`- und `MESSAGE_DELETE_BULK`-Events abfangen und verwerfen oder lokal in ein markiertes `MESSAGE_UPDATE` umschreiben; alte Versionen bei `MESSAGE_UPDATE` lokal cachen.
- **SilentTyping:** Ausgehende `POST /channels/*/typing`-Requests droppen.
- **Experiments & Client-Features:** Lokale Experiment-Flags / Nitro-Client-Themes (`client_theme`) in den Client-State/Config-Antworten freischalten.
- **Weitere Daten-Plugins:** Lokale Nicknames, Nachrichten-Übersetzung, Read-All, Fake-Deafen/Mute-Status (sofern rein clientseitig und ToS-verträglich), Link-Sanitizer (Tracking-Parameter entfernen).

---

### 3.3 Schicht 2: Native Hooks & Theme-Engine (`voxcord-core`, `voxcord-theme`)

#### Signatur-Scanning & Offset-Auflösung
Da Phoenix vollständig gestrippt ist und häufig neue Builds erscheinen, darf Voxcord niemals hartcodierte Adressen nutzen:
1. **Offline-Analyse (`tools/sigscan`):** Sucht in einem neuen Build anhand stabiler Anker (`.rs`-Dateipfade, Typnamen-Strings, Konstanten) nach XRefs in den Code-Segmenten und extrahiert eindeutige Byte-Muster (Signaturen mit Wildcards für relative Offsets).
2. **Versionierte Offset-Datenbank (`offsets.json`):** Pro Build-Hash / `CFBundleVersion` und Plattform/Architektur (`win-x64`, `mac-arm64`, `linux-x64`) werden geprüfte Offsets und Signaturen bereitgestellt.
3. **Runtime-Verifikation:** Beim Start verifiziert `voxcord-core` jede Signatur vor dem Setzen eines Hooks. Stimmt ein Muster nicht eindeutig überein, wird genau dieser Hook deaktiviert und ein Diagnose-Log geschrieben.

#### Theme-Engine ohne CSS (`voxcord-theme`)
Weil Phoenix GPUI statt CSS nutzt, wird Theming neu gedacht:
- **Hook-Ziel:** Der Token-Resolver des Mana-Design-Systems (`mana-gpui-tokens`), der semantische Token-IDs in RGBA/HSLA-Farben und Elevation/Density-Werte übersetzt.
- **Eigenes Theme-Format (TOML / JSON):**
  ```toml
  [meta]
  name = "Catppuccin Mocha"
  author = "Community"
  version = "1.0.0"

  [tokens]
  background-primary = "#1e1e2e"
  background-secondary = "#181825"
  background-hover = "#313244"
  background-active = "#45475a"
  text-primary = "#cdd6f4"
  text-secondary = "#bac2de"
  text-muted = "#6c7086"
  interactive-muted = "#585b70"
  brand-500 = "#cba6f7"
  ```
- **Vencord/BetterDiscord CSS-Importer:** Parst bestehende `.theme.css`-Dateien, extrahiert bekannte CSS-Custom-Properties (`--background-primary`, `--text-normal`, `--brand-experiment` usw.) und erzeugt automatisch ein Voxcord-TOML-Theme.
- **Live-Reload:** File-Watcher auf dem Theme-Ordner aktualisiert die Token-Tabelle im Speicher und triggert ein GPUI-Redraw.
- **Bewusste Grenze:** Freie CSS-Layout-Umbauten (z. B. `display: none` auf beliebigen DOM-Knoten oder komplexe Flexbox-Overrides) sind nativ nicht 1:1 abbildbar. Ausgewählte Layout-Optionen (z. B. kompakte Abstände, versteckte Elemente) werden stattdessen über dedizierte Hooks/Flags angeboten.

#### UI-Eingriffe (Phase 3)
Spätere, gezielte Hooks auf definierte GPUI-Views:
- Eigener „Voxcord“-Bereich in `discord_desktop_user_settings`.
- Erweiterbare Einträge in Kontextmenüs (Nachricht, User, Kanal).
- Buttons in der Chat-Eingabeleiste und Custom-Badges in Nachrichten/Profilen.

---

### 3.4 Schicht 3: Plugin-Runtime, SDK & Settings-UI (`voxcord-js`, `voxcord-ui`, `sdk/`)

#### Warum TypeScript in QuickJS statt nativer Rust-Plugins?
1. **Keine stabile ABI in Rust:** Native Rust-Plugins müssten für jeden Compiler-/Voxcord-Build neu kompiliert werden und könnten den gesamten Prozess zum Absturz bringen.
2. **Community-Kompatibilität:** Tausende Entwickler aus dem Vencord-/BetterDiscord-Ökosystem schreiben bereits TypeScript.
3. **Sicherheit & Komfort:** Eine eingebettete JS-Engine (z. B. **QuickJS** via `rquickjs`) erlaubt schnelle Ladezeiten, geringen Speicherbedarf, kontrollierte Capabilities (Sandboxing) und Hot-Reload ohne Neustart.

#### Entwurf der Plugin-API (`@voxcord/types`)
```ts
import { definePlugin, gateway, settings } from "@voxcord/types";

export default definePlugin({
  name: "MessageLogger",
  description: "Behält gelöschte und bearbeitete Nachrichten lokal sichtbar.",
  authors: [{ name: "Voxcord" }],

  settings: {
    ignoreBots: {
      type: "boolean",
      default: true,
      description: "Bot-Nachrichten ignorieren",
    },
    deletedPrefix: {
      type: "string",
      default: "[Gelöscht] ",
      description: "Markierung für gelöschte Nachrichten",
    },
  },

  start(ctx) {
    ctx.gateway.intercept("MESSAGE_DELETE", (event, action) => {
      if (ctx.settings.get("ignoreBots") && event.cachedAuthor?.bot) return;
      action.replaceWith("MESSAGE_UPDATE", {
        ...event.cachedMessage,
        content: `${ctx.settings.get("deletedPrefix")}${event.cachedMessage?.content ?? ""}`,
      });
    });
  },

  stop() {
    // Ressourcen und registrierte Hooks werden vom Runtime-Context automatisch aufgeräumt
  },
});
```

#### Begleit-UI (`voxcord-ui`)
- **Phase 1–2:** Ein eigenes leichtgewichtiges Begleitfenster, gebaut mit dem **quelloffenen GPUI** (damit Look & Feel nativ zu Phoenix passen). Es kommuniziert über einen lokalen IPC-Socket (Unix Domain Socket / Windows Named Pipe) mit `voxcord-core` zur Verwaltung von Plugins, Einstellungen, Themes, Logs und Safe-Mode.
- **Phase 3:** Nahtlose Einbettung als eigener Settings-Tab direkt in Phoenix; das Begleitfenster bleibt als Fallback / Safe-Mode-Tool erhalten.

---

## 4. Geplante Repository-Struktur

```text
voxcord/
├── Cargo.toml                 # Rust Workspace
├── docs/
│   ├── PLAN.md                # Dieses Dokument (Master-Architektur & Roadmap)
│   └── recon/                 # Reverse-Engineering-Notizen pro Phoenix-Build
│       └── phoenix-2.0.101321.md
├── crates/
│   ├── voxcord-installer/     # CLI/GUI-Installer, Build-Erkennung, Auto-Re-Patch
│   ├── voxcord-loader/        # Plattform-Einstiegspunkt (Win Proxy-DLL / macOS dylib / Linux so)
│   ├── voxcord-core/          # Hook-Engine, Sigscan-Verifier, Safe-Mode, IPC-Server
│   ├── voxcord-net/           # Lokaler Proxy & Gateway/REST-Interception (Schicht 1)
│   ├── voxcord-theme/         # Mana-Token-Overrides, TOML-Parser, CSS-Importer, Live-Reload
│   ├── voxcord-js/            # QuickJS-Runtime (rquickjs), Plugin-Lifecycle & Bridge
│   └── voxcord-ui/            # Begleitfenster (Open-Source GPUI) für Settings & Diagnose
├── sdk/
│   ├── types/                 # @voxcord/types TypeScript-Definitionen
│   └── template/              # Starter-Vorlage für Community-Userplugins
├── plugins/                   # Eingebaute Standard-Plugins (TypeScript)
│   ├── no-track/
│   ├── message-logger/
│   ├── silent-typing/
│   ├── experiments/
│   └── client-theme-unlock/
└── tools/
    └── sigscan/               # Offline-Analyzer: Phoenix-Binary → offsets.json
```

---

## 5. Phasenplan & Meilensteine

### Phase 0: Erkundung, Machbarkeit & Go/No-Go (JETZT)
Ziel dieser Phase ist es, alle technischen Unbekannten vor dem Schreiben der eigentlichen Architektur zu klären. Am Ende steht eine belastbare Go/No-Go-Entscheidung pro Plattform und die Wahl zwischen Proxy-Pfad und In-Process-Pfad für Schicht 1.

- [ ] **Exp 0.1 — Umgebungsvariablen testen (`LIBDISCORD_*`):**  
  Phoenix mit umgeleiteter `LIBDISCORD_API_BASE` und `LIBDISCORD_GATEWAY_URL` gegen einen lokalen Dummy-Server starten und prüfen, ob der Stable-Build diese Variablen respektiert (inkl. TLS/Certificate-Pinning-Check).
- [ ] **Exp 0.2 — macOS Resign & Dylib-Injektion:**  
  Eine isolierte Kopie von `phoenix-2.0.101321/Discord.app` erstellen, eine minimale Test-Dylib via `LC_LOAD_DYLIB` laden, ad-hoc neu signieren und exakt dokumentieren, was funktioniert und was bricht (Login, Keychain, Voice/DAVE, Crash-Handler, Updater).
- [ ] **Exp 0.3 — Disassembly-PoC & automatisches Sigscanning:**  
  In Ghidra oder Binary Ninja über die vorhandenen `.rs`-Pfad-Strings zwei Zielfunktionen lokalisieren:
  1. Gateway-Event-Dispatch (oder REST-Request-Builder)
  2. Mana-Theme-Token-Auflösung
  Anschließend ein kleines Skript in `tools/sigscan/` bauen, das beide Funktionen automatisch anhand von Byte-Mustern/XRefs wiederfindet.
- [ ] **Exp 0.4 — Integritätsprüfungen & Telemetrie prüfen:**  
  Binary auf Anti-Tamper, Code-Signatur-Selbstprüfungen, Sentry/Errmon-Uploads und Crash-Reporting untersuchen.
- [ ] **Exp 0.5 — Windows-Build-Analyse (sobald Windows-Umgebung verfügbar):**  
  Aufbau der Windows-Phoenix-Installation prüfen (Executable, DLL-Suchpfad, Code-Signing, Debug-Strings, `version.dll`-Proxy-Test).

**Exit-Kriterium Phase 0:** Dokumentierter Recon-Bericht in `docs/recon/`, Entscheidung für Start-Plattform und Schicht-1-Architektur (Proxy vs. In-Process).

---

### Phase 1: MVP — Lauffähiger Kern & Daten-Schicht
- [ ] Cargo-Workspace & Grundstruktur anlegen (`voxcord-core`, `voxcord-net`, `voxcord-js`, `voxcord-ui`, `voxcord-loader`).
- [ ] Loader + Safe-Mode + lokales Logging auf der primären Zielplattform.
- [ ] Schicht 1 funktionsfähig: Gateway- und REST-Interception inkl. **NoTrack** (Analytics & Sentry blockiert).
- [ ] QuickJS-Runtime (`voxcord-js`) mit `@voxcord/types` und Plugin-Lifecycle (`start`/`stop`, persistente Settings).
- [ ] Begleitfenster (`voxcord-ui`) zur Plugin-Steuerung und Status-/Log-Anzeige.
- [ ] Erste 5 eingebaute Plugins:
  1. `NoTrack`
  2. `MessageLogger`
  3. `SilentTyping`
  4. `Experiments`
  5. `ClientThemeUnlock` (schaltet bestehende Nitro-Client-Themes lokal frei als erster Theme-Ersatz)

**Exit-Kriterium Phase 1:** Ein Entwickler kann Voxcord installieren, Phoenix normal nutzen und eigene TypeScript-Plugins schreiben, die Gateway-Events und API-Requests manipulieren.

---

### Phase 2: Theme-Engine (`voxcord-theme`)
- [ ] Stabiler Hook auf den Mana-Token-Resolver (Schicht 2) mit automatischem Fallback bei unbekanntem Build.
- [ ] Voxcord-Theme-Format (TOML/JSON) + Validierung + Token-Referenzliste.
- [ ] CSS-Variablen-Importer für bestehende Vencord-/BetterDiscord-Themes.
- [ ] Live-Reload beim Speichern von Theme-Dateien.
- [ ] Theme-Picker & Token-Inspektor im Begleitfenster.

**Exit-Kriterium Phase 2:** Beliebige Farbpaletten lassen sich per TOML oder importierter `.theme.css` live auf die gesamte Phoenix-Oberfläche anwenden.

---

### Phase 3: Native UI-Integration
- [ ] Integration der Voxcord-Einstellungen direkt in Phoenix' Settings-Navigation (`discord_desktop_user_settings`).
- [ ] Plugin-UI-API für Kontextmenü-Einträge, Chatbar-Buttons und Custom-Badges.
- [ ] Ausgewählte Layout-/Visibility-Toggles (z. B. unerwünschte Upsell-/Shop-Buttons ausblenden).

---

### Phase 4: Automatisierung & Ökosystem
- [ ] **Automatisierte Offset-CI:**  
  Pipeline, die neue Phoenix-Builds (Stable, PTB, Canary) erkennt, `tools/sigscan` ausführt, die gefundenen Offsets verifiziert und eine signierte `offsets.json`-Datenbank veröffentlicht, die Voxcord beim Start automatisch nachlädt.
- [ ] **Cross-Platform-Installer:** Ein-Klick-Installer für Windows, macOS und Linux mit Update-Erkennung und sauberem Deinstallationspfad.
- [ ] **Community-Store & Dokumentation:** Kuratierte Plugin- & Theme-Registry, Entwickler-Docs, CLI zum Erstellen und Testen neuer Plugins.

---

## 6. Risiken, Gegenmaßnahmen & Rahmenbedingungen

| Risiko | Bewertung | Gegenmaßnahme |
|---|---|---|
| **Hoher Update-Takt von Phoenix** (Build `101321` deutet auf sehr häufige Releases hin) | **Hoch** | Schicht 1 vom Binary-Layout entkoppeln; automatische Offset-CI ab Phase 4; Graceful Degradation statt Crash bei neuem Build |
| **Abstürze & Telemetrie-Leaks** | **Hoch** | `NoTrack` & Sentry-Unterdrückung ab Tag 1 zwingend aktiv; Safe-Mode nach fehlgeschlagenem Start |
| **Discord Terms of Service / Account-Sicherheit** | **Mittel–Hoch** | Strikte Policy gegen Selfbots, automatisiertes Senden/Spamming oder API-Missbrauch (orientiert an Vencords Richtlinien); rein clientseitige Modifikationen |
| **Anti-Tamper / Integritätsprüfungen durch Discord** | **Mittel** | Proxy-Pfad (falls möglich) als unauffälligste Schicht-1-Option priorisieren; minimale, saubere Eingriffe; frühe Prüfung in Phase 0 |
| **Rechtliche Grenzen** | **Mittel** | Niemals Discord-Binaries, Assets oder extrahierten Code weiterverteilen — ausschließlich lokale Patcher/Loader und eigene Clean-Room-Implementierungen. *(Hinweis: In Deutschland regelt § 69e UrhG Dekompilierung zur Interoperabilität unter engen Bedingungen — dies ist keine Rechtsberatung.)* |
| **Markt-Timing** | **Niedrig (Chance)** | Solange der Electron-Fallback existiert, laufen Vencord/Vesktop weiter. Das gibt Vorlaufzeit, um Fundament und Architektur sauber aufzubauen, bevor Phoenix für alle ausgerollt und Electron abgeschaltet wird. |

---

## 7. Offene Entscheidungen

Vor Beginn der Implementierung (Phase 1) zu klären:

1. **Primäre Zielplattform:** Start auf **Windows** (einfachste Injection, größter Markt — setzt Windows-PC oder VM voraus) oder **macOS** (direkt auf dem aktuellen Entwicklungsrechner, aber härtere Code-Signing-/Keychain-Hürden)?
2. **Lizenzmodell:** Open Source unter **GPL-3.0** (wie Vencord — fördert Vertrauen in der Community bei einem Client-Mod) oder permissive Lizenz (MIT/Apache-2.0)?
3. **Start von Phase 0:** Freigabe für **Experiment 0.1** (Test von `LIBDISCORD_API_BASE` / `LIBDISCORD_GATEWAY_URL` gegen einen lokalen Dummy-Server).

---

## 8. Quellen & Referenzen

- [Discord Support: Discord Phönix mit Nitro-Frühzugriff](https://support.discord.com/hc/de/articles/45653406599575-So-probierst-du-Discord-Ph%C3%B6nix-mit-Nitro-Fr%C3%BChzugriff-aus#h_what_is_discord_phoenix)
- [Vencord (GitHub)](https://github.com/Vendicated/Vencord)
- [Basic Tutorials: Discord Phoenix Launches](https://basic-tutorials.com/news/discord-phoenix-launches-heres-how-to-activate-the-new-rust-client/)
- [Mantbyte: Project Phoenix, Rust and GPUI](https://mantbyte.github.io/tech/2026/11/19/discord-project-phoenix-rust-gpui.html)
- [RustCord: Discord Rust client guide](https://rustcord.net/guides/discord-rust-client/)
- [TweakTown: Discord rolls out Phoenix](https://www.tweaktown.com/news/115248/discord-starts-rolling-out-its-rust-based-phoenix-client-promising-lower-ram-and-cpu-usage/index.html)
