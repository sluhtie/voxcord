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

const LC_FUNCTION_STARTS: u32 = 0x26;

/// Dynamically resolves the RVA of Phoenix's user-settings **placeholder page render**
/// (the "This page isn't available here yet." page that Discord already invokes for our
/// unknown Voxcord panels). Found as the single function that ADRP+ADD references BOTH
/// anchor strings `us-page-placeholder` and `DESKTOP_USER_SETTINGS_PAGE_NOT_PORTED`.
/// Function boundaries come from the authoritative `LC_FUNCTION_STARTS` table, so the
/// result is correct regardless of prologue shape and across minor Phoenix updates.
///
/// Returns the RVA relative to the Mach-O image base (same convention as
/// [`find_render_sections_rva`]). Phase 3b, Milestone A.
pub fn find_placeholder_render_rva(binary: &[u8]) -> Option<u64> {
    if binary.len() < 64 || read_u32(binary, 0) != MH_MAGIC_64 {
        return None;
    }

    let ncmds = read_u32(binary, 16) as usize;
    let mut off = 32usize;
    let mut image_base: u64 = 0;
    let mut text_sect: Option<(u64, u64, usize)> = None;
    let mut sections: Vec<(u64, u64, usize)> = Vec::new();
    let mut func_starts_data: Option<(usize, usize)> = None;

    for _ in 0..ncmds {
        if off + 8 > binary.len() {
            break;
        }
        let cmd = read_u32(binary, off);
        let cmdsize = read_u32(binary, off + 4) as usize;
        if cmdsize == 0 {
            break;
        }
        if cmd == LC_SEGMENT_64 && off + 72 <= binary.len() {
            let segname = &binary[off + 8..off + 24];
            let vmaddr = read_u64(binary, off + 24);
            if segname.starts_with(b"__TEXT\0") {
                image_base = vmaddr;
            }
            let nsects = read_u32(binary, off + 64) as usize;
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
        } else if cmd == LC_FUNCTION_STARTS && off + 16 <= binary.len() {
            let dataoff = read_u32(binary, off + 8) as usize;
            let datasize = read_u32(binary, off + 12) as usize;
            func_starts_data = Some((dataoff, datasize));
        }
        off += cmdsize;
    }

    let (text_va, text_size, text_off) = text_sect?;
    let (fs_off, fs_size) = func_starts_data?;
    if fs_off + fs_size > binary.len() {
        return None;
    }

    // Decode LC_FUNCTION_STARTS (ULEB128 deltas from the image base) into a sorted list.
    let mut starts: Vec<u64> = Vec::new();
    let mut addr = image_base;
    let mut p = fs_off;
    let end = fs_off + fs_size;
    while p < end {
        let mut shift = 0u32;
        let mut val: u64 = 0;
        loop {
            if p >= end {
                break;
            }
            let b = binary[p];
            p += 1;
            val |= ((b & 0x7F) as u64) << shift;
            if b & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift >= 64 {
                break;
            }
        }
        if val == 0 && !starts.is_empty() {
            break;
        }
        addr = addr.wrapping_add(val);
        starts.push(addr);
    }
    if starts.is_empty() {
        return None;
    }

    let foff_to_va = |foff: usize| -> Option<u64> {
        sections.iter().find_map(|&(a, sz, sfo)| {
            if foff >= sfo && (foff - sfo) < sz as usize {
                Some(a + (foff - sfo) as u64)
            } else {
                None
            }
        })
    };

    // Exact VAs of both anchor strings.
    let find_str_vas = |needle: &[u8]| -> Vec<u64> {
        let mut out = Vec::new();
        let mut s = 0usize;
        while let Some(rel) = binary[s..].windows(needle.len()).position(|w| w == needle) {
            let foff = s + rel;
            if let Some(va) = foff_to_va(foff) {
                out.push(va);
            }
            s = foff + 1;
        }
        out
    };
    let placeholder_vas = find_str_vas(b"us-page-placeholder");
    let notported_vas = find_str_vas(b"DESKTOP_USER_SETTINGS_PAGE_NOT_PORTED");
    if placeholder_vas.is_empty() || notported_vas.is_empty() {
        return None;
    }

    let func_of = |va: u64| -> Option<u64> {
        match starts.binary_search(&va) {
            Ok(_) => Some(va),
            Err(0) => None,
            Err(idx) => Some(starts[idx - 1]),
        }
    };

    let insn_count = (text_size as usize) / 4;
    if text_off + insn_count * 4 > binary.len() {
        return None;
    }

    // Per-function flags: references placeholder anchor / references not-ported anchor.
    use std::collections::HashMap;
    let mut refs: HashMap<u64, (bool, bool)> = HashMap::new();
    for i in 0..insn_count {
        let insn = read_u32(binary, text_off + i * 4);
        if (insn & 0x9F00_0000) != 0x9000_0000 {
            continue; // not ADRP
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
        // Look ahead for an ADD xRd, xRd, #imm12 completing the address.
        for j in 1..6 {
            if i + j >= insn_count {
                break;
            }
            let a = read_u32(binary, text_off + (i + j) * 4);
            if (a & 0xFFC0_0000) == 0x9100_0000 && (a & 0x1F) == rd && ((a >> 5) & 0x1F) == rd {
                let target = page + ((a >> 10) & 0xFFF) as u64;
                let is_ph = placeholder_vas.contains(&target);
                let is_np = notported_vas.contains(&target);
                if is_ph || is_np {
                    if let Some(f) = func_of(pc) {
                        let e = refs.entry(f).or_insert((false, false));
                        e.0 |= is_ph;
                        e.1 |= is_np;
                    }
                }
                break;
            }
        }
    }

    // The placeholder render is the function referencing BOTH anchors.
    refs.iter()
        .find(|(_, &(ph, np))| ph && np)
        .map(|(&f, _)| f - image_base)
}

/// Parses `(image_base, (text_va, text_size, text_off), sorted function starts)` from a Mach-O.
#[allow(clippy::type_complexity)]
fn parse_text_and_funcstarts(binary: &[u8]) -> Option<(u64, (u64, u64, usize), Vec<u64>)> {
    if binary.len() < 64 || read_u32(binary, 0) != MH_MAGIC_64 {
        return None;
    }
    let ncmds = read_u32(binary, 16) as usize;
    let mut off = 32usize;
    let mut image_base = 0u64;
    let mut text_sect: Option<(u64, u64, usize)> = None;
    let mut fs: Option<(usize, usize)> = None;
    for _ in 0..ncmds {
        if off + 8 > binary.len() {
            break;
        }
        let cmd = read_u32(binary, off);
        let cmdsize = read_u32(binary, off + 4) as usize;
        if cmdsize == 0 {
            break;
        }
        if cmd == LC_SEGMENT_64 && off + 72 <= binary.len() {
            let segname = &binary[off + 8..off + 24];
            if segname.starts_with(b"__TEXT\0") {
                image_base = read_u64(binary, off + 24);
            }
            let nsects = read_u32(binary, off + 64) as usize;
            let mut soff = off + 72;
            for _ in 0..nsects {
                if soff + 80 > binary.len() {
                    break;
                }
                let sname = &binary[soff..soff + 16];
                let sseg = &binary[soff + 16..soff + 32];
                if sseg.starts_with(b"__TEXT\0") && sname.starts_with(b"__text\0") {
                    text_sect = Some((
                        read_u64(binary, soff + 32),
                        read_u64(binary, soff + 40),
                        read_u32(binary, soff + 48) as usize,
                    ));
                }
                soff += 80;
            }
        } else if cmd == LC_FUNCTION_STARTS && off + 16 <= binary.len() {
            fs = Some((
                read_u32(binary, off + 8) as usize,
                read_u32(binary, off + 12) as usize,
            ));
        }
        off += cmdsize;
    }
    let text = text_sect?;
    let (fs_off, fs_size) = fs?;
    if fs_off + fs_size > binary.len() {
        return None;
    }
    let mut starts = Vec::new();
    let mut addr = image_base;
    let mut p = fs_off;
    let end = fs_off + fs_size;
    while p < end {
        let mut shift = 0u32;
        let mut val = 0u64;
        loop {
            if p >= end {
                break;
            }
            let b = binary[p];
            p += 1;
            val |= ((b & 0x7F) as u64) << shift;
            if b & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift >= 64 {
                break;
            }
        }
        if val == 0 && !starts.is_empty() {
            break;
        }
        addr = addr.wrapping_add(val);
        starts.push(addr);
    }
    if starts.is_empty() {
        return None;
    }
    Some((image_base, text, starts))
}

/// Dynamically resolves the RVA of Phoenix's user-settings content **page selector**
/// (`ldrb w8,[x0,#0x18]; …` returning the page discriminant). Found as the function that the
/// settings content dispatchers (direct callers of the placeholder render) call whose first
/// instruction is exactly `ldrb w8, [x0, #0x18]` (`0x39406008`). Phase 3b, Milestone A.
///
/// Returns the RVA relative to the Mach-O image base.
pub fn find_page_selector_rva(binary: &[u8]) -> Option<u64> {
    let (image_base, (text_va, text_size, text_off), starts) = parse_text_and_funcstarts(binary)?;
    let placeholder_va = image_base + find_placeholder_render_rva(binary)?;
    let insn_count = (text_size as usize) / 4;
    if text_off + insn_count * 4 > binary.len() {
        return None;
    }

    let func_of = |va: u64| -> Option<u64> {
        match starts.binary_search(&va) {
            Ok(_) => Some(va),
            Err(0) => None,
            Err(idx) => Some(starts[idx - 1]),
        }
    };
    // End of the function starting at `fstart`.
    let func_end = |fstart: u64| -> u64 {
        match starts.binary_search(&fstart) {
            Ok(idx) if idx + 1 < starts.len() => starts[idx + 1],
            _ => text_va + text_size,
        }
    };
    let branch_target = |pc: u64, insn: u32| -> u64 {
        let imm_raw = insn & 0x03FF_FFFF;
        let imm = if (imm_raw & (1 << 25)) != 0 {
            (imm_raw as i64) - (1i64 << 26)
        } else {
            imm_raw as i64
        };
        (pc as i64 + (imm << 2)) as u64
    };

    // 1. Dispatcher functions = those with a direct B/BL to the placeholder render.
    let mut dispatchers: Vec<u64> = Vec::new();
    for i in 0..insn_count {
        let insn = read_u32(binary, text_off + i * 4);
        if (insn & 0x7C00_0000) != 0x1400_0000 {
            continue; // not B/BL (imm26 branch)
        }
        let pc = text_va + (i as u64) * 4;
        if branch_target(pc, insn) == placeholder_va {
            if let Some(f) = func_of(pc) {
                if !dispatchers.contains(&f) {
                    dispatchers.push(f);
                }
            }
        }
    }
    if dispatchers.is_empty() {
        return None;
    }

    // 2. Within each dispatcher, find a BL target whose first insn is `ldrb w8,[x0,#0x18]`.
    const LDRB_W8_X0_0X18: u32 = 0x3940_6008;
    for &disp in &dispatchers {
        let start_i = ((disp - text_va) / 4) as usize;
        let end_i = ((func_end(disp) - text_va) / 4) as usize;
        for i in start_i..end_i.min(insn_count) {
            let insn = read_u32(binary, text_off + i * 4);
            if (insn & 0xFC00_0000) != 0x9400_0000 {
                continue; // not BL
            }
            let pc = text_va + (i as u64) * 4;
            let target = branch_target(pc, insn);
            if target < text_va || target + 4 > text_va + text_size {
                continue;
            }
            let t_off = text_off + (target - text_va) as usize;
            if read_u32(binary, t_off) == LDRB_W8_X0_0X18 {
                return Some(target - image_base);
            }
        }
    }
    None
}

/// Replaces Discord's "page not ported" placeholder body text with a Voxcord message in the
/// isolated clone (pure, equal-length data patch — no code hooks). Our panels are the only
/// pages that reach this placeholder in practice. Returns the number of occurrences patched.
/// Phase 3b, Milestone A — Step 1.
pub fn patch_placeholder_text(bytes: &mut [u8]) -> usize {
    // Must be exactly the same length as the original (35 bytes); the renderer may take the
    // length from a fixed field, so we fill the whole span.
    const ORIG: &[u8] = b"This page isn't available here yet.";
    const NEW: &[u8] = b"Voxcord native settings coming soon";
    debug_assert_eq!(ORIG.len(), NEW.len());
    if ORIG.len() != NEW.len() {
        return 0;
    }
    let mut count = 0usize;
    let mut search = 0usize;
    while let Some(rel) = bytes[search..].windows(ORIG.len()).position(|w| w == ORIG) {
        let at = search + rel;
        bytes[at..at + NEW.len()].copy_from_slice(NEW);
        count += 1;
        search = at + NEW.len();
    }
    count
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
            "-framework",
            "Cocoa",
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
