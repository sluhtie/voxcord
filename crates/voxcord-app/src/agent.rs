//! Voxcord's invisible background service (`voxcord-app --background`), started with the user's
//! session once Discord is patched (see `patch.rs`).
//!
//! It starts Discord with Voxcord when asked: by the Voxcord app or icon (control port `start` /
//! `restart`) or by the optional "start Discord at login" entry (`voxcord-app --start-discord`).
//! It keeps that engine running independently of the app window and installs Voxcord updates.
//!
//! It never quits a Discord on its own. Quitting Discord while it starts makes Discord count a
//! failed start, and after a few of those Discord switches itself back to its previous desktop
//! client. A Discord that runs without Voxcord is only restarted when the user asks for it.
//! Problems are reported to the app via `<data_dir>/agent-status.json`.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::Child;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::engine::{self, log_line};
use crate::patch::AGENT_PORT;

const LOG: &str = "agent.log";
const POLL: Duration = Duration::from_millis(1000);
const UPDATE_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

/// What the app asked for over the control port.
enum Request {
    /// Start Discord with Voxcord (fails if a Discord without Voxcord is running).
    Start,
    /// Quit a running Discord (cleanly) and start it again with Voxcord.
    Restart,
}

pub fn run() {
    // Single instance: the control port can only be bound once.
    let Ok(listener) = TcpListener::bind(("127.0.0.1", AGENT_PORT)) else {
        return;
    };
    log_line(
        LOG,
        &format!("service started (v{})", env!("CARGO_PKG_VERSION")),
    );

    let (tx, rx) = mpsc::channel();
    thread::spawn(move || serve_control(listener, tx));
    supervise(rx);
}

/// Runs requested engines one at a time and checks for updates while none runs.
fn supervise(requests: Receiver<Request>) {
    let mut engine: Option<(Child, Instant)> = None;
    let mut next_update_check = Instant::now() + Duration::from_secs(120);
    #[cfg(windows)]
    let mut next_hook_check = Instant::now() + Duration::from_secs(30);

    loop {
        if let Some((child, started)) = engine.as_mut() {
            if let Ok(Some(status)) = child.try_wait() {
                if status.success() && started.elapsed() >= Duration::from_secs(10) {
                    log_line(LOG, "Discord with Voxcord exited");
                    report(None);
                } else {
                    let err = if status.success() {
                        "Discord closed right after Voxcord started it".to_string()
                    } else {
                        engine::last_engine_error()
                            .unwrap_or_else(|| format!("Voxcord stopped unexpectedly ({status})"))
                    };
                    log_line(LOG, &format!("start problem: {err}"));
                    report(Some(&err));
                }
                engine = None;
            }
        }

        if let Ok(request) = requests.recv_timeout(POLL) {
            if engine.is_some() || engine::session_running() {
                // Already running with Voxcord: nothing to do (the app shows it).
                continue;
            }
            let restart = matches!(request, Request::Restart);
            match setup_complete().and_then(|()| engine::start_engine(restart)) {
                Ok(child) => {
                    log_line(
                        LOG,
                        if restart {
                            "restarting Discord with Voxcord"
                        } else {
                            "starting Discord with Voxcord"
                        },
                    );
                    report(None);
                    engine = Some((child, Instant::now()));
                }
                Err(err) => {
                    log_line(LOG, &format!("could not start: {err}"));
                    report(Some(&err));
                }
            }
        }

        #[cfg(windows)]
        if Instant::now() >= next_hook_check {
            next_hook_check = Instant::now() + Duration::from_secs(60);
            crate::win_integration::maintain_launch_hooks();
        }

        if engine.is_none() && Instant::now() >= next_update_check {
            next_update_check = Instant::now() + UPDATE_INTERVAL;
            maybe_self_update();
        }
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

/// Line-based control channel for the app: `ping` → `pong <version> <build>`, `start` / `restart`
/// → start Discord with Voxcord, `quit` → stop the service.
fn serve_control(listener: TcpListener, requests: Sender<Request>) {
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
        let reply = match line.trim() {
            "ping" => format!("pong {identity}"),
            "start" => {
                let _ = requests.send(Request::Start);
                "ok".into()
            }
            "restart" => {
                let _ = requests.send(Request::Restart);
                "ok".into()
            }
            "quit" => {
                let _ = stream.write_all(b"bye\n");
                log_line(LOG, "service stopped");
                std::process::exit(0);
            }
            _ => "?".into(),
        };
        let _ = stream.write_all(format!("{reply}\n").as_bytes());
    }
}

/// The one-time setup must be in place, otherwise Discord could not connect or start.
fn setup_complete() -> Result<(), String> {
    if engine::discord_data_blocked() {
        return Err(engine::DATA_BLOCKED.into());
    }
    let out = engine::cli()
        .args(["ca", "status", "--json"])
        .output()
        .map_err(|e| format!("could not run the Voxcord engine: {e}"))?;
    let trusted = serde_json::from_slice::<serde_json::Value>(&out.stdout)
        .ok()
        .and_then(|v| v.get("trusted").and_then(serde_json::Value::as_bool))
        .unwrap_or(false);
    if trusted {
        Ok(())
    } else {
        Err("Voxcord's setup is incomplete. Open Voxcord and click Repair.".into())
    }
}

/// Last problem for the app to show (`None` clears it).
fn report(err: Option<&str>) {
    let Some(dir) = engine::data_dir() else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(
        dir.join("agent-status.json"),
        json!({
            "last_error": err,
            "agent_version": env!("CARGO_PKG_VERSION"),
            "at": engine::unix_now(),
        })
        .to_string(),
    );
}
