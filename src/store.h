/*
 * Dados persistentes do FlameBrowser: configurações, histórico, favoritos,
 * sessão e instância única. Arquivos de texto simples, sem SQLite: o conjunto
 * inteiro cabe em poucas centenas de KB e só é lido quando alguém usa.
 */
#ifndef FLAME_STORE_H
#define FLAME_STORE_H

#include <glib.h>

void store_init(const char *profile, int private_mode);
void store_flush(void);

/* configurações (settings.ini) */
int   cfg_bool(const char *key, int def);
void  cfg_set_bool(const char *key, int v);
int   cfg_int(const char *key, int def);
void  cfg_set_int(const char *key, int v);
char *cfg_str(const char *key, const char *def);          /* liberar com g_free */
void  cfg_set_str(const char *key, const char *v);
/* valores por site: grupo "perm" ou "zoom", chave = host */
char *site_get(const char *group, const char *host);
void  site_set(const char *group, const char *host, const char *v);   /* NULL apaga */
GPtrArray *site_keys(const char *group);                  /* cópias; g_ptr_array_free(a, TRUE) */

typedef struct {
    char *url, *title;
    char *fold;         /* "título url" normalizado para busca sem acento/caixa */
    gint64 when;
    int visits;
} HistItem;

void       hist_add(const char *url, const char *title);
void       hist_set_title(const char *url, const char *title);
GPtrArray *hist_all(void);            /* HistItem*, do mais antigo ao mais novo */
void       hist_remove(const char *url);
void       hist_clear(void);

typedef struct { char *url, *title; } Bookmark;
GPtrArray *bm_all(void);              /* Bookmark* na ordem da barra */
int        bm_find(const char *url);
void       bm_add(const char *url, const char *title);
void       bm_remove(int idx);
void       bm_rename(int idx, const char *title);
void       bm_move(int from, int to);

char *text_fold(const char *s);
/* host sem porta/usuário, em minúsculas; NULL se não houver */
char *uri_host(const char *uri);

/* sessão: linhas "ativo\turl\ttítulo" */
void   session_save(const char *data);
char  *session_load(void);

/* Instância única por perfil. Devolve 1 se outra instância recebeu as URLs. */
int  ipc_forward(char **urls, int n);
void ipc_listen(void (*on_open)(const char *url));   /* url NULL = só trazer à frente */
void ipc_close(void);

#endif
