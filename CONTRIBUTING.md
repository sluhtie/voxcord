# Beitragen zu Voxcord

Danke für dein Interesse an **Voxcord**! Da sich das Projekt in einer frühen Phase befindet und ein Client-Mod besondere Sorgfalt bei Sicherheit, Stabilität und Rechtlichem erfordert, halte dich bitte an diese Richtlinien.

---

## Grundregeln

1. **Keine Discord-Binaries oder Assets im Repository:** Lade niemals originale oder gepatchte Discord-Dateien (`.app`, `.exe`, `.dll`, `.dylib`, Assets, extrahierte Binär-Dumps oder dekompilierten proprietären Code) hoch. Nutze ausschließlich eigene Clean-Room-Implementierungen und abstrahierte Signaturen/Notizen.
2. **Keine Selfbot- oder Missbrauchs-Features:** Pull Requests oder Plugins, die automatisierte Aktionen im Namen des Nutzers ausführen (Auto-Messaging, Mass-DMs, Scraping, Umgehen von Rate-Limits oder Server-Permissions), werden aus Account-Sicherheitsgründen grundsätzlich abgelehnt.
3. **Sicherheit & Datenschutz zuerst:** Jeder neue Code in `voxcord-net`, `voxcord-js` oder im Logging muss sicherstellen, dass Auth-Tokens und sensible Nutzerdaten niemals geleakt werden (siehe [docs/specs/security-and-testing.md](docs/specs/security-and-testing.md)).
4. **Lizenz (GPL-3.0):** Alle Beiträge werden unter der [GNU General Public License v3.0](LICENSE) veröffentlicht.

---

## Entwicklungs-Workflow

1. Lies vor größeren Änderungen den Master-Plan ([docs/PLAN.md](docs/PLAN.md)) und das relevante Architektur-Dokument unter `docs/architecture/` oder `docs/specs/`.
2. Erstelle für größere Features oder Architekturentscheidungen zuerst ein Issue zur Abstimmung.
3. Nutze klare Commit-Nachrichten im Stil von Conventional Commits (`docs:`, `feat:`, `fix:`, `chore:`, `recon:`).
4. Füge bei Code-Änderungen (ab Phase 1) passende Unit- oder Mock-Tests hinzu (`voxcord-mock-discord`).

---

## Hilfe bei Reverse Engineering / Recon

Besonders wertvoll in Phase 0 sind reproduzierbare Beobachtungen auf **macOS (ARM64)** und **Windows (x64)** anhand von [docs/recon/phase-0-runbook.md](docs/recon/phase-0-runbook.md). Nutze dafür gerne das Issue-Template **Phoenix Build Recon**.
