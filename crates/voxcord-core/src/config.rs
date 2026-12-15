//! Persistent `config.toml` configuration for Voxcord.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("toml parse error: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("toml serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),
}

/// Top-level `config.toml` persisted under `<Voxcord>/config.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VoxcordConfig {
    pub schema_version: u32,
    pub channel: String,
    pub proxy_port: u16,
    pub ipc_port: u16,
    pub active_theme: Option<String>,
    pub notrack: NoTrackSettings,
    pub plugins: BTreeMap<String, PluginEntryConfig>,
}

impl Default for VoxcordConfig {
    fn default() -> Self {
        Self {
            schema_version: 1,
            channel: "stable".to_string(),
            proxy_port: 18443,
            ipc_port: 18444,
            active_theme: None,
            notrack: NoTrackSettings::default(),
            plugins: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NoTrackSettings {
    pub enabled: bool,
    pub block_science: bool,
    pub block_metrics: bool,
    pub block_sentry: bool,
    pub block_cloudflare_k2: bool,
    pub block_debug_logs: bool,
}

impl Default for NoTrackSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            block_science: true,
            block_metrics: true,
            block_sentry: true,
            block_cloudflare_k2: true,
            block_debug_logs: true,
        }
    }
}

/// Per-plugin config. Plugins are opt-in: `enabled` defaults to `false`, so an entry that only
/// carries settings (or no entry at all) leaves the plugin off.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PluginEntryConfig {
    pub enabled: bool,
    pub settings: BTreeMap<String, Value>,
}

impl VoxcordConfig {
    /// Loads `config.toml` if present, or returns defaults without failing.
    pub fn load_or_default(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        Ok(toml::from_str(&raw)?)
    }

    /// Saves `config.toml` atomically (write temp file + rename).
    pub fn save_atomic(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, encoded)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Returns whether a plugin ID is enabled. Plugins are opt-in: `false` when unconfigured.
    pub fn is_plugin_enabled(&self, plugin_id: &str) -> bool {
        self.plugins
            .get(plugin_id)
            .map(|p| p.enabled)
            .unwrap_or(false)
    }

    /// Sets whether a plugin ID is enabled in config.
    pub fn set_plugin_enabled(&mut self, plugin_id: &str, enabled: bool) {
        self.plugins
            .entry(plugin_id.to_string())
            .or_default()
            .enabled = enabled;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_config_atomically() {
        let dir = std::env::temp_dir().join(format!("voxcord-cfg-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("config.toml");

        let mut cfg = VoxcordConfig::default();
        cfg.set_plugin_enabled("dev.voxcord.silent-typing", true);
        cfg.set_plugin_enabled("dev.voxcord.clean-links", false);
        cfg.active_theme = Some("voxcord-obsidian".into());
        cfg.save_atomic(&path).unwrap();

        let loaded = VoxcordConfig::load_or_default(&path).unwrap();
        assert!(loaded.is_plugin_enabled("dev.voxcord.silent-typing"));
        assert!(!loaded.is_plugin_enabled("dev.voxcord.clean-links"));
        assert_eq!(loaded.active_theme.as_deref(), Some("voxcord-obsidian"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn plugins_are_off_by_default() {
        let cfg = VoxcordConfig::default();
        assert!(!cfg.is_plugin_enabled("dev.voxcord.message-logger"));

        // An entry that only carries settings (no explicit `enabled`) stays off too.
        let parsed: VoxcordConfig =
            toml::from_str("[plugins.\"dev.voxcord.clean-links\".settings]\nfoo = 1\n").unwrap();
        assert!(!parsed.is_plugin_enabled("dev.voxcord.clean-links"));
    }
}
