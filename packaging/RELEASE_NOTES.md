**Voxcord is an open-source client mod for Discord's new desktop client.** It adds plugins, themes and privacy features, and puts its settings right inside Discord under **Settings → Voxcord**.

> **Beta:** this is the first public release. Expect rough edges, and please report bugs in [Issues](https://github.com/sluhtie/voxcord/issues).

## Download

| Your computer | File |
|---|---|
| **Mac** with Apple Silicon (M1 or newer), macOS 12+ | `Voxcord-<version>-macos-arm64.dmg` |
| **Windows** 10 / 11 (64-bit) | `Voxcord-Setup-<version>-windows-x64.exe` |

You also need the **Discord desktop app** (the new client), installed and signed in.

## Install

### Mac
1. Open the `.dmg` and drag **Voxcord** into **Applications**.
2. Open Voxcord. The first time, macOS says it can't verify the developer, because this beta is not notarized by Apple. Go to **System Settings → Privacy & Security** and click **Open Anyway**.
3. If Voxcord shows **Allow access to Discord**: click **Open Settings** and turn on **Voxcord** under **Full Disk Access** (or click **+** and choose it in Applications), then choose **Quit & Reopen**. Newer macOS versions protect Discord's data, and Voxcord needs this to start Discord with your account. macOS keeps this permission across Voxcord updates.
4. Click **Patch Discord** and confirm with your password or Touch ID. You only do this once.
5. Open Discord with the **Voxcord** icon (keep it in your Dock: right-click → **Options → Keep in Dock**). It starts Discord with Voxcord. macOS now asks for Discord's permissions in Voxcord's name, for example *“Voxcord” would like to receive keystrokes* (push-to-talk) or microphone access. Allow what you'd allow Discord. If macOS asks whether Discord may use its keychain item, click **Always Allow**.

### Windows
1. Run `Voxcord-Setup-….exe`. If Windows SmartScreen shows "Windows protected your PC", click **More info → Run anyway**, because this beta is not code-signed. No admin rights are needed.
2. Open **Voxcord** from the Start menu.
3. Click **Patch Discord** and confirm the certificate prompt with **Yes**. You only do this once.
4. Start Discord as usual — from the Start menu, desktop, Windows startup, or the **Voxcord** icon. Voxcord connects your Discord shortcuts and startup entry (keeping Discord's own icon) so Discord always opens directly with Voxcord, and restores them automatically if you click **Remove** or uninstall.

On **macOS**, open Discord with the **Voxcord** icon so Voxcord is included (Discord opened from its own icon runs without Voxcord, and the Voxcord app offers **Restart with Voxcord**; turn on **Settings → Open Discord when I log in** for autostart). Plugins and themes are in Discord under **Settings → Voxcord**, and also in the Voxcord app. All plugins are off until you turn them on. Voxcord updates itself automatically; you can turn that off in the app.

## What's inside
- **Voxcord section in Discord's settings** with an overview, plugins and themes.
- **5 plugins** (off by default): MessageLogger, SilentTyping, LocalNicknames, CleanLinks, NoReplyMention.
- **5 themes:** Voxcord Obsidian, Catppuccin Mocha, Dracula, Nord, Rosé Pine.
- **NoTrack** blocks Discord's telemetry and crash-report uploads.

## How it works (in short)
Voxcord runs a small helper on your computer. Discord's traffic passes through it so plugins and NoTrack can work, and that is why your system has to trust Voxcord's certificate once. The certificate is created on your computer and never leaves it. Your normal Discord installation is never modified.

## Remove
Open Voxcord and click **Settings → Remove**. This stops Voxcord and removes its background service, restores all original Discord shortcuts and startup entries (Windows), removes the certificate trust, and deletes Voxcord's copy of Discord (macOS), so Discord is back to normal. Then delete the app: on a Mac, move it to the Bin; on Windows, use **Settings → Apps → Voxcord**. Something not working? Click **Settings → Repair** first.

## Known limitations
- Tested with Discord **2.0.101321** (macOS) and **2.0.101652** (Windows). If a future Discord update isn't supported yet, Discord still starts with Voxcord's privacy features and plugins, and the in-Discord settings return with the next Voxcord update (installed automatically).
- Changing the theme restarts Discord.
- Krisp noise suppression may be unavailable while Discord runs through Voxcord.
- The beta builds are not code-signed, so you'll see the first-launch warnings described above.
