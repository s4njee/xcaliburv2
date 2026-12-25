//! Saves what the viewer receives: recordings without encoding again and still pictures (BL-306),
//! and the last 30 seconds of a session (P11.1).

use std::collections::VecDeque;
use std::ffi::{CStr, CString};
use std::os::raw::c_int;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use ffmpeg_sys_next as ff;
use streetlight_client_core::{
    Codec, KeyframeRequester, MediaSink, StreamInfo, VideoContext, VideoFrame, now_us,
};
use streetlight_proto::audio::Layout as Speakers;
use streetlight_proto::control::ColorSpace;

use crate::decode::{Decoder, Layout, Picture};

/// Each Opus packet from the server holds 5 ms.
const AUDIO_US: i64 = 5_000;
/// How much an instant replay keeps, and the most memory it may take.
const REPLAY_US: i64 = 30_000_000;
const REPLAY_BYTES: usize = 1 << 30;
/// A server sends a keyframe only when asked, and a clip can only start at one.
const KEYFRAME_EVERY: Duration = Duration::from_secs(10);
/// Packets waiting for the disk before a recording skips to the next keyframe.
const QUEUE: usize = 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Key,
    Delta,
    Audio,
}

/// Part of a stream, still encoded, and its time from the first keyframe.
struct Packet {
    data: Vec<u8>,
    us: i64,
    kind: Kind,
}

/// Turns what arrives into packets: from a keyframe on, and after a loss from the next one.
struct Feed {
    keyframes: Option<KeyframeRequester>,
    waiting: bool,
    asked: Option<Instant>,
    lost: u64,
    clock: Option<Clock>,
}

/// Video times come from the server's capture clock, sound from its arrival and length.
struct Clock {
    local0: u64,
    last_capture: u32,
    video: i64,
    audio: Option<i64>,
}

impl Feed {
    fn new(keyframes: Option<KeyframeRequester>) -> Self {
        Self {
            keyframes,
            waiting: true,
            asked: None,
            lost: 0,
            clock: None,
        }
    }

    fn restart(&mut self) {
        (self.waiting, self.clock) = (true, None);
    }

    /// Skips to the next keyframe, and asks for one now and then until it comes.
    fn skip(&mut self) {
        self.waiting = true;
        if self
            .asked
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
        {
            self.asked = Some(Instant::now());
            if let Some(keyframes) = &self.keyframes {
                keyframes.request();
            }
        }
    }

    fn video(&mut self, frame: VideoFrame, lost: u64) -> Option<Packet> {
        if lost != self.lost {
            self.lost = lost;
            self.waiting = true;
        }
        if self.waiting && !frame.keyframe {
            self.skip();
            return None;
        }
        self.waiting = false;
        let clock = self.clock.get_or_insert(Clock {
            local0: frame.received_us,
            last_capture: frame.capture_us,
            video: -1,
            audio: None,
        });
        // The server's clock wraps every 71 minutes.
        let step = frame.capture_us.wrapping_sub(clock.last_capture) as i32;
        clock.last_capture = frame.capture_us;
        clock.video = if clock.video < 0 {
            0
        } else if frame.capture_us == 0 {
            (frame.received_us.saturating_sub(clock.local0) as i64).max(clock.video + 1)
        } else {
            clock.video + i64::from(step.max(1))
        };
        Some(Packet {
            us: clock.video,
            kind: if frame.keyframe {
                Kind::Key
            } else {
                Kind::Delta
            },
            data: frame.data,
        })
    }

    fn audio(&mut self, packet: &[u8], now: u64) -> Option<Packet> {
        let clock = self.clock.as_mut()?;
        let arrived = now.saturating_sub(clock.local0) as i64;
        let us = clock
            .audio
            .filter(|next| next.abs_diff(arrived) < 150_000)
            .unwrap_or(arrived);
        clock.audio = Some(us + AUDIO_US);
        Some(Packet {
            data: packet.to_vec(),
            us,
            kind: Kind::Audio,
        })
    }

    fn audio_lost(&mut self) {
        if let Some(next) = self.clock.as_mut().and_then(|clock| clock.audio.as_mut()) {
            *next += AUDIO_US;
        }
    }
}

/// The last 30 seconds of the stream, and up to 10 more to start at a keyframe.
#[derive(Default)]
pub struct Tape {
    inner: Mutex<Reel>,
    saving: AtomicBool,
}

#[derive(Default)]
struct Reel {
    info: Option<StreamInfo>,
    feed: Option<Feed>,
    packets: VecDeque<Arc<Packet>>,
    bytes: usize,
    last_key: Option<Instant>,
}

impl Tape {
    pub(crate) fn configure(&self, info: &StreamInfo, keyframes: KeyframeRequester) {
        *self.inner.lock().unwrap() = Reel {
            info: Some(info.clone()),
            feed: Some(Feed::new(Some(keyframes))),
            ..Reel::default()
        };
    }

    pub(crate) fn video(&self, frame: VideoFrame, lost: u64) {
        let mut reel = self.inner.lock().unwrap();
        if frame.keyframe {
            reel.last_key = Some(Instant::now());
        }
        reel.refresh();
        let packet = reel.feed.as_mut().and_then(|feed| feed.video(frame, lost));
        reel.keep(packet);
    }

    pub(crate) fn audio(&self, packet: &[u8]) {
        let mut reel = self.inner.lock().unwrap();
        // The picture may be still while the sound goes on.
        reel.refresh();
        let packet = reel
            .feed
            .as_mut()
            .and_then(|feed| feed.audio(packet, now_us()));
        reel.keep(packet);
    }

    pub(crate) fn audio_lost(&self) {
        if let Some(feed) = self.inner.lock().unwrap().feed.as_mut() {
            feed.audio_lost();
        }
    }

    /// Writes the clip into `folder` from another thread, then says how it went.
    pub(crate) fn save(
        self: &Arc<Self>,
        folder: PathBuf,
        say: impl FnOnce(String) + Send + 'static,
    ) {
        if self.saving.swap(true, Ordering::AcqRel) {
            return say("still saving the last replay".into());
        }
        let (info, packets) = {
            let reel = self.inner.lock().unwrap();
            (reel.info.clone(), reel.packets.clone())
        };
        let tape = self.clone();
        std::thread::spawn(move || {
            let saved = info
                .filter(|_| !packets.is_empty())
                .context("nothing has been received yet")
                .and_then(|info| {
                    std::fs::create_dir_all(&folder)
                        .with_context(|| format!("cannot make {}", folder.display()))?;
                    let name = chrono::Local::now().format("xv %Y-%m-%d %H.%M.%S.mp4");
                    write_clip(&folder.join(name.to_string()), &info, &packets)
                });
            tape.saving.store(false, Ordering::Release);
            say(match saved {
                Ok((path, seconds)) => format!("saved {seconds:.0} s to {}", path.display()),
                Err(error) => format!("could not save the replay: {error:#}"),
            });
        });
    }
}

impl Reel {
    /// Asks for a keyframe when the last one is old, and again later if none came.
    fn refresh(&mut self) {
        if self
            .last_key
            .is_some_and(|at| at.elapsed() >= KEYFRAME_EVERY)
        {
            self.last_key = Some(Instant::now());
            if let Some(keyframes) = self.feed.as_ref().and_then(|feed| feed.keyframes.as_ref()) {
                keyframes.request();
            }
        }
    }

    fn keep(&mut self, packet: Option<Packet>) {
        let Some(packet) = packet else { return };
        let (now, key) = (packet.us, packet.kind == Kind::Key);
        self.bytes += packet.data.len();
        self.packets.push_back(Arc::new(packet));
        if self.bytes > REPLAY_BYTES {
            // Too much for 30 seconds: a shorter clip, or a fresh start without a later keyframe.
            let next = self.keys().nth(1).unwrap_or(self.packets.len());
            self.drop_first(next);
        }
        // Whole groups go once the keyframe after them is old enough to start the clip.
        if key {
            let start = self
                .keys()
                .take_while(|&at| self.packets[at].us <= now - REPLAY_US)
                .last();
            self.drop_first(start.unwrap_or(0));
        }
    }

    fn keys(&self) -> impl Iterator<Item = usize> + '_ {
        self.packets
            .iter()
            .enumerate()
            .filter(|(_, packet)| packet.kind == Kind::Key)
            .map(|(at, _)| at)
    }

    fn drop_first(&mut self, count: usize) {
        for packet in self.packets.drain(..count) {
            self.bytes -= packet.data.len();
        }
        if self.packets.is_empty()
            && let Some(feed) = self.feed.as_mut()
        {
            feed.restart();
        }
    }
}

fn write_clip(
    path: &Path,
    info: &StreamInfo,
    packets: &VecDeque<Arc<Packet>>,
) -> Result<(PathBuf, f64)> {
    let first = packets.front().context("an empty clip")?;
    let mut file = Muxer::create(path, info, &first.data)?;
    for packet in packets {
        file.write(packet, packet.us - first.us)?;
    }
    file.finish()
}

/// How a recording went: its files, its length, and why it stopped if something went wrong.
#[derive(Clone, Debug, Default)]
pub struct Recorded {
    pub files: Vec<PathBuf>,
    pub seconds: f64,
    pub error: Option<String>,
}

enum Item {
    Begin(StreamInfo),
    Packet(Packet),
}

/// Saves a stream into `path`, and when it changes size goes on in "name (2).mp4".
pub struct Recorder {
    tx: mpsc::SyncSender<Item>,
    started: Arc<AtomicBool>,
    writer: std::thread::JoinHandle<Recorded>,
}

impl Recorder {
    pub fn start(path: PathBuf) -> Result<Self> {
        container(&path)?;
        check_target(&path)?;
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let started = Arc::new(AtomicBool::new(false));
        let writer = {
            let started = started.clone();
            std::thread::Builder::new()
                .name("xv-recording".into())
                .spawn(move || write_all(&path, &rx, &started))
                .context("could not start recording")?
        };
        Ok(Self {
            tx,
            started,
            writer,
        })
    }

    /// Makes the sinks. All of them must be gone before [`Self::finish`] returns.
    pub fn sinks(&self) -> impl Fn(KeyframeRequester) -> RecordSink + Send + 'static {
        let tx = self.tx.clone();
        move |keyframes| RecordSink {
            tx: tx.clone(),
            feed: Feed::new(Some(keyframes)),
        }
    }

    /// Whether anything has been saved yet.
    pub fn started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }

    /// Whether the writer gave up, for example on a full disk.
    pub fn failed(&self) -> bool {
        self.writer.is_finished()
    }

    pub fn finish(self) -> Recorded {
        drop(self.tx);
        self.writer.join().unwrap_or_else(|_| Recorded {
            error: Some("the recording stopped unexpectedly".into()),
            ..Recorded::default()
        })
    }
}

pub struct RecordSink {
    tx: mpsc::SyncSender<Item>,
    feed: Feed,
}

impl RecordSink {
    fn send(&mut self, packet: Option<Packet>) {
        let Some(packet) = packet else { return };
        let video = packet.kind != Kind::Audio;
        if self.tx.try_send(Item::Packet(packet)).is_err() && video {
            self.feed.skip();
        }
    }
}

impl MediaSink for RecordSink {
    fn configure(&mut self, info: &StreamInfo) -> Result<()> {
        self.feed.restart();
        // Waits for room: without it the packets that follow would go into the wrong file.
        let _ = self.tx.send(Item::Begin(info.clone()));
        Ok(())
    }

    fn video(&mut self, frame: VideoFrame) {
        self.video_with_context(frame, VideoContext::default());
    }

    fn video_with_context(&mut self, frame: VideoFrame, context: VideoContext) {
        let packet = self.feed.video(frame, context.frames_lost);
        self.send(packet);
    }

    fn audio(&mut self, packet: &[u8]) {
        let packet = self.feed.audio(packet, now_us());
        self.send(packet);
    }

    fn audio_lost(&mut self) {
        self.feed.audio_lost();
    }
}

fn write_all(path: &Path, items: &mpsc::Receiver<Item>, started: &AtomicBool) -> Recorded {
    let mut done = Recorded::default();
    let mut info = None;
    let mut file: Option<(Muxer, i64)> = None;
    let mut step = |item| -> Result<()> {
        match item {
            Some(Item::Packet(packet)) => {
                if file.is_none()
                    && packet.kind == Kind::Key
                    && let Some(info) = &info
                {
                    file = Some((Muxer::create(path, info, &packet.data)?, packet.us));
                    started.store(true, Ordering::Release);
                }
                if let Some((file, start)) = file.as_mut() {
                    file.write(&packet, packet.us - *start)?;
                }
            }
            // The end of the stream, or another size.
            next => {
                if let Some((file, _)) = file.take() {
                    let (path, seconds) = file.finish()?;
                    done.files.push(path);
                    done.seconds += seconds;
                }
                if let Some(Item::Begin(next)) = next {
                    info = Some(next);
                }
            }
        }
        Ok(())
    };
    let mut result = Ok(());
    for item in items {
        result = step(Some(item));
        if result.is_err() {
            break;
        }
    }
    // After a failed write, still closes the file so that what it holds can be played.
    let end = step(None);
    done.error = result.and(end).err().map(|error| format!("{error:#}"));
    done
}

/// The FFmpeg container for a file name.
fn container(path: &Path) -> Result<&'static CStr> {
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("mp4") => Ok(c"mp4"),
        Some("mkv") => Ok(c"matroska"),
        _ => bail!("{} should end in .mp4 or .mkv", path.display()),
    }
}

/// Refuses a file that is there already, or a folder that is not.
pub fn check_target(path: &Path) -> Result<()> {
    ensure!(
        path.symlink_metadata().is_err(),
        "{} is there already",
        path.display()
    );
    let folder = parent(path);
    ensure!(folder.is_dir(), "there is no folder {}", folder.display());
    Ok(())
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// A new hidden file beside `path`, to write before it takes that name.
fn staging(path: &Path) -> Result<PathBuf> {
    let name = path.file_name().context("not a file name")?;
    for n in 0..100 {
        let staged = path.with_file_name(format!(
            ".{}.{}-{n}.part",
            name.to_string_lossy(),
            std::process::id()
        ));
        match std::fs::File::create_new(&staged) {
            Ok(_) => return Ok(staged),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("cannot write in {}", parent(path).display()));
            }
        }
    }
    bail!("cannot make a temporary file for {}", path.display())
}

/// Gives a finished file its name, or "name (2)" and on when that is taken. Never replaces a file.
fn publish(staged: &Path, path: &Path) -> Result<PathBuf> {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let extension = path.extension().unwrap_or_default().to_string_lossy();
    for n in 1..10_000 {
        let name = if n == 1 {
            path.to_path_buf()
        } else {
            path.with_file_name(format!("{stem} ({n}).{extension}"))
        };
        match std::fs::hard_link(staged, &name) {
            Ok(()) => {
                let _ = std::fs::remove_file(staged);
                return Ok(name);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            // FAT and some network disks have no links.
            Err(_) if name.symlink_metadata().is_err() => {
                std::fs::rename(staged, &name)
                    .with_context(|| format!("cannot write {}", name.display()))?;
                return Ok(name);
            }
            Err(_) => continue,
        }
    }
    bail!("no free name like {}", path.display())
}

fn check(what: &str, code: c_int) -> Result<c_int> {
    if code >= 0 {
        return Ok(code);
    }
    let mut text = [0; 128];
    let why = unsafe {
        ff::av_strerror(code, text.as_mut_ptr(), text.len());
        CStr::from_ptr(text.as_ptr()).to_string_lossy()
    };
    bail!("{what}: {why}")
}

/// Writes encoded packets into an MP4 or Matroska file.
struct Muxer {
    ctx: *mut ff::AVFormatContext,
    packet: *mut ff::AVPacket,
    staged: PathBuf,
    path: PathBuf,
    audio: bool,
    frame_us: i64,
    last: [Option<i64>; 2],
    end_us: i64,
}

// Only the thread that owns it uses the FFmpeg objects.
unsafe impl Send for Muxer {}

impl Muxer {
    /// `key` is the first keyframe, which carries the codec's setup.
    fn create(path: &Path, info: &StreamInfo, key: &[u8]) -> Result<Self> {
        let container = container(path)?;
        let speakers = Speakers::from_channels(info.audio_channels)
            .filter(|_| info.audio_sample_rate == 48_000);
        let staged = staging(path)?;
        // From here on, dropping it cleans up.
        let mut file = Self {
            ctx: ptr::null_mut(),
            packet: unsafe { ff::av_packet_alloc() },
            staged,
            path: path.to_path_buf(),
            audio: speakers.is_some(),
            frame_us: 1_000_000 / i64::from(info.fps.max(1)),
            last: [None; 2],
            end_us: 0,
        };
        ensure!(!file.packet.is_null(), "out of memory");
        // SAFETY: every pointer is checked, or belongs to the context just made.
        unsafe {
            check(
                "container",
                ff::avformat_alloc_output_context2(
                    &mut file.ctx,
                    ptr::null(),
                    container.as_ptr(),
                    ptr::null(),
                ),
            )?;
            let video = file.stream(key)?;
            (*video).codec_type = ff::AVMediaType::AVMEDIA_TYPE_VIDEO;
            (*video).codec_id = match info.codec {
                Codec::H264 | Codec::H264444 => ff::AVCodecID::AV_CODEC_ID_H264,
                Codec::Hevc => ff::AVCodecID::AV_CODEC_ID_HEVC,
                Codec::Av1 => ff::AVCodecID::AV_CODEC_ID_AV1,
                Codec::Auto => bail!("the stream has no codec"),
            };
            if info.codec == Codec::Hevc && container == c"mp4" {
                // Apple's players only take this tag.
                (*video).codec_tag = u32::from_le_bytes(*b"hvc1");
            }
            (*video).width = info.width as c_int;
            (*video).height = info.height as c_int;
            let (space, transfer, primaries) = match info.color {
                ColorSpace::Sdr709 | ColorSpace::Sdr70910 => (
                    ff::AVColorSpace::AVCOL_SPC_BT709,
                    ff::AVColorTransferCharacteristic::AVCOL_TRC_BT709,
                    ff::AVColorPrimaries::AVCOL_PRI_BT709,
                ),
                ColorSpace::Hdr10 => (
                    ff::AVColorSpace::AVCOL_SPC_BT2020_NCL,
                    ff::AVColorTransferCharacteristic::AVCOL_TRC_SMPTE2084,
                    ff::AVColorPrimaries::AVCOL_PRI_BT2020,
                ),
                ColorSpace::Sdr601Full => (
                    ff::AVColorSpace::AVCOL_SPC_SMPTE170M,
                    ff::AVColorTransferCharacteristic::AVCOL_TRC_IEC61966_2_1,
                    ff::AVColorPrimaries::AVCOL_PRI_BT709,
                ),
            };
            (*video).color_space = space;
            (*video).color_trc = transfer;
            (*video).color_primaries = primaries;
            (*video).color_range = if info.color == ColorSpace::Sdr601Full {
                ff::AVColorRange::AVCOL_RANGE_JPEG
            } else {
                ff::AVColorRange::AVCOL_RANGE_MPEG
            };
            if let Some(speakers) = speakers {
                let audio = file.stream(&opus_head(speakers))?;
                (*audio).codec_type = ff::AVMediaType::AVMEDIA_TYPE_AUDIO;
                (*audio).codec_id = ff::AVCodecID::AV_CODEC_ID_OPUS;
                (*audio).sample_rate = 48_000;
                (*audio).frame_size = 240;
                ff::av_channel_layout_default(&mut (*audio).ch_layout, speakers.channels().into());
            }
            let name = file.staged.to_str().context("the path is not Unicode")?;
            // "file:" keeps a name with a colon from being read as a protocol.
            let name = CString::new(format!("file:{name}"))?;
            check(
                "cannot write",
                ff::avio_open(
                    &mut (*file.ctx).pb,
                    name.as_ptr(),
                    ff::AVIO_FLAG_WRITE as c_int,
                ),
            )?;
            check(
                "cannot start the file",
                ff::avformat_write_header(file.ctx, ptr::null_mut()),
            )?;
        }
        Ok(file)
    }

    /// Adds a stream with its codec's setup, for the caller to describe.
    unsafe fn stream(&mut self, setup: &[u8]) -> Result<*mut ff::AVCodecParameters> {
        unsafe {
            let stream = ff::avformat_new_stream(self.ctx, ptr::null());
            ensure!(!stream.is_null(), "out of memory");
            (*stream).time_base = ff::AVRational {
                num: 1,
                den: 1_000_000,
            };
            let parameters = (*stream).codecpar;
            let padded = setup.len() + ff::AV_INPUT_BUFFER_PADDING_SIZE as usize;
            let copy = ff::av_mallocz(padded).cast::<u8>();
            ensure!(!copy.is_null(), "out of memory");
            ptr::copy_nonoverlapping(setup.as_ptr(), copy, setup.len());
            (*parameters).extradata = copy;
            (*parameters).extradata_size = setup.len() as c_int;
            Ok(parameters)
        }
    }

    fn write(&mut self, packet: &Packet, us: i64) -> Result<()> {
        let index = usize::from(packet.kind == Kind::Audio);
        if us < 0 || packet.data.is_empty() || (index == 1 && !self.audio) {
            return Ok(());
        }
        let length = if index == 1 { AUDIO_US } else { self.frame_us };
        // SAFETY: the stream exists, and FFmpeg copies data it is lent without a buffer.
        unsafe {
            let base = (**(*self.ctx).streams.add(index)).time_base;
            let micros = ff::AVRational {
                num: 1,
                den: 1_000_000,
            };
            let mut at = ff::av_rescale_q(us, micros, base);
            if let Some(last) = self.last[index] {
                // Matroska counts in milliseconds, where two frames could share one.
                at = at.max(last + 1);
            }
            self.last[index] = Some(at);
            (*self.packet).data = packet.data.as_ptr().cast_mut();
            (*self.packet).size = packet.data.len() as c_int;
            (*self.packet).stream_index = index as c_int;
            (*self.packet).pts = at;
            (*self.packet).dts = at;
            (*self.packet).duration = ff::av_rescale_q(length, micros, base);
            (*self.packet).flags = if packet.kind == Kind::Delta {
                0
            } else {
                ff::AV_PKT_FLAG_KEY as c_int
            };
            let written = ff::av_interleaved_write_frame(self.ctx, self.packet);
            ff::av_packet_unref(self.packet);
            check("cannot write", written)?;
        }
        if index == 0 {
            self.end_us = self.end_us.max(us + length);
        }
        Ok(())
    }

    /// Completes the file and gives it its name. Returns that and the length in seconds.
    fn finish(self) -> Result<(PathBuf, f64)> {
        unsafe {
            check("cannot finish the file", ff::av_write_trailer(self.ctx))?;
            check(
                "cannot finish the file",
                ff::avio_closep(&mut (*self.ctx).pb),
            )?;
        }
        std::fs::File::options()
            .write(true)
            .open(&self.staged)?
            .sync_all()?;
        let path = publish(&self.staged, &self.path)?;
        Ok((path, self.end_us as f64 / 1e6))
    }
}

impl Drop for Muxer {
    fn drop(&mut self) {
        unsafe {
            if !self.ctx.is_null() {
                ff::avio_closep(&mut (*self.ctx).pb);
                ff::avformat_free_context(self.ctx);
            }
            ff::av_packet_free(&mut self.packet);
        }
        // Gone already if it was published.
        let _ = std::fs::remove_file(&self.staged);
    }
}

/// Opus's identification header: stereo, or more channels in Vorbis order.
fn opus_head(speakers: Speakers) -> Vec<u8> {
    let mut head = b"OpusHead".to_vec();
    head.extend([1, speakers.channels()]);
    head.extend(0u16.to_le_bytes());
    head.extend(48_000u32.to_le_bytes());
    head.extend(0i16.to_le_bytes());
    let (streams, coupled, mapping) = speakers.opus();
    // `mapping` is in WAVE order: FL FR FC LFE RL RR SL SR.
    let vorbis: &[usize] = match speakers {
        Speakers::Stereo => {
            head.push(0);
            return head;
        }
        Speakers::Surround51 => &[0, 2, 1, 4, 5, 3],
        Speakers::Surround71 => &[0, 2, 1, 6, 7, 4, 5, 3],
    };
    head.extend([1, streams, coupled]);
    head.extend(vorbis.iter().map(|&wave| mapping[wave]));
    head
}

/// Decodes a stream and keeps only its newest picture, for a screenshot.
pub struct ShotSink {
    hardware: bool,
    decoder: Option<Decoder>,
    keyframes: KeyframeRequester,
    shot: Shot,
}

/// The newest picture, and when the first one came.
#[derive(Clone, Default)]
pub struct Shot(Arc<Mutex<Option<(Instant, Picture)>>>);

impl Shot {
    pub fn sinks(&self, hardware: bool) -> impl Fn(KeyframeRequester) -> ShotSink + Send + 'static {
        let shot = self.clone();
        move |keyframes| ShotSink {
            hardware,
            decoder: None,
            keyframes,
            shot: shot.clone(),
        }
    }

    /// The first picture is often coarse, so this waits a moment for better ones.
    pub fn ready(&self) -> bool {
        let shot = self.0.lock().unwrap();
        shot.as_ref()
            .is_some_and(|(first, _)| first.elapsed() >= Duration::from_millis(700))
    }

    /// Writes the picture as a PNG file. Returns its name and size in pixels.
    pub fn save(&self, path: &Path) -> Result<(PathBuf, u32, u32)> {
        let (_, picture) = self
            .0
            .lock()
            .unwrap()
            .take()
            .context("no picture arrived")?;
        let staged = staging(path)?;
        let written = write_png(&staged, &picture).and_then(|()| publish(&staged, path));
        if written.is_err() {
            let _ = std::fs::remove_file(&staged);
        }
        Ok((written?, picture.width, picture.height))
    }
}

impl MediaSink for ShotSink {
    fn configure(&mut self, info: &StreamInfo) -> Result<()> {
        self.decoder = Some(Decoder::new(info.codec, self.hardware)?);
        Ok(())
    }

    fn video(&mut self, frame: VideoFrame) {
        let Some(decoder) = self.decoder.as_mut() else {
            return;
        };
        match decoder.decode(&frame.data) {
            Ok(Some(picture)) => {
                let mut shot = self.shot.0.lock().unwrap();
                let first = shot.as_ref().map_or_else(Instant::now, |(first, _)| *first);
                *shot = Some((first, picture));
            }
            Ok(None) => {}
            Err(_) => self.keyframes.request(),
        }
    }

    fn audio(&mut self, _: &[u8]) {}
}

fn write_png(path: &Path, picture: &Picture) -> Result<()> {
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    encode_rgb(file, picture.width, picture.height, &rgb(picture))
}

/// Write a small picture without allocating a full-resolution RGB copy.
pub fn write_thumbnail(file: impl std::io::Write, picture: &Picture) -> Result<()> {
    let ratio = (640. / f64::from(picture.width))
        .min(360. / f64::from(picture.height))
        .min(1.);
    let width = (f64::from(picture.width) * ratio).round().max(1.) as u32;
    let height = (f64::from(picture.height) * ratio).round().max(1.) as u32;
    encode_rgb(
        file,
        width,
        height,
        &scaled_rgb(picture, width as usize, height as usize),
    )
}

fn encode_rgb(file: impl std::io::Write, width: u32, height: u32, rgb: &[u8]) -> Result<()> {
    let mut png = png::Encoder::new(file, width, height);
    png.set_color(png::ColorType::Rgb);
    png.set_depth(png::BitDepth::Eight);
    png.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut png = png.write_header()?;
    png.write_image_data(rgb)?;
    png.finish()?;
    Ok(())
}

/// A BT.709 limited-range picture as 8-bit RGB.
fn rgb(picture: &Picture) -> Vec<u8> {
    scaled_rgb(picture, picture.width as usize, picture.height as usize)
}

fn scaled_rgb(picture: &Picture, out_width: usize, out_height: usize) -> Vec<u8> {
    let (width, height) = (picture.width as usize, picture.height as usize);
    let (chroma_width, _) = picture.layout.chroma_size((picture.width, picture.height));
    let chroma_width = chroma_width as usize;
    // The high byte of a 10-bit sample is close enough for 8-bit output.
    let planes = &picture.planes;
    let sample = |x: usize, y: usize| -> [u8; 3] {
        let half = y / 2 * chroma_width + x / 2;
        match picture.layout {
            Layout::Nv12 => [
                planes[0][y * width + x],
                planes[1][half * 2],
                planes[1][half * 2 + 1],
            ],
            Layout::P010 => [
                planes[0][(y * width + x) * 2 + 1],
                planes[1][half * 4 + 1],
                planes[1][half * 4 + 3],
            ],
            Layout::I420 => [planes[0][y * width + x], planes[1][half], planes[2][half]],
            Layout::I444 => [0, 1, 2].map(|plane: usize| planes[plane][y * width + x]),
        }
    };
    let mut out = Vec::with_capacity(out_width * out_height * 3);
    for y in 0..out_height {
        for x in 0..out_width {
            let [luma, cb, cr] = sample(x * width / out_width, y * height / out_height);
            let luma = (f32::from(luma) - 16.0) * (255.0 / 219.0);
            let cb = (f32::from(cb) - 128.0) * (255.0 / 224.0);
            let cr = (f32::from(cr) - 128.0) * (255.0 / 224.0);
            out.extend(
                [
                    luma + 1.5748 * cr,
                    luma - 0.1873 * cb - 0.4681 * cr,
                    luma + 1.8556 * cb,
                ]
                .map(|value| value.round() as u8),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8] = include_bytes!("../tests/fixtures/gradient-10bit.hevc");

    fn info(width: u32) -> StreamInfo {
        StreamInfo {
            codec: Codec::Hevc,
            color: ColorSpace::Sdr70910,
            width,
            height: 720,
            fps: 60,
            media_port: 0,
            key: [0; 16],
            token: [0; 16],
            cursor_metadata: false,
            audio_channels: 2,
            audio_sample_rate: 48_000,
        }
    }

    fn frame(number: u32, keyframe: bool) -> VideoFrame {
        VideoFrame {
            data: KEY.to_vec(),
            frame_number: number,
            keyframe,
            // Starts just before the server's clock wraps.
            capture_us: (u32::MAX - 100_000).wrapping_add(number * 16_667),
            received_us: 1_000_000 + u64::from(number) * 16_667,
            show_us: 0,
        }
    }

    /// The streams of a file: codec, packets, first and last time in seconds, setup bytes.
    fn probe(path: &Path) -> Vec<(ff::AVCodecID, usize, f64, f64, c_int)> {
        let name = CString::new(path.to_str().unwrap()).unwrap();
        unsafe {
            let mut ctx = ptr::null_mut();
            check(
                "open",
                ff::avformat_open_input(&mut ctx, name.as_ptr(), ptr::null(), ptr::null_mut()),
            )
            .unwrap();
            let mut found = Vec::new();
            for index in 0..(*ctx).nb_streams as usize {
                let parameters = (**(*ctx).streams.add(index)).codecpar;
                found.push((
                    (*parameters).codec_id,
                    0,
                    f64::MAX,
                    0.0f64,
                    (*parameters).extradata_size,
                ));
            }
            let mut packet = ff::av_packet_alloc();
            while ff::av_read_frame(ctx, packet) >= 0 {
                let index = (*packet).stream_index as usize;
                let base = (**(*ctx).streams.add(index)).time_base;
                let at = (*packet).pts as f64 * f64::from(base.num) / f64::from(base.den);
                let stream = &mut found[index];
                stream.1 += 1;
                stream.2 = stream.2.min(at);
                stream.3 = stream.3.max(at);
                ff::av_packet_unref(packet);
            }
            ff::av_packet_free(&mut packet);
            ff::avformat_close_input(&mut ctx);
            found
        }
    }

    #[test]
    fn a_recording_keeps_time_and_starts_a_new_file_for_a_new_size() {
        for extension in ["mp4", "mkv"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join(format!("a: clip.{extension}"));
            let recorder = Recorder::start(path.clone()).unwrap();
            let mut feed = Feed::new(None);
            for size in [1280, 640] {
                feed.restart();
                recorder.tx.send(Item::Begin(info(size))).unwrap();
                // Not a keyframe: nothing can start here.
                assert!(feed.video(frame(0, false), 0).is_none());
                for n in 1..=60 {
                    let video = feed.video(frame(n, n == 1), 0).unwrap();
                    recorder.tx.send(Item::Packet(video)).unwrap();
                    let audio = feed.audio(&[0xfc, 0xff, 0xfe], 1_000_000 + u64::from(n) * 16_667);
                    recorder.tx.send(Item::Packet(audio.unwrap())).unwrap();
                }
            }
            let done = recorder.finish();
            assert_eq!(done.error, None);
            assert_eq!(done.files.len(), 2, "{:?}", done.files);
            assert_eq!(done.files[0], path);
            assert!((done.seconds - 2.0).abs() < 0.01, "{}", done.seconds);
            for file in &done.files {
                let streams = probe(file);
                let (codec, packets, first, last, setup) = streams[0];
                assert_eq!((codec, packets), (ff::AVCodecID::AV_CODEC_ID_HEVC, 60));
                assert!(
                    first < 0.001 && (last - 59.0 / 60.0).abs() < 0.002,
                    "{last}"
                );
                assert!(setup > 20, "no codec setup");
                assert_eq!(streams[1].0, ff::AVCodecID::AV_CODEC_ID_OPUS);
                assert!(streams[1].1 >= 59);
            }
            assert_eq!(
                std::fs::read_dir(dir.path()).unwrap().count(),
                2,
                "left over"
            );
        }
    }

    #[test]
    fn a_file_that_is_there_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mp4");
        let staged = staging(&path).unwrap();
        std::fs::write(&staged, "new").unwrap();
        std::fs::write(&path, "old").unwrap();
        assert!(Recorder::start(path.clone()).is_err());
        assert!(Recorder::start(dir.path().join("clip.avi")).is_err());
        assert!(Recorder::start(dir.path().join("no/clip.mp4")).is_err());
        let published = publish(&staged, &path).unwrap();
        assert_eq!(published, dir.path().join("clip (2).mp4"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&published).unwrap(), "new");
        assert!(!staged.exists());
    }

    #[test]
    fn a_loss_skips_to_the_next_keyframe() {
        let mut feed = Feed::new(None);
        assert!(feed.video(frame(1, true), 0).is_some());
        assert!(feed.video(frame(3, false), 1).is_none());
        assert!(feed.video(frame(4, false), 1).is_none());
        let next = feed.video(frame(5, true), 1).unwrap();
        // The gap stays a gap.
        assert_eq!(next.us, 4 * 16_667);
    }

    #[test]
    fn a_replay_holds_thirty_seconds_from_a_keyframe() {
        let mut reel = Reel::default();
        for n in 0..60 * 95 {
            let kind = if n % 600 == 0 { Kind::Key } else { Kind::Delta };
            reel.keep(Some(Packet {
                data: vec![0; 10],
                us: n * 16_667,
                kind,
            }));
        }
        let first = reel.packets.front().unwrap();
        assert!(first.kind == Kind::Key);
        let held = reel.packets.back().unwrap().us - first.us;
        assert!((30_000_000..41_000_000).contains(&held), "{held}");
        assert_eq!(reel.bytes, reel.packets.len() * 10);
    }

    #[test]
    fn a_screenshot_has_the_right_colours() {
        let dir = tempfile::tempdir().unwrap();
        let shot = Shot::default();
        // BT.709 red, in 8-bit limited range.
        let picture = |layout, planes| Picture {
            width: 2,
            height: 2,
            layout,
            planes,
            hdr_luminance: Default::default(),
            decoded_us: 0,
            capture_us: 0,
        };
        for (layout, planes) in [
            (Layout::Nv12, vec![vec![63; 4], vec![102, 240]]),
            (Layout::I420, vec![vec![63; 4], vec![102], vec![240]]),
            (Layout::I444, vec![vec![63; 4], vec![102; 4], vec![240; 4]]),
            (Layout::P010, vec![[0, 63].repeat(4), vec![0, 102, 0, 240]]),
        ] {
            *shot.0.lock().unwrap() = Some((Instant::now(), picture(layout, planes)));
            let (path, ..) = shot.save(&dir.path().join("red.png")).unwrap();
            let file = std::io::BufReader::new(std::fs::File::open(path).unwrap());
            let mut reader = png::Decoder::new(file).read_info().unwrap();
            let mut out = vec![0; reader.output_buffer_size().unwrap()];
            reader.next_frame(&mut out).unwrap();
            for pixel in out.as_chunks::<3>().0 {
                assert!(
                    pixel[0] >= 253 && pixel[1] <= 2 && pixel[2] <= 2,
                    "{layout:?} {pixel:?}"
                );
            }
        }
        assert!(shot.save(&dir.path().join("none.png")).is_err());
    }
}
