#include <gtk/gtk.h>
#include <string.h>

static const char *mode;

static void marker(const char *kind) {
    g_autofree char *name = g_strdup_printf("dbus-%s-%s", mode, kind);
    g_autofree char *path = g_build_filename(g_get_user_runtime_dir(), name, NULL);
    if (!g_file_set_contents(path, "", 0, NULL))
        g_error("could not write %s", path);
}

static void quit(GSimpleAction *action, GVariant *parameter, gpointer app) {
    (void)action;
    (void)parameter;
    marker("quit");
    g_application_quit(app);
}

static gboolean close_window(GtkWindow *window) {
    (void)window;
    marker("window-close");
    return TRUE;
}

static void activate(GApplication *app) {
    const GVariantType *parameter = strcmp(mode, "argument") == 0 ? G_VARIANT_TYPE_STRING : NULL;
    g_autoptr(GSimpleAction) action = g_simple_action_new("quit", parameter);
    g_simple_action_set_enabled(action, strcmp(mode, "disabled") != 0);
    g_signal_connect(action, "activate", G_CALLBACK(quit), app);
    g_action_map_add_action(G_ACTION_MAP(app), G_ACTION(action));
    if (GTK_IS_APPLICATION(app)) {
        GtkWindow *window = GTK_WINDOW(gtk_application_window_new(GTK_APPLICATION(app)));
        gtk_window_set_title(window, mode);
        gtk_window_set_default_size(window, 220, 160);
        g_signal_connect(window, "close-request", G_CALLBACK(close_window), NULL);
        gtk_window_present(window);
    }
    g_application_hold(app);
    marker("ready");
}

int main(int argc, char **argv) {
    if (argc != 2)
        return 2;
    mode = argv[1];
    g_autofree char *name = g_strdup_printf("org.rsdm.Test.%s", mode);
    gboolean windowed = strcmp(mode, "visible") == 0 || strcmp(mode, "windowed") == 0 || strcmp(mode, "restarting") == 0;
    g_autoptr(GApplication) app = windowed
        ? G_APPLICATION(gtk_application_new(name, G_APPLICATION_DEFAULT_FLAGS))
        : g_application_new(name, G_APPLICATION_DEFAULT_FLAGS);
    g_signal_connect(app, "activate", G_CALLBACK(activate), NULL);
    return g_application_run(app, 0, NULL);
}
