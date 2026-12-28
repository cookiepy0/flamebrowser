/*
 * SmartShotter — hibernação inteligente de abas do FlameBrowser.
 *
 * A aba ativa (ou oculta) tem sua WebView destruída após ociosidade; uma
 * fotografia Cairo da página permanece numa GtkDrawingArea sobreposta, com
 * texto e áreas clicáveis extraídos num mundo JavaScript isolado (invisível
 * para os scripts da página, sem alterar o DOM) e com queda para ATK nativo.
 * Interagir com a camada acorda a aba e restaura sessão/URI de forma nativa.
 */
#ifndef SMART_SHOTTER_HPP
#define SMART_SHOTTER_HPP

#include <gtk/gtk.h>
#include <webkit2/webkit2.h>
#include <cairo.h>
#include <atk/atk.h>
#include <glib.h>

#ifdef __cplusplus
#include <string>
#include <vector>

struct SmartRect {
    double x = 0;
    double y = 0;
    double w = 0;
    double h = 0;
};

struct SmartTextBox {
    SmartRect rect;
    std::string text;
    bool selected = false;
};

/* Hitboxes expandidas em +20px de margem de segurança em todos os lados. */
struct SmartTriggerZone {
    SmartRect rect;
};

enum class TabState { ACTIVE, SNAPSHOTTING, SMART_HIBERNATED, WAKING_UP };
#endif

#ifdef __cplusplus
extern "C" {
#endif

typedef struct SmartTab SmartTab;

/* Estado numérico para o código C do navegador (espelha TabState). */
enum {
    SMART_TAB_ACTIVE = 0,
    SMART_TAB_SNAPSHOTTING = 1,
    SMART_TAB_SMART_HIBERNATED = 2,
    SMART_TAB_WAKING_UP = 3
};

/*
 * Ganchos de integração com o gerenciador de abas do navegador.
 * O módulo não conhece índices de aba: o chamador identifica a aba pelo
 * próprio ponteiro SmartTab recebido nos callbacks.
 */
typedef struct SmartTabHooks {
    gpointer user_data;
    WebKitWebContext *web_context;
    int (*is_active)(gpointer user_data, SmartTab *tab);
    int (*should_skip)(gpointer user_data, SmartTab *tab);
    GtkWidget *(*create_webview)(gpointer user_data, SmartTab *tab);
    void (*on_webview_created)(gpointer user_data, SmartTab *tab, GtkWidget *webview);
    void (*on_webview_removed)(gpointer user_data, SmartTab *tab, GtkWidget *webview);
    void (*on_wake_finished)(gpointer user_data, SmartTab *tab);
} SmartTabHooks;

/* Cria o SmartTab para uma aba já montada: overlay contém webview como filho
 * base; a camada smart_layer é adicionada como overlay e começa oculta. */
SmartTab *smart_tab_create(GtkWidget *overlay, GtkWidget *webview, const SmartTabHooks *hooks);

/* Reinicia o prazo de ociosidade. Também cancela um snapshot em andamento. */
void smart_tab_reset_idle(SmartTab *tab);

/* Acorda a aba (predição de intenção/clique/scroll). */
void smart_tab_wake_up(SmartTab *tab);

/* Variante usada quando a aba é ativada com uma URI nova (navegação). */
void smart_tab_wake_up_to(SmartTab *tab, const char *uri);

/* Notifica troca de visibilidade para comprimir/liberar a superfície Cairo
 * de abas ocultas e decodificar sob demanda ao voltar. */
void smart_tab_notify_hidden(SmartTab *tab);
void smart_tab_notify_visible(SmartTab *tab);

/* Chamado periodicamente pelo navegador: coordenador global aplica pressão
 * de memória e prioriza abas ocultas (não altera os limites do WebKit). */
void smart_coordinator_tick(void);

/* Libera todos os recursos; pode ser chamado durante snapshot/wake. */
void smart_tab_destroy(SmartTab *tab);

/* Consultas auxiliares para a UI C. */
GtkWidget *smart_tab_get_layer(SmartTab *tab);
int smart_tab_state(SmartTab *tab);

#ifdef __cplusplus
}
#endif

#ifdef __cplusplus
struct SmartTab {
    GtkWidget *overlay = nullptr;       /* GtkOverlay* raiz da aba */
    GtkWidget *webview = nullptr;       /* GtkWidget* (WebKitWebView*); nullptr quando hibernando */
    GtkWidget *smart_layer = nullptr;   /* GtkDrawingArea* sobreposta */
    cairo_surface_t *screenshot = nullptr;
    GBytes *screenshot_png = nullptr;
    WebKitWebViewSessionState *saved_session = nullptr;
    std::string state_json;
    std::vector<SmartTextBox> texts;
    std::vector<SmartTriggerZone> triggers;
    std::string url;
    bool is_dragging = false;
    double drag_start_x = 0;
    double drag_start_y = 0;
    TabState state = TabState::ACTIVE;
    guint idle_timer_id = 0;

    /* --- uso interno do módulo --- */
    SmartTabHooks hooks{};
    int refs = 1;
    bool destroyed = false;
    gint64 last_activity_us = 0;
    guint event_handler_id = 0;
    guint wake_load_handler_id = 0;
    guint wake_error_handler_id = 0;
    guint wake_timer_id = 0;
    guint wake_watchdog_id = 0;
    guint restore_timer_id = 0;
    GCancellable *snapshot_cancellable = nullptr;
    guint64 snapshot_gen = 0;
    std::string wake_override_url;
    bool restoring_state = false;
    int restore_pass = 0;
    GdkCursor *cursor_hand = nullptr;
    GdkCursor *cursor_xterm = nullptr;
    GdkCursor *cursor_default = nullptr;
};
#endif

#endif /* SMART_SHOTTER_HPP */
