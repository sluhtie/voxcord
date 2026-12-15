# Planned CI/CD & Automation Workflows (GitHub Actions)

> **Status:** `docs-check.yml`, `ci.yml` (macOS ARM64, Windows x64, Ubuntu x64), `security-audit.yml` (`cargo-deny` + token-redaction security gate), and `release.yml` (tag-triggered prebuilt release archives + SHA-256 checksums) are **active**. Remaining workflow (`offset-pipeline.yml`) will be enabled in Phase 4.

---

## 1. Workflow Overview

| Workflow File | Status | Trigger | Purpose | Rollout |
|---|---|---|---|---|
| `docs-check.yml` | **Active** | Push / PR on `main` | Local Markdown link & asset verification, `.github/` YAML validation, proprietary binary & oversized blob guard | Phase 0 |
| `ci.yml` | **Active** | Push / PR on `main` | Rust `rustfmt`, `clippy -- -D warnings`, unit & `voxcord-mock-discord` E2E tests, CLI smoke tests on **macOS ARM64**, **Windows x64** & **Ubuntu x64** | Phase 1 |
| `security-audit.yml` | **Active** | Weekly + Push / PR on `Cargo.toml` / `Cargo.lock` / `deny.toml` | `cargo-deny` (CVE advisories, GPL-3.0 license compliance, source registry checks) & token-redaction / QuickJS sandbox / IPC auth test gate | Phase 1 |
| `release.yml` | **Active** | Git tag `v*` + manual | Cross-platform release builds (macOS ARM64 `.tar.gz`, Windows x64 `.zip`, Linux x64 `.tar.gz`), `SHA256SUMS.txt` & GitHub Releases | Phase 2b |
| `offset-pipeline.yml` | Planned | Scheduled (every 6–12h) + manual | Checks for new Phoenix builds (Stable/PTB/Canary), runs `tools/sigscan`, validates unique hits, signs `offsets.json` via **Ed25519** (protected environment secret), and publishes updates | Phase 4 |

---

## 2. Core Workflow Designs

### 2.1 `ci.yml` — Cross-Platform Core CI (macOS & Windows in Parallel)
- **Runner Matrix:**
  - `macos-15` (ARM64 / Apple Silicon)
  - `windows-latest` (x64)
  - `ubuntu-latest` (x64, for platform-independent crates & Linux compatibility)
- **Steps:**
  1. `cargo fmt --all -- --check`
  2. `cargo clippy --workspace --all-targets -- -D warnings`
  3. `cargo test --workspace` (including the `voxcord-mock-discord` integration suite covering `zlib`/`zstd`, ETF/JSON, `resume_gateway_url`, `NoTrack`, QuickJS capabilities, and 25 ms timeouts)
  4. Synthetic hook/sigscan tests against tiny compiled Rust test binaries (macOS ARM64 & Windows x64)
  5. `sdk/` & `plugins/`: TypeScript typecheck + `.vxplugin` bundle verification

### 2.2 `security-audit.yml` — Supply-Chain & Hygiene Guardrails
- **`cargo-deny`:** Audits dependencies for known CVEs and **GPL-3.0 license compatibility**.
- **Binary Guard:** Fails any PR that accidentally adds large binaries or Discord artifacts (`.exe`, `.dll`, `.dylib`, `.app`, `.asar`).
- **Redaction Gate:** Verifies that token/PII redaction tests in `voxcord-net` and `voxcord-js` run and pass.

### 2.3 `offset-pipeline.yml` — Automated Offset CI (Phase 4)
The offset pipeline keeps Layer 2 alive across Phoenix's rapid release cadence:
1. **Detection:** Polls Discord update metadata for new Phoenix builds (`stable`, `ptb`, `canary`, macOS + Windows).
2. **Analysis:** Runs `tools/sigscan` in an ephemeral runner (Discord binaries are **never** cached or uploaded as CI artifacts — only extracted RVAs and short byte signatures are kept).
3. **Verification:** Confirms every target signature produces exactly `1` match within valid binary sections.
4. **Signing & Publish:** A protected GitHub deployment environment signs `offsets.json` with the **Ed25519 private key** (`offsets.json.sig`) and publishes the signed bundle.

---

## 3. Branch Protection Recommendations (When Public)

- Protect `main`: require PR reviews, disallow force pushes.
- Required status checks: `docs-check`, `ci (macos-15)`, `ci (windows-latest)`, `security-audit`.
- Enable GitHub Private Vulnerability Reporting and Dependabot alerts.
