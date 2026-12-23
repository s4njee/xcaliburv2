#include "videoitem.h"
#include "decoder.h"
#include "dmabuf.h"
#include "vulkanimport.h"

#include <QFile>
#include <QOpenGLContext>
#include <QOpenGLFunctions>
#include <QQuickWindow>
#include <rhi/qrhi.h>

#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <deque>

extern "C" {
#include <libavutil/frame.h>
#include <libavutil/pixfmt.h>
}

// From GLES2/gl2ext.h, declared here so Qt's GL headers and the GLES ones don't meet.
typedef void (*ImageTargetTexture)(unsigned int target, void *image);

void Mailbox::put(AVFrame *f, Stats &stats)
{
    const int64_t t = now_ns();
    std::lock_guard g(lock);
    if (frame) {
        av_frame_free(&frame);
        std::lock_guard s(stats.lock);
        stats.dropped++;
    }
    frame = f;
    handed = t;
}

AVFrame *Mailbox::take(int64_t *when)
{
    std::lock_guard g(lock);
    AVFrame *f = frame;
    frame = nullptr;
    *when = handed;
    return f;
}

Mailbox::~Mailbox()
{
    av_frame_free(&frame);
}

namespace {

QShader load_shader(const QString &name)
{
    QFile f(name);
    if (f.open(QIODevice::ReadOnly))
        return QShader::fromSerialized(f.readAll());
    qFatal("missing shader %s", qPrintable(name));
}

class VideoRenderer : public QQuickRhiItemRenderer
{
public:
    ~VideoRenderer() override
    {
        vulkan_.reset(); // waits for the GPU, so the frames below are no longer read
        for (Retired &r : retired_)
            av_frame_free(&r.frame);
        av_frame_free(&frame_);
        av_frame_free(&next_);
    }

protected:
    void initialize(QRhiCommandBuffer *) override
    {
        if (!sampler_) {
            sampler_.reset(rhi()->newSampler(QRhiSampler::Linear, QRhiSampler::Linear, QRhiSampler::None,
                                             QRhiSampler::ClampToEdge, QRhiSampler::ClampToEdge));
            sampler_->create();
            ubuf_.reset(rhi()->newBuffer(QRhiBuffer::Dynamic, QRhiBuffer::UniformBuffer, 96));
            ubuf_->create();
            textures(QSize(2, 2));
        }
        // The item's colour buffer (and so its render pass) changes when it is resized.
        if (!pipeline_ || rp_ != renderTarget()->renderPassDescriptor()) {
            rp_ = renderTarget()->renderPassDescriptor();
            pipeline_.reset(rhi()->newGraphicsPipeline());
            pipeline_->setShaderStages({{QRhiShaderStage::Vertex, load_shader(":/shaders/yuv.vert.qsb")},
                                        {QRhiShaderStage::Fragment, load_shader(":/shaders/yuv.frag.qsb")}});
            pipeline_->setTopology(QRhiGraphicsPipeline::TriangleStrip);
            pipeline_->setVertexInputLayout({});
            pipeline_->setShaderResourceBindings(srb_.get());
            pipeline_->setRenderPassDescriptor(rp_);
            pipeline_->setSampleCount(renderTarget()->sampleCount());
            pipeline_->create();
        }
    }

    void synchronize(QQuickRhiItem *item) override
    {
        item_ = static_cast<VideoItem *>(item);
        int64_t handed = 0;
        if (AVFrame *f = item_->mailbox.take(&handed)) {
            if (next_) {
                std::lock_guard g(item_->stats.lock);
                item_->stats.dropped++;
            }
            av_frame_free(&next_);
            next_ = f;
            next_handed_ = handed;
        }
    }

    void render(QRhiCommandBuffer *cb) override
    {
        const int64_t t0 = now_ns();
        QRhiResourceUpdateBatch *u = rhi()->nextResourceUpdateBatch();
        const bool fresh = next_ != nullptr;
        // Give back the frames the GPU has finished with. Until then the decoder must not write
        // over their surfaces.
        tick_++;
        while (!retired_.empty() && tick_ >= retired_.front().last_use + frames_in_flight()) {
            av_frame_free(&retired_.front().frame);
            retired_.pop_front();
        }
        if (fresh) {
            if (frame_)
                retired_.push_back({frame_, tick_ - 1});
            frame_ = next_;
            next_ = nullptr;
            if (frame_->format == AV_PIX_FMT_DRM_PRIME && rhi()->backend() == QRhi::Vulkan)
                import_vulkan(frame_);
            else if (frame_->format == AV_PIX_FMT_DRM_PRIME)
                import_gl(frame_);
            else
                upload(u, frame_);
        }

        // Fit the video in the item, keeping its aspect ratio (scale = fit, BL-204).
        const QSize out = renderTarget()->pixelSize();
        float x = 1, y = 1;
        if (frame_ && out.width() > 0 && out.height() > 0) {
            const float sx = float(out.width()) / frame_->width;
            const float sy = float(out.height()) / frame_->height;
            const float s = std::min(sx, sy);
            x = frame_->width * s / out.width();
            y = frame_->height * s / out.height();
        }
        const QMatrix4x4 mvp = rhi()->clipSpaceCorrMatrix();
        const float rect[4] = {-x, -y, x, y};
        const bool bt709 = frame_ && frame_->colorspace == AVCOL_SPC_BT709;
        const bool full = frame_ && frame_->color_range == AVCOL_RANGE_JPEG;
        const float params[4] = {bt709 ? 1.0f : 0.0f, full ? 1.0f : 0.0f, 0, 0};
        u->updateDynamicBuffer(ubuf_.get(), 0, 64, mvp.constData());
        u->updateDynamicBuffer(ubuf_.get(), 64, 16, rect);
        u->updateDynamicBuffer(ubuf_.get(), 80, 16, params);

        if (surface_)
            vulkan_->acquire(cb, *surface_);
        cb->beginPass(renderTarget(), QColor(0x0b, 0x0c, 0x0d), {1.0f, 0}, u);
        if (frame_) {
            cb->setGraphicsPipeline(pipeline_.get());
            cb->setViewport({0, 0, float(out.width()), float(out.height())});
            cb->setShaderResources(surface_ ? surface_->bindings.get() : srb_.get());
            cb->draw(4);
        }
        cb->endPass();
        if (surface_)
            vulkan_->release(cb, *surface_);

        const int64_t t1 = now_ns();
        std::lock_guard g(item_->stats.lock);
        item_->stats.render_cpu.add(double(t1 - t0) / 1e6);
        const double gpu = cb->lastCompletedGpuTime();
        if (gpu > 0)
            item_->stats.gpu.add(gpu * 1e3);
        if (fresh)
            item_->stats.pending_handoff = next_handed_;
    }

private:
    void textures(QSize size)
    {
        y_.reset(rhi()->newTexture(QRhiTexture::R8, size));
        y_->create();
        uv_.reset(rhi()->newTexture(QRhiTexture::RG8, QSize(size.width() / 2, size.height() / 2)));
        uv_->create();
        if (!srb_)
            srb_.reset(rhi()->newShaderResourceBindings());
        bind(srb_.get(), y_.get(), uv_.get());
        size_ = size;
    }

    void bind(QRhiShaderResourceBindings *srb, QRhiTexture *y, QRhiTexture *uv)
    {
        const auto fragment = QRhiShaderResourceBinding::FragmentStage;
        srb->setBindings({QRhiShaderResourceBinding::uniformBuffer(
                              0, QRhiShaderResourceBinding::VertexStage | fragment, ubuf_.get()),
                          QRhiShaderResourceBinding::sampledTexture(1, fragment, y, sampler_.get()),
                          QRhiShaderResourceBinding::sampledTexture(2, fragment, uv, sampler_.get())});
        srb->create();
    }

    // How many renders may pass before the GPU has certainly finished with a frame. OpenGL
    // reports 1 although its driver queues work, so allow it one more.
    uint64_t frames_in_flight() const
    {
        return uint64_t(std::max(2, rhi()->resourceLimit(QRhi::FramesInFlight)));
    }

    // NV12 planes straight from the decoder's buffers: no copy on our side. QRhi copies them into
    // its staging buffer when the pass begins, as wgpu's write_texture does in xv-viewer.
    void upload(QRhiResourceUpdateBatch *u, AVFrame *f)
    {
        const QSize size(f->width, f->height);
        if (size != size_)
            textures(size);
        auto plane = [&](QRhiTexture *t, int i, int h) {
            QRhiTextureSubresourceUploadDescription d(
                QByteArray::fromRawData(reinterpret_cast<const char *>(f->data[i]), f->linesize[i] * h));
            d.setDataStride(quint32(f->linesize[i]));
            u->uploadTexture(t, QRhiTextureUploadDescription(QRhiTextureUploadEntry(0, 0, d)));
        };
        plane(y_.get(), 0, f->height);
        plane(uv_.get(), 1, f->height / 2);
    }

    // Zero-copy on Vulkan: the decoder's dmabufs are images on Qt's own device (vulkanimport.cpp).
    void import_vulkan(AVFrame *f)
    {
        if (!vulkan_)
            vulkan_ = std::make_unique<VulkanImport>(rhi());
        surface_ = vulkan_->surface(f);
        {
            std::lock_guard g(item_->stats.lock);
            item_->stats.imported = vulkan_->surfaces();
        }
        if (!surface_->bindings) {
            surface_->bindings.reset(rhi()->newShaderResourceBindings());
            bind(surface_->bindings.get(), surface_->texture[0].get(), surface_->texture[1].get());
        }
    }

    // Zero-copy on OpenGL: the dmabufs become GL textures through EGL images, and QRhi draws
    // those textures as its own (QRhiTexture::createFrom). No pixel passes through the CPU.
    void import_gl(AVFrame *f)
    {
        if (rhi()->backend() != QRhi::OpenGLES2)
            qFatal("zero-copy needs the Vulkan or OpenGL backend");
        auto *gl = QOpenGLContext::currentContext()->functions();
        if (!egl_display_) {
            egl_display_ = eglGetCurrentDisplay();
            create_image_ = reinterpret_cast<PFNEGLCREATEIMAGEKHRPROC>(eglGetProcAddress("eglCreateImageKHR"));
            destroy_image_ = reinterpret_cast<PFNEGLDESTROYIMAGEKHRPROC>(eglGetProcAddress("eglDestroyImageKHR"));
            target_texture_ = reinterpret_cast<ImageTargetTexture>(eglGetProcAddress("glEGLImageTargetTexture2DOES"));
        }
        const std::array<DmabufPlane, 2> planes = dmabuf_planes(f);
        if (!gl_tex_[0]) {
            gl->glGenTextures(2, gl_tex_);
            for (unsigned t : gl_tex_) {
                gl->glBindTexture(GL_TEXTURE_2D, t);
                gl->glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MIN_FILTER, GL_LINEAR);
                gl->glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_MAG_FILTER, GL_LINEAR);
                gl->glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_S, GL_CLAMP_TO_EDGE);
                gl->glTexParameteri(GL_TEXTURE_2D, GL_TEXTURE_WRAP_T, GL_CLAMP_TO_EDGE);
            }
        }
        // The previous frame's images are released once the new ones replace them.
        for (EGLImageKHR &img : images_) {
            if (img != EGL_NO_IMAGE_KHR)
                destroy_image_(egl_display_, img);
            img = EGL_NO_IMAGE_KHR;
        }
        for (int i = 0; i < 2; i++) {
            const DmabufPlane &p = planes[i];
            EGLint attrs[] = {EGL_WIDTH, p.width, EGL_HEIGHT, p.height, EGL_LINUX_DRM_FOURCC_EXT, EGLint(p.fourcc),
                              EGL_DMA_BUF_PLANE0_FD_EXT, p.fd, EGL_DMA_BUF_PLANE0_OFFSET_EXT, EGLint(p.offset),
                              EGL_DMA_BUF_PLANE0_PITCH_EXT, EGLint(p.pitch),
                              EGL_DMA_BUF_PLANE0_MODIFIER_LO_EXT, EGLint(p.modifier & 0xffffffff),
                              EGL_DMA_BUF_PLANE0_MODIFIER_HI_EXT, EGLint(p.modifier >> 32), EGL_NONE};
            images_[i] = create_image_(egl_display_, EGL_NO_CONTEXT, EGL_LINUX_DMA_BUF_EXT, nullptr, attrs);
            if (images_[i] == EGL_NO_IMAGE_KHR)
                qFatal("eglCreateImageKHR failed: 0x%x", eglGetError());
            gl->glBindTexture(GL_TEXTURE_2D, gl_tex_[i]);
            target_texture_(GL_TEXTURE_2D, images_[i]);
        }
        gl->glBindTexture(GL_TEXTURE_2D, 0);
        const QSize size(f->width, f->height);
        if (size != size_ || !imported_) {
            y_.reset(rhi()->newTexture(QRhiTexture::R8, size));
            y_->createFrom({quint64(gl_tex_[0]), 0});
            uv_.reset(rhi()->newTexture(QRhiTexture::RG8, QSize(f->width / 2, f->height / 2)));
            uv_->createFrom({quint64(gl_tex_[1]), 0});
            bind(srb_.get(), y_.get(), uv_.get());
            size_ = size;
            imported_ = true;
        }
    }

    EGLDisplay egl_display_ = EGL_NO_DISPLAY;
    PFNEGLCREATEIMAGEKHRPROC create_image_ = nullptr;
    PFNEGLDESTROYIMAGEKHRPROC destroy_image_ = nullptr;
    ImageTargetTexture target_texture_ = nullptr;
    unsigned gl_tex_[2] = {0, 0};
    EGLImageKHR images_[2] = {EGL_NO_IMAGE_KHR, EGL_NO_IMAGE_KHR};
    bool imported_ = false;

    VideoItem *item_ = nullptr;
    AVFrame *frame_ = nullptr;
    AVFrame *next_ = nullptr;
    int64_t next_handed_ = 0;
    struct Retired { AVFrame *frame; uint64_t last_use; };
    std::deque<Retired> retired_; // replaced frames the GPU may still be reading
    uint64_t tick_ = 0;           // renders so far
    VulkanImport::Surface *surface_ = nullptr;
    QSize size_;
    QRhiRenderPassDescriptor *rp_ = nullptr;
    std::unique_ptr<QRhiSampler> sampler_;
    std::unique_ptr<QRhiBuffer> ubuf_;
    std::unique_ptr<QRhiTexture> y_, uv_;
    std::unique_ptr<QRhiShaderResourceBindings> srb_;
    std::unique_ptr<QRhiGraphicsPipeline> pipeline_;
    std::unique_ptr<VulkanImport> vulkan_;
};

QVariantMap summarise(Stats &s, QString *line)
{
    std::lock_guard g(s.lock);
    QVariantMap m;
    m["decoded"] = qulonglong(s.decoded);
    m["shown"] = qulonglong(s.shown);
    m["dropped"] = qulonglong(s.dropped);
    m["imported_surfaces"] = qulonglong(s.imported);
    m["decode_p50"] = s.decode.pct(50);
    m["decode_p95"] = s.decode.pct(95);
    m["render_cpu_p50"] = s.render_cpu.pct(50);
    m["render_cpu_p95"] = s.render_cpu.pct(95);
    m["gpu_p50"] = s.gpu.pct(50);
    m["gpu_p95"] = s.gpu.pct(95);
    m["handoff_to_swap_p50"] = s.handoff_to_swap.pct(50);
    m["handoff_to_swap_p95"] = s.handoff_to_swap.pct(95);
    m["swap_interval_p50"] = s.swap_interval.pct(50);
    m["swap_interval_p99"] = s.swap_interval.pct(99);
    m["swap_interval_max"] = s.swap_interval.max();
    *line = QString::asprintf("decode %.2f ms · upload+draw %.2f ms · GPU %.2f ms · to screen %.1f ms · "
                              "shown %llu · dropped %llu",
                              s.decode.pct(50), s.render_cpu.pct(50), s.gpu.pct(50), s.handoff_to_swap.pct(50),
                              (unsigned long long)s.shown, (unsigned long long)s.dropped);
    return m;
}

} // namespace

VideoItem::VideoItem()
{
    connect(&timer_, &QTimer::timeout, this, &VideoItem::refresh);
    timer_.start(500);
}

VideoItem::~VideoItem()
{
    if (decoder_)
        decoder_->stop();
}

void VideoItem::setSource(const QString &s)
{
    if (s == source_)
        return;
    source_ = s;
    emit sourceChanged();
    if (decoder_)
        decoder_->stop();
    const bool software = qEnvironmentVariableIsSet("XV_SPIKE_SOFTWARE");
    const bool zero_copy = qEnvironmentVariableIsSet("XV_SPIKE_ZEROCOPY");
    decoder_ = std::make_unique<Decoder>(s.toStdString(), !software, zero_copy, &stats, [this](AVFrame *f) {
        mailbox.put(f, stats);
        QMetaObject::invokeMethod(this, &QQuickItem::update, Qt::QueuedConnection);
    });
    const std::string err = decoder_->start();
    error_ = QString::fromStdString(err);
    description_ = QString::fromStdString(decoder_->description());
    emit errorChanged();
    emit descriptionChanged();
}

QQuickRhiItemRenderer *VideoItem::createRenderer()
{
    return new VideoRenderer;
}

void VideoItem::itemChange(ItemChange change, const ItemChangeData &data)
{
    QQuickRhiItem::itemChange(change, data);
    if (change != ItemSceneChange)
        return;
    disconnect(swapped_);
    if (!data.window)
        return;
    // frameSwapped comes from the render thread, right after the swap chain's present.
    swapped_ = connect(
        data.window, &QQuickWindow::frameSwapped, this,
        [this] {
            const int64_t t = now_ns();
            std::lock_guard g(stats.lock);
            if (stats.last_swap)
                stats.swap_interval.add(double(t - stats.last_swap) / 1e6);
            stats.last_swap = t;
            if (stats.pending_handoff) {
                stats.handoff_to_swap.add(double(t - stats.pending_handoff) / 1e6);
                stats.pending_handoff = 0;
                stats.shown++;
            }
        },
        Qt::DirectConnection);
}

void VideoItem::refresh()
{
    numbers_ = summarise(stats, &summary_);
    emit summaryChanged();
}
