#include "decoder.h"
#include "stats.h"

extern "C" {
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/hwcontext.h>
#include <libavutil/pixdesc.h>
}

#include <cstdlib>
#include <thread>

namespace {

AVPixelFormat pick_vaapi(AVCodecContext *, const AVPixelFormat *formats)
{
    for (const AVPixelFormat *p = formats; *p != AV_PIX_FMT_NONE; ++p) {
        if (*p == AV_PIX_FMT_VAAPI)
            return *p;
    }
    return formats[0];
}

std::string error_text(int code)
{
    char buf[AV_ERROR_MAX_STRING_SIZE] = {};
    av_strerror(code, buf, sizeof buf);
    return buf;
}

} // namespace

Decoder::Decoder(std::string path, bool hardware, bool zero_copy, Stats *stats,
                 std::function<void(AVFrame *)> deliver)
    : path_(std::move(path)), hardware_(hardware || zero_copy), zero_copy_(zero_copy), stats_(stats),
      deliver_(std::move(deliver))
{
}

Decoder::~Decoder()
{
    stop();
    avcodec_free_context(&codec_);
    avformat_close_input(&format_);
    av_buffer_unref(&device_);
}

std::string Decoder::start()
{
    int r = avformat_open_input(&format_, path_.c_str(), nullptr, nullptr);
    if (r < 0)
        return "open " + path_ + ": " + error_text(r);
    if ((r = avformat_find_stream_info(format_, nullptr)) < 0)
        return "stream info: " + error_text(r);
    const AVCodec *codec = nullptr;
    stream_ = av_find_best_stream(format_, AVMEDIA_TYPE_VIDEO, -1, -1, &codec, 0);
    if (stream_ < 0)
        return "no video stream";
    codec_ = avcodec_alloc_context3(codec);
    avcodec_parameters_to_context(codec_, format_->streams[stream_]->codecpar);
    // Like xv-viewer: no frame threading, so each frame leaves the decoder as soon as it is ready.
    codec_->thread_count = 1;
    codec_->flags |= AV_CODEC_FLAG_LOW_DELAY;
    if (hardware_) {
        const char *node = std::getenv("XV_SPIKE_RENDER_NODE");
        r = av_hwdevice_ctx_create(&device_, AV_HWDEVICE_TYPE_VAAPI, node ? node : "/dev/dri/renderD128",
                                   nullptr, 0);
        if (r < 0)
            return "VA-API device: " + error_text(r);
        codec_->hw_device_ctx = av_buffer_ref(device_);
        codec_->get_format = pick_vaapi;
        // Surfaces held outside the decoder on the zero-copy path: one waiting, one on screen
        // and those the GPU has not finished with (videoitem.cpp).
        if (zero_copy_)
            codec_->extra_hw_frames = 8;
    }
    if ((r = avcodec_open2(codec_, codec, nullptr)) < 0)
        return "open decoder: " + error_text(r);
    const AVStream *s = format_->streams[stream_];
    char text[160];
    std::snprintf(text, sizeof text, "%s %d×%d %.0f fps, %s", codec->id == AV_CODEC_ID_H264 ? "H.264" : codec->name,
                  codec_->width, codec_->height, av_q2d(s->avg_frame_rate),
                  zero_copy_ ? "VA-API, zero-copy" : hardware_ ? "VA-API" : "software");
    description_ = text;
    thread_ = std::thread([this] { run(); });
    return {};
}

void Decoder::stop()
{
    stop_ = true;
    if (thread_.joinable())
        thread_.join();
}

void Decoder::run()
{
    const AVStream *s = format_->streams[stream_];
    const double tb = av_q2d(s->time_base);
    AVPacket *packet = av_packet_alloc();
    AVFrame *frame = av_frame_alloc();
    int64_t start = now_ns();
    int64_t first_pts = AV_NOPTS_VALUE;
    double loop_offset = 0; // seconds added for each pass through the clip
    double last_pts_s = 0;

    while (!stop_) {
        int r = av_read_frame(format_, packet);
        if (r == AVERROR_EOF) {
            // Loop the clip and keep the clock running, like a stream that never ends.
            av_seek_frame(format_, stream_, 0, AVSEEK_FLAG_BACKWARD);
            avcodec_flush_buffers(codec_);
            loop_offset = last_pts_s + 1.0 / av_q2d(s->avg_frame_rate);
            first_pts = AV_NOPTS_VALUE;
            continue;
        }
        if (r < 0)
            break;
        if (packet->stream_index != stream_) {
            av_packet_unref(packet);
            continue;
        }
        int64_t t0 = now_ns();
        avcodec_send_packet(codec_, packet);
        av_packet_unref(packet);
        while (!stop_ && avcodec_receive_frame(codec_, frame) == 0) {
            AVFrame *out = av_frame_alloc();
            if (frame->format == AV_PIX_FMT_VAAPI && zero_copy_) {
                // Export the decoded surface as dmabufs; FFmpeg waits for the decoder first.
                out->format = AV_PIX_FMT_DRM_PRIME;
                if (av_hwframe_map(out, frame, AV_HWFRAME_MAP_READ) < 0) {
                    av_frame_free(&out);
                    av_frame_unref(frame);
                    continue;
                }
                av_frame_copy_props(out, frame);
            } else if (frame->format == AV_PIX_FMT_VAAPI) {
                out->format = AV_PIX_FMT_NV12;
                if (av_hwframe_transfer_data(out, frame, 0) < 0) {
                    av_frame_free(&out);
                    av_frame_unref(frame);
                    continue;
                }
                av_frame_copy_props(out, frame);
            } else {
                av_frame_move_ref(out, frame);
            }
            av_frame_unref(frame);
            const int64_t t1 = now_ns();

            // Pace to the clip's timestamps, as frames would arrive from a server.
            int64_t pts = out->best_effort_timestamp;
            if (first_pts == AV_NOPTS_VALUE)
                first_pts = pts;
            last_pts_s = loop_offset + double(pts - first_pts) * tb;
            const int64_t due = start + int64_t(last_pts_s * 1e9);
            const int64_t wait = due - now_ns();
            if (wait > 0)
                std::this_thread::sleep_for(std::chrono::nanoseconds(wait));
            {
                std::lock_guard g(stats_->lock);
                stats_->decode.add(double(t1 - t0) / 1e6);
                stats_->decoded++;
            }
            deliver_(out);
            t0 = now_ns();
        }
    }
    av_frame_free(&frame);
    av_packet_free(&packet);
}
