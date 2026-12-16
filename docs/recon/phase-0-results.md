# Phase 0 Completion: Go/No-Go Summary & Locked Architecture

> **Date:** December 15, 2026  
> **Reference Build:** Discord Phoenix `2.0.101321` (`sha=5738c3cb341ccc1627c2b0a4b3d43728f0d813f7`, `client_build_number=687742`)  
> **Platforms Verified:** macOS ARM64 (`aarch64-apple-darwin`) & Windows x64 (`x86_64-pc-windows-msvc`)  
> **Overall Verdict:** **GO — Approved to Begin Phase 1 (Cargo Workspace & Cross-Platform MVP)**
>
> **Historical record.** Later decisions superseded parts of this summary: the Windows settings integration (`voxcord run --themed`) loads `voxcord_win_native.dll` from Voxcord's own folder (commit `7448ac9`) instead of the proxy-only Windows scope in Exp 0.3; the companion settings window became the embedded panel inside Discord's settings (`56cc083`); `ClientThemeUnlock` was never built (themes patch the Mana catalog instead). Current state: [PLAN.md](../PLAN.md).

---

## 1. Experiment Matrix Summary

| Experiment | Platforms | Result | Detailed Report |
|---|---|---|---|
| **Exp 0.1** — Proxy Routing & Wire Format | macOS ARM64 + Windows x64 | **GO (Cross-Platform)** — `--proxy-server=http://127.0.0.1:<port>` works identically on macOS and Windows for REST + Gateway with **no certificate pinning** (`rustls-platform-verifier` uses OS trust stores). `LIBDISCORD_*` exits `78`; `HTTPS_PROXY` env is ignored. | [exp-0.1-results.md](exp-0.1-results.md) |
| **Exp 0.2** — macOS APFS Clone & `LC_LOAD_DYLIB` | macOS ARM64 | **GO (macOS Path B)** — APFS CoW clone (< 0.5 s) + 80-byte `LC_LOAD_DYLIB` into 27.8 KB padding boots full GPUI cleanly; graceful Login Keychain fallback; updater auto-disables (`install=standalone`); Krisp falls back to Standard Noise Suppression. Self-`execve` and crash-handler guards documented. | [exp-0.2-results.md](exp-0.2-results.md) |
| **Exp 0.3** — Windows Build Parity & Loader Strategy | Windows x64 | **Scope Locked to Zero-Patch Proxy Launcher** — Verified identical `phoenix-2.0.101321` build, `launcher_settings.toml` (`distribution = "phoenix"`), `discord-packaging.json`, and `rustc`/`cargo` toolchain. **Decision:** Windows uses the clean `--proxy-server` launcher (no DLL sideloading into signed `Discord.exe`), preserving Authenticode, DPAPI, DAVE E2EE, Krisp, and `exediff`. | [exp-0.1-results.md](exp-0.1-results.md) & [exp-0.5-results.md](exp-0.5-results.md) |
| **Exp 0.4** — Mana Theme Layout & `sigscan` | macOS ARM64 (+ Windows catalog parity) | **GO — Pure Data Patch (Zero Inline Hooks!)** — All 4 built-in themes (`dark`, `light`, `midnight`, `darker`) × **752 color tokens** (`+16` shadows, `+205` high-contrast) load into a writable `LazyLock<[ThemeTokens; 4]>` table (`3,112` bytes/theme, packed `0xRRGGBBAA` `u32` at `+0x60`). [macho_sigscan.py](../../tools/sigscan/macho_sigscan.py) resolves all targets with `matches == 1` in ~7.4 s. | [exp-0.4-results.md](exp-0.4-results.md) |
| **Exp 0.5** — Telemetry, Anti-Tamper & Updater Audit | macOS ARM64 + Windows x64 | **GO** — Canonical `NoTrack` blocklist locked (`/science`, `/metrics/v2`, `*.ingest.us.sentry.io`, **`*.k2.cloudflarestorage.com/produce`**, `/debug-logs/*`). Zero anti-debug traps; updater coexistence rules verified on both platforms. | [exp-0.5-results.md](exp-0.5-results.md) |

---

## 2. Locked Architectural Decisions for Phase 1

1. **Primary Cross-Platform Transport (Layer 1 — macOS & Windows):**
   - **Zero-patch local TLS-terminating proxy** launched via Phoenix's native `--proxy-server=http://127.0.0.1:<port>` flag.
   - Per-machine ECDSA P-256 local CA installed with explicit user consent into the **per-user OS trust store** (macOS Login Keychain / Windows `CurrentUser\Root`).
   - Strictly intercepts Discord/telemetry hostnames (`discord.com`, `*.discord.gg`, `*.sentry.io`, `*.k2.cloudflarestorage.com`) and transparently tunnels everything else.
   - Keeps Discord's official binary, signature, credential stores, DAVE E2EE, Krisp, and `exediff` updater **100% untouched** on both macOS and Windows.
2. **Gateway Codec Stack (`voxcord-net`):**
   - Dual independent stream contexts supporting `zstd-stream` (primary) and `zlib-stream` (fallback), plus JSON and ETF decoding (64-bit Snowflakes always serialized as strings across the JS bridge), sequence number tracking, and `resume_gateway_url` routing.
3. **Always-On Privacy (`NoTrack`):**
   - Built-in default blocker covering `/api/v*/science`, `/api/v*/metrics/v2`, `*.ingest.us.sentry.io` / `*.sentry.io`, `*.k2.cloudflarestorage.com/produce`, and `/api/v*/debug-logs/*`.
4. **State Mirror (`voxcord-state`):**
   - Protocol-driven in-memory LRU (messages, users, channels, guilds, voice states) + optional local SQLite persistence for `MessageLogger`.
5. **Plugin Runtime & Companion UI (Layer 3):**
   - Sandboxed TypeScript/JavaScript plugins running in a dedicated QuickJS (`rquickjs`) worker with explicit `manifest.json` capabilities, 25 ms per-event execution budget, and strict auth-token redaction.
   - Native settings & plugin manager companion window (`voxcord-ui`) communicating with `voxcord-net` over authenticated local IPC.
6. **Phase 2 Theming Outlook (`voxcord-theme`):**
   - **macOS (Path B opt-in):** Isolated APFS clone + `LC_LOAD_DYLIB` + writable `__DATA` Mana table data patch (`4 × 752` packed `0xRRGGBBAA` `u32` slots — zero inline hooks).
   - **Phase 1 Baseline Theming (both platforms, zero binary changes):** Local `ClientThemeUnlock` via Layer 1 protocol flags.

---

## 3. Readiness Checklist for Phase 1 Kickoff

- [x] Cross-platform Layer 1 transport empirically verified on macOS ARM64 & Windows x64 (`--proxy-server`).
- [x] Complete `NoTrack` telemetry blocklist audited across macOS & Windows.
- [x] License (`GPL-3.0`), public repo hygiene, branding, and `docs-check` GitHub Action live.
- [x] Windows build toolchain (`rustc` + `cargo`) confirmed available on the Windows test machine.
- [x] Install `rustup` (`rustc` + `cargo`) on macOS development machine prior to running macOS builds/tests.
- [x] Initialize root `Cargo.toml` workspace and build `voxcord-mock-discord` + `voxcord-net` + `voxcord-state` + `voxcord-js` + `voxcord-launcher` (Phase 1 MVP; commit `e36d413`).
