//! Voxcord CLI & zero-patch launcher for Discord Phoenix (macOS & Windows).

mod discovery;
#[cfg(target_os = "macos")]
mod macos_native;
mod paths;
#[cfg(target_os = "windows")]
mod windows_native;

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use serde_json::{json, Value};
use tokio::process::Command;
use tracing_subscriber::EnvFilter;

use voxcord_core::{start_ipc_server, IpcClient, IpcHandler, SafeModeGuard, VoxcordConfig};
use voxcord_js::{discover_plugins, PluginRuntime, RuntimeConfig};
use voxcord_net::{start_proxy, LocalCa, NoTrackConfig, ProxyConfig, ProxyMetrics};
use voxcord_state::{StateConfig, StateMirror};
#[cfg(target_os = "macos")]
use voxcord_theme::patch_mana_catalog_in_bytes;
use voxcord_theme::{discover_themes, import_css_theme, ThemeDocument};
use voxcord_ui::{start_ui_server, UiConfig};

use crate::discovery::discover_phoenix;
use crate::paths::VoxcordPaths;

#[derive(Parser)]
#[command(
    name = "voxcord",
    version,
    about = "Open-source client mod for Discord Phoenix (Rust & GPUI)"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Inspect local Discord Phoenix install, CA status, config, and discovered plugins.
    Doctor {
        /// Discord release channel: stable, ptb, or canary.
        #[arg(long, default_value = "stable")]
        channel: String,
        /// Optional custom plugins directory.
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// Query a live running Voxcord session over authenticated local IPC.
    Status,
    /// Manage Voxcord's persistent `config.toml`.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Manage Voxcord's per-machine local TLS CA for Layer 1 proxy mode.
    Ca {
        #[command(subcommand)]
        action: CaAction,
    },
    /// List, enable, or disable plugins.
    Plugins {
        #[command(subcommand)]
        action: Option<PluginAction>,
        /// Optional custom plugins directory (used when listing).
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// Validate Voxcord TOML themes or import Vencord/BetterDiscord `.theme.css` files.
    Themes {
        #[command(subcommand)]
        action: ThemeAction,
    },
    /// Start the Voxcord Layer 1 proxy + QuickJS plugin runtime + IPC and launch Discord Phoenix.
    Run {
        /// Discord release channel: stable, ptb, or canary (defaults to config.toml).
        #[arg(long)]
        channel: Option<String>,
        /// Loopback port for the local TLS proxy (defaults to config.toml).
        #[arg(long)]
        port: Option<u16>,
        /// Optional custom plugins directory (defaults to local repo ./plugins if present, else data dir).
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
        /// Run only the proxy + plugin runtime + IPC without spawning Discord Phoenix.
        #[arg(long)]
        no_launch: bool,
        /// Disable NoTrack telemetry blocking (enabled by default).
        #[arg(long)]
        disable_notrack: bool,
        /// Launch with native theming & in-Discord Voxcord settings (macOS APFS clone / Windows in-memory DLL).
        #[arg(long)]
        themed: bool,
        /// Override path to the Discord Phoenix executable.
        #[arg(long)]
        phoenix_bin: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum ConfigAction {
    /// Write default `config.toml` if it does not exist yet.
    Init,
    /// Print the active `config.toml` configuration.
    Show,
}

#[derive(Subcommand)]
enum CaAction {
    /// Generate a unique per-machine local ECDSA P-256 CA (if missing) and print trust instructions.
    Init,
    /// Print the exact path to the local CA certificate.
    Path,
}

#[derive(Subcommand)]
enum PluginAction {
    /// List discovered plugins, status, and requested capabilities.
    List {
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// Enable a plugin by ID in `config.toml` (and live over IPC if running).
    Enable { id: String },
    /// Disable a plugin by ID in `config.toml` (and live over IPC if running).
    Disable { id: String },
}

#[derive(Subcommand)]
enum ThemeAction {
    /// List available Voxcord TOML themes from ./themes and your user themes directory.
    List,
    /// Select the active theme ID in `config.toml`.
    Use { id: String },
    /// Apply a Mana TOML theme (macOS isolated APFS clone or Windows in-memory patch; never modifies original Discord).
    Apply {
        /// Theme ID or path to a `.toml` file (defaults to `active_theme` in `config.toml`).
        theme: Option<String>,
        /// Discord release channel: stable, ptb, or canary.
        #[arg(long, default_value = "stable")]
        channel: String,
        /// Only patch the exact `meta.base` variant instead of all dark presets.
        #[arg(long)]
        single_variant: bool,
    },
    /// Validate a Voxcord `.toml` theme file and report resolved Mana token count.
    Validate { file: PathBuf },
    /// Import a Vencord / BetterDiscord `.theme.css` file into a Voxcord `.toml` theme.
    Import {
        css_file: PathBuf,
        /// Optional output path (prints TOML to stdout if omitted).
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

enum PhoenixControl {
    Restart { themed: bool },
}

struct LauncherIpcHandler {
    proxy_addr: String,
    safe_mode: bool,
    notrack_enabled: bool,
    metrics: Arc<ProxyMetrics>,
    state: StateMirror,
    runtime: PluginRuntime,
    paths: VoxcordPaths,
    channel: String,
    phoenix_ctrl: Option<tokio::sync::mpsc::UnboundedSender<PhoenixControl>>,
    apply_lock: Arc<Mutex<()>>,
}

impl IpcHandler for LauncherIpcHandler {
    fn handle(&self, method: &str, params: Value) -> Result<Value, (i64, String)> {
        match method {
            "voxcord.status" => Ok(json!({
                "version": env!("CARGO_PKG_VERSION"),
                "proxy": self.proxy_addr,
                "safe_mode": self.safe_mode,
                "notrack_enabled": self.notrack_enabled,
                "plugins_loaded": self.runtime.list_plugins().len(),
                "state": self.state.stats(),
                "metrics": {
                    "connections_total": self.metrics.connections_total.load(Ordering::Relaxed),
                    "notrack_blocked": self.metrics.notrack_blocked.load(Ordering::Relaxed),
                    "http_intercepted": self.metrics.http_intercepted.load(Ordering::Relaxed),
                    "gateway_events_seen": self.metrics.gateway_events_seen.load(Ordering::Relaxed),
                    "gateway_events_modified": self.metrics.gateway_events_modified.load(Ordering::Relaxed),
                    "gateway_events_dropped": self.metrics.gateway_events_dropped.load(Ordering::Relaxed),
                }
            })),
            "plugins.list" => Ok(json!(self.runtime.list_plugins())),
            "plugins.setEnabled" => {
                let id = params
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| (-32602, "missing string param 'id'".into()))?;
                let enabled = params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .ok_or_else(|| (-32602, "missing bool param 'enabled'".into()))?;
                match self.runtime.try_set_plugin_enabled(id, enabled) {
                    Ok(true) => Ok(json!({ "id": id, "enabled": enabled })),
                    Ok(false) => Err((-32004, format!("plugin '{id}' is not loaded"))),
                    Err(e) => Err((-32000, format!("plugin '{id}' failed to start: {e}"))),
                }
            }
            "state.stats" => Ok(json!(self.state.stats())),
            "themes.apply" => {
                let id = params
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| (-32602, "missing string param 'id'".into()))?;
                let restart = params
                    .get("restart")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let _guard = self
                    .apply_lock
                    .lock()
                    .map_err(|_| (-32603, "theme apply lock poisoned".into()))?;

                let theme_entry = discover_themes(&resolve_theme_dirs(&self.paths))
                    .into_iter()
                    .find(|t| t.id == id)
                    .ok_or_else(|| (-32004, format!("theme '{id}' not found")))?;

                let doc = ThemeDocument::load_from_file(&theme_entry.path)
                    .map_err(|e| (-32000, format!("failed to load theme: {e}")))?;
                let compiled = doc
                    .compile()
                    .map_err(|e| (-32000, format!("failed to compile theme: {e}")))?;

                let report = apply_mana_theme_to_clone(&self.paths, &self.channel, &compiled, true)
                    .map_err(|e| (-32000, format!("{e:#}")))?;

                if let Ok(mut cfg) = VoxcordConfig::load_or_default(&self.paths.config_file) {
                    cfg.active_theme = Some(compiled.meta.id.clone());
                    let _ = cfg.save_atomic(&self.paths.config_file);
                }

                let restarting = if restart {
                    if let Some(ref tx) = self.phoenix_ctrl {
                        tx.send(PhoenixControl::Restart { themed: true }).is_ok()
                    } else {
                        false
                    }
                } else {
                    false
                };

                Ok(json!({
                    "id": compiled.meta.id,
                    "name": compiled.meta.name,
                    "tokens_patched": report.tokens_patched,
                    "target_themes": report.target_themes,
                    "restarting": restarting
                }))
            }
            "themes.reset" => {
                let restart = params
                    .get("restart")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if let Ok(mut cfg) = VoxcordConfig::load_or_default(&self.paths.config_file) {
                    cfg.active_theme = None;
                    let _ = cfg.save_atomic(&self.paths.config_file);
                }
                let restarting = if restart {
                    if let Some(ref tx) = self.phoenix_ctrl {
                        tx.send(PhoenixControl::Restart { themed: false }).is_ok()
                    } else {
                        false
                    }
                } else {
                    false
                };
                Ok(json!({ "active_theme": Value::Null, "restarting": restarting }))
            }
            _ => Err((-32601, format!("unknown IPC method '{method}'"))),
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("info,voxcord_net=info,voxcord_js=info,voxcord_core=info")
    });
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let cli = Cli::parse();
    let paths = VoxcordPaths::resolve();

    match cli.command {
        Commands::Doctor {
            channel,
            plugins_dir,
        } => cmd_doctor(&paths, &channel, plugins_dir),
        Commands::Status => cmd_status(&paths).await,
        Commands::Config { action } => cmd_config(&paths, action),
        Commands::Ca { action } => cmd_ca(&paths, action),
        Commands::Plugins {
            action,
            plugins_dir,
        } => cmd_plugins(&paths, action, plugins_dir).await,
        Commands::Themes { action } => cmd_themes(&paths, action),
        Commands::Run {
            channel,
            port,
            plugins_dir,
            no_launch,
            disable_notrack,
            themed,
            phoenix_bin,
        } => {
            cmd_run(
                &paths,
                RunOptions {
                    channel,
                    port,
                    plugins_dir,
                    no_launch,
                    disable_notrack,
                    themed,
                    phoenix_bin,
                },
            )
            .await
        }
    }
}

fn resolve_plugins_dir(paths: &VoxcordPaths, explicit: Option<PathBuf>) -> PathBuf {
    if let Some(dir) = explicit {
        return dir;
    }
    let cwd_plugins = PathBuf::from("plugins");
    if cwd_plugins.is_dir() {
        return cwd_plugins;
    }
    paths.plugins_dir.clone()
}

fn resolve_theme_dirs(paths: &VoxcordPaths) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let cwd_themes = PathBuf::from("themes");
    if cwd_themes.is_dir() {
        dirs.push(cwd_themes);
    }
    dirs.push(paths.themes_dir.clone());
    dirs
}

/// Whether a Voxcord session is running, judged by its IPC endpoint actually accepting
/// connections — `ipc.token` alone is not enough: a hard-killed process leaves it behind.
enum SessionState {
    NotRunning,
    Running(u16),
    Stale(u16),
}

impl SessionState {
    fn describe(&self) -> String {
        match self {
            SessionState::NotRunning => "not running".to_string(),
            SessionState::Running(port) => format!("active session (IPC on 127.0.0.1:{port})"),
            SessionState::Stale(port) => format!(
                "stale session file — nothing listens on 127.0.0.1:{port} (Voxcord was killed); not running"
            ),
        }
    }
}

fn session_state(paths: &VoxcordPaths) -> SessionState {
    let Ok(raw) = fs::read_to_string(&paths.ipc_token) else {
        return SessionState::NotRunning;
    };
    let Ok(token) = serde_json::from_str::<voxcord_core::IpcTokenFile>(&raw) else {
        return SessionState::NotRunning;
    };
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], token.port));
    match std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(400)) {
        Ok(_) => SessionState::Running(token.port),
        Err(_) => SessionState::Stale(token.port),
    }
}

/// Resolves when Voxcord is asked to stop: Ctrl+C everywhere, plus SIGTERM on Unix and
/// Ctrl+Break / console-window close / logoff / shutdown on Windows — so closing the console is a
/// clean stop (Discord quit, ports freed, `ipc.token` removed) instead of a hard kill.
async fn shutdown_signal() {
    #[cfg(windows)]
    {
        use tokio::signal::windows;
        match (
            windows::ctrl_break(),
            windows::ctrl_close(),
            windows::ctrl_logoff(),
            windows::ctrl_shutdown(),
        ) {
            (Ok(mut brk), Ok(mut close), Ok(mut logoff), Ok(mut shutdown)) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = brk.recv() => {}
                    _ = close.recv() => {}
                    _ = logoff.recv() => {}
                    _ = shutdown.recv() => {}
                }
            }
            _ => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn cmd_doctor(paths: &VoxcordPaths, channel: &str, plugins_dir: Option<PathBuf>) -> Result<()> {
    let cfg = VoxcordConfig::load_or_default(&paths.config_file)?;
    println!("Voxcord Doctor v{}", env!("CARGO_PKG_VERSION"));
    println!("--------------------------------------------------");
    println!(
        "Config file: {} ({})",
        paths.config_file.display(),
        if paths.config_file.exists() {
            "present"
        } else {
            "using defaults — run `voxcord config init`"
        }
    );
    println!("Data dir   : {}", paths.data_dir.display());
    println!("Themes dir : {}", paths.themes_dir.display());
    println!(
        "Local CA   : {} ({})",
        paths.ca_cert.display(),
        if paths.ca_cert.exists() {
            "present"
        } else {
            "not initialized — run `voxcord ca init`"
        }
    );
    println!("IPC token  : {}", session_state(paths).describe());

    match discover_phoenix(channel) {
        Some(inst) => {
            println!("Phoenix    : FOUND v{} ({})", inst.version, inst.channel);
            println!("Root dir   : {}", inst.root_dir.display());
            println!("Executable : {}", inst.executable.display());
            if let Some(dist) = inst.active_distribution {
                println!("Distribution (launcher_settings.toml): {dist}");
            }
        }
        None => {
            println!("Phoenix    : NOT FOUND for channel '{channel}'");
        }
    }

    let pdir = resolve_plugins_dir(paths, plugins_dir);
    let discovered = discover_plugins(&pdir);
    println!(
        "Plugins dir: {} ({} found)",
        pdir.display(),
        discovered.len()
    );
    for res in discovered {
        match res {
            Ok(pkg) => {
                let state_tag = if cfg.is_plugin_enabled(&pkg.manifest.id) {
                    "ENABLED"
                } else {
                    "DISABLED"
                };
                println!(
                    "  [{state_tag:8}] {} v{} ({}) — caps: {:?}",
                    pkg.manifest.name,
                    pkg.manifest.version,
                    pkg.manifest.id,
                    pkg.manifest.capabilities
                );
            }
            Err((path, err)) => {
                println!("  [ERROR   ] {} — {err}", path.display());
            }
        }
    }
    Ok(())
}

async fn cmd_status(paths: &VoxcordPaths) -> Result<()> {
    if let SessionState::Stale(port) = session_state(paths) {
        anyhow::bail!(
            "Voxcord is not running (stale session file from a process that was killed; nothing listens on port {port}). Start it with `voxcord run`."
        );
    }
    let client = IpcClient::from_token_file(&paths.ipc_token)
        .context("No active Voxcord session found (missing or unreadable ipc.token)")?;
    let status = client.call("voxcord.status", Value::Null).await?;
    println!("{}", serde_json::to_string_pretty(&status)?);
    Ok(())
}

fn cmd_config(paths: &VoxcordPaths, action: ConfigAction) -> Result<()> {
    match action {
        ConfigAction::Init => {
            let cfg = VoxcordConfig::load_or_default(&paths.config_file)?;
            cfg.save_atomic(&paths.config_file)?;
            println!("Saved config to {}", paths.config_file.display());
        }
        ConfigAction::Show => {
            let cfg = VoxcordConfig::load_or_default(&paths.config_file)?;
            println!("{}", toml::to_string_pretty(&cfg)?);
        }
    }
    Ok(())
}

fn cmd_ca(paths: &VoxcordPaths, action: CaAction) -> Result<()> {
    match action {
        CaAction::Init => {
            let _ca = LocalCa::load_or_create(&paths.ca_cert, &paths.ca_key)
                .context("failed to initialize local Voxcord CA")?;
            println!(
                "Local per-machine CA ready at:\n  {}",
                paths.ca_cert.display()
            );
            println!();
            println!(
                "To allow Discord Phoenix (rustls-platform-verifier) to trust this local proxy CA"
            );
            println!("for YOUR user account only (never shared across machines), run:");
            println!();
            #[cfg(target_os = "macos")]
            {
                println!(
                    "  security add-trusted-cert -r trustRoot -k ~/Library/Keychains/login.keychain-db \"{}\"",
                    paths.ca_cert.display()
                );
                println!("\nTo remove trust later:");
                println!("  security delete-certificate -c \"Voxcord Local Proxy CA\" ~/Library/Keychains/login.keychain-db");
            }
            #[cfg(target_os = "windows")]
            {
                println!(
                    "  certutil -user -addstore Root \"{}\"",
                    paths.ca_cert.display()
                );
                println!("\nTo remove trust later:");
                println!("  certutil -user -delstore Root \"Voxcord Local Proxy CA\"");
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows")))]
            {
                println!(
                    "  Install {} into your user/system CA trust store.",
                    paths.ca_cert.display()
                );
            }
            Ok(())
        }
        CaAction::Path => {
            println!("{}", paths.ca_cert.display());
            Ok(())
        }
    }
}

async fn cmd_plugins(
    paths: &VoxcordPaths,
    action: Option<PluginAction>,
    fallback_dir: Option<PathBuf>,
) -> Result<()> {
    let mut cfg = VoxcordConfig::load_or_default(&paths.config_file)?;
    match action.unwrap_or(PluginAction::List {
        plugins_dir: fallback_dir,
    }) {
        PluginAction::List { plugins_dir } => {
            let pdir = resolve_plugins_dir(paths, plugins_dir);
            let discovered = discover_plugins(&pdir);
            if discovered.is_empty() {
                println!("No plugins found in {}", pdir.display());
                return Ok(());
            }
            for res in discovered {
                match res {
                    Ok(pkg) => {
                        let status = if cfg.is_plugin_enabled(&pkg.manifest.id) {
                            "enabled"
                        } else {
                            "disabled"
                        };
                        println!(
                            "{} ({}) v{} [{}]\n  {}\n  Capabilities: {:?}\n",
                            pkg.manifest.name,
                            pkg.manifest.id,
                            pkg.manifest.version,
                            status,
                            pkg.manifest.description,
                            pkg.manifest.capabilities
                        );
                    }
                    Err((path, err)) => {
                        eprintln!("Invalid plugin at {}: {err}", path.display());
                    }
                }
            }
        }
        PluginAction::Enable { id } => {
            cfg.set_plugin_enabled(&id, true);
            cfg.save_atomic(&paths.config_file)?;
            println!("Enabled '{id}' in {}", paths.config_file.display());
            if let Ok(client) = IpcClient::from_token_file(&paths.ipc_token) {
                if client
                    .call("plugins.setEnabled", json!({ "id": id, "enabled": true }))
                    .await
                    .is_ok()
                {
                    println!("Applied live to running Voxcord session.");
                }
            }
        }
        PluginAction::Disable { id } => {
            cfg.set_plugin_enabled(&id, false);
            cfg.save_atomic(&paths.config_file)?;
            println!("Disabled '{id}' in {}", paths.config_file.display());
            if let Ok(client) = IpcClient::from_token_file(&paths.ipc_token) {
                if client
                    .call("plugins.setEnabled", json!({ "id": id, "enabled": false }))
                    .await
                    .is_ok()
                {
                    println!("Applied live to running Voxcord session.");
                }
            }
        }
    }
    Ok(())
}

fn cmd_themes(paths: &VoxcordPaths, action: ThemeAction) -> Result<()> {
    match action {
        ThemeAction::List => {
            let cfg = VoxcordConfig::load_or_default(&paths.config_file)?;
            let themes = discover_themes(&resolve_theme_dirs(paths));
            if themes.is_empty() {
                println!("No themes found.");
                return Ok(());
            }
            for t in themes {
                let marker = if cfg.active_theme.as_deref() == Some(t.id.as_str()) {
                    "ACTIVE"
                } else {
                    "      "
                };
                println!(
                    "[{marker}] {} ({}) v{} — base='{}', {} tokens ({})",
                    t.name,
                    t.id,
                    t.version,
                    t.base,
                    t.token_count,
                    t.path.display()
                );
            }
        }
        ThemeAction::Use { id } => {
            let themes = discover_themes(&resolve_theme_dirs(paths));
            let found = themes
                .iter()
                .find(|t| t.id == id)
                .with_context(|| format!("theme '{id}' not found (run `voxcord themes list`)"))?;
            let mut cfg = VoxcordConfig::load_or_default(&paths.config_file)?;
            cfg.active_theme = Some(found.id.clone());
            cfg.save_atomic(&paths.config_file)?;
            println!("Selected active theme '{}' ({})", found.name, found.id);
        }
        ThemeAction::Apply {
            theme,
            channel,
            single_variant,
        } => {
            let mut cfg = VoxcordConfig::load_or_default(&paths.config_file)?;
            let target_spec = theme.or_else(|| cfg.active_theme.clone()).context(
                "specify a theme ID or path, or select one with `voxcord themes use <id>`",
            )?;

            let theme_path = {
                let direct = PathBuf::from(&target_spec);
                if direct.is_file() {
                    direct
                } else {
                    discover_themes(&resolve_theme_dirs(paths))
                        .into_iter()
                        .find(|t| t.id == target_spec)
                        .map(|t| t.path)
                        .with_context(|| {
                            format!("theme '{target_spec}' not found (run `voxcord themes list`)")
                        })?
                }
            };

            let doc = ThemeDocument::load_from_file(&theme_path)
                .with_context(|| format!("failed to parse theme {}", theme_path.display()))?;
            let compiled = doc
                .compile()
                .with_context(|| format!("failed to compile theme {}", theme_path.display()))?;

            let report = apply_mana_theme_to_clone(paths, &channel, &compiled, !single_variant)?;
            cfg.active_theme = Some(compiled.meta.id.clone());
            cfg.save_atomic(&paths.config_file)?;
            println!(
                "[OK] Applied theme '{}' ({}) — patched {} Mana color slots across {:?} (original Discord untouched).",
                compiled.meta.name,
                compiled.meta.id,
                report.tokens_patched,
                report.target_themes
            );
            println!("     Launch with: voxcord run --themed");
        }
        ThemeAction::Validate { file } => {
            let doc = ThemeDocument::load_from_file(&file)
                .with_context(|| format!("failed to parse theme {}", file.display()))?;
            let compiled = doc
                .compile()
                .with_context(|| format!("failed to compile theme {}", file.display()))?;
            println!(
                "[OK] {} ({}) v{} — base='{}', {} compiled Mana tokens",
                compiled.meta.name,
                compiled.meta.id,
                compiled.meta.version,
                compiled.meta.base,
                compiled.resolved_tokens.len()
            );
        }
        ThemeAction::Import { css_file, output } => {
            let css = fs::read_to_string(&css_file)
                .with_context(|| format!("failed to read {}", css_file.display()))?;
            let fallback_id = css_file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("imported-theme");
            let report = import_css_theme(&css, fallback_id);
            let toml_out = report.theme.to_toml_string()?;

            if let Some(out_path) = output {
                if let Some(parent) = out_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&out_path, &toml_out)?;
                println!(
                    "Imported '{}' -> {} ({} Mana tokens mapped, {} unmapped CSS vars, {} unsupported selector rules skipped)",
                    report.theme.meta.name,
                    out_path.display(),
                    report.mapped_tokens,
                    report.unmapped_variables.len(),
                    report.skipped_rules
                );
            } else {
                println!("{toml_out}");
            }
        }
    }
    Ok(())
}

struct RunOptions {
    channel: Option<String>,
    port: Option<u16>,
    plugins_dir: Option<PathBuf>,
    no_launch: bool,
    disable_notrack: bool,
    themed: bool,
    phoenix_bin: Option<PathBuf>,
}

#[cfg(target_os = "macos")]
fn apply_mana_theme_to_clone(
    paths: &VoxcordPaths,
    channel: &str,
    compiled: &voxcord_theme::CompiledTheme,
    patch_all_dark: bool,
) -> Result<voxcord_theme::CatalogPatchReport> {
    let inst = discover_phoenix(channel)
        .with_context(|| format!("could not find Discord Phoenix for channel '{channel}'"))?;
    let src_app = inst
        .executable
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .context("unexpected macOS Discord.app path layout")?;

    fs::create_dir_all(&paths.themed_clone_dir)?;
    let dst_app = paths.themed_clone_dir.join("Discord.app");
    if dst_app.exists() {
        fs::remove_dir_all(&dst_app).context("failed to clear previous themed clone")?;
    }

    // 1. APFS Copy-on-Write clone — original signed Discord.app is NEVER modified.
    let cp_status = std::process::Command::new("/bin/cp")
        .args(["-c", "-R"])
        .arg(src_app)
        .arg(&dst_app)
        .status()
        .context("failed to invoke cp -c -R for APFS clone")?;
    if !cp_status.success() {
        anyhow::bail!("APFS clone failed with exit status {cp_status}");
    }

    // 2. Remove embedded.provisionprofile inside the clone so local ad-hoc signing succeeds (Exp 0.2).
    let prov = dst_app.join("Contents/embedded.provisionprofile");
    if prov.exists() {
        let _ = fs::remove_file(&prov);
    }

    // 3. Patch matching 9-byte #rrggbbaa entries inside the cloned binary's Mana JSON catalog.
    let dst_bin = dst_app.join("Contents/MacOS/Discord");
    let mut bytes = fs::read(&dst_bin)
        .with_context(|| format!("failed to read cloned binary {}", dst_bin.display()))?;
    let report = patch_mana_catalog_in_bytes(&mut bytes, compiled, patch_all_dark)
        .context("failed to patch Mana catalog in cloned Phoenix binary")?;

    // 4. Build & inject native Voxcord Settings sidebar dylib into the isolated clone (best-effort).
    if let Some(rva) = macos_native::find_render_sections_rva(&bytes) {
        let dst_dylib = dst_app.join("Contents/MacOS/libvoxcord_settings.dylib");
        match macos_native::build_and_sign_settings_dylib(&dst_dylib)
            .and_then(|()| macos_native::inject_lc_load_dylib(&mut bytes))
        {
            Ok(_) => {
                let _ = fs::write(
                    paths.themed_clone_dir.join("settings_rva.txt"),
                    format!("0x{rva:x}"),
                );
                tracing::info!(
                    rva = %format!("0x{rva:x}"),
                    "installed native Voxcord Settings sidebar dylib into isolated clone"
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "skipping native Settings sidebar dylib; theme still applied");
            }
        }
    }

    fs::write(&dst_bin, &bytes)
        .with_context(|| format!("failed to write patched binary {}", dst_bin.display()))?;

    // 5. Local re-sign for Apple Silicon execution. Uses a stable identity (Apple Development
    //    certificate) when available so the keychain "Always Allow" for Discord's saved sign-in
    //    survives rebuilds; falls back to ad-hoc.
    for target in [&dst_bin, &dst_app] {
        macos_native::codesign(target)?;
    }
    tracing::info!(
        ad_hoc = macos_native::codesign_identity() == "-",
        "signed isolated clone"
    );

    Ok(report)
}

#[cfg(target_os = "windows")]
fn apply_mana_theme_to_clone(
    paths: &VoxcordPaths,
    channel: &str,
    compiled: &voxcord_theme::CompiledTheme,
    patch_all_dark: bool,
) -> Result<voxcord_theme::CatalogPatchReport> {
    windows_native::validate_theme_against_discord(paths, channel, compiled, patch_all_dark)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn apply_mana_theme_to_clone(
    _paths: &VoxcordPaths,
    _channel: &str,
    compiled: &voxcord_theme::CompiledTheme,
    _patch_all_dark: bool,
) -> Result<voxcord_theme::CatalogPatchReport> {
    anyhow::bail!(
        "Theme '{}' compiled cleanly ({} tokens), but native Mana theming is currently supported on macOS and Windows. Original Discord binaries are never modified in place.",
        compiled.meta.name,
        compiled.resolved_tokens.len()
    )
}

async fn cmd_run(paths: &VoxcordPaths, opts: RunOptions) -> Result<()> {
    let RunOptions {
        channel: channel_override,
        port: port_override,
        plugins_dir,
        no_launch,
        disable_notrack,
        themed,
        phoenix_bin,
    } = opts;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    if themed && phoenix_bin.is_none() {
        anyhow::bail!(
            "`--themed` (themes + the in-Discord Voxcord settings) is currently supported on macOS and Windows. Run `voxcord run` without `--themed`."
        );
    }
    fs::create_dir_all(&paths.data_dir)?;
    let cfg = VoxcordConfig::load_or_default(&paths.config_file)?;
    let channel = channel_override.unwrap_or_else(|| cfg.channel.clone());
    let port = port_override.unwrap_or(cfg.proxy_port);

    let safe_guard = SafeModeGuard::begin_boot(&paths.boot_lock);
    let safe_mode = safe_guard.is_safe_mode();
    if safe_mode {
        tracing::warn!(
            prior_failures = safe_guard.prior_failures(),
            "SAFE MODE ACTIVE: user plugins disabled; NoTrack remains active"
        );
    }

    let ca = LocalCa::load_or_create(&paths.ca_cert, &paths.ca_key)
        .context("failed to load or generate local Voxcord CA")?;

    let state = StateMirror::with_sqlite(StateConfig::default(), &paths.state_db)
        .context("failed to initialize voxcord-state SQLite mirror")?;
    let runtime = PluginRuntime::spawn(state.clone(), RuntimeConfig::default())
        .context("failed to start QuickJS plugin worker")?;

    if !safe_mode {
        let pdir = resolve_plugins_dir(paths, plugins_dir);
        for res in discover_plugins(&pdir) {
            match res {
                Ok(pkg) => {
                    let id = pkg.manifest.id.clone();
                    let name = pkg.manifest.name.clone();
                    let enabled = cfg.is_plugin_enabled(&id);
                    let overrides: HashMap<String, Value> = cfg
                        .plugins
                        .get(&id)
                        .map(|entry| {
                            entry
                                .settings
                                .iter()
                                .map(|(k, v)| (k.clone(), v.clone()))
                                .collect()
                        })
                        .unwrap_or_default();
                    // Disabled plugins are only registered: none of their code runs until enabled.
                    let loaded = if enabled {
                        runtime.load_plugin(pkg, overrides)
                    } else {
                        runtime.register_disabled_plugin(pkg, overrides)
                    };
                    match loaded {
                        Ok(()) => {
                            tracing::info!(plugin = %name, %id, enabled, "loaded plugin");
                        }
                        Err(err) => {
                            tracing::warn!(plugin = %name, error = %err, "failed to load plugin")
                        }
                    }
                }
                Err((path, err)) => {
                    tracing::warn!(path = %path.display(), error = %err, "skipping invalid plugin");
                }
            }
        }
    }

    let notrack_enabled = !disable_notrack && cfg.notrack.enabled;
    let notrack = NoTrackConfig {
        enabled: notrack_enabled,
        block_science: cfg.notrack.block_science,
        block_metrics: cfg.notrack.block_metrics,
        block_sentry: cfg.notrack.block_sentry,
        block_cloudflare_k2: cfg.notrack.block_cloudflare_k2,
        block_debug_logs: cfg.notrack.block_debug_logs,
    };

    let proxy = start_proxy(
        ProxyConfig {
            port,
            notrack,
            upstream_override: None,
        },
        ca,
        state.clone(),
        Arc::new(runtime.clone()),
    )
    .await
    .context("failed to start voxcord-net proxy")?;

    let (ctrl_tx, mut ctrl_rx) = tokio::sync::mpsc::unbounded_channel::<PhoenixControl>();
    let proxy_url = format!("http://{}", proxy.addr);
    let ipc_handler = Arc::new(LauncherIpcHandler {
        proxy_addr: proxy_url.clone(),
        safe_mode,
        notrack_enabled,
        metrics: proxy.metrics.clone(),
        state,
        runtime: runtime.clone(),
        paths: paths.clone(),
        channel: channel.clone(),
        phoenix_ctrl: if no_launch { None } else { Some(ctrl_tx) },
        apply_lock: Arc::new(Mutex::new(())),
    });
    let ipc = start_ipc_server(cfg.ipc_port, &paths.ipc_token, ipc_handler)
        .await
        .context("failed to start authenticated local IPC server")?;

    tracing::info!(
        proxy = %proxy_url,
        ipc = %ipc.addr,
        safe_mode,
        notrack = notrack_enabled,
        plugins = runtime.list_plugins().len(),
        "Voxcord Layer 1 runtime ready"
    );

    // The settings-panel server only exists to back the in-Discord panel, which lives in the
    // themed clone (that's where the native VOXCORD settings category is injected).
    let ui_server = if themed {
        let ui = start_ui_server(UiConfig {
            port: 18445,
            ipc_token_path: paths.ipc_token.clone(),
            config_path: paths.config_file.clone(),
            themes_dirs: resolve_theme_dirs(paths),
            user_themes_dir: paths.themes_dir.clone(),
        })
        .await
        .context("failed to start the settings-panel server")?;
        tracing::info!(url = %ui.url(), "Voxcord settings-panel server ready");
        Some(ui)
    } else {
        None
    };
    let ui_url_env = ui_server
        .as_ref()
        .map(|u| u.url())
        .unwrap_or_else(|| "http://127.0.0.1:18445".to_string());

    // Boot succeeded cleanly — reset Safe Mode failure counter
    safe_guard.mark_healthy();

    if no_launch {
        tracing::info!("running in --no-launch mode; press Ctrl+C to stop");
        shutdown_signal().await;
    } else {
        let mut use_themed = themed;
        loop {
            enum LoopEvent {
                Exited,
                CtrlC,
                Restart(bool),
            }

            #[cfg(target_os = "windows")]
            let ev = if themed {
                let exe = match phoenix_bin {
                    Some(ref p) => p.clone(),
                    None => {
                        discover_phoenix(&channel)
                            .with_context(|| {
                                format!("could not find Discord Phoenix for channel '{channel}'")
                            })?
                            .executable
                    }
                };
                let offsets = windows_native::resolve_or_scan_offsets(paths, &exe)?;
                let dll_path = windows_native::find_native_dll()?;

                let mut env_vars = vec![
                    ("VOXCORD_UI_URL".to_string(), ui_url_env.clone()),
                    (
                        "VOXCORD_PUSH_RVA".to_string(),
                        format!("0x{:x}", offsets.push_rva),
                    ),
                ];
                if let Some(drop_rva) = offsets.drop_rva {
                    env_vars.push(("VOXCORD_DROP_RVA".to_string(), format!("0x{drop_rva:x}")));
                }
                if let Some(cat_rva) = offsets.catalog_rva {
                    env_vars.push(("VOXCORD_CATALOG_RVA".to_string(), format!("0x{cat_rva:x}")));
                }
                if let Some(cat_len) = offsets.catalog_len {
                    env_vars.push(("VOXCORD_CATALOG_LEN".to_string(), cat_len.to_string()));
                }

                let active_theme_path = if use_themed {
                    VoxcordConfig::load_or_default(&paths.config_file)
                        .ok()
                        .and_then(|c| c.active_theme)
                        .and_then(|id| {
                            discover_themes(&resolve_theme_dirs(paths))
                                .into_iter()
                                .find(|t| t.id == id)
                                .map(|t| t.path)
                        })
                } else {
                    None
                };
                if let Some(ref theme_path) = active_theme_path {
                    let abs_theme =
                        fs::canonicalize(theme_path).unwrap_or_else(|_| theme_path.clone());
                    env_vars.push((
                        "VOXCORD_THEME_PATH".to_string(),
                        abs_theme.to_string_lossy().into_owned(),
                    ));
                }

                tracing::info!(
                    exe = %exe.display(),
                    dll = %dll_path.display(),
                    proxy = %proxy_url,
                    themed = use_themed,
                    theme = ?active_theme_path,
                    push_rva = %format!("0x{:x}", offsets.push_rva),
                    "launching Discord Phoenix with Windows native DLL"
                );

                let proc_handle = voxcord_win_native::loader::spawn_discord_with_dll(
                    &exe,
                    &[format!("--proxy-server={proxy_url}")],
                    &env_vars,
                    &dll_path,
                )?;
                tracing::info!(
                    pid = proc_handle.pid(),
                    "Discord Phoenix started (injected)"
                );

                let wait_handle = proc_handle.clone();
                let mut wait_task = tokio::task::spawn_blocking(move || wait_handle.wait());

                tokio::select! {
                    status = &mut wait_task => {
                        tracing::info!(?status, "Discord Phoenix exited");
                        LoopEvent::Exited
                    }
                    _ = shutdown_signal() => {
                        tracing::info!("stop requested; shutting down Voxcord");
                        let _ = proc_handle.kill();
                        let _ = wait_task.await;
                        LoopEvent::CtrlC
                    }
                    Some(PhoenixControl::Restart { themed: next_themed }) = ctrl_rx.recv() => {
                        tracing::info!(themed = next_themed, "restarting Discord Phoenix to apply theme");
                        let _ = proc_handle.kill();
                        let _ = wait_task.await;
                        tokio::time::sleep(Duration::from_millis(350)).await;
                        LoopEvent::Restart(next_themed)
                    }
                }
            } else {
                let exe = match phoenix_bin {
                    Some(ref p) => p.clone(),
                    None => {
                        discover_phoenix(&channel)
                            .with_context(|| {
                                format!("could not find Discord Phoenix for channel '{channel}'")
                            })?
                            .executable
                    }
                };
                tracing::info!(
                    exe = %exe.display(),
                    proxy = %proxy_url,
                    themed = false,
                    "launching Discord Phoenix"
                );
                let mut cmd = Command::new(&exe);
                cmd.arg(format!("--proxy-server={proxy_url}"))
                    .env("VOXCORD_UI_URL", &ui_url_env)
                    .stdin(Stdio::null());
                let mut child = cmd
                    .spawn()
                    .with_context(|| format!("failed to spawn {}", exe.display()))?;

                tokio::select! {
                    status = child.wait() => {
                        tracing::info!(?status, "Discord Phoenix exited");
                        LoopEvent::Exited
                    }
                    _ = shutdown_signal() => {
                        tracing::info!("stop requested; shutting down Voxcord");
                        let _ = child.kill().await;
                        LoopEvent::CtrlC
                    }
                    Some(PhoenixControl::Restart { themed: next_themed }) = ctrl_rx.recv() => {
                        tracing::info!(themed = next_themed, "restarting Discord Phoenix to apply theme");
                        let _ = child.kill().await;
                        tokio::time::sleep(Duration::from_millis(350)).await;
                        LoopEvent::Restart(next_themed)
                    }
                }
            };

            #[cfg(not(target_os = "windows"))]
            let ev = {
                let exe = match phoenix_bin {
                    Some(ref p) => p.clone(),
                    None if use_themed => {
                        let themed_bin = paths
                            .themed_clone_dir
                            .join("Discord.app/Contents/MacOS/Discord");
                        if !themed_bin.is_file() {
                            anyhow::bail!(
                                "No themed clone found at {}. Run `voxcord themes apply <theme-id>` first.",
                                themed_bin.display()
                            );
                        }
                        themed_bin
                    }
                    None => {
                        discover_phoenix(&channel)
                            .with_context(|| {
                                format!("could not find Discord Phoenix for channel '{channel}'")
                            })?
                            .executable
                    }
                };
                tracing::info!(
                    exe = %exe.display(),
                    proxy = %proxy_url,
                    themed = use_themed,
                    "launching Discord Phoenix"
                );
                let mut cmd = Command::new(&exe);
                cmd.arg(format!("--proxy-server={proxy_url}"))
                    .env("VOXCORD_UI_URL", &ui_url_env)
                    .stdin(Stdio::null());
                if use_themed {
                    if let Ok(rva) =
                        fs::read_to_string(paths.themed_clone_dir.join("settings_rva.txt"))
                    {
                        let trimmed = rva.trim();
                        if !trimmed.is_empty() {
                            cmd.env("VOXCORD_SETTINGS_RVA", trimmed);
                        }
                    }
                }
                let mut child = cmd
                    .spawn()
                    .with_context(|| format!("failed to spawn {}", exe.display()))?;

                tokio::select! {
                    status = child.wait() => {
                        tracing::info!(?status, "Discord Phoenix exited");
                        LoopEvent::Exited
                    }
                    _ = shutdown_signal() => {
                        tracing::info!("stop requested; shutting down Voxcord");
                        let _ = child.kill().await;
                        LoopEvent::CtrlC
                    }
                    Some(PhoenixControl::Restart { themed: next_themed }) = ctrl_rx.recv() => {
                        tracing::info!(themed = next_themed, "restarting Discord Phoenix to apply theme");
                        let _ = child.kill().await;
                        tokio::time::sleep(Duration::from_millis(350)).await;
                        LoopEvent::Restart(next_themed)
                    }
                }
            };

            match ev {
                LoopEvent::Restart(next_themed) => {
                    use_themed = next_themed;
                    continue;
                }
                LoopEvent::Exited | LoopEvent::CtrlC => break,
            }
        }
    }

    if let Some(ui) = ui_server {
        ui.shutdown().await;
    }
    ipc.shutdown().await;
    proxy.shutdown().await;
    runtime.shutdown();
    Ok(())
}
