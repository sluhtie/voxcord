//! Voxcord desktop app.
//!
//! - `voxcord-app` opens the Voxcord window (installer-style): **Patch Discord**, **Repair**,
//!   **Remove** and live status.
//! - `voxcord-app --background` is the invisible background service registered by "Patch Discord":
//!   it makes every normal Discord start a Voxcord start.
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

#[cfg(any(target_os = "macos", windows))]
fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--background") => agent::run(),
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
        _ => app::run(),
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
fn main() {
    eprintln!(
        "The Voxcord app is available for macOS and Windows. On this platform use the `voxcord` command-line tool."
    );
    std::process::exit(1);
}
