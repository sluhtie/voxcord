//! Voxcord self-update: finds a newer release on GitHub, downloads the installer for this OS,
//! verifies it against the release's `SHA256SUMS.txt` and installs it.
//!
//! - macOS: mounts the DMG and replaces the installed `Voxcord.app` bundle in place.
//! - Windows: runs the downloaded Setup silently (it stops and restarts the background service).
//!
//! Downloads use the OS's `curl` (built into macOS and Windows 10/11), so the app needs no TLS
//! stack of its own. Only GitHub's public release API is contacted; no data is sent.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::engine::{self, hidden, log_line};

const RELEASES_API: &str = "https://api.github.com/repos/sluhtie/voxcord/releases?per_page=15";
const CURRENT: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
pub struct Release {
    pub version: String,
    pub page_url: String,
    asset_name: String,
    asset_url: String,
    sums_url: String,
}

impl Release {
    pub fn to_json(&self) -> Value {
        serde_json::json!({ "version": self.version, "url": self.page_url })
    }
}

/// The newest published release that is newer than this build and has an installer for this OS.
pub fn find_update() -> Result<Option<Release>, String> {
    let body = curl_text(RELEASES_API)?;
    let releases: Value =
        serde_json::from_str(&body).map_err(|e| format!("unexpected answer from GitHub: {e}"))?;
    let mut best: Option<(Vec<u64>, Release)> = None;
    for rel in releases.as_array().into_iter().flatten() {
        if rel.get("draft").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let Some(tag) = rel.get("tag_name").and_then(Value::as_str) else {
            continue;
        };
        let version = tag.trim_start_matches('v').to_string();
        let Some(key) = version_key(&version) else {
            continue;
        };
        if key <= version_key(CURRENT).unwrap_or_default() {
            continue;
        }
        let assets = rel.get("assets").and_then(Value::as_array);
        let find = |pred: &dyn Fn(&str) -> bool| {
            assets.into_iter().flatten().find_map(|a| {
                let name = a.get("name")?.as_str()?;
                if !pred(name) {
                    return None;
                }
                let url = a.get("browser_download_url")?.as_str()?;
                Some((name.to_string(), url.to_string()))
            })
        };
        let Some((asset_name, asset_url)) = find(&|n: &str| is_installer_for_this_os(n)) else {
            continue;
        };
        let Some((_, sums_url)) = find(&|n: &str| n == "SHA256SUMS.txt") else {
            continue;
        };
        let release = Release {
            version,
            page_url: rel
                .get("html_url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            asset_name,
            asset_url,
            sums_url,
        };
        if best.as_ref().is_none_or(|(k, _)| &key > k) {
            best = Some((key, release));
        }
    }
    Ok(best.map(|(_, r)| r))
}

/// Downloads, verifies and installs `release`. On success the caller should exit soon: on
/// Windows the installer replaces this program (and restarts the background service); on macOS
/// the new app is already in place and the caller restarts the background service.
pub fn install(release: &Release, reopen_app: bool) -> Result<(), String> {
    let dir = engine::data_dir()
        .ok_or("cannot determine Voxcord's data folder")?
        .join("updates");
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = dir.join(&release.asset_name);

    log_line(
        "agent.log",
        &format!("downloading Voxcord {}", release.version),
    );
    curl_download(&release.asset_url, &file)?;
    verify_sha256(&file, &release.asset_name, &curl_text(&release.sums_url)?)?;
    log_line(
        "agent.log",
        &format!("installing Voxcord {}", release.version),
    );
    install_file(&file, reopen_app)
}

#[cfg(target_os = "macos")]
fn install_file(dmg: &Path, reopen_app: bool) -> Result<(), String> {
    let bundle = installed_bundle()?;
    let mount = dmg.with_extension("mount");
    let _ = fs::create_dir_all(&mount);
    run(Command::new("hdiutil")
        .args([
            "attach",
            "-nobrowse",
            "-readonly",
            "-noautoopen",
            "-mountpoint",
        ])
        .arg(&mount)
        .arg(dmg))?;
    let result = (|| {
        let new_app = mount.join("Voxcord.app");
        if !new_app.join("Contents/MacOS/voxcord-app").is_file() {
            return Err("the downloaded update does not contain Voxcord.app".to_string());
        }
        // Copy next to the installed app first, then swap, so a failure never leaves no app.
        let staged = bundle.with_extension("app.new");
        let old = bundle.with_extension("app.old");
        let _ = fs::remove_dir_all(&staged);
        let _ = fs::remove_dir_all(&old);
        run(Command::new("ditto").arg(&new_app).arg(&staged))?;
        fs::rename(&bundle, &old)
            .map_err(|e| format!("cannot replace {}: {e}", bundle.display()))?;
        if let Err(e) = fs::rename(&staged, &bundle) {
            let _ = fs::rename(&old, &bundle);
            return Err(format!("cannot install the update: {e}"));
        }
        let _ = fs::remove_dir_all(&old);
        Ok(())
    })();
    let _ = Command::new("hdiutil")
        .args(["detach", "-quiet"])
        .arg(&mount)
        .status();
    result?;
    if reopen_app {
        // `--window`: show the app (it would otherwise start Discord right away).
        let _ = Command::new("open")
            .arg("-n")
            .arg(&bundle)
            .args(["--args", "--window"])
            .spawn();
    }
    Ok(())
}

#[cfg(windows)]
fn install_file(setup: &Path, reopen_app: bool) -> Result<(), String> {
    let mut cmd = Command::new(setup);
    cmd.args([
        "/VERYSILENT",
        "/SUPPRESSMSGBOXES",
        "/NORESTART",
        "/CLOSEAPPLICATIONS",
    ]);
    if reopen_app {
        cmd.arg("/OPENAPP=1");
    }
    hidden(&mut cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("could not start the update installer: {e}"))
}

/// The installed `Voxcord.app` this program runs from (updates are refused for dev builds).
#[cfg(target_os = "macos")]
fn installed_bundle() -> Result<std::path::PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    exe.ancestors()
        .nth(3)
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
        .ok_or_else(|| "updates only work for an installed Voxcord.app".to_string())
}

/// Whether this build can update itself (an installed app, not a dev build).
pub fn supported() -> bool {
    #[cfg(target_os = "macos")]
    {
        installed_bundle().is_ok() && crate::patch::location_problem().is_none()
    }
    #[cfg(windows)]
    {
        engine::exe_dir().join("unins000.exe").is_file()
    }
}

fn is_installer_for_this_os(name: &str) -> bool {
    if cfg!(target_os = "macos") {
        name.starts_with("Voxcord-") && name.ends_with("-macos-arm64.dmg")
    } else {
        name.starts_with("Voxcord-Setup-") && name.ends_with("-windows-x64.exe")
    }
}

/// `0.1.2-beta.1` → `[0, 1, 2]` (pre-release suffixes are ignored).
fn version_key(v: &str) -> Option<Vec<u64>> {
    let core = v.split(['-', '+']).next()?;
    core.split('.').map(|p| p.parse().ok()).collect()
}

fn verify_sha256(file: &Path, name: &str, sums: &str) -> Result<(), String> {
    let expected = sums
        .lines()
        .find_map(|l| {
            let mut parts = l.split_whitespace();
            let hash = parts.next()?;
            let fname = parts.next()?.trim_start_matches('*');
            (fname == name).then(|| hash.to_ascii_lowercase())
        })
        .ok_or("the release has no checksum for this installer")?;
    let bytes = fs::read(file).map_err(|e| e.to_string())?;
    let actual: String = ring::digest::digest(&ring::digest::SHA256, &bytes)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual == expected {
        Ok(())
    } else {
        let _ = fs::remove_file(file);
        Err("the downloaded update is damaged (checksum mismatch); nothing was installed".into())
    }
}

fn curl() -> Command {
    let mut cmd = Command::new(if cfg!(windows) { "curl.exe" } else { "curl" });
    hidden(&mut cmd);
    cmd.args(["-fsSL", "--max-time", "300", "-A"])
        .arg(format!("Voxcord/{CURRENT}"))
        .stdin(Stdio::null());
    cmd
}

fn curl_text(url: &str) -> Result<String, String> {
    let out = curl()
        .arg(url)
        .output()
        .map_err(|e| format!("could not check for updates: {e}"))?;
    if !out.status.success() {
        return Err("could not reach GitHub to check for updates".into());
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

fn curl_download(url: &str, dest: &Path) -> Result<(), String> {
    let status = curl()
        .arg("-o")
        .arg(dest)
        .arg(url)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("could not download the update: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("the update download failed".into())
    }
}

#[cfg(target_os = "macos")]
fn run(cmd: &mut Command) -> Result<(), String> {
    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert_eq!(version_key("0.1.0"), Some(vec![0, 1, 0]));
        assert_eq!(version_key("0.2.0-beta.1"), Some(vec![0, 2, 0]));
        assert!(version_key("0.1.10").unwrap() > version_key("0.1.9").unwrap());
        assert_eq!(version_key("x.y"), None);
    }

    #[test]
    fn picks_checksum_line() {
        let dir = std::env::temp_dir().join(format!("vx-upd-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.bin");
        fs::write(&f, b"abc").unwrap();
        let sums = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad  a.bin\n";
        assert!(verify_sha256(&f, "a.bin", sums).is_ok());
        assert!(verify_sha256(&f, "b.bin", sums).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
