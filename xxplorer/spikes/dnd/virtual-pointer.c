// Pointer input for a private headless wlroots compositor (labwc), the pointer counterpart of
// virtual-keyboard.c. Never touches the owner's real pointer.
//   input-pointer OUTPUT_W OUTPUT_H move X Y | down | up | click | right-click | back | forward
//                 | wait MS | scroll PIXELS ...
// `right-click` clicks the right button; `back` and `forward` click the thumb buttons
// (BTN_SIDE / BTN_EXTRA).
// Build: wayland-scanner client-header/private-code on wlr-virtual-pointer-unstable-v1.xml
// into pointer.h / pointer.c, then cc -I DIR virtual-pointer.c pointer.c -lwayland-client.
#define _GNU_SOURCE
#include <linux/input-event-codes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include "pointer.h"

static struct wl_seat *seat;
static struct zwlr_virtual_pointer_manager_v1 *manager;
static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
    (void)data; (void)version;
    if (!strcmp(interface, "wl_seat"))
        seat = wl_registry_bind(registry, name, &wl_seat_interface, 1);
    if (!strcmp(interface, "zwlr_virtual_pointer_manager_v1"))
        manager = wl_registry_bind(registry, name, &zwlr_virtual_pointer_manager_v1_interface, 1);
}
static void removed(void *data, struct wl_registry *registry, uint32_t name) {
    (void)data; (void)registry; (void)name;
}
static const struct wl_registry_listener listener = { global, removed };
static uint32_t now(void) {
    struct timespec time;
    clock_gettime(CLOCK_MONOTONIC, &time);
    return (uint32_t)(time.tv_sec * 1000 + time.tv_nsec / 1000000);
}
int main(int argc, char **argv) {
    if (argc < 3) return 1;
    uint32_t width = (uint32_t)atoi(argv[1]), height = (uint32_t)atoi(argv[2]);
    struct wl_display *display = wl_display_connect(NULL);
    if (!display) return 2;
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &listener, NULL);
    wl_display_roundtrip(display);
    if (!seat || !manager) {
        fprintf(stderr, "compositor missing virtual pointer or seat\n");
        return 3;
    }
    struct zwlr_virtual_pointer_v1 *pointer =
        zwlr_virtual_pointer_manager_v1_create_virtual_pointer(manager, seat);
    wl_display_roundtrip(display);
    for (int i = 3; i < argc; ++i) {
        const char *command = argv[i];
        if (!strcmp(command, "move") && i + 2 < argc) {
            uint32_t x = (uint32_t)atoi(argv[++i]), y = (uint32_t)atoi(argv[++i]);
            zwlr_virtual_pointer_v1_motion_absolute(pointer, now(), x, y, width, height);
            zwlr_virtual_pointer_v1_frame(pointer);
        } else if (!strcmp(command, "down") || !strcmp(command, "up") ||
                   !strcmp(command, "click")) {
            int down = strcmp(command, "up") != 0, up = strcmp(command, "down") != 0;
            if (down) {
                zwlr_virtual_pointer_v1_button(pointer, now(), BTN_LEFT,
                                               WL_POINTER_BUTTON_STATE_PRESSED);
                zwlr_virtual_pointer_v1_frame(pointer);
            }
            if (down && up) {
                wl_display_flush(display);
                usleep(60000);
            }
            if (up) {
                zwlr_virtual_pointer_v1_button(pointer, now(), BTN_LEFT,
                                               WL_POINTER_BUTTON_STATE_RELEASED);
                zwlr_virtual_pointer_v1_frame(pointer);
            }
        } else if (!strcmp(command, "back") || !strcmp(command, "forward") ||
                   !strcmp(command, "right-click")) {
            uint32_t button = !strcmp(command, "back")      ? BTN_SIDE
                              : !strcmp(command, "forward") ? BTN_EXTRA
                                                            : BTN_RIGHT;
            zwlr_virtual_pointer_v1_button(pointer, now(), button,
                                           WL_POINTER_BUTTON_STATE_PRESSED);
            zwlr_virtual_pointer_v1_frame(pointer);
            wl_display_flush(display);
            usleep(60000);
            zwlr_virtual_pointer_v1_button(pointer, now(), button,
                                           WL_POINTER_BUTTON_STATE_RELEASED);
            zwlr_virtual_pointer_v1_frame(pointer);
        } else if (!strcmp(command, "wait") && i + 1 < argc) {
            wl_display_flush(display);
            usleep((useconds_t)atoi(argv[++i]) * 1000);
            continue;
        } else if (!strcmp(command, "scroll") && i + 1 < argc) {
            int amount = atoi(argv[++i]);
            zwlr_virtual_pointer_v1_axis_source(pointer, WL_POINTER_AXIS_SOURCE_WHEEL);
            zwlr_virtual_pointer_v1_axis_discrete(pointer, now(), WL_POINTER_AXIS_VERTICAL_SCROLL,
                                                  wl_fixed_from_int(amount), amount < 0 ? -1 : 1);
            zwlr_virtual_pointer_v1_frame(pointer);
        } else {
            fprintf(stderr, "unknown command %s\n", command);
            return 4;
        }
        wl_display_roundtrip(display);
        usleep(40000);
    }
    wl_display_roundtrip(display);
    zwlr_virtual_pointer_v1_destroy(pointer);
    wl_display_roundtrip(display);
    return 0;
}
