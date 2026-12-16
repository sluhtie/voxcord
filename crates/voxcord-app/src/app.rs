//! The Voxcord window (installer-style): Patch Discord, Repair, Remove, plus live status.

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use serde_json::{json, Value};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon as WindowIcon, WindowBuilder};
use wry::{WebContext, WebView, WebViewBuilder};

use crate::engine;
use crate::patch;
use crate::settings;
use crate::update;

const UI_HTML: &str = include_str!("ui.html");
const LOGO_SVG: &str = include_str!("../../../assets/icon.svg");
const ICON_PNG: &[u8] = include_bytes!("../../../assets/app/icon-64.png");
const REPO_URL: &str = "https://github.com/sluhtie/voxcord";
/// System Settings › Privacy & Security › Full Disk Access (macOS).
const FULL_DISK_ACCESS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles";

enum UserEvent {
    /// A JSON message posted by the page (`window.ipc.postMessage`).
    FromPage(String),
    /// A JSON message to deliver to the page (`window.voxcord.receive`).
    ToPage(Value),
    Exit,
}

/// Opens the Voxcord window. Without `force_window`, a patched and ready setup starts Discord with
/// Voxcord instead (the Voxcord icon is Discord's launcher).
pub fn run(force_window: bool) {
    if !force_window && launch_discord_directly() {
        return;
    }
    thread::spawn(patch::ensure_agent);
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let (rgba, width, height) = decode_icon();
    // The page draws its own title bar: macOS keeps only the traffic lights (over the page),
    // Windows gets a frameless window with the page's minimize/close buttons.
    let builder = WindowBuilder::new()
        .with_title("Voxcord")
        .with_inner_size(LogicalSize::new(480.0, 700.0))
        .with_resizable(false)
        .with_window_icon(WindowIcon::from_rgba(rgba, width, height).ok());
    #[cfg(target_os = "macos")]
    let builder = {
        use tao::dpi::LogicalPosition;
        use tao::platform::macos::WindowBuilderExtMacOS;
        builder
            .with_titlebar_transparent(true)
            .with_title_hidden(true)
            .with_fullsize_content_view(true)
            .with_traffic_light_inset(LogicalPosition::new(18.0, 24.0))
    };
    #[cfg(windows)]
    let builder = {
        use tao::platform::windows::WindowBuilderExtWindows;
        builder
            .with_decorations(false)
            .with_undecorated_shadow(true)
    };
    let window = builder
        .build(&event_loop)
        .expect("failed to create the Voxcord window");

    let html = UI_HTML
        .replace("{{LOGO}}", LOGO_SVG)
        .replace("{{PLATFORM}}", std::env::consts::OS)
        .replace("{{VERSION}}", env!("CARGO_PKG_VERSION"));
    let page_proxy = proxy.clone();
    // Keep the web view's own data (WebView2 profile on Windows) in Voxcord's data folder instead
    // of next to the executable (which is the install folder).
    let mut web_context = WebContext::new(engine::data_dir().map(|d| d.join("webview")));
    let webview = WebViewBuilder::new_with_web_context(&mut web_context)
        .with_html(html)
        .with_background_color((9, 9, 11, 255))
        .with_ipc_handler(move |req| {
            let _ = page_proxy.send_event(UserEvent::FromPage(req.body().clone()));
        })
        .build(&window)
        .expect("failed to create the Voxcord web view");
    // macOS: the web view covers the view that positions the traffic lights; setting the title
    // re-applies their inset so they line up with the page's title bar.
    window.set_title("Voxcord");

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::Focused(_) | WindowEvent::Resized(_),
                ..
            } => window.set_title("Voxcord"),
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            }
            | Event::UserEvent(UserEvent::Exit) => *control_flow = ControlFlow::Exit,
            Event::UserEvent(UserEvent::ToPage(msg)) => send_to_page(&webview, &msg),
            Event::UserEvent(UserEvent::FromPage(body)) => match window_command(&body).as_deref() {
                // The page's title bar: move / minimize the window (needs the UI thread).
                Some("drag") => {
                    let _ = window.drag_window();
                }
                Some("minimize") => window.set_minimized(true),
                _ => handle_page_message(&proxy, &body),
            },
            _ => {}
        }
    });
}

/// `cmd` of a page message that controls the window itself.
fn window_command(body: &str) -> Option<String> {
    let msg = serde_json::from_str::<Value>(body).ok()?;
    let cmd = msg.get("cmd")?.as_str()?;
    matches!(cmd, "drag" | "minimize").then(|| cmd.to_string())
}

fn send_to_page(webview: &WebView, msg: &Value) {
    let _ = webview.evaluate_script(&format!("window.voxcord && window.voxcord.receive({msg});"));
}

/// Runs `job` off the UI thread and replies to the page with `{ id, ok, result | error }`.
fn spawn_reply(
    proxy: &EventLoopProxy<UserEvent>,
    id: Value,
    job: impl FnOnce() -> Result<Value, String> + Send + 'static,
) {
    let p = proxy.clone();
    thread::spawn(move || {
        let reply = match job() {
            Ok(result) => json!({ "id": id, "ok": true, "result": result }),
            Err(error) => json!({ "id": id, "ok": false, "error": error }),
        };
        let _ = p.send_event(UserEvent::ToPage(reply));
    });
}

fn handle_page_message(proxy: &EventLoopProxy<UserEvent>, body: &str) {
    let Ok(msg) = serde_json::from_str::<Value>(body) else {
        return;
    };
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    let flag = |name: &str| msg.get(name).and_then(Value::as_bool).unwrap_or(false);
    let purge = flag("purge");
    let text = |name: &str| {
        msg.get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    match msg.get("cmd").and_then(Value::as_str).unwrap_or("") {
        "snapshot" => spawn_reply(proxy, id, || Ok(snapshot())),
        "patch" => spawn_reply(proxy, id, || patch_discord().map(|()| json!({}))),
        "repair" => spawn_reply(proxy, id, || repair().map(|()| json!({}))),
        "remove" => spawn_reply(proxy, id, move || remove(purge)),
        "openDiscord" => spawn_reply(proxy, id, || open_discord().map(|()| json!({}))),
        "restartDiscord" => spawn_reply(proxy, id, || restart_discord().map(|()| json!({}))),
        "setStartAtLogin" => {
            let on = flag("on");
            spawn_reply(proxy, id, move || {
                patch::set_start_at_login(on).map(|()| json!({ "startAtLogin": on }))
            });
        }
        "plugins" => spawn_reply(proxy, id, || {
            cli_json(&["plugins", "list", "--json"]).ok_or_else(|| "could not list plugins".into())
        }),
        "setPlugin" => {
            let (plugin, enabled) = (text("plugin"), flag("enabled"));
            spawn_reply(proxy, id, move || {
                cli_ok(&[
                    "plugins",
                    if enabled { "enable" } else { "disable" },
                    &plugin,
                ])
            });
        }
        "themes" => spawn_reply(proxy, id, || {
            cli_json(&["themes", "list", "--json"]).ok_or_else(|| "could not list themes".into())
        }),
        "setTheme" => {
            let theme = text("theme");
            spawn_reply(proxy, id, move || cli_ok(&["themes", "set", &theme]));
        }
        "checkUpdate" => spawn_reply(proxy, id, || {
            update::find_update().map(|r| r.map(|r| r.to_json()).unwrap_or(Value::Null))
        }),
        "installUpdate" => {
            let p = proxy.clone();
            spawn_reply(proxy, id, move || {
                let release = update::find_update()?.ok_or("Voxcord is already up to date")?;
                update::install(&release, true)?;
                // macOS: restart the background service from the new app (Windows: the installer
                // does it), then leave — the updated app opens by itself.
                #[cfg(target_os = "macos")]
                let _ = patch::restart_if_installed();
                let _ = p.send_event(UserEvent::Exit);
                Ok(json!({ "version": release.version }))
            });
        }
        "setAutoUpdate" => {
            let on = flag("on");
            spawn_reply(proxy, id, move || {
                settings::set_auto_update(on).map(|()| json!({ "autoUpdate": on }))
            });
        }
        "openLogs" => {
            if let Some(dir) = engine::logs_dir() {
                let _ = fs::create_dir_all(&dir);
                open_external(&dir.to_string_lossy());
            }
        }
        "openRepo" => open_external(REPO_URL),
        "openPrivacy" => open_external(FULL_DISK_ACCESS_URL),
        "quit" => {
            let _ = proxy.send_event(UserEvent::Exit);
        }
        _ => {}
    }
}

/// Health + patch + session summary for the page.
fn snapshot() -> Value {
    let Some(doctor) = cli_json(&["doctor", "--json"]) else {
        return json!({
            "error": format!(
                "The Voxcord engine ({}) is missing or broken. Please reinstall Voxcord.",
                engine::cli_path().display()
            ),
        });
    };
    let running = engine::session_running();
    let status = if running { cli_json(&["status"]) } else { None };
    let read_json = |name: &str| {
        engine::data_dir()
            .and_then(|d| fs::read_to_string(d.join(name)).ok())
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
    };
    let agent_status = read_json("agent-status.json");
    let agent_error = agent_status
        .as_ref()
        .and_then(|v| v.get("last_error").and_then(Value::as_str))
        .map(str::to_string);
    // Full Disk Access was just granted: restart the background service once so it picks it up
    // (and forgets its "blocked" report).
    let data_blocked = doctor
        .get("discord_data_blocked")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !data_blocked && agent_error.as_deref() == Some(engine::DATA_BLOCKED) {
        static RESTARTED: AtomicBool = AtomicBool::new(false);
        if !RESTARTED.swap(true, Ordering::SeqCst) {
            let _ = patch::restart_if_installed();
        }
    }
    // Whether the in-Discord settings are active for the running session.
    let integration = if running {
        read_json("integration.json")
    } else {
        None
    };
    json!({
        "doctor": doctor,
        "patched": patch::autostart_installed(),
        "agentRunning": patch::agent_running(),
        "locationProblem": patch::location_problem(),
        "running": running,
        "status": status,
        "agentError": agent_error,
        // A Discord opened from its own icon (runs without Voxcord).
        "plainRunning": !running && doctor.get("discord_running").and_then(Value::as_bool).unwrap_or(false),
        "startAtLogin": patch::start_at_login(),
        "integration": integration,
        "autoUpdate": settings::auto_update(),
        "updateSupported": update::supported(),
    })
}

/// One-time certificate trust (the OS asks to confirm) + background service.
fn patch_discord() -> Result<(), String> {
    if let Some(problem) = patch::location_problem() {
        return Err(problem);
    }
    cli_ok(&["ca", "install"])?;
    patch::install()
}

/// Re-applies everything: certificate trust, background service, and makes Voxcord re-prepare
/// Discord on the next start (rebuilds its copy on macOS / rescans Discord on Windows).
fn repair() -> Result<(), String> {
    if let Some(problem) = patch::location_problem() {
        return Err(problem);
    }
    cli_ok(&["ca", "install"])?;
    if let Some(dir) = engine::data_dir() {
        let _ = fs::remove_file(dir.join("themed-phoenix").join("clone.json"));
        let _ = fs::remove_file(dir.join("win_offsets.json"));
        let _ = fs::remove_file(dir.join("agent-status.json"));
    }
    patch::install()
}

/// Puts Discord back to normal: stops Voxcord, removes the background service, the certificate
/// trust and Voxcord's copy of Discord (optionally all Voxcord settings).
fn remove(purge: bool) -> Result<Value, String> {
    patch::remove()?;
    let mut args = vec!["uninstall"];
    if purge {
        args.push("--purge");
    }
    cli_ok(&args)
}

/// Starts Discord with Voxcord now (through the background service when it runs).
fn open_discord() -> Result<(), String> {
    if engine::session_running() {
        return Ok(());
    }
    if patch::agent_request("start").as_deref() == Some("ok") {
        return Ok(());
    }
    engine::start_engine(false).map(|_| ())
}

/// Quits a Discord that runs without Voxcord (cleanly) and starts it again with Voxcord.
fn restart_discord() -> Result<(), String> {
    if engine::session_running() {
        return Ok(());
    }
    if patch::agent_request("restart").as_deref() == Some("ok") {
        return Ok(());
    }
    engine::start_engine(true).map(|_| ())
}

/// The Voxcord icon as Discord's launcher: when Discord is patched, set up and not running yet,
/// start it with Voxcord and skip the window. Returns whether Discord was started.
fn launch_discord_directly() -> bool {
    if !patch::autostart_installed()
        || patch::location_problem().is_some()
        || engine::session_running()
    {
        return false;
    }
    let Some(doctor) = cli_json(&["doctor", "--json"]) else {
        return false;
    };
    let ready = doctor.get("discord").is_some_and(|d| !d.is_null())
        && doctor.pointer("/ca/trusted").and_then(Value::as_bool) == Some(true)
        && doctor.get("discord_data_blocked").and_then(Value::as_bool) != Some(true)
        && doctor.get("discord_running").and_then(Value::as_bool) != Some(true);
    if !ready {
        return false;
    }
    patch::ensure_agent();
    open_discord().is_ok()
}

/// `voxcord-app --start-discord` (login entry): start Discord with Voxcord once the background
/// service is up. A Discord that is already running (e.g. by its own autostart) is left alone.
pub fn start_discord_at_login() {
    for _ in 0..60 {
        if patch::agent_running() {
            let _ = patch::agent_request("start");
            return;
        }
        thread::sleep(std::time::Duration::from_millis(500));
    }
    let _ = engine::start_engine(false);
}

/// `voxcord-app --launch-discord` (Windows Discord shortcut entry): starts Discord with Voxcord
/// without opening the Voxcord window, or focuses an already running Discord window (never kills).
pub fn launch_from_discord_shortcut() {
    #[cfg(windows)]
    {
        if engine::session_running() {
            crate::win_integration::focus_discord_window();
            return;
        }
        let Some(doctor) = cli_json(&["doctor", "--json"]) else {
            run(true);
            return;
        };
        if doctor.get("discord_running").and_then(Value::as_bool) == Some(true) {
            crate::win_integration::focus_discord_window();
            return;
        }
        let has_discord = doctor.get("discord").is_some_and(|d| !d.is_null());
        let trusted = doctor.pointer("/ca/trusted").and_then(Value::as_bool) == Some(true);
        if !has_discord || !trusted {
            run(true);
            return;
        }
        patch::ensure_agent();
        if open_discord().is_err() {
            run(true);
        }
    }
    #[cfg(not(windows))]
    {
        run(false);
    }
}

fn cli_json(args: &[&str]) -> Option<Value> {
    let out = engine::cli().args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    serde_json::from_slice(&out.stdout).ok()
}

/// Runs a CLI command to completion; `Err` carries its last meaningful output line.
fn cli_ok(args: &[&str]) -> Result<Value, String> {
    let out = engine::cli()
        .args(args)
        .output()
        .map_err(|e| format!("could not run {}: {e}", engine::cli_path().display()))?;
    if out.status.success() {
        return Ok(json!({ "output": String::from_utf8_lossy(&out.stdout).trim() }));
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Err(text
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .map(|l| l.trim_start_matches("Error:").trim().to_string())
        .unwrap_or_else(|| "Voxcord reported an error".into()))
}

/// Opens a URL or folder with the OS default handler.
fn open_external(target: &str) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(target).spawn();
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("explorer");
        let _ = engine::hidden(&mut cmd).arg(target).spawn();
    }
}

fn decode_icon() -> (Vec<u8>, u32, u32) {
    let decoder = png::Decoder::new(std::io::Cursor::new(ICON_PNG));
    let mut reader = decoder.read_info().expect("embedded icon is a valid PNG");
    let mut buf = vec![0; reader.output_buffer_size().unwrap_or(64 * 64 * 4)];
    let info = reader
        .next_frame(&mut buf)
        .expect("embedded icon is a valid PNG");
    buf.truncate(info.buffer_size());
    (buf, info.width, info.height)
}
