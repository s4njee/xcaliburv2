// Does Dolphin keep a <metadata> block it doesn't know when it rewrites user-places.xbel?
// Dolphin's places panel is KIO's KFilePlacesModel, so this drives that model through every
// change the panel can make, on a private XDG_DATA_HOME, and leaves the file for checking.
//   XDG_DATA_HOME=DIR QT_QPA_PLATFORM=offscreen places-metadata
#include <KFilePlacesModel>
#include <QApplication>
#include <QTimer>
#include <QUrl>
#include <cstdio>

static int rowOf(KFilePlacesModel &m, const QUrl &url) {
    for (int i = 0; i < m.rowCount(); ++i) {
        if (m.url(m.index(i, 0)) == url) return i;
    }
    return -1;
}

int main(int argc, char **argv) {
    QApplication app(argc, argv);
    KFilePlacesModel model;
    const QUrl ours(QStringLiteral("smb://nas/media"));
    const QUrl other(QStringLiteral("nfs://freya/mnt/raid6/temp"));
    int row = rowOf(model, ours);
    if (row < 0) { std::fprintf(stderr, "our place isn't in the model\n"); return 2; }
    // Every change the panel makes: add, edit ours, hide and show ours, move ours, remove one.
    model.addPlace(QStringLiteral("added by Dolphin"), QUrl(QStringLiteral("smb://other/share")),
                   QStringLiteral("folder-network"));
    model.editPlace(model.index(rowOf(model, ours), 0), QStringLiteral("media (renamed)"), ours,
                    QStringLiteral("folder-remote"));
    model.setPlaceHidden(model.index(rowOf(model, ours), 0), true);
    model.setPlaceHidden(model.index(rowOf(model, ours), 0), false);
    model.movePlace(rowOf(model, ours), 0);
    model.removePlace(model.index(rowOf(model, other), 0));
    std::printf("rows %d, ours at %d\n", model.rowCount(), rowOf(model, ours));
    // The bookmark manager saves on change; give it a turn of the event loop.
    QTimer::singleShot(500, &app, &QCoreApplication::quit);
    return app.exec();
}
