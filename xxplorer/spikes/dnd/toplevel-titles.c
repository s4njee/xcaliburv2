// Print "app_id<TAB>title" for every window on a wlroots compositor (headless labwc checks).
//   toplevel-titles                  list windows
//   toplevel-titles minimize APP_ID  minimize that app's windows (takes keyboard focus away)
// Build: wayland-scanner client-header/private-code on wlr-foreign-toplevel-management-unstable-v1.xml
// into toplevel.h / toplevel.c, then cc -I DIR toplevel-titles.c toplevel.c -lwayland-client.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wayland-client.h>
#include "toplevel.h"

struct window {
    char *app_id, *title;
};
static struct zwlr_foreign_toplevel_manager_v1 *manager;
static const char *minimize;

static void title(void *data, struct zwlr_foreign_toplevel_handle_v1 *h, const char *value) {
    (void)h;
    struct window *w = data;
    free(w->title);
    w->title = strdup(value);
}
static void app_id(void *data, struct zwlr_foreign_toplevel_handle_v1 *h, const char *value) {
    (void)h;
    struct window *w = data;
    free(w->app_id);
    w->app_id = strdup(value);
}
static void output(void *d, struct zwlr_foreign_toplevel_handle_v1 *h, struct wl_output *o) {
    (void)d; (void)h; (void)o;
}
static void state(void *d, struct zwlr_foreign_toplevel_handle_v1 *h, struct wl_array *s) {
    (void)d; (void)h; (void)s;
}
static void done(void *data, struct zwlr_foreign_toplevel_handle_v1 *h) {
    struct window *w = data;
    if (minimize) {
        if (w->app_id && !strcmp(w->app_id, minimize))
            zwlr_foreign_toplevel_handle_v1_set_minimized(h);
        return;
    }
    printf("%s\t%s\n", w->app_id ? w->app_id : "", w->title ? w->title : "");
}
static void closed(void *d, struct zwlr_foreign_toplevel_handle_v1 *h) { (void)d; (void)h; }
static void parent(void *d, struct zwlr_foreign_toplevel_handle_v1 *h,
                   struct zwlr_foreign_toplevel_handle_v1 *p) {
    (void)d; (void)h; (void)p;
}
static const struct zwlr_foreign_toplevel_handle_v1_listener handle_listener = {
    title, app_id, output, output, state, done, closed, parent,
};
static void toplevel(void *d, struct zwlr_foreign_toplevel_manager_v1 *m,
                     struct zwlr_foreign_toplevel_handle_v1 *handle) {
    (void)d; (void)m;
    zwlr_foreign_toplevel_handle_v1_add_listener(handle, &handle_listener,
                                                 calloc(1, sizeof(struct window)));
}
static void finished(void *d, struct zwlr_foreign_toplevel_manager_v1 *m) { (void)d; (void)m; }
static const struct zwlr_foreign_toplevel_manager_v1_listener manager_listener = {
    toplevel, finished,
};
static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
    (void)data;
    if (!strcmp(interface, "zwlr_foreign_toplevel_manager_v1"))
        manager = wl_registry_bind(registry, name, &zwlr_foreign_toplevel_manager_v1_interface,
                                   version < 3 ? version : 3);
}
static void removed(void *d, struct wl_registry *r, uint32_t n) { (void)d; (void)r; (void)n; }
static const struct wl_registry_listener listener = { global, removed };

int main(int argc, char **argv) {
    if (argc == 3 && !strcmp(argv[1], "minimize")) minimize = argv[2];
    struct wl_display *display = wl_display_connect(NULL);
    if (!display) return 2;
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &listener, NULL);
    wl_display_roundtrip(display);
    if (!manager) {
        fprintf(stderr, "compositor lacks wlr-foreign-toplevel-management\n");
        return 3;
    }
    zwlr_foreign_toplevel_manager_v1_add_listener(manager, &manager_listener, NULL);
    wl_display_roundtrip(display);
    wl_display_roundtrip(display);
    if (minimize) wl_display_roundtrip(display);
    return 0;
}
