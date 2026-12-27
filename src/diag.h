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

#endif
