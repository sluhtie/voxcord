# Architecture Overview

This document describes how Voxcord's four layers interact, its process and thread boundaries, the local IPC protocol, and the cross-platform filesystem layout for macOS, Windows, and Linux.

---

## 1. Design Principles

1. **Decoupling from Discord Builds:** Everything bound to Discord's wire protocol or Voxcord's own plugin API (Layers 1 & 3) must never depend directly on binary offsets.
2. **Graceful Degradation Over Crashes:** When a new Phoenix build ships and a Layer 2 signature fails verification, Voxcord disables only that specific hook — Discord still launches normally, and Layers 1 & 3 continue working.
3. **Zero Telemetry Leakage:** Crashes, panics, or anomalous events caused by Voxcord must never reach Discord's `/science`, Sentry, or `errmon` endpoints.
4. **Least Privilege for Plugins:** No plugin may ever access the user's Discord auth token, arbitrary filesystem paths outside its scoped storage, or host processes.
5. **Platform Parity (macOS & Windows in Parallel):** All core crates (`voxcord-core`, `voxcord-net`, `voxcord-state`, `voxcord-theme`, `voxcord-js`, `voxcord-ui`) are platform-agnostic Rust; only `voxcord-loader`, parts of `voxcord-installer`, and the hook backend contain OS-specific code.

---

## 2. Process & Thread Topology

Depending on Phase 0 outcomes (proxy mode vs. in-process mode), Voxcord supports two runtime topologies behind the exact same plugin and UI APIs:

```mermaid
flowchart LR
    subgraph DiscordProc["Process: Discord Phoenix"]
        PhoenixMain["Phoenix Main / GPUI Render Thread"]
        PhoenixNet["libdiscord Tokio Runtime (REST / Gateway)"]
        Loader["voxcord-loader (Layer 0)"]
        HookCore["voxcord-core (Layer 2: Hooks & Mana Themes)"]
        IPCServer["IPC Server (Unix Socket / Named Pipe)"]
        JSWorker["voxcord-js Worker Thread (QuickJS)"]
        StateMirror["voxcord-state (LRU + SQLite)"]
    end

    subgraph ProxyProc["Optional Separate Process: voxcord-net (Proxy Mode)"]
        LocalProxy["Local HTTP/WS Proxy (127.0.0.1)"]
    end

    subgraph UIProc["voxcord-ui (loopback backend for the in-Discord settings panel)"]
        GPUIWindow["Open-Source GPUI Settings & Log Window"]
    end

    DiscordAPI["Discord REST / Gateway"]

    Loader --> HookCore
    HookCore <--> PhoenixMain
    PhoenixNet <-->|LIBDISCORD_* or In-Process Hook| LocalProxy
    LocalProxy <--> DiscordAPI
    LocalProxy <--> StateMirror
    LocalProxy <-->|Bounded Channel + Timeout| JSWorker
    HookCore <--> JSWorker
    GPUIWindow <-->|Authenticated JSON-RPC 2.0| IPCServer
    IPCServer <--> HookCore
    IPCServer <--> JSWorker
```

### Why `voxcord-js` Runs on a Dedicated Worker Thread
- Phoenix's GPUI render thread and `libdiscord`'s networking threads must **never** be blocked by slow or buggy plugin JavaScript.
- Synchronous interception calls (e.g., `gateway.intercept`) dispatch events over a bounded channel to the `voxcord-js` worker with a strict **timeout budget** (default: `25 ms` per event). If a plugin exceeds the budget, the original event passes through untouched, a fault is recorded, and repeated timeouts trip a circuit breaker that pauses the plugin.

---

## 3. IPC Contract (`voxcord-core` ↔ `voxcord-ui`)

In Phases 1–2, Voxcord's settings interface (`voxcord-ui`) runs as a standalone process built with open-source Zed GPUI. Starting in Phase 3, it remains available as the Safe Mode and diagnostics console.

### Transport & Authentication
- **macOS / Linux:** Unix domain socket at `<runtime_dir>/voxcord-<channel>.sock` with file mode `0600` (owner-only).
- **Windows:** Named pipe `\\.\pipe\voxcord-<sid>-<channel>` with a restrictive DACL allowing only the current user SID.
- **Handshake:** On startup, `voxcord-core` generates an ephemeral 256-bit session token and writes it with `0600`/user-only ACL to `<runtime_dir>/ipc.token`. Every IPC client must authenticate with this token in its initial frame.

### Protocol (JSON-RPC 2.0 over Newline-Delimited JSON)
- **Requests (`voxcord-ui` → `voxcord-core`):**
  - `system.status` → build version, SHA-256, mode (`normal` | `safe-mode` | `proxy-only`), active layers, hook states.
  - `plugins.list` / `plugins.enable` / `plugins.disable` / `plugins.reload`
  - `plugins.getSettings` / `plugins.setSetting`
  - `themes.list` / `themes.apply` / `themes.importCss` / `themes.inspectTokens`
  - `diagnostics.exportBundle` → creates a redacted support archive (no tokens/PII).
- **Server-Push Notifications (`voxcord-core` → `voxcord-ui`):**
  - `log.entry` (live log stream)
  - `hook.degraded` (hook disabled due to signature mismatch)
  - `plugin.fault` (plugin exception or timeout)

---

## 4. Filesystem Layout (Cross-Platform & Multi-Channel)

All user data, plugins, themes, and logs live strictly **outside** Discord's installation directory so Discord updates never wipe user files.

| Purpose | macOS | Windows | Linux |
|---|---|---|---|
| **Base Data Directory** | `~/Library/Application Support/Voxcord/` | `%APPDATA%\Voxcord\` | `${XDG_CONFIG_HOME:-~/.config}/voxcord/` |
| **Cache / Runtime** | `~/Library/Caches/Voxcord/` | `%LOCALAPPDATA%\Voxcord\` | `${XDG_CACHE_HOME:-~/.cache}/voxcord/` |

### Directory Structure Inside Base Data Directory
```text
Voxcord/
├── config.toml                  # Global settings (channel, Safe Mode, update channel)
├── channels/
│   ├── stable/
│   │   ├── state.db             # Optional SQLite cache for voxcord-state
│   │   ├── boot.lock            # Boot counter for automatic Safe Mode detection
│   │   └── ipc.token            # Ephemeral IPC session token (0600)
│   ├── ptb/
│   └── canary/
├── plugins/
│   ├── installed/               # Pre-bundled `.vxplugin` archives
│   ├── dev/                     # Local user plugins (hot reload)
│   └── storage/                 # Isolated key-value storage per plugin ID
├── themes/
│   ├── *.toml                   # Voxcord themes
│   └── imported/                # Themes converted from `.theme.css`
├── offsets/
│   ├── offsets.json             # Latest Ed25519-signed offset database
│   └── offsets.json.sig         # Detached Ed25519 signature
├── backups/                     # Original backups (only if macOS bundle cloning needs metadata)
└── logs/
    └── voxcord-YYYY-MM-DD.log   # Rotated, token-redacted diagnostic logs
```

---

## 5. Coexistence with Electron & Multi-Channel Support

Because Discord currently allows toggling between Phoenix and Electron in settings, and users may run **Stable**, **PTB**, and **Canary** side by side:
- Each release channel maintains an isolated channel ID (`stable`, `ptb`, `canary`), IPC socket, and state cache.
- The installer explicitly verifies that a target directory is a Phoenix build (marker: `phoenix-<ver>` / GPUI binary). Electron builds are never touched, allowing Vencord/Vesktop to coexist cleanly when Electron is active.

---

## Related Documents

- [Layer 0: Loader, Installer & Safe Mode](layer-0-loader.md)
- [Layer 1: Network & State Layer](layer-1-network-state.md)
- [Layer 2: Native Hooks & Theme Engine](layer-2-hooks-themes.md)
- [Specification: Plugin API](../specs/plugin-api.md)
