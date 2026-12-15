# Layer 2: Native Hooks, Signature Scanning & Theme Engine

**Crates:** `voxcord-core`, `voxcord-theme`, `tools/sigscan`  
**Responsibility:** Build-specific native hooks into Phoenix (Mana theme tokens and later native GPUI UI slots) — engineered to minimize fragility under Rust's unstable ABI and protected against untrusted offsets.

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

| Platform / Arch | Platform Constraints | Planned Backend |
|---|---|---|
| **macOS ARM64 (Apple Silicon)** | Fixed 4-byte instructions; strict W^X enforcement (`vm_protect` / `mach_vm_remap` for code pages); `sys_icache_invalidate` after patching; potential Pointer Authentication (PAC) | **Frida Gum** (`frida-gum` static lib) or minimal custom ARM64 trampoline engine (evaluated in `Exp 0.4`) |
| **Windows x64** | Variable-length x86_64 instructions; RIP-relative instructions must be relocated into trampolines; `VirtualProtect` + `FlushInstructionCache` | **Frida Gum** or `retour`/`minhook`-class library (sharing `frida-gum` avoids maintaining two instruction relocators) |

> **Recommendation:** Statically linking `frida-gum` (without Frida Server/Gadget overhead) provides battle-tested ARM64 and x86_64 instruction relocation under a unified API across both initial target platforms. Final selection occurs in `Exp 0.4`.

---

## 3. Automated Signature Scanning (`tools/sigscan`)

Despite symbol stripping, Phoenix retains ~5,500 first-party `.rs` source paths (`ld_desktop_src/misc/incubator/libdiscord/...`), Rust type names (`gpui::view::ViewElement<...>`), and Mana token strings.

### Offline Analysis Pipeline (`tools/sigscan`)
1. **Locate String Anchors:** Find strings originating from `mana-gpui-tokens/src/...` or type names such as `discord_desktop_user_settings::nav::settings::...`.
2. **Resolve Code XRefs:** Find all `.text` / `__TEXT,__text` instructions referencing those strings (ARM64 `ADRP`+`ADD` pairs; x64 `LEA reg, [rip + disp32]`).
3. **Determine Function Boundaries:** Use unwind metadata (`.pdata` on Windows PE; `__eh_frame` / `__unwind_info` on macOS Mach-O) to find exact function start and end addresses.
4. **Generate Verified Signatures:** Extract wildcarded byte patterns (`??` for relative displacements) and confirm **uniqueness (exactly 1 match)** across the entire binary.

---

## 4. Signed Offset Database (`offsets.json`)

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

Phase 2 delivers fast, crash-safe theming for GPUI without CSS — **and with zero inline code hooks**:

### Technical Approach (Confirmed in `Exp 0.4`)
1. **Writable Static Theme Table (`LazyLock<[ThemeTokens; 4]>`):** Confirmed in [Exp 0.4](../recon/exp-0.4-results.md) on macOS ARM64 (`2.0.101321`):
   - `mana-gpui-tokens` parses an embedded 4-theme JSON catalog (`dark`, `light`, `midnight`, `darker`; **752 semantic color tokens** each) into a single **writable `__DATA,__data` array** (`4 × 3,112 bytes = 12,448 bytes`, guarded by an adjacent `OnceLock` state word).
   - Each theme's `Colors` block starts at offset `+0x60` and stores **752 contiguous packed `u32` (`0xRRGGBBAA`)** color entries.
   - **Direct Data Patch (0% render-loop overhead, zero W^X/ABI hooks):** Once initialized, `voxcord-theme` backs up stock defaults and overwrites target `u32` color slots directly in writable RAM, then triggers a GPUI window redraw.
2. **Live Reload:** A file watcher (`notify` crate) monitors `Voxcord/themes/`. Saving a `.toml` file re-parses and validates it, writes updated `0xRRGGBBAA` slots to the active theme struct, and triggers a redraw.
3. **Unknown-Build Fallback:** If `sigscan` / `offsets.json` has not yet published offsets for a brand-new Phoenix build, `voxcord-theme` cleanly degrades while native `ClientTheme` presets unlocked via Layer 1 remain functional.

---

## 6. Phase 3 Outlook: Native UI Integration

Native GPUI UI hooks (Settings tab, context menus, chat bar buttons, badges) follow the same decoupling rule as plugins:
- Plugins **never** receive raw GPUI pointers or Rust structs.
- `voxcord-core` exposes a small set of declarative **UI slots** (`registerContextMenuItem`, `registerChatBarButton`, `registerSettingsPanel`) backed by centrally maintained Layer 2 hooks.
- When Discord updates Phoenix, only `voxcord-core` needs updated offsets — community plugins keep working unchanged.
