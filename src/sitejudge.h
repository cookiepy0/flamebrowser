/*
 * SiteJudge — avaliação e otimização adaptativa por aba no FlameBrowser.
 *
 * O que este módulo NÃO faz (porque o WebKitGTK 4.1 não permite):
 *   - não mexe no heap de uma aba específica;
 *   - não tem métrica por página vinda do motor (não há API pública);
 *   - não altera semântica de JS, timers, rede, storage ou mídia.
 *
 * O que ele faz, com dados reais de /proc (via src/diag.c):
 *   - mede CPU e PSS dos processos desta instância a cada amostra;
 *   - atribui a CPU à aba somente quando a atribuição é inequívoca
 *     (um WebProcess, uma view viva); caso contrário marca "indisponível"
 *     em vez de inventar número;
 *   - classifica cada aba (leve/média/pesada/crítica) com histerese;
 *   - adapta os dois prazos que já existem: suspensão de render em aba
 *     oculta e descarte de aba oculta;
 *   - valida cada mudança: se suspender não reduziu CPU, reverte e marca a
 *     aba como "suspensão ineficaz" para não insistir.
 *
 * Estado por aba é fixo (256 abas), histórico é anel de 64 amostras e o
 * agendador é único (chamado pelo timer de fundo que já existe).
 *
 *   FLAME_SJ=0        desliga (volta aos prazos originais)
 *   FLAME_SJ_DEBUG=1  relatório por amostra no stderr
 */
#ifndef FLAME_SITEJUDGE_H
#define FLAME_SITEJUDGE_H

typedef enum {
    SJ_UNKNOWN = 0,
    SJ_LIGHT,
    SJ_MODERATE,
    SJ_HEAVY,
    SJ_CRITICAL
} SjClass;

/* Confiança da métrica de CPU, conforme a especificação. */
typedef enum {
    SJ_CONF_UNAVAILABLE = 0,
    SJ_CONF_ESTIMATED,
    SJ_CONF_DIRECT
} SjConfidence;

void sitejudge_init(void);
int  sitejudge_enabled(void);

/* Chamado pelo timer de fundo já existente (sem thread, sem poll próprio). */
void sitejudge_tick(void);

/* Estado de cada aba, enviado pelo núcleo a cada amostra. */
void sitejudge_tab_state(int idx, int alive, int hidden, int busy, int discarded);

/* Prazos adaptativos. Devolvem o valor base quando não há decisão melhor. */
int sitejudge_suspend_secs(int idx, int base);
int sitejudge_discard_secs(int idx, int base);

/* Consulta/diagnóstico. */
SjClass sitejudge_class(int idx);
double  sitejudge_score(int idx);
void    sitejudge_report(void);

#endif
