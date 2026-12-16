//! Cross-platform dynamic PE64 scanner for Discord Phoenix (`Discord.exe`).
//!
//! Zero hardcoded RVAs: parses PE32+ headers and sections, locates `"us-logout"` in `.rdata`,
//! follows its RIP-relative `LEA` XRef in `.text` to resolve `Vec<SidebarListEntry>::push`
//! and `drop_in_place::<SidebarListEntry>`, and locates the embedded Mana JSON catalog RVA
//! via `voxcord_theme::find_mana_catalog_range`.

use serde::{Deserialize, Serialize};

/// Expected 15-byte x86-64 prologue of `Vec<SidebarListEntry>::push` on Windows Phoenix.
///
/// ```text
/// push rbp; push r14; push rsi; push rdi; push rbx; sub rsp, 0x30; lea rbp, [rsp+0x30]
/// ```
pub const EXPECTED_PUSH_PROLOGUE: [u8; 15] = [
    0x55, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x48, 0x8D, 0x6C, 0x24, 0x30,
];

/// Expected 24-byte x86-64 prologue of `drop_in_place::<SidebarListEntry>` on Windows Phoenix.
///
/// ```text
/// push rbp; sub rsp, 0x30; lea rbp, [rsp+0x30]; mov qword ptr [rbp-8], -2; mov rdx, rcx; mov ecx, [rcx]; sub ...
/// ```
pub const EXPECTED_DROP_PROLOGUE: [u8; 24] = [
    0x55, 0x48, 0x83, 0xEC, 0x30, 0x48, 0x8D, 0x6C, 0x24, 0x30, 0x48, 0xC7, 0x45, 0xF8, 0xFE, 0xFF,
    0xFF, 0xFF, 0x48, 0x89, 0xCA, 0x8B, 0x09, 0x83,
];

/// Resolved RVAs and catalog span for a Windows x64 Discord Phoenix executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WinOffsets {
    pub push_rva: u64,
    pub drop_rva: Option<u64>,
    pub catalog_rva: Option<u64>,
    pub catalog_len: Option<usize>,
}

#[derive(Debug, Clone)]
pub(crate) struct PeSection {
    pub name: String,
    pub virtual_size: u64,
    pub virtual_address: u64,
    pub raw_size: usize,
    pub raw_offset: usize,
}

impl PeSection {
    pub fn file_slice<'a>(&self, binary: &'a [u8]) -> Option<&'a [u8]> {
        let end = self.raw_offset.checked_add(self.raw_size)?;
        if end <= binary.len() {
            Some(&binary[self.raw_offset..end])
        } else {
            None
        }
    }

    pub fn rva_to_file_offset(&self, rva: u64) -> Option<usize> {
        let span = self.virtual_size.max(self.raw_size as u64);
        if rva >= self.virtual_address && rva < self.virtual_address.saturating_add(span) {
            let delta = (rva - self.virtual_address) as usize;
            if delta < self.raw_size {
                return self.raw_offset.checked_add(delta);
            }
        }
        None
    }

    pub fn file_offset_to_rva(&self, foff: usize) -> Option<u64> {
        if foff >= self.raw_offset && foff < self.raw_offset.saturating_add(self.raw_size) {
            Some(self.virtual_address + (foff - self.raw_offset) as u64)
        } else {
            None
        }
    }
}

/// Parses PE32+ (x64) section headers from `binary`.
pub(crate) fn parse_pe64_sections(binary: &[u8]) -> Option<Vec<PeSection>> {
    if binary.len() < 0x40 || &binary[0..2] != b"MZ" {
        return None;
    }
    let pe_off = read_u32(binary, 0x3C)? as usize;
    if pe_off.checked_add(24)? > binary.len() || &binary[pe_off..pe_off + 4] != b"PE\0\0" {
        return None;
    }
    let num_sections = read_u16(binary, pe_off + 6)? as usize;
    let opt_size = read_u16(binary, pe_off + 20)? as usize;
    let opt_off = pe_off + 24;
    // PE32+ optional header magic must be 0x020B.
    if opt_size < 2 || read_u16(binary, opt_off)? != 0x020B {
        return None;
    }

    let sec_table_off = opt_off.checked_add(opt_size)?;
    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let o = sec_table_off.checked_add(i.checked_mul(40)?)?;
        if o.checked_add(40)? > binary.len() {
            return None;
        }
        let raw_name = &binary[o..o + 8];
        let name_end = raw_name.iter().position(|&b| b == 0).unwrap_or(8);
        let name = String::from_utf8_lossy(&raw_name[..name_end]).into_owned();
        let virtual_size = read_u32(binary, o + 8)? as u64;
        let virtual_address = read_u32(binary, o + 12)? as u64;
        let raw_size = read_u32(binary, o + 16)? as usize;
        let raw_offset = read_u32(binary, o + 20)? as usize;
        sections.push(PeSection {
            name,
            virtual_size,
            virtual_address,
            raw_size,
            raw_offset,
        });
    }
    Some(sections)
}

/// Scans a Windows x64 `Discord.exe` image on disk for all required RVAs.
pub fn scan_pe64(binary: &[u8]) -> Option<WinOffsets> {
    let sections = parse_pe64_sections(binary)?;
    let push_rva = find_push_rva_in_sections(binary, &sections)?;
    let drop_rva = find_drop_rva_in_sections(binary, &sections, push_rva);
    let (catalog_rva, catalog_len) = match find_catalog_rva_in_sections(binary, &sections) {
        Some((rva, len)) => (Some(rva), Some(len)),
        None => (None, None),
    };

    Some(WinOffsets {
        push_rva,
        drop_rva,
        catalog_rva,
        catalog_len,
    })
}

/// Dynamically resolves `Vec<SidebarListEntry>::push` RVA from `"us-logout"` XRef.
pub fn find_push_rva(binary: &[u8]) -> Option<u64> {
    let sections = parse_pe64_sections(binary)?;
    find_push_rva_in_sections(binary, &sections)
}

/// Dynamically resolves `drop_in_place::<SidebarListEntry>` RVA from `Vec::push`'s calls
/// (falling back to `.text` prologue scan if needed).
pub fn find_drop_rva(binary: &[u8], push_rva: u64) -> Option<u64> {
    let sections = parse_pe64_sections(binary)?;
    find_drop_rva_in_sections(binary, &sections, push_rva)
}

/// Locates the embedded Mana JSON catalog `(rva, byte_len)` inside the PE64 image.
pub fn find_catalog_rva(binary: &[u8]) -> Option<(u64, usize)> {
    let sections = parse_pe64_sections(binary)?;
    find_catalog_rva_in_sections(binary, &sections)
}

/// Maps an RVA to a raw file offset using only the PE64 headers (first few KiB of the image).
pub fn rva_to_file_offset(pe_headers: &[u8], rva: u64) -> Option<u64> {
    let sections = parse_pe64_sections(pe_headers)?;
    sections
        .iter()
        .find_map(|s| s.rva_to_file_offset(rva))
        .map(|off| off as u64)
}

fn find_push_rva_in_sections(binary: &[u8], sections: &[PeSection]) -> Option<u64> {
    let text = sections.iter().find(|s| s.name == ".text")?;
    let tbytes = text.file_slice(binary)?;

    // 1. Collect all RVAs of the ASCII literal `"us-logout"` in `.rdata` (or all non-.text sections).
    let needle = b"us-logout";
    let mut str_rvas = Vec::new();
    for sec in sections.iter().filter(|s| s.name == ".rdata") {
        if let Some(sbytes) = sec.file_slice(binary) {
            collect_needle_rvas(sbytes, sec.virtual_address, needle, &mut str_rvas);
        }
    }
    if str_rvas.is_empty() {
        for sec in sections.iter().filter(|s| s.name != ".text") {
            if let Some(sbytes) = sec.file_slice(binary) {
                collect_needle_rvas(sbytes, sec.virtual_address, needle, &mut str_rvas);
            }
        }
    }
    if str_rvas.is_empty() {
        return None;
    }

    // 2. Scan `.text` for RIP-relative `LEA r64, [rip + disp32]`:
    //    REX (0x40..=0x4F), opcode 0x8D, ModRM with mod=00 rm=101 ((modrm & 0xC7) == 0x05), disp32.
    let limit = tbytes.len().saturating_sub(7);
    let mut pos = 0usize;
    while pos < limit {
        if tbytes[pos + 1] == 0x8D
            && (tbytes[pos] & 0xF0) == 0x40
            && (tbytes[pos + 2] & 0xC7) == 0x05
        {
            let disp = i32::from_le_bytes([
                tbytes[pos + 3],
                tbytes[pos + 4],
                tbytes[pos + 5],
                tbytes[pos + 6],
            ]) as i64;
            let next_rip = (text.virtual_address as i64)
                .wrapping_add(pos as i64)
                .wrapping_add(7);
            let target = next_rip.wrapping_add(disp) as u64;

            if str_rvas.contains(&target) {
                let xref_rva = text.virtual_address + pos as u64;
                let scan_end = (pos + 160).min(tbytes.len().saturating_sub(5));
                for k in (pos + 7)..scan_end {
                    if tbytes[k] == 0xE8 {
                        let rel = i32::from_le_bytes([
                            tbytes[k + 1],
                            tbytes[k + 2],
                            tbytes[k + 3],
                            tbytes[k + 4],
                        ]) as i64;
                        let call_target = (xref_rva as i64)
                            .wrapping_add((k - pos) as i64)
                            .wrapping_add(5)
                            .wrapping_add(rel) as u64;
                        if let Some(resolved) =
                            check_push_direct_or_thunk(binary, text, call_target)
                        {
                            return Some(resolved);
                        }
                    }
                }
            }
        }
        pos += 1;
    }

    None
}

fn check_push_direct_or_thunk(binary: &[u8], text: &PeSection, target_rva: u64) -> Option<u64> {
    let foff = text.rva_to_file_offset(target_rva)?;
    if matches_bytes(binary, foff, &EXPECTED_PUSH_PROLOGUE) {
        return Some(target_rva);
    }
    // Check 1-hop `E9 rel32` tail-jump thunk within the first 24 bytes.
    let thunk_end = foff.saturating_add(24).min(binary.len().saturating_sub(5));
    for p in foff..thunk_end {
        if binary[p] == 0xE9 {
            let rel =
                i32::from_le_bytes([binary[p + 1], binary[p + 2], binary[p + 3], binary[p + 4]])
                    as i64;
            let dst_rva = (target_rva as i64)
                .wrapping_add((p - foff) as i64)
                .wrapping_add(5)
                .wrapping_add(rel) as u64;
            if let Some(dst_off) = text.rva_to_file_offset(dst_rva) {
                if matches_bytes(binary, dst_off, &EXPECTED_PUSH_PROLOGUE) {
                    return Some(dst_rva);
                }
            }
            break;
        }
    }
    None
}

fn find_drop_rva_in_sections(binary: &[u8], sections: &[PeSection], push_rva: u64) -> Option<u64> {
    let text = sections.iter().find(|s| s.name == ".text")?;
    let push_off = text.rva_to_file_offset(push_rva)?;

    // 1. Inspect `E8 rel32` calls inside `Vec<SidebarListEntry>::push` (its unwind pad calls drop_in_place).
    let scan_end = push_off
        .saturating_add(0x200)
        .min(binary.len().saturating_sub(5));
    for p in push_off..scan_end {
        if binary[p] == 0xE8 {
            let rel =
                i32::from_le_bytes([binary[p + 1], binary[p + 2], binary[p + 3], binary[p + 4]])
                    as i64;
            let callee_rva = (push_rva as i64)
                .wrapping_add((p - push_off) as i64)
                .wrapping_add(5)
                .wrapping_add(rel) as u64;
            if let Some(callee_off) = text.rva_to_file_offset(callee_rva) {
                if matches_bytes(binary, callee_off, &EXPECTED_DROP_PROLOGUE) {
                    return Some(callee_rva);
                }
            }
        }
    }

    None
}

fn find_catalog_rva_in_sections(binary: &[u8], sections: &[PeSection]) -> Option<(u64, usize)> {
    // Fast path: scan `.rdata` first (avoids scanning ~300 MB of `.text`).
    for sec in sections.iter().filter(|s| s.name == ".rdata") {
        if let Some(sbytes) = sec.file_slice(binary) {
            if let Ok((start, end)) = voxcord_theme::find_mana_catalog_range(sbytes) {
                return Some((sec.virtual_address + start as u64, end - start));
            }
        }
    }

    // Fallback: scan entire binary and map file offset -> RVA via section table.
    let (start, end) = voxcord_theme::find_mana_catalog_range(binary).ok()?;
    let rva = sections.iter().find_map(|s| s.file_offset_to_rva(start))?;
    Some((rva, end - start))
}

fn collect_needle_rvas(haystack: &[u8], base_rva: u64, needle: &[u8], out: &mut Vec<u64>) {
    if needle.is_empty() || haystack.len() < needle.len() {
        return;
    }
    let first = needle[0];
    let mut i = 0usize;
    let limit = haystack.len() - needle.len();
    while i <= limit {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            out.push(base_rva + i as u64);
            i += needle.len();
        } else {
            i += 1;
        }
    }
}

fn matches_bytes(binary: &[u8], foff: usize, expected: &[u8]) -> bool {
    binary
        .get(foff..foff.saturating_add(expected.len()))
        .is_some_and(|slice| slice == expected)
}

fn read_u16(buf: &[u8], off: usize) -> Option<u16> {
    let b: [u8; 2] = buf.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(b))
}

fn read_u32(buf: &[u8], off: usize) -> Option<u32> {
    let b: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a minimal valid PE32+ image containing `.text` and `.rdata` for deterministic offline testing.
    fn build_synthetic_pe64(use_thunk: bool) -> (Vec<u8>, u64, u64, u64, usize) {
        let text_va: u32 = 0x1000;
        let text_roff: usize = 0x200;
        let text_rsize: usize = 0x400;

        let rdata_va: u32 = 0x2000;
        let rdata_roff: usize = 0x600;
        let rdata_rsize: usize = 0x400;

        let mut img = vec![0u8; rdata_roff + rdata_rsize];

        // DOS header
        img[0..2].copy_from_slice(b"MZ");
        let pe_off: u32 = 0x80;
        img[0x3C..0x40].copy_from_slice(&pe_off.to_le_bytes());

        // PE signature + COFF header
        let po = pe_off as usize;
        img[po..po + 4].copy_from_slice(b"PE\0\0");
        img[po + 4..po + 6].copy_from_slice(&0x8664u16.to_le_bytes()); // AMD64
        img[po + 6..po + 8].copy_from_slice(&2u16.to_le_bytes()); // 2 sections
        let opt_size: u16 = 0xF0;
        img[po + 20..po + 22].copy_from_slice(&opt_size.to_le_bytes());

        // Optional header magic = PE32+ (0x020B)
        let opt_off = po + 24;
        img[opt_off..opt_off + 2].copy_from_slice(&0x020Bu16.to_le_bytes());

        // Section headers
        let sec0 = opt_off + opt_size as usize;
        img[sec0..sec0 + 5].copy_from_slice(b".text");
        img[sec0 + 8..sec0 + 12].copy_from_slice(&(text_rsize as u32).to_le_bytes());
        img[sec0 + 12..sec0 + 16].copy_from_slice(&text_va.to_le_bytes());
        img[sec0 + 16..sec0 + 20].copy_from_slice(&(text_rsize as u32).to_le_bytes());
        img[sec0 + 20..sec0 + 24].copy_from_slice(&(text_roff as u32).to_le_bytes());

        let sec1 = sec0 + 40;
        img[sec1..sec1 + 6].copy_from_slice(b".rdata");
        img[sec1 + 8..sec1 + 12].copy_from_slice(&(rdata_rsize as u32).to_le_bytes());
        img[sec1 + 12..sec1 + 16].copy_from_slice(&rdata_va.to_le_bytes());
        img[sec1 + 16..sec1 + 20].copy_from_slice(&(rdata_rsize as u32).to_le_bytes());
        img[sec1 + 20..sec1 + 24].copy_from_slice(&(rdata_roff as u32).to_le_bytes());

        // Place "us-logout" and a Mana JSON catalog in `.rdata`
        let str_rel = 0x40usize;
        img[rdata_roff + str_rel..rdata_roff + str_rel + 9].copy_from_slice(b"us-logout");
        let str_rva = rdata_va as u64 + str_rel as u64;

        let catalog = br##"{"name":"Mana","themes":[{"id":"midnight","colors":{"background-base-low":"#000000ff"}},{"id":"darker","colors":{"background-base-low":"#202024ff"}}]}"##;
        let cat_rel = 0x100usize;
        img[rdata_roff + cat_rel..rdata_roff + cat_rel + catalog.len()].copy_from_slice(catalog);
        let cat_rva = rdata_va as u64 + cat_rel as u64;

        // Place drop_in_place at text + 0x40
        let drop_rel = 0x40usize;
        let drop_rva = text_va as u64 + drop_rel as u64;
        img[text_roff + drop_rel..text_roff + drop_rel + EXPECTED_DROP_PROLOGUE.len()]
            .copy_from_slice(&EXPECTED_DROP_PROLOGUE);

        // Place Vec::push at text + 0x100, calling drop_in_place at +0x40
        let push_rel = 0x100usize;
        let push_rva = text_va as u64 + push_rel as u64;
        img[text_roff + push_rel..text_roff + push_rel + EXPECTED_PUSH_PROLOGUE.len()]
            .copy_from_slice(&EXPECTED_PUSH_PROLOGUE);
        let drop_call_pos = push_rel + 0x40;
        let drop_rel32 = (drop_rva as i64 - (text_va as i64 + drop_call_pos as i64 + 5)) as i32;
        img[text_roff + drop_call_pos] = 0xE8;
        img[text_roff + drop_call_pos + 1..text_roff + drop_call_pos + 5]
            .copy_from_slice(&drop_rel32.to_le_bytes());

        // Optional 1-hop E9 thunk at text + 0x1D0 -> push_rva
        let thunk_rel = 0x1D0usize;
        let thunk_rva = text_va as u64 + thunk_rel as u64;
        let thunk_disp = (push_rva as i64 - (thunk_rva as i64 + 5)) as i32;
        img[text_roff + thunk_rel] = 0xE9;
        img[text_roff + thunk_rel + 1..text_roff + thunk_rel + 5]
            .copy_from_slice(&thunk_disp.to_le_bytes());

        // Place caller at text + 0x220: `lea rdx, [rip + disp]` -> str_rva, then `call push_or_thunk`
        let lea_rel = 0x220usize;
        let lea_rva = text_va as u64 + lea_rel as u64;
        let lea_disp = (str_rva as i64 - (lea_rva as i64 + 7)) as i32;
        img[text_roff + lea_rel] = 0x48;
        img[text_roff + lea_rel + 1] = 0x8D;
        img[text_roff + lea_rel + 2] = 0x15; // rdx, [rip+disp32]
        img[text_roff + lea_rel + 3..text_roff + lea_rel + 7]
            .copy_from_slice(&lea_disp.to_le_bytes());

        let call_rel = lea_rel + 0x20;
        let call_target = if use_thunk { thunk_rva } else { push_rva };
        let call_disp = (call_target as i64 - (text_va as i64 + call_rel as i64 + 5)) as i32;
        img[text_roff + call_rel] = 0xE8;
        img[text_roff + call_rel + 1..text_roff + call_rel + 5]
            .copy_from_slice(&call_disp.to_le_bytes());

        (img, push_rva, drop_rva, cat_rva, catalog.len())
    }

    #[test]
    fn scans_synthetic_pe64_direct_call() {
        let (img, push_rva, drop_rva, cat_rva, cat_len) = build_synthetic_pe64(false);
        let offsets = scan_pe64(&img).expect("should scan PE64");
        assert_eq!(offsets.push_rva, push_rva);
        assert_eq!(offsets.drop_rva, Some(drop_rva));
        assert_eq!(offsets.catalog_rva, Some(cat_rva));
        assert_eq!(offsets.catalog_len, Some(cat_len));
    }

    #[test]
    fn scans_synthetic_pe64_through_thunk() {
        let (img, push_rva, drop_rva, cat_rva, cat_len) = build_synthetic_pe64(true);
        let offsets = scan_pe64(&img).expect("should scan PE64 via thunk");
        assert_eq!(offsets.push_rva, push_rva);
        assert_eq!(offsets.drop_rva, Some(drop_rva));
        assert_eq!(offsets.catalog_rva, Some(cat_rva));
        assert_eq!(offsets.catalog_len, Some(cat_len));
    }

    #[test]
    fn rejects_invalid_binary() {
        assert!(scan_pe64(b"not a pe file").is_none());
        assert!(find_push_rva(&[0u8; 128]).is_none());
    }
}
