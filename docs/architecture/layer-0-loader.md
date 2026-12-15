# Layer 0: Loader, Installer, Updater Coexistence & Safe Mode

**Crates:** `voxcord-installer`, `voxcord-loader`  
**Target Platforms:** Windows (x64) & macOS (ARM64) in parallel; Linux (x64/ARM64) architecturally planned.

---

## 1. Responsibilities of Layer 0

1. **Build Discovery:** Locate all installed Discord Phoenix channels (`stable`, `ptb`, `canary`) and compute the exact build version and **SHA-256 hash** of the main executable.
2. **Entry / Launch:** Initialize Voxcord reliably when Phoenix starts — without breaking Discord's own update pipeline.
3. **Updater Coexistence (`exediff`):** Ensure Discord's binary delta updater does not fail due to modified executables.
4. **Auto Re-Patch:** Detect newly downloaded `phoenix-<new-ver>` builds and re-enable Voxcord automatically.
5. **Safe Mode & Crash Recovery:** Never lock a user out of Discord, even if a hook or plugin crashes immediately on startup.

---

## 2. Platform Strategies

### 2.1 Windows (x64) — DLL Proxying (Primary Path)

Windows provides the cleanest native loading path because the original Phoenix executable stays **completely unmodified**.

- **Mechanism:**
  - A thin Rust proxy DLL (`voxcord-loader`) is placed next to `Discord.exe` inside the active Phoenix version folder under the name of a system DLL that Phoenix loads at startup (candidates: `version.dll`, `dbghelp.dll`, or `winmm.dll` — exact import table verified in `Exp 0.3`).
  - All exported symbols are transparently forwarded to the genuine `%SystemRoot%\System32\<name>.dll` via export forwarding or dynamic `LoadLibraryW`.
- **Loader-Lock-Safe `DllMain`:**
  - Heavy initialization must **never** run inside `DllMain(DLL_PROCESS_ATTACH)` (no `tokio`, no networking, no `LoadLibrary`, no cross-thread locks — violating this causes Windows Loader Lock deadlocks).
  - `DllMain` only calls `DisableThreadLibraryCalls` and defers `voxcord-core` initialization to a safe worker thread / entry trampoline outside the Loader Lock.
- **`exediff` Safety:** Because `Discord.exe` remains bit-for-bit intact, code-signing checks and binary delta updates (`exediff`) continue working normally. When Discord creates a new `phoenix-<new>` folder on update, a lightweight watcher or launcher shim copies the proxy DLL into the new version directory.

### 2.2 macOS (ARM64) — Two-Path Strategy

On macOS, the signed `Discord.app` uses **Hardened Runtime** (Team `53Q6R32WPB`), omits `allow-dyld-environment-variables` and `disable-library-validation`, and uses restricted `keychain-access-groups` (login token + DAVE E2EE keys). Voxcord therefore defines two paths evaluated in Phase 0 (`Exp 0.1` & `Exp 0.2`):

#### Path A: Proxy Launcher (Minimal-Invasive, Layers 1 + 3 — Confirmed GO in `Exp 0.1`)
- **Status:** Confirmed working on macOS Stable (`2.0.101321`) in [Exp 0.1](../recon/exp-0.1-results.md) (via `--proxy-server`, since `LIBDISCORD_*` is refused with exit code `78` in release builds).
- **Mechanism:** A lightweight launcher (`Voxcord.app` or CLI) starts the local `voxcord-net` TLS proxy (using a per-machine local CA trusted in the user's Login Keychain) and spawns the **unmodified, originally signed** `phoenix-<ver>/Discord.app` with `--proxy-server=http://127.0.0.1:<port>`.
- **Advantages:** No re-signing, no Keychain breakage, no DAVE E2EE issues, **Krisp noise suppression stays intact**, zero `exediff` conflicts, and high update resilience.
- **Limitation:** Does not provide Layer 2 native hooks (Mana themes, native UI hooks).

#### Path B: Isolated APFS Bundle Clone + `LC_LOAD_DYLIB` (Full Modding, Layers 0–3 — Confirmed GO in `Exp 0.2`)
- **Status:** Empirically validated on macOS Stable (`2.0.101321`) in [Exp 0.2](../recon/exp-0.2-results.md).
- **Critical for `exediff`:** The original app at `~/Library/Application Support/discord/phoenix-<ver>/Discord.app` is **never modified in place**. Running from an external clone path also causes Phoenix to automatically set `install=standalone` and turn its self-updater off (`updater on=false`).
- **Mechanism:**
  1. `voxcord-installer` creates an instant copy-on-write APFS clone (`clonefile` / `cp -c -R` — < 0.5 s, virtually 0 extra disk space!) at `~/Library/Application Support/Voxcord/runtime/phoenix-<ver>/Discord.app`.
  2. `Contents/embedded.provisionprofile` is removed from the clone, and an 80-byte `LC_LOAD_DYLIB` load command pointing to `@executable_path/../Frameworks/libvoxcord_loader.dylib` is inserted into the cloned Mach-O header's existing zero padding (~27.8 KB free before `__TEXT,__text` — zero section shifting required).
  3. Only `libvoxcord_loader.dylib` and the outer `Discord.app` bundle are signed locally (no `--deep` required; nested CEF/Media/Helper bundles retain valid signatures). A persistent local certificate (`Voxcord Local Signer`) is preferred over ad-hoc (`-`) so classic Login Keychain ACLs survive Discord updates.
  4. `Voxcord.app` launches the patched clone and watches Discord's directory for new `phoenix-*` versions to clone automatically.
- **Lifecycle Guards Required in `voxcord-loader` (discovered in `Exp 0.2`):**
  - **Self-`execve` guard:** Phoenix re-executes itself once on startup with `MallocNanoZone=0` + `DISCORD_DESKTOP_MALLOC_REEXEC=1`; `voxcord-loader` must skip heavy initialization on the pre-reexec pass.
  - **Helper subprocess guard:** Phoenix spawns `Contents/MacOS/Discord` itself as its crash-handler subprocess; `voxcord-loader` must inspect `argv` and return immediately for helper/crash-reporter processes.
- **Keychain & Krisp Trade-Offs (verified in `Exp 0.2`):**
  - Keychain gracefully falls back from Data Protection Keychain to classic Login Keychain (`service=com.discord.libdiscord.storage.integrated`), isolated from the official Discord install.
  - `krisp::host_check` explicitly requires Discord's Developer ID (`53Q6R32WPB`), so Krisp cleanly falls back to **Standard Noise Suppression** under Path B (users who require Krisp can choose Path A).

### 2.3 Linux (x64 / ARM64) — `LD_PRELOAD` (Architecturally Planned)
- Once a Linux Phoenix build ships: a wrapper script / `.desktop` override sets `LD_PRELOAD=/path/to/libvoxcord_loader.so`.
- No code-signing obstacles; the original binary stays untouched for `exediff`.

---

## 3. Build Identification & Auto Re-Patch

Voxcord never identifies a Phoenix build solely by folder name. Each build is keyed by a unique fingerprint:

```json
{
  "channel": "stable",
  "platform": "macos-arm64",
  "version": "2.0.101321",
  "binary_sha256": "<hex-64>",
  "detected_at": "2026-12-15T14:00:00Z"
}
```

### Behavior When a Phoenix Update Is Detected
1. On startup, the loader compares `binary_sha256` against the last known build.
2. If a new build is detected:
   - Layer 0 fetches the latest **Ed25519-signed** `offsets.json` (when online).
   - Matching, verified signatures present → normal startup across all layers.
   - No offsets available yet for the brand-new build → **Degraded Mode**: Layer 1 (network/protocol) and Layer 3 (data plugins) start normally while Layer 2 (native hooks/themes) cleanly disables itself and notifies the user in `voxcord-ui`.

---

## 4. Safe Mode & Crash Recovery

A client mod must never render Discord unusable. Layer 0 enforces three recovery safeguards:

### 4.1 Automatic Boot Counter (`boot.lock`)
1. Immediately upon entering `voxcord-loader`, `channels/<channel>/boot.lock` is incremented (`failed_boots += 1`, timestamp).
2. A background timer resets `failed_boots = 0` once Phoenix has run stably for **15 seconds** (heartbeat).
3. If `failed_boots >= 2` on launch:
   - Voxcord automatically enters **Safe Mode**.
   - All Layer 2 hooks and all user plugins (except `NoTrack`) are disabled.
   - `voxcord-ui` opens automatically displaying the Safe Mode notice, the latest crash log, and quick toggles to disable suspect plugins or hooks.

### 4.2 Manual Overrides
- **Hotkey:** Holding `Shift` during the first 2 seconds of startup forces Safe Mode.
- **Environment variables:** `VOXCORD_SAFE_MODE=1` forces Safe Mode; `VOXCORD_DISABLE=1` completely bypasses Voxcord so the loader immediately returns control to Phoenix.

### 4.3 Panic & Signal Isolation
- All Rust code in Voxcord wraps every FFI boundary in `std::panic::catch_unwind` (unwinding across an FFI boundary is Undefined Behavior and terminates the host process).
- Phoenix crash reporting is intercepted by `NoTrack` so Voxcord stack traces are never uploaded to Discord/Sentry.

---

## 5. Clean Uninstallation

`voxcord-installer uninstall` cleanly removes:
- Windows: proxy DLLs from all `phoenix-*` directories.
- macOS: `Voxcord.app` and APFS clones under `~/Library/Application Support/Voxcord/runtime/` (original Discord stays untouched).
- Optional (`--purge-data`): user plugins, themes, and configuration files.
