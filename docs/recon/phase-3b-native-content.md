# Phase 3b — Native settings *content* rendering (recon)

**Goal:** render Voxcord's settings pages (Voxcord / Plugins / Themes) with Discord
Phoenix's own GPUI renderer — not a `WKWebView` overlay — the same "forge a native
struct and let Discord draw it" approach that already powers the injected **VOXCORD**
sidebar category.

**Decision (2026-12-15):** user explicitly chose the native-render path over tuning the
web overlay, accepting the larger reverse-engineering effort and that it may break on
Discord updates.

Target build: **Phoenix 2.0.101321** (macOS ARM64). All offsets below are **RVAs**
relative to the Mach-O image base (`_dyld_get_image_header(0)`), i.e. `VA - 0x1_0000_0000`
for the static preferred base `0x100000000`. The `__text` section begins at VA
`0x100008200`.

> ⚠️ Every RVA/struct offset here is build-specific and will shift on updates. Resolve
> them dynamically from string anchors at launch (as `find_render_sections_rva` already
> does for the sidebar), never hard-code without a signature check.

## Discord's user-settings UI architecture

First-party Rust source paths recovered from the binary's debug strings map the module
cleanly (`strings | grep nav/settings/user`):

| File | Role |
|---|---|
| `api/src/nav/settings/user/categories.rs` | Builds the **sidebar** list (`SidebarListEntry`) — this is where we already inject (hooked `Vec::push`, sidebar RVA `0x3381c4`). |
| `api/src/nav/settings/user/pages.rs` | **Content dispatch**: selected panel id → page render. |
| `api/src/nav/settings/user/view.rs` | Composes sidebar + content region. |
| `api/src/nav/settings/user/page_row.rs` | Reusable settings **row** component. |
| `api/src/nav/settings/kit.rs` | Reusable settings **UI kit** (section headers, toggle rows, etc.). |
| `settings/src/nav/settings/user/*.rs` | The concrete pages (`privacy.rs`, `appearance.rs`, `activity.rs`, `developer_options.rs`, …). |

### Panels are keyed by string ids, with a placeholder fallback

The dispatch keys content off panel ids seen verbatim in the binary:
`account_panel`, `data_and_privacy_panel`, `activity_privacy_panel`,
`connected_apps_panel`, `registered_games_panel`, `developer_panel`,
`developer_options_panel`, `phoenix_panel`, `experiments_panel`, …

Crucially, panels that have no (ported) renderer fall through to a **placeholder page**:

- id string **`us-page-placeholder`** (VA `0x10cbff767`, len 19)
- body **`DESKTOP_USER_SETTINGS_PAGE_NOT_PORTED`** → "This page isn't available here yet."
  (VA `0x10cbff7a8`)

Our injected Voxcord categories use ids Discord does not know, so **Discord already
invokes the placeholder render for them, inside its live GPUI render pass.** That is our
hook point.

## Key addresses (2.0.101321)

| What | VA | RVA | How found |
|---|---|---|---|
| Sidebar `Vec<SidebarListEntry>::push` (already hooked) | `0x1003381c4` | `0x3381c4` | `us-logout` ADRP+ADD → BL thunk |
| **Placeholder page render** (hook target) | `0x10441daf8` | **`0x441daf8`** | exact ADRP+ADD to `us-page-placeholder` **and** `DESKTOP_USER_SETTINGS_PAGE_NOT_PORTED` |
| (helper just before it — not the render) | `0x10441daa0` | `0x441daa0` | — |
| `pages.rs` per-page render cluster | — | `0x53f_xxxx`–`0x58a_xxxx` | ADRP xrefs to `pages.rs` |
| `kit.rs` UI-kit builder cluster | — | `0x47c_xxxx`–`0x480_xxxx` | ADRP xrefs to `kit.rs` |

### Placeholder render prologue (`0x10441daf8`)

```
sub  sp, sp, #0x80
stp  x22,x21,[sp,#0x50] ; stp x20,x19,[sp,#0x60] ; stp x29,x30,[sp,#0x70]
add  x29, sp, #0x70
bl   0x10000c758                 ; (stack probe / ctx)
adrp x1, 0x10cbff000 ; add x1,x1,#0x767 ; mov w2,#0x13   ; SharedString("us-page-placeholder", 19)
...                                                        ; build id'd container element
adrp x1, #0x77a ; adrp x3, #0x784 ; mov w2,#0xa ; mov w4,#1 ; build text/line element
ldr  w1, [x19, #0xaec]                                     ; x19 = view/state ptr
```

Takeaways: it receives a view/state pointer (`x19`) and a render context, constructs a
GPUI element via the same `kit`/element builders, and returns it. Replacing its body for
our panels means calling those same builders with our strings/state.

## Implementation roadmap

1. **Resolve** the placeholder render RVA dynamically at launch (ADRP+ADD to both anchor
   strings, verify prologue) — mirror `find_render_sections_rva`.
2. **Hook** it (same 16-byte trampoline installer we use for the sidebar). When
   `g_active_voxcord_tab == 0`, call the original. When set, render Voxcord content.
3. **Milestone A (smallest native proof):** keep Discord's exact placeholder layout but
   swap the title/body SharedStrings to Voxcord text → first *native-drawn* Voxcord page,
   no webview. Low risk, proves the pipeline.
4. **Milestone B:** reconstruct a real page from `kit.rs` builders — a section header +
   one toggle row — rendered with the live `cx`.
5. **Milestone C:** data-drive the rows from our plugin/theme list; wire toggle callbacks
   to `voxcord-core` IPC; trigger re-render on change.
6. **Retire** the `WKWebView` panel once B/C are stable (keep it as a fallback behind a
   flag until then).

## Risks / honesty

- `kit.rs` builders are deep GPUI call-chains (not a flat struct like `SidebarListEntry`);
  calling them from the hook requires matching their ABI and using Discord's live render
  context. Milestones B/C are the hard, uncertain part.
- Everything is build-specific; a Discord update shifts RVAs, string offsets and struct
  layouts. Dynamic resolution + prologue/signature checks keep it fail-safe (cleanly
  no-op → fall back to the overlay rather than crash).
- Isolated APFS clone only; the original signed Discord is never touched.
