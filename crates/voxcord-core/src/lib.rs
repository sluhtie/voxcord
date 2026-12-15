//! Shared core primitives for Voxcord: configuration persistence, Safe Mode boot counter,
//! and authenticated local JSON-RPC IPC.

pub mod config;
pub mod ipc;
pub mod safemode;

pub use config::{ConfigError, NoTrackSettings, PluginEntryConfig, VoxcordConfig};
pub use ipc::{start_ipc_server, IpcClient, IpcError, IpcHandler, IpcTokenFile, RunningIpcServer};
pub use safemode::{SafeModeGuard, SAFE_MODE_THRESHOLD};
