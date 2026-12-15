# Architektur-Übersicht

Dieses Dokument beschreibt das Zusammenspiel aller vier Voxcord-Schichten, die Prozess- und Thread-Grenzen, das lokale IPC-Protokoll sowie das Dateisystem-Layout für macOS, Windows und Linux.

---

## 1. Designprinzipien

1. **Entkopplung von Discord-Builds:** Alles, was am Discord-Protokoll oder an Voxcords eigener Plugin-API hängt (Schicht 1 & 3), darf niemals direkt von Binary-Offsets abhängen.
2. **Graceful Degradation vor Absturz:** Wenn ein neuer Phoenix-Build erscheint und eine Signatur aus Schicht 2 nicht passt, schaltet Voxcord genau diesen Hook ab — Discord startet normal weiter und Schicht 1 + 3 laufen weiter.
3. **Zero-Telemetry-Leakage:** Keine durch Voxcord erzeugten Crashes, Panics oder ungewöhnlichen Events dürfen jemals an Discords `/science`-, Sentry- oder `errmon`-Endpunkte gelangen.
4. **Least Privilege für Plugins:** Kein Plugin darf jemals Zugriff auf den Discord-Auth-Token, das Dateisystem außerhalb seines Storage-Scopes oder beliebige Prozesse bekommen.
5. **Plattformparität (macOS & Windows parallel):** Kernlogik (`voxcord-core`, `voxcord-net`, `voxcord-state`, `voxcord-theme`, `voxcord-js`, `voxcord-ui`) ist plattformunabhängig in Rust; nur `voxcord-loader`, Teile von `voxcord-installer` und das Hook-Backend sind plattformspezifisch.

---

## 2. Prozess- & Thread-Topologie

Je nach Ergebnis aus Phase 0 (Proxy-Modus vs. In-Process-Modus) ergeben sich zwei Betriebsarten, die dieselbe Plugin- und UI-API teilen:

```mermaid
flowchart LR
    subgraph DiscordProc["Prozess: Discord Phoenix"]
        PhoenixMain["Phoenix Main / GPUI Render Thread"]
        PhoenixNet["libdiscord Tokio Runtime (REST / Gateway)"]
        Loader["voxcord-loader (Schicht 0)"]
        HookCore["voxcord-core (Schicht 2: Hooks & Mana-Themes)"]
        IPCServer["IPC Server (Unix Socket / Named Pipe)"]
        JSWorker["voxcord-js Worker Thread (QuickJS)"]
        StateMirror["voxcord-state (LRU + SQLite)"]
    end

    subgraph ProxyProc["Optional separater Prozess: voxcord-net (Proxy-Modus)"]
        LocalProxy["Lokaler HTTP/WS Proxy (127.0.0.1)"]
    end

    subgraph UIProc["Separater Prozess: voxcord-ui (Begleitfenster)"]
        GPUIWindow["Open-Source GPUI Settings & Log Window"]
    end

    DiscordAPI["Discord REST / Gateway"]

    Loader --> HookCore
    HookCore <--> PhoenixMain
    PhoenixNet <-->|LIBDISCORD_* oder In-Process Hook| LocalProxy
    LocalProxy <--> DiscordAPI
    LocalProxy <--> StateMirror
    LocalProxy <-->|Bounded Channel + Timeout| JSWorker
    HookCore <--> JSWorker
    GPUIWindow <-->|Authentifiziertes JSON-RPC 2.0| IPCServer
    IPCServer <--> HookCore
    IPCServer <--> JSWorker
```

### Warum `voxcord-js` auf einem eigenen Thread läuft
- Phoenix' GPUI-Render-Thread und `libdiscord`s Netzwerk-Threads dürfen **niemals** durch langsamen oder fehlerhaften Plugin-JavaScript-Code blockiert werden.
- Synchrone Interception-Aufrufe (z. B. `gateway.intercept`) senden das Event über einen begrenzten Kanal an den `voxcord-js`-Worker mit strengem **Timeout-Budget** (Standard: `25 ms` pro Event). Läuft ein Plugin ins Timeout, wird das Event unverändert durchgereicht, das Plugin verwarnt und nach wiederholten Timeouts deaktiviert.

---

## 3. IPC-Vertrag (`voxcord-core` ↔ `voxcord-ui`)

In Phase 1–2 ist die Voxcord-Einstellungsoberfläche (`voxcord-ui`) ein eigenständiger Prozess auf Basis des quelloffenen Zed-GPUI. Ab Phase 3 dient sie weiterhin als Safe-Mode- und Diagnose-Konsole.

### Transport & Authentifizierung
- **macOS / Linux:** Unix Domain Socket unter `<runtime_dir>/voxcord-<channel>.sock` mit Dateirechten `0600` (nur aktueller User).
- **Windows:** Named Pipe `\\.\pipe\voxcord-<sid>-<channel>` mit restriktiver DACL (nur aktueller User-SID).
- **Handshake:** Beim Start generiert `voxcord-core` ein 256-Bit-Session-Token und schreibt es mit `0600`/User-ACL in `<runtime_dir>/ipc.token`. Jeder IPC-Client muss sich im ersten Frame mit diesem Token authentifizieren.

### Protokoll (JSON-RPC 2.0 über Newline-delimited JSON)
- **Requests (`voxcord-ui` → `voxcord-core`):**
  - `system.status` → Build-Version, SHA-256, Modus (`normal` | `safe-mode` | `proxy-only`), aktive Schichten, Hook-Status.
  - `plugins.list` / `plugins.enable` / `plugins.disable` / `plugins.reload`
  - `plugins.getSettings` / `plugins.setSetting`
  - `themes.list` / `themes.apply` / `themes.importCss` / `themes.inspectTokens`
  - `diagnostics.exportBundle` → erzeugt redigiertes Support-Archiv (ohne Tokens/PII).
- **Server-Push-Notifications (`voxcord-core` → `voxcord-ui`):**
  - `log.entry` (Live-Log-Stream)
  - `hook.degraded` (Hook wegen Signatur-Mismatch deaktiviert)
  - `plugin.fault` (Exception oder Timeout in einem Plugin)

---

## 4. Dateisystem-Layout (Multi-Plattform & Multi-Channel)

Alle Nutzerdaten, Plugins, Themes und Logs liegen strikt **außerhalb** des Discord-Installationsverzeichnisses, damit Discord-Updates niemals Nutzerdaten löschen.

| Zweck | macOS | Windows | Linux |
|---|---|---|---|
| **Basis-Datenordner** | `~/Library/Application Support/Voxcord/` | `%APPDATA%\Voxcord\` | `${XDG_CONFIG_HOME:-~/.config}/voxcord/` |
| **Cache / Runtime** | `~/Library/Caches/Voxcord/` | `%LOCALAPPDATA%\Voxcord\` | `${XDG_CACHE_HOME:-~/.cache}/voxcord/` |

### Verzeichnisstruktur innerhalb des Basis-Ordners
```text
Voxcord/
├── config.toml                  # Globale Einstellungen (Channel, Safe-Mode, Update-Kanal)
├── channels/
│   ├── stable/
│   │   ├── state.db             # Optionaler SQLite-Cache von voxcord-state
│   │   ├── boot.lock            # Boot-Counter für automatische Safe-Mode-Erkennung
│   │   └── ipc.token            # Ephemeres IPC-Session-Token (0600)
│   ├── ptb/
│   └── canary/
├── plugins/
│   ├── installed/               # Vor-gebundelte `.vxplugin`-Archive
│   ├── dev/                     # Lokale Userplugins (Hot-Reload)
│   └── storage/                 # Isolierter Key-Value-Speicher pro Plugin-ID
├── themes/
│   ├── *.toml                   # Voxcord-Themes
│   └── imported/                # Aus .theme.css konvertierte Themes
├── offsets/
│   ├── offsets.json             # Aktuelle Ed25519-signierte Offset-Datenbank
│   └── offsets.json.sig         # Detached Ed25519-Signatur
├── backups/                     # Original-Backups (nur falls macOS-Bundle-Mod nötig)
└── logs/
    └── voxcord-YYYY-MM-DD.log   # Rotierte, token-redigierte Diagnose-Logs
```

---

## 5. Koexistenz mit Electron & Multi-Channel

Da Discord derzeit das Zurückschalten zwischen Phoenix und Electron im selben Client erlaubt und Nutzer parallel **Stable**, **PTB** und **Canary** installieren können:
- Jeder Release-Kanal erhält eine eigene Channel-ID (`stable`, `ptb`, `canary`), eigenen IPC-Socket und eigenen State-Cache.
- Der Installer prüft explizit, ob das Zielverzeichnis ein Phoenix-Build ist (Marker: `phoenix-<ver>` / GPUI-Binary). Electron-Builds werden von Voxcord niemals angefasst, sodass Vencord/Vesktop im Electron-Modus konfliktfrei weiterlaufen können.

---

## Weiterführende Dokumente

- [Schicht 0: Loader, Installer & Safe-Mode](layer-0-loader.md)
- [Schicht 1: Netzwerk- & State-Schicht](layer-1-network-state.md)
- [Schicht 2: Native Hooks & Theme-Engine](layer-2-hooks-themes.md)
- [Spezifikation: Plugin-API](../specs/plugin-api.md)
