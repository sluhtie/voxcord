//! macOS ARM64 native Settings sidebar integration helper (100% safe Rust).
//!
//! Operates EXCLUSIVELY on Voxcord's isolated APFS clone under `<data_dir>/themed-phoenix/Discord.app`.
//! Never touches the original officially signed Discord installation.

#![cfg(target_os = "macos")]

use std::fs;
use std::path::Path;
use std::process::Command;

use anyhow::{bail, Context, Result};

const VOXCORD_SETTINGS_OBJC: &str = include_str!("../../../native/macos/voxcord_settings.m");
const DYLIB_LOAD_PATH: &str = "@loader_path/libvoxcord_settings.dylib";

const MH_MAGIC_64: u32 = 0xFEED_FACF;
const LC_SEGMENT_64: u32 = 0x19;
const LC_LOAD_DYLIB: u32 = 0x0C;

/// Expected 4-instruction ARM64 prologue of live `Vec<SidebarListEntry>::push`.
const EXPECTED_PROLOGUE: [u32; 4] = [0xa9bd_57f6, 0xa901_4ff4, 0xa902_7bfd, 0x9100_83fd];

/// Dynamically resolves the RVA of Phoenix's live User Settings `Vec<SidebarListEntry>::push`
/// by locating `"us-logout"` -> ARM64 `ADRP+ADD` XRef -> `BL` push thunk -> `B` target -> prologue check.
pub fn find_render_sections_rva(binary: &[u8]) -> Option<u64> {
    if binary.len() < 64 || read_u32(binary, 0) != MH_MAGIC_64 {
        return None;
    }

    let ncmds = read_u32(binary, 16) as usize;
    let mut off = 32usize;
    let mut text_base: u64 = 0;
    let mut text_sect: Option<(u64, u64, usize)> = None; // (va, size, foff)
    let mut sections: Vec<(u64, u64, usize)> = Vec::new();

    for _ in 0..ncmds {
        if off + 8 > binary.len() {
            break;
        }
        let cmd = read_u32(binary, off);
        let cmdsize = read_u32(binary, off + 4) as usize;
        if cmd == LC_SEGMENT_64 && off + 72 <= binary.len() {
            let segname = &binary[off + 8..off + 24];
            let vmaddr = read_u64(binary, off + 24);
            let nsects = read_u32(binary, off + 64) as usize;
            if segname.starts_with(b"__TEXT\0") {
                text_base = vmaddr;
            }
            let mut soff = off + 72;
            for _ in 0..nsects {
                if soff + 80 > binary.len() {
                    break;
                }
                let sname = &binary[soff..soff + 16];
                let sseg = &binary[soff + 16..soff + 32];
                let addr = read_u64(binary, soff + 32);
                let size = read_u64(binary, soff + 40);
                let foff = read_u32(binary, soff + 48) as usize;
                sections.push((addr, size, foff));
                if sseg.starts_with(b"__TEXT\0") && sname.starts_with(b"__text\0") {
                    text_sect = Some((addr, size, foff));
                }
                soff += 80;
            }
        }
        off += cmdsize;
    }

    let (text_va, text_size, text_off) = text_sect?;
    let needle = b"us-logout";
    let mut str_vas = Vec::new();
    let mut search = 0usize;
    while let Some(rel) = binary[search..]
        .windows(needle.len())
        .position(|w| w == needle)
    {
        let foff = search + rel;
        if let Some(va) = sections.iter().find_map(|&(addr, size, s_foff)| {
            if foff >= s_foff && (foff - s_foff) < size as usize {
                Some(addr + (foff - s_foff) as u64)
            } else {
                None
            }
        }) {
            str_vas.push(va);
        }
        search = foff + needle.len();
    }
    if str_vas.is_empty() {
        return None;
    }

    let insn_count = (text_size as usize) / 4;
    if text_off + insn_count * 4 > binary.len() {
        return None;
    }

    // Find ADRP+ADD XRef to "us-logout", then inspect subsequent BL targets (direct or 1-hop B thunk).
    for i in 0..insn_count {
        let insn = read_u32(binary, text_off + i * 4);
        if (insn & 0x9F00_0000) != 0x9000_0000 {
            continue;
        }
        let pc = text_va + (i as u64) * 4;
        let rd = insn & 0x1F;
        let imm_raw = (((insn >> 5) & 0x7FFFF) << 2) | ((insn >> 29) & 0x3);
        let imm = if (imm_raw & (1 << 20)) != 0 {
            (imm_raw as i64) - (1i64 << 21)
        } else {
            imm_raw as i64
        };
        let page = ((pc & !0xFFF) as i64 + (imm << 12)) as u64;
        if !str_vas.iter().any(|&va| (va & !0xFFF) == page) {
            continue;
        }
        for j in 1..16 {
            if i + j >= insn_count {
                break;
            }
            let i2 = read_u32(binary, text_off + (i + j) * 4);
            if (i2 & 0xFFC0_0000) == 0x9100_0000 && ((i2 >> 5) & 0x1F) == rd {
                let full = page + ((i2 >> 10) & 0xFFF) as u64;
                if str_vas.contains(&full) {
                    for k in (j + 1)..24 {
                        if i + k >= insn_count {
                            break;
                        }
                        let i3 = read_u32(binary, text_off + (i + k) * 4);
                        if (i3 & 0xFC00_0000) == 0x9400_0000 {
                            let bl_pc = text_va + ((i + k) as u64) * 4;
                            let target_va = decode_branch26(bl_pc, i3);
                            if let Some(rva) = check_direct_or_thunk(
                                binary, text_base, text_va, text_size, text_off, target_va,
                            ) {
                                return Some(rva);
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

fn decode_branch26(pc: u64, insn: u32) -> u64 {
    let imm26_raw = insn & 0x03FF_FFFF;
    let imm26 = if (imm26_raw & (1 << 25)) != 0 {
        (imm26_raw as i64) - (1i64 << 26)
    } else {
        imm26_raw as i64
    };
    (pc as i64 + (imm26 << 2)) as u64
}

fn check_direct_or_thunk(
    binary: &[u8],
    text_base: u64,
    text_va: u64,
    text_size: u64,
    text_off: usize,
    va: u64,
) -> Option<u64> {
    if va < text_va || va + 24 > text_va + text_size {
        return None;
    }
    let off = text_off + (va - text_va) as usize;
    if matches_prologue(binary, off) {
        return Some(va - text_base);
    }
    // Check tiny 1..6 instruction push thunk ending in an unconditional B (`0x14000000..0x17ffffff`)
    for step in 0..6 {
        let insn = read_u32(binary, off + step * 4);
        if (insn & 0xFC00_0000) == 0x1400_0000 {
            let b_pc = va + (step as u64) * 4;
            let dst = decode_branch26(b_pc, insn);
            if dst >= text_va && dst + 16 <= text_va + text_size {
                let dst_off = text_off + (dst - text_va) as usize;
                if matches_prologue(binary, dst_off) {
                    return Some(dst - text_base);
                }
            }
            break;
        }
    }
    None
}

fn matches_prologue(binary: &[u8], foff: usize) -> bool {
    if foff + 16 > binary.len() {
        return false;
    }
    (0..4).all(|idx| read_u32(binary, foff + idx * 4) == EXPECTED_PROLOGUE[idx])
}

/// Injects an `LC_LOAD_DYLIB` load command for `@loader_path/libvoxcord_settings.dylib`
/// into the Mach-O header padding of the cloned binary (idempotent; zero offset shift).
pub fn inject_lc_load_dylib(binary: &mut [u8]) -> Result<bool> {
    if binary.len() < 64 || read_u32(binary, 0) != MH_MAGIC_64 {
        bail!("not a 64-bit Mach-O binary");
    }

    let ncmds = read_u32(binary, 16);
    let sizeofcmds = read_u32(binary, 20) as usize;
    let header_end = 32 + sizeofcmds;

    // Check if already injected and find the lowest section file offset (free padding ceiling)
    let mut off = 32usize;
    let mut first_section_off = usize::MAX;
    for _ in 0..ncmds {
        let cmd = read_u32(binary, off);
        let cmdsize = read_u32(binary, off + 4) as usize;
        if cmd == LC_LOAD_DYLIB && off + 24 <= binary.len() {
            let name_off = read_u32(binary, off + 8) as usize;
            if name_off < cmdsize && off + cmdsize <= binary.len() {
                let raw = &binary[off + name_off..off + cmdsize];
                if raw.starts_with(DYLIB_LOAD_PATH.as_bytes()) {
                    return Ok(false); // already present
                }
            }
        } else if cmd == LC_SEGMENT_64 && off + 72 <= binary.len() {
            let nsects = read_u32(binary, off + 64) as usize;
            let mut soff = off + 72;
            for _ in 0..nsects {
                if soff + 80 <= binary.len() {
                    let foff = read_u32(binary, soff + 48) as usize;
                    if foff > 0 && foff < first_section_off {
                        first_section_off = foff;
                    }
                }
                soff += 80;
            }
        }
        off += cmdsize;
    }

    // Build 8-byte-aligned LC_LOAD_DYLIB command (header 24 bytes + nul-terminated path)
    let path_bytes = DYLIB_LOAD_PATH.as_bytes();
    let raw_len = 24 + path_bytes.len() + 1;
    let cmdsize = (raw_len + 7) & !7;

    if header_end + cmdsize > first_section_off || header_end + cmdsize > binary.len() {
        bail!("insufficient Mach-O header padding for LC_LOAD_DYLIB");
    }

    let mut cmd_buf = vec![0u8; cmdsize];
    write_u32(&mut cmd_buf, 0, LC_LOAD_DYLIB);
    write_u32(&mut cmd_buf, 4, cmdsize as u32);
    write_u32(&mut cmd_buf, 8, 24); // lc_str offset
    write_u32(&mut cmd_buf, 12, 2); // timestamp
    write_u32(&mut cmd_buf, 16, 0x0001_0000); // current_version 1.0.0
    write_u32(&mut cmd_buf, 20, 0x0001_0000); // compat_version 1.0.0
    cmd_buf[24..24 + path_bytes.len()].copy_from_slice(path_bytes);

    binary[header_end..header_end + cmdsize].copy_from_slice(&cmd_buf);
    write_u32(binary, 16, ncmds + 1);
    write_u32(binary, 20, (sizeofcmds + cmdsize) as u32);

    Ok(true)
}

/// Code-signing identity for the isolated clone and its dylib.
///
/// Ad-hoc signatures change with every rebuild, so macOS treats each rebuilt clone as a new app
/// and asks for the login-keychain password to release Discord's saved sign-in. Signing with a
/// stable identity that carries a Team ID (an Apple Development certificate) keeps the keychain
/// "Always Allow" decision valid across rebuilds.
///
/// Order: `VOXCORD_SIGN_IDENTITY` (hash or name; `-` forces ad-hoc), else the first valid
/// "Apple Development" identity's SHA-1 hash from `security find-identity`, else ad-hoc (`-`).
pub fn codesign_identity() -> String {
    if let Ok(v) = std::env::var("VOXCORD_SIGN_IDENTITY") {
        let v = v.trim();
        if !v.is_empty() {
            return v.to_string();
        }
    }
    if let Ok(out) = Command::new("/usr/bin/security")
        .args(["find-identity", "-v", "-p", "codesigning"])
        .output()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if !line.contains("\"Apple Development:") {
                continue;
            }
            // Format: `  1) <40-hex SHA-1> "Apple Development: …"`
            if let Some(hash) = line.split_whitespace().nth(1) {
                if hash.len() == 40 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
                    return hash.to_string();
                }
            }
        }
    }
    "-".to_string()
}

/// Signs `path` with [`codesign_identity`] (no network timestamp; entitlements are not kept).
pub fn codesign(path: &Path) -> Result<()> {
    let identity = codesign_identity();
    let status = Command::new("/usr/bin/codesign")
        .args(["--force", "--timestamp=none", "--sign", &identity])
        .arg(path)
        .status()
        .with_context(|| format!("failed to invoke codesign for {}", path.display()))?;
    if !status.success() {
        bail!("codesign failed for {} ({status})", path.display());
    }
    Ok(())
}

/// Compiles `libvoxcord_settings.dylib` using Apple's built-in `clang` directly into `dst_dylib`
/// and signs it with [`codesign_identity`].
pub fn build_and_sign_settings_dylib(dst_dylib: &Path) -> Result<()> {
    let tmp_src = std::env::temp_dir().join(format!("voxcord_settings_{}.m", std::process::id()));
    fs::write(&tmp_src, VOXCORD_SETTINGS_OBJC)
        .context("failed to write temporary Objective-C source")?;

    let status = Command::new("/usr/bin/clang")
        .args([
            "-arch",
            "arm64",
            "-shared",
            "-O2",
            "-fobjc-arc",
            // Deploy back to 12.0 so CGWindowListCreateImage (used for permission-free own-window
            // modal auto-detection) stays source-available: it is merely deprecated below 15.0,
            // but obsoleted (a hard compile error) at the host's newer deployment target.
            "-mmacosx-version-min=12.0",
            "-framework",
            "Cocoa",
            "-framework",
            "CoreGraphics",
            "-framework",
            "WebKit",
            "-install_name",
            DYLIB_LOAD_PATH,
            "-o",
        ])
        .arg(dst_dylib)
        .arg(&tmp_src)
        .status()
        .context("failed to invoke /usr/bin/clang to build libvoxcord_settings.dylib")?;
    let _ = fs::remove_file(&tmp_src);

    if !status.success() {
        bail!("clang failed to compile libvoxcord_settings.dylib ({status})");
    }

    codesign(dst_dylib).context("failed to sign libvoxcord_settings.dylib")
}

fn read_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap_or([0; 4]))
}

fn read_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap_or([0; 8]))
}

fn write_u32(buf: &mut [u8], off: usize, val: u32) {
    buf[off..off + 4].copy_from_slice(&val.to_le_bytes());
}
