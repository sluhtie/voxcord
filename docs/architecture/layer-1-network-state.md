# Schicht 1: Daten-, Protokoll- & State-Schicht

**Crates:** `voxcord-net`, `voxcord-state`  
**Kernvorteil:** Hängt am Discord-Protokoll statt am Binary-Layout — überlebt Discord-Updates in der Regel ohne Anpassung.

---

## 1. Zwei Transport-Modi (Entscheidung in Phase 0)

Schicht 1 ist über ein gemeinsames Trait-Interface (`NetInterceptor`) abstrahiert, sodass Plugins und `voxcord-state` unabhängig davon funktionieren, wie der Traffic abgefangen wird:

### Modus A: Lokaler Proxy über `LIBDISCORD_*` (Bevorzugt)
- **Aktivierung:** Start von Phoenix mit `LIBDISCORD_API_BASE=http(s)://127.0.0.1:<port>/api` und `LIBDISCORD_GATEWAY_URL=ws(s)://127.0.0.1:<port>/gateway`.
- **Vorteile:** Plattformübergreifend identisch, keine Native Hooks nötig, funktioniert auch unter strengstem macOS Code-Signing.
- **TLS-Risiko & Lösung (zu prüfen in `Exp 0.1`):**
  - Falls Phoenix `http://127.0.0.1` / `ws://127.0.0.1` akzeptiert → direkter Klartext-Loopback (nur auf `127.0.0.1` gebunden, nie auf `0.0.0.0`), Upstream spricht reguläres TLS 1.3 mit `discord.com`.
  - Falls Phoenix `https://` / `wss://` erzwingt und `rustls-platform-verifier` nutzt → lokal generierte, nur auf `127.0.0.1` ausgestellte Root-CA (opt-in durch User) oder Fallback auf Modus B, falls Certificate-Pinning aktiv ist.

### Modus B: In-Process Interception (Fallback / Ergänzung)
- Falls `LIBDISCORD_*` im Stable-Build ignoriert wird oder Certificate-Pinning greift:
- Hooks auf die Netzwerk-/Gateway-Schicht von `libdiscord` (über Schicht 2), die dekodierte Events/Requests durch dieselbe `voxcord-net`-Pipeline leiten.

---

## 2. Gateway-Pipeline: Kompression, Encoding & Resume

Discord-Desktop-Clients sprechen am Gateway kein simples Klartext-JSON. In Phoenix' Binary wurden `zstd-0.14.3`, `zune-inflate`, `tokio-tungstenite` und `crates/proto` gefunden. Die Gateway-Pipeline von `voxcord-net` muss daher folgende Realitäten sauber beherrschen:

```mermaid
flowchart LR
    Phoenix["Phoenix Client"] <-->|"WS (zlib/zstd + ETF/JSON)"| ClientSide["1. Stream Decompress & Decode"]
    ClientSide --> Router["2. Event Pipeline (NoTrack → State → Plugins)"]
    Router --> UpstreamSide["3. Re-Encode & Stream Compress"]
    UpstreamSide <-->|"WSS (Original-Parameter)"| DiscordGW["Discord Gateway"]
```

### 2.1 Streaming-Kompression (`zlib-stream` & `zstd-stream`)
- Bei `compress=zlib-stream` oder `compress=zstd-stream` teilen sich **alle** Nachrichten einer WebSocket-Session einen fortlaufenden Kompressions-Kontext (Shared Dictionary/Window).
- Man darf deshalb **nicht** einfach einzelne Frames isoliert entpacken oder verwerfen — sonst gerät der Kompressions-State zwischen Client und Server sofort asynchron und Phoenix wirft einen Dekompressionsfehler!
- **Korrekte Lösung:** `voxcord-net` hält **zwei unabhängige** Kompressions-Kontexte pro Verbindung:
  1. `upstream_decompressor` + `upstream_compressor` (zur Discord-Seite)
  2. `client_compressor` + `client_decompressor` (zur Phoenix-Seite)
- Dadurch können Events beliebig verworfen (`drop`), verändert (`modify`), ersetzt (`replaceWith`) oder synthetisch injiziert (`inject`) werden, ohne dass ein Stream-Kontext korrumpiert wird.

### 2.2 Encoding-Formate (JSON, ETF, Protobuf)
- Beim WebSocket-Handshake liest `voxcord-net` die Query-Parameter (`?v=10&encoding=etf&compress=zstd-stream` o. Ä.) aus.
- **Strategie:**
  - `encoding=json`: Direkt über `serde_json` dekodieren.
  - `encoding=etf` (Erlang External Term Format): Vollständiger Rust-ETF-Codec (inkl. 64-Bit-Snowflakes, die in JS/JSON als Strings repräsentiert werden müssen — **niemals** als IEEE-754 `f64`, da 64-Bit-Snowflakes sonst Genauigkeit verlieren!).
  - `encoding=protobuf` (falls Phoenix Protobuf am Gateway nutzt — in `Exp 0.1` zu prüfen): Entweder Protobuf-Codec oder (im Proxy-Modus) transparentes Aushandeln von `encoding=json`/`etf` Richtung Client, falls Phoenix mehrere Formate unterstützt.

### 2.3 Sequenznummern (`s`) & `resume_gateway_url`
- **KRITISCH — `resume_gateway_url`:** Im `READY`-Event (Opcode `0`, `t: "READY"`) schickt Discord das Feld `d.resume_gateway_url` (z. B. `wss://gateway-us-east1-b.discord.gg`).
  - `voxcord-net` **muss** diese URL im `READY`-Payload abfangen, das echte Upstream-Ziel intern speichern und dem Client stattdessen die eigene lokale Proxy-URL (`ws(s)://127.0.0.1:<port>/resume/<session_id>`) übergeben!
  - Andernfalls umgeht Phoenix beim ersten Reconnect den Proxy komplett.
- **Sequenznummern (`s`):**
  - Verwirft ein Plugin ein Event (z. B. `MESSAGE_DELETE`), behält `voxcord-net` das echte `s` für Heartbeats/Resumes Richtung Discord bei und verwaltet bei Bedarf ein sauberes Mapping Richtung Client, damit Phoenix keine fehlende Sequenznummer meldet und einen unnötigen Reconnect auslöst.

---

## 3. REST-Pipeline & verpflichtendes `NoTrack`

Jeder ausgehende HTTP-Request durchläuft zuerst die fest eingebaute Privacy-/Sicherheitsstufe (noch vor Userplugins):

### 3.1 `NoTrack` & Crash-Telemetrie-Blocker (Standardmäßig AN)
Blockiert oder beantwortet lokal mit `204 No Content` / `200 OK {}`:
- `POST /api/v*/science` (Analytics / Experiment-Tracking)
- `POST /api/v*/metrics` & Client-Performance-Telemetrie
- Sentry- & `errmon`-Ingest-Endpunkte (verhindert, dass durch Voxcord ausgelöste Fehler, Stacktraces oder geladene Libraries an Discord gemeldet werden).
- **Wichtig:** Requests werden lokal sauber mit erwartetem HTTP-Status beantwortet (kein harter Connection-Reset), damit Phoenix keine endlosen Retry-Schleifen fährt.

### 3.2 REST-Interception für Plugins
- Plugins mit Capability `http:intercept` können Pfade/Methoden registrieren (z. B. `POST /channels/:id/typing` für `SilentTyping`).
- **Strikte Sperrliste (Immutable Endpoints):** Authentifizierungs-, Zahlungs-, MFA- und Account-Sicherheits-Endpunkte (`/auth/*`, `/users/@me/mfa/*`, `/billing/*`) sowie der `Authorization`-Header sind für Userplugins **niemals** lesbar oder manipulierbar.

---

## 4. State-Mirror (`voxcord-state`)

Da Phoenix keine zugänglichen JS/Flux-Stores wie Electron/Vencord besitzt, stellt `voxcord-state` einen eigenen, schnellen, rein lesbaren State-Mirror für Plugins bereit.

### 4.1 Gespiegelte Entitäten

| Store | Primärschlüssel | Gespeist aus | Speicherstrategie |
|---|---|---|---|
| `messages` | `(channel_id, message_id)` | `MESSAGE_CREATE`, `MESSAGE_UPDATE`, `GET /channels/:id/messages` | In-Memory LRU (z. B. 20.000 Nachrichten) + optional SQLite (`state.db`) für `MessageLogger` |
| `users` | `user_id` | `READY`, `GUILD_CREATE`, `MESSAGE_CREATE`, `USER_UPDATE` | In-Memory HashMap / LRU |
| `channels` | `channel_id` | `READY`, `GUILD_CREATE`, `CHANNEL_*` | In-Memory HashMap |
| `guilds` | `guild_id` | `READY`, `GUILD_*` | In-Memory HashMap |
| `voice_states` | `(guild_id, user_id)` | `VOICE_STATE_UPDATE` | In-Memory HashMap |
| `current_user` | — | `READY` (ohne sensible Felder wie E-Mail/Telefon/Token) | In-Memory |

### 4.2 Snowflakes & Datentypen
- Alle Discord-IDs (Snowflakes) werden in Rust als `u64` gespeichert und an der JS-Bridge **strikt als `string`** übergeben (verhindert Präzisionsverlust bei >53 Bit).
- Speicherlimit: Konfigurierbare Obergrenze (Standard: max. 64 MB RAM für den State-Mirror, optionale SQLite-Retention z. B. 30 Tage für gelöschte Nachrichten).

### 4.3 Zukunft (Phase 2/3): Optionales Read-Only-Anzapfen lokaler Phoenix-DBs
In den Binary-Strings wurden `rusqlite-0.40.2` und `rusty-leveldb-4.0.2` gefunden. Sollten ältere Nachrichten oder Einstellungen lokal unverschlüsselt in Phoenix' Cache-DB liegen, kann `voxcord-state` perspektivisch einen optionalen Read-Only-Adapter ergänzen — die Primärquelle bleibt aber der update-stabile Protokoll-Mirror.

---

## 5. Kern-Plugins auf Schicht 1 (MVP — Phase 1)

| Plugin | Mechanismus auf Schicht 1 |
|---|---|
| **`NoTrack`** | Blockiert `/science`, `/metrics`, Sentry & `errmon` |
| **`MessageLogger`** | Fängt `MESSAGE_DELETE` / `MESSAGE_UPDATE` ab, liest Original aus `voxcord-state` und schreibt Event um / speichert Edit-Historie |
| **`SilentTyping`** | Droppt ausgehendes `POST /channels/:id/typing` mit lokalem `204` |
| **`Experiments`** | Schaltet Client-Experimente / Dev-Flags in den geladenen Experiment-Payloads frei |
| **`ClientThemeUnlock`** | Aktiviert Discords bereits eingebaute `client_theme` / `custom_user_theme`-Flags lokal im Client-State (sofortiges Basis-Theming noch vor Phase 2) |
