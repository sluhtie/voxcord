//! Voxcord's invisible background service (`voxcord-app --background`), started with the user's
//! session once Discord is patched (see `patch.rs`).
//!
//! It makes every normal Discord start a Voxcord start: when Discord runs without Voxcord (started
//! from the Dock / Start menu, by its own autostart or after a Discord update), the service quits
//! it and starts it again through `voxcord run --themed`. It never touches Discord's files.
//!
//! Safety valves: it only acts while no Voxcord session is running, never while an engine it
//! started is still starting, and after a failed start it leaves Discord alone until Discord is
//! closed (no restart loops). Errors are reported to the app via `<data_dir>/agent-status.json`.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use serde_json::{json, Value};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::engine::{self, log_line};
use crate::patch::AGENT_PORT;

const LOG: &str = "agent.log";
const POLL: Duration = Duration::from_millis(1500);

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
    let mut engine: Option<Child> = None;
    // After a failed start, leave Discord alone until it is closed (prevents restart loops).
    let mut hands_off = false;

    loop {
        // An engine we started: wait while it starts/runs; learn how it ended.
        if let Some(child) = engine.as_mut() {
            match child.try_wait() {
                Ok(None) => {
                    thread::sleep(POLL);
                    continue;
                }
                Ok(Some(status)) => {
                    engine = None;
                    if status.success() {
                        log_line(LOG, "Discord with Voxcord exited");
                    } else {
                        let err = engine::last_engine_error()
                            .unwrap_or_else(|| format!("Voxcord stopped unexpectedly ({status})"));
                        log_line(LOG, &format!("start failed: {err}"));
                        report_error(Some(&err));
                        hands_off = true;
                    }
                }
                Err(_) => engine = None,
            }
        }

        let asked = start_requested.swap(false, Ordering::SeqCst);
        let plain = plain_discord_running(&mut sys);
        if !plain {
            hands_off = false;
        }

        if !engine::session_running() && (asked || (plain && !hands_off)) {
            if dry_run {
                log_line(
                    LOG,
                    &format!("dry run: would start Voxcord (plain Discord: {plain})"),
                );
                hands_off = true;
                thread::sleep(POLL);
                continue;
            }
            match setup_complete() {
                Ok(()) => match engine::start_engine(plain) {
                    Ok(child) => {
                        log_line(
                            LOG,
                            if plain {
                                "Discord was started without Voxcord: restarting it with Voxcord"
                            } else {
                                "starting Discord with Voxcord"
                            },
                        );
                        report_error(None);
                        engine = Some(child);
                    }
                    Err(err) => {
                        log_line(LOG, &format!("could not start: {err}"));
                        report_error(Some(&err));
                        hands_off = true;
                    }
                },
                Err(err) => {
                    log_line(LOG, &format!("not starting: {err}"));
                    report_error(Some(&err));
                    hands_off = true;
                }
            }
        }
        thread::sleep(POLL);
    }
}

/// Line-based control channel for the app: `ping` → `pong <version>`, `start` → start Discord with
/// Voxcord now, `quit` → stop the service.
fn serve_control(listener: TcpListener, start_requested: Arc<AtomicBool>) {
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
                let _ =
                    stream.write_all(format!("pong {}\n", env!("CARGO_PKG_VERSION")).as_bytes());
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

/// Whether Discord's main process runs WITHOUT Voxcord (no `--proxy-server` pointing at the
/// local Voxcord proxy).
fn plain_discord_running(sys: &mut System) -> bool {
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_exe(UpdateKind::OnlyIfNotSet)
            .with_cmd(UpdateKind::OnlyIfNotSet),
    );
    sys.processes().values().any(|p| {
        p.exe().is_some_and(is_discord_main_exe)
            && !p.cmd().iter().any(|a| {
                a.to_string_lossy()
                    .starts_with("--proxy-server=http://127.0.0.1")
            })
    })
}

/// Discord's main executable (not its launcher stub or crash handler).
fn is_discord_main_exe(exe: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        exe.file_name().is_some_and(|n| n == "Discord") && exe.ends_with("Contents/MacOS/Discord")
    }
    #[cfg(windows)]
    {
        exe.file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("Discord.exe"))
            && exe.parent().and_then(Path::file_name).is_some_and(|d| {
                d.to_string_lossy()
                    .to_ascii_lowercase()
                    .starts_with("phoenix-")
            })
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

/// Last problem for the app to show (`None` clears it).
fn report_error(err: Option<&str>) {
    let Some(dir) = engine::data_dir() else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(
        dir.join("agent-status.json"),
        json!({ "last_error": err, "at": engine::unix_now() }).to_string(),
    );
}
