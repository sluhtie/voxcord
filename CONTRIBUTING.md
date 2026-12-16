# Contributing to Voxcord

Thank you for your interest in **Voxcord**! Because Voxcord is an early-stage native client mod with strict security, stability, and legal boundaries, please follow these guidelines.

---

## Ground Rules

1. **Never commit Discord binaries or assets:** Do not upload original or patched Discord files (`.app`, `.exe`, `.dll`, `.dylib`, assets, raw binary dumps, or decompiled proprietary code). Only clean-room code, abstracted signatures, and technical notes belong in this repository.
2. **No selfbot or abuse features:** Pull requests or plugins that automate actions on behalf of the user (auto-messaging, mass DMs, scraping, rate-limit evasion, or bypassing server permissions) will be rejected to protect user accounts.
3. **Security & privacy first:** Any code touching `voxcord-net`, `voxcord-js`, IPC, the settings-panel server, or logging must preserve strict token and PII redaction (see [docs/specs/security-and-testing.md](docs/specs/security-and-testing.md)).
4. **No `unsafe` outside the native boundary:** the workspace forbids `unsafe_code`. The only exception is `crates/voxcord-win-native` (Win32 FFI, detours, COM); macOS native code lives in `native/macos/voxcord_settings.m`. Keep new native code inside those two places.
5. **License (GPL-3.0):** All contributions are licensed under the [GNU General Public License v3.0](LICENSE).

---

## Development Workflow

1. Read the master plan ([docs/PLAN.md](docs/PLAN.md)) and the relevant specification under `docs/architecture/` or `docs/specs/` before proposing major changes.
2. Open an issue first to align on design for larger features or architectural changes.
3. Use Conventional Commit messages with a scope where it helps, e.g. `feat(windows): …`, `fix(launcher): …`, `docs(recon): …`, `ci: …`, `refactor(ui): …`.
4. Include unit or integration tests for code changes (the `voxcord-mock-discord` harness covers proxy, gateway, and plugin behavior without a Discord account).
5. Before opening a PR, run what CI runs:

   ```bash
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace --locked
   cargo build -p voxcord-win-native   # Windows only
   ```

   On macOS, building `voxcord-launcher` needs the Xcode Command Line Tools (`clang` compiles `native/macos/voxcord_settings.m` in `build.rs`).
6. Say in the PR on which platform(s) you tested against a real Discord (macOS ARM64 / Windows x64) and how (`voxcord run`, `voxcord run --themed`, or the desktop app).

---

## Helping with Reverse Engineering / Recon

Reproducible findings on new Discord Phoenix builds for **macOS (ARM64)** and **Windows (x64)** are especially valuable — above all when the Settings sidebar integration or the Mana theme catalog is no longer found after a Discord update. The Phase 0 method is documented in [docs/recon/phase-0-runbook.md](docs/recon/phase-0-runbook.md). Please use the **Phoenix Build Recon** issue template when sharing observations.
