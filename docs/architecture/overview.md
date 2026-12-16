# Architecture Overview

This document describes how Voxcord's layers interact at runtime, its process boundaries, the local IPC protocol, and the filesystem layout on macOS, Windows, and Linux.

---

## 1. Design Principles

1. **Decoupling from Discord Builds:** Everything bound to Discord's wire protocol or Voxcord's own plugin API (Layers 1 & 3) must never depend directly on binary offsets.
2. **Graceful Degradation Over Crashes:** When a new Phoenix build ships and a native target fails verification, Voxcord disables only that specific hook — Discord still launches normally, and Layers 1 & 3 continue working.
3. **Zero Telemetry Leakage:** Crashes, panics, or anomalous events caused by Voxcord must never reach Discord's `/science`, Sentry, or `errmon` endpoints.
4. **Least Privilege for Plugins:** No plugin may ever access the user's Discord auth token, arbitrary filesystem paths outside its scoped storage, or host processes. Plugins are opt-in (all off by default).
5. **Platform Parity (macOS & Windows in Parallel):** The core crates (`voxcord-core`, `voxcord-net`, `voxcord-state`, `voxcord-theme`, `voxcord-js`, `voxcord-ui`) are platform-agnostic Rust. OS-specific code lives only in `voxcord-launcher` (`macos_native.rs`, `windows_native.rs`, CA trust), `native/macos/voxcord_settings.m`, `voxcord-win-native`, and the desktop app `voxcord-app`.

---

## 2. Runtime Topology

Voxcord runs as one local process (`voxcord run`) next to Discord. Discord always talks to the network through Voxcord's local proxy. With `--themed`, Discord additionally gets the native settings integration (macOS: Voxcord's isolated APFS copy of Discord with `libvoxcord_settings.dylib`; Windows: `voxcord_win_native.dll` shipped with Voxcord).

For end users, **Patch Discord** in the desktop app registers a background service (`voxcord-app --background`, autostarted at login via the macOS LaunchAgent `dev.voxcord.agent` or the Windows `HKCU\…\Run` entry "Voxcord"). When the user starts Discord normally, the service restarts it once through `voxcord run --themed`. Discord's own files are never modified. **Remove** in the app (or `voxcord uninstall`) undoes all of this.

```mermaid
flowchart LR
    subgraph AppProc["Process: voxcord-app (desktop app / --background service)"]
        App["Patch / Repair / Remove, Discord-start watcher"]
    end

    subgraph VoxProc["Process: voxcord (CLI / engine)"]
        LocalProxy["voxcord-net TLS proxy (127.0.0.1:18443)"]
        StateMirror["voxcord-state (LRU + SQLite)"]
        JSWorker["voxcord-js worker thread (QuickJS)"]
        IPCServer["Authenticated JSON-RPC IPC (127.0.0.1:18444)"]
        UIServer["voxcord-ui panel server (127.0.0.1:18445, --themed only)"]
    end

    subgraph DiscordProc["Process: Discord Phoenix"]
        PhoenixNet["libdiscord networking (REST / Gateway)"]
        Native["Settings integration (dylib / DLL, --themed only)"]
        Panel["Embedded panel (WKWebView / WebView2)"]
    end

    DiscordAPI["Discord REST / Gateway"]

    App -->|"runs voxcord doctor / ca install / run --themed / stop / uninstall"| VoxProc
    App <-->|"status, stop"| IPCServer
    PhoenixNet <-->|"--proxy-server (CONNECT)"| LocalProxy
    LocalProxy <--> DiscordAPI
    LocalProxy <--> StateMirror
    LocalProxy <-->|"Bounded channel + 25 ms budget"| JSWorker
    Native --> Panel
    Panel <-->|"HTTP + per-session token"| UIServer
    UIServer <-->|"Authenticated JSON-RPC"| IPCServer
    IPCServer <--> JSWorker
```

### Why `voxcord-js` Runs on a Dedicated Worker Thread
- The proxy's networking tasks must **never** be blocked by slow or buggy plugin JavaScript.
- Synchronous interception calls (e.g., `gateway.intercept`) dispatch events over a bounded channel to the `voxcord-js` worker with a strict **timeout budget** (default: `25 ms` per event). If a plugin exceeds the budget, the original event passes through untouched, a fault is recorded, and repeated faults trip a circuit breaker that pauses the plugin.

---

## 3. IPC Contract (`voxcord` ↔ `voxcord-ui` / `voxcord-app` / CLI)

The running `voxcord` process exposes a small JSON-RPC 2.0 API. Its clients are the settings-panel server (`voxcord-ui`), the CLI (`voxcord status`, `voxcord plugins enable/disable`, `voxcord stop`), and the desktop app.

### Transport & Authentication
- **Transport:** loopback TCP on `127.0.0.1:<ipc_port>` (default `18444`, set in `config.toml`); never bound to `0.0.0.0`.
- **Authentication:** on startup a fresh 256-bit random token is generated and written together with the port to `<data_dir>/ipc.token` (JSON `{ "port", "token" }`, mode `0600` on Unix). Every request must carry this token; mismatches are rejected with error `-32001`.
- **Session check:** a leftover `ipc.token` from a killed process is detected by probing the port (`voxcord doctor` reports it as stale).

### Methods (implemented)

| Method | Purpose |
|---|---|
| `voxcord.status` | Version, proxy address, Safe Mode, NoTrack state, loaded plugins, state-mirror stats, live metrics |
| `voxcord.shutdown` | Graceful stop of the session (used by `voxcord stop` and the app) |
| `plugins.list` | Plugins with state and capabilities |
| `plugins.setEnabled` | Enable/disable a plugin live (`{ id, enabled }`) |
| `state.stats` | State-mirror statistics |
| `themes.apply` | Apply a theme (`{ id, restart }`); Discord restarts with the new colors |
| `themes.reset` | Back to Discord's stock colors (`{ restart }`) |

### Planned
`plugins.reload`, per-plugin settings (`plugins.getSettings` / `plugins.setSetting`), a redacted diagnostics export, and server-push notifications (`log.entry`, `hook.degraded`, `plugin.fault`).

---

## 4. Filesystem Layout

All user data, plugins, themes, and certificates live strictly **outside** Discord's installation directory, so Discord updates never wipe user files and Discord's own files are never modified.

| Purpose | macOS | Windows | Linux |
|---|---|---|---|
| **Config (`config.toml`)** | `~/Library/Application Support/dev.voxcord.Voxcord/` | `%APPDATA%\voxcord\Voxcord\config\` | `${XDG_CONFIG_HOME:-~/.config}/voxcord/` |
| **Data directory** | `~/Library/Application Support/dev.voxcord.Voxcord/` | `%LOCALAPPDATA%\voxcord\Voxcord\data\` | `${XDG_DATA_HOME:-~/.local/share}/voxcord/` |

### Contents of the Data Directory
```text
<data_dir>/
├── certs/
│   ├── ca.pem                   # Per-machine local CA certificate (trusted via `voxcord ca install`)
│   └── ca.key                   # Its private key — never share
├── state.sqlite                 # Optional SQLite cache for voxcord-state
├── boot.lock                    # Boot counter for automatic Safe Mode
├── ipc.token                    # IPC port + session token of the running session (0600)
├── plugins/                     # Fallback plugin dir, used only if no built-in plugins dir exists
├── themes/                      # User themes (*.toml)
├── themed-phoenix/              # macOS only: Voxcord's isolated APFS copy of Discord.app,
│                                #   clone.json (build stamp), settings_rva.txt
└── win_offsets.json             # Windows only: cached scan results for the installed Discord.exe
```

Built-in plugins and themes are read from the install (`Voxcord.app/Contents/Resources` on macOS, the install folder on Windows), or from `./plugins` and `./themes` in a development checkout. Themes from all of these locations plus `<data_dir>/themes/` are merged; for plugins, only the first existing directory is used (`--plugins-dir` overrides it).

---

## 5. Coexistence with Electron & Multi-Channel Support

- Discord currently allows toggling between Phoenix and Electron; Voxcord only ever launches Phoenix builds (discovered per channel: `stable`, `ptb`, `canary`). Electron installs are never touched, so Vencord/Vesktop can coexist.
- The channel (`config.toml` or `--channel`) selects which Discord install is launched. Config, data, IPC, and state are shared across channels; per-channel isolation is not implemented.

---

## Related Documents

- [Layer 0: Launcher, Safe Mode & Updater Coexistence](layer-0-loader.md)
- [Layer 1: Network & State Layer](layer-1-network-state.md)
- [Layer 2: Native Hooks & Theme Engine](layer-2-hooks-themes.md)
- [Specification: Plugin API](../specs/plugin-api.md)
