//! Plugin package manifest (`manifest.json`) schema and capability model.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Supported plugin capability permissions (`docs/specs/plugin-api.md`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Capability {
    #[serde(rename = "gateway:read")]
    GatewayRead,
    #[serde(rename = "gateway:modify")]
    GatewayModify,
    #[serde(rename = "http:intercept")]
    HttpIntercept,
    #[serde(rename = "state:messages")]
    StateMessages,
    #[serde(rename = "state:users")]
    StateUsers,
    #[serde(rename = "state:guilds")]
    StateGuilds,
    #[serde(rename = "storage")]
    Storage,
    #[serde(rename = "theme:override")]
    ThemeOverride,
    #[serde(rename = "ui:slots")]
    UiSlots,
    #[serde(rename = "network:external")]
    NetworkExternal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginAuthor {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// Schema v1 `manifest.json` describing a Voxcord plugin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub authors: Vec<PluginAuthor>,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub min_voxcord_version: String,
    #[serde(default = "default_entry")]
    pub entry: String,
    #[serde(default)]
    pub capabilities: HashSet<Capability>,
    #[serde(default)]
    pub allowed_external_hosts: Vec<String>,
}

fn default_entry() -> String {
    "index.js".to_string()
}

/// Loaded plugin package ready to execute in [`crate::PluginRuntime`].
#[derive(Debug, Clone)]
pub struct PluginPackage {
    pub manifest: PluginManifest,
    pub source: String,
    pub root_dir: Option<PathBuf>,
}

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("io error reading plugin: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid manifest.json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported manifest schemaVersion {0} (expected 1)")]
    UnsupportedSchema(u32),
    #[error("invalid plugin id: {0}")]
    InvalidId(String),
    #[error("invalid entry path (must stay inside plugin directory): {0}")]
    InvalidEntry(String),
}

impl PluginPackage {
    /// Loads an unpacked plugin directory containing `manifest.json` and its JS entry file.
    pub fn load_from_dir(dir: impl AsRef<Path>) -> Result<Self, ManifestError> {
        let dir = dir.as_ref();
        let manifest_str = fs::read_to_string(dir.join("manifest.json"))?;
        let manifest: PluginManifest = serde_json::from_str(&manifest_str)?;
        validate_manifest(&manifest)?;

        if manifest.entry.contains("..") || Path::new(&manifest.entry).is_absolute() {
            return Err(ManifestError::InvalidEntry(manifest.entry));
        }
        let source = fs::read_to_string(dir.join(&manifest.entry))?;
        Ok(Self {
            manifest,
            source,
            root_dir: Some(dir.to_path_buf()),
        })
    }

    /// Creates an in-memory plugin package (useful for unit and integration tests).
    pub fn from_source(
        manifest: PluginManifest,
        source: impl Into<String>,
    ) -> Result<Self, ManifestError> {
        validate_manifest(&manifest)?;
        Ok(Self {
            manifest,
            source: source.into(),
            root_dir: None,
        })
    }
}

fn validate_manifest(m: &PluginManifest) -> Result<(), ManifestError> {
    if m.schema_version != 1 {
        return Err(ManifestError::UnsupportedSchema(m.schema_version));
    }
    if m.id.is_empty()
        || !m
            .id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    {
        return Err(ManifestError::InvalidId(m.id.clone()));
    }
    Ok(())
}

/// Discovers and loads all valid unpacked plugin directories under `plugins_dir`.
pub fn discover_plugins(
    plugins_dir: impl AsRef<Path>,
) -> Vec<Result<PluginPackage, (PathBuf, ManifestError)>> {
    let mut results = Vec::new();
    let Ok(entries) = fs::read_dir(plugins_dir) else {
        return results;
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir() && p.join("manifest.json").is_file())
        .collect();
    paths.sort();

    for path in paths {
        match PluginPackage::load_from_dir(&path) {
            Ok(pkg) => results.push(Ok(pkg)),
            Err(err) => results.push(Err((path, err))),
        }
    }
    results
}
