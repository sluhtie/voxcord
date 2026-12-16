//! Cross-platform dynamic PE64 scanner for Discord Phoenix (`Discord.exe`).
//!
//! Zero hardcoded RVAs, prologue byte patterns, or icon enum discriminants:
//! - Parses PE32+ headers and sections.
//! - Locates `"us-logout"` in `.rdata` and follows its RIP-relative `LEA` XRef in `.text`.
//! - Detects both inlined `Vec<SidebarListEntry>::push` (Phoenix `2.0.101652+`) and out-of-line
//!   `Vec<SidebarListEntry>::push` (Phoenix `2.0.101321`) structurally via the `0xA8` stride and
//!   `RawVec::grow_one` signature.
//! - Structurally resolves `drop_in_place::<SidebarListEntry>` (either via `drop_vec -> drop_slice
//!   -> drop_entry` after `"us-logout"`, or from out-of-line `Vec::push`'s unwind calls).
//! - Dynamically resolves icon enum discriminants from `.rdata`'s alphabetical icon catalog.
//! - Locates the embedded Mana JSON catalog RVA via `voxcord_theme::find_mana_catalog_range`.

use serde::{Deserialize, Serialize};

/// Exact byte size of GPUI's `SidebarListEntry` struct (`0xA8` = 168 bytes).
pub const SIDEBAR_ENTRY_SIZE: u32 = 0xA8;

/// Dynamic sidebar hook specification resolved from `.text`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SidebarHookSpec {
    /// Out-of-line `Vec<SidebarListEntry>::push` (e.g. Phoenix `2.0.101321`).
    OutOfLinePush { push_rva: u64, prologue: Vec<u8> },
    /// LLVM-inlined `Vec<SidebarListEntry>::push` directly after `build_logout_row`
    /// (e.g. Phoenix `2.0.101652+`).
    InlinedLogoutPush {
        patch_rva: u64,
        patch_len: usize,
        expected_head: Vec<u8>,
        grow_one_rva: u64,
        vec_base_reg: u8,
        vec_disp: i32,
        vec_cap_off: i32,
        vec_ptr_off: i32,
        vec_len_off: i32,
        entry_base_reg: u8,
        entry_disp: i32,
        len_reg: u8,
    },
}

/// Icon enum discriminants dynamically resolved from `.rdata`'s space-delimited icon catalog.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedIcons {
    pub sparkles: u16,
    pub puzzle_piece: u16,
    pub paintbrush_thin: u16,
    pub anchor_appearance: u16,
    pub anchor_accessibility: u16,
    pub anchor_logout: u16,
}

/// Resolved RVAs, hook spec, icon discriminants, and Mana catalog span for a Windows x64
/// Discord Phoenix executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WinOffsets {
    pub hook: SidebarHookSpec,
    pub drop_rva: Option<u64>,
    pub drop_head: Option<Vec<u8>>,
    pub icons: Option<ResolvedIcons>,
    pub catalog_rva: Option<u64>,
    pub catalog_len: Option<usize>,
}

impl WinOffsets {
    /// Human-readable hook kind name for logging.
    pub fn hook_kind(&self) -> &'static str {
        match self.hook {
            SidebarHookSpec::OutOfLinePush { .. } => "out_of_line_push",
            SidebarHookSpec::InlinedLogoutPush { .. } => "inlined_logout_push",
        }
    }

    /// Primary `.text` RVA patched by the sidebar hook.
    pub fn primary_hook_rva(&self) -> u64 {
        match self.hook {
            SidebarHookSpec::OutOfLinePush { push_rva, .. } => push_rva,
            SidebarHookSpec::InlinedLogoutPush { patch_rva, .. } => patch_rva,
        }
    }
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

/// Scans a Windows x64 `Discord.exe` image on disk for all required RVAs, hook spec, icons, and
/// Mana catalog span.
pub fn scan_pe64(binary: &[u8]) -> Option<WinOffsets> {
    let sections = parse_pe64_sections(binary)?;
    let text = sections.iter().find(|s| s.name == ".text")?;
    let (hook, xref_pos) = find_sidebar_hook_in_sections(binary, &sections)?;

    let drop_rva = find_drop_rva_in_sections(binary, text, xref_pos, &hook);
    let drop_head = drop_rva.and_then(|rva| {
        let off = text.rva_to_file_offset(rva)?;
        binary.get(off..off.checked_add(16)?).map(|s| s.to_vec())
    });

    let icons = resolve_icons_in_sections(binary, &sections);
    let (catalog_rva, catalog_len) = match find_catalog_rva_in_sections(binary, &sections) {
        Some((rva, len)) => (Some(rva), Some(len)),
        None => (None, None),
    };

    Some(WinOffsets {
        hook,
        drop_rva,
        drop_head,
        icons,
        catalog_rva,
        catalog_len,
    })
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

// ---------------------------------------------------------------------------
// Sidebar hook resolution (inlined & out-of-line)
// ---------------------------------------------------------------------------

fn find_sidebar_hook_in_sections(
    binary: &[u8],
    sections: &[PeSection],
) -> Option<(SidebarHookSpec, usize)> {
    let text = sections.iter().find(|s| s.name == ".text")?;
    let tbytes = text.file_slice(binary)?;

    // 1. Collect all RVAs of the ASCII literal `"us-logout"` in `.rdata` (or all non-.text).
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

    // 2. Scan `.text` for RIP-relative `LEA r64, [rip + disp32]` targeting `"us-logout"`.
    let limit = tbytes.len().saturating_sub(7);
    let mut pos = 0usize;
    while pos < limit {
        if tbytes[pos + 1] == 0x8D
            && (tbytes[pos] & 0xF0) == 0x40
            && (tbytes[pos + 2] & 0xC7) == 0x05
        {
            let disp = read_i32(tbytes, pos + 3)? as i64;
            let next_rip = (text.virtual_address as i64)
                .wrapping_add(pos as i64)
                .wrapping_add(7);
            let target = next_rip.wrapping_add(disp) as u64;

            if str_rvas.contains(&target) {
                if let Some(spec) = try_match_inlined_logout_push(binary, text, tbytes, pos) {
                    return Some((spec, pos));
                }
                if let Some(spec) = try_match_out_of_line_push(binary, text, tbytes, pos) {
                    return Some((spec, pos));
                }
            }
        }
        pos += 1;
    }

    None
}

/// Checks if `rva` points to `RawVec::grow_one` for a `SidebarListEntry` (`size=0xA8`, `align=8`).
fn is_rawvec_grow_one(binary: &[u8], text: &PeSection, rva: u64) -> bool {
    let target_rva = resolve_single_jmp_thunk(binary, text, rva).unwrap_or(rva);
    let Some(off) = text.rva_to_file_offset(target_rva) else {
        return false;
    };
    let end = off.saturating_add(64).min(binary.len());
    let win = &binary[off..end];
    if win.len() < 16 {
        return false;
    }

    let has_stride = contains_subslice(win, &SIDEBAR_ENTRY_SIZE.to_le_bytes());
    let has_one = contains_subslice(win, &1u32.to_le_bytes());
    let has_align = contains_subslice(win, &8u32.to_le_bytes());
    let has_call_or_jmp = win
        .iter()
        .enumerate()
        .any(|(i, &b)| (b == 0xE8 || b == 0xE9) && i + 5 <= win.len());

    has_stride && has_one && has_align && has_call_or_jmp
}

fn resolve_single_jmp_thunk(binary: &[u8], text: &PeSection, rva: u64) -> Option<u64> {
    let off = text.rva_to_file_offset(rva)?;
    if *binary.get(off)? == 0xE9 {
        let rel = read_i32(binary, off + 1)? as i64;
        return Some((rva as i64).wrapping_add(5).wrapping_add(rel) as u64);
    }
    None
}

/// Attempts to decode an LLVM-inlined `Vec<SidebarListEntry>::push` after `"us-logout"` `LEA`.
fn try_match_inlined_logout_push(
    binary: &[u8],
    text: &PeSection,
    tbytes: &[u8],
    xref_pos: usize,
) -> Option<SidebarHookSpec> {
    let scan_end = xref_pos
        .saturating_add(0x100)
        .min(tbytes.len().saturating_sub(5));
    for k in (xref_pos + 7)..scan_end {
        if tbytes[k] != 0xE8 {
            continue;
        }
        let rel = read_i32(tbytes, k + 1)? as i64;
        let grow_one_rva = (text.virtual_address as i64)
            .wrapping_add(k as i64)
            .wrapping_add(5)
            .wrapping_add(rel) as u64;
        if !is_rawvec_grow_one(binary, text, grow_one_rva) {
            continue;
        }

        if let Some(spec) = decode_inlined_push_around_grow(text, tbytes, k, grow_one_rva) {
            return Some(spec);
        }
    }
    None
}

#[derive(Debug, Clone, Copy)]
struct MemOp {
    base_reg: u8,
    disp: i32,
}

#[derive(Debug, Clone, Copy)]
struct DecodedRegMem {
    reg: u8,
    mem: MemOp,
    len: usize,
}

/// Decodes a 64-bit `REX.W <opcode> <ModRM> [SIB] [disp]` instruction with a base-relative memory
/// operand (rejecting RIP-relative and indexed SIB addressing).
fn decode_rexw_reg_mem(buf: &[u8], opcode: u8) -> Option<DecodedRegMem> {
    if buf.len() < 3 {
        return None;
    }
    let rex = buf[0];
    // Must be REX with W=1, X=0 (no index reg).
    if (rex & 0xFA) != 0x48 {
        return None;
    }
    if buf[1] != opcode {
        return None;
    }
    let modrm = buf[2];
    let md = modrm >> 6;
    if md == 3 {
        return None; // register-register, not memory
    }
    let reg = (((rex >> 2) & 1) << 3) | ((modrm >> 3) & 7);
    let rm = modrm & 7;
    let rex_b = rex & 1;

    let mut pos = 3usize;
    let base_reg = if rm == 4 {
        let sib = *buf.get(pos)?;
        pos += 1;
        // Require scale=0, index=4 (none).
        if (sib & 0x38) != 0x20 {
            return None;
        }
        (rex_b << 3) | (sib & 7)
    } else {
        if md == 0 && rm == 5 {
            return None; // RIP-relative
        }
        (rex_b << 3) | rm
    };

    let disp = match md {
        0 => 0i32,
        1 => {
            let d = *buf.get(pos)? as i8 as i32;
            pos += 1;
            d
        }
        2 => {
            let d = read_i32(buf, pos)?;
            pos += 4;
            d
        }
        _ => return None,
    };

    Some(DecodedRegMem {
        reg,
        mem: MemOp { base_reg, disp },
        len: pos,
    })
}

/// Decodes `imul <dst>, <src>, imm32` (`REX.W 0x69 ModRM(mod=11) imm32`).
fn decode_imul_r64_imm32(buf: &[u8]) -> Option<(u8, u8, u32, usize)> {
    if buf.len() < 7 {
        return None;
    }
    let rex = buf[0];
    if (rex & 0xFA) != 0x48 || buf[1] != 0x69 {
        return None;
    }
    let modrm = buf[2];
    if (modrm >> 6) != 3 {
        return None;
    }
    let dst = (((rex >> 2) & 1) << 3) | ((modrm >> 3) & 7);
    let src = ((rex & 1) << 3) | (modrm & 7);
    let imm = read_u32(buf, 3)?;
    Some((dst, src, imm, 7))
}

/// Decodes `mov r8d, imm32` (`41 B8 imm32`) or `mov r8, imm32` (`49 C7 C0 imm32`).
fn decode_mov_r8_imm32(buf: &[u8]) -> Option<(u32, usize)> {
    if buf.len() >= 6 && buf[0] == 0x41 && buf[1] == 0xB8 {
        return Some((read_u32(buf, 2)?, 6));
    }
    if buf.len() >= 7 && buf[0] == 0x49 && buf[1] == 0xC7 && buf[2] == 0xC0 {
        return Some((read_u32(buf, 3)?, 7));
    }
    None
}

/// Decodes `inc <r64>` (`REX.W FF /0`) or `add <r64>, 1` (`REX.W 83 /0 01`).
fn decode_inc_r64(buf: &[u8]) -> Option<(u8, usize)> {
    if buf.len() < 3 {
        return None;
    }
    let rex = buf[0];
    if (rex & 0xFE) != 0x48 {
        return None;
    }
    let rex_b = rex & 1;
    let modrm = buf[2];
    if (modrm >> 3) != 0x18 {
        // mod=11, reg=0 => top 5 bits are 11000 (0x18)
        return None;
    }
    let reg = (rex_b << 3) | (modrm & 7);
    if buf[1] == 0xFF {
        return Some((reg, 3));
    }
    if buf[1] == 0x83 && buf.get(3) == Some(&1) {
        return Some((reg, 4));
    }
    None
}

fn decode_inlined_push_around_grow(
    text: &PeSection,
    tbytes: &[u8],
    grow_call_pos: usize,
    grow_one_rva: u64,
) -> Option<SidebarHookSpec> {
    // 1. Find `lea rcx, [vec_base + vec_disp]` ending right at `grow_call_pos`.
    let lea_search_start = grow_call_pos.saturating_sub(10);
    let mut lea_found: Option<(usize, MemOp)> = None;
    for start in lea_search_start..grow_call_pos {
        if let Some(d) = decode_rexw_reg_mem(&tbytes[start..grow_call_pos], 0x8D) {
            if d.reg == 1 && start + d.len == grow_call_pos {
                lea_found = Some((start, d.mem));
                break;
            }
        }
    }
    let (lea_pos, vec_mem) = lea_found?;

    // 2. Find `jne rel8` (`75 rel8`) or `jne rel32` (`0F 85 rel32`) ending right at `lea_pos`,
    //    jumping past `call grow_one` (allowing optional 1-3 byte NOP padding after `call`).
    let (jne_pos, jne_target) = if lea_pos >= 2 && tbytes[lea_pos - 2] == 0x75 {
        let rel = tbytes[lea_pos - 1] as i8 as isize;
        let tgt = (lea_pos as isize).checked_add(rel)? as usize;
        (lea_pos - 2, tgt)
    } else if lea_pos >= 6 && tbytes[lea_pos - 6] == 0x0F && tbytes[lea_pos - 5] == 0x85 {
        let rel = read_i32(tbytes, lea_pos - 4)? as isize;
        let tgt = (lea_pos as isize).checked_add(rel)? as usize;
        (lea_pos - 6, tgt)
    } else {
        return None;
    };

    let after_grow = grow_call_pos + 5;
    if jne_target < after_grow || jne_target > after_grow + 4 || jne_target >= tbytes.len() {
        return None;
    }
    // Any padding between `call grow_one` and `jne_target` must be NOPs (`0x90`).
    if !tbytes[after_grow..jne_target].iter().all(|&b| b == 0x90) {
        return None;
    }

    // 3. Find `cmp <len_reg>, [vec_base + cap_disp]` (0x3B or 0x39) ending right at `jne_pos`.
    let cmp_search_start = jne_pos.saturating_sub(10);
    let mut cmp_found: Option<(usize, u8, i32)> = None;
    for start in cmp_search_start..jne_pos {
        for opcode in [0x3B, 0x39] {
            if let Some(d) = decode_rexw_reg_mem(&tbytes[start..jne_pos], opcode) {
                if start + d.len == jne_pos && d.mem.base_reg == vec_mem.base_reg {
                    cmp_found = Some((start, d.reg, d.mem.disp));
                    break;
                }
            }
        }
        if cmp_found.is_some() {
            break;
        }
    }
    let (cmp_pos, len_reg, cap_disp) = cmp_found?;
    if len_reg == 4 || len_reg >= 16 {
        return None; // RSP cannot be len_reg
    }

    // 4. Find `mov <len_reg>, [vec_base + len_disp]` (0x8B) ending right at `cmp_pos`.
    let mov_search_start = cmp_pos.saturating_sub(10);
    let mut mov_found: Option<(usize, i32)> = None;
    for start in mov_search_start..cmp_pos {
        if let Some(d) = decode_rexw_reg_mem(&tbytes[start..cmp_pos], 0x8B) {
            if start + d.len == cmp_pos && d.reg == len_reg && d.mem.base_reg == vec_mem.base_reg {
                mov_found = Some((start, d.mem.disp));
                break;
            }
        }
    }
    let (patch_start, len_disp) = mov_found?;

    // 5. Decode forward from `jne_target` through `call memcpy`, `inc <len_reg>`,
    //    and `mov [vec_base + len_disp], <len_reg>`.
    let mut cur = jne_target;
    let copy_limit = (jne_target + 48).min(tbytes.len());
    let mut saw_imul_a8 = false;
    let mut ptr_disp: Option<i32> = None;
    let mut entry_mem: Option<MemOp> = None;
    let mut saw_size_a8 = false;
    let mut saw_memcpy_call = false;

    while cur < copy_limit {
        let rest = &tbytes[cur..];
        if let Some((dst, src, imm, ilen)) = decode_imul_r64_imm32(rest) {
            if src == len_reg && imm == SIDEBAR_ENTRY_SIZE && dst == 1 {
                saw_imul_a8 = true;
                cur += ilen;
                continue;
            }
            return None;
        }
        if let Some(d) = decode_rexw_reg_mem(rest, 0x03) {
            if d.reg == 1 && d.mem.base_reg == vec_mem.base_reg {
                ptr_disp = Some(d.mem.disp);
                cur += d.len;
                continue;
            }
            return None;
        }
        if let Some(d) = decode_rexw_reg_mem(rest, 0x8D) {
            if d.reg == 2 {
                entry_mem = Some(d.mem);
                cur += d.len;
                continue;
            }
            return None;
        }
        if let Some((imm, ilen)) = decode_mov_r8_imm32(rest) {
            if imm == SIDEBAR_ENTRY_SIZE {
                saw_size_a8 = true;
                cur += ilen;
                continue;
            }
            return None;
        }
        if rest.len() >= 5 && rest[0] == 0xE8 {
            saw_memcpy_call = true;
            cur += 5;
            if tbytes.get(cur) == Some(&0x90) {
                cur += 1;
            }
            break;
        }
        return None;
    }

    if !(saw_imul_a8 && saw_size_a8 && saw_memcpy_call) {
        return None;
    }
    let ptr_disp = ptr_disp?;
    let entry_mem = entry_mem?;

    // Expect `inc <len_reg>` or `add <len_reg>, 1`.
    let (inc_reg, inc_len) = decode_inc_r64(&tbytes[cur..])?;
    if inc_reg != len_reg {
        return None;
    }
    cur += inc_len;

    // Expect `mov [vec_base + len_disp], <len_reg>`.
    let store = decode_rexw_reg_mem(&tbytes[cur..], 0x89)?;
    if store.reg != len_reg || store.mem.base_reg != vec_mem.base_reg || store.mem.disp != len_disp
    {
        return None;
    }
    let patch_end = cur + store.len;

    // Validate Vec field layout permutation `{0, 8, 16}` and minimum stub space.
    let vec_cap_off = cap_disp.checked_sub(vec_mem.disp)?;
    let vec_ptr_off = ptr_disp.checked_sub(vec_mem.disp)?;
    let vec_len_off = len_disp.checked_sub(vec_mem.disp)?;
    let mut offs = [vec_cap_off, vec_ptr_off, vec_len_off];
    offs.sort_unstable();
    if offs != [0, 8, 16] {
        return None;
    }

    // Reject impossible register cycle for stub `lea rcx` / `lea rdx`.
    if entry_mem.base_reg == 1 && vec_mem.base_reg == 2 {
        return None;
    }

    let patch_len = patch_end.checked_sub(patch_start)?;
    if patch_len < 32 {
        return None;
    }

    let expected_head = tbytes.get(patch_start..patch_start + 16)?.to_vec();
    let patch_rva = text.virtual_address + patch_start as u64;

    Some(SidebarHookSpec::InlinedLogoutPush {
        patch_rva,
        patch_len,
        expected_head,
        grow_one_rva,
        vec_base_reg: vec_mem.base_reg,
        vec_disp: vec_mem.disp,
        vec_cap_off,
        vec_ptr_off,
        vec_len_off,
        entry_base_reg: entry_mem.base_reg,
        entry_disp: entry_mem.disp,
        len_reg,
    })
}

/// Attempts to resolve an out-of-line `Vec<SidebarListEntry>::push` after `"us-logout"` `LEA`.
fn try_match_out_of_line_push(
    binary: &[u8],
    text: &PeSection,
    tbytes: &[u8],
    xref_pos: usize,
) -> Option<SidebarHookSpec> {
    let xref_rva = text.virtual_address + xref_pos as u64;
    let scan_end = xref_pos
        .saturating_add(160)
        .min(tbytes.len().saturating_sub(5));
    for k in (xref_pos + 7)..scan_end {
        if tbytes[k] != 0xE8 {
            continue;
        }
        let rel = read_i32(tbytes, k + 1)? as i64;
        let call_target = (xref_rva as i64)
            .wrapping_add((k - xref_pos) as i64)
            .wrapping_add(5)
            .wrapping_add(rel) as u64;
        if let Some(spec) = check_out_of_line_push_or_thunk(binary, text, call_target) {
            return Some(spec);
        }
    }
    None
}

fn check_out_of_line_push_or_thunk(
    binary: &[u8],
    text: &PeSection,
    target_rva: u64,
) -> Option<SidebarHookSpec> {
    if let Some(spec) = verify_out_of_line_push(binary, text, target_rva) {
        return Some(spec);
    }
    // Check 1-hop `E9 rel32` tail-jump thunk within the first 24 bytes.
    let foff = text.rva_to_file_offset(target_rva)?;
    let thunk_end = foff.saturating_add(24).min(binary.len().saturating_sub(5));
    for p in foff..thunk_end {
        if binary[p] == 0xE9 {
            let rel = read_i32(binary, p + 1)? as i64;
            let dst_rva = (target_rva as i64)
                .wrapping_add((p - foff) as i64)
                .wrapping_add(5)
                .wrapping_add(rel) as u64;
            if let Some(spec) = verify_out_of_line_push(binary, text, dst_rva) {
                return Some(spec);
            }
            break;
        }
    }
    None
}

fn verify_out_of_line_push(
    binary: &[u8],
    text: &PeSection,
    push_rva: u64,
) -> Option<SidebarHookSpec> {
    let foff = text.rva_to_file_offset(push_rva)?;
    let end = foff.saturating_add(0x180).min(binary.len());
    let body = &binary[foff..end];
    if body.len() < 24 {
        return None;
    }

    // Structural check: must have `0xA8` stride (`mov r8d, 0xA8` or `imul ..., 0xA8`) AND call a
    // `RawVec::grow_one` for stride `0xA8` (or both `mov r8d, 0xA8` + `imul ..., 0xA8`).
    let mov_r8d_a8 = [0x41, 0xB8, 0xA8, 0x00, 0x00, 0x00];
    let has_mov_r8d_a8 = contains_subslice(body, &mov_r8d_a8);
    let has_imul_a8 = body
        .windows(7)
        .any(|w| decode_imul_r64_imm32(w).is_some_and(|(_, _, imm, _)| imm == SIDEBAR_ENTRY_SIZE));
    let mut has_grow_one = false;
    for p in 0..body.len().saturating_sub(5) {
        if body[p] == 0xE8 {
            if let Some(rel) = read_i32(body, p + 1) {
                let callee = (push_rva as i64)
                    .wrapping_add(p as i64)
                    .wrapping_add(5)
                    .wrapping_add(rel as i64) as u64;
                if is_rawvec_grow_one(binary, text, callee) {
                    has_grow_one = true;
                    break;
                }
            }
        }
    }
    if !(has_mov_r8d_a8 && (has_grow_one || has_imul_a8)) {
        return None;
    }

    let prologue_len = decode_relocatable_prologue_len(body, 14)?;
    Some(SidebarHookSpec::OutOfLinePush {
        push_rva,
        prologue: body[..prologue_len].to_vec(),
    })
}

/// Decodes complete, non-RIP-relative x86-64 prologue instructions until at least `min_bytes`
/// are covered (for safe absolute detour trampoline relocation).
fn decode_relocatable_prologue_len(code: &[u8], min_bytes: usize) -> Option<usize> {
    let mut pos = 0usize;
    while pos < min_bytes {
        let len = decode_safe_prologue_insn(code.get(pos..)?)?;
        pos += len;
        if pos > 32 {
            return None;
        }
    }
    Some(pos)
}

fn decode_safe_prologue_insn(buf: &[u8]) -> Option<usize> {
    let b0 = *buf.first()?;
    // `push r64` (0x50..=0x57) or `nop` (0x90)
    if (0x50..=0x57).contains(&b0) || b0 == 0x90 {
        return Some(1);
    }

    let (has_rex, idx) = if (b0 & 0xF0) == 0x40 {
        (true, 1usize)
    } else {
        (false, 0usize)
    };
    let op = *buf.get(idx)?;

    // `REX push r64` (e.g. `41 56` push r14)
    if has_rex && (0x50..=0x57).contains(&op) {
        return Some(idx + 1);
    }

    match op {
        // `mov r/m, r` (0x89), `mov r, r/m` (0x8B), `lea r, m` (0x8D),
        // `test` (0x85), `cmp` (0x39/0x3B), `xor` (0x31/0x33), `add` (0x01/0x03), `sub` (0x29/0x2B)
        0x01 | 0x03 | 0x29 | 0x2B | 0x31 | 0x33 | 0x39 | 0x3B | 0x85 | 0x89 | 0x8B | 0x8D => {
            let mlen = decode_non_rip_modrm_len(buf.get(idx + 1..)?)?;
            Some(idx + 1 + mlen)
        }
        // `add/sub/cmp r/m, imm8` (0x83)
        0x83 => {
            let mlen = decode_non_rip_modrm_len(buf.get(idx + 1..)?)?;
            let total = idx + 1 + mlen + 1;
            if total <= buf.len() {
                Some(total)
            } else {
                None
            }
        }
        // `add/sub/cmp r/m, imm32` (0x81) or `mov r/m, imm32` (0xC7)
        0x81 | 0xC7 => {
            let mlen = decode_non_rip_modrm_len(buf.get(idx + 1..)?)?;
            let total = idx + 1 + mlen + 4;
            if total <= buf.len() {
                Some(total)
            } else {
                None
            }
        }
        // `mov r32, imm32` (0xB8..=0xBF without REX.W)
        0xB8..=0xBF if !(has_rex && (b0 & 0x08) != 0) => {
            let total = idx + 5;
            if total <= buf.len() {
                Some(total)
            } else {
                None
            }
        }
        // Multi-byte NOP `0F 1F /0`
        0x0F if buf.get(idx + 1) == Some(&0x1F) => {
            let mlen = decode_non_rip_modrm_len(buf.get(idx + 2..)?)?;
            Some(idx + 2 + mlen)
        }
        _ => None,
    }
}

fn decode_non_rip_modrm_len(buf: &[u8]) -> Option<usize> {
    let modrm = *buf.first()?;
    let md = modrm >> 6;
    let rm = modrm & 7;
    if md == 0 && rm == 5 {
        return None; // RIP-relative: cannot safely relocate verbatim
    }
    let mut len = 1usize;
    if md != 3 && rm == 4 {
        let sib = *buf.get(len)?;
        len += 1;
        // SIB with mod=0 and base=5 encodes disp32 (not RIP-relative, absolute disp32).
        if md == 0 && (sib & 7) == 5 {
            len += 4;
        }
    }
    match md {
        1 => len += 1,
        2 => len += 4,
        _ => {}
    }
    if len <= buf.len() {
        Some(len)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Structural `drop_in_place::<SidebarListEntry>` resolution
// ---------------------------------------------------------------------------

fn find_drop_rva_in_sections(
    binary: &[u8],
    text: &PeSection,
    xref_pos: usize,
    hook: &SidebarHookSpec,
) -> Option<u64> {
    // Path 1: From `"us-logout"` XRef (+0x40..+0x400), follow `drop_vec -> drop_slice -> drop_entry`.
    if let Some(rva) = find_drop_via_vec_chain(binary, text, xref_pos) {
        return Some(rva);
    }

    // Path 2: For out-of-line `Vec::push`, scan its unwind calls in `push_rva..+0x200`.
    if let SidebarHookSpec::OutOfLinePush { push_rva, .. } = *hook {
        if let Some(push_off) = text.rva_to_file_offset(push_rva) {
            let scan_end = push_off
                .saturating_add(0x200)
                .min(binary.len().saturating_sub(5));
            for p in push_off..scan_end {
                if binary[p] == 0xE8 {
                    let Some(rel) = read_i32(binary, p + 1) else {
                        continue;
                    };
                    let callee_rva = (push_rva as i64)
                        .wrapping_add((p - push_off) as i64)
                        .wrapping_add(5)
                        .wrapping_add(rel as i64) as u64;
                    if is_sidebar_entry_drop(binary, text, callee_rva) {
                        return Some(callee_rva);
                    }
                }
            }
        }
    }

    None
}

fn find_drop_via_vec_chain(binary: &[u8], text: &PeSection, xref_pos: usize) -> Option<u64> {
    let tbytes = text.file_slice(binary)?;
    let start = xref_pos.saturating_add(0x40);
    let end = xref_pos
        .saturating_add(0x400)
        .min(tbytes.len().saturating_sub(5));
    if start >= end {
        return None;
    }

    for k in start..end {
        if tbytes[k] != 0xE8 {
            continue;
        }
        let Some(rel) = read_i32(tbytes, k + 1) else {
            continue;
        };
        let drop_vec_rva = (text.virtual_address as i64)
            .wrapping_add(k as i64)
            .wrapping_add(5)
            .wrapping_add(rel as i64) as u64;
        if !is_sidebar_vec_drop(binary, text, drop_vec_rva) {
            continue;
        }

        let Some(dv_off) = text.rva_to_file_offset(drop_vec_rva) else {
            continue;
        };
        let dv_end = dv_off
            .saturating_add(0x60)
            .min(binary.len().saturating_sub(5));
        for p in dv_off..dv_end {
            if binary[p] != 0xE8 {
                continue;
            }
            let Some(srel) = read_i32(binary, p + 1) else {
                continue;
            };
            let drop_slice_rva = (drop_vec_rva as i64)
                .wrapping_add((p - dv_off) as i64)
                .wrapping_add(5)
                .wrapping_add(srel as i64) as u64;
            if !is_sidebar_slice_drop(binary, text, drop_slice_rva) {
                continue;
            }

            let Some(ds_off) = text.rva_to_file_offset(drop_slice_rva) else {
                continue;
            };
            let ds_end = ds_off
                .saturating_add(0x80)
                .min(binary.len().saturating_sub(5));
            for q in ds_off..ds_end {
                if binary[q] != 0xE8 {
                    continue;
                }
                let Some(erel) = read_i32(binary, q + 1) else {
                    continue;
                };
                let drop_entry_rva = (drop_slice_rva as i64)
                    .wrapping_add((q - ds_off) as i64)
                    .wrapping_add(5)
                    .wrapping_add(erel as i64) as u64;
                if is_sidebar_entry_drop(binary, text, drop_entry_rva) {
                    return Some(drop_entry_rva);
                }
            }
        }
    }

    None
}

/// Structurally verifies `drop_in_place::<Vec<SidebarListEntry>>` (`mov edx, 8` + `mov r8d, 0xA8`).
fn is_sidebar_vec_drop(binary: &[u8], text: &PeSection, rva: u64) -> bool {
    let Some(off) = text.rva_to_file_offset(rva) else {
        return false;
    };
    let end = off.saturating_add(0x60).min(binary.len());
    let win = &binary[off..end];
    let mov_edx_8 = [0xBA, 0x08, 0x00, 0x00, 0x00];
    let mov_r8d_a8 = [0x41, 0xB8, 0xA8, 0x00, 0x00, 0x00];
    contains_subslice(win, &mov_edx_8) && contains_subslice(win, &mov_r8d_a8)
}

/// Structurally verifies `drop_in_place::<[SidebarListEntry]>` (`add r64, 0xA8` + backward `jne`).
fn is_sidebar_slice_drop(binary: &[u8], text: &PeSection, rva: u64) -> bool {
    let Some(off) = text.rva_to_file_offset(rva) else {
        return false;
    };
    let end = off.saturating_add(0x80).min(binary.len());
    let win = &binary[off..end];

    let has_add_a8 = win.windows(7).any(|w| {
        (w[0] & 0xFE) == 0x48
            && w[1] == 0x81
            && (w[2] & 0xF8) == 0xC0
            && w[3..7] == SIDEBAR_ENTRY_SIZE.to_le_bytes()
    });
    let has_back_jne = win.windows(2).any(|w| w[0] == 0x75 && w[1] >= 0x80);
    has_add_a8 && has_back_jne
}

/// Structurally verifies `drop_in_place::<SidebarListEntry>`:
/// loads the enum tag from `[rcx]` (`8B /r` with `mod=00, rm=001`), subtracts 2 (`sub r32, 2`),
/// and compares against 4 (`cmp r32, 4`) within the first `0x60` bytes.
fn is_sidebar_entry_drop(binary: &[u8], text: &PeSection, rva: u64) -> bool {
    let Some(off) = text.rva_to_file_offset(rva) else {
        return false;
    };
    let end = off.saturating_add(0x60).min(binary.len());
    let win = &binary[off..end];
    if win.len() < 16 {
        return false;
    }

    let load_pos = win
        .windows(2)
        .position(|w| w[0] == 0x8B && (w[1] & 0xC7) == 0x01);
    let Some(lp) = load_pos else {
        return false;
    };

    let sub_pos = win[lp + 2..]
        .windows(3)
        .position(|w| w[0] == 0x83 && (w[1] & 0xF8) == 0xE8 && w[2] == 0x02);
    let Some(sp) = sub_pos else {
        return false;
    };

    let after_sub = lp + 2 + sp + 3;
    win.get(after_sub..).is_some_and(|tail| {
        tail.windows(3)
            .any(|w| w[0] == 0x83 && (w[1] & 0xF8) == 0xF8 && w[2] == 0x04)
    })
}

// ---------------------------------------------------------------------------
// Dynamic icon enum catalog resolution
// ---------------------------------------------------------------------------

const ICON_CATALOG_PREFIX: &[u8] = b"A Accessibility Achievements Activities ";

fn resolve_icons_in_sections(binary: &[u8], sections: &[PeSection]) -> Option<ResolvedIcons> {
    for sec in sections.iter().filter(|s| s.name == ".rdata") {
        if let Some(sbytes) = sec.file_slice(binary) {
            if let Some(icons) = parse_icon_catalog(sbytes) {
                return Some(icons);
            }
        }
    }
    for sec in sections.iter().filter(|s| s.name != ".text") {
        if let Some(sbytes) = sec.file_slice(binary) {
            if let Some(icons) = parse_icon_catalog(sbytes) {
                return Some(icons);
            }
        }
    }
    None
}

fn parse_icon_catalog(haystack: &[u8]) -> Option<ResolvedIcons> {
    let start = find_subslice(haystack, ICON_CATALOG_PREFIX)?;
    let mut end = start;
    while end < haystack.len() {
        let b = haystack[end];
        if b.is_ascii_alphanumeric() || b == b'_' || b == b' ' {
            end += 1;
        } else {
            break;
        }
    }
    let text = std::str::from_utf8(&haystack[start..end]).ok()?;
    let tokens: Vec<&str> = text.split(' ').filter(|s| !s.is_empty()).collect();
    if tokens.first() != Some(&"A") || tokens.get(1) != Some(&"Accessibility") {
        return None;
    }

    let find_idx = |name: &str| -> Option<u16> {
        let idx = tokens.iter().position(|&t| t == name)?;
        u16::try_from(idx).ok()
    };

    Some(ResolvedIcons {
        sparkles: find_idx("Sparkles")?,
        puzzle_piece: find_idx("PuzzlePiece")?,
        paintbrush_thin: find_idx("PaintbrushThin")?,
        anchor_appearance: find_idx("PaintPalette")?,
        anchor_accessibility: find_idx("Accessibility")?,
        anchor_logout: find_idx("DoorExit")?,
    })
}

// ---------------------------------------------------------------------------
// Mana catalog & utility helpers
// ---------------------------------------------------------------------------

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

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    let first = needle[0];
    let limit = haystack.len() - needle.len();
    for i in 0..=limit {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
    }
    None
}

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    find_subslice(haystack, needle).is_some()
}

fn read_u16(buf: &[u8], off: usize) -> Option<u16> {
    let b: [u8; 2] = buf.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(b))
}

fn read_u32(buf: &[u8], off: usize) -> Option<u32> {
    let b: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(b))
}

fn read_i32(buf: &[u8], off: usize) -> Option<i32> {
    let b: [u8; 4] = buf.get(off..off + 4)?.try_into().ok()?;
    Some(i32::from_le_bytes(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT_VA: u32 = 0x1000;
    const TEXT_ROFF: usize = 0x200;
    const TEXT_RSIZE: usize = 0x800;

    const RDATA_VA: u32 = 0x2000;
    const RDATA_ROFF: usize = 0xA00;
    const RDATA_RSIZE: usize = 0x800;

    fn make_base_pe64() -> (Vec<u8>, u64, u64, usize) {
        let mut img = vec![0u8; RDATA_ROFF + RDATA_RSIZE];

        // DOS header
        img[0..2].copy_from_slice(b"MZ");
        let pe_off: u32 = 0x80;
        img[0x3C..0x40].copy_from_slice(&pe_off.to_le_bytes());

        // PE signature + COFF header
        let po = pe_off as usize;
        img[po..po + 4].copy_from_slice(b"PE\0\0");
        img[po + 4..po + 6].copy_from_slice(&0x8664u16.to_le_bytes());
        img[po + 6..po + 8].copy_from_slice(&2u16.to_le_bytes());
        let opt_size: u16 = 0xF0;
        img[po + 20..po + 22].copy_from_slice(&opt_size.to_le_bytes());

        // Optional header magic = PE32+ (0x020B)
        let opt_off = po + 24;
        img[opt_off..opt_off + 2].copy_from_slice(&0x020Bu16.to_le_bytes());

        // Section headers
        let sec0 = opt_off + opt_size as usize;
        img[sec0..sec0 + 5].copy_from_slice(b".text");
        img[sec0 + 8..sec0 + 12].copy_from_slice(&(TEXT_RSIZE as u32).to_le_bytes());
        img[sec0 + 12..sec0 + 16].copy_from_slice(&TEXT_VA.to_le_bytes());
        img[sec0 + 16..sec0 + 20].copy_from_slice(&(TEXT_RSIZE as u32).to_le_bytes());
        img[sec0 + 20..sec0 + 24].copy_from_slice(&(TEXT_ROFF as u32).to_le_bytes());

        let sec1 = sec0 + 40;
        img[sec1..sec1 + 6].copy_from_slice(b".rdata");
        img[sec1 + 8..sec1 + 12].copy_from_slice(&(RDATA_RSIZE as u32).to_le_bytes());
        img[sec1 + 12..sec1 + 16].copy_from_slice(&RDATA_VA.to_le_bytes());
        img[sec1 + 16..sec1 + 20].copy_from_slice(&(RDATA_RSIZE as u32).to_le_bytes());
        img[sec1 + 20..sec1 + 24].copy_from_slice(&(RDATA_ROFF as u32).to_le_bytes());

        // `"us-logout"` in `.rdata`
        let str_rel = 0x40usize;
        img[RDATA_ROFF + str_rel..RDATA_ROFF + str_rel + 9].copy_from_slice(b"us-logout");
        let str_rva = RDATA_VA as u64 + str_rel as u64;

        // Mana JSON catalog in `.rdata`
        let catalog = br##"{"name":"Mana","themes":[{"id":"midnight","colors":{"background-base-low":"#000000ff"}},{"id":"darker","colors":{"background-base-low":"#202024ff"}}]}"##;
        let cat_rel = 0x100usize;
        img[RDATA_ROFF + cat_rel..RDATA_ROFF + cat_rel + catalog.len()].copy_from_slice(catalog);
        let cat_rva = RDATA_VA as u64 + cat_rel as u64;

        // Alphabetical icon catalog in `.rdata`
        let icon_catalog =
            b"A Accessibility Achievements Activities DoorExit PaintPalette PaintbrushThin PuzzlePiece Sparkles\0";
        let icon_rel = 0x300usize;
        img[RDATA_ROFF + icon_rel..RDATA_ROFF + icon_rel + icon_catalog.len()]
            .copy_from_slice(icon_catalog);

        (img, str_rva, cat_rva, catalog.len())
    }

    fn emit_call(img: &mut [u8], call_rel: usize, target_rva: u64) {
        let call_rva = TEXT_VA as i64 + call_rel as i64;
        let rel32 = (target_rva as i64 - (call_rva + 5)) as i32;
        img[TEXT_ROFF + call_rel] = 0xE8;
        img[TEXT_ROFF + call_rel + 1..TEXT_ROFF + call_rel + 5]
            .copy_from_slice(&rel32.to_le_bytes());
    }

    fn write_grow_one(img: &mut [u8], rel: usize, stride: u32) -> u64 {
        let mut code = Vec::new();
        code.extend_from_slice(&[0x48, 0x83, 0xEC, 0x28]); // sub rsp, 0x28
        code.extend_from_slice(&[0x48, 0x8B, 0x11]); // mov rdx, [rcx]
        code.extend_from_slice(&[0x48, 0xC7, 0x44, 0x24, 0x20]); // mov qword [rsp+0x20], stride
        code.extend_from_slice(&stride.to_le_bytes());
        code.extend_from_slice(&[0x41, 0xB8, 0x01, 0x00, 0x00, 0x00]); // mov r8d, 1
        code.extend_from_slice(&[0x41, 0xB9, 0x08, 0x00, 0x00, 0x00]); // mov r9d, 8
        code.extend_from_slice(&[0xE8, 0x00, 0x00, 0x00, 0x00]); // call grow_amortized
        img[TEXT_ROFF + rel..TEXT_ROFF + rel + code.len()].copy_from_slice(&code);
        TEXT_VA as u64 + rel as u64
    }

    fn write_drop_entry(img: &mut [u8], rel: usize) -> u64 {
        // Matches 2.0.101652 structure (zero hardcoded full prologue needed).
        let code: [u8; 35] = [
            0x55, 0x48, 0x83, 0xEC, 0x30, 0x48, 0x8D, 0x6C, 0x24, 0x30, 0x48, 0xC7, 0x45, 0xF8,
            0xFE, 0xFF, 0xFF, 0xFF, 0x8B, 0x11, // mov edx, [rcx]
            0x83, 0xEA, 0x02, // sub edx, 2
            0xB8, 0x04, 0x00, 0x00, 0x00, // mov eax, 4
            0x0F, 0x43, 0xC2, // cmovae eax, edx
            0x83, 0xF8, 0x04, // cmp eax, 4
            0xC3,
        ];
        img[TEXT_ROFF + rel..TEXT_ROFF + rel + code.len()].copy_from_slice(&code);
        TEXT_VA as u64 + rel as u64
    }

    /// Synthetic PE64 matching Phoenix `2.0.101652` inlined `Vec<SidebarListEntry>::push` and
    /// `drop_vec -> drop_slice -> drop_entry` chain.
    fn build_synthetic_inlined_pe64(stride: u32) -> (Vec<u8>, u64, u64, u64, u64, usize) {
        let (mut img, str_rva, cat_rva, cat_len) = make_base_pe64();

        let drop_entry_rva = write_drop_entry(&mut img, 0x40);
        let grow_one_rva = write_grow_one(&mut img, 0xA0, stride);

        // drop_slice at +0x100: calls drop_entry, `add rcx, stride`, backward `jne`
        let drop_slice_rel = 0x100usize;
        let drop_slice_rva = TEXT_VA as u64 + drop_slice_rel as u64;
        emit_call(&mut img, drop_slice_rel + 0x10, drop_entry_rva);
        let mut ds_tail = vec![0x48, 0x81, 0xC1]; // add rcx, imm32
        ds_tail.extend_from_slice(&stride.to_le_bytes());
        ds_tail.extend_from_slice(&[0x75, 0xDA]); // backward jne
        img[TEXT_ROFF + drop_slice_rel + 0x16..TEXT_ROFF + drop_slice_rel + 0x16 + ds_tail.len()]
            .copy_from_slice(&ds_tail);

        // drop_vec at +0x160: calls drop_slice, `mov edx, 8`, `mov r8d, stride`
        let drop_vec_rel = 0x160usize;
        let drop_vec_rva = TEXT_VA as u64 + drop_vec_rel as u64;
        emit_call(&mut img, drop_vec_rel + 0x08, drop_slice_rva);
        let mut dv_tail = vec![0xBA, 0x08, 0x00, 0x00, 0x00, 0x41, 0xB8];
        dv_tail.extend_from_slice(&stride.to_le_bytes());
        img[TEXT_ROFF + drop_vec_rel + 0x0E..TEXT_ROFF + drop_vec_rel + 0x0E + dv_tail.len()]
            .copy_from_slice(&dv_tail);

        // `"us-logout"` LEA at +0x220
        let lea_rel = 0x220usize;
        let lea_rva = TEXT_VA as u64 + lea_rel as u64;
        let lea_disp = (str_rva as i64 - (lea_rva as i64 + 7)) as i32;
        img[TEXT_ROFF + lea_rel..TEXT_ROFF + lea_rel + 3].copy_from_slice(&[0x48, 0x8D, 0x15]);
        img[TEXT_ROFF + lea_rel + 3..TEXT_ROFF + lea_rel + 7]
            .copy_from_slice(&lea_disp.to_le_bytes());

        // Inlined push starting at +0x241 (exact 2.0.101652 instruction layout)
        let patch_rel = 0x241usize;
        let patch_rva = TEXT_VA as u64 + patch_rel as u64;
        let mut seq = Vec::new();
        // mov rsi, [rbp+0x19a0]
        seq.extend_from_slice(&[0x48, 0x8B, 0xB5, 0xA0, 0x19, 0x00, 0x00]);
        // cmp rsi, [rbp+0x1990]
        seq.extend_from_slice(&[0x48, 0x3B, 0xB5, 0x90, 0x19, 0x00, 0x00]);
        // jne +0x0d (skips lea(7) + call(5) + nop(1) = 13)
        seq.extend_from_slice(&[0x75, 0x0D]);
        // lea rcx, [rbp+0x1990]
        seq.extend_from_slice(&[0x48, 0x8D, 0x8D, 0x90, 0x19, 0x00, 0x00]);
        // call grow_one placeholder
        let grow_call_rel = patch_rel + seq.len();
        seq.extend_from_slice(&[0xE8, 0x00, 0x00, 0x00, 0x00]);
        // nop
        seq.push(0x90);
        // imul rcx, rsi, stride
        seq.extend_from_slice(&[0x48, 0x69, 0xCE]);
        seq.extend_from_slice(&stride.to_le_bytes());
        // add rcx, [rbp+0x1998]
        seq.extend_from_slice(&[0x48, 0x03, 0x8D, 0x98, 0x19, 0x00, 0x00]);
        // lea rdx, [rbp+0x8b0]
        seq.extend_from_slice(&[0x48, 0x8D, 0x95, 0xB0, 0x08, 0x00, 0x00]);
        // mov r8d, stride
        seq.extend_from_slice(&[0x41, 0xB8]);
        seq.extend_from_slice(&stride.to_le_bytes());
        // call memcpy (dummy target)
        seq.extend_from_slice(&[0xE8, 0x10, 0x00, 0x00, 0x00]);
        // inc rsi
        seq.extend_from_slice(&[0x48, 0xFF, 0xC6]);
        // mov [rbp+0x19a0], rsi
        seq.extend_from_slice(&[0x48, 0x89, 0xB5, 0xA0, 0x19, 0x00, 0x00]);
        img[TEXT_ROFF + patch_rel..TEXT_ROFF + patch_rel + seq.len()].copy_from_slice(&seq);

        emit_call(&mut img, grow_call_rel, grow_one_rva);
        // Call drop_vec at lea_rel + 0x120
        emit_call(&mut img, lea_rel + 0x120, drop_vec_rva);

        (
            img,
            patch_rva,
            grow_one_rva,
            drop_entry_rva,
            cat_rva,
            cat_len,
        )
    }

    /// Synthetic PE64 matching Phoenix `2.0.101321` out-of-line `Vec<SidebarListEntry>::push`
    /// (direct call or 1-hop `E9` thunk).
    fn build_synthetic_out_of_line_pe64(
        use_thunk: bool,
        stride: u32,
    ) -> (Vec<u8>, u64, u64, u64, usize) {
        let (mut img, str_rva, cat_rva, cat_len) = make_base_pe64();

        let drop_rva = write_drop_entry(&mut img, 0x40);
        let grow_one_rva = write_grow_one(&mut img, 0xA0, stride);

        // Out-of-line push at +0x120
        let push_rel = 0x120usize;
        let push_rva = TEXT_VA as u64 + push_rel as u64;
        let prologue: [u8; 15] = [
            0x55, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x30, 0x48, 0x8D, 0x6C, 0x24,
            0x30,
        ];
        img[TEXT_ROFF + push_rel..TEXT_ROFF + push_rel + prologue.len()].copy_from_slice(&prologue);
        emit_call(&mut img, push_rel + 0x20, grow_one_rva);
        let mut mov_r8 = vec![0x41, 0xB8];
        mov_r8.extend_from_slice(&stride.to_le_bytes());
        img[TEXT_ROFF + push_rel + 0x30..TEXT_ROFF + push_rel + 0x30 + mov_r8.len()]
            .copy_from_slice(&mov_r8);
        emit_call(&mut img, push_rel + 0x50, drop_rva);

        // Optional 1-hop E9 thunk at +0x200
        let thunk_rel = 0x200usize;
        let thunk_rva = TEXT_VA as u64 + thunk_rel as u64;
        let thunk_disp = (push_rva as i64 - (thunk_rva as i64 + 5)) as i32;
        img[TEXT_ROFF + thunk_rel] = 0xE9;
        img[TEXT_ROFF + thunk_rel + 1..TEXT_ROFF + thunk_rel + 5]
            .copy_from_slice(&thunk_disp.to_le_bytes());

        // `"us-logout"` LEA at +0x240, followed by call to push_or_thunk
        let lea_rel = 0x240usize;
        let lea_rva = TEXT_VA as u64 + lea_rel as u64;
        let lea_disp = (str_rva as i64 - (lea_rva as i64 + 7)) as i32;
        img[TEXT_ROFF + lea_rel..TEXT_ROFF + lea_rel + 3].copy_from_slice(&[0x48, 0x8D, 0x15]);
        img[TEXT_ROFF + lea_rel + 3..TEXT_ROFF + lea_rel + 7]
            .copy_from_slice(&lea_disp.to_le_bytes());
        let call_target = if use_thunk { thunk_rva } else { push_rva };
        emit_call(&mut img, lea_rel + 0x20, call_target);

        (img, push_rva, drop_rva, cat_rva, cat_len)
    }

    #[test]
    fn scans_synthetic_inlined_push_101652() {
        let (img, patch_rva, grow_one_rva, drop_rva, cat_rva, cat_len) =
            build_synthetic_inlined_pe64(SIDEBAR_ENTRY_SIZE);
        let offsets = scan_pe64(&img).expect("should scan inlined push PE64");
        assert_eq!(offsets.hook_kind(), "inlined_logout_push");
        assert_eq!(offsets.primary_hook_rva(), patch_rva);
        match offsets.hook {
            SidebarHookSpec::InlinedLogoutPush {
                patch_rva: got_patch,
                patch_len,
                grow_one_rva: got_grow,
                vec_base_reg,
                vec_disp,
                vec_cap_off,
                vec_ptr_off,
                vec_len_off,
                entry_base_reg,
                entry_disp,
                len_reg,
                expected_head,
            } => {
                assert_eq!(got_patch, patch_rva);
                assert_eq!(patch_len, 71);
                assert_eq!(expected_head.len(), 16);
                assert_eq!(got_grow, grow_one_rva);
                assert_eq!(vec_base_reg, 5); // rbp
                assert_eq!(vec_disp, 0x1990);
                assert_eq!(vec_cap_off, 0);
                assert_eq!(vec_ptr_off, 8);
                assert_eq!(vec_len_off, 16);
                assert_eq!(entry_base_reg, 5); // rbp
                assert_eq!(entry_disp, 0x8b0);
                assert_eq!(len_reg, 6); // rsi
            }
            other => panic!("expected InlinedLogoutPush, got {other:?}"),
        }
        assert_eq!(offsets.drop_rva, Some(drop_rva));
        assert_eq!(offsets.drop_head.as_ref().map(Vec::len), Some(16));
        assert_eq!(offsets.catalog_rva, Some(cat_rva));
        assert_eq!(offsets.catalog_len, Some(cat_len));
        let icons = offsets.icons.expect("should resolve icons");
        assert_eq!(icons.anchor_accessibility, 1);
        assert_eq!(icons.anchor_logout, 4);
        assert_eq!(icons.anchor_appearance, 5);
        assert_eq!(icons.paintbrush_thin, 6);
        assert_eq!(icons.puzzle_piece, 7);
        assert_eq!(icons.sparkles, 8);
    }

    #[test]
    fn scans_synthetic_out_of_line_push_direct_and_thunk() {
        for use_thunk in [false, true] {
            let (img, push_rva, drop_rva, cat_rva, cat_len) =
                build_synthetic_out_of_line_pe64(use_thunk, SIDEBAR_ENTRY_SIZE);
            let offsets = scan_pe64(&img).expect("should scan out-of-line PE64");
            assert_eq!(offsets.hook_kind(), "out_of_line_push");
            assert_eq!(offsets.primary_hook_rva(), push_rva);
            match offsets.hook {
                SidebarHookSpec::OutOfLinePush {
                    push_rva: got_push,
                    prologue,
                } => {
                    assert_eq!(got_push, push_rva);
                    assert_eq!(prologue.len(), 15);
                }
                other => panic!("expected OutOfLinePush, got {other:?}"),
            }
            assert_eq!(offsets.drop_rva, Some(drop_rva));
            assert_eq!(offsets.drop_head.as_ref().map(Vec::len), Some(16));
            assert_eq!(offsets.catalog_rva, Some(cat_rva));
            assert_eq!(offsets.catalog_len, Some(cat_len));
            assert!(offsets.icons.is_some());
        }
    }

    #[test]
    fn rejects_wrong_stride_for_both_modes() {
        let (inlined_bad, ..) = build_synthetic_inlined_pe64(0xB0);
        assert!(scan_pe64(&inlined_bad).is_none());

        let (ool_bad, ..) = build_synthetic_out_of_line_pe64(false, 0xB0);
        assert!(scan_pe64(&ool_bad).is_none());
    }

    #[test]
    fn resolves_dynamic_icons_and_rejects_malformed_catalog() {
        let ok = b"prefix A Accessibility Achievements Activities DoorExit PaintPalette PaintbrushThin PuzzlePiece Sparkles\0";
        let icons = parse_icon_catalog(ok).expect("valid icon catalog");
        assert_eq!(icons.anchor_accessibility, 1);
        assert_eq!(icons.anchor_logout, 4);
        assert_eq!(icons.anchor_appearance, 5);
        assert_eq!(icons.paintbrush_thin, 6);
        assert_eq!(icons.puzzle_piece, 7);
        assert_eq!(icons.sparkles, 8);

        let missing = b"A Accessibility Achievements Activities DoorExit\0";
        assert!(parse_icon_catalog(missing).is_none());
    }

    #[test]
    fn rejects_invalid_binary() {
        assert!(scan_pe64(b"not a pe file").is_none());
        assert!(scan_pe64(&[0u8; 128]).is_none());
    }
}
