//! Voxcord TOML theme schema (v1) parser, validator, and compiled token resolver.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::color::{ColorError, RgbaColor};

#[derive(Debug, Error)]
pub enum ThemeError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("toml parse error: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("toml serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),
    #[error("unsupported theme schema_version {0} (expected 1)")]
    UnsupportedSchema(u32),
    #[error("invalid base theme '{0}' (expected dark, darker, midnight, or light)")]
    InvalidBase(String),
    #[error("unknown palette reference '${0}'")]
    UnknownPaletteRef(String),
    #[error("circular palette reference involving '${0}'")]
    CircularPaletteRef(String),
    #[error("color error for token '{token}': {source}")]
    Color {
        token: String,
        #[source]
        source: ColorError,
    },
}

/// Raw declarative TOML theme document (`<name>.toml`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeDocument {
    pub schema_version: u32,
    pub meta: ThemeMeta,
    #[serde(default)]
    pub palette: BTreeMap<String, String>,
    #[serde(default)]
    pub tokens: BTreeMap<String, String>,
    #[serde(default)]
    pub appearance: ThemeAppearance,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeMeta {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub author: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_base")]
    pub base: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub homepage: Option<String>,
}

fn default_version() -> String {
    "1.0.0".to_string()
}

fn default_base() -> String {
    "darker".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ThemeAppearance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub density: Option<String>,
}

/// Compiled, validated theme ready for instant `u32` (`0xRRGGBBAA`) Mana table patching.
#[derive(Debug, Clone)]
pub struct CompiledTheme {
    pub meta: ThemeMeta,
    pub resolved_tokens: BTreeMap<String, RgbaColor>,
}

impl ThemeDocument {
    pub fn from_toml_str(input: &str) -> Result<Self, ThemeError> {
        let doc: Self = toml::from_str(input)?;
        doc.validate_header()?;
        Ok(doc)
    }

    pub fn load_from_file(path: impl AsRef<Path>) -> Result<Self, ThemeError> {
        let raw = fs::read_to_string(path)?;
        Self::from_toml_str(&raw)
    }

    pub fn to_toml_string(&self) -> Result<String, ThemeError> {
        Ok(toml::to_string_pretty(self)?)
    }

    fn validate_header(&self) -> Result<(), ThemeError> {
        if self.schema_version != 1 {
            return Err(ThemeError::UnsupportedSchema(self.schema_version));
        }
        if !matches!(
            self.meta.base.as_str(),
            "dark" | "darker" | "midnight" | "light"
        ) {
            return Err(ThemeError::InvalidBase(self.meta.base.clone()));
        }
        Ok(())
    }

    /// Resolves all `$palette` references and compiles every token to [`RgbaColor`].
    pub fn compile(&self) -> Result<CompiledTheme, ThemeError> {
        self.validate_header()?;
        let mut resolved_tokens = BTreeMap::new();
        for (token_name, raw_value) in &self.tokens {
            let mut visited = HashSet::new();
            let final_str = resolve_palette_ref(raw_value, &self.palette, &mut visited)?;
            let color = RgbaColor::parse(&final_str).map_err(|source| ThemeError::Color {
                token: token_name.clone(),
                source,
            })?;
            resolved_tokens.insert(token_name.clone(), color);
        }
        Ok(CompiledTheme {
            meta: self.meta.clone(),
            resolved_tokens,
        })
    }
}

fn resolve_palette_ref(
    raw: &str,
    palette: &BTreeMap<String, String>,
    visited: &mut HashSet<String>,
) -> Result<String, ThemeError> {
    let trimmed = raw.trim();
    if let Some(var_name) = trimmed.strip_prefix('$') {
        if !visited.insert(var_name.to_string()) {
            return Err(ThemeError::CircularPaletteRef(var_name.to_string()));
        }
        let target = palette
            .get(var_name)
            .ok_or_else(|| ThemeError::UnknownPaletteRef(var_name.to_string()))?;
        return resolve_palette_ref(target, palette, visited);
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiles_palette_references_and_detects_cycles() {
        let doc = ThemeDocument::from_toml_str(
            r##"
            schema_version = 1
            [meta]
            id = "obsidian"
            name = "Obsidian"
            base = "darker"
            [palette]
            bg = "#0b0d14"
            accent = "$brand"
            brand = "#6366f1"
            [tokens]
            background-base-lower = "$bg"
            background-brand = "$accent"
            "##,
        )
        .unwrap();

        let compiled = doc.compile().unwrap();
        assert_eq!(
            compiled.resolved_tokens["background-base-lower"].to_packed_u32(),
            0x0b0d_14ff
        );
        assert_eq!(
            compiled.resolved_tokens["background-brand"].to_packed_u32(),
            0x6366_f1ff
        );

        let cyclic = ThemeDocument::from_toml_str(
            r#"
            schema_version = 1
            [meta]
            id = "bad"
            name = "Bad"
            base = "dark"
            [palette]
            a = "$b"
            b = "$a"
            [tokens]
            background-brand = "$a"
            "#,
        )
        .unwrap();
        assert!(matches!(
            cyclic.compile().unwrap_err(),
            ThemeError::CircularPaletteRef(_)
        ));
    }
}
