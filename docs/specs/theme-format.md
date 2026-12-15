# Specification: Theme Format, Mana Tokens & CSS Importer

**Crate:** `voxcord-theme`  
**Availability:** Baseline native client themes in Phase 1 (`ClientThemeUnlock`); full Mana token engine in Phase 2.

---

## 1. Core Concept: Token-Based Theming Without CSS

Discord Phoenix renders its UI natively using **GPUI** (`gpui-pre`) and the **Mana** design system (`mana-gpui`, `mana-gpui-tokens`) — there is no DOM and no CSS engine.

Instead of fragile CSS selector hacks, Voxcord defines a clean, declarative **TOML theme format** (with JSON also supported) that directly overrides Mana design tokens.

### What Is Supported — and What Is Not
- **Fully supported:** All UI colors (surfaces, text, accents, buttons, status indicators, hover/active states), alpha transparency, contrast tweaks, reusable color palettes, and (where exposed by Mana) density/elevation parameters.
- **Not mapped 1:1:** Arbitrary CSS selectors (`.chat-2ZfjoI > div:nth-child(2)`), arbitrary flexbox/grid layout rewrites, or `::after` pseudo-elements. Popular layout preferences (compact spacing, hiding Nitro/Shop upsells) are instead provided as dedicated, maintainable toggles in Phase 3.

---

## 2. Voxcord Theme Format (TOML, Schema v1)

Themes are stored as `<name>.toml` under `<Voxcord>/themes/`.

```toml
schema_version = 1

[meta]
id = "catppuccin-mocha"
name = "Catppuccin Mocha"
author = "Community"
version = "1.0.0"
description = "Soothing pastel dark theme for Discord Phoenix"
base = "dark" # "dark" | "light" | "midnight" (fallback for unspecified tokens)
homepage = "https://github.com/..."

# Optional reusable palette variables
[palette]
crust = "#11111b"
mantle = "#181825"
base = "#1e1e2e"
surface0 = "#313244"
surface1 = "#45475a"
text = "#cdd6f4"
subtext0 = "#a6adc8"
overlay0 = "#6c7086"
mauve = "#cba6f7"
red = "#f38ba8"
green = "#a6e3a1"

# Semantic Mana token overrides
[tokens]
background-primary = "$base"
background-secondary = "$mantle"
background-tertiary = "$crust"
background-hover = "$surface0"
background-active = "$surface1"

text-primary = "$text"
text-secondary = "$subtext0"
text-muted = "$overlay0"
text-hover = "$text"
text-active = "$text"

header-primary = "$text"
interactive-muted = "$overlay0"

brand-500 = "$mauve"
status-positive = "$green"
status-danger = "$red"

# Optional Mana system parameters (confirmed in Phase 2)
[appearance]
density = "default" # "compact" | "default" | "cozy"
```

### Supported Color Formats
- Hex: `#RGB`, `#RRGGBB`, `#RRGGBBAA`
- RGB/RGBA: `rgb(30, 30, 46)`, `rgba(30, 30, 46, 0.85)`
- HSL/HSLA: `hsl(240, 21%, 15%)`, `hsla(240, 21%, 15%, 0.9)`
- Palette reference: `$variable` (resolved at load time; circular references fail validation cleanly)

All colors are parsed once at load time into GPUI's native `Hsla` (`f32` × 4) representation so there is zero parsing overhead during rendering.

---

## 3. Known & Planned Mana Tokens

Initial recon of Phoenix `2.0.101321` already uncovered semantic token names directly inside the binary:
- `background-primary`, `background-secondary`, `background-hover`, `background-active`
- `text-primary`, `text-secondary`, `text-muted`, `text-hover`, `text-active`
- `header-primary`, `interactive-muted`
- Structural types: `mana_gpui_tokens::tokens::Elevation`, `mana_gpui_tokens::density::Density`

**Phase 2 Deliverable (`tools/sigscan`):** Extract the complete token catalog directly from the Mana token table and publish it as `docs/specs/mana-tokens-catalog.md` as well as inside the `voxcord-ui` Token Inspector.

---

## 4. Vencord & BetterDiscord CSS Importer

To preserve existing community color themes during the transition to Phoenix, `voxcord-theme` includes a built-in importer (`voxcord themes import <file.theme.css>` or via `voxcord-ui`):

### Conversion Pipeline
1. Parses `/** @name ... @author ... @version ... */` headers into `[meta]`.
2. Extracts `:root`, `.theme-dark`, and `.theme-light` blocks and collects CSS custom properties (`--*`).
3. Resolves nested `var(--foo)` references.
4. Maps legacy Electron Discord variables onto Mana tokens, e.g.:

| Legacy Electron / Vencord CSS Variable | Voxcord Mana Token |
|---|---|
| `--background-primary`, `--bg-overlay-2` | `background-primary` |
| `--background-secondary`, `--background-secondary-alt` | `background-secondary` |
| `--background-tertiary` | `background-tertiary` |
| `--background-modifier-hover` | `background-hover` |
| `--background-modifier-active`, `--background-modifier-selected` | `background-active` |
| `--text-normal` | `text-primary` |
| `--text-muted` | `text-muted` |
| `--header-primary` | `header-primary` |
| `--interactive-muted` | `interactive-muted` |
| `--brand-experiment`, `--brand-500` | `brand-500` |

5. **Transparent Import Report:** Lists every successfully mapped variable alongside any unsupported CSS rules (such as custom layout selectors or background images) that cannot be translated automatically.

---

## 5. Live Reload & Token Inspector

- **File Watcher:** Edits to the active `.toml` file are validated, atomically swapped, and rendered via a GPUI redraw in <100 ms. Syntax errors show a non-blocking toast/log error without breaking the currently applied theme.
- **Theme Layering:** Active user themes combine cleanly with dynamic plugin overrides (`ctx.theme.setTokens(...)`), using priority order: `Plugin Override > User Theme > Phoenix Default`.
- **Token Inspector (in `voxcord-ui`):** Searchable list of all Mana tokens with live color pickers and one-click `.toml` export for authoring new themes.
