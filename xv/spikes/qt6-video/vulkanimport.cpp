#include "vulkanimport.h"
#include "dmabuf.h"

#include <QVulkanDeviceFunctions>
#include <QVulkanFunctions>
#include <fcntl.h>
#include <sys/stat.h>
#include <unistd.h>

namespace {

void check(VkResult r, const char *what)
{
    if (r != VK_SUCCESS)
        qFatal("%s failed: VkResult %d", what, int(r));
}

// Every dmabuf has its own inode, and an imported one stays open, so the number is not reused.
ino_t inode_of(int fd)
{
    struct stat st;
    if (fstat(fd, &st) != 0)
        qFatal("fstat on a dmabuf failed");
    return st.st_ino;
}

} // namespace

QByteArrayList VulkanImport::deviceExtensions()
{
    return {VK_KHR_EXTERNAL_MEMORY_FD_EXTENSION_NAME, VK_EXT_EXTERNAL_MEMORY_DMA_BUF_EXTENSION_NAME,
            VK_EXT_IMAGE_DRM_FORMAT_MODIFIER_EXTENSION_NAME, VK_EXT_QUEUE_FAMILY_FOREIGN_EXTENSION_NAME};
}

VulkanImport::VulkanImport(QRhi *rhi) : rhi_(rhi)
{
    auto *h = static_cast<const QRhiVulkanNativeHandles *>(rhi->nativeHandles());
    physical_ = h->physDev;
    device_ = h->dev;
    queue_family_ = h->gfxQueueFamilyIdx;
    instance_f_ = h->inst->functions();
    f_ = h->inst->deviceFunctions(device_);
    memory_fd_properties_ = reinterpret_cast<PFN_vkGetMemoryFdPropertiesKHR>(
        instance_f_->vkGetDeviceProcAddr(device_, "vkGetMemoryFdPropertiesKHR"));
    format_properties_ = reinterpret_cast<PFN_vkGetPhysicalDeviceFormatProperties2>(
        h->inst->getInstanceProcAddr("vkGetPhysicalDeviceFormatProperties2"));
    if (!memory_fd_properties_ || !format_properties_)
        qFatal("this Vulkan device cannot import dmabufs");
}

VulkanImport::~VulkanImport()
{
    clear();
}

void VulkanImport::clear()
{
    if (surfaces_.empty())
        return;
    f_->vkDeviceWaitIdle(device_);
    for (auto &s : surfaces_) {
        s->bindings.reset();
        for (int i = 0; i < 2; i++) {
            s->texture[i].reset();
            f_->vkDestroyImage(device_, s->image[i], nullptr);
            f_->vkFreeMemory(device_, s->memory[i], nullptr);
        }
    }
    surfaces_.clear();
}

VulkanImport::Surface *VulkanImport::surface(const AVFrame *frame)
{
    const std::array<DmabufPlane, 2> planes = dmabuf_planes(frame);
    const QSize size(frame->width, frame->height);
    // A new stream size means a new decoder pool. The cap only guards against a decoder that
    // allocates a new surface for every frame.
    if (size != size_ || surfaces_.size() >= 64) {
        clear();
        size_ = size;
    }
    const ino_t inode[2] = {inode_of(planes[0].fd), inode_of(planes[1].fd)};
    for (auto &s : surfaces_) {
        if (s->inode[0] == inode[0] && s->inode[1] == inode[1])
            return s.get();
    }
    auto s = std::make_unique<Surface>();
    for (int i = 0; i < 2; i++) {
        s->inode[i] = inode[i];
        import(planes[i], &s->image[i], &s->memory[i]);
        s->texture[i].reset(rhi_->newTexture(i == 0 ? QRhiTexture::R8 : QRhiTexture::RG8,
                                             QSize(planes[i].width, planes[i].height)));
        // acquire() puts the image in this layout before QRhi samples it.
        if (!s->texture[i]->createFrom({quint64(s->image[i]), VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL}))
            qFatal("QRhi refused the imported image");
    }
    surfaces_.push_back(std::move(s));
    return surfaces_.back().get();
}

void VulkanImport::import(const DmabufPlane &p, VkImage *image, VkDeviceMemory *memory)
{
    const VkFormat format = p.fourcc == DRM_FORMAT_R8 ? VK_FORMAT_R8_UNORM : VK_FORMAT_R8G8_UNORM;

    // The driver must be able to sample this format with the decoder's tiling, in one plane.
    VkDrmFormatModifierPropertiesListEXT list{};
    list.sType = VK_STRUCTURE_TYPE_DRM_FORMAT_MODIFIER_PROPERTIES_LIST_EXT;
    VkFormatProperties2 props{};
    props.sType = VK_STRUCTURE_TYPE_FORMAT_PROPERTIES_2;
    props.pNext = &list;
    format_properties_(physical_, format, &props);
    std::vector<VkDrmFormatModifierPropertiesEXT> modifiers(list.drmFormatModifierCount);
    list.pDrmFormatModifierProperties = modifiers.data();
    format_properties_(physical_, format, &props);
    bool usable = false;
    for (const auto &m : modifiers) {
        usable |= m.drmFormatModifier == p.modifier && m.drmFormatModifierPlaneCount == 1
                  && (m.drmFormatModifierTilingFeatures & VK_FORMAT_FEATURE_SAMPLED_IMAGE_BIT);
    }
    if (!usable)
        qFatal("Vulkan cannot sample format %d with modifier 0x%llx", int(format), (unsigned long long)p.modifier);

    VkSubresourceLayout layout{};
    layout.offset = VkDeviceSize(p.offset);
    layout.rowPitch = VkDeviceSize(p.pitch);
    VkImageDrmFormatModifierExplicitCreateInfoEXT modifier{};
    modifier.sType = VK_STRUCTURE_TYPE_IMAGE_DRM_FORMAT_MODIFIER_EXPLICIT_CREATE_INFO_EXT;
    modifier.drmFormatModifier = p.modifier;
    modifier.drmFormatModifierPlaneCount = 1;
    modifier.pPlaneLayouts = &layout;
    VkExternalMemoryImageCreateInfo external{};
    external.sType = VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_IMAGE_CREATE_INFO;
    external.pNext = &modifier;
    external.handleTypes = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
    VkImageCreateInfo info{};
    info.sType = VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO;
    info.pNext = &external;
    info.imageType = VK_IMAGE_TYPE_2D;
    info.format = format;
    info.extent = {uint32_t(p.width), uint32_t(p.height), 1};
    info.mipLevels = 1;
    info.arrayLayers = 1;
    info.samples = VK_SAMPLE_COUNT_1_BIT;
    info.tiling = VK_IMAGE_TILING_DRM_FORMAT_MODIFIER_EXT;
    info.usage = VK_IMAGE_USAGE_SAMPLED_BIT;
    info.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    info.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    check(f_->vkCreateImage(device_, &info, nullptr, image), "vkCreateImage");

    // A successful import takes over the file descriptor, so give it a duplicate.
    const int fd = fcntl(p.fd, F_DUPFD_CLOEXEC, 0);
    if (fd < 0)
        qFatal("could not duplicate a dmabuf");
    VkMemoryFdPropertiesKHR fd_props{};
    fd_props.sType = VK_STRUCTURE_TYPE_MEMORY_FD_PROPERTIES_KHR;
    check(memory_fd_properties_(device_, VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT, fd, &fd_props),
          "vkGetMemoryFdPropertiesKHR");
    VkMemoryRequirements need;
    f_->vkGetImageMemoryRequirements(device_, *image, &need);
    const uint32_t types = need.memoryTypeBits & fd_props.memoryTypeBits;
    if (!types)
        qFatal("no memory type fits both the image and the dmabuf");
    VkMemoryDedicatedAllocateInfo dedicated{};
    dedicated.sType = VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO;
    dedicated.image = *image;
    VkImportMemoryFdInfoKHR import{};
    import.sType = VK_STRUCTURE_TYPE_IMPORT_MEMORY_FD_INFO_KHR;
    import.pNext = &dedicated;
    import.handleType = VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT;
    import.fd = fd;
    VkMemoryAllocateInfo allocate{};
    allocate.sType = VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO;
    allocate.pNext = &import;
    allocate.allocationSize = need.size;
    allocate.memoryTypeIndex = uint32_t(__builtin_ctz(types));
    check(f_->vkAllocateMemory(device_, &allocate, nullptr, memory), "importing the dmabuf (vkAllocateMemory)");
    check(f_->vkBindImageMemory(device_, *image, *memory, 0), "vkBindImageMemory");
}

// The decoder has finished with the frame before we see it: FFmpeg waits for the surface
// (vaSyncSurface) when it exports it. So these only move ownership and layout.
void VulkanImport::barrier(QRhiCommandBuffer *cb, const Surface &s, bool acquire)
{
    VkImageMemoryBarrier b[2] = {};
    for (int i = 0; i < 2; i++) {
        b[i].sType = VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER;
        b[i].srcAccessMask = acquire ? 0 : VK_ACCESS_SHADER_READ_BIT;
        b[i].dstAccessMask = acquire ? VK_ACCESS_SHADER_READ_BIT : 0;
        b[i].oldLayout = acquire ? VK_IMAGE_LAYOUT_GENERAL : VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
        b[i].newLayout = acquire ? VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL : VK_IMAGE_LAYOUT_GENERAL;
        b[i].srcQueueFamilyIndex = acquire ? VK_QUEUE_FAMILY_FOREIGN_EXT : queue_family_;
        b[i].dstQueueFamilyIndex = acquire ? queue_family_ : VK_QUEUE_FAMILY_FOREIGN_EXT;
        b[i].image = s.image[i];
        b[i].subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
    }
    cb->beginExternal();
    auto *h = static_cast<const QRhiVulkanCommandBufferNativeHandles *>(cb->nativeHandles());
    f_->vkCmdPipelineBarrier(h->commandBuffer,
                             acquire ? VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT : VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT,
                             acquire ? VK_PIPELINE_STAGE_FRAGMENT_SHADER_BIT : VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT,
                             0, 0, nullptr, 0, nullptr, 2, b);
    cb->endExternal();
}
