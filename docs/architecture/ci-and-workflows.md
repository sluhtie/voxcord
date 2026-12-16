# CI/CD & Automation Workflows (GitHub Actions)

> **Status:** `docs-check.yml`, `ci.yml` (macOS ARM64, Windows x64, Ubuntu x64), `security-audit.yml` (`cargo-deny`), and `release.yml` (tag-triggered macOS DMG + Windows installer in a draft pre-release with SHA-256 checksums) are **active**. The remaining workflow (`offset-pipeline.yml`) is planned for Phase 4.

---

## 1. Workflow Overview

| Workflow File | Status | Trigger | Purpose | Rollout |
|---|---|---|---|---|
| `docs-check.yml` | **Active** | Push / PR on `main` + manual | Local Markdown link & asset verification, `.github/` YAML validation, proprietary binary & oversized blob guard | Phase 0 |
| `ci.yml` | **Active** | Push / PR on `main` | `rustfmt`, `clippy -D warnings`, unit & `voxcord-mock-discord` E2E tests, Windows DLL build, CLI smoke tests on **macOS ARM64**, **Windows x64** & **Ubuntu x64** | Phase 1 |
| `security-audit.yml` | **Active** | Weekly + Push / PR on `Cargo.toml` / `Cargo.lock` / `deny.toml` + manual | `cargo-deny` (advisories, licenses, sources). The token-redaction, QuickJS sandbox, IPC auth and panel-server tests run as part of `cargo test --workspace` in `ci.yml` | Phase 1 |
| `release.yml` | **Active** | Git tag `v*` + manual | macOS `Voxcord-<ver>-macos-arm64.dmg` and Windows `Voxcord-Setup-<ver>-windows-x64.exe`; on a tag, a **draft pre-release** with `SHA256SUMS.txt` (published by hand) | Phase 2b / 0.1.0 |
| `offset-pipeline.yml` | Planned | Scheduled (every 6–12h) + manual | Checks for new Phoenix builds (Stable/PTB/Canary), runs `tools/sigscan`, validates unique hits, signs `offsets.json` via **Ed25519** (protected environment secret), and publishes updates | Phase 4 |

---

## 2. Core Workflow Designs

### 2.1 `ci.yml` — Cross-Platform Core CI
- **Jobs:** `Rustfmt` (`ubuntu-latest`) and `Build, Clippy & Test (<os>)` for each runner below.
- **Runner Matrix:**
  - `macos-15` (ARM64 / Apple Silicon)
  - `windows-latest` (x64)
  - `ubuntu-latest` (x64, for platform-independent crates & Linux compatibility)
- **Steps:**
  1. `cargo fmt --all -- --check` (separate job)
  2. `cargo clippy --workspace --all-targets -- -D warnings`
  3. `cargo test --workspace --locked` (including the `voxcord-mock-discord` integration suite covering `zlib`/`zstd`, ETF/JSON, `NoTrack`, QuickJS capabilities, and 25 ms timeouts)
  4. Windows only: `cargo build --locked -p voxcord-win-native`
  5. CLI smoke tests: `voxcord plugins`, `voxcord doctor`, `voxcord themes validate` for two built-in themes
- **Not yet in CI (planned):** synthetic hook/scanner tests against compiled test binaries, TypeScript typecheck of `sdk/` and `.vxplugin` bundle verification.

### 2.2 `security-audit.yml` — Supply-Chain Guardrails
- **`cargo-deny`:** Audits dependencies for known advisories, **GPL-3.0 license compatibility**, and allowed sources.
- **Security tests:** the `voxcord-net` `notrack` tests, the `voxcord-js` capability/`eval` test, the `voxcord-core` IPC tests and the `voxcord-ui` tests run in `ci.yml` (`cargo test --workspace --locked`).

### 2.3 `docs-check.yml` — Docs & Repo Hygiene
- **Link check:** every relative Markdown link and `href`/`src` must resolve.
- **YAML validation** for everything under `.github/`.
- **Binary Guard:** fails if tracked files include Discord artifacts or binaries (`.exe`, `.dll`, `.dylib`, `.so`, `.dmg`, `.asar`, `.pkg`, `.msi`, `.app`) or any file larger than 2 MiB.

### 2.4 `release.yml` — Installers
- **macOS (`macos-15`):** `packaging/macos/build-dmg.sh` builds `Voxcord.app` (`voxcord-app` + `voxcord`, built-in plugins and themes in `Contents/Resources`) and the DMG.
- **Windows (`windows-latest`):** builds `voxcord`, `voxcord-app`, and `voxcord_win_native.dll` in release mode and packages them with Inno Setup (`packaging/windows/voxcord.iss`; per-user install).
- **Publish (tags only):** collects both installers, writes `SHA256SUMS.txt`, and creates a **draft pre-release** to review and publish by hand. Manual runs only upload the installers as workflow artifacts. The installers are not code-signed yet.

### 2.5 `offset-pipeline.yml` — Automated Offset CI (Phase 4, planned)
The offset pipeline is meant to keep Layer 2 alive across Phoenix's rapid release cadence:
1. **Detection:** Polls Discord update metadata for new Phoenix builds (`stable`, `ptb`, `canary`, macOS + Windows).
2. **Analysis:** Runs `tools/sigscan` in an ephemeral runner (Discord binaries are **never** cached or uploaded as CI artifacts — only extracted RVAs and short byte signatures are kept).
3. **Verification:** Confirms every target signature produces exactly `1` match within valid binary sections.
4. **Signing & Publish:** A protected GitHub deployment environment signs `offsets.json` with the **Ed25519 private key** (`offsets.json.sig`) and publishes the signed bundle.

---

## 3. Branch Protection Recommendations (When Public)

- Protect `main`: require PR reviews, disallow force pushes.
- Required status checks: `Docs, Links & Binary Guard`, `Rustfmt`, `Build, Clippy & Test (macos-15)`, `Build, Clippy & Test (windows-latest)`, `Build, Clippy & Test (ubuntu-latest)`, `License & Dependency Audit (cargo-deny)` (recommended; `main` currently has no branch protection).
- Enable GitHub Private Vulnerability Reporting and Dependabot alerts.
