# Experiment 0.2 Results: macOS APFS Clone, `LC_LOAD_DYLIB` & Re-Signing

> **Date:** December 15, 2026  
> **Target Build:** Discord Phoenix `2.0.101321` (`0.1.0-dev.20261209223016.g5738c3c`, `client_build_number=687742`, macOS ARM64)  
> **Method:** Non-invasive isolated test on an APFS copy-on-write clone (`cp -c -R`) in a temporary directory — original `~/Library/Application Support/discord/phoenix-2.0.101321/Discord.app` untouched; no Keychain items modified.

---

## Executive Summary & Go/No-Go Decision

| Aspect | Empirical Result (`2.0.101321`, Ad-Hoc Signed Clone) | Verdict |
|---|---|---|
| **APFS CoW Clone (`cp -c -R`)** | Completes in < 0.5 s for the ~797 MB bundle with near-zero extra disk usage | **GO** |
| **Mach-O `LC_LOAD_DYLIB` Injection** | **27,864 bytes** of zero padding between end of load commands (`0x1528`) and `__TEXT,__text` (`0x8200`) — 80-byte `LC_LOAD_DYLIB` inserts cleanly with zero section shifting | **GO** |
| **Bundle Re-Signing** | Removing `Contents/embedded.provisionprofile` and signing only `libvoxcord_probe.dylib` + outer `Discord.app` passes `codesign --verify --verbose=2` without needing `--deep` (all nested CEF/Media/Crash helpers stay valid) | **GO** |
| **In-Process Execution (`#[ctor]`)** | Probe constructor executed cleanly inside Phoenix; full GPUI/Metal (`Apple M1 Pro`) UI booted to interactive state (`fully loaded at 4825 ms`) | **GO** |
| **Keychain Fallback** | **Does NOT crash.** Gracefully falls back from Data Protection Keychain to classic **Login Keychain** (`service=com.discord.libdiscord.storage.integrated`), fully isolated from official Discord (`com.discord.libdiscord.storage.discord`) | **GO (persistent local cert recommended for Test 2b)** |
| **Self-Updater (`exediff`)** | Automatically detects `install=standalone` outside Discord's directory and disables self-updates cleanly (`updater on=false`) | **GO** |
| **Krisp Noise Suppression** | **Explicitly checks Discord's Developer ID (`53Q6R32WPB`)** — disables Krisp and gracefully falls back to **Standard Noise Suppression** (no crash) | **Known Trade-Off (Path B)** |

### Key Architectural Takeaway
**Full Layer 0–3 Native Modding on macOS (Path B) is a GO!**

Both macOS paths are now empirically validated and complement each other cleanly:
- **Path A (`--proxy-server`, Layers 1 + 3):** Zero binary edits; preserves Discord's signature, Data Protection Keychain, DAVE E2EE, and **Krisp**.
- **Path B (APFS Clone + `LC_LOAD_DYLIB` + Local Cert, Layers 0–3):** Full native code execution for Mana themes and UI hooks, zero `exediff` conflict, isolated Login Keychain fallback, with the documented trade-off that Krisp falls back to Standard Noise Suppression.

---

## Detailed Technical Findings

### 1. Mach-O Header & Entitlements Layout
- **Original Mach-O Header (`Contents/MacOS/Discord`):**
  - `magic = 0xfeedfacf` (ARM64 64-bit), `ncmds = 45`, `sizeofcmds = 5384` (load commands end at offset `5416`).
  - First section `__TEXT,__text` begins at offset `33280` (`0x8200`), leaving **27,864 bytes** of zero padding.
  - Injecting `@executable_path/../Frameworks/libvoxcord_probe.dylib` adds a single 80-byte `LC_LOAD_DYLIB` command (`ncmds = 46`, `sizeofcmds = 5464`).
- **Original Entitlements:**
  - Restricted Team `53Q6R32WPB` entitlements (`com.apple.application-identifier`, `com.apple.developer.team-identifier`, `com.apple.developer.associated-domains`, `keychain-access-groups` for `Discord`, `dave-persistent-keys`, and `agekeys`) + `Contents/embedded.provisionprofile`.
  - Removing `Contents/embedded.provisionprofile` in the clone and re-signing without restricted entitlements avoids AMFI `Code Signature Invalid` kills and passes `codesign --verify --verbose=2` cleanly without re-signing nested CEF/Media/Helper bundles.

### 2. Critical `voxcord-loader` Lifecycle Gotchas (Discovered in Test 2a!)
Two essential process-lifecycle behaviors were observed in the probe constructor log — both **must** be handled in `voxcord-loader` to avoid duplicate initialization or injecting into helper subprocesses:

1. **Self-`execve` on Startup (`DISCORD_DESKTOP_MALLOC_REEXEC`):**
   - On launch without `MallocNanoZone=0`, Phoenix sets `MallocNanoZone=0` and `DISCORD_DESKTOP_MALLOC_REEXEC=1` and immediately `execve()`s itself (same PID!).
   - Consequently, a dylib constructor fires **twice** on the main PID:
     - Pass 1: `DISCORD_DESKTOP_MALLOC_REEXEC=<unset>`, `MallocNanoZone=<unset>` (short-lived pre-reexec bootstrap)
     - Pass 2: `DISCORD_DESKTOP_MALLOC_REEXEC=1`, `MallocNanoZone=0` (actual persistent Phoenix process)
   - **Design Rule for `voxcord-loader`:** Skip initialization on Pass 1 when `DISCORD_DESKTOP_MALLOC_REEXEC` is unset (and/or have `Voxcord.app` pre-set `MallocNanoZone=0` + `DISCORD_DESKTOP_MALLOC_REEXEC=1` when spawning).
2. **Crash Handler Subprocess Re-Exec:**
   - When the crash reporter starts, Phoenix logs `crash reporter: no helper executable, starting the app's` and spawns `Contents/MacOS/Discord` itself as a child process (`ppid == main_pid`).
   - **Design Rule for `voxcord-loader`:** Inspect `argc`/`argv` inside the entry point and exit early (no hooks, no threads, no IPC server) whenever Phoenix is launched in crash-handler or helper mode.

### 3. Keychain & Secrets Fallback
Logs from `libdiscord_disk` confirmed clean, crash-free fallback behavior:
```text
INFO libdiscord_disk::apple_keychain: secrets: macOS keychain data_protection=false entitled=false probe=Some(false)
INFO libdiscord_disk::secret_policy: secrets: macOS keychain data_protection=false keychain=login only service=com.discord.libdiscord.storage.integrated
INFO libdiscord_disk::secret_layers: secrets: keychain item read outcome=not_found
```
- **Benefit:** Because the clone uses `service=com.discord.libdiscord.storage.integrated` in the classic Login Keychain instead of `com.discord.libdiscord.storage.discord` in the Data Protection Keychain, it cannot corrupt or conflict with an official Discord installation.
- **Persistent Signing Recommendation (Test 2b):** Ad-hoc signing (`codesign -s -`) binds macOS Login Keychain ACLs to the binary's CDHash, which changes on every Discord update. Signing with a persistent local certificate (`Voxcord Local Signer` or a local `Apple Development` identity) keeps a stable Designated Requirement across re-clones so stored logins survive updates without repeated Keychain prompts.

### 4. Krisp Code-Signature Verification
Runtime logs revealed an explicit Developer ID check inside Krisp's host verification:
```text
WARN krisp::host_check: krisp: host not verified as signed by Discord, Krisp is not enabled reason="the app isn't signed with \"Developer ID Application: Discord, Inc. (53Q6R32WPB)\""
WARN krisp_unavailable: Noise Suppression offers Standard instead engine=media_engine reason=library_unavailable line="krisp: unavailable reason=unsigned host"
```
- Voice initialization succeeds normally, and Discord automatically falls back to **Standard Noise Suppression**.
- This confirms why offering **Path A (Proxy-Only)** alongside **Path B (APFS Clone)** on macOS is valuable for users who prioritize Krisp over Layer 2 native themes.

### 5. Updater Coexistence (`exediff`)
Because the clone runs outside `~/Library/Application Support/discord/`, Phoenix automatically disables its own updater:
```text
INFO discord_desktop_platform::updater::native: updater: selected none install=standalone why="This is the integrated build, which updates only inside an Electron install. Updates are off."
INFO discord_desktop_platform::updater::native: updater on=false phoenix=true
```
This guarantees zero conflicts with Discord's `exediff` updater on the original bundle.

---

## Remaining Optional Interactive Verification (Test 2b)
- [ ] Interactive sign-in test on a clone signed with a persistent local certificate to verify login persistence across re-clones, macOS TCC microphone/screen-recording prompts, and live Voice/DAVE E2EE channel join.
