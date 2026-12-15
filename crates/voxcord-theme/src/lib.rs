//! Voxcord Mana Theme Engine (`voxcord-theme`): TOML themes, `0xRRGGBBAA` compilation,
//! Vencord/BetterDiscord CSS variable importer, theme discovery/watching, and exact-length
//! embedded Mana catalog patching.

pub mod catalog;
pub mod color;
pub mod css_importer;
pub mod theme;

pub use catalog::{
    discover_themes, find_mana_catalog_range, patch_mana_catalog_in_bytes, CatalogError,
    CatalogPatchReport, DiscoveredTheme, ThemeWatcher,
};
pub use color::{ColorError, HslaColor, RgbaColor};
pub use css_importer::{import_css_theme, CssImportReport};
pub use theme::{CompiledTheme, ThemeAppearance, ThemeDocument, ThemeError, ThemeMeta};
