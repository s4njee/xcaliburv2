// Decodes a clip at its own frame rate, the way xv-viewer decodes a stream: VA-API in hardware,
// then av_hwframe_transfer_data to NV12 in main memory (xv-viewer/src/decode.rs, Decoder::picture).
#pragma once

#include <atomic>
#include <functional>
#include <string>
#include <thread>

struct AVFrame;
struct AVFormatContext;
struct AVCodecContext;
struct AVBufferRef;
struct Stats;

class Decoder
{
public:
    // `deliver` takes ownership of each NV12 frame and is called on the decoder thread.
    // With `zero_copy`, frames stay on the GPU and are delivered as AV_PIX_FMT_DRM_PRIME dmabufs.
    Decoder(std::string path, bool hardware, bool zero_copy, Stats *stats, std::function<void(AVFrame *)> deliver);
    ~Decoder();
    // Opens the clip and starts decoding. Returns an error message, or an empty string.
    std::string start();
    void stop();
    // "H.264 3840×2160 60 fps, VA-API" once started.
    const std::string &description() const { return description_; }

private:
    void run();
    std::string path_;
    bool hardware_;
    bool zero_copy_;
    Stats *stats_;
    std::function<void(AVFrame *)> deliver_;
    std::thread thread_;
    std::atomic<bool> stop_{false};
    std::string description_;
    AVFormatContext *format_ = nullptr;
    AVCodecContext *codec_ = nullptr;
    AVBufferRef *device_ = nullptr;
    int stream_ = -1;
};
