// xv-qt6-spike CLIP
//
// Plays CLIP in a Blackbird-styled session window. Environment:
//   XV_SPIKE_SECONDS=N   quit after N seconds and print the numbers as one JSON line
//   XV_SPIKE_WARMUP=N    seconds before measuring starts (default 2)
//   XV_SPIKE_SOFTWARE=1  decode on the CPU instead of VA-API
//   XV_SPIKE_ZEROCOPY=1  keep frames on the GPU: VA-API dmabufs imported into Vulkan, or through EGL
//                        with QSG_RHI_BACKEND=opengl
//   XV_SPIKE_SCREENSHOT=PATH  save the window to PATH just before quitting
//   XV_SPIKE_GRAB=N      grab the pointer and keyboard N seconds after start
//   QSG_RHI_BACKEND      vulkan (the default here), opengl
// Without XV_SPIKE_SECONDS the window stays until closed, then prints the same JSON line.
#include <QFontDatabase>
#include <QGuiApplication>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QQmlApplicationEngine>
#include <QQuickGraphicsConfiguration>
#include <QQuickWindow>
#include <QTimer>
#include <cstdio>

#include "videoitem.h"
#include "vulkanimport.h"
#include "waylandinput.h"

#include <QKeyEvent>

// Every key press the window receives, as evdev code and modifiers: proof that keys such as
// Alt+Tab or Super reached the window instead of the desktop.
class KeyLog : public QObject
{
public:
    QStringList keys;
    bool eventFilter(QObject *, QEvent *e) override
    {
        if (e->type() == QEvent::KeyPress) {
            auto *k = static_cast<QKeyEvent *>(e);
            QString m;
            if (k->modifiers() & Qt::ControlModifier) m += "Ctrl+";
            if (k->modifiers() & Qt::AltModifier) m += "Alt+";
            if (k->modifiers() & Qt::ShiftModifier) m += "Shift+";
            if (k->modifiers() & Qt::MetaModifier) m += "Super+";
            keys << m + QString::number(int(k->nativeScanCode()) - 8);
        }
        return false;
    }
};

int main(int argc, char **argv)
{
    if (qEnvironmentVariableIsEmpty("QSG_RHI_BACKEND"))
        QQuickWindow::setGraphicsApi(QSGRendererInterface::Vulkan);
    QGuiApplication app(argc, argv);
    app.setApplicationName("xv-qt6-spike");
    app.setDesktopFileName("dev.xcalibur.xv-qt6-spike");
    for (const char *f : {"XcaliburInter-Regular", "XcaliburInter-Medium", "XcaliburInter-SemiBold", "XcaliburOpenMono-Regular"})
        QFontDatabase::addApplicationFont(QString(":/fonts/%1.ttf").arg(f));

    const QString clip = argc > 1 ? QString::fromLocal8Bit(argv[1]) : QString();
    QQmlApplicationEngine engine;
    engine.setInitialProperties({{"clip", clip}});
    engine.loadFromModule("XvSpike", "Main");
    if (engine.rootObjects().isEmpty())
        return 1;
    auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
    // GPU timestamps, so QRhiCommandBuffer::lastCompletedGpuTime reports the item's GPU time.
    QQuickGraphicsConfiguration config;
    config.setTimestamps(true);
    // Ignored on OpenGL. Vulkan needs these to import the decoder's dmabufs.
    if (qEnvironmentVariableIsSet("XV_SPIKE_ZEROCOPY"))
        config.setDeviceExtensions(VulkanImport::deviceExtensions());
    window->setGraphicsConfiguration(config);
    window->show();
    KeyLog keylog;
    window->installEventFilter(&keylog);
    auto *input = engine.singletonInstance<WaylandInput *>("XvSpike", "WaylandInput");
    if (qEnvironmentVariableIsSet("XV_SPIKE_GRAB") && input) {
        QTimer::singleShot(int(qEnvironmentVariable("XV_SPIKE_GRAB").toDouble() * 1000), input,
                           [input, window] { input->grab(window); });
    }

    auto *video = window->findChild<VideoItem *>("video");
    const double warmup = qEnvironmentVariableIsSet("XV_SPIKE_WARMUP")
                              ? qEnvironmentVariable("XV_SPIKE_WARMUP").toDouble()
                              : 2.0;
    if (video) {
        QTimer::singleShot(int(warmup * 1000), video, [video] {
            std::lock_guard g(video->stats.lock);
            video->stats.reset();
        });
    }
    bool reported = false;
    auto report = [&] {
        if (reported || !video)
            return;
        reported = true;
        const QString shot = qEnvironmentVariable("XV_SPIKE_SCREENSHOT");
        if (!shot.isEmpty())
            window->grabWindow().save(shot);
        video->refresh();
        QJsonObject o = QJsonObject::fromVariantMap(video->numbers());
        o["clip"] = video->description();
        const auto api = window->rendererInterface()->graphicsApi();
        o["backend"] = api == QSGRendererInterface::Vulkan ? "vulkan" : api == QSGRendererInterface::OpenGL ? "opengl" : "other";
        o["window"] = QString("%1x%2@%3").arg(window->width()).arg(window->height()).arg(window->devicePixelRatio());
        o["screen_hz"] = window->screen() ? window->screen()->refreshRate() : 0;
        if (input) {
            o["protocols"] = input->protocols();
            o["has_pointer"] = input->hasPointer();
            o["ever_locked"] = input->everLocked();
            o["ever_inhibited"] = input->everInhibited();
            o["relative_events"] = input->relativeEvents();
        }
        o["keys"] = QJsonArray::fromStringList(keylog.keys);
        std::printf("%s\n", QJsonDocument(o).toJson(QJsonDocument::Compact).constData());
        std::fflush(stdout);
    };
    QObject::connect(&app, &QGuiApplication::aboutToQuit, report);
    if (qEnvironmentVariableIsSet("XV_SPIKE_SECONDS") && video) {
        const double seconds = qEnvironmentVariable("XV_SPIKE_SECONDS").toDouble();
        QTimer::singleShot(int((warmup + seconds) * 1000), &app, [&] {
            report();
            app.quit();
        });
    }
    return app.exec();
}
