//! Dedicated STA UI thread managing the owned borderless WebView2 settings panel on Windows.
//!
//! Uses an owned `WS_POPUP` (`WS_EX_TOOLWINDOW`) window whose owner is Discord's `Zed::Window`
//! HWND so the WebView2 panel tracks Z-order cleanly above GPUI's `WS_EX_NOREDIRECTIONBITMAP`
//! DirectComposition surface without fighting DirectComposition child clipping.

#![cfg(windows)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicIsize, Ordering};
use std::sync::{mpsc, Once, OnceLock};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2Controller,
    ICoreWebView2Controller2, ICoreWebView2Environment, ICoreWebView2Settings3, COREWEBVIEW2_COLOR,
    COREWEBVIEW2_KEY_EVENT_KIND, COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN,
    COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
};
use webview2_com::{
    AcceleratorKeyPressedEventHandler, CoTaskMemPWSTR,
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    WebMessageReceivedEventHandler,
};
use windows::core::{w, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{ClientToScreen, CreateSolidBrush, ScreenToClient};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW, EnumWindows, GetClassNameW,
    GetClientRect, GetCursorPos, GetMessageW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, KillTimer, PostMessageW, RegisterClassW, SetForegroundWindow, SetTimer,
    SetWindowPos, SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx, CS_HREDRAW,
    CS_VREDRAW, EVENT_OBJECT_LOCATIONCHANGE, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND,
    EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART, HHOOK, MSG,
    SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, WH_GETMESSAGE, WINEVENT_OUTOFCONTEXT,
    WM_APP, WM_DESTROY, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONUP, WM_MOUSEMOVE, WM_SIZE, WM_TIMER,
    WNDCLASSW, WS_CLIPCHILDREN, WS_CLIPSIBLINGS, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::log_line;
use crate::sidebar_hook::{active_tab, last_voxcord_click_ms, now_ms, set_active_tab};

// Layout geometry constants (in DIPs, matching `native/macos/voxcord_settings.m`).
const VOX_CARD_W: f64 = 1400.0;
const VOX_SIDEBAR_FROM_RIM: f64 = 254.0;
const VOX_CARD_H_MARGIN: f64 = 45.0;
const VOX_CARD_VMARGIN_SLOPE: f64 = 0.095;
const VOX_CARD_VMARGIN_BASE: f64 = 50.0;

// Custom panel window messages
const WM_APP_DRAIN: u32 = WM_APP + 1;
const WM_APP_HIDE_NOW: u32 = WM_APP + 2;
const WM_APP_SIDEBAR_CLICK: u32 = WM_APP + 3;
const WM_APP_BACKDROP_CLICK: u32 = WM_APP + 4;
const WM_APP_SYNC_GEOM: u32 = WM_APP + 5;

// Timer IDs on the panel HWND
const TIMER_SYNC_ID: usize = 1;
const TIMER_NUDGE_ID: usize = 2;
const TIMER_CLICK_CHECK_ID: usize = 3;
const TIMER_SEND_ESC_ID: usize = 4;

// DWMWA_COLOR_NONE suppresses the default 1px light border on Windows 11 popups.
const DWMWA_COLOR_NONE: u32 = 0xFFFF_FFFE;

enum PanelCmd {
    ShowTab(i32),
    ScheduleNudge,
}

static PANEL_START_ONCE: Once = Once::new();
static CMD_TX: OnceLock<mpsc::Sender<PanelCmd>> = OnceLock::new();
static UI_BASE_URL: OnceLock<String> = OnceLock::new();

static PANEL_HWND: AtomicIsize = AtomicIsize::new(0);
static DISCORD_HWND: AtomicIsize = AtomicIsize::new(0);
static PANEL_VISIBLE: AtomicBool = AtomicBool::new(false);

// Cached modal/panel bounds in Discord client physical pixels (for the local WH_GETMESSAGE hook).
static MODAL_LEFT: AtomicI32 = AtomicI32::new(0);
static MODAL_TOP: AtomicI32 = AtomicI32::new(0);
static MODAL_RIGHT: AtomicI32 = AtomicI32::new(0);
static MODAL_BOTTOM: AtomicI32 = AtomicI32::new(0);
static PANEL_LEFT_CLIENT: AtomicI32 = AtomicI32::new(0);
static CLIENT_W_PX: AtomicI32 = AtomicI32::new(0);
static CLIENT_H_PX: AtomicI32 = AtomicI32::new(0);

static PENDING_CLICK_AT_MS: AtomicI64 = AtomicI64::new(0);
static PENDING_CLICK_IS_SIDEBAR: AtomicBool = AtomicBool::new(false);
static GETMSG_HOOK: AtomicIsize = AtomicIsize::new(0);

struct PanelState {
    panel_hwnd: HWND,
    discord_hwnd: HWND,
    controller: Option<ICoreWebView2Controller>,
    webview: Option<ICoreWebView2>,
    rx: mpsc::Receiver<PanelCmd>,
    should_be_visible: bool,
    loaded_once: bool,
    current_tab: i32,
    pending_tab: Option<i32>,
    last_screen_rect: RECT,
    win_event_hook: Option<HWINEVENTHOOK>,
    getmsg_hook: Option<HHOOK>,
}

thread_local! {
    static STATE: RefCell<Option<PanelState>> = const { RefCell::new(None) };
}

pub fn set_ui_base_url(url: String) {
    let _ = UI_BASE_URL.set(url);
}

fn ui_base_url() -> &'static str {
    UI_BASE_URL
        .get()
        .map(String::as_str)
        .unwrap_or("http://127.0.0.1:18445")
}

/// Lazily spawns the dedicated STA UI thread once (always called outside `DllMain`).
pub fn ensure_started() {
    PANEL_START_ONCE.call_once(|| {
        let (tx, rx) = mpsc::channel::<PanelCmd>();
        let _ = CMD_TX.set(tx);
        if let Err(err) = std::thread::Builder::new()
            .name("voxcord-panel-ui".into())
            .spawn(move || unsafe { run_panel_thread(rx) })
        {
            log_line(&format!("failed to spawn panel UI thread: {err}"));
        }
    });
}

pub fn show_tab(tab: i32) {
    ensure_started();
    send_cmd(PanelCmd::ShowTab(tab));
}

pub fn schedule_nudge() {
    ensure_started();
    send_cmd(PanelCmd::ScheduleNudge);
}

fn send_cmd(cmd: PanelCmd) {
    if let Some(tx) = CMD_TX.get() {
        let _ = tx.send(cmd);
    }
    let hwnd_raw = PANEL_HWND.load(Ordering::Acquire);
    if hwnd_raw != 0 {
        unsafe {
            let _ = PostMessageW(
                Some(HWND(hwnd_raw as *mut _)),
                WM_APP_DRAIN,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

fn tab_name(tab: i32) -> &'static str {
    match tab {
        2 => "plugins",
        3 => "themes",
        _ => "overview",
    }
}

fn webview2_user_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("dev.voxcord.Voxcord").join("webview2-data")
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Finds Discord Phoenix's main `Zed::Window` HWND in the current process.
unsafe fn find_discord_hwnd() -> Option<HWND> {
    struct SearchCtx {
        pid: u32,
        best_hwnd: HWND,
        best_area: i64,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> windows::core::BOOL {
        let ctx = &mut *(lparam.0 as *mut SearchCtx);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid != ctx.pid || !IsWindowVisible(hwnd).as_bool() {
            return true.into();
        }
        let mut cls = [0u16; 64];
        let len = GetClassNameW(hwnd, &mut cls);
        if len > 0 {
            let name = String::from_utf16_lossy(&cls[..len as usize]);
            if name == "Zed::Window" {
                let mut r = RECT::default();
                if GetClientRect(hwnd, &mut r).is_ok() {
                    let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
                    if area > ctx.best_area {
                        ctx.best_area = area;
                        ctx.best_hwnd = hwnd;
                    }
                }
            }
        }
        true.into()
    }

    let mut ctx = SearchCtx {
        pid: GetCurrentProcessId(),
        best_hwnd: HWND(ptr::null_mut()),
        best_area: -1,
    };
    let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut SearchCtx as isize));
    if ctx.best_hwnd.0.is_null() {
        None
    } else {
        Some(ctx.best_hwnd)
    }
}

/// Computes the settings modal rect and our panel's rect inside `discord_hwnd` client physical px.
unsafe fn compute_layout(discord_hwnd: HWND) -> Option<(RECT, RECT, RECT, i32, i32)> {
    let mut client = RECT::default();
    GetClientRect(discord_hwnd, &mut client).ok()?;
    let cw = client.right - client.left;
    let ch = client.bottom - client.top;
    if cw < 320 || ch < 240 {
        return None;
    }

    let dpi = GetDpiForWindow(discord_hwnd);
    let scale = if dpi > 0 { dpi as f64 / 96.0 } else { 1.0 };

    let win_w = cw as f64 / scale;
    let win_h = ch as f64 / scale;

    let mut card_w = VOX_CARD_W.min(win_w - 2.0 * VOX_CARD_H_MARGIN);
    if card_w < 400.0 {
        card_w = 400.0_f64.max(win_w - 16.0);
    }
    let card_left = (win_w - card_w) / 2.0;
    let card_right = card_left + card_w;

    let v_margin = (VOX_CARD_VMARGIN_SLOPE * win_h - VOX_CARD_VMARGIN_BASE).clamp(12.0, 110.0);
    let card_top = v_margin;
    let card_bot = (win_h - v_margin).max(card_top + 240.0);

    let mut sidebar_w = VOX_SIDEBAR_FROM_RIM;
    if sidebar_w > card_w * 0.42 {
        sidebar_w = card_w * 0.42;
    }
    let panel_left = card_left + sidebar_w;
    let panel_right = card_right.max(panel_left + 240.0);

    let modal_client = RECT {
        left: (card_left * scale).round() as i32,
        top: (card_top * scale).round() as i32,
        right: (card_right * scale).round() as i32,
        bottom: (card_bot * scale).round() as i32,
    };
    let panel_client = RECT {
        left: (panel_left * scale).round() as i32,
        top: (card_top * scale).round() as i32,
        right: (panel_right * scale).round() as i32,
        bottom: (card_bot * scale).round() as i32,
    };

    let mut tl = POINT {
        x: panel_client.left,
        y: panel_client.top,
    };
    let mut br = POINT {
        x: panel_client.right,
        y: panel_client.bottom,
    };
    let _ = ClientToScreen(discord_hwnd, &mut tl);
    let _ = ClientToScreen(discord_hwnd, &mut br);
    let panel_screen = RECT {
        left: tl.x,
        top: tl.y,
        right: br.x,
        bottom: br.y,
    };

    Some((modal_client, panel_client, panel_screen, cw, ch))
}

/// Nudges Discord's GPUI window with a brief synthetic `WM_MOUSEMOVE` off-card and back so the
/// sidebar selection highlight re-renders immediately without moving the real cursor.
unsafe fn nudge_sidebar_render(discord_hwnd: HWND) {
    if discord_hwnd.0.is_null() || !IsWindow(Some(discord_hwnd)).as_bool() {
        return;
    }
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_err() {
        return;
    }
    if !ScreenToClient(discord_hwnd, &mut pt).as_bool() {
        return;
    }
    let modal_l = MODAL_LEFT.load(Ordering::Relaxed);
    let away_x = if modal_l > 16 {
        (modal_l - 8).max(2)
    } else {
        (pt.x - 300).max(2)
    };
    let lparam_away = make_lparam_xy(away_x, pt.y);
    let lparam_real = make_lparam_xy(pt.x, pt.y);
    let _ = PostMessageW(Some(discord_hwnd), WM_MOUSEMOVE, WPARAM(0), lparam_away);
    let _ = PostMessageW(Some(discord_hwnd), WM_MOUSEMOVE, WPARAM(0), lparam_real);
}

#[inline]
fn make_lparam_xy(x: i32, y: i32) -> LPARAM {
    let lo = (x as i16 as u16) as usize;
    let hi = ((y as i16 as u16) as usize) << 16;
    LPARAM((lo | hi) as isize)
}

#[inline]
fn lparam_xy(lp: LPARAM) -> (i32, i32) {
    let v = lp.0 as u32;
    let x = (v & 0xFFFF) as i16 as i32;
    let y = ((v >> 16) & 0xFFFF) as i16 as i32;
    (x, y)
}

unsafe fn run_panel_thread(rx: mpsc::Receiver<PanelCmd>) {
    let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
    log_line(&format!("panel UI thread started (com_ok={com_ok})"));

    // Wait briefly for Discord's `Zed::Window` if not visible yet.
    let mut discord_hwnd = None;
    for _ in 0..40 {
        if let Some(h) = find_discord_hwnd() {
            discord_hwnd = Some(h);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let Some(discord_hwnd) = discord_hwnd else {
        log_line("panel UI thread: could not locate Zed::Window HWND");
        if com_ok {
            CoUninitialize();
        }
        return;
    };
    DISCORD_HWND.store(discord_hwnd.0 as isize, Ordering::Release);
    log_line(&format!(
        "located Discord Zed::Window HWND={:?}",
        discord_hwnd.0
    ));

    let hinstance = GetModuleHandleW(None)
        .map(|h| HINSTANCE(h.0))
        .unwrap_or_default();
    let bg_brush = CreateSolidBrush(COLORREF(0x001E_1B1A)); // #1a1b1e in BGR
    let cls = WNDCLASSW {
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(panel_wnd_proc),
        hInstance: hinstance,
        hbrBackground: bg_brush,
        lpszClassName: w!("VoxcordSettingsPanel"),
        ..Default::default()
    };
    RegisterClassW(&cls);

    let panel_hwnd = match CreateWindowExW(
        WS_EX_TOOLWINDOW,
        w!("VoxcordSettingsPanel"),
        w!("Voxcord Settings"),
        WS_POPUP | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
        0,
        0,
        640,
        480,
        Some(discord_hwnd),
        None,
        Some(hinstance),
        None,
    ) {
        Ok(h) => h,
        Err(err) => {
            log_line(&format!("CreateWindowExW for panel failed: {err}"));
            if com_ok {
                CoUninitialize();
            }
            return;
        }
    };

    // Rounded corners + no Win11 light border.
    let corner_pref = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(
        panel_hwnd,
        DWMWA_WINDOW_CORNER_PREFERENCE,
        &corner_pref as *const _ as *const _,
        std::mem::size_of_val(&corner_pref) as u32,
    );
    let no_border = DWMWA_COLOR_NONE;
    let _ = DwmSetWindowAttribute(
        panel_hwnd,
        DWMWA_BORDER_COLOR,
        &no_border as *const _ as *const _,
        std::mem::size_of_val(&no_border) as u32,
    );

    PANEL_HWND.store(panel_hwnd.0 as isize, Ordering::Release);

    // Install WinEvent hook for instant move/resize/minimize/foreground tracking on our process.
    let win_event_hook = SetWinEventHook(
        EVENT_SYSTEM_FOREGROUND,
        EVENT_OBJECT_LOCATIONCHANGE,
        None,
        Some(win_event_proc),
        GetCurrentProcessId(),
        0,
        WINEVENT_OUTOFCONTEXT,
    );
    let win_event_hook = if win_event_hook.0.is_null() {
        None
    } else {
        Some(win_event_hook)
    };

    // Install local in-process WH_GETMESSAGE hook on Discord's UI thread for ESC + sidebar clicks.
    let discord_tid = GetWindowThreadProcessId(discord_hwnd, None);
    let getmsg_hook = if discord_tid != 0 {
        match SetWindowsHookExW(WH_GETMESSAGE, Some(discord_getmsg_proc), None, discord_tid) {
            Ok(h) => {
                GETMSG_HOOK.store(h.0 as isize, Ordering::Release);
                log_line(&format!(
                    "installed local WH_GETMESSAGE hook on Discord UI tid={discord_tid}"
                ));
                Some(h)
            }
            Err(err) => {
                log_line(&format!("WH_GETMESSAGE hook failed (non-fatal): {err}"));
                None
            }
        }
    } else {
        None
    };

    STATE.with(|cell| {
        *cell.borrow_mut() = Some(PanelState {
            panel_hwnd,
            discord_hwnd,
            controller: None,
            webview: None,
            rx,
            should_be_visible: false,
            loaded_once: false,
            current_tab: 0,
            pending_tab: None,
            last_screen_rect: RECT::default(),
            win_event_hook,
            getmsg_hook,
        });
    });

    // Periodic 50ms fallback sync timer (tracks minimize, visibility, geometry).
    SetTimer(Some(panel_hwnd), TIMER_SYNC_ID, 50, None);

    // Start async Edge WebView2 environment & controller creation.
    init_webview2(panel_hwnd);

    // Drain any commands queued before PANEL_HWND was published.
    let _ = PostMessageW(Some(panel_hwnd), WM_APP_DRAIN, WPARAM(0), LPARAM(0));

    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }

    // Cleanup hooks on exit.
    STATE.with(|cell| {
        if let Some(mut st) = cell.borrow_mut().take() {
            if let Some(h) = st.getmsg_hook.take() {
                GETMSG_HOOK.store(0, Ordering::Release);
                let _ = UnhookWindowsHookEx(h);
            }
            if let Some(h) = st.win_event_hook.take() {
                let _ = UnhookWinEvent(h);
            }
            if let Some(ctrl) = st.controller.take() {
                let _ = ctrl.Close();
            }
        }
    });

    if com_ok {
        CoUninitialize();
    }
}

unsafe fn init_webview2(panel_hwnd: HWND) {
    let data_dir = webview2_user_data_dir();
    let _ = std::fs::create_dir_all(&data_dir);
    let data_dir_str = data_dir.to_string_lossy().into_owned();
    let wide_dir = to_wide_nul(&data_dir_str);

    let env_handler = CreateCoreWebView2EnvironmentCompletedHandler::create(Box::new(
        move |hr, env_opt: Option<ICoreWebView2Environment>| {
            if let Err(err) = hr {
                log_line(&format!("WebView2 environment creation failed: {err}"));
                return Ok(());
            }
            let Some(env) = env_opt else {
                log_line("WebView2 environment was NULL");
                return Ok(());
            };
            let ctrl_handler = CreateCoreWebView2ControllerCompletedHandler::create(Box::new(
                move |hr, ctrl_opt: Option<ICoreWebView2Controller>| {
                    if let Err(err) = hr {
                        log_line(&format!("WebView2 controller creation failed: {err}"));
                        return Ok(());
                    }
                    let Some(controller) = ctrl_opt else {
                        log_line("WebView2 controller was NULL");
                        return Ok(());
                    };
                    on_webview2_ready(panel_hwnd, controller);
                    Ok(())
                },
            ));
            if let Err(err) = env.CreateCoreWebView2Controller(panel_hwnd, &ctrl_handler) {
                log_line(&format!("CreateCoreWebView2Controller call failed: {err}"));
            }
            Ok(())
        },
    ));

    if let Err(err) = CreateCoreWebView2EnvironmentWithOptions(
        PCWSTR::null(),
        PCWSTR(wide_dir.as_ptr()),
        None,
        &env_handler,
    ) {
        log_line(&format!(
            "CreateCoreWebView2EnvironmentWithOptions failed: {err}"
        ));
    }
}

unsafe fn on_webview2_ready(panel_hwnd: HWND, controller: ICoreWebView2Controller) {
    // Match Discord's #1a1b1e settings background before HTML paints.
    if let Ok(ctrl2) = controller.cast::<ICoreWebView2Controller2>() {
        let _ = ctrl2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR {
            A: 255,
            R: 0x1a,
            G: 0x1b,
            B: 0x1e,
        });
    }

    let webview = match controller.CoreWebView2() {
        Ok(wv) => wv,
        Err(err) => {
            log_line(&format!("controller.CoreWebView2() failed: {err}"));
            return;
        }
    };

    // Disable browser chrome: context menu, DevTools, status bar, zoom, browser accelerator keys.
    if let Ok(settings) = webview.Settings() {
        let _ = settings.SetAreDefaultContextMenusEnabled(false);
        let _ = settings.SetAreDevToolsEnabled(false);
        let _ = settings.SetIsStatusBarEnabled(false);
        let _ = settings.SetIsZoomControlEnabled(false);
        if let Ok(s3) = settings.cast::<ICoreWebView2Settings3>() {
            let _ = s3.SetAreBrowserAcceleratorKeysEnabled(false);
        }
    }

    // Handle `window.chrome.webview.postMessage('close')` from dashboard.html's X button.
    let mut msg_token = 0i64;
    let msg_handler = WebMessageReceivedEventHandler::create(Box::new(move |_sender, args_opt| {
        if let Some(args) = args_opt {
            let mut raw = PWSTR(ptr::null_mut());
            let matched_close = if args.TryGetWebMessageAsString(&mut raw).is_ok() {
                let text = CoTaskMemPWSTR::from(raw).to_string();
                text == "close"
            } else if args.WebMessageAsJson(&mut raw).is_ok() {
                let text = CoTaskMemPWSTR::from(raw).to_string();
                text == "\"close\"" || text == "close"
            } else {
                false
            };
            if matched_close {
                close_settings_from_panel();
            }
        }
        Ok(())
    }));
    let _ = webview.add_WebMessageReceived(&msg_handler, &mut msg_token);

    // Handle ESC pressed while WebView2 holds keyboard focus.
    let mut accel_token = 0i64;
    let accel_handler =
        AcceleratorKeyPressedEventHandler::create(Box::new(move |_sender, args_opt| {
            if let Some(args) = args_opt {
                let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
                let mut vk = 0u32;
                if args.KeyEventKind(&mut kind).is_ok()
                    && args.VirtualKey(&mut vk).is_ok()
                    && (kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                        || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN)
                    && vk == VK_ESCAPE.0 as u32
                {
                    let _ = args.SetHandled(true);
                    close_settings_from_panel();
                }
            }
            Ok(())
        }));
    let _ = controller.add_AcceleratorKeyPressed(&accel_handler, &mut accel_token);

    let mut client = RECT::default();
    let _ = GetClientRect(panel_hwnd, &mut client);
    let _ = controller.SetBounds(client);
    let _ = controller.SetIsVisible(false);

    log_line("Edge WebView2 controller ready");

    let mut pending = None;
    STATE.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                st.controller = Some(controller);
                st.webview = Some(webview);
                pending = st.pending_tab.take();
            }
        }
    });
    if let Some(tab) = pending {
        apply_show_tab(tab);
    }
}

unsafe fn apply_show_tab(tab: i32) {
    let mut nav_info: Option<(ICoreWebView2, String, bool)> = None;
    let mut ctrl_clone: Option<ICoreWebView2Controller> = None;
    let mut panel_hwnd = HWND(ptr::null_mut());

    STATE.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                st.should_be_visible = true;
                panel_hwnd = st.panel_hwnd;
                ctrl_clone = st.controller.clone();
                let name = tab_name(tab);
                if let Some(ref webview) = st.webview {
                    if !st.loaded_once {
                        st.loaded_once = true;
                        let url = format!("{}/?embedded=1&tab={name}", ui_base_url());
                        nav_info = Some((webview.clone(), url, true));
                    } else if st.current_tab != tab {
                        let js =
                            format!("if (window.voxcordSetTab) window.voxcordSetTab('{name}');");
                        nav_info = Some((webview.clone(), js, false));
                    }
                    st.current_tab = tab;
                } else {
                    st.pending_tab = Some(tab);
                    st.current_tab = tab;
                }
            }
        }
    });

    sync_geometry(true);

    if let Some((webview, payload, is_nav)) = nav_info {
        let wide = to_wide_nul(&payload);
        if is_nav {
            if let Err(err) = webview.Navigate(PCWSTR(wide.as_ptr())) {
                log_line(&format!("WebView2 Navigate failed: {err}"));
            } else {
                log_line(&format!("WebView2 navigated to {payload}"));
            }
        } else {
            let _ = webview.ExecuteScript(PCWSTR(wide.as_ptr()), None);
        }
    }

    if let Some(ctrl) = ctrl_clone {
        let _ = ctrl.SetIsVisible(true);
    }
    if !panel_hwnd.0.is_null() {
        let _ = ShowWindow(panel_hwnd, SW_SHOWNOACTIVATE);
    }
    PANEL_VISIBLE.store(true, Ordering::Release);
}

unsafe fn apply_hide_panel() {
    let mut ctrl_clone: Option<ICoreWebView2Controller> = None;
    let mut panel_hwnd = HWND(ptr::null_mut());

    STATE.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                st.should_be_visible = false;
                panel_hwnd = st.panel_hwnd;
                ctrl_clone = st.controller.clone();
            }
        }
    });

    PANEL_VISIBLE.store(false, Ordering::Release);
    if let Some(ctrl) = ctrl_clone {
        let _ = ctrl.SetIsVisible(false);
    }
    if !panel_hwnd.0.is_null() {
        let _ = ShowWindow(panel_hwnd, SW_HIDE);
    }
}

unsafe fn close_settings_from_panel() {
    log_line("panel close requested -> hiding panel and forwarding VK_ESCAPE to Discord");
    set_active_tab(0);
    apply_hide_panel();
    let mut discord_hwnd = HWND(ptr::null_mut());
    let mut panel_hwnd = HWND(ptr::null_mut());
    STATE.with(|cell| {
        if let Ok(guard) = cell.try_borrow() {
            if let Some(st) = guard.as_ref() {
                discord_hwnd = st.discord_hwnd;
                panel_hwnd = st.panel_hwnd;
            }
        }
    });
    if !discord_hwnd.0.is_null() {
        let _ = SetForegroundWindow(discord_hwnd);
    }
    if !panel_hwnd.0.is_null() {
        SetTimer(Some(panel_hwnd), TIMER_SEND_ESC_ID, 40, None);
    }
}

unsafe fn sync_geometry(force: bool) {
    let mut discord_hwnd = HWND(ptr::null_mut());
    let mut panel_hwnd = HWND(ptr::null_mut());
    let mut last_rect = RECT::default();
    let mut ctrl_clone: Option<ICoreWebView2Controller> = None;
    let mut should_show = false;

    STATE.with(|cell| {
        if let Ok(guard) = cell.try_borrow() {
            if let Some(st) = guard.as_ref() {
                should_show = st.should_be_visible;
                discord_hwnd = st.discord_hwnd;
                panel_hwnd = st.panel_hwnd;
                last_rect = st.last_screen_rect;
                ctrl_clone = st.controller.clone();
            }
        }
    });

    if !should_show || panel_hwnd.0.is_null() {
        return;
    }
    if !IsWindow(Some(discord_hwnd)).as_bool() {
        if let Some(h) = find_discord_hwnd() {
            discord_hwnd = h;
            DISCORD_HWND.store(h.0 as isize, Ordering::Release);
            STATE.with(|cell| {
                if let Ok(mut guard) = cell.try_borrow_mut() {
                    if let Some(st) = guard.as_mut() {
                        st.discord_hwnd = h;
                    }
                }
            });
        } else {
            apply_hide_panel();
            return;
        }
    }
    if !IsWindowVisible(discord_hwnd).as_bool() || IsIconic(discord_hwnd).as_bool() {
        set_active_tab(0);
        apply_hide_panel();
        return;
    }

    let Some((modal_c, panel_c, panel_s, cw, ch)) = compute_layout(discord_hwnd) else {
        return;
    };

    MODAL_LEFT.store(modal_c.left, Ordering::Relaxed);
    MODAL_TOP.store(modal_c.top, Ordering::Relaxed);
    MODAL_RIGHT.store(modal_c.right, Ordering::Relaxed);
    MODAL_BOTTOM.store(modal_c.bottom, Ordering::Relaxed);
    PANEL_LEFT_CLIENT.store(panel_c.left, Ordering::Relaxed);
    CLIENT_W_PX.store(cw, Ordering::Relaxed);
    CLIENT_H_PX.store(ch, Ordering::Relaxed);

    let changed = force
        || last_rect.left != panel_s.left
        || last_rect.top != panel_s.top
        || last_rect.right != panel_s.right
        || last_rect.bottom != panel_s.bottom;

    if changed {
        STATE.with(|cell| {
            if let Ok(mut guard) = cell.try_borrow_mut() {
                if let Some(st) = guard.as_mut() {
                    st.last_screen_rect = panel_s;
                }
            }
        });
        let w = (panel_s.right - panel_s.left).max(240);
        let h = (panel_s.bottom - panel_s.top).max(240);
        let _ = SetWindowPos(
            panel_hwnd,
            None,
            panel_s.left,
            panel_s.top,
            w,
            h,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
        if let Some(ctrl) = ctrl_clone {
            let _ = ctrl.SetBounds(RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            });
        }
    }

    if !IsWindowVisible(panel_hwnd).as_bool() {
        let _ = ShowWindow(panel_hwnd, SW_SHOWNOACTIVATE);
    }
}

unsafe fn drain_commands() {
    let mut cmds = Vec::new();
    let mut panel_hwnd = HWND(ptr::null_mut());
    STATE.with(|cell| {
        if let Ok(mut guard) = cell.try_borrow_mut() {
            if let Some(st) = guard.as_mut() {
                panel_hwnd = st.panel_hwnd;
                while let Ok(cmd) = st.rx.try_recv() {
                    cmds.push(cmd);
                }
            }
        }
    });

    for cmd in cmds {
        match cmd {
            PanelCmd::ShowTab(tab) => apply_show_tab(tab),
            PanelCmd::ScheduleNudge => {
                if !panel_hwnd.0.is_null() {
                    SetTimer(Some(panel_hwnd), TIMER_NUDGE_ID, 20, None);
                }
            }
        }
    }
}

unsafe extern "system" fn win_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    let target = DISCORD_HWND.load(Ordering::Relaxed);
    if target == 0 || hwnd.0 as isize != target {
        return;
    }
    if !PANEL_VISIBLE.load(Ordering::Relaxed) {
        return;
    }
    match event {
        EVENT_OBJECT_LOCATIONCHANGE
        | EVENT_SYSTEM_MOVESIZESTART
        | EVENT_SYSTEM_MOVESIZEEND
        | EVENT_SYSTEM_MINIMIZESTART
        | EVENT_SYSTEM_MINIMIZEEND
        | EVENT_SYSTEM_FOREGROUND => {
            let panel = PANEL_HWND.load(Ordering::Relaxed);
            if panel != 0 {
                let _ = PostMessageW(
                    Some(HWND(panel as *mut _)),
                    WM_APP_SYNC_GEOM,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
        _ => {}
    }
}

/// Local in-process `WH_GETMESSAGE` hook on Discord's UI thread.
/// Detects `VK_ESCAPE` and clicks in Discord's sidebar or dimmed backdrop while the panel is open.
unsafe extern "system" fn discord_getmsg_proc(
    code: i32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if code >= 0 && PANEL_VISIBLE.load(Ordering::Relaxed) {
        let msg = &*(lparam.0 as *const MSG);
        let d_hwnd = DISCORD_HWND.load(Ordering::Relaxed);
        let p_hwnd = PANEL_HWND.load(Ordering::Relaxed);
        if p_hwnd != 0 && (msg.hwnd.0 as isize == d_hwnd || d_hwnd == 0) {
            if msg.message == WM_KEYDOWN && msg.wParam.0 == VK_ESCAPE.0 as usize {
                set_active_tab(0);
                let _ = PostMessageW(
                    Some(HWND(p_hwnd as *mut _)),
                    WM_APP_HIDE_NOW,
                    WPARAM(0),
                    LPARAM(0),
                );
            } else if msg.message == WM_LBUTTONUP && msg.hwnd.0 as isize == d_hwnd {
                let (x, y) = lparam_xy(msg.lParam);
                let ml = MODAL_LEFT.load(Ordering::Relaxed);
                let mt = MODAL_TOP.load(Ordering::Relaxed);
                let mr = MODAL_RIGHT.load(Ordering::Relaxed);
                let mb = MODAL_BOTTOM.load(Ordering::Relaxed);
                let pl = PANEL_LEFT_CLIENT.load(Ordering::Relaxed);
                let cw = CLIENT_W_PX.load(Ordering::Relaxed);
                let ch = CLIENT_H_PX.load(Ordering::Relaxed);

                let inside_modal = x >= ml && x <= mr && y >= mt && y <= mb;
                let sidebar_click = inside_modal && x < pl - 4;
                // Exclude title bar & window resize border so dragging/resizing never hides panel.
                let backdrop_click =
                    !inside_modal && y > 40 && x > 12 && x < cw - 12 && y < ch - 12;

                if sidebar_click || backdrop_click {
                    PENDING_CLICK_AT_MS.store(now_ms(), Ordering::SeqCst);
                    PENDING_CLICK_IS_SIDEBAR.store(sidebar_click, Ordering::SeqCst);
                    let kind_msg = if sidebar_click {
                        WM_APP_SIDEBAR_CLICK
                    } else {
                        WM_APP_BACKDROP_CLICK
                    };
                    let _ = PostMessageW(
                        Some(HWND(p_hwnd as *mut _)),
                        kind_msg,
                        WPARAM(VK_LBUTTON.0 as usize),
                        LPARAM(0),
                    );
                }
            }
        }
    }

    let hook = GETMSG_HOOK.load(Ordering::Relaxed);
    let hhook = if hook != 0 {
        Some(HHOOK(hook as *mut _))
    } else {
        None
    };
    CallNextHookEx(hhook, code, wparam, lparam)
}

unsafe extern "system" fn panel_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_APP_DRAIN => {
            drain_commands();
            LRESULT(0)
        }
        WM_APP_HIDE_NOW => {
            apply_hide_panel();
            LRESULT(0)
        }
        WM_APP_SIDEBAR_CLICK | WM_APP_BACKDROP_CLICK => {
            // Wait 70ms so if the click landed on a Voxcord sidebar row, `voxcord_row_clicked`
            // updates `last_voxcord_click_ms()` before we decide whether to hide.
            SetTimer(Some(hwnd), TIMER_CLICK_CHECK_ID, 70, None);
            LRESULT(0)
        }
        WM_APP_SYNC_GEOM => {
            sync_geometry(false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == VK_ESCAPE.0 as usize {
                close_settings_from_panel();
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        WM_SIZE => {
            let mut client = RECT::default();
            if GetClientRect(hwnd, &mut client).is_ok() {
                let mut ctrl_clone = None;
                STATE.with(|cell| {
                    if let Ok(guard) = cell.try_borrow() {
                        if let Some(st) = guard.as_ref() {
                            ctrl_clone = st.controller.clone();
                        }
                    }
                });
                if let Some(ctrl) = ctrl_clone {
                    let _ = ctrl.SetBounds(client);
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            match wparam.0 {
                TIMER_SYNC_ID => {
                    drain_commands();
                    sync_geometry(false);
                }
                TIMER_NUDGE_ID => {
                    let _ = KillTimer(Some(hwnd), TIMER_NUDGE_ID);
                    let d = DISCORD_HWND.load(Ordering::Relaxed);
                    if d != 0 {
                        nudge_sidebar_render(HWND(d as *mut _));
                    }
                }
                TIMER_CLICK_CHECK_ID => {
                    let _ = KillTimer(Some(hwnd), TIMER_CLICK_CHECK_ID);
                    let click_at = PENDING_CLICK_AT_MS.load(Ordering::SeqCst);
                    let is_sidebar = PENDING_CLICK_IS_SIDEBAR.load(Ordering::SeqCst);
                    if last_voxcord_click_ms() < click_at - 10 && active_tab() != 0 {
                        set_active_tab(0);
                        apply_hide_panel();
                        if is_sidebar {
                            let d = DISCORD_HWND.load(Ordering::Relaxed);
                            if d != 0 {
                                nudge_sidebar_render(HWND(d as *mut _));
                            }
                        }
                    }
                }
                TIMER_SEND_ESC_ID => {
                    let _ = KillTimer(Some(hwnd), TIMER_SEND_ESC_ID);
                    let d = DISCORD_HWND.load(Ordering::Relaxed);
                    if d != 0 {
                        let d_hwnd = HWND(d as *mut _);
                        // Hardware scan code 0x01 for Escape: down (repeat=1), up (prev=1, trans=1).
                        let _ = PostMessageW(
                            Some(d_hwnd),
                            WM_KEYDOWN,
                            WPARAM(VK_ESCAPE.0 as usize),
                            LPARAM(0x0001_0001),
                        );
                        let _ = PostMessageW(
                            Some(d_hwnd),
                            WM_KEYUP,
                            WPARAM(VK_ESCAPE.0 as usize),
                            LPARAM(0xC001_0001u32 as isize),
                        );
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PANEL_HWND.store(0, Ordering::Release);
            PANEL_VISIBLE.store(false, Ordering::Release);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
