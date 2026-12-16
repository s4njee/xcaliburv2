// Test input for the private KWin of run-nested.sh: asks KWin for an EIS connection
// (org.kde.KWin.EIS.RemoteDesktop.connectToEIS, as xdg-desktop-portal-kde does), then after a
// delay moves a virtual mouse and presses keys that the desktop would normally keep: Alt+Tab and
// Super. Never run it against the real session.
//
// Usage: ei-inject DELAY_SECONDS
#include <libei.h>
#include <poll.h>
#include <stdbool.h>
#include <stdio.h>
#include <stdlib.h>
#include <systemd/sd-bus.h>
#include <time.h>
#include <unistd.h>

#define KEY_TAB 15
#define KEY_A 30
#define KEY_LEFTALT 56
#define KEY_LEFTMETA 125

static double now_s(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return t.tv_sec + t.tv_nsec / 1e9;
}

// KWin ends the EIS connection when its D-Bus caller goes away, so the bus stays open.
static sd_bus *bus;

static int eis_fd(void)
{
    sd_bus_message *reply = NULL;
    sd_bus_error error = SD_BUS_ERROR_NULL;
    int fd = -1, cookie = 0;
    if (sd_bus_open_user(&bus) < 0)
        return -1;
    // Keyboard, pointer and touch. KWin takes its D-Bus name a moment after its socket appears.
    for (int attempt = 0;; attempt++) {
        if (sd_bus_call_method(bus, "org.kde.KWin", "/org/kde/KWin/EIS/RemoteDesktop",
                               "org.kde.KWin.EIS.RemoteDesktop", "connectToEIS", &error, &reply, "i", 7) >= 0)
            break;
        if (attempt == 50) {
            fprintf(stderr, "connectToEIS: %s\n", error.message);
            return -1;
        }
        sd_bus_error_free(&error);
        usleep(100000);
    }
    if (sd_bus_message_read(reply, "hi", &fd, &cookie) < 0)
        return -1;
    fd = dup(fd);
    sd_bus_message_unref(reply);
    return fd;
}

int main(int argc, char **argv)
{
    const double delay = argc > 1 ? atof(argv[1]) : 3.0;
    const int fd = eis_fd();
    if (fd < 0)
        return 1;
    struct ei *ei = ei_new_sender(NULL);
    ei_configure_name(ei, "xv-qt6-spike test input");
    if (ei_setup_backend_fd(ei, fd) < 0)
        return 1;

    struct ei_device *pointer = NULL, *keyboard = NULL;
    bool pointer_on = false, keyboard_on = false;
    uint32_t sequence = 1;
    const double start = now_s();
    int step = 0;

    while (now_s() - start < delay + 10) {
        struct pollfd p = {ei_get_fd(ei), POLLIN, 0};
        poll(&p, 1, 10);
        ei_dispatch(ei);
        struct ei_event *e;
        while ((e = ei_get_event(ei))) {
            struct ei_device *d = ei_event_get_device(e);
            switch (ei_event_get_type(e)) {
            case EI_EVENT_SEAT_ADDED:
                ei_seat_bind_capabilities(ei_event_get_seat(e), EI_DEVICE_CAP_POINTER, EI_DEVICE_CAP_KEYBOARD, NULL);
                break;
            case EI_EVENT_DEVICE_ADDED:
                if (ei_device_has_capability(d, EI_DEVICE_CAP_POINTER) && !pointer)
                    pointer = ei_device_ref(d);
                if (ei_device_has_capability(d, EI_DEVICE_CAP_KEYBOARD) && !keyboard)
                    keyboard = ei_device_ref(d);
                break;
            case EI_EVENT_DEVICE_RESUMED:
                ei_device_start_emulating(d, sequence++);
                if (d == pointer)
                    pointer_on = true;
                if (d == keyboard)
                    keyboard_on = true;
                break;
            case EI_EVENT_DISCONNECT:
                fprintf(stderr, "EIS disconnected\n");
                return 1;
            default:
                break;
            }
            ei_event_unref(e);
        }
        if (now_s() - start < delay || !pointer_on || !keyboard_on)
            continue;

        // One step every 10 ms: 50 motions, then the keys.
        if (step < 50) {
            ei_device_pointer_motion(pointer, 4.0, 2.0);
            ei_device_frame(pointer, ei_now(ei));
        } else if (step == 50) {
            const uint32_t keys[][2] = {{KEY_LEFTALT, 1}, {KEY_TAB, 1}, {KEY_TAB, 0}, {KEY_LEFTALT, 0},
                                        {KEY_LEFTMETA, 1}, {KEY_LEFTMETA, 0}, {KEY_A, 1}, {KEY_A, 0}};
            for (size_t i = 0; i < sizeof keys / sizeof keys[0]; i++) {
                ei_device_keyboard_key(keyboard, keys[i][0], keys[i][1]);
                ei_device_frame(keyboard, ei_now(ei));
            }
        } else if (step > 100) {
            break;
        }
        step++;
    }
    fprintf(stderr, "sent %d steps (pointer %s, keyboard %s)\n", step, pointer_on ? "on" : "off",
            keyboard_on ? "on" : "off");
    ei_device_unref(pointer);
    ei_device_unref(keyboard);
    ei_unref(ei);
    return step > 50 ? 0 : 1;
}
