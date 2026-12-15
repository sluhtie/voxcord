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
#import <WebKit/WebKit.h>
#import <objc/runtime.h>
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
//   tag = 7: Horizontal Separator
typedef struct {
    uint8_t raw[168];
} PhoenixSidebarEntry;

_Static_assert(sizeof(PhoenixSharedString) == 24, "PhoenixSharedString must be 24 bytes");
_Static_assert(sizeof(PhoenixSidebarEntry) == 168, "PhoenixSidebarEntry must be 168 bytes");

typedef void (*PushEntryFn)(void *vec, PhoenixSidebarEntry *entry);

// ---- Globals ----

static PushEntryFn g_orig_push_entry = NULL;
static char g_ui_base_url[256] = "http://127.0.0.1:18445";

// External (non-static) so the page-selector asm replacement can reference it via @PAGE.
volatile int g_active_voxcord_tab = 0; // 0=none, 1=overview, 2=plugins, 3=themes

// Dynamic native page text. Discord renders its "not ported" placeholder from a (ptr,len) &str;
// we swap that for g_vox_text / g_vox_text_len (built per tab on click) while a Voxcord tab is
// active and the string being stashed is exactly the placeholder's default. These are external
// so the outlined-helper asm override can reference them via @PAGE.
char g_vox_text[4096] = "Voxcord";
volatile uint64_t g_vox_text_len = 7;
volatile uintptr_t g_notported_addr = 0; // runtime address of Discord's placeholder default &str

static char g_config_path[1024] = {0}; // VOXCORD_CONFIG_PATH (for reading plugin on/off state)
static char g_ui_token[256] = {0};     // VOXCORD_UI_TOKEN   (for POSTing plugin toggles)

// Built-in plugins, in display order. The row index on the Plugins page maps 1:1 to this table
// (used for click-to-toggle hit-testing).
typedef struct {
    const char *id;
    const char *name;
} VoxPlugin;
static const VoxPlugin g_plugins[] = {
    {"dev.voxcord.message-logger", "MessageLogger"},
    {"dev.voxcord.silent-typing", "SilentTyping"},
    {"dev.voxcord.local-nicknames", "LocalNicknames"},
    {"dev.voxcord.clean-links", "CleanLinks"},
    {"dev.voxcord.no-reply-mention", "NoReplyMention"},
};
#define VOX_PLUGIN_COUNT ((int)(sizeof(g_plugins) / sizeof(g_plugins[0])))

// Rendered source of truth for plugin on/off (synced from config when the Plugins page opens,
// flipped optimistically on a toggle click so the UI updates instantly).
static bool g_plugin_enabled[VOX_PLUGIN_COUNT];

// Built-in themes, in display order (must match the themes/ ids).
static const VoxPlugin g_themes[] = {
    {"voxcord-obsidian", "Voxcord Obsidian"},
    {"catppuccin-mocha", "Catppuccin Mocha"},
    {"dracula", "Dracula"},
    {"nord", "Nord"},
    {"rose-pine", "Rose Pine"},
};
#define VOX_THEME_COUNT ((int)(sizeof(g_themes) / sizeof(g_themes[0])))
static int g_active_theme_idx = 0; // index into g_themes of the active theme

// Content-area hit-test calibration for the Plugins page (content-view top-origin points).
// The list is top-anchored, so these are stable across window heights. Verified live.
#define VOX_PLUGINS_FIRST_Y 267.0
#define VOX_PLUGINS_ROW_H 20.0
#define VOX_CONTENT_LEFT_X 505.0

// Diagnostics: dump the real sidebar rows of the next build(s) to the log so we can find the
// field Discord uses for its "selected" highlight. Bounded to a few dumps per launch.
static volatile int g_diag_dump_pending = 1; // also dump the very first build (nothing active)
static volatile int g_diag_dumps_done = 0;
static volatile int64_t g_last_voxcord_click_ms = 0;
static volatile uint16_t g_borrowed_icon = 0xa2;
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

// Copies an inline (tag <= 23) or static (tag 24) SharedString into a C buffer for logging.
static void shared_string_to_c(const uint8_t *ss, char *out, size_t cap) {
    if (cap == 0) return;
    out[0] = '\0';
    uint8_t tag = ss[0];
    const char *p = NULL;
    size_t len = 0;
    if (tag <= 23) {
        p = (const char *)(ss + 1);
        len = tag;
    } else if (tag == 24) {
        memcpy(&p, ss + 8, sizeof(p));
        memcpy(&len, ss + 16, sizeof(len));
    } else {
        snprintf(out, cap, "<tag%u>", (unsigned)tag);
        return;
    }
    if (!p) return;
    if (len >= cap) len = cap - 1;
    memcpy(out, p, len);
    out[len] = '\0';
}

// Makes Discord re-render its whole window on the next frame, the same way a focus change
// does: re-sends "window became key" to the window's delegate. Discord's UI layer handles
// that by refreshing the window (and defers the work to its own executor), which re-renders
// the cached settings content view so the page-selector override takes effect.
// Strategy is selectable via VOXCORD_REDRAW_MODE so several can be tried without rebuilding:
//   keytoggle  - (default) really move key focus to a hidden helper window and back; this is
//                what a screenshot did and is the only strategy verified live to redraw
//   backing    - backing-properties change (tested: contentView is a plain NSView → no effect)
//   appearance - effective-appearance change (untested; same contentView caveat)
//   key        - re-send windowDidBecomeKey: (tested: no effect)
static NSWindow *g_focus_helper = nil;

static void voxcord_log_redraw_once(const char *mode, const char *detail) {
    static char logged[8][16];
    static int nlogged = 0;
    for (int i = 0; i < nlogged; i++) {
        if (strcmp(logged[i], mode) == 0) return;
    }
    if (nlogged < 8) {
        snprintf(logged[nlogged++], sizeof(logged[0]), "%s", mode);
    }
    char buf[200];
    snprintf(buf, sizeof(buf), "full redraw requested via mode=%s (%s)", mode, detail);
    voxcord_log(buf);
}

static void voxcord_request_full_redraw(void) {
    static bool logged_missing = false;
    NSWindow *win = [NSApp keyWindow] ?: [NSApp mainWindow];
    if (!win || !win.isKeyWindow) {
        if (!logged_missing) {
            logged_missing = true;
            voxcord_log("full redraw skipped: Discord window is not key");
        }
        return;
    }

    const char *mode = getenv("VOXCORD_REDRAW_MODE");
    if (!mode || !mode[0]) mode = "keytoggle";
    NSView *view = win.contentView;

    if (strcmp(mode, "backing") == 0) {
        if ([view respondsToSelector:@selector(viewDidChangeBackingProperties)]) {
            [view viewDidChangeBackingProperties];
            voxcord_log_redraw_once(mode, object_getClassName(view));
        } else {
            voxcord_log_redraw_once(mode, "view does not respond");
        }
        return;
    }
    if (strcmp(mode, "appearance") == 0) {
        if ([view respondsToSelector:@selector(viewDidChangeEffectiveAppearance)]) {
            [view viewDidChangeEffectiveAppearance];
            voxcord_log_redraw_once(mode, object_getClassName(view));
        } else {
            voxcord_log_redraw_once(mode, "view does not respond");
        }
        return;
    }
    if (strcmp(mode, "keytoggle") == 0) {
        if (!g_focus_helper) {
            g_focus_helper = [[NSWindow alloc] initWithContentRect:NSMakeRect(-20000, -20000, 1, 1)
                                                         styleMask:NSWindowStyleMaskTitled
                                                           backing:NSBackingStoreBuffered
                                                             defer:NO];
            g_focus_helper.alphaValue = 0.0;
            g_focus_helper.releasedWhenClosed = NO;
            g_focus_helper.excludedFromWindowsMenu = YES;
        }
        NSWindow *discordWin = win;
        [g_focus_helper orderFrontRegardless];
        [g_focus_helper makeKeyWindow];
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(40 * NSEC_PER_MSEC)),
                       dispatch_get_main_queue(), ^{
                           [discordWin makeKeyAndOrderFront:nil];
                           [g_focus_helper orderOut:nil];
                       });
        voxcord_log_redraw_once(mode, "helper window");
        return;
    }

    // mode == "key" (or unknown): re-send windowDidBecomeKey:
    id target = nil;
    if ([win.delegate respondsToSelector:@selector(windowDidBecomeKey:)]) {
        target = win.delegate;
    } else if ([win respondsToSelector:@selector(windowDidBecomeKey:)]) {
        target = win;
    }
    if (!target) {
        if (!logged_missing) {
            logged_missing = true;
            voxcord_log("full redraw skipped: no windowDidBecomeKey: responder");
        }
        return;
    }
    NSNotification *note =
        [NSNotification notificationWithName:NSWindowDidBecomeKeyNotification object:win];
    [target windowDidBecomeKey:note];
    voxcord_log_redraw_once("key", object_getClassName(target));
}

// ---- Native Embedded WKWebView Panel Inside Discord's NSWindow ----

@interface VoxcordEmbeddedPanel : NSObject
@property (nonatomic, strong) WKWebView *webView;
@property (nonatomic, strong) NSView *containerView;
@property (nonatomic, weak) NSWindow *attachedWindow;
@property (nonatomic, assign) BOOL loadedOnce;
@property (nonatomic, assign) int currentTab;
@property (nonatomic, strong) NSTimer *resizeTimer;
@property (nonatomic, strong) id keyMonitor;
@property (nonatomic, strong) id clickMonitor;
@property (nonatomic, assign) CGFloat sidebarRightEdge;
+ (instancetype)shared;
- (void)showTab:(int)tab;
- (void)hidePanel;
@end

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

        // Track sidebar clicks: if user clicks any non-Voxcord area of Discord (another Settings tab
        // or the Settings close X button), hide the embedded panel cleanly.
        _clickMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown handler:^NSEvent *(NSEvent *ev) {
            NSWindow *win = ev.window;
            if (win && win.contentView) {
                NSPoint pt = ev.locationInWindow;
                CGFloat winW = win.contentView.bounds.size.width;
                if (pt.x > 16.0 && pt.x < winW * 0.45) {
                    CGFloat estRight = MAX(260.0, pt.x + 115.0);
                    if (estRight < winW * 0.48) {
                        weakSelf.sidebarRightEdge = estRight;
                    }
                }
                // Check if click is outside our embedded WKWebView container
                if (weakSelf.containerView && !weakSelf.containerView.hidden) {
                    NSPoint inWin = [win.contentView convertPoint:pt fromView:nil];
                    if (!NSPointInRect(inWin, weakSelf.containerView.frame)) {
                        int64_t clickAt = now_ms();
                        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, (int64_t)(65 * NSEC_PER_MSEC)),
                                       dispatch_get_main_queue(), ^{
                            if (g_last_voxcord_click_ms < clickAt - 10) {
                                g_active_voxcord_tab = 0;
                                [weakSelf hidePanel];
                            }
                        });
                    }
                }
            }
            return ev;
        }];

        _resizeTimer = [NSTimer scheduledTimerWithTimeInterval:0.25 repeats:YES block:^(NSTimer * _Nonnull timer) {
            (void)timer;
            if (weakSelf.containerView && !weakSelf.containerView.hidden) {
                [weakSelf updateFrame];
            }
        }];
    }
    return self;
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
        self.containerView.layer.cornerRadius = 0.0;
        self.containerView.layer.masksToBounds = YES;
        self.containerView.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;

        WKWebViewConfiguration *cfg = [[WKWebViewConfiguration alloc] init];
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
    CGFloat leftX = self.sidebarRightEdge > 220.0 ? self.sidebarRightEdge : MAX(260.0, bounds.size.width * 0.27);
    if (leftX > bounds.size.width - 420.0) {
        leftX = MAX(220.0, bounds.size.width * 0.24);
    }
    // Fill the whole settings content region (sidebar's right edge → window edges).
    // Only a thin top inset clears the macOS traffic-light / drag strip; the page's
    // own 60px top padding supplies Discord's native content breathing room, and the
    // flush right/bottom edges remove any "floating card" seam.
    CGFloat topInset = 28.0;
    CGFloat bottomInset = 0.0;
    CGFloat rightInset = 0.0;
    CGFloat w = MAX(380.0, bounds.size.width - leftX - rightInset);
    CGFloat h = MAX(320.0, bounds.size.height - topInset - bottomInset);

    NSRect target = NSMakeRect(leftX, bottomInset, w, h);
    if (!NSEqualRects(self.containerView.frame, target)) {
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
    if (self.containerView) {
        self.containerView.hidden = YES;
    }
}

@end

// ---- Zero-Sized Rust Box<dyn Fn> Static Vtable for Our Sidebar Rows ----

static void voxcord_drop_noop(void *self_ptr) {
    (void)self_ptr;
}

// Reads a plugin's on/off state from VOXCORD_CONFIG_PATH. Plugins default to ENABLED when there
// is no explicit `enabled = false` in their `[plugins."<id>"]` section. Heuristic TOML scan
// (no parser in the dylib); safe because the config is small and simple.
static bool voxcord_plugin_enabled(const char *id) {
    if (!g_config_path[0]) return true;
    FILE *f = fopen(g_config_path, "r");
    if (!f) return true;
    static char cfg[16384];
    size_t n = fread(cfg, 1, sizeof(cfg) - 1, f);
    fclose(f);
    cfg[n] = '\0';
    char *p = strstr(cfg, id);
    if (!p) return true;
    char *next = strstr(p, "\n[");
    size_t region = next ? (size_t)(next - p) : strlen(p);
    char *en = NULL;
    for (char *q = p; q + 7 <= p + region; q++) {
        if (strncmp(q, "enabled", 7) == 0) {
            en = q;
            break;
        }
    }
    if (!en) return true;
    char *fv = strstr(en, "false");
    return !(fv && (size_t)(fv - p) < region);
}

// Refreshes g_plugin_enabled[] from the config file.
static void voxcord_sync_plugin_state(void) {
    for (int i = 0; i < VOX_PLUGIN_COUNT; i++) {
        g_plugin_enabled[i] = voxcord_plugin_enabled(g_plugins[i].id);
    }
}

// Refreshes g_active_theme_idx from config.toml (`active_theme = "<id>"`).
static void voxcord_sync_active_theme(void) {
    g_active_theme_idx = 0;
    if (!g_config_path[0]) return;
    FILE *f = fopen(g_config_path, "r");
    if (!f) return;
    static char cfg[16384];
    size_t n = fread(cfg, 1, sizeof(cfg) - 1, f);
    fclose(f);
    cfg[n] = '\0';
    char *p = strstr(cfg, "active_theme");
    if (!p) return;
    char *q = strchr(p, '"');
    if (!q) return;
    q++;
    char *e = strchr(q, '"');
    if (!e) return;
    size_t len = (size_t)(e - q);
    for (int i = 0; i < VOX_THEME_COUNT; i++) {
        if (strlen(g_themes[i].id) == len && strncmp(g_themes[i].id, q, len) == 0) {
            g_active_theme_idx = i;
            return;
        }
    }
}

// Fire-and-forget POST to the Companion server to apply a theme (rebuilds the clone & restarts).
static void voxcord_http_apply_theme(const char *id) {
    if (!g_ui_token[0]) return;
    @autoreleasepool {
        NSString *urlStr = [NSString stringWithFormat:@"%s/api/themes/apply", g_ui_base_url];
        NSURL *url = [NSURL URLWithString:urlStr];
        if (!url) return;
        NSMutableURLRequest *req = [NSMutableURLRequest requestWithURL:url];
        req.HTTPMethod = @"POST";
        [req setValue:[NSString stringWithUTF8String:g_ui_token]
            forHTTPHeaderField:@"X-Voxcord-Token"];
        [req setValue:@"application/json" forHTTPHeaderField:@"Content-Type"];
        NSString *body =
            [NSString stringWithFormat:@"{\"id\":\"%s\",\"restart\":true}", id];
        req.HTTPBody = [body dataUsingEncoding:NSUTF8StringEncoding];
        [[[NSURLSession sharedSession] dataTaskWithRequest:req
                                         completionHandler:^(NSData *d, NSURLResponse *r,
                                                             NSError *e) {
                                             (void)d;
                                             (void)r;
                                             (void)e;
                                         }] resume];
    }
}

// Fire-and-forget POST to the Companion server to toggle a plugin live (config + IPC apply).
static void voxcord_http_toggle(const char *id, bool enabled) {
    if (!g_ui_token[0]) return;
    @autoreleasepool {
        NSString *urlStr = [NSString stringWithFormat:@"%s/api/plugins/toggle", g_ui_base_url];
        NSURL *url = [NSURL URLWithString:urlStr];
        if (!url) return;
        NSMutableURLRequest *req = [NSMutableURLRequest requestWithURL:url];
        req.HTTPMethod = @"POST";
        [req setValue:[NSString stringWithUTF8String:g_ui_token]
            forHTTPHeaderField:@"X-Voxcord-Token"];
        [req setValue:@"application/json" forHTTPHeaderField:@"Content-Type"];
        NSString *body = [NSString stringWithFormat:@"{\"id\":\"%s\",\"enabled\":%s}", id,
                                                    enabled ? "true" : "false"];
        req.HTTPBody = [body dataUsingEncoding:NSUTF8StringEncoding];
        [[[NSURLSession sharedSession] dataTaskWithRequest:req
                                         completionHandler:^(NSData *d, NSURLResponse *r,
                                                             NSError *e) {
                                             (void)d;
                                             (void)r;
                                             (void)e;
                                         }] resume];
    }
}

// Builds the dynamic native page text for a Voxcord tab into g_vox_text, with live plugin state.
static void voxcord_build_page_text(int tab) {
    size_t cap = sizeof(g_vox_text);
    int off = 0;
    switch (tab) {
        case 2: // Plugins — live on/off per plugin (from g_plugin_enabled)
            off += snprintf(g_vox_text + off, cap - off, "Plugins\n\n");
            for (int i = 0; i < VOX_PLUGIN_COUNT && (size_t)off < cap; i++) {
                const char *mark = g_plugin_enabled[i] ? "●" : "○";
                off += snprintf(g_vox_text + off, cap - off, "%s  %s\n", mark, g_plugins[i].name);
            }
            off += snprintf(g_vox_text + off, cap - off, "\nClick a plugin to toggle it.");
            break;
        case 3: // Themes — active theme marked
            off += snprintf(g_vox_text + off, cap - off, "Themes\n\n");
            for (int i = 0; i < VOX_THEME_COUNT && (size_t)off < cap; i++) {
                const char *mark = (i == g_active_theme_idx) ? "●" : "○";
                off += snprintf(g_vox_text + off, cap - off, "%s  %s\n", mark, g_themes[i].name);
            }
            off += snprintf(g_vox_text + off, cap - off,
                            "\nClick a theme to apply it (Discord restarts).");
            break;
        default: // Voxcord overview
            off += snprintf(g_vox_text + off, cap - off,
                            "Voxcord\n\n"
                            "Native client mod for Discord Phoenix.\n"
                            "Open Plugins or Themes in the sidebar.");
            break;
    }
    if (off < 0) off = 0;
    if ((size_t)off >= cap) off = (int)cap - 1;
    g_vox_text_len = (uint64_t)off;
}

// Phase 3b diagnostic: GPUI invokes this row's Box<dyn Fn> on click. We log the extra
// argument registers (x1..x4) it passes so we can learn the click-handler ABI — if Discord
// hands us a &mut Window / &mut App (GPUI context), we can drive a native re-render from here.
// Reading these registers is harmless whether or not they carry real pointers.
static void voxcord_row_clicked(void *self_ptr, void *a1, void *a2, void *a3, void *a4) {
    VoxcordClickCtx *ctx = (VoxcordClickCtx *)self_ptr;
    int tab = ctx ? ctx->tab_id : 1;
    g_last_voxcord_click_ms = now_ms();
    if (tab == 2) voxcord_sync_plugin_state(); // refresh on/off from config when opening Plugins
    if (tab == 3) voxcord_sync_active_theme();  // refresh active theme when opening Themes
    voxcord_build_page_text(tab);
    g_active_voxcord_tab = tab;

    char buf[200];
    snprintf(buf, sizeof(buf),
             "clicked Voxcord row tab=%d  self=%p  args: x1=%p x2=%p x3=%p x4=%p", tab, self_ptr,
             a1, a2, a3, a4);
    voxcord_log(buf);

    // Phase 3b, Milestone A — Step 2: clear the active-tab state on any click / ESC so that
    // navigating to a real Discord category renders it normally again. The monitor fires on
    // mouse-DOWN (clearing the flag); a Voxcord row re-sets the flag afterwards via this very
    // action handler, so a Voxcord page stays shown while a real category does not.
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown
                                              handler:^NSEvent *(NSEvent *ev) {
                                                  // On the Plugins / Themes pages, a click on a
                                                  // row acts on it (toggle plugin / apply theme)
                                                  // and keeps the page open.
                                                  int t = g_active_voxcord_tab;
                                                  if ((t == 2 || t == 3) && ev.window &&
                                                      ev.window.contentView) {
                                                      NSView *cv = ev.window.contentView;
                                                      NSPoint p = [cv convertPoint:ev.locationInWindow
                                                                          fromView:nil];
                                                      CGFloat topY = cv.bounds.size.height - p.y;
                                                      int count = (t == 2) ? VOX_PLUGIN_COUNT
                                                                           : VOX_THEME_COUNT;
                                                      CGFloat rel = topY - VOX_PLUGINS_FIRST_Y;
                                                      int idx = (int)((rel + VOX_PLUGINS_ROW_H / 2.0) /
                                                                      VOX_PLUGINS_ROW_H);
                                                      if (p.x > VOX_CONTENT_LEFT_X &&
                                                          rel >= -VOX_PLUGINS_ROW_H / 2.0 && idx >= 0 &&
                                                          idx < count) {
                                                          if (t == 2) {
                                                              bool ns = !g_plugin_enabled[idx];
                                                              g_plugin_enabled[idx] = ns;
                                                              voxcord_http_toggle(g_plugins[idx].id, ns);
                                                              voxcord_build_page_text(2);
                                                              char b[128];
                                                              snprintf(b, sizeof(b),
                                                                       "toggled plugin %s -> %s (row %d)",
                                                                       g_plugins[idx].id,
                                                                       ns ? "on" : "off", idx);
                                                              voxcord_log(b);
                                                          } else {
                                                              g_active_theme_idx = idx;
                                                              voxcord_http_apply_theme(g_themes[idx].id);
                                                              voxcord_build_page_text(3);
                                                              char b[128];
                                                              snprintf(b, sizeof(b),
                                                                       "applying theme %s (row %d) — "
                                                                       "Discord will restart",
                                                                       g_themes[idx].id, idx);
                                                              voxcord_log(b);
                                                          }
                                                          dispatch_async(dispatch_get_main_queue(), ^{
                                                              voxcord_request_full_redraw();
                                                          });
                                                          return ev; // keep the page open
                                                      }
                                                  }
                                                  g_active_voxcord_tab = 0;
                                                  return ev;
                                              }];
        [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown
                                              handler:^NSEvent *(NSEvent *ev) {
                                                  if (ev.keyCode == 53) g_active_voxcord_tab = 0;
                                                  return ev;
                                              }];
    });

    // Our own action does not make Discord redraw its (cached) content area. A window focus
    // change does: it triggers a full-window refresh (observed live: a macOS screenshot made the
    // Voxcord page appear). Re-send "window became key" once GPUI has finished handling this
    // click, so the next frame re-renders everything and the page-selector override routes the
    // content to the native Voxcord page.
    g_diag_dump_pending = 1; // dump the next sidebar build (diagnostics for row selection)
    dispatch_async(dispatch_get_main_queue(), ^{
        voxcord_request_full_redraw();
    });
    (void)a1;
    (void)a2;
    (void)a3;
    (void)a4;

    // Webview intentionally still DISABLED during Milestone A (native content WIP).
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

    // Diagnostics: non-row entries (headings, separators, and — as it turned out — the
    // *selected* row, which is a different variant) are logged with their first 0x40 bytes.
    if (tag != 0 && g_diag_dump_pending && g_diag_dumps_done < 6) {
        char s8[48], s20[48], hex[2 * 0x40 + 1];
        shared_string_to_c(&entry->raw[8], s8, sizeof(s8));
        shared_string_to_c(&entry->raw[0x20], s20, sizeof(s20));
        for (int i = 0; i < 0x40; i++) {
            snprintf(&hex[2 * i], 3, "%02x", entry->raw[i]);
        }
        char line[320];
        snprintf(line, sizeof(line), "diag entry tag=%u s8=%s s20=%s 00..40=%s", tag, s8, s20,
                 hex);
        voxcord_log(line);
    }

    if (tag == 0) {
        // Borrow a normal row's valid icon ID (first non-logout row)
        if (!shared_string_equals(&entry->raw[8], "us-logout")) {
            uint16_t row_icon = 0;
            memcpy(&row_icon, &entry->raw[0xa0], sizeof(row_icon));
            if (row_icon != 0 && g_borrowed_icon == 0xa2) {
                g_borrowed_icon = row_icon;
            }

            // Diagnostics: log this row's id/label and tail bytes (0x60..0xa8) so we can find
            // the field behind Discord's "selected" highlight.
            if (g_diag_dump_pending && g_diag_dumps_done < 6) {
                char id[48], label[48], hex[2 * 0x48 + 1];
                shared_string_to_c(&entry->raw[8], id, sizeof(id));
                shared_string_to_c(&entry->raw[0x20], label, sizeof(label));
                for (int i = 0; i < 0x48; i++) {
                    snprintf(&hex[2 * i], 3, "%02x", entry->raw[0x60 + i]);
                }
                char line[320];
                snprintf(line, sizeof(line), "diag row flag=%d id=%s label=%s 60..a8=%s",
                         (int)g_active_voxcord_tab, id, label, hex);
                voxcord_log(line);
            }

            // While a Voxcord page is shown, only our row should look selected.
            if (g_active_voxcord_tab != 0) {
                entry->raw[0xa2] = 0;
            }

            g_orig_push_entry(vec, entry);
            return;
        }

        // End of this sidebar build: close out a pending diagnostics dump.
        if (g_diag_dump_pending && g_diag_dumps_done < 6) {
            g_diag_dump_pending = 0;
            g_diag_dumps_done++;
            voxcord_log("diag end of sidebar build");
        }

        // Right before "Log Out", inject the native VOXCORD category!
        g_in_hook = true;
        uint16_t icon = g_borrowed_icon;

        PhoenixSidebarEntry sep1 = make_separator_entry();
        PhoenixSidebarEntry hdr  = make_heading_entry("VOXCORD");
        PhoenixSidebarEntry row1 = make_voxcord_row(entry, "voxcord-overview", "Voxcord", 1, icon);
        PhoenixSidebarEntry row2 = make_voxcord_row(entry, "voxcord-plugins",  "Plugins", 2, icon);
        PhoenixSidebarEntry row3 = make_voxcord_row(entry, "voxcord-themes",   "Themes",  3, icon);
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
            voxcord_log("injected native VOXCORD category (Voxcord, Plugins, Themes) above Log Out");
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

// ---- Phase 3b: transparent hook on the native settings-content placeholder render ----
//
// Discord already invokes this render for our unknown Voxcord panels. Step 1 (Milestone A)
// installs a transparent pass-through: it proves the hook holds in the live app WITHOUT
// changing what gets drawn (Discord still renders its normal placeholder; the WKWebView
// panel still overlays it). The hand-written thunk preserves every argument register, the
// FP arg registers, AND the indirect-result register x8 (this render returns its element
// via sret), then tail-jumps to the trampoline which runs the original prologue and resumes.

void *g_orig_placeholder = NULL; // trampoline -> original placeholder render
static volatile bool g_logged_ph_fire = false;

__attribute__((used)) void voxcord_on_placeholder_fire(void) {
    if (!g_logged_ph_fire) {
        g_logged_ph_fire = true;
        voxcord_log("placeholder settings-content render hook fired (transparent pass-through)");
    }
}

// Naked thunk: save x0-x8, q0-q7 and x30; log once; restore; tail-jump to the trampoline.
__asm__(".section __TEXT,__text\n"
        ".p2align 2\n"
        ".globl _voxcord_placeholder_thunk\n"
        "_voxcord_placeholder_thunk:\n"
        "    stp q0, q1, [sp, #-0xe0]!\n"
        "    stp q2, q3, [sp, #0x20]\n"
        "    stp q4, q5, [sp, #0x40]\n"
        "    stp q6, q7, [sp, #0x60]\n"
        "    stp x0, x1, [sp, #0x80]\n"
        "    stp x2, x3, [sp, #0x90]\n"
        "    stp x4, x5, [sp, #0xa0]\n"
        "    stp x6, x7, [sp, #0xb0]\n"
        "    stp x8, x30, [sp, #0xc0]\n"
        "    bl  _voxcord_on_placeholder_fire\n"
        "    ldp x8, x30, [sp, #0xc0]\n"
        "    ldp x6, x7, [sp, #0xb0]\n"
        "    ldp x4, x5, [sp, #0xa0]\n"
        "    ldp x2, x3, [sp, #0x90]\n"
        "    ldp x0, x1, [sp, #0x80]\n"
        "    ldp q6, q7, [sp, #0x60]\n"
        "    ldp q4, q5, [sp, #0x40]\n"
        "    ldp q2, q3, [sp, #0x20]\n"
        "    ldp q0, q1, [sp], #0xe0\n"
        "    adrp x16, _g_orig_placeholder@PAGE\n"
        "    add  x16, x16, _g_orig_placeholder@PAGEOFF\n"
        "    ldr  x16, [x16]\n"
        "    br   x16\n");
extern void voxcord_placeholder_thunk(void);

// ---- Phase 3b, Milestone A — Step 2: route our panels to the placeholder render ----
//
// Discord's settings content dispatchers call this tiny page selector to turn the byte enum
// at [view+0x18] into a discriminant; discriminant ∉ {0,1} routes BOTH dispatchers to the
// placeholder render (verified via decompiler). We fully replace the selector: it faithfully
// reproduces the original (so normal settings pages are unaffected) and, only while a Voxcord
// tab is active, forces discriminant 2 so the next content render lands on the placeholder
// (which our hook will turn into native Voxcord content). Forcing 2 is crash-safe: both
// dispatchers handle it via an if/else default, not a jump table.
//
// Original selector (leaf, no calls):
//     ldrb w8,[x0,#0x18]; sub x9,x8,#1; cmp w8,#1; csel x9,x9,xzr,hi; ret
// Returns the discriminant in x9 and leaves x8 = raw byte (a dispatcher reads x8&1 when x9==0).
__asm__(".section __TEXT,__text\n"
        ".p2align 2\n"
        ".globl _voxcord_selector_repl\n"
        "_voxcord_selector_repl:\n"
        "    ldrb w8, [x0, #0x18]\n"
        "    sub  x9, x8, #1\n"
        "    cmp  w8, #1\n"
        "    csel x9, x9, xzr, hi\n"
        "    adrp x16, _g_active_voxcord_tab@PAGE\n"
        "    add  x16, x16, _g_active_voxcord_tab@PAGEOFF\n"
        "    ldr  w16, [x16]\n"
        "    cbz  w16, 1f\n"
        "    mov  x9, #2\n"
        "1:\n"
        "    ret\n");
extern void voxcord_selector_repl(void);
static void *g_selector_tramp = NULL; // unused (full replacement); kept for installer API.

// Override of the LLVM-outlined helper that stashes a (ptr,len) &str for the placeholder page
// (`stp x8,x9,[sp,#0x30]; mov w8,#1; stp x8,xzr,[sp,#0x40]; ret`). This helper is shared across
// the binary, so we override ONLY when a Voxcord tab is active AND the string being stashed is
// exactly the placeholder's default string — then we substitute g_vox_text / g_vox_text_len.
// Everything else is reproduced faithfully. x16/x17 are caller-saved (safe to use in a leaf).
__asm__(".section __TEXT,__text\n"
        ".p2align 2\n"
        ".globl _voxcord_defstr_repl\n"
        "_voxcord_defstr_repl:\n"
        "    adrp x16, _g_active_voxcord_tab@PAGE\n"
        "    add  x16, x16, _g_active_voxcord_tab@PAGEOFF\n"
        "    ldr  w16, [x16]\n"
        "    cbz  w16, 1f\n"
        "    adrp x17, _g_notported_addr@PAGE\n"
        "    add  x17, x17, _g_notported_addr@PAGEOFF\n"
        "    ldr  x17, [x17]\n"
        "    cmp  x8, x17\n"
        "    b.ne 1f\n"
        "    adrp x8, _g_vox_text@PAGE\n"
        "    add  x8, x8, _g_vox_text@PAGEOFF\n"
        "    adrp x9, _g_vox_text_len@PAGE\n"
        "    add  x9, x9, _g_vox_text_len@PAGEOFF\n"
        "    ldr  x9, [x9]\n"
        "1:\n"
        "    stp  x8, x9, [sp, #0x30]\n"
        "    mov  w8, #1\n"
        "    stp  x8, xzr, [sp, #0x40]\n"
        "    ret\n");
extern void voxcord_defstr_repl(void);
static void *g_defstr_tramp = NULL; // unused (full replacement)

// True if an instruction is PC-relative (unsafe to relocate into a trampoline).
static bool insn_is_pc_relative(uint32_t w) {
    if ((w & 0x1F000000) == 0x10000000) return true; // ADR / ADRP
    if ((w & 0x7C000000) == 0x14000000) return true; // B / BL
    if ((w & 0xFF000010) == 0x54000000) return true; // B.cond
    if ((w & 0x7E000000) == 0x34000000) return true; // CBZ / CBNZ
    if ((w & 0x7E000000) == 0x36000000) return true; // TBZ / TBNZ
    if ((w & 0x3B000000) == 0x18000000) return true; // LDR / LDRSW (literal)
    return false;
}

// Generic 16-byte trampoline installer for a function whose first 4 instructions are all
// position-independent. Fails safe (returns false, writes nothing) on any PC-relative insn.
static bool install_arm64_hook_generic(void *target_addr, void *replacement_fn,
                                       void **out_trampoline) {
    uint32_t *insns = (uint32_t *)target_addr;
    for (int i = 0; i < 4; i++) {
        if (insn_is_pc_relative(insns[i])) {
            char buf[160];
            snprintf(buf, sizeof(buf),
                     "generic hook: insn[%d]=%08x is PC-relative at %p — skipping safely",
                     i, insns[i], target_addr);
            voxcord_log(buf);
            return false;
        }
    }

    size_t page_size = (size_t)sysconf(_SC_PAGESIZE);
    void *tramp = mmap(NULL, page_size, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANON, -1, 0);
    if (tramp == MAP_FAILED) {
        voxcord_log("generic hook: mmap trampoline failed");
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
        voxcord_log("generic hook: mprotect RX trampoline failed");
        munmap(tramp, page_size);
        return false;
    }
    sys_icache_invalidate(tramp, 32);

    // Publish the trampoline BEFORE patching the entry so the thunk never reads NULL.
    *out_trampoline = tramp;

    uintptr_t page_start = (uintptr_t)target_addr & ~(page_size - 1);
    size_t protect_len =
        ((uintptr_t)target_addr + 16 > page_start + page_size) ? (page_size * 2) : page_size;

    kern_return_t kr = mach_vm_protect(mach_task_self(), (mach_vm_address_t)page_start,
                                       (mach_vm_size_t)protect_len, FALSE,
                                       VM_PROT_READ | VM_PROT_WRITE | VM_PROT_COPY);
    if (kr != KERN_SUCCESS) {
        char buf[128];
        snprintf(buf, sizeof(buf), "generic hook: mach_vm_protect RW|COPY failed: %d", (int)kr);
        voxcord_log(buf);
        *out_trampoline = NULL;
        munmap(tramp, page_size);
        return false;
    }

    uint32_t patch[4];
    patch[0] = 0x58000050; // ldr x16, #8
    patch[1] = 0xd61f0200; // br  x16
    uint64_t dst_addr = (uint64_t)(uintptr_t)replacement_fn;
    memcpy(&patch[2], &dst_addr, sizeof(dst_addr));
    memcpy(target_addr, patch, sizeof(patch));

    kr = mach_vm_protect(mach_task_self(), (mach_vm_address_t)page_start,
                         (mach_vm_size_t)protect_len, FALSE, VM_PROT_READ | VM_PROT_EXECUTE);
    if (kr != KERN_SUCCESS) voxcord_log("generic hook: mach_vm_protect RX restore failed");
    sys_icache_invalidate(target_addr, 16);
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
    const char *cfg_path = getenv("VOXCORD_CONFIG_PATH");
    if (cfg_path && cfg_path[0] != '\0') {
        snprintf(g_config_path, sizeof(g_config_path), "%s", cfg_path);
    }
    const char *ui_token = getenv("VOXCORD_UI_TOKEN");
    if (ui_token && ui_token[0] != '\0') {
        snprintf(g_ui_token, sizeof(g_ui_token), "%s", ui_token);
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

    void *tramp = NULL;
    if (install_arm64_hook(target, (void *)hook_push_entry, &tramp)) {
        g_orig_push_entry = (PushEntryFn)tramp;
        char buf[160];
        snprintf(buf, sizeof(buf),
                 "installed live Settings sidebar push hook at %p (rva=0x%llx, ui=%s)",
                 target, (unsigned long long)rva, g_ui_base_url);
        voxcord_log(buf);
    }

    // Phase 3b, Milestone A — Step 1: transparent hook on the settings-content placeholder
    // render. Discord already calls this for our unknown Voxcord panels. For now it only
    // logs that it fired and passes straight through (no rendering change, no crash risk);
    // the WKWebView panel still provides the UI. This proves the hook point before we swap
    // in native content.
    const char *ph_env = getenv("VOXCORD_PLACEHOLDER_RVA");
    if (ph_env && ph_env[0] != '\0') {
        uint64_t ph_rva = strtoull(ph_env, NULL, 0);
        if (ph_rva != 0) {
            void *ph_target = (void *)((uintptr_t)hdr + (uintptr_t)ph_rva);
            if (install_arm64_hook_generic(ph_target, (void *)voxcord_placeholder_thunk,
                                           &g_orig_placeholder)) {
                char buf[160];
                snprintf(buf, sizeof(buf),
                         "installed native settings-content placeholder render hook at %p "
                         "(rva=0x%llx)",
                         ph_target, (unsigned long long)ph_rva);
                voxcord_log(buf);
            }

            // Phase 3b Step 1 (dynamic text): record the placeholder default-string address and
            // override the shared outlined helper that stashes it, so our panels show per-tab
            // Voxcord text. The helper is the BL target inside the placeholder render whose first
            // instruction is `stp x8, x9, [sp, #0x30]` (0xa90327e8).
            const char *np_env = getenv("VOXCORD_NOTPORTED_RVA");
            if (np_env && np_env[0] != '\0') {
                uint64_t np_rva = strtoull(np_env, NULL, 0);
                if (np_rva != 0) {
                    g_notported_addr = (uintptr_t)hdr + (uintptr_t)np_rva;
                    const uint32_t *ins = (const uint32_t *)ph_target;
                    void *helper = NULL;
                    for (int i = 4; i < 400 && !helper; i++) {
                        uint32_t w = ins[i];
                        if ((w & 0xFC000000u) != 0x94000000u) continue; // not BL
                        int32_t imm = (int32_t)((w & 0x03FFFFFFu) << 6) >> 6; // sign-extend imm26
                        const uint32_t *tgt = ins + i + imm;
                        if (tgt[0] == 0xa90327e8u) helper = (void *)tgt;
                    }
                    if (helper) {
                        if (install_arm64_hook_generic(helper, (void *)voxcord_defstr_repl,
                                                       &g_defstr_tramp)) {
                            char buf[160];
                            snprintf(buf, sizeof(buf),
                                     "installed dynamic placeholder-text override; helper=%p "
                                     "defaultstr=0x%lx",
                                     helper, (unsigned long)g_notported_addr);
                            voxcord_log(buf);
                        }
                    } else {
                        voxcord_log("dynamic placeholder-text: outlined string helper not found");
                    }
                }
            }
        }
    }

    // Phase 3b, Milestone A — Step 2: replace the page selector so an active Voxcord tab
    // routes the content render to the placeholder (→ native Voxcord content). Only takes
    // effect while g_active_voxcord_tab != 0; normal settings pages are untouched.
    const char *sel_env = getenv("VOXCORD_SELECTOR_RVA");
    if (sel_env && sel_env[0] != '\0') {
        uint64_t sel_rva = strtoull(sel_env, NULL, 0);
        if (sel_rva != 0) {
            void *sel_target = (void *)((uintptr_t)hdr + (uintptr_t)sel_rva);
            if (install_arm64_hook_generic(sel_target, (void *)voxcord_selector_repl,
                                           &g_selector_tramp)) {
                char buf[160];
                snprintf(buf, sizeof(buf),
                         "installed settings content page-selector override at %p (rva=0x%llx)",
                         sel_target, (unsigned long long)sel_rva);
                voxcord_log(buf);
            }
        }
    }
}
