# Experiment 0.4 Results: Static Analysis, Mana Token Layout & `sigscan` Prototype

> **Date:** December 15, 2026  
> **Target Build:** Discord Phoenix `2.0.101321` (macOS ARM64, `binary_sha256 = b002c4049eea6e95a1f2e7d7e4f8affaf9dcebbbdd2cada4f7474a52f93c62f2`)  
> **Platform Tested:** macOS ARM64 (`aarch64-apple-darwin`) — *Windows x64 parity check pending (`Exp 0.3`)*  
> **Update:** Windows x64 catalog parity was confirmed later; the same embedded JSON catalog is located and patched on Windows by `voxcord-win-native` (`pe_scan.rs`, `theme_patch.rs`). Voxcord patches that JSON catalog (exact-length `#rrggbbaa` strings) rather than the `__DATA` table directly — see [Layer 2](../architecture/layer-2-hooks-themes.md#5-mana-theme-engine-voxcord-theme).  
> **Method:** 100% read-only static inspection of Mach-O segments, ARM64 `ADRP+ADD` XRefs, `dyld` chained fixups, and targeted `objdump -d` disassembly — zero binary modifications.

---

## Executive Summary & Go/No-Go Decision

| Target | Finding (`2.0.101321`, macOS ARM64) | Verdict |
|---|---|---|
| **Target A — Mana Theme Tokens (`mana-gpui-tokens`)** | **Best-case scenario confirmed!** All 4 built-in themes (`dark`, `light`, `midnight`, `darker`) × **752 color tokens** are parsed from an embedded JSON catalog into a **single writable `LazyLock<[ThemeTokens; 4]>` table in `__DATA,__data`** (`stride = 3,112 bytes`, `colors` array at `+0x60`, packed `u32` **`0xRRGGBBAA`**) | **GO — Pure Data Patch (ZERO inline code hooks needed!)** |
| **Target B — Gateway Dispatch (`libdiscord_gateway`)** | Unique string anchor `"gateway: zstd-stream failed; reconnecting with zlib-stream"` resolves to **1 exact ARM64 `ADRP+ADD` XRef** (`rva = 0x8851420`) — reliable fallback if `--proxy-server` is ever restricted | **GO (Fallback Anchor Confirmed)** |
| **Target C — Settings Navigation (`discord_desktop_user_settings`)** | 96 retained Rust page/type names + unique `appearance.rs` location anchor resolve cleanly via chained-fixup pointers (`__DATA_CONST,__const`) to code XRefs (`0x2bf90c`, `0x34900c`) | **GO** |
| **Automated `sigscan` Prototype** | [tools/sigscan/macho_sigscan.py](../../tools/sigscan/macho_sigscan.py) parses Mach-O dynamically (no hardcoded offsets), asserts **`matches == 1`** across targets, and completes in **~7.4 s** in pure Python stdlib on a 340 MB binary | **GO (cross-update test pending next Phoenix release)** |

### Key Architectural Takeaway
**Mana Theming (Layer 2 / Phase 2) requires ZERO inline code hooking!**

Because the active Mana theme table lives in **writable `__DATA,__data`** (`initprot = RW`), `voxcord-theme` can directly overwrite packed `0xRRGGBBAA` color slots in RAM once `LazyLock` initializes — completely avoiding:
- ARM64 W^X page-protection toggles,
- fragile `extern "Rust"` inline function hooks in the GPUI render hot path,
- 0% per-frame rendering overhead, and
- manual maintenance of 752 token names (since the user's own binary embeds the exact token catalog locally!).

---

## Detailed Findings

### 1. Target A — Mana Theme Memory Architecture (`mana-gpui-tokens`)

#### 1.1 Embedded Theme Catalog (`__TEXT,__const`)
- Located at `rva = 0xe8def03` (`byte_size = 223,549` bytes).
- Contains **4 built-in themes** (`dark`, `light`, `midnight`, `darker`), each defining **752 semantic color tokens** (e.g., `background-base-low`, `background-base-lower`, `background-base-lowest`, `background-brand`, `background-accent`, `ansi-*`, etc.) encoded as `#RRGGBBAA` hex strings.

#### 1.2 Static `LazyLock<[ThemeTokens; 4]>` Table in Writable `__DATA,__data`
Disassembly of `mana_gpui_tokens::tokens::themes::theme` (`rva = 0x6a1f134`) and its companion `colors` accessor (`rva = 0x6a1f11c`) revealed the exact runtime layout:

```asm
; colors(theme_id) @ rva 0x6a1f11c
bl   theme                    ; rva 0x6a1f134 -> returns &THEMES[theme_id]
add  x0, x0, #0x60            ; returns &THEMES[theme_id].colors
ret

; theme(theme_id: u8) -> &'static ThemeTokens @ rva 0x6a1f134
adrp x8, <oncelock_page>      ; rva 0x141daef8 (OnceLock state word)
add  x8, x8, #<lo>
ldapr x8, [x8]                ; acquire-load OnceLock state
adrp x20, <table_page>        ; rva 0x141d7e58 ([ThemeTokens; 4] in writable __DATA,__data!)
add  x20, x20, #<lo>
cbnz x8, <lazy_init>          ; initialize on first access
and  x8, x19, #0xff           ; theme_idx = theme_id as usize
mov  w9, #0xc28               ; stride = 3,112 bytes
umaddl x0, w8, w9, x20        ; return &THEMES[theme_idx]
ret
```

#### 1.3 Verified Memory Layout (`ThemeTokens`, `sizeof = 0xc28 = 3,112 bytes`)
- **Total Table Size:** `0x141daef8 - 0x141d7e58 = 0x30a0 = 12,448 bytes = 4 × 3,112 bytes` (exact!).
- **Segment Permissions:** `__DATA` (`0x114104000..0x114270000`, `initprot = 0x3` → **Read + Write**).
- **Per-Theme Struct Layout (`0xc28` bytes):**
  - `0x000..0x060` (96 bytes): Theme metadata header (`name`, `id`, `mode`, etc.).
  - `0x060..0xc20` (`752 × 4 = 3,008 bytes = 0xbc0`): **752 contiguous packed `u32` colors (`0xRRGGBBAA`)**, confirmed by the hex parser immediately following at `rva = 0x6a1f184` (`orr w10, #0xff, w9, lsl #8`).
  - `0xc24`: Theme discriminant byte (`ldrb w8, [x0, #0xc24]`).

#### 1.4 Dynamic Token-to-Offset Mapping Strategy
Rather than hardcoding 752 field offsets per build, `voxcord-theme` can keep token names completely decoupled from Discord updates:
1. At build/CI time (`sigscan`) or locally at startup, map each semantic token name to its `u32` slot index inside `0x060..0xc20` (cross-verifying against the binary's own embedded JSON color tuples across the 4 themes).
2. Store original default colors in memory on first patch so disabling or hot-reloading a theme restores stock Mana colors cleanly.

---

### 2. Target B (Gateway Fallback) & Target C (Settings Navigation)
- **Gateway Transport (`libdiscord_gateway::transport`):**
  - Unique anchor `"gateway: zstd-stream failed; reconnecting with zlib-stream"` → 1 exact `ADRP+ADD` XRef (`rva = 0x8851420`).
  - Not required for Phase 1 since `Exp 0.1` confirmed `--proxy-server` works in Stable, but verified as a clean fallback anchor.
- **Settings Navigation (`discord_desktop_user_settings::nav::settings`):**
  - 96 retained Rust page/type names + unique `appearance.rs` path anchor → 2 chained-fixup `core::panic::Location` records in `__DATA_CONST,__const` (`rva = 0x13532a00`, `0x13536b00`) → direct ARM64 code XRefs (`0x2bf90c`, `0x34900c`).

---

### 3. `sigscan` Prototype Verification
Implemented in [tools/sigscan/macho_sigscan.py](../../tools/sigscan/macho_sigscan.py) (pure Python stdlib, dynamic Mach-O section parsing, zero hardcoded addresses):
- **Runtime:** ~7.4 s on the 340 MB stripped binary (`macos-arm64`).
- **Uniqueness:** Asserts `matches == 1` for `mana_themes_catalog`, `mana_themes_table_rw`, and `gateway_transport_zstd_fallback`.
- **Hook Backend Decision:** For Layer 2 Mana theming, **no external hook library (`frida-gum`, etc.) is needed at all** — direct writable `__DATA` patching suffices. A minimal hook backend will only be evaluated when Phase 3 native GPUI UI slots are implemented.

---

## Remaining Follow-Ups for Exp 0.4
- [ ] **Cross-Build Survival Test:** Re-run `tools/sigscan/macho_sigscan.py` on the **next** Phoenix macOS update to verify automated offset rediscovery without manual edits.
- [ ] **Windows x64 Parity (`Exp 0.3` / `Exp 0.4`):** Add a matching PE/x64 scanner (`tools/sigscan/pe_sigscan.py`) verifying the identical `LazyLock<[ThemeTokens; 4]>` table in `.data` on Windows `Discord.exe`.
