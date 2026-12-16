//! Voxcord desktop app.
//!
//! - `voxcord-app` opens the Voxcord window (installer-style): **Patch Discord**, **Repair**,
//!   **Remove** and live status.
//!   Once Discord is patched, opening the app starts Discord with Voxcord right away (the window
//!   only opens when something needs attention or Discord already runs).
//! - `voxcord-app --background` is the invisible background service registered by "Patch Discord":
//!   it starts Discord with Voxcord on request and installs updates.
//! - `voxcord-app --window` always opens the window (after installs and updates).
//! - `voxcord-app --start-discord` starts Discord with Voxcord (optional login entry).
//! - `voxcord-app --remove` / `--stop-service` / `--restart-service` are used by the Windows
//!   installer (uninstall, before and after an update).
//!
//! The app holds no Voxcord logic itself; it drives the bundled `voxcord` command-line tool
//! (`doctor --json`, `ca install`, `run --themed`, `status`, `uninstall`).

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(any(target_os = "macos", windows))]
mod agent;
#[cfg(any(target_os = "macos", windows))]
mod app;
#[cfg(any(target_os = "macos", windows))]
mod engine;
#[cfg(any(target_os = "macos", windows))]
mod patch;
#[cfg(any(target_os = "macos", windows))]
mod settings;
#[cfg(any(target_os = "macos", windows))]
mod update;
#[cfg(any(windows, test))]
mod win_integration;

#[cfg(any(target_os = "macos", windows))]
fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--background") => agent::run(),
        Some("--start-discord") => app::start_discord_at_login(),
        Some("--launch-discord") => app::launch_from_discord_shortcut(),
        Some("--remove") => {
            if let Err(err) = patch::remove() {
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
        Some("--stop-service") => patch::stop_agent(),
        Some("--restart-service") => {
            if let Err(err) = patch::restart_if_installed() {
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
        Some("--window") => app::run(true),
        _ => app::run(false),
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn main() {
    eprintln!(
        "The Voxcord app is available for macOS and Windows. On this platform use the `voxcord` command-line tool."
    );
    std::process::exit(1);
}
