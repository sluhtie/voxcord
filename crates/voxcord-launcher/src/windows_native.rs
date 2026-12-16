//! Windows x64 native DLL launcher helpers (100% safe Rust).
//!
//! Never modifies `Discord.exe` on disk or drops files into Discord's install directory.
//! All Mana theme patching happens in memory via `voxcord_win_native.dll` during
//! `DLL_PROCESS_ATTACH` while `Discord.exe` is suspended before `main()`.

#![cfg(target_os = "windows")]

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

use voxcord_theme::{patch_mana_catalog_in_bytes, CatalogPatchReport, CompiledTheme};
use voxcord_win_native::pe_scan::{rva_to_file_offset, scan_pe64, WinOffsets};

use crate::discovery::discover_phoenix;
use crate::paths::VoxcordPaths;

const OFFSETS_CACHE_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Serialize, Deserialize)]
struct CachedWinOffsets {
    #[serde(default)]
    schema_version: u32,
    exe_path: String,
    file_size: u64,
    modified_unix_secs: u64,
    offsets: WinOffsets,
}

fn exe_fingerprint(exe: &Path) -> Result<(String, u64, u64)> {
    let meta = fs::metadata(exe)
        .with_context(|| format!("failed to stat Discord executable {}", exe.display()))?;
    let modified_unix_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    Ok((
        exe.to_string_lossy().into_owned(),
        meta.len(),
        modified_unix_secs,
    ))
}

/// Resolves PE64 RVAs for `exe`, caching them in `<data_dir>/win_offsets.json` keyed by
/// path, file size, and modification time.
pub fn resolve_or_scan_offsets(paths: &VoxcordPaths, exe: &Path) -> Result<WinOffsets> {
    let (exe_key, file_size, modified_unix_secs) = exe_fingerprint(exe)?;
    let cache_path = paths.data_dir.join("win_offsets.json");

    if let Ok(raw) = fs::read_to_string(&cache_path) {
        if let Ok(cached) = serde_json::from_str::<CachedWinOffsets>(&raw) {
            if cached.schema_version == OFFSETS_CACHE_SCHEMA_VERSION
                && cached.exe_path == exe_key
                && cached.file_size == file_size
                && cached.modified_unix_secs == modified_unix_secs
            {
                return Ok(cached.offsets);
            }
        }
    }

    tracing::info!(exe = %exe.display(), "scanning Discord.exe PE64 sections for live RVAs (cached after first run)");
    let bytes = fs::read(exe)
        .with_context(|| format!("failed to read Discord executable {}", exe.display()))?;
    let offsets = scan_pe64(&bytes).with_context(|| {
        format!(
            "failed to dynamically locate sidebar/catalog RVAs in {}",
            exe.display()
        )
    })?;

    let _ = fs::create_dir_all(&paths.data_dir);
    let record = CachedWinOffsets {
        schema_version: OFFSETS_CACHE_SCHEMA_VERSION,
        exe_path: exe_key,
        file_size,
        modified_unix_secs,
        offsets: offsets.clone(),
    };
    if let Ok(json) = serde_json::to_string_pretty(&record) {
        let _ = fs::write(&cache_path, json);
    }

    Ok(offsets)
}

/// Validates a compiled theme against `Discord.exe`'s embedded Mana JSON catalog (read-only!).
/// Original `Discord.exe` on disk is never modified.
pub fn validate_theme_against_discord(
    paths: &VoxcordPaths,
    channel: &str,
    compiled: &CompiledTheme,
    patch_all_dark: bool,
) -> Result<CatalogPatchReport> {
    let inst = discover_phoenix(channel)
        .with_context(|| format!("could not find Discord Phoenix for channel '{channel}'"))?;
    let offsets = resolve_or_scan_offsets(paths, &inst.executable)?;
    let cat_rva = offsets
        .catalog_rva
        .context("Discord.exe Mana JSON catalog RVA was not found")?;
    let cat_len = offsets
        .catalog_len
        .context("Discord.exe Mana JSON catalog length was not found")?;

    // Read only the PE headers (4 KiB) to map catalog RVA -> file offset, then read just the
    // ~223 KiB catalog into a temporary buffer to dry-run & count matched Mana tokens.
    let mut file = File::open(&inst.executable)
        .with_context(|| format!("failed to open {} read-only", inst.executable.display()))?;
    let mut hdr = vec![0u8; 4096];
    let n = file.read(&mut hdr)?;
    hdr.truncate(n);

    let file_off = rva_to_file_offset(&hdr, cat_rva)
        .context("failed to map Mana catalog RVA to file offset")?;
    file.seek(SeekFrom::Start(file_off))?;
    let mut catalog_buf = vec![0u8; cat_len];
    file.read_exact(&mut catalog_buf)
        .context("failed to read Mana catalog bytes from Discord.exe")?;

    patch_mana_catalog_in_bytes(&mut catalog_buf, compiled, patch_all_dark)
        .context("failed to validate Mana theme against Discord.exe catalog")
}

/// Locates `voxcord_win_native.dll` next to `voxcord.exe` or in Cargo's `target/{debug,release}` dir.
pub fn find_native_dll() -> Result<PathBuf> {
    if let Ok(override_path) = std::env::var("VOXCORD_WIN_NATIVE_DLL") {
        let p = PathBuf::from(override_path.trim());
        if p.is_file() {
            return Ok(p);
        }
    }

    let mut candidates = Vec::new();
    if let Ok(cur_exe) = std::env::current_exe() {
        if let Some(dir) = cur_exe.parent() {
            candidates.push(dir.join("voxcord_win_native.dll"));
            if let Some(parent) = dir.parent() {
                candidates.push(parent.join("debug").join("voxcord_win_native.dll"));
                candidates.push(parent.join("release").join("voxcord_win_native.dll"));
            }
        }
    }
    candidates.push(PathBuf::from("target/release/voxcord_win_native.dll"));
    candidates.push(PathBuf::from("target/debug/voxcord_win_native.dll"));

    for cand in &candidates {
        if cand.is_file() {
            return Ok(cand.clone());
        }
    }

    bail!(
        "could not find voxcord_win_native.dll (searched next to voxcord.exe and target/{{debug,release}}). Build it with `cargo build -p voxcord-win-native`."
    )
}
