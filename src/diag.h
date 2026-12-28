/*
 * Instrumentação de diagnóstico do FlameBrowser (FLAME_STATS=1).
 * Ver src/diag.c para as métricas coletadas.
 */
#ifndef FLAME_DIAG_H
#define FLAME_DIAG_H

/* Inicia o coletor. Chamar uma vez, depois do contexto WebKit existir. */
void flame_diag_start(void);

/* Marca um evento no relatório (ex.: "fechou-aba"). */
void flame_diag_mark(const char *event);

/* Lista os processos desta instância (UI + filhos do WebKit), achados pelo
 * marcador FLAME_INSTANCE no /proc/<pid>/environ. Usado também pelo SiteJudge
 * para não duplicar leitura de /proc. Independente de FLAME_STATS. */
#define FLAME_PROC_MAX 32
typedef struct {
    int  count;
    struct {
        int  pid;
        char name[24];      /* comm truncado em 15 chars, como no kernel */
        long pss_kb, rss_kb;
        long jiffies;       /* utime+stime no instante da leitura */
    } p[FLAME_PROC_MAX];
} FlameProcList;

void flame_diag_proc_list(FlameProcList *out);

#endif
