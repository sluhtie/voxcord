//! Voxcord CLI & zero-patch launcher for Discord Phoenix (macOS & Windows).

mod discovery;
mod paths;

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use tokio::process::Command;
use tracing_subscriber::EnvFilter;

use voxcord_js::{discover_plugins, PluginRuntime, RuntimeConfig};
use voxcord_net::{start_proxy, LocalCa, NoTrackConfig, ProxyConfig};
use voxcord_state::{StateConfig, StateMirror};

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
    /// Inspect local Discord Phoenix install, CA status, and discovered plugins.
    Doctor {
        /// Discord release channel: stable, ptb, or canary.
        #[arg(long, default_value = "stable")]
        channel: String,
        /// Optional custom plugins directory.
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// Manage Voxcord's per-machine local TLS CA for Layer 1 proxy mode.
    Ca {
        #[command(subcommand)]
        action: CaAction,
    },
    /// List discovered plugins and their requested capabilities.
    Plugins {
        /// Optional custom plugins directory.
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
    },
    /// Start the Voxcord Layer 1 proxy + QuickJS plugin runtime and launch Discord Phoenix.
    Run {
        /// Discord release channel: stable, ptb, or canary.
        #[arg(long, default_value = "stable")]
        channel: String,
        /// Loopback port for the local TLS proxy (always bound to 127.0.0.1).
        #[arg(long, default_value_t = 18443)]
        port: u16,
        /// Optional custom plugins directory (defaults to local repo ./plugins if present, else data dir).
        #[arg(long)]
        plugins_dir: Option<PathBuf>,
        /// Run only the proxy + plugin runtime without spawning Discord Phoenix.
        #[arg(long)]
        no_launch: bool,
        /// Disable NoTrack telemetry blocking (enabled by default).
        #[arg(long)]
        disable_notrack: bool,
        /// Override path to the Discord Phoenix executable.
        #[arg(long)]
        phoenix_bin: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum CaAction {
    /// Generate a unique per-machine local ECDSA P-256 CA (if missing) and print trust instructions.
    Init,
    /// Print the exact path to the local CA certificate.
    Path,
}

#[tokio::main]
async fn main() -> Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("info,voxcord_net=info,voxcord_js=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let cli = Cli::parse();
    let paths = VoxcordPaths::resolve();

    match cli.command {
        Commands::Doctor {
            channel,
            plugins_dir,
        } => cmd_doctor(&paths, &channel, plugins_dir),
        Commands::Ca { action } => cmd_ca(&paths, action),
        Commands::Plugins { plugins_dir } => cmd_plugins(&paths, plugins_dir),
        Commands::Run {
            channel,
            port,
            plugins_dir,
            no_launch,
            disable_notrack,
            phoenix_bin,
        } => {
            cmd_run(
                &paths,
                &channel,
                port,
                plugins_dir,
                no_launch,
                disable_notrack,
                phoenix_bin,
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

fn cmd_doctor(paths: &VoxcordPaths, channel: &str, plugins_dir: Option<PathBuf>) -> Result<()> {
    println!("Voxcord Doctor v{}", env!("CARGO_PKG_VERSION"));
    println!("--------------------------------------------------");
    println!("Config dir : {}", paths.config_dir.display());
    println!("Data dir   : {}", paths.data_dir.display());
    println!(
        "Local CA   : {} ({})",
        paths.ca_cert.display(),
        if paths.ca_cert.exists() {
            "present"
        } else {
            "not initialized — run `voxcord ca init`"
        }
    );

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
                println!(
                    "  [OK]  {} v{} ({}) — caps: {:?}",
                    pkg.manifest.name,
                    pkg.manifest.version,
                    pkg.manifest.id,
                    pkg.manifest.capabilities
                );
            }
            Err((path, err)) => {
                println!("  [ERR] {} — {err}", path.display());
            }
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

fn cmd_plugins(paths: &VoxcordPaths, plugins_dir: Option<PathBuf>) -> Result<()> {
    let pdir = resolve_plugins_dir(paths, plugins_dir);
    let discovered = discover_plugins(&pdir);
    if discovered.is_empty() {
        println!("No plugins found in {}", pdir.display());
        return Ok(());
    }
    for res in discovered {
        match res {
            Ok(pkg) => {
                println!(
                    "{} ({}) v{}\n  {}\n  Capabilities: {:?}\n",
                    pkg.manifest.name,
                    pkg.manifest.id,
                    pkg.manifest.version,
                    pkg.manifest.description,
                    pkg.manifest.capabilities
                );
            }
            Err((path, err)) => {
                eprintln!("Invalid plugin at {}: {err}", path.display());
            }
        }
    }
    Ok(())
}

async fn cmd_run(
    paths: &VoxcordPaths,
    channel: &str,
    port: u16,
    plugins_dir: Option<PathBuf>,
    no_launch: bool,
    disable_notrack: bool,
    phoenix_bin: Option<PathBuf>,
) -> Result<()> {
    std::fs::create_dir_all(&paths.data_dir)?;
    let ca = LocalCa::load_or_create(&paths.ca_cert, &paths.ca_key)
        .context("failed to load or generate local Voxcord CA")?;

    let state = StateMirror::with_sqlite(StateConfig::default(), &paths.state_db)
        .context("failed to initialize voxcord-state SQLite mirror")?;
    let runtime = PluginRuntime::spawn(state.clone(), RuntimeConfig::default())
        .context("failed to start QuickJS plugin worker")?;

    let pdir = resolve_plugins_dir(paths, plugins_dir);
    for res in discover_plugins(&pdir) {
        match res {
            Ok(pkg) => {
                let name = pkg.manifest.name.clone();
                match runtime.load_plugin(pkg, HashMap::new()) {
                    Ok(()) => tracing::info!(plugin = %name, "loaded plugin"),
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

    let notrack = NoTrackConfig {
        enabled: !disable_notrack,
        ..NoTrackConfig::default()
    };

    let proxy = start_proxy(
        ProxyConfig {
            port,
            notrack,
            upstream_override: None,
        },
        ca,
        state,
        Arc::new(runtime.clone()),
    )
    .await
    .context("failed to start voxcord-net proxy")?;

    let proxy_url = format!("http://{}", proxy.addr);
    tracing::info!(
        proxy = %proxy_url,
        notrack = !disable_notrack,
        plugins = runtime.list_plugins().len(),
        "Voxcord Layer 1 runtime ready"
    );

    if no_launch {
        tracing::info!("running in --no-launch mode; press Ctrl+C to stop");
        tokio::signal::ctrl_c().await?;
    } else {
        let exe = match phoenix_bin {
            Some(p) => p,
            None => {
                discover_phoenix(channel)
                    .with_context(|| {
                        format!("could not find Discord Phoenix for channel '{channel}'")
                    })?
                    .executable
            }
        };
        tracing::info!(exe = %exe.display(), proxy = %proxy_url, "launching unmodified Discord Phoenix");
        let mut child = Command::new(&exe)
            .arg(format!("--proxy-server={proxy_url}"))
            .stdin(Stdio::null())
            .spawn()
            .with_context(|| format!("failed to spawn {}", exe.display()))?;

        tokio::select! {
            status = child.wait() => {
                tracing::info!(?status, "Discord Phoenix exited");
            }
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("Ctrl+C received; shutting down Voxcord proxy");
            }
        }
    }

    proxy.shutdown().await;
    runtime.shutdown();
    Ok(())
}
