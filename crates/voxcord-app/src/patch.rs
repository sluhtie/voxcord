//! "Patch Discord": registers Voxcord's invisible background service to start with the user's
//! session; it starts Discord with Voxcord when the Voxcord icon is clicked and installs updates.
//! Discord's own files are never touched.
//!
//! - macOS: a per-user LaunchAgent `~/Library/LaunchAgents/dev.voxcord.agent.plist`.
//! - Windows: the per-user Run entry `HKCU\…\CurrentVersion\Run\Voxcord`.
//!
//! Both start `voxcord-app --background` (see `agent.rs`).
//!
//! Optional "start Discord at login": a second entry (`dev.voxcord.start-discord` /
//! `Run\VoxcordStartDiscord`) runs `voxcord-app --start-discord` once per login.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpStream};
#[cfg(target_os = "macos")]
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

#[cfg(windows)]
use crate::engine::hidden;

/// Loopback port of the background service's control channel; binding it also keeps the
/// service single-instance.
pub const AGENT_PORT: u16 = 18446;

#[cfg(target_os = "macos")]
const AGENT_LABEL: &str = "dev.voxcord.agent";
#[cfg(target_os = "macos")]
const LOGIN_LABEL: &str = "dev.voxcord.start-discord";
#[cfg(windows)]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const RUN_VALUE: &str = "Voxcord";
#[cfg(windows)]
const LOGIN_RUN_VALUE: &str = "VoxcordStartDiscord";

/// Sends one command line to the running background service and returns its reply.
pub fn agent_request(cmd: &str) -> Option<String> {
    let mut stream = TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], AGENT_PORT)),
        Duration::from_millis(300),
    )
    .ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    stream.write_all(format!("{cmd}\n").as_bytes()).ok()?;
    let mut reply = String::new();
    BufReader::new(stream).read_line(&mut reply).ok()?;
    Some(reply.trim().to_string())
}

pub fn agent_running() -> bool {
    agent_identity().is_some()
}

/// `<version> <build>` of the running background service (`None` when it is not running).
fn agent_identity() -> Option<String> {
    agent_request("ping")?
        .strip_prefix("pong")
        .map(|v| v.trim().to_string())
}

/// `<version> <build>` of this app, as the service built from it reports itself.
pub fn own_identity() -> String {
    format!(
        "{} {}",
        env!("CARGO_PKG_VERSION"),
        crate::engine::build_id()
    )
}

/// Keeps the background service healthy once Discord is patched: starts it when it is not
/// running and restarts it when it is a different build than this app (after an update or a
/// reinstall). Its Voxcord session and Discord keep running (see `agent.rs`).
pub fn ensure_agent() {
    if !autostart_installed() {
        return;
    }
    match agent_identity() {
        Some(id) if id == own_identity() => {}
        _ => {
            let _ = install();
        }
    }
}

/// Why patching from the current location would break (macOS: the app must not run from the
/// mounted DMG or a quarantine "translocation" copy, because the service points to this path).
pub fn location_problem() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let exe = std::env::current_exe().ok()?;
        let path = exe.to_string_lossy();
        if path.starts_with("/Volumes/") || path.contains("/AppTranslocation/") {
            return Some(
                "Move Voxcord to your Applications folder first, then open it from there.".into(),
            );
        }
    }
    None
}

/// Whether the background service is registered to start with the user's session.
pub fn autostart_installed() -> bool {
    #[cfg(target_os = "macos")]
    {
        plist_path().map(|p| p.is_file()).unwrap_or(false)
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("reg");
        hidden(&mut cmd)
            .args(["query", RUN_KEY, "/v", RUN_VALUE])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

/// Registers the background service (autostart) and starts it now.
pub fn install() -> Result<(), String> {
    if let Some(problem) = location_problem() {
        return Err(problem);
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    stop_agent();

    #[cfg(target_os = "macos")]
    {
        let plist = plist_path().ok_or("cannot determine the LaunchAgents folder")?;
        if let Some(dir) = plist.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&plist, launch_agent_plist(&exe)).map_err(|e| e.to_string())?;
        let domain = gui_domain()?;
        // Replace a previously loaded copy, then load (RunAtLoad starts it right away).
        let _ = Command::new("launchctl")
            .args(["bootout", &format!("{domain}/{AGENT_LABEL}")])
            .stderr(Stdio::null())
            .status();
        let status = Command::new("launchctl")
            .args(["bootstrap", &domain])
            .arg(&plist)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!(
                "launchctl could not start the Voxcord service ({status})"
            ));
        }
    }
    #[cfg(windows)]
    {
        let value = format!("\"{}\" --background", exe.display());
        let mut cmd = Command::new("reg");
        let status = hidden(&mut cmd)
            .args([
                "add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &value, "/f",
            ])
            .stdout(Stdio::null())
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("could not register the Voxcord service ({status})"));
        }
        if let Err(err) = crate::win_integration::apply_launch_hooks(&exe) {
            crate::engine::log_line("agent.log", &format!("launch hooks failed: {err}"));
        }
        spawn_agent(&exe)?;
    }

    // Wait briefly until the service answers.
    for _ in 0..20 {
        if agent_identity().as_deref() == Some(own_identity().as_str()) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    Err("the Voxcord background service did not start".into())
}

/// Stops the background service and removes its autostart registration (and the optional
/// "start Discord at login" entry).
pub fn remove() -> Result<(), String> {
    let _ = set_start_at_login(false);
    #[cfg(target_os = "macos")]
    {
        if let Ok(domain) = gui_domain() {
            let _ = Command::new("launchctl")
                .args(["bootout", &format!("{domain}/{AGENT_LABEL}")])
                .stderr(Stdio::null())
                .status();
        }
        if let Some(plist) = plist_path() {
            if plist.exists() {
                std::fs::remove_file(&plist).map_err(|e| e.to_string())?;
            }
        }
    }
    #[cfg(windows)]
    {
        if let Err(err) = crate::win_integration::restore_launch_hooks() {
            crate::engine::log_line("agent.log", &format!("restore launch hooks failed: {err}"));
        }
        let mut cmd = Command::new("reg");
        let _ = hidden(&mut cmd)
            .args(["delete", RUN_KEY, "/v", RUN_VALUE, "/f"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    stop_agent();
    Ok(())
}

/// Whether Discord is started with Voxcord when the user logs in.
pub fn start_at_login() -> bool {
    #[cfg(target_os = "macos")]
    {
        launch_agents_dir()
            .map(|d| d.join(format!("{LOGIN_LABEL}.plist")).is_file())
            .unwrap_or(false)
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("reg");
        hidden(&mut cmd)
            .args(["query", RUN_KEY, "/v", LOGIN_RUN_VALUE])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

/// Turns "start Discord with Voxcord at login" on or off. Takes effect at the next login (the
/// entry is only registered, not run now).
pub fn set_start_at_login(on: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let plist = launch_agents_dir()
            .ok_or("cannot determine the LaunchAgents folder")?
            .join(format!("{LOGIN_LABEL}.plist"));
        if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            if let Some(dir) = plist.parent() {
                std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            std::fs::write(&plist, login_plist(&exe)).map_err(|e| e.to_string())?;
        } else {
            if let Ok(domain) = gui_domain() {
                let _ = Command::new("launchctl")
                    .args(["bootout", &format!("{domain}/{LOGIN_LABEL}")])
                    .stderr(Stdio::null())
                    .status();
            }
            if plist.exists() {
                std::fs::remove_file(&plist).map_err(|e| e.to_string())?;
            }
        }
    }
    #[cfg(windows)]
    {
        let mut cmd = Command::new("reg");
        hidden(&mut cmd).stdout(Stdio::null()).stderr(Stdio::null());
        if on {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let value = format!("\"{}\" --start-discord", exe.display());
            cmd.args([
                "add",
                RUN_KEY,
                "/v",
                LOGIN_RUN_VALUE,
                "/t",
                "REG_SZ",
                "/d",
                &value,
                "/f",
            ]);
        } else {
            cmd.args(["delete", RUN_KEY, "/v", LOGIN_RUN_VALUE, "/f"]);
        }
        let status = cmd.status().map_err(|e| e.to_string())?;
        if on && !status.success() {
            return Err(format!("could not register the login entry ({status})"));
        }
    }
    Ok(())
}

/// Restarts the background service from this (possibly updated) executable, if patched.
pub fn restart_if_installed() -> Result<(), String> {
    if autostart_installed() {
        install()
    } else {
        Ok(())
    }
}

/// Stops the background service (it is restarted by `install` / at the next login).
pub fn stop_agent() {
    if agent_request("quit").is_some() {
        for _ in 0..20 {
            if !agent_running() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(windows)]
fn spawn_agent(exe: &std::path::Path) -> Result<(), String> {
    let mut cmd = Command::new(exe);
    hidden(&mut cmd)
        .arg("--background")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not start the Voxcord service: {e}"))
}

#[cfg(target_os = "macos")]
fn launch_agents_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/LaunchAgents"))
}

#[cfg(target_os = "macos")]
fn plist_path() -> Option<PathBuf> {
    launch_agents_dir().map(|d| d.join(format!("{AGENT_LABEL}.plist")))
}

#[cfg(target_os = "macos")]
fn gui_domain() -> Result<String, String> {
    let out = Command::new("id")
        .arg("-u")
        .output()
        .map_err(|e| e.to_string())?;
    let uid = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if uid.is_empty() {
        return Err("cannot determine the user id".into());
    }
    Ok(format!("gui/{uid}"))
}

#[cfg(target_os = "macos")]
fn launch_agent_plist(exe: &std::path::Path) -> String {
    let exe = exe
        .display()
        .to_string()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{AGENT_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>--background</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key>
  <dict><key>SuccessfulExit</key><false/></dict>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#
    )
}

/// Runs `voxcord-app --start-discord` once when the user logs in.
#[cfg(target_os = "macos")]
fn login_plist(exe: &std::path::Path) -> String {
    let exe = exe
        .display()
        .to_string()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LOGIN_LABEL}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{exe}</string>
    <string>--start-discord</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#
    )
}
