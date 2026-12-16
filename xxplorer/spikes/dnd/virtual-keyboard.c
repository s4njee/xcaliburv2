#define _GNU_SOURCE
#include <fcntl.h>
#include <linux/input-event-codes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>
#include <wayland-client.h>
#include <xkbcommon/xkbcommon.h>
#include "keyboard.h"

static struct wl_seat *seat;
static struct zwp_virtual_keyboard_manager_v1 *manager;
static void global(void *data, struct wl_registry *registry, uint32_t name,
                   const char *interface, uint32_t version) {
    (void)data; (void)version;
    if (!strcmp(interface, "wl_seat"))
        seat = wl_registry_bind(registry, name, &wl_seat_interface, 1);
    if (!strcmp(interface, "zwp_virtual_keyboard_manager_v1"))
        manager = wl_registry_bind(registry, name, &zwp_virtual_keyboard_manager_v1_interface, 1);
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
    struct wl_display *display = wl_display_connect(NULL);
    if (!display) return 2;
    struct wl_registry *registry = wl_display_get_registry(display);
    wl_registry_add_listener(registry, &listener, NULL);
    wl_display_roundtrip(display);
    if (!seat || !manager) {
        fprintf(stderr, "compositor missing virtual keyboard or seat\n");
        return 3;
    }
    struct xkb_context *xkb = xkb_context_new(XKB_CONTEXT_NO_FLAGS);
    struct xkb_keymap *map = xkb_keymap_new_from_names(xkb, NULL, XKB_KEYMAP_COMPILE_NO_FLAGS);
    char *mapping = xkb_keymap_get_as_string(map, XKB_KEYMAP_FORMAT_TEXT_V1);
    int fd = memfd_create("test-keyboard", MFD_CLOEXEC);
    size_t size = strlen(mapping) + 1;
    if (fd < 0 || write(fd, mapping, size) != (ssize_t)size) return 4;
    struct zwp_virtual_keyboard_v1 *keyboard =
        zwp_virtual_keyboard_manager_v1_create_virtual_keyboard(manager, seat);
    zwp_virtual_keyboard_v1_keymap(keyboard, WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1, fd, size);
    wl_display_roundtrip(display);
    close(fd);
    free(mapping);
    usleep(300000);
    // Modifiers held across commands ("hold-ctrl", "hold-shift"), let go by "release";
    // "wait MS" pauses, so a held modifier can span a pointer drag run alongside.
    uint32_t kept_mask = 0, kept[2], nkept = 0;
    for (int i = 1; i < argc; ++i) {
        char *command = argv[i];
        if (!strcmp(command, "wait") && i + 1 < argc) {
            usleep(1000 * (useconds_t)atoi(argv[++i]));
            continue;
        }
        if ((!strcmp(command, "hold-ctrl") || !strcmp(command, "hold-shift")) && nkept < 2) {
            int ctrl = !strcmp(command, "hold-ctrl");
            kept_mask |= 1u << xkb_keymap_mod_get_index(
                             map, ctrl ? XKB_MOD_NAME_CTRL : XKB_MOD_NAME_SHIFT);
            kept[nkept] = ctrl ? KEY_LEFTCTRL : KEY_LEFTSHIFT;
            zwp_virtual_keyboard_v1_key(keyboard, now(), kept[nkept++],
                                        WL_KEYBOARD_KEY_STATE_PRESSED);
            zwp_virtual_keyboard_v1_modifiers(keyboard, kept_mask, 0, 0, 0);
            wl_display_roundtrip(display);
            usleep(150000);
            continue;
        }
        if (!strcmp(command, "release")) {
            while (nkept > 0)
                zwp_virtual_keyboard_v1_key(keyboard, now(), kept[--nkept],
                                            WL_KEYBOARD_KEY_STATE_RELEASED);
            kept_mask = 0;
            zwp_virtual_keyboard_v1_modifiers(keyboard, 0, 0, 0, 0);
            wl_display_roundtrip(display);
            usleep(150000);
            continue;
        }
        uint32_t mask = 0, code = 0, held[3], nheld = 0;
        // Any of ctrl-, alt-, shift- in front, in any combination (ctrl-shift-comma).
        for (;;) {
            if (!strncmp(command, "ctrl-", 5)) {
                mask |= 1u << xkb_keymap_mod_get_index(map, XKB_MOD_NAME_CTRL);
                held[nheld++] = KEY_LEFTCTRL; command += 5;
            } else if (!strncmp(command, "alt-", 4)) {
                mask |= 1u << xkb_keymap_mod_get_index(map, XKB_MOD_NAME_ALT);
                held[nheld++] = KEY_LEFTALT; command += 4;
            } else if (!strncmp(command, "shift-", 6)) {
                mask |= 1u << xkb_keymap_mod_get_index(map, XKB_MOD_NAME_SHIFT);
                held[nheld++] = KEY_LEFTSHIFT; command += 6;
            } else {
                break;
            }
            if (nheld == 3) break;
        }
        if (!strcmp(command, "a")) code = KEY_A;
        if (!strcmp(command, "c")) code = KEY_C;
        if (!strcmp(command, "x")) code = KEY_X;
        if (!strcmp(command, "v")) code = KEY_V;
        if (!strcmp(command, "tab")) code = KEY_TAB;
        if (!strcmp(command, "home")) code = KEY_HOME;
        if (!strcmp(command, "end")) code = KEY_END;
        if (!strcmp(command, "f2")) code = KEY_F2;
        if (!strcmp(command, "f3")) code = KEY_F3;
        if (!strcmp(command, "f7")) code = KEY_F7;
        if (!strcmp(command, "f9")) code = KEY_F9;
        if (!strcmp(command, "backspace")) code = KEY_BACKSPACE;
        if (!strcmp(command, "slash")) code = KEY_SLASH;
        if (!strcmp(command, "delete")) code = KEY_DELETE;
        if (!strcmp(command, "f10")) code = KEY_F10;
        if (!strcmp(command, "f11")) code = KEY_F11;
        if (!strcmp(command, "escape")) code = KEY_ESC;
        if (!strcmp(command, "space")) code = KEY_SPACE;
        if (!strcmp(command, "enter")) code = KEY_ENTER;
        if (!strcmp(command, "up")) code = KEY_UP;
        if (!strcmp(command, "down")) code = KEY_DOWN;
        if (!strcmp(command, "left")) code = KEY_LEFT;
        if (!strcmp(command, "right")) code = KEY_RIGHT;
        if (!strcmp(command, "1")) code = KEY_1;
        if (!strcmp(command, "2")) code = KEY_2;
        if (!strcmp(command, "3")) code = KEY_3;
        if (!strcmp(command, "equal")) code = KEY_EQUAL;
        if (!strcmp(command, "minus")) code = KEY_MINUS;
        if (!strcmp(command, "f3")) code = KEY_F3;
        if (!strcmp(command, "f4")) code = KEY_F4;
        if (!strcmp(command, "f5")) code = KEY_F5;
        if (!strcmp(command, "semicolon")) code = KEY_SEMICOLON;
        if (!strcmp(command, "grave")) code = KEY_GRAVE;
        if (!strcmp(command, "comma")) code = KEY_COMMA;
        if (!strcmp(command, "dot")) code = KEY_DOT;
        if (!strcmp(command, "leftbracket")) code = KEY_LEFTBRACE;
        if (!strcmp(command, "rightbracket")) code = KEY_RIGHTBRACE;
        // Digits: KEY_1 … KEY_9 are consecutive, KEY_0 follows KEY_9.
        if (!code && strlen(command) == 1 && command[0] >= '0' && command[0] <= '9')
            code = command[0] == '0' ? KEY_0 : KEY_1 + (uint32_t)(command[0] - '1');
        if (!code && strlen(command) == 1 && command[0] >= 'a' && command[0] <= 'z') {
            static const uint32_t letters[26] = {
                KEY_A, KEY_B, KEY_C, KEY_D, KEY_E, KEY_F, KEY_G, KEY_H, KEY_I, KEY_J, KEY_K,
                KEY_L, KEY_M, KEY_N, KEY_O, KEY_P, KEY_Q, KEY_R, KEY_S, KEY_T, KEY_U, KEY_V,
                KEY_W, KEY_X, KEY_Y, KEY_Z};
            code = letters[command[0] - 'a'];
        }
        if (!code) return 5;
        for (uint32_t m = 0; m < nheld; ++m)
            zwp_virtual_keyboard_v1_key(keyboard, now(), held[m], WL_KEYBOARD_KEY_STATE_PRESSED);
        zwp_virtual_keyboard_v1_modifiers(keyboard, mask, 0, 0, 0);
        zwp_virtual_keyboard_v1_key(keyboard, now(), code, WL_KEYBOARD_KEY_STATE_PRESSED);
        wl_display_roundtrip(display);
        usleep(70000);
        zwp_virtual_keyboard_v1_key(keyboard, now(), code, WL_KEYBOARD_KEY_STATE_RELEASED);
        for (uint32_t m = nheld; m-- > 0;)
            zwp_virtual_keyboard_v1_key(keyboard, now(), held[m], WL_KEYBOARD_KEY_STATE_RELEASED);
        zwp_virtual_keyboard_v1_modifiers(keyboard, 0, 0, 0, 0);
        wl_display_roundtrip(display);
        usleep(150000);
    }
    zwp_virtual_keyboard_v1_destroy(keyboard);
    wl_display_roundtrip(display);
    wl_display_disconnect(display);
    xkb_keymap_unref(map);
    xkb_context_unref(xkb);
    return 0;
}
