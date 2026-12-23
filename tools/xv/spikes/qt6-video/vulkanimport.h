// Decoded frames as Vulkan images on Qt's own device, without copying a pixel. Each plane's
// dmabuf is imported with VK_EXT_external_memory_dma_buf and VK_EXT_image_drm_format_modifier.
#pragma once

#include <QByteArrayList>
#include <QVulkanInstance>
#include <memory>
#include <rhi/qrhi.h>
#include <sys/types.h>
#include <vector>

struct AVFrame;
struct DmabufPlane;

class VulkanImport
{
public:
    // What Qt must enable on its device (QQuickGraphicsConfiguration::setDeviceExtensions).
    static QByteArrayList deviceExtensions();

    explicit VulkanImport(QRhi *rhi);
    ~VulkanImport();

    // One decoder surface, imported once and reused each time the decoder writes to it again.
    struct Surface {
        ino_t inode[2] = {};
        VkImage image[2] = {};
        VkDeviceMemory memory[2] = {};
        std::unique_ptr<QRhiTexture> texture[2];
        std::unique_ptr<QRhiShaderResourceBindings> bindings; // filled in by the renderer
    };
    // The surface behind `f`, importing it the first time it is seen.
    Surface *surface(const AVFrame *f);
    size_t surfaces() const { return surfaces_.size(); }

    // Take the planes from the decoder before the pass that samples them, and give them back
    // after it. Both record into `cb`, outside a render pass.
    void acquire(QRhiCommandBuffer *cb, const Surface &s) { barrier(cb, s, true); }
    void release(QRhiCommandBuffer *cb, const Surface &s) { barrier(cb, s, false); }

private:
    void import(const DmabufPlane &p, VkImage *image, VkDeviceMemory *memory);
    void barrier(QRhiCommandBuffer *cb, const Surface &s, bool acquire);
    void clear();

    QRhi *rhi_;
    VkPhysicalDevice physical_;
    VkDevice device_;
    uint32_t queue_family_;
    QVulkanFunctions *instance_f_;
    QVulkanDeviceFunctions *f_;
    PFN_vkGetMemoryFdPropertiesKHR memory_fd_properties_;
    PFN_vkGetPhysicalDeviceFormatProperties2 format_properties_;
    QSize size_;
    std::vector<std::unique_ptr<Surface>> surfaces_;
};
