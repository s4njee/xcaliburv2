// A Qt Quick item that draws decoded NV12 frames with its own QRhi pipeline, inside the scene, so
// QML chrome can sit around and on top of the video. This is the piece GPUI lacks on Linux.
#pragma once

#include <QQuickRhiItem>
#include <QTimer>
#include <memory>
#include <mutex>

#include "stats.h"

struct AVFrame;
class Decoder;

// The newest decoded frame waiting for Qt. A newer frame replaces an unshown one (PF-203).
struct Mailbox {
    std::mutex lock;
    AVFrame *frame = nullptr;
    int64_t handed = 0;
    void put(AVFrame *f, Stats &stats);
    AVFrame *take(int64_t *handed);
    ~Mailbox();
};

class VideoItem : public QQuickRhiItem
{
    Q_OBJECT
    QML_ELEMENT
    Q_PROPERTY(QString source READ source WRITE setSource NOTIFY sourceChanged)
    Q_PROPERTY(QString description READ description NOTIFY descriptionChanged)
    Q_PROPERTY(QString error READ error NOTIFY errorChanged)
    // One line of live numbers for the status bar and the stats panel.
    Q_PROPERTY(QString summary READ summary NOTIFY summaryChanged)
    Q_PROPERTY(QVariantMap numbers READ numbers NOTIFY summaryChanged)

public:
    VideoItem();
    ~VideoItem() override;
    QString source() const { return source_; }
    void setSource(const QString &s);
    QString description() const { return description_; }
    QString error() const { return error_; }
    QString summary() const { return summary_; }
    QVariantMap numbers() const { return numbers_; }
    // Recompute summary and numbers from the samples so far.
    void refresh();

    Mailbox mailbox;
    Stats stats;

signals:
    void sourceChanged();
    void descriptionChanged();
    void errorChanged();
    void summaryChanged();

protected:
    QQuickRhiItemRenderer *createRenderer() override;
    void itemChange(ItemChange change, const ItemChangeData &data) override;

private:
    QString source_, description_, error_, summary_;
    QVariantMap numbers_;
    std::unique_ptr<Decoder> decoder_;
    QTimer timer_;
    QMetaObject::Connection swapped_;
};
