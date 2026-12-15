//! Sandboxed QuickJS plugin runtime for Voxcord (`voxcord-js`).

pub mod manifest;
pub mod runtime;

pub use manifest::{
    discover_plugins, Capability, ManifestError, PluginAuthor, PluginManifest, PluginPackage,
};
pub use runtime::{
    PluginRuntime, PluginStatus, RuntimeConfig, RuntimeError, CIRCUIT_BREAKER_MAX_FAULTS,
    DEFAULT_EVENT_TIMEOUT, DEFAULT_MEMORY_LIMIT_BYTES,
};
