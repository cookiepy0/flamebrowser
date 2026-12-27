/*
 * Workaround para bug upstream WebKitGTK 2.54.5:
 * quando um esquema de URL novo é registrado no WebProcess, o WebKit remove
 * o elemento "webkitwebsrc" do registry do GStreamer e registra de novo. Isso
 * libera o GstElementFactory antigo, mas a classe do elemento continua
 * apontando para ele; o próximo gst_element_factory_get_metadata() (chamado
 * durante canPlayType()/isTypeSupported() do player) lê memória liberada e o
 * WebProcess aborta com SIGABRT.
 *
 * Correção upstream (WebKit 329816@main) mantém o factory da primeira
 * inscrição. Este shim faz o equivalente sem recompilar o WebKit: bloqueia a
 * remoção do webkitwebsrc do registry e o re-registro do mesmo nome.
 *
 * Uso: LD_PRELOAD=/caminho/wkwebsrc_fix.so
 */
#define _GNU_SOURCE
#include <dlfcn.h>
#include <string.h>
#include <glib.h>
#include <gst/gst.h>

static const char *TARGET = "webkitwebsrc";

gboolean gst_element_register(GstPlugin *plugin, const gchar *name, guint rank, GType type) {
    static gboolean (*real)(GstPlugin *, const gchar *, guint, GType) = NULL;
    if (!real) real = dlsym(RTLD_NEXT, "gst_element_register");
    if (name && strcmp(name, TARGET) == 0) {
        GstElementFactory *existing = gst_element_factory_find(TARGET);
        if (existing) {
            gst_object_unref(existing);
            return TRUE; /* mantém o factory da primeira inscrição */
        }
    }
    return real(plugin, name, rank, type);
}

void gst_registry_remove_feature(GstRegistry *registry, GstPluginFeature *feature) {
    static void (*real)(GstRegistry *, GstPluginFeature *) = NULL;
    if (!real) real = dlsym(RTLD_NEXT, "gst_registry_remove_feature");
    if (feature) {
        const gchar *n = gst_plugin_feature_get_name(feature);
        if (n && strcmp(n, TARGET) == 0) return; /* não libera o factory */
    }
    real(registry, feature);
}
