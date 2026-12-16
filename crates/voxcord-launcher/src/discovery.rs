//! Cross-platform Discord Phoenix build discovery (macOS & Windows).

use std::fs;
use std::path::{Path, PathBuf};

/// Discovered local Discord Phoenix installation.
#[derive(Debug, Clone)]
pub struct PhoenixInstall {
    pub channel: String,
    pub version: String,
    pub executable: PathBuf,
    pub root_dir: PathBuf,
    pub active_distribution: Option<String>,
}

/// Parses a semver-like `phoenix-2.0.101321` suffix into sortable numeric segments.
pub fn parse_phoenix_version(folder_name: &str) -> Option<Vec<u64>> {
    let ver = folder_name.strip_prefix("phoenix-")?;
    if ver.is_empty() {
        return None;
    }
    let parts: Option<Vec<u64>> = ver.split('.').map(|p| p.parse::<u64>().ok()).collect();
    parts
}

/// macOS: Discord can protect its data folder (`~/Library/Application Support/discord`). Then only
/// apps with Full Disk Access, and the processes they start, may read it; everyone else gets
/// "Operation not permitted". `true` when that protection blocks this process — Voxcord could then
/// neither find Discord nor start it with the user's account.
pub fn discord_data_blocked(channel: &str) -> bool {
    if !cfg!(target_os = "macos") {
        return false;
    }
    let Some(base) = discord_base_dir(channel) else {
        return false;
    };
    base.is_dir()
        && matches!(fs::read_dir(&base), Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied)
}

/// Discord switches itself back to its previous desktop client ("app") after the new one failed to
/// start a few times in a row (`install-state/handoff.toml`: `trigger = "boot_fallback"`), e.g.
/// when it was closed while starting. Then even Voxcord's copy hands over to the old client.
/// Switches Discord back to the new client (`launcher_settings.toml`: `distribution = "phoenix"`)
/// and clears the failed-start counter. Only undoes that automatic fallback, never a deliberate
/// choice. Returns whether anything was changed.
pub fn restore_phoenix_after_fallback(channel: &str) -> std::io::Result<bool> {
    match discord_base_dir(channel) {
        Some(base) => restore_phoenix_after_fallback_in(&base),
        None => Ok(false),
    }
}

/// [`restore_phoenix_after_fallback`] for Discord's data folder `base` (testable offline).
pub fn restore_phoenix_after_fallback_in(base: &Path) -> std::io::Result<bool> {
    let handoff_path = base.join("install-state").join("handoff.toml");
    let Ok(raw) = fs::read_to_string(&handoff_path) else {
        return Ok(false);
    };
    let Ok(handoff) = toml::from_str::<toml::Table>(&raw) else {
        return Ok(false);
    };
    let is_fallback = handoff.get("trigger").and_then(toml::Value::as_str) == Some("boot_fallback")
        && handoff.get("to").and_then(toml::Value::as_str) == Some("app");
    if !is_fallback {
        return Ok(false);
    }
    let settings_path = base.join("launcher_settings.toml");
    let mut settings = fs::read_to_string(&settings_path)
        .ok()
        .and_then(|raw| toml::from_str::<toml::Table>(&raw).ok())
        .unwrap_or_default();
    settings.insert("distribution".into(), toml::Value::String("phoenix".into()));
    let text = toml::to_string(&settings).map_err(std::io::Error::other)?;
    fs::write(&settings_path, text)?;
    fs::remove_file(&handoff_path)?;
    let _ = fs::remove_file(base.join("phoenix").join("boot-state"));
    Ok(true)
}

/// Discovers the newest installed Discord Phoenix executable for the given channel (`stable`, `ptb`, `canary`).
pub fn discover_phoenix(channel: &str) -> Option<PhoenixInstall> {
    let base_dir = discord_base_dir(channel)?;
    discover_phoenix_in_dir(&base_dir, channel)
}

/// Discovers the newest installed Phoenix build inside `base_dir` (testable offline).
pub fn discover_phoenix_in_dir(base_dir: &Path, channel: &str) -> Option<PhoenixInstall> {
    let active_distribution = read_windows_launcher_distribution(base_dir);

    let entries = fs::read_dir(base_dir).ok()?;
    let mut candidates: Vec<(Vec<u64>, String, PathBuf)> = Vec::new();

    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(parsed) = parse_phoenix_version(name) else {
            continue;
        };
        let version = name.strip_prefix("phoenix-").unwrap_or(name).to_string();

        let exe = if cfg!(target_os = "macos") {
            path.join("Discord.app")
                .join("Contents")
                .join("MacOS")
                .join("Discord")
        } else if cfg!(target_os = "windows") {
            path.join("Discord.exe")
        } else {
            path.join("Discord")
        };

        if exe.is_file() {
            candidates.push((parsed, version, exe));
        }
    }

    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    let (_, version, executable) = candidates.pop()?;

    Some(PhoenixInstall {
        channel: channel.to_string(),
        version,
        executable,
        root_dir: base_dir.to_path_buf(),
        active_distribution,
    })
}

fn read_windows_launcher_distribution(base_dir: &Path) -> Option<String> {
    let path = base_dir.join("launcher_settings.toml");
    let raw = fs::read_to_string(path).ok()?;
    let parsed: toml::Value = toml::from_str(&raw).ok()?;
    parsed
        .get("distribution")
        .and_then(toml::Value::as_str)
        .map(ToOwned::to_owned)
}

fn discord_base_dir(channel: &str) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME")?;
        let folder = match channel {
            "ptb" => "discordptb",
            "canary" => "discordcanary",
            _ => "discord",
        };
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join(folder),
        )
    }
    #[cfg(target_os = "windows")]
    {
        let local_app_data = std::env::var_os("LOCALAPPDATA")?;
        let folder = match channel {
            "ptb" => "DiscordPTB",
            "canary" => "DiscordCanary",
            _ => "Discord",
        };
        Some(PathBuf::from(local_app_data).join(folder))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let home = std::env::var_os("HOME")?;
        let folder = match channel {
            "ptb" => "discordptb",
            "canary" => "discordcanary",
            _ => "discord",
        };
        Some(PathBuf::from(home).join(".config").join(folder))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undoes_only_discords_automatic_fallback() {
        let dir = std::env::temp_dir().join(format!("voxcord-fallback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("install-state")).unwrap();
        fs::create_dir_all(dir.join("phoenix")).unwrap();
        fs::write(
            dir.join("launcher_settings.toml"),
            "distribution = \"app\"\n",
        )
        .unwrap();
        fs::write(dir.join("phoenix/boot-state"), "{\"attempts\":3}").unwrap();

        // A deliberate switch (no boot_fallback) is left alone.
        fs::write(
            dir.join("install-state/handoff.toml"),
            "from = \"phoenix\"\nto = \"app\"\ntrigger = \"user\"\n",
        )
        .unwrap();
        assert!(!restore_phoenix_after_fallback_in(&dir).unwrap());

        fs::write(
            dir.join("install-state/handoff.toml"),
            "version = 1\nfrom = \"phoenix\"\nto = \"app\"\ntrigger = \"boot_fallback\"\n",
        )
        .unwrap();
        assert!(restore_phoenix_after_fallback_in(&dir).unwrap());
        let settings = fs::read_to_string(dir.join("launcher_settings.toml")).unwrap();
        assert!(settings.contains("distribution = \"phoenix\""));
        assert!(!dir.join("install-state/handoff.toml").exists());
        assert!(!dir.join("phoenix/boot-state").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn picks_highest_phoenix_version() {
        let dir = std::env::temp_dir().join(format!("voxcord-disc-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("launcher_settings.toml"),
            "distribution = \"phoenix\"\n",
        )
        .unwrap();

        for ver in [
            "phoenix-2.0.101200",
            "phoenix-2.0.101321",
            "phoenix-2.0.99999",
        ] {
            let exe = if cfg!(target_os = "macos") {
                dir.join(ver).join("Discord.app/Contents/MacOS/Discord")
            } else if cfg!(target_os = "windows") {
                dir.join(ver).join("Discord.exe")
            } else {
                dir.join(ver).join("Discord")
            };
            fs::create_dir_all(exe.parent().unwrap()).unwrap();
            fs::write(&exe, b"stub").unwrap();
        }

        let found = discover_phoenix_in_dir(&dir, "stable").expect("found phoenix");
        assert_eq!(found.version, "2.0.101321");
        assert_eq!(found.active_distribution.as_deref(), Some("phoenix"));
        let _ = fs::remove_dir_all(&dir);
    }
}
