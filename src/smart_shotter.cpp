/*
 * SmartShotter — implementação (GTK3 + WebKit2GTK-4.1).
 *
 * O raio-X de texto/gatilhos roda num mundo JavaScript isolado do WebKit
 * (WebKitScriptWorld nomeado). Scripts da página não enxergam variáveis,
 * protótipos nem alterações desse mundo, e o script só lê layout/DOM.
 */
#include "smart_shotter.hpp"

#include <algorithm>
#include <cmath>
#include <cstdlib>
#include <cstring>
#include <utility>

#ifndef ATK_XY_WIDGET
/* ATK 2.62 não expõe ATK_XY_WIDGET; WINDOW é relativo à janela de topo.
 * Convertemos para coordenadas da WebView subtraindo o deslocamento dela. */
#define ATK_XY_WIDGET ATK_XY_WINDOW
#endif

namespace {

constexpr guint kIdleActiveSecs = 25;
constexpr guint kIdleHiddenSecs = 50;
constexpr int kAtkMaxDepth = 128;
constexpr guint kWakeSettleMs = 25;
constexpr guint kWakeWatchdogSecs = 20;
constexpr guint kStateRestorePasses = 3;
constexpr guint kStateRestoreIntervalMs = 150;
constexpr gint64 kDomActivityWindowMs = 10000;
constexpr guint kHiddenSecsUnderPressure = 15;
constexpr double kPressureHighFraction = 0.12;
constexpr const char *kIsolatedWorld = "smartshotter";

/*
 * Observador de atividade no mundo isolado. Instalado como UserScript no
 * início do documento; scripts da página não enxergam o observador nem seus
 * contadores (o DOM é apenas observado, nunca alterado).
 */
constexpr const char *kActivityScript = R"JS(
(function () {
  if (window.__smartShotterActivity) return;
  var a = { mutations: 0, last: 0, observer: null };
  try {
    var mo = new MutationObserver(function (list) {
      a.mutations += list.length;
      a.last = Date.now();
    });
    mo.observe(document, {
      subtree: true, childList: true, attributes: true, characterData: true
    });
    a.observer = mo;
  } catch (e) {}
  window.__smartShotterActivity = a;
})();
)JS";

/* Coordenador global de snapshots e pressão de memória. */
SmartTab *g_snapshot_tab = nullptr;
std::vector<SmartTab *> g_live_tabs;
gint64 g_pressure_check_us = 0;
bool g_pressure_high = false;
int g_pressure_avail_mb = -1;
gint64 g_pressure_total_mb = -1;

/*
 * Extração somente-leitura executada no mundo isolado. Não cria globais, não
 * registra listeners e não modifica o DOM; portanto não deixa rastros para os
 * scripts da página. Retorna { ok, focused, texts[], triggers[] } em pixels
 * CSS relativos ao viewport (o chamador aplica o zoom da WebView).
 */
constexpr const char *kExtractScript = R"JS(
(function () {
  var out = { ok: true, focused: false, active: false, animations: 0, media: 0,
              mutations: 0, mut_age_ms: -1, observer: false, state: null,
              texts: [], triggers: [] };
  try {
    var doc = document;
    var win = window;
    var root = doc.documentElement;
    if (!root) return out;
    var vw = win.innerWidth || root.clientWidth || 0;
    var vh = win.innerHeight || root.clientHeight || 0;
    function cssVisible(el) {
      if (!el) return false;
      var tag = (el.tagName || '').toUpperCase();
      if (tag === 'SCRIPT' || tag === 'STYLE' || tag === 'NOSCRIPT' ||
          tag === 'TEMPLATE' || tag === 'HEAD' || tag === 'META' || tag === 'LINK')
        return false;
      var cs = win.getComputedStyle(el);
      if (cs) {
        if (cs.display === 'none' || cs.visibility === 'hidden' ||
            cs.visibility === 'collapse')
          return false;
        var op = parseFloat(cs.opacity);
        if (!isNaN(op) && op <= 0) return false;
      }
      return true;
    }
    function inView(r) {
      if (!r || !(r.width > 0) || !(r.height > 0)) return false;
      return r.right > 0 && r.bottom > 0 && r.left < vw && r.top < vh;
    }
    function domPath(el) {
      var p = [];
      var cur = el;
      while (cur && cur !== doc.documentElement) {
        var par = cur.parentNode;
        if (!par) return null;
        var idx = 0;
        var sib = par.firstElementChild;
        while (sib && sib !== cur) { sib = sib.nextElementSibling; idx++; }
        if (!sib) return null;
        p.unshift(idx);
        cur = par;
      }
      return cur ? p : null;
    }
    function captureState() {
      var st = {
        x: win.scrollX || win.pageXOffset || 0,
        y: win.scrollY || win.pageYOffset || 0,
        fields: [],
        scrolls: []
      };
      try {
        var fs = doc.querySelectorAll('input,textarea,select,[contenteditable=""],[contenteditable="true"]');
        for (var fi = 0; fi < fs.length && st.fields.length < 2000; fi++) {
          var el = fs[fi];
          var path = domPath(el);
          if (!path) continue;
          var tag = (el.tagName || '').toUpperCase();
          if (tag === 'INPUT') {
            var type = (el.type || 'text').toLowerCase();
            if (type === 'file' || type === 'button' || type === 'submit' ||
                type === 'reset' || type === 'image')
              continue;
            if (type === 'checkbox' || type === 'radio')
              st.fields.push({ p: path, k: 'c', v: !!el.checked });
            else
              st.fields.push({ p: path, k: 'v', v: String(el.value) });
          } else if (tag === 'TEXTAREA') {
            st.fields.push({ p: path, k: 'v', v: String(el.value) });
          } else if (tag === 'SELECT') {
            var sel = [];
            for (var oi = 0; oi < el.options.length; oi++)
              if (el.options[oi].selected) sel.push(oi);
            st.fields.push({ p: path, k: 's', v: sel });
          } else if (el.isContentEditable) {
            st.fields.push({ p: path, k: 'h', v: el.innerHTML });
          }
        }
      } catch (e) {}
      try {
        /* contenteditable herdado/plaintext-only que o seletor acima não pega. */
        var ce = doc.querySelectorAll('body *');
        for (var ci = 0; ci < ce.length && st.fields.length < 2500; ci++) {
          var cel = ce[ci];
          if (!cel.isContentEditable) continue;
          if (cel.parentElement && cel.parentElement.isContentEditable) continue;
          var cattr = cel.getAttribute('contenteditable');
          if (cattr === '' || cattr === 'true') continue;
          var cp = domPath(cel);
          if (cp) st.fields.push({ p: cp, k: 'h', v: cel.innerHTML });
        }
      } catch (e) {}
      try {
        var all = doc.querySelectorAll('*');
        for (var si = 0; si < all.length && st.scrolls.length < 2000; si++) {
          var se = all[si];
          if (se.scrollTop || se.scrollLeft) {
            var sp = domPath(se);
            if (sp) st.scrolls.push({ p: sp, x: se.scrollLeft, y: se.scrollTop });
          }
        }
      } catch (e) {}
      return st;
    }
    var active = doc.activeElement;
    if (active) {
      var atag = (active.tagName || '').toUpperCase();
      if (atag === 'TEXTAREA' || active.isContentEditable) {
        out.focused = true;
      } else if (atag === 'INPUT') {
        var atyp = (active.type || 'text').toLowerCase();
        if (atyp !== 'button' && atyp !== 'submit' && atyp !== 'reset' &&
            atyp !== 'checkbox' && atyp !== 'radio' && atyp !== 'file' &&
            atyp !== 'hidden' && atyp !== 'range' && atyp !== 'color' &&
            atyp !== 'image')
          out.focused = true;
      }
    }
    var body = doc.body || root;
    if (body) {
      var walker = doc.createTreeWalker(body, 4, null, false);
      var node;
      var visited = 0;
      while ((node = walker.nextNode())) {
        if (++visited > 8000) break;
        var raw = node.nodeValue;
        if (!raw) continue;
        var txt = raw.replace(/\s+/g, ' ').trim();
        if (!txt) continue;
        var par = node.parentElement;
        if (!par || !cssVisible(par)) continue;
        var range = doc.createRange();
        range.selectNodeContents(node);
        var rect = range.getBoundingClientRect();
        if (!inView(rect)) continue;
        out.texts.push({
          x: rect.left,
          y: rect.top,
          w: rect.width,
          h: rect.height,
          text: txt
        });
        if (out.texts.length >= 3000) break;
      }
    }
    var selector = 'a[href],button,input:not([type="hidden"]),select,textarea,' +
      'summary,[role="button"],[role="link"],[role="menuitem"],' +
      '[role="menuitemcheckbox"],[role="menuitemradio"],[role="checkbox"],' +
      '[role="radio"],[role="tab"],[onclick],[contenteditable=""],' +
      '[contenteditable="true"]';
    var els = null;
    try { els = doc.querySelectorAll(selector); } catch (e) { els = null; }
    if (els) {
      for (var i = 0; i < els.length && out.triggers.length < 3000; i++) {
        var el = els[i];
        if (!el || !cssVisible(el)) continue;
        if (el.tagName && el.tagName.toUpperCase() === 'INPUT' &&
            (el.type || '').toLowerCase() === 'hidden')
          continue;
        var r = el.getBoundingClientRect();
        if (!inView(r)) continue;
        out.triggers.push({ x: r.left, y: r.top, w: r.width, h: r.height });
      }
    }
    try {
      var list = doc.getAnimations ? doc.getAnimations() : [];
      for (var ai = 0; ai < list.length; ai++) {
        if (list[ai] && list[ai].playState === 'running') out.animations++;
      }
    } catch (e) {}
    try {
      var ms = doc.querySelectorAll('video,audio');
      for (var mi = 0; mi < ms.length; mi++) {
        var m = ms[mi];
        if (m && !m.paused && !m.ended && m.readyState > 2) out.media++;
      }
    } catch (e) {}
    try {
      var act = window.__smartShotterActivity;
      if (act) {
        out.observer = true;
        out.mutations = act.mutations || 0;
        if (act.last) out.mut_age_ms = Date.now() - act.last;
      }
    } catch (e) {}
    out.active = out.animations > 0 || out.media > 0;
    out.state = JSON.stringify(captureState());
  } catch (e) {
    out.ok = false;
  }
  return out;
})()
)JS";

bool smart_debug_enabled() {
    const char *v = getenv("FLAME_SMART_DEBUG");
    return v && *v && strcmp(v, "0") != 0;
}

void smart_debug(const char *fmt, ...) G_GNUC_PRINTF(1, 2);
void smart_debug(const char *fmt, ...) {
    if (!smart_debug_enabled()) return;
    va_list ap;
    va_start(ap, fmt);
    fprintf(stderr, "[smart] ");
    vfprintf(stderr, fmt, ap);
    fputc('\n', stderr);
    fflush(stderr);
    va_end(ap);
}

void smart_tab_ref(SmartTab *tab) {
    if (tab) tab->refs++;
}

void smart_tab_unref(SmartTab *tab) {
    if (!tab) return;
    if (--tab->refs == 0) delete tab;
}

bool tab_is_active(SmartTab *tab) {
    if (!tab || !tab->hooks.is_active) return false;
    return tab->hooks.is_active(tab->hooks.user_data, tab) != 0;
}

bool tab_pressure_high(void);

guint idle_seconds_for(SmartTab *tab) {
    if (tab_is_active(tab)) return kIdleActiveSecs;
    if (tab_pressure_high()) return kHiddenSecsUnderPressure;
    return kIdleHiddenSecs;
}

void cancel_snapshot(SmartTab *tab) {
    if (!tab) return;
    tab->snapshot_gen++;
    if (tab->snapshot_cancellable) {
        g_cancellable_cancel(tab->snapshot_cancellable);
        g_object_unref(tab->snapshot_cancellable);
        tab->snapshot_cancellable = nullptr;
    }
}

gboolean on_idle_timeout(gpointer data);

void arm_idle_timer(SmartTab *tab, guint secs) {
    if (tab->idle_timer_id) {
        g_source_remove(tab->idle_timer_id);
        tab->idle_timer_id = 0;
    }
    if (secs < 1) secs = 1;
    tab->idle_timer_id = g_timeout_add_seconds(secs, on_idle_timeout, tab);
}

void schedule_idle(SmartTab *tab) {
    if (!tab || tab->destroyed) return;
    tab->last_activity_us = g_get_monotonic_time();
    arm_idle_timer(tab, idle_seconds_for(tab));
}

void release_transient_resources(SmartTab *tab) {
    if (!tab) return;
    if (tab->screenshot) {
        cairo_surface_destroy(tab->screenshot);
        tab->screenshot = nullptr;
    }
    if (tab->screenshot_png) {
        g_bytes_unref(tab->screenshot_png);
        tab->screenshot_png = nullptr;
    }
    if (tab->saved_session) {
        webkit_web_view_session_state_unref(tab->saved_session);
        tab->saved_session = nullptr;
    }
    tab->state_json.clear();
    tab->texts.clear();
    tab->triggers.clear();
}

void abort_snapshot(SmartTab *tab) {
    if (!tab || tab->destroyed) return;
    cancel_snapshot(tab);
    if (g_snapshot_tab == tab) g_snapshot_tab = nullptr;
    release_transient_resources(tab);
    tab->state = TabState::ACTIVE;
    schedule_idle(tab);
}

bool tab_pressure_high(void) {
    if (getenv("FLAME_SMART_NO_PRESSURE")) return false;
    gint64 now = g_get_monotonic_time();
    if (g_pressure_check_us > 0 && now - g_pressure_check_us < 5 * G_USEC_PER_SEC)
        return g_pressure_high;
    g_pressure_check_us = now;
    g_pressure_high = false;
    g_pressure_avail_mb = -1;
    g_pressure_total_mb = -1;
    FILE *f = fopen("/proc/meminfo", "r");
    if (!f) return false;
    char line[256];
    long total_kb = 0, avail_kb = 0;
    while (fgets(line, sizeof(line), f)) {
        if (g_str_has_prefix(line, "MemTotal:")) total_kb = strtol(line + 9, nullptr, 10);
        else if (g_str_has_prefix(line, "MemAvailable:")) avail_kb = strtol(line + 13, nullptr, 10);
    }
    fclose(f);
    if (total_kb > 0) {
        g_pressure_total_mb = total_kb / 1024;
        g_pressure_avail_mb = avail_kb / 1024;
        g_pressure_high = (double)avail_kb / (double)total_kb < kPressureHighFraction;
    }
    if (g_pressure_high)
        smart_debug("pressão de RAM alta: disponível=%dMB total=%lldMB",
                    g_pressure_avail_mb, (long long)g_pressure_total_mb);
    return g_pressure_high;
}

/* ---------- ATK: juiz e raio-X (zero JS) ---------- */

bool object_is_focused_editable(AtkObject *obj) {
    if (!obj) return false;
    AtkRole role = atk_object_get_role(obj);
    if (role != ATK_ROLE_ENTRY && role != ATK_ROLE_TEXT && role != ATK_ROLE_PASSWORD_TEXT)
        return false;
    AtkStateSet *set = atk_object_ref_state_set(obj);
    bool focused = set && atk_state_set_contains_state(set, ATK_STATE_FOCUSED);
    if (set) g_object_unref(set);
    return focused;
}

bool scan_focused_editable(AtkObject *obj, int depth) {
    if (!obj) return false;
    if (object_is_focused_editable(obj)) return true;
    if (depth >= kAtkMaxDepth) return false;
    gint n = atk_object_get_n_accessible_children(obj);
    for (gint i = 0; i < n; i++) {
        AtkObject *child = atk_object_ref_accessible_child(obj, i);
        if (!child) continue;
        bool found = scan_focused_editable(child, depth + 1);
        g_object_unref(child);
        if (found) return true;
    }
    return false;
}

struct ExtractCtx {
    SmartTab *tab = nullptr;
    double view_w = 0;
    double view_h = 0;
    double offset_x = 0;
    double offset_y = 0;
};

bool trigger_role(AtkRole role) {
    switch (role) {
        case ATK_ROLE_LINK:
        case ATK_ROLE_PUSH_BUTTON:
        case ATK_ROLE_MENU_ITEM:
        case ATK_ROLE_TOGGLE_BUTTON:
        case ATK_ROLE_CHECK_BOX:
        case ATK_ROLE_RADIO_BUTTON:
        case ATK_ROLE_ENTRY:
            return true;
        default:
            return false;
    }
}

bool object_rect_in_viewport(AtkObject *obj, const ExtractCtx &ctx, SmartRect &out) {
    if (!ATK_IS_COMPONENT(obj)) return false;
    gint x = 0, y = 0, w = 0, h = 0;
    atk_component_get_extents(ATK_COMPONENT(obj), &x, &y, &w, &h, ATK_XY_WIDGET);
    if (w <= 0 || h <= 0) return false;
    out.x = static_cast<double>(x) - ctx.offset_x;
    out.y = static_cast<double>(y) - ctx.offset_y;
    out.w = static_cast<double>(w);
    out.h = static_cast<double>(h);
    if (ctx.view_w <= 0 || ctx.view_h <= 0) return false;
    if (out.x + out.w <= 0 || out.y + out.h <= 0 || out.x >= ctx.view_w || out.y >= ctx.view_h)
        return false;
    return true;
}

void extract_atk_recursive(AtkObject *obj, const ExtractCtx &ctx, int depth) {
    if (!obj) return;
    SmartRect rect;
    if (object_rect_in_viewport(obj, ctx, rect)) {
        if (ATK_IS_TEXT(obj)) {
            gchar *txt = atk_text_get_text(ATK_TEXT(obj), 0, -1);
            if (txt && *txt) {
                SmartTextBox box;
                box.rect = rect;
                box.text = txt;
                box.selected = false;
                ctx.tab->texts.push_back(std::move(box));
            }
            g_free(txt);
        }
        if (trigger_role(atk_object_get_role(obj))) {
            SmartTriggerZone zone;
            zone.rect = { rect.x - 20.0, rect.y - 20.0, rect.w + 40.0, rect.h + 40.0 };
            ctx.tab->triggers.push_back(zone);
        }
    }
    if (depth >= kAtkMaxDepth) return;
    gint n = atk_object_get_n_accessible_children(obj);
    for (gint i = 0; i < n; i++) {
        AtkObject *child = atk_object_ref_accessible_child(obj, i);
        if (!child) continue;
        extract_atk_recursive(child, ctx, depth + 1);
        g_object_unref(child);
    }
}

void extract_atk(SmartTab *tab) {
    tab->texts.clear();
    tab->triggers.clear();
    if (!tab->webview) return;
    GtkWidget *wv = tab->webview;
    ExtractCtx ctx;
    ctx.tab = tab;
    ctx.view_w = static_cast<double>(gtk_widget_get_allocated_width(wv));
    ctx.view_h = static_cast<double>(gtk_widget_get_allocated_height(wv));
    if (ctx.view_w <= 0 || ctx.view_h <= 0) {
        int w = 0, h = 0;
        gtk_widget_get_size_request(wv, &w, &h);
        if (ctx.view_w <= 0) ctx.view_w = w;
        if (ctx.view_h <= 0) ctx.view_h = h;
    }
    GtkWidget *top = gtk_widget_get_toplevel(wv);
    if (top && top != wv) {
        int ox = 0, oy = 0;
        if (gtk_widget_translate_coordinates(wv, top, 0, 0, &ox, &oy)) {
            ctx.offset_x = static_cast<double>(ox);
            ctx.offset_y = static_cast<double>(oy);
        }
    }
    AtkObject *root = gtk_widget_get_accessible(wv);
    if (root) extract_atk_recursive(root, ctx, 0);
}

/* ---------- PNG comprimido para abas ocultas hibernadas ---------- */

cairo_status_t png_write_cb(void *closure, const unsigned char *data, unsigned int len) {
    g_byte_array_append(static_cast<GByteArray *>(closure), data, len);
    return CAIRO_STATUS_SUCCESS;
}

struct PngRead {
    const unsigned char *data;
    gsize size;
    gsize offset;
};

cairo_status_t png_read_cb(void *closure, unsigned char *data, unsigned int len) {
    PngRead *r = static_cast<PngRead *>(closure);
    if (r->offset >= r->size) return CAIRO_STATUS_READ_ERROR;
    gsize n = std::min<gsize>(len, r->size - r->offset);
    memcpy(data, r->data + r->offset, n);
    r->offset += n;
    return n == len ? CAIRO_STATUS_SUCCESS : CAIRO_STATUS_READ_ERROR;
}

void ensure_screenshot_decoded(SmartTab *tab) {
    if (!tab || tab->destroyed || tab->screenshot || !tab->screenshot_png) return;
    gsize sz = 0;
    const guchar *data = static_cast<const guchar *>(g_bytes_get_data(tab->screenshot_png, &sz));
    if (data && sz) {
        PngRead r{data, sz, 0};
        cairo_surface_t *s = cairo_image_surface_create_from_png_stream(png_read_cb, &r);
        if (s && cairo_surface_status(s) == CAIRO_STATUS_SUCCESS) tab->screenshot = s;
        else if (s) cairo_surface_destroy(s);
    }
    g_bytes_unref(tab->screenshot_png);
    tab->screenshot_png = nullptr;
}

bool compress_screenshot(SmartTab *tab) {
    if (!tab || tab->destroyed || !tab->screenshot) return false;
    GByteArray *buf = g_byte_array_new();
    if (cairo_surface_write_to_png_stream(tab->screenshot, png_write_cb, buf) ==
            CAIRO_STATUS_SUCCESS && buf->len > 0) {
        if (tab->screenshot_png) g_bytes_unref(tab->screenshot_png);
        tab->screenshot_png = g_byte_array_free_to_bytes(buf);
        cairo_surface_destroy(tab->screenshot);
        tab->screenshot = nullptr;
        smart_debug("snapshot frio comprimido: %" G_GSIZE_FORMAT " bytes",
                    g_bytes_get_size(tab->screenshot_png));
        return true;
    }
    if (buf) g_byte_array_unref(buf);
    return false;
}

void ensure_activity_script(WebKitWebView *view) {
    if (!view) return;
    WebKitUserContentManager *ucm = webkit_web_view_get_user_content_manager(view);
    if (!ucm) return;
    if (g_object_get_data(G_OBJECT(ucm), "smartshotter-activity-script")) return;
    g_object_set_data(G_OBJECT(ucm), "smartshotter-activity-script", GINT_TO_POINTER(1));
    WebKitUserScript *script = webkit_user_script_new_for_world(
        kActivityScript, WEBKIT_USER_CONTENT_INJECT_TOP_FRAME,
        WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START, kIsolatedWorld, nullptr, nullptr);
    if (!script) return;
    webkit_user_content_manager_add_script(ucm, script);
    webkit_user_script_unref(script);
}

/* ---------- snapshot e destruição da WebView ---------- */

struct SnapshotReq {
    SmartTab *tab = nullptr;
    WebKitWebView *view = nullptr;
    guint64 gen = 0;
};

struct ExtractReq {
    SmartTab *tab = nullptr;
    WebKitWebView *view = nullptr;
    guint64 gen = 0;
};

gboolean on_wake_settle(gpointer data);
void finish_wake(SmartTab *tab);
void schedule_wake_finish(SmartTab *tab);
void on_extract_ready(GObject *source, GAsyncResult *res, gpointer data);
void start_snapshot_request(SmartTab *tab);

void release_req_refs(SmartTab *tab, WebKitWebView *view) {
    g_object_unref(view);
    smart_tab_unref(tab);
}

void on_snapshot_ready(GObject *source, GAsyncResult *res, gpointer data) {
    SnapshotReq *req = static_cast<SnapshotReq *>(data);
    SmartTab *tab = req->tab;
    WebKitWebView *view = req->view;
    GError *error = nullptr;
    cairo_surface_t *surface =
        webkit_web_view_get_snapshot_finish(WEBKIT_WEB_VIEW(source), res, &error);

    bool still_current = !tab->destroyed && req->gen == tab->snapshot_gen &&
                         tab->state == TabState::SNAPSHOTTING &&
                         tab->webview == GTK_WIDGET(view);

    if (req->gen == tab->snapshot_gen && tab->snapshot_cancellable) {
        g_object_unref(tab->snapshot_cancellable);
        tab->snapshot_cancellable = nullptr;
    }

    if (!still_current) {
        if (surface) cairo_surface_destroy(surface);
        g_clear_error(&error);
        release_req_refs(tab, view);
        delete req;
        return;
    }

    if (!surface || error) {
        smart_debug("snapshot falhou: %s", error ? error->message : "sem superfície");
        if (surface) cairo_surface_destroy(surface);
        g_clear_error(&error);
        abort_snapshot(tab);
        release_req_refs(tab, view);
        delete req;
        return;
    }
    g_clear_error(&error);

    if (tab->screenshot) cairo_surface_destroy(tab->screenshot);
    if (tab->screenshot_png) {
        g_bytes_unref(tab->screenshot_png);
        tab->screenshot_png = nullptr;
    }
    tab->screenshot = surface;
    if (!tab_is_active(tab)) compress_screenshot(tab);
    if (g_snapshot_tab == tab) g_snapshot_tab = nullptr;

    if (tab->event_handler_id) {
        if (g_signal_handler_is_connected(view, tab->event_handler_id))
            g_signal_handler_disconnect(view, tab->event_handler_id);
        tab->event_handler_id = 0;
    }

    gtk_widget_show(tab->smart_layer);
    gtk_overlay_reorder_overlay(GTK_OVERLAY(tab->overlay), tab->smart_layer, -1);
    gtk_widget_queue_draw(tab->smart_layer);

    GtkWidget *old = tab->webview;
    if (old && old == GTK_WIDGET(view)) {
        if (tab->hooks.on_webview_removed)
            tab->hooks.on_webview_removed(tab->hooks.user_data, tab, old);
        tab->webview = nullptr;
        if (gtk_widget_get_parent(old) == tab->overlay)
            gtk_container_remove(GTK_CONTAINER(tab->overlay), old);
    } else {
        tab->webview = nullptr;
    }

    tab->state = TabState::SMART_HIBERNATED;
    if (tab_is_active(tab)) gtk_widget_grab_focus(tab->smart_layer);
    smart_debug("hibernou url=%s textos=%zu gatilhos=%zu", tab->url.c_str(),
                tab->texts.size(), tab->triggers.size());

    release_req_refs(tab, view);
    delete req;
}

void start_snapshot_request(SmartTab *tab) {
    WebKitWebView *view = WEBKIT_WEB_VIEW(tab->webview);
    SnapshotReq *req = new SnapshotReq;
    req->tab = tab;
    req->view = WEBKIT_WEB_VIEW(g_object_ref(view));
    req->gen = tab->snapshot_gen;
    smart_tab_ref(tab);
    webkit_web_view_get_snapshot(view, WEBKIT_SNAPSHOT_REGION_VISIBLE,
                                 WEBKIT_SNAPSHOT_OPTIONS_NONE,
                                 tab->snapshot_cancellable, on_snapshot_ready, req);
}

/* ---------- extração no mundo JS isolado (invisível para a página) ---------- */

double js_number_prop(JSCValue *obj, const char *name, double fallback = 0.0) {
    if (!obj) return fallback;
    JSCValue *v = jsc_value_object_get_property(obj, name);
    if (!v) return fallback;
    double out = fallback;
    if (jsc_value_is_number(v)) out = jsc_value_to_double(v);
    g_object_unref(v);
    return out;
}

bool js_bool_prop(JSCValue *obj, const char *name) {
    if (!obj) return false;
    JSCValue *v = jsc_value_object_get_property(obj, name);
    if (!v) return false;
    bool out = jsc_value_is_boolean(v) && jsc_value_to_boolean(v);
    g_object_unref(v);
    return out;
}

gint js_array_length(JSCValue *arr) {
    if (!arr) return 0;
    JSCValue *v = jsc_value_object_get_property(arr, "length");
    if (!v) return 0;
    gint n = jsc_value_is_number(v) ? jsc_value_to_int32(v) : 0;
    g_object_unref(v);
    return n < 0 ? 0 : n;
}

bool js_read_rect(JSCValue *item, double zoom, SmartRect &out) {
    if (!item || !jsc_value_is_object(item) || jsc_value_is_array(item)) return false;
    double x = js_number_prop(item, "x") * zoom;
    double y = js_number_prop(item, "y") * zoom;
    double w = js_number_prop(item, "w") * zoom;
    double h = js_number_prop(item, "h") * zoom;
    if (!(w > 0.0) || !(h > 0.0)) return false;
    out.x = x;
    out.y = y;
    out.w = w;
    out.h = h;
    return true;
}

void parse_extraction(SmartTab *tab, WebKitWebView *view, JSCValue *root, bool &focused) {
    focused = false;
    if (!root || !jsc_value_is_object(root) || jsc_value_is_array(root)) return;
    focused = js_bool_prop(root, "focused");

    double zoom = webkit_web_view_get_zoom_level(view);
    if (!(zoom > 0.0)) zoom = 1.0;

    JSCValue *texts = jsc_value_object_get_property(root, "texts");
    if (texts && jsc_value_is_array(texts)) {
        gint n = js_array_length(texts);
        for (gint i = 0; i < n; i++) {
            JSCValue *item = jsc_value_object_get_property_at_index(texts, static_cast<guint>(i));
            SmartRect rect;
            if (item && js_read_rect(item, zoom, rect)) {
                JSCValue *tv = jsc_value_object_get_property(item, "text");
                if (tv && jsc_value_is_string(tv)) {
                    gchar *txt = jsc_value_to_string(tv);
                    if (txt && *txt) {
                        SmartTextBox box;
                        box.rect = rect;
                        box.text = txt;
                        box.selected = false;
                        tab->texts.push_back(std::move(box));
                    }
                    g_free(txt);
                }
                if (tv) g_object_unref(tv);
            }
            if (item) g_object_unref(item);
        }
    }
    if (texts) g_object_unref(texts);

    JSCValue *triggers = jsc_value_object_get_property(root, "triggers");
    if (triggers && jsc_value_is_array(triggers)) {
        gint n = js_array_length(triggers);
        for (gint i = 0; i < n; i++) {
            JSCValue *item = jsc_value_object_get_property_at_index(triggers, static_cast<guint>(i));
            SmartRect rect;
            if (item && js_read_rect(item, zoom, rect)) {
                SmartTriggerZone zone;
                zone.rect = { rect.x - 20.0, rect.y - 20.0, rect.w + 40.0, rect.h + 40.0 };
                tab->triggers.push_back(zone);
            }
            if (item) g_object_unref(item);
        }
    }
    if (triggers) g_object_unref(triggers);
}

void on_extract_ready(GObject *source, GAsyncResult *res, gpointer data) {
    ExtractReq *req = static_cast<ExtractReq *>(data);
    SmartTab *tab = req->tab;
    WebKitWebView *view = req->view;
    GError *error = nullptr;
    JSCValue *value =
        webkit_web_view_evaluate_javascript_finish(WEBKIT_WEB_VIEW(source), res, &error);

    bool still_current = !tab->destroyed && req->gen == tab->snapshot_gen &&
                         tab->state == TabState::SNAPSHOTTING &&
                         tab->webview == GTK_WIDGET(view);
    if (!still_current) {
        if (value) g_object_unref(value);
        g_clear_error(&error);
        release_req_refs(tab, view);
        delete req;
        return;
    }

    tab->texts.clear();
    tab->triggers.clear();
    bool focused = false;
    bool ok = false;
    bool active = false;
    bool observer = false;
    int animations = 0, media = 0;
    double mut_age_ms = -1.0;
    if (value && jsc_value_is_object(value) && !jsc_value_is_array(value)) {
        ok = js_bool_prop(value, "ok");
        parse_extraction(tab, view, value, focused);
        JSCValue *sv = jsc_value_object_get_property(value, "state");
        if (sv) {
            if (jsc_value_is_string(sv)) {
                gchar *st = jsc_value_to_string(sv);
                if (st) { tab->state_json = st; g_free(st); }
            }
            g_object_unref(sv);
        }
        active = js_bool_prop(value, "active");
        animations = (int)js_number_prop(value, "animations");
        media = (int)js_number_prop(value, "media");
        observer = js_bool_prop(value, "observer");
        mut_age_ms = js_number_prop(value, "mut_age_ms", -1.0);
    } else if (error) {
        smart_debug("extração JS falhou: %s", error->message);
    }
    if (value) g_object_unref(value);
    g_clear_error(&error);

    if (focused) {
        smart_debug("juiz: campo de texto focado");
        abort_snapshot(tab);
        release_req_refs(tab, view);
        delete req;
        return;
    }
    if (mut_age_ms >= 0.0 && mut_age_ms < static_cast<double>(kDomActivityWindowMs)) {
        smart_debug("juiz: DOM em atividade (mutação há %.0fms, observador=%d)",
                    mut_age_ms, observer ? 1 : 0);
        abort_snapshot(tab);
        release_req_refs(tab, view);
        delete req;
        return;
    }
    smart_debug("juiz: animações=%d mídia=%d", animations, media);
    if (active) {
        smart_debug("juiz: página ativa (animações=%d mídia=%d)", animations, media);
        abort_snapshot(tab);
        release_req_refs(tab, view);
        delete req;
        return;
    }
    smart_debug("juiz: ok=%d observador_dom=%d mut_age=%.0fms", ok ? 1 : 0,
                observer ? 1 : 0, mut_age_ms);
    if (!ok) {
        /* Mundo isolado indisponível: tenta a árvore ATK nativa. */
        extract_atk(tab);
    }

    start_snapshot_request(tab);
    release_req_refs(tab, view);
    delete req;
}

bool judge_can_hibernate(SmartTab *tab) {
    if (!tab->webview) return false;
    WebKitWebView *view = WEBKIT_WEB_VIEW(tab->webview);
    if (webkit_web_view_is_playing_audio(view)) {
        smart_debug("juiz: tocando áudio");
        return false;
    }
    if (webkit_web_view_is_loading(view)) {
        smart_debug("juiz: carregando");
        return false;
    }
    if (tab->hooks.should_skip &&
        tab->hooks.should_skip(tab->hooks.user_data, tab)) {
        smart_debug("juiz: navegador pediu para manter viva");
        return false;
    }
    AtkObject *root = gtk_widget_get_accessible(tab->webview);
    if (root && scan_focused_editable(root, 0)) {
        smart_debug("juiz: campo de texto focado");
        return false;
    }
    return true;
}

void start_extract(SmartTab *tab) {
    WebKitWebView *view = WEBKIT_WEB_VIEW(tab->webview);
    const char *uri = webkit_web_view_get_uri(view);
    if (uri && *uri) tab->url = uri;

    if (tab->saved_session) {
        webkit_web_view_session_state_unref(tab->saved_session);
        tab->saved_session = nullptr;
    }
    tab->saved_session = webkit_web_view_get_session_state(view);

    cancel_snapshot(tab);
    g_snapshot_tab = tab;
    tab->state_json.clear();
    tab->texts.clear();
    tab->triggers.clear();
    tab->snapshot_cancellable = g_cancellable_new();

    ExtractReq *req = new ExtractReq;
    req->tab = tab;
    req->view = WEBKIT_WEB_VIEW(g_object_ref(view));
    req->gen = tab->snapshot_gen;
    /* O callback assíncrono pode sobreviver ao smart_tab_destroy(); a
     * referência mantém o SmartTab vivo até o callback terminar. */
    smart_tab_ref(tab);

    webkit_web_view_evaluate_javascript(view, kExtractScript, -1, kIsolatedWorld,
                                        "smartshotter://extract",
                                        tab->snapshot_cancellable,
                                        on_extract_ready, req);
}

void try_hibernate(SmartTab *tab) {
    if (!tab || tab->destroyed || tab->state != TabState::ACTIVE) return;
    if (!tab->webview || !tab->overlay || !tab->smart_layer) return;

    if (!judge_can_hibernate(tab)) {
        tab->state = TabState::ACTIVE;
        schedule_idle(tab);
        return;
    }
    if (g_snapshot_tab && g_snapshot_tab != tab &&
        g_snapshot_tab->state == TabState::SNAPSHOTTING) {
        smart_debug("aguardando snapshot de outra aba (fila global)");
        arm_idle_timer(tab, 2);
        return;
    }

    tab->state = TabState::SNAPSHOTTING;
    start_extract(tab);
}

gboolean on_idle_timeout(gpointer data) {
    SmartTab *tab = static_cast<SmartTab *>(data);
    if (!tab || tab->destroyed) return G_SOURCE_REMOVE;
    tab->idle_timer_id = 0;
    if (tab->state != TabState::ACTIVE) return G_SOURCE_REMOVE;

    gint64 now = g_get_monotonic_time();
    gint64 elapsed = now - tab->last_activity_us;
    if (elapsed < 0) elapsed = 0;
    guint need = idle_seconds_for(tab);
    gint64 need_us = static_cast<gint64>(need) * G_USEC_PER_SEC;
    if (elapsed < need_us) {
        guint remain = static_cast<guint>(std::ceil(static_cast<double>(need_us - elapsed) / G_USEC_PER_SEC));
        arm_idle_timer(tab, remain);
        return G_SOURCE_REMOVE;
    }
    try_hibernate(tab);
    return G_SOURCE_REMOVE;
}

/* ---------- interação na WebView viva ---------- */

void note_activity(SmartTab *tab) {
    if (!tab || tab->destroyed) return;
    if (tab->state == TabState::ACTIVE) {
        tab->last_activity_us = g_get_monotonic_time();
    } else if (tab->state == TabState::SNAPSHOTTING) {
        abort_snapshot(tab);
    }
}

gboolean on_webview_event(GtkWidget *widget, GdkEvent *event, gpointer data) {
    (void)widget;
    SmartTab *tab = static_cast<SmartTab *>(data);
    if (!tab || tab->destroyed || !event) return FALSE;
    switch (event->type) {
        case GDK_MOTION_NOTIFY:
        case GDK_BUTTON_PRESS:
        case GDK_BUTTON_RELEASE:
        case GDK_SCROLL:
        case GDK_KEY_PRESS:
        case GDK_TOUCH_BEGIN:
        case GDK_TOUCH_END:
            note_activity(tab);
            break;
        default:
            break;
    }
    return FALSE;
}

void attach_webview_events(SmartTab *tab) {
    if (!tab || !tab->webview || tab->event_handler_id) return;
    GtkWidget *w = tab->webview;
    gtk_widget_add_events(w, GDK_POINTER_MOTION_MASK | GDK_BUTTON_PRESS_MASK |
                             GDK_BUTTON_RELEASE_MASK | GDK_SCROLL_MASK |
                             GDK_KEY_PRESS_MASK | GDK_TOUCH_MASK);
    tab->event_handler_id = g_signal_connect(w, "event", G_CALLBACK(on_webview_event), tab);
}

/* ---------- camada interativa Cairo/GTK3 ---------- */

void clear_selection(SmartTab *tab) {
    for (auto &box : tab->texts) box.selected = false;
}

bool any_selected(const SmartTab *tab) {
    for (const auto &box : tab->texts)
        if (box.selected) return true;
    return false;
}

bool rects_intersect(const SmartRect &a, const SmartRect &b) {
    return !(a.x + a.w <= b.x || b.x + b.w <= a.x ||
             a.y + a.h <= b.y || b.y + b.h <= a.y);
}

bool point_in_trigger(const SmartTab *tab, double x, double y) {
    for (const auto &z : tab->triggers) {
        const SmartRect &r = z.rect;
        if (x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h)
            return true;
    }
    return false;
}

bool point_in_text(const SmartTab *tab, double x, double y) {
    for (const auto &box : tab->texts) {
        const SmartRect &r = box.rect;
        if (x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h)
            return true;
    }
    return false;
}

GdkCursor *ensure_cursor(SmartTab *tab, int kind) {
    /* 0 = normal, 1 = mão, 2 = texto */
    GdkCursor *&slot = kind == 1 ? tab->cursor_hand : (kind == 2 ? tab->cursor_xterm : tab->cursor_default);
    if (slot) return slot;
    GdkDisplay *display = gtk_widget_get_display(tab->smart_layer);
    if (!display) display = gdk_display_get_default();
    if (!display) return nullptr;
    slot = gdk_cursor_new_for_display(display, kind == 1 ? GDK_HAND2 : (kind == 2 ? GDK_XTERM : GDK_LEFT_PTR));
    return slot;
}

gboolean on_smart_draw(GtkWidget *widget, cairo_t *cr, gpointer data) {
    (void)widget;
    SmartTab *tab = static_cast<SmartTab *>(data);
    if (!tab || tab->destroyed) return FALSE;
    cairo_set_source_rgb(cr, 0.05, 0.06, 0.08);
    cairo_paint(cr);
    if (!tab->screenshot && tab->screenshot_png) ensure_screenshot_decoded(tab);
    if (tab->screenshot) {
        cairo_set_source_surface(cr, tab->screenshot, 0, 0);
        cairo_paint(cr);
    }
    for (const auto &box : tab->texts) {
        if (!box.selected) continue;
        cairo_rectangle(cr, box.rect.x, box.rect.y, box.rect.w, box.rect.h);
        cairo_set_source_rgba(cr, 0.2, 0.5, 0.9, 0.35);
        cairo_fill(cr);
    }
    return TRUE;
}

gboolean on_smart_button_press(GtkWidget *widget, GdkEventButton *ev, gpointer data) {
    SmartTab *tab = static_cast<SmartTab *>(data);
    if (!tab || tab->destroyed || ev->type != GDK_BUTTON_PRESS) return FALSE;
    if (ev->button != 1 || tab->state != TabState::SMART_HIBERNATED) return FALSE;
    gtk_widget_grab_focus(widget);
    tab->drag_start_x = ev->x;
    tab->drag_start_y = ev->y;
    tab->is_dragging = true;
    clear_selection(tab);
    gtk_widget_queue_draw(widget);
    return TRUE;
}

gboolean on_smart_motion(GtkWidget *widget, GdkEventMotion *ev, gpointer data) {
    SmartTab *tab = static_cast<SmartTab *>(data);
    if (!tab || tab->destroyed || tab->state != TabState::SMART_HIBERNATED) return FALSE;
    if (tab->is_dragging) {
        SmartRect sel;
        sel.x = std::min(tab->drag_start_x, ev->x);
        sel.y = std::min(tab->drag_start_y, ev->y);
        sel.w = std::fabs(ev->x - tab->drag_start_x);
        sel.h = std::fabs(ev->y - tab->drag_start_y);
        for (auto &box : tab->texts)
            box.selected = rects_intersect(box.rect, sel);
        gtk_widget_queue_draw(widget);
        return TRUE;
    }

    bool trigger = point_in_trigger(tab, ev->x, ev->y);
    int kind = trigger ? 1 : (point_in_text(tab, ev->x, ev->y) ? 2 : 0);
    GdkWindow *win = gtk_widget_get_window(widget);
    GdkCursor *cursor = ensure_cursor(tab, kind);
    if (win && cursor) gdk_window_set_cursor(win, cursor);
    if (trigger) {
        /* Predição de intenção: acorda para o site receber hover/eventos. */
        smart_tab_wake_up(tab);
        return TRUE;
    }
    return TRUE;
}

gboolean on_smart_button_release(GtkWidget *widget, GdkEventButton *ev, gpointer data) {
    SmartTab *tab = static_cast<SmartTab *>(data);
    if (!tab || tab->destroyed || ev->type != GDK_BUTTON_RELEASE) return FALSE;
    if (ev->button != 1 || tab->state != TabState::SMART_HIBERNATED) return FALSE;
    tab->is_dragging = false;
    double dx = ev->x - tab->drag_start_x;
    double dy = ev->y - tab->drag_start_y;
    double dist = std::sqrt(dx * dx + dy * dy);
    if (dist < 3.0 && !any_selected(tab)) {
        smart_tab_wake_up(tab);
        return TRUE;
    }
    gtk_widget_queue_draw(widget);
    return TRUE;
}

gboolean on_smart_key_press(GtkWidget *widget, GdkEventKey *ev, gpointer data) {
    (void)widget;
    SmartTab *tab = static_cast<SmartTab *>(data);
    if (!tab || tab->destroyed) return FALSE;
    if (!(ev->state & GDK_CONTROL_MASK)) return FALSE;
    if (ev->keyval != GDK_KEY_c && ev->keyval != GDK_KEY_C) return FALSE;

    std::string out;
    for (const auto &box : tab->texts) {
        if (!box.selected) continue;
        if (!out.empty()) out.push_back('\n');
        out += box.text;
    }
    if (out.empty()) return TRUE;
    GtkClipboard *clip = gtk_clipboard_get(GDK_SELECTION_CLIPBOARD);
    if (clip) gtk_clipboard_set_text(clip, out.c_str(), static_cast<gint>(out.size()));
    return TRUE;
}

gboolean on_smart_scroll(GtkWidget *widget, GdkEventScroll *ev, gpointer data) {
    (void)widget;
    (void)ev;
    SmartTab *tab = static_cast<SmartTab *>(data);
    if (!tab || tab->destroyed) return TRUE;
    smart_tab_wake_up(tab);
    return TRUE;
}

/* ---------- acordar / transição flicker-free ---------- */

void disconnect_wake_signals(SmartTab *tab) {
    if (!tab || !tab->webview) return;
    GtkWidget *w = tab->webview;
    if (tab->wake_load_handler_id) {
        if (g_signal_handler_is_connected(w, tab->wake_load_handler_id))
            g_signal_handler_disconnect(w, tab->wake_load_handler_id);
        tab->wake_load_handler_id = 0;
    }
    if (tab->wake_error_handler_id) {
        if (g_signal_handler_is_connected(w, tab->wake_error_handler_id))
            g_signal_handler_disconnect(w, tab->wake_error_handler_id);
        tab->wake_error_handler_id = 0;
    }
}

void finish_wake(SmartTab *tab) {
    if (!tab || tab->destroyed || tab->state != TabState::WAKING_UP) return;
    if (tab->wake_timer_id) {
        g_source_remove(tab->wake_timer_id);
        tab->wake_timer_id = 0;
    }
    if (tab->wake_watchdog_id) {
        g_source_remove(tab->wake_watchdog_id);
        tab->wake_watchdog_id = 0;
    }
    if (tab->restore_timer_id) {
        g_source_remove(tab->restore_timer_id);
        tab->restore_timer_id = 0;
    }
    disconnect_wake_signals(tab);

    if (tab->smart_layer) gtk_widget_hide(tab->smart_layer);
    release_transient_resources(tab);
    tab->restoring_state = false;
    tab->restore_pass = 0;

    tab->state = TabState::ACTIVE;
    schedule_idle(tab);
    smart_debug("acordou url=%s", tab->url.c_str());
    if (tab->hooks.on_wake_finished)
        tab->hooks.on_wake_finished(tab->hooks.user_data, tab);
}

gboolean on_wake_settle(gpointer data) {
    SmartTab *tab = static_cast<SmartTab *>(data);
    if (!tab || tab->destroyed) return G_SOURCE_REMOVE;
    tab->wake_timer_id = 0;
    finish_wake(tab);
    return G_SOURCE_REMOVE;
}

void schedule_wake_finish(SmartTab *tab) {
    if (!tab || tab->destroyed || tab->state != TabState::WAKING_UP) return;
    if (tab->wake_timer_id) return;
    tab->wake_timer_id = g_timeout_add(kWakeSettleMs, on_wake_settle, tab);
}

struct RestoreReq {
    SmartTab *tab = nullptr;
    WebKitWebView *view = nullptr;
};

std::string escape_inline_json(const std::string &in) {
    std::string out;
    out.reserve(in.size() + 16);
    for (size_t i = 0; i < in.size(); i++) {
        unsigned char c = static_cast<unsigned char>(in[i]);
        if (c == 0xE2 && i + 2 < in.size() &&
            static_cast<unsigned char>(in[i + 1]) == 0x80 &&
            (static_cast<unsigned char>(in[i + 2]) == 0xA8 ||
             static_cast<unsigned char>(in[i + 2]) == 0xA9)) {
            out += static_cast<unsigned char>(in[i + 2]) == 0xA8 ? "\\u2028" : "\\u2029";
            i += 2;
        } else {
            out.push_back(in[i]);
        }
    }
    return out;
}

void start_restore_state(SmartTab *tab);

gboolean on_restore_pass_timeout(gpointer data) {
    SmartTab *tab = static_cast<SmartTab *>(data);
    if (!tab || tab->destroyed) return G_SOURCE_REMOVE;
    tab->restore_timer_id = 0;
    if (tab->state != TabState::WAKING_UP) return G_SOURCE_REMOVE;
    start_restore_state(tab);
    return G_SOURCE_REMOVE;
}

void on_state_restored(GObject *source, GAsyncResult *res, gpointer data) {
    RestoreReq *req = static_cast<RestoreReq *>(data);
    SmartTab *tab = req->tab;
    WebKitWebView *view = req->view;
    GError *error = nullptr;
    JSCValue *v = webkit_web_view_evaluate_javascript_finish(WEBKIT_WEB_VIEW(source), res, &error);
    if (v) g_object_unref(v);
    if (error) { smart_debug("restauração de estado falhou: %s", error->message); g_clear_error(&error); }
    if (tab && !tab->destroyed && tab->state == TabState::WAKING_UP &&
        tab->webview == GTK_WIDGET(view)) {
        if (tab->restore_pass + 1 < static_cast<int>(kStateRestorePasses)) {
            tab->restore_pass++;
            if (!tab->restore_timer_id)
                tab->restore_timer_id = g_timeout_add(kStateRestoreIntervalMs,
                                                       on_restore_pass_timeout, tab);
        } else {
            tab->restoring_state = false;
            schedule_wake_finish(tab);
        }
    }
    if (view) g_object_unref(view);
    if (tab) smart_tab_unref(tab);
    delete req;
}

void start_restore_state(SmartTab *tab) {
    if (!tab || tab->destroyed || !tab->webview || tab->state != TabState::WAKING_UP) return;
    if (tab->state_json.empty()) {
        tab->restoring_state = false;
        schedule_wake_finish(tab);
        return;
    }
    tab->restoring_state = true;
    std::string script =
        "(function(){var st=" + escape_inline_json(tab->state_json) +
        ";if(!st)return true;"
        "function byPath(p){var el=document.documentElement;if(!el||!p)return null;"
        "for(var i=0;i<p.length;i++){var c=el.children[p[i]];if(!c)return null;el=c;}return el;}"
        "function setVal(el,v){try{var tag=(el.tagName||'').toUpperCase();"
        "var proto=tag==='TEXTAREA'?window.HTMLTextAreaElement.prototype:window.HTMLInputElement.prototype;"
        "var d=Object.getOwnPropertyDescriptor(proto,'value');"
        "if(d&&d.set)d.set.call(el,v);else el.value=v;}catch(e){try{el.value=v;}catch(e2){}}}"
        "function setChk(el,v){try{var d=Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype,'checked');"
        "if(d&&d.set)d.set.call(el,!!v);else el.checked=!!v;}catch(e){try{el.checked=!!v;}catch(e2){}}}"
        "function ev(el,t){try{el.dispatchEvent(new Event(t,{bubbles:true}));}catch(e){}}"
        "function scrollToXY(el,x,y){try{el.scrollTo({left:x,top:y,behavior:'instant'});}"
        "catch(e){try{el.scrollLeft=x;el.scrollTop=y;}catch(e2){}}}"
        "try{"
        "if(st.fields){for(var i=0;i<st.fields.length;i++){var f=st.fields[i];var el=byPath(f.p);if(!el)continue;"
        "try{"
        "if(f.k==='v'){if(String(el.value)!==String(f.v)){setVal(el,f.v);ev(el,'input');ev(el,'change');}}"
        "else if(f.k==='c'){if(!!el.checked!==!!f.v){setChk(el,f.v);ev(el,'change');}}"
        "else if(f.k==='s'){var ch=false;for(var j=0;j<el.options.length;j++){var want=f.v.indexOf(j)>=0;if(el.options[j].selected!==want){el.options[j].selected=want;ch=true;}}if(ch)ev(el,'change');}"
        "else if(f.k==='h'){if(el.innerHTML!==f.v){el.innerHTML=f.v;ev(el,'input');}}"
        "}catch(e){}}}"
        "if(st.scrolls){for(var s=0;s<st.scrolls.length;s++){var se=byPath(st.scrolls[s].p);if(se)scrollToXY(se,st.scrolls[s].x,st.scrolls[s].y);}}"
        "scrollToXY(window,st.x||0,st.y||0);"
        "}catch(e){}"
        "return true;})()";
    RestoreReq *req = new RestoreReq;
    req->tab = tab;
    req->view = WEBKIT_WEB_VIEW(g_object_ref(tab->webview));
    smart_tab_ref(tab);
    webkit_web_view_evaluate_javascript(WEBKIT_WEB_VIEW(tab->webview), script.c_str(), -1,
                                        kIsolatedWorld, "smartshotter://restore", nullptr,
                                        on_state_restored, req);
}

void on_wake_load_changed(WebKitWebView *view, WebKitLoadEvent ev, gpointer data) {
    SmartTab *tab = static_cast<SmartTab *>(data);
    if (!tab || tab->destroyed || tab->state != TabState::WAKING_UP) return;
    if (tab->webview != GTK_WIDGET(view)) return;
    if (ev == WEBKIT_LOAD_FINISHED && !tab->restoring_state) {
        tab->restore_pass = 0;
        if (!tab->state_json.empty()) start_restore_state(tab);
        else schedule_wake_finish(tab);
    }
}

gboolean on_wake_load_failed(WebKitWebView *view, WebKitLoadEvent ev, gchar *uri,
                             GError *error, gpointer data) {
    (void)ev;
    (void)uri;
    (void)error;
    SmartTab *tab = static_cast<SmartTab *>(data);
    if (!tab || tab->destroyed || tab->state != TabState::WAKING_UP) return FALSE;
    if (tab->webview != GTK_WIDGET(view)) return FALSE;
    /* A página de erro é exibida pela WebView; revelamos assim que possível. */
    schedule_wake_finish(tab);
    return FALSE;
}

gboolean on_wake_watchdog(gpointer data) {
    SmartTab *tab = static_cast<SmartTab *>(data);
    if (!tab || tab->destroyed) return G_SOURCE_REMOVE;
    tab->wake_watchdog_id = 0;
    if (tab->state == TabState::WAKING_UP) finish_wake(tab);
    return G_SOURCE_REMOVE;
}

} // namespace

/* ---------- API pública C ---------- */

extern "C" SmartTab *smart_tab_create(GtkWidget *overlay, GtkWidget *webview,
                                       const SmartTabHooks *hooks) {
    if (!overlay || !webview || !GTK_IS_OVERLAY(overlay)) return nullptr;
    SmartTab *tab = new SmartTab();
    tab->overlay = overlay;
    tab->webview = webview;
    if (hooks) tab->hooks = *hooks;

    tab->smart_layer = gtk_drawing_area_new();
    gtk_widget_set_hexpand(tab->smart_layer, TRUE);
    gtk_widget_set_vexpand(tab->smart_layer, TRUE);
    gtk_widget_set_halign(tab->smart_layer, GTK_ALIGN_FILL);
    gtk_widget_set_valign(tab->smart_layer, GTK_ALIGN_FILL);
    gtk_widget_set_can_focus(tab->smart_layer, TRUE);
    gtk_widget_add_events(tab->smart_layer,
                          GDK_POINTER_MOTION_MASK | GDK_BUTTON_PRESS_MASK |
                              GDK_BUTTON_RELEASE_MASK | GDK_SCROLL_MASK |
                              GDK_KEY_PRESS_MASK);
    g_signal_connect(tab->smart_layer, "draw", G_CALLBACK(on_smart_draw), tab);
    g_signal_connect(tab->smart_layer, "button-press-event",
                     G_CALLBACK(on_smart_button_press), tab);
    g_signal_connect(tab->smart_layer, "motion-notify-event",
                     G_CALLBACK(on_smart_motion), tab);
    g_signal_connect(tab->smart_layer, "button-release-event",
                     G_CALLBACK(on_smart_button_release), tab);
    g_signal_connect(tab->smart_layer, "key-press-event",
                     G_CALLBACK(on_smart_key_press), tab);
    g_signal_connect(tab->smart_layer, "scroll-event",
                     G_CALLBACK(on_smart_scroll), tab);

    gtk_overlay_add_overlay(GTK_OVERLAY(overlay), tab->smart_layer);
    gtk_widget_hide(tab->smart_layer);

    ensure_activity_script(WEBKIT_WEB_VIEW(webview));
    g_live_tabs.push_back(tab);
    attach_webview_events(tab);
    schedule_idle(tab);
    return tab;
}

extern "C" void smart_tab_reset_idle(SmartTab *tab) {
    if (!tab || tab->destroyed) return;
    if (tab->state == TabState::ACTIVE) {
        schedule_idle(tab);
    } else if (tab->state == TabState::SNAPSHOTTING) {
        abort_snapshot(tab);
    }
}

extern "C" void smart_tab_wake_up_to(SmartTab *tab, const char *uri) {
    if (!tab || tab->destroyed) return;
    if (tab->state == TabState::SNAPSHOTTING) {
        abort_snapshot(tab);
        if (uri && *uri) tab->url = uri;
        return;
    }
    if (tab->state != TabState::SMART_HIBERNATED) return;

    tab->state = TabState::WAKING_UP;
    tab->is_dragging = false;
    tab->wake_override_url = (uri && *uri) ? uri : "";
    if (uri && *uri) {
        tab->url = uri;
        /* Navegação nova não deve herdar campos/scroll da página anterior. */
        tab->state_json.clear();
    }

    GtkWidget *new_widget = nullptr;
    if (tab->hooks.create_webview)
        new_widget = tab->hooks.create_webview(tab->hooks.user_data, tab);
    if (!new_widget && tab->hooks.web_context)
        new_widget = webkit_web_view_new_with_context(tab->hooks.web_context);
    if (!new_widget) new_widget = webkit_web_view_new();
    WebKitWebView *view = WEBKIT_WEB_VIEW(new_widget);

    tab->webview = new_widget;
    gtk_container_add(GTK_CONTAINER(tab->overlay), new_widget);
    gtk_widget_show(new_widget);
    ensure_screenshot_decoded(tab);
    /* Mantém a fotografia por cima até o primeiro frame da página nova. */
    gtk_widget_show(tab->smart_layer);
    gtk_overlay_reorder_overlay(GTK_OVERLAY(tab->overlay), tab->smart_layer, -1);

    if (tab->hooks.on_webview_created)
        tab->hooks.on_webview_created(tab->hooks.user_data, tab, new_widget);
    ensure_activity_script(view);

    attach_webview_events(tab);
    tab->wake_load_handler_id =
        g_signal_connect(view, "load-changed", G_CALLBACK(on_wake_load_changed), tab);
    tab->wake_error_handler_id =
        g_signal_connect(view, "load-failed", G_CALLBACK(on_wake_load_failed), tab);

    if (tab->restore_timer_id) {
        g_source_remove(tab->restore_timer_id);
        tab->restore_timer_id = 0;
    }
    tab->restoring_state = false;
    tab->restore_pass = 0;
    const std::string &target = !tab->wake_override_url.empty() ? tab->wake_override_url : tab->url;
    if (!tab->wake_override_url.empty()) {
        webkit_web_view_load_uri(view, tab->wake_override_url.c_str());
    } else if (tab->saved_session) {
        webkit_web_view_restore_session_state(view, tab->saved_session);
        if (!target.empty()) webkit_web_view_load_uri(view, target.c_str());
        else schedule_wake_finish(tab);
    } else if (!target.empty()) {
        webkit_web_view_load_uri(view, target.c_str());
    } else {
        schedule_wake_finish(tab);
    }

    tab->wake_watchdog_id = g_timeout_add_seconds(kWakeWatchdogSecs, on_wake_watchdog, tab);
    smart_debug("acordando url=%s", target.c_str());
}

extern "C" void smart_tab_wake_up(SmartTab *tab) {
    smart_tab_wake_up_to(tab, nullptr);
}

extern "C" void smart_tab_destroy(SmartTab *tab) {
    if (!tab) return;
    if (tab->destroyed) return;
    tab->destroyed = true;

    if (tab->idle_timer_id) {
        g_source_remove(tab->idle_timer_id);
        tab->idle_timer_id = 0;
    }
    if (tab->wake_timer_id) {
        g_source_remove(tab->wake_timer_id);
        tab->wake_timer_id = 0;
    }
    if (tab->wake_watchdog_id) {
        g_source_remove(tab->wake_watchdog_id);
        tab->wake_watchdog_id = 0;
    }
    if (tab->restore_timer_id) {
        g_source_remove(tab->restore_timer_id);
        tab->restore_timer_id = 0;
    }
    cancel_snapshot(tab);
    if (g_snapshot_tab == tab) g_snapshot_tab = nullptr;
    g_live_tabs.erase(std::remove(g_live_tabs.begin(), g_live_tabs.end(), tab),
                      g_live_tabs.end());

    if (tab->webview) {
        if (tab->event_handler_id) {
            if (g_signal_handler_is_connected(tab->webview, tab->event_handler_id))
                g_signal_handler_disconnect(tab->webview, tab->event_handler_id);
            tab->event_handler_id = 0;
        }
        disconnect_wake_signals(tab);
    }
    release_transient_resources(tab);

    if (tab->smart_layer) {
        gtk_widget_destroy(tab->smart_layer);
        tab->smart_layer = nullptr;
    }
    if (tab->cursor_hand) {
        g_object_unref(tab->cursor_hand);
        tab->cursor_hand = nullptr;
    }
    if (tab->cursor_xterm) {
        g_object_unref(tab->cursor_xterm);
        tab->cursor_xterm = nullptr;
    }
    if (tab->cursor_default) {
        g_object_unref(tab->cursor_default);
        tab->cursor_default = nullptr;
    }
    tab->webview = nullptr;
    tab->overlay = nullptr;
    smart_tab_unref(tab);
}

extern "C" GtkWidget *smart_tab_get_layer(SmartTab *tab) {
    if (!tab || tab->destroyed) return nullptr;
    return tab->smart_layer;
}

extern "C" int smart_tab_state(SmartTab *tab) {
    if (!tab || tab->destroyed) return -1;
    return static_cast<int>(tab->state);
}

extern "C" void smart_tab_notify_hidden(SmartTab *tab) {
    if (!tab || tab->destroyed) return;
    if (tab->state != TabState::SMART_HIBERNATED) return;
    /* Aba oculta: guarda só o PNG comprimido e libera a superfície Cairo. */
    if (tab->screenshot && !tab->screenshot_png) compress_screenshot(tab);
}

extern "C" void smart_tab_notify_visible(SmartTab *tab) {
    if (!tab || tab->destroyed) return;
    if (tab->state == TabState::SMART_HIBERNATED) ensure_screenshot_decoded(tab);
}

extern "C" void smart_coordinator_tick(void) {
    if (g_live_tabs.empty()) return;
    if (!tab_pressure_high()) return;
    gint64 now = g_get_monotonic_time();
    for (SmartTab *tab : g_live_tabs) {
        if (!tab || tab->destroyed || tab->state != TabState::ACTIVE) continue;
        if (tab_is_active(tab) || !tab->webview) continue;
        gint64 elapsed = now - tab->last_activity_us;
        gint64 need_us = static_cast<gint64>(kHiddenSecsUnderPressure) * G_USEC_PER_SEC;
        if (elapsed >= need_us && tab->idle_timer_id) {
            /* Antecipa a checagem mantendo o relógio de ociosidade original. */
            g_source_remove(tab->idle_timer_id);
            tab->idle_timer_id = g_timeout_add(250, on_idle_timeout, tab);
        }
    }
}
