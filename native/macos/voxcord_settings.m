// Voxcord Native macOS Settings Integration (loaded ONLY into isolated APFS clones).
//
// Hooks Discord Phoenix's live User Settings sidebar entry push (`Vec<SidebarListEntry>::push`)
// to inject a native GPUI "VOXCORD" category ("Voxcord", "Plugins", "Themes") right above
// "Log Out" in Discord's own Settings sidebar, with a native click callback that mounts
// an embedded WKWebView over the Settings content area inside Discord's NSWindow.
//
// Safety invariants:
// - Never runs in helper/crash-handler subprocesses or pre-malloc-reexec boot pass.
// - Verifies exact ARM64 prologue bytes before patching; cleanly no-ops on mismatch.
// - Uses inline SharedStrings (0 heap alloc) and zero-sized Box<dyn Fn> vtable (0 dealloc).
// - Never modifies original Discord.app binaries.

#import <Cocoa/Cocoa.h>
#import <CoreGraphics/CoreGraphics.h>
#import <WebKit/WebKit.h>
#include <dispatch/dispatch.h>
#include <libkern/OSCacheControl.h>
#include <mach-o/dyld.h>
#include <mach/mach.h>
#include <mach/mach_vm.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/time.h>
#include <unistd.h>

// ---- Verified Discord Phoenix 2.0.101321 ARM64 Live Sidebar Layouts ----

// GPUI inline SharedString (24 bytes): byte[0] = len (0..=23), bytes[1..1+len] = UTF-8.
// Zero heap allocation, zero Drop work.
typedef struct __attribute__((packed)) {
    uint8_t bytes[24];
} PhoenixSharedString;

// SidebarListEntry (0xa8 = 168 bytes), pushed by Vec<SidebarListEntry>::push (rva 0x3381c4)
//   tag = 0: Clickable Row
//     +0x08..0x20: id (SharedString, e.g. "us-logout")
//     +0x20..0x38: label (SharedString)
//     +0x38..0x50: badge (byte[0] = 0xff => None)
//     +0x50..0x60: Box<dyn Fn> { data_ptr, vtable_ptr }
//     +0x70..0x90: secondary/trailing metadata (cloned from template)
//     +0xa0..0xa2: icon (u16)
//     +0xa2      : is_selected (u8)
//     +0xa3      : is_danger (u8)
//   tag = 2: Category Heading
//     +0x08..0x20: title (SharedString)
//   tag = 5: Expanded group = the SELECTED category that has sub-pages (e.g. "Account")
//     +0x08..0x20: Vec of sub-nav ids, +0x20..0x38: Vec of sub-nav children
//     +0x38..0x50: id (SharedString, e.g. "us-Account")
//     +0x50      : Box<SidebarListEntry> — the group's own header row (a normal tag-0 row)
//   tag = 7: Horizontal Separator
typedef struct {
    uint8_t raw[168];
} PhoenixSidebarEntry;

_Static_assert(sizeof(PhoenixSharedString) == 24, "PhoenixSharedString must be 24 bytes");
_Static_assert(sizeof(PhoenixSidebarEntry) == 168, "PhoenixSidebarEntry must be 168 bytes");

typedef void (*PushEntryFn)(void *vec, PhoenixSidebarEntry *entry);

// ---- Globals ----

static PushEntryFn g_orig_push_entry = NULL;
// drop_in_place::<SidebarListEntry> (rva 0x2da208) — the exact function Vec::push's own unwind
// landing pad calls on the entry. Used to dispose of a group entry we replace (see hook_push_entry).
typedef void (*DropEntryFn)(PhoenixSidebarEntry *entry);
static DropEntryFn g_drop_entry = NULL;
static char g_ui_base_url[256] = "http://127.0.0.1:18445";

static volatile int g_active_voxcord_tab = 0; // 0=none, 1=overview, 2=plugins, 3=themes
static volatile int64_t g_last_voxcord_click_ms = 0;
static volatile uint16_t g_borrowed_icon = 0xa2;

// Discord's sidebar icon is a u16 index into its icon enum, whose variants are the `icons/<Name>.svg`
// assets in alphabetical (byte) order — e.g. Accessibility=1, Bell=0x2f, PaintPalette=0x1ae,
// ShieldLock=0x22b, User=0x28c, all matching what Discord itself pushes. Our own icons are only used
// once anchor rows of the running build confirm that numbering (an update that adds/removes icons
// shifts it); otherwise every row falls back to the borrowed icon of a real Discord row.
#define VOX_ICON_SPARKLES       0x23f
#define VOX_ICON_PUZZLE_PIECE   0x1fa
#define VOX_ICON_PAINTBRUSH_THIN 0x1b3
static volatile int g_icon_anchors_ok = 0;   // bit0: Appearance=PaintPalette, bit1: Accessibility=1
static volatile bool g_icon_anchor_bad = false;
static volatile bool g_logged_inject = false;
static __thread bool g_in_hook = false;

typedef struct {
    int tab_id;
} VoxcordClickCtx;

static VoxcordClickCtx g_click_ctxs[3] = { { 1 }, { 2 }, { 3 } };

// ---- Helpers ----

static int64_t now_ms(void) {
    struct timeval tv;
    gettimeofday(&tv, NULL);
    return (int64_t)tv.tv_sec * 1000LL + (int64_t)(tv.tv_usec / 1000);
}

// Median brightness of a downsampled RGBA column over [y0,y1] (step 2). Median (not average) is
// robust to the minority of bright pixels from sidebar category text / the selected-row pill, which
// otherwise drag a column's average across the threshold early and mis-place the content boundary.
static int vox_col_median(const uint8_t *buf, int dw, int col, int y0, int y1) {
    int v[200], k = 0;
    for (int y = y0; y <= y1 && k < 200; y += 2) {
        const uint8_t *p = &buf[((size_t)y * dw + col) * 4];
        v[k++] = ((int)p[0] + p[1] + p[2]) / 3;
    }
    for (int i = 1; i < k; i++) {
        int t = v[i], j = i - 1;
        while (j >= 0 && v[j] > t) { v[j + 1] = v[j]; j--; }
        v[j + 1] = t;
    }
    return k ? v[k / 2] : 0;
}

// Reads per-pixel brightness of a thin FULL-RESOLUTION strip of `img` (a 1px row or 1px column),
// top-to-bottom / left-to-right. `r` is in image pixels, origin top-left (the convention of
// CGImageCreateWithImageInRect). Returns the number of samples written (0 on failure).
static int vox_read_strip(CGImageRef img, CGRect r, int *out, int maxn) {
    CGRect bounds = CGRectMake(0, 0, (CGFloat)CGImageGetWidth(img), (CGFloat)CGImageGetHeight(img));
    r = CGRectIntersection(CGRectIntegral(r), bounds);
    if (CGRectIsEmpty(r)) return 0;
    int w = (int)r.size.width, h = (int)r.size.height, n = w * h;
    if (n <= 0 || n > maxn) return 0;
    CGImageRef sub = CGImageCreateWithImageInRect(img, r);
    if (!sub) return 0;
    uint8_t *px = (uint8_t *)calloc((size_t)n * 4, 1);
    CGColorSpaceRef cs = CGColorSpaceCreateDeviceRGB();
    CGContextRef c = px ? CGBitmapContextCreate(px, w, h, 8, (size_t)w * 4, cs,
                                                (CGBitmapInfo)kCGImageAlphaPremultipliedLast)
                        : NULL;
    CGColorSpaceRelease(cs);
    if (!c) { free(px); CGImageRelease(sub); return 0; }
    CGContextDrawImage(c, CGRectMake(0, 0, w, h), sub); // memory is top-down: row 0 == top
    CGContextRelease(c);
    CGImageRelease(sub);
    for (int i = 0; i < n; i++) out[i] = ((int)px[i * 4] + px[i * 4 + 1] + px[i * 4 + 2]) / 3;
    free(px);
    return n;
}

static int vox_cmp_int(const void *a, const void *b) {
    int x = *(const int *)a, y = *(const int *)b;
    return (x > y) - (x < y);
}

// Median of the valid (>= 0) entries; -1 if fewer than `minValid`.
static int vox_median_valid(int *v, int n, int minValid) {
    int tmp[16], k = 0;
    for (int i = 0; i < n && k < 16; i++) if (v[i] >= 0) tmp[k++] = v[i];
    if (k < minValid) return -1;
    qsort(tmp, (size_t)k, sizeof(int), vox_cmp_int);
    return tmp[k / 2];
}

static void voxcord_log(const char *msg) {
    FILE *f = fopen("/tmp/voxcord-native.log", "a");
    if (!f) return;
    fprintf(f, "[voxcord-native pid=%d] %s\n", (int)getpid(), msg);
    fclose(f);
}

static PhoenixSharedString make_inline_shared_string(const char *ascii) {
    PhoenixSharedString s;
    memset(&s, 0, sizeof(s));
    size_t len = strlen(ascii);
    if (len > 23) len = 23;
    s.bytes[0] = (uint8_t)len;
    memcpy(&s.bytes[1], ascii, len);
    return s;
}

static bool shared_string_equals(const uint8_t *ss, const char *lit) {
    size_t lit_len = strlen(lit);
    uint8_t tag = ss[0];
    if (tag <= 23) {
        return tag == lit_len && memcmp(ss + 1, lit, lit_len) == 0;
    }
    if (tag == 24) {
        const char *ptr = NULL;
        size_t len = 0;
        memcpy(&ptr, ss + 8, sizeof(ptr));
        memcpy(&len, ss + 16, sizeof(len));
        return ptr && len == lit_len && memcmp(ptr, lit, lit_len) == 0;
    }
    return false;
}

// ---- Native Embedded WKWebView Panel Inside Discord's NSWindow ----

static void voxcord_nudge_sidebar_render(void);

@interface VoxcordEmbeddedPanel : NSObject <WKScriptMessageHandler>
@property (nonatomic, strong) WKWebView *webView;
@property (nonatomic, strong) NSView *containerView;
@property (nonatomic, weak) NSWindow *attachedWindow;
@property (nonatomic, assign) BOOL loadedOnce;
@property (nonatomic, assign) int currentTab;
@property (nonatomic, strong) NSTimer *resizeTimer;
@property (nonatomic, strong) id keyMonitor;
@property (nonatomic, strong) id clickMonitor;
@property (nonatomic, assign) CGFloat sidebarRightEdge;
@property (nonatomic, assign) BOOL shouldBeVisible;
@property (nonatomic, assign) NSRect lastPanelFrame; // content-view coords (= container frame)
@property (nonatomic, assign) NSRect lastModalFrame; // content-view coords (whole settings card)
@property (nonatomic, assign) BOOL detectedModalValid;
@property (nonatomic, assign) NSRect detectedModalRect; // auto-detected card (content-view coords)
@property (nonatomic, assign) CGFloat detectedContentLeft; // auto-detected sidebar/content boundary (x)
// Pixel-exact panel frame from the full-resolution rim refinement (content-view coords).
@property (nonatomic, assign) BOOL detectedPanelExact;
@property (nonatomic, assign) NSRect detectedPanelRect;
@property (nonatomic, assign) int64_t lastDetectMs;
@property (nonatomic, assign) BOOL loggedCaptureState;
@property (nonatomic, assign) int modalGoneCount; // consecutive "no modal" detections (debounce)
@property (nonatomic, assign) CGFloat lastWinW;
@property (nonatomic, assign) CGFloat lastWinH;
@property (nonatomic, assign) int64_t lastSizeChangeMs;
+ (instancetype)shared;
- (void)showTab:(int)tab;
- (void)hidePanel;
- (void)reassert;
- (int)detectModalForWindow:(NSWindow *)win;
@end

// Discord Phoenix's User Settings is a centered rounded MODAL card, not a full-window overlay.
// Measured on build 2.0.101321 across window sizes (1958/1650/1350 wide; 1220/1050/880 tall):
//  - horizontal: the card is ~1400px wide and centered; on narrow windows it shrinks to fit.
//  - vertical:   the card nearly fills the window height (margin ~66px), down to a ~812px min.
//  - its left sidebar column is ~275px wide.
// Our panel must fill the card's CONTENT area (right of that sidebar) and stay inside the card,
// never reaching the window edges (that was the "over the edge" / "doesn't fit on resize" bug).
#define VOX_CARD_W 1400.0
// Discord's settings sidebar is a ~FIXED-width column (~256pt), measured constant across window
// sizes — it does NOT scale with the card width. Scaling it (the old bug) made the panel start too
// far left on smaller windows and overlap the sidebar.
#define VOX_CARD_SIDEBAR_W 256.0
// Exact distance from the card's 1px left rim to the content pane (measured, window-size independent).
#define VOX_SIDEBAR_FROM_RIM 254.0
#define VOX_CARD_H_MARGIN 45.0 // min horizontal margin when the card shrinks
// Vertical margin scales ~linearly with window height (fit to measured sizes):
//   vMargin ≈ 0.095*H - 50  (≈66 at 1220, ≈45 at 1000, ≈34 at 880), clamped.
#define VOX_CARD_VMARGIN_SLOPE 0.095
#define VOX_CARD_VMARGIN_BASE 50.0
// Card corner radius (the modal's rounded corners); we round our panel's right corners to match.
// Note: Discord's native settings header keeps showing the last *real* page title ("Account") for
// our injected category, so the panel draws its own matching header bar (title + X) instead.
#define VOX_CARD_RADIUS 11.0  // measured: Discord's card rim curves with r≈11.5; panel sits inside it

@implementation VoxcordEmbeddedPanel

+ (instancetype)shared {
    static VoxcordEmbeddedPanel *inst = nil;
    static dispatch_once_t onceToken;
    dispatch_once(&onceToken, ^{
        inst = [[VoxcordEmbeddedPanel alloc] init];
    });
    return inst;
}

- (instancetype)init {
    self = [super init];
    if (self) {
        _sidebarRightEdge = 0;
        _currentTab = 0;

        __weak typeof(self) weakSelf = self;

        // Immediately hide panel on ESC (closes Settings)
        _keyMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown handler:^NSEvent *(NSEvent *ev) {
            if (ev.keyCode == 53 && weakSelf.containerView && !weakSelf.containerView.hidden) {
                g_active_voxcord_tab = 0;
                [weakSelf hidePanel];
            }
            return ev;
        }];

        // Hide ONLY when the user navigates to a different settings category: a click inside the
        // card but in the left sidebar column (left of our panel). A click in the content area, in
        // a thin gap from an imperfect fit, on the dimmed backdrop, or while grabbing the window
        // edge to resize must NOT hide — closing the settings modal is detected by the runtime
        // modal auto-detector (reassert), not guessed from the click position.
        _clickMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown handler:^NSEvent *(NSEvent *ev) {
            NSWindow *win = ev.window;
            if (win && win.contentView && weakSelf.shouldBeVisible && weakSelf.containerView) {
                NSPoint inWin = [win.contentView convertPoint:ev.locationInWindow fromView:nil];
                NSRect modal = weakSelf.lastModalFrame;
                NSRect panel = weakSelf.lastPanelFrame;
                BOOL insideModal = NSPointInRect(inWin, modal);
                BOOL sidebarClick = insideModal && inWin.x < panel.origin.x - 4.0;
                if (sidebarClick) {
                    int64_t clickAt = now_ms();
                    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(70 * NSEC_PER_MSEC)),
                                   dispatch_get_main_queue(), ^{
                        if (g_last_voxcord_click_ms < clickAt - 10) {
                            g_active_voxcord_tab = 0;
                            [weakSelf hidePanel];
                            // Discord may already have re-rendered the sidebar (for its own click)
                            // while our tab was still active; re-render once more so its row gets the
                            // highlight and ours loses it right away.
                            voxcord_nudge_sidebar_render();
                        }
                    });
                }
            }
            return ev;
        }];

        // Discord rebuilds its GPUI content view on resize / focus change, which orphans our
        // overlay and makes it vanish. Re-assert (re-attach + refit + raise) on those events.
        NSNotificationCenter *nc = [NSNotificationCenter defaultCenter];
        for (NSNotificationName name in @[
                 NSWindowDidResizeNotification, NSWindowDidBecomeKeyNotification,
                 NSWindowDidMoveNotification, NSApplicationDidBecomeActiveNotification
             ]) {
            [nc addObserverForName:name
                            object:nil
                             queue:[NSOperationQueue mainQueue]
                        usingBlock:^(NSNotification *_Nonnull note) {
                            (void)note;
                            [weakSelf reassert];
                        }];
        }
        // Crucially add the timer to the COMMON run-loop modes so it keeps firing *during* a
        // live window-resize drag (event-tracking mode), when notifications/default-mode timers
        // are starved — that was why the panel vanished mid-resize.
        _resizeTimer = [NSTimer timerWithTimeInterval:0.05 repeats:YES block:^(NSTimer * _Nonnull timer) {
            (void)timer;
            [weakSelf reassert];
        }];
        [[NSRunLoop currentRunLoop] addTimer:_resizeTimer forMode:NSRunLoopCommonModes];
    }
    return self;
}

// Keeps the panel attached to the CURRENT settings window's content view, on top, and correctly
// sized — as long as it should be visible. Cheap no-op otherwise.
- (void)reassert {
    if (!self.shouldBeVisible || !self.containerView) return;
    NSWindow *win = [NSApp keyWindow] ?: [NSApp mainWindow] ?: self.attachedWindow;
    if (!win || !win.contentView) return;

    // Re-measure Discord's settings modal (throttled). This both keeps the fit exact on any
    // window size / resolution AND tells us when the modal has closed (click on backdrop / X),
    // which is the only reliable way to know we should disappear.
    int64_t now = now_ms();

    // Track live-resize: while the window size keeps changing, GPUI re-lays-out the modal and a
    // frame can momentarily look modal-less — never treat that as a settings-close.
    NSSize sz = win.contentView.bounds.size;
    if (fabs(sz.width - self.lastWinW) > 0.5 || fabs(sz.height - self.lastWinH) > 0.5) {
        self.lastWinW = sz.width;
        self.lastWinH = sz.height;
        self.lastSizeChangeMs = now;
        self.modalGoneCount = 0;
    }
    BOOL resizing = (now - self.lastSizeChangeMs) < 400;

    if (now - self.lastDetectMs > 100) {
        self.lastDetectMs = now;
        int status = [self detectModalForWindow:win];
        if (status == 0 && !resizing) {
            // A genuine "no modal" while the window is NOT being resized -> settings were closed.
            // Debounce a couple of frames so a rare non-resize flicker can't kill the panel.
            self.modalGoneCount++;
            if (self.modalGoneCount >= 3) {
                g_active_voxcord_tab = 0;
                [self hidePanel];
                return;
            }
        } else if (status != 0) {
            self.modalGoneCount = 0;
        }
        // While resizing (or a brief transient) we keep the panel: fall through to re-attach and
        // refit. On status 1 the fit is exact; on status 0 updateFrame uses the static model so
        // the panel still tracks the resizing window instead of vanishing.
    }

    NSView *content = win.contentView;
    // Re-attach only when orphaned (resize/focus rebuilt the view tree) or no longer on top.
    if (self.containerView.superview != content || content.subviews.lastObject != self.containerView) {
        [self.containerView removeFromSuperview];
        [content addSubview:self.containerView positioned:NSWindowAbove relativeTo:nil];
        self.attachedWindow = win;
    }
    self.containerView.hidden = NO;
    [self updateFrame];
}

// Auto-detects Discord's centered settings MODAL card by capturing our OWN window and locating
// the bright card against the dimmed backdrop — so the panel fits ANY window size / resolution
// with zero hard-coded geometry (this is a public project; every user's screen differs).
// Capturing one's own window needs no Screen Recording permission. On success it fills
// detectedModalRect (content-view, bottom-left coords). Returns:
//   1  = modal present, rect valid
//   0  = no modal (settings closed) -> caller should hide
//  -1  = capture unavailable -> caller keeps last rect / static fallback
- (int)detectModalForWindow:(NSWindow *)win {
    if (!win || !win.contentView) return -1;
    CGFloat winW = win.contentView.bounds.size.width;
    CGFloat winH = win.contentView.bounds.size.height;
    if (winW < 120.0 || winH < 120.0) return -1;

#pragma clang diagnostic push
#pragma clang diagnostic ignored "-Wdeprecated-declarations"
    CGImageRef img = CGWindowListCreateImage(
        CGRectNull, kCGWindowListOptionIncludingWindow, (CGWindowID)win.windowNumber,
        kCGWindowImageBoundsIgnoreFraming | kCGWindowImageNominalResolution);
#pragma clang diagnostic pop
    if (!img) {
        if (!self.loggedCaptureState) {
            self.loggedCaptureState = YES;
            voxcord_log("modal-detect: own-window capture returned NULL — falling back to static model");
        }
        return -1;
    }
    if (!self.loggedCaptureState) {
        self.loggedCaptureState = YES;
        voxcord_log("modal-detect: own-window capture OK (no Screen Recording permission needed)");
    }

    size_t iw = CGImageGetWidth(img), ih = CGImageGetHeight(img);
    if (iw < 100 || ih < 100) { CGImageRelease(img); return -1; }

    int dw = 480;
    int dh = (int)((double)ih * (double)dw / (double)iw);
    if (dh < 80) { CGImageRelease(img); return -1; }

    uint8_t *buf = (uint8_t *)calloc((size_t)dw * (size_t)dh * 4, 1);
    if (!buf) { CGImageRelease(img); return -1; }
    CGColorSpaceRef colorSpace = CGColorSpaceCreateDeviceRGB();
    CGContextRef bctx = CGBitmapContextCreate(buf, dw, dh, 8, dw * 4, colorSpace,
                                              (CGBitmapInfo)kCGImageAlphaPremultipliedLast);
    CGColorSpaceRelease(colorSpace);
    if (!bctx) { free(buf); CGImageRelease(img); return -1; }
    // No CTM flip: a CGBitmapContext's memory is already top-down (buf row 0 == TOP of the window)
    // when the image is drawn upright. (A flip here used to mirror the analysis vertically; that went
    // unnoticed only because the modal's top and bottom margins are almost equal.)
    CGContextDrawImage(bctx, CGRectMake(0, 0, dw, dh), img);
    CGContextRelease(bctx);
    // `img` is kept until the end: the full-resolution rim refinement below reads from it.

#define VOXBR(px, py) ((((int)buf[((((py) * dw) + (px)) * 4)] + \
                         (int)buf[((((py) * dw) + (px)) * 4) + 1] + \
                         (int)buf[((((py) * dw) + (px)) * 4) + 2])) / 3)

    int my = dh / 2;
    // Threshold anchored to the DIM BACKDROP (the near-black overlay Discord paints around the
    // modal), which is the darkest thing on the row — NOT a single center pixel. A center sample
    // can land on bright panel content (an indigo button, white text) and spike the threshold,
    // which then drops the dark sidebar out of the run and makes the detected card-left — and the
    // whole panel — jump every frame (the "panel springs back and forth while scrolling" bug).
    int rowMin = 255, rowMax = 0;
    for (int x = 0; x < dw; x++) {
        int b = VOXBR(x, my);
        if (b < rowMin) rowMin = b;
        if (b > rowMax) rowMax = b;
    }
    if (rowMax - rowMin < 12) { free(buf); CGImageRelease(img); self.detectedModalValid = NO; return 0; } // flat row: no card
    int dimThr = rowMin + 8;

    // Widest contiguous "card" run on the middle row (every card element sits above the dim backdrop).
    int bestL = -1, bestR = -1, runStart = -1;
    for (int x = 0; x < dw; x++) {
        int b = VOXBR(x, my);
        if (b > dimThr) {
            if (runStart < 0) runStart = x;
        } else {
            if (runStart >= 0 && (x - 1 - runStart) > (bestR - bestL)) { bestL = runStart; bestR = x - 1; }
            runStart = -1;
        }
    }
    if (runStart >= 0 && (dw - 1 - runStart) > (bestR - bestL)) { bestL = runStart; bestR = dw - 1; }
    if (bestL < 0) { free(buf); CGImageRelease(img); self.detectedModalValid = NO; return 0; }

    int runW = bestR - bestL + 1;
    // Darkest point in each side margin = the dim backdrop, if any. Scanning the whole strip (not
    // one fixed offset) stays robust however THIN the margin is: on narrow windows the modal nearly
    // fills the width but still has a thin dim ring, which a fixed-offset probe would miss.
    int leftMarginBr = 255, rightMarginBr = 255;
    for (int x = 1; x < bestL && x < dw; x++) { int b = VOXBR(x, my); if (b < leftMarginBr) leftMarginBr = b; }
    for (int x = bestR + 1; x < dw - 1; x++) { int b = VOXBR(x, my); if (b < rightMarginBr) rightMarginBr = b; }

    // A settings modal is present iff the card does NOT reach either window edge (a dim backdrop
    // ring surrounds it) AND those margins drop back to backdrop level. When settings are closed,
    // normal Discord content runs to the window edge, so the edge-clear test fails; our own floating
    // panel also fails on the right (normal, non-dim Discord beside it).
    int edgeTol = 3;
    int dimCeil = rowMin + 7; // "this pixel is backdrop, not card"
    BOOL leftClear = bestL >= edgeTol;
    BOOL rightClear = bestR <= dw - 1 - edgeTol;
    BOOL leftDim = leftClear && (leftMarginBr <= dimCeil);
    BOOL rightDim = rightClear && (rightMarginBr <= dimCeil);
    BOOL widthOK = runW > (dw * 25 / 100) && runW < (dw * 99 / 100);
    BOOL isModal = leftDim && rightDim && widthOK;

    static int64_t s_lastLogMs = 0;
    int64_t tnow = now_ms();
    if (isModal != self.detectedModalValid || tnow - s_lastLogMs > 1500) {
        s_lastLogMs = tnow;
        char logbuf[240];
        snprintf(logbuf, sizeof(logbuf),
                 "modal-detect: iw=%zu ih=%zu rmin=%d rmax=%d thr=%d run=[%d,%d] w=%d lM=%d rM=%d -> modal=%d",
                 iw, ih, rowMin, rowMax, dimThr, bestL, bestR, runW, leftMarginBr, rightMarginBr, (int)isModal);
        voxcord_log(logbuf);
    }

    if (!isModal) { free(buf); CGImageRelease(img); self.detectedModalValid = NO; return 0; }

    // Vertical span: the card is a RECTANGLE, so every card row's widest bright run has the SAME
    // horizontal extent as the middle row ([bestL,bestR]). A row is a card row only when its widest
    // run matches that extent. This rejects both the full-width window TITLE BAR and the dimmed
    // Discord that sits between the title bar and the card top (which has dark margins but a
    // different run width) — those were pushing the detected top up above the modal.
    int tol = dw / 25; if (tol < 4) tol = 4;
    int ct = -1, cb = -1;
    for (int y = 0; y < dh; y++) {
        int l = -1, r = -1, rs = -1;
        for (int x = 0; x < dw; x++) {
            int b = VOXBR(x, y);
            if (b > dimThr) { if (rs < 0) rs = x; }
            else { if (rs >= 0 && (x - 1 - rs) > (r - l)) { l = rs; r = x - 1; } rs = -1; }
        }
        if (rs >= 0 && (dw - 1 - rs) > (r - l)) { l = rs; r = dw - 1; }
        if (l >= 0 && (l > bestL ? l - bestL : bestL - l) <= tol &&
                      (r > bestR ? r - bestR : bestR - r) <= tol) { ct = y; break; }
    }
    for (int y = dh - 1; y >= 0; y--) {
        int l = -1, r = -1, rs = -1;
        for (int x = 0; x < dw; x++) {
            int b = VOXBR(x, y);
            if (b > dimThr) { if (rs < 0) rs = x; }
            else { if (rs >= 0 && (x - 1 - rs) > (r - l)) { l = rs; r = x - 1; } rs = -1; }
        }
        if (rs >= 0 && (dw - 1 - rs) > (r - l)) { l = rs; r = dw - 1; }
        if (l >= 0 && (l > bestL ? l - bestL : bestL - l) <= tol &&
                      (r > bestR ? r - bestR : bestR - r) <= tol) { cb = y; break; }
    }

    // Detect the exact sidebar->content boundary (darker sidebar bg vs brighter content bg) within a
    // tight clamp around the ~256pt estimate, via column-averaged brightness over the card's middle
    // height. This lands the panel's LEFT edge on Discord's real divider at any window size; the
    // clamp keeps our own (content-colored) panel from dragging the boundary away.
    int contentLeftDs = -1;
    if (ct >= 0 && cb > ct) {
        int estDs = bestL + (int)((VOX_CARD_SIDEBAR_W * (double)dw / winW) + 0.5);
        int clo = estDs - 11; if (clo < bestL + 4) clo = bestL + 4;
        int chi = estDs + 11; if (chi > dw - 2) chi = dw - 2;
        int sampTop = ct + (cb - ct) / 5, sampBot = cb - (cb - ct) / 5;
        int sbCol = bestL + (estDs - bestL) / 2;        // clearly inside the sidebar
        int ctCol = estDs + (dw - estDs) / 6;           // clearly inside the content
        if (sbCol < 0) sbCol = 0; if (sbCol >= dw) sbCol = dw - 1;
        if (ctCol < 0) ctCol = 0; if (ctCol >= dw) ctCol = dw - 1;
        int sbMed = vox_col_median(buf, dw, sbCol, sampTop, sampBot);
        int ctMed = vox_col_median(buf, dw, ctCol, sampTop, sampBot);
        if (ctMed - sbMed >= 4) {                        // enough sidebar/content contrast to trust it
            int bthr = (sbMed + ctMed) / 2;
            for (int x = clo; x <= chi; x++) {
                if (vox_col_median(buf, dw, x, sampTop, sampBot) >= bthr) { contentLeftDs = x; break; }
            }
        }
    }

    free(buf);
    if (ct < 0 || cb < 0 || (cb - ct) < (dh * 25 / 100)) { CGImageRelease(img); self.detectedModalValid = NO; return 0; }

#undef VOXBR

    // Map downsampled px -> content-view points (bottom-left origin). The card is horizontally
    // centered, so the right edge mirrors the reliably-measured (uncovered) left edge.
    double sX = winW / (double)dw;
    double sY = winH / (double)dh;
    CGFloat cardLeftP = (CGFloat)(bestL * sX);
    CGFloat cardRightP = winW - cardLeftP;
    CGFloat cardTopFromTop = (CGFloat)(ct * sY);
    CGFloat cardBotFromTop = (CGFloat)((cb + 1) * sY);
    CGFloat yBottom = winH - cardBotFromTop;
    CGFloat h = cardBotFromTop - cardTopFromTop;
    if ((cardRightP - cardLeftP) < 320.0 || h < 240.0) { CGImageRelease(img); self.detectedModalValid = NO; return 0; }

    // Exact detected sidebar/content divider, else the fixed ~256pt estimate.
    self.detectedContentLeft = (contentLeftDs >= 0)
        ? (CGFloat)(contentLeftDs * sX)
        : (cardLeftP + VOX_CARD_SIDEBAR_W);

    self.detectedModalRect = NSMakeRect(cardLeftP, yBottom, cardRightP - cardLeftP, h);
    self.detectedModalValid = YES;

    // ---- Full-resolution refinement ----
    // Everything above runs on a ~480px-wide downsample (several window px per sample), so its edges
    // are only ~±2px accurate: enough to leave a 1px sliver under the card's top rim or to poke into
    // the card's 1px rounded rim at the corners. Re-measure Discord's 1px card rim at FULL resolution
    // in places our panel never covers (the card's left edge and a sidebar column), then seat the
    // panel exactly inside it. The card is horizontally centered, so the right rim mirrors the left.
    {
        const double fx = (double)iw / winW, fy = (double)ih / winH; // window points -> image px
        const int estL = (int)lround(cardLeftP * fx);
        const int estTop = (int)lround(cardTopFromTop * fy);
        const int estBot = (int)lround(cardBotFromTop * fy) - 1;
        const int estCL = (int)lround(self.detectedContentLeft * fx);
        int strip[64];
        int cand[5];

        // Left rim: first pixel clearly brighter than the backdrop, scanning into the card (5 rows, median).
        for (int k = 0; k < 5; k++) {
            cand[k] = -1;
            int yy = (int)lround((cardTopFromTop + h * (0.3 + 0.1 * k)) * fy);
            int n = vox_read_strip(img, CGRectMake(estL - 16, yy, 32, 1), strip, 64);
            if (n != 32) continue;
            for (int i = 1; i < n; i++) if (strip[i] > strip[0] + 12) { cand[k] = estL - 16 + i; break; }
        }
        const int leftRim = vox_median_valid(cand, 5, 3);
        const int sideX = (leftRim >= 0 ? leftRim : estL) + 120; // a column inside the sidebar

        // Top / bottom rim: scan the WHOLE sidebar column (Discord-owned, never under our panel) for
        // the rim's signature — a 1px line clearly brighter than both neighbours, with dark backdrop
        // on the outside and several uniform rows of card background on the inside. Independent of
        // the coarse estimate (which dimmed DM-list rows touching the card's edge can throw off).
        int topRim = -1, botRim = -1;
        {
            int *col = (int *)calloc(ih, sizeof(int));
            int n = col ? vox_read_strip(img, CGRectMake(sideX, 0, 1, (CGFloat)ih), col, (int)ih) : 0;
            const int K = 8; // uniform inner rows required
            for (int i = 2; i + K + 1 < n && topRim < 0; i++) {
                if (col[i] < col[i - 1] + 12 || col[i] < col[i + 1] + 12 || col[i - 1] > 14) continue;
                int lo = 255, hi = 0;
                for (int j = i + 1; j <= i + K; j++) { if (col[j] < lo) lo = col[j]; if (col[j] > hi) hi = col[j]; }
                if (hi - lo <= 6 && lo >= col[i - 1] + 4) topRim = i;
            }
            for (int i = n - 3; i - K - 1 >= 0 && botRim < 0; i--) {
                if (col[i] < col[i - 1] + 12 || col[i] < col[i + 1] + 12 || col[i + 1] > 14) continue;
                int lo = 255, hi = 0;
                for (int j = i - K; j <= i - 1; j++) { if (col[j] < lo) lo = col[j]; if (col[j] > hi) hi = col[j]; }
                if (hi - lo <= 6 && lo >= col[i + 1] + 4) botRim = i;
            }
            free(col);
        }
        // Sidebar/content divider: Discord's settings sidebar is exactly 254pt wide measured from the
        // card's left rim (verified at 1250/1499/1557/1844/2167px windows). Deriving the divider from the
        // left rim — which our panel never covers — is pixel-exact and immune to the sidebar's own
        // scrollbar (it appears in the gutter right before the divider while scrolling and used to be
        // mistaken for the content edge, after which our panel covered the gutter and stayed there).
        const int contentL = (leftRim >= 0) ? leftRim + (int)lround(VOX_SIDEBAR_FROM_RIM * fx) : -1;

        if (leftRim >= 0 && topRim >= 0 && botRim > topRim + 200 && contentL > leftRim + 60) {
            const int rightRim = (int)iw - 1 - leftRim;
            // Panel = inside the rim: rows (topRim, botRim), columns [contentL, rightRim).
            const int L = contentL, T = topRim + 1, R = rightRim, B = botRim;
            if (R - L > 200) {
                self.detectedPanelRect = NSMakeRect(L / fx, winH - B / fy, (R - L) / fx, (B - T) / fy);
                self.detectedPanelExact = YES;
                self.detectedContentLeft = L / fx;
                self.detectedModalRect = NSMakeRect(leftRim / fx, winH - (botRim + 1) / fy,
                                                    (rightRim + 1 - leftRim) / fx,
                                                    (botRim + 1 - topRim) / fy);
            } else {
                self.detectedPanelExact = NO;
            }
        } else {
            self.detectedPanelExact = NO;
        }
        static int64_t s_lastRimLogMs = 0;
        if (tnow - s_lastRimLogMs > 1500) {
            s_lastRimLogMs = tnow;
            char rb[200];
            snprintf(rb, sizeof(rb), "modal-rim: left=%d top=%d bottom=%d contentL=%d exact=%d (est L=%d T=%d B=%d CL=%d)",
                     leftRim, topRim, botRim, contentL, (int)self.detectedPanelExact, estL, estTop, estBot, estCL);
            voxcord_log(rb);
        }
    }

    CGImageRelease(img);
    return 1;
}

- (NSString *)tabNameForId:(int)tab {
    switch (tab) {
        case 2: return @"plugins";
        case 3: return @"themes";
        default: return @"overview";
    }
}

- (void)ensureViewsAttachedToWindow:(NSWindow *)win {
    if (!win || !win.contentView) return;

    if (!self.containerView) {
        self.containerView = [[NSView alloc] initWithFrame:NSZeroRect];
        self.containerView.wantsLayer = YES;
        // Match Discord Phoenix Mana "darker" settings content background exactly
        // (same #1a1b1e the embedded page paints) and sit flush — no rounded card,
        // so it reads as Discord's own settings pane, not a floating overlay.
        self.containerView.layer.backgroundColor = [[NSColor colorWithSRGBRed:0.102 green:0.106 blue:0.118 alpha:1.0] CGColor];
        // Round the RIGHT corners (top-right + bottom-right) to match the modal card's rounded
        // corners there; the left edge is flush against the sidebar so those corners stay square.
        // (NSView layer coords: min-Y = bottom, max-Y = top, max-X = right.)
        self.containerView.layer.cornerRadius = VOX_CARD_RADIUS;
        self.containerView.layer.maskedCorners = kCALayerMaxXMinYCorner | kCALayerMaxXMaxYCorner;
        self.containerView.layer.masksToBounds = YES;
        self.containerView.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;

        WKWebViewConfiguration *cfg = [[WKWebViewConfiguration alloc] init];
        // Bridge so our header-bar "X" can close Discord's settings (there is no AppKit window for
        // the GPUI modal, so we synthesise an Escape key — what Discord's own X does).
        WKUserContentController *ucc = [[WKUserContentController alloc] init];
        [ucc addScriptMessageHandler:self name:@"voxcordClose"];
        cfg.userContentController = ucc;
        self.webView = [[WKWebView alloc] initWithFrame:self.containerView.bounds configuration:cfg];
        self.webView.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
        [self.webView setValue:@NO forKey:@"drawsBackground"];
        [self.containerView addSubview:self.webView];
    }

    if (self.containerView.superview != win.contentView) {
        [self.containerView removeFromSuperview];
        [win.contentView addSubview:self.containerView positioned:NSWindowAbove relativeTo:nil];
        self.attachedWindow = win;
    }
    [self updateFrame];
}

- (void)updateFrame {
    NSWindow *win = self.attachedWindow ?: [NSApp keyWindow] ?: [NSApp mainWindow];
    if (!win || !win.contentView || !self.containerView) return;

    NSRect bounds = win.contentView.bounds;
    CGFloat winW = bounds.size.width;
    CGFloat winH = bounds.size.height;

    CGFloat cardLeft, cardRight, yBottom, cardH;
    if (self.detectedModalValid) {
        // Measured at runtime from the real modal — exact on any size / resolution.
        NSRect c = self.detectedModalRect;
        cardLeft = c.origin.x;
        cardRight = NSMaxX(c);
        yBottom = c.origin.y;
        cardH = c.size.height;
    } else {
        // Fallback static model (only if own-window capture is unavailable). Card is VOX_CARD_W
        // wide and centered, shrinking on narrow windows; vertical margin scales with height.
        CGFloat cardW = MIN(VOX_CARD_W, winW - 2.0 * VOX_CARD_H_MARGIN);
        if (cardW < 400.0) cardW = MAX(400.0, winW - 16.0);
        cardLeft = (winW - cardW) / 2.0;
        cardRight = cardLeft + cardW;
        CGFloat vMargin = VOX_CARD_VMARGIN_SLOPE * winH - VOX_CARD_VMARGIN_BASE;
        if (vMargin < 12.0) vMargin = 12.0;
        if (vMargin > 110.0) vMargin = 110.0;
        yBottom = vMargin;
        cardH = winH - 2.0 * vMargin;
    }

    // The panel fills the card's CONTENT area (right of Discord's settings sidebar). Prefer the
    // runtime-detected sidebar/content divider; fall back to the fixed ~256pt column.
    CGFloat cardW = cardRight - cardLeft;
    CGFloat leftX;
    if (self.detectedModalValid && self.detectedContentLeft > cardLeft + 80.0 &&
        self.detectedContentLeft < cardRight - 200.0) {
        leftX = self.detectedContentLeft;
    } else {
        CGFloat sidebarW = VOX_CARD_SIDEBAR_W;          // fixed, not proportional to the card
        if (sidebarW > cardW * 0.42) sidebarW = cardW * 0.42; // safety only on very narrow cards
        leftX = cardLeft + sidebarW;
    }

    CGFloat x = leftX;
    CGFloat y = yBottom;
    CGFloat w = MAX(240.0, cardRight - leftX);
    CGFloat h = MAX(240.0, cardH);                     // panel owns the whole content pane incl. header

    // Prefer the pixel-exact frame (inside Discord's 1px card rim) from the full-resolution pass.
    if (self.detectedModalValid && self.detectedPanelExact) {
        NSRect p = self.detectedPanelRect;
        x = p.origin.x; y = p.origin.y; w = p.size.width; h = p.size.height;
    }
    // Whole points only: a fractional frame made the container's backing colour bleed through as a
    // 1px line along the top while WebKit snapped its content to the next pixel row.
    CGFloat x0 = round(x), y0 = round(y), x1 = round(x + w), y1 = round(y + h);
    NSRect target = NSMakeRect(x0, y0, x1 - x0, y1 - y0);
    self.lastPanelFrame = target;
    self.lastModalFrame = NSMakeRect(cardLeft, yBottom, cardW, cardH);
    // Dead-band: only actually move the view when the target shifts by more than 2pt. Sub-pixel
    // detection noise frame-to-frame would otherwise re-lay-out the panel constantly (visible
    // jitter); a real resize/scroll easily clears 2pt.
    NSRect cur = self.containerView.frame;
    if (fabs(cur.origin.x - target.origin.x) > 2.0 || fabs(cur.origin.y - target.origin.y) > 2.0 ||
        fabs(cur.size.width - target.size.width) > 2.0 || fabs(cur.size.height - target.size.height) > 2.0) {
        self.containerView.frame = target;
    }
}

- (void)showTab:(int)tab {
    NSWindow *win = [NSApp keyWindow] ?: [NSApp mainWindow];
    if (!win) {
        for (NSWindow *w in [NSApp windows]) {
            if (w.isVisible && w.contentView) {
                win = w;
                break;
            }
        }
    }
    if (!win) return;

    self.shouldBeVisible = YES;
    self.modalGoneCount = 0;
    [self ensureViewsAttachedToWindow:win];
    self.containerView.hidden = NO;

    NSString *tabName = [self tabNameForId:tab];
    if (!self.loadedOnce) {
        NSString *urlStr = [NSString stringWithFormat:@"%s/?embedded=1&tab=%@", g_ui_base_url, tabName];
        NSURL *url = [NSURL URLWithString:urlStr];
        if (url) {
            [self.webView loadRequest:[NSURLRequest requestWithURL:url]];
            self.loadedOnce = YES;
        }
    } else if (self.currentTab != tab) {
        NSString *js = [NSString stringWithFormat:@"if (window.voxcordSetTab) window.voxcordSetTab('%@');", tabName];
        [self.webView evaluateJavaScript:js completionHandler:nil];
    }
    self.currentTab = tab;
}

- (void)hidePanel {
    self.shouldBeVisible = NO;
    if (self.containerView) {
        self.containerView.hidden = YES;
    }
}

// Header-bar "X" clicked in the embedded page -> close Discord's settings (hide our panel and
// send Escape, which is exactly what Discord's native close button does).
- (void)userContentController:(WKUserContentController *)ucc
      didReceiveScriptMessage:(WKScriptMessage *)message {
    (void)ucc;
    if (![message.name isEqualToString:@"voxcordClose"]) return;
    NSWindow *win = self.attachedWindow ?: [NSApp keyWindow] ?: [NSApp mainWindow];
    g_active_voxcord_tab = 0;
    [self hidePanel];
    // The webview holds first-responder after the click and would swallow the Escape; hand focus
    // back to Discord's own content view so its GPUI settings handler receives it and closes.
    BOOL fr = (win && win.contentView) ? [win makeFirstResponder:win.contentView] : NO;
    char lb[96];
    snprintf(lb, sizeof(lb), "header-bar X -> close settings (firstResponder=%d)", (int)fr);
    voxcord_log(lb);
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(60 * NSEC_PER_MSEC)),
                   dispatch_get_main_queue(), ^{
        NSWindow *w = self.attachedWindow ?: [NSApp keyWindow] ?: [NSApp mainWindow];
        NSInteger wn = w ? w.windowNumber : 0;
        NSTimeInterval ts = [[NSProcessInfo processInfo] systemUptime];
        // (1) Direct AppKit key event to the window's responder chain.
        NSEvent *d = [NSEvent keyEventWithType:NSEventTypeKeyDown location:NSZeroPoint
                     modifierFlags:0 timestamp:ts windowNumber:wn context:nil
                     characters:@"\033" charactersIgnoringModifiers:@"\033" isARepeat:NO keyCode:53];
        NSEvent *u = [NSEvent keyEventWithType:NSEventTypeKeyUp location:NSZeroPoint
                     modifierFlags:0 timestamp:ts windowNumber:wn context:nil
                     characters:@"\033" charactersIgnoringModifiers:@"\033" isARepeat:NO keyCode:53];
        if (w && d) [w sendEvent:d];
        if (w && u) [w sendEvent:u];
        // (2) HID-level key post (in case GPUI reads events below the AppKit responder chain).
        CGEventRef cd = CGEventCreateKeyboardEvent(NULL, (CGKeyCode)53, true);
        CGEventRef cu = CGEventCreateKeyboardEvent(NULL, (CGKeyCode)53, false);
        if (cd) { CGEventPost(kCGHIDEventTap, cd); CFRelease(cd); }
        if (cu) { CGEventPost(kCGHIDEventTap, cu); CFRelease(cu); }
    });
}

@end

// ---- Zero-Sized Rust Box<dyn Fn> Static Vtable for Our Sidebar Rows ----

static void voxcord_drop_noop(void *self_ptr) {
    (void)self_ptr;
}

// Discord only re-renders its settings sidebar when its own state changes — or when the hover state
// of a row toggles. Our row's click flips g_active_voxcord_tab, which GPUI knows nothing about, so
// the "selected" highlight (set by our push hook on the next render) only appeared once the pointer
// left the row. Reproduce exactly that trigger: send Discord a synthetic mouse-move just off the
// card and straight back to where the pointer really is. GPUI sees a hover change and re-renders the
// sidebar; the real cursor never moves and the net hover state is unchanged.
static void voxcord_nudge_sidebar_render(void) {
    NSWindow *win = [NSApp keyWindow] ?: [NSApp mainWindow];
    if (!win || !win.contentView) return;
    NSPoint real = [win mouseLocationOutsideOfEventStream]; // window coords
    NSRect card = [VoxcordEmbeddedPanel shared].lastModalFrame;  // content-view coords
    NSPoint away = NSIsEmptyRect(card)
        ? NSMakePoint(MAX(2.0, real.x - 300.0), real.y)
        : [win.contentView convertPoint:NSMakePoint(MAX(2.0, NSMinX(card) - 8.0), real.y) toView:nil];
    NSInteger wn = win.windowNumber;
    NSTimeInterval ts = [[NSProcessInfo processInfo] systemUptime];
    NSEvent *out = [NSEvent mouseEventWithType:NSEventTypeMouseMoved location:away modifierFlags:0
                                     timestamp:ts windowNumber:wn context:nil eventNumber:0
                                    clickCount:0 pressure:0];
    NSEvent *back = [NSEvent mouseEventWithType:NSEventTypeMouseMoved location:real modifierFlags:0
                                      timestamp:ts windowNumber:wn context:nil eventNumber:0
                                     clickCount:0 pressure:0];
    if (out) [win sendEvent:out];
    if (back) [win sendEvent:back];
}

static void voxcord_row_clicked(void *self_ptr) {
    VoxcordClickCtx *ctx = (VoxcordClickCtx *)self_ptr;
    int tab = ctx ? ctx->tab_id : 1;
    g_last_voxcord_click_ms = now_ms();
    g_active_voxcord_tab = tab;

    char buf[96];
    snprintf(buf, sizeof(buf), "clicked Voxcord sidebar item (tab=%d)", tab);
    voxcord_log(buf);

    dispatch_async(dispatch_get_main_queue(), ^{
        [[VoxcordEmbeddedPanel shared] showTab:tab];
    });
    // After GPUI has finished handling this click, make it re-render the sidebar so the selection
    // highlight moves to our row immediately (instead of on the next hover change).
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(20 * NSEC_PER_MSEC)),
                   dispatch_get_main_queue(), ^{
        voxcord_nudge_sidebar_render();
    });
}

// Rust dyn Fn vtable: [drop_in_place, size (0 => no dealloc!), align, call_once, call_mut, call]
static const uintptr_t g_voxcord_click_vtable[6] = {
    (uintptr_t)voxcord_drop_noop,
    (uintptr_t)0,
    (uintptr_t)8,
    (uintptr_t)voxcord_row_clicked,
    (uintptr_t)voxcord_row_clicked,
    (uintptr_t)voxcord_row_clicked,
};

static void voxcord_call_noop(void *self_ptr) {
    (void)self_ptr;
}

// Zero-sized, do-nothing Box<dyn Fn> — placeholder left inside a group's header Box after we moved
// the real header row out of it.
static const uintptr_t g_voxcord_noop_vtable[6] = {
    (uintptr_t)voxcord_drop_noop,
    (uintptr_t)0,
    (uintptr_t)8,
    (uintptr_t)voxcord_call_noop,
    (uintptr_t)voxcord_call_noop,
    (uintptr_t)voxcord_call_noop,
};

static bool g_logged_group_collapse = false;

// ---- Hooked Vec<SidebarListEntry>::push ----

static PhoenixSidebarEntry make_separator_entry(void) {
    PhoenixSidebarEntry e;
    memset(&e, 0, sizeof(e));
    uint32_t tag = 7;
    memcpy(&e.raw[0], &tag, sizeof(tag));
    return e;
}

static PhoenixSidebarEntry make_heading_entry(const char *title) {
    PhoenixSidebarEntry e;
    memset(&e, 0, sizeof(e));
    uint32_t tag = 2;
    memcpy(&e.raw[0], &tag, sizeof(tag));
    PhoenixSharedString ss = make_inline_shared_string(title);
    memcpy(&e.raw[8], &ss, sizeof(ss));
    return e;
}

static PhoenixSidebarEntry make_voxcord_row(
    const PhoenixSidebarEntry *logout_template,
    const char *id_str,
    const char *label_str,
    int tab_id,
    uint16_t icon
) {
    // Copy exact layout from logout_template so any auxiliary fields (+0x70..0x90) stay valid,
    // then replace every owned field with zero-allocation inline strings & our static vtable.
    PhoenixSidebarEntry e;
    memcpy(&e, logout_template, sizeof(e));

    uint32_t tag = 0;
    memcpy(&e.raw[0], &tag, sizeof(tag));

    PhoenixSharedString id = make_inline_shared_string(id_str);
    memcpy(&e.raw[8], &id, sizeof(id));

    PhoenixSharedString label = make_inline_shared_string(label_str);
    memcpy(&e.raw[32], &label, sizeof(label));

    // badge = None (0xff)
    memset(&e.raw[56], 0, 24);
    e.raw[56] = 0xff;

    // Box<dyn Fn> { data_ptr, vtable_ptr } at +0x50, +0x58
    void *data_ptr = (void *)&g_click_ctxs[tab_id - 1];
    const void *vtable_ptr = (const void *)g_voxcord_click_vtable;
    memcpy(&e.raw[0x50], &data_ptr, sizeof(data_ptr));
    memcpy(&e.raw[0x58], &vtable_ptr, sizeof(vtable_ptr));

    // icon (+0xa0), is_selected (+0xa2), is_danger (+0xa3)
    memcpy(&e.raw[0xa0], &icon, sizeof(icon));
    e.raw[0xa2] = (g_active_voxcord_tab == tab_id) ? 1 : 0;
    e.raw[0xa3] = 0;
    return e;
}

static void hook_push_entry(void *vec, PhoenixSidebarEntry *entry) {
    if (g_in_hook || !entry) {
        g_orig_push_entry(vec, entry);
        return;
    }

    uint32_t tag = 0;
    memcpy(&tag, &entry->raw[0], sizeof(tag));

    // While a VOXCORD page is shown, Discord still believes its last real page is selected and keeps
    // highlighting it (double highlight). Plain rows (tag 0): just clear their selected flag.
    if (g_active_voxcord_tab != 0 && tag == 0) {
        entry->raw[0xa2] = 0; // is_selected
    }
    // A selected category WITH sub-pages (e.g. "Account") is not a flagged row but an expanded group
    // (tag 5) that always draws as selected, sub-items included. Collapse it into its own header row:
    // push the header (Discord's real row — label, icon, click-to-navigate) unselected, and dispose
    // of the rest of the group exactly like Discord would.
    if (g_active_voxcord_tab != 0 && tag == 5 && g_drop_entry) {
        PhoenixSidebarEntry *header = NULL;
        memcpy(&header, &entry->raw[0x50], sizeof(header));
        uint32_t header_tag = 0xffffffff;
        void *header_vtable = NULL;
        if (header) {
            memcpy(&header_tag, &header->raw[0], sizeof(header_tag));
            memcpy(&header_vtable, &header->raw[0x58], sizeof(header_vtable));
        }
        if (header && header_tag <= 1 && header_vtable) {
            // Move the header row out of its Box: `row` now owns its strings, badge and click closure.
            PhoenixSidebarEntry row;
            memcpy(&row, header, sizeof(row));
            row.raw[0xa2] = 0; // is_selected
            // Leave a resource-free row behind in the Box so dropping the group can't double-free.
            PhoenixSharedString empty = make_inline_shared_string("");
            memcpy(&header->raw[0x08], &empty, sizeof(empty));   // id
            memcpy(&header->raw[0x20], &empty, sizeof(empty));   // label
            memset(&header->raw[0x38], 0, 24);                   // badge = None
            header->raw[0x38] = 0xff;
            void *noop_data = (void *)&g_click_ctxs[0];
            const void *noop_vtable = (const void *)g_voxcord_noop_vtable;
            memcpy(&header->raw[0x50], &noop_data, sizeof(noop_data));
            memcpy(&header->raw[0x58], &noop_vtable, sizeof(noop_vtable));
            memset(&header->raw[0x70], 0, 8);                    // Option<..> = None
            g_orig_push_entry(vec, &row);
            g_drop_entry(entry); // the group (sub-nav, children, id, now-empty header Box)
            if (!g_logged_group_collapse) {
                g_logged_group_collapse = true;
                voxcord_log("collapsed Discord's selected settings group while a Voxcord page is shown");
            }
            return;
        }
    }

    // Verify the icon numbering against Discord's own rows (see VOX_ICON_*).
    if (tag == 0 || tag == 5) {
        const uint8_t *row_id = &entry->raw[tag == 5 ? 0x38 : 0x08];
        uint16_t anchor_icon = 0;
        memcpy(&anchor_icon, &entry->raw[0xa0], sizeof(anchor_icon));
        if (shared_string_equals(row_id, "us-Appearance")) {
            if (anchor_icon == 0x1ae) g_icon_anchors_ok |= 1; else g_icon_anchor_bad = true;
        } else if (shared_string_equals(row_id, "us-Accessibility")) {
            if (anchor_icon == 0x001) g_icon_anchors_ok |= 2; else g_icon_anchor_bad = true;
        }
    }

    if (tag == 0) {
        // Borrow a normal row's valid icon ID (first non-logout row)
        if (!shared_string_equals(&entry->raw[8], "us-logout")) {
            uint16_t row_icon = 0;
            memcpy(&row_icon, &entry->raw[0xa0], sizeof(row_icon));
            if (row_icon != 0 && g_borrowed_icon == 0xa2) {
                g_borrowed_icon = row_icon;
            }
            g_orig_push_entry(vec, entry);
            return;
        }

        // Right before "Log Out", inject the native VOXCORD category!
        g_in_hook = true;
        uint16_t icon = g_borrowed_icon;
        const bool own_icons = (g_icon_anchors_ok == 3) && !g_icon_anchor_bad;

        PhoenixSidebarEntry sep1 = make_separator_entry();
        PhoenixSidebarEntry hdr  = make_heading_entry("Voxcord");
        PhoenixSidebarEntry row1 = make_voxcord_row(entry, "voxcord-overview", "Voxcord", 1,
                                                    own_icons ? VOX_ICON_SPARKLES : icon);
        PhoenixSidebarEntry row2 = make_voxcord_row(entry, "voxcord-plugins",  "Plugins", 2,
                                                    own_icons ? VOX_ICON_PUZZLE_PIECE : icon);
        PhoenixSidebarEntry row3 = make_voxcord_row(entry, "voxcord-themes",   "Themes",  3,
                                                    own_icons ? VOX_ICON_PAINTBRUSH_THIN : icon);
        PhoenixSidebarEntry sep2 = make_separator_entry();

        g_orig_push_entry(vec, &sep1);
        g_orig_push_entry(vec, &hdr);
        g_orig_push_entry(vec, &row1);
        g_orig_push_entry(vec, &row2);
        g_orig_push_entry(vec, &row3);
        g_orig_push_entry(vec, &sep2);
        g_in_hook = false;

        if (!g_logged_inject) {
            g_logged_inject = true;
            voxcord_log("injected native Voxcord category (Voxcord, Plugins, Themes) above Log Out");
        }
    }

    g_orig_push_entry(vec, entry);
}

// ---- Safe Apple Silicon ARM64 16-Byte Trampoline Installer ----

static bool install_arm64_hook(void *target_addr, void *replacement_fn, void **out_trampoline) {
    uint32_t *insns = (uint32_t *)target_addr;

    // Verify expected prologue of Vec<SidebarListEntry>::push before touching a single byte:
    //   stp x22, x21, [sp, #-0x30]!   (0xa9bd57f6)
    //   stp x20, x19, [sp, #0x10]     (0xa9014ff4)
    //   stp x29, x30, [sp, #0x20]     (0xa9027bfd)
    //   add x29, sp, #0x20            (0x910083fd)
    if (insns[0] != 0xa9bd57f6 || insns[1] != 0xa9014ff4 ||
        insns[2] != 0xa9027bfd || insns[3] != 0x910083fd) {
        char buf[160];
        snprintf(buf, sizeof(buf),
                 "prologue mismatch at %p (%08x %08x %08x %08x) — skipping hook safely",
                 target_addr, insns[0], insns[1], insns[2], insns[3]);
        voxcord_log(buf);
        return false;
    }

    size_t page_size = (size_t)sysconf(_SC_PAGESIZE);
    void *tramp = mmap(NULL, page_size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (tramp == MAP_FAILED) {
        voxcord_log("mmap trampoline failed");
        return false;
    }

    uint32_t *t = (uint32_t *)tramp;
    t[0] = insns[0];
    t[1] = insns[1];
    t[2] = insns[2];
    t[3] = insns[3];
    t[4] = 0x58000050; // ldr x16, #8
    t[5] = 0xd61f0200; // br  x16
    uint64_t resume_addr = (uint64_t)((uintptr_t)target_addr + 16);
    memcpy(&t[6], &resume_addr, sizeof(resume_addr));

    if (mprotect(tramp, page_size, PROT_READ | PROT_EXEC) != 0) {
        voxcord_log("mprotect RX trampoline failed");
        munmap(tramp, page_size);
        return false;
    }
    sys_icache_invalidate(tramp, 32);

    uintptr_t page_start = (uintptr_t)target_addr & ~(page_size - 1);
    size_t protect_len = ((uintptr_t)target_addr + 16 > page_start + page_size) ? (page_size * 2) : page_size;

    kern_return_t kr = mach_vm_protect(
        mach_task_self(),
        (mach_vm_address_t)page_start,
        (mach_vm_size_t)protect_len,
        FALSE,
        VM_PROT_READ | VM_PROT_WRITE | VM_PROT_COPY
    );
    if (kr != KERN_SUCCESS) {
        char buf[128];
        snprintf(buf, sizeof(buf), "mach_vm_protect RW|COPY failed: %d", (int)kr);
        voxcord_log(buf);
        munmap(tramp, page_size);
        return false;
    }

    uint32_t patch[4];
    patch[0] = 0x58000050; // ldr x16, #8
    patch[1] = 0xd61f0200; // br  x16
    uint64_t dst_addr = (uint64_t)(uintptr_t)replacement_fn;
    memcpy(&patch[2], &dst_addr, sizeof(dst_addr));
    memcpy(target_addr, patch, sizeof(patch));

    kr = mach_vm_protect(
        mach_task_self(),
        (mach_vm_address_t)page_start,
        (mach_vm_size_t)protect_len,
        FALSE,
        VM_PROT_READ | VM_PROT_EXECUTE
    );
    if (kr != KERN_SUCCESS) {
        voxcord_log("mach_vm_protect RX restore failed");
    }
    sys_icache_invalidate(target_addr, 16);

    *out_trampoline = tramp;
    return true;
}

// ---- Constructor ----

__attribute__((constructor))
static void voxcord_native_init(void) {
    uint32_t path_len = 0;
    _NSGetExecutablePath(NULL, &path_len);
    char *exe_path = (char *)calloc(1, path_len + 1);
    if (exe_path) {
        if (_NSGetExecutablePath(exe_path, &path_len) == 0) {
            const char *base = strrchr(exe_path, '/');
            base = base ? base + 1 : exe_path;
            if (strcmp(base, "Discord") != 0) {
                free(exe_path);
                return;
            }
        }
        free(exe_path);
    }

    // Skip first pass before Phoenix self-execve with malloc env (Exp 0.2)
    if (getenv("DISCORD_DESKTOP_MALLOC_REEXEC") == NULL) {
        return;
    }

    const char *ui_url = getenv("VOXCORD_UI_URL");
    if (ui_url && ui_url[0] != '\0') {
        snprintf(g_ui_base_url, sizeof(g_ui_base_url), "%s", ui_url);
    }

    uint64_t rva = 0x3381c4ULL;
    const char *rva_env = getenv("VOXCORD_SETTINGS_RVA");
    if (rva_env && rva_env[0] != '\0') {
        uint64_t parsed = strtoull(rva_env, NULL, 0);
        if (parsed != 0) rva = parsed;
    }

    const struct mach_header_64 *hdr = (const struct mach_header_64 *)_dyld_get_image_header(0);
    if (!hdr) {
        voxcord_log("failed to get main image header");
        return;
    }
    void *target = (void *)((uintptr_t)hdr + (uintptr_t)rva);

    // drop_in_place::<SidebarListEntry>: only used if its prologue matches this Discord build.
    {
        const uint32_t *d = (const uint32_t *)((uintptr_t)hdr + (uintptr_t)0x2da208ULL);
        static const uint32_t expect[5] = { 0xa9be4ff4, 0xa9017bfd, 0x910043fd, 0xb9400008, 0x51000909 };
        if (memcmp(d, expect, sizeof(expect)) == 0) {
            g_drop_entry = (DropEntryFn)(uintptr_t)d;
        } else {
            voxcord_log("entry drop fn prologue mismatch; selected-group collapse disabled");
        }
    }

    void *tramp = NULL;
    if (install_arm64_hook(target, (void *)hook_push_entry, &tramp)) {
        g_orig_push_entry = (PushEntryFn)tramp;
        char buf[160];
        snprintf(buf, sizeof(buf),
                 "installed live Settings sidebar push hook at %p (rva=0x%llx, ui=%s)",
                 target, (unsigned long long)rva, g_ui_base_url);
        voxcord_log(buf);
    }
}
