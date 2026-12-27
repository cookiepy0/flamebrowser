/*
 * Bloqueador de anúncios/rastreadores.
 *
 * O WebKitGTK 4.1 não executa WebExtensions, então a extensão uBlock Origin em
 * si não roda aqui. O que dá o resultado dela são as listas, e essas usamos:
 * uBlock filters, EasyList, EasyPrivacy & cia. são convertidas da sintaxe
 * ABP/uBO para as "content rules" do WebKit, que viram bytecode (DFA) em disco.
 *
 * Por que é leve:
 *   - nenhum JavaScript por requisição: o WebKit casa a URL direto no DFA;
 *   - o bytecode é mapeado do disco (páginas limpas, descartáveis pelo kernel);
 *   - baixar, converter e compilar acontece num processo filho com nice 19,
 *     então o pico de memória da compilação nunca fica no navegador.
 *
 * O que não é convertido: regras com regex, scriptlets (+js), filtros
 * procedurais (:has-text, :upward...), removeparam/csp/header. Para o YouTube
 * há um script próprio (YT_JS) com o mesmo efeito dos scriptlets principais.
 *
 * Arquivos em <perfil>/adblock:
 *   *.txt        listas baixadas       user.txt   regras do usuário (sintaxe uBO)
 *   allow.txt    sites sem bloqueio    store/     filtro compilado
 */
#include "adblock.h"

#include <errno.h>
#include <fcntl.h>
#include <glib/gstdio.h>
#include <libsoup/soup.h>
#include <stdio.h>
#include <string.h>
#include <sys/file.h>
#include <sys/resource.h>
#include <sys/stat.h>
#include <time.h>
#include <unistd.h>
#include <utime.h>

#define FILTER_ID   "flame"
#define BUILTIN_ID  "flame-builtin"
#define MAX_RULES   148000          /* o WebKit recusa listas com mais de 150 mil */
#define UPDATE_SECS (4 * 24 * 3600)

/* Ordem = prioridade: se o teto de regras estourar, corta do fim. */
static const struct { const char *file, *url; } LISTS[] = {
    {"ublock-unbreak.txt",  "https://ublockorigin.github.io/uAssets/filters/unbreak.min.txt"},
    {"ublock-quick.txt",    "https://ublockorigin.github.io/uAssets/filters/quick-fixes.min.txt"},
    {"ublock-filters.txt",  "https://ublockorigin.github.io/uAssets/filters/filters.min.txt"},
    {"ublock-privacy.txt",  "https://ublockorigin.github.io/uAssets/filters/privacy.min.txt"},
    {"ublock-badware.txt",  "https://ublockorigin.github.io/uAssets/filters/badware.min.txt"},
    {"easylist-pt.txt",     "https://easylist-downloads.adblockplus.org/easylistportuguese.txt"},
    {"easylist.txt",        "https://ublockorigin.github.io/uAssets/thirdparties/easylist.txt"},
    {"easyprivacy.txt",     "https://ublockorigin.github.io/uAssets/thirdparties/easyprivacy.txt"},
};

/* Usada só até as listas completas chegarem (primeira execução/offline). */
static const char BUILTIN_LIST[] =
    "||doubleclick.net^\n||googlesyndication.com^\n||googleadservices.com^\n"
    "||google-analytics.com^\n||googletagmanager.com^$3p\n||googletagservices.com^\n"
    "||adservice.google.com^\n||2mdn.net^\n||amazon-adsystem.com^\n||adnxs.com^\n"
    "||taboola.com^$3p\n||outbrain.com^$3p\n||criteo.com^$3p\n||criteo.net^\n"
    "||rubiconproject.com^\n||pubmatic.com^\n||openx.net^\n||casalemedia.com^\n"
    "||adsrvr.org^\n||scorecardresearch.com^\n||quantserve.com^\n||moatads.com^\n"
    "||hotjar.com^$3p\n||mgid.com^$3p\n||revcontent.com^$3p\n||popads.net^\n"
    "||popcash.net^\n||propellerads.com^\n||adsterra.com^\n||exoclick.com^\n"
    "||smartadserver.com^\n||teads.tv^$3p\n||navdmp.com^\n||tailtarget.com^\n"
    "||connect.facebook.net^*/fbevents.js\n||bat.bing.com^\n||clarity.ms^$3p\n"
    "||mc.yandex.ru^\n||advertising.com^\n||3lift.com^\n||sharethrough.com^\n"
    "||indexww.com^\n||bidswitch.net^\n||yieldmo.com^\n||zedo.com^\n"
    "##ins.adsbygoogle\n##[id^=\"google_ads_iframe\"]\n##[id^=\"div-gpt-ad\"]\n";

/* ===================================================================== */
/* Conversor ABP/uBO -> content rules do WebKit                           */
/* ===================================================================== */

typedef struct {
    GString *block, *except, *important, *docblock, *generic, *ghide, *specific, *tail;
    GHashTable *seen;      /* regras de rede já emitidas / canceladas por badfilter */
    GHashTable *cexc;      /* seletor -> GPtrArray de domínios isentos (#@#) */
    GHashTable *cspec;     /* "dom1,dom2" -> GString com seletores */
    GPtrArray  *cgen;      /* seletores genéricos */
    GHashTable *cgen_seen;
    int n, skipped;
} Conv;

enum {
    T_SCRIPT = 1, T_IMAGE = 2, T_CSS = 4, T_FONT = 8, T_MEDIA = 16, T_XHR = 32,
    T_FRAME = 64, T_WS = 128, T_PING = 256, T_OTHER = 512, T_POPUP = 1024, T_DOC = 2048
};
#define T_ALLSUB (T_SCRIPT | T_IMAGE | T_CSS | T_FONT | T_MEDIA | T_XHR | T_FRAME | T_WS | T_PING | T_OTHER)

static const struct { const char *name; int bit; } TYPE_OPTS[] = {
    {"script", T_SCRIPT}, {"image", T_IMAGE}, {"stylesheet", T_CSS}, {"css", T_CSS},
    {"font", T_FONT}, {"media", T_MEDIA}, {"xmlhttprequest", T_XHR}, {"xhr", T_XHR},
    {"subdocument", T_FRAME}, {"frame", T_FRAME}, {"websocket", T_WS}, {"ping", T_PING},
    {"beacon", T_PING}, {"other", T_OTHER}, {"object", T_OTHER}, {"popup", T_POPUP},
    {"popunder", T_POPUP}, {"document", T_DOC}, {"doc", T_DOC},
};
/* nomes do WebKit para cada bit (frame/doc são tratados à parte) */
static const struct { int bit; const char *json; } TYPE_JSON[] = {
    {T_SCRIPT, "\"script\""}, {T_IMAGE, "\"image\",\"svg-document\""}, {T_CSS, "\"style-sheet\""},
    {T_FONT, "\"font\""}, {T_MEDIA, "\"media\""}, {T_XHR, "\"fetch\""}, {T_WS, "\"websocket\""},
    {T_PING, "\"ping\""}, {T_OTHER, "\"other\""}, {T_POPUP, "\"popup\""},
};

static void json_append(GString *o, const char *s) {
    for (; *s; s++) {
        unsigned char c = (unsigned char)*s;
        if (c == '"' || c == '\\') { g_string_append_c(o, '\\'); g_string_append_c(o, (char)c); }
        else if (c < 0x20) g_string_append_printf(o, "\\u%04x", c);
        else g_string_append_c(o, (char)c);
    }
}

static int is_ascii(const char *s) {
    for (; *s; s++) if ((unsigned char)*s >= 0x80) return 0;
    return 1;
}

static int is_plain_host(const char *s, size_t n) {
    if (!n) return 0;
    int dot = 0;
    for (size_t i = 0; i < n; i++) {
        char c = s[i];
        if (c == '.') dot = 1;
        else if (!g_ascii_isalnum(c) && c != '-' && c != '_') return 0;
    }
    return dot && s[0] != '.' && s[n - 1] != '.';
}

/* padrão ABP -> subconjunto de regex aceito pelo WebKit. NULL = não dá. */
static char *pattern_to_regex(const char *pat, int *host_only) {
    *host_only = 0;
    if (!is_ascii(pat)) return NULL;
    size_t n = strlen(pat);
    GString *r = g_string_sized_new(n * 2 + 32);
    int end_anchor = 0;
    if (n >= 2 && pat[0] == '|' && pat[1] == '|') {
        pat += 2; n -= 2;
        g_string_append(r, "^[^:]+://+([^:/]+\\.)?");
        if (n && pat[n - 1] == '^' && is_plain_host(pat, n - 1)) {
            for (size_t i = 0; i < n - 1; i++) {
                if (pat[i] == '.') g_string_append(r, "\\.");
                else g_string_append_c(r, g_ascii_tolower(pat[i]));
            }
            g_string_append(r, "[:/]");
            *host_only = 1;
            return g_string_free(r, FALSE);
        }
    } else if (n && pat[0] == '|') {
        pat++; n--;
        g_string_append_c(r, '^');
    }
    if (n && pat[n - 1] == '|') { n--; end_anchor = 1; }
    while (n && pat[0] == '*' && r->len == 0) { pat++; n--; }
    while (n && pat[n - 1] == '*' && !end_anchor) n--;
    if (!n) {
        if (r->len > 1) { g_string_free(r, TRUE); return NULL; }
        g_string_assign(r, ".*");
        return g_string_free(r, FALSE);
    }
    for (size_t i = 0; i < n; i++) {
        char c = pat[i];
        if (c == '*') {
            while (i + 1 < n && pat[i + 1] == '*') i++;
            g_string_append(r, ".*");
        } else if (c == '^') {
            if (i == n - 1 && !end_anchor) {
                g_string_append(r, "([^a-zA-Z0-9_.%-].*)?$");
            } else {
                g_string_append(r, "[^a-zA-Z0-9_.%-]");
            }
        } else {
            if (strchr(".+?()[]{}|\\$/", c)) g_string_append_c(r, '\\');
            g_string_append_c(r, c);
        }
    }
    if (end_anchor) g_string_append_c(r, '$');
    return g_string_free(r, FALSE);
}

/* Separa "a.com|~b.com" em listas JSON. Entidades (google.*) não existem no
 * WebKit e são ignoradas. */
static void split_domains(const char *s, const char *sep, GString *inc, GString *exc, int *bad) {
    char **v = g_strsplit(s, sep, -1);
    for (int i = 0; v[i]; i++) {
        char *d = g_strstrip(v[i]);
        int neg = (*d == '~');
        if (neg) d++;
        if (!*d) continue;
        if (!is_plain_host(d, strlen(d))) { *bad = 1; continue; }
        GString *t = neg ? exc : inc;
        char *low = g_ascii_strdown(d, -1);
        g_string_append_printf(t, "%s\"*%s\"", t->len ? "," : "", low);
        g_free(low);
    }
    g_strfreev(v);
}

static void emit(Conv *c, GString *dst, const char *regex, int match_case, int types, int party,
                 const char *inc, const char *exc, const char *action) {
    if (c->n >= MAX_RULES) { c->skipped++; return; }
    c->n++;
    g_string_append(dst, ",{\"trigger\":{\"url-filter\":\"");
    json_append(dst, regex);
    g_string_append_c(dst, '"');
    if (match_case) g_string_append(dst, ",\"url-filter-is-case-sensitive\":true");
    if (types && (types & T_ALLSUB) != T_ALLSUB) {
        g_string_append(dst, ",\"resource-type\":[");
        int first = 1;
        for (size_t i = 0; i < G_N_ELEMENTS(TYPE_JSON); i++) {
            if (!(types & TYPE_JSON[i].bit)) continue;
            g_string_append_printf(dst, "%s%s", first ? "" : ",", TYPE_JSON[i].json);
            first = 0;
        }
        if (types & (T_FRAME | T_DOC)) g_string_append_printf(dst, "%s\"document\"", first ? "" : ",");
        g_string_append_c(dst, ']');
    }
    if (party) g_string_append_printf(dst, ",\"load-type\":[\"%s\"]", party == 1 ? "third-party" : "first-party");
    if (inc && *inc) g_string_append_printf(dst, ",\"if-domain\":[%s]", inc);
    else if (exc && *exc) g_string_append_printf(dst, ",\"unless-domain\":[%s]", exc);
    g_string_append_printf(dst, "},\"action\":{\"type\":\"%s\"}}\n", action);
}

/* "$" que inicia as opções; padrões podem conter "$" literal. */
static char *find_options(char *s) {
    char *d = strrchr(s, '$');
    if (!d || !d[1]) return NULL;
    if (d[1] == '/' || d[1] == ')') return NULL;
    for (char *p = d + 1; *p && *p != '='; p++)
        if (!g_ascii_isalnum(*p) && !strchr("~,_-", *p)) return NULL;
    return d;
}

static void conv_network(Conv *c, const char *line) {
    char *buf = g_strdup(line), *s = buf;
    int exception = 0;
    if (s[0] == '@' && s[1] == '@') { exception = 1; s += 2; }

    char *opts = find_options(s);
    if (opts) *opts++ = 0;
    size_t sl = strlen(s);
    if (sl > 1 && s[0] == '/' && s[sl - 1] == '/') goto skip;   /* regex */

    int pos = 0, neg = 0, party = 0, match_case = 0, important = 0, all = 0, ghide = 0, bad = 0;
    GString *inc = g_string_new(NULL), *exc = g_string_new(NULL);
    if (opts) {
        char **o = g_strsplit(opts, ",", -1);
        for (int i = 0; o[i] && !bad; i++) {
            char *k = o[i], *val = strchr(k, '=');
            if (val) *val++ = 0;
            int inv = (*k == '~');
            const char *kk = k + inv;
            if (!*kk || *kk == '_') continue;
            if (!strcmp(kk, "third-party") || !strcmp(kk, "3p")) party = inv ? 2 : 1;
            else if (!strcmp(kk, "first-party") || !strcmp(kk, "1p")) party = inv ? 1 : 2;
            else if (!strcmp(kk, "match-case")) match_case = 1;
            else if (!strcmp(kk, "important")) important = 1;
            else if (!strcmp(kk, "all")) all = 1;
            else if (!strcmp(kk, "ghide") || !strcmp(kk, "generichide")) ghide = 1;
            else if (!strcmp(kk, "ehide") || !strcmp(kk, "elemhide")) ghide = 2;
            else if (!strcmp(kk, "redirect") || !strcmp(kk, "rewrite")) { /* bloqueio simples */ }
            else if ((!strcmp(kk, "domain") || !strcmp(kk, "from")) && val) {
                int ent = 0;
                split_domains(val, "|", inc, exc, &ent);
                /* só entidades: sem o domínio a regra viraria global */
                if (ent && !inc->len) bad = 1;
            } else {
                int bit = 0;
                for (size_t t = 0; t < G_N_ELEMENTS(TYPE_OPTS); t++)
                    if (!strcmp(kk, TYPE_OPTS[t].name)) bit = TYPE_OPTS[t].bit;
                if (!bit || val) bad = 1;
                else if (inv) neg |= bit;
                else pos |= bit;
            }
        }
        g_strfreev(o);
    }
    /* if-domain e unless-domain não convivem na mesma regra */
    if (inc->len && exc->len) bad = 1;
    if (!bad) {
        int host_only = 0;
        char *re = pattern_to_regex(s, &host_only);
        int types = pos ? pos : (neg ? (T_ALLSUB & ~neg) : 0);
        if (all) types = 0;
        if (!re || (!strcmp(re, ".*") && !inc->len && !(exception && ghide))) {
            c->skipped++;
        } else if (ghide) {
            if (exception)
                emit(c, ghide == 1 ? c->ghide : c->tail, re, host_only, T_DOC, 0,
                     inc->str, exc->str, "ignore-previous-rules");
        } else if (exception && (types & T_DOC) && host_only) {
            /* @@||site^$document: site inteiro liberado */
            char *h = g_ascii_strdown(s + 2, (gssize)strlen(s + 2) - 1);
            char *dom = g_strdup_printf("\"*%s\"", h);
            emit(c, c->tail, ".*", 0, 0, 0, dom, NULL, "ignore-previous-rules");
            g_free(dom); g_free(h);
        } else {
            int docblock = !exception && (all || (types & T_DOC));
            GString *dst = exception ? c->except : (docblock ? c->docblock : (important ? c->important : c->block));
            emit(c, dst, re, match_case || host_only, types, party, inc->str, exc->str,
                 exception ? "ignore-previous-rules" : "block");
        }
        g_free(re);
    } else {
        c->skipped++;
    }
    g_string_free(inc, TRUE);
    g_string_free(exc, TRUE);
    g_free(buf);
    return;
skip:
    c->skipped++;
    g_free(buf);
}

/* Um seletor inválido faz o WebKit descartar o grupo inteiro; deixa passar só
 * pseudo-classes que ele certamente entende. */
static int selector_ok(const char *s) {
    static const char *ok[] = {
        "not(", "has(", "is(", "where(", "first-child", "last-child", "nth-child(", "nth-last-child(",
        "nth-of-type(", "nth-last-of-type(", "first-of-type", "last-of-type", "only-child",
        "empty", "root", "before", "after", "checked", "link",
    };
    int depth = 0, br = 0;
    char q = 0;
    if (!is_ascii(s) || strchr(s, '{') || strchr(s, '}') || strstr(s, "/*") || !*s) return 0;
    for (const char *p = s; *p; p++) {
        if (q) { if (*p == '\\' && p[1]) p++; else if (*p == q) q = 0; continue; }
        if (*p == '\\' && p[1]) { p++; continue; }
        if (*p == '"' || *p == '\'') q = *p;
        else if (*p == '[') br++;
        else if (*p == ']') br--;
        else if (br) continue;
        else if (*p == '(') depth++;
        else if (*p == ')') depth--;
        else if (*p == ':') {
            if (p[1] == ':') p++;
            int hit = 0;
            for (size_t i = 0; i < G_N_ELEMENTS(ok) && !hit; i++) {
                size_t l = strlen(ok[i]);
                if (!strncmp(p + 1, ok[i], l) &&
                    (ok[i][l - 1] == '(' || (!g_ascii_isalnum(p[1 + l]) && p[1 + l] != '-' && p[1 + l] != '('))) hit = 1;
            }
            if (!hit) return 0;
        }
        if (depth < 0 || br < 0) return 0;
    }
    return !q && !depth && !br;
}

/* Marcador de filtro cosmético: "##", "#@#", "#?#", "#$#"... */
static const char *find_cosmetic(const char *l, int *kind, size_t *mlen) {
    for (const char *p = strchr(l, '#'); p; p = strchr(p + 1, '#')) {
        if (p[1] == '#') { *kind = 0; *mlen = 2; return p; }
        if (p[1] == '@' && p[2] == '#') { *kind = 1; *mlen = 3; return p; }
        size_t i = 1;
        while (p[i] && strchr("@?$%", p[i]) && i < 4) i++;
        if (i > 1 && p[i] == '#') { *kind = 2; *mlen = i + 1; return p; }
    }
    return NULL;
}

static void conv_cosmetic(Conv *c, const char *line, const char *mark, int kind, size_t mlen, int pass) {
    char *sel = g_strstrip(g_strdup(mark + mlen));
    char *doms = g_strndup(line, (gsize)(mark - line));
    if (kind == 2 || !selector_ok(sel)) { if (pass == 1) c->skipped++; goto out; }
    if (pass == 0) {
        if (kind != 1) goto out;
        GPtrArray *a = g_hash_table_lookup(c->cexc, sel);
        if (!a) { a = g_ptr_array_new_with_free_func(g_free); g_hash_table_insert(c->cexc, g_strdup(sel), a); }
        g_ptr_array_add(a, g_strdup(doms));
        goto out;
    }
    if (kind == 1) goto out;
    int bad = 0;
    GString *inc = g_string_new(NULL), *exc = g_string_new(NULL);
    split_domains(doms, ",", inc, exc, &bad);
    if (inc->len) {
        GPtrArray *a = g_hash_table_lookup(c->cexc, sel);
        int cancelled = 0;
        for (guint i = 0; a && i < a->len; i++) if (!strcmp(a->pdata[i], doms)) cancelled = 1;
        if (!cancelled) {
            GString *g = g_hash_table_lookup(c->cspec, inc->str);
            if (!g) { g = g_string_new(NULL); g_hash_table_insert(c->cspec, g_strdup(inc->str), g); }
            g_string_append_printf(g, "%s%s", g->len ? "," : "", sel);
        }
    } else if (!bad && g_hash_table_add(c->cgen_seen, g_strdup(sel))) {
        GPtrArray *a = g_hash_table_lookup(c->cexc, sel);
        int global = 0;
        for (guint i = 0; a && i < a->len; i++) {
            if (!*(char *)a->pdata[i]) global = 1;
            int b = 0;
            GString *none = g_string_new(NULL);
            split_domains(a->pdata[i], ",", exc, none, &b);
            g_string_free(none, TRUE);
        }
        if (global) { /* cancelado para todos */ }
        else if (exc->len) {
            if (c->n < MAX_RULES) {
                c->n++;
                g_string_append(c->generic, ",{\"trigger\":{\"url-filter\":\".*\",\"resource-type\":[\"document\"],\"unless-domain\":[");
                g_string_append(c->generic, exc->str);
                g_string_append(c->generic, "]},\"action\":{\"type\":\"css-display-none\",\"selector\":\"");
                json_append(c->generic, sel);
                g_string_append(c->generic, "\"}}\n");
            }
        } else g_ptr_array_add(c->cgen, g_strdup(sel));
    }
    g_string_free(inc, TRUE);
    g_string_free(exc, TRUE);
out:
    g_free(sel);
    g_free(doms);
}

/* !#if: não somos nenhum dos ambientes do uBO; "!x" é verdadeiro. */
static int eval_if(const char *e) {
    while (*e == ' ') e++;
    if (strstr(e, "||")) {
        char **v = g_strsplit(e, "||", -1); int r = 0;
        for (int i = 0; v[i]; i++) r |= eval_if(v[i]);
        g_strfreev(v); return r;
    }
    if (strstr(e, "&&")) {
        char **v = g_strsplit(e, "&&", -1); int r = 1;
        for (int i = 0; v[i]; i++) r &= eval_if(v[i]);
        g_strfreev(v); return r;
    }
    return *e == '!';
}

static void conv_text(Conv *c, const char *text, int pass) {
    int skip_depth = 0, depth = 0;
    const char *p = text;
    while (*p) {
        const char *e = strchrnul(p, '\n');
        size_t n = (size_t)(e - p);
        while (n && (p[n - 1] == '\r' || p[n - 1] == ' ')) n--;
        if (n > 0 && n < 8192) {
            char *l = g_strndup(p, n);
            if (!strncmp(l, "!#if ", 5)) {
                depth++;
                if (!skip_depth && !eval_if(l + 5)) skip_depth = depth;
            } else if (!strncmp(l, "!#else", 6)) {
                if (skip_depth == depth) skip_depth = 0;
                else if (!skip_depth) skip_depth = depth;
            } else if (!strncmp(l, "!#endif", 7)) {
                if (skip_depth == depth) skip_depth = 0;
                if (depth) depth--;
            } else if (!skip_depth && l[0] != '!' && l[0] != '[' && !(l[0] == '#' && (l[1] == ' ' || !l[1]))) {
                int kind = 0; size_t ml = 0;
                const char *m = find_cosmetic(l, &kind, &ml);
                if (m) { if (pass < 2) conv_cosmetic(c, l, m, kind, ml, pass); }
                else if (pass == 0) {
                    /* badfilter cancela a regra de mesmo texto */
                    char *b = strstr(l, "badfilter");
                    if (b && b > l) {
                        char *orig = g_strndup(l, (gsize)(b - 1 - l));
                        if (b[-1] == ',' || b[-1] == '$') g_hash_table_add(c->seen, orig);
                        else g_free(orig);
                    }
                } else if (pass == 2 && g_hash_table_add(c->seen, g_strdup(l))) conv_network(c, l);
            }
            g_free(l);
        }
        p = *e ? e + 1 : e;
    }
}

static void ptr_array_free0(gpointer p) { g_ptr_array_free(p, TRUE); }
static void gstring_free0(gpointer p) { g_string_free(p, TRUE); }

/* Converte as listas (texto ABP/uBO) em JSON de content rules. */
static char *convert_lists(char **texts, int ntexts, char **allow, gsize *out_len, int *out_rules, int *out_skipped) {
    Conv c = {0};
    GString **bk[] = {&c.block, &c.except, &c.important, &c.docblock, &c.generic, &c.ghide, &c.specific, &c.tail};
    for (size_t i = 0; i < G_N_ELEMENTS(bk); i++) *bk[i] = g_string_new(NULL);
    c.seen = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, NULL);
    c.cexc = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, ptr_array_free0);
    c.cspec = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, gstring_free0);
    c.cgen = g_ptr_array_new_with_free_func(g_free);
    c.cgen_seen = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, NULL);

    /* passes: 0 = exceções e badfilter; 1 = cosméticos; 2 = rede. A rede vem
     * por último para o teto de regras cortar só o fim da lista menos prioritária. */
    for (int i = 0; i < ntexts; i++) if (texts[i]) conv_text(&c, texts[i], 0);
    for (int i = 0; i < ntexts; i++) if (texts[i]) conv_text(&c, texts[i], 1);

    /* genéricos em grupos: menos regras para o WebKit percorrer por página */
    for (guint i = 0; i < c.cgen->len; i += 100) {
        g_string_append(c.generic, ",{\"trigger\":{\"url-filter\":\".*\",\"resource-type\":[\"document\"]},"
                                   "\"action\":{\"type\":\"css-display-none\",\"selector\":\"");
        for (guint k = i; k < c.cgen->len && k < i + 100; k++) {
            if (k > i) g_string_append_c(c.generic, ',');
            json_append(c.generic, c.cgen->pdata[k]);
        }
        g_string_append(c.generic, "\"}}\n");
        c.n++;
    }
    GHashTableIter it; gpointer k, v;
    g_hash_table_iter_init(&it, c.cspec);
    while (g_hash_table_iter_next(&it, &k, &v)) {
        g_string_append_printf(c.specific, ",{\"trigger\":{\"url-filter\":\".*\",\"resource-type\":[\"document\"],\"if-domain\":[%s]},"
                                           "\"action\":{\"type\":\"css-display-none\",\"selector\":\"", (char *)k);
        json_append(c.specific, ((GString *)v)->str);
        g_string_append(c.specific, "\"}}\n");
        c.n++;
    }
    for (int i = 0; i < ntexts; i++) if (texts[i]) conv_text(&c, texts[i], 2);
    for (int i = 0; allow && allow[i]; i++) {
        char *h = g_strstrip(allow[i]);
        if (!is_plain_host(h, strlen(h)) && strcmp(h, "localhost") != 0) continue;
        g_string_append_printf(c.tail, ",{\"trigger\":{\"url-filter\":\".*\",\"if-domain\":[\"*%s\"]},"
                                       "\"action\":{\"type\":\"ignore-previous-rules\"}}\n", h);
        c.n++;
    }

    /* Regra final do bloco de rede: navegação de topo nunca é barrada por
     * filtro comum (links que passam por domínio de rastreio continuam
     * abrindo); só $document/$all, que vêm depois, barram a página. */
    static const char TOPDOC[] =
        ",{\"trigger\":{\"url-filter\":\".*\",\"resource-type\":[\"document\"],\"load-context\":[\"top-frame\"]},"
        "\"action\":{\"type\":\"ignore-previous-rules\"}}\n";
    GString *o = g_string_sized_new(c.block->len + c.generic->len + c.specific->len + 65536);
    g_string_append_c(o, '[');
    GString *order[] = {c.block, c.except, c.important, NULL, c.docblock, c.generic, c.ghide, c.specific, c.tail};
    for (size_t i = 0; i < G_N_ELEMENTS(order); i++) {
        const char *s = order[i] ? order[i]->str : TOPDOC;
        if (!*s) continue;
        g_string_append(o, o->len == 1 ? s + 1 : s);
    }
    g_string_append_c(o, ']');
    if (out_rules) *out_rules = c.n + 1;
    if (out_skipped) *out_skipped = c.skipped;
    for (size_t i = 0; i < G_N_ELEMENTS(bk); i++) g_string_free(*bk[i], TRUE);
    g_hash_table_destroy(c.seen); g_hash_table_destroy(c.cexc); g_hash_table_destroy(c.cspec);
    g_hash_table_destroy(c.cgen_seen); g_ptr_array_free(c.cgen, TRUE);
    *out_len = o->len;
    return g_string_free(o, FALSE);
}

/* ===================================================================== */
/* Processo filho                                                         */
/* ===================================================================== */

typedef struct { GMainLoop *loop; int ok; } SaveCtx;

static void child_saved_cb(GObject *o, GAsyncResult *r, gpointer data) {
    SaveCtx *sc = data;
    GError *err = NULL;
    WebKitUserContentFilter *f = webkit_user_content_filter_store_save_finish(
        WEBKIT_USER_CONTENT_FILTER_STORE(o), r, &err);
    if (f) { sc->ok = 1; webkit_user_content_filter_unref(f); }
    else { fprintf(stderr, "adblock: %s\n", err ? err->message : "falha ao compilar"); g_clear_error(&err); }
    g_main_loop_quit(sc->loop);
}

static void fetch_list(SoupSession *ss, const char *url, const char *path) {
    SoupMessage *m = soup_message_new("GET", url);
    if (!m) return;
    struct stat st;
    if (stat(path, &st) == 0 && st.st_size > 0) {
        GDateTime *dt = g_date_time_new_from_unix_utc(st.st_mtime);
        char *h = soup_date_time_to_string(dt, SOUP_DATE_HTTP);
        soup_message_headers_replace(soup_message_get_request_headers(m), "If-Modified-Since", h);
        g_free(h); g_date_time_unref(dt);
    }
    GError *err = NULL;
    GBytes *b = soup_session_send_and_read(ss, m, NULL, &err);
    guint code = soup_message_get_status(m);
    if (b && code == 200) {
        gsize n = 0;
        const char *d = g_bytes_get_data(b, &n);
        /* portal cativo/página de erro com 200 não pode virar lista */
        if (n > 1024 && (d[0] == '!' || d[0] == '[')) g_file_set_contents(path, d, (gssize)n, NULL);
    } else if (code == 304) {
        utime(path, NULL);
    } else {
        fprintf(stderr, "adblock: %s -> %s\n", url, err ? err->message : "erro HTTP");
    }
    g_clear_error(&err);
    if (b) g_bytes_unref(b);
    g_object_unref(m);
}

int adblock_child_main(const char *profile, int fetch) {
    setpriority(PRIO_PROCESS, 0, 19);
    char *dir = g_build_filename(profile, "adblock", NULL);
    char *store_dir = g_build_filename(dir, "store", NULL);
    g_mkdir_with_parents(store_dir, 0700);
    char *lock = g_build_filename(dir, "lock", NULL);
    int lfd = open(lock, O_CREAT | O_RDWR | O_CLOEXEC, 0600);
    if (lfd < 0 || flock(lfd, LOCK_EX) != 0) return 1;

    char *texts[G_N_ELEMENTS(LISTS) + 1] = {0};
    SoupSession *ss = fetch ? soup_session_new_with_options("timeout", 30, "user-agent", "Mozilla/5.0", NULL) : NULL;
    int have = 0;
    /* Compilar tudo chega a ~440 MB de pico. Com menos de 3 GB de RAM fica de
     * fora a EasyPrivacy (um terço das regras); FLAME_ADBLOCK_FULL=1 força. */
    int lite = !getenv("FLAME_ADBLOCK_FULL") &&
               (sysconf(_SC_PHYS_PAGES) / 1024) * sysconf(_SC_PAGE_SIZE) < 3L * 1024 * 1024;
    for (size_t i = 0; i < G_N_ELEMENTS(LISTS); i++) {
        if (lite && !strcmp(LISTS[i].file, "easyprivacy.txt")) continue;
        char *path = g_build_filename(dir, LISTS[i].file, NULL);
        if (ss) fetch_list(ss, LISTS[i].url, path);
        if (g_file_get_contents(path, &texts[i], NULL, NULL)) have++;
        g_free(path);
    }
    if (ss) g_object_unref(ss);
    char *up = g_build_filename(dir, "user.txt", NULL);
    g_file_get_contents(up, &texts[G_N_ELEMENTS(LISTS)], NULL, NULL);
    g_free(up);
    if (!have) return 2;     /* sem rede e sem listas: segue a lista embutida */

    char *al = NULL, **allow = NULL;
    char *ap = g_build_filename(dir, "allow.txt", NULL);
    if (g_file_get_contents(ap, &al, NULL, NULL)) allow = g_strsplit(al, "\n", -1);
    g_free(ap);

    gsize len = 0;
    int rules = 0, skipped = 0;
    char *json = convert_lists(texts, (int)G_N_ELEMENTS(texts), allow, &len, &rules, &skipped);
    for (size_t i = 0; i < G_N_ELEMENTS(texts); i++) g_free(texts[i]);
    const char *dump = getenv("FLAME_ADBLOCK_DUMP");
    if (dump) g_file_set_contents(dump, json, (gssize)len, NULL);

    SaveCtx sc = { g_main_loop_new(NULL, FALSE), 0 };
    WebKitUserContentFilterStore *st = webkit_user_content_filter_store_new(store_dir);
    GBytes *src = g_bytes_new_take(json, len);
    webkit_user_content_filter_store_save(st, FILTER_ID, src, NULL, child_saved_cb, &sc);
    g_main_loop_run(sc.loop);
    if (getenv("FLAME_DEBUG") || dump)
        fprintf(stderr, "adblock: %d regras (%d ignoradas), ok=%d\n", rules, skipped, sc.ok);
    return sc.ok ? 0 : 3;
}

/* ===================================================================== */
/* Lado do navegador                                                      */
/* ===================================================================== */

/* YouTube: remove os campos de anúncio das respostas do player, como fazem os
 * scriptlets json-prune/set-constant do uBO. Só injetado em youtube.com. */
static const char YT_JS[] =
    "(function(){'use strict';"
    "var K=['adPlacements','playerAds','adSlots','adBreakHeartbeatParams'];"
    "function prune(o){if(!o||typeof o!=='object')return o;"
    " for(var i=0;i<K.length;i++)if(K[i] in o)delete o[K[i]];"
    " if(o.playerResponse&&typeof o.playerResponse==='object')prune(o.playerResponse);"
    " return o;}"
    "var P=JSON.parse;JSON.parse=function(){return prune(P.apply(this,arguments));};"
    "var R=Response.prototype.json;Response.prototype.json=function(){return R.apply(this,arguments).then(prune);};"
    "var v;try{Object.defineProperty(window,'ytInitialPlayerResponse',{configurable:true,"
    " get:function(){return v;},set:function(x){v=prune(x);}});}catch(e){}"
    "})();";

void (*adblock_on_ready)(int user_requested) = NULL;

static WebKitUserContentManager *g_ucm = NULL;
static WebKitUserContentFilterStore *g_store = NULL;
static WebKitUserContentFilter *g_filter = NULL;
static WebKitUserScript *g_yt = NULL;
static char *g_dir = NULL, *g_profile = NULL;
static GHashTable *g_allow = NULL;
static int g_ready = 0;
static int g_enabled = 1, g_read_only = 0, g_child_running = 0, g_again = 0, g_user_req = 0;

static void apply(void) {
    if (!g_ucm) return;
    webkit_user_content_manager_remove_all_filters(g_ucm);
    if (g_yt) webkit_user_content_manager_remove_script(g_ucm, g_yt);
    if (!g_enabled) return;
    if (g_filter) webkit_user_content_manager_add_filter(g_ucm, g_filter);
    if (g_yt && !adblock_site_allowed("youtube.com") && !adblock_site_allowed("www.youtube.com"))
        webkit_user_content_manager_add_script(g_ucm, g_yt);
}

static void take_filter(WebKitUserContentFilter *f) {
    if (g_filter) webkit_user_content_filter_unref(g_filter);
    g_filter = f;
    apply();
}

static void set_ready(void) {
    int first = !g_ready, u = g_user_req;
    g_ready = 1;
    if (adblock_on_ready && (first || u)) adblock_on_ready(u);
}

static gboolean ready_timeout_cb(gpointer d) { (void)d; if (!g_ready) set_ready(); return G_SOURCE_REMOVE; }

static void spawn_child(int fetch);

static gboolean update_timer_cb(gpointer d) { (void)d; if (g_enabled) spawn_child(1); return G_SOURCE_REMOVE; }

static void builtin_cb(GObject *o, GAsyncResult *r, gpointer data) {
    (void)data;
    WebKitUserContentFilter *f = webkit_user_content_filter_store_save_finish(
        WEBKIT_USER_CONTENT_FILTER_STORE(o), r, NULL);
    if (f) { if (!g_filter) take_filter(f); else webkit_user_content_filter_unref(f); }
    set_ready();
}

/* carga inicial do filtro compilado; sem ele, compila a lista embutida (ms) e
 * manda o filho buscar as completas */
static void first_load_cb(GObject *o, GAsyncResult *r, gpointer data) {
    (void)data;
    WebKitUserContentFilter *f = webkit_user_content_filter_store_load_finish(
        WEBKIT_USER_CONTENT_FILTER_STORE(o), r, NULL);
    if (f) {
        take_filter(f);
        set_ready();
        struct stat st;
        char *probe = g_build_filename(g_dir, "easylist.txt", NULL);
        if (stat(probe, &st) != 0 || time(NULL) - st.st_mtime > UPDATE_SECS)
            g_timeout_add_seconds(45, update_timer_cb, NULL);   /* depois que a página assentou */
        g_free(probe);
        return;
    }
    gsize len = 0;
    char *t[] = { (char *)BUILTIN_LIST };
    char *j = convert_lists(t, 1, NULL, &len, NULL, NULL);
    GBytes *b = g_bytes_new_take(j, len);
    webkit_user_content_filter_store_save(g_store, BUILTIN_ID, b, NULL, builtin_cb, NULL);
    g_bytes_unref(b);
    g_timeout_add(300, update_timer_cb, NULL);
}

static void reload_cb(GObject *o, GAsyncResult *r, gpointer data) {
    (void)data;
    WebKitUserContentFilter *f = webkit_user_content_filter_store_load_finish(
        WEBKIT_USER_CONTENT_FILTER_STORE(o), r, NULL);
    if (!f) return;
    take_filter(f);
    set_ready();
    g_user_req = 0;
}

static void child_exit_cb(GPid pid, gint status, gpointer data) {
    (void)data;
    g_spawn_close_pid(pid);
    g_child_running = 0;
    if (g_spawn_check_wait_status(status, NULL))
        webkit_user_content_filter_store_load(g_store, FILTER_ID, NULL, reload_cb, NULL);
    if (g_again) { g_again = 0; spawn_child(0); }
}

static void spawn_child(int fetch) {
    if (g_read_only || !g_profile) return;
    if (g_child_running) { g_again = 1; return; }
    char self[PATH_MAX];
    ssize_t n = readlink("/proc/self/exe", self, sizeof(self) - 1);
    if (n <= 0) return;
    self[n] = 0;
    char *argv[] = { self, (char *)(fetch ? "--adblock-update" : "--adblock-rebuild"), g_profile, NULL };
    GPid pid;
    if (g_spawn_async(NULL, argv, NULL, G_SPAWN_DO_NOT_REAP_CHILD, NULL, NULL, &pid, NULL)) {
        g_child_running = 1;
        g_child_watch_add(pid, child_exit_cb, NULL);
    }
}

void adblock_attach(WebKitUserContentManager *ucm, const char *profile, int enabled, int read_only) {
    g_ucm = ucm;
    g_enabled = enabled;
    g_read_only = read_only;
    g_profile = g_strdup(profile);
    g_dir = g_build_filename(profile, "adblock", NULL);
    char *sd = g_build_filename(g_dir, "store", NULL);
    g_mkdir_with_parents(sd, 0700);
    g_store = webkit_user_content_filter_store_new(sd);

    static const char *const yt[] = {"https://*.youtube.com/*", "https://youtube.com/*",
                                     "https://*.youtube-nocookie.com/*", NULL};
    g_yt = webkit_user_script_new(YT_JS, WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES,
                                  WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START, yt, NULL);

    g_allow = g_hash_table_new_full(g_str_hash, g_str_equal, g_free, NULL);
    char *ap = g_build_filename(g_dir, "allow.txt", NULL), *txt = NULL;
    if (g_file_get_contents(ap, &txt, NULL, NULL)) {
        char **v = g_strsplit(txt, "\n", -1);
        for (int i = 0; v[i]; i++) if (*g_strstrip(v[i])) g_hash_table_add(g_allow, g_strdup(v[i]));
        g_strfreev(v);
        g_free(txt);
    }
    g_free(ap);

    g_free(sd);
    webkit_user_content_filter_store_load(g_store, FILTER_ID, NULL, first_load_cb, NULL);
    /* nunca segurar a navegação por causa do bloqueador */
    g_timeout_add(2500, ready_timeout_cb, NULL);
}

int adblock_ready(void) { return g_ready; }

void adblock_set_enabled(int enabled) {
    if (g_enabled == enabled) return;
    g_enabled = enabled;
    apply();
}

int adblock_is_enabled(void) { return g_enabled; }

void adblock_update_now(void) { g_user_req = 1; spawn_child(1); }

int adblock_site_allowed(const char *host) {
    if (!g_allow || !host) return 0;
    if (!strncmp(host, "www.", 4)) host += 4;
    for (const char *p = host; p && *p; p = strchr(p, '.') ? strchr(p, '.') + 1 : NULL)
        if (g_hash_table_contains(g_allow, p)) return 1;
    return 0;
}

void adblock_site_set_allowed(const char *host, int allowed) {
    if (!g_allow || !host || !*host || g_read_only) return;
    if (!strncmp(host, "www.", 4)) host += 4;
    if (allowed) g_hash_table_add(g_allow, g_strdup(host));
    else {
        /* remove também o domínio pai que estiver liberando este host */
        for (const char *p = host; p && *p; p = strchr(p, '.') ? strchr(p, '.') + 1 : NULL)
            g_hash_table_remove(g_allow, p);
    }
    GString *s = g_string_new(NULL);
    GHashTableIter it; gpointer k;
    g_hash_table_iter_init(&it, g_allow);
    while (g_hash_table_iter_next(&it, &k, NULL)) g_string_append_printf(s, "%s\n", (char *)k);
    char *ap = g_build_filename(g_dir, "allow.txt", NULL);
    g_file_set_contents(ap, s->str, (gssize)s->len, NULL);
    g_free(ap);
    g_string_free(s, TRUE);
    g_user_req = 1;
    spawn_child(0);
}
