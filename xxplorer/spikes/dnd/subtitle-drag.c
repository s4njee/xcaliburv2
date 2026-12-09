/* An independent file drag source for the private Wayland Convert tests. */
#include <gtk/gtk.h>

static void provide(GtkWidget *widget, GdkDragContext *context, GtkSelectionData *selection,
                    guint info, guint time, gpointer address) {
    (void)widget;
    (void)context;
    (void)info;
    (void)time;
    gtk_selection_data_set_uris(selection, address);
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    gchar **uris = g_new0(gchar *, argc);
    for (int i = 1; i < argc; ++i) {
        uris[i - 1] = g_filename_to_uri(argv[i], NULL, NULL);
        if (!uris[i - 1]) {
            g_strfreev(uris);
            return 3;
        }
    }
    g_set_prgname("xxplorer-subtitle-drag");
    gtk_init(&argc, &argv);
    GtkWidget *window = gtk_window_new(GTK_WINDOW_TOPLEVEL);
    GtkWidget *source = gtk_event_box_new();
    const gchar *text = g_getenv("XX_DRAG_FIXTURE_LABEL");
    GtkWidget *label = gtk_label_new(text ? text : "Drag subtitle");
    gtk_window_set_title(GTK_WINDOW(window), "Subtitle fixture drop");
    gtk_window_set_default_size(GTK_WINDOW(window), 112, 72);
    gtk_container_add(GTK_CONTAINER(window), source);
    gtk_container_add(GTK_CONTAINER(source), label);
    GtkTargetEntry target = {"text/uri-list", 0, 0};
    gtk_drag_source_set(source, GDK_BUTTON1_MASK, &target, 1, GDK_ACTION_COPY);
    g_signal_connect(source, "drag-data-get", G_CALLBACK(provide), uris);
    g_signal_connect(window, "destroy", G_CALLBACK(gtk_main_quit), NULL);
    gtk_widget_show_all(window);
    gtk_main();
    g_strfreev(uris);
    return 0;
}
