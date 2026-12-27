/*
 * FlameBrowser — navegador leve com UI própria (estilo FlameWM)
 *
 * - Chrome (abas, omnibox, favoritos, hover, menus) desenhada à mão em
 *   Cairo + Pango; só redesenha por evento (idle ~0% CPU).
 * - Conteúdo: WebKitGTK 4.1 (GTK3) em software, sem Electron/Chromium.
 * - Todas as abas compartilham UM WebProcess via related-view.
 * - DisplayLink do WebKit limitado a ~15 fps em software (WEBKIT_DISPLAY_REFRESH_THROTTLE_FPS):
 *   animações/CSS/canvas/WebGL continuam ligados; só o relógio de render é limitado.
 * - MemoryPressureSettings do WebKit: 768 MB/processo, poll 10 s.
 * - Nova aba: dashboard local FlameWM (browser/extensions/flame-newtab).
 * - Alvo: Pentium Dual-Core E5300, 2 GiB RAM, Intel GMA 4 Series, 1024x768.
 */
#include <gtk/gtk.h>
#include <glib-unix.h>
#include <webkit2/webkit2.h>
#include <cairo/cairo.h>
#include <pango/pangocairo.h>
#include <ctype.h>
#include <locale.h>
#include <malloc.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <dlfcn.h>
#include <dirent.h>
#include <fcntl.h>
#include <signal.h>
#include <sys/resource.h>
#include <gdk/gdkx.h>
#include <X11/extensions/scrnsaver.h>
#include <X11/extensions/dpms.h>
#include "diag.h"

#ifndef FLAME_NTP_URI
#define FLAME_NTP_URI "file:///home/lucasds/Projects/flamebrowser/browser/extensions/flame-newtab/newtab.html"
#endif

#ifndef FLAME_PROFILE_DIR
#define FLAME_PROFILE_DIR "/home/lucasds/Projects/flamebrowser/browser/profile"
#endif

#define PI 3.14159265358979323846

/* ---------- paleta FlameWM ---------- */
#define HX_ACCENT 0xD32F2F
#define HX_BG0    0x0B0D11
#define HX_BG1    0x12151B
#define HX_TXT    0xF2F4F7
#define HX_MUTED  0x9AA3AF
#define HX_DIM    0x6B7480

typedef struct { double r, g, b, a; } Col;

static Col rgba(double r, double g, double b, double a) { return (Col){r, g, b, a}; }
static Col hexa(unsigned int h, double a) {
    return (Col){((h >> 16) & 255) / 255.0, ((h >> 8) & 255) / 255.0, (h & 255) / 255.0, a};
}

/* ---------- métricas ---------- */
#define TAB_H    40
#define TOOL_H   46
#define BOOK_H   30
#define CONTENT_Y (TAB_H + TOOL_H + BOOK_H)
#define MAX_TABS 12
#define MAX_HITS 160

enum {
    FAV_FLAME = 0, FAV_GITHUB, FAV_FWM, FAV_DOC, FAV_YT, FAV_MAIL
};
enum {
    PAGE_NEWTAB = 0, PAGE_GITHUB, PAGE_DOCS, PAGE_YOUTUBE
};
enum {
    HIT_NONE = 0, HIT_TAB, HIT_TAB_CLOSE, HIT_NEWTAB,
    HIT_MIN, HIT_MAX, HIT_CLOSE,
    HIT_BACK, HIT_FWD, HIT_RELOAD, HIT_OMNIBOX, HIT_STAR,
    HIT_DOWNLOAD, HIT_EXT, HIT_PROFILE, HIT_MENU,
    HIT_BOOKMARK, HIT_ALLBOOK, HIT_SEARCH, HIT_SHORTCUT, HIT_RECENT,
    HIT_MENU_ITEM
};

typedef struct {
    char title[64];
    char url[512];
    int fav;
    int page;
    int loading;
    WebKitWebView *view;
    GtkWidget *ntp;          /* nova aba nativa (sem WebKitWebView/WebProcess) */
    int discarded;           /* webview destruída por inatividade; recria ao voltar */
    gint64 hidden_since_us;  /* g_get_monotonic_time() quando ficou oculta */
    int suspended;           /* aba oculta com rAF/timers de render desacelerados via JS */
} Tab;

typedef struct { int type, x, y, w, h, arg; } Hit;

static Tab tabs[MAX_TABS];
static int n_tabs = 0, active_tab = 0;
static Hit hits[MAX_HITS];
static int n_hits = 0;
static int win_w = 1000, win_h = CONTENT_Y;
static int mouse_x = -1, mouse_y = -1;
static int hover_type = HIT_NONE, hover_arg = -1;
static int editing = 0, edit_fresh = 0;
static char edit_buf[256] = "";
static int star_on = 0;
static int menu_open = 0;
static char toast_msg[160] = "";
static long long toast_until = 0;
static int page_scroll = 0;
static int cursor_mode = 0;
static int loading = 0;
static int can_back = 0, can_forward = 0;

static void gtk_toast_show(const char *msg);

static long long now_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (long long)ts.tv_sec * 1000 + ts.tv_nsec / 1000000;
}

static double mono_ms(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec * 1000.0 + ts.tv_nsec / 1e6;
}

static void set_toast(const char *msg) {
    snprintf(toast_msg, sizeof(toast_msg), "%s", msg);
    toast_until = now_ms() + 2200;
    gtk_toast_show(msg);
}

/*
 * Texto (Pango): PangoLayouts persistentes por string/fonte/largura.
 * Evita criar contexto e re-shaping a cada frame; o layout guarda os glifos
 * já moldados e só é atualizado quando o texto ou estilo mudam.
 */
static PangoFontDescription *g_fd_cache[64];
static double g_fd_size[64];
static int g_fd_weight[64];
static int g_fd_n = 0;

#define LAYOUT_CACHE 128
typedef struct {
    char text[520];
    double size, spacing, maxw;
    int weight;
    unsigned int hash;
    PangoLayout *layout;
    int valid;
} LayoutEntry;
static LayoutEntry g_layouts[LAYOUT_CACHE];
static PangoLayout *g_fallback_layout = NULL;
static cairo_surface_t *g_lc_surface = NULL;
static cairo_t *g_lc_cr = NULL;
static cairo_surface_t *g_fav_cache[8][64];

/* Cache de métricas de texto: evita re-shaping Pango para medir abas,
 * favoritos e labels a cada redesenho da chrome. */
#define METRIC_CACHE 128
typedef struct {
    char text[96];
    double size;
    int weight;
    double spacing;
    unsigned int hash;
    int w, h, valid;
} TextMetric;
static TextMetric g_metric_cache[METRIC_CACHE];

static unsigned int metric_hash(const char *text, double size, int weight, double spacing) {
    unsigned int h = 2166136261u;
    for (const unsigned char *p = (const unsigned char *)text; *p; p++) {
        h ^= *p;
        h *= 16777619u;
    }
    h ^= (unsigned int)(size * 100.0 + 0.5);
    h *= 16777619u;
    h ^= (unsigned int)weight;
    h *= 16777619u;
    h ^= (unsigned int)(spacing * 100.0 + 0.5);
    h *= 16777619u;
    return h;
}

static void free_text_cache(void) {
    for (int i = 0; i < LAYOUT_CACHE; i++) {
        if (g_layouts[i].layout) { g_object_unref(g_layouts[i].layout); g_layouts[i].layout = NULL; }
        g_layouts[i].valid = 0;
    }
    if (g_fallback_layout) { g_object_unref(g_fallback_layout); g_fallback_layout = NULL; }
    if (g_lc_cr) { cairo_destroy(g_lc_cr); g_lc_cr = NULL; }
    if (g_lc_surface) { cairo_surface_destroy(g_lc_surface); g_lc_surface = NULL; }
    for (int f = 0; f < 8; f++)
        for (int s = 0; s < 64; s++)
            if (g_fav_cache[f][s]) { cairo_surface_destroy(g_fav_cache[f][s]); g_fav_cache[f][s] = NULL; }
    for (int i = 0; i < g_fd_n; i++) pango_font_description_free(g_fd_cache[i]);
    g_fd_n = 0;
}

static PangoFontDescription *get_font_desc(double size, int weight) {
    for (int i = 0; i < g_fd_n; i++) {
        if (g_fd_size[i] == size && g_fd_weight[i] == weight) return g_fd_cache[i];
    }
    if (g_fd_n >= 64) return g_fd_cache[63];
    PangoFontDescription *fd = pango_font_description_new();
    pango_font_description_set_family(fd, "Noto Sans");
    pango_font_description_set_weight(fd, weight);
    pango_font_description_set_absolute_size(fd, size * PANGO_SCALE);
    g_fd_cache[g_fd_n] = fd;
    g_fd_size[g_fd_n] = size;
    g_fd_weight[g_fd_n] = weight;
    g_fd_n++;
    return fd;
}

static PangoLayout *configure_layout(PangoLayout *l, const char *text, double size, int weight,
                                     double spacing, double maxw) {
    pango_layout_set_font_description(l, get_font_desc(size, weight));
    if (spacing != 0.0) {
        PangoAttrList *attrs = pango_attr_list_new();
        pango_attr_list_insert(attrs, pango_attr_letter_spacing_new((int)(spacing * PANGO_SCALE)));
        pango_layout_set_attributes(l, attrs);
        pango_attr_list_unref(attrs);
    } else {
        pango_layout_set_attributes(l, NULL);
    }
    if (maxw > 0) {
        pango_layout_set_width(l, (int)(maxw * PANGO_SCALE));
        pango_layout_set_ellipsize(l, PANGO_ELLIPSIZE_END);
        pango_layout_set_single_paragraph_mode(l, TRUE);
    } else {
        pango_layout_set_width(l, -1);
        pango_layout_set_ellipsize(l, PANGO_ELLIPSIZE_NONE);
        pango_layout_set_single_paragraph_mode(l, FALSE);
    }
    pango_layout_set_alignment(l, PANGO_ALIGN_LEFT);
    pango_layout_set_text(l, text, -1);
    return l;
}

static unsigned int layout_hash(const char *text, double size, int weight, double spacing, double maxw) {
    unsigned int h = metric_hash(text, size, weight, spacing);
    h ^= (unsigned int)(maxw * 100.0 + 0.5);
    h *= 16777619u;
    return h;
}

static PangoLayout *get_layout(cairo_t *cr, const char *text, double size, int weight,
                               double spacing, double maxw) {
    if (!g_lc_cr) {
        g_lc_surface = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, 8, 8);
        g_lc_cr = cairo_create(g_lc_surface);
    }
    size_t len = strlen(text);
    if (len >= sizeof(g_layouts[0].text)) {
        if (!g_fallback_layout) g_fallback_layout = pango_cairo_create_layout(g_lc_cr);
        configure_layout(g_fallback_layout, text, size, weight, spacing, maxw);
        pango_cairo_update_layout(cr, g_fallback_layout);
        return g_fallback_layout;
    }
    unsigned int hash = layout_hash(text, size, weight, spacing, maxw);
    LayoutEntry *e = &g_layouts[hash & (LAYOUT_CACHE - 1)];
    if (!e->layout) e->layout = pango_cairo_create_layout(g_lc_cr);
    if (!e->valid || e->hash != hash || e->size != size || e->weight != weight ||
        e->spacing != spacing || e->maxw != maxw || strcmp(e->text, text) != 0) {
        memcpy(e->text, text, len + 1);
        e->size = size;
        e->weight = weight;
        e->spacing = spacing;
        e->maxw = maxw;
        e->hash = hash;
        configure_layout(e->layout, text, size, weight, spacing, maxw);
        e->valid = 1;
    }
    pango_cairo_update_layout(cr, e->layout);
    return e->layout;
}

static void text_size(cairo_t *cr, const char *text, double size, int weight, double spacing, int *w, int *h) {
    size_t len = strlen(text);
    int use_cache = len < sizeof(g_metric_cache[0].text);
    unsigned int hash = 0;
    TextMetric *m = NULL;
    if (use_cache) {
        hash = metric_hash(text, size, weight, spacing);
        m = &g_metric_cache[hash & (METRIC_CACHE - 1)];
        if (m->valid && m->hash == hash && m->size == size && m->weight == weight &&
            m->spacing == spacing && strcmp(m->text, text) == 0) {
            if (w) *w = m->w;
            if (h) *h = m->h;
            return;
        }
    }
    PangoLayout *l = get_layout(cr, text, size, weight, spacing, 0);
    int pw = 0, ph = 0;
    pango_layout_get_pixel_size(l, &pw, &ph);
    if (use_cache) {
        memcpy(m->text, text, len + 1);
        m->size = size;
        m->weight = weight;
        m->spacing = spacing;
        m->hash = hash;
        m->w = pw;
        m->h = ph;
        m->valid = 1;
    }
    if (w) *w = pw;
    if (h) *h = ph;
}

static void show_layout(cairo_t *cr, PangoLayout *l, Col col, double x, double y) {
    cairo_set_source_rgba(cr, col.r, col.g, col.b, col.a);
    cairo_move_to(cr, x, y);
    pango_cairo_show_layout(cr, l);
}

/* texto com clip/ellipsis, x,y = canto superior esquerdo; retorna largura visível */
static int draw_text(cairo_t *cr, const char *text, double size, int weight, Col col,
                     double x, double y, double maxw, double spacing) {
    PangoLayout *l = get_layout(cr, text, size, weight, spacing, maxw > 0 ? maxw : 0);
    int w = 0, h = 0;
    pango_layout_get_pixel_size(l, &w, &h);
    if (maxw > 0 && w > maxw) w = (int)maxw;
    show_layout(cr, l, col, x, y);
    return w;
}

static void draw_text_c(cairo_t *cr, const char *text, double size, int weight, Col col,
                        double cx, double y, double spacing) {
    PangoLayout *l = get_layout(cr, text, size, weight, spacing, 0);
    int w = 0, h = 0;
    pango_layout_get_pixel_size(l, &w, &h);
    show_layout(cr, l, col, cx - w / 2.0, y);
}

static void draw_text_shadow_c(cairo_t *cr, const char *text, double size, int weight, Col col,
                               double cx, double y, double spacing) {
    PangoLayout *l = get_layout(cr, text, size, weight, spacing, 0);
    int w = 0, h = 0;
    pango_layout_get_pixel_size(l, &w, &h);
    show_layout(cr, l, rgba(0, 0, 0, 0.45), cx - w / 2.0, y + 2.0);
    show_layout(cr, l, col, cx - w / 2.0, y);
}

/* texto centralizado verticalmente em cy, alinhado à esquerda em x */
static void draw_text_left_cy(cairo_t *cr, const char *text, double size, int weight, Col col,
                              double x, double cy, double maxw, double spacing) {
    PangoLayout *l = get_layout(cr, text, size, weight, spacing, maxw > 0 ? maxw : 0);
    int w = 0, h = 0;
    pango_layout_get_pixel_size(l, &w, &h);
    show_layout(cr, l, col, x, cy - h / 2.0);
}

static void draw_text_center_cy(cairo_t *cr, const char *text, double size, int weight, Col col,
                                double cx, double cy, double spacing) {
    PangoLayout *l = get_layout(cr, text, size, weight, spacing, 0);
    int w = 0, h = 0;
    pango_layout_get_pixel_size(l, &w, &h);
    show_layout(cr, l, col, cx - w / 2.0, cy - h / 2.0);
}

/* ---------- primitivas ---------- */
static void rrect(cairo_t *cr, double x, double y, double w, double h, double r) {
    if (r > w / 2.0) r = w / 2.0;
    if (r > h / 2.0) r = h / 2.0;
    cairo_new_sub_path(cr);
    cairo_arc(cr, x + w - r, y + r, r, -PI / 2, 0);
    cairo_arc(cr, x + w - r, y + h - r, r, 0, PI / 2);
    cairo_arc(cr, x + r, y + h - r, r, PI / 2, PI);
    cairo_arc(cr, x + r, y + r, r, PI, 3 * PI / 2);
    cairo_close_path(cr);
}

static void fill_rrect(cairo_t *cr, double x, double y, double w, double h, double r, Col c) {
    rrect(cr, x, y, w, h, r);
    cairo_set_source_rgba(cr, c.r, c.g, c.b, c.a);
    cairo_fill(cr);
}

static void stroke_rrect(cairo_t *cr, double x, double y, double w, double h, double r, Col c, double lw) {
    rrect(cr, x, y, w, h, r);
    cairo_set_source_rgba(cr, c.r, c.g, c.b, c.a);
    cairo_set_line_width(cr, lw);
    cairo_stroke(cr);
}

static void panel(cairo_t *cr, double x, double y, double w, double h, double r, Col bg, Col border) {
    fill_rrect(cr, x, y, w, h, r, bg);
    stroke_rrect(cr, x + 0.5, y + 0.5, w - 1, h - 1, r - 0.5, border, 1.0);
}

static void stroke_setup(cairo_t *cr, Col c, double lw) {
    cairo_set_source_rgba(cr, c.r, c.g, c.b, c.a);
    cairo_set_line_width(cr, lw);
    cairo_set_line_cap(cr, CAIRO_LINE_CAP_ROUND);
    cairo_set_line_join(cr, CAIRO_LINE_JOIN_ROUND);
}

static void add_hit(int type, double x, double y, double w, double h, int arg) {
    if (n_hits >= MAX_HITS) return;
    hits[n_hits++] = (Hit){type, (int)lround(x), (int)lround(y), (int)lround(w), (int)lround(h), arg};
}

static int hit_at(int x, int y) {
    for (int i = n_hits - 1; i >= 0; i--) {
        Hit *h = &hits[i];
        if (x >= h->x && x < h->x + h->w && y >= h->y && y < h->y + h->h) return i;
    }
    return -1;
}

static int is_hover(int type, int arg) {
    if (hover_type == HIT_NONE) return 0;
    if (hover_type != type) return 0;
    return arg < 0 || hover_arg == arg;
}

/* ---------- ícones vetoriais ---------- */
static void ic_chevron(cairo_t *cr, double cx, double cy, double s, int dir) {
    if (dir == 0) { /* para baixo */
        cairo_move_to(cr, cx - 0.42 * s, cy - 0.20 * s);
        cairo_line_to(cr, cx, cy + 0.22 * s);
        cairo_line_to(cr, cx + 0.42 * s, cy - 0.20 * s);
    } else if (dir == 9) { /* para cima */
        cairo_move_to(cr, cx - 0.42 * s, cy + 0.20 * s);
        cairo_line_to(cr, cx, cy - 0.22 * s);
        cairo_line_to(cr, cx + 0.42 * s, cy + 0.20 * s);
    } else {
        cairo_move_to(cr, cx - dir * 0.24 * s, cy - 0.46 * s);
        cairo_line_to(cr, cx + dir * 0.24 * s, cy);
        cairo_line_to(cr, cx - dir * 0.24 * s, cy + 0.46 * s);
    }
    cairo_stroke(cr);
}

static void ic_x(cairo_t *cr, double cx, double cy, double s) {
    cairo_move_to(cr, cx - 0.34 * s, cy - 0.34 * s);
    cairo_line_to(cr, cx + 0.34 * s, cy + 0.34 * s);
    cairo_move_to(cr, cx + 0.34 * s, cy - 0.34 * s);
    cairo_line_to(cr, cx - 0.34 * s, cy + 0.34 * s);
    cairo_stroke(cr);
}

static void ic_plus(cairo_t *cr, double cx, double cy, double s) {
    cairo_move_to(cr, cx - 0.36 * s, cy);
    cairo_line_to(cr, cx + 0.36 * s, cy);
    cairo_move_to(cr, cx, cy - 0.36 * s);
    cairo_line_to(cr, cx, cy + 0.36 * s);
    cairo_stroke(cr);
}

static void ic_reload(cairo_t *cr, double cx, double cy, double s) {
    double r = 0.36 * s;
    double a0 = -PI * 0.42, a1 = PI * 1.15;
    cairo_arc(cr, cx, cy, r, a0, a1);
    cairo_stroke(cr);
    double ax = cx + r * cos(a1), ay = cy + r * sin(a1);
    cairo_move_to(cr, ax - 0.34 * s, ay - 0.05 * s);
    cairo_line_to(cr, ax + 0.10 * s, ay + 0.02 * s);
    cairo_line_to(cr, ax - 0.04 * s, ay - 0.38 * s);
    cairo_stroke(cr);
}

static void ic_search(cairo_t *cr, double cx, double cy, double s) {
    cairo_arc(cr, cx - 0.08 * s, cy - 0.08 * s, 0.30 * s, 0, 2 * PI);
    cairo_move_to(cr, cx + 0.13 * s, cy + 0.13 * s);
    cairo_line_to(cr, cx + 0.38 * s, cy + 0.38 * s);
    cairo_stroke(cr);
}

static void ic_lock(cairo_t *cr, double cx, double cy, double s) {
    double w = 0.56 * s, h = 0.42 * s;
    rrect(cr, cx - w / 2, cy - 0.04 * s, w, h, 0.10 * s);
    cairo_stroke(cr);
    cairo_arc(cr, cx, cy - 0.04 * s, 0.18 * s, PI, 2 * PI);
    cairo_line_to(cr, cx + 0.18 * s, cy - 0.04 * s);
    cairo_move_to(cr, cx - 0.18 * s, cy - 0.04 * s);
    cairo_line_to(cr, cx - 0.18 * s, cy - 0.16 * s);
    cairo_stroke(cr);
}

static void ic_star_path(cairo_t *cr, double cx, double cy, double s) {
    for (int i = 0; i < 10; i++) {
        double a = -PI / 2 + i * PI / 5;
        double r = (i % 2 == 0) ? 0.46 * s : 0.20 * s;
        double x = cx + r * cos(a), y = cy + r * sin(a);
        if (i == 0) cairo_move_to(cr, x, y); else cairo_line_to(cr, x, y);
    }
    cairo_close_path(cr);
}

static void ic_star(cairo_t *cr, double cx, double cy, double s, int filled) {
    ic_star_path(cr, cx, cy, s);
    if (filled) cairo_fill(cr); else cairo_stroke(cr);
}

static void ic_download(cairo_t *cr, double cx, double cy, double s) {
    cairo_move_to(cr, cx, cy - 0.42 * s);
    cairo_line_to(cr, cx, cy + 0.14 * s);
    cairo_move_to(cr, cx - 0.24 * s, cy - 0.10 * s);
    cairo_line_to(cr, cx, cy + 0.15 * s);
    cairo_line_to(cr, cx + 0.24 * s, cy - 0.10 * s);
    cairo_move_to(cr, cx - 0.38 * s, cy + 0.24 * s);
    cairo_line_to(cr, cx - 0.38 * s, cy + 0.40 * s);
    cairo_line_to(cr, cx + 0.38 * s, cy + 0.40 * s);
    cairo_line_to(cr, cx + 0.38 * s, cy + 0.24 * s);
    cairo_stroke(cr);
}

static void ic_grid(cairo_t *cr, double cx, double cy, double s) {
    double g = 0.10 * s, q = 0.28 * s;
    double xs[2] = {cx - q - g / 2, cx + g / 2};
    double ys[2] = {cy - q - g / 2, cy + g / 2};
    for (int i = 0; i < 2; i++)
        for (int j = 0; j < 2; j++) {
            rrect(cr, xs[i], ys[j], q, q, 0.09 * s);
            cairo_stroke(cr);
        }
}

static void ic_menu(cairo_t *cr, double cx, double cy, double s) {
    for (int i = -1; i <= 1; i++) {
        cairo_move_to(cr, cx - 0.40 * s, cy + i * 0.26 * s);
        cairo_line_to(cr, cx + 0.40 * s, cy + i * 0.26 * s);
    }
    cairo_stroke(cr);
}

static void flame_path(cairo_t *cr, double cx, double cy, double u) {
    /* chama assimétrica: ponta principal à direita, língua menor à esquerda */
    cairo_move_to(cr, cx + 0.08 * u, cy - 0.52 * u);
    cairo_curve_to(cr, cx + 0.14 * u, cy - 0.34 * u, cx + 0.31 * u, cy - 0.24 * u, cx + 0.33 * u, cy + 0.02 * u);
    cairo_curve_to(cr, cx + 0.35 * u, cy + 0.28 * u, cx + 0.20 * u, cy + 0.46 * u, cx + 0.00 * u, cy + 0.50 * u);
    cairo_curve_to(cr, cx - 0.18 * u, cy + 0.52 * u, cx - 0.37 * u, cy + 0.36 * u, cx - 0.35 * u, cy + 0.10 * u);
    cairo_curve_to(cr, cx - 0.34 * u, cy - 0.02 * u, cx - 0.27 * u, cy - 0.08 * u, cx - 0.23 * u, cy - 0.18 * u);
    cairo_curve_to(cr, cx - 0.27 * u, cy - 0.24 * u, cx - 0.29 * u, cy - 0.33 * u, cx - 0.22 * u, cy - 0.42 * u);
    cairo_curve_to(cr, cx - 0.18 * u, cy - 0.30 * u, cx - 0.10 * u, cy - 0.21 * u, cx - 0.03 * u, cy - 0.18 * u);
    cairo_curve_to(cr, cx + 0.00 * u, cy - 0.31 * u, cx + 0.04 * u, cy - 0.43 * u, cx + 0.08 * u, cy - 0.52 * u);
    cairo_close_path(cr);
}

static void flame_small_inner(cairo_t *cr, double cx, double cy, double s) {
    /* labareda interna, recortada com a cor do fundo */
    double u = s;
    cairo_move_to(cr, cx + 0.02 * u, cy - 0.10 * u);
    cairo_curve_to(cr, cx + 0.10 * u, cy + 0.00 * u, cx + 0.19 * u, cy + 0.08 * u, cx + 0.15 * u, cy + 0.23 * u);
    cairo_curve_to(cr, cx + 0.11 * u, cy + 0.37 * u, cx - 0.07 * u, cy + 0.41 * u, cx - 0.13 * u, cy + 0.28 * u);
    cairo_curve_to(cr, cx - 0.19 * u, cy + 0.15 * u, cx - 0.10 * u, cy + 0.06 * u, cx - 0.04 * u, cy + 0.00 * u);
    cairo_curve_to(cr, cx - 0.02 * u, cy - 0.04 * u, cx + 0.00 * u, cy - 0.06 * u, cx + 0.02 * u, cy - 0.10 * u);
    cairo_close_path(cr);
}

static void ic_branch(cairo_t *cr, double cx, double cy, double s) {
    double r = 0.13 * s;
    double x1 = cx - 0.22 * s, y1 = cy - 0.30 * s;
    double x2 = cx - 0.22 * s, y2 = cy + 0.30 * s;
    double x3 = cx + 0.24 * s, y3 = cy - 0.06 * s;
    cairo_arc(cr, x1, y1, r, 0, 2 * PI);
    cairo_stroke(cr);
    cairo_arc(cr, x2, y2, r, 0, 2 * PI);
    cairo_stroke(cr);
    cairo_arc(cr, x3, y3, r, 0, 2 * PI);
    cairo_stroke(cr);
    cairo_move_to(cr, x1, y1 + r);
    cairo_line_to(cr, x1, y2 - r);
    cairo_move_to(cr, x1, y1 + r);
    cairo_curve_to(cr, x1, y1 + 0.34 * s, x3 - r, y3, x3 - r, y3);
    cairo_stroke(cr);
}

static void ic_doc(cairo_t *cr, double cx, double cy, double s) {
    double w = 0.62 * s, h = 0.78 * s;
    double fold = 0.20 * s;
    cairo_move_to(cr, cx - w / 2, cy - h / 2);
    cairo_line_to(cr, cx + w / 2 - fold, cy - h / 2);
    cairo_line_to(cr, cx + w / 2, cy - h / 2 + fold);
    cairo_line_to(cr, cx + w / 2, cy + h / 2);
    cairo_line_to(cr, cx - w / 2, cy + h / 2);
    cairo_close_path(cr);
    cairo_stroke(cr);
    cairo_move_to(cr, cx + w / 2 - fold, cy - h / 2);
    cairo_line_to(cr, cx + w / 2 - fold, cy - h / 2 + fold);
    cairo_line_to(cr, cx + w / 2, cy - h / 2 + fold);
    cairo_stroke(cr);
    for (int i = 0; i < 3; i++) {
        double yy = cy - 0.10 * s + i * 0.17 * s;
        cairo_move_to(cr, cx - w / 2 + 0.15 * s, yy);
        cairo_line_to(cr, cx + w / 2 - 0.15 * s - (i == 2 ? 0.12 * s : 0), yy);
    }
    cairo_stroke(cr);
}

static void ic_play(cairo_t *cr, double cx, double cy, double s) {
    cairo_move_to(cr, cx - 0.28 * s, cy - 0.36 * s);
    cairo_line_to(cr, cx + 0.38 * s, cy);
    cairo_line_to(cr, cx - 0.28 * s, cy + 0.36 * s);
    cairo_close_path(cr);
    cairo_fill(cr);
}

static void ic_mail(cairo_t *cr, double cx, double cy, double s) {
    double w = 0.84 * s, h = 0.60 * s;
    rrect(cr, cx - w / 2, cy - h / 2, w, h, 0.08 * s);
    cairo_stroke(cr);
    cairo_move_to(cr, cx - w / 2 + 0.06 * s, cy - h / 2 + 0.07 * s);
    cairo_line_to(cr, cx, cy + 0.06 * s);
    cairo_line_to(cr, cx + w / 2 - 0.06 * s, cy - h / 2 + 0.07 * s);
    cairo_stroke(cr);
}

/* favicon pequeno (quadrado arredondado colorido) para abas/favoritos/cards */
static void draw_favicon_raw(cairo_t *cr, int fav, double cx, double cy, double size) {
    double x = cx - size / 2, y = cy - size / 2, r = size * 0.28;
    Col bg;
    switch (fav) {
        case FAV_FLAME: bg = hexa(HX_ACCENT, 1); break;
        case FAV_GITHUB: bg = hexa(0xE6EAF0, 1); break;
        case FAV_FWM: bg = hexa(0x2A2F38, 1); break;
        case FAV_DOC: bg = hexa(0x3B82F6, 1); break;
        case FAV_YT: bg = hexa(0xFF2D46, 1); break;
        default: bg = hexa(0x4B5563, 1); break;
    }
    if (fav == FAV_FLAME) {
        cairo_pattern_t *p = cairo_pattern_create_linear(x, y, x + size, y + size);
        cairo_pattern_add_color_stop_rgba(p, 0, 0.93, 0.30, 0.27, 1);
        cairo_pattern_add_color_stop_rgba(p, 1, 0.63, 0.10, 0.12, 1);
        rrect(cr, x, y, size, size, r);
        cairo_set_source(cr, p);
        cairo_fill(cr);
        cairo_pattern_destroy(p);
    } else {
        fill_rrect(cr, x, y, size, size, r, bg);
    }
    double s = size * 0.62;
    switch (fav) {
        case FAV_FLAME:
            flame_path(cr, cx, cy + size * 0.01, s);
            cairo_set_source_rgba(cr, 1, 1, 1, 0.97);
            cairo_fill(cr);
            flame_small_inner(cr, cx, cy + size * 0.08, s * 0.62);
            cairo_set_source_rgba(cr, 0.72, 0.16, 0.16, 1);
            cairo_fill(cr);
            break;
        case FAV_GITHUB:
            stroke_setup(cr, hexa(0x1F2430, 1), 1.5);
            ic_branch(cr, cx, cy, s);
            break;
        case FAV_FWM:
            cairo_set_source_rgba(cr, 1, 1, 1, 0.95);
            draw_text_center_cy(cr, "F", size * 0.62, 700, rgba(1, 1, 1, 0.95), cx, cy + 0.5, 0);
            break;
        case FAV_DOC:
            stroke_setup(cr, rgba(1, 1, 1, 0.95), 1.5);
            ic_doc(cr, cx, cy, s);
            break;
        case FAV_YT:
            cairo_set_source_rgba(cr, 1, 1, 1, 1);
            ic_play(cr, cx + size * 0.03, cy, s * 0.9);
            break;
        default:
            stroke_setup(cr, rgba(1, 1, 1, 0.95), 1.4);
            ic_mail(cr, cx, cy, s);
            break;
    }
}

/* Favicons são rasterizados uma vez em superfícies ARGB32 e reaproveitados. */
static void draw_favicon(cairo_t *cr, int fav, double cx, double cy, double size) {
    int sz = (int)lround(size);
    if (fav < 0 || fav >= 8 || sz < 1 || sz >= 60) {
        draw_favicon_raw(cr, fav, cx, cy, size);
        return;
    }
    cairo_surface_t *s = g_fav_cache[fav][sz];
    if (!s) {
        int dim = sz + 4;
        s = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, dim, dim);
        cairo_t *c = cairo_create(s);
        draw_favicon_raw(c, fav, dim / 2.0, dim / 2.0, size);
        cairo_destroy(c);
        g_fav_cache[fav][sz] = s;
    }
    int dim = sz + 4;
    cairo_set_source_surface(cr, s, cx - dim / 2.0, cy - dim / 2.0);
    cairo_paint(cr);
}

/* ícone grande e monocromático dos atalhos da nova aba */
static void draw_shortcut_icon(cairo_t *cr, int fav, double cx, double cy, double s) {
    switch (fav) {
        case FAV_FLAME:
            flame_path(cr, cx, cy, s);
            cairo_set_source_rgba(cr, 0.96, 0.97, 0.98, 0.96);
            cairo_fill(cr);
            flame_small_inner(cr, cx, cy + s * 0.10, s * 0.64);
            cairo_set_source_rgba(cr, 0.77, 0.18, 0.18, 1);
            cairo_fill(cr);
            break;
        case FAV_GITHUB:
            stroke_setup(cr, hexa(HX_TXT, 0.92), 1.8);
            ic_branch(cr, cx, cy, s);
            break;
        case FAV_FWM:
            draw_text_center_cy(cr, "F", s * 0.92, 700, hexa(HX_TXT, 0.95), cx, cy - 1, 0);
            fill_rrect(cr, cx - s * 0.20, cy + s * 0.40, s * 0.40, 2.6, 1.3, hexa(HX_ACCENT, 1));
            break;
        case FAV_DOC:
            stroke_setup(cr, hexa(0xCFE0FF, 0.95), 1.8);
            ic_doc(cr, cx, cy, s);
            break;
        case FAV_YT:
            fill_rrect(cr, cx - s * 0.46, cy - s * 0.32, s * 0.92, s * 0.64, s * 0.18, hexa(0xFF3B4E, 0.95));
            cairo_set_source_rgba(cr, 1, 1, 1, 1);
            ic_play(cr, cx + 1, cy, s * 0.55);
            break;
        default:
            stroke_setup(cr, hexa(HX_TXT, 0.92), 1.8);
            ic_mail(cr, cx, cy, s);
            break;
    }
}


/* ---------- chrome: abas, toolbar, favoritos (compartilhado com o preview) ---------- */
static cairo_pattern_t *g_pat_base = NULL, *g_pat_glass = NULL;
static cairo_pattern_t *g_pat_logo = NULL, *g_pat_profile = NULL;
static int g_pat_h = -1;

static void ensure_chrome_patterns(int H) {
    if (g_pat_h == H && g_pat_base) return;
    if (g_pat_base) cairo_pattern_destroy(g_pat_base);
    if (g_pat_glass) cairo_pattern_destroy(g_pat_glass);
    if (g_pat_profile) cairo_pattern_destroy(g_pat_profile);
    g_pat_base = cairo_pattern_create_linear(0, 0, 0, H);
    cairo_pattern_add_color_stop_rgba(g_pat_base, 0, 0.075, 0.083, 0.100, 1.0);
    cairo_pattern_add_color_stop_rgba(g_pat_base, 1, 0.043, 0.048, 0.060, 1.0);
    g_pat_glass = cairo_pattern_create_linear(0, 0, 0, H);
    cairo_pattern_add_color_stop_rgba(g_pat_glass, 0, 1, 1, 1, 0.025);
    cairo_pattern_add_color_stop_rgba(g_pat_glass, 0.55, 1, 1, 1, 0.0);
    g_pat_profile = cairo_pattern_create_linear(0, 0, 26, 26);
    cairo_pattern_add_color_stop_rgba(g_pat_profile, 0, 0.92, 0.30, 0.27, 1);
    cairo_pattern_add_color_stop_rgba(g_pat_profile, 1, 0.60, 0.10, 0.12, 1);
    g_pat_h = H;
}

static void draw_tabs(cairo_t *cr) {
    int W = win_w;
    /* logo */
    double lgx = 12, lgy = (TAB_H - 24) / 2.0, lgs = 24;
    if (!g_pat_logo) {
        g_pat_logo = cairo_pattern_create_linear(lgx, lgy, lgx + lgs, lgy + lgs);
        cairo_pattern_add_color_stop_rgba(g_pat_logo, 0, 0.93, 0.30, 0.27, 1);
        cairo_pattern_add_color_stop_rgba(g_pat_logo, 1, 0.63, 0.10, 0.12, 1);
    }
    rrect(cr, lgx, lgy, lgs, lgs, 7);
    cairo_set_source(cr, g_pat_logo);
    cairo_fill(cr);
    flame_path(cr, lgx + lgs / 2, lgy + lgs / 2 + 0.5, 15);
    cairo_set_source_rgba(cr, 1, 1, 1, 0.98);
    cairo_fill(cr);
    flame_small_inner(cr, lgx + lgs / 2, lgy + lgs / 2 + 2.6, 9.3);
    cairo_set_source_rgba(cr, 0.74, 0.16, 0.15, 1);
    cairo_fill(cr);

    /* controles de janela (estilo FlameWM: v ^ x) */
    int cw = 30, ch = 28, cy = (TAB_H - ch) / 2;
    int close_x = W - 10 - cw;
    int max_x = close_x - cw - 2;
    int min_x = max_x - cw - 2;
    int max_right = min_x - 10;

    /* larguras das abas */
    double tab_w[MAX_TABS];
    double total = 0;
    for (int i = 0; i < n_tabs; i++) {
        int tw = 0;
        text_size(cr, tabs[i].title, 11.5, 500, 0, &tw, NULL);
        tab_w[i] = tw + 60.0;
        if (tab_w[i] < 112) tab_w[i] = 112;
        if (tab_w[i] > 190) tab_w[i] = 190;
        total += tab_w[i];
    }
    total += (n_tabs - 1) * 4.0;
    double avail = max_right - 44 - 34;
    if (total > avail && total > 0) {
        double f = avail / total;
        for (int i = 0; i < n_tabs; i++) {
            tab_w[i] *= f;
            if (tab_w[i] < 88) tab_w[i] = 88;
        }
    }

    double x = 44, ty = (TAB_H - 30) / 2.0, th = 30;
    for (int i = 0; i < n_tabs; i++) {
        int active = (i == active_tab);
        int hov = is_hover(HIT_TAB, i) || is_hover(HIT_TAB_CLOSE, i);
        double w = tab_w[i];
        if (active) {
            fill_rrect(cr, x, ty, w, th, 9, rgba(1, 1, 1, 0.095));
            stroke_rrect(cr, x + 0.5, ty + 0.5, w - 1, th - 1, 8.5, rgba(1, 1, 1, 0.085), 1);
            fill_rrect(cr, x + w / 2 - 10, ty + th - 4.5, 20, 2.5, 1.25, hexa(HX_ACCENT, 0.95));
        } else if (hov) {
            fill_rrect(cr, x, ty, w, th, 9, rgba(1, 1, 1, 0.08));
            stroke_rrect(cr, x + 0.5, ty + 0.5, w - 1, th - 1, 8.5, rgba(1, 1, 1, 0.07), 1);
        }
        add_hit(HIT_TAB, x, ty, w, th, i);

        /* favicon */
        draw_favicon(cr, tabs[i].fav, x + 18, ty + th / 2.0, 15);

        /* título */
        double title_x = x + 31;
        double title_w = w - 31 - 24;
        if (title_w < 20) title_w = 20;
        int thh = 0;
        text_size(cr, tabs[i].title, 11.5, active ? 500 : 400, 0, NULL, &thh);
        Col tc = active ? hexa(HX_TXT, 0.96) : rgba(0.74, 0.78, 0.84, 0.88);
        draw_text(cr, tabs[i].title, 11.5, active ? 500 : 400, tc, title_x, ty + th / 2.0 - thh / 2.0, title_w, 0);

        /* fechar aba (só aparece na aba ativa ou com hover, como no Chrome) */
        if (active || hov) {
            double bx = x + w - 15, by = ty + th / 2.0;
            int close_hover = is_hover(HIT_TAB_CLOSE, i);
            if (close_hover) {
                fill_rrect(cr, bx - 9, by - 9, 18, 18, 5, rgba(1, 1, 1, 0.12));
            }
            stroke_setup(cr, close_hover ? rgba(1, 1, 1, 0.96) : (active ? rgba(0.86, 0.89, 0.93, 0.72) : rgba(0.72, 0.76, 0.82, 0.55)), 1.5);
            ic_x(cr, bx, by, 10);
            add_hit(HIT_TAB_CLOSE, bx - 10, by - 10, 20, 20, i);
        }
        x += w + 4;
    }

    /* botão + */
    int p_hov = is_hover(HIT_NEWTAB, -1);
    double px = x + 3, py = (TAB_H - 26) / 2.0;
    if (px + 26 < max_right) {
        if (p_hov) {
            fill_rrect(cr, px, py, 26, 26, 8, rgba(1, 1, 1, 0.13));
            stroke_rrect(cr, px + 0.5, py + 0.5, 25, 25, 7.5, hexa(HX_ACCENT, 0.55), 1);
        }
        stroke_setup(cr, p_hov ? rgba(1, 1, 1, 1) : rgba(0.78, 0.82, 0.88, 0.78), 1.6);
        ic_plus(cr, px + 13, py + 13, 15);
        add_hit(HIT_NEWTAB, px, py, 26, 26, -1);
    }

    /* botões de janela */
    struct { int type, x; } ctrls[3] = {{HIT_MIN, min_x}, {HIT_MAX, max_x}, {HIT_CLOSE, close_x}};
    for (int i = 0; i < 3; i++) {
        int hov = is_hover(ctrls[i].type, -1);
        double bx = ctrls[i].x, by = cy;
        if (i == 2 && hov) {
            fill_rrect(cr, bx, by, cw, ch, 8, hexa(0xD32F2F, 0.92));
        } else if (hov) {
            fill_rrect(cr, bx, by, cw, ch, 8, rgba(1, 1, 1, 0.13));
            stroke_rrect(cr, bx + 0.5, by + 0.5, cw - 1, ch - 1, 7.5, rgba(1, 1, 1, 0.14), 1);
        }
        Col ic = (i == 2 && hov) ? rgba(1, 1, 1, 1) : rgba(0.82, 0.85, 0.90, 0.85);
        stroke_setup(cr, ic, 1.55);
        double cx = bx + cw / 2.0, ccy = by + ch / 2.0;
        if (i == 0) ic_chevron(cr, cx, ccy, 12, 0);
        else if (i == 1) ic_chevron(cr, cx, ccy, 12, 9);
        else ic_x(cr, cx, ccy, 13);
        add_hit(ctrls[i].type, bx, by, cw, ch, -1);
    }
}

/* ---------- chrome: toolbar ---------- */
static void draw_toolbar(cairo_t *cr) {
    int W = win_w;
    int top = TAB_H;
    int cy = top + TOOL_H / 2;

    /* botões de navegação */
    struct { int type; double cx; int enabled; } nav[3] = {
        {HIT_BACK, 26, can_back}, {HIT_FWD, 60, can_forward}, {HIT_RELOAD, 94, 1}
    };
    for (int i = 0; i < 3; i++) {
        int hov = is_hover(nav[i].type, -1);
        if (hov && nav[i].enabled) {
            fill_rrect(cr, nav[i].cx - 16, cy - 16, 32, 32, 10, rgba(1, 1, 1, 0.13));
            stroke_rrect(cr, nav[i].cx - 15.5, cy - 15.5, 31, 31, 9.5, rgba(1, 1, 1, 0.13), 1);
        }
        Col ic = nav[i].enabled ? (hov ? rgba(1, 1, 1, 0.98) : rgba(0.80, 0.84, 0.89, 0.88))
                                : rgba(0.62, 0.66, 0.72, 0.30);
        stroke_setup(cr, ic, 1.75);
        if (i == 0) ic_chevron(cr, nav[i].cx, cy, 17, -1);
        else if (i == 1) ic_chevron(cr, nav[i].cx, cy, 17, 1);
        else ic_reload(cr, nav[i].cx, cy, 17);
        add_hit(nav[i].type, nav[i].cx - 16, cy - 16, 32, 32, -1);
    }

    /* omnibox */
    double ox = 116, oy = top + 7, oh = 32, oright = W - 160;
    double ow = oright - ox;
    if (ow < 160) ow = 160;
    int ofocus = editing;
    int ohov = is_hover(HIT_OMNIBOX, -1);
    Col obg = ofocus ? rgba(1, 1, 1, 0.09) : (ohov ? rgba(1, 1, 1, 0.085) : rgba(1, 1, 1, 0.052));
    Col oborder = ofocus ? hexa(HX_ACCENT, 0.80) : (ohov ? hexa(HX_ACCENT, 0.50) : rgba(1, 1, 1, 0.085));
    panel(cr, ox, oy, ow, oh, oh / 2.0, obg, oborder);
    if (ofocus || ohov) {
        /* brilho da borda: hover em vermelho suave, foco mais forte */
        stroke_rrect(cr, ox - 1.5, oy - 1.5, ow + 3, oh + 3, oh / 2.0 + 1.5, hexa(HX_ACCENT, ofocus ? 0.16 : 0.09), 3);
    }

    int is_ntp = (tabs[active_tab].page == PAGE_NEWTAB);
    double ix = ox + 17, iy = oy + oh / 2.0;
    if (editing) {
        stroke_setup(cr, rgba(0.76, 0.80, 0.86, 0.8), 1.5);
        cairo_arc(cr, ix, iy, 6.5, 0, 2 * PI);
        cairo_stroke(cr);
        cairo_move_to(cr, ix - 6.5, iy);
        cairo_line_to(cr, ix + 6.5, iy);
        cairo_move_to(cr, ix, iy - 6.5);
        cairo_curve_to(cr, ix + 4.0, iy - 2.5, ix + 4.0, iy + 2.5, ix, iy + 6.5);
        cairo_move_to(cr, ix, iy - 6.5);
        cairo_curve_to(cr, ix - 4.0, iy - 2.5, ix - 4.0, iy + 2.5, ix, iy + 6.5);
        cairo_stroke(cr);
    } else if (is_ntp) {
        stroke_setup(cr, rgba(0.74, 0.78, 0.84, 0.8), 1.65);
        ic_search(cr, ix, iy, 15);
    } else {
        stroke_setup(cr, rgba(0.74, 0.78, 0.84, 0.85), 1.5);
        ic_lock(cr, ix, iy + 0.5, 13);
    }

    double tx = ox + 34;
    double tmax = ow - 34 - 36;
    if (editing) {
        Col tc = rgba(0.96, 0.97, 0.98, 1);
        if (edit_buf[0]) {
            int tw = draw_text(cr, edit_buf, 12.5, 400, tc, tx, oy + oh / 2.0 - 9, tmax - 4, 0);
            fill_rrect(cr, tx + tw + 1.5, oy + 9, 1.5, 14, 0.75, hexa(HX_ACCENT, 0.95));
        } else {
            draw_text_left_cy(cr, "Pesquise ou digite um endereço", 12.5, 400, rgba(0.62, 0.66, 0.72, 0.85), tx, oy + oh / 2.0, tmax - 4, 0);
            fill_rrect(cr, tx - 1, oy + 9, 1.5, 14, 0.75, hexa(HX_ACCENT, 0.95));
        }
    } else if (is_ntp) {
        draw_text_left_cy(cr, "Pesquise ou digite um endereço", 12.5, 400, rgba(0.62, 0.66, 0.72, 0.85), tx, oy + oh / 2.0, tmax, 0);
    } else {
        draw_text_left_cy(cr, tabs[active_tab].url, 12.5, 400, rgba(0.92, 0.94, 0.96, 0.95), tx, oy + oh / 2.0, tmax, 0);
    }
    add_hit(HIT_OMNIBOX, ox, oy, ow, oh, -1);

    /* estrela (favorito) */
    double sx = ox + ow - 21, shy = oy + oh / 2.0;
    int shov = is_hover(HIT_STAR, -1);
    if (shov) {
        fill_rrect(cr, sx - 12, shy - 12, 24, 24, 7, rgba(1, 1, 1, 0.13));
        stroke_rrect(cr, sx - 11.5, shy - 11.5, 23, 23, 6.5, rgba(1, 1, 1, 0.14), 1);
    }
    stroke_setup(cr, star_on ? hexa(HX_ACCENT, 0.95) : (shov ? rgba(1, 1, 1, 0.95) : rgba(0.76, 0.80, 0.86, 0.82)), 1.6);
    ic_star(cr, sx, shy, 16, star_on);
    if (star_on) { cairo_set_source_rgba(cr, 0.83, 0.18, 0.18, 0.95); ic_star_path(cr, sx, shy, 16); cairo_fill(cr); }
    add_hit(HIT_STAR, sx - 13, shy - 13, 26, 26, -1);

    /* ícones à direita */
    double rx = W - 30, rcy = cy;
    struct { int type; double cx; } right[4] = {
        {HIT_MENU, rx}, {HIT_PROFILE, rx - 36}, {HIT_EXT, rx - 70}, {HIT_DOWNLOAD, rx - 104}
    };
    for (int i = 0; i < 4; i++) {
        if (right[i].type == HIT_PROFILE) continue;
        int hov = is_hover(right[i].type, -1);
        if (hov || (right[i].type == HIT_MENU && menu_open)) {
            fill_rrect(cr, right[i].cx - 15, rcy - 15, 30, 30, 9, rgba(1, 1, 1, 0.13));
            stroke_rrect(cr, right[i].cx - 14.5, rcy - 14.5, 29, 29, 8.5, rgba(1, 1, 1, 0.14), 1);
        }
        Col ic = (hov || (right[i].type == HIT_MENU && menu_open)) ? rgba(1, 1, 1, 0.97) : rgba(0.79, 0.83, 0.89, 0.88);
        stroke_setup(cr, ic, 1.65);
        if (right[i].type == HIT_DOWNLOAD) ic_download(cr, right[i].cx, rcy, 17);
        else if (right[i].type == HIT_EXT) ic_grid(cr, right[i].cx, rcy, 16);
        else ic_menu(cr, right[i].cx, rcy, 15);
        add_hit(right[i].type, right[i].cx - 15, rcy - 15, 30, 30, -1);
    }
    /* perfil */
    {
        double pcx = rx - 36;
        int phov = is_hover(HIT_PROFILE, -1);
        if (phov) {
            fill_rrect(cr, pcx - 16, rcy - 16, 32, 32, 10, rgba(1, 1, 1, 0.11));
            stroke_rrect(cr, pcx - 15.5, rcy - 15.5, 31, 31, 9.5, rgba(1, 1, 1, 0.14), 1);
        }
        cairo_matrix_t pmat;
        cairo_matrix_init_translate(&pmat, pcx - 13, rcy - 13);
        cairo_pattern_set_matrix(g_pat_profile, &pmat);
        cairo_arc(cr, pcx, rcy, 13, 0, 2 * PI);
        cairo_set_source(cr, g_pat_profile);
        cairo_fill(cr);
        cairo_arc(cr, pcx, rcy, 13, 0, 2 * PI);
        cairo_set_source_rgba(cr, 1, 1, 1, phov ? 0.55 : 0.24);
        cairo_set_line_width(cr, 1.4);
        cairo_stroke(cr);
        draw_text_center_cy(cr, "L", 11, 700, rgba(1, 1, 1, 0.97), pcx, rcy - 0.5, 0);
        add_hit(HIT_PROFILE, pcx - 15, rcy - 15, 30, 30, -1);
    }

    /* linhas separadoras */
    cairo_set_source_rgba(cr, 1, 1, 1, 0.055);
    cairo_set_line_width(cr, 1);
    cairo_move_to(cr, 0, top + 0.5);
    cairo_line_to(cr, W, top + 0.5);
    cairo_stroke(cr);
}

/* ---------- chrome: barra de favoritos ---------- */
static const struct { const char *label; int fav; int arg; } bookmarks[] = {
    {"FlameBrowser", FAV_FLAME, 0},
    {"GitHub", FAV_GITHUB, 1},
    {"FlameWM", FAV_FWM, 2},
    {"Documentação", FAV_DOC, 2},
    {"YouTube", FAV_YT, 3},
    {"E-mail", FAV_MAIL, 4},
};

static void draw_bookmarks(cairo_t *cr) {
    int W = win_w;
    int top = TAB_H + TOOL_H;
    int bh = BOOK_H;

    /* fundo translúcido sutil para a barra */
    fill_rrect(cr, 0, top, W, bh, 0, rgba(0.035, 0.04, 0.05, 0.35));

    double x = 10;
    double cy = top + bh / 2.0;
    int nb = (int)(sizeof(bookmarks) / sizeof(bookmarks[0]));
    for (int i = 0; i < nb; i++) {
        int tw = 0;
        text_size(cr, bookmarks[i].label, 11.5, 500, 0, &tw, NULL);
        double w = 8 + 14 + 6 + tw + 9;
        int hov = is_hover(HIT_BOOKMARK, i);
        if (hov) {
            fill_rrect(cr, x, cy - 11, w, 22, 7, rgba(1, 1, 1, 0.11));
            stroke_rrect(cr, x + 0.5, cy - 10.5, w - 1, 21, 6.5, rgba(1, 1, 1, 0.13), 1);
        }
        draw_favicon(cr, bookmarks[i].fav, x + 8 + 7, cy, 14);
        draw_text_left_cy(cr, bookmarks[i].label, 11.5, 500, hov ? rgba(0.96, 0.97, 0.98, 0.96) : rgba(0.73, 0.77, 0.83, 0.92), x + 8 + 14 + 6, cy, 0, 0);
        add_hit(HIT_BOOKMARK, x, cy - 12, w, 24, i);
        x += w + 2;
    }

    /* todos os favoritos (direita) */
    {
        const char *lbl = "Todos os favoritos";
        int tw = 0;
        text_size(cr, lbl, 11, 500, 0, &tw, NULL);
        double w = tw + 26;
        double bx = W - 14 - w;
        int hov = is_hover(HIT_ALLBOOK, -1);
        if (hov) {
            fill_rrect(cr, bx, cy - 11, w, 22, 7, rgba(1, 1, 1, 0.11));
            stroke_rrect(cr, bx + 0.5, cy - 10.5, w - 1, 21, 6.5, rgba(1, 1, 1, 0.13), 1);
        }
        draw_text_left_cy(cr, lbl, 11, 500, hov ? rgba(0.98, 0.99, 1, 0.98) : rgba(0.63, 0.68, 0.75, 0.9), bx + 4, cy, 0, 0);
        stroke_setup(cr, rgba(0.62, 0.67, 0.74, 0.8), 1.5);
        ic_chevron(cr, bx + w - 9, cy, 9, 1);
        add_hit(HIT_ALLBOOK, bx, cy - 12, w, 24, -1);
    }

    cairo_set_source_rgba(cr, 1, 1, 1, 0.055);
    cairo_set_line_width(cr, 1);
    cairo_move_to(cr, 0, top + bh - 0.5);
    cairo_line_to(cr, W, top + bh - 0.5);
    cairo_stroke(cr);
}


/* ===================== Navegador real: GTK3 + WebKitGTK 4.1 ===================== */

static GtkWidget *main_window = NULL;
static GtkWidget *chrome_area = NULL;
static GtkWidget *web_stack = NULL;
/* Cache da chrome em superfície Cairo; eventos de hover redesenham só o
 * retângulo sujo (antigo + novo elemento) e copiam o resto do cache. */
static cairo_surface_t *g_chrome_cache = NULL;
static int g_chrome_cache_w = 0, g_chrome_cache_h = 0;
static int g_chrome_full_dirty = 1;
static int g_chrome_dirty_set = 0;
static int g_chrome_dx = 0, g_chrome_dy = 0, g_chrome_dw = 0, g_chrome_dh = 0;
static GtkWidget *toast_label = NULL;
static GtkWidget *overlay_widget = NULL;
static GtkWidget *menu_popup = NULL;
static GdkCursor *cur_default = NULL, *cur_hand = NULL, *cur_text = NULL;
static guint toast_timer = 0;
static const char *ntp_uri = FLAME_NTP_URI;
static WebKitWebsiteDataManager *data_mgr = NULL;
static WebKitWebContext *web_ctx = NULL;
static WebKitMemoryPressureSettings *mem_pressure = NULL;

/* FLAME_COMPOSITING=1: mantém o caminho de composição ligado para o jogo
 * WebGL (three.js) conseguir criar contexto. Sem isso o tuning abaixo desliga
 * composição/DMABUF e o renderer morre em "A WebGL context could not be
 * created". Não liga WebGL nem WebAudio; combine com FLAME_WEBGL=1 (e
 * FLAME_WEBAUDIO=1 se o site tiver som). */
static int compositing_forced(void) {
    const char *v = getenv("FLAME_COMPOSITING");
    return v && strcmp(v, "0") != 0;
}

/* Knobs brutos (antes de qualquer thread): X11/Skia em software sem tentar
 * EGL/DMABUF e glibc com poucas arenas. Herdado pelos processos filhos do
 * WebKit (WebProcess/NetworkProcess). */
static void tune_runtime_early(void) {
    /* FLAME_RAW_ENV=0 desliga os flags de ambiente (diagnóstico). */
    const char *raw_env = getenv("FLAME_RAW_ENV");
    if ((!raw_env || strcmp(raw_env, "0") != 0) && !compositing_forced()) {
        setenv("WEBKIT_DISABLE_COMPOSITING_MODE", "1", 0);
        setenv("WEBKIT_DISABLE_DMABUF_RENDERER", "1", 0);
        setenv("WEBKIT_DISABLE_DMABUF_ATLAS", "1", 0);
    }
    /* FLAME_MALLOC_TUNE=0 evita o tuning do glibc (diagnóstico). */
    const char *mt = getenv("FLAME_MALLOC_TUNE");
    if (!mt || strcmp(mt, "0") != 0) {
        setenv("MALLOC_ARENA_MAX", "2", 0);
#ifdef __GLIBC__
        mallopt(M_ARENA_MAX, 2);
#endif
    }
    /* Tiers do JavaScriptCore: expostos só como diagnóstico.
     *   FLAME_JSC_JIT=0 -> interpretador puro
     *   FLAME_JSC_JIT=1 -> força todos os tiers
     * Ausente = comportamento padrão do WebKit (medido como melhor equilíbrio). */
    {
        const char *want = getenv("FLAME_JSC_JIT");
        if (want && strcmp(want, "0") == 0) {
            /* Só opt-in: interpretador puro. Medido em 6 rodadas de 3 abas:
             * PSS médio 580 MB (sem JIT) x 608 MB (com JIT) — dentro do
             * ruído, e JSJITCode ocupa só 5-8 MB. Não vale como default. */
            setenv("JSC_useJIT", "0", 0);
            setenv("JSC_useBaselineJIT", "0", 0);
            setenv("JSC_useDFGJIT", "0", 0);
            setenv("JSC_useFTLJIT", "0", 0);
            setenv("JSC_useOMGJIT", "0", 0);
        } else if (want && strcmp(want, "1") == 0) {
            setenv("JSC_useJIT", "1", 0);
            setenv("JSC_useBaselineJIT", "1", 0);
            setenv("JSC_useDFGJIT", "1", 0);
            setenv("JSC_useFTLJIT", "1", 0);
            setenv("JSC_useOMGJIT", "1", 0);
        }
    }
    /* GStreamer: decoders em software com thread por núcleo. O WebProcess
     * roda com 2 núcleos (E5300), então 2 threads de decode evitam
     * sub-utilização e mantêm a fila cheia sem buffer extra. */
    if (!getenv("FLAME_NO_GST_TUNE")) {
        /* H.264/VP9/AV1 via libav (instalado por gst-libav); o rank garante
         * que o decoder correto ganhe de alternativas lentas/incompletas. */
        setenv("GST_PLUGIN_FEATURE_RANK",
               "avdec_h264:MAX,avdec_h265:MAX,avdec_vp9:MAX,avdec_av1:MAX,"
               "avdec_aac:MAX,avdec_mp3:MAX,vp9dec:256,opusdec:MAX", 0);
        /* Fila de decode: 30 quadros absorvem jitter do I/O sem crescer RSS. */
        setenv("GST_VIDEO_DECODER_MAX_ERRORS", "0", 0);
        /* Playbin3: um único pipeline reaproveitado entre trocas de faixa
         * (MSE/DASH), em vez de recriar o pipeline a cada segmento. */
        setenv("WEBKIT_GST_USE_PLAYBIN3", "1", 0);
        /* Teto de decodificação: WebKit espera "WxH@FPS" (parse imprime
         * "max width=%u, max height=%u, max frame rate=%u"). 1080p30 é o
         * máximo que o E5300 entrega em software; acima disso o WebKit
         * escolhe a faixa DASH menor em vez de tentar 4K e travar.
         * FLAME_VIDEO_MAX=off desliga o teto. */
        if (!getenv("WEBKIT_GST_VIDEO_DECODING_LIMIT")) {
            const char *vmax = getenv("FLAME_VIDEO_MAX");
            if (!vmax) vmax = "1920x1080@30";
            if (strcmp(vmax, "off") != 0) setenv("WEBKIT_GST_VIDEO_DECODING_LIMIT", vmax, 1);
        }
        /* Escala do videoconvert em thread separada do decode: 1080p->640px
         * em software deixa de bloquear o pipeline principal. */
        setenv("WEBKIT_GST_USE_VIDEOCONVERT_SCALE", "1", 0);
        /* Sem GL/DMABUF: sink de software puro (GMA4 não tem GPU usável). */
        setenv("WEBKIT_GST_DISABLE_GL_SINK", "1", 0);
        setenv("WEBKIT_GST_DMABUF_SINK_DISABLED", "1", 0);
        /* DASH/HLS úteis em sites de streaming; custo zero quando o site não usa. */
        setenv("WEBKIT_GST_ENABLE_DASH_SUPPORT", "1", 0);
        setenv("WEBKIT_GST_ENABLE_HLS_SUPPORT", "1", 0);
        /* Não decodificar vídeo fora da tela: economiza decode de abas
         * ocultas (o default já é este, fixado para não regredir). */
        setenv("WEBKIT_GST_ALLOW_PLAYBACK_OF_INVISIBLE_VIDEOS", "0", 0);
    }
}

/* Teto de quadros do WebKit em renderização por software.
 *
 * O DisplayLink do WebKitGTK (Source/WebKit/UIProcess/glib/DisplayLinkGLib.cpp)
 * aceita WEBKIT_DISPLAY_REFRESH_THROTTLE_FPS, desde que o valor seja divisor
 * inteiro do refresh real do monitor. Em vez de desligar animações, CSS,
 * canvas ou WebGL, limitamos o relógio de composição: tudo continua rodando,
 * só que a ~15 fps (20 fps em monitores sem divisor exato, etc.).
 *
 * FLAME_FPS_CAP=<fps|off> ajusta o alvo; WEBKIT_DISPLAY_REFRESH_THROTTLE_FPS
 * definido pelo usuário tem prioridade. Se o WebKit futuro remover esse hook,
 * o browser continua funcionando (apenas sem o teto). */
static void setup_display_throttle(void) {
    if (getenv("WEBKIT_DISPLAY_REFRESH_THROTTLE_FPS")) return;
    const char *cap = getenv("FLAME_FPS_CAP");
    int target = 15;
    if (cap && *cap) {
        if (strcmp(cap, "off") == 0 || strcmp(cap, "0") == 0) return;
        target = atoi(cap);
        if (target <= 0) return;
    }

    int hz = 0;
    GdkDisplay *dpy = gdk_display_get_default();
    if (dpy) {
        GdkMonitor *mon = gdk_display_get_primary_monitor(dpy);
        if (!mon && gdk_display_get_n_monitors(dpy) > 0)
            mon = gdk_display_get_monitor(dpy, 0);
        if (mon) {
            int mhz = gdk_monitor_get_refresh_rate(mon);
            if (mhz > 0) hz = (int)lround(mhz / 1000.0);
        }
    }
    if (hz < 24) hz = 60;
    if (target >= hz) return;

    int fps = 0;
    for (int f = target; f >= 10; f--) {
        if (hz % f == 0) { fps = f; break; }
    }
    if (!fps) return;

    char buf[16];
    snprintf(buf, sizeof(buf), "%d", fps);
    setenv("WEBKIT_DISPLAY_REFRESH_THROTTLE_FPS", buf, 0);
    if (getenv("FLAME_DEBUG")) {
        fprintf(stderr, "FlameBrowser: display %dHz -> teto de %d fps (software)\n", hz, fps);
        fflush(stderr);
    }
}

/* MemoryPressure do WebKitGTK configurável por ambiente:
 *   FLAME_PRESSURE_MB=<MB|off>  (default 768)
 *   FLAME_PRESSURE_POLL=<seg>   (default 10)
 *   FLAME_PRESSURE_STRICT=<0-1> (default 0.75; conservative = 0.5)
 * Default do WebKit = RAM do sistema (1923 MB), conservative 0.33 (634 MB)
 * e poll 30 s — tarde demais para 2 GiB. Com 768 MB: conservative 384 MB
 * (limpa caches sem travar) e strict 576 MB (GC crítico). GitHub fica em
 * ~360 MB a 15 fps, então não entra em pressão constante. */
static void setup_web_context(void) {
    const char *profile = getenv("FLAME_PROFILE_DIR");
    if (!profile || !*profile) profile = FLAME_PROFILE_DIR;
    char data_dir[1024], cache_dir[1024];
    snprintf(data_dir, sizeof(data_dir), "%s/webkit-data", profile);
    snprintf(cache_dir, sizeof(cache_dir), "%s/webkit-cache", profile);
    g_mkdir_with_parents(data_dir, 0700);
    g_mkdir_with_parents(cache_dir, 0700);

    const char *pm = getenv("FLAME_PRESSURE_MB");
    int pressure_on = !(pm && strcmp(pm, "off") == 0);
    unsigned limit = (pm && *pm) ? (unsigned)atoi(pm) : 768;
    if (limit < 64) limit = 64;
    const char *poll_s = getenv("FLAME_PRESSURE_POLL");
    double poll = (poll_s && *poll_s) ? atof(poll_s) : 10.0;
    if (poll < 0.2) poll = 0.2;
    const char *strict_s = getenv("FLAME_PRESSURE_STRICT");
    double strict = (strict_s && *strict_s) ? atof(strict_s) : 0.75;
    if (strict < 0.4) strict = 0.4;
    if (strict > 0.95) strict = 0.95;
    double conservative = 0.5;
    if (conservative >= strict) conservative = strict * 0.5;

    if (pressure_on) {
        mem_pressure = webkit_memory_pressure_settings_new();
        webkit_memory_pressure_settings_set_memory_limit(mem_pressure, limit);
        /* strict precisa ser definido antes de conservative (assertivo no WebKit:
         * conservative < strict; o strict default é 0.5). */
        webkit_memory_pressure_settings_set_strict_threshold(mem_pressure, strict);
        webkit_memory_pressure_settings_set_conservative_threshold(mem_pressure, conservative);
        webkit_memory_pressure_settings_set_poll_interval(mem_pressure, poll);
        /* aplica também ao NetworkProcess (precisa ser antes do data manager) */
        webkit_website_data_manager_set_memory_pressure_settings(mem_pressure);
    }

    data_mgr = webkit_website_data_manager_new(
        "base-data-directory", data_dir,
        "base-cache-directory", cache_dir,
        NULL);
    web_ctx = g_object_new(WEBKIT_TYPE_WEB_CONTEXT,
        "website-data-manager", data_mgr,
        "memory-pressure-settings", pressure_on ? mem_pressure : NULL,
        "process-swap-on-cross-site-navigation-enabled", FALSE,
        NULL);
    /* Modelo de cache: DOCUMENT_BROWSER é o default, com limites menores para
     * máquinas de pouca RAM. FLAME_CACHE_MODEL=web|document|viewer permite
     * selecionar outro perfil; web usa o cache mais agressivo do WebKit. */
    {
        const char *cm = getenv("FLAME_CACHE_MODEL");
        WebKitCacheModel model = WEBKIT_CACHE_MODEL_DOCUMENT_BROWSER;
        if (cm && strcmp(cm, "web") == 0) model = WEBKIT_CACHE_MODEL_WEB_BROWSER;
        else if (cm && strcmp(cm, "viewer") == 0) model = WEBKIT_CACHE_MODEL_DOCUMENT_VIEWER;
        webkit_web_context_set_cache_model(web_ctx, model);
        if (getenv("FLAME_DEBUG")) {
            fprintf(stderr, "FlameBrowser: cache_model=%s\n", cm ? cm : "document");
            fflush(stderr);
        }
    }
    /* Limite de WebProcess: cada processo extra custa ~120-250 MB de PSS nesta
     * máquina. O default é derivado da RAM: 1 processo por ~700 MB de RAM
     * física, no mínimo 1 e no máximo 3. Abaixo disso o WebKit reusa processo
     * entre origens (menos isolamento, mais RAM livre). Isolamento de site
     * continua ligado para o que o limite permitir. */
    {
        const char *pl = getenv("FLAME_WEBPROC_LIMIT");
        long phys_kb = sysconf(_SC_PHYS_PAGES) * sysconf(_SC_PAGE_SIZE) / 1024;
        guint lim;
        if (pl && *pl) {
            int v = atoi(pl);
            lim = v > 0 ? (guint)v : 0;
        } else {
            lim = (guint)(phys_kb / (700L * 1024L));
            if (lim < 1) lim = 1;
            if (lim > 3) lim = 3;
        }
        if (lim > 0) webkit_web_context_set_web_process_count_limit(web_ctx, lim);
        if (getenv("FLAME_DEBUG")) {
            fprintf(stderr, "FlameBrowser: RAM=%ldMB limite_webprocess=%u\n",
                    phys_kb / 1024, lim);
            fflush(stderr);
        }
    }
    webkit_web_context_set_spell_checking_enabled(web_ctx, FALSE);
    webkit_web_context_set_use_system_appearance_for_scrollbars(web_ctx, FALSE);

    if (getenv("FLAME_DEBUG")) {
        fprintf(stderr, "FlameBrowser: perfil=%s cache=%s pressure=%s %uMB poll=%.1f cons=%.2f strict=%.2f\n",
                data_dir, cache_dir, pressure_on ? "on" : "off", limit, poll, conservative, strict);
        fflush(stderr);
    }
}

/* Features do WebKit que custam CPU sem entregar nada no modo software
 * (sem GPU). Desligar aqui não remove funcionalidade de site: são caminhos de
 * aceleração/composição que já estão inertes com POLICY_NEVER, além de
 * otimizações de pintura que só fazem sentido com GPU. */
static void tune_web_features(WebKitSettings *st) {
    if (getenv("FLAME_NO_FEATURE_TUNE")) return;
    const int comp = compositing_forced();
    static const char *off[] = {
        "AcceleratedCompositing",
        "ForceCompositingMode",
        "AcceleratedCompositingForFixedPosition",
        "AcceleratedCompositingForOverflowScroll",
        "CanvasUsesAcceleratedDrawing",
        "WebGLUsingMetal",
        "ThreadedScrollbarScrolling",
        "CSSPaintingAPI",
        "SpatialNavigation",
    };
    /* Índices 0-4 do vetor acima são o caminho de composição/canvas. */
    const size_t comp_count = 5;
    WebKitFeatureList *all = webkit_settings_get_all_features();
    if (!all) return;
    gsize n = webkit_feature_list_get_length(all);
    for (gsize i = 0; i < n; i++) {
        WebKitFeature *f = webkit_feature_list_get(all, i);
        const char *id = webkit_feature_get_identifier(f);
        if (!id) continue;
        for (size_t k = 0; k < sizeof(off) / sizeof(off[0]); k++) {
            if (comp && k < comp_count) continue; /* composição preservada */
            if (strcmp(id, off[k]) == 0) {
                webkit_settings_set_feature_enabled(st, f, FALSE);
                if (getenv("FLAME_DEBUG"))
                    fprintf(stderr, "FlameBrowser: feature off %s\n", id);
                break;
            }
        }
    }
}

static void force_full_repaint(void);
static gboolean deferred_repaint_cb(gpointer data);
static void on_web_process_terminated(WebKitWebView *view,
                                      WebKitWebProcessTerminationReason reason,
                                      gpointer data);

/* Fullscreen de elemento <video> (YouTube): o WebKit redimensiona a view
 * sozinho (retorno TRUE). Aqui só escondemos a chrome e forçamos repaint,
 * porque em software o que sobra da moldura fica preto no topo. */
static gboolean on_video_enter_fullscreen(WebKitWebView *v, gpointer data) {
    (void)v; (void)data;
    if (chrome_area) gtk_widget_hide(chrome_area);
    force_full_repaint();
    g_timeout_add(120, (GSourceFunc)deferred_repaint_cb, NULL);
    return TRUE;
}

static gboolean on_video_leave_fullscreen(WebKitWebView *v, gpointer data) {
    (void)v; (void)data;
    if (chrome_area) gtk_widget_show(chrome_area);
    force_full_repaint();
    g_timeout_add(120, (GSourceFunc)deferred_repaint_cb, NULL);
    return TRUE;
}

static void configure_web_view(WebKitWebView *view) {
    WebKitSettings *st = webkit_web_view_get_settings(view);
    /* GMA 4 Series não tem GPU utilizável pelo WebKit: render em CPU. */
    webkit_settings_set_hardware_acceleration_policy(st,
        compositing_forced() ? WEBKIT_HARDWARE_ACCELERATION_POLICY_ALWAYS
                             : WEBKIT_HARDWARE_ACCELERATION_POLICY_NEVER);
    webkit_settings_set_allow_file_access_from_file_urls(st, TRUE);
    webkit_settings_set_enable_smooth_scrolling(st, FALSE);
    webkit_settings_set_enable_back_forward_navigation_gestures(st, FALSE);
    webkit_settings_set_enable_accelerated_2d_canvas(st, FALSE);
    webkit_settings_set_enable_2d_canvas_acceleration(st, FALSE);
    tune_web_features(st);
    /* Low-end defaults para GMA4/2 GiB; FLAME_WEBGL=1, FLAME_WEBAUDIO=1 e
     * FLAME_PAGE_CACHE=1 reativam se algum site precisar. */
    const char *webgl = getenv("FLAME_WEBGL");
    const char *webaudio = getenv("FLAME_WEBAUDIO");
    const char *page_cache = getenv("FLAME_PAGE_CACHE");
    webkit_settings_set_enable_webgl(st, webgl && strcmp(webgl, "1") == 0);
    webkit_settings_set_enable_webaudio(st, webaudio && strcmp(webaudio, "1") == 0);
    webkit_settings_set_enable_page_cache(st, page_cache && strcmp(page_cache, "1") == 0);

    /* Console do site no stdout do processo: usado pelo runner do JetStream
     * (FLAME_CONSOLE=1) para capturar a pontuação sem depender de DevTools. */
    if (getenv("FLAME_CONSOLE"))
        webkit_settings_set_enable_write_console_messages_to_stdout(st, TRUE);

    /* Vídeo continua habilitado, mas só toca após gesto do usuário (o
     * WebKitGTK moderno já bloqueia autoplay com som por padrão). */
    if (!getenv("FLAME_ALLOW_AUTOPLAY"))
        webkit_settings_set_media_playback_requires_user_gesture(st, TRUE);

    /* Reprodução de vídeo: MediaSource (YouTube/MSE), capabilities e inline
     * são necessários para os sites de vídeo; sem isso o player mostra
     * "Your browser can't play this video". O decode continua em software
     * (sem GPU), via decoders do GStreamer. */
    webkit_settings_set_enable_media(st, TRUE);
    webkit_settings_set_enable_mediasource(
        st, !(getenv("FLAME_NO_MSE") && strcmp(getenv("FLAME_NO_MSE"), "1") == 0));
    webkit_settings_set_enable_media_capabilities(st, TRUE);
    webkit_settings_set_media_playback_allows_inline(st, TRUE);
    webkit_settings_set_enable_encrypted_media(
        st, !(getenv("FLAME_NO_EME") && strcmp(getenv("FLAME_NO_EME"), "1") == 0));
    /* Fullscreen de elemento <video>: sem isso o YouTube "tela cheia" não
     * entra e a janela fica com pintura velha (barra preta no topo). */
    webkit_settings_set_enable_fullscreen(st, TRUE);

    /* UA customizável: sites como o YouTube escolhem o pipeline de mídia
     * (MSE/DASH x MP4 progressivo) pelo UA. FLAME_UA permite testar/forçar
     * um caminho que não caia no bug de re-registro de esquema do WebKit. */
    const char *ua = getenv("FLAME_UA");
    if (ua && *ua) webkit_settings_set_user_agent(st, ua);

    g_signal_connect(view, "enter-fullscreen", G_CALLBACK(on_video_enter_fullscreen), NULL);
    g_signal_connect(view, "leave-fullscreen", G_CALLBACK(on_video_leave_fullscreen), NULL);
    g_signal_connect(view, "web-process-terminated", G_CALLBACK(on_web_process_terminated), NULL);

    /* fundo escuro evita flash branco ao abrir aba/página */
    GdkRGBA bg = { 0x0b / 255.0, 0x0d / 255.0, 0x11 / 255.0, 1.0 };
    webkit_web_view_set_background_color(view, &bg);
}

/* Menos trabalho de pintura por quadro: com render em software, cada animação
 * CSS/scroll suave custa CPU em TODOS os frames. Animações continuam
 * funcionando (duração ~0), só não geram 60 repaints por segundo. */
static void install_motion_tune(WebKitWebView *view) {
    if (getenv("FLAME_NO_MOTION_TUNE")) return;
    static const char kCss[] =
        "*,*::before,*::after{animation-duration:.001ms!important;"
        "animation-delay:0s!important;animation-iteration-count:1!important;"
        "transition-duration:.001ms!important;transition-delay:0s!important;"
        "scroll-behavior:auto!important}";
    WebKitUserContentManager *ucm = webkit_web_view_get_user_content_manager(view);
    if (!ucm) return;
    WebKitUserStyleSheet *ss = webkit_user_style_sheet_new(
        kCss, WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES,
        WEBKIT_USER_STYLE_LEVEL_USER, NULL, NULL);
    if (ss) webkit_user_content_manager_add_style_sheet(ucm, ss);
}

static const char *BOOKMARK_URLS[] = {
    "https://github.com/cookiepy0/flamebrowser",
    "https://github.com/",
    "https://github.com/cookiepy0",
    "https://github.com/cookiepy0/flamebrowser/tree/main/docs",
    "https://www.youtube.com/",
    "https://mail.google.com/"
};

static int is_ntp_uri(const char *uri) {
    if (!uri || !*uri) return 1;
    if (strcmp(uri, ntp_uri) == 0) return 1;
    if (strstr(uri, "flame-newtab/newtab.html")) return 1;
    if (strcmp(uri, "about:newtab") == 0) return 1;
    return 0;
}

static int pick_fav(const char *uri) {
    if (!uri) return FAV_FLAME;
    if (is_ntp_uri(uri)) return FAV_FLAME;
    if (strstr(uri, "github.com")) {
        if (strstr(uri, "/docs") || strstr(uri, "tree/main/docs")) return FAV_DOC;
        return FAV_GITHUB;
    }
    if (strstr(uri, "youtube.com") || strstr(uri, "youtu.be")) return FAV_YT;
    if (strstr(uri, "mail.google.com") || strstr(uri, "outlook.")) return FAV_MAIL;
    if (strstr(uri, "flamewm")) return FAV_FWM;
    return FAV_FLAME;
}

static void sync_chrome(void) {
    if (!chrome_area) return;
    g_chrome_full_dirty = 1;
    g_chrome_dirty_set = 0;
    gtk_widget_queue_draw(chrome_area);
}

static void sync_chrome_rect(int x, int y, int w, int h) {
    if (!chrome_area) return;
    if (g_chrome_full_dirty) { gtk_widget_queue_draw(chrome_area); return; }
    int x0 = x < 0 ? 0 : x;
    int y0 = y < 0 ? 0 : y;
    int x1 = x + w;
    int y1 = y + h;
    if (x1 > win_w) x1 = win_w;
    if (y1 > win_h) y1 = win_h;
    if (x1 <= x0 || y1 <= y0) return;
    if (!g_chrome_dirty_set) {
        g_chrome_dx = x0; g_chrome_dy = y0; g_chrome_dw = x1 - x0; g_chrome_dh = y1 - y0;
        g_chrome_dirty_set = 1;
    } else {
        int ax1 = g_chrome_dx + g_chrome_dw, ay1 = g_chrome_dy + g_chrome_dh;
        if (x0 < g_chrome_dx) g_chrome_dx = x0;
        if (y0 < g_chrome_dy) g_chrome_dy = y0;
        if (x1 > ax1) ax1 = x1;
        if (y1 > ay1) ay1 = y1;
        g_chrome_dw = ax1 - g_chrome_dx;
        g_chrome_dh = ay1 - g_chrome_dy;
    }
    gtk_widget_queue_draw_area(chrome_area, x0, y0, x1 - x0, y1 - y0);
}

static gboolean hide_toast_cb(gpointer data) {
    (void)data;
    toast_timer = 0;
    if (toast_label) gtk_widget_hide(toast_label);
    return G_SOURCE_REMOVE;
}

static void gtk_toast_show(const char *msg) {
    if (!toast_label) return;
    gtk_label_set_text(GTK_LABEL(toast_label), msg);
    gtk_widget_show(toast_label);
    if (toast_timer) g_source_remove(toast_timer);
    toast_timer = g_timeout_add(2200, hide_toast_cb, NULL);
}

static gboolean g_trim_pending = 0;
static gboolean trim_idle_cb(gpointer data) {
    (void)data;
    g_trim_pending = 0;
    malloc_trim(0);
    return G_SOURCE_REMOVE;
}
/* malloc_trim fora do caminho de load/fechamento, prioridade baixa:
 * não atrasa input/render da UI. */
static void schedule_malloc_trim(void) {
    if (g_trim_pending) return;
    g_trim_pending = 1;
    g_idle_add_full(G_PRIORITY_LOW, trim_idle_cb, NULL, NULL);
}

static int find_tab_by_view(WebKitWebView *view) {
    for (int i = 0; i < n_tabs; i++) {
        if (tabs[i].view == view) return i;
    }
    return -1;
}

/* Chamado pelo coletor de diagnóstico (src/diag.c) quando FLAME_STATS=1.
 * Conta abas, WebViews vivas, abas ocultas e abas descartadas/suspensas. */
void flame_diag_tab_snapshot(int *ntabs, int *live_views, int *hidden, int *suspended) {
    int nt = n_tabs, lv = 0, hd = 0, sp = 0;
    for (int i = 0; i < n_tabs; i++) {
        if (tabs[i].view) lv++;
        if (i != active_tab && tabs[i].hidden_since_us > 0) hd++;
        if (tabs[i].suspended) sp++;   /* suspensa via JS, view ainda viva */
    }
    if (ntabs) *ntabs = nt;
    if (live_views) *live_views = lv;
    if (hidden) *hidden = hd;
    if (suspended) *suspended = sp;
}

static void focus_webview(void) {
    if (n_tabs <= 0 || active_tab < 0 || active_tab >= n_tabs) return;
    if (tabs[active_tab].view) gtk_widget_grab_focus(GTK_WIDGET(tabs[active_tab].view));
    else if (tabs[active_tab].ntp) gtk_widget_grab_focus(tabs[active_tab].ntp);
}

static void sync_active_state(void) {
    if (n_tabs <= 0 || active_tab < 0 || active_tab >= n_tabs || !tabs[active_tab].view) {
        loading = can_back = can_forward = 0;
        return;
    }
    loading = tabs[active_tab].loading;
    can_back = webkit_web_view_can_go_back(tabs[active_tab].view);
    can_forward = webkit_web_view_can_go_forward(tabs[active_tab].view);
}

static GtkWidget *tab_widget(const Tab *t) {
    if (t->view) return GTK_WIDGET(t->view);
    return t->ntp;
}

static void update_tab_from_view(int idx) {
    if (idx < 0 || idx >= n_tabs || !tabs[idx].view) return;
    Tab *t = &tabs[idx];
    const char *uri = webkit_web_view_get_uri(t->view);
    int ntp = 0;
    if (uri && *uri) {
        snprintf(t->url, sizeof(t->url), "%s", uri);
        ntp = is_ntp_uri(uri);
        t->page = ntp ? PAGE_NEWTAB : -1;
        t->fav = pick_fav(uri);
    }
    const char *title = webkit_web_view_get_title(t->view);
    if (ntp) {
        snprintf(t->title, sizeof(t->title), "Nova aba");
    } else if (title && *title) {
        snprintf(t->title, sizeof(t->title), "%s", title);
    } else if (uri && *uri) {
        const char *p = strstr(uri, "://");
        p = p ? p + 3 : uri;
        snprintf(t->title, sizeof(t->title), "%.*s", (int)sizeof(t->title) - 1, p);
    }
}

/* ---- forward declarations ---- */
static void resume_watch_arm(void);
static void new_tab_with_uri(const char *uri, int switch_to);
static void activate_tab(int idx);
static void close_tab(int idx);
static void focus_omnibox(void);
static void commit_omnibox(void);
static int resolve_input(const char *in, char *out, size_t n);
static void reload_active(void);
static void navigate_active(const char *uri);
static void ensure_webview_for_tab(int idx, const char *uri);
static GtkWidget *create_ntp_widget(void);
static gboolean on_window_key(GtkWidget *w, GdkEventKey *ev, gpointer data);
static void idle_guard_set(gboolean on);
static void engine_pause(void);
static void engine_resume(void);
static gboolean handle_shortcut_key(GdkEventKey *ev);

/* Política por site: o player do YouTube usa MSE/DASH e o pipeline DASH do
 * WebKitGTK 2.54.5 aborta o WebProcess (bug de re-registro do webkitwebsrc,
 * WebKit 329816@main). Servindo o player móvel (UA de iPad) sem MediaSource,
 * o YouTube entrega MP4 progressivo, que decodifica e toca estável aqui.
 * Só youtube.com/youtu.be recebe isso; outros sites mantêm MSE. */
#define FLAME_UA_IPAD \
    "Mozilla/5.0 (iPad; CPU OS 15_6 like Mac OS X) AppleWebKit/605.1.15 " \
    "(KHTML, like Gecko) Version/15.6 Mobile/15E148 Safari/604.1"

static gboolean uri_is_youtube(const char *uri) {
    if (!uri) return FALSE;
    return strstr(uri, "://youtube.com/") || strstr(uri, "://www.youtube.com/") ||
           strstr(uri, "://m.youtube.com/") || strstr(uri, "://youtu.be/") ||
           strstr(uri, "://www.youtube-nocookie.com/");
}

static void apply_site_media_policy(WebKitWebView *view, const char *uri) {
    WebKitSettings *st = webkit_web_view_get_settings(view);
    if (!st) return;
    /* FLAME_NO_SITE_UA=1 desliga a troca automática (diagnóstico). */
    const char *off = getenv("FLAME_NO_SITE_UA");
    gboolean yt = uri_is_youtube(uri) && !(off && strcmp(off, "1") == 0);
    if (yt) {
        webkit_settings_set_user_agent(st, FLAME_UA_IPAD);
        webkit_settings_set_enable_mediasource(st, FALSE);
    } else {
        webkit_settings_set_user_agent(st, NULL);
        webkit_settings_set_enable_mediasource(
            st, !(getenv("FLAME_NO_MSE") && strcmp(getenv("FLAME_NO_MSE"), "1") == 0));
    }
}

static void on_load_changed(WebKitWebView *view, WebKitLoadEvent ev, gpointer data) {
    (void)data;
    int idx = find_tab_by_view(view);
    if (idx < 0) return;
    if (getenv("FLAME_DEBUG")) {
        fprintf(stderr, "[load %.3f] idx=%d ev=%d uri=%s\n", mono_ms() / 1000.0, idx, (int)ev,
                webkit_web_view_get_uri(view) ? webkit_web_view_get_uri(view) : "(null)");
        fflush(stderr);
    }
    if (ev == WEBKIT_LOAD_STARTED) { tabs[idx].loading = 1; tabs[idx].discarded = 0; }
    else if (ev == WEBKIT_LOAD_COMMITTED || ev == WEBKIT_LOAD_FINISHED) {
        if (ev == WEBKIT_LOAD_FINISHED) {
            tabs[idx].loading = 0;
            schedule_malloc_trim();
        }
        update_tab_from_view(idx);
    }
    if (idx == active_tab) sync_active_state();
    sync_chrome();
}

static void on_title_changed(GObject *obj, GParamSpec *pspec, gpointer data) {
    (void)pspec; (void)data;
    int idx = find_tab_by_view(WEBKIT_WEB_VIEW(obj));
    if (idx < 0) return;
    update_tab_from_view(idx);
    sync_chrome();
}

static void on_uri_changed(GObject *obj, GParamSpec *pspec, gpointer data) {
    (void)pspec; (void)data;
    int idx = find_tab_by_view(WEBKIT_WEB_VIEW(obj));
    if (idx < 0) return;
    update_tab_from_view(idx);
    if (idx == active_tab) sync_active_state();
    sync_chrome();
}

static WebKitWebView *on_create(WebKitWebView *view, WebKitNavigationAction *action, gpointer data) {
    (void)view; (void)data;
    WebKitURIRequest *req = webkit_navigation_action_get_request(action);
    const char *uri = req ? webkit_uri_request_get_uri(req) : NULL;
    if (uri && *uri) {
        char copy[1024];
        snprintf(copy, sizeof(copy), "%s", uri);
        new_tab_with_uri(copy, 1);
        focus_webview();
        sync_chrome();
    }
    return NULL;
}

static WebKitWebView *first_live_view(void) {
    for (int i = 0; i < n_tabs; i++) {
        if (tabs[i].view) return tabs[i].view;
    }
    return NULL;
}

static void stack_add_widget(GtkWidget *w) {
    char stack_name[32];
    snprintf(stack_name, sizeof(stack_name), "w%p", (void *)w);
    gtk_stack_add_named(GTK_STACK(web_stack), w, stack_name);
}

static void mute_inactive_tabs(void) {
    for (int i = 0; i < n_tabs; i++) {
        if (tabs[i].view) webkit_web_view_set_is_muted(tabs[i].view, i != active_tab);
    }
}

/* ---------- suspensão de render em aba oculta ----------
 * Aba oculta continua viva (timers, WebSocket, áudio intactos), mas passa a
 * relatar-se como "hidden" e o requestAnimationFrame é reduzido a ~1 Hz.
 * Sites que respeitam Page Visibility (YouTube sem vídeo, Discord, GitHub)
 * param de repintar; ao voltar, o estado é restaurado sem recarregar nada.
 * Desligar: FLAME_NO_TAB_SUSPEND=1. Carência: FLAME_SUSPEND_SECS (default 15). */

static const char SUSPEND_JS[] =
    "(function(){"
    " if(!window.__flame){"
    "  window.__flame={raf:window.requestAnimationFrame.bind(window),"
    "   caf:window.cancelAnimationFrame.bind(window),active:0};"
    " }"
    " var f=window.__flame; if(f.active) return; f.active=1;"
    " window.requestAnimationFrame=function(cb){"
    "  return setTimeout(function(){f.raf(cb);},1000);"
    " };"
    " window.cancelAnimationFrame=function(id){clearTimeout(id);};"
    " try{"
    "  Object.defineProperty(document,'hidden',{configurable:true,get:function(){return true;}});"
    "  Object.defineProperty(document,'visibilityState',{configurable:true,get:function(){return 'hidden';}});"
    " }catch(e){}"
    " document.dispatchEvent(new Event('visibilitychange'));"
    "})();";

static const char RESUME_JS[] =
    "(function(){"
    " var f=window.__flame; if(!f||!f.active) return; f.active=0;"
    " window.requestAnimationFrame=f.raf;"
    " window.cancelAnimationFrame=f.caf;"
    " try{delete document.hidden;delete document.visibilityState;}catch(e){}"
    " document.dispatchEvent(new Event('visibilitychange'));"
    "})();";

static void tab_suspend_js(WebKitWebView *view, const char *script) {
    if (!view) return;
    webkit_web_view_evaluate_javascript(view, script, -1, NULL, NULL, NULL, NULL, NULL);
}

static void set_tab_suspended(int idx, int on) {
    if (idx < 0 || idx >= n_tabs) return;
    Tab *t = &tabs[idx];
    if (!t->view || t->suspended == on) return;
    t->suspended = on;
    tab_suspend_js(t->view, on ? SUSPEND_JS : RESUME_JS);
    if (getenv("FLAME_DEBUG")) {
        fprintf(stderr, "[suspend] idx=%d %s\n", idx, on ? "on" : "off");
        fflush(stderr);
    }
}

static void resume_active_tab(void) { set_tab_suspended(active_tab, 0); }

static gboolean suspend_timer_cb(gpointer data) {
    (void)data;
    if (getenv("FLAME_NO_TAB_SUSPEND")) return G_SOURCE_CONTINUE;
    const char *env = getenv("FLAME_SUSPEND_SECS");
    int secs = (env && *env) ? atoi(env) : 15;
    if (secs <= 0) return G_SOURCE_CONTINUE;
    gint64 now = g_get_monotonic_time();
    for (int i = 0; i < n_tabs; i++) {
        if (i == active_tab || !tabs[i].view || tabs[i].suspended) continue;
        if (tabs[i].hidden_since_us <= 0) continue;
        if (now - tabs[i].hidden_since_us < (gint64)secs * 1000000LL) continue;
        /* áudio/vídeo tocando: não mexe */
        if (webkit_web_view_is_playing_audio(tabs[i].view)) continue;
        set_tab_suspended(i, 1);
    }
    return G_SOURCE_CONTINUE;
}

static void ensure_webview_for_tab(int idx, const char *uri) {
    if (idx < 0 || idx >= n_tabs) return;
    Tab *t = &tabs[idx];
    if (t->view) {
        if (uri && *uri) {
            apply_site_media_policy(t->view, uri);
            webkit_web_view_load_uri(t->view, uri);
        }
        return;
    }
    /* related-view reutiliza o contexto de navegação/NetworkSession da
     * primeira aba viva. O WebKit ainda pode separar WebProcesses por site. */
    WebKitWebView *related = first_live_view();
    GtkWidget *wv;
    if (related) wv = webkit_web_view_new_with_related_view(related);
    else if (web_ctx) wv = webkit_web_view_new_with_context(web_ctx);
    else wv = webkit_web_view_new();
    t->view = WEBKIT_WEB_VIEW(wv);
    configure_web_view(t->view);
    install_motion_tune(t->view);
    g_signal_connect(t->view, "load-changed", G_CALLBACK(on_load_changed), NULL);
    g_signal_connect(t->view, "notify::title", G_CALLBACK(on_title_changed), NULL);
    g_signal_connect(t->view, "notify::uri", G_CALLBACK(on_uri_changed), NULL);
    g_signal_connect(t->view, "create", G_CALLBACK(on_create), NULL);
    g_signal_connect(t->view, "key-press-event", G_CALLBACK(on_window_key), NULL);
    gtk_widget_show(wv);
    stack_add_widget(wv);
    if (t->ntp) {
        GtkWidget *n = t->ntp;
        t->ntp = NULL;
        gtk_widget_destroy(n);
    }
    t->discarded = 0;
    const char *target = (uri && *uri) ? uri : (t->url[0] ? t->url : NULL);
    if (idx == active_tab) gtk_stack_set_visible_child(GTK_STACK(web_stack), wv);
    if (target && *target) {
        apply_site_media_policy(t->view, target);
        webkit_web_view_load_uri(t->view, target);
    }
    mute_inactive_tabs();
    sync_chrome();
}

static void new_tab_with_uri(const char *uri, int switch_to) {
    if (!web_stack || n_tabs >= MAX_TABS) return;
    if (n_tabs > 0 && active_tab >= 0 && active_tab < n_tabs && tabs[active_tab].hidden_since_us == 0)
        tabs[active_tab].hidden_since_us = g_get_monotonic_time();
    if (!uri || !*uri) uri = ntp_uri;
    Tab *t = &tabs[n_tabs];
    memset(t, 0, sizeof(*t));
    t->fav = FAV_FLAME;
    t->page = PAGE_NEWTAB;
    t->loading = 0;
    snprintf(t->title, sizeof(t->title), "Nova aba");

    if (is_ntp_uri(uri)) {
        /* Nova aba nativa: nenhum WebKitWebView/WebProcess é criado até
         * navegar para um site real. */
        snprintf(t->url, sizeof(t->url), "%s", uri ? uri : ntp_uri);
        t->ntp = create_ntp_widget();
        stack_add_widget(t->ntp);
        n_tabs++;
        if (switch_to) {
            active_tab = n_tabs - 1;
            editing = 0; edit_buf[0] = 0; page_scroll = 0;
            t->hidden_since_us = 0;
            gtk_stack_set_visible_child(GTK_STACK(web_stack), t->ntp);
        }
    } else {
        t->page = -1;
        snprintf(t->url, sizeof(t->url), "%s", uri);
        t->fav = pick_fav(uri);
        const char *p = strstr(uri, "://");
        p = p ? p + 3 : uri;
        snprintf(t->title, sizeof(t->title), "%.*s", (int)sizeof(t->title) - 1, p);
        n_tabs++;
        if (switch_to) {
            active_tab = n_tabs - 1;
            editing = 0; edit_buf[0] = 0; page_scroll = 0;
            t->hidden_since_us = 0;
        }
        ensure_webview_for_tab(n_tabs - 1, uri);
    }
    mute_inactive_tabs();
    sync_active_state();
    sync_chrome();
}

static void activate_tab(int idx) {
    if (idx < 0 || idx >= n_tabs) return;
    if (idx == active_tab) {
        focus_webview();
        return;
    }
    if (active_tab >= 0 && active_tab < n_tabs && tabs[active_tab].hidden_since_us == 0)
        tabs[active_tab].hidden_since_us = g_get_monotonic_time();
    active_tab = idx;
    tabs[idx].hidden_since_us = 0;
    resume_active_tab();
    editing = 0;
    edit_buf[0] = 0;
    menu_open = 0;
    page_scroll = 0;
    Tab *t = &tabs[idx];
    if (!t->view && (t->discarded || (t->ntp == NULL && t->page != PAGE_NEWTAB)))
        ensure_webview_for_tab(idx, t->url);
    GtkWidget *tw = tab_widget(t);
    if (tw) {
        gtk_stack_set_visible_child(GTK_STACK(web_stack), tw);
        focus_webview();
    }
    mute_inactive_tabs();
    sync_active_state();
    sync_chrome();
}

static void close_tab(int idx) {
    if (idx < 0 || idx >= n_tabs) return;
    flame_diag_mark("fechou-aba");
    Tab *old = &tabs[idx];
    if (old->view) {
        WebKitWebView *v = old->view;
        old->view = NULL;
        gtk_widget_destroy(GTK_WIDGET(v));
        schedule_malloc_trim();
    }
    if (old->ntp) {
        GtkWidget *n = old->ntp;
        old->ntp = NULL;
        gtk_widget_destroy(n);
    }
    if (n_tabs == 1) {
        n_tabs = 0;
        active_tab = 0;
        new_tab_with_uri(NULL, 1);
        focus_webview();
        return;
    }
    for (int i = idx; i < n_tabs - 1; i++) tabs[i] = tabs[i + 1];
    n_tabs--;
    memset(&tabs[n_tabs], 0, sizeof(Tab));
    if (active_tab >= n_tabs) active_tab = n_tabs - 1;
    else if (active_tab > idx) active_tab--;
    tabs[active_tab].hidden_since_us = 0;
    resume_active_tab();
    GtkWidget *tw = tab_widget(&tabs[active_tab]);
    if (tw) {
        gtk_stack_set_visible_child(GTK_STACK(web_stack), tw);
        focus_webview();
    }
    editing = 0;
    edit_buf[0] = 0;
    page_scroll = 0;
    mute_inactive_tabs();
    sync_active_state();
    sync_chrome();
}

/* Descarta webviews de abas ocultas há muito tempo (default 120 s; 0 desliga).
 * A aba volta a carregar da URL salva ao ser ativada. */
static gboolean discard_timer_cb(gpointer data) {
    (void)data;
    const char *env = getenv("FLAME_DISCARD_SECS");
    int secs = (env && *env) ? atoi(env) : 120;
    if (secs <= 0) return G_SOURCE_CONTINUE;
    gint64 now = g_get_monotonic_time();
    int any = 0;
    for (int i = 0; i < n_tabs; i++) {
        if (i == active_tab || !tabs[i].view || tabs[i].hidden_since_us <= 0) continue;
        if (now - tabs[i].hidden_since_us < (gint64)secs * 1000000LL) continue;
        if (webkit_web_view_is_playing_audio(tabs[i].view)) continue;
        WebKitWebView *v = tabs[i].view;
        if (getenv("FLAME_DEBUG")) {
            fprintf(stderr, "[discard] idx=%d url=%s\n", i, tabs[i].url);
            fflush(stderr);
        }
        flame_diag_mark("descartou-aba");
        tabs[i].view = NULL;
        tabs[i].discarded = 1;
        tabs[i].loading = 0;
        gtk_widget_destroy(GTK_WIDGET(v));
        any = 1;
    }
    if (any) schedule_malloc_trim();
    return G_SOURCE_CONTINUE;
}

static int resolve_input(const char *in, char *out, size_t n) {
    while (*in == ' ' || *in == '\t') in++;
    char tmp[512];
    snprintf(tmp, sizeof(tmp), "%s", in);
    char *e = tmp + strlen(tmp);
    while (e > tmp && (e[-1] == ' ' || e[-1] == '\t')) *--e = 0;
    if (!*tmp) return 0;

    if (strstr(tmp, "://") || strncmp(tmp, "about:", 6) == 0 || strncmp(tmp, "file:", 5) == 0) {
        snprintf(out, n, "%s", tmp);
        return 1;
    }
    int has_space = 0;
    for (char *p = tmp; *p; p++) if (*p == ' ') has_space = 1;
    if (!has_space && (strchr(tmp, '.') || strncmp(tmp, "localhost", 9) == 0)) {
        snprintf(out, n, "%s%s", strncmp(tmp, "localhost", 9) == 0 ? "http://" : "https://", tmp);
        return 1;
    }
    /* busca no DuckDuckGo com URL-encoding */
    char q[512];
    size_t qi = 0;
    for (unsigned char *p = (unsigned char *)tmp; *p && qi < sizeof(q) - 4; p++) {
        if (isalnum(*p) || *p == '-' || *p == '_' || *p == '.' || *p == '~') q[qi++] = (char)*p;
        else if (*p == ' ') q[qi++] = '+';
        else {
            static const char hex[] = "0123456789ABCDEF";
            q[qi++] = '%'; q[qi++] = hex[*p >> 4]; q[qi++] = hex[*p & 15];
        }
    }
    q[qi] = 0;
    snprintf(out, n, "https://duckduckgo.com/?q=%s", q);
    return 1;
}

static void navigate_active(const char *uri) {
    if (n_tabs <= 0 || !uri || !*uri) return;
    Tab *t = &tabs[active_tab];
    t->page = -1;
    if (!t->view) {
        ensure_webview_for_tab(active_tab, uri);
    } else {
        apply_site_media_policy(t->view, uri);
        webkit_web_view_load_uri(t->view, uri);
    }
    focus_webview();
}

static void reload_active(void) {
    if (n_tabs <= 0) return;
    Tab *t = &tabs[active_tab];
    if (!t->view && (t->discarded || (t->ntp == NULL && t->page != PAGE_NEWTAB))) {
        ensure_webview_for_tab(active_tab, t->url);
    } else if (t->view) {
        if (t->loading) webkit_web_view_stop_loading(t->view);
        else webkit_web_view_reload(t->view);
    }
    focus_webview();
    sync_active_state();
    sync_chrome();
}

static void focus_omnibox(void) {
    editing = 1;
    edit_fresh = 1;
    menu_open = 0;
    if (n_tabs > 0 && tabs[active_tab].page != PAGE_NEWTAB) {
        snprintf(edit_buf, sizeof(edit_buf), "%s", tabs[active_tab].url);
    } else {
        edit_buf[0] = 0;
    }
    if (chrome_area) gtk_widget_grab_focus(chrome_area);
    sync_chrome();
}

static void commit_omnibox(void) {
    editing = 0;
    if (edit_buf[0] && n_tabs > 0) {
        char resolved[1024];
        if (resolve_input(edit_buf, resolved, sizeof(resolved))) {
            Tab *t = &tabs[active_tab];
            t->page = -1;
            ensure_webview_for_tab(active_tab, resolved);
        }
    }
    edit_buf[0] = 0;
    focus_webview();
    sync_chrome();
}

/* ---------- menu popup nativo ---------- */
static void on_menu_deactivate(GtkMenuShell *shell, gpointer data) {
    (void)shell; (void)data;
    menu_popup = NULL;
}

static void on_menu_item(GtkMenuItem *item, gpointer data) {
    (void)item;
    int id = GPOINTER_TO_INT(data);
    switch (id) {
        case 0: new_tab_with_uri(NULL, 1); focus_webview(); break;
        case 1: reload_active(); break;
        case 2:
            if (n_tabs > 0 && tabs[active_tab].view && webkit_web_view_can_go_back(tabs[active_tab].view)) {
                webkit_web_view_go_back(tabs[active_tab].view);
                focus_webview();
            }
            break;
        case 3:
            if (n_tabs > 0 && tabs[active_tab].view && webkit_web_view_can_go_forward(tabs[active_tab].view)) {
                webkit_web_view_go_forward(tabs[active_tab].view);
                focus_webview();
            }
            break;
        case 4: set_toast("FlameBrowser · shell WebKitGTK leve (C + Cairo + GTK)"); break;
        case 5: if (main_window) gtk_widget_destroy(main_window); break;
        default: break;
    }
    sync_chrome();
}

static void show_popup_menu(void) {
    if (menu_popup) { gtk_widget_destroy(menu_popup); menu_popup = NULL; }
    if (!main_window || !chrome_area) return;
    GtkWidget *menu = gtk_menu_new();
    struct { const char *label; int id; int sens; } items[] = {
        {"Nova aba", 0, 1},
        {"Recarregar", 1, 1},
        {"Voltar", 2, can_back},
        {"Avançar", 3, can_forward},
        {NULL, -1, 1},
        {"Sobre o FlameBrowser", 4, 1},
        {"Sair", 5, 1}
    };
    for (int i = 0; i < (int)(sizeof(items) / sizeof(items[0])); i++) {
        if (!items[i].label) {
            gtk_menu_shell_append(GTK_MENU_SHELL(menu), gtk_separator_menu_item_new());
            continue;
        }
        GtkWidget *mi = gtk_menu_item_new_with_label(items[i].label);
        gtk_widget_set_sensitive(mi, items[i].sens);
        g_signal_connect(mi, "activate", G_CALLBACK(on_menu_item), GINT_TO_POINTER(items[i].id));
        gtk_menu_shell_append(GTK_MENU_SHELL(menu), mi);
    }
    gtk_widget_show_all(menu);
    menu_popup = menu;
    g_signal_connect(menu, "deactivate", G_CALLBACK(on_menu_deactivate), NULL);
    GdkWindow *gw = gtk_widget_get_window(chrome_area);
    if (gw) {
        int ox = 0, oy = 0;
        gdk_window_get_origin(gw, &ox, &oy);
        GdkRectangle rect = { ox + (win_w > 240 ? win_w - 238 : 0), oy + 84, 1, 1 };
        gtk_menu_popup_at_rect(GTK_MENU(menu), gw, &rect, GDK_GRAVITY_NORTH_WEST, GDK_GRAVITY_NORTH_WEST, NULL);
    }
}

/* ---------- clique na chrome ---------- */
static void handle_click_gtk(int btn_idx) {
    if (btn_idx < 0) {
        if (editing) {
            editing = 0;
            edit_buf[0] = 0;
            focus_webview();
            sync_chrome();
        }
        return;
    }
    Hit h = hits[btn_idx];
    switch (h.type) {
        case HIT_TAB: activate_tab(h.arg); return;
        case HIT_TAB_CLOSE: close_tab(h.arg); return;
        case HIT_NEWTAB: new_tab_with_uri(NULL, 1); focus_webview(); return;
        case HIT_MIN: gtk_window_iconify(GTK_WINDOW(main_window)); return;
        case HIT_MAX:
            if (gtk_window_is_maximized(GTK_WINDOW(main_window))) gtk_window_unmaximize(GTK_WINDOW(main_window));
            else gtk_window_maximize(GTK_WINDOW(main_window));
            return;
        case HIT_CLOSE: gtk_widget_destroy(main_window); return;
        case HIT_BACK:
            if (n_tabs > 0 && tabs[active_tab].view && webkit_web_view_can_go_back(tabs[active_tab].view)) {
                webkit_web_view_go_back(tabs[active_tab].view);
                focus_webview();
            }
            sync_chrome();
            return;
        case HIT_FWD:
            if (n_tabs > 0 && tabs[active_tab].view && webkit_web_view_can_go_forward(tabs[active_tab].view)) {
                webkit_web_view_go_forward(tabs[active_tab].view);
                focus_webview();
            }
            sync_chrome();
            return;
        case HIT_RELOAD: reload_active(); return;
        case HIT_OMNIBOX: focus_omnibox(); return;
        case HIT_STAR:
            star_on = !star_on;
            set_toast(star_on ? "Adicionado aos favoritos (visual)." : "Removido dos favoritos (visual).");
            sync_chrome();
            return;
        case HIT_DOWNLOAD: set_toast("Downloads: use Ctrl+J na integração futura."); return;
        case HIT_EXT: set_toast("Extensões: painel chega na integração."); return;
        case HIT_PROFILE: set_toast("Perfil local · FlameBrowser"); return;
        case HIT_MENU: show_popup_menu(); return;
        case HIT_BOOKMARK:
            if (h.arg >= 0 && h.arg < 6) {
                navigate_active(BOOKMARK_URLS[h.arg]);
                sync_chrome();
            }
            return;
        case HIT_ALLBOOK: set_toast("Todos os favoritos: em breve."); return;
        default: return;
    }
}

/* ---------- teclado ---------- */
static gboolean handle_shortcut_key(GdkEventKey *ev) {
    guint key = ev->keyval;
    gboolean ctrl = (ev->state & GDK_CONTROL_MASK) != 0;
    gboolean shift = (ev->state & GDK_SHIFT_MASK) != 0;
    if (ctrl) {
        if (key == GDK_KEY_t || key == GDK_KEY_T) { new_tab_with_uri(NULL, 1); focus_webview(); return TRUE; }
        if (key == GDK_KEY_w || key == GDK_KEY_W) { close_tab(active_tab); return TRUE; }
        if (key == GDK_KEY_l || key == GDK_KEY_L) { focus_omnibox(); return TRUE; }
        if (key == GDK_KEY_k || key == GDK_KEY_K) { focus_omnibox(); return TRUE; }
        if (key == GDK_KEY_r || key == GDK_KEY_R) { reload_active(); return TRUE; }
        if (key == GDK_KEY_Tab) {
            if (n_tabs > 0) activate_tab((active_tab + (shift ? -1 : 1) + n_tabs) % n_tabs);
            return TRUE;
        }
        if (key == GDK_KEY_ISO_Left_Tab) {
            if (n_tabs > 0) activate_tab((active_tab - 1 + n_tabs) % n_tabs);
            return TRUE;
        }
    }
    if (key == GDK_KEY_F5) { reload_active(); return TRUE; }
    return FALSE;
}

static gboolean on_chrome_key(GtkWidget *w, GdkEventKey *ev, gpointer data) {
    (void)w; (void)data;
    if (handle_shortcut_key(ev)) { sync_chrome(); return TRUE; }
    if (!editing) return FALSE;
    guint key = ev->keyval;
    if (key == GDK_KEY_Escape) {
        editing = 0;
        edit_buf[0] = 0;
        focus_webview();
        sync_chrome();
        return TRUE;
    }
    if (key == GDK_KEY_Return || key == GDK_KEY_KP_Enter) {
        commit_omnibox();
        return TRUE;
    }
    if (key == GDK_KEY_BackSpace) {
        if (edit_fresh) { edit_buf[0] = 0; edit_fresh = 0; }
        else {
            size_t l = strlen(edit_buf);
            if (l > 0) {
                l--;
                while (l > 0 && ((unsigned char)edit_buf[l] & 0xC0) == 0x80) l--;
                edit_buf[l] = 0;
            }
        }
        sync_chrome();
        return TRUE;
    }
    if ((ev->state & (GDK_CONTROL_MASK | GDK_MOD1_MASK)) == 0) {
        gunichar uc = gdk_keyval_to_unicode(key);
        if (uc >= 0x20 && uc != 0x7f) {
            char buf[8];
            int len = g_unichar_to_utf8(uc, buf);
            if (edit_fresh) { edit_buf[0] = 0; edit_fresh = 0; }
            size_t l = strlen(edit_buf);
            if (l + (size_t)len < sizeof(edit_buf) - 1) {
                memcpy(edit_buf + l, buf, (size_t)len);
                edit_buf[l + len] = 0;
            }
            sync_chrome();
            return TRUE;
        }
    }
    return TRUE;
}

static void omnibox_begin_with_unicode(gunichar uc) {
    editing = 1;
    edit_fresh = 0;
    menu_open = 0;
    char buf[8];
    int len = g_unichar_to_utf8(uc, buf);
    if (len > 0) {
        buf[len] = 0;
        snprintf(edit_buf, sizeof(edit_buf), "%s", buf);
    }
    if (chrome_area) gtk_widget_grab_focus(chrome_area);
    sync_chrome();
}

static gboolean on_window_key(GtkWidget *w, GdkEventKey *ev, gpointer data) {
    (void)w; (void)data;
    if (handle_shortcut_key(ev)) { sync_chrome(); return TRUE; }
    /* Digitou na nova aba nativa (sem webview focada): manda para a omnibox. */
    if (n_tabs > 0 && tabs[active_tab].ntp && !editing &&
        (ev->state & (GDK_CONTROL_MASK | GDK_MOD1_MASK)) == 0) {
        gunichar uc = gdk_keyval_to_unicode(ev->keyval);
        if (uc >= 0x20 && uc != 0x7f) {
            if (uc == '/') focus_omnibox();
            else omnibox_begin_with_unicode(uc);
            return TRUE;
        }
    }
    return FALSE;
}

/* ---------- guarda contra tela preta por idle ----------
 * O X libera screen saver/DPMS em 600 s e, com render em software, a janela
 * volta preta porque o back buffer do GTK/WebKit não é repintado ao
 * desblankar. Duas ações:
 *  1) suspende screen saver/DPMS enquanto a janela está ativa (foco) e
 *     devolve o controle ao sistema quando perde foco;
 *  2) em focus-in, força repaint completo (chrome + aba visível), que é o
 *     que corrige a janela preta quando o monitor volta.
 * XScreenSaver/DPMS são resolvidos por dlopen: sem Xss no sistema o browser
 * continua funcionando, apenas sem a suspensão. */
static void *g_xss_lib = NULL, *g_dpms_lib = NULL;
static int (*g_xss_suspend)(Display *, BOOL) = NULL;
static Status (*g_dpms_disable)(Display *) = NULL;
static Status (*g_dpms_enable)(Display *) = NULL;
static Display *g_xdisplay = NULL;
static int g_idle_guarded = 0;

static void idle_guard_init(void) {
    if (g_xdisplay) return;
    g_xdisplay = GDK_DISPLAY_XDISPLAY(gdk_display_get_default());
    g_xss_lib = dlopen("libXss.so.1", RTLD_LAZY | RTLD_LOCAL);
    if (g_xss_lib) g_xss_suspend = (int (*)(Display *, BOOL))dlsym(g_xss_lib, "XScreenSaverSuspend");
    g_dpms_lib = dlopen("libX11.so.6", RTLD_LAZY | RTLD_LOCAL);
    if (g_dpms_lib) {
        g_dpms_disable = (Status (*)(Display *))dlsym(g_dpms_lib, "DPMSDisable");
        g_dpms_enable = (Status (*)(Display *))dlsym(g_dpms_lib, "DPMSEnable");
    }
}

static void idle_guard_set(gboolean on) {
    if (on == g_idle_guarded) return;
    idle_guard_init();
    if (!g_xdisplay) return;
    if (on) {
        if (g_xss_suspend) g_xss_suspend(g_xdisplay, True);
        if (g_dpms_disable) g_dpms_disable(g_xdisplay);
        g_idle_guarded = 1;
    } else {
        if (g_xss_suspend) g_xss_suspend(g_xdisplay, False);
        if (g_dpms_enable) g_dpms_enable(g_xdisplay);
        g_idle_guarded = 0;
    }
}

static gboolean deferred_repaint_cb(gpointer data) {
    (void)data;
    if (!chrome_area) return G_SOURCE_REMOVE;
    gtk_widget_queue_draw(chrome_area);
    if (web_stack) gtk_widget_queue_draw(web_stack);
    if (overlay_widget) gtk_widget_queue_draw(overlay_widget);
    return G_SOURCE_REMOVE;
}

/* Repaint total: chrome, aba ativa (WebKit ou NTP) e overlay.
 * O cache Cairo da chrome é descartado: depois de unmap/remap (minimizar,
 * voltar do idle) o GTK pode reexibir o backing store antigo e a faixa da
 * chrome volta preta. Um segundo passe adiado cobre o primeiro draw que
 * chega antes da janela estar realmente mapeada. */
static void force_full_repaint(void) {
    if (g_chrome_cache) {
        cairo_surface_destroy(g_chrome_cache);
        g_chrome_cache = NULL;
        g_chrome_cache_w = 0;
        g_chrome_cache_h = 0;
    }
    g_chrome_full_dirty = 1;
    g_chrome_dirty_set = 0;
    if (chrome_area) {
        GtkAllocation a;
        gtk_widget_get_allocation(chrome_area, &a);
        gtk_widget_queue_draw_area(chrome_area, 0, 0,
                                   a.width > 0 ? a.width : 1,
                                   a.height > 0 ? a.height : 1);
    }
    g_timeout_add(80, deferred_repaint_cb, NULL);
    if (web_stack) gtk_widget_queue_draw(web_stack);
    if (n_tabs > 0 && active_tab >= 0 && active_tab < n_tabs) {
        Tab *t = &tabs[active_tab];
        if (t->ntp) gtk_widget_queue_draw(t->ntp);
        if (t->view) {
            GtkWidget *wv = GTK_WIDGET(t->view);
            gtk_widget_queue_draw(wv);
            /* reenvia o tamanho atual: obriga o WebProcess a repintar a
             * textura inteira quando o compositor perdeu o conteúdo. */
            int w = gtk_widget_get_allocated_width(wv);
            int h = gtk_widget_get_allocated_height(wv);
            if (w > 0 && h > 0) gtk_widget_queue_resize(wv);
        }
    }
    if (overlay_widget) gtk_widget_queue_draw(overlay_widget);
}

/* ---------- congelamento do motor com a janela minimizada ----------
 * Minimizado por 15 s, o browser vira uma tela preta e o motor WebKit
 * (WebKitWebProcess/NetworkProcess/GPU/sandbox) é congelado com SIGSTOP:
 * 0% de CPU enquanto minimizado. Ao voltar, SIGCONT + repaint completo,
 * então a página continua exatamente de onde parou (sem recarregar).
 *
 * Os processos do motor são identificados por uma marca de ambiente
 * herdada (FLAME_INSTANCE=<pid do UI>), o que cobre processos
 * reparentados/sandbox e evita acertar instância de outro browser. */

static pid_t g_frozen[64];
static int g_frozen_n = 0;
static int g_frozen_on = 0;
static guint g_freeze_timer = 0;
static GtkWidget *g_scrim = NULL;

static int env_has_instance(const char *path, const char *token, int token_len) {
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return 0;
    static char buf[8192];
    ssize_t n = read(fd, buf, sizeof(buf) - 1);
    close(fd);
    if (n <= 0) return 0;
    buf[n] = 0;
    for (ssize_t i = 0; i + token_len <= n; i++) {
        if (buf[i] != token[0]) continue;
        if (memcmp(buf + i, token, token_len) == 0) return 1;
    }
    return 0;
}

static int collect_engine(pid_t *out, int max) {
    char token[64];
    int token_len = snprintf(token, sizeof(token), "FLAME_INSTANCE=%d", (int)getpid());
    int n = 0;
    DIR *d = opendir("/proc");
    if (!d) return 0;
    struct dirent *e;
    char path[64];
    while ((e = readdir(d)) != NULL && n < max) {
        if (e->d_name[0] < '0' || e->d_name[0] > '9') continue;
        pid_t pid = (pid_t)atoi(e->d_name);
        if (pid <= 1 || pid == getpid()) continue;
        snprintf(path, sizeof(path), "/proc/%d/environ", (int)pid);
        if (env_has_instance(path, token, token_len)) out[n++] = pid;
    }
    closedir(d);
    return n;
}

static gboolean on_scrim_draw(GtkWidget *w, cairo_t *cr, gpointer data) {
    (void)w; (void)data;
    cairo_set_source_rgb(cr, 0, 0, 0);
    cairo_paint(cr);
    return TRUE;
}

static void scrim_show(gboolean on) {
    if (!g_scrim) return;
    if (on) gtk_widget_show(g_scrim);
    else gtk_widget_hide(g_scrim);
}

static void engine_pause(void) {
    if (g_frozen_on) return;
    g_frozen_n = collect_engine(g_frozen, 64);
    for (int i = 0; i < g_frozen_n; i++) kill(g_frozen[i], SIGSTOP);
    g_frozen_on = 1;
    scrim_show(TRUE);
    idle_guard_set(FALSE);
    resume_watch_arm();
}

static gboolean post_resume_poll_cb(gpointer data) {
    int *ticks = (int *)data;
    if (chrome_area) {
        g_chrome_full_dirty = 1;
        g_chrome_dirty_set = 0;
        gtk_widget_queue_draw(chrome_area);
    }
    if (web_stack) gtk_widget_queue_draw(web_stack);
    if (--(*ticks) <= 0) { free(ticks); return G_SOURCE_REMOVE; }
    return G_SOURCE_CONTINUE;
}

static void post_resume_poll(void) {
    int *ticks = malloc(sizeof(int));
    if (!ticks) return;
    *ticks = 12; /* 12 x 100 ms = ~1,2 s */
    g_timeout_add(100, post_resume_poll_cb, ticks);
}

static void engine_resume(void) {
    if (!g_frozen_on) return;
    for (int i = 0; i < g_frozen_n; i++) kill(g_frozen[i], SIGCONT);
    g_frozen_n = 0;
    g_frozen_on = 0;
    scrim_show(FALSE);
    idle_guard_set(TRUE);
    force_full_repaint();
    post_resume_poll();
}

static gboolean freeze_timer_cb(gpointer data) {
    (void)data;
    g_freeze_timer = 0;
    engine_pause();
    return G_SOURCE_REMOVE;
}

static void freeze_schedule(void) {
    if (g_freeze_timer || g_frozen_on) return;
    g_freeze_timer = g_timeout_add_seconds(15, freeze_timer_cb, NULL);
}

static void freeze_cancel(void) {
    if (g_freeze_timer) { g_source_remove(g_freeze_timer); g_freeze_timer = 0; }
    engine_resume();
}

static gboolean window_is_away(GtkWidget *w) {
    GdkWindow *gw = gtk_widget_get_window(w);
    if (!gw) return TRUE;
    GdkWindowState st = gdk_window_get_state(gw);
    if (st & (GDK_WINDOW_STATE_ICONIFIED | GDK_WINDOW_STATE_WITHDRAWN)) return TRUE;
    if (!gtk_widget_get_mapped(w)) return TRUE;
    return FALSE;
}

/* Watchdog de retomada: o WM daqui não entrega map/focus de forma confiável
 * ao desminimizar, então enquanto o motor estiver congelado verificamos a
 * cada 250 ms se a janela voltou a ser visível e, nesse caso, retomamos.
 * Sem isso o engine pode ficar em SIGSTOP indefinidamente. */
static guint g_resume_watch = 0;

static gboolean resume_watch_cb(gpointer data) {
    (void)data;
    if (!g_frozen_on) { g_resume_watch = 0; return G_SOURCE_REMOVE; }
    if (!main_window) { g_resume_watch = 0; return G_SOURCE_REMOVE; }
    GdkWindow *gw = gtk_widget_get_window(main_window);
    int visible = gw && gtk_widget_get_mapped(main_window);
    if (gw) {
        GdkWindowState st = gdk_window_get_state(gw);
        if (st & (GDK_WINDOW_STATE_ICONIFIED | GDK_WINDOW_STATE_WITHDRAWN)) visible = 0;
    } else {
        visible = 0;
    }
    if (visible) {
        g_resume_watch = 0;
        engine_resume();
        return G_SOURCE_REMOVE;
    }
    return G_SOURCE_CONTINUE;
}

static void resume_watch_arm(void) {
    if (g_resume_watch) return;
    g_resume_watch = g_timeout_add(250, resume_watch_cb, NULL);
}

static gboolean on_window_focus_in(GtkWidget *w, GdkEventFocus *ev, gpointer data) {
    (void)ev; (void)data;
    freeze_cancel();
    if (!window_is_away(w)) idle_guard_set(TRUE);
    force_full_repaint();
    return FALSE;
}

static gboolean on_window_focus_out(GtkWidget *w, GdkEventFocus *ev, gpointer data) {
    (void)ev; (void)data;
    idle_guard_set(FALSE);
    if (window_is_away(w)) freeze_schedule();
    return FALSE;
}

static gboolean on_window_state(GtkWidget *w, GdkEventWindowState *ev, gpointer data) {
    (void)data;
    if (ev->changed_mask & (GDK_WINDOW_STATE_ICONIFIED | GDK_WINDOW_STATE_WITHDRAWN)) {
        if (ev->new_window_state & (GDK_WINDOW_STATE_ICONIFIED | GDK_WINDOW_STATE_WITHDRAWN)) {
            idle_guard_set(FALSE);
            freeze_schedule();
        } else {
            freeze_cancel();
        }
    }
    (void)w;
    return FALSE;
}

static gboolean on_window_map(GtkWidget *w, GdkEvent *ev, gpointer data) {
    (void)w; (void)ev; (void)data;
    freeze_cancel();
    force_full_repaint();
    return FALSE;
}

static gboolean on_window_unmap(GtkWidget *w, GdkEvent *ev, gpointer data) {
    (void)w; (void)ev; (void)data;
    idle_guard_set(FALSE);
    freeze_schedule();
    return FALSE;
}

/* ---------- nova aba nativa (Cairo/Pango, sem WebKit) ---------- */
static const struct { const char *label, *url; int fav; } ntp_shortcuts[] = {
    {"FlameBrowser", "https://github.com/cookiepy0/flamebrowser", FAV_FLAME},
    {"GitHub", "https://github.com/", FAV_GITHUB},
    {"FlameWM", "https://github.com/cookiepy0", FAV_FWM},
    {"Documentação", "https://github.com/cookiepy0/flamebrowser/tree/main/docs", FAV_DOC},
    {"YouTube", "https://www.youtube.com/", FAV_YT},
    {"E-mail", "https://mail.google.com/", FAV_MAIL},
};
static const struct { const char *title, *sub, *url; int fav; } ntp_cards[] = {
    {"FlameBrowser · GitHub", "github.com/cookiepy0/flamebrowser", "https://github.com/cookiepy0/flamebrowser", FAV_GITHUB},
    {"FlameWM — Documentação", "github.com/cookiepy0/flamebrowser/docs", "https://github.com/cookiepy0/flamebrowser/tree/main/docs", FAV_DOC},
    {"YouTube — Início", "youtube.com", "https://www.youtube.com/", FAV_YT},
};

enum { NTP_HIT_NONE = 0, NTP_HIT_SEARCH, NTP_HIT_SHORTCUT, NTP_HIT_CARD };
typedef struct { int type, arg, x, y, w, h; } NtpHit;
static NtpHit g_ntp_hits[32];
static int g_ntp_nhits = 0;
static guint g_ntp_timer = 0;
static int g_ntp_hover_type = 0, g_ntp_hover_arg = -1;
static int g_ntp_cursor_mode = -1;

static void ntp_add_hit(int type, int arg, int x, int y, int w, int h) {
    if (g_ntp_nhits < (int)(sizeof(g_ntp_hits) / sizeof(g_ntp_hits[0])))
        g_ntp_hits[g_ntp_nhits++] = (NtpHit){type, arg, x, y, w, h};
}

static const NtpHit *ntp_hit_at(int mx, int my) {
    for (int i = g_ntp_nhits - 1; i >= 0; i--) {
        const NtpHit *h = &g_ntp_hits[i];
        if (mx >= h->x && mx < h->x + h->w && my >= h->y && my < h->y + h->h) return h;
    }
    return NULL;
}

static int ntp_is_hover(int type, int arg) {
    return g_ntp_hover_type == type && g_ntp_hover_arg == arg;
}

static gboolean ntp_minute_cb(gpointer data);

static void ntp_schedule_next(void) {
    if (g_ntp_timer) return;
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    struct tm tm;
    localtime_r(&ts.tv_sec, &tm);
    int ms = 60000 - (tm.tm_sec * 1000 + (int)(ts.tv_nsec / 1000000)) + 25;
    if (ms < 50) ms = 50;
    g_ntp_timer = g_timeout_add((guint)ms, ntp_minute_cb, NULL);
}

static gboolean ntp_minute_cb(gpointer data) {
    (void)data;
    g_ntp_timer = 0;
    for (int i = 0; i < n_tabs; i++) {
        if (tabs[i].ntp) gtk_widget_queue_draw(tabs[i].ntp);
    }
    ntp_schedule_next();
    return G_SOURCE_REMOVE;
}

static void ntp_show_clock(cairo_t *cr, double cx, double *yp) {
    struct timespec ts;
    clock_gettime(CLOCK_REALTIME, &ts);
    struct tm tm;
    localtime_r(&ts.tv_sec, &tm);
    static const char *dias[] = {"DOMINGO", "SEGUNDA-FEIRA", "TERÇA-FEIRA", "QUARTA-FEIRA",
                                 "QUINTA-FEIRA", "SEXTA-FEIRA", "SÁBADO"};
    static const char *meses[] = {"JANEIRO", "FEVEREIRO", "MARÇO", "ABRIL", "MAIO", "JUNHO",
                                  "JULHO", "AGOSTO", "SETEMBRO", "OUTUBRO", "NOVEMBRO", "DEZEMBRO"};
    char clock_s[8];
    snprintf(clock_s, sizeof(clock_s), "%02d:%02d", tm.tm_hour, tm.tm_min);
    char date_s[128];
    snprintf(date_s, sizeof(date_s), "%s · %d DE %s", dias[tm.tm_wday], tm.tm_mday, meses[tm.tm_mon]);
    draw_text_shadow_c(cr, clock_s, 62, 300, rgba(0.97, 0.975, 0.985, 0.97), cx, *yp, 0.5);
    *yp += 80;
    draw_text_center_cy(cr, date_s, 10.5, 500, rgba(0.62, 0.67, 0.74, 0.92), cx, *yp + 4, 1.6);
    *yp += 16;
}

static gboolean on_ntp_draw(GtkWidget *w, cairo_t *cr, gpointer data) {
    (void)data;
    int W = gtk_widget_get_allocated_width(w);
    int H = gtk_widget_get_allocated_height(w);
    g_ntp_nhits = 0;

    cairo_pattern_t *bg = cairo_pattern_create_linear(0, 0, 0, H);
    cairo_pattern_add_color_stop_rgba(bg, 0, 0x0b / 255.0, 0x0e / 255.0, 0x12 / 255.0, 1);
    cairo_pattern_add_color_stop_rgba(bg, 1, 0x12 / 255.0, 0x15 / 255.0, 0x1b / 255.0, 1);
    cairo_rectangle(cr, 0, 0, W, H);
    cairo_set_source(cr, bg);
    cairo_fill(cr);
    cairo_pattern_destroy(bg);

    double gr = W * 0.42;
    cairo_pattern_t *glow = cairo_pattern_create_radial(W / 2.0, H * 0.30, 0, W / 2.0, H * 0.30, gr);
    cairo_pattern_add_color_stop_rgba(glow, 0, 0xd4 / 255.0, 0x2e / 255.0, 0x2e / 255.0, 0.16);
    cairo_pattern_add_color_stop_rgba(glow, 1, 0xd4 / 255.0, 0x2e / 255.0, 0x2e / 255.0, 0.0);
    cairo_rectangle(cr, 0, 0, W, H);
    cairo_set_source(cr, glow);
    cairo_fill(cr);
    cairo_pattern_destroy(glow);

    double cx = W / 2.0;
    double total_h = 396;
    double y = (H > total_h + 16) ? (H - total_h) / 2.0 : 8;

    ntp_show_clock(cr, cx, &y);
    y += 30;

    int wrap = (int)(W * 0.92);
    if (wrap > 1000) wrap = 1000;
    int sw = wrap < 580 ? wrap : 580;
    int sx = (W - sw) / 2, sy = (int)y, sh = 48;
    double sr = sh / 2.0;
    int search_hover = ntp_is_hover(NTP_HIT_SEARCH, 0);
    if (search_hover) {
        panel(cr, sx, sy, sw, sh, sr, rgba(1, 1, 1, 0.085), rgba(1, 1, 1, 0.16));
    } else {
        panel(cr, sx, sy, sw, sh, sr, rgba(1, 1, 1, 0.055), rgba(1, 1, 1, 0.10));
    }
    stroke_setup(cr, rgba(0.76, 0.80, 0.86, search_hover ? 1.0 : 0.85), search_hover ? 1.9 : 1.65);
    ic_search(cr, sx + 25 + 9, sy + sh / 2.0, 19);
    draw_text_left_cy(cr, "Pesquise ou digite um endereço", 13, 400,
                      rgba(0.68, 0.72, 0.78, search_hover ? 0.98 : 0.85), sx + 56, sy + sh / 2.0, sw - 120, 0);
    int hw = 46, hh = 24;
    int hx = sx + sw - 13 - hw, hy = sy + (sh - hh) / 2;
    fill_rrect(cr, hx, hy, hw, hh, 7, rgba(1, 1, 1, 0.055));
    stroke_rrect(cr, hx + 0.5, hy + 0.5, hw - 1, hh - 1, 6.5, rgba(1, 1, 1, 0.075), 1);
    draw_text_center_cy(cr, "Ctrl K", 9.5, 500, rgba(0.60, 0.65, 0.72, 0.9), hx + hw / 2.0, sy + sh / 2.0, 0);
    ntp_add_hit(NTP_HIT_SEARCH, 0, sx, sy, sw, sh);
    y += sh + 38;

    int nshort = (int)(sizeof(ntp_shortcuts) / sizeof(ntp_shortcuts[0]));
    int gap = 22;
    int total_w = nshort * 64 + (nshort - 1) * gap;
    double x = cx - total_w / 2.0;
    for (int i = 0; i < nshort; i++) {
        double tx = x + i * (64 + gap);
        double ty = y;
        int hov = ntp_is_hover(NTP_HIT_SHORTCUT, i);
        fill_rrect(cr, tx, ty, 64, 64, 18, rgba(1, 1, 1, hov ? 0.10 : 0.055));
        stroke_rrect(cr, tx + 0.5, ty + 0.5, 63, 63, 17.5, rgba(1, 1, 1, hov ? 0.20 : 0.085), 1);
        draw_shortcut_icon(cr, ntp_shortcuts[i].fav, tx + 32, ty + 32, 28);
        draw_text_center_cy(cr, ntp_shortcuts[i].label, 11, 500,
                            rgba(0.76, 0.80, 0.86, hov ? 1.0 : 0.92),
                            tx + 32, ty + 64 + 8 + 7, 0);
        ntp_add_hit(NTP_HIT_SHORTCUT, i, (int)tx - 4, (int)ty - 4, 72, 86);
    }
    y += 64 + 8 + 14 + 32;

    int rw = wrap < 778 ? wrap : 778;
    int rx = (W - rw) / 2;
    draw_text_left_cy(cr, "CONTINUAR NAVEGANDO", 9.5, 500, rgba(0.55, 0.60, 0.67, 0.9),
                      rx + 4, y + 6, 0, 1.4);
    y += 22;
    int ncards = (int)(sizeof(ntp_cards) / sizeof(ntp_cards[0]));
    int cgap = 14;
    int cw = (rw - (ncards - 1) * cgap) / ncards;
    int ch = 62;
    for (int i = 0; i < ncards; i++) {
        int cxp = rx + i * (cw + cgap);
        int cyp = (int)y;
        int hov = ntp_is_hover(NTP_HIT_CARD, i);
        fill_rrect(cr, cxp, cyp, cw, ch, 14, rgba(1, 1, 1, hov ? 0.085 : 0.038));
        stroke_rrect(cr, cxp + 0.5, cyp + 0.5, cw - 1, ch - 1, 13.5,
                     rgba(1, 1, 1, hov ? 0.17 : 0.075), 1);
        draw_favicon(cr, ntp_cards[i].fav, cxp + 14 + 14, cyp + ch / 2.0, 28);
        int tx = cxp + 14 + 28 + 10;
        draw_text_left_cy(cr, ntp_cards[i].title, 12.5, 500, rgba(0.94, 0.95, 0.97, 0.96),
                          tx, cyp + ch / 2.0 - 9, cw - (tx - cxp) - 24, 0);
        draw_text_left_cy(cr, ntp_cards[i].sub, 10.5, 400,
                          rgba(0.58, 0.63, 0.70, hov ? 1.0 : 0.92),
                          tx, cyp + ch / 2.0 + 9, cw - (tx - cxp) - 24, 0);
        stroke_setup(cr, rgba(0.62, 0.67, 0.74, hov ? 0.95 : 0.65), 1.5);
        ic_chevron(cr, cxp + cw - 16 + (hov ? 2 : 0), cyp + ch / 2.0, 13, 1);
        ntp_add_hit(NTP_HIT_CARD, i, cxp, cyp, cw, ch);
    }
    return TRUE;
}

static gboolean on_ntp_press(GtkWidget *w, GdkEventButton *ev, gpointer data) {
    (void)w; (void)data;
    if (ev->button != 1) return TRUE;
    int mx = (int)ev->x, my = (int)ev->y;
    for (int i = g_ntp_nhits - 1; i >= 0; i--) {
        NtpHit *h = &g_ntp_hits[i];
        if (mx < h->x || mx >= h->x + h->w || my < h->y || my >= h->y + h->h) continue;
        if (h->type == NTP_HIT_SEARCH) {
            focus_omnibox();
        } else if (h->type == NTP_HIT_SHORTCUT &&
                   h->arg >= 0 && h->arg < (int)(sizeof(ntp_shortcuts) / sizeof(ntp_shortcuts[0]))) {
            navigate_active(ntp_shortcuts[h->arg].url);
        } else if (h->type == NTP_HIT_CARD &&
                   h->arg >= 0 && h->arg < (int)(sizeof(ntp_cards) / sizeof(ntp_cards[0]))) {
            navigate_active(ntp_cards[h->arg].url);
        }
        return TRUE;
    }
    return TRUE;
}

static void ntp_update_hover(GtkWidget *w, int mx, int my) {
    const NtpHit *h = ntp_hit_at(mx, my);
    int nt = h ? h->type : NTP_HIT_NONE;
    int na = h ? h->arg : -1;
    if (nt == g_ntp_hover_type && na == g_ntp_hover_arg) return;
    g_ntp_hover_type = nt;
    g_ntp_hover_arg = na;
    int mode = (nt == NTP_HIT_NONE) ? 0 : (nt == NTP_HIT_SEARCH ? 2 : 1);
    if (mode != g_ntp_cursor_mode) {
        g_ntp_cursor_mode = mode;
        GdkWindow *gw = gtk_widget_get_window(w);
        if (gw) {
            GdkCursor *cur = mode == 2 ? cur_text : (mode == 1 ? cur_hand : cur_default);
            if (cur) gdk_window_set_cursor(gw, cur);
        }
    }
    gtk_widget_queue_draw(w);
}

static gboolean on_ntp_motion(GtkWidget *w, GdkEventMotion *ev, gpointer data) {
    (void)data;
    ntp_update_hover(w, (int)ev->x, (int)ev->y);
    return FALSE;
}

static gboolean on_ntp_leave(GtkWidget *w, GdkEventCrossing *ev, gpointer data) {
    (void)ev; (void)data;
    ntp_update_hover(w, -1, -1);
    return FALSE;
}

static gboolean on_ntp_key(GtkWidget *w, GdkEventKey *ev, gpointer data) {
    (void)w; (void)data;
    if (handle_shortcut_key(ev)) { sync_chrome(); return TRUE; }
    if ((ev->state & (GDK_CONTROL_MASK | GDK_MOD1_MASK)) == 0) {
        gunichar uc = gdk_keyval_to_unicode(ev->keyval);
        if (uc >= 0x20 && uc != 0x7f) {
            if (uc == '/') focus_omnibox();
            else omnibox_begin_with_unicode(uc);
            return TRUE;
        }
    }
    return FALSE;
}

static GtkWidget *create_ntp_widget(void) {
    GtkWidget *da = gtk_drawing_area_new();
    gtk_widget_set_hexpand(da, TRUE);
    gtk_widget_set_vexpand(da, TRUE);
    gtk_widget_set_can_focus(da, TRUE);
    gtk_widget_add_events(da, GDK_BUTTON_PRESS_MASK | GDK_KEY_PRESS_MASK |
                              GDK_POINTER_MOTION_MASK | GDK_ENTER_NOTIFY_MASK |
                              GDK_LEAVE_NOTIFY_MASK);
    g_signal_connect(da, "draw", G_CALLBACK(on_ntp_draw), NULL);
    g_signal_connect(da, "button-press-event", G_CALLBACK(on_ntp_press), NULL);
    g_signal_connect(da, "key-press-event", G_CALLBACK(on_ntp_key), NULL);
    g_signal_connect(da, "motion-notify-event", G_CALLBACK(on_ntp_motion), NULL);
    g_signal_connect(da, "leave-notify-event", G_CALLBACK(on_ntp_leave), NULL);
    gtk_widget_show(da);
    ntp_schedule_next();
    return da;
}

/* ---------- desenho da chrome GTK ---------- */
static void render_chrome(cairo_t *cr, int W, int H) {
    ensure_chrome_patterns(H);
    cairo_rectangle(cr, 0, 0, W, H);
    cairo_set_source(cr, g_pat_base);
    cairo_fill(cr);

    cairo_rectangle(cr, 0, 0, W, H);
    cairo_set_source(cr, g_pat_glass);
    cairo_fill(cr);

    draw_tabs(cr);
    draw_toolbar(cr);
    draw_bookmarks(cr);

    cairo_set_source_rgba(cr, 1, 1, 1, 0.075);
    cairo_set_line_width(cr, 1);
    cairo_move_to(cr, 0, H - 0.5);
    cairo_line_to(cr, W, H - 0.5);
    cairo_stroke(cr);
}

static gboolean on_chrome_draw(GtkWidget *w, cairo_t *cr, gpointer data) {
    (void)data;
    int W = gtk_widget_get_allocated_width(w);
    int H = gtk_widget_get_allocated_height(w);
    win_w = W;
    win_h = H;
    n_hits = 0;

    if (!g_chrome_cache || g_chrome_cache_w != W || g_chrome_cache_h != H) {
        if (g_chrome_cache) cairo_surface_destroy(g_chrome_cache);
        g_chrome_cache = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, W, H);
        g_chrome_cache_w = W;
        g_chrome_cache_h = H;
        g_chrome_full_dirty = 1;
        g_chrome_dirty_set = 0;
    }

    int rx = 0, ry = 0, rw = W, rh = H;
    if (!g_chrome_full_dirty) {
        if (!g_chrome_dirty_set || g_chrome_dw <= 0 || g_chrome_dh <= 0) {
            /* Expose do GTK (restaurar, tela cheia, desminimizar) sem dano
             * conhecido: o cache pode estar velho ou o back buffer zerado.
             * Repintar tudo em vez de sair sem desenhar — sair aqui deixava
             * a faixa da chrome preta. */
            g_chrome_full_dirty = 1;
            rx = 0; ry = 0; rw = W; rh = H;
        } else {
            rx = g_chrome_dx; ry = g_chrome_dy; rw = g_chrome_dw; rh = g_chrome_dh;
        }
    }

    cairo_t *cc = cairo_create(g_chrome_cache);
    if (g_chrome_full_dirty) {
        cairo_set_operator(cc, CAIRO_OPERATOR_SOURCE);
        cairo_set_source_rgba(cc, 0, 0, 0, 0);
        cairo_paint(cc);
        cairo_set_operator(cc, CAIRO_OPERATOR_OVER);
    } else {
        cairo_rectangle(cc, rx, ry, rw, rh);
        cairo_clip(cc);
    }
    render_chrome(cc, W, H);
    cairo_destroy(cc);

    cairo_save(cr);
    cairo_rectangle(cr, rx, ry, rw, rh);
    cairo_clip(cr);
    cairo_set_source_surface(cr, g_chrome_cache, 0, 0);
    cairo_paint(cr);
    cairo_restore(cr);

    g_chrome_full_dirty = 0;
    g_chrome_dirty_set = 0;
    return TRUE;
}

static int find_hit_rect(int type, int arg, int *x, int *y, int *w, int *h) {
    for (int i = n_hits - 1; i >= 0; i--) {
        if (hits[i].type == type && (arg < 0 || hits[i].arg == arg)) {
            *x = hits[i].x; *y = hits[i].y; *w = hits[i].w; *h = hits[i].h;
            return 1;
        }
    }
    return 0;
}

static void update_hover_gtk(void) {
    int idx = hit_at(mouse_x, mouse_y);
    int nt = HIT_NONE, na = -1;
    if (idx >= 0) { nt = hits[idx].type; na = hits[idx].arg; }
    if (nt != hover_type || na != hover_arg) {
        int ox, oy, ow, oh, nx, ny, nw, nh;
        int have_old = hover_type != HIT_NONE && find_hit_rect(hover_type, hover_arg, &ox, &oy, &ow, &oh);
        int have_new = nt != HIT_NONE && find_hit_rect(nt, na, &nx, &ny, &nw, &nh);
        int x0 = 1 << 30, y0 = 1 << 30, x1 = -1, y1 = -1;
        if (have_old) {
            if (ox < x0) x0 = ox;
            if (oy < y0) y0 = oy;
            if (ox + ow > x1) x1 = ox + ow;
            if (oy + oh > y1) y1 = oy + oh;
        }
        if (have_new) {
            if (nx < x0) x0 = nx;
            if (ny < y0) y0 = ny;
            if (nx + nw > x1) x1 = nx + nw;
            if (ny + nh > y1) y1 = ny + nh;
        }
        hover_type = nt;
        hover_arg = na;
        int mode = (nt == HIT_NONE) ? 0 : ((nt == HIT_OMNIBOX) ? 2 : 1);
        if (mode != cursor_mode) {
            cursor_mode = mode;
            GdkWindow *gw = gtk_widget_get_window(chrome_area);
            if (gw) {
                GdkCursor *cur = mode == 2 ? cur_text : (mode == 1 ? cur_hand : cur_default);
                if (cur) gdk_window_set_cursor(gw, cur);
            }
        }
        if (x1 > x0 && y1 > y0) sync_chrome_rect(x0 - 10, y0 - 10, (x1 - x0) + 20, (y1 - y0) + 20);
        else sync_chrome();
    }
}

static gboolean on_chrome_motion(GtkWidget *w, GdkEventMotion *ev, gpointer data) {
    (void)w; (void)data;
    mouse_x = (int)ev->x;
    mouse_y = (int)ev->y;
    update_hover_gtk();
    return FALSE;
}

static gboolean on_chrome_leave(GtkWidget *w, GdkEventCrossing *ev, gpointer data) {
    (void)w; (void)ev; (void)data;
    mouse_x = mouse_y = -1;
    update_hover_gtk();
    return FALSE;
}

static gboolean on_chrome_press(GtkWidget *w, GdkEventButton *ev, gpointer data) {
    (void)w; (void)data;
    if (ev->button == 1) {
        mouse_x = (int)ev->x;
        mouse_y = (int)ev->y;
        handle_click_gtk(hit_at(mouse_x, mouse_y));
    }
    return TRUE;
}

/* ---------- CSS ---------- */
static const char *APP_CSS =
    "window { background-color: #0b0d11; }\n"
    "#toast { background-color: rgba(19, 22, 28, 0.97); color: #eef1f5; border: 1px solid rgba(255,255,255,0.14); border-radius: 16px; padding: 8px 18px; font-family: 'Noto Sans'; font-size: 11.5px; font-weight: 500; }\n"
    "menu { background-color: #15191f; border: 1px solid rgba(255,255,255,0.12); border-radius: 10px; padding: 6px; }\n"
    "menu menuitem { padding: 7px 16px; color: #dfe4eb; font-family: 'Noto Sans'; font-size: 12px; border-radius: 6px; }\n"
    "menu menuitem:hover { background-color: rgba(255,255,255,0.13); color: #ffffff; }\n"
    "menu menuitem:disabled { color: #6b7480; }\n"
    "menu separator { margin: 5px 8px; min-height: 1px; background-color: rgba(255,255,255,0.08); }\n";

/* Core dump de WebProcess é 70-90 MB. Num disco lento, dois crashes seguidos
 * enchem a fila de I/O e travam a UI (estado D em blk_mq_get_tag). Zerar
 * RLIMIT_CORE aqui vale para todos os filhos do WebKit, que herdam o limite. */
static void disable_core_dumps(void) {
    const char *off = getenv("FLAME_NO_COREDUMP");
    if (off && strcmp(off, "0") == 0) return;
    struct rlimit rl = { 0, 0 };
    setrlimit(RLIMIT_CORE, &rl);
}

/* WebProcess morreu (crash/limite de memória): sem handler a aba fica em
 * branco e o usuário acha que o site quebrou. Recarrega a URI atual, mas no
 * máximo 3 vezes em 60 s para não virar loop de reload. */
static void on_web_process_terminated(WebKitWebView *view,
                                      WebKitWebProcessTerminationReason reason,
                                      gpointer data) {
    (void)data;
    static gint64 last_reset = 0;
    static int reloads = 0;
    gint64 now = g_get_monotonic_time();

    if (now - last_reset > 60 * G_USEC_PER_SEC) { last_reset = now; reloads = 0; }
    reloads++;

    const char *why = reason == WEBKIT_WEB_PROCESS_EXCEEDED_MEMORY_LIMIT
                          ? "limite de memoria"
                          : (reason == WEBKIT_WEB_PROCESS_TERMINATED_BY_API ? "api" : "crash");
    fprintf(stderr, "FlameBrowser: WebProcess terminou (%s), recarga %d/3\n", why, reloads);

    if (reloads <= 3) {
        webkit_web_view_reload(view);
    } else {
        gchar *msg = g_strdup_printf(
            "<html><body style='background:#0b0d11;color:#dfe4eb;font-family:Noto Sans;"
            "padding:40px'><h2>O motor da pagina caiu (%s)</h2>"
            "<p>Recarregue com Ctrl+R. Se repetir, a pagina consome mais memoria "
            "do que os 2 GB desta maquina aguentam.</p></body></html>", why);
        webkit_web_view_load_html(view, msg, NULL);
        g_free(msg);
    }
}

static gboolean quit_signal_cb(gpointer data) {
    (void)data;
    gtk_main_quit();
    return G_SOURCE_REMOVE;
}

/* ---------- sonda de benchmark (FLAME_PROBE=1) ----------
 * Lê, sem alterar, o DOM do JetStream 3 na aba ativa e imprime uma linha por
 * subteste concluído. Necessário porque o JetStream só escreve score/tempo no
 * DOM (`results-cell-<teste>-<metrica>` e `#result-summary`), nunca no console.
 * Desligado por padrão: custo zero quando FLAME_PROBE não está no ambiente. */
static const char PROBE_JS[] =
    "(function(){"
    " if(!window.__fp){window.__fp={seen:{}};}"
    " var out=[];"
    " document.querySelectorAll('div.benchmark').forEach(function(el){"
    "  var name=el.id.replace('benchmark-','');"
    "  if(!el.classList.contains('benchmark-done')) return;"
    "  if(window.__fp.seen[name]) return;"
    "  window.__fp.seen[name]=1;"
    "  var parts=[];"
    "  el.querySelectorAll('span[id],h4[id]').forEach(function(s){"
    "   var t=s.textContent.replace(/\\s+/g,' ').trim();"
    "   if(!t||t==='...') return;"
    "   parts.push(s.id.replace('results-cell-'+name+'-','')+'='+t);"
    "  });"
    "  out.push('TESTE '+name+' :: '+parts.join('  '));"
    " });"
    " var sum=document.getElementById('result-summary');"
    " if(sum&&sum.classList.contains('done')&&!window.__fp.seen['__total']){"
    "  window.__fp.seen['__total']=1;"
    "  out.push('TOTAL '+sum.textContent.replace(/\\s+/g,' ').trim());"
    " }"
    " return out.join('\\n');"
    "})()";

static void probe_cb(GObject *obj, GAsyncResult *res, gpointer data) {
    (void)data;
    GError *err = NULL;
    JSCValue *v = webkit_web_view_evaluate_javascript_finish(WEBKIT_WEB_VIEW(obj), res, &err);
    if (!v) { if (err) g_error_free(err); return; }
    char *txt = jsc_value_to_string(v);
    if (txt && *txt) { fprintf(stderr, "%s\n", txt); fflush(stderr); }
    g_free(txt);
    g_object_unref(v);
}

static gboolean probe_timer_cb(gpointer data) {
    (void)data;
    if (active_tab < 0 || active_tab >= n_tabs) return G_SOURCE_CONTINUE;
    WebKitWebView *v = tabs[active_tab].view;
    if (!v) return G_SOURCE_CONTINUE;
    webkit_web_view_evaluate_javascript(v, PROBE_JS, -1, NULL, NULL, NULL, probe_cb, NULL);
    return G_SOURCE_CONTINUE;
}

int main(int argc, char **argv) {
    tune_runtime_early();
    disable_core_dumps();
    /* Marca de instância herdada pelo motor WebKit (WebProcess/Network/GPU):
     * o congelamento por SIGSTOP acha os processos pelo environ em /proc. */
    {
        char mark[64];
        snprintf(mark, sizeof(mark), "%d", (int)getpid());
        setenv("FLAME_INSTANCE", mark, 1);
    }
    g_set_prgname("flamebrowser");
    gdk_set_program_class("FlameBrowser");
    gtk_init(&argc, &argv);
    g_unix_signal_add(SIGTERM, quit_signal_cb, NULL);
    g_unix_signal_add(SIGINT, quit_signal_cb, NULL);
    setlocale(LC_ALL, "");
    setup_display_throttle();

    const char *env_ntp = getenv("FLAME_NTP_URI");
    if (env_ntp && *env_ntp) ntp_uri = env_ntp;
    setup_web_context();
    flame_diag_start();
    if (getenv("FLAME_PROBE"))
        g_timeout_add_seconds(3, probe_timer_cb, NULL);
    {
        const char *ds = getenv("FLAME_DISCARD_SECS");
        int dsecs = (ds && *ds) ? atoi(ds) : 120;
        if (dsecs > 0) g_timeout_add_seconds(5, discard_timer_cb, NULL);
    }
    if (!getenv("FLAME_NO_TAB_SUSPEND"))
        g_timeout_add_seconds(5, suspend_timer_cb, NULL);

    GtkCssProvider *css = gtk_css_provider_new();
    gtk_css_provider_load_from_data(css, APP_CSS, -1, NULL);
    gtk_style_context_add_provider_for_screen(gdk_screen_get_default(), GTK_STYLE_PROVIDER(css), GTK_STYLE_PROVIDER_PRIORITY_APPLICATION);
    g_object_unref(css);

    main_window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(main_window), "FlameBrowser");
    gtk_window_set_default_size(GTK_WINDOW(main_window), 1000, 690);
    gtk_window_set_decorated(GTK_WINDOW(main_window), FALSE);
    gtk_widget_set_size_request(main_window, 760, 520);
    g_signal_connect(main_window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    g_signal_connect(main_window, "key-press-event", G_CALLBACK(on_window_key), NULL);
    gtk_widget_add_events(main_window, GDK_FOCUS_CHANGE_MASK | GDK_STRUCTURE_MASK);
    g_signal_connect(main_window, "focus-in-event", G_CALLBACK(on_window_focus_in), NULL);
    g_signal_connect(main_window, "focus-out-event", G_CALLBACK(on_window_focus_out), NULL);
    g_signal_connect(main_window, "window-state-event", G_CALLBACK(on_window_state), NULL);

    overlay_widget = gtk_overlay_new();
    GtkWidget *vbox = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);

    chrome_area = gtk_drawing_area_new();
    gtk_widget_set_size_request(chrome_area, -1, CONTENT_Y);
    gtk_widget_set_hexpand(chrome_area, TRUE);
    gtk_widget_set_can_focus(chrome_area, TRUE);
    gtk_widget_add_events(chrome_area,
                          GDK_POINTER_MOTION_MASK | GDK_BUTTON_PRESS_MASK |
                          GDK_LEAVE_NOTIFY_MASK | GDK_ENTER_NOTIFY_MASK | GDK_KEY_PRESS_MASK);
    g_signal_connect(chrome_area, "draw", G_CALLBACK(on_chrome_draw), NULL);
    g_signal_connect(chrome_area, "motion-notify-event", G_CALLBACK(on_chrome_motion), NULL);
    g_signal_connect(chrome_area, "leave-notify-event", G_CALLBACK(on_chrome_leave), NULL);
    g_signal_connect(chrome_area, "button-press-event", G_CALLBACK(on_chrome_press), NULL);
    g_signal_connect(chrome_area, "key-press-event", G_CALLBACK(on_chrome_key), NULL);

    web_stack = gtk_stack_new();
    gtk_stack_set_transition_type(GTK_STACK(web_stack), GTK_STACK_TRANSITION_TYPE_NONE);
    gtk_widget_set_hexpand(web_stack, TRUE);
    gtk_widget_set_vexpand(web_stack, TRUE);

    gtk_box_pack_start(GTK_BOX(vbox), chrome_area, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(vbox), web_stack, TRUE, TRUE, 0);
    gtk_container_add(GTK_CONTAINER(overlay_widget), vbox);

    toast_label = gtk_label_new("");
    gtk_widget_set_name(toast_label, "toast");
    gtk_widget_set_halign(toast_label, GTK_ALIGN_CENTER);
    gtk_widget_set_valign(toast_label, GTK_ALIGN_END);
    gtk_widget_set_margin_bottom(toast_label, 34);
    gtk_widget_set_no_show_all(toast_label, TRUE);
    gtk_overlay_add_overlay(GTK_OVERLAY(overlay_widget), toast_label);

    gtk_container_add(GTK_CONTAINER(main_window), overlay_widget);

    /* Scrim preto do congelamento: cobre a janela inteira quando o motor
     * está parado, para não mostrar conteúdo velho/meio pintado. */
    g_scrim = gtk_drawing_area_new();
    gtk_widget_set_no_show_all(g_scrim, TRUE);
    gtk_widget_set_hexpand(g_scrim, TRUE);
    gtk_widget_set_vexpand(g_scrim, TRUE);
    g_signal_connect(g_scrim, "draw", G_CALLBACK(on_scrim_draw), NULL);
    gtk_overlay_add_overlay(GTK_OVERLAY(overlay_widget), g_scrim);

    cur_default = gdk_cursor_new_from_name(gdk_display_get_default(), "default");
    cur_hand = gdk_cursor_new_from_name(gdk_display_get_default(), "pointer");
    cur_text = gdk_cursor_new_from_name(gdk_display_get_default(), "text");

    /* abre as URLs passadas na linha de comando; sem argumentos, abre a nova aba */
    if (argc <= 1) {
        new_tab_with_uri(NULL, 1);
    } else {
        for (int i = 1; i < argc; i++) {
            char resolved[1024];
            if (resolve_input(argv[i], resolved, sizeof(resolved))) {
                new_tab_with_uri(resolved, 1);
            }
        }
        if (n_tabs == 0) new_tab_with_uri(NULL, 1);
    }

    gtk_widget_show_all(main_window);
    if (n_tabs > 0) {
        GtkWidget *tw = tab_widget(&tabs[active_tab]);
        if (tw) gtk_stack_set_visible_child(GTK_STACK(web_stack), tw);
    }
    focus_webview();
    sync_chrome();

    if (getenv("FLAME_DEBUG")) {
        fprintf(stderr, "FlameBrowser browser: %d aba(s), NTP=%s, PID=%d\n", n_tabs, ntp_uri, (int)getpid());
        fflush(stderr);
    }

    gtk_main();

    if (toast_timer) g_source_remove(toast_timer);
    if (g_ntp_timer) { g_source_remove(g_ntp_timer); g_ntp_timer = 0; }
    if (g_chrome_cache) { cairo_surface_destroy(g_chrome_cache); g_chrome_cache = NULL; }
    if (g_pat_base) { cairo_pattern_destroy(g_pat_base); g_pat_base = NULL; }
    if (g_pat_glass) { cairo_pattern_destroy(g_pat_glass); g_pat_glass = NULL; }
    if (g_pat_logo) { cairo_pattern_destroy(g_pat_logo); g_pat_logo = NULL; }
    if (g_pat_profile) { cairo_pattern_destroy(g_pat_profile); g_pat_profile = NULL; }
    free_text_cache();
    return 0;
}
