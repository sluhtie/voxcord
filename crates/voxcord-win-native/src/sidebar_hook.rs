//! Live Windows x64 GPUI sidebar entry injection and double-highlight suppression.
//!
//! Supports both:
//! - `InlinedLogoutPush` (Phoenix `2.0.101652+`): replaces the LLVM-inlined `Vec<SidebarListEntry>::push`
//!   sequence directly after `build_logout_row` with a 29-to-31-byte self-contained stub calling
//!   `hook_inlined_logout_push`, which inspects/clears existing entries, pushes the `"Voxcord"`
//!   category + `logout_entry` using Discord's own `RawVec::grow_one`, and returns the new `Vec.len`.
//! - `OutOfLinePush` (Phoenix `2.0.101321`): installs a 14-byte absolute jump detour + executable
//!   trampoline on `Vec<SidebarListEntry>::push`.
//!
//! Zero hardcoded RVAs, prologue bytes, or icon enum discriminants: everything is driven by the
//! dynamically scanned `WinOffsets` and double-checked at runtime against anchor rows.

#![cfg(windows)]

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU16, AtomicUsize, Ordering};
use std::sync::OnceLock;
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
use crate::pe_scan::{ResolvedIcons, SidebarHookSpec, WinOffsets, SIDEBAR_ENTRY_SIZE};

/// GPUI `SidebarListEntry` (`0xA8` = 168 bytes).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct SidebarEntry {
    pub raw: [u8; SIDEBAR_ENTRY_SIZE as usize],
}

const _: () = assert!(std::mem::size_of::<SidebarEntry>() == 168);

type PushEntryFn = unsafe extern "C" fn(*mut c_void, *mut SidebarEntry);
type DropEntryFn = unsafe extern "C" fn(*mut SidebarEntry);
type GrowOneFn = unsafe extern "C" fn(*mut c_void);

struct InlinedHookRuntime {
    grow_one_addr: usize,
    vec_cap_off: isize,
    vec_ptr_off: isize,
    vec_len_off: isize,
}

static ORIG_PUSH_ENTRY: AtomicUsize = AtomicUsize::new(0);
static DROP_ENTRY: AtomicUsize = AtomicUsize::new(0);
static INLINED_RUNTIME: OnceLock<InlinedHookRuntime> = OnceLock::new();
static RESOLVED_ICONS: OnceLock<ResolvedIcons> = OnceLock::new();

static ACTIVE_VOXCORD_TAB: AtomicI32 = AtomicI32::new(0); // 0=none, 1=overview, 2=plugins, 3=themes
static LAST_VOXCORD_CLICK_MS: AtomicI64 = AtomicI64::new(0);
static BORROWED_ICON: AtomicU16 = AtomicU16::new(0xa2);
// bit0: us-Appearance matches anchor_appearance
// bit1: us-Accessibility matches anchor_accessibility
// bit2: us-logout matches anchor_logout
static ICON_ANCHORS_OK: AtomicI32 = AtomicI32::new(0);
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

/// Checks anchor rows (`us-Appearance`, `us-Accessibility`, `us-logout`) against the dynamically
/// resolved icon catalog and records a fallback borrowed icon from any valid row.
unsafe fn inspect_entry_icons(ent: &SidebarEntry) {
    let tag = u32::from_le_bytes(ent.raw[0..4].try_into().unwrap_or([0xFF; 4]));

    // Helper to check a `(id_slice, icon_u16)` pair against the resolved catalog anchors.
    let check_pair = |row_id: &[u8], icon: u16| {
        if let Some(icons) = RESOLVED_ICONS.get() {
            if shared_string_equals(row_id, "us-Appearance") {
                if icon == icons.anchor_appearance {
                    ICON_ANCHORS_OK.fetch_or(1, Ordering::Relaxed);
                } else {
                    ICON_ANCHOR_BAD.store(true, Ordering::Relaxed);
                }
            } else if shared_string_equals(row_id, "us-Accessibility") {
                if icon == icons.anchor_accessibility {
                    ICON_ANCHORS_OK.fetch_or(2, Ordering::Relaxed);
                } else {
                    ICON_ANCHOR_BAD.store(true, Ordering::Relaxed);
                }
            } else if shared_string_equals(row_id, "us-logout") {
                if icon == icons.anchor_logout {
                    ICON_ANCHORS_OK.fetch_or(4, Ordering::Relaxed);
                } else {
                    ICON_ANCHOR_BAD.store(true, Ordering::Relaxed);
                }
            }
        }
    };

    if tag == 0 {
        let row_id = &ent.raw[0x08..0x20];
        let row_icon = u16::from_le_bytes([ent.raw[0xa0], ent.raw[0xa1]]);
        check_pair(row_id, row_icon);
        if row_icon != 0 && !shared_string_equals(row_id, "us-logout") {
            let _ = BORROWED_ICON.compare_exchange(
                0xa2,
                row_icon,
                Ordering::Relaxed,
                Ordering::Relaxed,
            );
        }
    } else if tag == 5 {
        let row_id = &ent.raw[0x38..0x50];
        let mut row_icon = u16::from_le_bytes([ent.raw[0xa0], ent.raw[0xa1]]);
        // If expanded group stores its icon on the boxed header entry, read it from there.
        if row_icon == 0 {
            let header_ptr = usize::from_le_bytes(ent.raw[0x50..0x58].try_into().unwrap_or([0; 8]))
                as *const SidebarEntry;
            if !header_ptr.is_null() {
                let header = &*header_ptr;
                let htag = u32::from_le_bytes(header.raw[0..4].try_into().unwrap_or([0xFF; 4]));
                if htag <= 1 {
                    row_icon = u16::from_le_bytes([header.raw[0xa0], header.raw[0xa1]]);
                }
            }
        }
        check_pair(row_id, row_icon);
    }
}

fn choose_voxcord_icons() -> (bool, u16, u16, u16) {
    let borrowed = BORROWED_ICON.load(Ordering::Relaxed);
    if let Some(icons) = RESOLVED_ICONS.get() {
        let own_icons = ICON_ANCHORS_OK.load(Ordering::Relaxed) == 0b111
            && !ICON_ANCHOR_BAD.load(Ordering::Relaxed);
        if own_icons {
            return (
                true,
                icons.sparkles,
                icons.puzzle_piece,
                icons.paintbrush_thin,
            );
        }
    }
    (false, borrowed, borrowed, borrowed)
}

/// Attempts to extract the unselected header row from a `tag == 5` expanded group, leaving a
/// resource-free placeholder behind so `drop_in_place::<SidebarListEntry>` cannot double-free.
unsafe fn take_collapsed_group_header(ent: &mut SidebarEntry) -> Option<SidebarEntry> {
    let header_ptr =
        usize::from_le_bytes(ent.raw[0x50..0x58].try_into().unwrap_or([0; 8])) as *mut SidebarEntry;
    if header_ptr.is_null() {
        return None;
    }
    let header = &mut *header_ptr;
    let header_tag = u32::from_le_bytes(header.raw[0..4].try_into().unwrap_or([0xFF; 4]));
    let header_vtable = usize::from_le_bytes(header.raw[0x58..0x60].try_into().unwrap_or([0; 8]));
    if header_tag > 1 || header_vtable == 0 {
        return None;
    }

    let mut row = *header;
    row.raw[0xa2] = 0; // is_selected = false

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

    Some(row)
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

// ---------------------------------------------------------------------------
// Mode 1: Inlined logout push hook (Phoenix 2.0.101652+)
// ---------------------------------------------------------------------------

#[inline]
unsafe fn vec_read_usize(vec_ptr: *mut c_void, off: isize) -> usize {
    ptr::read((vec_ptr as *const u8).offset(off) as *const usize)
}

#[inline]
unsafe fn vec_write_usize(vec_ptr: *mut c_void, off: isize, val: usize) {
    ptr::write((vec_ptr as *mut u8).offset(off) as *mut usize, val);
}

unsafe fn push_entry_raw(
    vec_ptr: *mut c_void,
    cfg: &InlinedHookRuntime,
    entry: SidebarEntry,
) -> usize {
    let len = vec_read_usize(vec_ptr, cfg.vec_len_off);
    let cap = vec_read_usize(vec_ptr, cfg.vec_cap_off);
    if len == cap {
        let grow_fn: GrowOneFn = std::mem::transmute(cfg.grow_one_addr);
        grow_fn(vec_ptr);
    }
    // Always reload `ptr` after `grow_one` in case the backing allocation moved.
    let data_ptr = vec_read_usize(vec_ptr, cfg.vec_ptr_off) as *mut SidebarEntry;
    ptr::write(data_ptr.add(len), entry);
    let new_len = len + 1;
    vec_write_usize(vec_ptr, cfg.vec_len_off, new_len);
    new_len
}

unsafe fn hook_inlined_logout_push_inner(
    vec_ptr: *mut c_void,
    logout_entry: *mut SidebarEntry,
) -> usize {
    let Some(cfg) = INLINED_RUNTIME.get() else {
        return 0;
    };
    if vec_ptr.is_null() {
        return 0;
    }
    let cur_len = vec_read_usize(vec_ptr, cfg.vec_len_off);
    if logout_entry.is_null() {
        return cur_len;
    }

    let cur_tab = active_tab();
    let drop_addr = DROP_ENTRY.load(Ordering::Acquire);

    // 1. Inspect existing sidebar rows for icon anchors, and clear/collapse selection while a
    //    Voxcord settings tab is active so there is never a double highlight.
    let data_ptr = vec_read_usize(vec_ptr, cfg.vec_ptr_off) as *mut SidebarEntry;
    if !data_ptr.is_null() && cur_len > 0 {
        for i in 0..cur_len {
            let slot = &mut *data_ptr.add(i);
            inspect_entry_icons(slot);

            if cur_tab != 0 {
                let tag = u32::from_le_bytes(slot.raw[0..4].try_into().unwrap_or([0xFF; 4]));
                if tag == 0 {
                    slot.raw[0xa2] = 0;
                } else if tag == 5 && drop_addr != 0 {
                    if let Some(row) = take_collapsed_group_header(slot) {
                        let mut old_group = ptr::replace(slot as *mut SidebarEntry, row);
                        let drop_fn: DropEntryFn = std::mem::transmute(drop_addr);
                        drop_fn(&mut old_group);
                        if !LOGGED_GROUP_COLLAPSE.swap(true, Ordering::Relaxed) {
                            log_line(
                                "collapsed Discord's selected settings group while a Voxcord page is shown",
                            );
                        }
                    }
                }
            }
        }
    }

    let mut logout = *logout_entry;
    inspect_entry_icons(&logout);
    if cur_tab != 0 {
        logout.raw[0xa2] = 0;
    }

    // 2. Warm-start the WebView2 panel STA thread on first Settings open (safely outside DllMain).
    panel::ensure_started();

    // 3. Push native Voxcord category directly above "Log Out", then push `logout`.
    let (own_icons, icon_overview, icon_plugins, icon_themes) = choose_voxcord_icons();
    let sep1 = make_separator_entry();
    let hdr = make_heading_entry("Voxcord");
    let row1 = make_voxcord_row(&logout, "voxcord-overview", "Voxcord", 1, icon_overview);
    let row2 = make_voxcord_row(&logout, "voxcord-plugins", "Plugins", 2, icon_plugins);
    let row3 = make_voxcord_row(&logout, "voxcord-themes", "Themes", 3, icon_themes);
    let sep2 = make_separator_entry();

    let _ = push_entry_raw(vec_ptr, cfg, sep1);
    let _ = push_entry_raw(vec_ptr, cfg, hdr);
    let _ = push_entry_raw(vec_ptr, cfg, row1);
    let _ = push_entry_raw(vec_ptr, cfg, row2);
    let _ = push_entry_raw(vec_ptr, cfg, row3);
    let _ = push_entry_raw(vec_ptr, cfg, sep2);
    let final_len = push_entry_raw(vec_ptr, cfg, logout);

    if !LOGGED_INJECT.swap(true, Ordering::Relaxed) {
        log_line(&format!(
            "injected native Voxcord category (Voxcord, Plugins, Themes) above Log Out (mode=inlined, own_icons={own_icons})"
        ));
    }

    final_len
}

unsafe extern "C" fn hook_inlined_logout_push(
    vec_ptr: *mut c_void,
    logout_entry: *mut SidebarEntry,
) -> usize {
    match std::panic::catch_unwind(|| hook_inlined_logout_push_inner(vec_ptr, logout_entry)) {
        Ok(len) => len,
        Err(_) => {
            log_line("panic caught inside hook_inlined_logout_push");
            if let Some(cfg) = INLINED_RUNTIME.get() {
                if !vec_ptr.is_null() {
                    return vec_read_usize(vec_ptr, cfg.vec_len_off);
                }
            }
            0
        }
    }
}

// ---------------------------------------------------------------------------
// Mode 2: Out-of-line `Vec<SidebarListEntry>::push` detour (Phoenix 2.0.101321)
// ---------------------------------------------------------------------------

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

    inspect_entry_icons(ent);

    // Double-highlight fix: plain rows (tag 0) simply clear `is_selected`.
    if cur_tab != 0 && tag == 0 {
        ent.raw[0xa2] = 0;
    }

    // Expanded selected group with sub-pages (tag 5): collapse into its own unselected header row
    // and dispose of the group using Discord's own `drop_in_place::<SidebarListEntry>`.
    let drop_addr = DROP_ENTRY.load(Ordering::Acquire);
    if cur_tab != 0 && tag == 5 && drop_addr != 0 {
        if let Some(mut row) = take_collapsed_group_header(ent) {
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

    if tag == 0 && shared_string_equals(&ent.raw[0x08..0x20], "us-logout") {
        // Warm-start the WebView2 panel STA thread on first Settings open (safely outside DllMain).
        panel::ensure_started();

        // Inject native Voxcord category directly above "Log Out".
        IN_HOOK.with(|f| f.set(true));
        let (own_icons, icon_overview, icon_plugins, icon_themes) = choose_voxcord_icons();

        let mut sep1 = make_separator_entry();
        let mut hdr = make_heading_entry("Voxcord");
        let mut row1 = make_voxcord_row(ent, "voxcord-overview", "Voxcord", 1, icon_overview);
        let mut row2 = make_voxcord_row(ent, "voxcord-plugins", "Plugins", 2, icon_plugins);
        let mut row3 = make_voxcord_row(ent, "voxcord-themes", "Themes", 3, icon_themes);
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
                "injected native Voxcord category (Voxcord, Plugins, Themes) above Log Out (mode=out_of_line, own_icons={own_icons})"
            ));
        }
    }

    call_orig_push(vec, entry);
}

// ---------------------------------------------------------------------------
// Installation (supports both `InlinedLogoutPush` and `OutOfLinePush`)
// ---------------------------------------------------------------------------

fn emit_lea_reg_disp32(buf: &mut Vec<u8>, dst_reg: u8, base_reg: u8, disp: i32) {
    let rex = 0x48 | if base_reg >= 8 { 0x01 } else { 0x00 };
    let base_low = base_reg & 7;
    let modrm = 0x80 | ((dst_reg & 7) << 3) | base_low;
    buf.push(rex);
    buf.push(0x8D);
    buf.push(modrm);
    if base_low == 4 {
        // SIB byte for rsp / r12 (scale=0, index=none(4), base=4)
        buf.push(0x24);
    }
    buf.extend_from_slice(&disp.to_le_bytes());
}

fn emit_mov_reg_from_rax(buf: &mut Vec<u8>, dst_reg: u8) {
    if dst_reg == 0 {
        return; // already in rax
    }
    let rex = 0x48 | if dst_reg >= 8 { 0x01 } else { 0x00 };
    let modrm = 0xC0 | (dst_reg & 7);
    buf.push(rex);
    buf.push(0x89);
    buf.push(modrm);
}

/// Installs the live sidebar hook (`InlinedLogoutPush` or `OutOfLinePush`), publishes resolved
/// icon discriminants, and verifies `drop_in_place::<SidebarListEntry>`.
///
/// # Safety
/// Must be invoked during `DLL_PROCESS_ATTACH` (while the main thread is suspended) with valid
/// `WinOffsets` scanned from the loaded `Discord.exe` image.
pub unsafe fn install_sidebar_hook(image_base: usize, offsets: &WinOffsets) -> Result<()> {
    if image_base == 0 {
        bail!("invalid image base");
    }

    if let Some(icons) = offsets.icons.clone() {
        let _ = RESOLVED_ICONS.set(icons);
    }

    // Verify `drop_in_place::<SidebarListEntry>` head bytes before enabling selected-group collapse.
    if let (Some(drva), Some(drop_head)) = (
        offsets.drop_rva.filter(|&r| r != 0),
        offsets.drop_head.as_ref().filter(|h| h.len() >= 12),
    ) {
        let drop_ptr = image_base
            .checked_add(drva as usize)
            .context("drop_rva pointer overflow")? as *const u8;
        let actual = std::slice::from_raw_parts(drop_ptr, drop_head.len());
        if actual == drop_head.as_slice() {
            DROP_ENTRY.store(drop_ptr as usize, Ordering::Release);
            log_line(&format!(
                "verified drop_in_place::<SidebarListEntry> at 0x{:x} (rva=0x{:x})",
                drop_ptr as usize, drva
            ));
        } else {
            log_line("entry drop fn head bytes mismatch; selected-group collapse disabled");
        }
    } else {
        log_line("no drop_rva/drop_head provided; selected-group collapse disabled");
    }

    match &offsets.hook {
        SidebarHookSpec::InlinedLogoutPush {
            patch_rva,
            patch_len,
            expected_head,
            grow_one_rva,
            vec_base_reg,
            vec_disp,
            vec_cap_off,
            vec_ptr_off,
            vec_len_off,
            entry_base_reg,
            entry_disp,
            len_reg,
        } => {
            if *patch_rva == 0 || *grow_one_rva == 0 || *patch_len < 32 || expected_head.is_empty()
            {
                bail!("invalid InlinedLogoutPush parameters");
            }
            if *entry_base_reg == 1 && *vec_base_reg == 2 {
                bail!("unsupported register cycle for inlined push stub");
            }

            let target = image_base
                .checked_add(*patch_rva as usize)
                .context("patch_rva pointer overflow")? as *mut u8;
            let actual_head = std::slice::from_raw_parts(target as *const u8, expected_head.len());
            if actual_head != expected_head.as_slice() {
                bail!(
                    "inlined push head mismatch at 0x{:x} (got {:02x?}) — skipping hook safely",
                    target as usize,
                    &actual_head[..actual_head.len().min(8)]
                );
            }

            let grow_one_addr = image_base
                .checked_add(*grow_one_rva as usize)
                .context("grow_one_rva pointer overflow")?;
            let _ = INLINED_RUNTIME.set(InlinedHookRuntime {
                grow_one_addr,
                vec_cap_off: *vec_cap_off as isize,
                vec_ptr_off: *vec_ptr_off as isize,
                vec_len_off: *vec_len_off as isize,
            });

            // Build 29-to-31-byte self-contained in-place stub, NOP-padded to `patch_len`.
            let mut stub = Vec::with_capacity(*patch_len);
            if *entry_base_reg == 1 {
                emit_lea_reg_disp32(&mut stub, 2, *entry_base_reg, *entry_disp);
                emit_lea_reg_disp32(&mut stub, 1, *vec_base_reg, *vec_disp);
            } else {
                emit_lea_reg_disp32(&mut stub, 1, *vec_base_reg, *vec_disp);
                emit_lea_reg_disp32(&mut stub, 2, *entry_base_reg, *entry_disp);
            }
            let hook_addr = (hook_inlined_logout_push as *const () as usize) as u64;
            stub.extend_from_slice(&[0x48, 0xB8]); // mov rax, imm64
            stub.extend_from_slice(&hook_addr.to_le_bytes());
            stub.extend_from_slice(&[0xFF, 0xD0]); // call rax
            emit_mov_reg_from_rax(&mut stub, *len_reg);

            if stub.len() > *patch_len {
                bail!(
                    "inlined push stub ({} bytes) exceeds patch window ({} bytes)",
                    stub.len(),
                    patch_len
                );
            }
            stub.resize(*patch_len, 0x90);

            let mut old_prot = PAGE_PROTECTION_FLAGS(0);
            VirtualProtect(
                target as *const c_void,
                *patch_len,
                PAGE_EXECUTE_READWRITE,
                &mut old_prot,
            )
            .context("VirtualProtect(PAGE_EXECUTE_READWRITE) on inlined push failed")?;

            ptr::copy_nonoverlapping(stub.as_ptr(), target, stub.len());

            let mut ignored = PAGE_PROTECTION_FLAGS(0);
            let _ = VirtualProtect(target as *const c_void, *patch_len, old_prot, &mut ignored);
            let _ = FlushInstructionCache(
                GetCurrentProcess(),
                Some(target as *const c_void),
                *patch_len,
            );

            log_line(&format!(
                "installed live Settings sidebar hook (mode=inlined, addr=0x{:x}, rva=0x{:x}, patch_len={}, grow_one_rva=0x{:x})",
                target as usize, patch_rva, patch_len, grow_one_rva
            ));
            Ok(())
        }
        SidebarHookSpec::OutOfLinePush { push_rva, prologue } => {
            if *push_rva == 0 || prologue.len() < 14 {
                bail!("invalid OutOfLinePush parameters");
            }

            let target = image_base
                .checked_add(*push_rva as usize)
                .context("push_rva pointer overflow")? as *mut u8;
            let actual = std::slice::from_raw_parts(target as *const u8, prologue.len());
            if actual != prologue.as_slice() {
                bail!(
                    "push prologue mismatch at 0x{:x} (got {:02x?}) — skipping hook safely",
                    target as usize,
                    &actual[..actual.len().min(8)]
                );
            }

            // Allocate executable trampoline page: relocated prologue + 14-byte `FF 25 00 00 00 00 <abs64>`.
            let tramp =
                VirtualAlloc(None, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) as *mut u8;
            if tramp.is_null() {
                bail!("VirtualAlloc for trampoline failed");
            }

            ptr::copy_nonoverlapping(target as *const u8, tramp, prologue.len());
            let resume_addr = (target as usize + prologue.len()) as u64;
            let tramp_jmp = std::slice::from_raw_parts_mut(tramp.add(prologue.len()), 14);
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
            let _ = FlushInstructionCache(
                GetCurrentProcess(),
                Some(tramp as *const c_void),
                prologue.len() + 14,
            );

            ORIG_PUSH_ENTRY.store(tramp as usize, Ordering::Release);

            // Patch target with 14-byte absolute jump + NOP padding to `prologue.len()`.
            let mut old_target = PAGE_PROTECTION_FLAGS(0);
            VirtualProtect(
                target as *const c_void,
                prologue.len(),
                PAGE_EXECUTE_READWRITE,
                &mut old_target,
            )
            .context("VirtualProtect(PAGE_EXECUTE_READWRITE) on target failed")?;

            let mut patch = vec![0x90u8; prologue.len()];
            let hook_addr = (hook_push_entry as *const () as usize) as u64;
            patch[0..6].copy_from_slice(&[0xFF, 0x25, 0x00, 0x00, 0x00, 0x00]);
            patch[6..14].copy_from_slice(&hook_addr.to_le_bytes());
            ptr::copy_nonoverlapping(patch.as_ptr(), target, patch.len());

            let mut ignored = PAGE_PROTECTION_FLAGS(0);
            let _ = VirtualProtect(
                target as *const c_void,
                prologue.len(),
                old_target,
                &mut ignored,
            );
            let _ = FlushInstructionCache(
                GetCurrentProcess(),
                Some(target as *const c_void),
                prologue.len(),
            );

            log_line(&format!(
                "installed live Settings sidebar hook (mode=out_of_line, addr=0x{:x}, rva=0x{:x}, prologue_len={}, tramp=0x{:x})",
                target as usize,
                push_rva,
                prologue.len(),
                tramp as usize
            ));
            Ok(())
        }
    }
}
