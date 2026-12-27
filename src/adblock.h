/*
 * Bloqueador de anúncios/rastreadores do FlameBrowser.
 *
 * Usa as mesmas listas do uBlock Origin, convertidas para o bloqueador nativo
 * do WebKit (bytecode em disco, mapeado sob demanda). Ver src/adblock.c.
 */
#ifndef FLAME_ADBLOCK_H
#define FLAME_ADBLOCK_H

#include <webkit2/webkit2.h>

/* Modo "processo filho": baixa listas (se fetch != 0), converte e compila.
 * Roda sem GTK e termina; o pico de memória da compilação morre com ele. */
int adblock_child_main(const char *profile, int fetch);

/* Liga o bloqueador a um UserContentManager. O filtro compilado é mapeado de
 * forma assíncrona; até adblock_ready() valer 1 as navegações devem esperar
 * (milissegundos), senão a primeira página sairia sem filtro. */
void adblock_attach(WebKitUserContentManager *ucm, const char *profile, int enabled, int read_only);

int  adblock_ready(void);
void adblock_set_enabled(int enabled);
int  adblock_is_enabled(void);

/* Força atualização das listas agora. */
void adblock_update_now(void);

/* Exceção por site: o bloqueador fica inativo em páginas do host. */
int  adblock_site_allowed(const char *host);
void adblock_site_set_allowed(const char *host, int allowed);

/* Chamado na primeira vez que fica pronto (0) e ao concluir algo pedido pelo
 * usuário: atualização ou exceção de site (1). */
extern void (*adblock_on_ready)(int user_requested);

#endif
