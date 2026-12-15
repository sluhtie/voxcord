# Sicherheitsrichtlinie (Security Policy)

Da Voxcord im Kontext von Discord Phoenix läuft, haben die Sicherheit von Nutzer-Accounts, der Schutz von Auth-Tokens und die Integrität von geladenen Offsets und Plugins höchste Priorität.

Unser ausführliches Threat-Model und die technischen Schutzmaßnahmen sind in [docs/specs/security-and-testing.md](docs/specs/security-and-testing.md) dokumentiert.

---

## Sicherheitslücken melden

Bitte melde Sicherheitslücken **nicht** über ein öffentliches GitHub-Issue — insbesondere wenn sie einen der folgenden Bereiche betreffen:

- **Token-Leakage** (über Plugins, Logs, Diagnose-Bundles oder IPC)
- **Sandbox-Escapes** in `voxcord-js` (QuickJS) oder Umgehung von Manifest-Capabilities
- **Bypass der Ed25519-Signaturprüfung** oder RCE über `offsets.json`
- **Lokale Privilege-Escalation / IPC-Übernahme**

Nutze stattdessen **GitHub Private Vulnerability Reporting** (Security Advisories) in diesem Repository.

---

## Umgang mit Diagnose-Logs

Teile beim Melden regulärer Bugs niemals rohe Netzwerk-Mitschnitte oder ungefilterte Konfigurationsdateien. Nutze ab Phase 1 ausschließlich den eingebauten Redaction-Export (`diagnostics.exportBundle`), der Tokens und sensible Header automatisch schwärzt.
