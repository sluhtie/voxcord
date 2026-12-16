//! Shared helpers for driving the bundled `voxcord` CLI (the "engine") from the app window and
//! from the background service.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// Never flash a console window on Windows when running the CLI or helpers.
pub fn hidden(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Directory of this executable (the CLI and the resources sit next to it).
pub fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_default()
}

/// The bundled `voxcord` CLI.
pub fn cli_path() -> PathBuf {
    exe_dir().join(if cfg!(windows) {
        "voxcord.exe"
    } else {
        "voxcord"
    })
}

pub fn cli() -> Command {
    let mut cmd = Command::new(cli_path());
    hidden(&mut cmd);
    cmd.stdin(Stdio::null());
    cmd
}

/// Agent error while macOS keeps Voxcord out of Discord's data (the app shows a dedicated screen).
pub const DATA_BLOCKED: &str = "macOS blocks Voxcord from Discord's data (Full Disk Access needed)";

/// macOS: Discord protects its data folder; only apps with Full Disk Access (and what they start)
/// may read it. Without that, Voxcord can neither find Discord nor start it with the user's account.
/// Mirrors the CLI's `discord_data_blocked`.
pub fn discord_data_blocked() -> bool {
    #[cfg(target_os = "macos")]
    {
        let Some(home) = std::env::var_os("HOME") else {
            return false;
        };
        let base = PathBuf::from(home).join("Library/Application Support/discord");
        base.is_dir()
            && matches!(fs::read_dir(&base), Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied)
    }
    #[cfg(not(target_os = "macos"))]
    false
}

/// Opens the Voxcord app window (from the background service).
pub fn open_app() {
    #[cfg(target_os = "macos")]
    {
        // <Voxcord.app>/Contents/MacOS/voxcord-app → <Voxcord.app>
        if let Some(bundle) = exe_dir().ancestors().nth(2) {
            let _ = Command::new("/usr/bin/open").arg(bundle).spawn();
        }
    }
    #[cfg(windows)]
    {
        if let Ok(exe) = std::env::current_exe() {
            let _ = Command::new(exe).spawn();
        }
    }
}

/// Identifies this exact build of the app: the executable's size and modification time. A
/// reinstall replaces the file even when the version number stays the same.
pub fn build_id() -> String {
    std::env::current_exe()
        .and_then(fs::metadata)
        .map(|m| {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            format!("{}-{mtime}", m.len())
        })
        .unwrap_or_default()
}

/// Voxcord's data dir: identical to the CLI's `VoxcordPaths` (`ProjectDirs("dev","voxcord","Voxcord")`).
pub fn data_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("dev", "voxcord", "Voxcord")
        .map(|p| p.data_local_dir().to_path_buf())
}

pub fn logs_dir() -> Option<PathBuf> {
    data_dir().map(|d| d.join("logs"))
}

/// Whether a Voxcord session runs: its IPC endpoint (port from `ipc.token`) accepts connections.
pub fn session_running() -> bool {
    let Some(raw) = data_dir().and_then(|d| fs::read_to_string(d.join("ipc.token")).ok()) else {
        return false;
    };
    let Some(port) = serde_json::from_str::<Value>(&raw)
        .ok()
        .and_then(|v| v.get("port").and_then(Value::as_u64))
        .and_then(|p| u16::try_from(p).ok())
    else {
        return false;
    };
    TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(300),
    )
    .is_ok()
}

/// Starts `voxcord run --themed` in the background (Discord with Voxcord). Output goes to
/// `<data_dir>/logs/voxcord.log`, which is overwritten on every start.
pub fn start_engine(quit_running_discord: bool) -> Result<Child, String> {
    let log = logs_dir()
        .ok_or("cannot determine Voxcord's data folder")?
        .join("voxcord.log");
    if let Some(dir) = log.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let out = File::create(&log).map_err(|e| format!("cannot write {}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = cli();
    // Own process group: restarting the background service (Repair, updates) must not take the
    // running Voxcord session and its Discord down with it.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.args(["run", "--themed"]);
    if quit_running_discord {
        cmd.arg("--quit-running-discord");
    }
    cmd.env("NO_COLOR", "1")
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .map_err(|e| format!("could not start Voxcord: {e}"))
}

/// The most useful error line of the last engine run (`voxcord.log`), if it failed.
pub fn last_engine_error() -> Option<String> {
    let text = fs::read_to_string(logs_dir()?.join("voxcord.log")).ok()?;
    let lines: Vec<&str> = text.lines().collect();
    lines
        .iter()
        .rev()
        .find(|l| l.contains("ERROR") || l.starts_with("Error:"))
        .or_else(|| lines.iter().rev().find(|l| !l.trim().is_empty()))
        .map(|l| {
            let l = l.trim();
            l.split_once("Error:")
                .map(|(_, rest)| rest.trim())
                .unwrap_or(l)
                .to_string()
        })
}

/// Appends a timestamped line to `<data_dir>/logs/<name>`.
pub fn log_line(name: &str, msg: &str) {
    let Some(dir) = logs_dir() else { return };
    let _ = fs::create_dir_all(&dir);
    let path = dir.join(name);
    // Keep the log small: start over once it passes 1 MiB.
    if fs::metadata(&path)
        .map(|m| m.len() > 1 << 20)
        .unwrap_or(false)
    {
        let _ = fs::remove_file(&path);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "[{}] {msg}", utc_timestamp(unix_now()));
    }
}

pub fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `YYYY-MM-DD HH:MM:SS UTC` for a Unix timestamp (no date crate needed).
fn utc_timestamp(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rem / 3_600,
        rem % 3_600 / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::utc_timestamp;

    #[test]
    fn formats_utc_timestamps() {
        assert_eq!(utc_timestamp(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc_timestamp(1_797_386_279), "2026-12-16 01:57:59 UTC");
        assert_eq!(utc_timestamp(951_782_400), "2000-02-29 00:00:00 UTC");
    }
}
