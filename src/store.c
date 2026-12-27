#include "store.h"

#include <errno.h>
#include <fcntl.h>
#include <gio/gio.h>
#include <glib-unix.h>
#include <stdio.h>
#include <string.h>
#include <sys/file.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/un.h>
#include <time.h>
#include <unistd.h>

#define HIST_MAX 8000

static char *g_profile = NULL;
static int g_private = 0;

static char *ppath(const char *name) { return g_build_filename(g_profile, name, NULL); }

/* 0600: histórico e sessão são dados pessoais */
static void write_file(const char *name, const char *data, gssize len) {
    char *p = ppath(name);
    GError *e = NULL;
    if (!g_file_set_contents_full(p, data, len, G_FILE_SET_CONTENTS_CONSISTENT, 0600, &e)) {
        fprintf(stderr, "FlameBrowser: não gravou %s: %s\n", p, e ? e->message : "?");
        g_clear_error(&e);
    }
    g_free(p);
}

/* ---------- configurações ---------- */
static GKeyFile *g_cfg = NULL;
static guint g_cfg_timer = 0;

static void cfg_write(void) {
    gsize n = 0;
    char *d = g_key_file_to_data(g_cfg, &n, NULL);
    write_file("settings.ini", d, (gssize)n);
    g_free(d);
}
static gboolean cfg_save_cb(gpointer d) { (void)d; g_cfg_timer = 0; cfg_write(); return G_SOURCE_REMOVE; }
static void cfg_dirty(void) {
    if (g_private || g_cfg_timer) return;
    g_cfg_timer = g_timeout_add(400, cfg_save_cb, NULL);
}

int cfg_int(const char *key, int def) {
    GError *e = NULL;
    int v = g_key_file_get_integer(g_cfg, "geral", key, &e);
    if (e) { g_error_free(e); return def; }
    return v;
}
void cfg_set_int(const char *key, int v) {
    if (cfg_int(key, v - 1) == v) return;
    g_key_file_set_integer(g_cfg, "geral", key, v);
    cfg_dirty();
}
int  cfg_bool(const char *key, int def) { return cfg_int(key, def) != 0; }
void cfg_set_bool(const char *key, int v) { cfg_set_int(key, v != 0); }
char *cfg_str(const char *key, const char *def) {
    char *v = g_key_file_get_string(g_cfg, "geral", key, NULL);
    return v ? v : g_strdup(def);
}
void cfg_set_str(const char *key, const char *v) { g_key_file_set_string(g_cfg, "geral", key, v); cfg_dirty(); }

char *site_get(const char *group, const char *host) {
    return host ? g_key_file_get_string(g_cfg, group, host, NULL) : NULL;
}
void site_set(const char *group, const char *host, const char *v) {
    if (!host || !*host) return;
    if (v) g_key_file_set_string(g_cfg, group, host, v);
    else if (!g_key_file_remove_key(g_cfg, group, host, NULL)) return;
    cfg_dirty();
}

GPtrArray *site_keys(const char *group) {
    GPtrArray *a = g_ptr_array_new_with_free_func(g_free);
    char **k = g_key_file_get_keys(g_cfg, group, NULL, NULL);
    for (int i = 0; k && k[i]; i++) g_ptr_array_add(a, g_strdup(k[i]));
    g_strfreev(k);
    return a;
}

/* ---------- texto ---------- */
char *text_fold(const char *s) {
    char *v = s ? g_utf8_make_valid(s, -1) : g_strdup("");
    char *n = g_utf8_normalize(v, -1, G_NORMALIZE_ALL);
    g_free(v);
    if (!n) return g_strdup("");
    GString *o = g_string_sized_new(strlen(n));
    for (const char *p = n; *p; p = g_utf8_next_char(p)) {
        gunichar c = g_utf8_get_char(p);
        if (g_unichar_ismark(c)) continue;
        g_string_append_unichar(o, g_unichar_tolower(c));
    }
    g_free(n);
    return g_string_free(o, FALSE);
}

char *uri_host(const char *uri) {
    if (!uri) return NULL;
    GUri *u = g_uri_parse(uri, G_URI_FLAGS_NON_DNS | G_URI_FLAGS_PARSE_RELAXED | G_URI_FLAGS_ENCODED, NULL);
    if (!u) return NULL;
    const char *h = g_uri_get_host(u);
    char *r = h && *h ? g_ascii_strdown(h, -1) : NULL;
    g_uri_unref(u);
    return r;
}

/* sem tab/quebra de linha: são os separadores dos arquivos */
static char *clean_field(const char *s) {
    char *r = s ? g_utf8_make_valid(s, -1) : g_strdup("");
    for (char *p = r; *p; p++) if (*p == '\t' || *p == '\n' || *p == '\r') *p = ' ';
    return r;
}

/* ---------- histórico ----------
 * history.tsv é só-anexar ("tempo\turl\ttítulo"); é lido na primeira consulta e
 * regravado compacto quando acumula o dobro de linhas do que tem de entradas. */
static GPtrArray *g_hist = NULL;
static GHashTable *g_hist_idx = NULL;
static int g_hist_fd = -1;

static void hist_item_free(gpointer p) {
    HistItem *h = p;
    g_free(h->url); g_free(h->title); g_free(h->fold); g_free(h);
}

static void hist_refold(HistItem *h) {
    g_free(h->fold);
    char *j = g_strconcat(h->title, " ", h->url, NULL);
    h->fold = text_fold(j);
    g_free(j);
}

static HistItem *hist_touch(const char *url, const char *title, gint64 when, int visits) {
    HistItem *h = g_hash_table_lookup(g_hist_idx, url);
    if (h) {
        h->visits += visits;
        /* volta para o fim: a lista fica em ordem de última visita */
        for (guint i = g_hist->len; i-- > 0;) {
            if (g_hist->pdata[i] != h) continue;
            if (i + 1 < g_hist->len) {
                memmove(&g_hist->pdata[i], &g_hist->pdata[i + 1], (g_hist->len - i - 1) * sizeof(gpointer));
                g_hist->pdata[g_hist->len - 1] = h;
            }
            break;
        }
        if (title && *title && strcmp(title, h->title)) { g_free(h->title); h->title = g_strdup(title); hist_refold(h); }
    } else {
        h = g_new0(HistItem, 1);
        h->url = g_strdup(url);
        h->title = g_strdup(title ? title : "");
        h->visits = visits;
        hist_refold(h);
        g_ptr_array_add(g_hist, h);
        g_hash_table_insert(g_hist_idx, h->url, h);
    }
    h->when = when;
    return h;
}

static void hist_rewrite(void) {
    if (g_private) return;
    GString *o = g_string_new(NULL);
    for (guint i = 0; i < g_hist->len; i++) {
        HistItem *h = g_hist->pdata[i];
        g_string_append_printf(o, "%" G_GINT64_FORMAT "\t%s\t%s\t%d\n", h->when, h->url, h->title, h->visits);
    }
    write_file("history.tsv", o->str, (gssize)o->len);
    g_string_free(o, TRUE);
    if (g_hist_fd >= 0) { close(g_hist_fd); g_hist_fd = -1; }
}

static void hist_load(void) {
    if (g_hist) return;
    g_hist = g_ptr_array_new_with_free_func(hist_item_free);
    g_hist_idx = g_hash_table_new(g_str_hash, g_str_equal);
    char *p = ppath("history.tsv"), *txt = NULL;
    guint lines = 0;
    if (g_file_get_contents(p, &txt, NULL, NULL)) {
        for (char *l = txt, *e; l && *l; l = e) {
            e = strchr(l, '\n');
            if (e) *e++ = 0;
            char *u = strchr(l, '\t');
            if (!u) continue;
            *u++ = 0;
            char *t = strchr(u, '\t');
            if (!t) continue;
            *t++ = 0;
            char *v = strchr(t, '\t');
            int visits = 1;
            if (v) { *v++ = 0; visits = atoi(v); }
            if (*u && visits >= 0) { hist_touch(u, t, g_ascii_strtoll(l, NULL, 10), visits); lines++; }
        }
        g_free(txt);
    }
    g_free(p);
    if (g_hist->len > HIST_MAX) {
        guint cut = g_hist->len - HIST_MAX;
        for (guint i = 0; i < cut; i++) g_hash_table_remove(g_hist_idx, ((HistItem *)g_hist->pdata[i])->url);
        g_ptr_array_remove_range(g_hist, 0, cut);
        lines = G_MAXINT;
    }
    if (lines > g_hist->len * 2 + 200) hist_rewrite();
}

static void hist_append_line(HistItem *h, int visits) {
    if (g_private) return;
    if (g_hist_fd < 0) {
        char *p = ppath("history.tsv");
        g_hist_fd = open(p, O_WRONLY | O_APPEND | O_CREAT | O_CLOEXEC, 0600);
        g_free(p);
        if (g_hist_fd < 0) return;
    }
    char *l = g_strdup_printf("%" G_GINT64_FORMAT "\t%s\t%s\t%d\n", h->when, h->url, h->title, visits);
    if (write(g_hist_fd, l, strlen(l)) < 0) { /* disco cheio: segue só em memória */ }
    g_free(l);
}

void hist_add(const char *url, const char *title) {
    if (g_private || !url || (strncmp(url, "http://", 7) && strncmp(url, "https://", 8) && strncmp(url, "file://", 7))) return;
    if (strlen(url) > 4096) return;
    hist_load();
    char *u = clean_field(url), *t = clean_field(title);
    hist_append_line(hist_touch(u, t, (gint64)time(NULL), 1), 1);
    g_free(u); g_free(t);
}

void hist_set_title(const char *url, const char *title) {
    if (g_private || !g_hist || !url || !title || !*title) return;
    HistItem *h = g_hash_table_lookup(g_hist_idx, url);
    if (!h) return;
    char *t = clean_field(title);
    if (strcmp(t, h->title)) {
        g_free(h->title);
        h->title = t;
        hist_refold(h);
        hist_append_line(h, 0);
    } else g_free(t);
}

GPtrArray *hist_all(void) { hist_load(); return g_hist; }

void hist_remove(const char *url) {
    hist_load();
    HistItem *h = g_hash_table_lookup(g_hist_idx, url);
    if (!h) return;
    g_hash_table_remove(g_hist_idx, h->url);
    g_ptr_array_remove(g_hist, h);
    hist_rewrite();
}

void hist_clear(void) {
    hist_load();
    g_hash_table_remove_all(g_hist_idx);
    g_ptr_array_set_size(g_hist, 0);
    hist_rewrite();
}

/* ---------- favoritos (bookmarks.tsv: "url\ttítulo") ---------- */
static GPtrArray *g_bm = NULL;

static const char *const DEFAULT_BM[][2] = {
    {"https://github.com/cookiepy0/flamebrowser", "FlameBrowser"},
    {"https://github.com/", "GitHub"},
    {"https://github.com/cookiepy0", "FlameWM"},
    {"https://github.com/cookiepy0/flamebrowser/tree/main/docs", "Documentação"},
    {"https://www.youtube.com/", "YouTube"},
    {"https://mail.google.com/", "E-mail"},
};

static void bm_free(gpointer p) { Bookmark *b = p; g_free(b->url); g_free(b->title); g_free(b); }

static void bm_push(const char *url, const char *title) {
    Bookmark *b = g_new0(Bookmark, 1);
    b->url = clean_field(url);
    b->title = clean_field(title);
    g_ptr_array_add(g_bm, b);
}

static void bm_save(void) {
    if (g_private) return;
    GString *o = g_string_new(NULL);
    for (guint i = 0; i < g_bm->len; i++) {
        Bookmark *b = g_bm->pdata[i];
        g_string_append_printf(o, "%s\t%s\n", b->url, b->title);
    }
    write_file("bookmarks.tsv", o->str, (gssize)o->len);
    g_string_free(o, TRUE);
}

GPtrArray *bm_all(void) {
    if (g_bm) return g_bm;
    g_bm = g_ptr_array_new_with_free_func(bm_free);
    char *p = ppath("bookmarks.tsv"), *txt = NULL;
    if (g_file_get_contents(p, &txt, NULL, NULL)) {
        char **v = g_strsplit(txt, "\n", -1);
        for (int i = 0; v[i]; i++) {
            char *t = strchr(v[i], '\t');
            if (!t) continue;
            *t++ = 0;
            if (*v[i]) bm_push(v[i], t);
        }
        g_strfreev(v);
        g_free(txt);
    } else {
        for (size_t i = 0; i < G_N_ELEMENTS(DEFAULT_BM); i++) bm_push(DEFAULT_BM[i][0], DEFAULT_BM[i][1]);
    }
    g_free(p);
    return g_bm;
}

int bm_find(const char *url) {
    GPtrArray *a = bm_all();
    for (guint i = 0; url && i < a->len; i++)
        if (!strcmp(((Bookmark *)a->pdata[i])->url, url)) return (int)i;
    return -1;
}
void bm_add(const char *url, const char *title) {
    if (!url || !*url || bm_find(url) >= 0) return;
    bm_push(url, title && *title ? title : url);
    bm_save();
}
void bm_remove(int i) {
    if (i < 0 || i >= (int)bm_all()->len) return;
    g_ptr_array_remove_index(g_bm, (guint)i);
    bm_save();
}
void bm_rename(int i, const char *title) {
    if (i < 0 || i >= (int)bm_all()->len || !title || !*title) return;
    Bookmark *b = g_bm->pdata[i];
    g_free(b->title);
    b->title = clean_field(title);
    bm_save();
}
void bm_move(int from, int to) {
    GPtrArray *a = bm_all();
    if (from < 0 || to < 0 || from == to || from >= (int)a->len || to >= (int)a->len) return;
    gpointer b = g_ptr_array_steal_index(a, (guint)from);
    g_ptr_array_insert(a, to, b);
    bm_save();
}

/* ---------- sessão ---------- */
void session_save(const char *data) { if (!g_private) write_file("session.tsv", data, -1); }
char *session_load(void) {
    if (g_private) return NULL;
    char *p = ppath("session.tsv"), *t = NULL;
    g_file_get_contents(p, &t, NULL, NULL);
    g_free(p);
    return t;
}

/* ---------- instância única ----------
 * Duas instâncias no mesmo perfil brigariam pelos bancos do WebKit. A trava é
 * um flock (some sozinha se o processo morrer); o socket fica no diretório de
 * runtime porque sun_path só comporta ~107 bytes. */
static int g_sock = -1, g_lock = -1;
static char *g_sock_path = NULL;
static void (*g_on_open)(const char *) = NULL;

static void sock_addr(struct sockaddr_un *a) {
    if (!g_sock_path) {
        char *real = realpath(g_profile, NULL);
        char *h = g_compute_checksum_for_string(G_CHECKSUM_SHA1, real ? real : g_profile, -1);
        h[16] = 0;
        g_sock_path = g_strdup_printf("%s/flamebrowser-%s.sock", g_get_user_runtime_dir(), h);
        g_free(h);
        free(real);
    }
    memset(a, 0, sizeof(*a));
    a->sun_family = AF_UNIX;
    g_strlcpy(a->sun_path, g_sock_path, sizeof(a->sun_path));
}

int ipc_forward(char **urls, int n) {
    char *lp = ppath("lock");
    g_lock = open(lp, O_CREAT | O_RDWR | O_CLOEXEC, 0600);
    g_free(lp);
    if (g_lock < 0 || flock(g_lock, LOCK_EX | LOCK_NB) == 0) return 0;
    /* já há dono: entrega as URLs (tenta por ~2 s, ele pode estar subindo) */
    struct sockaddr_un a;
    sock_addr(&a);
    for (int t = 0; t < 20; t++) {
        int s = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0);
        if (s < 0) return 0;
        if (connect(s, (struct sockaddr *)&a, sizeof(a)) == 0) {
            GString *m = g_string_new(NULL);
            for (int i = 0; i < n; i++) g_string_append_printf(m, "%s\n", urls[i]);
            if (!n) g_string_append_c(m, '\n');
            int ok = send(s, m->str, m->len, MSG_NOSIGNAL) == (ssize_t)m->len;
            g_string_free(m, TRUE);
            close(s);
            return ok;
        }
        close(s);
        g_usleep(100000);
    }
    fprintf(stderr, "FlameBrowser: o perfil já está em uso por outro processo que não responde.\n");
    return 1;
}

static gboolean ipc_cb(gint fd, GIOCondition c, gpointer d) {
    (void)c; (void)d;
    int s = accept4(fd, NULL, NULL, SOCK_CLOEXEC);
    if (s < 0) return G_SOURCE_CONTINUE;
    struct timeval tv = { 0, 300000 };
    setsockopt(s, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));
    GString *m = g_string_new(NULL);
    char buf[4096];
    ssize_t n;
    while ((n = read(s, buf, sizeof(buf))) > 0 && m->len < 65536) g_string_append_len(m, buf, n);
    close(s);
    int any = 0;
    char **v = g_strsplit(m->str, "\n", -1);
    for (int i = 0; v[i]; i++) if (*v[i]) { g_on_open(v[i]); any = 1; }
    if (!any) g_on_open(NULL);
    g_strfreev(v);
    g_string_free(m, TRUE);
    return G_SOURCE_CONTINUE;
}

void ipc_listen(void (*on_open)(const char *)) {
    struct sockaddr_un a;
    if (g_lock < 0) return;
    g_on_open = on_open;
    sock_addr(&a);
    g_sock = socket(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK, 0);
    if (g_sock < 0) return;
    unlink(a.sun_path);
    mode_t old = umask(0077);
    int ok = bind(g_sock, (struct sockaddr *)&a, sizeof(a)) == 0 && listen(g_sock, 4) == 0;
    umask(old);
    if (!ok) { close(g_sock); g_sock = -1; return; }
    g_unix_fd_add(g_sock, G_IO_IN, ipc_cb, NULL);
}

void ipc_close(void) { if (g_sock >= 0 && g_sock_path) unlink(g_sock_path); }

/* ---------- ciclo de vida ---------- */
void store_init(const char *profile, int private_mode) {
    g_profile = g_strdup(profile);
    g_private = private_mode;
    g_mkdir_with_parents(profile, 0700);
    g_cfg = g_key_file_new();
    char *p = ppath("settings.ini");
    g_key_file_load_from_file(g_cfg, p, G_KEY_FILE_KEEP_COMMENTS, NULL);
    g_free(p);
}

void store_flush(void) {
    if (g_cfg_timer) { g_source_remove(g_cfg_timer); g_cfg_timer = 0; cfg_write(); }
}
