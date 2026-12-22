// Per-frame timings shared by the decoder thread, Qt's render thread and the GUI thread.
#pragma once

#include <algorithm>
#include <chrono>
#include <cstdint>
#include <mutex>
#include <vector>

inline int64_t now_ns()
{
    return std::chrono::duration_cast<std::chrono::nanoseconds>(
               std::chrono::steady_clock::now().time_since_epoch())
        .count();
}

// A series of samples in milliseconds, summarised as percentiles.
struct Series {
    std::vector<double> ms;
    void add(double v) { ms.push_back(v); }
    double pct(double p) const
    {
        if (ms.empty())
            return 0;
        std::vector<double> s = ms;
        std::sort(s.begin(), s.end());
        size_t i = std::min(s.size() - 1, size_t(p / 100.0 * double(s.size())));
        return s[i];
    }
    double max() const { return ms.empty() ? 0 : *std::max_element(ms.begin(), ms.end()); }
};

struct Stats {
    std::mutex lock;
    // Decoder thread: decode plus the copy from the GPU decoder to main memory (as xv-viewer does).
    Series decode;
    uint64_t decoded = 0;
    // Frames replaced in the mailbox before Qt rendered them.
    uint64_t dropped = 0;
    // Render thread: the CPU time of QQuickRhiItemRenderer::render (upload and recording).
    Series render_cpu;
    // GPU time of the item's last completed frame (QRhiCommandBuffer::lastCompletedGpuTime).
    Series gpu;
    uint64_t shown = 0;
    // Decoder surfaces imported into Vulkan so far. It stops growing once the pool is known.
    uint64_t imported = 0;
    // From the moment a decoded frame was handed to Qt until the swap that first showed it.
    Series handoff_to_swap;
    // Interval between swaps of the whole window.
    Series swap_interval;
    int64_t last_swap = 0;
    // Set by the renderer when it drew a new frame, consumed at the next swap.
    int64_t pending_handoff = 0;

    void reset()
    {
        decode = {};
        render_cpu = {};
        gpu = {};
        handoff_to_swap = {};
        swap_interval = {};
        decoded = dropped = shown = 0;
    }
};
