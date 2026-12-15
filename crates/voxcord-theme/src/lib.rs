//! Voxcord Mana Theme Engine (`voxcord-theme`): TOML themes, `0xRRGGBBAA` compilation,
//! and Vencord/BetterDiscord CSS variable importer.

pub mod color;
pub mod css_importer;
pub mod theme;

pub use color::{ColorError, HslaColor, RgbaColor};
pub use css_importer::{import_css_theme, CssImportReport};
pub use theme::{CompiledTheme, ThemeAppearance, ThemeDocument, ThemeError, ThemeMeta};
