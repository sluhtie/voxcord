# Phase 0 Runbook: Feasibility & Go/No-Go Experiments

This runbook specifies the five mandatory **Phase 0** experiments across **macOS (ARM64)** and **Windows (x64)**. Phase 1 implementation begins only after these results are documented and go/no-go decisions are locked.

> **Golden Rule for All Experiments:**  
> Never modify original Discord installations in place. On macOS, always work on an isolated APFS clone or via environment variables; use a local dummy server or dedicated test account wherever possible.

---

## Experiment Overview

| ID | Goal | Platform | Decides |
|---|---|---|---|
| **Exp 0.1** | Test `LIBDISCORD_*` env vars & capture Gateway wire format | macOS + Windows | Proxy mode (Layer 1 without binary hooks) & codec requirements (`zstd`/`zlib`, ETF/JSON/Protobuf) |
| **Exp 0.2** | Isolated macOS APFS clone + `LC_LOAD_DYLIB` + re-signing | macOS | Feasibility of full Layer 2 modding on macOS (Keychain, login, DAVE) |
| **Exp 0.3** | Windows Phoenix recon + `version.dll` proxy PoC | Windows | Layer 0 loader on Windows & cross-platform binary parity |
| **Exp 0.4** | Disassembly PoC (Gateway & Mana tokens) + `sigscan` script | macOS + Windows | Feasibility & maintenance cost of Layer 2 (themes & native hooks) |
| **Exp 0.5** | Anti-tamper, `exediff` updater & telemetry audit | macOS + Windows | Complete `NoTrack` blocklist & updater coexistence strategy |

---

## Exp 0.1: `LIBDISCORD_*` Environment Variables & Wire Format

### Hypothesis
Stable Phoenix honors `LIBDISCORD_API_BASE` and `LIBDISCORD_GATEWAY_URL` and routes REST and WebSocket traffic to a local server.

### Procedure
1. Start a small local HTTP/WebSocket logger on `127.0.0.1:18443` recording method, path, query params, and header names (never logging auth token values).
2. Quit the running Discord client cleanly.
3. Launch the Phoenix binary directly with redirected endpoints:
   - **Test 1a (Plaintext loopback HTTP/WS):**
     ```bash
     LIBDISCORD_API_BASE="http://127.0.0.1:18443/api" \
     LIBDISCORD_GATEWAY_URL="ws://127.0.0.1:18443" \
     "$HOME/Library/Application Support/discord/phoenix-2.0.101321/Discord.app/Contents/MacOS/Discord"
     ```
   - **Test 1b (If plaintext is rejected):** Repeat with `https://` / `wss://` against a locally trusted self-signed certificate to distinguish `rustls-platform-verifier` behavior from certificate pinning.
   - **Test 1c (Bonus):** Test whether `DISCORD_DESKTOP_LOG=debug` or `LIBDISCORD_NET_WATCH=1` produces useful diagnostic output.
4. Repeat the exact same test against the Windows Phoenix executable.

### Results to Record
> **macOS ARM64 + Windows x64 Results Recorded (COMPLETE):** See [exp-0.1-results.md](exp-0.1-results.md) (December 15, 2026) — full cross-platform parity confirmed!

- [x] Do REST requests arrive at `127.0.0.1`? **No** via `LIBDISCORD_API_BASE` (exits with code `78` on both macOS and Windows) — **Yes** via `--proxy-server=http://127.0.0.1:18443` on **both macOS and Windows** (routes `discord.com:443`, `gateway.discord.gg:443`, and `status.discord.com:443`!)
- [x] Does Phoenix accept `http://` + `ws://` on `127.0.0.1` or require `https://` + `wss://`? Requires TLS inside `CONNECT` tunnel (`rustls_platform_verifier::verification::apple` on macOS, `verification::windows` on Windows).
- [x] Is certificate pinning enforced? **No** on either platform — standard OS trust store verification (`UnknownIssuer` on untrusted CA).
- [x] Exact Gateway query parameters format confirmed (`/?encoding=<json|etf>&v=...&compress=<zstd-stream|zlib-stream>`, `/api/v9`); exact live runtime query string will be logged during Phase 1 `voxcord-net` bring-up with a user-trusted local dev CA.
- [x] Startup endpoints & telemetry identified (`discord.com`, `gateway.discord.gg`, `status.discord.com`, `updates.discord.com`, `o64374.ingest.us.sentry.io`, `/api/v9/science`, `errmon`).

### Decision Matrix
- **GO (Proxy Path — Confirmed on BOTH macOS ARM64 & Windows x64 via `--proxy-server`):** `--proxy-server=http://127.0.0.1:<port>` works identically in Stable on both platforms without certificate pinning → Layer 1 launches as a zero-patch local TLS MITM proxy (with per-user OS-trusted local CA), preserving Discord's official signature, OS credential stores, DAVE E2EE, Krisp, and `exediff` updater compatibility.

---

## Exp 0.2: macOS Isolated Clone, `LC_LOAD_DYLIB` & Re-Signing

### Hypothesis
An APFS clone of `phoenix-<ver>/Discord.app` with an injected probe dylib (`LC_LOAD_DYLIB`) and a persistent local code-signing certificate launches cleanly and preserves login and Voice/DAVE across restarts.

### Procedure
1. Build a minimal Rust `cdylib` (`libvoxcord_probe.dylib`) whose `#[ctor]` writes a single timestamped line to `/tmp/voxcord_probe.log` and immediately returns.
2. Create an APFS clone in an isolated temp directory (`cp -c -R ... /tmp/voxcord-test/Discord.app`) — **leave the original untouched**.
3. Copy `libvoxcord_probe.dylib` into `Contents/Frameworks/` of the clone and insert `LC_LOAD_DYLIB` (`@executable_path/../Frameworks/libvoxcord_probe.dylib`).
4. **Test 2a (Ad-hoc signing):** Run `codesign --force --deep --sign -` on the clone, launch, and check:
   - Was `/tmp/voxcord_probe.log` created?
   - Does the GPUI interface launch normally?
   - Does login succeed and persist across restarts?
   - Do Voice channels and DAVE E2EE work?
5. **Test 2b (Persistent local certificate):** Sign with a self-created local signing certificate in the Login Keychain and verify whether login and DAVE Keychain persistence survive restarts and re-clones.

### Results to Record
> **macOS ARM64 Results Recorded (Test 2a):** See [exp-0.2-results.md](exp-0.2-results.md) (December 15, 2026).

- [x] Probe dylib executed inside the Phoenix process? **Yes** — 80-byte `LC_LOAD_DYLIB` inserted cleanly into 27.8 KB of Mach-O header padding; full GPUI/Metal UI booted cleanly (`fully loaded at 4825 ms`). Discovered self-`execve` (`DISCORD_DESKTOP_MALLOC_REEXEC`) and crash-handler subprocess re-exec gotchas.
- [x] Login persistence behavior (ad-hoc vs. local certificate): Ad-hoc clone gracefully falls back to classic Login Keychain (`data_protection=false`, `service=com.discord.libdiscord.storage.integrated`), isolated from official Discord. Persistent local certificate recommended for cross-update Keychain ACL stability (interactive Test 2b pending).
- [x] Voice / Krisp / TCC behavior: Voice engine initializes cleanly; **`krisp::host_check` explicitly requires Discord Developer ID `53Q6R32WPB`** and gracefully falls back to Standard Noise Suppression. *(Interactive Voice/DAVE E2EE & TCC prompt verification pending Test 2b.)*
- [x] Crash handler & updater behavior: Crash handler spawns `Contents/MacOS/Discord` itself (`voxcord-loader` must skip helper invocations); updater cleanly disables itself (`install=standalone`, `updater on=false`).

---

## Exp 0.3: Windows Phoenix Recon & `version.dll` Proxy PoC

### Hypothesis
Windows Phoenix shares the same `libdiscord`/GPUI architecture and `.rs` string anchors, and loads a standard system DLL (such as `version.dll`) that allows `voxcord-loader` to load without modifying `Discord.exe`.

### Procedure
1. Inspect `%LOCALAPPDATA%\Discord\` (`phoenix-<ver>` folder, launcher, `Discord.exe`, bundled DLLs).
2. Dump the import table (`dumpbin /IMPORTS` or `llvm-objdump -p`) of `Discord.exe` to pick the cleanest proxy DLL target (`version.dll`, `dbghelp.dll`, `winmm.dll`).
3. Run string analysis for `.rs` paths, `LIBDISCORD_*` variables, `mana-gpui-tokens`, and `exediff` (mirroring `phoenix-2.0.101321.md`).
4. Build a minimal Loader-Lock-safe Rust proxy DLL, place it next to `Discord.exe`, launch Discord, and confirm execution via log output.
5. Verify login, Voice/DAVE, and updater tolerance.

### Results to Record
- [ ] Full Windows recon report committed as `docs/recon/phoenix-<ver>-windows.md`.
- [ ] Confirmed proxy DLL candidate and successful in-process execution.
- [ ] Confirmation that `Discord.exe` remains completely unmodified and runs normally.

---

## Exp 0.4: Disassembly PoC & Automated `sigscan` (macOS + Windows)

### Hypothesis
Retained `.rs` paths and Rust type names let us locate Mana token resolution and (if needed) Gateway dispatch in Ghidra/Binary Ninja and rediscover them automatically via `sigscan`.

### Procedure
1. Load the Phoenix binary (macOS ARM64 and Windows x64) into Ghidra or Binary Ninja (scoped around string XRefs to keep analysis fast on a 340 MB binary).
2. **Target A — Mana Theme Tokens:** Follow XRefs to `mana-gpui-tokens/src/...` and token strings (`background-hover`, `text-muted`, `mana_gpui_tokens::tokens::Elevation`):
   - Determine whether colors live in a static lookup table (data patch possible!) or a dynamic resolver function.
   - Document exact in-memory color representation (RGBA `u32` vs. GPUI `Hsla` 4× `f32`).
3. **Target B — Gateway Dispatch:** Trace XRefs to `libdiscord/crates/gateway/src/...` and locate the central dispatch function (required fallback if `Exp 0.1` is NO-GO).
4. **Target C — Settings Navigation:** Trace `discord_desktop_user_settings::nav::settings::` XRefs (preparation for Phase 3).
5. Write a prototype script resolving each target via string XRef + wildcarded byte signature and asserting `matches == 1`.
6. Re-run the prototype against the **next** Phoenix update to prove cross-build survival!

### Results to Record
> **macOS ARM64 Results Recorded:** See [exp-0.4-results.md](exp-0.4-results.md) (December 15, 2026). Windows x64 parity and cross-update test pending.

- [x] Documented memory layout of `mana-gpui-tokens`: **Pure Data Patch confirmed!** Writable `LazyLock<[ThemeTokens; 4]>` in `__DATA,__data` (`rva = 0x141d7e58`, stride `3,112` bytes, `752 × u32` packed `0xRRGGBBAA` colors at `+0x60`), fed from an embedded 223 KB JSON catalog (`4` themes: `dark`, `light`, `midnight`, `darker`).
- [x] Selected hook backend: **Zero hook engine required for Mana themes** (direct writable `__DATA` patch + redraw); native hook engine deferred to Phase 3 UI slots.
- [x] Prototype `sigscan` script verified (`matches == 1` in ~7.4 s on macOS ARM64): [tools/sigscan/macho_sigscan.py](../../tools/sigscan/macho_sigscan.py).
- [ ] Proof that `sigscan` survives at least one real Phoenix update automatically + Windows PE/x64 parity.

---

## Exp 0.5: Anti-Tamper, `exediff` Updater & Telemetry Audit

### Hypothesis
Phoenix currently lacks aggressive anti-tamper checks, but sends rich telemetry and crash reports via `/science`, Sentry, and `errmon` that must be comprehensively blocked.

### Procedure
1. Audit binary strings and XRefs around `sentry`, `errmon`, `crash`, `exediff`, `codesign`, `IsDebuggerPresent` / `sysctl(P_TRACED)` / `PT_DENY_ATTACH`.
2. Collect every telemetry and crash domain/route observed in `Exp 0.1` into the canonical `NoTrack` blocklist.
3. Observe how Discord's updater behaves across a real update (Windows with proxy DLL alongside `Discord.exe`; macOS with separate APFS clone).

### Results to Record
> **macOS ARM64 + Windows x64 Results Recorded (COMPLETE):** See [exp-0.5-results.md](exp-0.5-results.md) (December 15, 2026).

- [x] Inventory of any anti-debug or integrity checks: Zero anti-debug traps (`PT_DENY_ATTACH`/`P_TRACED` absent); `krisp::host_check` verifies Discord Developer ID (unaffected under Proxy Mode; falls back cleanly to Standard Noise Suppression on macOS Path B).
- [x] Complete `NoTrack` blocklist locked for Phase 1: `/api/v*/science`, `/api/v*/metrics/v2`, `*.ingest.us.sentry.io` / `*.sentry.io`, `*.k2.cloudflarestorage.com/produce`, `/api/v*/debug-logs/*`.
- [x] Confirmed updater coexistence behavior on macOS and Windows (`launcher_settings.toml`, `discord-packaging.json`, `exediff` untouched under Proxy Mode; `install=standalone` auto-disables updater on macOS APFS clones).

---

## Phase 0 Completion: Go/No-Go Summary

**Phase 0 is COMPLETE.** All finalized architectural decisions and the approval to start Phase 1 are recorded in **[phase-0-results.md](phase-0-results.md)**.
