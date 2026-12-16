//! Detecting and quitting an already running Discord, so Voxcord can start its own instance
//! (Discord only allows one running instance per user).

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{bail, Result};

/// Builds a command that never opens a console window on Windows (the Voxcord app runs the CLI
/// without a console; every helper it spawns must stay invisible too).
pub fn hidden_command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Whether any Discord process of the current user is running.
pub fn is_running() -> bool {
    #[cfg(windows)]
    {
        hidden_command("tasklist")
            .args(["/FI", "IMAGENAME eq Discord.exe", "/NH", "/FO", "CSV"])
            .stderr(Stdio::null())
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains("\"Discord.exe\""))
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        hidden_command("pgrep")
            .args(["-x", "Discord"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

/// Quits every running Discord and waits (up to ~10 s) until it is gone.
pub fn quit_all() -> Result<()> {
    if !is_running() {
        return Ok(());
    }
    #[cfg(windows)]
    let _ = hidden_command("taskkill")
        .args(["/IM", "Discord.exe", "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    #[cfg(not(windows))]
    let _ = hidden_command("pkill").args(["-x", "Discord"]).status();

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if !is_running() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    #[cfg(not(windows))]
    {
        let _ = hidden_command("pkill")
            .args(["-9", "-x", "Discord"])
            .status();
        std::thread::sleep(Duration::from_millis(500));
        if !is_running() {
            return Ok(());
        }
    }
    bail!("Discord is still running; please quit it and try again")
}
