# Spezifikation: Plugin-Runtime, Manifest & `@voxcord/types` API

**Crates / Pakete:** `voxcord-js`, `@voxcord/types`, `@voxcord/cli`  
**Engine:** QuickJS (via `rquickjs` auf dediziertem Worker-Thread)

---

## 1. Designziele der Plugin-Plattform

1. **Vertraut für Vencord-Entwickler:** TypeScript-First, deklarative `definePlugin(...)`-API, typisierte Settings.
2. **Kein Node.js beim Endnutzer nötig:** Fertige Plugins werden als kompakte `.vxplugin`-Archive (Manifest + vor-gebundeltes ESM-JavaScript) verteilt. Für lokale Entwicklung im `plugins/dev/`-Ordner kann optional ein eingebetteter Rust-TS-Transpiler (`oxc_transformer`) genutzt werden.
3. **Striktes Sandboxing:** Kein ungefragter Dateisystem-, Shell-, Speicher- oder Netzwerkzugriff; kein Zugriff auf Discords Auth-Token.
4. **Update-Stabilität:** Plugins sprechen niemals direkt mit Phoenix-Interna oder GPUI-Pointern, sondern ausschließlich mit den versionierten Voxcord-APIs.

---

## 2. Paketformat & `manifest.json`

Ein Plugin-Paket (`.vxplugin`, ZIP-Format oder entpacktes Verzeichnis unter `plugins/dev/<id>/`) enthält:
```text
my-plugin/
├── manifest.json     # Metadaten & angeforderte Berechtigungen
└── index.js          # Gebundelter ESM-Entrypoint (ES2022, kein Node-API)
```

### Schema `manifest.json`
```json
{
  "schemaVersion": 1,
  "id": "dev.voxcord.message-logger",
  "name": "MessageLogger",
  "version": "1.0.0",
  "description": "Behält gelöschte und bearbeitete Nachrichten lokal sichtbar.",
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

### Capability-Modell (Berechtigungen)
Die UI zeigt Nutzern beim Aktivieren eines Plugins klar an, welche Berechtigungen es anfordert. Nicht deklarierte APIs werfen in der Runtime sofort einen `PermissionError`:

| Capability | Erlaubte Operation | Risikostufe |
|---|---|---|
| `gateway:read` | Eingehende/ausgehende Gateway-Events lesend beobachten | Niedrig |
| `gateway:modify` | Gateway-Events verwerfen, umschreiben oder lokal injizieren | Mittel |
| `http:intercept` | Erlaubte Discord-REST-Requests abfangen (ohne `/auth`, `/billing`, `/mfa`) | Mittel |
| `state:messages` / `state:users` / `state:guilds` | Lesender Zugriff auf `voxcord-state` | Niedrig |
| `storage` | Isolierter Key-Value-Speicher (Quota: z. B. 10 MB pro Plugin) | Niedrig |
| `theme:override` | Dynamische Mana-Token-Overrides setzen | Niedrig |
| `ui:slots` | Deklarative Kontextmenü-/Chatbar-/Badge-Slots registrieren (ab Phase 3) | Niedrig |
| `network:external` | `ctx.net.fetch(...)` **nur** auf explizit in `allowedExternalHosts` gelistete HTTPS-Domains (z. B. `api.deepl.com` für Übersetzungs-Plugin) | Hoch (Warnhinweis in UI) |

---

## 3. Runtime-Umgebung (`voxcord-js` / QuickJS)

QuickJS bringt von Haus aus nur den reinen ECMAScript-Standard mit. `voxcord-js` stellt eine minimalistische, kontrollierte Standardumgebung bereit:

- **Vorhanden:** ES2022+ (inkl. `BigInt`, `Promise`, `Map`, `Set`), `TextEncoder`/`TextDecoder`, `URL`, `console` (routed in `voxcord` Logs mit Plugin-Tag und Token-Redaction), `setTimeout`/`clearTimeout`/`setInterval` (an den Plugin-Lifecycle gebunden — werden bei `stop()` automatisch aufgeräumt).
- **Bewusst NICHT vorhanden:** `eval` / `new Function` (deaktiviert zur Sicherheit), unbeschränktes `fetch`, `fs`, `child_process`, `process.env`, rohe FFI-Pointer.

### Threading, Ressourcen-Limits & Watchdog
- **Ein dedizierter Worker-Thread** (oder pro-Plugin-Isolate bei Bedarf) betreibt die QuickJS-Runtime.
- **Memory-Limit:** Standard `32 MiB` Heap pro Plugin-Kontext (konfigurierbar).
- **Synchrones Interception-Budget:** Jeder `gateway.intercept`- oder `http.intercept`-Callback hat ein hartes Ausführungsbudget von **`25 ms`** (durch QuickJS `interrupt_handler` erzwungen).
  - Überschreitet ein Plugin das Limit, wird der Aufruf abgebrochen, das Original-Event unverändert durchgereicht und ein `plugin.fault`-Event geloggt.
  - Nach 5 Timeouts/Exceptions innerhalb von 60 Sekunden wird das Plugin automatisch pausiert (**Circuit Breaker**), damit Discord flüssig bleibt.

---

## 4. TypeScript-API (`@voxcord/types`)

### Vollständiges Beispiel (`MessageLogger`)
```ts
import { definePlugin } from "@voxcord/types";

export default definePlugin({
  settings: {
    ignoreBots: {
      type: "boolean",
      default: true,
      label: "Bot-Nachrichten ignorieren",
    },
    deletedPrefix: {
      type: "string",
      default: "[Gelöscht] ",
      label: "Präfix für gelöschte Nachrichten",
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

    ctx.logger.info("MessageLogger aktiv");
  },

  stop() {
    // Alle über ctx.* registrierten Listener, Timer und UI-Slots werden automatisch deregistriert
  },
});
```

### Kern-Namespaces auf `PluginContext` (`ctx`)
- `ctx.settings`: `get(key)`, `set(key, val)`, `onChange(key, cb)` — typisiert aus der `settings`-Definition.
- `ctx.storage`: Asynchroner, isolierter Key-Value-Speicher (`get`, `set`, `delete`, `keys`).
- `ctx.gateway`:
  - `on(eventName, handler)` (nur lesend, `gateway:read`)
  - `intercept(eventName, handler)` (`action.pass()`, `action.drop()`, `action.modify(patch)`, `action.replaceWith(newType, payload)`)
- `ctx.http`:
  - `intercept(method, pathPattern, handler)` (`action.pass()`, `action.respond(status, body)`, `action.modifyRequest(...)`, `action.modifyResponse(...)`)
- `ctx.state`: Read-Only-Zugriff auf `voxcord-state` (`messages`, `users`, `channels`, `guilds`, `voiceStates`, `currentUser`). Alle Snowflake-IDs sind **Strings**.
- `ctx.theme` (ab Phase 2): `setTokens(map)`, `clearTokens()`.
- `ctx.ui` (ab Phase 3): `registerContextMenuItem(...)`, `registerChatBarButton(...)`, `registerBadge(...)`.
- `ctx.net` (nur mit `network:external`): `fetch(url, init)` mit Host-Allowlist-Prüfung.
- `ctx.logger`: `debug`, `info`, `warn`, `error` (automatisch mit Plugin-ID getaggt und token-redigiert).

---

## 5. Entwickler-Workflow (`@voxcord/cli`)

1. `voxcord-cli init my-plugin` → erzeugt Projekt aus `sdk/template/` mit TypeScript-Config, `manifest.json` und `@voxcord/types`.
2. `voxcord-cli dev` → baut bei jedem Speichern nach `Voxcord/plugins/dev/my-plugin/` und triggert per IPC einen Hot-Reload in `voxcord-js` (ohne Discord-Neustart).
3. `voxcord-cli pack` → validiert Manifest, prüft auf verbotene APIs/Host-Regeln und erzeugt ein signierbares `.vxplugin`-Archiv.
