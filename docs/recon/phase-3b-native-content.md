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

1. ✅ **Resolve** the placeholder render RVA dynamically at launch — `find_placeholder_render_rva`
   in `macos_native.rs`: exact ADRP+ADD to BOTH anchor strings, function boundaries from
   `LC_FUNCTION_STARTS`. Yields rva `0x441daf8` on 2.0.101321. Written to the clone as
   `placeholder_rva.txt`, passed to the dylib via `VOXCORD_PLACEHOLDER_RVA`.
2. ✅ **Step 1 — transparent hook (done, awaiting live test):** `install_arm64_hook_generic`
   + a hand-written naked thunk (`voxcord_placeholder_thunk`) that preserves `x0`–`x8`,
   `q0`–`q7` and `x30` (the render returns its element via sret), logs once on first fire,
   and tail-jumps to the trampoline so Discord renders exactly as normal. No rendering
   change, no crash risk; the `WKWebView` panel still provides the UI. Proves the hook point
   holds in the live app. Verify: open Settings → a Voxcord category →
   `/tmp/voxcord-native.log` shows "placeholder settings-content render hook fired".
3. **Step 2 / Milestone A (next):** when `g_active_voxcord_tab != 0`, stop passing through —
   build native content. Smallest proof first: swap the body to Voxcord text via the live
   render context, no webview.
4. **Milestone B:** reconstruct a real page from `kit.rs` builders — section header + one
   toggle row — rendered with the live `cx`.
5. **Milestone C:** data-drive the rows from our plugin/theme list; wire toggle callbacks
   to `voxcord-core` IPC; trigger re-render on change.
6. **Retire** the `WKWebView` panel once B/C are stable (keep it as a fallback behind a
   flag until then).

## Live-test finding (Step 1) — the navigation blocker

Step 1 shipped and was tested on 2.0.101321:
- ✅ `installed native settings-content placeholder render hook at 0x1053d1af8 (rva=0x441daf8)`
  — the hook installs cleanly, Discord stays stable.
- ❌ The hook **never fires** when a Voxcord category is clicked.

Root cause (static analysis): the content dispatch (callers `0x3fed3a8`, `0x3fef6e8`)
selects the page from a **byte enum at offset `0x18`** of the settings view object
(selector `0x1040011d4`: `ldrb w8,[x0,#0x18]`; values 0/1 → real pages, ≥3 → placeholder).
Our forged sidebar row's click closure only opens the `WKWebView`; it does **not** mutate
that enum or request a GPUI re-render, so Discord never re-renders the content area and the
placeholder render is never reached.

**Consequence:** rendering native content requires hijacking Discord's internal settings
navigation — from our row's click, set the page enum to an unported value **and** drive a
GPUI model update so a redraw is scheduled — then our placeholder hook emits Voxcord content.
That is a materially larger, more fragile effort (GPUI state-machine integration + more live
testing) than Milestone A implied. Decision pending with the user.

## Tooling: on-demand decompiler (radare2 + r2ghidra)

Installed `radare2` + the `r2ghidra` plugin (Homebrew). Targeted, trustworthy, scriptable —
decompiles a single function to pseudo-C by address without analyzing the whole 340 MB binary:
`r2 -q -c 'af @ <va>; pdg @ <va>' <binary>` (~20–40 s incl. load). This replaces guessing from
raw ARM64 and is the main reason the analysis below is reliable.

## Step 2 mechanism (built, awaiting live test)

Decompiled both content dispatchers (`0x3fed3a8`, `0x3fef6e8`) + selector (`0x40011d4`):

```
disc = selector(view)         // ldrb w8,[view+0x18]; disc = (w8>1)? w8-1 : 0
if disc == 0 { page0 }
else if disc == 1 { page1 }
else { placeholder_render() }  // BOTH dispatchers, if/else (no jump table) → forcing disc≥2 is crash-safe
```

Click-handler ABI confirmed live: our row's `Box<dyn Fn>` is invoked with real pointers in
`x1..x4` → we receive GPUI's event / **Window** / **App (cx)**. So a native re-render is drivable.

**Built:**
- `find_page_selector_rva` (launcher): dispatchers = direct callers of the placeholder render;
  selector = their BL target whose first insn is `ldrb w8,[x0,#0x18]` (`0x39406008`). Resolves
  to rva `0x40011d4`. Passed via `VOXCORD_SELECTOR_RVA`.
- `voxcord_selector_repl` (dylib): full replacement of the selector — faithfully reproduces it,
  and **only while `g_active_voxcord_tab != 0`** forces `disc = 2` → placeholder route. Normal
  settings pages are untouched when no Voxcord tab is active.
- Experiment: the WKWebView open is temporarily disabled on Voxcord click so the native content
  area is observable.

**Open question the live test answers:** does clicking our row re-render the settings content on
its own (then the native placeholder appears), or do we additionally need to drive a redraw via
the `cx` we now hold?

**Live result (2026-12-15, pid 2243): ✅ SUCCESS.**
- Discord's own settings categories all load and render normally (override is inert when no
  Voxcord tab is active).
- Clicking a Voxcord category re-renders the content area on its own and Discord natively draws
  the placeholder page ("Page not available yet"); log shows
  `placeholder settings-content render hook fired`.
- ⇒ No explicit redraw needed. Our click deterministically routes Discord's native content
  render to a function we hook. Milestone A's core mechanism is proven.

**Next:** replace the placeholder's body with Voxcord content (text first, then native rows),
restore flag clearing when the user navigates to a real category, and re-enable the webview only
as a fallback when the native hook is unavailable.

## Risks / honesty

- `kit.rs` builders are deep GPUI call-chains (not a flat struct like `SidebarListEntry`);
  calling them from the hook requires matching their ABI and using Discord's live render
  context. Milestones B/C are the hard, uncertain part.
- Everything is build-specific; a Discord update shifts RVAs, string offsets and struct
  layouts. Dynamic resolution + prologue/signature checks keep it fail-safe (cleanly
  no-op → fall back to the overlay rather than crash).
- Isolated APFS clone only; the original signed Discord is never touched.

## Redraw + navigation solved (automated live tests, 2026-12-15)

Testing is now automated (screenshots via `screencapture -l`, clicks/scrolls via CGEvent from a
small Swift helper; T3 Code has Screen Recording + Accessibility). GPUI ignores plain wheel
events here; trackpad-style continuous scroll events with phases work.

- **Content redraw:** after a Voxcord click Discord only re-renders views that notify
  themselves; the cached settings content view does not. A real key-window round-trip makes
  GPUI refresh the whole window. Strategy `keytoggle` (default, `VOXCORD_REDRAW_MODE`): order a
  hidden 1x1 helper window front + key, then after 40 ms make Discord's window key again.
  Verified: clicking Plugins/Themes shows the native Voxcord page immediately.
  `key` (re-sending `windowDidBecomeKey:`) and `backing` (contentView is a plain `NSView`, not
  the GPUI view) had no effect.
- **Leaving Voxcord:** the mouse-down/ESC monitor clears the active tab; clicking a real
  category renders it normally. Verified Plugins → Developer → Themes → Developer.
- **Keychain prompt:** the clone (and dylib) is now signed with a stable Apple Development
  identity, so a single "Always Allow" survives rebuilds. Verified: rebuild + relaunch without a
  prompt.

### Sidebar entry variants (from diagnostics)
`tag 0` row, `tag 2` category heading, `tag 3` top/other heading, `tag 7` separator,
`tag 5` **the selected row incl. its sub-navigation** (e.g. `us-Account` with Account Info …).
The selected page is therefore a different variant, which is why clearing `+0xa2` on rows did not
remove its highlight.

## Dynamic native content (shipped, 2026-12-15)

The placeholder page renders its body from a `(ptr,len)` `&str` that a shared **LLVM machine-
outlined** helper stashes (`stp x8,x9,[sp,#0x30]; mov w8,#1; stp x8,xzr,[sp,#0x40]; ret`). Rather
than reconstruct Discord's GPUI element tree (the developer page that has real toggles is ~1370
instructions and inlines its rows — there is no reusable "toggle row" builder to call), we
override **only that one helper** and only when:

1. a Voxcord tab is active (`g_active_voxcord_tab != 0`), and
2. the string being stashed is exactly the placeholder default (guarded by its recorded runtime
   address, `VOXCORD_NOTPORTED_RVA` = file offset `0xcbff785`).

Then we substitute a per-tab buffer (`g_vox_text` / `g_vox_text_len`) built on click
(`voxcord_build_page_text`). Every other string stash is reproduced byte-for-byte, so the shared
helper stays safe for the rest of the app.

The helper is located at launch as the `BL` target inside the placeholder render whose first
instruction is `stp x8,x9,[sp,#0x30]` (`0xa90327e8`); the override is `voxcord_defstr_repl`.

**Verified via automated screenshots:** clicking **Plugins** shows a native list of the built-in
plugins, **Themes** shows the theme list, newlines honored, drawn by Discord's own renderer, with
correct sidebar highlighting and normal categories still working.

## Live state + click-to-toggle (shipped, 2026-12-15)

The Plugins page now shows real per-plugin on/off (`●` enabled / `○` disabled, read from
`config.toml` via `VOXCORD_CONFIG_PATH`) and toggles on click:

- The global mouse-down monitor, while the Plugins tab is active, maps a content-area click's
  content-view Y to a plugin row. The list is **top-anchored**, so a fixed calibration is stable
  across window heights: first row at `y≈267`, `20px` pitch (verified live). X only needs to be
  right of the sidebar.
- A hit flips the local state, POSTs `/api/plugins/toggle` (with `VOXCORD_UI_TOKEN`) so the
  Companion server writes config **and** applies the change live over IPC, rebuilds the page text
  and forces a redraw — keeping the page open. Clicks elsewhere still clear the tab.
- No GPUI switch widget is built; the "switch" is native text + our own hit-testing. Verified
  end-to-end with automated clicks + screenshots (rows 0/1/4 toggled exactly those plugins and
  `config.toml` was written accordingly).

## Remaining polish
- The content **header** still shows the previously selected page's title (e.g. "Account"), and
  that page's sidebar row keeps Discord's own highlight (double highlight) — Discord's selection
  state stays on the real page. Cosmetic.
- Hit-test calibration assumes the default window; a large font-scale change would need
  re-calibration. Themes list is clickable: clicking a theme POSTs `/api/themes/apply` (rebuilds the clone & restarts Discord into that theme); the active theme is marked `●`.
- Real native switch widgets are intentionally **not** pursued (reconstructing dozens of GPUI
  builder calls per row from machine code — fragile, breaks on updates).
