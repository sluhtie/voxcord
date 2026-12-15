// Voxcord Native macOS Settings Integration (loaded ONLY into isolated APFS clones).
//
// Hooks Discord Phoenix's User Settings sidebar section renderer (`render_sections_iter`)
// to append a native GPUI "VOXCORD" category (Voxcord, Plugins, Themes) directly into
// Discord's own Settings sidebar, and mounts a native WKWebView over the Settings content
// area when a Voxcord item is selected.
//
// Safety invariants:
// - Never runs in helper/crash-handler subprocesses or pre-malloc-reexec boot pass.
// - Verifies exact ARM64 prologue bytes before patching; cleanly no-ops on mismatch.
// - Never mutates Discord's heap-allocated Vec<Section> (uses a stack copy during render).
// - Never modifies original Discord.app binaries.

#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>
#include <dispatch/dispatch.h>
#include <libkern/OSCacheControl.h>
#include <mach-o/dyld.h>
#include <mach/mach.h>
#include <mach/mach_vm.h>
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/time.h>
#include <unistd.h>

// ---- Verified Discord Phoenix 2.0.101321 ARM64 Struct Layouts ----

typedef struct __attribute__((packed)) {
    uint8_t bytes[24];
} PhoenixSharedString;

// PageKey (24 bytes):
//   tag = 0: BuiltIn(u8 at +1)
//   tag = 1: LogOut
//   tag = 2: Custom(&'static str: ptr at +8, len at +16)
typedef struct {
    uint8_t tag;
    uint8_t pad[7];
    const char *ptr;
    size_t len;
} PhoenixPageKey;

// SidebarItem (0x50 = 80 bytes)
typedef struct {
    PhoenixPageKey id;          // +0x00..0x18 (24 bytes)
    PhoenixSharedString label;  // +0x18..0x30 (24 bytes)
    uint8_t badge[24];          // +0x30..0x48 (24 bytes; byte[0]=0xff => None)
    uint16_t icon;              // +0x48..0x4a
    uint8_t danger_color;       // +0x4a
    uint8_t external_icon;      // +0x4b
    uint8_t pad[4];             // +0x4c..0x50
} PhoenixSidebarItem;

// Section (0x38 = 56 bytes)
typedef struct {
    size_t items_cap;                 // +0x00
    const PhoenixSidebarItem *items;  // +0x08
    size_t items_len;                 // +0x10
    PhoenixSharedString title;        // +0x18..0x30 (24 bytes)
    uint8_t title_flag;               // +0x30
    uint8_t pad[7];                   // +0x31..0x38
} PhoenixSection;

// Arguments passed in x1 to render_sections_iter (0x48 = 72 bytes)
typedef struct {
    const PhoenixSection *start;    // +0x00
    const PhoenixSection *end;      // +0x08
    size_t start_idx;               // +0x10
    const size_t *last_idx_ptr;     // +0x18
    const PhoenixPageKey *selected; // +0x20
    const void *host_ctx;           // +0x28
    const void *flag1;              // +0x30
    const void *flag2;              // +0x38
    const void *theme_ctx;          // +0x40
} SectionIterArgs;

_Static_assert(sizeof(PhoenixPageKey) == 24, "PhoenixPageKey must be 24 bytes");
_Static_assert(sizeof(PhoenixSidebarItem) == 80, "PhoenixSidebarItem must be 80 bytes");
_Static_assert(sizeof(PhoenixSection) == 56, "PhoenixSection must be 56 bytes");

typedef void *(*RenderSectionsFn)(void *div_ptr, SectionIterArgs *args);

// ---- Globals ----

static RenderSectionsFn g_orig_render_sections = NULL;
static PhoenixSidebarItem g_voxcord_items[3];
static PhoenixSection g_voxcord_section;
static bool g_items_initialized = false;
static char g_ui_base_url[256] = "http://127.0.0.1:18445";

static volatile int64_t g_last_sidebar_render_ms = 0;
static volatile int g_active_voxcord_tab = 0; // 0=none, 1=overview, 2=plugins, 3=themes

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

static void init_voxcord_section(const PhoenixSection *orig_start, size_t orig_count) {
    if (g_items_initialized) return;

    // Borrow valid icon IDs and heading style flag from existing live sections so we
    // never risk an out-of-range Mana icon discriminant across Phoenix versions.
    uint16_t icon0 = 0, icon1 = 0, icon2 = 0;
    uint8_t heading_flag = 0;
    for (size_t i = 0; i < orig_count; i++) {
        if (orig_start[i].title.bytes[0] > 0) {
            heading_flag = orig_start[i].title_flag;
        }
        if (orig_start[i].items && orig_start[i].items_len > 0) {
            if (icon0 == 0) icon0 = orig_start[i].items[0].icon;
            if (orig_start[i].items_len > 1 && icon1 == 0) icon1 = orig_start[i].items[1].icon;
            if (orig_start[i].items_len > 2 && icon2 == 0) icon2 = orig_start[i].items[2].icon;
        }
    }
    if (icon1 == 0) icon1 = icon0;
    if (icon2 == 0) icon2 = icon0;

    static const char kIdOverview[] = "voxcord-overview";
    static const char kIdPlugins[]  = "voxcord-plugins";
    static const char kIdThemes[]   = "voxcord-themes";

    memset(g_voxcord_items, 0, sizeof(g_voxcord_items));

    g_voxcord_items[0].id.tag = 2;
    g_voxcord_items[0].id.ptr = kIdOverview;
    g_voxcord_items[0].id.len = sizeof(kIdOverview) - 1;
    g_voxcord_items[0].label = make_inline_shared_string("Voxcord");
    g_voxcord_items[0].badge[0] = 0xff;
    g_voxcord_items[0].icon = icon0;

    g_voxcord_items[1].id.tag = 2;
    g_voxcord_items[1].id.ptr = kIdPlugins;
    g_voxcord_items[1].id.len = sizeof(kIdPlugins) - 1;
    g_voxcord_items[1].label = make_inline_shared_string("Plugins");
    g_voxcord_items[1].badge[0] = 0xff;
    g_voxcord_items[1].icon = icon1;

    g_voxcord_items[2].id.tag = 2;
    g_voxcord_items[2].id.ptr = kIdThemes;
    g_voxcord_items[2].id.len = sizeof(kIdThemes) - 1;
    g_voxcord_items[2].label = make_inline_shared_string("Themes");
    g_voxcord_items[2].badge[0] = 0xff;
    g_voxcord_items[2].icon = icon2;

    memset(&g_voxcord_section, 0, sizeof(g_voxcord_section));
    g_voxcord_section.items_cap = 3;
    g_voxcord_section.items = g_voxcord_items;
    g_voxcord_section.items_len = 3;
    g_voxcord_section.title = make_inline_shared_string("VOXCORD");
    g_voxcord_section.title_flag = heading_flag;

    g_items_initialized = true;
    voxcord_log("initialized VOXCORD GPUI sidebar section (Voxcord, Plugins, Themes)");
}

// ---- Native Embedded WKWebView Panel Inside Discord's NSWindow ----

@interface VoxcordEmbeddedPanel : NSObject
@property (nonatomic, strong) WKWebView *webView;
@property (nonatomic, strong) NSView *containerView;
@property (nonatomic, weak) NSWindow *attachedWindow;
@property (nonatomic, assign) BOOL loadedOnce;
@property (nonatomic, assign) int currentTab;
@property (nonatomic, strong) NSTimer *watchdogTimer;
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

        // Monitor ESC key to immediately dismiss the embedded Voxcord panel when Settings closes.
        __weak typeof(self) weakSelf = self;
        _keyMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown handler:^NSEvent *(NSEvent *ev) {
            if (ev.keyCode == 53 && weakSelf.containerView && !weakSelf.containerView.hidden) {
                g_active_voxcord_tab = 0;
                [weakSelf hidePanel];
            }
            return ev;
        }];

        // Track sidebar click X position to align right next to Discord's sidebar seamlessly.
        _clickMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskLeftMouseDown handler:^NSEvent *(NSEvent *ev) {
            NSWindow *win = ev.window;
            if (win) {
                NSPoint pt = ev.locationInWindow;
                // Only record clicks in the left sidebar area (left half of window)
                if (pt.x > 20 && pt.x < win.contentView.bounds.size.width * 0.45) {
                    CGFloat estimatedRight = MAX(260.0, pt.x + 110.0);
                    if (estimatedRight < win.contentView.bounds.size.width * 0.48) {
                        weakSelf.sidebarRightEdge = estimatedRight;
                    }
                }
            }
            return ev;
        }];

        // Lightweight watchdog: if Discord Settings closed (sidebar stopped rendering), hide panel.
        _watchdogTimer = [NSTimer scheduledTimerWithTimeInterval:0.25 repeats:YES block:^(NSTimer * _Nonnull timer) {
            (void)timer;
            if (!weakSelf.containerView || weakSelf.containerView.hidden) return;
            if (g_active_voxcord_tab == 0) {
                [weakSelf hidePanel];
                return;
            }
            // Keep layout aligned on window resize
            [weakSelf updateFrame];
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
        self.containerView.layer.backgroundColor = [[NSColor colorWithSRGBRed:0.09 green:0.10 blue:0.13 alpha:1.0] CGColor];
        self.containerView.layer.cornerRadius = 10.0;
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
    // Discord Phoenix's User Settings modal has a left sidebar (~230-260px) inside a centered
    // settings container or full-window split. Keep the left sidebar 100% uncovered!
    CGFloat leftX = self.sidebarRightEdge > 220.0 ? self.sidebarRightEdge : MAX(260.0, bounds.size.width * 0.28);
    if (leftX > bounds.size.width - 420.0) {
        leftX = MAX(220.0, bounds.size.width * 0.25);
    }
    CGFloat topInset = 56.0;
    CGFloat bottomInset = 24.0;
    CGFloat rightInset = 56.0;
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

// ---- Hooked GPUI Settings Sidebar Renderer ----

static int detect_voxcord_tab(const PhoenixPageKey *sel) {
    if (!sel || sel->tag != 2 || !sel->ptr || sel->len < 8 || sel->len > 32) {
        return 0;
    }
    if (sel->len == 16 && memcmp(sel->ptr, "voxcord-overview", 16) == 0) return 1;
    if (sel->len == 15 && memcmp(sel->ptr, "voxcord-plugins", 15) == 0) return 2;
    if (sel->len == 14 && memcmp(sel->ptr, "voxcord-themes", 14) == 0) return 3;
    return 0;
}

static void *hook_render_sections(void *div_ptr, SectionIterArgs *args) {
    if (!args || !args->start || !args->end || args->end < args->start) {
        return g_orig_render_sections(div_ptr, args);
    }

    g_last_sidebar_render_ms = now_ms();

    // Observe currently selected PageKey and sync embedded WKWebView panel
    int tab = detect_voxcord_tab(args->selected);
    int prev = g_active_voxcord_tab;
    g_active_voxcord_tab = tab;
    if (tab != 0 && tab != prev) {
        dispatch_async(dispatch_get_main_queue(), ^{
            [[VoxcordEmbeddedPanel shared] showTab:tab];
        });
    } else if (tab == 0 && prev != 0) {
        dispatch_async(dispatch_get_main_queue(), ^{
            [[VoxcordEmbeddedPanel shared] hidePanel];
        });
    }

    size_t byte_len = (size_t)((const uint8_t *)args->end - (const uint8_t *)args->start);
    size_t count = byte_len / sizeof(PhoenixSection);
    if (count == 0 || count > 30 || (byte_len % sizeof(PhoenixSection)) != 0) {
        return g_orig_render_sections(div_ptr, args);
    }

    init_voxcord_section(args->start, count);

    // Stack-allocated copy of original sections + 1 appended VOXCORD section.
    // Original heap Vec<Section> is NEVER modified or reallocated!
    PhoenixSection patched[32];
    memcpy(patched, args->start, count * sizeof(PhoenixSection));
    patched[count] = g_voxcord_section;

    size_t new_last_idx = count;
    SectionIterArgs local_args = *args;
    local_args.start = &patched[0];
    local_args.end = &patched[count + 1];
    local_args.last_idx_ptr = &new_last_idx;

    return g_orig_render_sections(div_ptr, &local_args);
}

// ---- Safe Apple Silicon ARM64 16-Byte Trampoline Installer ----

static bool install_arm64_hook(void *target_addr, void *replacement_fn, void **out_trampoline) {
    uint32_t *insns = (uint32_t *)target_addr;

    // Verify expected prologue of render_sections_iter before touching a single byte:
    //   sub sp, sp, #0xc0             (0xd10303ff)
    //   stp x28, x27, [sp, #0x60]     (0xa9066ffc)
    //   stp x26, x25, [sp, #0x70]     (0xa90767fa)
    //   stp x24, x23, [sp, #0x80]     (0xa9085ff8)
    if (insns[0] != 0xd10303ff || insns[1] != 0xa9066ffc ||
        insns[2] != 0xa90767fa || insns[3] != 0xa9085ff8) {
        char buf[160];
        snprintf(buf, sizeof(buf),
                 "prologue mismatch at %p (%08x %08x %08x %08x) — skipping hook safely",
                 target_addr, insns[0], insns[1], insns[2], insns[3]);
        voxcord_log(buf);
        return false;
    }

    // 1. Allocate RW page, write 4 original instructions + absolute jump back to target+16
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

    // 2. Patch target_addr (16 bytes) via Mach VM_PROT_COPY -> write -> RX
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
    // 1. Skip helper / crash-handler subprocesses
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

    // 2. Skip first pass before Phoenix self-execve with jemalloc/malloc env (Exp 0.2)
    if (getenv("DISCORD_DESKTOP_MALLOC_REEXEC") == NULL) {
        return;
    }

    // 3. Configure Companion UI URL & target RVA
    const char *ui_url = getenv("VOXCORD_UI_URL");
    if (ui_url && ui_url[0] != '\0') {
        snprintf(g_ui_base_url, sizeof(g_ui_base_url), "%s", ui_url);
    }

    uint64_t rva = 0x4002c8cULL;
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
    if (install_arm64_hook(target, (void *)hook_render_sections, &tramp)) {
        g_orig_render_sections = (RenderSectionsFn)tramp;
        char buf[160];
        snprintf(buf, sizeof(buf),
                 "installed Voxcord Settings sidebar hook at %p (rva=0x%llx, ui=%s)",
                 target, (unsigned long long)rva, g_ui_base_url);
        voxcord_log(buf);
    }
}
