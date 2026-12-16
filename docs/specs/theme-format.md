# Specification: Theme Format, Mana Tokens & CSS Importer

**Crate:** `voxcord-theme`  
**Availability:** Implemented (Phase 2) on macOS ARM64 and Windows x64. Themes are applied by patching Discord's embedded Mana color catalog — macOS in Voxcord's isolated copy of Discord, Windows in memory (see [Layer 2](../architecture/layer-2-hooks-themes.md#5-mana-theme-engine-voxcord-theme)).

> **Implemented today:** TOML themes (schema v1), `[palette]` variables, the color formats in §2, validation (`voxcord themes validate`), the CSS importer (§4), 5 built-in themes in `themes/`, and one-click apply from Discord → Settings → Voxcord → Themes (Discord restarts with the new colors). **Not yet:** JSON themes, `[appearance]` parameters, live reload, plugin token overrides, and the token inspector (§5).

---

## 1. Core Concept: Token-Based Theming Without CSS

Discord Phoenix renders its UI natively using **GPUI** (`gpui-pre`) and the **Mana** design system (`mana-gpui`, `mana-gpui-tokens`) — there is no DOM and no CSS engine.

Instead of fragile CSS selector hacks, Voxcord defines a clean, declarative **TOML theme format** that directly overrides Mana design tokens.

### What Is Supported — and What Is Not
- **Fully supported:** All UI colors (surfaces, text, accents, buttons, status indicators, hover/active states), alpha transparency, contrast tweaks, reusable color palettes, and (where exposed by Mana) density/elevation parameters.
- **Not mapped 1:1:** Arbitrary CSS selectors (`.chat-2ZfjoI > div:nth-child(2)`), arbitrary flexbox/grid layout rewrites, or `::after` pseudo-elements. Popular layout preferences (compact spacing, hiding Nitro/Shop upsells) are planned as dedicated, maintainable toggles.

---

## 2. Voxcord Theme Format (TOML, Schema v1)

Themes are `<name>.toml` files. Built-in themes live in `themes/` (shipped with the install); your own themes go into `<data_dir>/themes/` (see [overview](../architecture/overview.md#4-filesystem-layout)). Excerpt from [`themes/catppuccin-mocha.toml`](../../themes/catppuccin-mocha.toml):

```toml
schema_version = 1

[meta]
id = "catppuccin-mocha"
name = "Catppuccin Mocha"
author = "Community"
version = "1.1.0"
description = "Soothing pastel dark theme for Discord Phoenix"
base = "darker" # "dark" | "darker" | "midnight" | "light" (default: "darker")
homepage = "https://github.com/catppuccin/catppuccin"

# Optional reusable palette variables
[palette]
crust = "#11111b"
mantle = "#181825"
base = "#1e1e2e"
surface0 = "#313244"
text = "#cdd6f4"
subtext0 = "#a6adc8"
overlay0 = "#6c7086"
mauve = "#cba6f7"
red = "#f38ba8"
green = "#a6e3a1"

# Semantic Mana token overrides (real Phoenix token names)
[tokens]
background-base-lowest = "$crust"
background-base-lower = "$mantle"
background-base-low = "$base"
chat-background = "$base"
background-surface-higher = "$surface0"
background-mod-subtle = "$surface0"
background-brand = "$mauve"
control-primary-background-default = "$mauve"
background-feedback-positive = "$green"
background-feedback-critical = "$red"
text-strong = "$text"
text-default = "$text"
text-subtle = "$subtext0"
text-muted = "$overlay0"
icon-default = "$text"

# Optional; parsed but not applied yet
[appearance]
density = "default"
```

Token names must match Phoenix's Mana tokens exactly; unknown names are not an error but are reported as unmatched when the theme is applied.

### Supported Color Formats
- Hex: `#RGB`, `#RRGGBB`, `#RRGGBBAA`
- RGB/RGBA: `rgb(30, 30, 46)`, `rgba(30, 30, 46, 0.85)`
- HSL/HSLA: `hsl(240, 21%, 15%)`, `hsla(240, 21%, 15%, 0.9)`
- Palette reference: `$variable` (resolved at load time; circular references fail validation cleanly)

All colors are compiled once at load time into packed `0xRRGGBBAA` values and written into Discord's catalog as `#rrggbbaa`, so there is zero parsing overhead during rendering.

---

## 3. Mana Tokens

Phoenix `2.0.101321` embeds **752 semantic color tokens** per built-in theme (`dark`, `darker`, `midnight`, `light`; see [Exp 0.4](../recon/exp-0.4-results.md)). Commonly themed tokens, as used by the built-in themes:
- Backgrounds: `background-base-lowest`, `background-base-lower`, `background-base-low`, `background-surface-high`, `background-surface-higher`, `background-surface-highest`, `background-mod-subtle`, `background-mod-normal`, `background-mod-strong`, `background-brand`, `background-accent`, `chat-background`, `chat-background-default`
- Text & icons: `text-strong`, `text-default`, `text-subtle`, `text-muted`, `text-brand`, `icon-default`, `icon-subtle`, `icon-muted`, `channels-default`, `channel-icon`
- Controls & states: `control-primary-background-default`, `control-primary-background-hover`, `interactive-*`, `background-feedback-positive` / `-warning` / `-critical`, `border-subtle`

**Planned:** publish the complete token catalog (extracted with `tools/sigscan`) as a dedicated document and in a token inspector.

---

## 4. Vencord & BetterDiscord CSS Importer

To preserve existing community color themes during the transition to Phoenix, `voxcord-theme` includes a built-in importer (`voxcord themes import <file.theme.css> [-o <out.toml>]`, or the importer on the Themes page in Discord's settings):

### Conversion Pipeline
1. Parses `/** @name ... @author ... @version ... */` headers into `[meta]`.
2. Extracts `:root`, `.theme-dark`, and `.theme-light` blocks and collects CSS custom properties (`--*`).
3. Resolves nested `var(--foo)` references.
4. Maps legacy Electron Discord variables onto Mana tokens, e.g.:

| Legacy Electron / Vencord CSS Variable | Phoenix Mana Token(s) |
|---|---|
| `--background-primary` | `background-base-low`, `chat-background`, `chat-background-default` |
| `--bg-overlay-2` | `background-base-low` |
| `--background-secondary` | `background-base-lower`, `background-surface-high` |
| `--background-secondary-alt` | `background-base-lower`, `background-surface-higher` |
| `--background-tertiary` | `background-base-lowest` |
| `--background-floating` | `background-surface-highest` |
| `--background-modifier-hover` / `-active` / `-selected` | `background-mod-subtle` / `-normal` / `-strong` + `interactive-background-hover` / `-active` / `-selected` |
| `--text-normal` | `text-default`, `icon-default` |
| `--text-muted` | `text-muted`, `icon-muted`, `channels-default`, `channel-icon` |
| `--header-primary` / `--header-secondary` | `text-strong` / `text-subtle` |
| `--interactive-normal` / `-hover` / `-active` | `interactive-text-*`, `interactive-icon-*` |
| `--interactive-muted` | `icon-muted` |
| `--brand-experiment`, `--brand-500` | `background-brand`, `control-primary-background-default` (+ accent/text tokens for `--brand-experiment`) |
| `--status-positive` / `-warning` / `-danger` | `background-feedback-positive` / `-warning` / `-critical` |

The full mapping lives in `crates/voxcord-theme/src/css_importer.rs`.

5. **Transparent Import Report:** Lists every successfully mapped variable alongside any unsupported CSS rules (such as custom layout selectors or background images) that cannot be translated automatically.

---

## 5. Applying Themes, Live Reload & Token Inspector

- **Today:** pick a theme on the Themes page in Discord's settings (or `voxcord themes use <id>` / `voxcord themes apply [<id>]`). Discord restarts with the new colors; **Reset** returns to Discord's stock colors.
- **Planned — File Watcher:** edits to the active `.toml` file validated and applied without a restart; syntax errors shown without breaking the current theme.
- **Planned — Theme Layering:** user themes combined with dynamic plugin overrides (`ctx.theme.setTokens(...)`), priority `Plugin Override > User Theme > Phoenix Default`.
- **Planned — Token Inspector:** searchable list of all Mana tokens with live color pickers and one-click `.toml` export.
