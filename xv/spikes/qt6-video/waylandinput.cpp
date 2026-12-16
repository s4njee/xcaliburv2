#include "waylandinput.h"

#include <QGuiApplication>
#include <qpa/qplatformnativeinterface.h>

#include <cstring>
#include <poll.h>
#include <wayland-client.h>

#include "keyboard-shortcuts-inhibit-client.h"
#include "pointer-constraints-client.h"
#include "relative-pointer-client.h"

namespace {

void global(void *data, wl_registry *registry, uint32_t name, const char *interface, uint32_t)
{
    auto *self = static_cast<WaylandInput *>(data);
    if (!std::strcmp(interface, zwp_pointer_constraints_v1_interface.name))
        self->constraints = static_cast<zwp_pointer_constraints_v1 *>(
            wl_registry_bind(registry, name, &zwp_pointer_constraints_v1_interface, 1));
    else if (!std::strcmp(interface, zwp_relative_pointer_manager_v1_interface.name))
        self->relative = static_cast<zwp_relative_pointer_manager_v1 *>(
            wl_registry_bind(registry, name, &zwp_relative_pointer_manager_v1_interface, 1));
    else if (!std::strcmp(interface, zwp_keyboard_shortcuts_inhibit_manager_v1_interface.name))
        self->inhibit = static_cast<zwp_keyboard_shortcuts_inhibit_manager_v1 *>(
            wl_registry_bind(registry, name, &zwp_keyboard_shortcuts_inhibit_manager_v1_interface, 1));
}

void global_remove(void *, wl_registry *, uint32_t) {}
const wl_registry_listener registry_listener = {global, global_remove};

void relative_motion(void *data, zwp_relative_pointer_v1 *, uint32_t, uint32_t, wl_fixed_t, wl_fixed_t,
                     wl_fixed_t dx_unaccel, wl_fixed_t dy_unaccel)
{
    // Unaccelerated motion is what a game wants (P2).
    auto *self = static_cast<WaylandInput *>(data);
    self->a_events++;
    self->a_x = self->a_x + wl_fixed_to_double(dx_unaccel);
    self->a_y = self->a_y + wl_fixed_to_double(dy_unaccel);
}
const zwp_relative_pointer_v1_listener relative_listener = {relative_motion};

void locked(void *data, zwp_locked_pointer_v1 *) { static_cast<WaylandInput *>(data)->a_locked = true; }
void unlocked(void *data, zwp_locked_pointer_v1 *) { static_cast<WaylandInput *>(data)->a_locked = false; }
const zwp_locked_pointer_v1_listener lock_listener = {locked, unlocked};

void active(void *data, zwp_keyboard_shortcuts_inhibitor_v1 *)
{
    static_cast<WaylandInput *>(data)->a_inhibited = true;
}
void inactive(void *data, zwp_keyboard_shortcuts_inhibitor_v1 *)
{
    static_cast<WaylandInput *>(data)->a_inhibited = false;
}
const zwp_keyboard_shortcuts_inhibitor_v1_listener inhibitor_listener = {active, inactive};

} // namespace

WaylandInput::WaylandInput(QObject *parent) : QObject(parent)
{
    auto *wl = qGuiApp->nativeInterface<QNativeInterface::QWaylandApplication>();
    if (!wl) {
        protocols_ = "not on Wayland";
        return;
    }
    display_ = wl->display();
    // Our own event queue and dispatch thread, so these events never wait for Qt's GUI thread.
    queue_ = wl_display_create_queue(display_);
    auto *wrapper = static_cast<wl_display *>(wl_proxy_create_wrapper(display_));
    wl_proxy_set_queue(reinterpret_cast<wl_proxy *>(wrapper), queue_);
    registry_ = wl_display_get_registry(wrapper);
    wl_proxy_wrapper_destroy(wrapper);
    wl_registry_add_listener(registry_, &registry_listener, this);
    wl_display_roundtrip_queue(display_, queue_);

    QStringList have;
    if (constraints)
        have << "pointer lock";
    if (relative)
        have << "relative motion";
    if (inhibit)
        have << "shortcut inhibit";
    protocols_ = have.isEmpty() ? "none" : have.join(", ");

    has_pointer_ = wl->pointer() != nullptr;
    if (relative && wl->pointer()) {
        motion_ = zwp_relative_pointer_manager_v1_get_relative_pointer(relative, wl->pointer());
        zwp_relative_pointer_v1_add_listener(motion_, &relative_listener, this);
    }
    thread_ = std::thread([this] { dispatch(); });
    connect(&timer_, &QTimer::timeout, this, &WaylandInput::poll);
    timer_.start(50);
}

WaylandInput::~WaylandInput()
{
    stop_ = true;
    if (thread_.joinable())
        thread_.join();
}

void WaylandInput::dispatch()
{
    const int fd = wl_display_get_fd(display_);
    while (!stop_) {
        while (wl_display_prepare_read_queue(display_, queue_) != 0)
            wl_display_dispatch_queue_pending(display_, queue_);
        wl_display_flush(display_);
        pollfd p{fd, POLLIN, 0};
        if (::poll(&p, 1, 50) > 0)
            wl_display_read_events(display_);
        else
            wl_display_cancel_read(display_);
        wl_display_dispatch_queue_pending(display_, queue_);
    }
}

void WaylandInput::grab(QWindow *window)
{
    auto *wl = qGuiApp->nativeInterface<QNativeInterface::QWaylandApplication>();
    if (!wl || !window || grabbed())
        return;
    auto *surface = static_cast<wl_surface *>(
        QGuiApplication::platformNativeInterface()->nativeResourceForWindow("surface", window));
    if (!surface)
        return;
    // A pointer may have appeared since start (a mouse plugged in): follow it for relative motion.
    if (!motion_ && relative && wl->pointer()) {
        has_pointer_ = true;
        motion_ = zwp_relative_pointer_manager_v1_get_relative_pointer(relative, wl->pointer());
        zwp_relative_pointer_v1_add_listener(motion_, &relative_listener, this);
    }
    if (constraints && wl->pointer()) {
        lock_ = zwp_pointer_constraints_v1_lock_pointer(constraints, surface, wl->pointer(), nullptr,
                                                        ZWP_POINTER_CONSTRAINTS_V1_LIFETIME_PERSISTENT);
        zwp_locked_pointer_v1_add_listener(lock_, &lock_listener, this);
    }
    if (inhibit && wl->seat()) {
        inhibitor_ = zwp_keyboard_shortcuts_inhibit_manager_v1_inhibit_shortcuts(inhibit, surface, wl->seat());
        zwp_keyboard_shortcuts_inhibitor_v1_add_listener(inhibitor_, &inhibitor_listener, this);
    }
    window->setCursor(Qt::BlankCursor);
    wl_display_flush(display_);
    emit changed();
}

void WaylandInput::release()
{
    if (lock_) {
        zwp_locked_pointer_v1_destroy(lock_);
        lock_ = nullptr;
        a_locked = false;
    }
    if (inhibitor_) {
        zwp_keyboard_shortcuts_inhibitor_v1_destroy(inhibitor_);
        inhibitor_ = nullptr;
        a_inhibited = false;
    }
    for (QWindow *w : QGuiApplication::topLevelWindows())
        w->unsetCursor();
    wl_display_flush(display_);
    emit changed();
}

void WaylandInput::poll()
{
    const bool l = a_locked, i = a_inhibited;
    const int e = a_events;
    if (l != locked_ || i != inhibited_ || e != events_) {
        locked_ = l;
        inhibited_ = i;
        ever_locked_ |= l;
        ever_inhibited_ |= i;
        events_ = e;
        x_ = a_x;
        y_ = a_y;
        emit changed();
    }
}
