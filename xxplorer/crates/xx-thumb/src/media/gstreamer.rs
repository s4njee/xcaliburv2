//! The helper's side of `media`: GStreamer's `playbin`, whose pictures come to us and whose
//! sound goes where the system's does.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::io::{self, BufRead};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use super::{EXIT_NO_PLAYER, Frame, MAX_HEIGHT, MAX_WIDTH, Message, Tell};
use crate::helper::{EXIT_FAILED, EXIT_OK};

type Object = *mut c_void;

#[repr(C)]
struct GError {
    domain: u32,
    code: c_int,
    message: *mut c_char,
}

/// The public start of a message: a `GstMiniObject`, then its kind.
#[repr(C)]
struct GstMessage {
    class: usize,
    counts: [c_int; 4],
    functions: [Object; 3],
    private: c_uint,
    more: Object,
    kind: c_uint,
}

/// The functions used, by their names in the three libraries.
macro_rules! library {
    ($($name:ident: fn($($argument:ty),* $(; $variadic:tt)?) $(-> $result:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Api {
            $($name: unsafe extern "C" fn($($argument),* $(, $variadic)?) $(-> $result)?,)*
        }

        impl Api {
            /// None if GStreamer isn't installed. The libraries stay loaded.
            fn load() -> Option<Self> {
                let open = |name: &CStr| {
                    let library = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW) };
                    (!library.is_null()).then_some(library)
                };
                let libraries = [
                    open(c"libgstreamer-1.0.so.0")?,
                    open(c"libgstapp-1.0.so.0")?,
                    open(c"libgobject-2.0.so.0")?,
                    open(c"libglib-2.0.so.0")?,
                ];
                let find = |name: &str| {
                    let name = CString::new(name).ok()?;
                    libraries
                        .iter()
                        .map(|library| unsafe { libc::dlsym(*library, name.as_ptr()) })
                        .find(|at| !at.is_null())
                };
                // SAFETY: the types below are the libraries' own, which don't change within
                // version 1.0 of GStreamer and 2.0 of GLib.
                Some(Self {
                    $($name: unsafe { std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn($($argument),* $(, $variadic)?) $(-> $result)?,
                    >(find(stringify!($name))?) },)*
                })
            }
        }
    };
}

library! {
    gst_init_check: fn(*mut c_int, *mut *mut *mut c_char, *mut *mut GError) -> c_int;
    gst_element_factory_make: fn(*const c_char, *const c_char) -> Object;
    gst_parse_bin_from_description: fn(*const c_char, c_int, *mut *mut GError) -> Object;
    gst_bin_get_by_name: fn(Object, *const c_char) -> Object;
    gst_filename_to_uri: fn(*const c_char, *mut *mut GError) -> *mut c_char;
    gst_element_set_state: fn(Object, c_uint) -> c_uint;
    gst_element_get_bus: fn(Object) -> Object;
    gst_bus_timed_pop_filtered: fn(Object, u64, c_uint) -> Object;
    gst_message_parse_error: fn(Object, *mut *mut GError, *mut *mut c_char);
    gst_element_query_position: fn(Object, c_uint, *mut i64) -> c_int;
    gst_element_query_duration: fn(Object, c_uint, *mut i64) -> c_int;
    gst_element_seek_simple: fn(Object, c_uint, c_uint, i64) -> c_int;
    gst_app_sink_try_pull_sample: fn(Object, u64) -> Object;
    gst_app_sink_try_pull_preroll: fn(Object, u64) -> Object;
    gst_sample_get_buffer: fn(Object) -> Object;
    gst_sample_get_caps: fn(Object) -> Object;
    gst_caps_get_structure: fn(Object, c_uint) -> Object;
    gst_structure_get_int: fn(Object, *const c_char, *mut c_int) -> c_int;
    gst_buffer_get_size: fn(Object) -> usize;
    gst_buffer_extract: fn(Object, usize, *mut c_void, usize) -> usize;
    gst_mini_object_unref: fn(Object);
    g_object_set: fn(Object, *const c_char; ...);
    g_error_free: fn(*mut GError);
}

const STATE_NULL: c_uint = 1;
const STATE_PAUSED: c_uint = 3;
const STATE_PLAYING: c_uint = 4;
const FORMAT_TIME: c_uint = 3;
const SEEK_FLUSH: c_uint = 1;
const SEEK_ACCURATE: c_uint = 1 << 1;
const SEEK_KEY_UNIT: c_uint = 1 << 2;
const MESSAGE_ENDED: c_uint = 1;
const MESSAGE_ERROR: c_uint = 1 << 1;

/// How long a wait for a picture may keep an order waiting.
const PATIENCE: Duration = Duration::from_millis(15);
const POSITION_EVERY: Duration = Duration::from_millis(100);
const MEMORY: u64 = 2 * 1024 * 1024 * 1024;

/// What the error says, which is then freed.
fn words(api: &Api, error: *mut GError) -> String {
    if error.is_null() {
        return "It can't be played".into();
    }
    // SAFETY: GLib fills in the message, and it is ours to free.
    unsafe {
        let words = CStr::from_ptr((*error).message).to_string_lossy();
        let words = words.into_owned();
        (api.g_error_free)(error);
        words
    }
}

struct Playing {
    api: Api,
    playbin: Object,
    /// Where pictures come out.
    pictures: Object,
    bus: Object,
    moving: bool,
    ended: bool,
}

impl Playing {
    fn new(api: Api, path: &Path) -> Result<Self, String> {
        let file = CString::new(path.as_os_str().as_bytes()).map_err(|error| error.to_string())?;
        // Scaled in their own shape, as a phone was held.
        let end = format!(
            "videoconvert ! videoscale ! appsink name=pictures max-buffers=1 drop=true \
             caps=\"video/x-raw,format=BGRA,width=[1,{MAX_WIDTH}],height=[1,{MAX_HEIGHT}],\
             pixel-aspect-ratio=1/1\""
        );
        let turned = CString::new(format!("videoflip video-direction=auto ! {end}")).unwrap();
        let plain = CString::new(end).unwrap();
        // SAFETY: the calls are as GStreamer documents them. `playbin` takes the sink over;
        // what is made here lasts as long as the process.
        unsafe {
            let mut error = null_mut();
            let uri = (api.gst_filename_to_uri)(file.as_ptr(), &mut error);
            if uri.is_null() {
                return Err(words(&api, error));
            }
            let playbin = (api.gst_element_factory_make)(c"playbin".as_ptr(), null());
            // Without the plugin that turns pictures they come as they are.
            let sink = [&turned, &plain].into_iter().find_map(|description| {
                let mut error = null_mut();
                let sink =
                    (api.gst_parse_bin_from_description)(description.as_ptr(), 1, &mut error);
                match error.is_null() {
                    true => Some(sink),
                    false => {
                        words(&api, error);
                        None
                    }
                }
            });
            let (false, Some(sink)) = (playbin.is_null(), sink) else {
                return Err("GStreamer's base plugins aren't installed".into());
            };
            let pictures = (api.gst_bin_get_by_name)(sink, c"pictures".as_ptr());
            let end = null::<c_char>();
            (api.g_object_set)(playbin, c"uri".as_ptr(), uri, end);
            (api.g_object_set)(playbin, c"video-sink".as_ptr(), sink, end);
            Ok(Self {
                bus: (api.gst_element_get_bus)(playbin),
                api,
                playbin,
                pictures,
                moving: true,
                ended: false,
            })
        }
    }

    fn follow(&mut self, moving: bool) {
        self.moving = moving;
        let state = if moving { STATE_PLAYING } else { STATE_PAUSED };
        // SAFETY: `playbin` is alive. A failure comes over the bus.
        unsafe { (self.api.gst_element_set_state)(self.playbin, state) };
    }

    fn seek(&mut self, to: Duration, exactly: bool) {
        let how = match exactly {
            true => SEEK_ACCURATE,
            false => SEEK_KEY_UNIT,
        };
        let to = i64::try_from(to.as_nanos()).unwrap_or(i64::MAX);
        self.ended = false;
        // SAFETY: as above.
        unsafe {
            (self.api.gst_element_seek_simple)(self.playbin, FORMAT_TIME, SEEK_FLUSH | how, to)
        };
    }

    fn obey(&mut self, what: Tell) {
        match what {
            Tell::Play => {
                if self.ended {
                    self.seek(Duration::ZERO, true);
                }
                self.follow(true);
            }
            Tell::Pause => self.follow(false),
            Tell::Seek { to, exactly } => self.seek(to, exactly),
            // SAFETY: `mute` is a gboolean.
            Tell::Mute(mute) => unsafe {
                let end = null::<c_char>();
                let mute = c_int::from(mute);
                (self.api.g_object_set)(self.playbin, c"mute".as_ptr(), mute, end);
            },
        }
    }

    /// What came over the bus: an error, or that it came to the end.
    fn news(&mut self) -> Option<Result<(), String>> {
        // SAFETY: the message is ours to let go of, and the error in it a copy.
        let news = unsafe {
            // It throws away what comes before one of these.
            let wanted = MESSAGE_ENDED | MESSAGE_ERROR;
            let message = (self.api.gst_bus_timed_pop_filtered)(self.bus, 0, wanted);
            if message.is_null() {
                return None;
            }
            let news = if (*message.cast::<GstMessage>()).kind == MESSAGE_ERROR {
                let mut error = null_mut();
                (self.api.gst_message_parse_error)(message, &mut error, null_mut());
                Err(words(&self.api, error))
            } else {
                Ok(())
            };
            (self.api.gst_mini_object_unref)(message);
            news
        };
        if news.is_ok() {
            self.follow(false);
            self.ended = true;
        }
        Some(news)
    }

    fn position(&self) -> Message {
        let time = |query: unsafe extern "C" fn(Object, c_uint, *mut i64) -> c_int| {
            let mut time = -1;
            // SAFETY: as above.
            let known = unsafe { query(self.playbin, FORMAT_TIME, &mut time) } != 0;
            u64::try_from(time).ok().filter(|_| known)
        };
        let length = time(self.api.gst_element_query_duration).map(Duration::from_nanos);
        let at = time(self.api.gst_element_query_position).map(Duration::from_nanos);
        Message::Position {
            at: match self.ended {
                true => length.or(at),
                false => at,
            }
            .unwrap_or_default(),
            length,
            playing: self.moving,
        }
    }

    /// The next picture, waiting for it a moment.
    fn picture(&self) -> Option<Frame> {
        let api = &self.api;
        let pull = match self.moving {
            true => api.gst_app_sink_try_pull_sample,
            // The one it stands still at.
            false => api.gst_app_sink_try_pull_preroll,
        };
        // SAFETY: the sample is ours to let go of; the buffer and caps are the sample's.
        unsafe {
            let sample = pull(self.pictures, PATIENCE.as_nanos() as u64);
            if sample.is_null() {
                return None;
            }
            let frame = (|| {
                let buffer = (api.gst_sample_get_buffer)(sample);
                let caps = (api.gst_sample_get_caps)(sample);
                if buffer.is_null() || caps.is_null() {
                    return None;
                }
                let shape = (api.gst_caps_get_structure)(caps, 0);
                let number = |name: &CStr| {
                    let mut number = 0;
                    let known = (api.gst_structure_get_int)(shape, name.as_ptr(), &mut number);
                    u32::try_from(number).ok().filter(|_| known != 0)
                };
                let (width, height) = (number(c"width")?, number(c"height")?);
                let size = width as usize * height as usize * 4;
                if width > MAX_WIDTH
                    || height > MAX_HEIGHT
                    || (api.gst_buffer_get_size)(buffer) != size
                {
                    return None;
                }
                let mut bgra = vec![0u8; size];
                let got = (api.gst_buffer_extract)(buffer, 0, bgra.as_mut_ptr().cast(), size);
                (got == size).then_some(Frame {
                    width,
                    height,
                    bgra,
                })
            })();
            (api.gst_mini_object_unref)(sample);
            frame
        }
    }

    /// Play until the orders end.
    fn run(&mut self, orders: &Receiver<Tell>, to: &mut impl io::Write) -> io::Result<i32> {
        self.follow(true);
        let mut last = None::<Instant>;
        loop {
            let began = Instant::now();
            if let Some(frame) = self.picture() {
                Message::Frame(frame).write(to)?;
            }
            match self.news() {
                Some(Err(why)) => {
                    Message::Failed(why).write(to)?;
                    return Ok(EXIT_FAILED);
                }
                Some(Ok(())) => {
                    self.position().write(to)?;
                    Message::Ended.write(to)?;
                }
                None => {}
            }
            // With no picture to wait for (a song, or the end) it comes back at once.
            let rest = match self.moving && began.elapsed() >= PATIENCE / 2 {
                true => Duration::ZERO,
                false => PATIENCE.saturating_sub(began.elapsed()),
            };
            let mut order = orders.recv_timeout(rest);
            let told = order.is_ok();
            loop {
                match order {
                    Ok(what) => self.obey(what),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return Ok(EXIT_OK),
                }
                order = orders.recv_timeout(Duration::ZERO);
            }
            let due = last.is_none_or(|last| last.elapsed() >= POSITION_EVERY);
            if told || (due && !self.ended) {
                self.position().write(to)?;
                last = Some(Instant::now());
            }
        }
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        // SAFETY: as above. It lets go of the sound.
        unsafe { (self.api.gst_element_set_state)(self.playbin, STATE_NULL) };
    }
}

/// Where GStreamer keeps its list of plugins. Without it each start looks at them all again.
fn plugin_list() -> Option<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")))?;
    let list = cache.join("gstreamer-1.0");
    crate::cache::ensure_dir(&list).ok()?;
    Some(list)
}

fn confine() {
    use rustix::process::{Resource, Rlimit, setrlimit};
    for (resource, most) in [(Resource::Data, MEMORY), (Resource::Core, 0)] {
        let limit = Rlimit {
            current: Some(most),
            maximum: Some(most),
        };
        let _ = setrlimit(resource, limit);
    }
}

pub fn main(path: &Path) -> i32 {
    // Plugins may print things, which must not end up between the pictures.
    let own = unsafe {
        let own = libc::fcntl(io::stdout().as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3);
        if own < 0 || libc::dup2(io::stderr().as_raw_fd(), io::stdout().as_raw_fd()) < 0 {
            return EXIT_FAILED;
        }
        std::fs::File::from_raw_fd(own)
    };
    let mut to = io::BufWriter::new(own);
    confine();
    if let Err(error) = crate::sandbox::play_only(plugin_list().as_deref()) {
        let _ = Message::Failed(format!("Can't confine the player: {error}")).write(&mut to);
        return EXIT_FAILED;
    }
    let Some(api) = Api::load() else {
        return EXIT_NO_PLAYER;
    };
    // SAFETY: no arguments is allowed.
    if unsafe { (api.gst_init_check)(null_mut(), null_mut(), null_mut()) } == 0 {
        return EXIT_NO_PLAYER;
    }
    let mut playing = match Playing::new(api, path) {
        Ok(playing) => playing,
        Err(why) => {
            let _ = Message::Failed(why).write(&mut to);
            return EXIT_FAILED;
        }
    };
    let (sender, orders) = channel();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Some(what) = Tell::parse(&line)
                && sender.send(what).is_err()
            {
                break;
            }
        }
    });
    // Written to no one, it ends too.
    playing.run(&orders, &mut to).unwrap_or(EXIT_OK)
}
