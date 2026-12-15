#!/usr/bin/env python3
"""
Voxcord Phase 0 / Exp 0.4 Read-Only Mach-O ARM64 Sigscan Prototype.

Dynamically parses a stripped Discord Phoenix macOS ARM64 Mach-O binary
without hardcoded addresses, resolves key theming and protocol anchors,
asserts exact uniqueness (matches == 1), and prints an offsets.json-style report.

Strictly read-only: never modifies or redistributes any Discord binary data.
"""
import argparse
import array
import hashlib
import json
import mmap
import os
import struct
import sys


MH_MAGIC_64 = 0xFEEDFACF
LC_SEGMENT_64 = 0x19


def parse_macho_sections(buf):
    """Parse 64-bit Mach-O segments and sections dynamically."""
    magic, cputype, cpusubtype, filetype, ncmds, sizeofcmds, flags, _ = struct.unpack_from("<IIIIIIII", buf, 0)
    if magic != MH_MAGIC_64:
        raise ValueError(f"Unsupported Mach-O magic: {hex(magic)}")

    segments = {}
    sections = {}
    off = 32
    for _ in range(ncmds):
        cmd, cmdsize = struct.unpack_from("<II", buf, off)
        if cmd == LC_SEGMENT_64:
            segname_b, vmaddr, vmsize, fileoff, filesize, maxprot, initprot, nsects, segflags = struct.unpack_from(
                "<16sQQQQIIII", buf, off + 8
            )
            segname = segname_b.split(b"\x00", 1)[0].decode("ascii", errors="replace")
            segments[segname] = {
                "vmaddr": vmaddr,
                "vmsize": vmsize,
                "fileoff": fileoff,
                "filesize": filesize,
                "initprot": initprot,
            }
            sect_off = off + 72
            for _ in range(nsects):
                sectname_b, s_segname_b, addr, size, foff, align, reloff, nreloc, sflags, r1, r2, r3 = (
                    struct.unpack_from("<16s16sQQIIIIIIII", buf, sect_off)
                )
                sectname = sectname_b.split(b"\x00", 1)[0].decode("ascii", errors="replace")
                s_segname = s_segname_b.split(b"\x00", 1)[0].decode("ascii", errors="replace")
                sections[(s_segname, sectname)] = {
                    "addr": addr,
                    "size": size,
                    "offset": foff,
                }
                sect_off += 80
        off += cmdsize
    return segments, sections


def decode_adrp(insn, pc):
    """Decode ARM64 ADRP instruction -> (rd, target_page) or None."""
    if (insn & 0x9F000000) != 0x90000000:
        return None
    rd = insn & 0x1F
    immlo = (insn >> 29) & 0x3
    immhi = (insn >> 5) & 0x7FFFF
    imm = (immhi << 2) | immlo
    if imm & (1 << 20):
        imm -= 1 << 21
    page = (pc & ~0xFFF) + (imm << 12)
    return rd, page


def decode_add_imm12(insn):
    """Decode ARM64 64-bit ADD Xd, Xn, #imm12 (shift=0) -> (rd, rn, imm12) or None."""
    if (insn & 0xFFC00000) != 0x91000000:
        return None
    return (insn & 0x1F), ((insn >> 5) & 0x1F), ((insn >> 10) & 0xFFF)


def find_mana_json_catalog(data, text_base):
    """Locate embedded Mana theme JSON catalog and extract metadata (counts only)."""
    marker = b'"midnight"'
    pos = data.find(marker)
    if pos == -1:
        return None
    win_start = max(0, pos - 200_000)
    win_end = min(len(data), pos + 300_000)
    chunk = data[win_start:win_end].decode("utf-8", errors="ignore")
    t_idx = chunk.find('"themes"')
    if t_idx == -1:
        return None
    brace = chunk.rfind("{", 0, t_idx)
    obj, end_idx = json.JSONDecoder().raw_decode(chunk, brace)
    themes = obj.get("themes", [])
    if not themes:
        return None
    file_off = win_start + brace
    token_counts = sorted({len(th.get("colors", {})) for th in themes})
    return {
        "rva": file_off,
        "va": text_base + file_off,
        "byte_size": end_idx - brace,
        "theme_count": len(themes),
        "theme_ids": [th.get("id") for th in themes],
        "token_counts": token_counts,
    }


def scan_mana_theme_getter(text_insns, text_va, data_seg, expected_theme_count, expected_token_count):
    """
    Find the Mana theme table getter via structural ARM64 pattern:
      ADRP x8, <oncelock_page>
      ADD  x8, x8, #<lo>
      LDAPR x8, [x8]               ; 0xF8BFC108
      ADRP x20, <table_page>
      ADD  x20, x20, #<lo>
      CBNZ x8, <lazy_init>
      AND  x8, x19, #0xff          ; 0x92401E68
      MOVZ w9, #<stride>
      UMADDL x0, w8, w9, x20       ; 0x9BA95100
    """
    matches = []
    # Anchor on the exact UMADDL x0, w8, w9, x20 instruction (0x9BA95100) preceded by AND x8, x19, #0xff (0x92401E68)
    # Note: we search structurally by opcode family so register reallocation can be relaxed later if needed.
    n = len(text_insns)
    data_start = data_seg["vmaddr"]
    data_end = data_start + data_seg["vmsize"]

    for i in range(6, n - 2):
        # UMADDL x0, w8, w9, x20 -> opcode bits (insn & 0xFFE0FC00) == 0x9BA00000
        insn_umaddl = text_insns[i]
        if (insn_umaddl & 0xFFE08000) != 0x9BA00000:
            continue
        # Preceding instruction: MOVZ w<rm>, #stride (32-bit MOVZ: (insn & 0xFFE00000) == 0x52800000)
        insn_mov = text_insns[i - 1]
        if (insn_mov & 0xFFE00000) != 0x52800000:
            continue
        stride = (insn_mov >> 5) & 0xFFFF
        # Expect stride >= expected_token_count * 4 and <= expected_token_count * 4 + 512
        min_stride = expected_token_count * 4
        if not (min_stride <= stride <= min_stride + 512):
            continue
        # Preceding instruction: AND x?, x?, #0xff ((insn & 0xFFC0FC00) == 0x92401C00)
        if (text_insns[i - 2] & 0xFFC0FC00) != 0x92401C00:
            continue
        # Look back for ADRP+ADD table base and ADRP+ADD+LDAPR OnceLock
        pc_table_adrp = text_va + (i - 5) * 4
        adrp_tbl = decode_adrp(text_insns[i - 5], pc_table_adrp)
        add_tbl = decode_add_imm12(text_insns[i - 4])
        if not adrp_tbl or not add_tbl or adrp_tbl[0] != add_tbl[1]:
            continue
        table_va = adrp_tbl[1] + add_tbl[2]
        if not (data_start <= table_va < data_end):
            continue

        pc_lock_adrp = text_va + (i - 8) * 4
        adrp_lock = decode_adrp(text_insns[i - 8], pc_lock_adrp)
        add_lock = decode_add_imm12(text_insns[i - 7])
        if not adrp_lock or not add_lock or adrp_lock[0] != add_lock[1]:
            continue
        lock_va = adrp_lock[1] + add_lock[2]
        if lock_va - table_va != stride * expected_theme_count:
            continue

        # Walk back a few instructions to function prologue (STP x20, x19, [sp, #-0x20]!)
        fn_va = text_va + (i - 12) * 4
        # Check whether the immediately preceding tiny wrapper does `BL fn_va; ADD x0, x0, #<colors_off>`
        colors_off = None
        colors_getter_va = None
        if i >= 18:
            add_c = decode_add_imm12(text_insns[i - 15])
            if add_c and add_c[0] == 0 and add_c[1] == 0 and 0 < add_c[2] <= 0x200:
                colors_off = add_c[2]
                colors_getter_va = text_va + (i - 18) * 4

        matches.append({
            "getter_fn_va": fn_va,
            "colors_getter_fn_va": colors_getter_va,
            "table_rw_va": table_va,
            "oncelock_va": lock_va,
            "theme_stride": stride,
            "colors_field_offset": colors_off,
        })
    return matches


def scan_adrp_add_xrefs(text_insns, text_va, target_vas):
    """Find ARM64 ADRP+ADD XRefs to a set of target VAs."""
    by_page = {}
    for name, va in target_vas.items():
        page = va & ~0xFFF
        by_page.setdefault(page, []).append((name, va, va & 0xFFF))

    results = {name: [] for name in target_vas}
    n = len(text_insns)
    for i in range(n - 1):
        insn = text_insns[i]
        if (insn & 0x9F000000) != 0x90000000:
            continue
        pc = text_va + i * 4
        immlo = (insn >> 29) & 0x3
        immhi = (insn >> 5) & 0x7FFFF
        imm = (immhi << 2) | immlo
        if imm & (1 << 20):
            imm -= 1 << 21
        page = (pc & ~0xFFF) + (imm << 12)
        cands = by_page.get(page)
        if not cands:
            continue
        rd = insn & 0x1F
        lim = min(i + 8, n)
        for j in range(i + 1, lim):
            ins2 = text_insns[j]
            if (ins2 & 0xFFC00000) == 0x91000000:
                rn = (ins2 >> 5) & 0x1F
                if rn != rd:
                    continue
                imm12 = (ins2 >> 10) & 0xFFF
                for name, va, lo in cands:
                    if imm12 == lo:
                        results[name].append(pc)
    return results


def find_chained_fixup_ptrs(data, dc_sect, file_offsets):
    """Locate 64-bit dyld chained-fixup pointers in __DATA_CONST,__const matching low-36-bit file offsets."""
    qwords = array.array("Q")
    start = dc_sect["offset"]
    qwords.frombytes(data[start:start + dc_sect["size"]])
    wanted = {off: name for name, off in file_offsets.items()}
    hits = {name: [] for name in file_offsets}
    dc_va = dc_sect["addr"]
    for i, q in enumerate(qwords):
        t = q & 0xFFFFFFFFF
        name = wanted.get(t)
        if name is not None:
            hits[name].append(dc_va + i * 8)
    return hits


def main():
    ap = argparse.ArgumentParser(description="Voxcord Mach-O ARM64 read-only sigscan prototype")
    ap.add_argument("binary", help="Path to Discord Phoenix macOS ARM64 executable")
    args = ap.parse_args()

    sha256 = hashlib.sha256()
    with open(args.binary, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            sha256.update(chunk)

    with open(args.binary, "rb") as f:
        mm = mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ)
        segments, sections = parse_macho_sections(mm)
        text_base = segments["__TEXT"]["vmaddr"]
        text_sect = sections[("__TEXT", "__text")]
        dc_sect = sections[("__DATA_CONST", "__const")]
        data_seg = segments["__DATA"]

        # 1. Embedded Mana JSON catalog
        mana_json = find_mana_json_catalog(mm, text_base)
        assert mana_json is not None, "Failed to locate embedded Mana theme JSON catalog"
        assert len(mana_json["token_counts"]) == 1, f"Inconsistent token counts: {mana_json['token_counts']}"
        token_count = mana_json["token_counts"][0]

        # Load __TEXT,__text instructions into uint32 array for fast scanning
        text_insns = array.array("I")
        text_insns.frombytes(mm[text_sect["offset"]:text_sect["offset"] + text_sect["size"]])

        # 2. Target A: Mana writable theme table + getter
        mana_matches = scan_mana_theme_getter(
            text_insns, text_sect["addr"], data_seg, mana_json["theme_count"], token_count
        )
        assert len(mana_matches) == 1, f"Expected 1 Mana theme getter match, found {len(mana_matches)}"
        mana = mana_matches[0]

        # 3. Target B (Gateway fallback) & Target C (Settings) string anchors
        gw_anchor = b"gateway: zstd-stream failed; reconnecting with zlib-stream"
        gw_off = mm.find(gw_anchor)
        assert gw_off != -1 and mm.find(gw_anchor, gw_off + 1) == -1, "Gateway anchor not unique"

        settings_anchor = b"external/+desktop_crates+ld_desktop_src/misc/incubator/libdiscord/desktop/discord-desktop-user-settings/src/nav/settings/user/appearance.rs"
        st_off = mm.find(settings_anchor)
        assert st_off != -1 and mm.find(settings_anchor, st_off + 1) == -1, "Settings anchor not unique"

        dc_hits = find_chained_fixup_ptrs(mm, dc_sect, {"settings_appearance_loc": st_off})
        xref_targets = {"gateway_zstd_fallback": text_base + gw_off}
        for idx, loc_va in enumerate(dc_hits["settings_appearance_loc"]):
            xref_targets[f"settings_appearance_loc_{idx}"] = loc_va

        xrefs = scan_adrp_add_xrefs(text_insns, text_sect["addr"], xref_targets)
        assert len(xrefs["gateway_zstd_fallback"]) == 1, f"Expected 1 Gateway XRef, got {xrefs['gateway_zstd_fallback']}"

        report = {
            "platform": "macos-arm64",
            "binary_sha256": sha256.hexdigest(),
            "text_base": hex(text_base),
            "targets": {
                "mana_themes_catalog": {
                    "rva": hex(mana_json["rva"]),
                    "byte_size": mana_json["byte_size"],
                    "theme_count": mana_json["theme_count"],
                    "theme_ids": mana_json["theme_ids"],
                    "tokens_per_theme": token_count,
                    "matches": 1,
                },
                "mana_themes_table_rw": {
                    "table_rva": hex(mana["table_rw_va"] - text_base),
                    "oncelock_rva": hex(mana["oncelock_va"] - text_base),
                    "getter_fn_rva": hex(mana["getter_fn_va"] - text_base),
                    "colors_getter_fn_rva": hex(mana["colors_getter_fn_va"] - text_base) if mana["colors_getter_fn_va"] else None,
                    "theme_stride_bytes": mana["theme_stride"],
                    "colors_field_offset": hex(mana["colors_field_offset"]) if mana["colors_field_offset"] is not None else None,
                    "color_format": "packed_rgba_u32_0xRRGGBBAA",
                    "segment_writable": bool(data_seg["initprot"] & 0x2),
                    "matches": len(mana_matches),
                },
                "gateway_transport_zstd_fallback": {
                    "xref_rva": hex(xrefs["gateway_zstd_fallback"][0] - text_base),
                    "matches": len(xrefs["gateway_zstd_fallback"]),
                },
                "settings_appearance_nav": {
                    "location_ptrs_rva": [hex(v - text_base) for v in dc_hits["settings_appearance_loc"]],
                    "code_xrefs_rva": [
                        hex(pc - text_base)
                        for k, pcs in xrefs.items()
                        if k.startswith("settings_appearance_loc_")
                        for pc in pcs
                    ],
                },
            },
        }
        print(json.dumps(report, indent=2))
        mm.close()


if __name__ == "__main__":
    main()
