# Layer 0: Launcher, Updater Coexistence, Safe Mode & Uninstall

**Crates:** `voxcord-launcher` (`voxcord` CLI), `voxcord-core` (config, Safe Mode, IPC), `voxcord-app` (desktop app + background service), `voxcord-win-native` (Windows integration DLL), `native/macos` (macOS settings dylib)  
**Target Platforms:** macOS (ARM64) & Windows (x64); Linux runs the CLI without the native integration.

> **Status:** This document describes what is implemented today. The original Phase 0 design (a `version.dll` proxy, separate `voxcord-installer` / `voxcord-loader` crates, SHA-256 build fingerprints with automatic re-patching, a Shift hotkey) was not built; see [§6](#6-superseded-original-design).

---

## 1. Responsibilities of Layer 0

1. **Build Discovery:** Locate the installed Discord Phoenix build for a channel (`stable`, `ptb`, `canary`) and its executable.
2. **Trust Setup:** Create a per-machine local CA and have the OS trust it for the current user (`voxcord ca install`).
3. **Launch:** Start Discord through Voxcord without modifying Discord's own files — and without breaking Discord's update pipeline.
4. **Normal Discord Starts:** After **Patch Discord**, a background service routes Discord starts from the Dock, Start menu, autostart, or after updates through Voxcord.
5. **Safe Mode & Crash Recovery:** Never lock a user out of Discord, even if a plugin crashes on startup.
6. **Clean Removal:** `voxcord uninstall` (app: **Remove**) undoes every system change.

---

## 2. Platform Strategies

### 2.1 All Platforms — Zero-Patch Proxy Launch (`voxcord run`)
- Voxcord starts its local TLS proxy and launches the **unmodified, officially signed** Discord with `--proxy-server=http://127.0.0.1:<port>` (confirmed on macOS and Windows in [Exp 0.1](../recon/exp-0.1-results.md)).
- Provides Layers 1 + 3 (NoTrack, state mirror, plugins). Preserves Discord's signature, OS credential stores, DAVE E2EE, Krisp, and the `exediff` updater.
- Requires the per-user CA trust (`voxcord ca install`; macOS Login Keychain / Windows `CurrentUser\Root`).

### 2.2 Windows (x64) — Settings Integration (`voxcord run --themed`)
- `voxcord_win_native.dll` ships with Voxcord (installer: next to `voxcord.exe`; from source: `cargo build -p voxcord-win-native`). Discord is started via `CREATE_SUSPENDED` + `LoadLibraryW` loading the DLL from Voxcord's own directory; the Mana theme catalog is patched in RAM before `main()` runs.
- Nothing is written into Discord's installation directory and `Discord.exe` stays bit-for-bit intact on disk, so code signing and `exediff` delta updates keep working.
- The sidebar and catalog locations are found by scanning `Discord.exe` and cached in `<data_dir>/win_offsets.json`, keyed by path, size, and modification time (rescanned automatically after a Discord update).

### 2.3 macOS (ARM64) — Isolated APFS Copy (`voxcord run --themed`)

On macOS, the signed `Discord.app` uses **Hardened Runtime** (Team `53Q6R32WPB`), omits `allow-dyld-environment-variables` and `disable-library-validation`, and uses restricted `keychain-access-groups`. Voxcord therefore never touches it and instead runs a private copy (validated in [Exp 0.2](../recon/exp-0.2-results.md)):

1. An instant copy-on-write APFS clone (`cp -c -R`) of the installed `Discord.app` is created at `<data_dir>/themed-phoenix/Discord.app`. The original at `~/Library/Application Support/discord/phoenix-<ver>/Discord.app` is never modified. Running from the clone also makes Phoenix set `install=standalone` and turn its self-updater off.
2. `Contents/embedded.provisionprofile` is removed from the clone, the active theme is patched into the clone's embedded Mana catalog, `libvoxcord_settings.dylib` (built from `native/macos/voxcord_settings.m` at compile time and embedded in the `voxcord` binary) is written to `Contents/MacOS/`, and an `LC_LOAD_DYLIB` command for `@loader_path/libvoxcord_settings.dylib` is inserted into the Mach-O header padding (no section shifting).
3. The clone is re-signed with a stable identity when available (`VOXCORD_SIGN_IDENTITY`, else the first Apple Development certificate, else ad-hoc), so the keychain's "Always Allow" for Discord's saved sign-in survives rebuilds.
4. The clone is rebuilt automatically on the next `run --themed` whenever the installed Discord version, the Voxcord build, or the active theme changed (stamp: `<data_dir>/themed-phoenix/clone.json`). Discord updates therefore never leave a stale clone.

**Lifecycle guards in the dylib (from Exp 0.2):** it skips the pre-reexec boot pass (Phoenix re-executes itself once with `DISCORD_DESKTOP_MALLOC_REEXEC=1`) and never runs in helper/crash-handler subprocesses.

**Trade-offs (verified in Exp 0.2):** Discord's sign-in moves to the classic Login Keychain for the clone (macOS may ask for the login password once), and `krisp::host_check` requires Discord's Developer ID, so Krisp falls back to **Standard Noise Suppression** in the clone. Plain `voxcord run` (§2.1) keeps Krisp.

**Discord's protected data folder (macOS 27):** Discord protects `~/Library/Application Support/discord` as app data. Only Discord itself (its Developer ID) and apps with **Full Disk Access** may list or read it, and processes inherit that from their *responsible* app. A re-signed clone with the same bundle ID is denied (tested from a launchd job, with and without responsibility disclaimed), and macOS shows no prompt for it. So Voxcord.app needs Full Disk Access; the clone it starts inherits it. Without it, discovery fails with `EPERM` (`discord_data_blocked` in `doctor --json`), `voxcord run` stops before touching a running Discord, the background service leaves Discord alone, and the app shows an **Allow access to Discord** screen that links to the Full Disk Access settings. A side effect of the inherited responsibility: macOS attributes all of Discord's privacy requests (microphone, camera, screen recording, input monitoring) to Voxcord, so `Voxcord.app` carries Discord's usage descriptions and the `audio-input`/`camera` entitlements (see `packaging/macos/build-dmg.sh`). Releases are signed with Voxcord's own self-signed certificate (repository secrets `MACOS_SIGN_P12_BASE64` / `MACOS_SIGN_P12_PASSWORD`). Its designated requirement (`identifier "dev.voxcord.app" and certificate root = …`) stays the same for every build, so macOS keeps Full Disk Access and the other permissions across updates; with ad-hoc signing every build would count as a new app.

### 2.4 Starting Discord — Seamless Windows Shortcuts, Voxcord Icon & Background Service
- **Patch Discord** in the desktop app registers `voxcord-app --background` to start at login (macOS LaunchAgent `dev.voxcord.agent`; Windows `HKCU` Run entry "Voxcord"). The service starts `voxcord run --themed` on request (control port `start` / `restart`), keeps it running independently of the app window, and installs Voxcord updates.
- **Windows seamless normal starts (`win_integration.rs`):** **Patch Discord** also backs up (`<data_dir>/win_launch_backup.json`) and redirects per-user Discord `.lnk` shortcuts (Start menu, desktop, taskbar → `voxcord-app.exe --launch-discord`, preserving Discord's icon) and Discord's per-user startup entry (`HKCU\...\Run\Discord` → `voxcord-app.exe --start-discord`). Clicking Discord's own icon or booting Windows starts Discord directly through Voxcord (proxy + DLL + themes) from millisecond zero — never killing a running Discord or triggering `boot_fallback`. Clicking a redirected shortcut while Discord is already running focuses the existing Discord window. The background service periodically heals shortcuts and `Run\Discord` if a Discord update resets them, without ever restarting Discord.
- **Voxcord icon launcher (macOS & Windows):** `voxcord-app` without arguments starts Discord with Voxcord and shows no window when everything is ready; otherwise (setup needed, Discord already running) it opens the window. `--window` forces the window (after installs/updates). The optional login entry (`dev.voxcord.start-discord` / Run value `VoxcordStartDiscord`) runs `voxcord-app --start-discord` once per login.
- Voxcord never quits a Discord on its own. An earlier design restarted every normally started Discord through Voxcord; quitting Discord while it starts counts as a failed start in Discord's `phoenix/boot-state`, and after three Discord switches itself back to its previous desktop client (`launcher_settings.toml` `distribution = "app"`, `install-state/handoff.toml` `trigger = "boot_fallback"`), which then also takes over Voxcord's copy. `voxcord run` refuses to start a second Discord next to a running one (unless `--quit-running-discord`, which quits it cleanly) and undoes only that automatic fallback before it starts Discord (`restore_phoenix_after_fallback`).
- On macOS the app must live in its final location (e.g. `/Applications`) before patching, because the LaunchAgent points to it.
- **Repair** re-applies trust, the background service, Windows Discord shortcuts/startup, and (macOS) the clone; **Remove** undoes everything (§5).

### 2.5 Linux (x64 / ARM64) — Outlook
- `voxcord run` (proxy mode) works once a Linux Phoenix build ships; the settings integration and themes are not available on Linux (`--themed` is rejected).
- A future native path could use `LD_PRELOAD`; no code-signing obstacles, and the original binary stays untouched for `exediff`.

---

## 3. Build Identification

- **Windows:** offsets cached per executable path + size + modification time (`win_offsets.json`).
- **macOS:** the clone stamp (`clone.json`) records the Discord version, the Voxcord build fingerprint, and the active theme.
- **Unknown builds:** if a scan or prologue check fails, only that native feature is skipped (logged); Layers 1 and 3 keep working and Discord still starts.
- **Planned (Phase 4):** a SHA-256-keyed, Ed25519-signed `offsets.json` feed (see [Layer 2](layer-2-hooks-themes.md#4-signed-offset-database-offsetsjson--planned)).

---

## 4. Safe Mode & Crash Recovery

### 4.1 Automatic Boot Counter (`boot.lock`)
1. Every `voxcord run` increments `<data_dir>/boot.lock` before starting.
2. The counter is reset as soon as the proxy and IPC are up (the session is healthy).
3. After **3** consecutive starts that never got that far, Voxcord enters **Safe Mode**: user plugins are not loaded; `NoTrack` stays active.

### 4.2 Manual Override
- `VOXCORD_SAFE_MODE=1` (or `true`) forces Safe Mode.

### 4.3 Panic & Signal Isolation
- Native hooks verify exact prologue bytes before patching and no-op on mismatch.
- Phoenix crash reporting is intercepted by `NoTrack`, so Voxcord stack traces are never uploaded to Discord/Sentry.
- `voxcord stop`, Ctrl+C, SIGTERM, and (Windows) console close stop Voxcord cleanly: Discord is quit, ports are freed, and `ipc.token` is removed.

---

## 5. Clean Uninstallation

**Remove** in the desktop app (the Windows uninstaller runs the same removal):
- stops a running session and unregisters the background service registered by **Patch Discord**,
- restores all original Windows Discord shortcuts and `HKCU\...\Run\Discord` from `<data_dir>/win_launch_backup.json` (Windows),
- removes the OS trust for the local CA,
- removes Voxcord's copy of Discord (`<data_dir>/themed-phoenix/`, macOS),
- optionally also deletes all Voxcord config and data.

From the command line, `voxcord uninstall [--purge]` performs the stop, trust, clone, and (with `--purge`) data steps.

Discord's program binaries were never modified on disk, and all Windows shortcut/startup redirects are restored 1:1 on Remove or Uninstall.

---

## 6. Superseded Original Design

Kept for context; none of this is implemented:
- **Windows `version.dll` / `dbghelp.dll` proxy DLL** placed next to `Discord.exe` — replaced by the proxy launch (Exp 0.3) and later by the Voxcord-owned DLL in §2.2.
- **`voxcord-installer` / `voxcord-loader` crates**, a `Voxcord.app` launcher that watches `phoenix-*` folders, and a "Voxcord Local Signer" certificate — replaced by the `voxcord` CLI, the desktop app, and the clone stamp in §2.3.
- **SHA-256 build fingerprints with automatic re-patch and a Degraded-Mode notice in `voxcord-ui`** — partially replaced by §3.
- **Shift hotkey, `VOXCORD_DISABLE=1`, a 15-second heartbeat, and a 2-failure threshold** for Safe Mode — replaced by §4.
- **`voxcord-installer uninstall`** — replaced by `voxcord uninstall` (§5).
