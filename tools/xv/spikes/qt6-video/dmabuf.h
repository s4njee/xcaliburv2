// The two planes of a decoded NV12 frame, as VA-API exported them (AV_PIX_FMT_DRM_PRIME).
#pragma once

#include <array>
#include <cstddef>
#include <cstdint>
#include <drm_fourcc.h>

#include <QtLogging>

extern "C" {
#include <libavutil/frame.h>
#include <libavutil/hwcontext_drm.h>
}

struct DmabufPlane {
    uint32_t fourcc = 0; // R8 for luma, GR88 for chroma
    int width = 0, height = 0;
    int fd = -1; // owned by the frame
    size_t size = 0;
    ptrdiff_t offset = 0, pitch = 0;
    uint64_t modifier = 0;
};

// Whether the driver exported one NV12 layer or separate R8 and GR88 layers.
inline std::array<DmabufPlane, 2> dmabuf_planes(const AVFrame *f)
{
    auto *d = reinterpret_cast<const AVDRMFrameDescriptor *>(f->data[0]);
    std::array<DmabufPlane, 2> planes;
    int n = 0;
    for (int l = 0; l < d->nb_layers; l++) {
        const AVDRMLayerDescriptor &layer = d->layers[l];
        for (int p = 0; p < layer.nb_planes; p++, n++) {
            if (n >= 2)
                qFatal("expected two planes, got more");
            const bool chroma = n == 1;
            const AVDRMPlaneDescriptor &plane = layer.planes[p];
            const AVDRMObjectDescriptor &object = d->objects[plane.object_index];
            planes[n] = {chroma ? uint32_t(DRM_FORMAT_GR88) : uint32_t(DRM_FORMAT_R8),
                         chroma ? f->width / 2 : f->width,
                         chroma ? f->height / 2 : f->height,
                         object.fd, object.size, plane.offset, plane.pitch, object.format_modifier};
        }
    }
    if (n != 2)
        qFatal("expected two planes, got %d", n);
    return planes;
}
