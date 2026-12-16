//! Voxcord desktop app: a small window (plus a menu-bar / tray icon) that sets Voxcord up and
//! starts Discord with Voxcord in one click.
//!
//! The app holds no Voxcord logic itself. It drives the bundled `voxcord` command-line tool
//! (shipped next to it): `doctor --json` for the health summary, `ca install` for the one-time
//! certificate setup, `run --themed` as the long-running engine, `status`/`stop`/`uninstall`.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(any(target_os = "macos", windows))]
mod app;

#[cfg(any(target_os = "macos", windows))]
fn main() {
    app::run();
}

#[cfg(not(any(target_os = "macos", windows)))]
fn main() {
    eprintln!(
        "The Voxcord app is available for macOS and Windows. On this platform use the `voxcord` command-line tool."
    );
    std::process::exit(1);
}
