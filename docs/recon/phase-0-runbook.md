# Phase-0-Runbook: Machbarkeits- & Go/No-Go-Experimente

Dieses Runbook beschreibt die fünf verbindlichen Experimente von **Phase 0** für **macOS (ARM64)** und **Windows (x64)**. Erst wenn die Ergebnisse protokolliert und die Go/No-Go-Entscheidungen getroffen sind, beginnt Phase 1 (Code-Implementierung).

> **Goldene Regel für alle Experimente:**  
> Original-Installationen von Discord niemals in-place überschreiben. Auf macOS immer mit einer isolierten APFS-Kopie oder reinen Umgebungsvariablen arbeiten; für Tests nach Möglichkeit einen separaten Test-Account oder den lokalen Dummy-Server nutzen.

---

## Übersicht der Experimente

| ID | Ziel | Plattform | Entscheidet über |
|---|---|---|---|
| **Exp 0.1** | `LIBDISCORD_*`-Variablen & Gateway-Wire-Format testen | macOS + Windows | Proxy-Modus (Schicht 1 ohne Binary-Hooks) & Codec-Anforderungen (`zstd`/`zlib`, ETF/JSON/Protobuf) |
| **Exp 0.2** | Isolierte macOS-Bundle-Kopie + `LC_LOAD_DYLIB` + Resign | macOS | Vollständiges Schicht-2-Modding auf macOS (Keychain, Login, DAVE) |
| **Exp 0.3** | Windows Phoenix Recon + `version.dll`-Proxy-PoC | Windows | Schicht-0-Loader auf Windows & Build-Vergleich |
| **Exp 0.4** | Disassembly-PoC (Gateway & Mana-Tokens) + `sigscan`-Skript | macOS + Windows | Machbarkeit & Wartungsaufwand von Schicht 2 (Themes & Native Hooks) |
| **Exp 0.5** | Anti-Tamper, `exediff`-Updater & Telemetrie-Audit | macOS + Windows | `NoTrack`-Zielendpunkte & Update-Konflikt-Schutz |

---

## Exp 0.1: `LIBDISCORD_*`-Umgebungsvariablen & Wire-Format

### Hypothese
Der Stable-Build von Phoenix wertet `LIBDISCORD_API_BASE` und `LIBDISCORD_GATEWAY_URL` aus und sendet REST- und WebSocket-Traffic an einen lokalen Server.

### Durchführung
1. Kleinen lokalen HTTP/WS-Logger-Server auf `127.0.0.1:18443` starten, der eingehende Requests (Methode, Pfad, Query-Parameter, Header — ohne Auth-Tokens zu speichern!) protokolliert.
2. Laufendes Discord sauber beenden.
3. Phoenix-Binary direkt mit gesetzten Variablen starten:
   - **Test 1a (HTTP/WS Klartext auf Loopback):**
     ```bash
     LIBDISCORD_API_BASE="http://127.0.0.1:18443/api" \
     LIBDISCORD_GATEWAY_URL="ws://127.0.0.1:18443" \
     "$HOME/Library/Application Support/discord/phoenix-2.0.101321/Discord.app/Contents/MacOS/Discord"
     ```
   - **Test 1b (falls Klartext abgelehnt wird):** Dasselbe mit `https://` / `wss://` gegen ein selbst-signiertes lokales Zertifikat, um `rustls-platform-verifier` vs. Certificate-Pinning zu prüfen.
   - **Test 1c (Bonus):** Prüfen, ob `DISCORD_DESKTOP_LOG=debug` oder `LIBDISCORD_NET_WATCH=1` zusätzliche Diagnose-Infos liefern.
4. Auf Windows denselben Test mit der dortigen Phoenix-Executable wiederholen.

### Zu dokumentierende Ergebnisse
- [ ] Kommen REST-Requests auf `127.0.0.1` an? (Ja / Nein)
- [ ] Akzeptiert Phoenix `http://` + `ws://` auf `127.0.0.1` oder nur `https://` + `wss://`?
- [ ] Gibt es Certificate-Pinning?
- [ ] Exakte Gateway-Query-Parameter (Version `v=...`, `encoding=...`, `compress=...`).
- [ ] Welche Endpunkte feuern beim Start (inkl. `/science`, Sentry, Experiment-Fetches)?

### Entscheidungsmatrix
- **GO (Proxy-Pfad):** `LIBDISCORD_API_BASE` + `LIBDISCORD_GATEWAY_URL` funktionieren ohne Pinning → Schicht 1 startet als minimal-invasiver lokaler Proxy auf macOS **und** Windows.
- **NO-GO (Proxy-Pfad):** Variablen werden im Stable-Build ignoriert oder Pinning blockiert → Schicht 1 wird als In-Process-Hook über Schicht 0/2 realisiert.

---

## Exp 0.2: macOS Isolierte Kopie, `LC_LOAD_DYLIB` & Resigning

### Hypothese
Eine APFS-Clone-Kopie von `phoenix-<ver>/Discord.app` mit injizierter Dummy-Dylib (`LC_LOAD_DYLIB`) und lokalem Zertifikat startet sauber und behält nach einmaligem Login Session und Voice/DAVE über Neustarts hinweg.

### Durchführung
1. Minimale Rust-`cdylib` (`libvoxcord_probe.dylib`) bauen, deren `#[ctor]`-Konstruktor lediglich eine Logzeile nach `/tmp/voxcord_probe.log` schreibt und sofort zurückkehrt.
2. APFS-Clone der Phoenix-App in ein isoliertes Testverzeichnis anlegen (`cp -c -R ... /tmp/voxcord-test/Discord.app`) — **Original bleibt unangetastet**.
3. `libvoxcord_probe.dylib` ins kopierte Bundle (`Contents/Frameworks/`) legen und per `insert_dylib` (oder `vtool`/Mach-O-Tool) als `LC_LOAD_DYLIB` (`@executable_path/../Frameworks/libvoxcord_probe.dylib`) eintragen.
4. **Test 2a (Ad-hoc Sign):** `codesign --force --deep --sign -` auf die Kopie anwenden, starten und prüfen:
   - Wurde `/tmp/voxcord_probe.log` geschrieben?
   - Startet die GPUI-Oberfläche?
   - Funktioniert Login? Bleibt der Login nach Neustart erhalten?
   - Funktionieren Voice-Channels & DAVE E2EE?
5. **Test 2b (Lokales User-Zertifikat):** Ein selbst erzeugtes lokales Code-Signing-Zertifikat im Login-Keychain verwenden und erneut prüfen, ob Keychain-Persistenz (Login + DAVE) damit über Neustarts und Updates stabil bleibt.

### Zu dokumentierende Ergebnisse
- [ ] Dylib erfolgreich im Phoenix-Prozess geladen?
- [ ] Verhalten von Login-Persistenz (Ad-hoc vs. lokales Zertifikat).
- [ ] Verhalten von Voice / DAVE E2EE / Mikrofon- & Screen-Recording-Permissions (TCC).
- [ ] Verhalten des Crash-Handlers (`Discord Helper (Crash Handler)`).

---

## Exp 0.3: Windows Phoenix Recon & `version.dll`-Proxy-PoC

### Hypothese
Die Windows-Version von Phoenix besitzt dieselbe `libdiscord`/GPUI-Struktur, dieselben `.rs`-String-Anker und lädt eine System-DLL (wie `version.dll`), über die `voxcord-loader` ohne Änderung an `Discord.exe` geladen werden kann.

### Durchführung
1. Installationspfad unter `%LOCALAPPDATA%\Discord\` inspizieren (`phoenix-<ver>`-Ordner, Launcher, `Discord.exe`, mitgelieferte DLLs).
2. Import-Tabelle (`dumpbin /IMPORTS` oder `llvm-objdump -p`) von `Discord.exe` prüfen, um die stabilste Proxy-DLL-Kandidatin (`version.dll`, `dbghelp.dll`, `winmm.dll`) zu bestimmen.
3. String-Analyse auf `.rs`-Pfade, `LIBDISCORD_*`-Variablen, `mana-gpui-tokens` und `exediff` durchführen (analog zu `phoenix-2.0.101321.md`).
4. Minimale Rust-Proxy-DLL bauen, neben `Discord.exe` ablegen, Discord starten und Log-Ausgabe verifizieren (Loader-Lock-sicher!).
5. Prüfen, ob Phoenix normal einloggt, Voice/DAVE funktioniert und ob der Updater die Proxy-DLL toleriert.

### Zu dokumentierende Ergebnisse
- [ ] Vollständiger Windows-Recon-Bericht als `docs/recon/phoenix-<ver>-windows.md`.
- [ ] Bestätigte Proxy-DLL-Kandidatin und erfolgreiche Code-Ausführung im Phoenix-Prozess.
- [ ] Bestätigung, ob `Discord.exe` unverändert bleibt und normal läuft.

---

## Exp 0.4: Disassembly-PoC & automatisches `sigscan` (macOS + Windows)

### Hypothese
Über die erhaltenen `.rs`-Pfade und Rust-Typnamen lassen sich die Mana-Token-Auflösung und (falls nötig) der Gateway-Dispatch in Ghidra/Binary Ninja lokalisieren und per Skript reproduzierbar wiederfinden.

### Durchführung
1. Phoenix-Binary (macOS ARM64 und Windows x64) in Ghidra oder Binary Ninja laden (Analyse auf String-XRefs fokussieren, um Wartezeit bei 340 MB gering zu halten).
2. **Ziel A — Mana-Theme-Tokens:** XRefs auf `mana-gpui-tokens/src/...` und Token-Strings (`background-hover`, `text-muted`, `mana_gpui_tokens::tokens::Elevation`) verfolgen:
   - Klären: Liegen die Farben in einer statischen Lookup-Tabelle (Data-Patch möglich!) oder in einer Resolver-Funktion?
   - Exakte Speicherrepräsentation der Farbwerte (RGBA `u32` vs. GPUI `Hsla` 4x `f32`) dokumentieren.
3. **Ziel B — Gateway-Dispatch:** XRefs auf `libdiscord/crates/gateway/src/...` verfolgen und zentrale Event-Dispatch-Stelle identifizieren (wichtig als Backup, falls Exp 0.1 negativ ausfällt).
4. **Ziel C — Settings-Navigation:** XRefs auf `discord_desktop_user_settings::nav::settings::` prüfen (Vorbereitung für Phase 3).
5. Prototyp-Skript bauen, das die gefundenen Adressen über String-XRef + Byte-Signatur automatisch findet und eindeutige Treffer (`matches == 1`) verifiziert.
6. Nach einem Phoenix-Update das Skript gegen den **nächsten** Build laufen lassen, um die Stabilität über ein echtes Update zu testen!

### Zu dokumentierende Ergebnisse
- [ ] Dokumentierte Speicherstruktur von `mana-gpui-tokens` (Data-Patch vs. Function-Hook).
- [ ] Entscheidung für Hook-Backend (`frida-gum` vs. eigene Engine).
- [ ] Nachweis, dass `sigscan` mindestens ein echtes Phoenix-Update automatisch überlebt.

---

## Exp 0.5: Anti-Tamper, `exediff`-Updater & Telemetrie-Audit

### Hypothese
Phoenix enthält derzeit keine harten Anti-Cheat-/Anti-Tamper-Prüfungen, sendet aber ausführliche Crash- und Analytics-Daten über `/science`, Sentry und `errmon`, die vollständig abgefangen werden müssen.

### Durchführung
1. Binary-Strings und XRefs rund um `sentry`, `errmon`, `crash`, `exediff`, `codesign`, `IsDebuggerPresent` / `sysctl(P_TRACED)` / `PT_DENY_ATTACH` prüfen.
2. Alle von Phoenix kontaktierten Telemetrie- und Crash-Domains/-Pfade aus `Exp 0.1` sammeln und als vollständige `NoTrack`-Blocklist dokumentieren.
3. Testen, wie sich der Discord-Updater verhält, wenn ein neuer Build erscheint (sowohl auf Windows mit Proxy-DLL als auch auf macOS mit separater Kopie).

### Zu dokumentierende Ergebnisse
- [ ] Liste eventueller Anti-Debug-/Integritätsprüfungen (und ob sie aktiv blockieren).
- [ ] Vollständige `NoTrack`-Blocklist für Phase 1.
- [ ] Bestätigte Update-Koexistenz-Strategie für macOS und Windows.

---

## Abschluss von Phase 0: Go/No-Go-Template

Nach Abschluss aller Experimente wird hier (oder in `docs/recon/phase-0-results.md`) festgehalten:
- **Schicht-1-Transport:** `Proxy (LIBDISCORD_*)` oder `In-Process Hook`
- **macOS-Modus:** `Proxy-Only` / `APFS-Clone + Local Cert` / `Hybrid`
- **Windows-Modus:** `DLL-Proxy (<name>.dll)` + `Proxy/In-Process`
- **Mana-Theming-Methode:** `Data-Patch` vs. `Resolver-Hook`
- **Freigabe für Phase 1 (Cargo-Workspace & MVP-Code)**
