# xv desktop verification matrix

XV-1301 tracks the live checklist for each server and viewer combination. Use dedicated
test windows and isolated `XV_CONFIG_DIR` directories on both machines. Keep normal
desktop sessions and saved identities out of the test.

## Checklist

1. Pair by PIN, disconnect, and reconnect with the saved identity.
2. View at 1080p60 and record the actual capture, encoder, decoder and presented frame counts.
3. Type in the test window, click and drag, and scroll in both directions.
4. Play and listen to system audio. Copy test text in both directions and send a test file.
5. Switch displays. Lose viewer focus with a key held and confirm that the remote key releases.
6. Kill the viewer and confirm that the host releases input. Kill the host and check how the
   viewer reports the loss.

## Results

| Server | Viewer | Evidence | Full checklist |
|---|---|---|---|
| KDE Linux | KDE Linux | Isolated loopback verified H.264, keyboard shortcuts, clipboard, and command-line file exchange. | Pending on two machines |
| KDE Linux | macOS | M2 verified 1080p60 H.264 with VideoToolbox, keyboard, mouse and audio delivery. | Pending |
| KDE Linux | Windows | Paired over the LAN, received headless frames, and transferred 199,680 bytes in each direction with fake capture. | Pending |
| macOS | KDE Linux | M2 verified capture, keyboard and mouse. A mostly still desktop delivered 422 frames in 45 seconds. | Pending |
| macOS | macOS | Pending live run. | Pending |
| macOS | Windows | Pending live run. | Pending |
| Windows | KDE Linux | Windows server ran with fake capture. The Linux viewer timed out connecting over the LAN. | Pending |
| Windows | macOS | Windows host cross-checked. Native session pending. | Pending |
| Windows | Windows | Native Session 0 smoke passed with fake capture, a headless viewer, and file exchange in both directions. | Pending |

The December 11 Linux verification ran on CachyOS with Linux 7.3.7, KWin 6.8.3 and an AMD
Navi 48 GPU. The 4:4:4 clip used libx264, and the 4:2:0 clip used the KDE hardware path.
The validated clipboard pair used separate nested KDE desktops.

The December 11 Windows x64 GNU build used Rust 1.100.1, Zig, MinGW import libraries
and the shared LGPL FFmpeg 9.1 SDK. It ran on Windows 11 build 26300.10251 with AMD
Radeon Graphics driver 32.0.21042.62. The native fake session paired over IPv4 and
reconnected over IPv6 with the saved identity. Each leg received 18 headless frames.
The server stopped through the local control channel and refused real capture in Session 0.

The native encoder test produced an Annex B IDR through the AMD Media Foundation
encoder using generated pixels. An independent test verified 44.1 kHz mono to 48 kHz
stereo conversion. Live capture, Windows Graphics Capture fallback, the firewall rule,
Win32 clipboard, input, WASAPI endpoint switching, and D3D11VA playback still need
interactive verification.

A separate native Session 0 run uploaded a folder and downloaded a file with the
`xv send`, `xv recv`, and `xv server files` commands. Each direction preserved 153,600
bytes. The upload preserved Unicode filenames and an empty directory, required the
paired device's file grant and explicit host approval, and left an existing
destination untouched. The Windows filesystem tests also verified late name
collisions, junction and hard-link rejection, and cleanup on cancellation.

The earlier M2 runs and measurements are in [the project plan](../plan.md#milestones).

## Windows full-screen

The native December 11 test restarted the AMD Media Foundation H.264 encoder with synthetic
640×480 and 800×600 inputs while keeping the stream at 640×480. The first emitted packet
contained an Annex B IDR in both runs. The first six emitted packets contained one keyframe
each. This exercised the encoder on Windows without using the interactive desktop.

The C2.2 game checks are pending. Use a dedicated Windows desktop and record the game and
engine, capture backend, and viewer behavior on entry to and exit from exclusive and
borderless modes. Include a resolution change while streaming. Check the viewer for black
frames and confirm an IDR at the first frame after capture resumes.

## Windows encoders

On December 11, the native Windows `xv doctor --json` probe ran three synthetic 1080p60 H.264
comparisons at 12 Mbit/s. The timings are per-run medians from submission to encoded packet.

| Backend | Run 1 | Run 2 | Run 3 |
|---|---:|---:|---:|
| AMD AMF | 6.59 ms | 6.41 ms | 6.62 ms |
| Hardware Media Foundation | 9.60 ms | 9.56 ms | 9.60 ms |

Automatic selection chose AMF in every run. A separate native test forced hardware Media
Foundation and verified that the selection contained only that backend. The Windows CLI test
verified the `--encoder` spelling and rejection of an invalid name. The linked FFmpeg build
required NVENC API 13.1, while the installed NVIDIA driver exposed 12.2. Quick Sync found no
Intel graphics adapter in the test session. Successful NVENC and Quick Sync encodes and live
game-stream measurements are pending.

## Windows elevation

Nine native server tests passed, including argument round-tripping through the Win32 parser and
integrity queries for the current process. Two targeted CLI tests verified the `--elevated` flag and
the window title in `xv doctor` using a recorded input rejection. An already-elevated Session 0 server
printed the administrator warning and refused to capture the desktop. The elevated fake server
started and stopped through local control. PowerShell parsed the firewall rule script without error.
Applying the rule and checking LAN reachability remain pending.

Use a dedicated interactive Windows desktop to verify C2.4. Start an ordinary server, focus a test
application opened as administrator, and attempt input from the viewer. Check that `xv doctor` names
the application. Restart with `xv server --elevated`, approve the prompt locally, and repeat the input
test. Verify that the server pauses capture and input during a secure desktop prompt.

## Hardware codec negotiation

On December 11, two isolated nested KDE desktops on freya streamed at 640×480 with a 30 fps
target. The viewer presented 67 frames with automatic AV1 Main 8-bit, 64 frames with explicit
HEVC, and 63 frames with explicit H.264. Each five-second run used VA-API and reported zero
decode errors. `xv doctor` reported AV1 Main 8-bit encode on `/dev/dri/renderD128`, where
`vainfo` confirmed AV1 Profile 0 encode and decode on the AMD Radeon RX 9070 XT.
An explicit AV1 run with software decode presented 63 frames through libdav1d with zero
decode errors.

The native Windows Session 0 diagnostic reported H.264, HEVC and AV1 profiles from D3D11VA,
including HEVC and AV1 10-bit decode. The encoder probe selected AMD AMF for H.264 High 8-bit.
DXGI output enumeration was unavailable in that session. Windows capture and playback still
need an interactive check. The Apple Silicon cross-check passed, and macOS negotiation still
needs a native run. Automatic macOS HEVC requires a decoder that can enforce hardware use.
FFmpeg enables hardware for HEVC but
permits VideoToolbox to fall back internally. [FFmpeg VideoToolbox decoder source](https://ffmpeg.org/doxygen/trunk/videotoolbox_8c_source.html#l00847)

An independent Streetlight loopback test confirmed that an AV1 bit-depth mismatch selects
HEVC, a matching AV1 profile takes priority, and an explicit codec works without a capability
exchange.

## HEVC and AV1 server coverage

The December 11 KDE runs displayed the PF-002 scene generator in a dedicated nested KWin
desktop and streamed to a separate nested viewer on each machine. All runs negotiated
1920×1080 at 60 fps. The table gives presented frames over roughly four seconds. Every run
used VA-API for encode and decode and reported zero decode errors.

| Workload | freya AV1 | freya HEVC | apollo HEVC |
|---|---:|---:|---:|
| Still | 238 | 237 | 241 |
| Scroll | 243 | 239 | 243 |
| Video | 240 | 227 | 242 |
| Drag | 239 | 230 | 242 |
| Typing | 236 | 206 | 238 |

Apollo's RX 5500 XT and Ryzen 9 7900X render nodes exposed HEVC encode through VA-API.
Neither exposed an AV1 encode entry point.

On Windows, Session 0 probes confirmed AMF and hardware Media Foundation HEVC. Both submitted
30 generated 1080p60 frames and produced a keyframe on request at frame 15. Starting from that
keyframe, FFmpeg decoded 15 frames from each encoder through D3D11VA with zero errors. The same
decoder also decoded 60 frames of a separate freya VA-API AV1 fixture with zero errors. These
were codec tests with generated pixels. Interactive Windows capture and viewer presentation
remain open. The installed NVENC runtime exposed API 12.2 and the test FFmpeg required 13.1.
Quick Sync found no Intel adapter, and AMF could not create its AV1 encoder on this AMD adapter.

The Apple Silicon cross-check compiled the VideoToolbox HEVC Main profile and parameter set
handling. The Mac SSH host timed out, so a native VideoToolbox encode and the remaining viewer
matrix are pending. Apple lists AV1 decode for its M5 Pro and M5 Max media engines.
[Apple media engine specifications](https://support.apple.com/en-us/148301)

## Windows virtual controllers

Windows `xv doctor --json` attempted to open the ViGEmBus interface on the native test host and
reported `bus not found`, with the standalone installer command as the remedy. Windows
verified the Authenticode signature of the downloaded ViGEmBus 1.22.0 installer from Nefarius.
The file's SHA-256 matched the published WinGet manifest.
[ViGEmBus release](https://github.com/nefarius/ViGEmBus/releases/tag/v1.22.0)
[WinGet installer manifest](https://github.com/microsoft/winget-pkgs/blob/master/manifests/v/ViGEm/ViGEmBus/1.22.0/ViGEm.ViGEmBus.installer.yaml)

Native tests passed for the standalone CLI flag, the affirmative confirmation gate and
the Xbox report mapping. A piped affirmative answer was rejected and PowerShell parsed
the installer script. The Linux xv and xv-server unit suites also passed.

Interactive setup and the XInput test still need a Windows desktop with ViGEmBus. The native
integration test `xbox_controllers_keep_independent_slots_and_unplug` uses two free XInput slots
to check separate reports and teardown. The live checklist includes granting `control` and
`gamepad`, using two controllers, disconnecting one while the other keeps playing, and checking
rumble and release when the stream ends.

## Physical keys in games

On December 11, a French AZERTY viewer ran `xv play` against the KDE server on freya. Presses
and releases at Z, Q, S and D produced evdev codes 17, 30, 31 and 32. The fixture captured the
server's uinput writes and forwarded those physical codes to a separate X display running
Freedoom Phase 1 in Chocolate Doom 3.1.0 with its vanilla keyboard mapping. The recorded demo
contained forward, strafe left, back and strafe right in that order. The viewer presented 247
frames with zero decode errors. The fixture kept keyboard input confined to the test display.
[Freedoom 0.13.0](https://github.com/freedoom/freedoom/releases/tag/v0.13.0)
[Chocolate Doom releases](https://github.com/chocolate-doom/chocolate-doom/releases)

The native Windows unit test verified `KEYEVENTF_SCANCODE`, `KEYEVENTF_KEYUP` and the E0 flag
where required. It also distinguished Up Arrow from keypad 8, which share a low scan-code
byte. Pause keeps its virtual-key path because its E1 sequence differs from the E0 keys
supported by `KEYEVENTF_EXTENDEDKEY`. [Microsoft KEYBDINPUT reference](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-keybdinput)

The Linux QWERTY and AZERTY tests covered the corresponding evdev, Win32 and macOS mappings.
Live game verification on Windows and macOS and a Linux run using normal compositor input
remain open.

## 10-bit SDR

On December 11, the real xv work viewer paired with a local Streetlight fixture that offered
HEVC Main 10. It presented 61 frames of a lossless 878×64 gradient through VA-API and a
`Rgb10a2Unorm` Vulkan surface on the RX 9070 XT. The viewer reported zero decode errors.
Windows D3D11VA decoded the same fixture to P010, preserving all 877 luma levels and neutral
chroma in a byte comparison against the source samples.

Offscreen Vulkan and DX12 readbacks retained every one of the 877 distinct levels on a 10-bit
target, within one output code of the expected values. Both verified dithering with the same
gradient on an 8-bit target.

A separate nested KWin desktop offered no compatible 10-bit capture format when the same work
profile requested 10-bit SDR. xv refused to start that stream. Live 10-bit desktop capture
and interactive Windows and macOS presentation remain open. HDR transfer, tone mapping and
display signaling are tracked in P5.

## HDR10 on KDE

On December 11, Streetlight imported a generated 10-bit RGB PQ pattern as a DMA-BUF on freya's
RX 9070 XT and encoded it with VA-API HEVC Main 10. The decoded luma codes at the centers of the
four bars were 64, 509, 636, and 723, matching the expected limited-range PQ levels. FFprobe
found 10-bit 4:2:0, BT.2020 primaries, the BT.2020 non-constant-luminance matrix, and ST 2084
transfer. It read back the configured mastering chromaticities, white point, 0.005–1000 cd/m²
mastering range, MaxCLL 1000, and MaxFALL 400. The headless xv client received 62 access units
from a local Streetlight fixture serving that bitstream at 640×256 and 30 fps.

From the Streetlight checkout, the encoder check is
`cargo test -p streetlight-host --lib hdr10_pattern_preserves_pq_and_mastering_metadata -- --ignored`.
Set `SL_HDR10_RENDER_NODE` to test another render node and `SL_HDR10_TEST_OUTPUT` to save the
HEVC sample.

On December 11, an isolated xv server on freya drove the KWin 6.8.3 screencast path with an
explicit HDR10 request. PipeWire found no compatible format and xv refused the stream. The
same server streamed 17 SDR HEVC frames in 2.3 seconds with HDR mastering metadata configured.
KWin's screencast format table has no 10-bit RGB entry. A live HDR test pattern from the
compositor is still pending. [KWin 6.8.3 screencast formats](https://github.com/KDE/kwin/blob/v6.8.3/src/plugins/screencast/screencaststream.cpp#L38-L87)

The Streetlight desktop service tests verified that HDR requires viewer opt-in, selects a
matching 10-bit profile, and passes the configured metadata to the backend. The Linux xv
tests, Windows cross-build, and Apple Silicon cross-check passed using the local Streetlight
checkout.

## HDR10 on Windows

On December 11, a native Windows encoder test converted a generated FP16 scRGB pattern with
four luminance steps of 0, 100, 400, and 1000 cd/m². AMD AMF produced 30 HEVC Main 10 access
units and emitted a requested keyframe at frame 15. FFmpeg independently decoded all 15 frames
starting there. The four decoded luma codes were 64, 511, 638, and 725, within two codes of the
expected PQ values. FFprobe confirmed limited-range 10-bit 4:2:0, BT.2020 primaries and matrix,
ST 2084 transfer, the configured mastering display data, MaxCLL 1000, and MaxFALL 400.

The encoder test runs with `cargo test -p xv-server --lib windows_hdr10_pattern_survives_hardware_encoding -- --ignored`.
Set `XV_CODEC_TEST_OUTPUT` to an existing directory to save a sample starting at the requested
keyframe. The native color conversion test also covered highlights above SDR white, negative
scRGB channels in wide-gamut colors, and invalid input samples.

The signed-in Windows console reported a 1920×1080 output with HDR off. An interactive HDR game
or test pattern through Windows Graphics Capture remains unverified. Windows uses FP16 for
HDR capture and reports whether HDR is active in `xv doctor`. With `xv-server` optimized,
the synthetic 1080p60 AMF probe measured a median of 34.04 ms from FP16 conversion through
packet output. Live capture latency and sustained frame rate remain unmeasured.
[Microsoft Graphics Capture guidance](https://learn.microsoft.com/en-us/windows/apps/develop/media-authoring-processing/screen-capture)

## HDR viewer presentation

On December 11, the KDE viewer paired with a loopback host serving the generated HDR10 test
pattern. On freya's HDR-enabled DP-3, the viewer presented 62 frames with zero decode errors.
It used VA-API HEVC decode and a Vulkan `Rgb10a2Unorm` surface in `Bt2100Pq` color space. The
Wayland trace showed a ready BT.2020/ST 2084 image description attached to the video surface
through `wp_color_management_surface_v1`. On a nested KWin desktop, `--hdr` also selected the
shared HEVC Main 10 hardware profile automatically and presented 62 frames.

Offscreen readbacks on Vulkan and native Windows DX12 verified the BT.2020 matrix with a
saturated red patch and the scRGB transform with a 1000 cd/m² highlight. The signed-in
Windows viewer detected HDR off and stopped before connecting. The Apple Silicon viewer
cross-compiled. The Mac host was unreachable, and live HDR swapchains on Windows and Metal
EDR on macOS still need verification. [wgpu surface color spaces](https://wgpu.rs/doc/wgpu/enum.SurfaceColorSpace.html)

## HDR10 on SDR displays

The same generated HEVC Main 10 pattern used for KDE HDR capture and viewer checks contains
0, 100, 400, and 1000 cd/m² bars. xv read the stream's 0.005–1000 cd/m² mastering range and
1000 cd/m² MaxCLL. The BT.2390 shader mapped the bars to sRGB codes 0, 217, 252, and 255 on a
100 cd/m² SDR target. Vulkan and native DX12 8-bit GPU readbacks matched within two codes on
both sRGB and unorm render targets. [ITU-R BT.2390](https://www.itu.int/pub/R-REP-BT.2390)

On December 11, the nested KWin SDR desktop reported no HDR headroom through its Wayland
preferred image description. The viewer accepted the HDR stream and presented 61 frames
through BT.2390 without decode errors. On freya's HDR-enabled DP-3, `--hdr` still presented
62 frames in BT.2020/PQ with zero decode errors. Adding `--tone-map` on that display also
presented 62 frames, using the SDR shader path.

For the default SDR path, mpv presented the original pattern on a PQ Wayland surface inside
the isolated KWin desktop. An HDR-configured xv server accepted the default SDR request and
encoded the desktop as 8-bit, limited-range BT.709 HEVC. FFmpeg decoded the saved stream and
read luma codes 16, 155, 206, and 233 at the centers of the same four bars. The compositor
converted the PQ surface to SDR before xv encoded it.

## Surround audio

On December 11, nested KWin and two isolated PipeWire graphs exercised the Linux host and
viewer across QUIC. The 5.1 and 7.1 runs recorded distinct tones at the intended speaker
positions, including center, LFE, and the surround pairs. With the same 7.1 host and a stereo
viewer sink, the ALSA bridge offered eight channels. The viewer checked the PipeWire sink
layout, selected two-channel playback, and the recording confirmed center content in both
channels with the surrounds weighted toward their respective sides.
[Opus speaker mappings](https://www.rfc-editor.org/rfc/rfc7845.html#section-5.1.1.2)
[Opus stereo downmix](https://www.rfc-editor.org/rfc/rfc7845.html#section-5.1.1.5)

The Streetlight loopback test negotiated stereo, 5.1, and 7.1 and checked decoded channel
placement. It decoded the stereo stream with the existing single-stream decoder. Linux xv
unit and integration tests passed. The Apple Silicon viewer and the Windows host, viewer,
and audio test binaries cross-compiled. The Windows test machine could not start its remote
shell, so native resampling tests and a live WASAPI surround session remain unverified.
macOS capture stays stereo. These builds used the local Streetlight checkout.

## Steam library

On December 11, a Linux xv server in nested KWin exposed 11 installed games from the local
Steam libraries after granting `apps` to a paired viewer. The game entries included names,
Steam launch URIs, and CDN artwork URLs. A fixture covered a second library, a duplicate
manifest, an incomplete installation, a missing install directory, and a Steam runtime.
`xv play` selected the second library's game by name and passed its URI to a test launcher.
The viewer listed only Desktop before the grant and after revocation.
[Steam library manifest API](https://docs.rs/steamlocate/2.1.1/steamlocate/struct.SteamDir.html)

The Streetlight loopback test checked the existing app list, the extended app list, and direct
launch requests on the same connection. It also checked that an unknown app leaves the
active stream running. A Desktop-only server still produced the original CLI JSON and launched
the Desktop stream by name. The Linux xv unit and integration tests passed. The Windows
executable cross-built and the Apple Silicon target passed `cargo check`. Launching an actual
Steam game and Windows discovery and launch remain unverified. These builds used the local
Streetlight checkout.

## Headless gamescope

On December 11, a private PipeWire graph and nested KWin desktop exercised both xv launch
paths. A configured native game used Streetlight's host-started gamescope path. A Steam launcher
fixture used the game's stored launch options to call `xv steam-run` and start gamescope.
The viewer received HEVC at the requested 960×540@75 in each case. XRandR inside the fixture
reported the same size and refresh rate. The fixture received the viewer's F24 key through the
game's libei socket.
KWin reported the same outputs during both streams as before them.

The host reported the active gamescope path and refused a running Steam instance without
the wrapper before sending the launch URI. Stopping either stream removed the gamescope
process. Running the wrapper locally passed its arguments through, and an expired remote
request was refused. The verification used real gamescope and a simulated Steam launcher.
A game launched by the real Steam client remains unverified. Linux xv tests and the Apple
Silicon `cargo check` passed. Builds used the local Streetlight checkout.

## Direct KMS TV playback

On December 11, a QEMU guest with Linux VKMS and no desktop session scanned out four
synthetic linear NV12 DMA-BUF frames at 2560×1600 and 60 Hz. xv received increasing KMS
page-flip timestamps, then restored the original, active 1024×768 mode and framebuffer.
This exercises framebuffer import, atomic modesetting, frame lifetime, and teardown.
[DRM control API](https://docs.rs/drm/0.14.1/drm/control/trait.Device.html)

The viewer advertises HEVC Main in KMS mode when the Pi request device and FFmpeg DRM
decoder are present. It preserves the decoder's buffer modifier during import and sets
BT.709 limited range on the video plane. `neo.local` did not resolve and SSH to the
recorded address failed. The V4L2 decoder, SAND128 scanout on vc4, HDMI output, and the
controller-only flow still require a Pi run. Linux xv unit and integration tests passed, and
the viewer-only ARM64 target passed `cargo check`. These builds used the local Streetlight
checkout. Streetlight's previous 30-minute 4K60 soak had zero transport loss and a largest
five-second decode p95 of 10.978 ms.
The backlog's 3 ms target still needs measurement in xv.
[Streetlight Pi measurements](../../../streetlight/docs/TESTING.md#p1--pi-verification-2026-11-09)

## Wake and launch

On December 11, isolated Linux network namespaces connected an xv viewer and a nested
KWin server over a virtual Ethernet pair. The viewer paired, saved the host's NIC and app
list, and then connected again after the host was stopped. The fixture received the actual
102-byte magic packet addressed to the host's MAC and restarted the server.
[Magic packet format](https://www.ti.com/lit/an/snla261a/snla261a.pdf#page=4)

`xv wake` reached the saved server in 2.65 s. A simulated SDL controller selected a
cached game and received 15 frames in 5.41 s. An A press on the host row with `launch_app`
configured performed the full sequence in 5.04 s and used host-started gamescope.
Each time includes startup from the stopped-server fixture. Replacing that server with a
different identity after receipt of the packet returned the identity-change error.

The protocol tests kept the wake address private from unpaired viewers, guests, and
paired devices without the view grant. The tests used the local Streetlight checkout.
Physical standby-to-picture timing and controller use on the TV remain unverified.

## Controller-only launch and session menu

On December 11, a simulated SDL controller selected a cached game in the terminal
launcher inside an isolated Linux network. The fixture received the Wake-on-LAN
packet, started the saved server, and streamed a host-started gamescope session into a
Vulkan/XWayland viewer. With Back + Start configured for 160 ms, the test verified that
the default chord was ignored. It sampled the rendered menu to check both D-pad
directions, A to resume or disconnect, and B to return to video. Unit tests cover the
default hold, shortcut cancellation, and suppression of menu buttons on the remote pad.

A QEMU VKMS guest at 2560×1600 and 60 Hz displayed the menu before the first video frame
and between NV12 page flips. Changing selection flipped the menu buffer. Resume
restored the video framebuffer, and closing from the menu restored the original
1024×768 console. ARM64 Linux and Apple Silicon type checks used the local Streetlight
checkout. Physical controller input, native macOS and Windows presentation, and
controller use over HDMI on the Pi remain unverified.

## Outside-network direct and relay paths

On December 11, a Linux fixture put the viewer and server behind separate IPv4
masquerading routers and ran iroh-relay 1.4.2 between them. Both peers used the same
explicit relay URL and trusted the fixture's TLS CA. The network had no route to the
internet. With peer UDP blocked, `xv facility` paired and received 29 H.264 frames over
the relay. With peer UDP allowed, it received 702 frames over a direct path across the
two NATs. A packet capture confirmed peer UDP in both directions, and both connections
printed the actual path. The saved host retained its certificate pin and logical address.
[iroh-relay deployment instructions](https://github.com/n0-computer/iroh/blob/v1.4.2/iroh-relay/README.md)

In a second run, blocking peer UDP during an active direct stream interrupted it.
xv reconnected over the relay and resumed receiving video in the same viewer process.

The Linux integration test reused the same iroh endpoint with a different Streetlight
certificate and verified that the viewer refused it with exit code 4. The xv suite
passed 75 tests with two hardware checks ignored, and the workspace's `xs-helper` passed
`cargo check` with iroh 1.4.2. The xv builds used the local Streetlight checkout. The
published revision needs its forwarded-socket API before advancing the workspace pin.

## Bandwidth presets and frame-rate confirmation

On December 11, separate Linux network namespaces used viewer and server addresses on
different subnets. Both modes started at the 6 Mbit/s off-LAN ceiling with a requested
7 Mbit/s profile. A fixture applied a 57 percent drop probability to incoming media UDP
while leaving the control connection available. Work reached a 30 fps limit with the
fake capture backend. Play used real KDE capture, hardware AV1 encode and decode, and
an XWayland viewer.
The rendered prompt defaulted to keeping the frame rate. The host stayed at 60 fps until
the SDL fixture used the D-pad and A to choose 30 fps. A separate run switched from Work at
30 fps to Play and confirmed that the viewer restored 60 fps before offering a reduction.

After the drops were removed, both modes restored the 7 Mbit/s ceiling and original
60 fps limit on the same stream epoch. The AV1 encoder independently reported applying
the restored 7 Mbit/s bitrate. A separate two-NAT run verified the 6 Mbit/s startup ceiling
over both direct iroh and the self-hosted relay.

The Linux xv suite passed 78 tests, with two hardware tests ignored. Streetlight passed
six rate and cadence tests, and the Apple Silicon target passed `cargo check`. These
builds used the local Streetlight checkout. The published revision still needs the
live quality capability. Native Windows and macOS playback under link impairment
remain unverified.

## Remote Wake-on-LAN

On December 12, the viewer and Apollo were behind separate Linux NATs with
an explicitly configured iroh-relay 1.4.2 endpoint. A paired helper shared
Apollo's LAN. With Apollo's xv process stopped, a second paired server
with the wake grant declined because it had no matching LAN. The on-LAN
helper denied the request while its grant was off.

After `xv server allow DEVICE wake` on the helper, Apollo's interface
received the 102-byte UDP port 9 magic packet with its own MAC from the
helper's LAN address. The fixture then restarted Apollo. `xv apollo` received
at least ten H.264 frames over iroh with the saved certificate pin.
`xv wake apollo` repeated the wake and verified that identity. Revoking the
grant denied the next request without a broadcast. A second fixture delayed
restart until a second magic packet arrived, confirming the helper connection
remained active while xv probed Apollo through the same relay. It then started
a server with Apollo's iroh key and a different Streetlight certificate. xv
refused to connect with exit code 4. The same-LAN regression fixture also
covered explicit and controller wake, game launch, and rejection of a
replacement certificate.

The Linux xv suite passed 78 tests with two hardware tests ignored.
Streetlight's desktop service passed eight tests with one mDNS check ignored,
including guest rejection, per-device grant revocation on a live control
connection, and request rate limiting. Apple Silicon passed `cargo check`.
These builds used the local Streetlight checkout. The published revision
still needs the wake relay extension. Physical sleep and resume and native
macOS and Windows wake remain unverified.

## KDE curtain mode

On December 12, an isolated KDE Wayland compositor started with two
outputs. A remembered viewer's first `--curtain` request was denied. After
`xv server allow DEVICE curtain`, both baseline outputs were disabled
while a session-owned virtual output delivered H.264 frames. The override
`--curtain-local-input` kept the original outputs disabled and allowed input.
A configured game sent 67 frames from its own gamescope capture with both
baseline outputs still disabled.

The input fixture provided a synthetic evdev keyboard through the KWin
input inventory. A second kernel reader received keys before and after the
default curtain and received none while xv held the grab. It received keys
during the override. Disconnect and grant revocation restored both baseline
outputs in their original positions and released the device. After a forced
server exit, the kernel released the device and KWin restored the outputs
when the capture output disappeared.

The xv Linux suite passed 78 tests with two hardware tests ignored.
Streetlight's desktop service passed nine tests with one mDNS check ignored.
The Apple Silicon target passed `cargo check`. These builds used the local
Streetlight checkout. The published revision still needs the curtain
extension. Physical monitors and a real keyboard and mouse still need a
hardware run. Windows and macOS do not advertise curtain support.

## Lock on leave

On December 12, a Linux fixture exercised the server policy with a real KDE
capture and recorded lock requests. The default stayed unlocked for a
same-subnet viewer and requested a lock 0.28 seconds after an orderly exit
from outside that subnet. `lock_on_leave = false` suppressed the outside-LAN
lock, and `true` forced it on the same subnet.

Reconnecting after a kick kept the replacement stream active through the
original 30-second deadline. Killing a viewer caused the host to request the
lock 29.96 seconds after the fixture observed the server-side disconnect.
A separate two-NAT fixture streamed H.264 through a TLS iroh relay and
confirmed that KDE's ScreenSaver service reported a locked desktop 0.38 seconds
after the stream closed and 30.29 seconds after an unrecovered kick. A direct
local iroh stream kept the desktop unlocked on exit under the automatic
policy. Stopping the host during a protected stream also locked the fixture.

The Linux xv suite passed 80 tests with two hardware tests ignored, and the
Streetlight desktop service passed nine tests with one mDNS check ignored.
Windows and Apple Silicon passed `cargo check`. Windows uses
`LockWorkStation`, and macOS uses the system Lock Screen shortcut with
Accessibility permission. Native Windows and macOS lock behavior is
unverified. These builds used the local Streetlight checkout. The published
revision still needs the session lifecycle hooks. [Windows LockWorkStation](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-lockworkstation)
[macOS Lock Screen shortcut](https://support.apple.com/en-us/102650)

## Notification privacy in window and app capture

On December 12, an isolated KDE Wayland session rendered a green application
window, a magenta notification surface and a red system overlay. Decoded
H.264 from the full display included both overlay colors. The stream from
`xv server --window "Confidential Editor"` contained the 350×310 green
window with neither overlay. The separately captured gamescope app also
excluded both overlays. The server refused both overlay names as window
targets and ended the stream when the shared window closed. A replacement
with the same title remained unshared.

macOS uses ScreenCaptureKit's desktop-independent window filter. Windows uses
Graphics Capture for the selected HWND, and the Steam launch path requires
a shareable window owned by the installed game's process. The explicit
window share is view-only. The Linux xv suite passed 81 tests and skipped
two hardware checks. Streetlight passed nine desktop service tests and
skipped one mDNS check. Windows and Apple Silicon passed `cargo check`.
Native Windows and macOS window capture and Windows app launch still need
runtime checks. These builds used the local Streetlight checkout. The
published revision still needs the KWin window source.
[Apple ScreenCaptureKit window sample](https://developer.apple.com/documentation/screencapturekit/capturing-screen-content-in-macos)
[Windows Graphics Capture window API](https://learn.microsoft.com/windows/win32/api/windows.graphics.capture.interop/nf-windows-graphics-capture-interop-igraphicscaptureiteminterop-createforwindow)

## Software KVM

On December 12, `xv kvm` used keyboard and pointer capture through the KDE Wayland
InputCapture portal and through XInput 2.1 on Xvfb. Each source paired with a host
in another network namespace over virtual Ethernet. The host received the pointer
entry, relative movement and keystrokes without starting capture. The return chord
released its modifier keys, the Escape key stayed local, and the next edge crossing
entered again. Ctrl+C ended the input-only session.

A separate run with the KDE Wayland clipboard and an in-memory target clipboard
verified both handoffs. Pushing past the edge copied the local text to the target.
After the target copied new text, the return chord made that text available locally.

| Source | Keydowns per run | Median range | p95 range | Highest sample |
|---|---:|---:|---:|---:|
| KDE Wayland | 100 | 1.34–1.48 ms | 2.95–3.37 ms | 7.94 ms |
| X11 | 100 | 0.96–1.16 ms | 2.45–2.90 ms | 8.05 ms |

Each source ran twice. Both endpoints used one machine's clock. Timing covers the synthetic input
request through its arrival at the receiving backend. The physical wired-LAN
target and native MacBook input injection still need measurement. The Linux xv suite
passed 81 tests and skipped two hardware checks. Streetlight's desktop integration suite
passed 10 tests and skipped one mDNS check. It covered input-only authorization, clipboard
grant handling, and session teardown using the local Streetlight checkout. Apple Silicon and Windows
receiving paths passed `cargo check`. X11 provides edge capture, with clipboard
handoff available on the KDE Wayland source. The published Streetlight revision
still needs the input-only protocol extension.

[XDG InputCapture portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.InputCapture.html)
[XInput 2 protocol](https://cgit.freedesktop.org/xorg/proto/inputproto/tree/specs/XI2proto.txt?h=multitouch-devel)
