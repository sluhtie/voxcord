//! Live Windows x64 `Vec<SidebarListEntry>::push` detour and GPUI sidebar entry injection.
//!
//! 1:1 parity with `native/macos/voxcord_settings.m`:
//! - Verifies exact 15-byte x86-64 prologue before installing a 14-byte `FF 25 00 00 00 00 <abs64>`
//!   detour + executable trampoline.
//! - Injects the native `"Voxcord"` category (`Voxcord`, `Plugins`, `Themes`) above `"Log Out"`.
//! - Uses zero-allocation inline `SharedString`s and a zero-sized `Box<dyn Fn>` static vtable with
//!   `vtable[0] == NULL` (skips indirect CFG drop) and `size == 0` (skips dealloc).
//! - Clears `is_selected` on plain `tag == 0` rows and collapses `tag == 5` expanded groups while
//!   a Voxcord settings tab is active to prevent double highlights.

#![cfg(windows)]

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU16, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use windows::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows::Win32::System::Memory::{
    VirtualAlloc, VirtualProtect, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS, PAGE_READWRITE,
};
use windows::Win32::System::Threading::GetCurrentProcess;

use crate::log_line;
use crate::panel;
use crate::pe_scan::{EXPECTED_DROP_PROLOGUE, EXPECTED_PUSH_PROLOGUE};

/// GPUI `SidebarListEntry` (0xA8 = 168 bytes), identical layout to macOS Phoenix 2.0.101321.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SidebarEntry {
    pub raw: [u8; 168],
}

const _: () = assert!(std::mem::size_of::<SidebarEntry>() == 168);

type PushEntryFn = unsafe extern "C" fn(*mut c_void, *mut SidebarEntry);
type DropEntryFn = unsafe extern "C" fn(*mut SidebarEntry);

const VOX_ICON_SPARKLES: u16 = 0x23f;
const VOX_ICON_PUZZLE_PIECE: u16 = 0x1fa;
const VOX_ICON_PAINTBRUSH_THIN: u16 = 0x1b3;

static ORIG_PUSH_ENTRY: AtomicUsize = AtomicUsize::new(0);
static DROP_ENTRY: AtomicUsize = AtomicUsize::new(0);

static ACTIVE_VOXCORD_TAB: AtomicI32 = AtomicI32::new(0); // 0=none, 1=overview, 2=plugins, 3=themes
static LAST_VOXCORD_CLICK_MS: AtomicI64 = AtomicI64::new(0);
static BORROWED_ICON: AtomicU16 = AtomicU16::new(0xa2);
static ICON_ANCHORS_OK: AtomicI32 = AtomicI32::new(0); // bit0: Appearance=0x1ae, bit1: Accessibility=0x001
static ICON_ANCHOR_BAD: AtomicBool = AtomicBool::new(false);
static LOGGED_INJECT: AtomicBool = AtomicBool::new(false);
static LOGGED_GROUP_COLLAPSE: AtomicBool = AtomicBool::new(false);

thread_local! {
    static IN_HOOK: Cell<bool> = const { Cell::new(false) };
}

#[repr(C)]
struct VoxcordClickCtx {
    tab_id: i32,
}

static CLICK_CTXS: [VoxcordClickCtx; 3] = [
    VoxcordClickCtx { tab_id: 1 },
    VoxcordClickCtx { tab_id: 2 },
    VoxcordClickCtx { tab_id: 3 },
];

#[repr(C)]
struct FnVtable {
    drop_fn: *const c_void,
    size: usize,
    align: usize,
    call_once: unsafe extern "C" fn(*mut c_void),
    call_mut: unsafe extern "C" fn(*mut c_void),
    call: unsafe extern "C" fn(*mut c_void),
}

// SAFETY: Immutable static vtable containing only static function pointers and constants.
unsafe impl Sync for FnVtable {}

// Rust `dyn Fn` vtable: [drop_in_place (NULL => skips CFG drop), size (0 => no dealloc), align, call_once, call_mut, call]
static CLICK_VTABLE: FnVtable = FnVtable {
    drop_fn: ptr::null(),
    size: 0,
    align: 8,
    call_once: voxcord_row_clicked,
    call_mut: voxcord_row_clicked,
    call: voxcord_row_clicked,
};

static NOOP_VTABLE: FnVtable = FnVtable {
    drop_fn: ptr::null(),
    size: 0,
    align: 8,
    call_once: voxcord_call_noop,
    call_mut: voxcord_call_noop,
    call: voxcord_call_noop,
};

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn active_tab() -> i32 {
    ACTIVE_VOXCORD_TAB.load(Ordering::SeqCst)
}

pub fn set_active_tab(tab: i32) {
    ACTIVE_VOXCORD_TAB.store(tab, Ordering::SeqCst);
}

pub fn last_voxcord_click_ms() -> i64 {
    LAST_VOXCORD_CLICK_MS.load(Ordering::SeqCst)
}

fn make_inline_shared_string(ascii: &str) -> [u8; 24] {
    let mut s = [0u8; 24];
    let bytes = ascii.as_bytes();
    let len = bytes.len().min(23);
    s[0] = len as u8;
    s[1..1 + len].copy_from_slice(&bytes[..len]);
    s
}

unsafe fn shared_string_equals(ss: &[u8], lit: &str) -> bool {
    if ss.len() < 24 {
        return false;
    }
    let lit_bytes = lit.as_bytes();
    let tag = ss[0];
    if tag <= 23 {
        return (tag as usize) == lit_bytes.len() && &ss[1..1 + lit_bytes.len()] == lit_bytes;
    }
    if tag == 24 {
        let ptr_val = usize::from_le_bytes(ss[8..16].try_into().unwrap_or([0; 8])) as *const u8;
        let len_val = usize::from_le_bytes(ss[16..24].try_into().unwrap_or([0; 8]));
        if !ptr_val.is_null() && len_val == lit_bytes.len() {
            let slice = std::slice::from_raw_parts(ptr_val, len_val);
            return slice == lit_bytes;
        }
    }
    false
}

fn make_separator_entry() -> SidebarEntry {
    let mut e = SidebarEntry { raw: [0u8; 168] };
    e.raw[0..4].copy_from_slice(&7u32.to_le_bytes());
    e
}

fn make_heading_entry(title: &str) -> SidebarEntry {
    let mut e = SidebarEntry { raw: [0u8; 168] };
    e.raw[0..4].copy_from_slice(&2u32.to_le_bytes());
    let ss = make_inline_shared_string(title);
    e.raw[8..32].copy_from_slice(&ss);
    e
}

fn make_voxcord_row(
    logout_template: &SidebarEntry,
    id_str: &str,
    label_str: &str,
    tab_id: i32,
    icon: u16,
) -> SidebarEntry {
    let mut e = *logout_template;

    // tag = 0 (clickable row)
    e.raw[0..4].copy_from_slice(&0u32.to_le_bytes());

    // id (+0x08..+0x20), label (+0x20..+0x38)
    e.raw[0x08..0x20].copy_from_slice(&make_inline_shared_string(id_str));
    e.raw[0x20..0x38].copy_from_slice(&make_inline_shared_string(label_str));

    // badge (+0x38..+0x50) = None (0xff)
    e.raw[0x38..0x50].fill(0);
    e.raw[0x38] = 0xff;

    // Box<dyn Fn> { data_ptr, vtable_ptr } at +0x50, +0x58
    let ctx_idx = (tab_id - 1).clamp(0, 2) as usize;
    let data_ptr = (&CLICK_CTXS[ctx_idx] as *const VoxcordClickCtx) as usize;
    let vtable_ptr = (&CLICK_VTABLE as *const FnVtable) as usize;
    e.raw[0x50..0x58].copy_from_slice(&data_ptr.to_le_bytes());
    e.raw[0x58..0x60].copy_from_slice(&vtable_ptr.to_le_bytes());

    // icon (+0xa0), is_selected (+0xa2), is_danger (+0xa3)
    e.raw[0xa0..0xa2].copy_from_slice(&icon.to_le_bytes());
    e.raw[0xa2] = if active_tab() == tab_id { 1 } else { 0 };
    e.raw[0xa3] = 0;

    e
}

unsafe extern "C" fn voxcord_call_noop(_self_ptr: *mut c_void) {}

unsafe extern "C" fn voxcord_row_clicked(self_ptr: *mut c_void) {
    let tab = if !self_ptr.is_null() {
        (*(self_ptr as *const VoxcordClickCtx)).tab_id
    } else {
        1
    };
    LAST_VOXCORD_CLICK_MS.store(now_ms(), Ordering::SeqCst);
    ACTIVE_VOXCORD_TAB.store(tab, Ordering::SeqCst);

    log_line(&format!("clicked Voxcord sidebar item (tab={tab})"));
    panel::show_tab(tab);
    panel::schedule_nudge();
}

#[inline]
unsafe fn call_orig_push(vec: *mut c_void, entry: *mut SidebarEntry) {
    let addr = ORIG_PUSH_ENTRY.load(Ordering::Acquire);
    if addr != 0 {
        let f: PushEntryFn = std::mem::transmute(addr);
        f(vec, entry);
    }
}

unsafe extern "C" fn hook_push_entry(vec: *mut c_void, entry: *mut SidebarEntry) {
    let already_in = IN_HOOK.with(Cell::get);
    if already_in || entry.is_null() {
        call_orig_push(vec, entry);
        return;
    }

    let ent = &mut *entry;
    let tag = u32::from_le_bytes(ent.raw[0..4].try_into().unwrap_or([0; 4]));
    let cur_tab = active_tab();

    // Double-highlight fix: plain rows (tag 0) simply clear `is_selected`.
    if cur_tab != 0 && tag == 0 {
        ent.raw[0xa2] = 0;
    }

    // Expanded selected group with sub-pages (tag 5): collapse into its own unselected header row
    // and dispose of the group using Discord's own `drop_in_place::<SidebarListEntry>`.
    let drop_addr = DROP_ENTRY.load(Ordering::Acquire);
    if cur_tab != 0 && tag == 5 && drop_addr != 0 {
        let header_ptr = usize::from_le_bytes(ent.raw[0x50..0x58].try_into().unwrap_or([0; 8]))
            as *mut SidebarEntry;
        if !header_ptr.is_null() {
            let header = &mut *header_ptr;
            let header_tag = u32::from_le_bytes(header.raw[0..4].try_into().unwrap_or([0xFF; 4]));
            let header_vtable =
                usize::from_le_bytes(header.raw[0x58..0x60].try_into().unwrap_or([0; 8]));
            if header_tag <= 1 && header_vtable != 0 {
                // Move header row out of its Box.
                let mut row = *header;
                row.raw[0xa2] = 0; // is_selected = false

                // Leave a resource-free placeholder behind so dropping the group can't double-free.
                let empty = make_inline_shared_string("");
                header.raw[0x08..0x20].copy_from_slice(&empty);
                header.raw[0x20..0x38].copy_from_slice(&empty);
                header.raw[0x38..0x50].fill(0);
                header.raw[0x38] = 0xff; // badge = None
                let noop_data = (&CLICK_CTXS[0] as *const VoxcordClickCtx) as usize;
                let noop_vtable = (&NOOP_VTABLE as *const FnVtable) as usize;
                header.raw[0x50..0x58].copy_from_slice(&noop_data.to_le_bytes());
                header.raw[0x58..0x60].copy_from_slice(&noop_vtable.to_le_bytes());
                header.raw[0x70..0x78].fill(0); // Option<..> = None

                call_orig_push(vec, &mut row);
                let drop_fn: DropEntryFn = std::mem::transmute(drop_addr);
                drop_fn(entry);

                if !LOGGED_GROUP_COLLAPSE.swap(true, Ordering::Relaxed) {
                    log_line(
                        "collapsed Discord's selected settings group while a Voxcord page is shown",
                    );
                }
                return;
            }
        }
    }

    // Verify icon enum numbering against anchor rows of the running build.
    if tag == 0 || tag == 5 {
        let id_off = if tag == 5 { 0x38 } else { 0x08 };
        let row_id = &ent.raw[id_off..id_off + 24];
        let anchor_icon = u16::from_le_bytes([ent.raw[0xa0], ent.raw[0xa1]]);
        if shared_string_equals(row_id, "us-Appearance") {
            if anchor_icon == 0x1ae {
                ICON_ANCHORS_OK.fetch_or(1, Ordering::Relaxed);
            } else {
                ICON_ANCHOR_BAD.store(true, Ordering::Relaxed);
            }
        } else if shared_string_equals(row_id, "us-Accessibility") {
            if anchor_icon == 0x001 {
                ICON_ANCHORS_OK.fetch_or(2, Ordering::Relaxed);
            } else {
                ICON_ANCHOR_BAD.store(true, Ordering::Relaxed);
            }
        }
    }

    if tag == 0 {
        if !shared_string_equals(&ent.raw[0x08..0x20], "us-logout") {
            let row_icon = u16::from_le_bytes([ent.raw[0xa0], ent.raw[0xa1]]);
            if row_icon != 0 {
                let _ = BORROWED_ICON.compare_exchange(
                    0xa2,
                    row_icon,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                );
            }
            call_orig_push(vec, entry);
            return;
        }

        // Warm-start the WebView2 panel STA thread on first Settings open (safely outside DllMain).
        panel::ensure_started();

        // Inject native Voxcord category directly above "Log Out".
        IN_HOOK.with(|f| f.set(true));
        let borrowed = BORROWED_ICON.load(Ordering::Relaxed);
        let own_icons = ICON_ANCHORS_OK.load(Ordering::Relaxed) == 3
            && !ICON_ANCHOR_BAD.load(Ordering::Relaxed);

        let mut sep1 = make_separator_entry();
        let mut hdr = make_heading_entry("Voxcord");
        let mut row1 = make_voxcord_row(
            ent,
            "voxcord-overview",
            "Voxcord",
            1,
            if own_icons {
                VOX_ICON_SPARKLES
            } else {
                borrowed
            },
        );
        let mut row2 = make_voxcord_row(
            ent,
            "voxcord-plugins",
            "Plugins",
            2,
            if own_icons {
                VOX_ICON_PUZZLE_PIECE
            } else {
                borrowed
            },
        );
        let mut row3 = make_voxcord_row(
            ent,
            "voxcord-themes",
            "Themes",
            3,
            if own_icons {
                VOX_ICON_PAINTBRUSH_THIN
            } else {
                borrowed
            },
        );
        let mut sep2 = make_separator_entry();

        call_orig_push(vec, &mut sep1);
        call_orig_push(vec, &mut hdr);
        call_orig_push(vec, &mut row1);
        call_orig_push(vec, &mut row2);
        call_orig_push(vec, &mut row3);
        call_orig_push(vec, &mut sep2);
        IN_HOOK.with(|f| f.set(false));

        if !LOGGED_INJECT.swap(true, Ordering::Relaxed) {
            log_line(&format!(
                "injected native Voxcord category (Voxcord, Plugins, Themes) above Log Out (own_icons={own_icons})"
            ));
        }
    }

    call_orig_push(vec, entry);
}

/// Installs the x86-64 absolute detour at `image_base + push_rva` and verifies `drop_rva`.
///
/// # Safety
/// Must be invoked during `DLL_PROCESS_ATTACH` (while the main thread is suspended) with valid
/// RVAs for the loaded `Discord.exe` image.
pub unsafe fn install_push_hook(
    image_base: usize,
    push_rva: u64,
    drop_rva: Option<u64>,
) -> Result<()> {
    if image_base == 0 || push_rva == 0 {
        bail!("invalid image base or push RVA");
    }

    // Verify `drop_in_place::<SidebarListEntry>` prologue before enabling selected-group collapse.
    if let Some(drva) = drop_rva.filter(|&r| r != 0) {
        let drop_ptr = image_base
            .checked_add(drva as usize)
            .context("drop_rva pointer overflow")? as *const u8;
        let actual = std::slice::from_raw_parts(drop_ptr, EXPECTED_DROP_PROLOGUE.len());
        if actual == EXPECTED_DROP_PROLOGUE {
            DROP_ENTRY.store(drop_ptr as usize, Ordering::Release);
            log_line(&format!(
                "verified drop_in_place::<SidebarListEntry> at 0x{:x} (rva=0x{:x})",
                drop_ptr as usize, drva
            ));
        } else {
            log_line("entry drop fn prologue mismatch; selected-group collapse disabled");
        }
    } else {
        log_line("no drop_rva provided; selected-group collapse disabled");
    }

    let target = image_base
        .checked_add(push_rva as usize)
        .context("push_rva pointer overflow")? as *mut u8;

    let prologue = std::slice::from_raw_parts(target as *const u8, EXPECTED_PUSH_PROLOGUE.len());
    if prologue != EXPECTED_PUSH_PROLOGUE {
        bail!(
            "push prologue mismatch at 0x{:x} (got {:02x?}) — skipping hook safely",
            target as usize,
            &prologue[..8]
        );
    }

    // Allocate executable trampoline page: 15 relocated prologue bytes + 14-byte `FF 25 00 00 00 00 <abs64>`.
    let tramp = VirtualAlloc(None, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) as *mut u8;
    if tramp.is_null() {
        bail!("VirtualAlloc for trampoline failed");
    }

    ptr::copy_nonoverlapping(target as *const u8, tramp, EXPECTED_PUSH_PROLOGUE.len());
    let resume_addr = (target as usize + EXPECTED_PUSH_PROLOGUE.len()) as u64;
    let tramp_jmp = std::slice::from_raw_parts_mut(tramp.add(EXPECTED_PUSH_PROLOGUE.len()), 14);
    tramp_jmp[0..6].copy_from_slice(&[0xFF, 0x25, 0x00, 0x00, 0x00, 0x00]);
    tramp_jmp[6..14].copy_from_slice(&resume_addr.to_le_bytes());

    let mut old_tramp = PAGE_PROTECTION_FLAGS(0);
    VirtualProtect(
        tramp as *const c_void,
        4096,
        PAGE_EXECUTE_READ,
        &mut old_tramp,
    )
    .context("VirtualProtect(PAGE_EXECUTE_READ) on trampoline failed")?;
    let _ = FlushInstructionCache(GetCurrentProcess(), Some(tramp as *const c_void), 32);

    // Publish trampoline before patching target so any call immediately has a valid ORIG_PUSH_ENTRY.
    ORIG_PUSH_ENTRY.store(tramp as usize, Ordering::Release);

    // Patch target with 14-byte absolute jump + 1 NOP (exact 15-byte prologue replacement).
    let mut old_target = PAGE_PROTECTION_FLAGS(0);
    VirtualProtect(
        target as *const c_void,
        EXPECTED_PUSH_PROLOGUE.len(),
        PAGE_EXECUTE_READWRITE,
        &mut old_target,
    )
    .context("VirtualProtect(PAGE_EXECUTE_READWRITE) on target failed")?;

    let mut patch = [0x90u8; 15];
    let hook_addr = (hook_push_entry as *const () as usize) as u64;
    patch[0..6].copy_from_slice(&[0xFF, 0x25, 0x00, 0x00, 0x00, 0x00]);
    patch[6..14].copy_from_slice(&hook_addr.to_le_bytes());
    patch[14] = 0x90;
    ptr::copy_nonoverlapping(patch.as_ptr(), target, 15);

    let mut ignored = PAGE_PROTECTION_FLAGS(0);
    let _ = VirtualProtect(
        target as *const c_void,
        EXPECTED_PUSH_PROLOGUE.len(),
        old_target,
        &mut ignored,
    );
    let _ = FlushInstructionCache(GetCurrentProcess(), Some(target as *const c_void), 15);

    log_line(&format!(
        "installed live Settings sidebar push hook at 0x{:x} (rva=0x{:x}, tramp=0x{:x})",
        target as usize, push_rva, tramp as usize
    ));
    Ok(())
}
