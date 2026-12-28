/*
 * Instrumentação de diagnóstico do FlameBrowser (FLAME_STATS=1).
 *
 * Mede, sem depender de ferramentas externas:
 *   - PSS e RSS por processo (via /proc/<pid>/smaps_rollup);
 *   - CPU por processo em duas amostras (delta de utime+stime em jiffies);
 *   - quantidade de WebProcess vivos;
 *   - WebViews existentes e abas ativas/ocultas/suspensas;
 *   - pico e média de CPU por processo desde o início;
 *   - marcadores de evento (fechou aba, pressão de memória, etc.).
 *
 * Nada aqui otimiza nada: só mede.
 *   FLAME_STATS=1            liga
 *   FLAME_STATS_SECS=<seg>   intervalo (default 10)
 */
#include "diag.h"

#include <glib.h>
#include <dirent.h>
#include <fcntl.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

/* Implementado em main.c. Fraco para o módulo linkar mesmo sem ele. */
void flame_diag_tab_snapshot(int *ntabs, int *live_views, int *hidden, int *suspended)
    __attribute__((weak));

#define DIAG_MAX_PROC 32

typedef struct {
    pid_t pid;
    char name[24];
    long pss_kb, rss_kb;
    long last_jiffies;
    double cpu_pct;
    double cpu_peak;
    double cpu_sum;
    long samples;
} ProcStat;

static ProcStat g_prev[DIAG_MAX_PROC];
static int g_prev_n = 0;
static guint g_timer = 0;
static double g_last_t = 0;

static long read_kb_field(const char *path, const char *key) {
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return -1;
    static char buf[8192];
    ssize_t n = read(fd, buf, sizeof(buf) - 1);
    close(fd);
    if (n <= 0) return -1;
    buf[n] = 0;
    size_t klen = strlen(key);
    char *p = buf;
    while (p && *p) {
        if (strncmp(p, key, klen) == 0) {
            const char *v = p + klen;
            while (*v == ' ' || *v == '\t') v++;
            return atol(v);
        }
        p = strchr(p, '\n');
        if (p) p++;
    }
    return -1;
}

static void read_proc_mem(pid_t pid, long *pss, long *rss) {
    char path[64];
    snprintf(path, sizeof(path), "/proc/%d/smaps_rollup", (int)pid);
    *pss = read_kb_field(path, "Pss:");
    *rss = read_kb_field(path, "Rss:");
    if (*pss < 0) { /* kernel antigo sem smaps_rollup */
        snprintf(path, sizeof(path), "/proc/%d/status", (int)pid);
        *rss = read_kb_field(path, "VmRSS:");
        *pss = *rss;
    }
}

/* utime+stime em jiffies. */
static long read_proc_cpu(pid_t pid) {
    char path[64], buf[1024];
    snprintf(path, sizeof(path), "/proc/%d/stat", (int)pid);
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return -1;
    ssize_t n = read(fd, buf, sizeof(buf) - 1);
    close(fd);
    if (n <= 0) return -1;
    buf[n] = 0;
    char *p = strrchr(buf, ')'); /* comm pode conter espaço/parenteses */
    if (!p) return -1;
    p++;
    int field = 3;
    long utime = 0, stime = 0;
    char *save = NULL;
    char *tok = strtok_r(p, " ", &save);
    while (tok && field <= 15) {
        if (field == 14) utime = atol(tok);
        else if (field == 15) stime = atol(tok);
        field++;
        tok = strtok_r(NULL, " ", &save);
    }
    return utime + stime;
}

static int env_has_marker(const char *path, const char *token, int tlen) {
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    if (fd < 0) return 0;
    static char buf[8192];
    ssize_t n = read(fd, buf, sizeof(buf) - 1);
    close(fd);
    if (n <= 0) return 0;
    buf[n] = 0;
    for (ssize_t i = 0; i + tlen <= n; i++) {
        if (buf[i] != token[0]) continue;
        if (memcmp(buf + i, token, tlen) == 0) return 1;
    }
    return 0;
}

static int collect_procs(ProcStat *out, int max) {
    char token[64];
    int tlen = snprintf(token, sizeof(token), "FLAME_INSTANCE=%d", (int)getpid());
    int n = 0;

    memset(&out[0], 0, sizeof(ProcStat));
    out[0].pid = getpid();
    g_strlcpy(out[0].name, "ui", sizeof(out[0].name));
    read_proc_mem(out[0].pid, &out[0].pss_kb, &out[0].rss_kb);
    n = 1;

    DIR *d = opendir("/proc");
    if (!d) return n;
    struct dirent *e;
    while ((e = readdir(d)) != NULL && n < max) {
        if (e->d_name[0] < '0' || e->d_name[0] > '9') continue;
        pid_t pid = (pid_t)atol(e->d_name);
        if (pid <= 1 || pid == getpid()) continue;
        char path[64];
        snprintf(path, sizeof(path), "/proc/%d/environ", (int)pid);
        if (!env_has_marker(path, token, tlen)) continue;

        ProcStat *ps = &out[n];
        memset(ps, 0, sizeof(*ps));
        ps->pid = pid;
        snprintf(path, sizeof(path), "/proc/%d/comm", (int)pid);
        int fd = open(path, O_RDONLY | O_CLOEXEC);
        if (fd >= 0) {
            ssize_t k = read(fd, ps->name, sizeof(ps->name) - 1);
            close(fd);
            ps->name[k > 0 ? k : 0] = 0;
            char *nl = strchr(ps->name, '\n');
            if (nl) *nl = 0;
        }
        read_proc_mem(pid, &ps->pss_kb, &ps->rss_kb);
        n++;
    }
    closedir(d);
    return n;
}

static ProcStat *find_prev(pid_t pid) {
    for (int i = 0; i < g_prev_n; i++) {
        if (g_prev[i].pid == pid) return &g_prev[i];
    }
    return NULL;
}

static gboolean diag_tick(gpointer data) {
    (void)data;
    long hz = sysconf(_SC_CLK_TCK);
    if (hz <= 0) hz = 100;

    /* CPU em múltiplos de um núcleo: delta de jiffies / (hz * segundos). */
    double now_t = g_get_monotonic_time() / 1e6;
    double dt = (g_last_t > 0) ? (now_t - g_last_t) : 0;
    if (dt < 0.05) dt = 0.05;
    g_last_t = now_t;

    ProcStat cur[DIAG_MAX_PROC];
    int n = collect_procs(cur, DIAG_MAX_PROC);

    double tot_pss = 0, tot_rss = 0, tot_cpu = 0;
    for (int i = 0; i < n; i++) {
        long j = read_proc_cpu(cur[i].pid);
        ProcStat *old = find_prev(cur[i].pid);
        double pct = 0;
        if (old && old->last_jiffies > 0 && j >= old->last_jiffies) {
            pct = 100.0 * (double)(j - old->last_jiffies) / ((double)hz * dt);
        }
        cur[i].last_jiffies = j > 0 ? j : 0;
        cur[i].cpu_pct = pct;
        cur[i].cpu_peak = old && old->cpu_peak > pct ? old->cpu_peak : pct;
        cur[i].cpu_sum = (old ? old->cpu_sum : 0) + pct;
        cur[i].samples = (old ? old->samples : 0) + 1;
        tot_pss += cur[i].pss_kb;
        tot_rss += cur[i].rss_kb;
        tot_cpu += pct;
    }

    int nt = 0, live = 0, hidden = 0, susp = 0;
    if (flame_diag_tab_snapshot) flame_diag_tab_snapshot(&nt, &live, &hidden, &susp);

    int nweb = 0;
    for (int i = 0; i < n; i++) {
        if (strncmp(cur[i].name, "WebKitWebProces", 15) == 0) nweb++;
    }

    fprintf(stderr, "[stats] pss=%.1fMB rss=%.1fMB cpu=%.1f%% webprocs=%d tabs=%d views=%d "
                    "hidden=%d susp=%d\n",
            tot_pss / 1024.0, tot_rss / 1024.0, tot_cpu, nweb, nt, live, hidden, susp);
    for (int i = 0; i < n; i++) {
        double avg = cur[i].samples ? cur[i].cpu_sum / (double)cur[i].samples : 0;
        fprintf(stderr, "[stats]   pid=%-6d %-18s pss=%7.1fMB rss=%7.1fMB cpu=%5.1f%% "
                        "pico=%5.1f%% media=%4.1f%%\n",
                cur[i].pid, cur[i].name, cur[i].pss_kb / 1024.0, cur[i].rss_kb / 1024.0,
                cur[i].cpu_pct, cur[i].cpu_peak, avg);
    }
    fflush(stderr);

    memcpy(g_prev, cur, sizeof(ProcStat) * n);
    g_prev_n = n;
    return G_SOURCE_CONTINUE;
}

void flame_diag_start(void) {
    const char *on = getenv("FLAME_STATS");
    if (!on || strcmp(on, "1") != 0) return;
    const char *secs = getenv("FLAME_STATS_SECS");
    int s = (secs && *secs) ? atoi(secs) : 10;
    if (s < 1) s = 1;
    g_timer = g_timeout_add_seconds(s, diag_tick, NULL);
}

void flame_diag_mark(const char *event) {
    if (!g_timer) return;
    fprintf(stderr, "[stats] MARK %s\n", event ? event : "?");
    fflush(stderr);
}

/* Versão pública, sem estado e sem exigir FLAME_STATS: o SiteJudge usa isto
 * para não ter uma segunda cópia da varredura de /proc. */
void flame_diag_proc_list(FlameProcList *out) {
    if (!out) return;
    ProcStat raw[DIAG_MAX_PROC];
    int n = collect_procs(raw, DIAG_MAX_PROC);
    if (n > FLAME_PROC_MAX) n = FLAME_PROC_MAX;
    out->count = n;
    for (int i = 0; i < n; i++) {
        out->p[i].pid = raw[i].pid;
        g_strlcpy(out->p[i].name, raw[i].name, sizeof(out->p[i].name));
        out->p[i].pss_kb = raw[i].pss_kb;
        out->p[i].rss_kb = raw[i].rss_kb;
        out->p[i].jiffies = read_proc_cpu(raw[i].pid);
    }
}
