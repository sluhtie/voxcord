# Schicht 0: Loader, Installer, Updater-Koexistenz & Safe-Mode

**Crates:** `voxcord-installer`, `voxcord-loader`  
**Zielplattformen:** Windows (x64) & macOS (ARM64) parallel; Linux (x64/ARM64) architektonisch vorgesehen.

---

## 1. Aufgaben von Schicht 0

1. **Build-Erkennung:** Alle installierten Discord-Phoenix-Kanäle (`stable`, `ptb`, `canary`) finden, die exakte Build-Version und den **SHA-256-Hash** der Hauptbinary bestimmen.
2. **Code-Einstieg / Launch:** Voxcord zuverlässig beim Start von Phoenix initialisieren — möglichst ohne Discords eigene Update-Mechanik zu beschädigen.
3. **Updater-Koexistenz (`exediff`):** Sicherstellen, dass Discords Delta-Updater nicht durch modifizierte Binaries fehlschlägt.
4. **Auto-Re-Patch:** Neue Phoenix-Versionen (`phoenix-<new-ver>`) automatisch erkennen und Voxcord erneut aktivieren.
5. **Safe-Mode & Crash-Recovery:** Den Nutzer niemals aus Discord aussperren, selbst wenn ein Hook oder Plugin sofort crasht.

---

## 2. Plattform-Strategien im Detail

### 2.1 Windows (x64) — DLL-Proxying (Primärpfad)

Windows ist technisch der sauberste Weg für natives Modding, weil die originale Phoenix-Executable **nicht verändert** werden muss.

- **Mechanismus:**
  - Eine dünne, in Rust geschriebene Proxy-DLL (`voxcord-loader`) wird unter dem Namen einer Systembibliothek abgelegt, die Phoenix regulär lädt (Kandidaten: `version.dll`, `dbghelp.dll` oder `winmm.dll` — genaue Import-Tabelle wird in `Exp 0.3` geprüft).
  - Die Proxy-DLL liegt direkt neben `Discord.exe` im aktiven Phoenix-Versionsordner.
  - Alle exportierten Funktionen der System-DLL werden via Export-Forwarding / dynamischem `LoadLibraryW` aus `%SystemRoot%\System32\<name>.dll` transparent weitergereicht.
- **Sicheres `DllMain`-Design (Loader-Lock-Regel!):**
  - Innerhalb von `DllMain(DLL_PROCESS_ATTACH)` darf **kein** schwerer Code laufen (kein `tokio`, kein Netzwerk, kein `LoadLibrary`, keine Mutexes auf fremde Threads — sonst droht Windows Loader-Lock-Deadlock).
  - `DllMain` ruft lediglich `DisableThreadLibraryCalls` auf und startet (oder triggert über einen sicheren Entrypoint-Hook / Worker-Thread) die eigentliche Initialisierung von `voxcord-core` außerhalb des Loader-Locks.
- **Vorteil gegen `exediff`:** Da `Discord.exe` Bit für Bit unverändert bleibt, funktionieren Code-Signing-Prüfungen und binäre Delta-Updates (`exediff`) ohne Konflikt. Bei einem Versionswechsel erstellt Discords Updater einen neuen Ordner `phoenix-<neu>` — ein leichtgewichtiger Watcher oder Launcher-Shim kopiert die Proxy-DLL automatisch in den neuen Ordner.

### 2.2 macOS (ARM64) — Zweistufige Strategie

Auf macOS schützt Apple die original signierte `Discord.app` durch **Hardened Runtime** (Team `53Q6R32WPB`), fehlende `allow-dyld-environment-variables`/`disable-library-validation`-Entitlements und restriktive `keychain-access-groups` (Login-Token + DAVE E2EE-Schlüssel). Deshalb unterscheidet Voxcord zwei Pfade, die in Phase 0 (`Exp 0.1` & `Exp 0.2`) getestet werden:

#### Pfad A: Proxy-Launcher (Minimal-invasiv, Schicht 1 + 3)
- Voraussetzung: `Exp 0.1` bestätigt, dass der Stable-Build `LIBDISCORD_API_BASE` und `LIBDISCORD_GATEWAY_URL` auswertet.
- **Mechanismus:** Eine eigene kleine macOS-App (`Voxcord.app` oder CLI-Launcher) startet den lokalen `voxcord-net`-Proxy und ruft das **unveränderte, original signierte** `phoenix-<ver>/Discord.app` mit gesetzten `LIBDISCORD_*`-Variablen auf.
- **Vorteile:** Kein Resign, kein Keychain-Verlust, keine DAVE-Probleme, keine `exediff`-Konflikte, sofort update-stabil.
- **Einschränkung:** Deckt keine Schicht-2-Hooks (native Mana-Themes, native UI-Hooks) ab.

#### Pfad B: Isolierte Bundle-Kopie + `LC_LOAD_DYLIB` (Vollständiges Modding, Schicht 0–3)
- **Wichtig gegen `exediff`:** Das Original unter `~/Library/Application Support/discord/phoenix-<ver>/Discord.app` wird **niemals in-place verändert**!
- **Mechanismus:**
  1. `voxcord-installer` erstellt eine schnelle APFS-Clone-Kopie (`clonefile` — belegt auf APFS praktisch 0 Byte extra Speicherplatz, Copy-on-Write!) nach `~/Library/Application Support/Voxcord/runtime/phoenix-<ver>/Discord.app`.
  2. In die kopierte Mach-O-Binary wird ein `LC_LOAD_DYLIB`-Kommando auf `libvoxcord_loader.dylib` eingetragen (RPATH-relativ im Bundle).
  3. Die Kopie wird lokal signiert (Ad-hoc oder — deutlich besser für Keychain-Persistenz über Updates hinweg — mit einem vom Installer einmalig im User-Keychain erzeugten lokalen Code-Signing-Zertifikat `Voxcord Local Signer`).
  4. `Voxcord.app` startet die gepatchte Kopie und überwacht das Originalverzeichnis auf neue Phoenix-Builds, um bei Updates automatisch einen neuen APFS-Clone anzulegen.
- **Zu klären in `Exp 0.2`:** Ob Login-Session und DAVE-Keys mit lokalem Zertifikat stabil in einem eigenen Keychain-Eintrag gespeichert bleiben.

### 2.3 Linux (x64 / ARM64) — `LD_PRELOAD` (Architektonisch vorgesehen)
- Sobald ein Linux-Build von Phoenix verfügbar ist: Wrapper-Skript / `.desktop`-Override setzt `LD_PRELOAD=/path/to/libvoxcord_loader.so`.
- Kein Code-Signing-Problem, Original-Binary bleibt für `exediff` unangetastet.

---

## 3. Build-Identifikation & Auto-Re-Patch

Ein Phoenix-Build wird niemals nur über seinen Ordnernamen identifiziert, sondern über ein eindeutiges Tupel:

```json
{
  "channel": "stable",
  "platform": "macos-arm64",
  "version": "2.0.101321",
  "binary_sha256": "<hex-64>",
  "detected_at": "2026-12-15T14:00:00Z"
}
```

### Verhalten bei erkanntem Phoenix-Update
1. Beim Start prüft der Loader den `binary_sha256` gegen den letzten bekannten Stand.
2. Ist der Build neu:
   - Schicht 0 lädt (sofern online) die neueste **Ed25519-signierte** `offsets.json` nach.
   - Gibt es passende, verifizierte Signaturen → normaler Start aller Schichten.
   - Gibt es **noch keine** Offsets für den brandneuen Build → **Degraded Mode**: Schicht 1 (Netzwerk/Protokoll) und Schicht 3 (Daten-Plugins) starten normal, Schicht 2 (Native Hooks/Themes) wird sauber übersprungen und eine Benachrichtigung im Begleitfenster angezeigt.

---

## 4. Safe-Mode & Crash-Recovery

Ein Client-Mod darf Discord niemals unbenutzbar machen. Schicht 0 implementiert eine dreistufige Absicherung:

### 4.1 Automatischer Boot-Counter (`boot.lock`)
1. Direkt beim Einstieg von `voxcord-loader` wird `channels/<channel>/boot.lock` gelesen/inkrementiert (`failed_boots += 1`, Zeitstempel).
2. Ein Hintergrund-Timer setzt `failed_boots = 0` zurück, sobald Phoenix **15 Sekunden stabil gelaufen** ist (Heartbeat).
3. Ist beim Start `failed_boots >= 2`:
   - Voxcord wechselt automatisch in den **Safe-Mode**.
   - Alle Schicht-2-Hooks und alle Userplugins (außer `NoTrack`) werden deaktiviert.
   - `voxcord-ui` öffnet sich automatisch mit der Meldung „Safe-Mode aktiviert“, zeigt das letzte Crash-Log an und erlaubt gezieltes Deaktivieren verdächtiger Plugins/Hooks.

### 4.2 Manueller Override
- **Tastenkombination:** Halten von `Shift` während der ersten 2 Sekunden beim Start erzwingt den Safe-Mode.
- **Umgebungsvariable:** `VOXCORD_SAFE_MODE=1` (Safe-Mode) oder `VOXCORD_DISABLE=1` (vollständiger Bypass — Loader tut nichts und gibt Kontrolle sofort an Phoenix weiter).

### 4.3 Panic- & Signal-Isolation
- Sämtlicher Rust-Code in Voxcord fängt Panics an jeder FFI-Grenze via `std::panic::catch_unwind` ab (ein Rust-Panic über eine FFI-Grenze ist Undefined Behavior und tötet sonst den Host-Prozess).
- Crash-Dumps von Phoenix werden im `NoTrack`-Layer abgefangen, damit kein Voxcord-Stacktrace an Discord/Sentry gesendet wird.

---

## 5. Deinstallation & Hygiene

`voxcord-installer uninstall` entfernt restlos:
- Windows: Proxy-DLLs aus allen `phoenix-*`-Ordnern.
- macOS: `Voxcord.app`, APFS-Clone-Bundles unter `~/Library/Application Support/Voxcord/runtime/` (Original-Discord bleibt unberührt).
- Optional (per Flag `--purge-data`): User-Plugins, Themes und Configs.
