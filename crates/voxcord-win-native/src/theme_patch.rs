//! In-memory Mana JSON catalog patcher for Windows (`DLL_PROCESS_ATTACH`).
//!
//! Runs while `Discord.exe` is suspended before `main()`, temporarily marking the in-memory
//! `.rdata` Mana catalog pages `PAGE_READWRITE`, applying exact-length 9-byte `#rrggbbaa`
//! replacements via `voxcord_theme::patch_mana_catalog_in_bytes`, and restoring `PAGE_READONLY`.
//! The original `Discord.exe` on disk is never modified.

#![cfg(windows)]

use std::ffi::c_void;
use std::path::Path;

use anyhow::{bail, Context, Result};
use windows::Win32::System::Memory::{VirtualProtect, PAGE_PROTECTION_FLAGS, PAGE_READWRITE};

use voxcord_theme::{patch_mana_catalog_in_bytes, CatalogPatchReport, ThemeDocument};

/// Maximum fallback span when `catalog_len` was not explicitly supplied by the launcher.
const FALLBACK_CATALOG_SPAN: usize = 512 * 1024;

/// Compiles `theme_path` and patches the in-memory Mana JSON catalog at `image_base + catalog_rva`.
///
/// # Safety
/// `image_base` must be the loaded module base of `Discord.exe` and `catalog_rva` must point to
/// the embedded Mana JSON catalog inside its `.rdata` section while the main thread is suspended.
pub unsafe fn apply_in_memory_theme_patch(
    image_base: usize,
    catalog_rva: u64,
    catalog_len: Option<usize>,
    theme_path: &Path,
    patch_all_dark: bool,
) -> Result<CatalogPatchReport> {
    if image_base == 0 || catalog_rva == 0 {
        bail!("invalid image base or catalog RVA");
    }

    let doc = ThemeDocument::load_from_file(theme_path)
        .with_context(|| format!("failed to parse theme {}", theme_path.display()))?;
    let compiled = doc
        .compile()
        .with_context(|| format!("failed to compile theme {}", theme_path.display()))?;

    let base_ptr = image_base
        .checked_add(catalog_rva as usize)
        .context("catalog pointer overflow")? as *mut u8;

    // Determine exact catalog span before changing page protection.
    let span_len = match catalog_len {
        Some(len) if len > 0 => len,
        _ => {
            let probe = std::slice::from_raw_parts(base_ptr as *const u8, FALLBACK_CATALOG_SPAN);
            let (start, end) = voxcord_theme::find_mana_catalog_range(probe)
                .context("failed to locate Mana catalog in memory")?;
            if start != 0 {
                bail!("catalog RVA did not align with catalog start (delta={start})");
            }
            end - start
        }
    };

    let mut old_protect = PAGE_PROTECTION_FLAGS(0);
    VirtualProtect(
        base_ptr as *const c_void,
        span_len,
        PAGE_READWRITE,
        &mut old_protect,
    )
    .context("VirtualProtect(PAGE_READWRITE) on .rdata Mana catalog failed")?;

    let slice = std::slice::from_raw_parts_mut(base_ptr, span_len);
    let patch_res = patch_mana_catalog_in_bytes(slice, &compiled, patch_all_dark);

    // Always restore original page protection even if patching failed.
    let mut ignored = PAGE_PROTECTION_FLAGS(0);
    let restore_res = VirtualProtect(
        base_ptr as *const c_void,
        span_len,
        old_protect,
        &mut ignored,
    );

    let report = patch_res.context("failed to patch in-memory Mana catalog")?;
    restore_res.context("VirtualProtect restore on .rdata Mana catalog failed")?;
    Ok(report)
}
