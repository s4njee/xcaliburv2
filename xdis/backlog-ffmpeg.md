# xdis backlog: dividing up ffmpeg work

Written 2026-12-08. This is a backlog to choose from, not a plan. It extends plan.md §8 (the v2 design note for
chunked encoding) and replaces it once an epic here is promoted into `plan.md`.

**Goal:** keep every core on every machine busy on video work, including one long video. A slow AV1 encode
of a single film should take about as long as the slowest machine's share, not the whole encode on one
machine.

Related documents:

| Document | What it covers |
|---|---|
| [plan.md](plan.md) | v1: the `exec` job (E9), one ffmpeg command per file, and §8, the first sketch of chunked encoding. |
| [backlog-parallel.md](backlog-parallel.md) | xdis as a distributed GNU parallel. Weighted slots (P6.1), base files (P4.4) and shared paths (P4.5) matter here. |

Each epic has a size: S (days), M (a few weeks), L (a month or more). Stories use plan.md's form.

---

## 1. Where the time goes, and what can be split

Encoders already use several threads, but not all equally well:

- **SVT-AV1** scales well up to its `--lp` setting, then flattens.
- **aomenc and rav1e** scale poorly at slow presets.
- **x265** scales with frame threads and WPP, at some cost in quality.

av1an's answer is to run many single- or few-threaded encoder instances, each on its own piece of the video. That
scales almost linearly with cores, and the pieces can go to other machines.

Ways to split ffmpeg work, from cheapest to hardest:

| Level | Unit of work | Example | Exists |
|---|---|---|---|
| File | one input file | a folder of episodes to AV1 | yes: E9 and `xd` |
| Rendition | one output of one file | an HLS ladder: 1080p, 720p, 480p as separate tasks | no |
| Stream | one stream of one file | audio to Opus while video encodes elsewhere | no |
| Pass | one analysis pass | loudnorm or VMAF analysis, scene detection | no |
| Chunk | a span of frames | av1an-style scene chunks of one film | no |

The machines here: a coordinator with 16 cores and the library, and apollo with 12 cores, over **1 GbE**.
The network caps what can move:

- 1 GbE carries about 110 MB/s.
- A 1080p Blu-ray remux runs at 25–40 Mb/s, so a source chunk moves far faster than it encodes. The network is
  not the limit for compressed sources.
- Raw video is the exception: 1080p 10-bit 4:2:0 is about 6 MB per frame, so a raw pipe would carry only about
  18 frames per second. **Never send decoded frames over the network.** Send compressed source, and decode on
  the worker.

## 2. Principles

1. **Compressed in, compressed out.** Workers get source bytes (whole files, stream-copied segments, or byte
   ranges) and send back encoded bitstreams.
2. **Frame-exact or not at all.** A chunked encode must have the same frame count, timestamps and order as the
   source. It is checked before publishing, like every other xdis output.
3. **One FFmpeg version and encode configuration per output.** Every worker uses the same FFmpeg version
   and the same encoder arguments, apart from the input paths and trim range. CPU architecture and exact
   encoded bytes may differ. Hash each cached chunk to detect corruption, not to decide whether hosts match.
4. **Constant quality across chunks.** CRF or CQ modes, or per-scene targets chosen by measurement, never
   bitrate targets per chunk.
5. **Everything resumes.** Probes, scene lists, encoded chunks and quality scores are task outputs in the ledger,
   so a restart redoes only what is missing.

## 3. Open questions for the owner

- **Encoders to support first.** SVT-AV1 is the likely default. aomenc gives better quality at slow presets but is
  slow. x265 matters for HDR and Dolby Vision. Which first, and which presets?
- **Target quality.** Is a fixed CRF per file enough, or should xdis search per scene for a VMAF or SSIMULACRA2
  target, as av1an's target-quality mode does? Probing costs roughly 10–30% more encode work.
- **Containers.** Is MKV the output everywhere, or should MP4 be supported for devices?
- **Relationship to av1an.** Should xdis drive `av1an` itself on workers (one av1an per chunk group), or replace
  it? This backlog assumes xdis does the splitting and av1an is a reference, not a dependency.

---

## F1. Probe and plan (M)

- **F1.1: Probe once, store it.** As the operator, I want each source analyzed once.
  *AC:* a probe task runs `ffprobe` and records in the ledger, as JSON:
  - the streams, the frame rate (CFR or VFR) and the time base;
  - the frame count (from `-count_packets`, checked against a decode count for short files);
  - the keyframe list with IDR versus non-IDR, and whether GOPs are open;
  - the start time and edit lists;
  - HDR mastering and content light level, and whether Dolby Vision RPU or HDR10+ metadata is present;
  - field order, and the pixel format.
- **F1.2: Choose how to split.** *AC:* from the probe and the job's settings, the planner picks one of:
  - whole file (short files, or a split that would not pay);
  - keyframe chunks (F2.1);
  - scene chunks (F2.2).

  It records why, and `xdis plan --explain FILE` prints the choice and the predicted chunk count.

**Built (2026-12-09):**
- The `xdis-media` crate holds the probe and the planner.
- The ledger's `probes` table (schema V4) keeps each probe, keyed by file stamp and probe version.
- The commands are `xdis probe PATH…` and `xdis plan --explain [--method] [--chunk SECS] PATH…`.

Open GOPs are found from packet order alone: a keyframe is open when a later packet in its GOP has an earlier
pts. A sample of the Criterion folder (1080p, 2.4 TiB, 267 films, nearly all H.264) shows why this matters:
- **x264 encodes:** every GOP is closed, with a keyframe about every 10 s.
- **Blu-ray remuxes:** a keyframe every 1 s, but about 9 in 10 are open. Only the closed ones, about every 8 s,
  are cut points.

## F2. Splitting a video into chunks (L)

- **F2.1: Keyframe chunks, stream-copied.** As the operator, I want the cheapest correct split.
  *AC:*
  - Split points are source IDR frames, merged to reach a target length (default 30 s, configurable 5–120 s).
  - The coordinator cuts with `ffmpeg -c copy -f segment` (video only). The sum of segment packet counts must
    equal the source's.
  - Each segment is one task. It is pushed as soon as it is cut, not after the whole file is split.
- **F2.2: Scene detection.** As the operator, I want chunks to start at scene cuts, where a new keyframe costs
  least.
  *AC:*
  - Scene detection runs as its own task (the F4 pass level) on any worker, using the `av-scenechange` crate
    (what av1an uses) or ffmpeg's `scdet` filter.
  - Its output is a list of frame numbers in the ledger.
  - Very long scenes are split at `--max-scene` and very short ones merged up to `--min-scene`.
  - Detection on a downscaled decode (as av1an's fast mode does) is the default.
- **F2.3: Frame-exact chunks without re-splitting.** As the operator, I want scene chunks even when scene cuts
  are not source keyframes.
  *AC:*
  - For a chunk spanning frames [a, b), the coordinator sends the stream-copied segment that starts at the
    last IDR at or before a and ends at the first IDR after b. This is padded, compressed source.
  - The worker decodes it, drops the frames before a and after b (`-vf trim=start_frame:end_frame`, or a frame
    server such as ffms2 or BestSource for exact seeking), and encodes exactly the frames [a, b).
  - The encoded chunk's frame count must equal b − a.
  - The padding costs a little transport and decode, never extra encode.
- **F2.4: Open GOP and B-frame hazards.** *AC:*
  - Sources with open GOPs are cut only at IDR frames (F2.1), or use F2.3, which decodes from a clean IDR.
  - A test set includes open-GOP HEVC, VC-1, MPEG-2 with field-coded frames, and VFR phone video. Each must
    concatenate to the exact source frame count with monotonic timestamps.
- **F2.5: Interlaced and telecined sources.** *AC:* deinterlacing or inverse telecine runs inside each chunk's
  filter chain. Chunks start on a frame whose cadence the filter can pick up. Mixed-cadence sources fall back to
  whole-file encoding unless the job forces chunks.

**Built (2026-12-09): F2.1–F2.4.** F2.5 is not built: interlaced sources still plan as whole files.
- **F2.1 and F2.3, `xdis split SOURCE --out DIR`:**
  - It cuts the video stream once by stream copy, into segments that start at closed keyframes, using
    `-segment_frames` with the keyframes' packet numbers.
  - It checks every segment's packet count against the probe.
  - It writes `chunks.json`, which lists each chunk's segments and its `trim` filter.
  - Keyframe chunks are whole segments. A scene chunk is padded to the closed keyframes around it and trimmed
    on the worker.
- **F2.2, `xdis scenes PATH…`:**
  - It runs ffmpeg's `scdet` on a 360-line decode, and keeps the cut frames in the ledger (the `scenes` table)
    per file stamp and detector settings.
  - `plan` and `split` use the newest list. `auto` prefers scene chunks when a list exists.
  - A scene longer than the longest chunk is cut at a closed keyframe, or else at the target.
- **Still to do:**
  - Detection runs where the command runs, not yet as a task on a worker.
  - Segments are pushed after the whole split, not as each one is cut.
  - The closed and open GOP H.264 round trips passed on 2026-12-10. The additional HEVC, VC-1, field-coded
    MPEG-2 and VFR cases from F2.4 are still open.

## F3. Encoding chunks (L)

- **F3.1: The chunk task.** *AC:*
  - A chunk task runs the job's encoder argv on its frames: ffmpeg with `libsvtav1`, `libaom-av1`,
    `librav1e` or `libx265`, or a standalone encoder (`SvtAv1EncApp`, `aomenc`, `x265`) fed from ffmpeg by a
    local pipe on the worker.
  - Every chunk starts with a keyframe.
  - Output is a raw or IVF bitstream, or MKV, plus a manifest: frame count, size, xxh3, and the encoder's own
    statistics.
- **F3.2: Threads per chunk.** As the operator, I want the most frames per second from each machine.
  *AC:*
  - Each AV1 chunk reserves the declared `--cpus-per-task` against its host's slot budget (P6.1).
    This is separate from SVT-AV1's `--lp` level, which stays the same on every host for the job.
  - Calibration of per-host slot budgets at fixed encoding flags, and storing those measurements per
    encoder and preset, remain open.
- **F3.3: Rate control that works across chunks.** *AC:*
  - Only CRF or CQ modes are allowed for chunked jobs, unless F5 sets a per-scene value.
  - Two-pass is allowed, per chunk.
  - VBV or bitrate caps apply per chunk, with a warning that the file-level cap is not guaranteed.
- **F3.4: Grain synthesis.** *AC:*
  - AV1 film grain (`--film-grain` in SVT-AV1 and aomenc, or a photon-noise table as av1an generates) is applied
    the same way in every chunk.
  - A grain table, if used, is generated once per file and shipped to workers as a base file.
- **F3.5: HDR and Dolby Vision.** · **AV1 Done 2026-12-10 12:36:36 CST** *AC:*
  - HDR10 mastering and light-level metadata are passed to every chunk's encoder from the probe.
  - HDR10+ dynamic metadata is split per chunk by frame range (with `hdr10plus_tool`) and injected per chunk.
  - Dolby Vision RPUs are extracted once, cut per chunk (with `dovi_tool editor` and frame ranges), and injected
    into each encoded chunk (HEVC), or carried as supported for AV1.
  - A test checks that the final file's per-frame metadata matches the source.
  - AV1 uses native FFmpeg frame side data instead of separate extract, trim and injection tools. HDR10+
    selects libaom-av1. Dolby Vision converts single-layer HEVC 8.1/8.4 to AV1 10.1/10.4. The HEVC
    output path and conversion of enhancement layers remain out of scope for `xdis av1`.
- **F3.6: Same encoder everywhere.** · **Done 2026-12-10 09:44:32 CST**
  *AC:*
  - Compare the complete version token from `ffmpeg -version` and check that the requested encoder is available.
  - Build the encode argv once from the job settings and use the same encoding flags on every host. Input and
    trim arguments differ by chunk. Do not compare the bitstreams generated on two architectures.
  - Reject an explicitly selected host with a different version before encoding. Whole-job output checks still
    have to pass before publication.

## F4. Other passes worth spreading (M)

- **F4.1: Audio as its own task.** *AC:*
  - Each audio stream is a task: copy, or encode (Opus, AAC) with the job's settings.
  - Loudness normalization uses two-pass `loudnorm`: the analysis pass is one task and the encode another, run on
    any host.
  - Audio runs alongside video chunks, never after them.
- **F4.2: Subtitles, chapters and attachments.** *AC:* these are copied at mux time from the source (F6), with no
  task of their own. Bitmap subtitles (PGS) are copied as they are. OCR to text is an optional task type.
- **F4.3: Analysis passes.** *AC:* scene detection (F2.2), crop detection (`cropdetect` on samples spread through
  the file), black-frame detection and HDR peak analysis run as tasks on spans of the source. Their results are
  merged on the coordinator.
- **F4.4: Renditions.** · **Done 2026-12-10 12:56:38 CST** As the operator, I want an ABR ladder made in parallel.
  *AC:*
  - A job can list renditions (resolution, codec, quality). Each rendition of each chunk is its own task.
  - Packaging to HLS or DASH (`ffmpeg -f hls`, or `shaka-packager`) runs once at the end on the coordinator.
  - Implemented with `xdis ladder --spec`. One FFmpeg DASH mux pass can emit both static DASH and HLS
    playlists over shared fragmented MP4 media.
- **F4.5: Thumbnails and previews.** *AC:* sprite sheets and preview clips run as small tasks on spans of the file,
  and are joined on the coordinator.

## F5. Quality targets per scene (L) · Implemented 2026-12-10 12:09:04 CST

av1an's target-quality mode encodes short probes of each scene at a few CRF values, measures them, and picks the
CRF that meets the target. Each probe is an independent task, which suits xdis well.

- **F5.1: Probe tasks.** · **Done 2026-12-10 12:09:04 CST** *AC:*
  - For each scene, the planner creates probe tasks: encode the scene, or a sample of it, at a CRF; then
    measure it against the source.
  - Probes run on any worker. The coordinator fits the scores and picks the CRF for the scene's final encode
    task.
  - The search is a bounded binary search or an interpolation (default: at most 4 probes per scene), recorded in
    the ledger.
- **F5.2: Metrics.** · **CPU metrics Done 2026-12-10 12:09:04 CST**, CUDA hardware verification open. *AC:*
  - VMAF (libvmaf in ffmpeg, with the model shipped as a base file), SSIMULACRA2 and XPSNR can be chosen.
  - Metrics run on worker CPUs. A GPU (CUDA VMAF) is used where a worker has the `gpu` tag.
  - The target is a score at a percentile over frames (for example, the 5th percentile of VMAF ≥ 93), not only
    the mean.
- **F5.3: Zones.** · **Done 2026-12-10 12:09:04 CST** *AC:* a job file can set per-scene or per-range overrides (CRF, preset, grain, filters), as
  av1an's zones file does. Overrides apply after the target-quality choice.
- **F5.4: Report.** · **Done 2026-12-10 12:09:04 CST** *AC:* after a file, `xdis report FILE` shows, per scene: the frames, the chosen CRF, the score,
  the size and the host that encoded it. It is also kept as JSON beside the run log.

## F6. Joining and checking (M)

- **F6.1: Concatenate.** *AC:*
  - Encoded chunks are joined in frame order with the concat demuxer and `-c copy`, or with mkvmerge `+` appends.
    The job can pick either.
  - IVF chunks are concatenated as bitstreams, then muxed.
  - Audio, subtitles, chapters, attachments and global metadata come from the source (`-map_metadata 0
    -map_chapters 0`).
  - The start time and the container's timing are restored from the probe.
- **F6.2: Verify before publishing.** *AC:* the output must pass all of these, or it is not published:
  - The frame count equals the source's (or the trimmed range's).
  - The duration differs by at most one frame.
  - Packet timestamps are monotonic, checked by a scan.
  - A decode of 2 seconds around every chunk boundary succeeds with no errors (`-f null`).
  - Audio and video durations agree within 50 ms.
  - Then the file is published through E6, beside or in place of the source, as E9 publishes.
- **F6.3: Boundary quality.** *AC:* with a quality target (F5), the metric is also computed on the 1 second either
  side of each boundary. A boundary scoring well below its neighbors is reported. A chunk can be re-encoded with
  an overlap as a fix (`--repair-boundaries`).

## F7. Moving bytes for video (M)

- **F7.1: Push chunks, not files.** *AC:*
  - Source segments go to workers as they are cut, under E9.2's scratch limits.
  - The scheduler prefers to give a host the next chunk of a file it already has segments of. That keeps a
    file's chunks together when sources are cached (F7.2).
- **F7.2: A source cache per worker.** *AC:*
  - For F2.3 (padded chunks), a worker that will run many chunks of one file can receive the whole source once
    (content-addressed, as backlog-parallel.md P4.4), and cut its own segments locally.
  - The planner chooses between whole-file and per-chunk transfer from the file size, the chunk count per host
    and the link speed.
- **F7.3: Shared storage.** *AC:* with shared paths (backlog-parallel.md P4.5), workers read the source and seek
  in place. Nothing is pushed, and only the encoded chunks come back.
- **F7.4: Byte-range reads.** *AC:* where no share exists, a worker can fetch byte ranges of the source from the
  coordinator through xs-rs (or a range request), so F2.3's padded segments need no cutting on the coordinator.
  This is a stretch goal, worth it only if F2.1's cutting shows up as a bottleneck.

## F8. GPU and hardware encoders (M)

- **F8.1: Hardware encoders as capabilities.** *AC:*
  - Workers report NVENC, QSV, VAAPI and AMF encoders they can open (by trying a 1-frame encode at start).
  - Jobs that use them run only there.
  - Slots for hardware encoders equal the device's session limit, separate from CPU slots.
- **F8.2: Mixed jobs.** *AC:* a job can send fast hardware previews (proxies) to the GPU host while CPU hosts run
  the final AV1 encode of the same files. These are two renditions (F4.4) with different capability needs.
- **F8.3: GPU filters.** *AC:* scale, tonemap and denoise filters on CUDA, OpenCL or Vulkan run where available.
  The same job falls back to CPU filters elsewhere, only when the job allows mixing (outputs differ).

## F9. Running it (M)

- **F9.1: A command for the common case.** · **Done 2026-12-10 12:09:04 CST** As the operator, I want one line for the usual AV1 encode.
  *AC:*
  - `xdis av1 --crf 30 --preset 4 --output DIR SOURCE…` builds a chunked job with sensible defaults: SVT-AV1,
    scene chunks, Opus audio, copied subtitles, MKV output, and the checks in F6.2.
  - `--target vmaf:93` switches to F5.
  - `--dry-run` prints the plan, chunk count and hosts without contacting workers. Passing
    `--estimate-fps` with a measured fleet rate adds an encode-time estimate. Unmeasured estimates
    remain unknown.
- **F9.2: Job files.** *AC:* the E9 TOML form gains `kind = "ffmpeg-chunked"` with sections for video (encoder,
  argv, threads, rate control, grain), audio streams, chunking (method, lengths), quality target and zones. Unknown
  keys are an error.
- **F9.3: The live view.** · **Done 2026-12-10 11:52:35 CST**
  *AC:*
  - The open-units box shows each file's chunks as a strip: planned, pushed, encoding (with host), pulled,
    verified.
  - The file's fps (frames encoded per second, across hosts) and the ETA come from frames, not tasks.
  - A chunk's own fps is shown while it encodes.
- **F9.4: Resume and changes.** *AC:*
  - A rerun reuses every encoded chunk whose source span, argv and encoder fingerprint are unchanged.
  - Changing the CRF of one zone re-encodes only the scenes in that zone.

---

## 4. Experiments to run first

### First end-to-end slice, 2026-12-10

- `xdis av1` now runs one SVT-AV1 chunk at a time per participating host. It reuses the F1/F2 probe, scene
  list and stream-copy layout, runs FFmpeg through the suite's SSH connection, and transfers compressed bytes
  only. It does not require an xdis binary on the remote host. Worker version and encoder flags, source stamp
  and frame span identify the cached chunks. The ledger records frame count, size, xxh3, elapsed time and host.
- Opus audio encodes alongside video work on the coordinator. The coordinator joins the AV1 stream, muxes
  prepared Opus (or the original audio), and copies subtitles, chapters, attachments and metadata.
  It decodes the candidate, checks frame timestamps and packet order and checks
  audio alignment before publishing without overwriting. The initial scope is progressive SDR, CFR,
  yuv420p/yuv420p10le and a zero-start timeline. VFR, interlace, HDR and edit lists are refused for now.
- Test fixtures used x86-64 locally and aarch64 on `neo.local`, with separate binaries from the same BtbN
  `n9.1-34-g0cad0744d7-20261210` release. A generated 28-second 23.976 fps clip produced 672 decoded frames
  across eight chunks: `neo.local` encoded two chunks (192 frames), and the coordinator encoded the other six.
  The output contained AV1 and Opus, preserved the input title, and passed frame and audio timing checks.
- A second clip had four scene cuts between source keyframes. Six chunks decoded 192 extra source frames
  as padding; the output still had exactly 672 frames. `neo.local` encoded three chunks (381 output frames).
  Selecting neo's original 7.1.5 install failed before encoding. After corrupting one cached chunk in the first
  run, the rerun reused seven and encoded only the damaged chunk, successfully joining chunks from both CPUs.
- This is the first slice of F3, F6, F7 and F9, not the throughput study below. Audio and scene analysis still
  run on the coordinator; independently scheduled audio streams and loudness passes are still open.
  Transfer starts after splitting. VMAF targets and HDR were added later in F5 and F3.5.
  General job files, extra packaging, and the E9 worker integration remain open.

### AV1 weighted slots · Done 2026-12-10 10:44:52 CST

- `--cpus-per-task` reserves slots per chunk. `--local-slots` and `--host-slots DEST=N`
  set independent host budgets. One chunk is seeded on each available host before filling
  extra lanes, then each free lane takes the next chunk. Changing budgets does not change
  encoding arguments or invalidate verified chunks.
- Verified on the coordinator and aarch64 `neo.local` with the same FFmpeg
  `n9.1-34-g0cad0744d7-20261210`, SVT-AV1 preset 7, CRF 30 and `lp=2`. With two slots
  per chunk, the coordinator's two-slot budget peaked at one FFmpeg process, while Neo's
  five-slot budget peaked at two processes and four reserved slots. Both completed three
  chunks. Process instrumentation confirmed one shared argv template apart from the trim
  spans. The final MKV decoded to all 672 frames. No bitstream equality was checked.

### AV1 live chunk view · Done 2026-12-10 11:52:35 CST

- AV1 publishes an output-scoped `live-av1.json`; the built-in dashboard and `xdis view --file`
  show its chunk strip, hosts, slot use, per-chunk FPS and frame-based encode ETA. JSON progress has
  the same frame counts and worker states. Cached frames do not inflate measured throughput.
- Verified against `neo.local` using the same FFmpeg version and encoder arguments with a 672-frame
  CFR clip. Captured timed snapshots with positive per-chunk FPS on Neo and non-null fleet ETA while
  encoding, verified the push/encode/pull transitions, and drew the open-videos panel in a separate
  terminal. The final MKV decoded to all 672 frames.
- The common `xdis av1` command and dry-run estimate are in place. The quality target option landed with F5.

### Per-scene AV1 quality targets · Implemented 2026-12-10 12:09:04 CST

- Weighted worker lanes run up to four short searches per scene by default. The ledger records the
  sampled span, CRF, percentile result, and worker for each probe. The coordinator requests the
  highest measured passing CRF, or the best measured score when no probe passes. The final report
  records actual metric scores and flags misses, including misses caused by explicit zone overrides.
- A mixed local and `neo.local` run at p5 VMAF 93 published all 672 expected frames, with all five
  final scenes at or above target. Neo ran 8 of 16 probes and encoded 2 of 5 final scenes. Both hosts
  used FFmpeg `n9.1-34-g0cad0744d7-20261210` and the same encoder-argument template. Changing one
  scene's zone reused all probes and the other four verified encodes.
- XPSNR and SSIMULACRA2 were also tested on both machines. CUDA VMAF is selected with
  `--gpu-host`. The missing-filter preflight was exercised, but the scoring path still needs a CUDA host.

### AV1 HDR preservation · Done 2026-12-10 12:36:36 CST

- The coordinator scans HDR metadata in decoded frame order. FFmpeg's frame trims carry HDR10+
  and Dolby Vision into the encoder without external metadata extraction or injection. It compares
  static source values, color tags and dynamic metadata against each verified chunk and the joined file.
- Tested with matching FFmpeg `n9.1-34-g0cad0744d7-20261210` builds and matching encoder arguments
  on the coordinator and `neo.local`. The joined files preserved 12 HDR10+ frames with three
  distinct payloads, 120 Dolby Vision 8.1 frames as AV1 10.1, and 100 Dolby Vision 8.4 frames as
  AV1 10.4. Neo encoded 6, 59, and 53 frames respectively. Re-encoding the AV1 Dolby Vision
  outputs also preserved every RPU. No bitstream equality was required.
- The HDR10+ regression fixture has no dynamic metadata in the opening frames. It tests a cut
  inside a GOP and confirms that stripping dynamic metadata at final mux leaves no published file.
- Source fixtures for the fleet test came from the [FFmpeg HEVC tests](https://fate-suite.ffmpeg.org/hevc/)
  and the [Chromium media tests](https://chromium.googlesource.com/chromium/src/media/+/refs/heads/main/test/data/).

### Rendition ladders · Done 2026-12-10 12:56:38 CST

- A common source-frame grid supplies separate weighted tasks for each rendition and segment.
  The coordinator checks the final frame counts, segment boundaries, codecs, resolutions and
  shared audio before atomically publishing the package. Verified chunks are reusable.
- On `neo.local` and the coordinator, two AV1, one AVC and one HEVC renditions each decoded to
  78 frames with switch points at frames 0 and 48. Each host encoded one segment of every
  rendition. Instrumentation confirmed FFmpeg `n9.1-34-g0cad0744d7-20261210` on both and the
  same args per rendition apart from frame trims (48- and 30-frame segments). Only the coordinator
  ran packaging, once for both manifests. No byte-exact check was required.
- Tested HLS-only, DASH-only, HEVC codec signaling in both manifests, reuse after changing a
  rendition's CRF, and refusal to publish a package missing a media fragment. This initial
  ladder path is SDR with shared AAC.

### File scheduling for video batches · Done 2026-12-10 15:15:47 CST

- `xdis av1` and `xdis ladder` now assign inputs to file lanes when a batch contains more than one
  file. A lane holds its slot reservation through publication and takes the next queued file when
  free. All of a file's video tasks use its assigned worker. The coordinator still verifies and
  muxes or packages the result. Single-input auto scheduling still spreads chunks across hosts.
- Verified with two inputs and matching FFmpeg on the coordinator and `neo.local` for both
  commands. Each host encoded one entire input's video work. Explicit `--schedule chunks` spread
  each input across both hosts again.

### Remaining performance experiments

Measure on the two real machines (7950X and 7900X, 1 GbE) before committing to the design:

1. **Scaling of one encoder.** SVT-AV1 at presets 4, 6 and 8 on a 1080p and a 4K clip, with `--lp` 1, 2, 4, 8 and
   16. Plot fps per core. The aim is to find where chunked encoding beats one big instance.
2. **Chunk count per host.** At the best `--lp`, run 1 to 24 chunk encodes at once per host. Find the throughput
   knee, and memory per instance (4K AV1 at slow presets can need several GB each).
3. **Split costs.** Time F2.1 (stream copy) and F2.3 (padded segment plus trim) on a 2-hour remux. Measure bytes
   sent, coordinator CPU, and worker decode overhead.
4. **Network.** Push a 30 GB remux's chunks to apollo while it encodes. Check that the 1 GbE link stays below 30%
   of the time apollo spends encoding, at presets 4 and 8.
5. **Boundary visibility.** Encode a film with 10 s, 30 s and 60 s chunks at the same CRF. Compare the total size
   with a single-instance encode (expect a small increase from extra keyframes). Measure VMAF around boundaries.
6. **Target quality cost.** Compare total encode time and size, CRF-fixed versus F5 at 4 probes per scene, for 3
   films of different kinds (animation, grainy film, dark scenes).

The results go into this file, and decide F3.2's defaults, F2's default chunk length and whether F7.2 is
needed.

## 5. Suggested order

1. **F1 and F2.1:** probe and keyframe chunks, with **F3.1, F3.3 and F6:** encode, join, verify. This is plan.md
   §8 made real, and already spreads one file across both machines.
2. **F4.1:** audio as a separate task. Small, and removes a serial step.
3. **F2.2 and F2.3:** scene chunks, frame-exact.
4. **F3.2, after backlog-parallel.md P6.1:** weighted slots and threads per chunk.
5. **F9.1 and F9.3:** the `xdis av1` command and the chunk view.
6. **F5:** target quality per scene.
7. **F3.5:** HDR10+ and Dolby Vision.
8. **F4.4, F7.2–F7.4, F8:** renditions, source caches, byte ranges, GPU work.

## 6. Not planned

- Distributed decoding for playback, and live or real-time encoding.
- Splitting one frame across machines (tiles across hosts): the bitstream must come from one encoder instance.
- Editing or filters that need the whole timeline at once (for example, two-pass stabilization), beyond running
  them unsplit as whole-file tasks.
