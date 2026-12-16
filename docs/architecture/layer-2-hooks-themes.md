# Layer 2: Native Hooks, Signature Scanning & Theme Engine

**Crates:** `voxcord-theme` (Mana catalog patcher), `voxcord-win-native` (Windows sidebar hook, panel, in-memory theming), `native/macos/voxcord_settings.m` (macOS sidebar hook & panel), `voxcord-launcher` (`macos_native.rs`: Mach-O scanner, clone patching), `tools/sigscan`  
**Responsibility:** Build-specific native hooks into Phoenix (Mana theme tokens, the Settings sidebar, and later native GPUI UI slots) — engineered to minimize fragility under Rust's unstable ABI.

---

## 1. Reality Check: Why Naive C Hooking Breaks on Rust Binaries

Discord Phoenix is a statically linked, fully stripped Rust binary (~340 MB). Two Rust compiler properties dictate our hooking architecture:

1. **Unstable `extern "Rust"` Calling Convention:** `rustc` is free to assign arbitrary registers to arguments, reorder struct fields (unless `#[repr(C)]`), eliminate zero-sized types, and aggressively inline or monomorphize functions across builds.
2. **No Blind `extern "C"` Casts:** Casting an internal Rust function to `extern "C" fn(...)` risks register corruption and hard-to-diagnose crashes after any compiler upgrade.

### Voxcord Hook Hierarchy (Most Stable to Least Stable)

| Priority | Technique | Stability | Typical Use in Voxcord |
|---|---|---|---|
| **1 (Preferred)** | **Data Patch / Global State Override** | High | Overwriting Mana color palettes / token tables directly in memory (zero code-trampoline overhead in the render hot path) |
| **2** | **FFI / C-ABI & OS Framework Hooks** | High | Boundaries into `libdiscord_media_core.dylib`, system frameworks, CEF, Metal/Win32 |
| **3** | **VTable / Trait-Object Hooks** | Medium | GPUI `View` / `Element` trait vtables (discoverable via retained Rust type-name strings) |
| **4 (Last Resort)** | **Register-Aware Inline / Mid-Function Hook** | Low | Used only when no data or vtable anchor exists; exact register mapping stored in `offsets.json` |

---

## 2. Platform Hook Backends

| Platform / Arch | Platform Constraints | Backend (implemented) |
|---|---|---|
| **macOS ARM64 (Apple Silicon)** | Fixed 4-byte instructions; strict W^X enforcement (`vm_protect` / `mach_vm_remap` for code pages); `sys_icache_invalidate` after patching; potential Pointer Authentication (PAC) | Own minimal ARM64 trampoline in `libvoxcord_settings.dylib` (`install_arm64_hook`), installed only after an exact prologue match |
| **Windows x64** | Variable-length x86_64 instructions; RIP-relative instructions must be relocated into trampolines; `VirtualProtect` + `FlushInstructionCache` | Own 14-byte absolute-jump detour + trampoline in `voxcord_win_native.dll` (`sidebar_hook.rs`), installed only after an exact 15-byte prologue match |

> **Decision:** No third-party hook library is used. [Exp 0.4](../recon/exp-0.4-results.md) showed theming needs no code hooks at all, and the only code hook (the Settings sidebar `Vec<SidebarListEntry>::push`) is small enough for hand-written, prologue-verified trampolines. `frida-gum` remains an option if more hooks are added.

---

## 3. Automated Signature Scanning (`tools/sigscan`)

Despite symbol stripping, Phoenix retains ~5,500 first-party `.rs` source paths (`ld_desktop_src/misc/incubator/libdiscord/...`), Rust type names (`gpui::view::ViewElement<...>`), and Mana token strings.

### Offline Analysis Pipeline (`tools/sigscan`)
1. **Locate String Anchors:** Find strings originating from `mana-gpui-tokens/src/...` or type names such as `discord_desktop_user_settings::nav::settings::...`.
2. **Resolve Code XRefs:** Find all `.text` / `__TEXT,__text` instructions referencing those strings (ARM64 `ADRP`+`ADD` pairs; x64 `LEA reg, [rip + disp32]`).
3. **Determine Function Boundaries:** Use unwind metadata (`.pdata` on Windows PE; `__eh_frame` / `__unwind_info` on macOS Mach-O) to find exact function start and end addresses.
4. **Generate Verified Signatures:** Extract wildcarded byte patterns (`??` for relative displacements) and confirm **uniqueness (exactly 1 match)** across the entire binary.

---

## 4. Signed Offset Database (`offsets.json`) — Planned

> **Not implemented yet (Phase 4).** Today no remote offsets are loaded. Native targets are found at runtime by scanning the installed Discord build (`"us-logout"` string → code reference → `Vec<SidebarListEntry>::push`; Mana JSON catalog by content) and verified against exact prologue bytes before patching. On Windows the scan result is cached in `<data_dir>/win_offsets.json`; on macOS `drop_in_place::<SidebarListEntry>` is still a build-specific address that is only used when its prologue matches. The design below is the target for the automated offset pipeline.

Loading unsigned remote offsets and patching machine code is a severe **Remote Code Execution (RCE)** vector if an offset host is compromised. Voxcord enforces cryptographic and structural validation at every step.

### Schema (`offsets.json`)
```json
{
  "schema_version": 1,
  "generated_at": "2026-12-15T15:00:00Z",
  "builds": {
    "<binary_sha256>": {
      "platform": "macos-arm64",
      "phoenix_version": "2.0.101321",
      "channel": "stable",
      "targets": {
        "mana_token_table": {
          "kind": "data_xref",
          "rva": "0x12AB3400",
          "verify_bytes": "F4 4F BE A9 ?? ?? ?? ?? FD 7B 01 A9",
          "verify_offset": 0,
          "required": false
        },
        "gpui_settings_nav": {
          "kind": "function_hook",
          "rva": "0x089F1200",
          "verify_bytes": "?? ?? ?? 90 ?? ?? ?? 91",
          "abi": {
            "calling_convention": "aapcs64_custom",
            "arg_registers": ["x0", "x1"]
          },
          "required": false
        }
      }
    }
  }
}
```

### Three-Stage Runtime Verification
1. **Cryptographic Signature:** `offsets.json` is accepted only if `offsets.json.sig` validates against an **Ed25519 public key compiled directly into `voxcord-core`**.
2. **Exact Build Match:** The running Phoenix binary's `binary_sha256` must match an entry in `builds`.
3. **Local Byte & Section Check:** Before applying any hook or data patch, `voxcord-core` checks that `base_addr + rva` lies inside a valid Phoenix code/data section **and** matches `verify_bytes`. On mismatch, only that target is disabled (`hook.degraded`).

---

## 5. Mana Theme Engine (`voxcord-theme`)

Voxcord themes GPUI without CSS — **and with zero code hooks**:

### Technical Approach (Implemented)
1. **Background (Exp 0.4):** `mana-gpui-tokens` parses an embedded 4-theme JSON catalog (`dark`, `light`, `midnight`, `darker`; **752 semantic color tokens** each) into a writable `LazyLock<[ThemeTokens; 4]>` table at startup ([Exp 0.4](../recon/exp-0.4-results.md)). Every color in that JSON catalog is an exact 9-byte `#rrggbbaa` string.
2. **Exact-Length Catalog Patch:** `voxcord-theme` (`patch_mana_catalog_in_bytes`) locates the embedded catalog and replaces matching 9-byte `#rrggbbaa` strings with the theme's colors — same length, so no offsets shift. Phoenix then builds its token table from the patched catalog on its own.
   - **macOS:** applied to the cloned binary inside Voxcord's isolated APFS copy of Discord (on disk, then re-signed).
   - **Windows:** applied in memory by `voxcord_win_native.dll` while `Discord.exe` is suspended before `main()` (`.rdata` pages temporarily made writable); `Discord.exe` on disk is never modified.
3. **Applying a Theme:** a theme change (Settings → Voxcord → Themes, or `voxcord themes apply`) restarts Discord so the new catalog is parsed. Live reload without a restart is not implemented.
4. **Unknown-Build Fallback:** if the catalog cannot be found or a token does not match, the patch reports it (`tokens_unmatched`) and Discord keeps its stock colors for those tokens.

---

## 6. Native UI Integration (Phase 3 Status)

- **Shipped:** the native **Voxcord** category (`Voxcord`, `Plugins`, `Themes`) in Discord's Settings sidebar on macOS and Windows, via the prologue-verified `Vec<SidebarListEntry>::push` hook, plus an embedded HTML panel (`WKWebView` / `WebView2`) served by `voxcord-ui`.
- **Planned:** declarative **UI slots** for plugins (`registerContextMenuItem`, `registerChatBarButton`, badges) backed by centrally maintained Layer 2 hooks. Plugins will **never** receive raw GPUI pointers or Rust structs, so when Discord updates Phoenix only Voxcord's own hooks need updating — community plugins keep working unchanged.
