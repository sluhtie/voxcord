# Spezifikation: Theme-Format, Mana-Tokens & CSS-Importer

**Crate:** `voxcord-theme`  
**Verfügbarkeit:** Basis-ClientThemes ab Phase 1 (`ClientThemeUnlock`); vollständige Mana-Token-Engine ab Phase 2.

---

## 1. Grundidee: Token-basiertes Theming statt CSS

Discord Phoenix rendert seine Oberfläche nativ über **GPUI** (`gpui-pre`) und das Design-System **Mana** (`mana-gpui`, `mana-gpui-tokens`) — es gibt kein DOM und kein CSS.

Statt CSS-Regeln zu hacken, definiert Voxcord ein sauberes, deklaratives **TOML-Theme-Format** (alternativ JSON), das Mana-Design-Tokens direkt überschreibt.

### Was möglich ist — und was bewusst nicht
- **Voll unterstützt:** Alle Farben (Hintergründe, Text, Akzente, Buttons, Status-Farben, Hover/Active-Zustände), Transparenzen, Kontrast-Anpassungen, abgeleitete Farbpaletten sowie (sofern von Mana unterstützt) Density-/Elevation-Parameter.
- **Nicht 1:1 möglich:** Freie CSS-Selektoren (`.chat-2ZfjoI > div:nth-child(2)`), beliebige Flexbox-/Grid-Umpositionierungen oder `::after`-Pseudo-Elemente. Für besonders beliebte Layout-Wünsche (z. B. kompakte Abstände, Shop/Nitro-Upsell ausblenden) bietet Phase 3 stattdessen explizite, wartbare Toggles.

---

## 2. Voxcord-Theme-Format (TOML, Schema v1)

Themes liegen als `<name>.toml` unter `<Voxcord>/themes/`.

```toml
schema_version = 1

[meta]
id = "catppuccin-mocha"
name = "Catppuccin Mocha"
author = "Community"
version = "1.0.0"
description = "Beruhigendes Pastell-Dark-Theme für Discord Phoenix"
base = "dark" # "dark" | "light" | "midnight" (Fallback für nicht überschriebene Tokens)
homepage = "https://github.com/..."

# Optionale wiederverwendbare Farbvariablen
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

# Semantische Mana-Token-Overrides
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

# Optionale Mana-System-Parameter (soweit in Phase 2 bestätigt)
[appearance]
density = "default" # "compact" | "default" | "cozy"
```

### Unterstützte Farbformate
- Hex: `#RGB`, `#RRGGBB`, `#RRGGBBAA`
- RGB/RGBA: `rgb(30, 30, 46)`, `rgba(30, 30, 46, 0.85)`
- HSL/HSLA: `hsl(240, 21%, 15%)`, `hsla(240, 21%, 15%, 0.9)`
- Palette-Referenz: `$variable` (wird beim Laden aufgelöst; Zyklen werden als Validierungsfehler gemeldet)

Alle Farben werden intern einmalig in das von GPUI erwartete `Hsla` (`f32` x 4) konvertiert, sodass im Render-Loop keinerlei Parsing-Kosten anfallen.

---

## 3. Bekannte & zu kartierende Mana-Tokens

Aus der Recon-Analyse von Phoenix `2.0.101321` wurden bereits erste semantische Token-Namen direkt in der Binary gefunden:
- `background-primary`, `background-secondary`, `background-hover`, `background-active`
- `text-primary`, `text-secondary`, `text-muted`, `text-hover`, `text-active`
- `header-primary`, `interactive-muted`
- Strukturtypen: `mana_gpui_tokens::tokens::Elevation`, `mana_gpui_tokens::density::Density`

**Aufgabe in Phase 2 (`tools/sigscan`):** Vollständigen Token-Katalog direkt aus der Mana-Token-Tabelle des jeweiligen Builds dumpen und als offizielle Referenz (`docs/specs/mana-tokens-catalog.md`) sowie im UI-Token-Inspektor verfügbar machen.

---

## 4. Vencord- & BetterDiscord-CSS-Importer

Damit bestehende Community-Themes beim Umstieg auf Phoenix nicht komplett verloren gehen, bringt `voxcord-theme` einen eingebauten Importer mit (`voxcord themes import <file.theme.css>` oder per Button in `voxcord-ui`):

### Funktionsweise
1. Parst `/** @name ... @author ... @version ... */`-Header für `[meta]`.
2. Extrahiert `:root`, `.theme-dark` und `.theme-light`-Blöcke und liest CSS Custom Properties (`--*`) aus.
3. Löst verschachtelte `var(--foo)`-Referenzen auf.
4. Mappt bekannte Electron-Discord-Variablen auf Mana-Tokens, z. B.:

| Electron / Vencord CSS-Variable | Voxcord Mana-Token |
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

5. **Transparenter Import-Bericht:** Der Importer listet klar auf, welche Variablen erfolgreich gemappt wurden und welche CSS-Regeln (z. B. benutzerdefinierte Layout-Selektoren oder Hintergrundbilder) nicht automatisch übernommen werden konnten.

---

## 5. Live-Reload & Token-Inspektor

- **File-Watcher:** Änderungen an der aktiven `.toml`-Datei werden innerhalb von <100 ms validiert, atomar übernommen und per GPUI-Redraw sichtbar gemacht. Syntaxfehler zeigen einen nicht-blockierenden Toast/Log-Eintrag, ohne das bisherige Theme zu zerstören.
- **Theme-Layering:** Ein aktives Basis-Theme kann mit dynamischen Plugin-Overrides (`ctx.theme.setTokens(...)`) kombiniert werden (Priorität: Plugin-Override > User-Theme > Phoenix-Default).
- **Token-Inspektor (in `voxcord-ui`):** Liste aller verfügbaren Mana-Tokens mit Live-Farbpicker, Suche und Export als fertige `.toml`-Datei — ideal zum Erstellen neuer Themes.
