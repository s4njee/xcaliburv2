# xv backlog: performance and latency

[plan.md](plan.md) makes xv work and [backlog.md](backlog.md) makes it a daily driver. This backlog
is only about making it fast: lower latency from the server's screen to the viewer's glass, smoother
frames, less CPU and power, and more quality per bit.

**The bar:**

| Measure | Wired LAN | Wi-Fi |
|---|---|---|
| Capture to present, p50 / p95 | under 16 / 25 ms at 60 fps | under 25 / 45 ms |
| Input to visible change (glass to glass) | under 30 ms | under 50 ms |
| Frames shown at 60 fps during motion | 60, no gap over 34 ms | 59+, no gap over 50 ms |
| Server CPU, 1080p60 with hardware encode | under 10% of one core | same |
| Viewer CPU, 1080p60 with hardware decode | under 10% of one core | same |
| Idle desktop bandwidth | under 50 kbit/s | same |

How to read it:
- **Measure** comes first: most items below are guesses until xv can show where each millisecond
  goes. Nothing is tuned without a before and after number from the PF-0xx tools.
- Each item has an ID (`PF-NNN`), a user story, why (with what was measured, or "not measured"),
  and when it is done. An item that turns out not to help is closed with its numbers, not kept.
- Items in backlog.md or plan.md that are about performance are referenced, not repeated.

---

## What we know so far (M1 and M2, 2026-12-09)

| Run | Result | What it suggests |
|---|---|---|
| KDE views itself, loopback, VA-API encode and decode | 1080p60, 2,410 frames in 40 s, 0 decode errors | The pipeline keeps up; its latency was never measured |
| KDE views the Mac, Wi-Fi | VA-API decode 4.6–5.4 ms per frame, including the copy back to system memory | The copy back may be a large part of decode time (PF-201) |
| KDE views the Mac, Wi-Fi | Frames: 422 decoded, 418 shown. Longest gap between frames: 427 ms | Gaps come from the server sending nothing on a still screen, or from stalls; not yet known which (PF-004) |
| KDE views the Mac, Wi-Fi | Round trip 8.5–56 ms within one run; one-way latency 31.5 ms against a 20 ms round trip | Wi-Fi jitter is large; the one-way figure looks inconsistent with the round trip (PF-003) |
| Mac server, still screen | About 6 fps; 72 keyframes in 40 s, about 2 Mbit/s | Fixed: keyframes only on request. Now 11 keyframes and 0.17 Mbit/s |
| Mac viewer renderer | Metal surface in Fifo present mode | Fifo can add up to a frame of latency (PF-202) |
| Mac server pipeline | ScreenCaptureKit queue depth 3, VideoToolbox MaxFrameDelayCount 2 | Both allow frames to wait (PF-101, PF-102) |
| Mac server, 3456×2234 display | Streamed at 1670×1080, scaled during capture | Scaling cost and sharpness not measured (PF-302) |
| Audio from the Mac, Wi-Fi | 207 underruns in 45 s, 328 in 40 s; the output restarted once per run | Too many for jitter alone at a 20 ms round trip (PF-401) |

Not measured at all yet: encode time, capture-to-present percentiles, glass-to-glass latency, CPU
and GPU use on either end, power on the MacBook.

---

## Measure

### PF-001 · Every stage of every frame is timed
As a developer, I can see how long each frame spent in capture, encode, send, network, receive,
decode, upload and present.
- **Why:** without this every item below is a guess. client-core already keeps capture-to-complete,
  decode, queue-to-present and capture-to-present percentiles; xv prints only averages.
- **Done when:** the server records capture-to-encoded per frame and sends it with the frame; the
  viewer adds receive, decode, upload, queue and present times; Ctrl+Alt+Shift+S and `--stats-json`
  show p50, p95 and p99 per stage over the last 10 s; the stages add up to capture-to-present within
  1 ms.

- **Status (2026-12-11) · Viewer stages verified.** The stats shortcut and `--stats-json`
  report ten-second percentiles for receive-to-decode, decode, the render queue, upload and
  presentation submission. In a four-second KDE loopback window on freya, 239 frames
  had a receive-to-submit p50 / p95 / p99 of 4.82 / 7.70 / 9.59 ms. The viewer tests verify
  that local intervals sum to each frame's total and that old samples expire. Host capture,
  encode and send timestamps still need a compatible Streetlight transport, and the renderer
  measures submission to the surface. Compositor presentation and scanout remain open.

### PF-002 · Repeatable scenarios and a bench command
As a developer, I can run the same workload twice and compare.
- **Why:** a still desktop sends 6 fps and a moving one 50, so numbers mean nothing without a fixed
  workload.
- **Done when:** a hidden `xv bench` (or a test helper) drives scenarios on the server: still desktop,
  scrolling code, a full-screen 60 fps video, a dragged window, typing. Each run writes one JSON with
  the PF-001 percentiles, fps, frame gaps, bitrate, CPU and GPU use for both ends; a small script
  compares two runs and flags any measure that got more than 10% worse.

- **Status (2026-12-11) · Synthetic workloads verified.** `xv bench` now runs `still`,
  `scroll`, `video`, `drag` and `typing` over loopback. On freya, the three-second runs
  decoded 18 frames for still and 180 each for the four moving workloads with zero errors.
  Moving workloads used 0.066–2.702 Mbit/s of H.264 payload and 10.83–33.00% of one CPU core
  across the combined process. The comparison script flagged a controlled 20% regression,
  rejected mismatched scenarios and detected timing variation in a repeated scroll run.
  The fixture measures capture-to-encode and decode, and runs both peers in software in
  one process. Separate host and viewer CPU/GPU figures and the remaining PF-001 stages
  need a real desktop workload run.

### PF-003 · Clocks the two machines agree on
As a developer, one-way latency figures are trustworthy.
- **Why:** the Mac-to-KDE run reported 31.5 ms one-way against a 20 ms round trip, which cannot both
  be right.
- **Done when:** the clock offset estimate (client-core `host_to_local_us`) is checked against a
  loopback run where both clocks are the same; its error is reported with the stats; one-way figures
  are hidden when the error is larger than 2 ms.

- **Status (2026-12-11) · Loopback verified with the local Streetlight checkout.** The
  client now uses the host's monotonic clock source on Linux and keeps a recent low-uncertainty
  ping estimate. `--stats-json` reports the offset, its age and the uncertainty bound. The
  one-way field is omitted above 2 ms or without a recent sample. The software input bench
  measured a 3 µs reference error with a 193 µs bound. In a separate-process KDE loopback,
  the 183 µs offset was within the 227 µs bound. Streetlight's clock tests passed. The
  checked-in Streetlight revision still needs the clock change.

### PF-004 · Explain every frame gap
As a developer, every gap over 50 ms between shown frames has a named cause.
- **Why:** the longest gap was 427 ms; on a still screen that is expected, during motion it is a stall.
- **Done when:** the server marks frames sent because the screen changed, as refreshes or as
  keyframes; the viewer logs gaps over 50 ms with the cause: no change on the server, server stall
  (capture, encode), network loss, waiting for a keyframe, decode or present stall.

- **Status (2026-12-11) · Refresh tagging and viewer diagnostics verified.** The local
  Streetlight checkout carries capture and refresh flags alongside the existing keyframe flag.
  The viewer logs gaps over 50 ms and keeps the last ten seconds in `--stats-json`.
  Loopback correctly identified all 18 still frames as refreshes and all 180 moving frames
  as fresh captures. Viewer tests cover observed still-screen, loss, keyframe recovery,
  decode and present causes. Gaps with insufficient evidence remain unattributed.
  Separating capture and encode stalls still needs host timing, and the macOS tagging
  path has yet to run on a Mac.

### PF-005 · Glass-to-glass latency
As a developer, I can measure from a key press on the viewer to the change appearing in the window.
- **Why:** this is the number a user feels, and it includes input, which PF-001 does not.
- **Done when:** a test mode sends an input event, the server flips a small marker on screen on
  receipt, and the viewer detects it in the decoded frame; a camera-free figure in ms is printed;
  optionally checked once against a phone slow-motion recording.

- **Status (2026-12-11) · Decoded-marker test verified.** `xv bench input --seconds 10`
  sent 158 inputs that changed the server's test picture, and the viewer detected all 158
  markers. On freya, the key probe measured 6.71 ms p50 and 14.30 ms p95 across 40 samples.
  The viewer decoded 1,180 frames without errors in the measured interval. This is the
  camera-free endpoint described above. Presentation and scanout are outside the result.

### PF-006 · Performance tracked in CI
As a developer, a change that makes xv slower fails a check.
- **Why:** latency regressions are silent.
- **Done when:** a loopback bench on the Linux runner (software encode and decode where there is no
  GPU) records the PF-002 scenarios on every change and fails on a p95 regression over 15%.

---

## Server: capture and encode

### PF-101 · ScreenCaptureKit hands over frames immediately
As a viewer of a Mac, frames leave the Mac as soon as they are drawn.
- **Why:** queue depth 3 lets frames wait; the minimum frame interval and the 10 ms refresh ticker
  are tuned by guess.
- **Done when:** queue depth, minimum frame interval and the ticker are measured against PF-001
  capture-to-encoded; the lowest setting with no dropped frames at 60 fps is kept.

### PF-102 · VideoToolbox in low-latency mode
As a viewer of a Mac, encoding takes one frame time at most.
- **Why:** MaxFrameDelayCount is 2; VideoToolbox has a dedicated low-latency rate control
  (`EnableLowLatencyRateControl`) and `PrioritizeEncodingSpeedOverQuality`, neither used.
- **Done when:** encode time with each setting is measured; low-latency rate control is used where it
  helps; MaxFrameDelayCount is 0 if output is unchanged; p95 encode under 8 ms at 1080p60 on the M1
  Max.

### PF-103 · VA-API and x264 settings checked by measurement
As a viewer of a Linux server, the encoder is as fast as the hardware allows.
- **Why:** the Linux settings come from Streetlight (async depth 1, no B-frames, endless GOP) and
  were never measured in xv; the x264 fallback (XV-503) has untested thread and slice settings.
- **Done when:** encode time and bitrate at equal quality are measured for the low-power and normal
  VA-API entry points, and for x264 with slice threads versus frame threads; the fastest settings
  that keep quality are the defaults.

### PF-104 · Zero-copy capture on Linux
As a Linux server, captured frames go to the encoder without a CPU copy.
- **Why:** KDE offers DMA-BUF with a modifier (seen in the logs); whether xv imports it straight into
  VA-API or copies it was not measured.
- **Done when:** PipeWire DMA-BUF frames are imported into VA-API surfaces with color conversion on
  the GPU; CPU use of `xv server` at 1080p60 drops measurably against the copy path, or the copy
  path is kept with its numbers recorded.

### PF-105 · Encode in slices, send as they finish
As a viewer, the first part of a frame is on its way before the last is encoded.
- **Why:** sending a whole frame after encoding adds its full encode time to latency; on Wi-Fi a big
  frame also arrives as one burst.
- **Done when:** the encoder produces 4–8 slices per frame where it supports it, each sent as soon as
  it is ready; the decoder starts on the first slice; the latency gain is measured, and slices are
  kept only where it is at least 2 ms.

### PF-106 · Smooth out keyframe bursts
As a viewer on Wi-Fi, a keyframe does not stall the stream.
- **Why:** a keyframe is many times larger than other frames; on Wi-Fi it arrives late and the
  frames behind it wait.
- **Done when:** where the encoder supports it, loss and new-viewer recovery use gradual intra refresh
  instead of a full keyframe; otherwise keyframes are capped in size and paced; the frame gap during
  recovery drops, measured with PF-004.

### PF-107 · Damage-driven encoding on still screens
As a viewer, a still screen costs nearly nothing and a small change costs little.
- **Why:** the Mac re-encodes the last frame every 250 ms on a still screen. backlog.md BL-109 owns
  the user-facing goal; this item is the encoder work behind it.
- **Done when:** the server uses the capture's dirty regions to skip unchanged frames, sends one
  higher-quality refresh after 500 ms of no change and then nothing, and measures idle bandwidth
  under 50 kbit/s on both servers.

---

## Viewer: decode and present

### PF-201 · Zero-copy decode to the screen
As a viewer, decoded frames never come back to system memory.
- **Why:** VA-API and VideoToolbox frames are copied back to NV12 and uploaded again; decode was
  4.6–5.4 ms including that copy. Same goal as plan.md XV-805.
- **Done when:** VA-API frames are imported into Vulkan as DMA-BUF and VideoToolbox frames as
  IOSurface-backed Metal textures; decode-to-ready time and viewer CPU are measured against the copy
  path; the copy path stays as the fallback.

### PF-202 · Present without waiting for vsync where it pays off
As a viewer, a frame is shown at the next refresh, not one later.
- **Why:** the Mac viewer runs in Fifo mode, which can hold a frame for a whole refresh; Linux uses
  Mailbox.
- **Done when:** on macOS, the surface uses the lowest-latency mode available (Immediate or a
  CAMetalLayer without display sync, or presenting with a target time); queue-to-present p95 is
  under one refresh on both systems without tearing in normal use; `--vsync` keeps the old
  behavior.

### PF-203 · Show the newest frame, drop the rest
As a viewer, a late frame never delays a newer one.
- **Why:** 422 frames decoded and 418 shown in one run: some are dropped already, but the queue
  between decode and present has not been measured.
- **Done when:** decode, upload and present are timed; with a backlog the viewer skips straight to the
  newest frame; a burst of frames never adds more than one refresh of latency.

### PF-204 · Render only what is needed
As a viewer, drawing the window costs almost nothing.
- **Why:** the YUV-to-RGB pass runs every frame on the whole window, and the surface is 10-bit
  (Rgb10a2Unorm) on Linux.
- **Done when:** GPU time per frame is measured; an unchanged frame is not redrawn; the surface format
  is the cheapest one that shows the stream correctly.

### PF-205 · Fast software decode where there is no hardware
As a viewer without a hardware H.264 decoder, decoding keeps up with 60 fps.
- **Why:** the Raspberry Pi 5 has no H.264 decoder in hardware. backlog.md BL-111 moves it to HEVC;
  software decode is the fallback.
- **Done when:** slice threads versus frame threads, thread counts and the `FAST` flag are measured on
  the Pi 5 and on a 4-core x86 machine; the fastest is the default; the viewer asks the server to
  lower resolution or frame rate when decode cannot keep up.

---

## Quality per bit

### PF-301 · Rate control tuned for desktops
As a viewer, text is sharp at the bitrate the network allows.
- **Why:** bitrate follows network capacity, but quantizer limits, startup bitrate and how fast the
  rate climbs were inherited, not tuned for desktop content.
- **Done when:** for each PF-002 scenario, PSNR or VMAF against the captured frames is measured at 5,
  10 and 20 Mbit/s; quantizer caps and startup bitrate are chosen from the results; text stays
  readable at 5 Mbit/s at 1080p.

### PF-302 · Resolution chosen on purpose
As a viewer of a Retina Mac, the stream resolution matches what I can see.
- **Why:** the 3456×2234 Mac display was streamed at 1670×1080 with scaling inside ScreenCaptureKit;
  neither the cost of scaling nor sharpness against native resolution was measured.
- **Done when:** the stream size follows the viewer window's pixel size up to the display's native
  size and the bitrate available; the cost of scaling on the server is measured; backlog.md BL-203
  (4:4:4 text) builds on this.

### PF-303 · FEC that matches the loss
As a viewer, error correction costs bandwidth only when the network loses packets.
- **Why:** the server's bitrate figures include FEC; its overhead on a clean link is not known.
- **Done when:** FEC overhead is reported separately; it scales with measured loss, from near zero on
  a clean wired link; recovery is unchanged on a lossy link (PF-002 with simulated loss).

---

## Network and audio

### PF-401 · Find out why audio underruns
As a viewer, audio plays without gaps.
- **Why:** 328 underruns in 40 s from the Mac at a 20 ms round trip is too many for jitter alone.
  Likely causes: the Mac sends audio in irregular chunks, the two clocks drift, or the 10 ms output
  buffer is too small for the Linux sound server. backlog.md BL-110 owns the adaptive buffer; this
  item finds the cause first.
- **Done when:** packet arrival times, queue depth and output callback timing are logged for one
  run; the cause is named; if it is drift, the viewer resamples slightly to keep the queue at its
  target; under 10 underruns in 10 minutes on wired LAN.

### PF-402 · Packets paced, not burst
As a viewer on Wi-Fi, a large frame does not arrive as one burst.
- **Why:** Wi-Fi round trips ranged 8.5–56 ms in one run; bursts make queues on the access point.
- **Done when:** the server paces packets over a few milliseconds instead of sending each frame at
  once; round-trip spread and frame gaps on Wi-Fi are compared with and without pacing; pacing is
  kept if it lowers p95 latency.

### PF-403 · Wi-Fi power saving does not add latency
As a viewer on a Mac laptop, the Wi-Fi radio stays awake while streaming.
- **Why:** radios that sleep between packets add several milliseconds of latency, which may explain
  part of the Wi-Fi spread.
- **Done when:** latency with and without Wi-Fi power saving is measured on the MacBook and on Linux;
  if it matters, xv keeps a light keep-alive while a session is open and `xv doctor` warns about it.

---

## CPU and power

### PF-501 · Each process's cost is known
As a user, I know what xv costs to run.
- **Why:** CPU, GPU and power use were never measured.
- **Done when:** PF-002 records CPU and GPU use of the server and viewer per scenario, and energy use
  on the MacBook (`powermetrics`); the results are in plan.md next to the bar above.

### PF-502 · Idle costs nothing
As a laptop user, a session on a still screen barely uses the battery.
- **Why:** the Mac server runs a 10 ms ticker and re-encodes every 250 ms on a still screen; the
  viewer redraws every frame.
- **Done when:** on a still screen the server wakes no more than a few times a second and the viewer
  does not redraw; both use under 2% of one core.

### PF-503 · High resolutions and refresh rates
As a viewer with a 4K or 120 Hz display, the stream keeps up.
- **Why:** only 1080p60 has been tested. backlog.md BL-308 asks for 120 Hz; this item makes sure each
  stage is fast enough for it.
- **Done when:** 4K60 and 1440p120 run with PF-001 stage times that fit in a frame at that rate, on
  the M1 Max and the RX 9070 XT, with hardware encode and decode.

---

## Order

1. PF-001, PF-002, PF-004 and PF-501: until they exist nothing else can be judged.
2. The cheap settings with the most likely gain: PF-202 (present mode), PF-102 (VideoToolbox), PF-101
   (capture queue), PF-401 (audio).
3. The structural work, each only if step 1 shows it pays: PF-201, PF-104, PF-105, PF-106.
4. Quality per bit and the rest.
