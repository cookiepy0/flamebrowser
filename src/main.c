/*
 * FlameBrowser — navegador leve com UI própria (estilo FlameWM)
 *
 * - Chrome (abas, omnibox, favoritos, hover, menus) desenhada à mão em
 *   Cairo + Pango; só redesenha por evento (idle ~0% CPU).
 * - Conteúdo: WebKitGTK 4.1 (GTK3) em software, sem Electron/Chromium.
 * - Abas reaproveitam poucos WebProcess via related-view (1 em PC fraco).
 * - DisplayLink do WebKit limitado a ~15 fps em software (WEBKIT_DISPLAY_REFRESH_THROTTLE_FPS):
 *   animações/CSS/canvas/WebGL continuam ligados; só o relógio de render é limitado.
 * - MemoryPressureSettings do WebKit: 768 MB/processo, poll 10 s.
 * - Nova aba nativa em Cairo; o motor WebKit só sobe ao abrir um site.
 * - Dados (histórico, favoritos, sessão, ajustes): src/store.c.
 * - Bloqueador com as listas do uBlock Origin: src/adblock.c.
 * - Alvo: Pentium Dual-Core E5300, 2 GiB RAM, Intel GMA 4 Series, 1024x768.
 */
#include <gtk/gtk.h>
#include <gio/gdesktopappinfo.h>
#include <glib-unix.h>
#include <libsoup/soup.h>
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
#include <sys/stat.h>
#include <gdk/gdkx.h>
#include <X11/extensions/scrnsaver.h>
#include <X11/extensions/dpms.h>
#include "adblock.h"
#include "diag.h"
#include "sitejudge.h"
#include "store.h"
#include "smart_shotter.hpp"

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
#define MAX_TABS 256
#define MAX_HITS 512
#define OMNI_X   116

enum {
    FAV_FLAME = 0, FAV_GITHUB, FAV_FWM, FAV_DOC, FAV_YT, FAV_MAIL, FAV_SITE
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
    HIT_MENU_ITEM, HIT_TAB_AUDIO, HIT_SEC, HIT_HISTORY
};
/* estado de segurança mostrado na omnibox */
enum { SEC_NONE = 0, SEC_OK, SEC_HTTP, SEC_BADCERT };

typedef struct {
    char title[160];         /* sempre UTF-8 válido (tab_set_title) */
    char *url;               /* alocada: URLs de login/OAuth passam de 2 KB */
    char *host;
    int fav;
    int page;
    int loading;
    int progress;            /* 0-100 */
    int sec;                 /* SEC_* */
    int muted, playing;
    int proc;                /* grupo de processo (related-view) */
    int is_popup;            /* aberta por script e ainda sem conteúdo */
    int no_history;          /* 1 = página interna (erro, código-fonte); 2 = prestes a carregar uma */
    int crashes;
    gint64 crash_us;
    WebKitWebView *view;
    GtkWidget *overlay;      /* GtkOverlay raiz da aba (webview + camada SmartShotter) */
    SmartTab *smart;         /* estado da hibernação inteligente (SmartShotter) */
    GtkWidget *ntp;          /* nova aba nativa (sem WebKitWebView/WebProcess) */
    int discarded;           /* webview destruída por inatividade; recria ao voltar */
    WebKitWebViewSessionState *state; /* voltar/avançar da aba descartada */
    gint64 hidden_since_us;  /* g_get_monotonic_time() quando ficou oculta */
    gint64 keep_until_us;    /* não descartar antes disso (formulário preenchido) */
    int suspended;           /* aba oculta com rAF/timers de render desacelerados via JS */
    int weight;              /* SiteJudge: 0=desconhecido, 1=leve, 2=média, 3=pesada */
    gint64 judged_us;        /* última classificação (para não repetir à toa) */
} Tab;

typedef struct { int type, x, y, w, h, arg; } Hit;

static Tab tabs[MAX_TABS];
static int n_tabs = 0, active_tab = 0;
static Hit hits[MAX_HITS];
static int n_hits = 0;
static int win_w = 1000, win_h = TAB_H + TOOL_H + BOOK_H;
static int mouse_x = -1, mouse_y = -1;
static int hover_type = HIT_NONE, hover_arg = -1;
static int editing = 0;               /* omnibox (GtkEntry) visível e focada */
static int private_mode = 0;
static int bookbar_on = 1;
static int tab_first = 0, tab_ensure = 1; /* rolagem da faixa de abas */
static int dl_active = 0;             /* downloads em andamento */
static double dl_fraction = -1;       /* progresso agregado; <0 = desconhecido */
static int menu_open = 0;
static char toast_msg[160] = "";
static long long toast_until = 0;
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
    cairo_new_path(cr);   /* texto desenhado antes deixa um ponto corrente */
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

static void ic_shield(cairo_t *cr, double cx, double cy, double s, int off) {
    cairo_move_to(cr, cx, cy - 0.46 * s);
    cairo_line_to(cr, cx + 0.38 * s, cy - 0.30 * s);
    cairo_curve_to(cr, cx + 0.38 * s, cy + 0.12 * s, cx + 0.22 * s, cy + 0.36 * s, cx, cy + 0.48 * s);
    cairo_curve_to(cr, cx - 0.22 * s, cy + 0.36 * s, cx - 0.38 * s, cy + 0.12 * s, cx - 0.38 * s, cy - 0.30 * s);
    cairo_close_path(cr);
    cairo_stroke(cr);
    if (off) {
        cairo_move_to(cr, cx - 0.44 * s, cy + 0.44 * s);
        cairo_line_to(cr, cx + 0.44 * s, cy - 0.44 * s);
    } else {
        cairo_move_to(cr, cx - 0.16 * s, cy + 0.00 * s);
        cairo_line_to(cr, cx - 0.03 * s, cy + 0.14 * s);
        cairo_line_to(cr, cx + 0.18 * s, cy - 0.13 * s);
    }
    cairo_stroke(cr);
}

static void ic_clock(cairo_t *cr, double cx, double cy, double s) {
    cairo_arc(cr, cx, cy, 0.42 * s, 0, 2 * PI);
    cairo_stroke(cr);
    cairo_move_to(cr, cx, cy - 0.24 * s);
    cairo_line_to(cr, cx, cy + 0.02 * s);
    cairo_line_to(cr, cx + 0.17 * s, cy + 0.12 * s);
    cairo_stroke(cr);
}

static void ic_warn(cairo_t *cr, double cx, double cy, double s) {
    cairo_move_to(cr, cx, cy - 0.42 * s);
    cairo_line_to(cr, cx + 0.46 * s, cy + 0.38 * s);
    cairo_line_to(cr, cx - 0.46 * s, cy + 0.38 * s);
    cairo_close_path(cr);
    cairo_stroke(cr);
    cairo_move_to(cr, cx, cy - 0.12 * s);
    cairo_line_to(cr, cx, cy + 0.12 * s);
    cairo_stroke(cr);
    cairo_arc(cr, cx, cy + 0.25 * s, 0.5, 0, 2 * PI);
    cairo_stroke(cr);
}

static void ic_speaker(cairo_t *cr, double cx, double cy, double s, int muted) {
    cairo_move_to(cr, cx - 0.42 * s, cy - 0.14 * s);
    cairo_line_to(cr, cx - 0.22 * s, cy - 0.14 * s);
    cairo_line_to(cr, cx + 0.02 * s, cy - 0.36 * s);
    cairo_line_to(cr, cx + 0.02 * s, cy + 0.36 * s);
    cairo_line_to(cr, cx - 0.22 * s, cy + 0.14 * s);
    cairo_line_to(cr, cx - 0.42 * s, cy + 0.14 * s);
    cairo_close_path(cr);
    cairo_fill(cr);
    if (muted) {
        cairo_move_to(cr, cx + 0.18 * s, cy - 0.14 * s);
        cairo_line_to(cr, cx + 0.44 * s, cy + 0.14 * s);
        cairo_move_to(cr, cx + 0.44 * s, cy - 0.14 * s);
        cairo_line_to(cr, cx + 0.18 * s, cy + 0.14 * s);
    } else {
        cairo_arc(cr, cx + 0.06 * s, cy, 0.20 * s, -PI / 3.2, PI / 3.2);
        cairo_new_sub_path(cr);
        cairo_arc(cr, cx + 0.06 * s, cy, 0.38 * s, -PI / 3.2, PI / 3.2);
    }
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

/* Favicons reais: PNG 32x32 por host em <perfil>/favicons, lidos sob demanda e
 * mantidos em memória (4 KB cada). Independe do WebKit estar no ar, então a
 * barra de favoritos e a nova aba têm ícones sem subir o motor. */
static GHashTable *g_icons = NULL;   /* host -> cairo_surface_t* (NULL = não há) */
static char *g_icon_dir = NULL;

static void icon_surface_free(gpointer p) { if (p) cairo_surface_destroy(p); }

static char *icon_path(const char *host) {
    if (!g_icon_dir || !host || !*host || *host == '.') return NULL;
    for (const char *p = host; *p; p++)
        if (!g_ascii_isalnum(*p) && *p != '.' && *p != '-') return NULL;
    return g_strdup_printf("%s/%s.png", g_icon_dir, host);
}

static cairo_surface_t *icon_for_host(const char *host) {
    if (!host) return NULL;
    if (!g_icons) g_icons = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, icon_surface_free);
    gpointer v = NULL;
    if (g_hash_table_lookup_extended(g_icons, host, NULL, &v)) return v;
    cairo_surface_t *sf = NULL;
    char *p = icon_path(host);
    if (p && access(p, R_OK) == 0) {
        sf = cairo_image_surface_create_from_png(p);
        if (cairo_surface_status(sf) != CAIRO_STATUS_SUCCESS) { cairo_surface_destroy(sf); sf = NULL; }
    }
    g_free(p);
    g_hash_table_insert(g_icons, g_strdup(host), sf);
    return sf;
}

static void icon_store(const char *host, cairo_surface_t *src) {
    if (!host || !src || cairo_surface_get_type(src) != CAIRO_SURFACE_TYPE_IMAGE) return;
    int w = cairo_image_surface_get_width(src), h = cairo_image_surface_get_height(src);
    if (w <= 0 || h <= 0) return;
    int known = icon_for_host(host) != NULL;
    cairo_surface_t *sf = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, 32, 32);
    cairo_t *cr = cairo_create(sf);
    double k = 32.0 / (w > h ? w : h);
    cairo_translate(cr, (32 - w * k) / 2, (32 - h * k) / 2);
    cairo_scale(cr, k, k);
    cairo_set_source_surface(cr, src, 0, 0);
    cairo_pattern_set_filter(cairo_get_source(cr), CAIRO_FILTER_GOOD);
    cairo_paint(cr);
    cairo_destroy(cr);
    g_hash_table_replace(g_icons, g_strdup(host), sf);
    if (private_mode) return;
    char *p = icon_path(host);
    struct stat st;
    /* regrava no máximo uma vez por semana */
    if (p && (!known || stat(p, &st) != 0 || time(NULL) - st.st_mtime > 7 * 24 * 3600))
        cairo_surface_write_to_png(sf, p);
    g_free(p);
}

/* favicon real -> ícone embutido -> letra sobre cor derivada do host */
static void draw_site_icon(cairo_t *cr, const char *host, int fav, double cx, double cy, double size) {
    cairo_surface_t *sf = fav == FAV_FLAME ? NULL : icon_for_host(host);
    if (sf) {
        cairo_save(cr);
        cairo_translate(cr, cx - size / 2, cy - size / 2);
        cairo_scale(cr, size / 32.0, size / 32.0);
        cairo_set_source_surface(cr, sf, 0, 0);
        cairo_pattern_set_filter(cairo_get_source(cr), CAIRO_FILTER_GOOD);
        cairo_paint(cr);
        cairo_restore(cr);
        return;
    }
    if (fav != FAV_SITE) { draw_favicon(cr, fav, cx, cy, size); return; }
    static const unsigned pal[] = {0x3B6EA8, 0x8A4FA3, 0x2F8F6B, 0xA8623B, 0x4B5F8C, 0x9A3F5B, 0x5B7F3A, 0x3F7F8C};
    if (host && !strncmp(host, "www.", 4)) host += 4;
    fill_rrect(cr, cx - size / 2, cy - size / 2, size, size, size * 0.28,
               hexa(pal[g_str_hash(host ? host : "") % G_N_ELEMENTS(pal)], 1));
    char l[2] = { host && *host ? g_ascii_toupper(*host) : '?', 0 };
    draw_text_center_cy(cr, l, size * 0.62, 700, rgba(1, 1, 1, 0.95), cx, cy, 0);
}


/* ---------- chrome: abas, toolbar, favoritos (compartilhado com o preview) ---------- */
static cairo_pattern_t *g_pat_base = NULL, *g_pat_glass = NULL;
static cairo_pattern_t *g_pat_logo = NULL;
static int g_pat_h = -1;

static void ensure_chrome_patterns(int H) {
    if (g_pat_h == H && g_pat_base) return;
    if (g_pat_base) cairo_pattern_destroy(g_pat_base);
    if (g_pat_glass) cairo_pattern_destroy(g_pat_glass);
    g_pat_base = cairo_pattern_create_linear(0, 0, 0, H);
    if (private_mode) {   /* janela privada: roxo, para não confundir */
        cairo_pattern_add_color_stop_rgba(g_pat_base, 0, 0.170, 0.100, 0.240, 1.0);
        cairo_pattern_add_color_stop_rgba(g_pat_base, 1, 0.090, 0.055, 0.130, 1.0);
    } else {
        cairo_pattern_add_color_stop_rgba(g_pat_base, 0, 0.075, 0.083, 0.100, 1.0);
        cairo_pattern_add_color_stop_rgba(g_pat_base, 1, 0.043, 0.048, 0.060, 1.0);
    }
    g_pat_glass = cairo_pattern_create_linear(0, 0, 0, H);
    cairo_pattern_add_color_stop_rgba(g_pat_glass, 0, 1, 1, 1, 0.025);
    cairo_pattern_add_color_stop_rgba(g_pat_glass, 0.55, 1, 1, 1, 0.0);
    g_pat_h = H;
}

/* Ícone da janela desenhado aqui: pedir um nome ao tema de ícones custa ~30 ms
 * na abertura (o GTK indexa o tema inteiro) e só rende um globo genérico. */
static void set_window_icon(GtkWidget *w) {
    const int S = 64;
    cairo_surface_t *sf = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, S, S);
    cairo_t *cr = cairo_create(sf);
    cairo_pattern_t *p = cairo_pattern_create_linear(0, 0, S, S);
    cairo_pattern_add_color_stop_rgb(p, 0, 0.93, 0.30, 0.27);
    cairo_pattern_add_color_stop_rgb(p, 1, 0.63, 0.10, 0.12);
    rrect(cr, 2, 2, S - 4, S - 4, 17);
    cairo_set_source(cr, p);
    cairo_fill(cr);
    flame_path(cr, S / 2.0, S / 2.0 + 1.2, 37);
    cairo_set_source_rgb(cr, 1, 1, 1);
    cairo_fill(cr);
    flame_small_inner(cr, S / 2.0, S / 2.0 + 6.5, 23);
    cairo_set_source_rgb(cr, 0.74, 0.16, 0.15);
    cairo_fill(cr);
    cairo_pattern_destroy(p);
    cairo_destroy(cr);
    GdkPixbuf *pb = gdk_pixbuf_get_from_surface(sf, 0, 0, S, S);
    if (pb) { gtk_window_set_icon(GTK_WINDOW(w), pb); g_object_unref(pb); }
    cairo_surface_destroy(sf);
}

static int adblock_active_here(void);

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

    if (private_mode) {
        int pw = 0;
        text_size(cr, "PRIVADA", 9.5, 700, 1, &pw, NULL);
        max_right -= pw + 20;
        fill_rrect(cr, max_right + 4, TAB_H / 2.0 - 9, pw + 12, 18, 9, rgba(0.72, 0.50, 1, 0.25));
        draw_text_left_cy(cr, "PRIVADA", 9.5, 700, rgba(0.90, 0.82, 1, 0.95), max_right + 10, TAB_H / 2.0, 0, 1);
    }

    /* larguras das abas: natural enquanto couber, depois iguais e, no limite,
     * uma janela de abas rolável (roda do mouse) que segue a aba ativa */
    double avail = max_right - 44 - 34;
    double nat[MAX_TABS], total = 0;
    int vis = n_tabs;
    for (int i = 0; i < n_tabs && total <= avail; i++) {
        int tw = 0;
        text_size(cr, tabs[i].title, 11.5, 500, 0, &tw, NULL);
        nat[i] = tw + 60.0;
        if (nat[i] < 112) nat[i] = 112;
        if (nat[i] > 190) nat[i] = 190;
        total += nat[i] + 4;
    }
    double eq = 0;
    if (total > avail) {
        eq = avail / n_tabs - 4;
        if (eq < 46) {
            vis = (int)(avail / 50);
            if (vis < 1) vis = 1;
            eq = avail / vis - 4;
        }
    }
    if (tab_ensure) {
        if (active_tab < tab_first) tab_first = active_tab;
        if (active_tab >= tab_first + vis) tab_first = active_tab - vis + 1;
        tab_ensure = 0;
    }
    if (tab_first > n_tabs - vis) tab_first = n_tabs - vis;
    if (tab_first < 0) tab_first = 0;

    double x = 44, ty = (TAB_H - 30) / 2.0, th = 30;
    for (int i = tab_first; i < tab_first + vis; i++) {
        Tab *t = &tabs[i];
        int active = (i == active_tab);
        int hov = is_hover(HIT_TAB, i) || is_hover(HIT_TAB_CLOSE, i) || is_hover(HIT_TAB_AUDIO, i);
        double w = eq > 0 ? eq : nat[i];
        if (active) {
            fill_rrect(cr, x, ty, w, th, 9, rgba(1, 1, 1, 0.095));
            stroke_rrect(cr, x + 0.5, ty + 0.5, w - 1, th - 1, 8.5, rgba(1, 1, 1, 0.085), 1);
            fill_rrect(cr, x + w / 2 - 10, ty + th - 4.5, 20, 2.5, 1.25, hexa(HX_ACCENT, 0.95));
        } else if (hov) {
            fill_rrect(cr, x, ty, w, th, 9, rgba(1, 1, 1, 0.08));
            stroke_rrect(cr, x + 0.5, ty + 0.5, w - 1, th - 1, 8.5, rgba(1, 1, 1, 0.07), 1);
        }
        add_hit(HIT_TAB, x, ty, w, th, i);

        /* carregando: anel com o progresso (sem timer de animação) */
        double icx = w < 60 ? x + w / 2 - (active ? 7 : 0) : x + 18;
        if (t->loading) {
            stroke_setup(cr, rgba(1, 1, 1, 0.16), 2);
            cairo_arc(cr, icx, ty + th / 2.0, 6.5, 0, 2 * PI);
            cairo_stroke(cr);
            stroke_setup(cr, hexa(HX_ACCENT, 1), 2);
            cairo_arc(cr, icx, ty + th / 2.0, 6.5, -PI / 2, -PI / 2 + 2 * PI * (t->progress < 8 ? 8 : t->progress) / 100.0);
            cairo_stroke(cr);
        } else {
            draw_site_icon(cr, t->host, t->fav, icx, ty + th / 2.0, 15);
        }

        int show_close = active || (hov && w >= 80);
        double right = x + w - (show_close ? 26 : 8);
        if ((t->playing || t->muted) && w >= 80) {
            double ax = right - 7;
            stroke_setup(cr, is_hover(HIT_TAB_AUDIO, i) ? rgba(1, 1, 1, 1) : rgba(0.80, 0.84, 0.89, 0.85), 1.2);
            ic_speaker(cr, ax, ty + th / 2.0, 14, t->muted);
            add_hit(HIT_TAB_AUDIO, ax - 9, ty + 5, 18, 20, i);
            right -= 18;
        }

        /* título (aba descartada fica mais apagada) */
        double title_x = x + 31, title_w = right - title_x;
        if (w >= 60 && title_w >= 14) {
            int thh = 0;
            text_size(cr, t->title, 11.5, active ? 500 : 400, 0, NULL, &thh);
            Col tc = active ? hexa(HX_TXT, 0.96) : rgba(0.74, 0.78, 0.84, t->discarded ? 0.55 : 0.88);
            draw_text(cr, t->title, 11.5, active ? 500 : 400, tc, title_x, ty + th / 2.0 - thh / 2.0, title_w, 0);
        }

        /* fechar aba (só aparece na aba ativa ou com hover, como no Chrome) */
        if (show_close) {
            double bx = x + w - 13, by = ty + th / 2.0;
            int close_hover = is_hover(HIT_TAB_CLOSE, i);
            if (close_hover) fill_rrect(cr, bx - 9, by - 9, 18, 18, 5, rgba(1, 1, 1, 0.12));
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
        else if (loading) ic_x(cr, nav[i].cx, cy, 15);
        else ic_reload(cr, nav[i].cx, cy, 17);
        add_hit(nav[i].type, nav[i].cx - 16, cy - 16, 32, 32, -1);
    }

    /* omnibox */
    double ox = OMNI_X, oy = top + 7, oh = 32, oright = W - 160;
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

    add_hit(HIT_OMNIBOX, ox, oy, ow, oh, -1);
    const Tab *at = &tabs[active_tab];
    int is_ntp = (at->page == PAGE_NEWTAB);
    double ix = ox + 17, iy = oy + oh / 2.0;
    double tx = ox + 34, tmax = ow - 34 - 36;
    if (editing || is_ntp || at->sec == SEC_NONE) {
        stroke_setup(cr, rgba(0.74, 0.78, 0.84, 0.8), 1.65);
        ic_search(cr, ix, iy, 15);
    } else {
        int shv = is_hover(HIT_SEC, -1);
        if (shv) fill_rrect(cr, ix - 12, iy - 12, 24, 24, 7, rgba(1, 1, 1, 0.13));
        if (at->sec == SEC_OK) {
            stroke_setup(cr, rgba(0.74, 0.78, 0.84, shv ? 1 : 0.85), 1.5);
            ic_lock(cr, ix, iy + 0.5, 13);
        } else {
            Col wc = at->sec == SEC_BADCERT ? hexa(0xFF5A52, 1) : hexa(0xF2B34C, 0.95);
            stroke_setup(cr, wc, 1.5);
            ic_warn(cr, ix, iy, 14);
            int lw = draw_text(cr, at->sec == SEC_BADCERT ? "Certificado inválido" : "Não seguro", 11.5, 500, wc, tx, iy - 8, 0, 0);
            tx += lw + 10;
            tmax -= lw + 10;
        }
        add_hit(HIT_SEC, ix - 13, iy - 13, 26, 26, -1);
    }
    if (editing) {
        /* o GtkEntry sobreposto desenha o texto */
    } else if (is_ntp) {
        draw_text_left_cy(cr, "Pesquise ou digite um endereço", 12.5, 400, rgba(0.62, 0.66, 0.72, 0.85), tx, iy, tmax, 0);
    } else {
        const char *u = at->url ? at->url : "";
        if (!strncmp(u, "https://", 8)) u += 8;
        else if (!strncmp(u, "http://", 7)) u += 7;
        draw_text_left_cy(cr, u, 12.5, 400, rgba(0.92, 0.94, 0.96, 0.95), tx, iy, tmax, 0);
    }

    /* estrela (favorito) */
    double sx = ox + ow - 21, shy = oy + oh / 2.0;
    int shov = is_hover(HIT_STAR, -1);
    int star_on = !is_ntp && at->url && bm_find(at->url) >= 0;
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
        {HIT_MENU, rx}, {HIT_HISTORY, rx - 35}, {HIT_EXT, rx - 70}, {HIT_DOWNLOAD, rx - 105}
    };
    for (int i = 0; i < 4; i++) {
        double bx = right[i].cx;
        int on = is_hover(right[i].type, -1) || (right[i].type == HIT_MENU && menu_open);
        if (on) {
            fill_rrect(cr, bx - 15, rcy - 15, 30, 30, 9, rgba(1, 1, 1, 0.13));
            stroke_rrect(cr, bx - 14.5, rcy - 14.5, 29, 29, 8.5, rgba(1, 1, 1, 0.14), 1);
        }
        stroke_setup(cr, on ? rgba(1, 1, 1, 0.97) : rgba(0.79, 0.83, 0.89, 0.88), 1.65);
        if (right[i].type == HIT_DOWNLOAD) {
            ic_download(cr, bx, rcy, dl_active ? 12 : 17);
            if (dl_active) {
                stroke_setup(cr, rgba(1, 1, 1, 0.16), 2);
                cairo_arc(cr, bx, rcy, 12, 0, 2 * PI);
                cairo_stroke(cr);
                stroke_setup(cr, hexa(HX_ACCENT, 1), 2);
                cairo_arc(cr, bx, rcy, 12, -PI / 2, -PI / 2 + 2 * PI * (dl_fraction < 0.04 ? 0.04 : dl_fraction));
                cairo_stroke(cr);
            }
        } else if (right[i].type == HIT_EXT) {
            int off = !adblock_active_here();
            if (off) stroke_setup(cr, rgba(0.62, 0.66, 0.72, on ? 0.9 : 0.55), 1.65);
            ic_shield(cr, bx, rcy, 18, off);
        } else if (right[i].type == HIT_HISTORY) ic_clock(cr, bx, rcy, 18);
        else ic_menu(cr, bx, rcy, 15);
        add_hit(right[i].type, bx - 15, rcy - 15, 30, 30, -1);
    }

    /* linhas separadoras */
    cairo_set_source_rgba(cr, 1, 1, 1, 0.055);
    cairo_set_line_width(cr, 1);
    cairo_move_to(cr, 0, top + 0.5);
    cairo_line_to(cr, W, top + 0.5);
    cairo_stroke(cr);

    /* progresso da página */
    if (loading) fill_rrect(cr, 0, top + TOOL_H - 2, W * (at->progress < 6 ? 6 : at->progress) / 100.0, 2, 1, hexa(HX_ACCENT, 1));
}

/* ---------- chrome: barra de favoritos ---------- */
static int pick_fav(const char *uri);

static void draw_bookmarks(cairo_t *cr) {
    int W = win_w;
    int top = TAB_H + TOOL_H;
    int bh = BOOK_H;

    /* fundo translúcido sutil para a barra */
    fill_rrect(cr, 0, top, W, bh, 0, rgba(0.035, 0.04, 0.05, 0.35));

    double x = 10;
    double cy = top + bh / 2.0;
    int allw = 0;
    text_size(cr, "Todos os favoritos", 11, 500, 0, &allw, NULL);
    double limit = W - 14 - (allw + 26) - 8;
    GPtrArray *bms = bm_all();
    for (guint i = 0; i < bms->len; i++) {
        const Bookmark *b = bms->pdata[i];
        int tw = 0;
        text_size(cr, b->title, 11.5, 500, 0, &tw, NULL);
        if (tw > 150) tw = 150;
        double w = 8 + 14 + 6 + tw + 9;
        if (x + w > limit) break;   /* o resto está em "Todos os favoritos" */
        int hov = is_hover(HIT_BOOKMARK, (int)i);
        if (hov) {
            fill_rrect(cr, x, cy - 11, w, 22, 7, rgba(1, 1, 1, 0.11));
            stroke_rrect(cr, x + 0.5, cy - 10.5, w - 1, 21, 6.5, rgba(1, 1, 1, 0.13), 1);
        }
        char *host = uri_host(b->url);
        draw_site_icon(cr, host, pick_fav(b->url), x + 8 + 7, cy, 14);
        g_free(host);
        draw_text_left_cy(cr, b->title, 11.5, 500, hov ? rgba(0.96, 0.97, 0.98, 0.96) : rgba(0.73, 0.77, 0.83, 0.92), x + 8 + 14 + 6, cy, tw + 2, 0);
        add_hit(HIT_BOOKMARK, x, cy - 12, w, 24, (int)i);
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
static char *g_profile_dir = NULL;
static WebKitUserContentManager *g_ucm = NULL;
static WebKitSettings *g_st_main = NULL, *g_st_yt = NULL;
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
    if (v) return strcmp(v, "0") != 0;
    return cfg_bool("webgl", 0);
}

/* Perfil da máquina: os defaults de 2009 (E5300, 2 GB) continuam valendo em PC
 * fraco; onde há folga, liga o que deixa a navegação normal. Tudo pode ser
 * mudado no menu, em settings.ini ou por variável de ambiente. */
static long ram_mb(void) {
    return (long)(sysconf(_SC_PHYS_PAGES) / 1024 * sysconf(_SC_PAGE_SIZE) / 1024);
}
static int low_end(void) { return sysconf(_SC_NPROCESSORS_ONLN) <= 2 || ram_mb() < 3000; }

static long mem_available_mb(void) {
    char b[256];
    long kb = -1;
    FILE *f = fopen("/proc/meminfo", "re");
    if (!f) return -1;
    while (fgets(b, sizeof(b), f)) if (sscanf(b, "MemAvailable: %ld", &kb) == 1) break;
    fclose(f);
    return kb < 0 ? -1 : kb / 1024;
}

/* env "1"/"0" tem prioridade sobre settings.ini */
static int feature_on(const char *env, const char *key, int def) {
    const char *v = getenv(env);
    if (v && *v) return strcmp(v, "1") == 0;
    return cfg_bool(key, def);
}

/* Ambiente original, antes dos ajustes abaixo: é o que programas externos
 * devem receber. Com o nosso, ficariam sem GPU e, por herdarem FLAME_INSTANCE,
 * seriam congelados junto com o motor ao minimizar. */
static char **g_env0 = NULL;

static gboolean launch_external(const char *uri, GError **err) {
    GdkAppLaunchContext *c = gdk_display_get_app_launch_context(gdk_display_get_default());
    GAppLaunchContext *lc = G_APP_LAUNCH_CONTEXT(c);
    gdk_app_launch_context_set_timestamp(c, gtk_get_current_event_time());
    char **names = g_listenv();
    for (int i = 0; names[i]; i++) {
        const char *was = g_environ_getenv(g_env0, names[i]);
        if (!was) g_app_launch_context_unsetenv(lc, names[i]);
        else if (g_strcmp0(was, g_getenv(names[i]))) g_app_launch_context_setenv(lc, names[i], was);
    }
    g_strfreev(names);
    gboolean ok = g_app_info_launch_default_for_uri(uri, lc, err);
    g_object_unref(c);
    return ok;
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
        /* Tudo aqui é software, mas o WebKit abre um display EGL na UI assim
         * mesmo e com ele vêm driver da placa, LLVM e Gallium (~50 MB).
         * Sem fornecedor EGL para achar, nada disso é carregado. */
        setenv("__EGL_VENDOR_LIBRARY_FILENAMES", "/dev/null", 0);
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
    /* 15 fps em 2 núcleos; 30 em 4; até 60 com folga */
    long cores = sysconf(_SC_NPROCESSORS_ONLN);
    int target = cfg_int("fps", low_end() ? 15 : (cores <= 4 ? 30 : 60));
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
static void on_download_started(WebKitWebContext *ctx, WebKitDownload *d, gpointer data);
static void on_init_notifications(WebKitWebContext *ctx, gpointer data);
static void setup_shared_content(void);

/* Chamado na primeira página de verdade: com só a nova aba aberta, nem
 * NetworkProcess nem WebProcess existem. */
static void setup_web_context(void) {
    if (web_ctx) return;
    char data_dir[1024], cache_dir[1024];
    snprintf(data_dir, sizeof(data_dir), "%s/webkit-data", g_profile_dir);
    snprintf(cache_dir, sizeof(cache_dir), "%s/webkit-cache", g_profile_dir);
    if (!private_mode) {
        g_mkdir_with_parents(data_dir, 0700);
        g_mkdir_with_parents(cache_dir, 0700);
    }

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

    if (private_mode) {
        data_mgr = webkit_website_data_manager_new_ephemeral();
    } else {
        data_mgr = webkit_website_data_manager_new(
            "base-data-directory", data_dir,
            "base-cache-directory", cache_dir,
            NULL);
        /* sem isto os cookies só vivem em memória e todo login se perde ao sair */
        char *cj = g_build_filename(g_profile_dir, "cookies.sqlite", NULL);
        webkit_cookie_manager_set_persistent_storage(
            webkit_website_data_manager_get_cookie_manager(data_mgr), cj,
            WEBKIT_COOKIE_PERSISTENT_STORAGE_SQLITE);
        g_free(cj);
    }
    web_ctx = g_object_new(WEBKIT_TYPE_WEB_CONTEXT,
        "website-data-manager", data_mgr,
        "memory-pressure-settings", pressure_on ? mem_pressure : NULL,
        "process-swap-on-cross-site-navigation-enabled", FALSE,
        NULL);
    /* Modelo de cache: DOCUMENT_VIEWER (padrão do SmartShotter) minimiza o
     * Back/Forward Cache na RAM sem mexer nos limites de processo acima.
     * FLAME_CACHE_MODEL=web|document|viewer permite selecionar outro perfil. */
    {
        const char *cm = getenv("FLAME_CACHE_MODEL");
        WebKitCacheModel model = WEBKIT_CACHE_MODEL_DOCUMENT_VIEWER;
        if (cm && strcmp(cm, "web") == 0) model = WEBKIT_CACHE_MODEL_WEB_BROWSER;
        else if (cm && strcmp(cm, "document") == 0) model = WEBKIT_CACHE_MODEL_DOCUMENT_BROWSER;
        else if (cm && strcmp(cm, "viewer") == 0) model = WEBKIT_CACHE_MODEL_DOCUMENT_VIEWER;
        webkit_web_context_set_cache_model(web_ctx, model);
        if (getenv("FLAME_DEBUG")) {
            fprintf(stderr, "FlameBrowser: cache_model=%s\n", cm ? cm : "viewer");
            fflush(stderr);
        }
    }
    int spell = cfg_bool("ortografia", 0);
    webkit_web_context_set_spell_checking_enabled(web_ctx, spell);
    if (spell) {
        static const char *const langs[] = {"pt_BR", "en_US", NULL};
        webkit_web_context_set_spell_checking_languages(web_ctx, langs);
    }
    if (!private_mode) {
        char *fd = g_build_filename(cache_dir, "favicons", NULL);
        webkit_web_context_set_favicon_database_directory(web_ctx, fd);
        g_free(fd);
    }
    g_signal_connect(web_ctx, "download-started", G_CALLBACK(on_download_started), NULL);
    g_signal_connect(web_ctx, "initialize-notification-permissions", G_CALLBACK(on_init_notifications), NULL);
    webkit_web_context_set_use_system_appearance_for_scrollbars(web_ctx, FALSE);

    if (getenv("FLAME_DEBUG")) {
        fprintf(stderr, "FlameBrowser: perfil=%s cache=%s pressure=%s %uMB poll=%.1f cons=%.2f strict=%.2f\n",
                data_dir, cache_dir, pressure_on ? "on" : "off", limit, poll, conservative, strict);
        fflush(stderr);
    }
    setup_shared_content();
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
    g_autoptr(WebKitFeatureList) all = webkit_settings_get_all_features();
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

/* Tela cheia: pela página (vídeo) ou por F11. Nos dois casos a chrome some; em
 * F11 a omnibox (Ctrl+L) a traz de volta enquanto estiver focada. */
static int fs_page = 0, fs_user = 0;

static void sync_chrome_visibility(void) {
    if (!chrome_area) return;
    gtk_widget_set_visible(chrome_area, !(fs_page || (fs_user && !editing)));
}

static gboolean on_video_enter_fullscreen(WebKitWebView *v, gpointer data) {
    (void)v; (void)data;
    fs_page = 1;
    sync_chrome_visibility();
    gtk_window_fullscreen(GTK_WINDOW(main_window));
    force_full_repaint();
    g_timeout_add(120, (GSourceFunc)deferred_repaint_cb, NULL);
    return FALSE;
}

static gboolean on_video_leave_fullscreen(WebKitWebView *v, gpointer data) {
    (void)v; (void)data;
    fs_page = 0;
    sync_chrome_visibility();
    if (!fs_user) gtk_window_unfullscreen(GTK_WINDOW(main_window));
    force_full_repaint();
    g_timeout_add(120, (GSourceFunc)deferred_repaint_cb, NULL);
    return FALSE;
}

static void toggle_fullscreen(void) {
    fs_user = !fs_user;
    sync_chrome_visibility();
    if (fs_user) gtk_window_fullscreen(GTK_WINDOW(main_window));
    else gtk_window_unfullscreen(GTK_WINDOW(main_window));
}

static void configure_settings(WebKitSettings *st) {
    /* GMA 4 Series não tem GPU utilizável pelo WebKit: render em CPU. */
    webkit_settings_set_hardware_acceleration_policy(st,
        compositing_forced() ? WEBKIT_HARDWARE_ACCELERATION_POLICY_ALWAYS
                             : WEBKIT_HARDWARE_ACCELERATION_POLICY_NEVER);
    webkit_settings_set_enable_smooth_scrolling(st, FALSE);
    webkit_settings_set_enable_back_forward_navigation_gestures(st, FALSE);
    webkit_settings_set_enable_accelerated_2d_canvas(st, FALSE);
    webkit_settings_set_enable_2d_canvas_acceleration(st, FALSE);
    tune_web_features(st);
    /* WebGL exige composição; WebAudio só custa quando o site usa, mas em PC
     * fraco continua sob demanda; page cache troca RAM por "voltar" imediato. */
    webkit_settings_set_enable_webgl(st, feature_on("FLAME_WEBGL", "webgl", 0));
    webkit_settings_set_enable_webaudio(st, feature_on("FLAME_WEBAUDIO", "webaudio", !low_end()));
    webkit_settings_set_enable_page_cache(st, feature_on("FLAME_PAGE_CACHE", "page_cache", !low_end()));
    webkit_settings_set_enable_media_stream(st, feature_on("FLAME_WEBRTC", "webrtc", !low_end()));
    webkit_settings_set_enable_webrtc(st, feature_on("FLAME_WEBRTC", "webrtc", !low_end()));
    webkit_settings_set_enable_developer_extras(st, TRUE);   /* F12; custo zero fechado */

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

}

/* Menos trabalho de pintura por quadro: com render em software, cada animação
 * CSS/scroll suave custa CPU em TODOS os frames. Animações continuam
 * funcionando (duração ~0), só não geram 60 repaints por segundo.
 * Sem ::before/::after de propósito: citá-los aqui obriga o motor a calcular
 * estilo de pseudo-elemento em todo elemento da página. */
static void install_motion_tune(WebKitUserContentManager *ucm) {
    if (getenv("FLAME_NO_MOTION_TUNE") || !cfg_bool("reduzir_animacoes", 1)) return;
    static const char kCss[] =
        "*{animation-duration:.001ms!important;"
        "animation-delay:0s!important;animation-iteration-count:1!important;"
        "transition-duration:.001ms!important;transition-delay:0s!important;"
        "scroll-behavior:auto!important}";
    WebKitUserStyleSheet *ss = webkit_user_style_sheet_new(
        kCss, WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES,
        WEBKIT_USER_STYLE_LEVEL_USER, NULL, NULL);
    webkit_user_content_manager_add_style_sheet(ucm, ss);
    webkit_user_style_sheet_unref(ss);
}

#define FLAME_UA_IPAD \
    "Mozilla/5.0 (iPad; CPU OS 15_6 like Mac OS X) AppleWebKit/605.1.15 " \
    "(KHTML, like Gecko) Version/15.6 Mobile/15E148 Safari/604.1"

/* Um UserContentManager e dois WebKitSettings servem a todas as abas. Antes,
 * cada aba acrescentava outra cópia da folha de estilo ao gerenciador
 * compartilhado e a política do YouTube vazava para as demais. */
static void setup_shared_content(void) {
    g_ucm = webkit_user_content_manager_new();
    install_motion_tune(g_ucm);
    adblock_attach(g_ucm, g_profile_dir, cfg_bool("adblock", 1) && !getenv("FLAME_NO_ADBLOCK"), private_mode);
    g_st_main = webkit_settings_new();
    configure_settings(g_st_main);
    /* YouTube: ver uri_is_youtube() */
    g_st_yt = webkit_settings_new();
    configure_settings(g_st_yt);
    webkit_settings_set_user_agent(g_st_yt, FLAME_UA_IPAD);
    webkit_settings_set_enable_mediasource(g_st_yt, FALSE);
}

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
    return FAV_SITE;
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

static void session_dirty(void);

static void tab_set_title(Tab *t, const char *title) {
    char *v = g_utf8_make_valid(title, -1);
    for (char *p = v; *p; p++) if ((unsigned char)*p < 0x20) *p = ' ';
    if (strlen(v) >= sizeof(t->title)) {
        char *cut = g_utf8_find_prev_char(v, v + sizeof(t->title) - 1);
        if (cut) *cut = 0;
    }
    g_strlcpy(t->title, g_strstrip(v), sizeof(t->title));
    g_free(v);
}

static void tab_title_from_uri(Tab *t) {
    const char *p = t->url ? strstr(t->url, "://") : NULL;
    tab_set_title(t, p ? p + 3 : (t->url ? t->url : ""));
}

static void tab_set_url(Tab *t, const char *uri) {
    if (g_strcmp0(t->url, uri) == 0) return;
    char *u = g_strdup(uri ? uri : "");   /* uri pode ser o próprio t->url */
    g_free(t->url);
    t->url = u;
    g_free(t->host);
    t->host = uri_host(t->url);
    t->page = is_ntp_uri(t->url) ? PAGE_NEWTAB : -1;
    t->fav = pick_fav(t->url);
}

static void tab_free_data(Tab *t) {
    g_free(t->url);
    g_free(t->host);
    if (t->state) webkit_web_view_session_state_unref(t->state);
    memset(t, 0, sizeof(*t));
}

static Tab *cur_tab(void) {
    return (n_tabs > 0 && active_tab >= 0 && active_tab < n_tabs) ? &tabs[active_tab] : NULL;
}
static WebKitWebView *cur_view(void) { Tab *t = cur_tab(); return t ? t->view : NULL; }

static int adblock_active_here(void) {
    Tab *t = cur_tab();
    if (!cfg_bool("adblock", 1)) return 0;
    if (web_ctx) return !(t && t->host && adblock_site_allowed(t->host));
    return 1;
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
    Tab *t = &tabs[active_tab];
    if (t->view) gtk_widget_grab_focus(GTK_WIDGET(t->view));
    else if (t->smart) {
        GtkWidget *layer = smart_tab_get_layer(t->smart);
        if (layer) gtk_widget_grab_focus(layer);
    }
    else if (t->ntp) gtk_widget_grab_focus(t->ntp);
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
    if (t->overlay) return t->overlay;
    if (t->view) return GTK_WIDGET(t->view);
    return t->ntp;
}

static int tab_security(const Tab *t) {
    if (!t->view || !t->url || t->no_history) return SEC_NONE;
    if (!strncmp(t->url, "https://", 8)) {
        GTlsCertificate *cert = NULL;
        GTlsCertificateFlags err = 0;
        if (webkit_web_view_get_tls_info(t->view, &cert, &err) && err == 0) return SEC_OK;
        return err ? SEC_BADCERT : SEC_NONE;
    }
    if (!strncmp(t->url, "http://", 7))
        return t->host && (!strcmp(t->host, "localhost") || !strncmp(t->host, "127.", 4)) ? SEC_NONE : SEC_HTTP;
    return SEC_NONE;
}

static void sync_window_title(void) {
    Tab *t = cur_tab();
    if (!main_window) return;
    if (!t || t->page == PAGE_NEWTAB) { gtk_window_set_title(GTK_WINDOW(main_window), "FlameBrowser"); return; }
    char *w = g_strdup_printf("%s — FlameBrowser", t->title);
    gtk_window_set_title(GTK_WINDOW(main_window), w);
    g_free(w);
}

static void update_tab_from_view(int idx) {
    if (idx < 0 || idx >= n_tabs || !tabs[idx].view) return;
    Tab *t = &tabs[idx];
    const char *uri = webkit_web_view_get_uri(t->view);
    if (uri && *uri && !t->no_history) tab_set_url(t, uri);
    const char *title = webkit_web_view_get_title(t->view);
    if (t->page == PAGE_NEWTAB) tab_set_title(t, "Nova aba");
    else if (title && *title) tab_set_title(t, title);
    else if (!t->no_history) tab_title_from_uri(t);
    t->sec = tab_security(t);
    if (idx == active_tab) sync_window_title();
    session_dirty();
}

/* ---- forward declarations ---- */
static void resume_watch_arm(void);
static void new_tab_with_uri(const char *uri, int switch_to);
static void activate_tab(int idx);
static void close_tab(int idx);
static void focus_omnibox(void);
static void omnibox_close(void);
static char *resolve_input(const char *in);
static void reload_active(void);
static void navigate_active(const char *uri);
static int  insert_tab(int pos);
static void attach_view(int idx, WebKitWebView *opener);
static void bg_timer_arm(void);
static void wire_view(WebKitWebView *view);
static int  view_is_busy(WebKitWebView *v);
static int  tab_must_run(const Tab *t);
static void ensure_webview_for_tab(int idx, const char *uri);
static void find_close(void);
static void find_forget(void);
static void find_forget_for_view(WebKitWebView *view);
static void prompt_sync(void);
static void prompt_forget(WebKitWebView *v);
static void status_show(const char *uri);
static int  download_uses_view(WebKitWebView *v);
static int  chrome_h(void);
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
static gboolean uri_is_youtube(const char *uri) {
    if (!uri) return FALSE;
    return strstr(uri, "://youtube.com/") || strstr(uri, "://www.youtube.com/") ||
           strstr(uri, "://m.youtube.com/") || strstr(uri, "://youtu.be/") ||
           strstr(uri, "://www.youtube-nocookie.com/");
}

/* Troca o WebKitSettings da aba; devolve 1 se mudou. */
static int apply_site_media_policy(WebKitWebView *view, const char *uri) {
    const char *off = getenv("FLAME_NO_SITE_UA");   /* diagnóstico */
    int yt = uri_is_youtube(uri) && !(off && strcmp(off, "1") == 0);
    WebKitSettings *want = yt ? g_st_yt : g_st_main;
    if (webkit_web_view_get_settings(view) == want) return 0;
    webkit_web_view_set_settings(view, want);
    return 1;
}

/* zoom lembrado por site */
static void apply_site_zoom(Tab *t) {
    char *z = site_get("zoom", t->host);
    double v = z ? g_ascii_strtod(z, NULL) : 1.0;
    g_free(z);
    if (v < 0.25 || v > 5) v = 1.0;
    if (fabs(webkit_web_view_get_zoom_level(t->view) - v) > 0.001) webkit_web_view_set_zoom_level(t->view, v);
}

static void zoom_step(int dir) {
    static const double steps[] = {0.3, 0.5, 0.67, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2, 2.5, 3};
    Tab *t = cur_tab();
    if (!t || !t->view) return;
    double z = webkit_web_view_get_zoom_level(t->view), n = 1.0;
    if (dir > 0) { n = 3; for (size_t i = 0; i < G_N_ELEMENTS(steps); i++) if (steps[i] > z + 0.01) { n = steps[i]; break; } }
    else if (dir < 0) { n = 0.3; for (size_t i = G_N_ELEMENTS(steps); i-- > 0;) if (steps[i] < z - 0.01) { n = steps[i]; break; } }
    webkit_web_view_set_zoom_level(t->view, n);
    char b[32];
    g_ascii_formatd(b, sizeof(b), "%.2f", n);
    site_set("zoom", t->host, fabs(n - 1) < 0.001 ? NULL : b);
    snprintf(b, sizeof(b), "Zoom: %d%%", (int)lround(n * 100));
    set_toast(b);
}

typedef struct { WebKitWebView *view; char *uri; } Renav;
static void renav_run(Renav *rn);
static gboolean renav_cb(gpointer data) { renav_run(data); return G_SOURCE_REMOVE; }

static void on_load_changed(WebKitWebView *view, WebKitLoadEvent ev, gpointer data) {
    (void)data;
    int idx = find_tab_by_view(view);
    if (idx < 0) return;
    if (getenv("FLAME_DEBUG")) {
        fprintf(stderr, "[load %.3f] idx=%d ev=%d uri=%s\n", mono_ms() / 1000.0, idx, (int)ev,
                webkit_web_view_get_uri(view) ? webkit_web_view_get_uri(view) : "(null)");
        fflush(stderr);
    }
    Tab *t = &tabs[idx];
    if (ev == WEBKIT_LOAD_STARTED || ev == WEBKIT_LOAD_REDIRECTED) {
        t->loading = 1;
        t->discarded = 0;
        if (ev == WEBKIT_LOAD_STARTED) t->progress = 0;
        /* chegou ao YouTube (ou saiu dele) por link: refaz com o ajuste certo */
        const char *u = webkit_web_view_get_uri(view);
        if (u && apply_site_media_policy(view, u)) {
            Renav *rn = g_new0(Renav, 1);
            rn->view = g_object_ref(view);
            rn->uri = g_strdup(u);
            g_idle_add(renav_cb, rn);
        }
    } else if (ev == WEBKIT_LOAD_COMMITTED) {
        t->is_popup = 0;
        const char *u = webkit_web_view_get_uri(view);
        /* página de erro usa a URI que falhou; não vira histórico */
        int internal = t->no_history == 2;
        t->no_history = internal || !u || !strncmp(u, "about:", 6);
        /* pergunta feita pela página anterior não vale mais */
        if (!internal) prompt_forget(view);
        if (t->no_history != 0 && u && strncmp(u, "about:", 6)) tab_set_url(t, u);
        update_tab_from_view(idx);
        if (!t->no_history) hist_add(t->url, NULL);
        apply_site_zoom(t);
        /* páginas sem cor de fundo contam com branco; o tom escuro é só para o
         * intervalo antes do primeiro conteúdo */
        GdkRGBA white = { 1, 1, 1, 1 };
        webkit_web_view_set_background_color(view, &white);
    } else if (ev == WEBKIT_LOAD_FINISHED) {
        t->loading = 0;
        schedule_malloc_trim();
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
    if (!tabs[idx].no_history) hist_set_title(tabs[idx].url, webkit_web_view_get_title(tabs[idx].view));
    sync_chrome();
}

static gboolean spa_history_cb(gpointer v) {
    int idx = find_tab_by_view(v);
    if (idx >= 0) {
        const Tab *t = &tabs[idx];
        GPtrArray *h = hist_all();
        const char *last = h->len ? ((HistItem *)h->pdata[h->len - 1])->url : NULL;
        if (!t->loading && !t->no_history && g_strcmp0(last, t->url)) hist_add(t->url, t->title);
    }
    g_object_unref(v);
    return G_SOURCE_REMOVE;
}

static void on_uri_changed(GObject *obj, GParamSpec *pspec, gpointer data) {
    (void)pspec; (void)data;
    int idx = find_tab_by_view(WEBKIT_WEB_VIEW(obj));
    if (idx < 0) return;
    if (!tabs[idx].loading) {
        update_tab_from_view(idx);
        /* pushState em SPA não gera load-changed. Espera um pouco para separar
         * de uma carga normal, que só entra no histórico ao ser confirmada. */
        g_timeout_add(600, spa_history_cb, g_object_ref(obj));
    }
    if (idx == active_tab) sync_active_state();
    sync_chrome();
}

static void on_progress(GObject *obj, GParamSpec *pspec, gpointer data) {
    (void)pspec; (void)data;
    int idx = find_tab_by_view(WEBKIT_WEB_VIEW(obj));
    if (idx < 0) return;
    int p = (int)(webkit_web_view_get_estimated_load_progress(WEBKIT_WEB_VIEW(obj)) * 100);
    /* passos de 8%: evita dezenas de redesenhos por página */
    if (abs(p - tabs[idx].progress) < 8) return;
    tabs[idx].progress = p;
    if (tabs[idx].loading) sync_chrome();
}

static void on_favicon(GObject *obj, GParamSpec *pspec, gpointer data) {
    (void)pspec; (void)data;
    int idx = find_tab_by_view(WEBKIT_WEB_VIEW(obj));
    cairo_surface_t *sf = webkit_web_view_get_favicon(WEBKIT_WEB_VIEW(obj));
    if (idx < 0 || !sf || tabs[idx].no_history) return;
    icon_store(tabs[idx].host, sf);
    sync_chrome();
}

static void on_playing(GObject *obj, GParamSpec *pspec, gpointer data) {
    (void)pspec; (void)data;
    int idx = find_tab_by_view(WEBKIT_WEB_VIEW(obj));
    if (idx < 0) return;
    tabs[idx].playing = webkit_web_view_is_playing_audio(WEBKIT_WEB_VIEW(obj));
    sync_chrome();
}

/* window.open/target=_blank: a view nova precisa ser devolvida ao WebKit, já
 * ligada a quem abriu. Sem window.opener, login por popup (Google, Microsoft,
 * bancos) e "abrir em nova aba" com POST não funcionam. */
static WebKitWebView *on_create(WebKitWebView *view, WebKitNavigationAction *action, gpointer data) {
    (void)action; (void)data;
    int from = find_tab_by_view(view);
    if (from < 0 || n_tabs >= MAX_TABS) return NULL;
    int idx = insert_tab(from + 1);
    Tab *t = &tabs[idx];
    t->page = -1;
    t->fav = FAV_SITE;
    t->is_popup = 1;
    t->proc = tabs[find_tab_by_view(view)].proc;
    tab_set_title(t, "Abrindo…");
    attach_view(idx, view);
    activate_tab(idx);
    return tabs[idx].view;
}

static void on_view_close(WebKitWebView *view, gpointer data) {
    (void)data;
    int idx = find_tab_by_view(view);
    if (idx >= 0) close_tab(idx);
}

/* Processos de página: 1 em PC fraco (tudo compartilhado, menos RAM), 3 com
 * folga, para uma aba pesada não travar as outras. Escolhe o grupo com menos
 * abas vivas; devolve uma view dele, ou NULL para abrir processo novo. */
static WebKitWebView *pick_related(int *proc) {
    const char *e = getenv("FLAME_PROCS");
    int max = (e && *e) ? atoi(e) : cfg_int("processos", ram_mb() < 6000 || low_end() ? 1 : 3);
    if (max < 1) max = 1;
    if (max > 8) max = 8;
    int count[8] = {0};
    WebKitWebView *rep[8] = {0};
    for (int i = 0; i < n_tabs; i++) {
        if (!tabs[i].view || tabs[i].proc >= max) continue;
        count[tabs[i].proc]++;
        rep[tabs[i].proc] = tabs[i].view;
    }
    int best = 0;
    for (int k = 1; k < max; k++) if (count[k] < count[best]) best = k;
    *proc = best;
    return rep[best];
}

static void stack_add_widget(GtkWidget *w) {
    char stack_name[32];
    snprintf(stack_name, sizeof(stack_name), "w%p", (void *)w);
    gtk_stack_add_named(GTK_STACK(web_stack), w, stack_name);
}

/* Aba oculta continua tocando (música de fundo). FLAME_MUTE_HIDDEN=1 ou
 * mudo_oculta=1 volta ao comportamento antigo de calar tudo que não é visível. */
static void sync_mute(void) {
    int hide = feature_on("FLAME_MUTE_HIDDEN", "mudo_oculta", 0);
    for (int i = 0; i < n_tabs; i++)
        if (tabs[i].view) webkit_web_view_set_is_muted(tabs[i].view, tabs[i].muted || (hide && i != active_tab));
}

/* ---------- SmartShotter: integração com o gerenciador de abas ----------
 * Cada aba WebKit vira um GtkOverlay (webview + camada Cairo do SmartShotter).
 * O módulo não conhece índices: achamos a aba pelo ponteiro SmartTab. */
static int find_tab_by_smart(const SmartTab *st) {
    if (!st) return -1;
    for (int i = 0; i < n_tabs; i++)
        if (tabs[i].smart == st) return i;
    return -1;
}

static WebKitWebView *create_view_for_tab(Tab *t, WebKitWebView *opener) {
    setup_web_context();
    WebKitWebView *related = opener ? opener : pick_related(&t->proc);
    WebKitWebView *view = related
        ? g_object_new(WEBKIT_TYPE_WEB_VIEW, "related-view", related, "settings", g_st_main,
                       "user-content-manager", g_ucm, NULL)
        : g_object_new(WEBKIT_TYPE_WEB_VIEW, "web-context", web_ctx, "settings", g_st_main,
                       "user-content-manager", g_ucm, NULL);
    GdkRGBA bg = { 0x0b / 255.0, 0x0d / 255.0, 0x11 / 255.0, 1.0 };
    webkit_web_view_set_background_color(view, &bg);
    return view;
}

static int smart_hook_is_active(gpointer ud, SmartTab *st) {
    (void)ud;
    int idx = find_tab_by_smart(st);
    return idx >= 0 && idx == active_tab;
}

static int smart_hook_should_skip(gpointer ud, SmartTab *st) {
    (void)ud;
    int idx = find_tab_by_smart(st);
    if (idx < 0) return 1;
    Tab *t = &tabs[idx];
    if (editing || menu_open) return 1;
    if (t->view) {
        if (download_uses_view(t->view) || tab_must_run(t)) return 1;
        if (view_is_busy(t->view)) return 1;
    }
    return 0;
}

static GtkWidget *smart_hook_create_webview(gpointer ud, SmartTab *st) {
    (void)ud;
    int idx = find_tab_by_smart(st);
    if (idx < 0) return NULL;
    Tab *t = &tabs[idx];
    WebKitWebView *view = create_view_for_tab(t, NULL);
    wire_view(view);
    return GTK_WIDGET(view);
}

static void smart_hook_webview_created(gpointer ud, SmartTab *st, GtkWidget *widget) {
    (void)ud;
    int idx = find_tab_by_smart(st);
    if (idx < 0) return;
    Tab *t = &tabs[idx];
    WebKitWebView *view = WEBKIT_WEB_VIEW(widget);
    t->view = view;
    t->discarded = 0;
    t->suspended = 0;
    t->loading = 1;
    if (t->url) apply_site_media_policy(view, t->url);
    sync_mute();
}

static void smart_hook_webview_removed(gpointer ud, SmartTab *st, GtkWidget *widget) {
    (void)ud;
    int idx = find_tab_by_smart(st);
    if (idx < 0) return;
    Tab *t = &tabs[idx];
    WebKitWebView *view = WEBKIT_WEB_VIEW(widget);
    if (t->view == view) t->view = NULL;
    prompt_forget(view);
    find_forget_for_view(view);
    t->loading = 0;
    t->suspended = 0;
    t->playing = 0;
    t->progress = 0;
    t->discarded = 1;
    flame_diag_mark("smart-hibernou");
    if (idx == active_tab) {
        sync_active_state();
        sync_window_title();
    }
    sync_mute();
    sync_chrome();
    schedule_malloc_trim();
}

static void smart_hook_wake_finished(gpointer ud, SmartTab *st) {
    (void)ud;
    int idx = find_tab_by_smart(st);
    if (idx < 0) return;
    Tab *t = &tabs[idx];
    t->discarded = 0;
    t->loading = 0;
    if (idx == active_tab) {
        focus_webview();
        sync_active_state();
        sync_window_title();
    }
    sync_mute();
    sync_chrome();
}

static const SmartTabHooks *smart_hooks_for(void) {
    static SmartTabHooks hooks;
    hooks.user_data = NULL;
    hooks.web_context = web_ctx;
    hooks.is_active = smart_hook_is_active;
    hooks.should_skip = smart_hook_should_skip;
    hooks.create_webview = smart_hook_create_webview;
    hooks.on_webview_created = smart_hook_webview_created;
    hooks.on_webview_removed = smart_hook_webview_removed;
    hooks.on_wake_finished = smart_hook_wake_finished;
    return &hooks;
}

static void smart_attach_for_tab(Tab *t, WebKitWebView *view) {
    if (!t || !view) return;
    if (!t->overlay) {
        t->overlay = gtk_overlay_new();
        gtk_widget_set_hexpand(t->overlay, TRUE);
        gtk_widget_set_vexpand(t->overlay, TRUE);
        gtk_widget_show(t->overlay);
    }
    gtk_container_add(GTK_CONTAINER(t->overlay), GTK_WIDGET(view));
    gtk_widget_show(GTK_WIDGET(view));
    stack_add_widget(t->overlay);
    t->smart = smart_tab_create(t->overlay, GTK_WIDGET(view), smart_hooks_for());
    if (t->smart) smart_tab_reset_idle(t->smart);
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

/* Tocando som, em chamada ou capturando: nem suspende, nem descarta, nem congela. */
static int view_is_busy(WebKitWebView *v) {
    return webkit_web_view_is_playing_audio(v) ||
           webkit_web_view_get_camera_capture_state(v) != WEBKIT_MEDIA_CAPTURE_STATE_NONE ||
           webkit_web_view_get_microphone_capture_state(v) != WEBKIT_MEDIA_CAPTURE_STATE_NONE ||
           webkit_web_view_get_display_capture_state(v) != WEBKIT_MEDIA_CAPTURE_STATE_NONE;
}

/* Site autorizado a notificar (mensageiro, e-mail) precisa continuar rodando em
 * segundo plano: não adormece nem congela, senão as mensagens não chegam. */
static int tab_must_run(const Tab *t) {
    if (!t->view || !t->host) return 0;
    char *k = g_strdup_printf("notif@%s", t->host), *v = site_get("perm", k);
    int on = v && *v == '1';
    g_free(k); g_free(v);
    return on;
}

static void suspend_hidden_tabs(void) {
    if (getenv("FLAME_NO_TAB_SUSPEND")) return;
    const char *env = getenv("FLAME_SUSPEND_SECS");
    int secs = (env && *env) ? atoi(env) : 15;
    if (secs <= 0) return;
    gint64 now = g_get_monotonic_time();
    for (int i = 0; i < n_tabs; i++) {
        if (i == active_tab || !tabs[i].view || tabs[i].suspended) continue;
        if (tabs[i].hidden_since_us <= 0) continue;
        int s = sitejudge_suspend_secs(i, secs);
        if (now - tabs[i].hidden_since_us < (gint64)s * 1000000LL) continue;
        if (view_is_busy(tabs[i].view)) continue;
        set_tab_suspended(i, 1);
    }
}

/* ---------- carregar numa view ----------
 * uri NULL = voltar ao item atual do histórico restaurado (aba descartada). */
static GPtrArray *g_pending_loads = NULL;

static void renav_run(Renav *rn) {
    if (find_tab_by_view(rn->view) >= 0) {
        WebKitBackForwardListItem *it = rn->uri ? NULL :
            webkit_back_forward_list_get_current_item(webkit_web_view_get_back_forward_list(rn->view));
        if (it) webkit_web_view_go_to_back_forward_list_item(rn->view, it);
        else if (rn->uri) webkit_web_view_load_uri(rn->view, rn->uri);
    }
    g_object_unref(rn->view);
    g_free(rn->uri);
    g_free(rn);
}

static void flush_pending_loads(void) {
    if (!g_pending_loads) return;
    GPtrArray *a = g_pending_loads;
    g_pending_loads = NULL;
    for (guint i = 0; i < a->len; i++) renav_run(a->pdata[i]);
    g_ptr_array_free(a, TRUE);
}

static void view_load(WebKitWebView *v, const char *policy_uri, const char *uri) {
    apply_site_media_policy(v, policy_uri);
    Renav *rn = g_new0(Renav, 1);
    rn->view = g_object_ref(v);
    rn->uri = g_strdup(uri);
    if (adblock_ready()) { renav_run(rn); return; }
    if (!g_pending_loads) g_pending_loads = g_ptr_array_new();
    g_ptr_array_add(g_pending_loads, rn);
}

static void on_adblock_ready(int user_requested) {
    flush_pending_loads();
    if (user_requested) {
        set_toast("Bloqueador atualizado.");
        if (cur_view()) webkit_web_view_reload(cur_view());
        sync_chrome();
    }
}

/* ---------- ciclo de vida das abas ---------- */

/* Cria a WebKitWebView da aba. opener != NULL: popup, tem de ser related. */
static void attach_view(int idx, WebKitWebView *opener) {
    setup_web_context();
    Tab *t = &tabs[idx];
    t->view = create_view_for_tab(t, opener);
    wire_view(t->view);
    if (t->ntp) {
        GtkWidget *n = t->ntp;
        t->ntp = NULL;
        gtk_widget_destroy(n);
    }
    t->discarded = 0;
    t->suspended = 0;
    smart_attach_for_tab(t, t->view);
}

static void ensure_webview_for_tab(int idx, const char *uri) {
    if (idx < 0 || idx >= n_tabs) return;
    Tab *t = &tabs[idx];
    if (t->smart) {
        int st = smart_tab_state(t->smart);
        if (!t->view) {
            if (uri && *uri) tab_set_url(t, uri);
            if (st == SMART_TAB_SMART_HIBERNATED) smart_tab_wake_up_to(t->smart, uri);
            else if (st == SMART_TAB_SNAPSHOTTING) smart_tab_reset_idle(t->smart);
            if (idx == active_tab) gtk_stack_set_visible_child(GTK_STACK(web_stack), tab_widget(t));
            t->discarded = 0;
            sync_mute();
            sync_active_state();
            sync_chrome();
            return;
        }
        if (st == SMART_TAB_SNAPSHOTTING) smart_tab_reset_idle(t->smart);
        if (uri && *uri) {
            tab_set_url(t, uri);
            view_load(t->view, uri, uri);
        }
        if (idx == active_tab && gtk_stack_get_visible_child(GTK_STACK(web_stack)) != tab_widget(t))
            gtk_stack_set_visible_child(GTK_STACK(web_stack), tab_widget(t));
        return;
    }
    if (t->view) {
        if (uri && *uri) view_load(t->view, uri, uri);
        return;
    }
    int fresh = uri && *uri && g_strcmp0(uri, t->url) != 0;
    if (uri && *uri) tab_set_url(t, uri);
    attach_view(idx, NULL);
    t->loading = 1;
    if (idx == active_tab) gtk_stack_set_visible_child(GTK_STACK(web_stack), tab_widget(t));
    if (t->state && !fresh) {
        webkit_web_view_restore_session_state(t->view, t->state);
        view_load(t->view, t->url, NULL);
    } else if (t->url && *t->url) {
        view_load(t->view, t->url, t->url);
    }
    if (t->state) { webkit_web_view_session_state_unref(t->state); t->state = NULL; }
    sync_mute();
    sync_active_state();
    sync_chrome();
}

/* abre espaço em pos e devolve o índice da aba zerada */
static int insert_tab(int pos) {
    if (pos < 0 || pos > n_tabs) pos = n_tabs;
    memmove(&tabs[pos + 1], &tabs[pos], (size_t)(n_tabs - pos) * sizeof(Tab));
    memset(&tabs[pos], 0, sizeof(Tab));
    tabs[pos].hidden_since_us = g_get_monotonic_time();
    n_tabs++;
    if (n_tabs > 1 && pos <= active_tab) active_tab++;
    return pos;
}

/* Torna idx a aba visível, criando/restaurando a view se preciso. */
static void show_tab(int idx) {
    int prev = active_tab;
    active_tab = idx;
    if (prev != idx && prev >= 0 && prev < n_tabs && tabs[prev].smart) {
        smart_tab_reset_idle(tabs[prev].smart);
        smart_tab_notify_hidden(tabs[prev].smart);
    }
    Tab *t = &tabs[idx];
    if (t->smart) {
        smart_tab_reset_idle(t->smart);
        smart_tab_notify_visible(t->smart);
    }
    t->hidden_since_us = 0;
    set_tab_suspended(idx, 0);
    menu_open = 0;
    tab_ensure = 1;
    if (!t->view && !t->ntp) {
        if (t->page == PAGE_NEWTAB || !t->url || !*t->url) {
            t->ntp = create_ntp_widget();
            stack_add_widget(t->ntp);
        } else {
            ensure_webview_for_tab(idx, NULL);
        }
    }
    gtk_stack_set_visible_child(GTK_STACK(web_stack), tab_widget(t));
    omnibox_close();
    find_close();
    prompt_sync();
    status_show(NULL);
    focus_webview();
    sync_mute();
    sync_active_state();
    sync_window_title();
    bg_timer_arm();
    session_dirty();
    sync_chrome();
}

static void activate_tab(int idx) {
    if (idx < 0 || idx >= n_tabs) return;
    if (idx == active_tab && tab_widget(&tabs[idx]) &&
        gtk_stack_get_visible_child(GTK_STACK(web_stack)) == tab_widget(&tabs[idx])) {
        tab_ensure = 1;
        if (tabs[idx].smart && smart_tab_state(tabs[idx].smart) == SMART_TAB_SMART_HIBERNATED)
            ensure_webview_for_tab(idx, NULL);
        else if (tabs[idx].smart)
            smart_tab_reset_idle(tabs[idx].smart);
        omnibox_close();
        focus_webview();
        sync_chrome();
        return;
    }
    if (idx != active_tab && active_tab >= 0 && active_tab < n_tabs)
        tabs[active_tab].hidden_since_us = g_get_monotonic_time();
    show_tab(idx);
}

/* Aba "dormindo": só título e URL, sem view. Usada na sessão restaurada. */
static int add_sleeping_tab(int pos, const char *uri, const char *title) {
    if (n_tabs >= MAX_TABS) return -1;
    int idx = insert_tab(pos);
    Tab *t = &tabs[idx];
    tab_set_url(t, uri);
    if (title && *title) tab_set_title(t, title);
    else tab_title_from_uri(t);
    t->discarded = 1;
    return idx;
}

static int open_tab_at(int pos, const char *uri, int switch_to) {
    if (!web_stack) return -1;
    if (n_tabs >= MAX_TABS) { set_toast("Limite de abas atingido."); return -1; }
    int ntp = is_ntp_uri(uri);
    int idx = insert_tab(pos);
    Tab *t = &tabs[idx];
    tab_set_url(t, ntp ? ntp_uri : uri);
    if (ntp) tab_set_title(t, "Nova aba");
    else tab_title_from_uri(t);
    if (switch_to || n_tabs == 1) activate_tab(idx);
    else {
        if (!ntp) ensure_webview_for_tab(idx, uri);
        bg_timer_arm();
        session_dirty();
        sync_chrome();
    }
    return idx;
}

static void new_tab_with_uri(const char *uri, int switch_to) { open_tab_at(n_tabs, uri, switch_to); }

/* aba ao lado da atual (links, "abrir em nova aba") */
static void open_beside(const char *uri, int switch_to) { open_tab_at(active_tab + 1, uri, switch_to); }

/* pilha de abas fechadas (Ctrl+Shift+T) */
#define CLOSED_MAX 25
static struct { char *url, *title; WebKitWebViewSessionState *state; int pos; } g_closed[CLOSED_MAX];
static int g_closed_n = 0;

static void closed_drop(int i) {
    g_free(g_closed[i].url);
    g_free(g_closed[i].title);
    if (g_closed[i].state) webkit_web_view_session_state_unref(g_closed[i].state);
    memmove(&g_closed[i], &g_closed[i + 1], (size_t)(g_closed_n - i - 1) * sizeof(g_closed[0]));
    g_closed_n--;
}

static void reopen_closed(void) {
    if (!g_closed_n) { set_toast("Nenhuma aba fechada para reabrir."); return; }
    int k = g_closed_n - 1;
    int idx = add_sleeping_tab(g_closed[k].pos, g_closed[k].url, g_closed[k].title);
    if (idx < 0) return;
    tabs[idx].state = g_closed[k].state;
    g_closed[k].state = NULL;
    closed_drop(k);
    activate_tab(idx);
}

static void close_tab(int idx) {
    if (idx < 0 || idx >= n_tabs) return;
    flame_diag_mark("fechou-aba");
    Tab old = tabs[idx];
    if (old.page != PAGE_NEWTAB && old.url && *old.url && strncmp(old.url, "about:", 6)) {
        if (g_closed_n == CLOSED_MAX) closed_drop(0);
        g_closed[g_closed_n].url = g_strdup(old.url);
        g_closed[g_closed_n].title = g_strdup(old.title);
        g_closed[g_closed_n].state = old.view ? webkit_web_view_get_session_state(old.view)
                                              : (old.state ? webkit_web_view_session_state_ref(old.state) : NULL);
        g_closed[g_closed_n++].pos = idx;
    }
    int was_active = idx == active_tab;
    memmove(&tabs[idx], &tabs[idx + 1], (size_t)(n_tabs - idx - 1) * sizeof(Tab));
    n_tabs--;
    memset(&tabs[n_tabs], 0, sizeof(Tab));
    if (active_tab > idx || active_tab >= n_tabs) active_tab--;
    if (old.view || old.smart) {
        if (was_active) find_forget();
        if (old.view) prompt_forget(old.view);
    }
    if (old.smart) {
        smart_tab_destroy(old.smart);
        old.smart = NULL;
    }
    if (old.overlay) {
        gtk_widget_destroy(old.overlay);
        old.overlay = NULL;
        old.view = NULL;
        schedule_malloc_trim();
    } else if (old.view) {
        gtk_widget_destroy(GTK_WIDGET(old.view));
        old.view = NULL;
        schedule_malloc_trim();
    }
    if (old.ntp) gtk_widget_destroy(old.ntp);
    old.view = NULL;
    tab_free_data(&old);
    hover_type = HIT_NONE;
    if (n_tabs == 0) { active_tab = 0; new_tab_with_uri(NULL, 1); return; }
    if (was_active) show_tab(active_tab);
    else { session_dirty(); sync_chrome(); }
}

static void move_tab(int from, int to) {
    if (from == to || from < 0 || to < 0 || from >= n_tabs || to >= n_tabs) return;
    Tab t = tabs[from];
    if (from < to) memmove(&tabs[from], &tabs[from + 1], (size_t)(to - from) * sizeof(Tab));
    else memmove(&tabs[to + 1], &tabs[to], (size_t)(from - to) * sizeof(Tab));
    tabs[to] = t;
    if (active_tab == from) active_tab = to;
    else if (from < active_tab && to >= active_tab) active_tab--;
    else if (from > active_tab && to <= active_tab) active_tab++;
    session_dirty();
    sync_chrome();
}

/* ---------- descarte de abas ocultas ----------
 * A view é destruída e a aba guarda título, URL e histórico de voltar/avançar;
 * volta ao ser ativada. Não descarta: som/câmera, download em curso na aba e
 * página com formulário preenchido (perguntado à própria página). */
static const char DIRTY_JS[] =
    "(function(){var i,e=document.querySelectorAll('input,textarea');"
    "for(i=0;i<e.length&&i<800;i++){var x=e[i];"
    "if(/^(hidden|submit|button|checkbox|radio|image|range|color)$/.test(x.type))continue;"
    "if(x.type==='file'){if(x.files&&x.files.length)return 1;continue;}"
    "if(x.value&&x.value!==x.defaultValue)return 1;}"
    "e=document.querySelectorAll('[contenteditable=\"\"],[contenteditable=true]');"
    "for(i=0;i<e.length;i++)if(e[i].textContent.trim())return 1;return 0;})()";

static void discard_tab(int idx) {
    Tab *t = &tabs[idx];
    if (!t->view || idx == active_tab) return;
    if (getenv("FLAME_DEBUG")) {
        fprintf(stderr, "[discard] idx=%d url=%s\n", idx, t->url);
        fflush(stderr);
    }
    flame_diag_mark("descartou-aba");
    WebKitWebView *v = t->view;
    if (t->state) webkit_web_view_session_state_unref(t->state);
    t->state = webkit_web_view_get_session_state(v);
    prompt_forget(v);
    t->view = NULL;
    t->discarded = 1;
    t->loading = t->suspended = t->playing = 0;
    if (t->smart) {
        smart_tab_destroy(t->smart);
        t->smart = NULL;
    }
    if (t->overlay) {
        gtk_widget_destroy(t->overlay);
        t->overlay = NULL;
    } else {
        gtk_widget_destroy(GTK_WIDGET(v));
    }
    schedule_malloc_trim();
    sync_chrome();
}

static void discard_check_cb(GObject *obj, GAsyncResult *res, gpointer data) {
    (void)data;
    JSCValue *v = webkit_web_view_evaluate_javascript_finish(WEBKIT_WEB_VIEW(obj), res, NULL);
    int dirty = v && jsc_value_is_number(v) && jsc_value_to_int32(v) != 0;
    if (v) g_object_unref(v);
    int idx = find_tab_by_view(WEBKIT_WEB_VIEW(obj));
    if (idx < 0 || idx == active_tab || view_is_busy(tabs[idx].view)) return;
    if (dirty) tabs[idx].keep_until_us = g_get_monotonic_time() + 300 * G_USEC_PER_SEC;
    else discard_tab(idx);
}

static int discard_secs(void) {
    const char *env = getenv("FLAME_DISCARD_SECS");
    if (env && *env) return atoi(env);
    return cfg_int("descartar_seg", low_end() ? 120 : 300);
}

static void discard_hidden_tabs(void) {
    int base = discard_secs();
    if (base <= 0) return;
    /* pouca RAM livre no sistema: não espera o prazo normal */
    long avail = mem_available_mb();
    if (avail >= 0 && avail < ram_mb() / 8 && base > 20) base = 20;
    gint64 now = g_get_monotonic_time();
    for (int i = 0; i < n_tabs; i++) {
        Tab *t = &tabs[i];
        if (i == active_tab || !t->view || t->hidden_since_us <= 0 || t->no_history) continue;
        if (t->smart && smart_tab_state(t->smart) == SMART_TAB_WAKING_UP) continue;
        int secs = sitejudge_discard_secs(i, base);
        if (now - t->hidden_since_us < (gint64)secs * G_USEC_PER_SEC || now < t->keep_until_us) continue;
        if (view_is_busy(t->view) || download_uses_view(t->view) || tab_must_run(t)) continue;
        t->keep_until_us = now + 60 * G_USEC_PER_SEC;   /* página travada não responde: não insistir */
        webkit_web_view_evaluate_javascript(t->view, DIRTY_JS, -1, NULL, NULL, NULL, discard_check_cb, NULL);
    }
}

/* Um único timer, e só enquanto existir view oculta: com uma aba aberta o
 * processo da UI não acorda para nada. */
static guint g_bg_timer = 0;
static gboolean bg_timer_cb(gpointer data) {
    (void)data;
    g_bg_timer = 0;
    /* SiteJudge: amostra de /proc uma vez por ciclo do timer que já existe
     * (sem thread e sem poll próprio) e alimenta o estado de cada aba. */
    if (sitejudge_enabled()) {
        for (int i = 0; i < n_tabs; i++) {
            Tab *t = &tabs[i];
            int hidden = (i != active_tab);
            int busy = t->view ? (view_is_busy(t->view) || tab_must_run(t)) : 0;
            sitejudge_tab_state(i, t->view != NULL, hidden, busy, t->discarded);
        }
        sitejudge_tick();
    }
    suspend_hidden_tabs();
    discard_hidden_tabs();
    smart_coordinator_tick();
    int live = 0, awake = 0;
    for (int i = 0; i < n_tabs; i++) {
        if (i == active_tab || !tabs[i].view) continue;
        live++;
        if (!tabs[i].suspended) awake++;
    }
    int secs = discard_secs();
    if (live) g_bg_timer = g_timeout_add_seconds(awake || (secs > 0 && secs < 60) ? 5 : 30, bg_timer_cb, NULL);
    return G_SOURCE_REMOVE;
}
static void bg_timer_arm(void) {
    if (g_bg_timer) g_source_remove(g_bg_timer);
    g_bg_timer = g_timeout_add_seconds(5, bg_timer_cb, NULL);
}

/* ---------- sessão ---------- */
static guint g_session_timer = 0;
static int g_isolated = 0, g_session_on = 0;

static void session_write(void) {
    if (!g_session_on) return;
    GString *o = g_string_new(NULL);
    for (int i = 0; i < n_tabs; i++) {
        const Tab *t = &tabs[i];
        if (t->page == PAGE_NEWTAB || !t->url || !*t->url || !strncmp(t->url, "about:", 6)) continue;
        char *ti = g_strdup(t->title);
        g_string_append_printf(o, "%d\t%s\t%s\n", i == active_tab, t->url, g_strdelimit(ti, "\t\n\r", ' '));
        g_free(ti);
    }
    session_save(o->str);
    g_string_free(o, TRUE);
}
static gboolean session_cb(gpointer d) { (void)d; g_session_timer = 0; session_write(); return G_SOURCE_REMOVE; }
static void session_dirty(void) {
    if (g_session_on && !g_session_timer) g_session_timer = g_timeout_add_seconds(2, session_cb, NULL);
}

/* recria as abas da última vez como "dormindo"; devolve a que estava ativa */
static int session_restore(void) {
    char *txt = session_load();
    int act = -1;
    if (!txt) return -1;
    char **v = g_strsplit(txt, "\n", -1);
    for (int i = 0; v[i]; i++) {
        char **f = g_strsplit(v[i], "\t", 3);
        if (f[0] && f[1] && f[2] && *f[1]) {
            int idx = add_sleeping_tab(n_tabs, f[1], f[2]);
            if (idx >= 0 && (f[0][0] == '1' || act < 0)) act = idx;
        }
        g_strfreev(f);
    }
    g_strfreev(v);
    g_free(txt);
    return act;
}

/* ---------- endereço ou busca ---------- */
static const struct { const char *id, *name, *url; } ENGINES[] = {
    {"duckduckgo", "DuckDuckGo", "https://duckduckgo.com/?q=%s"},
    {"google", "Google", "https://www.google.com/search?q=%s"},
    {"bing", "Bing", "https://www.bing.com/search?q=%s"},
    {"brave", "Brave Search", "https://search.brave.com/search?q=%s"},
    {"startpage", "Startpage", "https://www.startpage.com/do/search?q=%s"},
};

/* settings.ini: buscador=<id acima> ou uma URL própria contendo %s */
static char *search_url(const char *q) {
    char *id = cfg_str("buscador", "duckduckgo");
    const char *tpl = ENGINES[0].url;
    if (strstr(id, "://") && strstr(id, "%s")) tpl = id;
    else for (size_t i = 0; i < G_N_ELEMENTS(ENGINES); i++) if (!strcmp(id, ENGINES[i].id)) tpl = ENGINES[i].url;
    char *esc = g_uri_escape_string(q, NULL, FALSE);
    const char *mark = strstr(tpl, "%s");
    char *r = g_strdup_printf("%.*s%s%s", (int)(mark - tpl), tpl, esc, mark + 2);
    g_free(esc);
    g_free(id);
    return r;
}

static int host_is_local(const char *h) {
    int a, b;
    if (!strncmp(h, "localhost", 9) && (!h[9] || strchr(":/?#", h[9]))) return 1;
    if (sscanf(h, "%d.%d.", &a, &b) == 2)
        return a == 127 || a == 10 || (a == 192 && b == 168) || (a == 172 && b >= 16 && b <= 31);
    size_t n = strcspn(h, ":/?#");
    return n > 6 && !strncmp(h + n - 6, ".local", 6);
}

/* NULL se vazio. Resultado: URL absoluta pronta para carregar. */
static char *resolve_input(const char *in) {
    char *s = g_strstrip(g_strdup(in));
    char *r = NULL;
    if (!*s) { g_free(s); return NULL; }
    if (*s == '?') r = search_url(g_strstrip(s + 1));
    else if (strstr(s, "://") && g_ascii_isalpha(*s) && !strpbrk(s, " \t")) r = g_strdup(s);
    else if (!strncmp(s, "about:", 6) || !strncmp(s, "data:", 5) || !strncmp(s, "mailto:", 7) || !strncmp(s, "magnet:", 7)) r = g_strdup(s);
    else if (*s == '/' || !strncmp(s, "~/", 2)) {
        char *p = *s == '~' ? g_build_filename(g_get_home_dir(), s + 2, NULL) : g_strdup(s);
        if (access(p, R_OK) == 0) r = g_filename_to_uri(p, NULL, NULL);
        g_free(p);
    } else if (!strpbrk(s, " \t")) {
        /* domínio: rótulos válidos com ponto, ou host local/porta */
        size_t n = strcspn(s, ":/?#");
        int ok = n > 0 && s[0] != '.' && s[n - 1] != '.' && s[0] != '-', dot = 0;
        for (size_t i = 0; i < n && ok; i++) {
            unsigned char c = (unsigned char)s[i];
            if (c == '.') dot = 1;
            else if (!(g_ascii_isalnum(c) || c == '-' || c == '_' || c >= 0x80)) ok = 0;
        }
        int port = s[n] == ':' && g_ascii_isdigit(s[n + 1]);
        if (ok && (dot || port || host_is_local(s)))
            r = g_strdup_printf("%s%s", host_is_local(s) || (port && !dot) ? "http://" : "https://", s);
    }
    if (!r) r = search_url(s);
    g_free(s);
    return r;
}

static void navigate_active(const char *uri) {
    if (n_tabs <= 0 || !uri || !*uri) return;
    ensure_webview_for_tab(active_tab, uri);
    focus_webview();
}

static void reload_active(void) {
    Tab *t = cur_tab();
    if (!t) return;
    if (t->view) {
        if (t->loading) webkit_web_view_stop_loading(t->view);
        else webkit_web_view_reload(t->view);
    } else if (t->page != PAGE_NEWTAB) {
        ensure_webview_for_tab(active_tab, NULL);
    }
    focus_webview();
    sync_active_state();
    sync_chrome();
}

static void go_history(int dir) {
    WebKitWebView *v = cur_view();
    if (!v) return;
    if (dir < 0 && webkit_web_view_can_go_back(v)) webkit_web_view_go_back(v);
    else if (dir > 0 && webkit_web_view_can_go_forward(v)) webkit_web_view_go_forward(v);
}

/* ---------- omnibox: GtkEntry sobre a caixa desenhada + sugestões ----------
 * O GtkEntry dá cursor, seleção, área de transferência, acentos (teclas mortas)
 * e IME; a chrome continua desenhando a moldura. */
static GtkWidget *omni_entry = NULL, *sug_area = NULL;
enum { SUG_GO, SUG_SEARCH, SUG_TAB, SUG_BM, SUG_HIST };
typedef struct { int type, tab; char *url, *title; double score; } Sug;
#define SUG_MAX 8
#define SUG_ROW 32
static Sug g_sug[SUG_MAX];
static int g_sug_n = 0, g_sug_sel = 0, g_sug_block = 0;
static size_t g_omni_len = 0;
static char *g_inline = NULL;      /* texto completo a aplicar no idle */

static void sug_clear(void) {
    for (int i = 0; i < g_sug_n; i++) { g_free(g_sug[i].url); g_free(g_sug[i].title); }
    memset(g_sug, 0, sizeof(g_sug));
    g_sug_n = g_sug_sel = 0;
}

static void sug_push(int type, const char *url, const char *title, int tab, double score) {
    for (int i = 0; i < g_sug_n; i++) if (!strcmp(g_sug[i].url, url)) return;
    int at = g_sug_n;
    /* a 1ª linha é a ação do Enter; o resto fica por pontuação */
    while (at > 1 && g_sug[at - 1].score < score) at--;
    if (at >= SUG_MAX) return;
    if (g_sug_n == SUG_MAX) { g_sug_n--; g_free(g_sug[g_sug_n].url); g_free(g_sug[g_sug_n].title); }
    memmove(&g_sug[at + 1], &g_sug[at], (size_t)(g_sug_n - at) * sizeof(Sug));
    g_sug[at] = (Sug){type, tab, g_strdup(url), g_strdup(title), score};
    g_sug_n++;
}

static const char *skip_scheme(const char *u) {
    const char *p = strstr(u, "://");
    p = p ? p + 3 : u;
    return !strncmp(p, "www.", 4) ? p + 4 : p;
}

static void omnibox_close(void) {
    if (!editing) return;
    editing = 0;
    g_clear_pointer(&g_inline, g_free);
    gtk_widget_hide(omni_entry);
    gtk_widget_hide(sug_area);
    sug_clear();
    sync_chrome_visibility();
    sync_chrome();
}

static void focus_omnibox(void) {
    Tab *t = cur_tab();
    editing = 1;
    menu_open = 0;
    sync_chrome_visibility();
    g_sug_block = 1;
    gtk_entry_set_text(GTK_ENTRY(omni_entry), t && t->page != PAGE_NEWTAB && t->url ? t->url : "");
    g_sug_block = 0;
    g_omni_len = strlen(gtk_entry_get_text(GTK_ENTRY(omni_entry)));
    gtk_widget_show(omni_entry);
    gtk_widget_grab_focus(omni_entry);     /* já seleciona tudo */
    sync_chrome();
}

static int token_match(char **tok, const char *fold) {
    for (int i = 0; tok[i]; i++) if (*tok[i] && !strstr(fold, tok[i])) return 0;
    return 1;
}

static gboolean inline_idle_cb(gpointer d) {
    (void)d;
    if (!editing || !g_inline) return G_SOURCE_REMOVE;
    int typed = gtk_entry_get_text_length(GTK_ENTRY(omni_entry));
    size_t typed_len = g_omni_len;
    g_sug_block = 1;
    gtk_entry_set_text(GTK_ENTRY(omni_entry), g_inline);
    g_sug_block = 0;
    g_omni_len = typed_len;    /* apagar o trecho completado não é "crescer" */
    gtk_editable_select_region(GTK_EDITABLE(omni_entry), -1, typed);
    g_clear_pointer(&g_inline, g_free);
    return G_SOURCE_REMOVE;
}

static void sug_build(const char *text, int growing) {
    sug_clear();
    g_clear_pointer(&g_inline, g_free);
    char *trim = g_strstrip(g_strdup(text));
    if (!*trim) { g_free(trim); gtk_widget_hide(sug_area); return; }
    char *fold = text_fold(trim);
    char **tok = g_strsplit(fold, " ", -1);
    char *go = resolve_input(trim);
    char *se = search_url(trim);
    int is_search = !strcmp(go, se);
    sug_push(is_search ? SUG_SEARCH : SUG_GO, go, trim, -1, 1e9);

    for (int i = 0; i < n_tabs; i++) {
        if (i == active_tab || tabs[i].page == PAGE_NEWTAB || !tabs[i].url) continue;
        char *j = g_strconcat(tabs[i].title, " ", tabs[i].url, NULL), *f = text_fold(j);
        if (token_match(tok, f)) sug_push(SUG_TAB, tabs[i].url, tabs[i].title, i, 70);
        g_free(j); g_free(f);
    }
    GPtrArray *a = bm_all();
    const char *best = NULL;
    double best_score = 0;
    size_t fl = strlen(fold);
    for (guint i = 0; i < a->len; i++) {
        Bookmark *b = a->pdata[i];
        char *j = g_strconcat(b->title, " ", b->url, NULL), *f = text_fold(j);
        if (token_match(tok, f)) {
            int pre = !strncmp(skip_scheme(b->url), fold, fl);
            sug_push(SUG_BM, b->url, b->title, -1, 40 + (pre ? 60 : 0));
            if (pre && best_score < 50) { best = b->url; best_score = 50; }
        }
        g_free(j); g_free(f);
    }
    a = hist_all();
    gint64 now = time(NULL);
    for (guint i = a->len; i-- > 0;) {
        HistItem *h = a->pdata[i];
        if (!token_match(tok, h->fold)) continue;
        double days = (double)(now - h->when) / 86400.0;
        double sc = (h->visits > 40 ? 40 : h->visits) + 25.0 / (1 + (days < 0 ? 0 : days));
        int pre = !strncmp(skip_scheme(h->url), fold, fl);
        if (pre) sc += 60;
        if (g_sug_n == SUG_MAX && sc <= g_sug[SUG_MAX - 1].score) continue;
        sug_push(SUG_HIST, h->url, *h->title ? h->title : h->url, -1, sc);
        if (pre && sc > best_score) { best = h->url; best_score = sc; }
    }
    /* completa o domínio já visitado: "gith" + Enter abre github.com */
    if (best && growing && fl >= 2 && !strpbrk(trim, " /:?") && !strcmp(trim, fold)) {
        const char *b = skip_scheme(best);
        size_t hl = strcspn(b, "/?#");
        if (hl > fl) {
            g_inline = g_strndup(b, hl);
            char *full = g_strdup_printf("%.*s/", (int)(b + hl - best), best);
            g_free(g_sug[0].url); g_free(g_sug[0].title);
            g_sug[0].type = SUG_GO;
            g_sug[0].url = full;
            g_sug[0].title = g_strdup(g_inline);
            if (g_sug_n == SUG_MAX) g_sug[SUG_MAX - 1].score = -1;
            sug_push(SUG_SEARCH, se, trim, -1, 65);
            g_idle_add_full(G_PRIORITY_HIGH, inline_idle_cb, NULL, NULL);
        }
    } else if (!is_search) sug_push(SUG_SEARCH, se, trim, -1, 30);
    g_free(go); g_free(se); g_free(fold); g_strfreev(tok); g_free(trim);
    gtk_widget_show(sug_area);
    gtk_widget_queue_resize(sug_area);
    gtk_widget_queue_draw(sug_area);
}

static void on_omni_changed(GtkEditable *e, gpointer d) {
    (void)d;
    const char *t = gtk_entry_get_text(GTK_ENTRY(e));
    size_t n = strlen(t);
    int growing = n > g_omni_len || g_sug_n == 0;
    g_omni_len = n;
    if (g_sug_block || !editing) return;
    sug_build(t, growing);
}

static void sug_select(int i) {
    if (!g_sug_n) return;
    g_sug_sel = (i + g_sug_n) % g_sug_n;
    g_sug_block = 1;
    const Sug *g = &g_sug[g_sug_sel];
    gtk_entry_set_text(GTK_ENTRY(omni_entry), g->type == SUG_SEARCH ? g->title : g->url);
    gtk_editable_set_position(GTK_EDITABLE(omni_entry), -1);
    g_sug_block = 0;
    gtk_widget_queue_draw(sug_area);
}

static void omnibox_accept(int new_tab, int background) {
    char *uri = NULL;
    int tab = -1;
    if (g_sug_n && gtk_widget_get_visible(sug_area)) {
        uri = g_strdup(g_sug[g_sug_sel].url);
        if (g_sug[g_sug_sel].type == SUG_TAB) tab = g_sug[g_sug_sel].tab;
    } else uri = resolve_input(gtk_entry_get_text(GTK_ENTRY(omni_entry)));
    if (!background) omnibox_close();
    if (!uri) { focus_webview(); return; }
    if (tab >= 0 && tab < n_tabs && !g_strcmp0(tabs[tab].url, uri) && !new_tab) activate_tab(tab);
    else if (new_tab) open_beside(uri, !background);
    else navigate_active(uri);
    g_free(uri);
}

static gboolean on_omni_key(GtkWidget *w, GdkEventKey *ev, gpointer d) {
    (void)w; (void)d;
    switch (ev->keyval) {
        case GDK_KEY_Escape: omnibox_close(); focus_webview(); return TRUE;
        case GDK_KEY_Return: case GDK_KEY_KP_Enter:
            omnibox_accept((ev->state & GDK_MOD1_MASK) != 0, 0);
            return TRUE;
        case GDK_KEY_Down: if (g_sug_n) sug_select(g_sug_sel + 1); return TRUE;
        case GDK_KEY_Up:   if (g_sug_n) sug_select(g_sug_sel - 1); return TRUE;
        case GDK_KEY_Tab:  gtk_editable_set_position(GTK_EDITABLE(omni_entry), -1); return TRUE;
        case GDK_KEY_Delete:
            /* Shift+Delete esquece a sugestão do histórico */
            if ((ev->state & GDK_SHIFT_MASK) && g_sug_n && g_sug[g_sug_sel].type == SUG_HIST) {
                hist_remove(g_sug[g_sug_sel].url);
                omnibox_close();
                focus_omnibox();
                return TRUE;
            }
            return FALSE;
        default: return FALSE;
    }
}

static gboolean on_omni_focus_out(GtkWidget *w, GdkEventFocus *ev, gpointer d) {
    (void)ev; (void)d;
    /* perder o foco da janela inteira não cancela a digitação */
    if (gtk_window_get_focus(GTK_WINDOW(main_window)) != w) omnibox_close();
    return FALSE;
}

static gboolean on_sug_draw(GtkWidget *w, cairo_t *cr, gpointer d) {
    (void)d;
    int W = gtk_widget_get_allocated_width(w), H = gtk_widget_get_allocated_height(w);
    cairo_set_source_rgb(cr, 0x15 / 255.0, 0x19 / 255.0, 0x1f / 255.0);
    cairo_paint(cr);
    cairo_set_source_rgba(cr, 1, 1, 1, 0.12);
    cairo_set_line_width(cr, 1);
    cairo_rectangle(cr, 0.5, 0.5, W - 1, H - 1);
    cairo_stroke(cr);
    for (int i = 0; i < g_sug_n; i++) {
        const Sug *g = &g_sug[i];
        double y = 6 + i * SUG_ROW, cy = y + SUG_ROW / 2.0;
        if (i == g_sug_sel) fill_rrect(cr, 6, y, W - 12, SUG_ROW, 7, rgba(1, 1, 1, 0.10));
        if (g->type == SUG_SEARCH) {
            stroke_setup(cr, rgba(0.74, 0.78, 0.84, 0.9), 1.6);
            ic_search(cr, 24, cy, 14);
        } else {
            char *h = uri_host(g->url);
            draw_site_icon(cr, h, pick_fav(g->url), 24, cy, 15);
            g_free(h);
        }
        const char *tag = g->type == SUG_SEARCH ? "Pesquisar" : g->type == SUG_GO ? "Abrir"
                        : g->type == SUG_TAB ? "Ir para a aba" : g->type == SUG_BM ? "Favorito" : "";
        int gw = 0;
        if (*tag) {
            text_size(cr, tag, 10.5, 400, 0, &gw, NULL);
            draw_text_left_cy(cr, tag, 10.5, 400, rgba(0.58, 0.63, 0.70, 0.9), W - 18 - gw, cy, 0, 0);
        }
        double room = W - 42 - 24 - gw;
        int tw = 0;
        text_size(cr, g->title, 12.5, 500, 0, &tw, NULL);
        if (tw > room * 0.6 && g->type > SUG_SEARCH) tw = (int)(room * 0.6);
        if (tw > room) tw = (int)room;
        draw_text_left_cy(cr, g->title, 12.5, 500, rgba(0.94, 0.95, 0.97, 0.96), 42, cy, tw + 2, 0);
        if (g->type > SUG_SEARCH && room - tw > 60)
            draw_text_left_cy(cr, skip_scheme(g->url), 11, 400, rgba(0.58, 0.63, 0.70, 0.9), 42 + tw + 12, cy, room - tw - 14, 0);
    }
    return TRUE;
}

static gboolean on_sug_event(GtkWidget *w, GdkEvent *ev, gpointer d) {
    (void)d;
    double y = 0;
    if (ev->type == GDK_MOTION_NOTIFY) y = ev->motion.y;
    else if (ev->type == GDK_BUTTON_PRESS) y = ev->button.y;
    else return FALSE;
    int i = (int)((y - 6) / SUG_ROW);
    if (y < 6 || i >= g_sug_n) return TRUE;
    if (i != g_sug_sel) { g_sug_sel = i; gtk_widget_queue_draw(w); }
    if (ev->type == GDK_BUTTON_PRESS) omnibox_accept(ev->button.button == 2, ev->button.button == 2);
    return TRUE;
}

/* ---------- posição dos sobrepostos ---------- */
static GtkWidget *panel_box = NULL, *find_box = NULL;
static int chrome_h(void) { return TAB_H + TOOL_H + (bookbar_on ? BOOK_H : 0); }

static gboolean on_overlay_position(GtkOverlay *o, GtkWidget *w, GdkRectangle *r, gpointer d) {
    (void)d;
    int W = gtk_widget_get_allocated_width(GTK_WIDGET(o)), H = gtk_widget_get_allocated_height(GTK_WIDGET(o));
    int ow = W - 160 - OMNI_X;
    if (ow < 160) ow = 160;
    int ch = gtk_widget_get_visible(chrome_area) ? chrome_h() : 0;
    if (w == omni_entry) *r = (GdkRectangle){OMNI_X + 34, TAB_H + 7 + 5, ow - 34 - 36, 22};
    else if (w == sug_area) *r = (GdkRectangle){OMNI_X, TAB_H + TOOL_H - 5, ow, g_sug_n * SUG_ROW + 12};
    else if (w == panel_box) { int pw = W < 480 ? W : 480; *r = (GdkRectangle){W - pw, ch, pw, H - ch}; }
    else if (w == find_box) {
        GtkRequisition q;
        gtk_widget_get_preferred_size(w, NULL, &q);
        *r = (GdkRectangle){W - q.width - 18, ch + 6, q.width, q.height};
    } else return FALSE;
    return TRUE;
}

/* ---------- endereço do link sob o mouse ---------- */
static GtkWidget *status_label = NULL;
static void status_show(const char *uri) {
    if (!status_label) return;
    if (!uri || !*uri) { gtk_widget_hide(status_label); return; }
    char *u = g_uri_unescape_string(uri, NULL);
    char *v = g_utf8_make_valid(u ? u : uri, -1);
    gtk_label_set_text(GTK_LABEL(status_label), v);
    g_free(u); g_free(v);
    gtk_widget_show(status_label);
}

static void on_mouse_target(WebKitWebView *v, WebKitHitTestResult *hit, guint mods, gpointer d) {
    (void)v; (void)mods; (void)d;
    static char *last = NULL;
    const char *u = webkit_hit_test_result_context_is_link(hit) ? webkit_hit_test_result_get_link_uri(hit) : NULL;
    if (g_strcmp0(u, last) == 0) return;
    g_free(last);
    last = g_strdup(u);
    status_show(u);
}

/* ---------- localizar na página ---------- */
static void build_find(void);
static void build_panel(void);
static GtkWidget *find_entry = NULL, *find_count = NULL;
static WebKitWebView *g_find_view = NULL;

static void find_forget(void) {
    g_find_view = NULL;
    if (find_box) gtk_widget_hide(find_box);
}
static void find_close(void) {
    if (!g_find_view) return;
    webkit_find_controller_search_finish(webkit_web_view_get_find_controller(g_find_view));
    find_forget();
}
static void find_forget_for_view(WebKitWebView *view) {
    if (g_find_view == view) find_close();
}
static void on_find_counted(WebKitFindController *fc, guint n, gpointer d) {
    (void)fc; (void)d;
    if (!find_count || !g_find_view) return;
    const char *q = gtk_entry_get_text(GTK_ENTRY(find_entry));
    char b[48];
    if (!*q) b[0] = 0;
    else if (n == 0) snprintf(b, sizeof(b), "nada");
    else snprintf(b, sizeof(b), n >= 1000 ? "1000+" : "%u", n);
    gtk_label_set_text(GTK_LABEL(find_count), b);
}
static void on_find_failed(WebKitFindController *fc, gpointer d) { on_find_counted(fc, 0, d); }

static void find_run(void) {
    if (!g_find_view) return;
    WebKitFindController *fc = webkit_web_view_get_find_controller(g_find_view);
    const char *q = gtk_entry_get_text(GTK_ENTRY(find_entry));
    if (!*q) { webkit_find_controller_search_finish(fc); on_find_counted(fc, 0, NULL); return; }
    guint32 o = WEBKIT_FIND_OPTIONS_CASE_INSENSITIVE | WEBKIT_FIND_OPTIONS_WRAP_AROUND;
    webkit_find_controller_search(fc, q, o, 1000);
    webkit_find_controller_count_matches(fc, q, o, 1000);
}
static void on_find_changed(GtkEditable *e, gpointer d) { (void)e; (void)d; find_run(); }
static void find_step(int dir) {
    if (!g_find_view) return;
    WebKitFindController *fc = webkit_web_view_get_find_controller(g_find_view);
    if (dir > 0) webkit_find_controller_search_next(fc);
    else webkit_find_controller_search_previous(fc);
}
static void find_open(void) {
    if (!cur_view()) return;
    g_find_view = cur_view();
    omnibox_close();
    if (!find_box) build_find();
    gtk_widget_show(find_box);
    gtk_widget_grab_focus(find_entry);
    if (*gtk_entry_get_text(GTK_ENTRY(find_entry))) find_run();
}
static gboolean on_find_key(GtkWidget *w, GdkEventKey *ev, gpointer d) {
    (void)w; (void)d;
    if (ev->keyval == GDK_KEY_Escape) { find_close(); focus_webview(); return TRUE; }
    if (ev->keyval == GDK_KEY_Return || ev->keyval == GDK_KEY_KP_Enter) {
        find_step((ev->state & GDK_SHIFT_MASK) ? -1 : 1);
        return TRUE;
    }
    return FALSE;
}
static void on_find_btn(GtkButton *b, gpointer d) {
    (void)b;
    int k = GPOINTER_TO_INT(d);
    if (k) find_step(k); else { find_close(); focus_webview(); }
}

/* ---------- barra de pergunta (permissões, certificado, app externo) ----------
 * Uma pergunta por vez, presa à aba que a fez; uma nova nega a anterior. */
typedef void (*PromptCb)(int yes, gpointer data);
static GtkWidget *prompt_bar = NULL, *prompt_label = NULL, *prompt_yes = NULL, *prompt_no = NULL;
static struct { WebKitWebView *view; PromptCb cb; gpointer data; } g_prompt;

static void prompt_answer(int yes) {
    PromptCb cb = g_prompt.cb;
    gpointer d = g_prompt.data;
    memset(&g_prompt, 0, sizeof(g_prompt));
    if (prompt_bar) gtk_widget_hide(prompt_bar);
    if (cb) cb(yes, d);
}
static void prompt_sync(void) {
    if (prompt_bar) gtk_widget_set_visible(prompt_bar, g_prompt.view && g_prompt.view == cur_view());
}
static void prompt_forget(WebKitWebView *v) { if (g_prompt.view == v) prompt_answer(0); }
static void prompt_ask(WebKitWebView *v, const char *msg, const char *yes, const char *no, PromptCb cb, gpointer data) {
    if (g_prompt.view) prompt_answer(0);
    g_prompt.view = v; g_prompt.cb = cb; g_prompt.data = data;
    gtk_label_set_text(GTK_LABEL(prompt_label), msg);
    gtk_button_set_label(GTK_BUTTON(prompt_yes), yes);
    gtk_button_set_label(GTK_BUTTON(prompt_no), no);
    prompt_sync();
}
static void on_prompt_btn(GtkButton *b, gpointer d) { (void)b; prompt_answer(GPOINTER_TO_INT(d)); focus_webview(); }

/* ---------- permissões ---------- */
static const struct { const char *key, *what; } PERMS[] = {
    {"geo", "saber sua localização"}, {"notif", "mostrar notificações"},
    {"camera", "usar a câmera"}, {"mic", "usar o microfone"},
    {"cammic", "usar a câmera e o microfone"}, {"tela", "compartilhar a tela"},
    {"clip", "ler a área de transferência"}, {"drm", "reproduzir conteúdo protegido (DRM)"},
};
static char *perm_key(const char *perm, const char *host) { return g_strdup_printf("%s@%s", perm, host); }

typedef struct { WebKitPermissionRequest *req; char *key; } PermAsk;
static void perm_done(int yes, gpointer data) {
    PermAsk *p = data;
    if (yes) webkit_permission_request_allow(p->req); else webkit_permission_request_deny(p->req);
    if (p->key && !private_mode) site_set("perm", p->key, yes ? "1" : "0");
    g_object_unref(p->req);
    g_free(p->key);
    g_free(p);
}

static gboolean on_permission(WebKitWebView *v, WebKitPermissionRequest *rq, gpointer d) {
    (void)d;
    int k = -1;
    if (WEBKIT_IS_GEOLOCATION_PERMISSION_REQUEST(rq)) k = 0;
    else if (WEBKIT_IS_NOTIFICATION_PERMISSION_REQUEST(rq)) k = 1;
    else if (WEBKIT_IS_USER_MEDIA_PERMISSION_REQUEST(rq)) {
        WebKitUserMediaPermissionRequest *u = WEBKIT_USER_MEDIA_PERMISSION_REQUEST(rq);
        int a = webkit_user_media_permission_is_for_audio_device(u), c = webkit_user_media_permission_is_for_video_device(u);
        k = webkit_user_media_permission_is_for_display_device(u) ? 5 : (a && c ? 4 : (c ? 2 : 3));
    } else if (WEBKIT_IS_CLIPBOARD_PERMISSION_REQUEST(rq)) k = 6;
    else if (WEBKIT_IS_MEDIA_KEY_SYSTEM_PERMISSION_REQUEST(rq)) k = 7;
    else if (WEBKIT_IS_POINTER_LOCK_PERMISSION_REQUEST(rq)) { webkit_permission_request_allow(rq); return TRUE; }
    else return FALSE;   /* o resto segue o padrão do WebKit: negar */
    char *host = uri_host(webkit_web_view_get_uri(v));
    if (!host) { webkit_permission_request_deny(rq); return TRUE; }
    char *key = perm_key(PERMS[k].key, host), *saved = site_get("perm", key);
    /* compartilhar tela sempre pergunta */
    if (saved && k != 5) {
        if (*saved == '1') webkit_permission_request_allow(rq); else webkit_permission_request_deny(rq);
        g_free(key);
    } else {
        PermAsk *p = g_new0(PermAsk, 1);
        p->req = g_object_ref(rq);
        p->key = k == 5 ? (g_free(key), NULL) : key;
        char *msg = g_strdup_printf("%s quer %s", host, PERMS[k].what);
        prompt_ask(v, msg, "Permitir", "Bloquear", perm_done, p);
        g_free(msg);
    }
    g_free(saved);
    g_free(host);
    return TRUE;
}

static gboolean on_query_permission(WebKitWebView *v, WebKitPermissionStateQuery *q, gpointer d) {
    (void)v; (void)d;
    static const char *const map[][2] = {{"geolocation", "geo"}, {"notifications", "notif"}, {"camera", "camera"}, {"microphone", "mic"}};
    const char *n = webkit_permission_state_query_get_name(q), *host =
        webkit_security_origin_get_host(webkit_permission_state_query_get_security_origin(q));
    WebKitPermissionState st = WEBKIT_PERMISSION_STATE_PROMPT;
    for (size_t i = 0; host && i < G_N_ELEMENTS(map); i++) {
        if (g_strcmp0(n, map[i][0])) continue;
        char *key = perm_key(map[i][1], host), *s = site_get("perm", key);
        if (s) st = *s == '1' ? WEBKIT_PERMISSION_STATE_GRANTED : WEBKIT_PERMISSION_STATE_DENIED;
        g_free(key); g_free(s);
    }
    webkit_permission_state_query_finish(q, st);
    return TRUE;
}

static void on_init_notifications(WebKitWebContext *ctx, gpointer d) {
    (void)d;
    GList *yes = NULL, *no = NULL;
    GPtrArray *keys = site_keys("perm");
    for (guint i = 0; i < keys->len; i++) {
        const char *k = keys->pdata[i];
        if (strncmp(k, "notif@", 6)) continue;
        char *s = site_get("perm", k);
        WebKitSecurityOrigin *o = webkit_security_origin_new("https", k + 6, 0);
        if (s && *s == '1') yes = g_list_prepend(yes, o); else no = g_list_prepend(no, o);
        g_free(s);
    }
    g_ptr_array_free(keys, TRUE);
    webkit_web_context_initialize_notification_permissions(ctx, yes, no);
    g_list_free_full(yes, (GDestroyNotify)webkit_security_origin_unref);
    g_list_free_full(no, (GDestroyNotify)webkit_security_origin_unref);
}

/* ---------- política de navegação ---------- */
static void external_done(int yes, gpointer data) {
    char *u = data;
    GError *e = NULL;
    if (yes && !launch_external(u, &e)) {
        set_toast("Nenhum programa instalado abre este tipo de link.");
        g_clear_error(&e);
    }
    g_free(u);
}

static int scheme_internal(const char *u) {
    static const char *const in[] = {"http", "https", "about", "data", "blob", "file", "javascript", "webkit", "webkit-pdfjs-viewer", "resource", "inspector-resource"};
    char *s = g_uri_parse_scheme(u);
    int ok = !s;
    for (size_t i = 0; s && i < G_N_ELEMENTS(in); i++) if (!g_ascii_strcasecmp(s, in[i])) ok = 1;
    g_free(s);
    return ok;
}

static gboolean on_decide_policy(WebKitWebView *v, WebKitPolicyDecision *dec, WebKitPolicyDecisionType type, gpointer d) {
    (void)d;
    if (type == WEBKIT_POLICY_DECISION_TYPE_RESPONSE) {
        WebKitResponsePolicyDecision *r = WEBKIT_RESPONSE_POLICY_DECISION(dec);
        if (!webkit_response_policy_decision_is_main_frame_main_resource(r)) return FALSE;
        WebKitURIResponse *rs = webkit_response_policy_decision_get_response(r);
        SoupMessageHeaders *h = webkit_uri_response_get_http_headers(rs);
        const char *cd = h ? soup_message_headers_get_one(h, "Content-Disposition") : NULL;
        if ((cd && !g_ascii_strncasecmp(cd, "attachment", 10)) || !webkit_response_policy_decision_is_mime_type_supported(r)) {
            webkit_policy_decision_download(dec);
            return TRUE;
        }
        return FALSE;
    }
    WebKitNavigationAction *a = webkit_navigation_policy_decision_get_navigation_action(WEBKIT_NAVIGATION_POLICY_DECISION(dec));
    const char *u = webkit_uri_request_get_uri(webkit_navigation_action_get_request(a));
    if (!u) return FALSE;
    if (!scheme_internal(u)) {
        webkit_policy_decision_ignore(dec);
        char *msg = g_strdup_printf("Abrir em outro programa? %.90s", u);
        char *mv = g_utf8_make_valid(msg, -1);
        prompt_ask(v, mv, "Abrir", "Cancelar", external_done, g_strdup(u));
        g_free(msg); g_free(mv);
        return TRUE;
    }
    guint btn = webkit_navigation_action_get_mouse_button(a), mod = webkit_navigation_action_get_modifiers(a);
    if (webkit_navigation_action_get_navigation_type(a) == WEBKIT_NAVIGATION_TYPE_LINK_CLICKED &&
        (btn == 2 || (btn == 1 && (mod & GDK_CONTROL_MASK)))) {
        webkit_policy_decision_ignore(dec);
        open_beside(u, (mod & GDK_SHIFT_MASK) != 0);
        return TRUE;
    }
    return FALSE;
}

/* ---------- páginas de erro ---------- */
static void show_error_page(WebKitWebView *v, const char *uri, const char *head, const char *body, const char *alt) {
    int idx = find_tab_by_view(v);
    if (idx < 0) return;
    char *eu = g_markup_escape_text(uri, -1), *eb = g_markup_escape_text(body, -1);
    char *ea = alt ? g_markup_escape_text(alt, -1) : NULL;
    char *extra = ea ? g_strdup_printf("<a class=s href=\"%s\">Tentar sem criptografia (HTTP)</a>", ea) : g_strdup("");
    char *html = g_strdup_printf(
        "<!doctype html><meta charset=utf-8><title>%s</title><style>body{background:#0f1217;color:#dfe4eb;"
        "font:15px 'Noto Sans',sans-serif;max-width:560px;margin:14vh auto;padding:0 24px}h1{font-size:22px;font-weight:600}"
        "p{color:#9aa3af;line-height:1.5;word-break:break-word}a{display:inline-block;background:#d32f2f;color:#fff;padding:9px 18px;"
        "border-radius:9px;text-decoration:none;margin:10px 8px 0 0}a.s{background:#232830}</style><h1>%s</h1><p>%s</p><p>%s</p>"
        "<a href=\"%s\">Tentar de novo</a>%s", head, head, eu, eb, eu, extra);
    tabs[idx].no_history = 2;
    webkit_web_view_load_alternate_html(v, html, uri, NULL);
    g_free(eu); g_free(eb); g_free(ea); g_free(extra); g_free(html);
}

static gboolean on_load_failed(WebKitWebView *v, WebKitLoadEvent ev, const char *uri, GError *err, gpointer d) {
    (void)ev; (void)d;
    if (g_error_matches(err, WEBKIT_NETWORK_ERROR, WEBKIT_NETWORK_ERROR_CANCELLED) ||
        g_error_matches(err, WEBKIT_POLICY_ERROR, WEBKIT_POLICY_ERROR_FRAME_LOAD_INTERRUPTED_BY_POLICY_CHANGE) ||
        err->domain == WEBKIT_PLUGIN_ERROR) {
        /* cancelado ou virou download: a página atual continua valendo */
        int idx = find_tab_by_view(v);
        if (idx >= 0) { tabs[idx].loading = 0; update_tab_from_view(idx); }
        sync_active_state();
        sync_chrome();
        return TRUE;
    }
    char *alt = !strncmp(uri, "https://", 8) ? g_strconcat("http://", uri + 8, NULL) : NULL;
    show_error_page(v, uri, "Não foi possível abrir a página", err->message, alt);
    g_free(alt);
    return TRUE;
}

typedef struct { WebKitWebView *view; GTlsCertificate *cert; char *uri, *host; } TlsAsk;
static void tls_done(int yes, gpointer data) {
    TlsAsk *t = data;
    if (yes && find_tab_by_view(t->view) >= 0) {
        webkit_web_context_allow_tls_certificate_for_host(web_ctx, t->cert, t->host);
        webkit_web_view_load_uri(t->view, t->uri);
    }
    g_object_unref(t->view); g_object_unref(t->cert);
    g_free(t->uri); g_free(t->host); g_free(t);
}

static gboolean on_tls_failed(WebKitWebView *v, const char *uri, GTlsCertificate *cert, GTlsCertificateFlags fl, gpointer d) {
    (void)d;
    const char *why = (fl & G_TLS_CERTIFICATE_EXPIRED) ? "O certificado do site venceu."
        : (fl & G_TLS_CERTIFICATE_BAD_IDENTITY) ? "O certificado pertence a outro endereço."
        : (fl & G_TLS_CERTIFICATE_UNKNOWN_CA) ? "O certificado não foi emitido por uma autoridade reconhecida."
        : (fl & G_TLS_CERTIFICATE_REVOKED) ? "O certificado foi revogado."
        : "O certificado do site não é válido.";
    char *body = g_strconcat(why, " Alguém pode estar interceptando a conexão. Não digite senhas nem dados pessoais.", NULL);
    show_error_page(v, uri, "Conexão não segura", body, NULL);
    g_free(body);
    TlsAsk *t = g_new0(TlsAsk, 1);
    t->view = g_object_ref(v); t->cert = g_object_ref(cert);
    t->uri = g_strdup(uri); t->host = uri_host(uri);
    char *msg = g_strdup_printf("Certificado inválido em %s", t->host ? t->host : uri);
    prompt_ask(v, msg, "Continuar mesmo assim", "Ficar fora", tls_done, t);
    g_free(msg);
    return TRUE;
}

/* ---------- downloads ---------- */
enum { DL_RUN, DL_OK, DL_FAIL, DL_CANCEL };
typedef struct { WebKitDownload *dl; char *path, *name, *err; guint64 got, total; int state; gint64 shown_us; } Dl;
static GPtrArray *g_dls = NULL;     /* Dl*, mais novo no fim */
static void panel_refresh(int mode);
enum { PANEL_NONE, PANEL_HIST, PANEL_BM, PANEL_DL };

static Dl *dl_find(WebKitDownload *d) {
    for (guint i = 0; g_dls && i < g_dls->len; i++) if (((Dl *)g_dls->pdata[i])->dl == d) return g_dls->pdata[i];
    return NULL;
}
static int download_uses_view(WebKitWebView *v) {
    for (guint i = 0; g_dls && i < g_dls->len; i++) {
        Dl *x = g_dls->pdata[i];
        if (x->state == DL_RUN && x->dl && webkit_download_get_web_view(x->dl) == v) return 1;
    }
    return 0;
}
static void dl_sync(void) {
    guint64 got = 0, total = 0;
    int n = 0, unknown = 0;
    for (guint i = 0; g_dls && i < g_dls->len; i++) {
        Dl *x = g_dls->pdata[i];
        if (x->state != DL_RUN) continue;
        n++; got += x->got; total += x->total;
        if (!x->total) unknown = 1;
    }
    dl_active = n;
    dl_fraction = n && total && !unknown ? (double)got / (double)total : -1;
    sync_chrome();
    panel_refresh(PANEL_DL);
}

static gboolean on_dl_destination(WebKitDownload *d, const char *suggested, gpointer u) {
    (void)u;
    Dl *x = dl_find(d);
    if (!x) return FALSE;
    char *name = g_path_get_basename(suggested && *suggested ? suggested : "download");
    if (*name == '.' || *name == '/') { char *t = g_strconcat("download", *name == '/' ? "" : name, NULL); g_free(name); name = t; }
    /* limite do sistema de arquivos, preservando a extensão */
    if (strlen(name) > 200) {
        const char *ext = strrchr(name, '.');
        char *cut = g_utf8_find_prev_char(name, name + 180);
        char *t = g_strdup_printf("%.*s%s", (int)(cut - name), name, ext && strlen(ext) < 16 ? ext : "");
        g_free(name); name = t;
    }
    char *cfg = cfg_str("pasta_downloads", "");
    const char *dir = *cfg ? cfg : g_get_user_special_dir(G_USER_DIRECTORY_DOWNLOAD);
    if (!dir) dir = g_get_home_dir();
    g_mkdir_with_parents(dir, 0755);
    char *path = g_build_filename(dir, name, NULL);
    const char *dot = strrchr(name, '.');
    if (dot == name) dot = NULL;
    if (dot && dot - name > 4 && !strncmp(dot - 4, ".tar", 4)) dot -= 4;
    for (int i = 1; g_file_test(path, G_FILE_TEST_EXISTS) && i < 10000; i++) {
        g_free(path);
        char *nn = dot ? g_strdup_printf("%.*s (%d)%s", (int)(dot - name), name, i, dot) : g_strdup_printf("%s (%d)", name, i);
        path = g_build_filename(dir, nn, NULL);
        g_free(nn);
    }
    char *uri = g_filename_to_uri(path, NULL, NULL);
    webkit_download_set_destination(d, uri);
    g_free(x->path); x->path = path;
    g_free(x->name); x->name = g_filename_display_basename(path);
    WebKitURIResponse *rs = webkit_download_get_response(d);
    x->total = rs ? webkit_uri_response_get_content_length(rs) : 0;
    char *msg = g_strdup_printf("Baixando %s", x->name);
    set_toast(msg);
    g_free(msg); g_free(uri); g_free(name); g_free(cfg);
    dl_sync();
    return TRUE;
}
static void on_dl_data(WebKitDownload *d, guint64 len, gpointer u) {
    (void)len; (void)u;
    Dl *x = dl_find(d);
    if (!x) return;
    x->got = webkit_download_get_received_data_length(d);
    gint64 now = g_get_monotonic_time();
    if (now - x->shown_us < 400000) return;     /* no máximo ~2,5 redesenhos/s */
    x->shown_us = now;
    dl_sync();
}
static void on_dl_failed(WebKitDownload *d, GError *e, gpointer u) {
    (void)u;
    Dl *x = dl_find(d);
    if (!x) return;
    x->state = g_error_matches(e, WEBKIT_DOWNLOAD_ERROR, WEBKIT_DOWNLOAD_ERROR_CANCELLED_BY_USER) ? DL_CANCEL : DL_FAIL;
    x->err = g_strdup(e->message);
}
static void on_dl_finished(WebKitDownload *d, gpointer u) {
    (void)u;
    Dl *x = dl_find(d);
    if (!x) return;
    x->got = webkit_download_get_received_data_length(d);
    if (x->state == DL_RUN) x->state = DL_OK;
    char *m = g_strdup_printf(x->state == DL_OK ? "Download concluído: %s" : x->state == DL_CANCEL ? "Download cancelado: %s" : "Falha no download: %s",
                              x->name ? x->name : "arquivo");
    set_toast(m);
    g_free(m);
    g_object_unref(x->dl);
    x->dl = NULL;
    dl_sync();
}
static gboolean close_blank_cb(gpointer v) {
    int idx = find_tab_by_view(v);
    if (idx >= 0 && tabs[idx].is_popup) close_tab(idx);
    g_object_unref(v);
    return G_SOURCE_REMOVE;
}
static void on_download_started(WebKitWebContext *ctx, WebKitDownload *d, gpointer u) {
    (void)ctx; (void)u;
    if (!g_dls) g_dls = g_ptr_array_new();
    Dl *x = g_new0(Dl, 1);
    x->dl = g_object_ref(d);
    g_ptr_array_add(g_dls, x);
    g_signal_connect(d, "decide-destination", G_CALLBACK(on_dl_destination), NULL);
    g_signal_connect(d, "received-data", G_CALLBACK(on_dl_data), NULL);
    g_signal_connect(d, "failed", G_CALLBACK(on_dl_failed), NULL);
    g_signal_connect(d, "finished", G_CALLBACK(on_dl_finished), NULL);
    /* target=_blank que virou download deixaria uma aba vazia para trás */
    WebKitWebView *v = webkit_download_get_web_view(d);
    if (v) g_idle_add(close_blank_cb, g_object_ref(v));
    dl_sync();
}
static void dl_free(Dl *x) { g_free(x->path); g_free(x->name); g_free(x->err); g_free(x); }

/* ---------- painel lateral: histórico, favoritos, downloads ----------
 * Um GtkTreeView com altura fixa: só as linhas visíveis são medidas e
 * desenhadas, mesmo com milhares de entradas. */
static int g_panel = PANEL_NONE;
static GtkWidget *panel_title = NULL, *panel_search = NULL, *panel_tree = NULL, *panel_clear = NULL;
static GtkListStore *panel_store = NULL;
enum { PC_MARKUP, PC_URL, PC_PTR };

static void panel_row(const char *title, const char *sub, const char *url, gpointer ptr) {
    char *m = g_markup_printf_escaped("%s\n<span size=\"small\" foreground=\"#8a94a3\">%s</span>", title, sub);
    gtk_list_store_insert_with_values(panel_store, NULL, -1, PC_MARKUP, m, PC_URL, url, PC_PTR, ptr, -1);
    g_free(m);
}

static char *when_text(gint64 when) {
    GDateTime *t = g_date_time_new_from_unix_local(when), *n = g_date_time_new_now_local();
    int same = t && g_date_time_get_year(t) == g_date_time_get_year(n) && g_date_time_get_day_of_year(t) == g_date_time_get_day_of_year(n);
    char *r = t ? g_date_time_format(t, same ? "%H:%M" : "%d/%m/%Y %H:%M") : g_strdup("");
    if (t) g_date_time_unref(t);
    g_date_time_unref(n);
    return r;
}

static void panel_fill(void) {
    char *q = text_fold(gtk_entry_get_text(GTK_ENTRY(panel_search)));
    char **tok = g_strsplit(q, " ", -1);
    gtk_tree_view_set_model(GTK_TREE_VIEW(panel_tree), NULL);
    gtk_list_store_clear(panel_store);
    if (g_panel == PANEL_HIST) {
        GPtrArray *a = hist_all();
        for (guint i = a->len; i-- > 0;) {
            HistItem *h = a->pdata[i];
            if (!token_match(tok, h->fold)) continue;
            char *w = when_text(h->when), *sub = g_strdup_printf("%s · %s", w, h->url);
            panel_row(*h->title ? h->title : h->url, sub, h->url, NULL);
            g_free(w); g_free(sub);
        }
    } else if (g_panel == PANEL_BM) {
        GPtrArray *a = bm_all();
        for (guint i = 0; i < a->len; i++) {
            Bookmark *b = a->pdata[i];
            char *j = g_strconcat(b->title, " ", b->url, NULL), *f = text_fold(j);
            if (token_match(tok, f)) panel_row(b->title, b->url, b->url, NULL);
            g_free(j); g_free(f);
        }
    } else if (g_panel == PANEL_DL) {
        for (guint i = g_dls ? g_dls->len : 0; i-- > 0;) {
            Dl *x = g_dls->pdata[i];
            char *f = text_fold(x->name);
            if (token_match(tok, f)) {
                char *got = g_format_size(x->got), *tot = g_format_size(x->total), *sub;
                if (x->state == DL_RUN) sub = x->total ? g_strdup_printf("%d%% · %s de %s", (int)(x->got * 100 / x->total), got, tot) : g_strdup(got);
                else if (x->state == DL_OK) sub = g_strdup_printf("Concluído · %s", got);
                else sub = g_strdup(x->state == DL_CANCEL ? "Cancelado" : (x->err ? x->err : "Falhou"));
                panel_row(x->name ? x->name : "…", sub, x->path, x);
                g_free(got); g_free(tot); g_free(sub);
            }
            g_free(f);
        }
    }
    gtk_tree_view_set_model(GTK_TREE_VIEW(panel_tree), GTK_TREE_MODEL(panel_store));
    g_strfreev(tok);
    g_free(q);
}

static void panel_refresh(int mode) {
    if (g_panel != mode || !panel_box) return;
    /* preserva rolagem e seleção ao atualizar o progresso */
    GtkAdjustment *adj = gtk_scrollable_get_vadjustment(GTK_SCROLLABLE(panel_tree));
    double y = gtk_adjustment_get_value(adj);
    GtkTreePath *p = NULL;
    gtk_tree_view_get_cursor(GTK_TREE_VIEW(panel_tree), &p, NULL);
    panel_fill();
    if (p) { gtk_tree_view_set_cursor(GTK_TREE_VIEW(panel_tree), p, NULL, FALSE); gtk_tree_path_free(p); }
    gtk_adjustment_set_value(adj, y);
}

static void panel_close(void) {
    if (!g_panel) return;
    g_panel = PANEL_NONE;
    gtk_widget_hide(panel_box);
    gtk_list_store_clear(panel_store);
    focus_webview();
}

static void panel_open(int mode) {
    if (g_panel == mode) { panel_close(); return; }
    if (!panel_box) build_panel();
    g_panel = mode;
    static const char *const names[] = {"", "Histórico", "Favoritos", "Downloads"};
    static const char *const clr[] = {"", "Limpar tudo", "", "Limpar lista"};
    gtk_label_set_text(GTK_LABEL(panel_title), names[mode]);
    gtk_button_set_label(GTK_BUTTON(panel_clear), clr[mode]);
    omnibox_close();
    gtk_entry_set_text(GTK_ENTRY(panel_search), "");
    panel_fill();
    gtk_widget_show(panel_box);
    gtk_widget_set_visible(panel_clear, *clr[mode] != 0);
    gtk_widget_grab_focus(panel_search);
}

static gboolean panel_get(GtkTreePath *path, char **url, gpointer *ptr) {
    GtkTreeIter it;
    if (!path || !gtk_tree_model_get_iter(GTK_TREE_MODEL(panel_store), &it, path)) return FALSE;
    gtk_tree_model_get(GTK_TREE_MODEL(panel_store), &it, PC_URL, url, PC_PTR, ptr, -1);
    return TRUE;
}

static void open_file(const char *path, int folder) {
    if (!path) return;
    char *p = folder ? g_path_get_dirname(path) : g_strdup(path);
    char *u = g_filename_to_uri(p, NULL, NULL);
    GError *e = NULL;
    if (!u || !g_file_test(p, G_FILE_TEST_EXISTS)) set_toast("O arquivo não está mais lá.");
    else if (!launch_external(u, &e)) { set_toast("Nenhum programa abre este arquivo."); g_clear_error(&e); }
    g_free(p); g_free(u);
}

/* act: 0 abrir, 1 nova aba, 2 copiar, 3 remover/cancelar, 4 pasta, 5 renomear */
static void rename_bookmark(int idx);
static void panel_act(int act, const char *url, gpointer ptr) {
    if (g_panel == PANEL_DL) {
        Dl *x = ptr;
        if (!g_ptr_array_find(g_dls, x, NULL)) return;
        if (act == 0 && x->state == DL_OK) open_file(x->path, 0);
        else if (act == 4) open_file(x->path, 1);
        else if (act == 2 && x->path) gtk_clipboard_set_text(gtk_clipboard_get(GDK_SELECTION_CLIPBOARD), x->path, -1);
        else if (act == 3) {
            if (x->state == DL_RUN && x->dl) webkit_download_cancel(x->dl);
            else { g_ptr_array_remove(g_dls, x); dl_free(x); panel_refresh(PANEL_DL); }
        }
        return;
    }
    if (!url) return;
    if (act == 0) { char *u = g_strdup(url); panel_close(); navigate_active(u); g_free(u); }
    else if (act == 1) open_beside(url, 0);
    else if (act == 2) gtk_clipboard_set_text(gtk_clipboard_get(GDK_SELECTION_CLIPBOARD), url, -1);
    else if (act == 5) rename_bookmark(bm_find(url));
    else if (act == 3) {
        if (g_panel == PANEL_HIST) hist_remove(url);
        else { bm_remove(bm_find(url)); sync_chrome(); }
        panel_refresh(g_panel);
    }
}
static void on_panel_activate(GtkTreeView *tv, GtkTreePath *p, GtkTreeViewColumn *c, gpointer d) {
    (void)tv; (void)c; (void)d;
    char *u = NULL; gpointer x = NULL;
    if (panel_get(p, &u, &x)) panel_act(0, u, x);
    g_free(u);
}
static void on_panel_menu(GtkMenuItem *mi, gpointer d) {
    char *u = g_strdup(g_object_get_data(G_OBJECT(mi), "u"));
    panel_act(GPOINTER_TO_INT(d), u, g_object_get_data(G_OBJECT(mi), "x"));
    g_free(u);
}
static void popup_menu(GtkWidget *menu, GdkEvent *ev) {
    gtk_menu_attach_to_widget(GTK_MENU(menu), main_window, NULL);
    g_signal_connect(menu, "selection-done", G_CALLBACK(gtk_widget_destroy), NULL);
    gtk_widget_show_all(menu);
    gtk_menu_popup_at_pointer(GTK_MENU(menu), ev);
}
static gboolean on_panel_press(GtkWidget *w, GdkEventButton *ev, gpointer d) {
    (void)d;
    GtkTreePath *p = NULL;
    if (ev->type != GDK_BUTTON_PRESS || ev->button == 1 ||
        !gtk_tree_view_get_path_at_pos(GTK_TREE_VIEW(w), (int)ev->x, (int)ev->y, &p, NULL, NULL, NULL)) return FALSE;
    gtk_tree_view_set_cursor(GTK_TREE_VIEW(w), p, NULL, FALSE);
    char *u = NULL; gpointer x = NULL;
    panel_get(p, &u, &x);
    gtk_tree_path_free(p);
    if (ev->button == 2) panel_act(1, u, x);
    else if (ev->button == 3) {
        int dl = g_panel == PANEL_DL;
        int run = dl && x && ((Dl *)x)->state == DL_RUN;
        struct { const char *l; int act, show; } it[] = {
            {"Abrir", 0, 1}, {"Abrir em nova aba", 1, !dl}, {"Abrir pasta", 4, dl},
            {dl ? "Copiar caminho" : "Copiar endereço", 2, 1}, {"Renomear…", 5, g_panel == PANEL_BM},
            {run ? "Cancelar" : dl ? "Tirar da lista" : "Remover", 3, 1},
        };
        GtkWidget *m = gtk_menu_new();
        for (size_t i = 0; i < G_N_ELEMENTS(it); i++) {
            if (!it[i].show) continue;
            GtkWidget *mi = gtk_menu_item_new_with_label(it[i].l);
            g_object_set_data_full(G_OBJECT(mi), "u", g_strdup(u), g_free);
            g_object_set_data(G_OBJECT(mi), "x", x);
            g_signal_connect(mi, "activate", G_CALLBACK(on_panel_menu), GINT_TO_POINTER(it[i].act));
            gtk_menu_shell_append(GTK_MENU_SHELL(m), mi);
        }
        popup_menu(m, (GdkEvent *)ev);
    }
    g_free(u);
    return TRUE;
}
static gboolean on_panel_key(GtkWidget *w, GdkEventKey *ev, gpointer d) {
    (void)d;
    if (ev->keyval == GDK_KEY_Escape) { panel_close(); return TRUE; }
    if (w == panel_search && (ev->keyval == GDK_KEY_Down || ev->keyval == GDK_KEY_Return)) {
        GtkTreePath *p = gtk_tree_path_new_first();
        gtk_tree_view_set_cursor(GTK_TREE_VIEW(panel_tree), p, NULL, FALSE);
        gtk_widget_grab_focus(panel_tree);
        if (ev->keyval == GDK_KEY_Return) on_panel_activate(NULL, p, NULL, NULL);
        gtk_tree_path_free(p);
        return TRUE;
    }
    if (w == panel_tree && ev->keyval == GDK_KEY_Delete) {
        GtkTreePath *p = NULL;
        gtk_tree_view_get_cursor(GTK_TREE_VIEW(w), &p, NULL);
        char *u = NULL; gpointer x = NULL;
        if (panel_get(p, &u, &x)) panel_act(3, u, x);
        if (p) gtk_tree_path_free(p);
        g_free(u);
        return TRUE;
    }
    return FALSE;
}
static void on_panel_search(GtkEditable *e, gpointer d) { (void)e; (void)d; if (g_panel) panel_fill(); }

static int confirm(const char *title, const char *text, const char *yes) {
    GtkWidget *dg = gtk_message_dialog_new(GTK_WINDOW(main_window), GTK_DIALOG_MODAL, GTK_MESSAGE_QUESTION, GTK_BUTTONS_NONE, "%s", title);
    gtk_message_dialog_format_secondary_text(GTK_MESSAGE_DIALOG(dg), "%s", text);
    gtk_dialog_add_buttons(GTK_DIALOG(dg), "Cancelar", GTK_RESPONSE_CANCEL, yes, GTK_RESPONSE_ACCEPT, NULL);
    int r = gtk_dialog_run(GTK_DIALOG(dg)) == GTK_RESPONSE_ACCEPT;
    gtk_widget_destroy(dg);
    return r;
}
static void on_panel_clear(GtkButton *b, gpointer d) {
    (void)b; (void)d;
    if (g_panel == PANEL_HIST) {
        if (confirm("Apagar todo o histórico?", "Isso não pode ser desfeito.", "Apagar")) hist_clear();
    } else if (g_panel == PANEL_DL && g_dls) {
        for (guint i = g_dls->len; i-- > 0;) {
            Dl *x = g_dls->pdata[i];
            if (x->state == DL_RUN) continue;
            g_ptr_array_remove_index(g_dls, i);
            dl_free(x);
        }
    }
    panel_fill();
}
static void on_panel_x(GtkButton *b, gpointer d) { (void)b; (void)d; panel_close(); }

static void rename_bookmark(int idx) {
    if (idx < 0 || idx >= (int)bm_all()->len) return;
    GtkWidget *dg = gtk_dialog_new_with_buttons("Renomear favorito", GTK_WINDOW(main_window), GTK_DIALOG_MODAL,
                                                "Cancelar", GTK_RESPONSE_CANCEL, "Salvar", GTK_RESPONSE_ACCEPT, NULL);
    GtkWidget *e = gtk_entry_new();
    gtk_entry_set_text(GTK_ENTRY(e), ((Bookmark *)bm_all()->pdata[idx])->title);
    gtk_entry_set_activates_default(GTK_ENTRY(e), TRUE);
    gtk_entry_set_width_chars(GTK_ENTRY(e), 40);
    gtk_dialog_set_default_response(GTK_DIALOG(dg), GTK_RESPONSE_ACCEPT);
    gtk_container_set_border_width(GTK_CONTAINER(dg), 12);
    gtk_container_add(GTK_CONTAINER(gtk_dialog_get_content_area(GTK_DIALOG(dg))), e);
    gtk_widget_show_all(dg);
    if (gtk_dialog_run(GTK_DIALOG(dg)) == GTK_RESPONSE_ACCEPT) bm_rename(idx, gtk_entry_get_text(GTK_ENTRY(e)));
    gtk_widget_destroy(dg);
    panel_refresh(PANEL_BM);
    sync_chrome();
}

static void toggle_bookmark(void) {
    Tab *t = cur_tab();
    if (!t || t->page == PAGE_NEWTAB || !t->url) return;
    if (private_mode) { set_toast("A janela privada não altera os favoritos."); return; }
    int i = bm_find(t->url);
    if (i >= 0) { bm_remove(i); set_toast("Removido dos favoritos."); }
    else { bm_add(t->url, t->title); set_toast("Adicionado aos favoritos."); }
    panel_refresh(PANEL_BM);
    sync_chrome();
}

/* ---------- menu de contexto da página ---------- */
static void on_ctx_open_tab(GSimpleAction *a, GVariant *p, gpointer d) { (void)a; (void)d; open_beside(g_variant_get_string(p, NULL), 0); }

static void selection_cb(GObject *o, GAsyncResult *r, gpointer d) {
    (void)d;
    JSCValue *v = webkit_web_view_evaluate_javascript_finish(WEBKIT_WEB_VIEW(o), r, NULL);
    char *s = v ? jsc_value_to_string(v) : NULL;
    if (s && *g_strstrip(s)) { char *u = search_url(s); open_beside(u, 1); g_free(u); }
    g_free(s);
    if (v) g_object_unref(v);
}
static void on_ctx_search(GSimpleAction *a, GVariant *p, gpointer d) {
    (void)a; (void)p; (void)d;
    if (cur_view()) webkit_web_view_evaluate_javascript(cur_view(), "window.getSelection().toString().slice(0,300)", -1, NULL, NULL, NULL, selection_cb, NULL);
}

static gboolean on_context_menu(WebKitWebView *v, WebKitContextMenu *menu, GdkEvent *ev, WebKitHitTestResult *hit, gpointer d) {
    (void)v; (void)ev; (void)d;
    static GSimpleAction *open_tab = NULL, *search = NULL;
    if (!open_tab) {
        open_tab = g_simple_action_new("abrir-aba", G_VARIANT_TYPE_STRING);
        g_signal_connect(open_tab, "activate", G_CALLBACK(on_ctx_open_tab), NULL);
        search = g_simple_action_new("pesquisar", NULL);
        g_signal_connect(search, "activate", G_CALLBACK(on_ctx_search), NULL);
    }
    /* "abrir em nova janela" vira "nova aba": só há uma janela */
    GList *l = webkit_context_menu_get_items(menu);
    for (GList *n = l; n;) {
        WebKitContextMenuItem *it = n->data;
        n = n->next;
        WebKitContextMenuAction a = webkit_context_menu_item_get_stock_action(it);
        if (a == WEBKIT_CONTEXT_MENU_ACTION_OPEN_LINK_IN_NEW_WINDOW || a == WEBKIT_CONTEXT_MENU_ACTION_OPEN_IMAGE_IN_NEW_WINDOW)
            webkit_context_menu_remove(menu, it);
    }
    if (webkit_hit_test_result_context_is_selection(hit))
        webkit_context_menu_prepend(menu, webkit_context_menu_item_new_from_gaction(G_ACTION(search), "Pesquisar seleção na web", NULL));
    if (webkit_hit_test_result_context_is_image(hit))
        webkit_context_menu_prepend(menu, webkit_context_menu_item_new_from_gaction(G_ACTION(open_tab), "Abrir imagem em nova aba",
            g_variant_new_string(webkit_hit_test_result_get_image_uri(hit))));
    if (webkit_hit_test_result_context_is_link(hit))
        webkit_context_menu_prepend(menu, webkit_context_menu_item_new_from_gaction(G_ACTION(open_tab), "Abrir link em nova aba",
            g_variant_new_string(webkit_hit_test_result_get_link_uri(hit))));
    return FALSE;
}

static gboolean on_view_button(GtkWidget *w, GdkEventButton *ev, gpointer d) {
    (void)w; (void)d;
    if (ev->type == GDK_BUTTON_PRESS && (ev->button == 8 || ev->button == 9)) { go_history(ev->button == 8 ? -1 : 1); return TRUE; }
    if (editing) omnibox_close();
    return FALSE;
}
static gboolean on_view_scroll(GtkWidget *w, GdkEventScroll *ev, gpointer d) {
    (void)w; (void)d;
    if (!(ev->state & GDK_CONTROL_MASK)) return FALSE;
    if (ev->direction == GDK_SCROLL_UP) zoom_step(1);
    else if (ev->direction == GDK_SCROLL_DOWN) zoom_step(-1);
    else if (ev->direction == GDK_SCROLL_SMOOTH) {
        static double acc = 0;
        acc += ev->delta_y;
        if (fabs(acc) >= 1) { zoom_step(acc < 0 ? 1 : -1); acc = 0; }
    }
    return TRUE;
}

/* todos os sinais de uma view num lugar só */
static void wire_view(WebKitWebView *v) {
    g_signal_connect(v, "load-changed", G_CALLBACK(on_load_changed), NULL);
    g_signal_connect(v, "load-failed", G_CALLBACK(on_load_failed), NULL);
    g_signal_connect(v, "load-failed-with-tls-errors", G_CALLBACK(on_tls_failed), NULL);
    g_signal_connect(v, "notify::title", G_CALLBACK(on_title_changed), NULL);
    g_signal_connect(v, "notify::uri", G_CALLBACK(on_uri_changed), NULL);
    g_signal_connect(v, "notify::estimated-load-progress", G_CALLBACK(on_progress), NULL);
    g_signal_connect(v, "notify::favicon", G_CALLBACK(on_favicon), NULL);
    g_signal_connect(v, "notify::is-playing-audio", G_CALLBACK(on_playing), NULL);
    g_signal_connect(v, "create", G_CALLBACK(on_create), NULL);
    g_signal_connect(v, "close", G_CALLBACK(on_view_close), NULL);
    g_signal_connect(v, "decide-policy", G_CALLBACK(on_decide_policy), NULL);
    g_signal_connect(v, "permission-request", G_CALLBACK(on_permission), NULL);
    g_signal_connect(v, "query-permission-state", G_CALLBACK(on_query_permission), NULL);
    g_signal_connect(v, "context-menu", G_CALLBACK(on_context_menu), NULL);
    g_signal_connect(v, "mouse-target-changed", G_CALLBACK(on_mouse_target), NULL);
    g_signal_connect(v, "enter-fullscreen", G_CALLBACK(on_video_enter_fullscreen), NULL);
    g_signal_connect(v, "leave-fullscreen", G_CALLBACK(on_video_leave_fullscreen), NULL);
    g_signal_connect(v, "web-process-terminated", G_CALLBACK(on_web_process_terminated), NULL);
    g_signal_connect(v, "key-press-event", G_CALLBACK(on_window_key), NULL);
    g_signal_connect(v, "button-press-event", G_CALLBACK(on_view_button), NULL);
    g_signal_connect(v, "scroll-event", G_CALLBACK(on_view_scroll), NULL);
    WebKitFindController *fc = webkit_web_view_get_find_controller(v);
    g_signal_connect(fc, "counted-matches", G_CALLBACK(on_find_counted), NULL);
    g_signal_connect(fc, "failed-to-find-text", G_CALLBACK(on_find_failed), NULL);
}

/* ---------- imprimir, salvar, código-fonte ---------- */
static void print_page(void) {
    if (!cur_view()) return;
    WebKitPrintOperation *op = webkit_print_operation_new(cur_view());
    webkit_print_operation_run_dialog(op, GTK_WINDOW(main_window));
    g_object_unref(op);
}

static void save_done_cb(GObject *o, GAsyncResult *r, gpointer d) {
    (void)d;
    set_toast(webkit_web_view_save_to_file_finish(WEBKIT_WEB_VIEW(o), r, NULL) ? "Página salva." : "Não foi possível salvar a página.");
}
static void save_page(void) {
    WebKitWebView *v = cur_view();
    if (!v) return;
    GtkFileChooserNative *fc = gtk_file_chooser_native_new("Salvar página", GTK_WINDOW(main_window), GTK_FILE_CHOOSER_ACTION_SAVE, "Salvar", "Cancelar");
    char *n = g_strdup_printf("%.80s.mhtml", cur_tab()->title);
    char *nv = g_utf8_make_valid(n, -1);
    gtk_file_chooser_set_current_name(GTK_FILE_CHOOSER(fc), g_strdelimit(nv, "/\\:*?\"<>|", '_'));
    gtk_file_chooser_set_do_overwrite_confirmation(GTK_FILE_CHOOSER(fc), TRUE);
    if (gtk_native_dialog_run(GTK_NATIVE_DIALOG(fc)) == GTK_RESPONSE_ACCEPT) {
        GFile *f = gtk_file_chooser_get_file(GTK_FILE_CHOOSER(fc));
        webkit_web_view_save_to_file(v, f, WEBKIT_SAVE_MODE_MHTML, NULL, save_done_cb, NULL);
        g_object_unref(f);
    }
    g_free(n); g_free(nv);
    g_object_unref(fc);
}

static void source_cb(GObject *o, GAsyncResult *r, gpointer d) {
    char *title = d;
    gsize n = 0;
    guchar *data = webkit_web_resource_get_data_finish(WEBKIT_WEB_RESOURCE(o), r, &n, NULL);
    if (data && n_tabs < MAX_TABS) {
        char *txt = g_utf8_make_valid((char *)data, (gssize)n);
        int idx = insert_tab(active_tab + 1);
        tabs[idx].page = -1;
        tabs[idx].fav = FAV_DOC;
        tabs[idx].url = g_strdup("about:blank");
        tabs[idx].no_history = 2;
        attach_view(idx, NULL);
        tab_set_title(&tabs[idx], title);
        activate_tab(idx);
        /* load_plain_text() sai em branco no 2.54 (documento about:blank síncrono).
         * O escape impede que qualquer marcação da página seja interpretada. */
        char *esc = g_markup_escape_text(txt, -1);
        char *html = g_strconcat("<!doctype html><meta charset=utf-8><meta http-equiv=Content-Security-Policy content=\"default-src 'none';style-src 'unsafe-inline'\">"
                                 "<style>pre{white-space:pre-wrap;word-break:break-word;font:12px monospace;margin:10px}</style><pre>", esc, "</pre>", NULL);
        webkit_web_view_load_html(tabs[idx].view, html, "about:blank");
        g_free(esc); g_free(html);
        g_free(txt);
    }
    g_free(data);
    g_free(title);
}
static void view_source(void) {
    WebKitWebView *v = cur_view();
    WebKitWebResource *res = v ? webkit_web_view_get_main_resource(v) : NULL;
    if (res) webkit_web_resource_get_data(res, NULL, source_cb, g_strdup_printf("Fonte: %s", cur_tab()->title));
}

/* ---------- limpar dados ---------- */
static void clear_data_dialog(void) {
    GtkWidget *dg = gtk_dialog_new_with_buttons("Limpar dados de navegação", GTK_WINDOW(main_window), GTK_DIALOG_MODAL,
                                                "Cancelar", GTK_RESPONSE_CANCEL, "Limpar", GTK_RESPONSE_ACCEPT, NULL);
    GtkWidget *box = gtk_dialog_get_content_area(GTK_DIALOG(dg));
    gtk_container_set_border_width(GTK_CONTAINER(dg), 14);
    static const char *const lb[] = {"Histórico e abas fechadas", "Arquivos em cache", "Cookies e dados de sites (sai das contas)", "Permissões e zoom por site"};
    GtkWidget *c[4];
    for (int i = 0; i < 4; i++) {
        c[i] = gtk_check_button_new_with_label(lb[i]);
        gtk_toggle_button_set_active(GTK_TOGGLE_BUTTON(c[i]), i < 2);
        gtk_box_pack_start(GTK_BOX(box), c[i], FALSE, FALSE, 4);
    }
    gtk_widget_show_all(dg);
    int ok = gtk_dialog_run(GTK_DIALOG(dg)) == GTK_RESPONSE_ACCEPT, on[4];
    for (int i = 0; i < 4; i++) on[i] = gtk_toggle_button_get_active(GTK_TOGGLE_BUTTON(c[i]));
    gtk_widget_destroy(dg);
    if (!ok) return;
    if (on[0]) { hist_clear(); while (g_closed_n) closed_drop(0); }
    guint what = 0;
    if (on[1]) what |= WEBKIT_WEBSITE_DATA_MEMORY_CACHE | WEBKIT_WEBSITE_DATA_DISK_CACHE | WEBKIT_WEBSITE_DATA_DOM_CACHE;
    if (on[2]) what |= WEBKIT_WEBSITE_DATA_ALL & ~(guint)(WEBKIT_WEBSITE_DATA_MEMORY_CACHE | WEBKIT_WEBSITE_DATA_DISK_CACHE | WEBKIT_WEBSITE_DATA_DOM_CACHE);
    if (what) { setup_web_context(); webkit_website_data_manager_clear(data_mgr, what, 0, NULL, NULL, NULL); }
    if (on[3]) {
        static const char *const gr[] = {"perm", "zoom"};
        for (int g = 0; g < 2; g++) {
            GPtrArray *k = site_keys(gr[g]);
            for (guint i = 0; i < k->len; i++) site_set(gr[g], k->pdata[i], NULL);
            g_ptr_array_free(k, TRUE);
        }
    }
    for (int i = 0; i < n_tabs; i++) if (tabs[i].ntp) gtk_widget_queue_draw(tabs[i].ntp);
    set_toast("Dados apagados.");
}

/* ---------- integração com o sistema ---------- */
static void self_path(char *buf, size_t n) {
    ssize_t r = readlink("/proc/self/exe", buf, n - 1);
    buf[r > 0 ? r : 0] = 0;
}

static void open_private_window(const char *uri) {
    char self[4096];
    self_path(self, sizeof(self));
    char *argv[] = { self, "--private", (char *)uri, NULL };
    if (!g_spawn_async(NULL, argv, NULL, G_SPAWN_DEFAULT, NULL, NULL, NULL, NULL)) set_toast("Não foi possível abrir a janela privada.");
}

static void make_default_browser(void) {
    char self[4096];
    self_path(self, sizeof(self));
    char *dir = g_build_filename(g_get_user_data_dir(), "applications", NULL);
    char *path = g_build_filename(dir, "flamebrowser.desktop", NULL);
    char *txt = g_strdup_printf(
        "[Desktop Entry]\nType=Application\nName=FlameBrowser\nGenericName=Navegador Web\nComment=Navegador leve\n"
        "Exec=\"%s\" %%U\nIcon=web-browser\nTerminal=false\nStartupWMClass=FlameBrowser\nCategories=Network;WebBrowser;\n"
        "MimeType=text/html;application/xhtml+xml;x-scheme-handler/http;x-scheme-handler/https;\nActions=privada;\n\n"
        "[Desktop Action privada]\nName=Nova janela privada\nExec=\"%s\" --private\n", self, self);
    g_mkdir_with_parents(dir, 0755);
    int ok = g_file_set_contents(path, txt, -1, NULL);
    static const char *const types[] = {"x-scheme-handler/http", "x-scheme-handler/https", "text/html", "application/xhtml+xml"};
    GDesktopAppInfo *ai = ok ? g_desktop_app_info_new_from_filename(path) : NULL;
    for (size_t i = 0; ai && i < G_N_ELEMENTS(types); i++) ok &= g_app_info_set_as_default_for_type(G_APP_INFO(ai), types[i], NULL);
    set_toast(ai && ok ? "FlameBrowser é o navegador padrão." : "Não foi possível definir como padrão.");
    if (ai) g_object_unref(ai);
    g_free(dir); g_free(path); g_free(txt);
}

/* URL recebida de outra execução do programa */
static void on_ipc_open(const char *url) {
    if (url) { char *u = resolve_input(url); if (u) new_tab_with_uri(u, 1); g_free(u); }
    gtk_window_present_with_time(GTK_WINDOW(main_window), GDK_CURRENT_TIME);
    if (GDK_IS_X11_DISPLAY(gdk_display_get_default()) && gtk_widget_get_window(main_window))
        gtk_window_present_with_time(GTK_WINDOW(main_window), gdk_x11_get_server_time(gtk_widget_get_window(main_window)));
}

/* ---------- comandos: um só ponto para menu, atalhos e botões ---------- */
enum {
    CMD_NEWTAB = 1, CMD_PRIVATE, CMD_REOPEN, CMD_CLOSETAB, CMD_FIND, CMD_ZOOM_IN, CMD_ZOOM_OUT, CMD_ZOOM_RESET,
    CMD_FULLSCREEN, CMD_PRINT, CMD_SAVE, CMD_SOURCE, CMD_INSPECT, CMD_HISTORY, CMD_BOOKMARKS, CMD_DOWNLOADS,
    CMD_BOOKBAR, CMD_ADBLOCK, CMD_ADBLOCK_SITE, CMD_ADBLOCK_UPDATE, CMD_CLEAR, CMD_DEFAULT, CMD_ABOUT, CMD_QUIT,
    CMD_RESTORE, CMD_SPELL, CMD_WEBGL, CMD_WEBRTC, CMD_REDUCE, CMD_STAR, CMD_COPYURL, CMD_SITE_FORGET,
    CMD_BACK, CMD_FWD, CMD_RELOAD, CMD_HARD_RELOAD, CMD_OMNI,
    CMD_FPS = 1000, CMD_ENGINE = 2000,
    CMD_TAB_RELOAD = 3000, CMD_TAB_DUP, CMD_TAB_MUTE, CMD_TAB_CLOSE, CMD_TAB_OTHERS, CMD_TAB_RIGHT,
    CMD_BM_OPEN = 4000, CMD_BM_RENAME, CMD_BM_LEFT, CMD_BM_RIGHT, CMD_BM_REMOVE
};
static int g_menu_arg = -1;    /* aba ou favorito em que o menu foi aberto */

/* a tela cheia da página não conhece nossos atalhos: sai antes de agir */
static void toggle_cfg(const char *key, int def, const char *on, const char *off) {
    int v = !cfg_bool(key, def);
    cfg_set_bool(key, v);
    set_toast(v ? on : off);
}

static void run_cmd(int id) {
    WebKitWebView *v = cur_view();
    Tab *t = cur_tab();
    int k = g_menu_arg;
    switch (id) {
        case CMD_NEWTAB: new_tab_with_uri(NULL, 1); break;
        case CMD_PRIVATE: open_private_window(NULL); break;
        case CMD_REOPEN: reopen_closed(); break;
        case CMD_CLOSETAB: close_tab(active_tab); break;
        case CMD_FIND: find_open(); break;
        case CMD_ZOOM_IN: zoom_step(1); break;
        case CMD_ZOOM_OUT: zoom_step(-1); break;
        case CMD_ZOOM_RESET: zoom_step(0); break;
        case CMD_FULLSCREEN: toggle_fullscreen(); break;
        case CMD_PRINT: print_page(); break;
        case CMD_SAVE: save_page(); break;
        case CMD_SOURCE: view_source(); break;
        case CMD_INSPECT: if (v) webkit_web_inspector_show(webkit_web_view_get_inspector(v)); break;
        case CMD_HISTORY: panel_open(PANEL_HIST); break;
        case CMD_BOOKMARKS: panel_open(PANEL_BM); break;
        case CMD_DOWNLOADS: panel_open(PANEL_DL); break;
        case CMD_BOOKBAR:
            bookbar_on = !bookbar_on;
            cfg_set_bool("barra_favoritos", bookbar_on);
            gtk_widget_set_size_request(chrome_area, -1, chrome_h());
            break;
        case CMD_ADBLOCK:
            toggle_cfg("adblock", 1, "Bloqueador ligado.", "Bloqueador desligado.");
            if (web_ctx) adblock_set_enabled(cfg_bool("adblock", 1));
            if (v) webkit_web_view_reload(v);
            break;
        case CMD_ADBLOCK_SITE:
            if (!t || !t->host || !web_ctx) break;
            if (private_mode) { set_toast("Exceções não são gravadas na janela privada."); break; }
            adblock_site_set_allowed(t->host, !adblock_site_allowed(t->host));
            set_toast("Aplicando ao bloqueador…");
            break;
        case CMD_ADBLOCK_UPDATE:
            setup_web_context();
            adblock_update_now();
            set_toast("Atualizando as listas do bloqueador…");
            break;
        case CMD_CLEAR: clear_data_dialog(); break;
        case CMD_DEFAULT: make_default_browser(); break;
        case CMD_ABOUT: set_toast("FlameBrowser · navegador leve em C + Cairo + WebKitGTK"); break;
        case CMD_QUIT: gtk_window_close(GTK_WINDOW(main_window)); return;
        case CMD_RESTORE: toggle_cfg("restaurar_sessao", 1, "As abas voltam na próxima abertura.", "O navegador abrirá na nova aba."); break;
        case CMD_SPELL: toggle_cfg("ortografia", 0, "Corretor ligado (vale ao reabrir).", "Corretor desligado (vale ao reabrir)."); break;
        case CMD_WEBGL: toggle_cfg("webgl", 0, "WebGL ligado (vale ao reabrir; usa mais memória).", "WebGL desligado (vale ao reabrir)."); break;
        case CMD_WEBRTC: toggle_cfg("webrtc", !low_end(), "Chamadas ligadas (vale ao reabrir).", "Chamadas desligadas (vale ao reabrir)."); break;
        case CMD_REDUCE: toggle_cfg("reduzir_animacoes", 1, "Animações reduzidas (vale ao reabrir).", "Animações completas (vale ao reabrir)."); break;
        case CMD_STAR: toggle_bookmark(); break;
        case CMD_COPYURL: if (t && t->url) { gtk_clipboard_set_text(gtk_clipboard_get(GDK_SELECTION_CLIPBOARD), t->url, -1); set_toast("Endereço copiado."); } break;
        case CMD_SITE_FORGET:
            for (size_t i = 0; t && t->host && i < G_N_ELEMENTS(PERMS); i++) { char *pk = perm_key(PERMS[i].key, t->host); site_set("perm", pk, NULL); g_free(pk); }
            set_toast("Permissões do site esquecidas.");
            break;
        case CMD_BACK: go_history(-1); break;
        case CMD_FWD: go_history(1); break;
        case CMD_RELOAD: reload_active(); break;
        case CMD_HARD_RELOAD: if (v) webkit_web_view_reload_bypass_cache(v); break;
        case CMD_OMNI: focus_omnibox(); break;
        case CMD_TAB_RELOAD: if (k >= 0 && k < n_tabs) { if (tabs[k].view) webkit_web_view_reload(tabs[k].view); else activate_tab(k); } break;
        case CMD_TAB_DUP: if (k >= 0 && k < n_tabs) { char *u = g_strdup(tabs[k].url); open_tab_at(k + 1, u, 1); g_free(u); } break;
        case CMD_TAB_MUTE: if (k >= 0 && k < n_tabs) { tabs[k].muted = !tabs[k].muted; sync_mute(); } break;
        case CMD_TAB_CLOSE: close_tab(k); break;
        case CMD_TAB_OTHERS:
            if (k < 0 || k >= n_tabs) break;
            activate_tab(k);
            while (n_tabs > active_tab + 1) close_tab(n_tabs - 1);
            while (active_tab > 0) close_tab(0);
            break;
        case CMD_TAB_RIGHT: if (k >= 0) { if (active_tab > k) activate_tab(k); while (n_tabs > k + 1) close_tab(n_tabs - 1); } break;
        case CMD_BM_OPEN: if (k >= 0 && k < (int)bm_all()->len) open_beside(((Bookmark *)bm_all()->pdata[k])->url, 0); break;
        case CMD_BM_RENAME: rename_bookmark(k); break;
        case CMD_BM_LEFT: bm_move(k, k - 1); break;
        case CMD_BM_RIGHT: bm_move(k, k + 1); break;
        case CMD_BM_REMOVE: bm_remove(k); break;
        default:
            if (id >= CMD_FPS && id < CMD_ENGINE) { cfg_set_int("fps", id - CMD_FPS); set_toast("Fluidez alterada (vale ao reabrir)."); }
            else if (id >= CMD_ENGINE && id < CMD_ENGINE + (int)G_N_ELEMENTS(ENGINES)) {
                cfg_set_str("buscador", ENGINES[id - CMD_ENGINE].id);
                char *m = g_strdup_printf("Buscador: %s", ENGINES[id - CMD_ENGINE].name);
                set_toast(m);
                g_free(m);
            }
    }
    sync_chrome();
}

/* ---------- menus nativos ---------- */
static gboolean run_cmd_idle(gpointer d) { run_cmd(GPOINTER_TO_INT(d)); return G_SOURCE_REMOVE; }
/* no idle: vários comandos abrem diálogo, e o menu ainda segura o teclado aqui */
static void on_menu_item(GtkMenuItem *mi, gpointer d) { (void)mi; g_idle_add(run_cmd_idle, d); }
static void on_menu_deactivate(GtkMenuShell *s, gpointer d) { (void)s; (void)d; menu_open = 0; sync_chrome(); }

static GtkWidget *mi_label(const char *label, const char *accel) {
    GtkWidget *b = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 28), *l = gtk_label_new(label);
    gtk_label_set_xalign(GTK_LABEL(l), 0);
    gtk_box_pack_start(GTK_BOX(b), l, TRUE, TRUE, 0);
    if (accel) {
        GtkWidget *a = gtk_label_new(accel);
        gtk_style_context_add_class(gtk_widget_get_style_context(a), "accel");
        gtk_box_pack_end(GTK_BOX(b), a, FALSE, FALSE, 0);
    }
    return b;
}
static void mi_add(GtkWidget *m, const char *label, const char *accel, int id, int sens) {
    GtkWidget *mi = gtk_menu_item_new();
    gtk_container_add(GTK_CONTAINER(mi), mi_label(label, accel));
    gtk_widget_set_sensitive(mi, sens);
    g_signal_connect(mi, "activate", G_CALLBACK(on_menu_item), GINT_TO_POINTER(id));
    gtk_menu_shell_append(GTK_MENU_SHELL(m), mi);
}
static void mi_check(GtkWidget *m, const char *label, int id, int on, int radio) {
    GtkWidget *mi = gtk_check_menu_item_new_with_label(label);
    gtk_check_menu_item_set_draw_as_radio(GTK_CHECK_MENU_ITEM(mi), radio);
    gtk_check_menu_item_set_active(GTK_CHECK_MENU_ITEM(mi), on);
    g_signal_connect(mi, "activate", G_CALLBACK(on_menu_item), GINT_TO_POINTER(id));
    gtk_menu_shell_append(GTK_MENU_SHELL(m), mi);
}
static void mi_sep(GtkWidget *m) { gtk_menu_shell_append(GTK_MENU_SHELL(m), gtk_separator_menu_item_new()); }
static GtkWidget *mi_sub(GtkWidget *m, const char *label) {
    GtkWidget *mi = gtk_menu_item_new_with_label(label), *s = gtk_menu_new();
    gtk_menu_item_set_submenu(GTK_MENU_ITEM(mi), s);
    gtk_menu_shell_append(GTK_MENU_SHELL(m), mi);
    return s;
}

/* abre alinhado à direita de um retângulo da chrome */
static void menu_under(GtkWidget *m, int x, int y, int left) {
    gtk_menu_attach_to_widget(GTK_MENU(m), main_window, NULL);
    g_signal_connect(m, "deactivate", G_CALLBACK(on_menu_deactivate), NULL);
    g_signal_connect(m, "selection-done", G_CALLBACK(gtk_widget_destroy), NULL);
    gtk_widget_show_all(m);
    GdkRectangle r = { x, y, 1, 1 };
    gtk_menu_popup_at_rect(GTK_MENU(m), gtk_widget_get_window(chrome_area), &r, GDK_GRAVITY_SOUTH_WEST,
                           left ? GDK_GRAVITY_NORTH_WEST : GDK_GRAVITY_NORTH_EAST, NULL);
}

static void adblock_menu_items(GtkWidget *m) {
    Tab *t = cur_tab();
    int on = cfg_bool("adblock", 1);
    mi_check(m, "Bloquear anúncios e rastreadores", CMD_ADBLOCK, on, 0);
    if (on && t && t->host && web_ctx) {
        char *l = g_strdup_printf("Permitir anúncios em %s", t->host);
        mi_check(m, l, CMD_ADBLOCK_SITE, adblock_site_allowed(t->host), 0);
        g_free(l);
    }
}

static void show_main_menu(void) {
    GtkWidget *m = gtk_menu_new(), *s;
    int page = cur_view() != NULL;
    menu_open = 1;
    mi_add(m, "Nova aba", "Ctrl+T", CMD_NEWTAB, 1);
    mi_add(m, "Nova janela privada", "Ctrl+Shift+N", CMD_PRIVATE, 1);
    mi_add(m, "Reabrir aba fechada", "Ctrl+Shift+T", CMD_REOPEN, g_closed_n > 0);
    mi_sep(m);
    mi_add(m, "Histórico", "Ctrl+H", CMD_HISTORY, 1);
    mi_add(m, "Favoritos", "Ctrl+Shift+O", CMD_BOOKMARKS, 1);
    mi_add(m, "Downloads", "Ctrl+J", CMD_DOWNLOADS, 1);
    mi_sep(m);
    mi_add(m, "Localizar na página", "Ctrl+F", CMD_FIND, page);
    s = mi_sub(m, "Zoom");
    mi_add(s, "Aumentar", "Ctrl++", CMD_ZOOM_IN, page);
    mi_add(s, "Diminuir", "Ctrl+-", CMD_ZOOM_OUT, page);
    mi_add(s, "100%", "Ctrl+0", CMD_ZOOM_RESET, page);
    mi_add(m, "Tela cheia", "F11", CMD_FULLSCREEN, 1);
    s = mi_sub(m, "Página");
    mi_add(s, "Imprimir…", "Ctrl+P", CMD_PRINT, page);
    mi_add(s, "Salvar como…", "Ctrl+S", CMD_SAVE, page);
    mi_add(s, "Copiar endereço", NULL, CMD_COPYURL, page);
    mi_add(s, "Código-fonte", "Ctrl+U", CMD_SOURCE, page);
    mi_add(s, "Ferramentas do desenvolvedor", "F12", CMD_INSPECT, page);
    mi_sep(m);
    s = mi_sub(m, "Bloqueador");
    adblock_menu_items(s);
    mi_add(s, "Atualizar listas agora", NULL, CMD_ADBLOCK_UPDATE, cfg_bool("adblock", 1) && !private_mode);
    s = mi_sub(m, "Buscador");
    char *eng = cfg_str("buscador", "duckduckgo");
    for (size_t i = 0; i < G_N_ELEMENTS(ENGINES); i++) mi_check(s, ENGINES[i].name, CMD_ENGINE + (int)i, !strcmp(eng, ENGINES[i].id), 1);
    g_free(eng);
    s = mi_sub(m, "Configurações");
    mi_check(s, "Restaurar abas ao abrir", CMD_RESTORE, cfg_bool("restaurar_sessao", 1), 0);
    mi_check(s, "Barra de favoritos", CMD_BOOKBAR, bookbar_on, 0);
    mi_check(s, "Reduzir animações (mais leve)", CMD_REDUCE, cfg_bool("reduzir_animacoes", 1), 0);
    mi_check(s, "Corretor ortográfico", CMD_SPELL, cfg_bool("ortografia", 0), 0);
    mi_check(s, "Chamadas de áudio e vídeo (WebRTC)", CMD_WEBRTC, cfg_bool("webrtc", !low_end()), 0);
    mi_check(s, "WebGL (jogos e 3D, usa mais memória)", CMD_WEBGL, cfg_bool("webgl", 0), 0);
    GtkWidget *f = mi_sub(s, "Fluidez");
    int fps = cfg_int("fps", 0);
    mi_check(f, "Automática", CMD_FPS, fps == 0, 1);
    mi_check(f, "Econômica (15 fps)", CMD_FPS + 15, fps == 15, 1);
    mi_check(f, "Equilibrada (30 fps)", CMD_FPS + 30, fps == 30, 1);
    mi_check(f, "Fluida (60 fps)", CMD_FPS + 60, fps == 60, 1);
    mi_sep(s);
    mi_add(s, "Limpar dados de navegação…", "Ctrl+Shift+Del", CMD_CLEAR, 1);
    mi_add(s, "Tornar navegador padrão", NULL, CMD_DEFAULT, 1);
    mi_sep(m);
    mi_add(m, "Sobre o FlameBrowser", NULL, CMD_ABOUT, 1);
    mi_add(m, "Sair", "Ctrl+Shift+Q", CMD_QUIT, 1);
    menu_under(m, win_w - 14, TAB_H + TOOL_H - 6, 0);
    sync_chrome();
}

static void show_adblock_menu(void) {
    GtkWidget *m = gtk_menu_new();
    adblock_menu_items(m);
    mi_sep(m);
    mi_add(m, "Atualizar listas agora", NULL, CMD_ADBLOCK_UPDATE, cfg_bool("adblock", 1) && !private_mode);
    menu_under(m, win_w - 84, TAB_H + TOOL_H - 6, 0);
}

static void show_site_menu(void) {
    Tab *t = cur_tab();
    if (!t || !t->host) return;
    GtkWidget *m = gtk_menu_new();
    mi_add(m, t->sec == SEC_OK ? "Conexão segura (certificado válido)"
            : t->sec == SEC_BADCERT ? "Certificado inválido: não digite senhas" : "Conexão sem criptografia: não digite senhas", NULL, 0, 0);
    mi_sep(m);
    adblock_menu_items(m);
    mi_add(m, "Esquecer permissões deste site", NULL, CMD_SITE_FORGET, 1);
    mi_add(m, "Copiar endereço", NULL, CMD_COPYURL, 1);
    menu_under(m, OMNI_X + 6, TAB_H + TOOL_H - 6, 1);
}

static void show_tab_menu(int i, GdkEvent *ev) {
    GtkWidget *m = gtk_menu_new();
    g_menu_arg = i;
    mi_add(m, "Recarregar", NULL, CMD_TAB_RELOAD, tabs[i].page != PAGE_NEWTAB);
    mi_add(m, "Duplicar", NULL, CMD_TAB_DUP, 1);
    mi_add(m, tabs[i].muted ? "Ativar som" : "Silenciar", NULL, CMD_TAB_MUTE, tabs[i].page != PAGE_NEWTAB);
    mi_sep(m);
    mi_add(m, "Fechar", "Ctrl+W", CMD_TAB_CLOSE, 1);
    mi_add(m, "Fechar as outras", NULL, CMD_TAB_OTHERS, n_tabs > 1);
    mi_add(m, "Fechar as da direita", NULL, CMD_TAB_RIGHT, i < n_tabs - 1);
    mi_add(m, "Reabrir aba fechada", "Ctrl+Shift+T", CMD_REOPEN, g_closed_n > 0);
    popup_menu(m, ev);
}

static void show_bookmark_menu(int i, GdkEvent *ev) {
    GtkWidget *m = gtk_menu_new();
    g_menu_arg = i;
    mi_add(m, "Abrir em nova aba", NULL, CMD_BM_OPEN, 1);
    mi_sep(m);
    mi_add(m, "Renomear…", NULL, CMD_BM_RENAME, 1);
    mi_add(m, "Mover para a esquerda", NULL, CMD_BM_LEFT, i > 0);
    mi_add(m, "Mover para a direita", NULL, CMD_BM_RIGHT, i < (int)bm_all()->len - 1);
    mi_add(m, "Remover", NULL, CMD_BM_REMOVE, 1);
    popup_menu(m, ev);
}

/* ---------- clique na chrome ---------- */
static int g_drag_tab = -1, g_drag_x = 0, g_drag_on = 0;

static void toggle_maximize(void) {
    if (gtk_window_is_maximized(GTK_WINDOW(main_window))) gtk_window_unmaximize(GTK_WINDOW(main_window));
    else gtk_window_maximize(GTK_WINDOW(main_window));
}

static void handle_click_gtk(int btn_idx) {
    if (btn_idx < 0) {
        omnibox_close();
        focus_webview();
        return;
    }
    Hit h = hits[btn_idx];
    if (h.type != HIT_OMNIBOX) omnibox_close();
    switch (h.type) {
        case HIT_TAB: activate_tab(h.arg); g_drag_tab = h.arg; g_drag_x = mouse_x; g_drag_on = 0; return;
        case HIT_TAB_CLOSE: close_tab(h.arg); return;
        case HIT_TAB_AUDIO: g_menu_arg = h.arg; run_cmd(CMD_TAB_MUTE); return;
        case HIT_NEWTAB: run_cmd(CMD_NEWTAB); return;
        case HIT_MIN: gtk_window_iconify(GTK_WINDOW(main_window)); return;
        case HIT_MAX: toggle_maximize(); return;
        case HIT_CLOSE: gtk_window_close(GTK_WINDOW(main_window)); return;
        case HIT_BACK: run_cmd(CMD_BACK); return;
        case HIT_FWD: run_cmd(CMD_FWD); return;
        case HIT_RELOAD: reload_active(); return;
        case HIT_OMNIBOX: focus_omnibox(); return;
        case HIT_SEC: show_site_menu(); return;
        case HIT_STAR: toggle_bookmark(); return;
        case HIT_DOWNLOAD: run_cmd(CMD_DOWNLOADS); return;
        case HIT_EXT: show_adblock_menu(); return;
        case HIT_HISTORY: run_cmd(CMD_HISTORY); return;
        case HIT_MENU: show_main_menu(); return;
        case HIT_BOOKMARK:
            if (h.arg >= 0 && h.arg < (int)bm_all()->len) {
                navigate_active(((Bookmark *)bm_all()->pdata[h.arg])->url);
                sync_chrome();
            }
            return;
        case HIT_ALLBOOK: run_cmd(CMD_BOOKMARKS); return;
        default: return;
    }
}

/* ---------- teclado ---------- */
static gboolean handle_shortcut_key(GdkEventKey *ev) {
    guint key = gdk_keyval_to_lower(ev->keyval);
    guint mods = ev->state & (GDK_CONTROL_MASK | GDK_SHIFT_MASK | GDK_MOD1_MASK);
    static const struct { guint mods, key; int cmd; } K[] = {
#define C GDK_CONTROL_MASK
#define CS (GDK_CONTROL_MASK | GDK_SHIFT_MASK)
#define A GDK_MOD1_MASK
        {C, GDK_KEY_t, CMD_NEWTAB}, {C, GDK_KEY_n, CMD_NEWTAB}, {CS, GDK_KEY_n, CMD_PRIVATE}, {CS, GDK_KEY_p, CMD_PRIVATE},
        {CS, GDK_KEY_t, CMD_REOPEN}, {C, GDK_KEY_w, CMD_CLOSETAB}, {C, GDK_KEY_F4, CMD_CLOSETAB},
        {C, GDK_KEY_l, CMD_OMNI}, {C, GDK_KEY_k, CMD_OMNI}, {C, GDK_KEY_e, CMD_OMNI}, {A, GDK_KEY_d, CMD_OMNI}, {0, GDK_KEY_F6, CMD_OMNI},
        {C, GDK_KEY_r, CMD_RELOAD}, {0, GDK_KEY_F5, CMD_RELOAD}, {CS, GDK_KEY_r, CMD_HARD_RELOAD}, {C, GDK_KEY_F5, CMD_HARD_RELOAD},
        {C, GDK_KEY_f, CMD_FIND}, {C, GDK_KEY_d, CMD_STAR}, {C, GDK_KEY_h, CMD_HISTORY}, {C, GDK_KEY_j, CMD_DOWNLOADS},
        {CS, GDK_KEY_o, CMD_BOOKMARKS}, {CS, GDK_KEY_b, CMD_BOOKBAR}, {C, GDK_KEY_p, CMD_PRINT}, {C, GDK_KEY_s, CMD_SAVE},
        {C, GDK_KEY_u, CMD_SOURCE}, {0, GDK_KEY_F12, CMD_INSPECT}, {CS, GDK_KEY_i, CMD_INSPECT}, {0, GDK_KEY_F11, CMD_FULLSCREEN},
        {CS, GDK_KEY_Delete, CMD_CLEAR}, {CS, GDK_KEY_q, CMD_QUIT},
        {C, GDK_KEY_plus, CMD_ZOOM_IN}, {CS, GDK_KEY_plus, CMD_ZOOM_IN}, {C, GDK_KEY_equal, CMD_ZOOM_IN}, {C, GDK_KEY_KP_Add, CMD_ZOOM_IN},
        {C, GDK_KEY_minus, CMD_ZOOM_OUT}, {C, GDK_KEY_KP_Subtract, CMD_ZOOM_OUT}, {C, GDK_KEY_0, CMD_ZOOM_RESET}, {C, GDK_KEY_KP_0, CMD_ZOOM_RESET},
        {A, GDK_KEY_Left, CMD_BACK}, {A, GDK_KEY_Right, CMD_FWD}, {0, GDK_KEY_Back, CMD_BACK}, {0, GDK_KEY_Forward, CMD_FWD},
#undef C
#undef CS
#undef A
    };
    for (size_t i = 0; i < G_N_ELEMENTS(K); i++)
        if (K[i].key == key && K[i].mods == mods) { run_cmd(K[i].cmd); return TRUE; }

    if (mods & GDK_CONTROL_MASK && n_tabs > 0) {
        int step = 0;
        if (key == GDK_KEY_Tab) step = (mods & GDK_SHIFT_MASK) ? -1 : 1;
        else if (key == GDK_KEY_ISO_Left_Tab) step = -1;
        else if (key == GDK_KEY_Page_Down || key == GDK_KEY_Page_Up) {
            step = key == GDK_KEY_Page_Down ? 1 : -1;
            if (mods & GDK_SHIFT_MASK) { move_tab(active_tab, active_tab + step); tab_ensure = 1; return TRUE; }
        }
        if (step) { activate_tab((active_tab + step + n_tabs) % n_tabs); return TRUE; }
    }
    if ((mods == GDK_CONTROL_MASK || mods == GDK_MOD1_MASK) && key >= GDK_KEY_1 && key <= GDK_KEY_9) {
        int k = (int)(key - GDK_KEY_1);
        activate_tab(k == 8 || k >= n_tabs ? n_tabs - 1 : k);
        return TRUE;
    }
    if ((key == GDK_KEY_F3 && !(mods & GDK_CONTROL_MASK)) || (key == GDK_KEY_g && (mods & GDK_CONTROL_MASK))) {
        if (g_find_view) find_step((mods & GDK_SHIFT_MASK) ? -1 : 1); else find_open();
        return TRUE;
    }
    return FALSE;
}

/* Digitar na nova aba escreve na omnibox. A tecla original é reenviada ao
 * GtkEntry, então acento (tecla morta), IME e Ctrl+V funcionam desde o início. */
static gboolean ntp_type_through(GdkEventKey *ev) {
    Tab *t = cur_tab();
    if (editing || !t || !t->ntp || ev->is_modifier) return FALSE;
    if (GTK_IS_ENTRY(gtk_window_get_focus(GTK_WINDOW(main_window)))) return FALSE;
    if (gtk_window_get_focus(GTK_WINDOW(main_window)) == panel_tree) return FALSE;
    guint k = ev->keyval;
    int paste = (ev->state & GDK_CONTROL_MASK) && gdk_keyval_to_lower(k) == GDK_KEY_v;
    if (!paste && (ev->state & (GDK_CONTROL_MASK | GDK_MOD1_MASK))) return FALSE;
    int dead = k >= GDK_KEY_dead_grave && k <= GDK_KEY_dead_greek;
    gunichar uc = gdk_keyval_to_unicode(k);
    if (!paste && !dead && (uc < 0x20 || uc == 0x7f || uc == ' ')) return FALSE;
    focus_omnibox();
    if (uc != '/') gtk_window_propagate_key_event(GTK_WINDOW(main_window), ev);
    return TRUE;
}

static gboolean on_window_key(GtkWidget *w, GdkEventKey *ev, gpointer data) {
    (void)w; (void)data;
    if (cur_tab() && cur_tab()->smart) smart_tab_reset_idle(cur_tab()->smart);
    if (ev->keyval == GDK_KEY_Escape && !editing) {
        if (g_prompt.view && g_prompt.view == cur_view()) { prompt_answer(0); return TRUE; }
        if (g_panel) { panel_close(); return TRUE; }
        if (g_find_view) { find_close(); focus_webview(); return TRUE; }
        if (fs_user && !fs_page) { toggle_fullscreen(); return TRUE; }
        if (loading && cur_view()) { webkit_web_view_stop_loading(cur_view()); return FALSE; }
    }
    if (handle_shortcut_key(ev)) return TRUE;
    return ntp_type_through(ev);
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
    if (g_xdisplay || !GDK_IS_X11_DISPLAY(gdk_display_get_default())) return;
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
        if (t->smart) {
            GtkWidget *layer = smart_tab_get_layer(t->smart);
            if (layer) gtk_widget_queue_draw(layer);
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
    /* música, chamada ou download em curso: congelar cortaria no meio */
    int busy = dl_active > 0;
    for (int i = 0; i < n_tabs && !busy; i++) if (tabs[i].view && (view_is_busy(tabs[i].view) || tab_must_run(&tabs[i]))) busy = 1;
    if (busy) return G_SOURCE_CONTINUE;
    g_freeze_timer = 0;
    if (web_ctx) engine_pause();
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
    int full = (ev->new_window_state & (GDK_WINDOW_STATE_MAXIMIZED | GDK_WINDOW_STATE_FULLSCREEN)) != 0;
    int m = full ? 0 : 4;
    if (overlay_widget && gtk_widget_get_margin_start(overlay_widget) != m) g_object_set(overlay_widget, "margin", m, NULL);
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
#define NTP_SHORT 6
#define NTP_CARDS 3
/* "continuar navegando": últimas páginas, uma por site */
static const HistItem *g_ntp_cards[NTP_CARDS];
static int g_ntp_ncards = 0;

static void ntp_pick_cards(void) {
    g_ntp_ncards = 0;
    if (private_mode) return;
    GPtrArray *a = hist_all();
    char *hosts[NTP_CARDS] = {0};
    for (guint i = a->len; i-- > 0 && g_ntp_ncards < NTP_CARDS;) {
        const HistItem *h = a->pdata[i];
        char *host = uri_host(h->url);
        int dup = 0;
        for (int k = 0; k < g_ntp_ncards; k++) if (!g_strcmp0(hosts[k], host)) dup = 1;
        if (dup || !host) { g_free(host); continue; }
        hosts[g_ntp_ncards] = host;
        g_ntp_cards[g_ntp_ncards++] = h;
    }
    for (int k = 0; k < NTP_CARDS; k++) g_free(hosts[k]);
}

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

    GPtrArray *bms = bm_all();
    int nshort = bms->len < NTP_SHORT ? (int)bms->len : NTP_SHORT;
    int gap = 22;
    int total_w = nshort * 64 + (nshort - 1) * gap;
    double x = cx - total_w / 2.0;
    for (int i = 0; i < nshort; i++) {
        const Bookmark *b = bms->pdata[i];
        double tx = x + i * (64 + gap);
        double ty = y;
        int hov = ntp_is_hover(NTP_HIT_SHORTCUT, i);
        fill_rrect(cr, tx, ty, 64, 64, 18, rgba(1, 1, 1, hov ? 0.10 : 0.055));
        stroke_rrect(cr, tx + 0.5, ty + 0.5, 63, 63, 17.5, rgba(1, 1, 1, hov ? 0.20 : 0.085), 1);
        char *host = uri_host(b->url);
        draw_site_icon(cr, host, pick_fav(b->url), tx + 32, ty + 32, 28);
        g_free(host);
        int lw = 0;
        text_size(cr, b->title, 11, 500, 0, &lw, NULL);
        if (lw > 82) lw = 82;
        draw_text_left_cy(cr, b->title, 11, 500, rgba(0.76, 0.80, 0.86, hov ? 1.0 : 0.92),
                          tx + 32 - lw / 2.0, ty + 64 + 8 + 7, lw + 2, 0);
        ntp_add_hit(NTP_HIT_SHORTCUT, i, (int)tx - 4, (int)ty - 4, 72, 86);
    }
    y += 64 + 8 + 14 + 32;

    ntp_pick_cards();
    if (!g_ntp_ncards) return TRUE;
    int rw = wrap < 778 ? wrap : 778;
    int rx = (W - rw) / 2;
    draw_text_left_cy(cr, "CONTINUAR NAVEGANDO", 9.5, 500, rgba(0.55, 0.60, 0.67, 0.9),
                      rx + 4, y + 6, 0, 1.4);
    y += 22;
    int cgap = 14;
    int cw = (rw - (NTP_CARDS - 1) * cgap) / NTP_CARDS;
    int ch = 62;
    for (int i = 0; i < g_ntp_ncards; i++) {
        const HistItem *it = g_ntp_cards[i];
        int cxp = rx + i * (cw + cgap);
        int cyp = (int)y;
        int hov = ntp_is_hover(NTP_HIT_CARD, i);
        fill_rrect(cr, cxp, cyp, cw, ch, 14, rgba(1, 1, 1, hov ? 0.085 : 0.038));
        stroke_rrect(cr, cxp + 0.5, cyp + 0.5, cw - 1, ch - 1, 13.5,
                     rgba(1, 1, 1, hov ? 0.17 : 0.075), 1);
        char *host = uri_host(it->url);
        draw_site_icon(cr, host, pick_fav(it->url), cxp + 14 + 14, cyp + ch / 2.0, 28);
        int tx = cxp + 14 + 28 + 10;
        draw_text_left_cy(cr, *it->title ? it->title : it->url, 12.5, 500, rgba(0.94, 0.95, 0.97, 0.96),
                          tx, cyp + ch / 2.0 - 9, cw - (tx - cxp) - 24, 0);
        draw_text_left_cy(cr, host ? skip_scheme(host) : "", 10.5, 400,
                          rgba(0.58, 0.63, 0.70, hov ? 1.0 : 0.92),
                          tx, cyp + ch / 2.0 + 9, cw - (tx - cxp) - 24, 0);
        g_free(host);
        stroke_setup(cr, rgba(0.62, 0.67, 0.74, hov ? 0.95 : 0.65), 1.5);
        ic_chevron(cr, cxp + cw - 16 + (hov ? 2 : 0), cyp + ch / 2.0, 13, 1);
        ntp_add_hit(NTP_HIT_CARD, i, cxp, cyp, cw, ch);
    }
    return TRUE;
}

static gboolean on_ntp_press(GtkWidget *w, GdkEventButton *ev, gpointer data) {
    (void)w; (void)data;
    if (ev->type != GDK_BUTTON_PRESS || (ev->button != 1 && ev->button != 2)) return TRUE;
    omnibox_close();
    const NtpHit *h = ntp_hit_at((int)ev->x, (int)ev->y);
    if (!h) { gtk_widget_grab_focus(w); return TRUE; }
    char *u = NULL;
    if (h->type == NTP_HIT_SEARCH) focus_omnibox();
    else if (h->type == NTP_HIT_SHORTCUT && h->arg < (int)bm_all()->len) u = g_strdup(((Bookmark *)bm_all()->pdata[h->arg])->url);
    else if (h->type == NTP_HIT_CARD && h->arg < g_ntp_ncards) u = g_strdup(g_ntp_cards[h->arg]->url);
    if (u && ev->button == 2) open_beside(u, 0);
    else if (u) navigate_active(u);
    g_free(u);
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
    if (bookbar_on) draw_bookmarks(cr);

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
        cairo_set_operator(cc, CAIRO_OPERATOR_SOURCE);
        cairo_set_source_rgba(cc, 0, 0, 0, 0);
        cairo_paint(cc);
        cairo_set_operator(cc, CAIRO_OPERATOR_OVER);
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
    /* arrastar aba para reordenar */
    if (g_drag_tab >= 0 && (ev->state & GDK_BUTTON1_MASK)) {
        if (!g_drag_on && abs(mouse_x - g_drag_x) > 8) g_drag_on = 1;
        if (g_drag_on) {
            /* Procura a aba mais distante cujo meio já foi cruzado: os eventos
             * chegam compactados, e um gesto rápido pula abas ou passa da ponta. */
            int to = g_drag_tab;
            for (int i = 0; i < n_hits; i++) {
                const Hit *h = &hits[i];
                if (h->type != HIT_TAB) continue;
                int mid = h->x + h->w / 2;
                if (h->arg > g_drag_tab && mouse_x > mid && h->arg > to) to = h->arg;
                if (h->arg < g_drag_tab && mouse_x < mid && (to >= g_drag_tab || h->arg < to)) to = h->arg;
            }
            if (to != g_drag_tab) { move_tab(g_drag_tab, to); g_drag_tab = to; }
            return TRUE;
        }
    }
    update_hover_gtk();
    return FALSE;
}

static gboolean on_chrome_leave(GtkWidget *w, GdkEventCrossing *ev, gpointer data) {
    (void)w; (void)ev; (void)data;
    mouse_x = mouse_y = -1;
    update_hover_gtk();
    return FALSE;
}

static gboolean on_chrome_release(GtkWidget *w, GdkEventButton *ev, gpointer data) {
    (void)w; (void)ev; (void)data;
    g_drag_tab = -1;
    g_drag_on = 0;
    return FALSE;
}

static gboolean on_chrome_press(GtkWidget *w, GdkEventButton *ev, gpointer data) {
    (void)w; (void)data;
    mouse_x = (int)ev->x;
    mouse_y = (int)ev->y;
    int i = hit_at(mouse_x, mouse_y);
    Hit h = i >= 0 ? hits[i] : (Hit){0};
    int on_tab = h.type == HIT_TAB || h.type == HIT_TAB_CLOSE || h.type == HIT_TAB_AUDIO;
    if (ev->button == 8 || ev->button == 9) { if (ev->type == GDK_BUTTON_PRESS) go_history(ev->button == 8 ? -1 : 1); return TRUE; }
    if (ev->type == GDK_2BUTTON_PRESS && ev->button == 1 && i < 0 && mouse_y < TAB_H) { toggle_maximize(); return TRUE; }
    if (ev->type != GDK_BUTTON_PRESS) return TRUE;
    if (ev->button == 1) {
        if (i < 0) {   /* área vazia arrasta a janela (não há barra de título) */
            handle_click_gtk(-1);
            gtk_window_begin_move_drag(GTK_WINDOW(main_window), 1, (int)ev->x_root, (int)ev->y_root, ev->time);
        } else handle_click_gtk(i);
    } else if (ev->button == 2) {
        if (on_tab) close_tab(h.arg);
        else if (h.type == HIT_BOOKMARK) { g_menu_arg = h.arg; run_cmd(CMD_BM_OPEN); }
        else if (h.type == HIT_NEWTAB) run_cmd(CMD_NEWTAB);
    } else if (ev->button == 3) {
        if (on_tab) show_tab_menu(h.arg, (GdkEvent *)ev);
        else if (h.type == HIT_BOOKMARK) show_bookmark_menu(h.arg, (GdkEvent *)ev);
    }
    return TRUE;
}

static gboolean on_chrome_scroll(GtkWidget *w, GdkEventScroll *ev, gpointer data) {
    (void)w; (void)data;
    if (ev->y > TAB_H) return FALSE;
    int d = ev->direction == GDK_SCROLL_UP || ev->direction == GDK_SCROLL_LEFT ? -1 : 1;
    int old = tab_first;
    tab_first += d;
    if (tab_first < 0) tab_first = 0;
    if (tab_first >= n_tabs) tab_first = n_tabs - 1;
    if (tab_first != old) sync_chrome();
    return TRUE;
}

static gboolean on_chrome_tooltip(GtkWidget *w, int x, int y, gboolean kb, GtkTooltip *tip, gpointer data) {
    (void)w; (void)data;
    if (kb) return FALSE;
    int i = hit_at(x, y);
    if (i < 0) return FALSE;
    const Hit *h = &hits[i];
    const char *t = NULL;
    char *own = NULL;
    switch (h->type) {
        case HIT_TAB: case HIT_TAB_CLOSE:
            if (h->arg < n_tabs) t = own = g_strdup_printf("%s%s", tabs[h->arg].title, tabs[h->arg].discarded ? "\n(adormecida: recarrega ao abrir)" : "");
            break;
        case HIT_TAB_AUDIO: t = "Silenciar / ativar som"; break;
        case HIT_NEWTAB: t = "Nova aba (Ctrl+T)"; break;
        case HIT_BACK: t = "Voltar (Alt+←)"; break;
        case HIT_FWD: t = "Avançar (Alt+→)"; break;
        case HIT_RELOAD: t = loading ? "Parar (Esc)" : "Recarregar (Ctrl+R)"; break;
        case HIT_SEC: t = "Informações do site"; break;
        case HIT_STAR: t = "Favoritar (Ctrl+D)"; break;
        case HIT_DOWNLOAD: t = "Downloads (Ctrl+J)"; break;
        case HIT_EXT: t = "Bloqueador de anúncios"; break;
        case HIT_HISTORY: t = "Histórico (Ctrl+H)"; break;
        case HIT_MENU: t = "Menu"; break;
        case HIT_BOOKMARK: if (h->arg < (int)bm_all()->len) t = ((Bookmark *)bm_all()->pdata[h->arg])->url; break;
        default: break;
    }
    if (!t) return FALSE;
    GdkRectangle r = { h->x, h->y, h->w, h->h };
    gtk_tooltip_set_tip_area(tip, &r);
    gtk_tooltip_set_text(tip, t);
    g_free(own);
    return TRUE;
}

/* ---------- bordas de redimensionamento (janela sem decoração) ---------- */
#define EDGE 4
static int edge_at(double x, double y) {
    int W = gtk_widget_get_allocated_width(main_window), H = gtk_widget_get_allocated_height(main_window);
    int l = x < EDGE, rr = x >= W - EDGE, t = y < EDGE, b = y >= H - EDGE;
    if (!l && !rr && !t && !b) return -1;
    int c = 24;   /* cantos generosos */
    if ((t && x < c) || (l && y < c)) return GDK_WINDOW_EDGE_NORTH_WEST;
    if ((t && x > W - c) || (rr && y < c)) return GDK_WINDOW_EDGE_NORTH_EAST;
    if ((b && x < c) || (l && y > H - c)) return GDK_WINDOW_EDGE_SOUTH_WEST;
    if ((b && x > W - c) || (rr && y > H - c)) return GDK_WINDOW_EDGE_SOUTH_EAST;
    return t ? GDK_WINDOW_EDGE_NORTH : b ? GDK_WINDOW_EDGE_SOUTH : l ? GDK_WINDOW_EDGE_WEST : GDK_WINDOW_EDGE_EAST;
}
static gboolean on_window_edge(GtkWidget *w, GdkEvent *ev, gpointer data) {
    (void)data;
    GdkWindow *gw = gtk_widget_get_window(w);
    if (gdk_event_get_window(ev) != gw || gtk_widget_get_margin_start(overlay_widget) == 0) return FALSE;
    double x = 0, y = 0;
    gdk_event_get_coords(ev, &x, &y);
    int e = edge_at(x, y);
    if (ev->type == GDK_MOTION_NOTIFY) {
        static const char *const cur[] = {"nw-resize", "n-resize", "ne-resize", "w-resize", "e-resize", "sw-resize", "s-resize", "se-resize"};
        static int last = -2;
        if (e != last) {
            last = e;
            GdkCursor *c = e >= 0 ? gdk_cursor_new_from_name(gdk_display_get_default(), cur[e]) : NULL;
            gdk_window_set_cursor(gw, c);
            if (c) g_object_unref(c);
        }
    } else if (ev->type == GDK_BUTTON_PRESS && ev->button.button == 1 && e >= 0) {
        gtk_window_begin_resize_drag(GTK_WINDOW(w), (GdkWindowEdge)e, 1, (int)ev->button.x_root, (int)ev->button.y_root, ev->button.time);
        return TRUE;
    }
    return FALSE;
}

/* ---------- CSS ---------- */
static const char *APP_CSS =
    "window { background-color: #0b0d11; }\n"
    "#toast { background-color: rgba(19, 22, 28, 0.97); color: #eef1f5; border: 1px solid rgba(255,255,255,0.14); border-radius: 16px; padding: 8px 18px; font-family: 'Noto Sans'; font-size: 11.5px; font-weight: 500; }\n"
    "menu { background-color: #15191f; border: 1px solid rgba(255,255,255,0.12); border-radius: 10px; padding: 6px; }\n"
    "menu menuitem { padding: 7px 16px; color: #dfe4eb; font-family: 'Noto Sans'; font-size: 12px; border-radius: 6px; }\n"
    "menu menuitem:hover { background-color: rgba(255,255,255,0.13); color: #ffffff; }\n"
    "menu menuitem:disabled { color: #6b7480; }\n"
    "menu label.accel { color: #7d8794; font-size: 11px; }\n"
    "#omni, #omni:focus { background: transparent; border: none; box-shadow: none; min-height: 0; padding: 0; color: #f5f7fa; caret-color: #ff4a44; font-family: 'Noto Sans'; font-size: 12.5px; }\n"
    "#omni selection { background-color: #9c2b2b; color: #ffffff; }\n"
    "#status { background-color: #15191f; color: #c3cad4; border: 1px solid rgba(255,255,255,0.12); border-radius: 0 6px 0 0; padding: 3px 9px; font-size: 11px; }\n"
    "#find, #panel, #prompt { background-color: #15191f; color: #dfe4eb; border: 1px solid rgba(255,255,255,0.12); font-family: 'Noto Sans'; font-size: 12px; }\n"
    "#find { border-radius: 10px; padding: 5px 7px; }\n"
    "#prompt { padding: 7px 12px; border-width: 0 0 1px 0; background-color: #2a2114; }\n"
    "#panel { padding: 10px; border-width: 0 0 0 1px; }\n"
    "#panel-title { font-size: 15px; font-weight: 600; }\n"
    "#find entry, #panel entry { background: rgba(255,255,255,0.07); color: #f2f4f7; border: 1px solid rgba(255,255,255,0.12); box-shadow: none; border-radius: 8px; min-height: 26px; padding: 0 9px; caret-color: #ff4a44; }\n"
    "#find button, #panel button, #prompt button { background: rgba(255,255,255,0.07); color: #dfe4eb; border: 1px solid rgba(255,255,255,0.10); box-shadow: none; text-shadow: none; border-radius: 8px; min-height: 24px; padding: 1px 10px; }\n"
    "#find button:hover, #panel button:hover, #prompt button:hover { background: rgba(255,255,255,0.15); }\n"
    "#panel treeview { background-color: #15191f; color: #e6eaf0; padding: 5px; }\n"
    "#panel treeview:selected { background-color: #2b323c; color: #ffffff; }\n"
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

/* WebProcess morreu (crash/limite de memória). O sinal chega uma vez por aba do
 * processo: a visível recarrega; as ocultas só viram "adormecidas" e voltam
 * quando forem abertas. Limite de 3 recargas em 60 s por aba. */
static gboolean discard_idle_cb(gpointer v) {
    int idx = find_tab_by_view(v);
    if (idx >= 0 && idx != active_tab) discard_tab(idx);
    g_object_unref(v);
    return G_SOURCE_REMOVE;
}
static void on_web_process_terminated(WebKitWebView *view,
                                      WebKitWebProcessTerminationReason reason,
                                      gpointer data) {
    (void)data;
    int idx = find_tab_by_view(view);
    if (idx < 0) return;
    Tab *t = &tabs[idx];
    const char *why = reason == WEBKIT_WEB_PROCESS_EXCEEDED_MEMORY_LIMIT ? "limite de memória" : "falha";
    fprintf(stderr, "FlameBrowser: WebProcess terminou (%s) em %s\n", why, t->url ? t->url : "?");
    if (idx != active_tab) { g_idle_add(discard_idle_cb, g_object_ref(view)); return; }
    gint64 now = g_get_monotonic_time();
    if (now - t->crash_us > 60 * G_USEC_PER_SEC) { t->crash_us = now; t->crashes = 0; }
    if (++t->crashes <= 3) {
        webkit_web_view_reload(view);
    } else {
        char *body = g_strdup_printf("O processo da página caiu repetidamente (%s). Ela pode precisar de mais memória do que há disponível.", why);
        show_error_page(view, t->url, "A página parou de funcionar", body, NULL);
        g_free(body);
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

/* fechar a janela: avisa se há download, grava tamanho e sessão */
static gboolean on_window_delete(GtkWidget *w, GdkEvent *ev, gpointer data) {
    (void)ev; (void)data;
    if (dl_active && !confirm("Há downloads em andamento", "Fechar agora cancela os downloads.", "Fechar mesmo assim")) return TRUE;
    int max = gtk_window_is_maximized(GTK_WINDOW(w));
    cfg_set_bool("maximizada", max);
    if (!max && !fs_user && !fs_page) {
        int W, H;
        gtk_window_get_size(GTK_WINDOW(w), &W, &H);
        cfg_set_int("largura", W);
        cfg_set_int("altura", H);
    }
    return FALSE;
}

/* os widgets filhos morrem logo depois deste sinal, e as views ainda emitem
 * notificações enquanto morrem: zera os ponteiros que os handlers consultam */
static void on_window_destroy(GtkWidget *w, gpointer data) {
    (void)w; (void)data;
    session_write();
    g_session_on = 0;
    editing = 0;
    for (int i = 0; i < n_tabs; i++) {
        if (tabs[i].smart) {
            smart_tab_destroy(tabs[i].smart);
            tabs[i].smart = NULL;
        }
    }
    main_window = chrome_area = web_stack = overlay_widget = toast_label = status_label = NULL;
    prompt_bar = find_box = panel_box = NULL;
    g_panel = PANEL_NONE;
    gtk_main_quit();
}

static GtkWidget *flat_button(const char *label, GCallback cb, int arg) {
    GtkWidget *b = gtk_button_new_with_label(label);
    g_signal_connect(b, "clicked", cb, GINT_TO_POINTER(arg));
    return b;
}

static void overlay_add(GtkWidget *w) {
    gtk_widget_show_all(w);
    gtk_widget_hide(w);
    gtk_widget_set_no_show_all(w, TRUE);
    gtk_overlay_add_overlay(GTK_OVERLAY(overlay_widget), w);
}

/* Busca e painel nascem no primeiro uso. Entram logo acima da omnibox, para
 * sugestões, avisos e a cortina de congelamento continuarem por cima. */
static void build_find(void) {
    find_box = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 5);
    gtk_widget_set_name(find_box, "find");
    find_entry = gtk_entry_new();
    gtk_entry_set_placeholder_text(GTK_ENTRY(find_entry), "Localizar na página");
    gtk_entry_set_width_chars(GTK_ENTRY(find_entry), 26);
    g_signal_connect(find_entry, "changed", G_CALLBACK(on_find_changed), NULL);
    g_signal_connect(find_entry, "key-press-event", G_CALLBACK(on_find_key), NULL);
    find_count = gtk_label_new("");
    gtk_label_set_width_chars(GTK_LABEL(find_count), 6);
    GtkWidget *fw[] = { find_entry, find_count, flat_button("‹", G_CALLBACK(on_find_btn), -1),
                        flat_button("›", G_CALLBACK(on_find_btn), 1), flat_button("×", G_CALLBACK(on_find_btn), 0) };
    for (size_t i = 0; i < G_N_ELEMENTS(fw); i++) gtk_box_pack_start(GTK_BOX(find_box), fw[i], FALSE, FALSE, 0);
    overlay_add(find_box);
    gtk_overlay_reorder_overlay(GTK_OVERLAY(overlay_widget), find_box, 1);
}

static void build_panel(void) {
    panel_box = gtk_box_new(GTK_ORIENTATION_VERTICAL, 8);
    gtk_widget_set_name(panel_box, "panel");
    GtkWidget *head = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 6);
    panel_title = gtk_label_new("");
    gtk_widget_set_name(panel_title, "panel-title");
    gtk_label_set_xalign(GTK_LABEL(panel_title), 0);
    gtk_box_pack_start(GTK_BOX(head), panel_title, TRUE, TRUE, 4);
    panel_clear = flat_button("Limpar", G_CALLBACK(on_panel_clear), 0);
    gtk_box_pack_start(GTK_BOX(head), panel_clear, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(head), flat_button("×", G_CALLBACK(on_panel_x), 0), FALSE, FALSE, 0);
    panel_search = gtk_entry_new();
    gtk_entry_set_placeholder_text(GTK_ENTRY(panel_search), "Filtrar");
    g_signal_connect(panel_search, "changed", G_CALLBACK(on_panel_search), NULL);
    g_signal_connect(panel_search, "key-press-event", G_CALLBACK(on_panel_key), NULL);
    panel_store = gtk_list_store_new(3, G_TYPE_STRING, G_TYPE_STRING, G_TYPE_POINTER);
    panel_tree = gtk_tree_view_new();
    gtk_tree_view_set_headers_visible(GTK_TREE_VIEW(panel_tree), FALSE);
    gtk_tree_view_set_enable_search(GTK_TREE_VIEW(panel_tree), FALSE);
    GtkCellRenderer *cell = gtk_cell_renderer_text_new();
    g_object_set(cell, "ellipsize", PANGO_ELLIPSIZE_END, "ypad", 5, "xpad", 6, NULL);
    GtkTreeViewColumn *col = gtk_tree_view_column_new_with_attributes("", cell, "markup", PC_MARKUP, NULL);
    gtk_tree_view_column_set_sizing(col, GTK_TREE_VIEW_COLUMN_FIXED);
    gtk_tree_view_append_column(GTK_TREE_VIEW(panel_tree), col);
    gtk_tree_view_set_fixed_height_mode(GTK_TREE_VIEW(panel_tree), TRUE);
    g_signal_connect(panel_tree, "row-activated", G_CALLBACK(on_panel_activate), NULL);
    g_signal_connect(panel_tree, "button-press-event", G_CALLBACK(on_panel_press), NULL);
    g_signal_connect(panel_tree, "key-press-event", G_CALLBACK(on_panel_key), NULL);
    GtkWidget *sw = gtk_scrolled_window_new(NULL, NULL);
    gtk_scrolled_window_set_policy(GTK_SCROLLED_WINDOW(sw), GTK_POLICY_NEVER, GTK_POLICY_AUTOMATIC);
    gtk_container_add(GTK_CONTAINER(sw), panel_tree);
    gtk_box_pack_start(GTK_BOX(panel_box), head, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(panel_box), panel_search, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(panel_box), sw, TRUE, TRUE, 0);
    overlay_add(panel_box);
    gtk_overlay_reorder_overlay(GTK_OVERLAY(overlay_widget), panel_box, 1);
}

static void build_overlays(void) {
    omni_entry = gtk_entry_new();
    gtk_widget_set_name(omni_entry, "omni");
    gtk_entry_set_has_frame(GTK_ENTRY(omni_entry), FALSE);
    gtk_entry_set_width_chars(GTK_ENTRY(omni_entry), 1);
    gtk_entry_set_placeholder_text(GTK_ENTRY(omni_entry), "Pesquise ou digite um endereço");
    g_signal_connect(omni_entry, "changed", G_CALLBACK(on_omni_changed), NULL);
    g_signal_connect(omni_entry, "key-press-event", G_CALLBACK(on_omni_key), NULL);
    g_signal_connect(omni_entry, "focus-out-event", G_CALLBACK(on_omni_focus_out), NULL);
    overlay_add(omni_entry);

    status_label = gtk_label_new("");
    gtk_widget_set_name(status_label, "status");
    gtk_label_set_ellipsize(GTK_LABEL(status_label), PANGO_ELLIPSIZE_MIDDLE);
    gtk_label_set_max_width_chars(GTK_LABEL(status_label), 90);
    gtk_widget_set_halign(status_label, GTK_ALIGN_START);
    gtk_widget_set_valign(status_label, GTK_ALIGN_END);
    overlay_add(status_label);
    gtk_overlay_set_overlay_pass_through(GTK_OVERLAY(overlay_widget), status_label, TRUE);

    /* por último: as sugestões ficam por cima de tudo */
    sug_area = gtk_drawing_area_new();
    gtk_widget_add_events(sug_area, GDK_BUTTON_PRESS_MASK | GDK_POINTER_MOTION_MASK);
    g_signal_connect(sug_area, "draw", G_CALLBACK(on_sug_draw), NULL);
    g_signal_connect(sug_area, "event", G_CALLBACK(on_sug_event), NULL);
    overlay_add(sug_area);
}

static GtkWidget *build_prompt_bar(void) {
    prompt_bar = gtk_box_new(GTK_ORIENTATION_HORIZONTAL, 8);
    gtk_widget_set_name(prompt_bar, "prompt");
    prompt_label = gtk_label_new("");
    gtk_label_set_xalign(GTK_LABEL(prompt_label), 0);
    gtk_label_set_ellipsize(GTK_LABEL(prompt_label), PANGO_ELLIPSIZE_END);
    prompt_no = flat_button("", G_CALLBACK(on_prompt_btn), 0);
    prompt_yes = flat_button("", G_CALLBACK(on_prompt_btn), 1);
    gtk_box_pack_start(GTK_BOX(prompt_bar), prompt_label, TRUE, TRUE, 0);
    gtk_box_pack_start(GTK_BOX(prompt_bar), prompt_no, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(prompt_bar), prompt_yes, FALSE, FALSE, 0);
    gtk_widget_show_all(prompt_bar);
    gtk_widget_hide(prompt_bar);
    gtk_widget_set_no_show_all(prompt_bar, TRUE);
    return prompt_bar;
}

int main(int argc, char **argv) {
    /* processo filho do bloqueador: não toca em GTK nem no resto do perfil */
    if (argc == 3 && (!strcmp(argv[1], "--adblock-update") || !strcmp(argv[1], "--adblock-rebuild")))
        return adblock_child_main(argv[2], !strcmp(argv[1], "--adblock-update"));

    int nurl = 0;
    char **urls = g_new0(char *, argc + 1);
    for (int i = 1; i < argc; i++) {
        if (!strcmp(argv[i], "--private")) private_mode = 1;
        else if (!strcmp(argv[i], "--help") || !strcmp(argv[i], "-h")) {
            printf("uso: flamebrowser [--private] [URL, arquivo ou busca ...]\n");
            return 0;
        } else if (*argv[i] && strcmp(argv[i], "--")) {
            /* arquivo relativo depende do diretório de quem chamou */
            char *abs = argv[i][0] != '/' && !strstr(argv[i], "://") && g_file_test(argv[i], G_FILE_TEST_EXISTS) ? realpath(argv[i], NULL) : NULL;
            urls[nurl++] = abs ? abs : g_strdup(argv[i]);
        }
    }

    const char *profile = getenv("FLAME_PROFILE_DIR");
    g_profile_dir = g_strdup(profile && *profile ? profile : FLAME_PROFILE_DIR);
    /* FLAME_ISOLATED=1: benchmarks e testes, sem sessão nem instância única */
    g_isolated = getenv("FLAME_ISOLATED") != NULL;
    store_init(g_profile_dir, private_mode);
    if (!private_mode && !g_isolated && ipc_forward(urls, nurl)) return 0;

    g_env0 = g_get_environ();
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
    /* SmartShotter: árvore ATK local (sem bridge DBus) antes do gtk_init. */
    setenv("GTK_A11Y", "atk", 1);
    setenv("NO_AT_BRIDGE", "1", 1);
    int gargc = 1;
    gtk_init(&gargc, &argv);
    g_unix_signal_add(SIGTERM, quit_signal_cb, NULL);
    g_unix_signal_add(SIGINT, quit_signal_cb, NULL);
    g_unix_signal_add(SIGHUP, quit_signal_cb, NULL);
    setlocale(LC_ALL, "");
    setup_display_throttle();

    const char *env_ntp = getenv("FLAME_NTP_URI");
    if (env_ntp && *env_ntp) ntp_uri = env_ntp;
    adblock_on_ready = on_adblock_ready;
    bookbar_on = cfg_bool("barra_favoritos", 1);
    g_icon_dir = g_build_filename(g_profile_dir, "favicons", NULL);
    if (!private_mode) g_mkdir_with_parents(g_icon_dir, 0700);
    flame_diag_start();
    sitejudge_init();
    if (getenv("FLAME_PROBE"))
        g_timeout_add_seconds(3, probe_timer_cb, NULL);
    GtkCssProvider *css = gtk_css_provider_new();
    gtk_css_provider_load_from_data(css, APP_CSS, -1, NULL);
    gtk_style_context_add_provider_for_screen(gdk_screen_get_default(), GTK_STYLE_PROVIDER(css), GTK_STYLE_PROVIDER_PRIORITY_APPLICATION);
    g_object_unref(css);

    main_window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    gtk_window_set_title(GTK_WINDOW(main_window), "FlameBrowser");
    gtk_window_set_default_size(GTK_WINDOW(main_window), cfg_int("largura", 1000), cfg_int("altura", 690));
    if (cfg_bool("maximizada", 0)) gtk_window_maximize(GTK_WINDOW(main_window));
    set_window_icon(main_window);
    gtk_window_set_decorated(GTK_WINDOW(main_window), FALSE);
    gtk_widget_set_size_request(main_window, 760, 520);
    g_signal_connect(main_window, "destroy", G_CALLBACK(on_window_destroy), NULL);
    g_signal_connect(main_window, "key-press-event", G_CALLBACK(on_window_key), NULL);
    gtk_widget_add_events(main_window, GDK_FOCUS_CHANGE_MASK | GDK_STRUCTURE_MASK | GDK_POINTER_MOTION_MASK | GDK_BUTTON_PRESS_MASK);
    g_signal_connect(main_window, "delete-event", G_CALLBACK(on_window_delete), NULL);
    g_signal_connect(main_window, "motion-notify-event", G_CALLBACK(on_window_edge), NULL);
    g_signal_connect(main_window, "button-press-event", G_CALLBACK(on_window_edge), NULL);
    g_signal_connect(main_window, "focus-in-event", G_CALLBACK(on_window_focus_in), NULL);
    g_signal_connect(main_window, "focus-out-event", G_CALLBACK(on_window_focus_out), NULL);
    g_signal_connect(main_window, "window-state-event", G_CALLBACK(on_window_state), NULL);

    overlay_widget = gtk_overlay_new();
    g_object_set(overlay_widget, "margin", 4, NULL);
    g_signal_connect(overlay_widget, "get-child-position", G_CALLBACK(on_overlay_position), NULL);
    GtkWidget *vbox = gtk_box_new(GTK_ORIENTATION_VERTICAL, 0);

    chrome_area = gtk_drawing_area_new();
    gtk_widget_set_size_request(chrome_area, -1, chrome_h());
    gtk_widget_set_hexpand(chrome_area, TRUE);
    gtk_widget_set_can_focus(chrome_area, TRUE);
    gtk_widget_add_events(chrome_area,
                          GDK_POINTER_MOTION_MASK | GDK_BUTTON_PRESS_MASK | GDK_BUTTON_RELEASE_MASK | GDK_SCROLL_MASK |
                          GDK_LEAVE_NOTIFY_MASK | GDK_ENTER_NOTIFY_MASK | GDK_KEY_PRESS_MASK);
    g_signal_connect(chrome_area, "draw", G_CALLBACK(on_chrome_draw), NULL);
    g_signal_connect(chrome_area, "motion-notify-event", G_CALLBACK(on_chrome_motion), NULL);
    g_signal_connect(chrome_area, "leave-notify-event", G_CALLBACK(on_chrome_leave), NULL);
    g_signal_connect(chrome_area, "button-press-event", G_CALLBACK(on_chrome_press), NULL);
    g_signal_connect(chrome_area, "button-release-event", G_CALLBACK(on_chrome_release), NULL);
    g_signal_connect(chrome_area, "scroll-event", G_CALLBACK(on_chrome_scroll), NULL);
    gtk_widget_set_has_tooltip(chrome_area, TRUE);
    g_signal_connect(chrome_area, "query-tooltip", G_CALLBACK(on_chrome_tooltip), NULL);

    web_stack = gtk_stack_new();
    gtk_stack_set_transition_type(GTK_STACK(web_stack), GTK_STACK_TRANSITION_TYPE_NONE);
    gtk_widget_set_hexpand(web_stack, TRUE);
    gtk_widget_set_vexpand(web_stack, TRUE);

    gtk_box_pack_start(GTK_BOX(vbox), chrome_area, FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(vbox), build_prompt_bar(), FALSE, FALSE, 0);
    gtk_box_pack_start(GTK_BOX(vbox), web_stack, TRUE, TRUE, 0);
    gtk_container_add(GTK_CONTAINER(overlay_widget), vbox);
    build_overlays();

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

    /* a janela aparece antes de qualquer trabalho do motor */
    gtk_widget_show_all(main_window);

    /* sessão anterior (abas adormecidas) + URLs da linha de comando */
    int restore = -1;
    g_session_on = !private_mode && !g_isolated && cfg_bool("restaurar_sessao", 1);
    if (g_session_on) restore = session_restore();
    if (!g_isolated && !private_mode) ipc_listen(on_ipc_open);
    int opened = 0;
    for (int i = 0; i < nurl; i++) {
        char *u = resolve_input(urls[i]);
        if (u) { new_tab_with_uri(u, 1); opened = 1; }
        g_free(u);
    }
    g_strfreev(urls);
    if (!opened) {
        if (restore >= 0) show_tab(restore);
        else new_tab_with_uri(NULL, 1);
    }
    focus_webview();
    sync_chrome();

    if (getenv("FLAME_DEBUG")) {
        fprintf(stderr, "FlameBrowser browser: %d aba(s), NTP=%s, PID=%d\n", n_tabs, ntp_uri, (int)getpid());
        fflush(stderr);
    }

    gtk_main();

    /* motor congelado (minimizado) precisa voltar a rodar para notar a saída */
    for (int i = 0; i < g_frozen_n; i++) kill(g_frozen[i], SIGCONT);
    session_write();
    store_flush();
    ipc_close();
    if (toast_timer) g_source_remove(toast_timer);
    if (g_ntp_timer) { g_source_remove(g_ntp_timer); g_ntp_timer = 0; }
    if (g_chrome_cache) { cairo_surface_destroy(g_chrome_cache); g_chrome_cache = NULL; }
    if (g_pat_base) { cairo_pattern_destroy(g_pat_base); g_pat_base = NULL; }
    if (g_pat_glass) { cairo_pattern_destroy(g_pat_glass); g_pat_glass = NULL; }
    if (g_pat_logo) { cairo_pattern_destroy(g_pat_logo); g_pat_logo = NULL; }
    free_text_cache();
    return 0;
}
