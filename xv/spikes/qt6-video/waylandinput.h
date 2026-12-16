// Remote-desktop input that Qt does not offer, added beside Qt on its own Wayland connection:
// pointer lock with relative motion (zwp_pointer_constraints_v1, zwp_relative_pointer_v1) and
// compositor shortcuts going to the window (zwp_keyboard_shortcuts_inhibit_v1).
#pragma once

#include <QObject>
#include <QTimer>
#include <QWindow>
#include <QtQml/qqmlregistration.h>
#include <atomic>
#include <thread>

struct wl_display;
struct wl_event_queue;
struct wl_registry;
struct zwp_pointer_constraints_v1;
struct zwp_relative_pointer_manager_v1;
struct zwp_relative_pointer_v1;
struct zwp_locked_pointer_v1;
struct zwp_keyboard_shortcuts_inhibit_manager_v1;
struct zwp_keyboard_shortcuts_inhibitor_v1;

class WaylandInput : public QObject
{
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON
    // Which of the three protocols the compositor offers.
    Q_PROPERTY(QString protocols READ protocols NOTIFY changed)
    Q_PROPERTY(bool grabbed READ grabbed NOTIFY changed)
    // The compositor's answers: the pointer is locked, and its shortcuts go to the window.
    Q_PROPERTY(bool locked READ locked NOTIFY changed)
    Q_PROPERTY(bool inhibited READ inhibited NOTIFY changed)
    Q_PROPERTY(int relativeEvents READ relativeEvents NOTIFY changed)
    Q_PROPERTY(double relativeX READ relativeX NOTIFY changed)
    Q_PROPERTY(double relativeY READ relativeY NOTIFY changed)
    // Whether the compositor ever confirmed each, for runs that end after release.
    Q_PROPERTY(bool everLocked READ everLocked NOTIFY changed)
    Q_PROPERTY(bool everInhibited READ everInhibited NOTIFY changed)
    Q_PROPERTY(bool hasPointer READ hasPointer CONSTANT)

public:
    explicit WaylandInput(QObject *parent = nullptr);
    ~WaylandInput() override;

    QString protocols() const { return protocols_; }
    bool grabbed() const { return lock_ || inhibitor_; }
    bool locked() const { return locked_; }
    bool inhibited() const { return inhibited_; }
    int relativeEvents() const { return events_; }
    double relativeX() const { return x_; }
    double relativeY() const { return y_; }
    bool everLocked() const { return ever_locked_; }
    bool everInhibited() const { return ever_inhibited_; }
    bool hasPointer() const { return has_pointer_; }

    // Lock the pointer to the window and send the compositor's shortcuts to it, or undo both.
    Q_INVOKABLE void grab(QWindow *window);
    Q_INVOKABLE void release();

    // Called from the dispatch thread's listeners.
    std::atomic<bool> a_locked{false}, a_inhibited{false};
    std::atomic<int> a_events{0};
    std::atomic<double> a_x{0}, a_y{0};
    zwp_pointer_constraints_v1 *constraints = nullptr;
    zwp_relative_pointer_manager_v1 *relative = nullptr;
    zwp_keyboard_shortcuts_inhibit_manager_v1 *inhibit = nullptr;

signals:
    void changed();

private:
    void poll();
    void dispatch();
    wl_display *display_ = nullptr;
    wl_event_queue *queue_ = nullptr;
    wl_registry *registry_ = nullptr;
    zwp_relative_pointer_v1 *motion_ = nullptr;
    zwp_locked_pointer_v1 *lock_ = nullptr;
    zwp_keyboard_shortcuts_inhibitor_v1 *inhibitor_ = nullptr;
    std::thread thread_;
    std::atomic<bool> stop_{false};
    QTimer timer_;
    QString protocols_;
    bool locked_ = false, inhibited_ = false;
    bool ever_locked_ = false, ever_inhibited_ = false, has_pointer_ = false;
    int events_ = 0;
    double x_ = 0, y_ = 0;
};
