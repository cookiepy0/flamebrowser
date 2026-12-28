/*
 * SiteJudge — implementação.
 *
 * Regra de ouro deste arquivo: só afirmar o que foi medido. Quando a
 * atribuição por aba não é inequívoca (vários WebProcess, várias views), o
 * valor sai como ESTIMATED; quando não há base nenhuma, UNAVAILABLE. Nenhum
 * número é inventado e nenhum caminho de página é alterado.
 */
#include "sitejudge.h"
#include "diag.h"

#include <glib.h>
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define SJ_TABS      256
#define SJ_HIST       8      /* anel fixo: memória limitada, sem crescer */
#define SJ_UP_NEED    2      /* amostras acima do limiar para subir de classe */
#define SJ_DOWN_NEED  4      /* amostras abaixo do limiar para descer */

typedef struct {
    int    alive, hidden, busy, discarded;
    double cpu_pct;          /* atribuída a esta aba (direta ou estimada) */
    long   pss_mb;           /* estimativa; só direta com 1 view/1 processo */
    SjConfidence cpu_conf, mem_conf;
    double score;            /* 0..100 */
    SjClass cls;
    int    up_streak, down_streak;
    double hist[SJ_HIST];    /* anel de scores, para detectar tendência */
    int    hist_pos, hist_n;
    /* FeedbackController */
    double cpu_before_suspend;
    int    suspend_probe;    /* amostras restantes para julgar a suspensão */
    int    suspend_ineffective;
} SjTab;

static SjTab g_tab[SJ_TABS];
static int   g_enabled = 1, g_debug = 0;

/* estado global da instância para cálculo de delta */
static long   g_prev_jiffies = -1;
static double g_prev_t = 0;
static long   g_hz = 100;
static double g_total_cpu = 0;      /* % de um núcleo, soma dos WebProcess */
static int    g_wp_count = 0;
static long   g_wp_pss_kb = 0;
static int    g_live_views = 0;
static int    g_cores = 1;
static long   g_ram_mb = 2000;

void sitejudge_init(void) {
    const char *off = getenv("FLAME_SJ");
    g_enabled = !(off && strcmp(off, "0") == 0);
    g_debug = getenv("FLAME_SJ_DEBUG") != NULL;
    g_hz = sysconf(_SC_CLK_TCK);
    if (g_hz <= 0) g_hz = 100;
    g_cores = (int)sysconf(_SC_NPROCESSORS_ONLN);
    if (g_cores < 1) g_cores = 1;
    long pages = sysconf(_SC_PHYS_PAGES), psz = sysconf(_SC_PAGE_SIZE);
    if (pages > 0 && psz > 0) g_ram_mb = (long)(pages * psz / (1024L * 1024L));
    memset(g_tab, 0, sizeof(g_tab));
}

int sitejudge_enabled(void) { return g_enabled; }

/* Capacidade da máquina normaliza os limiares: 2 núcleos e 2 GiB não julgam
 * um site com a mesma régua de uma máquina de 8 núcleos. */
static double cpu_scale(void) { return 25.0 * (double)g_cores; }
static double mem_scale_mb(void) {
    long m = g_ram_mb / 12;              /* ~8% da RAM por aba é "pesado" */
    if (m < 60) m = 60;
    return (double)m;
}

static double clamp01(double v) { return v < 0 ? 0 : (v > 100 ? 100 : v); }

/* Amostragem. Um único ponto de leitura de /proc para toda a instância. */
void sitejudge_tick(void) {
    if (!g_enabled) return;
    double now = g_get_monotonic_time() / 1e6;
    FlameProcList pl;
    flame_diag_proc_list(&pl);

    long jif = 0;
    long pss = 0;
    int wp = 0;
    for (int i = 0; i < pl.count; i++) {
        if (strncmp(pl.p[i].name, "WebKitWebProces", 15) != 0) continue;
        wp++;
        pss += pl.p[i].pss_kb;
        if (pl.p[i].jiffies > 0) jif += pl.p[i].jiffies;
    }
    g_wp_count = wp;
    g_wp_pss_kb = pss;

    double dt = (g_prev_t > 0) ? (now - g_prev_t) : 0;
    if (g_prev_jiffies < 0 || dt <= 0.05) {
        g_total_cpu = 0;
    } else if (jif >= g_prev_jiffies) {
        g_total_cpu = 100.0 * (double)(jif - g_prev_jiffies) / ((double)g_hz * dt);
    }
    g_prev_jiffies = jif;
    g_prev_t = now;

    /* Atribuição: direta só com 1 processo e 1 view. Com n views, o total é
     * dividido e marcado como estimativa — nunca como medição por aba. */
    int live = 0;
    for (int i = 0; i < SJ_TABS; i++) {
        if (g_tab[i].alive) live++;
    }
    g_live_views = live;

    double per_cpu = 0, per_mb = 0;
    SjConfidence cc = SJ_CONF_UNAVAILABLE, mc = SJ_CONF_UNAVAILABLE;
    if (wp == 1 && live == 1) {
        per_cpu = g_total_cpu;
        per_mb = pss / 1024.0;
        cc = mc = SJ_CONF_DIRECT;
    } else if (wp >= 1 && live >= 1) {
        per_cpu = g_total_cpu / (double)live;
        per_mb = (double)(pss / 1024) / (double)live;
        cc = mc = SJ_CONF_ESTIMATED;
    }

    double cs = cpu_scale(), ms = mem_scale_mb();
    for (int i = 0; i < SJ_TABS; i++) {
        SjTab *t = &g_tab[i];
        if (!t->alive) continue;
        t->cpu_pct = per_cpu;
        t->pss_mb = (long)per_mb;
        t->cpu_conf = cc;
        t->mem_conf = mc;

        double cpu_score = clamp01(t->cpu_pct / cs * 100.0);
        double mem_score = clamp01((double)t->pss_mb / ms * 100.0);
        /* Sem métrica de DOM/JS/render própria da página, esses pesos vão para
         * o que é medido de fato; a soma continua 100. */
        double score = cpu_score * 0.55 + mem_score * 0.45;

        /* Aba oculta com CPU alta é o caso que interessa otimizar; aba oculta
         * e parada não é problema, mesmo que use memória. */
        if (t->hidden && t->cpu_pct < 1.0 && score < 45) score *= 0.55;
        if (t->busy) score = 0;   /* áudio/câmera/download: não julgar */

        t->score = score;
        t->hist[t->hist_pos] = score;
        t->hist_pos = (t->hist_pos + 1) % SJ_HIST;
        if (t->hist_n < SJ_HIST) t->hist_n++;

        /* Classificação com histerese: sobe rápido, desce devagar. */
        double up = 0, down = 0;
        switch (t->cls) {
            case SJ_LIGHT:    up = 35; down = 0;   break;
            case SJ_MODERATE: up = 60; down = 28;  break;
            case SJ_HEAVY:    up = 82; down = 50;  break;
            case SJ_CRITICAL: up = 101; down = 70; break;
            default:          up = 0;  down = 0;   break;
        }
        if (t->cls == SJ_UNKNOWN) {
            t->cls = score >= 82 ? SJ_CRITICAL : score >= 60 ? SJ_HEAVY
                   : score >= 35 ? SJ_MODERATE : SJ_LIGHT;
        } else if (score >= up) {
            if (++t->up_streak >= SJ_UP_NEED) {
                if (t->cls < SJ_CRITICAL) t->cls++;
                t->up_streak = 0;
                t->down_streak = 0;
            }
        } else if (score <= down) {
            if (++t->down_streak >= SJ_DOWN_NEED) {
                if (t->cls > SJ_LIGHT) t->cls--;
                t->down_streak = 0;
                t->up_streak = 0;
            }
        } else {
            t->up_streak = t->down_streak = 0;
        }

        /* FeedbackController: se a suspensão já foi aplicada, mede se rendeu. */
        if (t->suspend_probe > 0) {
            if (--t->suspend_probe == 0) {
                double before = t->cpu_before_suspend;
                if (before > 1.0) {
                    double pct = 100.0 * (before - t->cpu_pct) / before;
                    if (pct < 15.0) t->suspend_ineffective = 1;  /* rollback */
                    else t->suspend_ineffective = 0;
                }
            }
        }
    }

    if (g_debug) sitejudge_report();
}

void sitejudge_tab_state(int idx, int alive, int hidden, int busy, int discarded) {
    if (idx < 0 || idx >= SJ_TABS) return;
    SjTab *t = &g_tab[idx];
    int was_hidden = t->hidden;
    t->alive = alive;
    t->hidden = hidden;
    t->busy = busy;
    t->discarded = discarded;
    if (!alive || discarded) {
        t->cls = SJ_UNKNOWN;
        t->score = 0;
        t->hist_n = t->hist_pos = 0;
        t->suspend_probe = 0;
        t->suspend_ineffective = 0;
        return;
    }
    /* Entrou em oculta agora: guarda a CPU de referência para o feedback. */
    if (hidden && !was_hidden) {
        t->cpu_before_suspend = t->cpu_pct;
        t->suspend_probe = 3;
    }
}

int sitejudge_suspend_secs(int idx, int base) {
    if (!g_enabled || idx < 0 || idx >= SJ_TABS) return base;
    SjTab *t = &g_tab[idx];
    if (!t->alive) return base;
    if (t->busy) return base;
    if (!t->hidden) return base;
    if (t->suspend_ineffective) return base * 3;   /* rollback: não insistir */
    switch (t->cls) {
        case SJ_CRITICAL: return base / 3;
        case SJ_HEAVY:    return base / 2 > 2 ? base / 2 : 3;
        case SJ_LIGHT:    return base * 2;
        default:          return base;
    }
}

int sitejudge_discard_secs(int idx, int base) {
    if (!g_enabled || idx < 0 || idx >= SJ_TABS) return base;
    SjTab *t = &g_tab[idx];
    if (!t->alive || t->busy) return base;
    if (base <= 0) return base;
    int v = base;
    switch (t->cls) {
        case SJ_CRITICAL: v = base / 4; break;
        case SJ_HEAVY:    v = base / 2; break;
        case SJ_LIGHT:    v = base * 2; break;
        default:          v = base;     break;
    }
    if (v < 20) v = 20;             /* nunca descartar em menos de 20 s */
    return v;
}

SjClass sitejudge_class(int idx) {
    if (idx < 0 || idx >= SJ_TABS) return SJ_UNKNOWN;
    return g_tab[idx].cls;
}

double sitejudge_score(int idx) {
    if (idx < 0 || idx >= SJ_TABS) return 0;
    return g_tab[idx].score;
}

static const char *cls_name(SjClass c) {
    switch (c) {
        case SJ_LIGHT: return "leve";
        case SJ_MODERATE: return "media";
        case SJ_HEAVY: return "pesada";
        case SJ_CRITICAL: return "critica";
        default: return "?";
    }
}

void sitejudge_report(void) {
    fprintf(stderr, "[sj] wp=%d live=%d cpu_total=%.1f%% pss=%ldMB\n",
            g_wp_count, g_live_views, g_total_cpu, g_wp_pss_kb / 1024);
    for (int i = 0; i < SJ_TABS; i++) {
        SjTab *t = &g_tab[i];
        if (!t->alive) continue;
        fprintf(stderr, "[sj] idx=%-3d %-7s score=%5.1f cpu=%5.1f%%(%s) pss=%4ldMB(%s)%s%s\n",
                i, cls_name(t->cls), t->score, t->cpu_pct,
                t->cpu_conf == SJ_CONF_DIRECT ? "dir" : t->cpu_conf == SJ_CONF_ESTIMATED ? "est" : "n/d",
                t->pss_mb,
                t->mem_conf == SJ_CONF_DIRECT ? "dir" : t->mem_conf == SJ_CONF_ESTIMATED ? "est" : "n/d",
                t->hidden ? " oculta" : "",
                t->suspend_ineffective ? " susp-inutil" : "");
    }
    fflush(stderr);
}
