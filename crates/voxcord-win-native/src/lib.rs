//! Windows x64 native integration crate for Voxcord (`voxcord_win_native.dll` + `rlib`).
//!
//! - `pe_scan`: cross-platform dynamic PE64 scanner (zero hardcoded RVAs).
//! - `loader`: suspended-process `LoadLibraryW` injector for `voxcord-launcher`.
//! - `theme_patch`: in-memory `.rdata` Mana JSON catalog patcher (never touches `Discord.exe` on disk).
//! - `sidebar_hook`: x86-64 detour on `Vec<SidebarListEntry>::push` + double-highlight collapse.
//! - `panel`: dedicated STA UI thread hosting Edge WebView2 inside an owned borderless `WS_POPUP`.

pub mod loader;
pub mod pe_scan;

#[cfg(windows)]
pub mod panel;
#[cfg(windows)]
pub mod sidebar_hook;
#[cfg(windows)]
pub mod theme_patch;

#[cfg(windows)]
pub(crate) fn log_line(msg: &str) {
    use std::fs::OpenOptions;
    use std::io::Write;
    let path = std::env::temp_dir().join("voxcord-native.log");
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[voxcord-native pid={}] {msg}", std::process::id());
    }
}

#[cfg(windows)]
mod dll_entry {
    use std::ffi::c_void;
    use std::path::Path;

    use windows::core::BOOL;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{
        DisableThreadLibraryCalls, GetModuleFileNameW, GetModuleHandleW,
    };
    use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

    use crate::{log_line, panel, sidebar_hook, theme_patch};

    fn parse_u64_env(name: &str) -> Option<u64> {
        let raw = std::env::var(name).ok()?;
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            u64::from_str_radix(hex, 16).ok()
        } else {
            s.parse::<u64>().ok()
        }
    }

    unsafe fn current_exe_is_discord() -> bool {
        let mut buf = [0u16; 1024];
        let len = GetModuleFileNameW(None, &mut buf) as usize;
        if len == 0 || len >= buf.len() {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..len]);
        let base = path.rsplit(['\\', '/']).next().unwrap_or(&path);
        base.eq_ignore_ascii_case("Discord.exe")
    }

    unsafe fn init_in_discord() {
        if !current_exe_is_discord() {
            return;
        }

        let image_base = match GetModuleHandleW(None) {
            Ok(h) => h.0 as usize,
            Err(err) => {
                log_line(&format!("GetModuleHandleW(None) failed: {err}"));
                return;
            }
        };

        log_line(&format!(
            "attached to Discord.exe (image_base=0x{image_base:x})"
        ));

        if let Ok(ui_url) = std::env::var("VOXCORD_UI_URL") {
            let trimmed = ui_url.trim();
            if !trimmed.is_empty() {
                panel::set_ui_base_url(trimmed.to_string());
            }
        }

        // 1. In-memory Mana theme patch (before main() parses the embedded JSON catalog!).
        if let Ok(theme_path) = std::env::var("VOXCORD_THEME_PATH") {
            let trimmed = theme_path.trim();
            if !trimmed.is_empty() {
                let catalog_rva = parse_u64_env("VOXCORD_CATALOG_RVA").unwrap_or(0);
                let catalog_len = parse_u64_env("VOXCORD_CATALOG_LEN").map(|v| v as usize);
                let single = std::env::var("VOXCORD_THEME_SINGLE_VARIANT")
                    .ok()
                    .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
                if catalog_rva != 0 {
                    match theme_patch::apply_in_memory_theme_patch(
                        image_base,
                        catalog_rva,
                        catalog_len,
                        Path::new(trimmed),
                        !single,
                    ) {
                        Ok(report) => {
                            log_line(&format!(
                                "patched Mana theme in RAM: {} color slots across {:?} (catalog_rva=0x{:x}, len={})",
                                report.tokens_patched,
                                report.target_themes,
                                catalog_rva,
                                report.catalog_len
                            ));
                        }
                        Err(err) => {
                            log_line(&format!("in-memory Mana theme patch failed: {err:#}"));
                        }
                    }
                } else {
                    log_line("VOXCORD_THEME_PATH set but VOXCORD_CATALOG_RVA missing; skipping theme patch");
                }
            }
        }

        // 2. Install live `Vec<SidebarListEntry>::push` hook.
        if let Some(push_rva) = parse_u64_env("VOXCORD_PUSH_RVA").filter(|&r| r != 0) {
            let drop_rva = parse_u64_env("VOXCORD_DROP_RVA").filter(|&r| r != 0);
            if let Err(err) = sidebar_hook::install_push_hook(image_base, push_rva, drop_rva) {
                log_line(&format!("sidebar hook install failed: {err:#}"));
            }
        } else {
            log_line("VOXCORD_PUSH_RVA not set; skipping sidebar hook");
        }
    }

    #[no_mangle]
    pub unsafe extern "system" fn DllMain(
        hinst: HMODULE,
        reason: u32,
        _reserved: *mut c_void,
    ) -> BOOL {
        if reason == DLL_PROCESS_ATTACH {
            let _ = DisableThreadLibraryCalls(hinst);
            // Catch panics across FFI boundary so DllMain never unwinds into the Windows loader.
            let _ = std::panic::catch_unwind(|| {
                init_in_discord();
            });
        }
        BOOL(1)
    }
}
