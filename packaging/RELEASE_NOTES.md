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
3. Click **Set up Voxcord** and confirm with your password or Touch ID. You only do this once.
4. Click **Start Discord with Voxcord**. If Discord asks for access to its keychain item, click **Always Allow**.

### Windows
1. Run `Voxcord-Setup-….exe`. If Windows SmartScreen shows "Windows protected your PC", click **More info → Run anyway**, because this beta is not code-signed. No admin rights are needed.
2. Open **Voxcord** from the Start menu.
3. Click **Set up Voxcord** and confirm the certificate prompt with **Yes**. You only do this once.
4. Click **Start Discord with Voxcord**.

From now on, start Discord through **Voxcord**. Plugins and themes are in Discord under **Settings → Voxcord**. All plugins are off until you turn them on.

## What's inside
- **Voxcord section in Discord's settings** with an overview, plugins and themes.
- **5 plugins** (off by default): MessageLogger, SilentTyping, LocalNicknames, CleanLinks, NoReplyMention.
- **5 themes:** Voxcord Obsidian, Catppuccin Mocha, Dracula, Nord, Rosé Pine.
- **NoTrack** blocks Discord's telemetry and crash-report uploads.

## How it works (in short)
Voxcord runs a small helper on your computer. Discord's traffic passes through it so plugins and NoTrack can work, and that is why your system has to trust Voxcord's certificate once. The certificate is created on your computer and never leaves it. Your normal Discord installation is never modified.

## Uninstall
Open Voxcord and click **Uninstall**. This removes the certificate trust and Voxcord's copy of Discord. Then delete the app: on a Mac, move it to the Bin; on Windows, use **Settings → Apps → Voxcord**.

## Known limitations
- Tested with Discord build **2.0.101321**. After a Discord update, the in-Discord settings may be missing until Voxcord is updated, but Discord itself keeps working.
- Changing the theme restarts Discord.
- Krisp noise suppression may be unavailable while Discord runs through Voxcord.
- The beta builds are not code-signed, so you'll see the first-launch warnings described above.
