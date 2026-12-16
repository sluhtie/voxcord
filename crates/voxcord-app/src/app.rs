//! Window, tray icon and the bridge between the web UI (`ui.html`) and the `voxcord` CLI.

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::window::{Icon as WindowIcon, Window, WindowBuilder};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon as TrayIconImage, MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};
use wry::{WebView, WebViewBuilder};

const UI_HTML: &str = include_str!("ui.html");
const LOGO_SVG: &str = include_str!("../../../assets/icon.svg");
const ICON_PNG: &[u8] = include_bytes!("../../../assets/app/icon-64.png");
const REPO_URL: &str = "https://github.com/sluhtie/voxcord";

enum UserEvent {
    /// A JSON message posted by the page (`window.ipc.postMessage`).
    FromPage(String),
    /// A JSON message to deliver to the page (`window.voxcord.receive`).
    ToPage(Value),
    Menu(MenuEvent),
    Tray(TrayIconEvent),
    /// Leave the app (after stopping a session it started).
    Exit,
}

pub fn run() {
    let backend = Arc::new(Backend::new());

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    {
        let p = proxy.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
            let _ = p.send_event(UserEvent::Menu(e));
        })));
        let p = proxy.clone();
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            let _ = p.send_event(UserEvent::Tray(e));
        }));
    }

    let (rgba, width, height) = decode_icon();
    let window = WindowBuilder::new()
        .with_title("Voxcord")
        .with_inner_size(LogicalSize::new(480.0, 660.0))
        .with_min_inner_size(LogicalSize::new(420.0, 560.0))
        .with_window_icon(WindowIcon::from_rgba(rgba.clone(), width, height).ok())
        .build(&event_loop)
        .expect("failed to create the Voxcord window");

    let html = UI_HTML
        .replace("{{LOGO}}", LOGO_SVG)
        .replace("{{VERSION}}", env!("CARGO_PKG_VERSION"));
    let page_proxy = proxy.clone();
    let webview = WebViewBuilder::new()
        .with_html(html)
        .with_background_color((11, 13, 20, 255))
        .with_ipc_handler(move |req| {
            let _ = page_proxy.send_event(UserEvent::FromPage(req.body().clone()));
        })
        .build(&window)
        .expect("failed to create the Voxcord web view");

    let open_id = MenuId::new("open");
    let stop_id = MenuId::new("stop");
    let quit_id = MenuId::new("quit");
    let mut tray: Option<TrayIcon> = None;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            // The tray icon must be created once the event loop runs (required on macOS).
            Event::NewEvents(StartCause::Init) => {
                let menu = Menu::new();
                let _ = menu.append_items(&[
                    &MenuItem::with_id(open_id.clone(), "Open Voxcord", true, None),
                    &PredefinedMenuItem::separator(),
                    &MenuItem::with_id(stop_id.clone(), "Stop Voxcord", true, None),
                    &MenuItem::with_id(quit_id.clone(), "Quit Voxcord", true, None),
                ]);
                tray = TrayIconBuilder::new()
                    .with_tooltip("Voxcord")
                    .with_menu(Box::new(menu))
                    .with_menu_on_left_click(cfg!(target_os = "macos"))
                    .with_icon(
                        TrayIconImage::from_rgba(rgba.clone(), width, height)
                            .expect("valid tray icon"),
                    )
                    .build()
                    .ok();
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                // Closing the window keeps a running Voxcord alive in the tray / menu bar; with
                // nothing running it quits the app.
                if backend.session_running() {
                    window.set_visible(false);
                } else {
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::Reopen { .. } => show(&window),
            Event::UserEvent(UserEvent::Exit) => {
                tray.take();
                *control_flow = ControlFlow::Exit;
            }
            Event::UserEvent(UserEvent::ToPage(msg)) => send_to_page(&webview, &msg),
            Event::UserEvent(UserEvent::FromPage(body)) => {
                handle_page_message(&backend, &proxy, &body);
            }
            Event::UserEvent(UserEvent::Tray(TrayIconEvent::Click {
                button: MouseButton::Left,
                ..
            })) => {
                if !cfg!(target_os = "macos") {
                    show(&window);
                }
            }
            Event::UserEvent(UserEvent::Menu(e)) => {
                if e.id == open_id {
                    show(&window);
                } else if e.id == stop_id {
                    spawn_task(&backend, &proxy, |b| b.stop().map(|()| json!({})));
                } else if e.id == quit_id {
                    let b = backend.clone();
                    let p = proxy.clone();
                    thread::spawn(move || {
                        if b.started_by_us() {
                            let _ = b.stop();
                        }
                        let _ = p.send_event(UserEvent::Exit);
                    });
                }
            }
            _ => {}
        }
    });
}

fn show(window: &Window) {
    window.set_visible(true);
    window.set_minimized(false);
    window.set_focus();
}

fn send_to_page(webview: &WebView, msg: &Value) {
    let _ = webview.evaluate_script(&format!("window.voxcord && window.voxcord.receive({msg});"));
}

/// Runs `job` off the UI thread and replies to the page with `{ id, ok, result | error }`.
fn spawn_task(
    backend: &Arc<Backend>,
    proxy: &EventLoopProxy<UserEvent>,
    job: impl FnOnce(&Backend) -> Result<Value, String> + Send + 'static,
) {
    spawn_reply(backend, proxy, Value::Null, job);
}

fn spawn_reply(
    backend: &Arc<Backend>,
    proxy: &EventLoopProxy<UserEvent>,
    id: Value,
    job: impl FnOnce(&Backend) -> Result<Value, String> + Send + 'static,
) {
    let b = backend.clone();
    let p = proxy.clone();
    thread::spawn(move || {
        let reply = match job(&b) {
            Ok(result) => json!({ "id": id, "ok": true, "result": result }),
            Err(error) => json!({ "id": id, "ok": false, "error": error }),
        };
        let _ = p.send_event(UserEvent::ToPage(reply));
    });
}

fn handle_page_message(backend: &Arc<Backend>, proxy: &EventLoopProxy<UserEvent>, body: &str) {
    let Ok(msg) = serde_json::from_str::<Value>(body) else {
        return;
    };
    let id = msg.get("id").cloned().unwrap_or(Value::Null);
    let flag = |name: &str| msg.get(name).and_then(Value::as_bool).unwrap_or(false);
    match msg.get("cmd").and_then(Value::as_str).unwrap_or("") {
        "snapshot" => spawn_reply(backend, proxy, id, |b| Ok(b.snapshot())),
        "setup" => spawn_reply(backend, proxy, id, |b| b.cli_ok(&["ca", "install"])),
        "start" => {
            let quit_running = flag("quitRunning");
            spawn_reply(backend, proxy, id, move |b| {
                b.start(quit_running).map(|()| json!({}))
            });
        }
        "stop" => spawn_reply(backend, proxy, id, |b| b.stop().map(|()| json!({}))),
        "uninstall" => {
            let purge = flag("purge");
            spawn_reply(backend, proxy, id, move |b| b.uninstall(purge));
        }
        "openLogs" => {
            if let Some(dir) = backend.logs_dir() {
                let _ = fs::create_dir_all(&dir);
                open_external(&dir.to_string_lossy());
            }
        }
        "openRepo" => open_external(REPO_URL),
        "quit" => {
            let _ = proxy.send_event(UserEvent::Exit);
        }
        _ => {}
    }
}

/// Opens a URL or folder with the OS default handler.
fn open_external(target: &str) {
    #[cfg(target_os = "macos")]
    let _ = Command::new("open").arg(target).spawn();
    #[cfg(windows)]
    let _ = hidden(Command::new("explorer").arg(target)).spawn();
}

/// Never flash a console window on Windows when running the CLI or helpers.
fn hidden(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

/// Talks to the bundled `voxcord` CLI and owns the engine process the app started.
struct Backend {
    cli: PathBuf,
    engine: Mutex<Option<Child>>,
    /// Data dir reported by `doctor --json` (logs live in `<data_dir>/logs`).
    data_dir: Mutex<Option<PathBuf>>,
    last_running: Mutex<bool>,
}

impl Backend {
    fn new() -> Self {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_default();
        let cli = exe_dir.join(if cfg!(windows) {
            "voxcord.exe"
        } else {
            "voxcord"
        });
        Self {
            cli,
            engine: Mutex::new(None),
            data_dir: Mutex::new(None),
            last_running: Mutex::new(false),
        }
    }

    fn cli(&self) -> Command {
        let mut cmd = Command::new(&self.cli);
        hidden(&mut cmd);
        cmd.stdin(Stdio::null());
        cmd
    }

    /// Runs a CLI command to completion; `Err` carries its last output line.
    fn cli_ok(&self, args: &[&str]) -> Result<Value, String> {
        let out = self
            .cli()
            .args(args)
            .output()
            .map_err(|e| format!("could not run {}: {e}", self.cli.display()))?;
        if out.status.success() {
            Ok(json!({ "output": String::from_utf8_lossy(&out.stdout).trim() }))
        } else {
            let text = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            Err(last_meaningful_line(&text).unwrap_or_else(|| "Voxcord reported an error".into()))
        }
    }

    fn cli_json(&self, args: &[&str]) -> Option<Value> {
        let out = self.cli().args(args).output().ok()?;
        if !out.status.success() {
            return None;
        }
        serde_json::from_slice(&out.stdout).ok()
    }

    fn logs_dir(&self) -> Option<PathBuf> {
        self.data_dir.lock().ok()?.as_ref().map(|d| d.join("logs"))
    }

    fn log_file(&self) -> Option<PathBuf> {
        self.logs_dir().map(|d| d.join("voxcord.log"))
    }

    /// Whether a session runs (started by this app or by the CLI), as of the last snapshot.
    fn session_running(&self) -> bool {
        self.started_by_us() || self.last_running.lock().map(|r| *r).unwrap_or(false)
    }

    fn started_by_us(&self) -> bool {
        let Ok(mut guard) = self.engine.lock() else {
            return false;
        };
        match guard.as_mut().map(Child::try_wait) {
            Some(Ok(None)) => true,
            Some(_) => false,
            None => false,
        }
    }

    /// Health + session summary for the page.
    fn snapshot(&self) -> Value {
        let Some(doctor) = self.cli_json(&["doctor", "--json"]) else {
            return json!({
                "error": format!(
                    "The Voxcord engine ({}) is missing or broken. Please reinstall Voxcord.",
                    self.cli.display()
                ),
            });
        };
        if let Some(dir) = doctor.get("data_dir").and_then(Value::as_str) {
            if let Ok(mut d) = self.data_dir.lock() {
                *d = Some(PathBuf::from(dir));
            }
        }
        let running = doctor["session"]["state"] == "running";
        if let Ok(mut r) = self.last_running.lock() {
            *r = running;
        }

        // Did an engine we started stop on its own (e.g. Discord was quit, or it failed)?
        let mut engine_exit: Option<Value> = None;
        if let Ok(mut guard) = self.engine.lock() {
            if let Some(child) = guard.as_mut() {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        let error = (!status.success()).then(|| {
                            self.log_file()
                                .and_then(|f| last_log_error(&f))
                                .unwrap_or_else(|| {
                                    format!("Voxcord stopped unexpectedly ({status}).")
                                })
                        });
                        engine_exit = Some(json!({ "success": status.success(), "error": error }));
                        *guard = None;
                    }
                    Ok(None) => {}
                    Err(_) => *guard = None,
                }
            }
        }
        let starting = !running && self.started_by_us();
        let status = if running {
            self.cli_json(&["status"])
        } else {
            None
        };
        json!({
            "doctor": doctor,
            "starting": starting,
            "engineExit": engine_exit,
            "status": status,
        })
    }

    /// Starts `voxcord run --themed` in the background; output goes to `<data_dir>/logs/voxcord.log`.
    fn start(&self, quit_running_discord: bool) -> Result<(), String> {
        if self.started_by_us() {
            return Ok(());
        }
        let log = self
            .log_file()
            .ok_or("Voxcord is not ready yet, please try again in a moment")?;
        if let Some(dir) = log.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        }
        let out = File::create(&log).map_err(|e| format!("cannot write {}: {e}", log.display()))?;
        let err = out.try_clone().map_err(|e| e.to_string())?;

        let mut cmd = self.cli();
        cmd.args(["run", "--themed"]);
        if quit_running_discord {
            cmd.arg("--quit-running-discord");
        }
        let child = cmd
            .env("NO_COLOR", "1")
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .spawn()
            .map_err(|e| format!("could not start Voxcord: {e}"))?;
        if let Ok(mut guard) = self.engine.lock() {
            *guard = Some(child);
        }
        Ok(())
    }

    /// Stops the running session gracefully (Discord quits with it).
    fn stop(&self) -> Result<(), String> {
        let result = self.cli_ok(&["stop"]).map(|_| ());
        if let Ok(mut guard) = self.engine.lock() {
            if let Some(mut child) = guard.take() {
                let deadline = Instant::now() + Duration::from_secs(10);
                while Instant::now() < deadline {
                    if !matches!(child.try_wait(), Ok(None)) {
                        return result;
                    }
                    thread::sleep(Duration::from_millis(200));
                }
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        result
    }

    fn uninstall(&self, purge: bool) -> Result<Value, String> {
        let _ = self.stop();
        let mut args = vec!["uninstall"];
        if purge {
            args.push("--purge");
        }
        self.cli_ok(&args)
    }
}

/// The most useful line of CLI output for an error message (skips blank lines and log noise).
fn last_meaningful_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .map(|l| l.trim_start_matches("Error:").trim().to_string())
}

/// The last ERROR/`Error:` line of the engine log, if any.
fn last_log_error(log: &Path) -> Option<String> {
    let file = File::open(log).ok()?;
    let lines: Vec<String> = BufReader::new(file).lines().map_while(Result::ok).collect();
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
