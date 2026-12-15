# Contributing to Voxcord

Thank you for your interest in **Voxcord**! Because Voxcord is an early-stage native client mod with strict security, stability, and legal boundaries, please follow these guidelines.

---

## Ground Rules

1. **Never commit Discord binaries or assets:** Do not upload original or patched Discord files (`.app`, `.exe`, `.dll`, `.dylib`, assets, raw binary dumps, or decompiled proprietary code). Only clean-room code, abstracted signatures, and technical notes belong in this repository.
2. **No selfbot or abuse features:** Pull requests or plugins that automate actions on behalf of the user (auto-messaging, mass DMs, scraping, rate-limit evasion, or bypassing server permissions) will be rejected to protect user accounts.
3. **Security & privacy first:** Any code touching `voxcord-net`, `voxcord-js`, IPC, or logging must preserve strict token and PII redaction (see [docs/specs/security-and-testing.md](docs/specs/security-and-testing.md)).
4. **License (GPL-3.0):** All contributions are licensed under the [GNU General Public License v3.0](LICENSE).

---

## Development Workflow

1. Read the master plan ([docs/PLAN.md](docs/PLAN.md)) and the relevant specification under `docs/architecture/` or `docs/specs/` before proposing major changes.
2. Open an issue first to align on design for larger features or architectural changes.
3. Use clear Conventional Commit messages (`docs:`, `feat:`, `fix:`, `chore:`, `recon:`).
4. For code changes (Phase 1+), include unit or integration tests using `voxcord-mock-discord`.

---

## Helping with Reverse Engineering / Recon

During Phase 0, reproducible findings on **macOS (ARM64)** and **Windows (x64)** following [docs/recon/phase-0-runbook.md](docs/recon/phase-0-runbook.md) are especially valuable. Please use the **Phoenix Build Recon** issue template when sharing observations.
