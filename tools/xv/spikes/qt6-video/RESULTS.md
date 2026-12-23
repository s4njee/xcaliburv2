# Spike: the xv session window in Qt 6 (2026-12-15)

**Question.** GPUI cannot draw a video frame on Linux or Windows: its `surface()` element
takes only a macOS `CVPixelBuffer`, and its wgpu renderer skips surfaces. It also offers no
pointer lock, no way to send the desktop's shortcuts to the window, and no physical key codes
([backlog-xv.md](../../../../backlog-xv.md) §1). Can Qt 6 do all of this in one window, with
xxplorer's look?

**Answer: yes, on Linux (KDE Wayland).** Video drawn inside the Qt Quick scene, chrome
drawn over it, a zero-copy path from the hardware decoder, pointer lock with relative motion,
Alt+Tab and Super reaching the window, and evdev key codes all work. Measured below, headless and on
the real 144 Hz monitor. macOS, Windows and Rust integration were not tried.

![The spike in xxplorer's Dark theme: header bar with display, scaling and mode switches, Grab
active in blue, a stats panel over the video, and the status bar](screenshot-dark.png)

## What was built

| File | What |
|---|---|
| `videoitem.cpp` | A `QQuickRhiItem` with its own QRhi pipeline: NV12 planes as two textures, YUV → RGB in a shader (`yuv.vert`, `yuv.frag`), letterboxed to fit |
| `decoder.cpp` | FFmpeg with VA-API, paced to the clip's timestamps like a stream. Two outputs: NV12 copied to main memory (what `xv-viewer` does today) or dmabufs left on the GPU |
| `vulkanimport.cpp` | Zero-copy on Vulkan: the dmabufs become images on Qt's own device (`VK_EXT_external_memory_dma_buf`, `VK_EXT_image_drm_format_modifier`), and QRhi draws them as its own (`QRhiTexture::createFrom`). Each decoder surface is imported once and reused |
| `videoitem.cpp`, `import_gl()` | Zero-copy on OpenGL: the same through `EGL_EXT_image_dma_buf_import` |
| `waylandinput.cpp` | Pointer lock, relative motion and shortcut inhibit, on Qt's own Wayland connection with a private event queue and thread. About 200 lines |
| `Main.qml` | The session window (backlog-xv.md G4.1) in xxplorer's Dark theme: `blackbird::theme` `mkit_dark` colours, Inter and OpenMono |
| `run-nested.sh`, `ei-inject.c` | A private headless KWin, and a virtual mouse and keyboard inside it (KWin's `connectToEIS`), so no test touches the real desktop |

Build and run:

```bash
cmake -S . -B ~/.cache/xv-qt6-spike/build -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo
cmake --build ~/.cache/xv-qt6-spike/build
~/.cache/xv-qt6-spike/build/xv-qt6-spike CLIP.mp4                      # on the desktop
XV_SPIKE_ZEROCOPY=1 ~/.cache/xv-qt6-spike/build/xv-qt6-spike CLIP.mp4  # zero-copy, on Vulkan
# add QSG_RHI_BACKEND=opengl for zero-copy on OpenGL
./run-nested.sh CLIP.mp4 15 shot.png 2560x1440                          # headless, prints JSON
```

It needs Qt 6.7 or later (built against 6.12.1), FFmpeg, wayland-protocols, EGL, libdrm and the
Vulkan headers; `ei-inject` also needs libei and libsystemd. Without the `vulkan-headers` package,
clone KhronosGroup/Vulkan-Headers and pass `-DVulkan_INCLUDE_DIR=…/Vulkan-Headers/include`.

## Input (KWin 6.8.3, headless, virtual mouse and keyboard)

| Check | Grabbed | Not grabbed (control) |
|---|---|---|
| KWin confirms the pointer lock (`locked` event) | yes | — |
| KWin confirms shortcuts go to the window (inhibitor `active`) | yes | — |
| Relative motion events received, of 50 sent | 50 | 50 |
| Alt+Tab reaches the window | yes (`Alt+56`, `Alt+15`) | no: KWin kept Tab for its switcher |
| Super reaches the window | yes (`Super+125`) | yes (KWin acts on release) |
| Key codes | evdev (`nativeScanCode − 8`) | evdev |

Qt has none of this built in, but exposes the window's `wl_surface`, the seat and the pointer
(`QNativeInterface::QWaylandApplication`, `QPlatformNativeInterface`). That was enough to add
the three protocols beside Qt without patching it. GPUI exposes neither.

## Video (15 s per run, headless KWin at 60 Hz, 1600×960 window)

All runs used `systemd-run` (nice 0, not this shell's idle class). The machine was busy: four
xdis2 encodes at nice 9, load average about 51. Treat small differences as noise.

| Clip, path | Shown / dropped | Decode p50 / p95 | Qt CPU per frame p50 | GPU p50 | Decoded → swap p50 / p95 |
|---|---|---|---|---|---|
| 1080p60, Vulkan, copy | 868 / 7 | 7.1 / 10.6 ms | 0.28 ms | 0.08 ms | 4.1 / 9.5 ms |
| 1080p60, OpenGL, zero-copy | 841 / 3 | 3.9 / 5.4 ms | 0.07 ms | 0.06 ms | 3.9 / 7.1 ms |
| 4K60, Vulkan, copy | 842 / 3 | 11.4 / 15.6 ms | 0.86 ms | 0.12 ms | 6.6 / 10.2 ms |
| 4K60, OpenGL, copy | 830 / 17 | 12.0 / 16.8 ms | 0.02 ms | 2.02 ms | 14.6 / 26.1 ms |
| 4K60, OpenGL, zero-copy | 841 / 2 | 6.2 / 7.6 ms | 0.07 ms | 0.08 ms | 9.5 / 12.6 ms |
| 1440p144, OpenGL, zero-copy | 842 / 1,186 | 2.7 / 3.9 ms | 0.07 ms | 0.06 ms | 20.1 / 23.4 ms |

- **"Decode"** is decode plus, on the copy path, `av_hwframe_transfer_data` to main memory.
  An earlier 4K run on the copy path, while the encodes were busier, took 21 ms a frame and
  could not hold 60 fps. On the zero-copy path the frame never leaves the GPU.
- **"Qt CPU per frame"** is `QQuickRhiItemRenderer::render`: the upload (copy path) or the
  EGL import (zero-copy), and recording the draw.
- **"Decoded → swap"** runs from the frame reaching Qt to the swap that first showed it,
  including the wait for the next 60 Hz vsync. It ends at Qt's swap, not at the compositor's
  present.
- **1440p144** shows half its frames dropped because the virtual screen is 60 Hz; the decoder
  kept up (2,027 frames in 15 s). It needs the real 144 Hz monitor to judge.
- **Don't compare "Decoded → swap" between rows here.** A 60 fps clip on a 60 Hz screen lands at
  one point in the refresh cycle and stays there, so each run measures where it happened to
  start. An earlier version of this page read a latency cost for OpenGL into these numbers. The
  59 fps runs below show there is none.

## On the real 144 Hz monitor (2026-12-20)

The same build on freya's desktop: KWin 6.8.3, the window on DP-3 at 2560×1440, 143.93 Hz. 15 s per
run after 3 s of warm-up, through `systemd-run` (nice 0). The machine was busier than in the
headless runs: xdis2 encodes at nice 9 kept the load average at about 74.

| Clip, path | Decoded, of expected | Shown / dropped | Decode p50 / p95 | Qt CPU p50 | Decoded → swap p50 / p95 | Frame interval p50 / p99 |
|---|---|---|---|---|---|---|
| 1440p144, Vulkan, copy | 1,866 of 2,160 | 1,693 / 173 | 6.8 / 12.8 ms | 0.47 ms | 5.1 / 12.1 ms | 7.5 / 21.0 ms |
| 1440p144, OpenGL, zero-copy | 2,178 of 2,160 | 1,952 / 226 | 2.7 / 5.4 ms | 0.07 ms | 8.8 / 13.7 ms | 7.0 / 17.7 ms |
| 4K60, Vulkan, copy | 718 of 900 | 705 / 12 | 16.4 / 34.3 ms | 1.13 ms | 4.1 / 23.6 ms | 16.9 / 59.3 ms |
| 4K60, OpenGL, zero-copy | 909 of 900 | 880 / 28 | 6.6 / 11.5 ms | 0.12 ms | 5.9 / 18.1 ms | 16.1 / 37.2 ms |

- **Qt keeps 144 Hz.** The window swapped every 7.0 ms at the median on the zero-copy path, and
  Qt's own work stayed at 0.07 ms a frame. Nothing in Qt is the bottleneck.
- **The copy through main memory is.** With the copy, the decoder fell behind on both clips: 86%
  of the 1440p144 frames and 80% of the 4K60 frames were ready in time. Zero-copy decoded all of
  them, under the same load.
- **About one frame in ten was still dropped at 144 Hz** on the zero-copy path. They were
  replaced in the mailbox because two arrived within one 6.9 ms refresh: the decoder's pacing
  jitters under this load. Showing the newest frame is the intended behaviour (PF-203), but
  the drop rate should be measured again on an idle machine.
- "Decoded → swap" is one run per path, so its differences are not evidence (see the next
  section). Zero-copy on Vulkan was built after these runs and has not run on this monitor.
- The numbers end at Qt's swap. KWin's own present time was not measured.

## Zero-copy on Vulkan (2026-12-21)

**The picture is exact.** A still 1080p test pattern, played through the copy path and through
Vulkan zero-copy, gave identical pixels in the part of the window compared (the lower 40% of the
window, clear of the stats panel). OpenGL zero-copy differed by at most 2 of 255.

**Speed**, headless KWin at 60 Hz, 15 s per run, two rounds (both shown), load average 36 to 42:

| Clip | Path | Decode p50 | Qt CPU p50 | GPU p50 | Dropped |
|---|---|---|---|---|---|
| 1080p60 | Vulkan, copy | 5.2, 5.2 ms | 0.23, 0.19 ms | 0.07 ms | 4, 7 |
| 1080p60 | OpenGL, zero-copy | 3.6, 3.2 ms | 0.07, 0.05 ms | 0.05 ms | 11, 9 |
| 1080p60 | Vulkan, zero-copy | 3.4, 3.2 ms | 0.09, 0.06 ms | 0.05 ms | 29, 2 |
| 4K60 | Vulkan, copy | 11.2, 10.8 ms | 0.86, 0.73 ms | 0.12 ms | 14, 20 |
| 4K60 | OpenGL, zero-copy | 5.8, 5.8 ms | 0.07, 0.08 ms | 0.05 ms | 16, 9 |
| 4K60 | Vulkan, zero-copy | 5.6, 5.7 ms | 0.05, 0.07 ms | 0.06 ms | 7, 13 |
| 1440p144 | Vulkan, copy | 3.8, 4.7 ms | 0.27, 0.31 ms | 0.08 ms | — |
| 1440p144 | OpenGL, zero-copy | 2.3, 2.4 ms | 0.04, 0.06 ms | 0.05 ms | — |
| 1440p144 | Vulkan, zero-copy | 2.5, 2.4 ms | 0.06, 0.08 ms | 0.05 ms | — |

**Latency**, the 4K clip retimed to 59 fps so that it drifts through the whole refresh cycle,
three rounds:

| Path | Decoded → swap p50 | p95 | Dropped |
|---|---|---|---|
| Vulkan, copy | 4.1, 6.5, 11.4 ms | 15.6, 24.6, 27.4 ms | 11, 69, 88 |
| OpenGL, zero-copy | 3.6, 5.5, 6.9 ms | 17.8, 14.1, 16.0 ms | 18, 10, 16 |
| Vulkan, zero-copy | 6.3, 5.6, 3.8 ms | 16.0, 15.3, 13.1 ms | 31, 12, 25 |

- **Vulkan and OpenGL zero-copy perform the same**, within the spread between rounds. Either
  halves the time to get a 4K frame ready and cuts Qt's work to under 0.1 ms.
- **Vulkan is still the one to keep:** it is Qt's backend for the rest of the app here, its picture
  matches the copy path exactly, and the import is on a device the app can share with other
  Vulkan code.
- **Imports are cheap.** The decoder cycled through 5 or 6 surfaces, each imported once.
- **Frames stay valid while the GPU reads them.** Both zero-copy paths now keep a replaced frame
  until Qt's frames in flight have finished, so the decoder cannot write over it.
- Not checked with Vulkan's validation layers, which are not installed here.

## Conclusions

1. **Qt 6 removes the reason GPUI was ruled out for the session window.** Video in the scene,
   chrome over it, and remote-desktop input all work, with no patch to Qt.
2. **Zero-copy pays off at 4K**: decode time halves and Qt's own work falls to 0.07 ms a
   frame. It is the same gain backlog-performance.md expects from PF-201 in `xv-viewer`.
3. **Zero-copy works on Vulkan through Qt's public hooks**
   (`QQuickGraphicsConfiguration::setDeviceExtensions` for the dmabuf extensions, then
   `QRhiTexture::createFrom` with a `VkImage`), in about 200 lines. It is as fast as OpenGL, not
   faster.
4. **xxplorer's Dark theme carries over** from `blackbird`'s tokens and fonts as plain QML.
   The widgets themselves would be written again in QML; no GPUI code is shared.

## Not done

- On the real monitor: zero-copy on Vulkan, tearing in play mode, the compositor's present time,
  and a run on an idle machine.
- Zero-copy on Vulkan with the validation layers on, and on Intel or NVIDIA graphics.
- An A/B against `xv-viewer` on the same clip with PF-001's timing.
- Rust: how `xv-viewer`'s session code would sit under a Qt app (cxx-qt, or a C interface to
  a Rust library). The spike decodes with FFmpeg from C++.
- macOS (Metal, `CVPixelBuffer` into QRhi) and Windows (D3D11).
- Fractional scaling, HDR, multiple windows, accessibility.
