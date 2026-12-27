/*
 * FlameBrowser UI — prévia standalone da interface (estilo FlameWM)
 *
 * Fonte separada do navegador: desenha toda a chrome do browser (abas, omnibox,
 * favoritos, nova aba) com Cairo + Pango + Xlib. Sem Electron, sem WebKit,
 * sem GPU: raster em CPU, redesenho só por evento (idle = 0% CPU).
 *
 * Alvo: Pentium Dual-Core E5300, 2 GiB RAM, Intel GMA 4 Series, 1024x768.
 */
#include <X11/Xlib.h>
#include <X11/cursorfont.h>
#include <X11/keysym.h>
#include <X11/Xutil.h>
#include <X11/Xatom.h>
#include <X11/extensions/Xrender.h>
#include <cairo/cairo.h>
#include <cairo/cairo-xlib.h>
#include <cairo/cairo-xlib-xrender.h>
#include <pango/pangocairo.h>
#include <math.h>
#include <poll.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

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
#define CORNER   16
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
    char title[48];
    char url[256];
    int fav;
    int page;
} Tab;

typedef struct { int type, x, y, w, h, arg; } Hit;

static Tab tabs[MAX_TABS];
static int n_tabs = 0, active_tab = 0;
static Hit hits[MAX_HITS];
static int n_hits = 0;
static int win_w = 1000, win_h = 690;
static int mouse_x = -1, mouse_y = -1;
static int hover_type = HIT_NONE, hover_arg = -1;
static int editing = 0, edit_fresh = 0;
static char edit_buf[256] = "";
static int star_on = 0;
static int menu_open = 0;
static char toast_msg[160] = "";
static long long toast_until = 0;
static long long last_minute = -1;
static int page_scroll = 0;

static Display *dpy = NULL;
static Window win = 0;
static int screen_id = 0;
static Visual *visual = NULL;
static int depth = 24;
static Colormap cmap = 0;
static cairo_surface_t *surface = NULL;
static cairo_surface_t *backbuf = NULL;
static Cursor cursor_default = 0, cursor_hand = 0, cursor_text = 0;
static int cursor_mode = 0;
static int have_argb = 0;
static int defer_rendering = 0, need_render = 0;
static unsigned long long frames_drawn = 0;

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
}

/*
 * Texto (Pango): um único PangoLayout/PangoContext é reutilizado por frame.
 * Criar um contexto Pango novo a cada string custava ~40 ms/frame no E5300.
 */
static PangoLayout *g_layout = NULL;
static cairo_t *g_layout_cr = NULL;
static PangoFontDescription *g_fd_cache[64];
static double g_fd_size[64];
static int g_fd_weight[64];
static int g_fd_n = 0;

static void invalidate_text_cache(void) {
    if (g_layout) { g_object_unref(g_layout); g_layout = NULL; }
    g_layout_cr = NULL;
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

static PangoLayout *make_layout(cairo_t *cr, const char *text, double size, int weight, double spacing) {
    if (!g_layout || g_layout_cr != cr) {
        if (g_layout) g_object_unref(g_layout);
        g_layout = pango_cairo_create_layout(cr);
        g_layout_cr = cr;
    }
    PangoLayout *l = g_layout;
    pango_layout_set_font_description(l, get_font_desc(size, weight));
    if (spacing != 0.0) {
        PangoAttrList *attrs = pango_attr_list_new();
        pango_attr_list_insert(attrs, pango_attr_letter_spacing_new((int)(spacing * PANGO_SCALE)));
        pango_layout_set_attributes(l, attrs);
        pango_attr_list_unref(attrs);
    } else {
        pango_layout_set_attributes(l, NULL);
    }
    pango_layout_set_width(l, -1);
    pango_layout_set_ellipsize(l, PANGO_ELLIPSIZE_NONE);
    pango_layout_set_single_paragraph_mode(l, FALSE);
    pango_layout_set_alignment(l, PANGO_ALIGN_LEFT);
    pango_layout_set_text(l, text, -1);
    pango_cairo_update_layout(cr, l);
    return l;
}

static void text_size(cairo_t *cr, const char *text, double size, int weight, double spacing, int *w, int *h) {
    PangoLayout *l = make_layout(cr, text, size, weight, spacing);
    int pw = 0, ph = 0;
    pango_layout_get_pixel_size(l, &pw, &ph);
    if (w) *w = pw;
    if (h) *h = ph;
}

/* texto com clip/ellipsis, x,y = canto superior esquerdo; retorna largura visível */
static int draw_text(cairo_t *cr, const char *text, double size, int weight, Col col,
                     double x, double y, double maxw, double spacing) {
    PangoLayout *l = make_layout(cr, text, size, weight, spacing);
    if (maxw > 0) {
        pango_layout_set_width(l, (int)(maxw * PANGO_SCALE));
        pango_layout_set_ellipsize(l, PANGO_ELLIPSIZE_END);
        pango_layout_set_single_paragraph_mode(l, TRUE);
    }
    int w = 0, h = 0;
    pango_layout_get_pixel_size(l, &w, &h);
    if (maxw > 0 && w > maxw) w = (int)maxw;
    cairo_set_source_rgba(cr, col.r, col.g, col.b, col.a);
    cairo_move_to(cr, x, y);
    pango_cairo_show_layout(cr, l);
    return w;
}

static void draw_text_c(cairo_t *cr, const char *text, double size, int weight, Col col,
                        double cx, double y, double spacing) {
    int w = 0;
    text_size(cr, text, size, weight, spacing, &w, NULL);
    draw_text(cr, text, size, weight, col, cx - w / 2.0, y, 0, spacing);
}

static void draw_text_shadow_c(cairo_t *cr, const char *text, double size, int weight, Col col,
                               double cx, double y, double spacing) {
    int w = 0;
    text_size(cr, text, size, weight, spacing, &w, NULL);
    draw_text(cr, text, size, weight, rgba(0, 0, 0, 0.45), cx - w / 2.0, y + 2.0, 0, spacing);
    draw_text(cr, text, size, weight, col, cx - w / 2.0, y, 0, spacing);
}

/* texto centralizado verticalmente em cy, alinhado à esquerda em x */
static void draw_text_left_cy(cairo_t *cr, const char *text, double size, int weight, Col col,
                              double x, double cy, double maxw, double spacing) {
    int h = 0;
    text_size(cr, text, size, weight, spacing, NULL, &h);
    draw_text(cr, text, size, weight, col, x, cy - h / 2.0, maxw, spacing);
}

static void draw_text_center_cy(cairo_t *cr, const char *text, double size, int weight, Col col,
                                double cx, double cy, double spacing) {
    int w = 0, h = 0;
    text_size(cr, text, size, weight, spacing, &w, &h);
    draw_text(cr, text, size, weight, col, cx - w / 2.0, cy - h / 2.0, 0, spacing);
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
static void draw_favicon(cairo_t *cr, int fav, double cx, double cy, double size) {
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

/* ---------- chrome: faixa de abas ---------- */
static void new_tab(void) {
    if (n_tabs >= MAX_TABS) { set_toast("Limite de abas da prévia atingido."); return; }
    Tab *t = &tabs[n_tabs];
    snprintf(t->title, sizeof(t->title), "Nova aba");
    snprintf(t->url, sizeof(t->url), "flame://nova-aba");
    t->fav = FAV_FLAME;
    t->page = PAGE_NEWTAB;
    active_tab = n_tabs;
    n_tabs++;
    editing = 0;
    menu_open = 0;
    page_scroll = 0;
}

static void close_tab(int idx) {
    if (idx < 0 || idx >= n_tabs) return;
    if (n_tabs <= 1) { new_tab(); return; }
    for (int i = idx; i < n_tabs - 1; i++) tabs[i] = tabs[i + 1];
    n_tabs--;
    if (active_tab >= n_tabs) active_tab = n_tabs - 1;
    else if (active_tab > idx) active_tab--;
    editing = 0;
    page_scroll = 0;
}

static void draw_fav_tab_icon(cairo_t *cr, int fav, double cx, double cy) {
    draw_favicon(cr, fav, cx, cy, 15);
}

static void draw_tabs(cairo_t *cr) {
    int W = win_w;
    /* logo */
    double lgx = 12, lgy = (TAB_H - 24) / 2.0, lgs = 24;
    cairo_pattern_t *p = cairo_pattern_create_linear(lgx, lgy, lgx + lgs, lgy + lgs);
    cairo_pattern_add_color_stop_rgba(p, 0, 0.93, 0.30, 0.27, 1);
    cairo_pattern_add_color_stop_rgba(p, 1, 0.63, 0.10, 0.12, 1);
    rrect(cr, lgx, lgy, lgs, lgs, 7);
    cairo_set_source(cr, p);
    cairo_fill(cr);
    cairo_pattern_destroy(p);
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
        draw_fav_tab_icon(cr, tabs[i].fav, x + 18, ty + th / 2.0);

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
        {HIT_BACK, 26, 1}, {HIT_FWD, 60, 0}, {HIT_RELOAD, 94, 1}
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
        cairo_pattern_t *pp = cairo_pattern_create_linear(pcx - 13, rcy - 13, pcx + 13, rcy + 13);
        cairo_pattern_add_color_stop_rgba(pp, 0, 0.92, 0.30, 0.27, 1);
        cairo_pattern_add_color_stop_rgba(pp, 1, 0.60, 0.10, 0.12, 1);
        cairo_arc(cr, pcx, rcy, 13, 0, 2 * PI);
        cairo_set_source(cr, pp);
        cairo_fill(cr);
        cairo_pattern_destroy(pp);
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

/* ---------- conteúdo: nova aba ---------- */
static const char *MONTHS_PT[12] = {"JANEIRO", "FEVEREIRO", "MARÇO", "ABRIL", "MAIO", "JUNHO",
                                    "JULHO", "AGOSTO", "SETEMBRO", "OUTUBRO", "NOVEMBRO", "DEZEMBRO"};
static const char *DAYS_PT[7] = {"DOMINGO", "SEGUNDA-FEIRA", "TERÇA-FEIRA", "QUARTA-FEIRA",
                                 "QUINTA-FEIRA", "SEXTA-FEIRA", "SÁBADO"};

static const struct { const char *label; int fav; } shortcuts[] = {
    {"FlameBrowser", FAV_FLAME},
    {"GitHub", FAV_GITHUB},
    {"FlameWM", FAV_FWM},
    {"Documentação", FAV_DOC},
    {"YouTube", FAV_YT},
    {"E-mail", FAV_MAIL},
};

/*
 * Fundo decorativo da nova aba (gradiente + brilho radial + grade + marca
 * d'água) é caro de rasterizar (~28 ms/frame no E5300). Ele é estático:
 * renderiza uma vez para uma imagem em cache e cada frame só copia o bitmap.
 */
static cairo_surface_t *ntp_bg = NULL;
static int ntp_bg_w = 0, ntp_bg_h = 0;

static void build_ntp_bg(int W, int ch) {
    if (ntp_bg) cairo_surface_destroy(ntp_bg);
    ntp_bg = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, W, ch);
    cairo_t *cr = cairo_create(ntp_bg);
    double cx = W / 2.0;

    cairo_pattern_t *bg = cairo_pattern_create_linear(0, 0, 0, ch);
    cairo_pattern_add_color_stop_rgba(bg, 0, 0.047, 0.055, 0.071, 1);
    cairo_pattern_add_color_stop_rgba(bg, 1, 0.071, 0.082, 0.105, 1);
    cairo_rectangle(cr, 0, 0, W, ch);
    cairo_set_source(cr, bg);
    cairo_fill(cr);
    cairo_pattern_destroy(bg);

    double gx = cx, gy = ch * 0.30;
    cairo_pattern_t *glow = cairo_pattern_create_radial(gx, gy, 0, gx, gy, W * 0.60);
    cairo_pattern_add_color_stop_rgba(glow, 0.0, 0.83, 0.18, 0.18, 0.16);
    cairo_pattern_add_color_stop_rgba(glow, 0.45, 0.72, 0.16, 0.16, 0.055);
    cairo_pattern_add_color_stop_rgba(glow, 1.0, 0.83, 0.18, 0.18, 0.0);
    cairo_rectangle(cr, 0, 0, W, ch);
    cairo_set_source(cr, glow);
    cairo_fill(cr);
    cairo_pattern_destroy(glow);

    cairo_set_source_rgba(cr, 1, 1, 1, 0.045);
    for (double yy = 16; yy < ch; yy += 32) {
        for (double xx = 16; xx < W; xx += 32) {
            cairo_arc(cr, xx, yy, 0.85, 0, 2 * PI);
            cairo_fill(cr);
        }
    }
    cairo_save(cr);
    cairo_translate(cr, W - 128, ch * 0.50);
    cairo_rotate(cr, 0.16);
    flame_path(cr, 0, 0, 300);
    cairo_set_source_rgba(cr, 1, 1, 1, 0.028);
    cairo_set_line_width(cr, 2.2);
    cairo_stroke(cr);
    cairo_restore(cr);

    cairo_destroy(cr);
    cairo_surface_flush(ntp_bg);
    ntp_bg_w = W;
    ntp_bg_h = ch;
}

static void draw_newtab(cairo_t *cr, int W, int H) {
    int top = CONTENT_Y;
    double ch = H - top;
    double cx = W / 2.0;
    double ntC, ntD, ntE;

    if (!ntp_bg || ntp_bg_w != W || ntp_bg_h != (int)ch) build_ntp_bg(W, (int)ch);
    cairo_set_source_surface(cr, ntp_bg, 0, top);
    cairo_paint(cr);

    /* relógio + data */
    time_t t = time(NULL);
    struct tm tmv;
    localtime_r(&t, &tmv);
    char clock_s[16], date_s[96];
    snprintf(clock_s, sizeof(clock_s), "%02d:%02d", tmv.tm_hour, tmv.tm_min);
    snprintf(date_s, sizeof(date_s), "%s · %d DE %s", DAYS_PT[tmv.tm_wday], tmv.tm_mday, MONTHS_PT[tmv.tm_mon]);
    int clw = 0, clh = 0;
    text_size(cr, clock_s, 62, 300, 0, &clw, &clh);

    double total = clh + 4 + 20 + 30 + 48 + 40 + 64 + 26 + 32 + 14 + 62;
    double y = top + fmax(26, (ch - total) * 0.42);
    draw_text_shadow_c(cr, clock_s, 62, 300, rgba(0.96, 0.97, 0.98, 0.97), cx, y, 0);
    y += clh + 2;
    draw_text_c(cr, date_s, 10.5, 500, rgba(0.62, 0.67, 0.74, 0.92), cx, y, 1.6);
    y += 20 + 30;
    ntC = mono_ms();

    /* barra de busca central */
    double sw = fmin(580, W - 140), sh = 48;
    double sx = cx - sw / 2.0, sy = y;
    int shov = is_hover(HIT_SEARCH, -1);
    Col sbg = editing ? rgba(1, 1, 1, 0.09) : (shov ? rgba(1, 1, 1, 0.085) : rgba(1, 1, 1, 0.055));
    Col sbd = editing ? hexa(HX_ACCENT, 0.80) : (shov ? hexa(HX_ACCENT, 0.50) : rgba(1, 1, 1, 0.10));
    panel(cr, sx, sy, sw, sh, sh / 2.0, sbg, sbd);
    if (editing || shov) stroke_rrect(cr, sx - 1.5, sy - 1.5, sw + 3, sh + 3, sh / 2.0 + 1.5, hexa(HX_ACCENT, editing ? 0.16 : 0.09), 3);

    stroke_setup(cr, rgba(0.76, 0.80, 0.86, 0.85), 1.8);
    ic_search(cr, sx + 26, sy + sh / 2.0, 18);
    if (editing) {
        if (edit_buf[0]) {
            int tw = draw_text(cr, edit_buf, 13, 400, rgba(0.96, 0.97, 0.98, 1), sx + 48, sy + sh / 2.0 - 9.5, sw - 110, 0);
            fill_rrect(cr, sx + 48 + tw + 1.5, sy + 16, 1.6, 16, 0.8, hexa(HX_ACCENT, 0.95));
        } else {
            draw_text_left_cy(cr, "Pesquise ou digite um endereço", 13, 400, rgba(0.62, 0.66, 0.72, 0.85), sx + 48, sy + sh / 2.0, sw - 110, 0);
            fill_rrect(cr, sx + 47, sy + 16, 1.6, 16, 0.8, hexa(HX_ACCENT, 0.95));
        }
    } else {
        draw_text_left_cy(cr, "Pesquise ou digite um endereço", 13, 400, rgba(0.62, 0.66, 0.72, 0.85), sx + 48, sy + sh / 2.0, sw - 110, 0);
    }
    /* chip de atalho à direita */
    {
        double cw2 = editing ? 50 : 48, chh = 22;
        double bx = sx + sw - cw2 - 13, by = sy + (sh - chh) / 2.0;
        fill_rrect(cr, bx, by, cw2, chh, 7, rgba(1, 1, 1, 0.055));
        stroke_rrect(cr, bx + 0.5, by + 0.5, cw2 - 1, chh - 1, 6.5, rgba(1, 1, 1, 0.075), 1);
        draw_text_center_cy(cr, editing ? "Enter" : "Ctrl K", 9.5, 500, rgba(0.60, 0.65, 0.72, 0.9), bx + cw2 / 2.0, by + chh / 2.0, 0.2);
    }
    add_hit(HIT_SEARCH, sx, sy, sw, sh, -1);
    y += sh + 40;
    ntD = mono_ms();

    /* atalhos */
    int ns = (int)(sizeof(shortcuts) / sizeof(shortcuts[0]));
    double tile = 64, gap = 22;
    double totalw = ns * tile + (ns - 1) * gap;
    double tx0 = cx - totalw / 2.0;
    for (int i = 0; i < ns; i++) {
        double tx = tx0 + i * (tile + gap), tyy = y;
        int hov = is_hover(HIT_SHORTCUT, i);
        if (hov) {
            fill_rrect(cr, tx - 2.5, tyy - 2.5, tile + 5, tile + 5, 20.5, hexa(HX_ACCENT, 0.22));
        }
        Col tbg = hov ? rgba(1, 1, 1, 0.10) : rgba(1, 1, 1, 0.048);
        Col tbd = hov ? hexa(HX_ACCENT, 0.78) : rgba(1, 1, 1, 0.085);
        panel(cr, tx, tyy, tile, tile, 18, tbg, tbd);
        /* brilho superior sutil */
        cairo_pattern_t *tg = cairo_pattern_create_linear(tx, tyy, tx, tyy + tile);
        cairo_pattern_add_color_stop_rgba(tg, 0, 1, 1, 1, 0.055);
        cairo_pattern_add_color_stop_rgba(tg, 0.5, 1, 1, 1, 0.0);
        rrect(cr, tx + 1, tyy + 1, tile - 2, tile - 2, 17);
        cairo_set_source(cr, tg);
        cairo_fill(cr);
        cairo_pattern_destroy(tg);
        draw_shortcut_icon(cr, shortcuts[i].fav, tx + tile / 2.0, tyy + tile / 2.0, 27);
        draw_text_c(cr, shortcuts[i].label, 11, 500, hov ? rgba(0.96, 0.97, 0.98, 0.96) : rgba(0.76, 0.80, 0.86, 0.92), tx + tile / 2.0, tyy + tile + 8, 0);
        add_hit(HIT_SHORTCUT, tx, tyy, tile, tile + 24, i);
    }
    y += tile + 26 + 32;
    ntE = mono_ms();

    /* recentes */
    {
        double cw2 = 250, cgap = 14;
        if (W < 860) { cw2 = (W - 80 - 2 * cgap) / 3.0; }
        double total2 = 3 * cw2 + 2 * cgap;
        double x0 = cx - total2 / 2.0;
        draw_text(cr, "CONTINUAR NAVEGANDO", 9.5, 500, rgba(0.55, 0.60, 0.67, 0.9), x0 + 4, y, 0, 1.4);
        y += 14;
        static const struct { const char *title, *sub; int fav, tab, arg; } rec[3] = {
            {"FlameBrowser · GitHub", "github.com/cookiepy0/flamebrowser", FAV_GITHUB, 1, 0},
            {"FlameWM — Documentação", "github.com/flamewm/flamewm", FAV_DOC, 2, 1},
            {"YouTube — Início", "youtube.com", FAV_YT, 3, 2},
        };
        for (int i = 0; i < 3; i++) {
            double rx = x0 + i * (cw2 + cgap), ry = y, rh = 62;
            int hov = is_hover(HIT_RECENT, i);
            Col rbg = hov ? rgba(1, 1, 1, 0.085) : rgba(1, 1, 1, 0.038);
            Col rbd = hov ? rgba(1, 1, 1, 0.22) : rgba(1, 1, 1, 0.075);
            panel(cr, rx, ry, cw2, rh, 14, rbg, rbd);
            if (hov) fill_rrect(cr, rx + 1, ry + 14, 2.5, rh - 28, 1.25, hexa(HX_ACCENT, 0.95));
            draw_favicon(cr, rec[i].fav, rx + 28, ry + rh / 2.0, 28);
            draw_text(cr, rec[i].title, 12.5, 500, rgba(0.94, 0.96, 0.97, 0.96), rx + 52, ry + 13, cw2 - 78, 0);
            draw_text(cr, rec[i].sub, 10.5, 400, rgba(0.58, 0.63, 0.70, 0.92), rx + 52, ry + 34, cw2 - 78, 0);
            stroke_setup(cr, rgba(0.62, 0.67, 0.74, hov ? 0.9 : 0.55), 1.5);
            ic_chevron(cr, rx + cw2 - 18, ry + rh / 2.0, 10, 1);
            add_hit(HIT_RECENT, rx, ry, cw2, rh, rec[i].tab);
        }
    }
    if (getenv("THORIUM_STATS")) {
        double ntF = mono_ms();
        fprintf(stderr, "  newtab: search %.1f | shortcuts %.1f | recent %.1f\n",
                ntD - ntC, ntE - ntD, ntF - ntE);
    }
}

/* páginas de exemplo (serão detalhadas na próxima etapa) */
static void draw_mock_page(cairo_t *cr, int W, int H, const char *title, const char *url, int fav) {
    int top = CONTENT_Y;
    double ch = H - top;
    cairo_pattern_t *bg = cairo_pattern_create_linear(0, top, 0, H);
    cairo_pattern_add_color_stop_rgba(bg, 0, 0.055, 0.062, 0.078, 1);
    cairo_pattern_add_color_stop_rgba(bg, 1, 0.075, 0.085, 0.105, 1);
    cairo_rectangle(cr, 0, top, W, ch);
    cairo_set_source(cr, bg);
    cairo_fill(cr);
    cairo_pattern_destroy(bg);

    double cw2 = 460, chh = 196;
    double x = (W - cw2) / 2.0, y = top + (ch - chh) / 2.0;
    panel(cr, x, y, cw2, chh, 18, rgba(1, 1, 1, 0.04), rgba(1, 1, 1, 0.085));
    draw_favicon(cr, fav, x + cw2 / 2.0, y + 48, 40);
    draw_text_c(cr, title, 16, 700, rgba(0.95, 0.96, 0.98, 0.97), x + cw2 / 2.0, y + 82, 0);
    draw_text_c(cr, url, 11.5, 400, rgba(0.62, 0.67, 0.74, 0.92), x + cw2 / 2.0, y + 110, 0);
    const char *msg = "Conteúdo da página será renderizado pelo FlameBrowser após a integração.";
    draw_text_c(cr, msg, 11, 400, rgba(0.56, 0.61, 0.68, 0.9), x + cw2 / 2.0, y + 142, 0);
    double bw = 160, bx = x + (cw2 - bw) / 2.0, by = y + 166;
    fill_rrect(cr, bx, by, bw, 3, 1.5, rgba(1, 1, 1, 0.07));
    fill_rrect(cr, bx, by, bw * 0.58, 3, 1.5, hexa(HX_ACCENT, 0.95));
}

static void draw_page(cairo_t *cr, int W, int H) {
    Tab *t = &tabs[active_tab];
    switch (t->page) {
        case PAGE_NEWTAB: draw_newtab(cr, W, H); break;
        case PAGE_GITHUB: draw_mock_page(cr, W, H, "GitHub", t->url, FAV_GITHUB); break;
        case PAGE_DOCS:   draw_mock_page(cr, W, H, "Documentação", t->url, FAV_DOC); break;
        case PAGE_YOUTUBE:draw_mock_page(cr, W, H, "YouTube", t->url, FAV_YT); break;
        default:          draw_mock_page(cr, W, H, t->title, t->url, FAV_FLAME); break;
    }
}

/* ---------- overlay: menu, toast ---------- */
static void draw_menu(cairo_t *cr) {
    int W = win_w;
    double mw = 228, mh = 232;
    double mx = W - mw - 14, my = TAB_H + TOOL_H + 4;
    /* sombra */
    for (int i = 4; i >= 1; i--) {
        fill_rrect(cr, mx - i, my - i + 4, mw + 2 * i, mh + 2 * i, 14 + i, rgba(0, 0, 0, 0.05));
    }
    panel(cr, mx, my, mw, mh, 14, rgba(0.085, 0.095, 0.115, 0.98), rgba(1, 1, 1, 0.12));
    static const char *items[8] = {"Nova aba", "Nova janela", "Histórico", "Downloads", "Favoritos", "Extensões", "Configurações", "Sobre o FlameBrowser"};
    static const int icons[8] = {0, 1, 2, 3, 4, 5, 6, 7};
    for (int i = 0; i < 8; i++) {
        if (i == 2 || i == 5 || i == 7) {
            cairo_set_source_rgba(cr, 1, 1, 1, 0.07);
            cairo_set_line_width(cr, 1);
            cairo_move_to(cr, mx + 12, my + 8 + i * 27 + 0.5);
            cairo_line_to(cr, mx + mw - 12, my + 8 + i * 27 + 0.5);
            cairo_stroke(cr);
        }
        double cx = mx + 24, cy = my + 21 + i * 27;
        int hov = is_hover(HIT_MENU_ITEM, i);
        if (hov) fill_rrect(cr, mx + 6, my + 9 + i * 27, mw - 12, 24, 7, rgba(1, 1, 1, 0.13));
        stroke_setup(cr, hov ? rgba(1, 1, 1, 0.95) : rgba(0.74, 0.78, 0.84, 0.85), 1.55);
        switch (icons[i]) {
            case 0: ic_plus(cr, cx, cy, 13); break;
            case 1: ic_grid(cr, cx, cy, 13); break;
            case 2: ic_reload(cr, cx, cy, 13); break;
            case 3: ic_download(cr, cx, cy, 13); break;
            case 4: ic_star(cr, cx, cy, 14, 0); break;
            case 5: ic_grid(cr, cx, cy, 13); break;
            case 6: cairo_arc(cr, cx, cy, 5.0, 0, 2 * PI); cairo_move_to(cr, cx, cy); cairo_line_to(cr, cx, cy - 3); cairo_move_to(cr, cx, cy); cairo_line_to(cr, cx + 2.5, cy + 1.5); cairo_stroke(cr); break;
            default: flame_path(cr, cx, cy, 14); cairo_stroke(cr); break;
        }
        draw_text_left_cy(cr, items[i], 11.5, 500, hov ? rgba(0.97, 0.98, 0.99, 0.97) : rgba(0.82, 0.86, 0.91, 0.92), mx + 44, cy, mw - 56, 0);
        add_hit(HIT_MENU_ITEM, mx + 6, my + 9 + i * 27, mw - 12, 24, i);
    }
}

static void draw_overlays(cairo_t *cr) {
    if (menu_open) draw_menu(cr);
    if (toast_until > now_ms()) {
        double tw = 0;
        int w = 0, h = 0;
        (void)tw;
        text_size(cr, toast_msg, 11.5, 500, 0, &w, &h);
        double ph = 32, pw = w + 42;
        double px = win_w / 2.0 - pw / 2.0, py = win_h - 48;
        panel(cr, px, py, pw, ph, 16, rgba(0.075, 0.085, 0.105, 0.97), rgba(1, 1, 1, 0.12));
        draw_text_center_cy(cr, toast_msg, 11.5, 500, rgba(0.92, 0.94, 0.96, 0.96), win_w / 2.0, py + ph / 2.0, 0);
    }
}

/* ---------- frame completo ---------- */
static void draw_app(cairo_t *cr) {
    int W = win_w, H = win_h;
    double pt0 = mono_ms(), pt1, pt2, pt3, pt4, pt5;
    n_hits = 0;

    cairo_set_operator(cr, CAIRO_OPERATOR_SOURCE);
    cairo_set_source_rgba(cr, 0, 0, 0, 0);
    cairo_paint(cr);
    cairo_set_operator(cr, CAIRO_OPERATOR_OVER);

    cairo_save(cr);
    rrect(cr, 0.5, 0.5, W - 1, H - 1, CORNER);
    cairo_clip(cr);

    /* base de vidro escuro */
    cairo_pattern_t *base = cairo_pattern_create_linear(0, 0, 0, H);
    cairo_pattern_add_color_stop_rgba(base, 0, 0.075, 0.083, 0.100, have_argb ? 0.90 : 1.0);
    cairo_pattern_add_color_stop_rgba(base, 1, 0.043, 0.048, 0.060, have_argb ? 0.94 : 1.0);
    cairo_rectangle(cr, 0, 0, W, H);
    cairo_set_source(cr, base);
    cairo_fill(cr);
    cairo_pattern_destroy(base);

    /* conteúdo */
    pt1 = mono_ms();
    cairo_save(cr);
    cairo_rectangle(cr, 0, CONTENT_Y, W, H - CONTENT_Y);
    cairo_clip(cr);
    draw_page(cr, W, H);
    cairo_restore(cr);
    pt2 = mono_ms();

    /* textura de vidro na chrome (bem leve) */
    cairo_pattern_t *glass = cairo_pattern_create_linear(0, 0, 0, CONTENT_Y);
    cairo_pattern_add_color_stop_rgba(glass, 0, 1, 1, 1, 0.025);
    cairo_pattern_add_color_stop_rgba(glass, 0.55, 1, 1, 1, 0.0);
    cairo_rectangle(cr, 0, 0, W, CONTENT_Y);
    cairo_set_source(cr, glass);
    cairo_fill(cr);
    cairo_pattern_destroy(glass);

    pt3 = mono_ms();
    draw_tabs(cr);
    draw_toolbar(cr);
    draw_bookmarks(cr);
    draw_overlays(cr);
    pt4 = mono_ms();

    cairo_restore(cr);

    /* borda externa */
    rrect(cr, 0.5, 0.5, W - 1, H - 1, CORNER);
    cairo_set_source_rgba(cr, 1, 1, 1, 0.11);
    cairo_set_line_width(cr, 1);
    cairo_stroke(cr);
    /* highlight superior */
    cairo_move_to(cr, CORNER, 1.5);
    cairo_line_to(cr, W - CORNER, 1.5);
    cairo_set_source_rgba(cr, 1, 1, 1, 0.075);
    cairo_stroke(cr);
    pt5 = mono_ms();
    if (getenv("THORIUM_STATS")) {
        fprintf(stderr, "  parts: base %.1f | page %.1f | glass %.1f | chrome %.1f | border %.1f\n",
                pt1 - pt0, pt2 - pt1, pt3 - pt2, pt4 - pt3, pt5 - pt4);
    }
}

/*
 * Back buffer em memória: desenha o frame inteiro no buffer ARGB e só então
 * copia tudo de uma vez para a janela X11 (um único paint). Evita piscar
 * quando o compositor/ARGB recebe limpezas e redesenhos parciais.
 */
static void render(void) {
    if (defer_rendering) { need_render = 1; return; }
    struct timespec rt0, rt1;
    clock_gettime(CLOCK_MONOTONIC, &rt0);
    if (!backbuf ||
        cairo_image_surface_get_width(backbuf) != win_w ||
        cairo_image_surface_get_height(backbuf) != win_h) {
        if (backbuf) cairo_surface_destroy(backbuf);
        backbuf = cairo_image_surface_create(CAIRO_FORMAT_ARGB32, win_w, win_h);
    }
    cairo_t *cr = cairo_create(backbuf);
    draw_app(cr);
    invalidate_text_cache();
    cairo_destroy(cr);
    cairo_surface_flush(backbuf);
    clock_gettime(CLOCK_MONOTONIC, &rt1);
    double draw_ms = (rt1.tv_sec - rt0.tv_sec) * 1000.0 + (rt1.tv_nsec - rt0.tv_nsec) / 1e6;

    /* apresenta o frame completo de uma vez */
    cairo_t *wcr = cairo_create(surface);
    cairo_set_operator(wcr, CAIRO_OPERATOR_SOURCE);
    cairo_set_source_surface(wcr, backbuf, 0, 0);
    cairo_paint(wcr);
    cairo_destroy(wcr);
    cairo_surface_flush(surface);
    XFlush(dpy);
    frames_drawn++;
    if (getenv("THORIUM_STATS")) {
        struct timespec rt2;
        clock_gettime(CLOCK_MONOTONIC, &rt2);
        double total = (rt2.tv_sec - rt0.tv_sec) * 1000.0 + (rt2.tv_nsec - rt0.tv_nsec) / 1e6;
        fprintf(stderr, "frame %llu: %.2f ms (draw %.2f + present %.2f)\n", frames_drawn, total, draw_ms, total - draw_ms);
    }
}

static void update_hover(void) {
    int idx = hit_at(mouse_x, mouse_y);
    int nt = HIT_NONE, na = -1;
    if (idx >= 0) { nt = hits[idx].type; na = hits[idx].arg; }
    if (nt != hover_type || na != hover_arg) {
        hover_type = nt;
        hover_arg = na;
        int mode = (nt == HIT_NONE) ? 0 : ((nt == HIT_OMNIBOX || nt == HIT_SEARCH) ? 2 : 1);
        if (mode != cursor_mode && cursor_default) {
            cursor_mode = mode;
            XDefineCursor(dpy, win, mode == 2 ? cursor_text : (mode == 1 ? cursor_hand : cursor_default));
        }
        render();
    }
}

/* ---------- ações ---------- */
static void focus_omnibox(void) {
    editing = 1;
    edit_fresh = 1;
    menu_open = 0;
    if (tabs[active_tab].page == PAGE_NEWTAB) edit_buf[0] = 0;
    else snprintf(edit_buf, sizeof(edit_buf), "%s", tabs[active_tab].url);
}

static void commit_omnibox(void) {
    editing = 0;
    if (edit_buf[0]) {
        /* prévia: apenas atualiza a URL exibida na aba ativa */
        if (tabs[active_tab].page != PAGE_NEWTAB) {
            snprintf(tabs[active_tab].url, sizeof(tabs[active_tab].url), "%s", edit_buf);
        }
        set_toast("Prévia visual — navegação real chega na integração com o FlameBrowser.");
    }
    edit_buf[0] = 0;
}

static void activate_tab(int idx) {
    if (idx < 0 || idx >= n_tabs) return;
    if (active_tab != idx) page_scroll = 0;
    active_tab = idx;
    editing = 0;
    edit_buf[0] = 0;
    menu_open = 0;
}

static void toggle_maximize(void) {
    Atom wm_state = XInternAtom(dpy, "_NET_WM_STATE", False);
    Atom vert = XInternAtom(dpy, "_NET_WM_STATE_MAXIMIZED_VERT", False);
    Atom horz = XInternAtom(dpy, "_NET_WM_STATE_MAXIMIZED_HORZ", False);
    XEvent ev;
    memset(&ev, 0, sizeof(ev));
    ev.type = ClientMessage;
    ev.xclient.window = win;
    ev.xclient.message_type = wm_state;
    ev.xclient.format = 32;
    static int is_max = 0;
    is_max = !is_max;
    ev.xclient.data.l[0] = is_max ? 1 : 2; /* add / remove */
    ev.xclient.data.l[1] = vert;
    ev.xclient.data.l[2] = horz;
    ev.xclient.data.l[3] = 1;
    XSendEvent(dpy, DefaultRootWindow(dpy), False, SubstructureRedirectMask | SubstructureNotifyMask, &ev);
    XFlush(dpy);
}

static void handle_click(int btn_idx) {
    if (btn_idx < 0) {
        if (menu_open) { menu_open = 0; render(); }
        if (editing) { editing = 0; edit_buf[0] = 0; render(); }
        return;
    }
    Hit h = hits[btn_idx];
    switch (h.type) {
        case HIT_TAB: activate_tab(h.arg); break;
        case HIT_TAB_CLOSE: close_tab(h.arg); break;
        case HIT_NEWTAB: new_tab(); break;
        case HIT_MIN: XIconifyWindow(dpy, win, screen_id); break;
        case HIT_MAX: toggle_maximize(); break;
        case HIT_CLOSE: exit(0); break;
        case HIT_BACK: set_toast("Voltar — histórico será conectado ao FlameBrowser."); break;
        case HIT_FWD: break;
        case HIT_RELOAD: set_toast("Recarregando prévia da interface…"); break;
        case HIT_OMNIBOX:
        case HIT_SEARCH: focus_omnibox(); break;
        case HIT_STAR:
            star_on = !star_on;
            set_toast(star_on ? "Adicionado aos favoritos." : "Removido dos favoritos.");
            break;
        case HIT_DOWNLOAD: set_toast("Downloads: nenhum download em andamento."); break;
        case HIT_EXT: set_toast("Extensões: painel chega na integração."); break;
        case HIT_PROFILE: set_toast("Perfil local · lucasds"); break;
        case HIT_MENU: menu_open = !menu_open; editing = 0; break;
        case HIT_BOOKMARK:
            if (h.arg >= 0 && h.arg < 4) activate_tab(h.arg);
            else set_toast("Favorito da prévia visual.");
            break;
        case HIT_ALLBOOK: set_toast("Gerenciador de favoritos chega na integração."); break;
        case HIT_SHORTCUT: {
            static const char *msgs[6] = {
                "FlameBrowser — portal de downloads do fork.",
                "Abrindo github.com/cookiepy0/flamebrowser…",
                "FlameWM — documentação e configuração.",
                "Documentação — guia de uso do FlameBrowser.",
                "YouTube — prévia de mídia.",
                "E-mail — cliente web."
            };
            if (h.arg >= 0 && h.arg < 6) set_toast(msgs[h.arg]);
            break;
        }
        case HIT_RECENT: activate_tab(h.arg); break;
        case HIT_MENU_ITEM:
            menu_open = 0;
            if (h.arg == 0) new_tab();
            else if (h.arg == 6) set_toast("Configurações chegam na integração com o FlameBrowser.");
            else if (h.arg == 7) set_toast("FlameBrowser UI · prévia standalone em C + Cairo.");
            else set_toast("Item do menu — prévia visual.");
            break;
        default: break;
    }
    render();
}

/* ---------- eventos X11 ---------- */
static void handle_key(XKeyEvent *ke) {
    char buf[16];
    KeySym ks = 0;
    int len = XLookupString(ke, buf, sizeof(buf) - 1, &ks, NULL);
    int ctrl = (ke->state & ControlMask) != 0;

    if (ctrl) {
        switch (ks) {
            case XK_t: case XK_T: new_tab(); render(); return;
            case XK_w: case XK_W: close_tab(active_tab); render(); return;
            case XK_l: case XK_L: focus_omnibox(); render(); return;
            case XK_r: case XK_R: set_toast("Recarregando prévia da interface…"); render(); return;
            case XK_b: case XK_B: set_toast("Barra de favoritos fixa nesta prévia."); render(); return;
            case XK_Tab: activate_tab((active_tab + 1) % n_tabs); render(); return;
            default: break;
        }
        return;
    }
    if (ks == XK_Escape) {
        if (menu_open) menu_open = 0;
        else if (editing) { editing = 0; edit_buf[0] = 0; }
        render();
        return;
    }
    if (ks == XK_Tab) {
        activate_tab((active_tab + 1) % n_tabs);
        render();
        return;
    }
    if (editing) {
        if (ks == XK_Return || ks == XK_KP_Enter) {
            commit_omnibox();
        } else if (ks == XK_BackSpace) {
            if (edit_fresh) { edit_buf[0] = 0; edit_fresh = 0; }
            else {
                size_t l = strlen(edit_buf);
                if (l > 0) {
                    l--;
                    while (l > 0 && ((unsigned char)edit_buf[l] & 0xC0) == 0x80) l--;
                    edit_buf[l] = 0;
                }
            }
        } else if (len > 0 && !ctrl) {
            if (edit_fresh) { edit_buf[0] = 0; edit_fresh = 0; }
            size_t l = strlen(edit_buf);
            if (l + (size_t)len < sizeof(edit_buf) - 1) {
                memcpy(edit_buf + l, buf, len);
                edit_buf[l + len] = 0;
            }
        }
        render();
        return;
    }
    /* atalhos sem foco no omnibox */
    if (ks == XK_plus || ks == XK_equal) { new_tab(); render(); }
    else if (ks == XK_F5) { set_toast("Recarregando prévia da interface…"); render(); }
}

static void init_tabs(void) {
    n_tabs = 4;
    tabs[0] = (Tab){"Nova aba", "flame://nova-aba", FAV_FLAME, PAGE_NEWTAB};
    tabs[1] = (Tab){"FlameBrowser · GitHub", "github.com/cookiepy0/flamebrowser", FAV_GITHUB, PAGE_GITHUB};
    tabs[2] = (Tab){"FlameWM — Docs", "github.com/flamewm/flamewm", FAV_DOC, PAGE_DOCS};
    tabs[3] = (Tab){"YouTube", "youtube.com", FAV_YT, PAGE_YOUTUBE};
    active_tab = 0;
}

int main(int argc, char **argv) {
    (void)argc; (void)argv;
    init_tabs();

    dpy = XOpenDisplay(NULL);
    if (!dpy) {
        fprintf(stderr, "flamebrowser: não foi possível abrir o display X11 (DISPLAY=%s)\n", getenv("DISPLAY") ? getenv("DISPLAY") : "");
        return 1;
    }
    screen_id = DefaultScreen(dpy);
    Window root = RootWindow(dpy, screen_id);

    XVisualInfo vinfo;
    if (XMatchVisualInfo(dpy, screen_id, 32, TrueColor, &vinfo)) {
        visual = vinfo.visual;
        depth = 32;
        cmap = XCreateColormap(dpy, root, visual, AllocNone);
        have_argb = 1;
    } else {
        visual = DefaultVisual(dpy, screen_id);
        depth = DefaultDepth(dpy, screen_id);
        cmap = DefaultColormap(dpy, screen_id);
    }

    XSetWindowAttributes attrs;
    memset(&attrs, 0, sizeof(attrs));
    attrs.colormap = cmap;
    attrs.border_pixel = 0;
    attrs.background_pixel = 0;
    attrs.event_mask = ExposureMask | StructureNotifyMask | PointerMotionMask |
                       ButtonPressMask | ButtonReleaseMask | KeyPressMask |
                       LeaveWindowMask | EnterWindowMask;
    win = XCreateWindow(dpy, root, 12, 24, win_w, win_h, 0, depth, InputOutput, visual,
                        CWColormap | CWBorderPixel | CWBackPixel | CWEventMask, &attrs);

    XStoreName(dpy, win, "FlameBrowser");
    XClassHint class_hint = {(char *)"flamebrowser", (char *)"FlameBrowser"};
    XSetClassHint(dpy, win, &class_hint);

    /* sem decoração do WM: a chrome do browser desenha a própria barra */
    {
        typedef struct { unsigned long flags, functions, decorations; long input_mode; unsigned long status; } MotifHints;
        Atom prop = XInternAtom(dpy, "_MOTIF_WM_HINTS", False);
        MotifHints mh = {2, 0, 0, 0, 0};
        XChangeProperty(dpy, win, prop, prop, 32, PropModeReplace, (unsigned char *)&mh, 5);
    }
    {
        Atom wm_type = XInternAtom(dpy, "_NET_WM_WINDOW_TYPE", False);
        Atom wm_normal = XInternAtom(dpy, "_NET_WM_WINDOW_TYPE_NORMAL", False);
        XChangeProperty(dpy, win, wm_type, XA_ATOM, 32, PropModeReplace, (unsigned char *)&wm_normal, 1);
    }
    {
        XSizeHints sh;
        memset(&sh, 0, sizeof(sh));
        sh.flags = PSize | PMinSize;
        sh.width = win_w; sh.height = win_h;
        sh.min_width = 760; sh.min_height = 520;
        XSetWMNormalHints(dpy, win, &sh);
    }
    {
        Atom wm_delete = XInternAtom(dpy, "WM_DELETE_WINDOW", False);
        XSetWMProtocols(dpy, win, &wm_delete, 1);
    }

    cursor_default = XCreateFontCursor(dpy, XC_left_ptr);
    cursor_hand = XCreateFontCursor(dpy, XC_hand2);
    cursor_text = XCreateFontCursor(dpy, XC_xterm);
    XDefineCursor(dpy, win, cursor_default);

    XMoveWindow(dpy, win, 12, 24);
    XMapWindow(dpy, win);

    if (have_argb) {
        XRenderPictFormat *fmt = XRenderFindVisualFormat(dpy, visual);
        if (fmt) surface = cairo_xlib_surface_create_with_xrender_format(dpy, win, DefaultScreenOfDisplay(dpy), fmt, win_w, win_h);
    }
    if (!surface) surface = cairo_xlib_surface_create(dpy, win, visual, win_w, win_h);
    cairo_xlib_surface_set_size(surface, win_w, win_h);

    long long t0 = now_ms();
    render();
    fprintf(stdout, "FlameBrowser UI: %dx%d | visual %d-bit%s | primeiro frame %lld ms | PID %d\n",
            win_w, win_h, depth, have_argb ? " ARGB (vidro/blur do FlameWM)" : "", now_ms() - t0, (int)getpid());
    fflush(stdout);

    Atom wm_delete = XInternAtom(dpy, "WM_DELETE_WINDOW", False);
    int running = 1;
    while (running) {
        /* adia o desenho: vários MotionNotify seguidos viram UM frame */
        defer_rendering = 1;
        while (XPending(dpy)) {
            XEvent ev;
            XNextEvent(dpy, &ev);
            switch (ev.type) {
                case Expose:
                    if (ev.xexpose.count == 0) render();
                    break;
                case ConfigureNotify:
                    if (ev.xconfigure.width != win_w || ev.xconfigure.height != win_h) {
                        win_w = ev.xconfigure.width;
                        win_h = ev.xconfigure.height;
                        if (win_w < 640) win_w = 640;
                        if (win_h < 420) win_h = 420;
                        cairo_xlib_surface_set_size(surface, win_w, win_h);
                        render();
                    }
                    break;
                case MotionNotify:
                    mouse_x = ev.xmotion.x;
                    mouse_y = ev.xmotion.y;
                    update_hover();
                    break;
                case LeaveNotify:
                    mouse_x = mouse_y = -1;
                    update_hover();
                    break;
                case ButtonPress:
                    if (ev.xbutton.button == 1) {
                        mouse_x = ev.xbutton.x;
                        mouse_y = ev.xbutton.y;
                        handle_click(hit_at(mouse_x, mouse_y));
                    } else if (ev.xbutton.button == 4) {
                        page_scroll += 24; /* reservado para páginas roláveis */
                    } else if (ev.xbutton.button == 5) {
                        page_scroll -= 24;
                    }
                    break;
                case KeyPress:
                    handle_key(&ev.xkey);
                    break;
                case ClientMessage:
                    if ((Atom)ev.xclient.data.l[0] == wm_delete) running = 0;
                    break;
                case DestroyNotify:
                    running = 0;
                    break;
                default: break;
            }
        }
        defer_rendering = 0;
        if (!running) break;
        if (need_render) {
            need_render = 0;
            render();
        }

        /* acorda no próximo minuto (relógio) ou quando um toast expira */
        long long now = now_ms();
        long long wait = 60000;
        time_t t = time(NULL);
        struct tm tmv;
        localtime_r(&t, &tmv);
        wait = (60 - tmv.tm_sec) * 1000LL - 50;
        if (wait < 250) wait = 250;
        if (toast_until > now && toast_until - now < wait) wait = toast_until - now + 10;
        struct pollfd pfd = {ConnectionNumber(dpy), POLLIN, 0};
        poll(&pfd, 1, (int)wait);

        long long nm = (long long)time(NULL) / 60;
        if (nm != last_minute) {
            last_minute = nm;
            render();
        } else if (toast_msg[0] && toast_until <= now_ms()) {
            render();
        }
    }

    if (backbuf) cairo_surface_destroy(backbuf);
    if (ntp_bg) cairo_surface_destroy(ntp_bg);
    invalidate_text_cache();
    for (int i = 0; i < g_fd_n; i++) pango_font_description_free(g_fd_cache[i]);
    cairo_surface_destroy(surface);
    XDestroyWindow(dpy, win);
    XCloseDisplay(dpy);
    return 0;
}
