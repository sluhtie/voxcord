# Geplante CI/CD- & Automatisierungs-Workflows (GitHub Actions)

> **Status:** Planungsdokument (Phase 0). Die eigentlichen Workflow-Dateien unter `.github/workflows/` werden schrittweise ab Phase 1 (sobald Cargo-Workspace & SDK existieren) aktiviert.

---

## 1. Übersicht der geplanten Workflows

| Workflow-Datei | Trigger | Ziel | Einführung |
|---|---|---|---|
| `docs-check.yml` | Push / PR auf `docs/**`, `README.md` | Markdown-Linting & Prüfung auf defekte interne Links | Phase 0 / 1 |
| `ci.yml` | Push / PR auf `main` | Rust-Build, `clippy`, `rustfmt`, Unit- & Mock-Discord-Tests auf **macOS ARM64** & **Windows x64** (+ Linux); TypeScript-Typecheck für `sdk/` & `plugins/` | Phase 1 |
| `security-audit.yml` | Wöchentlich + PR auf `Cargo.lock` / `package-lock.json` | `cargo-audit`, `cargo-deny` (GPL-3.0-Lizenzkompatibilität!), Secret-Scanning, Check gegen versehentlich eingecheckte Discord-Binaries | Phase 1 |
| `release.yml` | Git-Tag `v*` | Cross-Platform-Release-Builds (macOS ARM64 `.dmg`/`.tar.gz`, Windows x64 `.zip`/Installer, Linux `.tar.gz`), SHA-256-Checksums & GitHub Release | Phase 1 / 2 |
| `offset-pipeline.yml` | Geplant (alle 6–12 Std.) + manuell | Prüft auf neue Phoenix-Builds (Stable/PTB/Canary), führt `tools/sigscan` aus, validiert Signaturen, signiert `offsets.json` via **Ed25519** (geschütztes Environment Secret) und veröffentlicht Updates | Phase 4 |

---

## 2. Detailliertes Design der Kern-Workflows

### 2.1 `ci.yml` — Cross-Platform Core CI (macOS & Windows parallel)
- **Runner-Matrix:**
  - `macos-15` (ARM64 / Apple Silicon)
  - `windows-latest` (x64)
  - `ubuntu-latest` (x64, für plattformunabhängige Crates & Linux-Kompatibilität)
- **Schritte:**
  1. `cargo fmt --all -- --check`
  2. `cargo clippy --workspace --all-targets -- -D warnings`
  3. `cargo test --workspace` (inkl. `voxcord-mock-discord` Integrations-Suite für `zlib`/`zstd`, ETF/JSON, `resume_gateway_url`, `NoTrack`, QuickJS-Capabilities & Timeouts)
  4. Synthetischer Hook-/Sigscan-Test gegen kleine mitkompilierte Test-Binaries (auf macOS ARM64 & Windows x64)
  5. `sdk/` & `plugins/`: TypeScript-Check + `.vxplugin`-Bundle-Test

### 2.2 `security-audit.yml` — Hygiene & Supply-Chain-Schutz
- **`cargo-deny`:** Prüft Abhängigkeiten auf bekannte CVEs und **GPL-3.0-Lizenzkompatibilität**.
- **Binary-Guard:** Schlägt fehl, falls versehentlich große Binärdateien oder Discord-Artefakte (`.exe`, `.dll`, `.dylib`, `.app`, `.asar`) in einem PR auftauchen.
- **Redaction-Test-Gate:** Stellt sicher, dass die Token-/PII-Redaction-Tests in `voxcord-net` und `voxcord-js` niemals übersprungen werden.

### 2.3 `offset-pipeline.yml` — Automatisierte Offset-CI (Phase 4)
Die Offset-CI ist die langfristige Lebensversicherung für Schicht 2 bei häufigen Phoenix-Updates:
1. **Erkennung:** Prüft Discord-Update-Metadaten auf neue Phoenix-Build-Nummern (`stable`, `ptb`, `canary`, macOS + Windows).
2. **Analyse:** Führt `tools/sigscan` isoliert im Runner aus (Discord-Binaries werden **niemals** als CI-Artefakt gespeichert oder hochgeladen — nur die extrahierten RVAs und kurzen Byte-Signaturen!).
3. **Verifikation:** Prüft, dass jede Signatur exakt `1` Treffer liefert und innerhalb gültiger Sektionsgrenzen liegt.
4. **Signatur & Publish:** Ein geschütztes GitHub-Deployment-Environment signiert `offsets.json` mit dem **Ed25519-Private-Key** (`offsets.json.sig`) und veröffentlicht die Datei (z. B. über GitHub Releases / CDN-Branch).

---

## 3. Branch-Protection-Empfehlung (sobald das Repo öffentlich wird)

- `main` schützen: PRs erforderlich, Force-Push deaktiviert.
- Required Status Checks: `docs-check`, `ci (macos-15)`, `ci (windows-latest)`, `security-audit`.
- GitHub Private Vulnerability Reporting & Dependabot Alerts aktivieren.
