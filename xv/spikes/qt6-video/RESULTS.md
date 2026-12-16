# Spike: the xv session window in Qt 6 (2026-12-15)

**Question.** GPUI cannot draw a video frame on Linux or Windows: its `surface()` element
takes only a macOS `CVPixelBuffer`, and its wgpu renderer skips surfaces. It also offers no
pointer lock, no way to send the desktop's shortcuts to the window, and no physical key codes
([backlog-xv.md](../../../backlog-xv.md) §1). Can Qt 6 do all of this in one window, with
xxplorer's look?

**Answer: yes, on Linux (KDE Wayland).** Video drawn inside the Qt Quick scene, chrome
drawn over it, a zero-copy path from the hardware decoder, pointer lock with relative motion,
Alt+Tab and Super reaching the window, and evdev key codes all work. Measured below. macOS,
Windows, the real 144 Hz monitor and Rust integration were not tried.

![The spike in xxplorer's Dark theme: header bar with display, scaling and mode switches, Grab
active in blue, a stats panel over the video, and the status bar](screenshot-dark.png)

## What was built

| File | What |
|---|---|
| `videoitem.cpp` | A `QQuickRhiItem` with its own QRhi pipeline: NV12 planes as two textures, YUV → RGB in a shader (`yuv.vert`, `yuv.frag`), letterboxed to fit |
| `decoder.cpp` | FFmpeg with VA-API, paced to the clip's timestamps like a stream. Two outputs: NV12 copied to main memory (what `xv-viewer` does today) or dmabufs left on the GPU |
| `videoitem.cpp`, `import()` | Zero-copy: the dmabufs become GL textures through `EGL_EXT_image_dma_buf_import`, and QRhi draws them as its own (`QRhiTexture::createFrom`) |
| `waylandinput.cpp` | Pointer lock, relative motion and shortcut inhibit, on Qt's own Wayland connection with a private event queue and thread. About 200 lines |
| `Main.qml` | The session window (backlog-xv.md G4.1) in xxplorer's Dark theme: `blackbird::theme` `mkit_dark` colours, Inter and OpenMono |
| `run-nested.sh`, `ei-inject.c` | A private headless KWin, and a virtual mouse and keyboard inside it (KWin's `connectToEIS`), so no test touches the real desktop |

Build and run:

```bash
cmake -S . -B ~/.cache/xv-qt6-spike/build -G Ninja -DCMAKE_BUILD_TYPE=RelWithDebInfo
cmake --build ~/.cache/xv-qt6-spike/build
~/.cache/xv-qt6-spike/build/xv-qt6-spike CLIP.mp4                      # on the desktop
XV_SPIKE_ZEROCOPY=1 ~/.cache/xv-qt6-spike/build/xv-qt6-spike CLIP.mp4  # zero-copy
./run-nested.sh CLIP.mp4 15 shot.png 2560x1440                          # headless, prints JSON
```

It needs Qt 6.7 or later (built against 6.12.1), FFmpeg, wayland-protocols, EGL and libdrm;
`ei-inject` also needs libei and libsystemd.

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
- **OpenGL waits longer than Vulkan** for the swap (14.6 against 6.6 ms on the same copy
  path), so the zero-copy path's latency is held back by the backend, not by the import.

## Conclusions

1. **Qt 6 removes the reason GPUI was ruled out for the session window.** Video in the scene,
   chrome over it, and remote-desktop input all work, with no patch to Qt.
2. **Zero-copy pays off at 4K**: decode time halves and Qt's own work falls to 0.07 ms a
   frame. It is the same gain backlog-performance.md expects from PF-201 in `xv-viewer`.
3. **The best path is zero-copy on Vulkan**, which this spike did not build: OpenGL's swap
   adds about 8 ms here. Qt can do it (`QQuickGraphicsConfiguration::setDeviceExtensions`
   for the dmabuf extensions, then `QRhiTexture::createFrom` with a `VkImage`), but this
   machine has no Vulkan headers installed (`vulkan-headers`).
4. **xxplorer's Dark theme carries over** from `blackbird`'s tokens and fonts as plain QML.
   The widgets themselves would be written again in QML; no GPUI code is shared.

## Not done

- The real 144 Hz monitor: pacing, tearing in play mode, and the compositor's present time.
- Zero-copy on Vulkan, and keeping the decoder from reusing a surface while it is on screen
  (the spike frees the previous frame as soon as the next is imported).
- An A/B against `xv-viewer` on the same clip with PF-001's timing.
- Rust: how `xv-viewer`'s session code would sit under a Qt app (cxx-qt, or a C interface to
  a Rust library). The spike decodes with FFmpeg from C++.
- macOS (Metal, `CVPixelBuffer` into QRhi) and Windows (D3D11).
- Fractional scaling, HDR, multiple windows, accessibility.
