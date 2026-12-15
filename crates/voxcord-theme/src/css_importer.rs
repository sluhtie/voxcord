//! Vencord & BetterDiscord `.theme.css` variable importer (`docs/specs/theme-format.md`).
//!
//! Translates CSS custom properties (`--background-primary`, `--text-normal`, etc.)
//! and nested `var(--foo)` references into a declarative Voxcord TOML theme targeting
//! Discord Phoenix's Mana semantic color tokens.

use std::collections::{BTreeMap, HashSet};

use crate::color::RgbaColor;
use crate::theme::{ThemeAppearance, ThemeDocument, ThemeMeta};

/// Result of importing a Vencord/BetterDiscord `.theme.css` file.
#[derive(Debug, Clone)]
pub struct CssImportReport {
    pub theme: ThemeDocument,
    pub mapped_tokens: usize,
    pub unmapped_variables: Vec<String>,
    pub skipped_rules: usize,
}

/// Canonical mapping from legacy Electron/Vencord/BD CSS variables to verified Phoenix Mana tokens.
const CSS_TO_MANA_MAP: &[(&str, &[&str])] = &[
    (
        "--background-primary",
        &[
            "background-base-low",
            "chat-background",
            "chat-background-default",
        ],
    ),
    ("--bg-overlay-2", &["background-base-low"]),
    (
        "--background-secondary",
        &["background-base-lower", "background-surface-high"],
    ),
    (
        "--background-secondary-alt",
        &["background-base-lower", "background-surface-higher"],
    ),
    ("--background-tertiary", &["background-base-lowest"]),
    ("--background-floating", &["background-surface-highest"]),
    ("--background-accent", &["background-accent"]),
    (
        "--background-modifier-hover",
        &["background-mod-subtle", "interactive-background-hover"],
    ),
    (
        "--background-modifier-active",
        &["background-mod-normal", "interactive-background-active"],
    ),
    (
        "--background-modifier-selected",
        &["background-mod-strong", "interactive-background-selected"],
    ),
    ("--text-normal", &["text-default", "icon-default"]),
    (
        "--text-muted",
        &[
            "text-muted",
            "icon-muted",
            "channels-default",
            "channel-icon",
        ],
    ),
    ("--header-primary", &["text-strong"]),
    ("--header-secondary", &["text-subtle"]),
    (
        "--interactive-normal",
        &["interactive-text-default", "interactive-icon-default"],
    ),
    (
        "--interactive-hover",
        &["interactive-text-hover", "interactive-icon-hover"],
    ),
    (
        "--interactive-active",
        &["interactive-text-active", "interactive-icon-active"],
    ),
    ("--interactive-muted", &["icon-muted"]),
    (
        "--brand-experiment",
        &[
            "background-brand",
            "control-primary-background-default",
            "interactive-accent-background-hover",
            "interactive-accent-background-selected",
            "text-brand",
        ],
    ),
    (
        "--brand-500",
        &["background-brand", "control-primary-background-default"],
    ),
    ("--status-positive", &["background-feedback-positive"]),
    ("--status-warning", &["background-feedback-warning"]),
    ("--status-danger", &["background-feedback-critical"]),
];

/// Parses a Vencord/BetterDiscord `.theme.css` string and produces a Voxcord TOML theme + report.
pub fn import_css_theme(css: &str, fallback_id: &str) -> CssImportReport {
    let mut name = fallback_id.to_string();
    let mut author = "Imported".to_string();
    let mut version = "1.0.0".to_string();
    let mut description = "Imported from Vencord/BetterDiscord CSS theme".to_string();
    let mut homepage: Option<String> = None;

    // 1. Parse JSDoc-style @name / @author / @version / @description / @website headers
    for line in css.lines() {
        let trimmed = line
            .trim()
            .trim_start_matches("/**")
            .trim_start_matches('*')
            .trim();
        if let Some(v) = trimmed.strip_prefix("@name ") {
            name = v.trim().to_string();
        } else if let Some(v) = trimmed.strip_prefix("@author ") {
            author = v.trim().to_string();
        } else if let Some(v) = trimmed.strip_prefix("@version ") {
            version = v.trim().to_string();
        } else if let Some(v) = trimmed.strip_prefix("@description ") {
            description = v.trim().to_string();
        } else if let Some(v) = trimmed
            .strip_prefix("@website ")
            .or_else(|| trimmed.strip_prefix("@source "))
        {
            homepage = Some(v.trim().to_string());
        }
    }

    // 2. Strip /* ... */ comments and collect CSS custom properties + count unsupported selector rules
    let stripped = strip_css_comments(css);
    let mut raw_vars: BTreeMap<String, String> = BTreeMap::new();
    let mut skipped_rules = 0usize;

    for block in stripped.split('}') {
        let Some((selector_part, body)) = block.split_once('{') else {
            continue;
        };
        let selector = selector_part.trim();
        let is_var_scope = selector.contains(":root")
            || selector.contains(".theme-dark")
            || selector.contains(".theme-light");
        let mut had_custom_prop = false;

        for decl in body.split(';') {
            let Some((k, v)) = decl.split_once(':') else {
                continue;
            };
            let prop = k.trim();
            let val = v.trim().trim_end_matches("!important").trim();
            if prop.starts_with("--") && !val.is_empty() {
                raw_vars.insert(prop.to_ascii_lowercase(), val.to_string());
                had_custom_prop = true;
            }
        }
        if !is_var_scope && !had_custom_prop && !selector.is_empty() {
            skipped_rules += 1;
        }
    }

    // 3. Resolve var(--foo) chains and map onto Phoenix Mana tokens
    let mut palette = BTreeMap::new();
    let mut tokens = BTreeMap::new();
    let mut mapped_source_vars = HashSet::new();

    for (css_var, mana_targets) in CSS_TO_MANA_MAP {
        let mut visited = HashSet::new();
        if let Some(resolved_str) = resolve_css_var(css_var, &raw_vars, &mut visited) {
            if let Ok(color) = RgbaColor::parse(&resolved_str) {
                let pal_key = css_var.trim_start_matches("--").replace('-', "_");
                palette.insert(pal_key.clone(), color.to_hex());
                for &mana_token in *mana_targets {
                    tokens.insert(mana_token.to_string(), format!("${pal_key}"));
                }
                mapped_source_vars.insert((*css_var).to_string());
            }
        }
    }

    let unmapped_variables: Vec<String> = raw_vars
        .keys()
        .filter(|k| !mapped_source_vars.contains(*k))
        .cloned()
        .collect();

    let base = if stripped.contains(".theme-light") && !stripped.contains(".theme-dark") {
        "light"
    } else {
        "darker"
    };

    let id = slugify(&name, fallback_id);
    let mapped_tokens = tokens.len();

    CssImportReport {
        theme: ThemeDocument {
            schema_version: 1,
            meta: ThemeMeta {
                id,
                name,
                author,
                version,
                description,
                base: base.to_string(),
                homepage,
            },
            palette,
            tokens,
            appearance: ThemeAppearance::default(),
        },
        mapped_tokens,
        unmapped_variables,
        skipped_rules,
    }
}

fn strip_css_comments(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

fn resolve_css_var(
    var_name: &str,
    vars: &BTreeMap<String, String>,
    visited: &mut HashSet<String>,
) -> Option<String> {
    if !visited.insert(var_name.to_string()) {
        return None;
    }
    let val = vars.get(var_name)?.trim();
    if let Some(inner) = val.strip_prefix("var(").and_then(|s| s.strip_suffix(')')) {
        let (target_var, fallback) = match inner.split_once(',') {
            Some((a, b)) => (a.trim(), Some(b.trim())),
            None => (inner.trim(), None),
        };
        if let Some(res) = resolve_css_var(&target_var.to_ascii_lowercase(), vars, visited) {
            return Some(res);
        }
        return fallback.map(ToOwned::to_owned);
    }
    Some(val.to_string())
}

fn slugify(name: &str, fallback: &str) -> String {
    let slug: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_vencord_css_theme_and_resolves_nested_vars() {
        let css = r#"
        /**
         * @name Catppuccin Mocha
         * @author Community
         * @version 2.1.0
         * @description Soothing pastel dark theme
         */
        :root {
            --my-base: #1e1e2e;
            --background-primary: var(--my-base);
            --background-secondary: #181825;
            --background-tertiary: #11111b;
            --text-normal: #cdd6f4;
            --brand-experiment: #cba6f7;
            --custom-unsupported: 12px;
        }
        .chat-custom-selector { display: none; }
        "#;

        let report = import_css_theme(css, "fallback");
        assert_eq!(report.theme.meta.id, "catppuccin-mocha");
        assert_eq!(report.theme.meta.author, "Community");
        assert!(report.mapped_tokens >= 5);
        assert_eq!(report.skipped_rules, 1);
        assert!(report
            .unmapped_variables
            .contains(&"--custom-unsupported".to_string()));

        let compiled = report.theme.compile().unwrap();
        assert_eq!(
            compiled.resolved_tokens["background-base-low"].to_packed_u32(),
            0x1e1e_2eff
        );
        assert_eq!(
            compiled.resolved_tokens["background-brand"].to_packed_u32(),
            0xcba6_f7ff
        );
    }
}
