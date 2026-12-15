//! Discovery, file-change watching, and exact-length Mana JSON catalog patching.
//!
//! Grounded in Phase 0 Experiment 0.4 (`docs/recon/exp-0.4-results.md`):
//! Discord Phoenix embeds a 4-theme Mana JSON catalog (`dark`, `light`, `midnight`,
//! `darker`) where every semantic color token value is an exact 9-byte `#rrggbbaa`
//! lowercase hex string. Patching a local copy (such as a macOS APFS CoW clone)
//! replaces only matching 9-byte hex strings in-place without shifting any binary
//! offset or requiring `unsafe` code.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::Serialize;
use thiserror::Error;

use crate::color::RgbaColor;
use crate::theme::{CompiledTheme, ThemeDocument, ThemeError};

#[derive(Debug, Error)]
pub enum CatalogError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("embedded Mana theme JSON catalog not found in binary")]
    CatalogNotFound,
    #[error("failed to parse embedded Mana JSON catalog: {0}")]
    InvalidCatalogJson(String),
    #[error("target base theme '{0}' not found in embedded Mana catalog")]
    BaseThemeNotFound(String),
}

/// Metadata summary of a discovered `.toml` theme file.
#[derive(Debug, Clone, Serialize)]
pub struct DiscoveredTheme {
    pub id: String,
    pub name: String,
    pub author: String,
    pub version: String,
    pub description: String,
    pub base: String,
    pub token_count: usize,
    pub preview_colors: Vec<String>,
    pub path: PathBuf,
}

/// Scans one or more directories for valid Voxcord `.toml` theme files.
/// Later directories override earlier directories when two themes share the same `id`.
pub fn discover_themes(dirs: &[PathBuf]) -> Vec<DiscoveredTheme> {
    let mut by_id: BTreeMap<String, DiscoveredTheme> = BTreeMap::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("toml"))
            .collect();
        paths.sort();

        for path in paths {
            if let Ok(doc) = ThemeDocument::load_from_file(&path) {
                if let Ok(compiled) = doc.compile() {
                    let preview_keys = [
                        "background-base-lowest",
                        "background-base-lower",
                        "background-base-low",
                        "background-brand",
                        "text-default",
                    ];
                    let preview_colors: Vec<String> = preview_keys
                        .iter()
                        .filter_map(|k| compiled.resolved_tokens.get(*k))
                        .map(|c| c.to_hex())
                        .collect();
                    by_id.insert(
                        compiled.meta.id.clone(),
                        DiscoveredTheme {
                            id: compiled.meta.id,
                            name: compiled.meta.name,
                            author: compiled.meta.author,
                            version: compiled.meta.version,
                            description: compiled.meta.description,
                            base: compiled.meta.base,
                            token_count: compiled.resolved_tokens.len(),
                            preview_colors,
                            path,
                        },
                    );
                }
            }
        }
    }
    by_id.into_values().collect()
}

/// Lightweight modification-time watcher for live theme recompilation without background threads.
#[derive(Debug, Clone)]
pub struct ThemeWatcher {
    path: PathBuf,
    last_modified: Option<SystemTime>,
}

impl ThemeWatcher {
    pub fn new(path: PathBuf) -> Self {
        let last_modified = fs::metadata(&path).and_then(|m| m.modified()).ok();
        Self {
            path,
            last_modified,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns `Some(Ok(CompiledTheme))` if the file changed on disk since the last check.
    pub fn poll_reload(&mut self) -> Option<Result<CompiledTheme, ThemeError>> {
        let current = fs::metadata(&self.path).and_then(|m| m.modified()).ok()?;
        if self.last_modified == Some(current) {
            return None;
        }
        self.last_modified = Some(current);
        Some(ThemeDocument::load_from_file(&self.path).and_then(|doc| doc.compile()))
    }
}

/// Summary produced after patching the embedded Mana JSON catalog in a cloned Phoenix binary.
#[derive(Debug, Clone, Serialize)]
pub struct CatalogPatchReport {
    pub catalog_offset: usize,
    pub catalog_len: usize,
    pub target_themes: Vec<String>,
    pub tokens_patched: usize,
    pub tokens_unmatched: usize,
}

/// Locates the embedded Mana JSON catalog byte range `(start, end)` inside `binary`.
pub fn find_mana_catalog_range(binary: &[u8]) -> Result<(usize, usize), CatalogError> {
    const MARKER: &[u8] = br#""midnight""#;
    let mut search_from = 0usize;

    while let Some(rel) = find_subslice(&binary[search_from..], MARKER) {
        let pos = search_from + rel;
        let win_start = pos.saturating_sub(220_000);
        let win_end = (pos + 320_000).min(binary.len());
        let window = &binary[win_start..win_end];

        if let Some(themes_rel) = find_subslice(window, br#""themes""#) {
            // Walk backwards from `"themes"` to find the opening `{` of the catalog root object.
            let mut cursor = themes_rel;
            while let Some(brace_rel) = rfind_byte(&window[..cursor], b'{') {
                let candidate = &window[brace_rel..];
                if let Some(json_len) = find_balanced_json_object_len(candidate) {
                    if let Ok(text) = std::str::from_utf8(&candidate[..json_len]) {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(text) {
                            let valid = val
                                .get("themes")
                                .and_then(serde_json::Value::as_array)
                                .is_some_and(|arr| {
                                    arr.iter().any(|t| {
                                        t.get("id").and_then(serde_json::Value::as_str)
                                            == Some("midnight")
                                            && t.get("colors")
                                                .and_then(serde_json::Value::as_object)
                                                .is_some()
                                    })
                                });
                            if valid {
                                let start = win_start + brace_rel;
                                return Ok((start, start + json_len));
                            }
                        }
                    }
                }
                if brace_rel == 0 {
                    break;
                }
                cursor = brace_rel;
            }
        }
        search_from = pos + MARKER.len();
    }

    Err(CatalogError::CatalogNotFound)
}

/// Patches matching 9-byte `#rrggbbaa` color values inside a cloned binary's embedded Mana JSON
/// catalog in-place without changing a single byte offset.
///
/// When `patch_all_dark_variants` is `true` and `theme.meta.base` is a dark variant
/// (`dark`, `darker`, or `midnight`), all three dark variants receive the token overrides
/// so the theme applies regardless of which dark preset the user selected in Discord.
pub fn patch_mana_catalog_in_bytes(
    binary: &mut [u8],
    theme: &CompiledTheme,
    patch_all_dark_variants: bool,
) -> Result<CatalogPatchReport, CatalogError> {
    let (cat_start, cat_end) = find_mana_catalog_range(binary)?;
    let catalog_slice = &mut binary[cat_start..cat_end];

    // Expand legacy alias token names onto real verified Phoenix Mana token keys when not overridden.
    let expanded = expand_mana_aliases(&theme.resolved_tokens);

    let target_ids: Vec<&str> = if patch_all_dark_variants
        && matches!(theme.meta.base.as_str(), "dark" | "darker" | "midnight")
    {
        vec!["dark", "darker", "midnight"]
    } else {
        vec![theme.meta.base.as_str()]
    };

    // Locate byte spans for each theme object inside `"themes":[ ... ]`
    let (matched_targets, all_replacements, matched_token_names) = {
        let catalog_str = std::str::from_utf8(catalog_slice)
            .map_err(|e| CatalogError::InvalidCatalogJson(e.to_string()))?;
        let theme_spans = find_theme_object_spans(catalog_str)?;

        let mut matched_targets = Vec::new();
        let mut all_replacements: Vec<(usize, [u8; 9])> = Vec::new();
        let mut matched_token_names = std::collections::HashSet::new();

        for target_id in &target_ids {
            let Some(&(obj_start, obj_end)) = theme_spans.get(*target_id) else {
                continue;
            };
            matched_targets.push((*target_id).to_string());

            let obj_str = &catalog_str[obj_start..obj_end];
            let Some(colors_key_rel) = obj_str.find(r#""colors""#) else {
                continue;
            };
            let Some(brace_offset_rel) = obj_str[colors_key_rel..].find('{') else {
                continue;
            };
            let colors_start = obj_start + colors_key_rel + brace_offset_rel;
            let Some(colors_len) =
                find_balanced_json_object_len(&catalog_str.as_bytes()[colors_start..obj_end])
            else {
                continue;
            };
            let colors_end = colors_start + colors_len;

            let colors_str = &catalog_str[colors_start..colors_end];
            let colors_bytes = colors_str.as_bytes();
            for (token_name, color) in &expanded {
                let key_needle = format!("\"{token_name}\"");
                let mut search_pos = 0usize;
                while let Some(rel) = colors_str[search_pos..].find(&key_needle) {
                    let mut p = search_pos + rel + key_needle.len();
                    // Skip whitespace, ':', whitespace, opening '"'
                    while p < colors_bytes.len() && colors_bytes[p].is_ascii_whitespace() {
                        p += 1;
                    }
                    if p < colors_bytes.len() && colors_bytes[p] == b':' {
                        p += 1;
                        while p < colors_bytes.len() && colors_bytes[p].is_ascii_whitespace() {
                            p += 1;
                        }
                        if p + 11 <= colors_bytes.len()
                            && colors_bytes[p] == b'"'
                            && colors_bytes[p + 1] == b'#'
                            && colors_bytes[p + 10] == b'"'
                        {
                            let abs_start = colors_start + p + 1; // points at '#'
                            let hex_lower = format_rgba9(*color);
                            all_replacements.push((abs_start, hex_lower));
                            matched_token_names.insert(token_name.clone());
                            search_pos = p + 11;
                            continue;
                        }
                    }
                    search_pos = search_pos + rel + key_needle.len();
                }
            }
        }
        (matched_targets, all_replacements, matched_token_names)
    };

    if matched_targets.is_empty() {
        return Err(CatalogError::BaseThemeNotFound(theme.meta.base.clone()));
    }

    let total_patched = all_replacements.len();
    for (abs_start, hex9) in all_replacements {
        catalog_slice[abs_start..abs_start + 9].copy_from_slice(&hex9);
    }

    let tokens_unmatched = theme
        .resolved_tokens
        .keys()
        .filter(|k| !matched_token_names.contains(*k))
        .count();

    Ok(CatalogPatchReport {
        catalog_offset: cat_start,
        catalog_len: cat_end - cat_start,
        target_themes: matched_targets,
        tokens_patched: total_patched,
        tokens_unmatched,
    })
}

fn format_rgba9(c: RgbaColor) -> [u8; 9] {
    let s = format!("#{:02x}{:02x}{:02x}{:02x}", c.r, c.g, c.b, c.a);
    let mut out = [0u8; 9];
    out.copy_from_slice(s.as_bytes());
    out
}

/// Expands common theme token aliases onto verified Discord Phoenix Mana token names
/// without overwriting any explicit token set by the theme author.
fn expand_mana_aliases(tokens: &BTreeMap<String, RgbaColor>) -> BTreeMap<String, RgbaColor> {
    let mut out = tokens.clone();

    const ALIASES: &[(&str, &[&str])] = &[
        (
            "background-base-low",
            &["chat-background", "chat-background-default"],
        ),
        (
            "background-base-lower",
            &["background-surface-high", "background-surface-higher"],
        ),
        ("background-mod-subtle", &["interactive-background-hover"]),
        (
            "background-mod-normal",
            &[
                "interactive-background-active",
                "background-surface-highest",
            ],
        ),
        (
            "background-brand",
            &[
                "control-primary-background-default",
                "interactive-accent-background-hover",
                "interactive-accent-background-selected",
                "text-brand",
            ],
        ),
        ("header-primary", &["text-strong"]),
        ("header-secondary", &["text-subtle"]),
        (
            "text-default",
            &[
                "icon-default",
                "interactive-text-hover",
                "interactive-text-active",
            ],
        ),
        (
            "text-muted",
            &["icon-muted", "channels-default", "channel-icon"],
        ),
        (
            "interactive-normal",
            &["interactive-text-default", "interactive-icon-default"],
        ),
        (
            "interactive-hover",
            &["interactive-text-hover", "interactive-icon-hover"],
        ),
        (
            "interactive-active",
            &["interactive-text-active", "interactive-icon-active"],
        ),
    ];

    for (src, targets) in ALIASES {
        if let Some(&color) = tokens.get(*src) {
            for &dst in *targets {
                out.entry(dst.to_string()).or_insert(color);
            }
        }
    }
    out
}

fn find_theme_object_spans(
    catalog_str: &str,
) -> Result<BTreeMap<String, (usize, usize)>, CatalogError> {
    let themes_pos = catalog_str
        .find(r#""themes""#)
        .ok_or_else(|| CatalogError::InvalidCatalogJson("missing themes array".into()))?;
    let arr_start = catalog_str[themes_pos..]
        .find('[')
        .map(|i| themes_pos + i)
        .ok_or_else(|| CatalogError::InvalidCatalogJson("missing '[' after themes".into()))?;

    let mut spans = BTreeMap::new();
    let bytes = catalog_str.as_bytes();
    let mut i = arr_start + 1;
    while i < bytes.len() {
        match bytes[i] {
            b']' => break,
            b'{' => {
                let Some(len) = find_balanced_json_object_len(&bytes[i..]) else {
                    break;
                };
                let obj_str = &catalog_str[i..i + len];
                if let Some(id) = extract_theme_id(obj_str) {
                    spans.insert(id, (i, i + len));
                }
                i += len;
            }
            _ => i += 1,
        }
    }
    Ok(spans)
}

fn extract_theme_id(obj_str: &str) -> Option<String> {
    let needle = r#""id""#;
    let mut search = 0usize;
    let bytes = obj_str.as_bytes();
    while let Some(rel) = obj_str[search..].find(needle) {
        let mut p = search + rel + needle.len();
        while p < bytes.len() && bytes[p].is_ascii_whitespace() {
            p += 1;
        }
        if p < bytes.len() && bytes[p] == b':' {
            p += 1;
            while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if p < bytes.len() && bytes[p] == b'"' {
                let start = p + 1;
                if let Some(end_rel) = obj_str[start..].find('"') {
                    return Some(obj_str[start..start + end_rel].to_string());
                }
            }
        }
        search = search + rel + needle.len();
    }
    None
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn rfind_byte(haystack: &[u8], needle: u8) -> Option<usize> {
    haystack.iter().rposition(|&b| b == needle)
}

fn find_balanced_json_object_len(bytes: &[u8]) -> Option<usize> {
    if bytes.first().copied() != Some(b'{') {
        return None;
    }
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escape = false;

    for (idx, &b) in bytes.iter().enumerate() {
        if in_str {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_str = false;
            }
            continue;
        }
        match b {
            b'"' => in_str = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx + 1);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patches_embedded_mana_catalog_exact_length_in_place() {
        let catalog = r##"{"name":"Mana","themes":[{"id":"dark","colors":{"background-base-low":"#313338ff","background-brand":"#5865f2ff","text-default":"#dbdee1ff"}},{"id":"darker","colors":{"background-base-low":"#202024ff","background-brand":"#5865f2ff","chat-background":"#323339ff","text-default":"#efeff1ff"}},{"id":"midnight","colors":{"background-base-low":"#000000ff","background-brand":"#5865f2ff","text-default":"#efeff1ff"}},{"id":"light","colors":{"background-base-low":"#ffffffff","background-brand":"#5865f2ff","text-default":"#111111ff"}}]}"##;
        let mut fake_binary = Vec::new();
        fake_binary.extend_from_slice(b"\x00\x01FAKE_MACHO_HEADER\x00");
        fake_binary.extend_from_slice(catalog.as_bytes());
        fake_binary.extend_from_slice(b"\x00TRAILING_SECTION\x00");
        let orig_len = fake_binary.len();

        let toml = r##"
schema_version = 1
[meta]
id = "test-cat"
name = "Test Cat"
base = "darker"
[tokens]
background-base-low = "#1e1e2e"
background-brand = "#cba6f7"
text-default = "#cdd6f4"
"##;
        let compiled = ThemeDocument::from_toml_str(toml)
            .unwrap()
            .compile()
            .unwrap();
        let report = patch_mana_catalog_in_bytes(&mut fake_binary, &compiled, true).unwrap();

        assert_eq!(fake_binary.len(), orig_len);
        assert_eq!(report.target_themes, vec!["dark", "darker", "midnight"]);
        assert!(report.tokens_patched >= 9);

        // Verify valid JSON after patching and light theme untouched
        let patched_json = std::str::from_utf8(
            &fake_binary[report.catalog_offset..report.catalog_offset + report.catalog_len],
        )
        .unwrap();
        let val: serde_json::Value = serde_json::from_str(patched_json).unwrap();
        let themes = val["themes"].as_array().unwrap();
        let darker = themes.iter().find(|t| t["id"] == "darker").unwrap();
        assert_eq!(darker["colors"]["background-base-low"], "#1e1e2eff");
        assert_eq!(darker["colors"]["chat-background"], "#1e1e2eff");
        assert_eq!(darker["colors"]["background-brand"], "#cba6f7ff");
        let light = themes.iter().find(|t| t["id"] == "light").unwrap();
        assert_eq!(light["colors"]["background-base-low"], "#ffffffff");
    }

    #[test]
    fn discovers_and_watches_theme_file() {
        let dir = std::env::temp_dir().join(format!("voxcord-theme-watch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.toml");
        fs::write(
            &file,
            "schema_version = 1\n[meta]\nid = \"sample\"\nname = \"Sample\"\nbase = \"darker\"\n[tokens]\nbackground-base-low = \"#112233\"\n",
        )
        .unwrap();

        let found = discover_themes(std::slice::from_ref(&dir));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "sample");

        let mut watcher = ThemeWatcher::new(file.clone());
        assert!(watcher.poll_reload().is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
