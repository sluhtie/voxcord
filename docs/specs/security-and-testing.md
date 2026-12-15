# Spezifikation: Sicherheit, Threat-Model & Test-Strategie

**Geltungsbereich:** Alle Schichten (0–3), CI/Offset-Verteilung, Plugin-Ökosystem und Entwicklungs-Testing.

---

## 1. Threat-Model: Wovor Voxcord schützen muss

Ein Client-Mod läuft mit denselben Benutzerrechten wie Discord — Sicherheitsfehler hätten sofort schwerwiegende Folgen (Account-Übernahme durch Token-Diebstahl, Schadcode-Ausführung, Account-Ban).

| Bedrohung | Angriffsvektor | Verbindliche Gegenmaßnahme in Voxcord |
|---|---|---|
| **1. RCE über manipulierte `offsets.json`** | Kompromittierter Update-Server oder MITM liefert manipulierte Patch-Adressen | **Ed25519-Signaturprüfung** gegen fest einkompilierten Public Key + Build-SHA256-Match + zwingende lokale `verify_bytes`- und Sektionsgrenzen-Prüfung |
| **2. Token-Stealer in Drittanbieter-Plugins** | Bösartiges Userplugin liest Auth-Header, `READY`-Daten oder Logs aus und sendet sie extern ab | Striktes Capability-Modell; Auth-/Billing-/MFA-Endpunkte & `Authorization`-Header sind für Plugins unzugänglich; automatische **Token-Redaction** in API & Logs; `network:external` erfordert explizite Host-Allowlist |
| **3. Telemetrie-/Crash-Leak an Discord** | Durch Voxcord ausgelöster Fehler sendet Stacktrace mit `libvoxcord` an Discords Sentry/`errmon` | `NoTrack` blockiert `/science`, `/metrics`, Sentry & `errmon` standardmäßig; Panics werden an jeder FFI-Grenze abgefangen |
| **4. Lokale IPC-Übernahme** | Anderer lokaler Prozess auf Multi-User-System schickt Befehle an `voxcord-core` | Unix-Socket mit `0600` bzw. Windows Named Pipe mit User-SID-ACL + ephemeres 256-Bit-Session-Token (`ipc.token`) |
| **5. Account-Ban durch Selfbot-Verhalten** | Plugins automatisieren Nachrichten, Mass-DMs, API-Scraping oder Fake-Aktionen | Klare Community-/Store-Policy (wie Vencord): keine Automatisierungs-/Selfbot-APIs im SDK, Rate-Limit-Respekt, nur clientseitige Verbesserungen |
| **6. Ausgesperrter Nutzer nach Update/Bug** | Defekter Hook oder Plugin crasht Discord beim Start in einer Endlosschleife | Automatischer Safe-Mode nach 2 Fehlstarts (`boot.lock`), `Shift`-Override, `VOXCORD_DISABLE=1`, Graceful Degradation pro Hook |

---

## 2. Token- & PII-Redaction-Regeln

Jede Ausgabe in Logdateien, IPC-Log-Streams, Diagnose-Bundles und jeder Payload, der die Grenze zu `voxcord-js` überquert, durchläuft einen zentralen **Redaction-Filter**:

- **Immer geschwärzt (ersetzt durch `[REDACTED]`):**
  - HTTP-Header: `Authorization`, `Cookie`, `Set-Cookie`, `X-Super-Properties` (optional nur sensibler Teil), `X-Discord-MFA-Authorization`.
  - Discord-Token-Muster (Regex auf typische Base64-User-ID + Timestamp + HMAC-Struktur sowie `mfa.*`-Tokens).
  - Sensible Felder im `READY`-Event Richtung Plugins (`user.email`, `user.phone`, `session_id` falls nicht benötigt, `analytics_token`).
- **Regel für Support-Bundles (`diagnostics.exportBundle`):** Enthält ausschließlich Voxcord-Version, Phoenix-Build-Version & SHA-256, OS/Architektur, Hook-Status, aktivierte Plugin-IDs (ohne private Plugin-Daten) und redigierte Logs.

---

## 3. Kryptografische Signatur-Pipeline für `offsets.json`

1. **Key-Management:** Der Ed25519-Signing-Private-Key liegt ausschließlich geschützt in der Release-CI (Hardware-Security / GitHub Environment Secret mit geschütztem Branch & Review-Gate). Der Public Key ist als Konstante in `voxcord-core` kompiliert.
2. **Key-Rotation:** `voxcord-core` unterstützt eine Liste von gültigen Public Keys (Key-ID `kid` im Signatur-Header), sodass ein geplanter Schlüsselwechsel ohne Zwangsupdates möglich ist.
3. **Offline-Fallback:** Ist der Offset-Server nicht erreichbar, nutzt Voxcord die zuletzt lokal verifizierte `offsets.json` aus `Voxcord/offsets/`. Schlägt eine Signaturprüfung fehl, wird die heruntergeladene Datei verworfen und eine Sicherheitswarnung im UI angezeigt.

---

## 4. Test-Strategie (ohne Risiko für echte Discord-Accounts)

Da wir gegen echte Discord-Accounts weder automatisierte CI-Tests fahren noch spammen dürfen, basiert die Qualitätssicherung auf **vier Ebenen**:

### Ebene 1: Unit- & Property-Tests (Rust & TypeScript)
- `voxcord-net`: Roundtrip-Tests für `zlib-stream` und `zstd-stream` (inkl. gedroppter/modifizierter/injizierter Frames ohne Stream-Korruption), ETF-Codec (insbesondere 64-Bit-Snowflake-Präzision!), `resume_gateway_url`-Umschreibung.
- `voxcord-state`: LRU-Eviction, SQLite-Persistenz, Redaction-Filter.
- `voxcord-theme`: TOML-Parser, Farbkonvertierung, Zyklus-Erkennung in `[palette]`, CSS-Importer-Fixtures.
- `voxcord-js`: Capability-Verweigerung (`PermissionError`), Timeout-Abbruch nach 25 ms, Circuit-Breaker, Memory-Limit.

### Ebene 2: `voxcord-mock-discord` (Deterministischer Integrations-Test-Harness)
Ein leichtgewichtiger lokaler Rust-Server (`crates/voxcord-mock-discord`), der sowohl die Discord-REST-API als auch das Discord-Gateway simuliert:
- Unterstützt `encoding=json` & `encoding=etf`, `compress=zlib-stream` & `compress=zstd-stream`, `HELLO`/`IDENTIFY`/`READY` (inkl. `resume_gateway_url`), `HEARTBEAT`, `RESUME`, `MESSAGE_CREATE`, `MESSAGE_DELETE`, `MESSAGE_UPDATE`, `/science`, `/channels/:id/typing`.
- **Nutzen:**
  1. In Phase 0 (`Exp 0.1`): Direktes Testziel für den echten Phoenix-Client mit `LIBDISCORD_*`.
  2. In CI (Phase 1+): Vollautomatische End-to-End-Tests für `NoTrack`, `MessageLogger`, `SilentTyping`, `voxcord-state` und QuickJS-Plugins — komplett offline und reproduzierbar in Sekunden.

### Ebene 3: Offline-Sigscan- & Hook-Tests
- `tools/sigscan` wird gegen synthetische Test-Binaries (kleine kompilierte Rust-Test-Binaries auf macOS ARM64 und Windows x64) in GitHub Actions getestet, um XRef-Auflösung, Byte-Signaturprüfung und das Hook-Backend (Trampolin-Relokation, `catch_unwind`) auf beiden Plattformen automatisiert zu verifizieren.
- Echte Discord-Binaries werden **niemals** im Repo oder in öffentlichen CI-Artefakten eingecheckt.

### Ebene 4: Manuelle Smoke-Test-Checkliste vor jedem Release (macOS & Windows)
- [ ] Sauberer Start von Phoenix mit Voxcord (Stable).
- [ ] Login / Session-Persistenz nach Neustart.
- [ ] Voice-Call + DAVE E2EE funktionsfähig.
- [ ] `NoTrack` aktiv (0 erfolgreiche `/science`- oder Sentry-Requests im Proxy-Log).
- [ ] Safe-Mode-Trigger funktioniert (`Shift` + simulierter Doppel-Crash).
- [ ] Theme-Live-Reload ohne Freeze/Flackern.
- [ ] Deinstallation hinterlässt ein sauberes, update-fähiges Discord.
