# Specification: Plugin Runtime, Manifest & `@voxcord/types` API

**Crates / Packages:** `voxcord-js`, `@voxcord/types` (`sdk/types`), `@voxcord/cli` (planned)  
**Engine:** QuickJS (via `rquickjs` on a dedicated worker thread)

> **Implemented today**
> - **Packages:** plain folders `<name>/manifest.json` + `<name>/index.js` (JavaScript, `export default definePlugin({...})`). No `.vxplugin` archives, no `plugins/dev/`, no TypeScript transpiling yet.
> - **Plugin directory:** a single directory is scanned — the first that exists of: `--plugins-dir` → built-in plugins shipped with the install (`Voxcord.app/Contents/Resources/plugins` or the Windows install folder) → `./plugins` (dev checkout) → `<data_dir>/plugins`. Directories are not merged yet.
> - **Opt-in:** every plugin is **off by default**. Disabled plugins are registered (listed in the UI) but none of their code runs until enabled — via Discord → Settings → Voxcord → Plugins or `voxcord plugins enable <id>` (applied live).
> - **Limits:** 32 MiB heap, 25 ms per-event budget, circuit breaker after 5 faults in 60 s, `eval` / `Function` disabled, 10 MiB storage quota.
> - **`ctx` API:** `settings.get`; `storage.get` / `set` / `delete` (synchronous); `state.messages` / `users` / `guilds`; `gateway.intercept` (`drop`, `modify`, `replaceWith`); `http.intercept` (`respond`, `drop`, `modifyBody`); `logger.info` / `warn` / `error`.
> - **Not yet implemented:** `settings.set` / `onChange`, `storage.keys`, `state.channels` / `voiceStates` / `currentUser`, `gateway.on`, `action.pass` / `modifyRequest` / `modifyResponse`, `ctx.theme`, `ctx.ui`, `ctx.net`, `logger.debug`, and the `@voxcord/cli` tooling (§5).
>
> The rest of this document is the target specification.

---

## 1. Plugin Platform Design Goals

1. **Familiar to Vencord Developers:** TypeScript-first, declarative `definePlugin(...)` API, strongly typed settings.
2. **Zero Node.js Requirement for End Users:** Published plugins ship as self-contained `.vxplugin` archives (manifest + pre-bundled ESM JavaScript). For local development in `plugins/dev/`, an optional embedded Rust TS transpiler (`oxc_transformer`) can transpile TypeScript on the fly.
3. **Strict Sandboxing:** No ambient filesystem, shell, raw memory, or unrestricted network access; zero access to Discord auth tokens.
4. **Update Stability:** Plugins never touch Phoenix internals or raw GPUI pointers — they interact exclusively with Voxcord's versioned APIs.

---

## 2. Package Format & `manifest.json`

A plugin package (`.vxplugin` ZIP archive or unpacked directory under `plugins/dev/<id>/`) contains:
```text
my-plugin/
├── manifest.json     # Metadata & requested capabilities
└── index.js          # Bundled ESM entrypoint (ES2022, no Node APIs)
```

### `manifest.json` Schema
```json
{
  "schemaVersion": 1,
  "id": "dev.voxcord.message-logger",
  "name": "MessageLogger",
  "version": "1.0.0",
  "description": "Keeps deleted and edited messages visible locally.",
  "authors": [{ "name": "Voxcord Team", "url": "https://github.com/..." }],
  "license": "GPL-3.0",
  "minVoxcordVersion": "0.1.0",
  "entry": "index.js",
  "capabilities": [
    "gateway:read",
    "gateway:modify",
    "state:messages",
    "storage"
  ],
  "allowedExternalHosts": []
}
```

### Capability Model (Permissions)
The Plugins page in Discord's settings (served by `voxcord-ui`) displays every requested capability next to each plugin. Calling any undeclared API immediately throws a `PermissionError`:

| Capability | Permitted Operations | Risk Level |
|---|---|---|
| `gateway:read` | Observe incoming/outgoing Gateway events read-only | Low |
| `gateway:modify` | Drop, rewrite, or locally inject Gateway events | Medium |
| `http:intercept` | Intercept permitted Discord REST routes (excluding `/auth`, `/billing`, `/mfa`) | Medium |
| `state:messages` / `state:users` / `state:guilds` | Read-only access to `voxcord-state` | Low |
| `storage` | Isolated key-value storage (quota: e.g., 10 MB per plugin) | Low |
| `theme:override` | Set dynamic Mana token overrides | Low |
| `ui:slots` | Register declarative context menu / chat bar / badge slots (Phase 3+) | Low |
| `network:external` | `ctx.net.fetch(...)` **only** to HTTPS domains explicitly listed in `allowedExternalHosts` (e.g., `api.deepl.com` for a translation plugin) | High (warning in UI) |

---

## 3. Runtime Environment (`voxcord-js` / QuickJS)

QuickJS ships with pure ECMAScript only. `voxcord-js` exposes a minimal, controlled standard library:

- **Provided:** ES2022+ (`BigInt`, `Promise`, `Map`, `Set`), `TextEncoder`/`TextDecoder`, `URL`, `console` (routed to Voxcord logs tagged with plugin ID and token-redacted), `setTimeout`/`clearTimeout`/`setInterval` (lifecycle-bound and auto-cleared on `stop()`).
- **Explicitly Omitted:** `eval` / `new Function` (disabled for security), unrestricted `fetch`, `fs`, `child_process`, `process.env`, raw FFI pointers.

### Threading, Resource Limits & Watchdog
- **Dedicated worker thread** runs the QuickJS runtime isolated from Phoenix's UI and network threads.
- **Memory limit:** Default `32 MiB` heap per plugin context (configurable).
- **Synchronous interception budget:** Each `gateway.intercept` or `http.intercept` callback has a hard **`25 ms`** execution budget enforced via QuickJS's `interrupt_handler`.
  - If a plugin exceeds the budget, execution is interrupted, the original event passes through untouched, and a `plugin.fault` event is logged.
  - Five timeouts or uncaught exceptions within 60 seconds trip an automatic **circuit breaker** that pauses the plugin so Discord stays responsive.

---

## 4. TypeScript API (`@voxcord/types`)

### Complete Example (`MessageLogger`)
```ts
import { definePlugin } from "@voxcord/types";

export default definePlugin({
  settings: {
    ignoreBots: {
      type: "boolean",
      default: true,
      label: "Ignore bot messages",
    },
    deletedPrefix: {
      type: "string",
      default: "[Deleted] ",
      label: "Prefix for deleted messages",
    },
  },

  start(ctx) {
    ctx.gateway.intercept("MESSAGE_DELETE", (evt, action) => {
      const cached = ctx.state.messages.get(evt.channel_id, evt.id);
      if (!cached) return;

      if (ctx.settings.get("ignoreBots") && cached.author?.bot) return;

      action.replaceWith("MESSAGE_UPDATE", {
        ...cached,
        content: `${ctx.settings.get("deletedPrefix")}${cached.content}`,
      });
    });

    ctx.logger.info("MessageLogger active");
  },

  stop() {
    // All listeners, timers, and UI slots registered via ctx.* are cleaned up automatically
  },
});
```

### Core `PluginContext` (`ctx`) Namespaces
- `ctx.settings`: `get(key)`, `set(key, val)`, `onChange(key, cb)` — strongly typed from the `settings` schema.
- `ctx.storage`: Asynchronous isolated key-value storage (`get`, `set`, `delete`, `keys`).
- `ctx.gateway`:
  - `on(eventName, handler)` (read-only, `gateway:read`)
  - `intercept(eventName, handler)` (`action.pass()`, `action.drop()`, `action.modify(patch)`, `action.replaceWith(newType, payload)`)
- `ctx.http`:
  - `intercept(method, pathPattern, handler)` (`action.pass()`, `action.respond(status, body)`, `action.modifyRequest(...)`, `action.modifyResponse(...)`)
- `ctx.state`: Read-only access to `voxcord-state` (`messages`, `users`, `channels`, `guilds`, `voiceStates`, `currentUser`). All Snowflake IDs are **strings**.
- `ctx.theme` (Phase 2+): `setTokens(map)`, `clearTokens()`.
- `ctx.ui` (Phase 3+): `registerContextMenuItem(...)`, `registerChatBarButton(...)`, `registerBadge(...)`.
- `ctx.net` (`network:external` only): `fetch(url, init)` enforced against `allowedExternalHosts`.
- `ctx.logger`: `debug`, `info`, `warn`, `error` (automatically tagged with plugin ID and token-redacted).

---

## 5. Developer Workflow (`@voxcord/cli`) — Planned

> Not implemented yet (Phase 4). Today, write `manifest.json` + `index.js` by hand (see `plugins/` for examples and `sdk/types/index.d.ts` for typings), add the folder to the repository's `plugins/` (or pass a directory with `--plugins-dir`, which replaces the built-in plugin directory), and enable it with `voxcord plugins enable <id>`.

1. `voxcord-cli init my-plugin` → scaffolds a project from `sdk/template/` with TypeScript config, `manifest.json`, and `@voxcord/types`.
2. `voxcord-cli dev` → rebuilds on save into `Voxcord/plugins/dev/my-plugin/` and triggers a live hot reload via IPC (no Discord restart needed).
3. `voxcord-cli pack` → validates the manifest, checks for forbidden APIs/host rules, and produces a distributable `.vxplugin` archive.
