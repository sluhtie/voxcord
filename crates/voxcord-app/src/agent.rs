//! Voxcord's invisible background service (`voxcord-app --background`), started with the user's
//! session once Discord is patched (see `patch.rs`).
//!
//! It makes every normal Discord start a Voxcord start: when Discord runs without Voxcord (started
//! from the Dock / Start menu, by its own autostart or after a Discord update), the service quits
//! it and starts it again through `voxcord run --themed`. It never touches Discord's files.
//!
//! Only Discord's real main process counts as "plain": never Voxcord's own copy of Discord or a
//! helper process that re-uses Discord's executable (e.g. its crash handler), and on macOS only
//! the Discord build itself (not Discord's launcher, so a Discord update can finish first).
//! The engine runs in its own process group, so restarting the service (Repair, updates) never
//! closes a running Discord.
//!
//! Safety valves: it only acts while no Voxcord session is running and never while an engine it
//! started is still starting. The engine checks that it supports the installed Discord before it
//! quits a running one, and falls back to a start without the in-Discord settings. If a start
//! still fails (or Discord exits right away twice), the service never touches that Discord
//! executable again until Repair, a Voxcord update or a new Discord version. Problems are
//! reported to the app via `<data_dir>/agent-status.json`.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::engine::{self, log_line};
use crate::patch::AGENT_PORT;

const LOG: &str = "agent.log";
const POLL: Duration = Duration::from_millis(1500);
const UPDATE_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

pub fn run() {
    // Single instance: the control port can only be bound once.
    let Ok(listener) = TcpListener::bind(("127.0.0.1", AGENT_PORT)) else {
        return;
    };
    log_line(
        LOG,
        &format!("service started (v{})", env!("CARGO_PKG_VERSION")),
    );

    let start_requested = Arc::new(AtomicBool::new(false));
    {
        let start_requested = start_requested.clone();
        thread::spawn(move || serve_control(listener, start_requested));
    }

    // `VOXCORD_AGENT_DRY_RUN=1`: only log what the service would do (for testing).
    let dry_run = std::env::var_os("VOXCORD_AGENT_DRY_RUN").is_some();
    let Ok(mut sys) = System::new() else {
        log_line(LOG, "cannot read the process list; service stopped");
        return;
    };
    let mut engine: Option<(Child, Instant, Option<PathBuf>)> = None;
    // A Discord executable Voxcord failed with: never interfere with it again (until Repair, a
    // Voxcord update or a different Discord version). Survives restarts of the service.
    let mut blocked_exe: Option<PathBuf> = load_blocked_exe();
    // Quick exits in a row of Discords we started (crash guard).
    let mut quick_exits = 0u32;
    // Self-update: first check shortly after login, then every few hours.
    let mut next_update_check = Instant::now() + Duration::from_secs(120);
    // macOS keeps Voxcord out of Discord's data until the user allows Full Disk Access: leave
    // Discord alone meanwhile (it would start without the user's account).
    let mut data_blocked = load_last_error().as_deref() == Some(engine::DATA_BLOCKED);
    if data_blocked && !engine::discord_data_blocked() {
        data_blocked = false;
        report(None, blocked_exe.as_deref());
    }
    let own_dir = engine::data_dir();
    let mut logged_ignored = false;

    loop {
        // An engine we started: wait while it starts/runs; learn how it ended.
        if let Some((child, started, exe)) = engine.as_mut() {
            match child.try_wait() {
                Ok(None) => {
                    thread::sleep(POLL);
                    continue;
                }
                Ok(Some(status)) => {
                    let quick = started.elapsed() < Duration::from_secs(10);
                    let exe = exe.take();
                    engine = None;
                    if status.success() && !quick {
                        quick_exits = 0;
                        log_line(LOG, "Discord with Voxcord exited");
                    } else {
                        quick_exits += 1;
                        let err = if status.success() {
                            "Discord closed right after Voxcord started it".to_string()
                        } else {
                            engine::last_engine_error().unwrap_or_else(|| {
                                format!("Voxcord stopped unexpectedly ({status})")
                            })
                        };
                        log_line(LOG, &format!("start problem ({quick_exits}): {err}"));
                        if !status.success() || quick_exits >= 2 {
                            blocked_exe = exe.or_else(|| Some(PathBuf::from("*")));
                            report(Some(&err), blocked_exe.as_deref());
                        }
                    }
                }
                Err(_) => engine = None,
            }
        }

        if Instant::now() >= next_update_check && engine.is_none() {
            next_update_check = Instant::now() + UPDATE_INTERVAL;
            if !dry_run {
                maybe_self_update();
            }
        }

        let asked = start_requested.swap(false, Ordering::SeqCst);
        let plain = plain_discord_exe(&mut sys, own_dir.as_deref());
        let blocked = match (&plain, &blocked_exe) {
            (Some(exe), Some(b)) => b == exe || b.as_os_str() == "*",
            _ => false,
        };
        // Say once per Discord start why the service leaves it alone.
        let ignored = plain.is_some() && blocked;
        if ignored && !logged_ignored {
            log_line(
                LOG,
                "Discord runs without Voxcord: left alone after an earlier failed start (open Voxcord and click Try again or Repair)",
            );
        }
        logged_ignored = ignored;

        if !engine::session_running() && (asked || (plain.is_some() && !blocked)) {
            if dry_run {
                log_line(
                    LOG,
                    &format!("dry run: would start Voxcord (plain Discord: {plain:?})"),
                );
                blocked_exe = plain.or_else(|| Some(PathBuf::from("*")));
                thread::sleep(POLL);
                continue;
            }
            if engine::discord_data_blocked() {
                if !data_blocked {
                    data_blocked = true;
                    log_line(LOG, &format!("not starting: {}", engine::DATA_BLOCKED));
                    report(Some(engine::DATA_BLOCKED), blocked_exe.as_deref());
                    // E.g. right after a Voxcord update macOS forgot the permission: show the app,
                    // which explains how to allow it again.
                    engine::open_app();
                }
                thread::sleep(POLL);
                continue;
            }
            if data_blocked {
                data_blocked = false;
                report(None, blocked_exe.as_deref());
            }
            match setup_complete() {
                Ok(()) => match engine::start_engine(plain.is_some()) {
                    Ok(child) => {
                        log_line(
                            LOG,
                            if plain.is_some() {
                                "Discord was started without Voxcord: restarting it with Voxcord"
                            } else {
                                "starting Discord with Voxcord"
                            },
                        );
                        if asked {
                            // An explicit start clears an earlier block.
                            blocked_exe = None;
                        }
                        report(None, blocked_exe.as_deref());
                        engine = Some((child, Instant::now(), plain));
                    }
                    Err(err) => {
                        log_line(LOG, &format!("could not start: {err}"));
                        blocked_exe = plain.or_else(|| Some(PathBuf::from("*")));
                        report(Some(&err), blocked_exe.as_deref());
                    }
                },
                Err(err) => {
                    log_line(LOG, &format!("not starting: {err}"));
                    blocked_exe = plain.or_else(|| Some(PathBuf::from("*")));
                    report(Some(&err), blocked_exe.as_deref());
                }
            }
        }
        thread::sleep(POLL);
    }
}

/// Installs a newer Voxcord when automatic updates are on and Discord is not running with
/// Voxcord (never interrupts a session).
fn maybe_self_update() {
    if !crate::settings::auto_update() || !crate::update::supported() || engine::session_running() {
        return;
    }
    match crate::update::find_update() {
        Ok(Some(release)) => match crate::update::install(&release, false) {
            Ok(()) => {
                log_line(LOG, &format!("updated to Voxcord {}", release.version));
                // macOS: the bundle was replaced in place; exit non-zero so launchd restarts the
                // service from the new version. Windows: the installer stops and restarts us.
                #[cfg(target_os = "macos")]
                std::process::exit(1);
            }
            Err(err) => log_line(LOG, &format!("update to {} failed: {err}", release.version)),
        },
        Ok(None) => {}
        Err(err) => log_line(LOG, &format!("update check failed: {err}")),
    }
}

/// Line-based control channel for the app: `ping` → `pong <version> <build>`, `start` → start Discord with
/// Voxcord now, `quit` → stop the service.
fn serve_control(listener: TcpListener, start_requested: Arc<AtomicBool>) {
    // Taken at start: after a reinstall the file on disk differs and the app restarts us.
    let identity = crate::patch::own_identity();
    for stream in listener.incoming().flatten() {
        let mut line = String::new();
        let Ok(read_half) = stream.try_clone() else {
            continue;
        };
        if BufReader::new(read_half).read_line(&mut line).is_err() {
            continue;
        }
        let mut stream = stream;
        match line.trim() {
            "ping" => {
                let _ = stream.write_all(format!("pong {identity}\n").as_bytes());
            }
            "start" => {
                start_requested.store(true, Ordering::SeqCst);
                let _ = stream.write_all(b"ok\n");
            }
            "quit" => {
                let _ = stream.write_all(b"bye\n");
                log_line(LOG, "service stopped");
                std::process::exit(0);
            }
            _ => {
                let _ = stream.write_all(b"?\n");
            }
        }
    }
}

/// Executable of Discord's main process when it runs WITHOUT Voxcord (no `--proxy-server` pointing
/// at the local Voxcord proxy), if any. Processes inside Voxcord's data folder (its copy of
/// Discord) and helpers that re-use Discord's executable under another name never count.
fn plain_discord_exe(sys: &mut System, own_dir: Option<&Path>) -> Option<PathBuf> {
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::OnlyIfNotSet)
            .with_cmd(UpdateKind::OnlyIfNotSet),
    );
    sys.processes().values().find_map(|p| {
        let exe = p.exe().filter(|e| is_discord_main_exe(e))?;
        if own_dir.is_some_and(|d| exe.starts_with(d)) {
            return None;
        }
        let cmd = p.cmd();
        #[cfg(target_os = "macos")]
        {
            // The crash handler runs Discord's executable as "Discord Phoenix Crash Handler".
            let arg0 = cmd.first().map(|a| a.to_string_lossy().into_owned())?;
            if Path::new(&arg0).file_name() != exe.file_name() {
                return None;
            }
        }
        let ours = cmd.iter().any(|a| {
            a.to_string_lossy()
                .starts_with("--proxy-server=http://127.0.0.1")
        });
        (!ours).then(|| exe.to_path_buf())
    })
}

/// Discord's main executable inside an installed Discord build (`phoenix-<version>`), not its
/// launcher (macOS `/Applications/Discord.app` updates and then starts the build) or Voxcord's copy.
fn is_discord_main_exe(exe: &Path) -> bool {
    let in_build = |dir: Option<&Path>| {
        dir.and_then(Path::file_name).is_some_and(|d| {
            d.to_string_lossy()
                .to_ascii_lowercase()
                .starts_with("phoenix-")
        })
    };
    #[cfg(target_os = "macos")]
    {
        // <…>/phoenix-<version>/Discord.app/Contents/MacOS/Discord
        exe.ends_with("Discord.app/Contents/MacOS/Discord") && in_build(exe.ancestors().nth(4))
    }
    #[cfg(windows)]
    {
        exe.file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("Discord.exe"))
            && in_build(exe.parent())
    }
}

/// The one-time setup (certificate trust) must be in place, otherwise Discord could not connect.
fn setup_complete() -> Result<(), String> {
    let out = engine::cli()
        .args(["ca", "status", "--json"])
        .output()
        .map_err(|e| format!("could not run the Voxcord engine: {e}"))?;
    let trusted = serde_json::from_slice::<Value>(&out.stdout)
        .ok()
        .and_then(|v| v.get("trusted").and_then(Value::as_bool))
        .unwrap_or(false);
    if trusted {
        Ok(())
    } else {
        Err("Voxcord's setup is incomplete. Open Voxcord and click Repair.".into())
    }
}

/// Last problem for the app to show (`None` clears it) and the blocked Discord executable.
fn report(err: Option<&str>, blocked_exe: Option<&Path>) {
    let Some(dir) = engine::data_dir() else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(
        dir.join("agent-status.json"),
        json!({
            "last_error": err,
            "blocked_exe": blocked_exe,
            "agent_version": env!("CARGO_PKG_VERSION"),
            "at": engine::unix_now(),
        })
        .to_string(),
    );
}

/// The last problem this service reported.
fn load_last_error() -> Option<String> {
    let raw = std::fs::read_to_string(engine::data_dir()?.join("agent-status.json")).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    v.get("last_error")?.as_str().map(str::to_string)
}

/// A block recorded by this same service version (a Voxcord update retries automatically).
fn load_blocked_exe() -> Option<PathBuf> {
    let raw = std::fs::read_to_string(engine::data_dir()?.join("agent-status.json")).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    if v.get("agent_version").and_then(Value::as_str) != Some(env!("CARGO_PKG_VERSION")) {
        return None;
    }
    v.get("blocked_exe")
        .and_then(Value::as_str)
        .map(PathBuf::from)
}
