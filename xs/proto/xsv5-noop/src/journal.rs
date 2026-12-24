//! Change journals. On macOS this is the FSEvents history fseventsd keeps on every local
//! volume across reboots: replaying it since the last sync's event ID names every directory
//! that changed, so a no-op needs no tree walk at all.
//!
//! A replay ends at a *fence*: after the historical stream starts, we create a file in the
//! index cache and wait for its event. The kernel queues fsevents in order, so every change
//! made before the fence has been delivered once the fence arrives, and the fence's event ID
//! is the exact cut the next replay starts from.

#[cfg(not(target_os = "macos"))]
use std::io;
#[cfg(not(target_os = "macos"))]
use std::path::Path;

pub struct Event {
    pub path: Vec<u8>,
    pub must_scan_subdirs: bool,
}

pub struct Replay {
    pub events: Vec<Event>,
    pub fence_id: u64,
    /// Set when the journal lost information and the index must be rebuilt by a walk.
    pub must_rebuild: Option<String>,
}

const DATA_FIRMLINK: &[u8] = b"/System/Volumes/Data";

/// The path relative to `root`, if it lies inside it (or is an alias of it through the data
/// volume's firmlink).
pub fn relative(root: &[u8], path: &[u8]) -> Option<Vec<u8>> {
    let mut p = path;
    while p.len() > 1 && p.ends_with(b"/") {
        p = &p[..p.len() - 1];
    }
    let try_prefix = |p: &[u8]| -> Option<Vec<u8>> {
        if p == root {
            Some(Vec::new())
        } else if p.len() > root.len() && p.starts_with(root) && p[root.len()] == b'/' {
            Some(p[root.len() + 1..].to_vec())
        } else {
            None
        }
    };
    try_prefix(p).or_else(|| p.strip_prefix(DATA_FIRMLINK).and_then(|q| try_prefix(q)))
}

#[cfg(not(target_os = "macos"))]
pub fn volume_uuid(_root: &Path, _dev: i64) -> Option<[u8; 16]> {
    None
}

#[cfg(not(target_os = "macos"))]
pub fn replay(_root: &Path, _cache: &Path, _since: Option<u64>) -> io::Result<Replay> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "no change journal on this platform",
    ))
}

#[cfg(target_os = "macos")]
pub use mac::{replay, volume_uuid};

#[cfg(target_os = "macos")]
mod mac {
    use super::{Event, Replay};
    use std::ffi::{c_void, CStr};
    use std::io;
    use std::os::raw::c_char;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::{Condvar, Mutex};
    use std::time::{Duration, Instant};

    type CFRef = *const c_void;
    type Callback =
        extern "C" fn(*const c_void, *mut c_void, usize, *mut c_void, *const u32, *const u64);

    #[repr(C)]
    struct StreamContext {
        version: isize,
        info: *mut c_void,
        retain: *const c_void,
        release: *const c_void,
        copy_description: *const c_void,
    }

    #[repr(C)]
    struct CFArrayCallBacks {
        version: isize,
        retain: *const c_void,
        release: *const c_void,
        copy_description: *const c_void,
        equal: *const c_void,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CFUUIDBytes([u8; 16]);

    #[link(name = "CoreServices", kind = "framework")]
    extern "C" {
        fn FSEventStreamCreate(
            alloc: CFRef,
            cb: Callback,
            ctx: *const StreamContext,
            paths: CFRef,
            since: u64,
            latency: f64,
            flags: u32,
        ) -> *mut c_void;
        fn FSEventStreamSetDispatchQueue(s: *mut c_void, q: *mut c_void);
        fn FSEventStreamStart(s: *mut c_void) -> u8;
        fn FSEventStreamStop(s: *mut c_void);
        fn FSEventStreamInvalidate(s: *mut c_void);
        fn FSEventStreamRelease(s: *mut c_void);
        fn FSEventsCopyUUIDForDevice(dev: i32) -> CFRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFStringCreateWithBytes(
            alloc: CFRef,
            bytes: *const u8,
            n: isize,
            enc: u32,
            external: u8,
        ) -> CFRef;
        fn CFArrayCreate(
            alloc: CFRef,
            vals: *const CFRef,
            n: isize,
            cb: *const CFArrayCallBacks,
        ) -> CFRef;
        static kCFTypeArrayCallBacks: CFArrayCallBacks;
        fn CFRelease(r: CFRef);
        fn CFUUIDGetUUIDBytes(u: CFRef) -> CFUUIDBytes;
    }

    extern "C" {
        fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> *mut c_void;
        fn dispatch_release(o: *mut c_void);
    }

    const UTF8: u32 = 0x0800_0100;
    const SINCE_NOW: u64 = u64::MAX;
    const CREATE_NO_DEFER: u32 = 0x02;
    const CREATE_WATCH_ROOT: u32 = 0x04;
    const CREATE_FILE_EVENTS: u32 = 0x10;
    const EV_MUST_SCAN_SUBDIRS: u32 = 0x01;
    const EV_USER_DROPPED: u32 = 0x02;
    const EV_KERNEL_DROPPED: u32 = 0x04;
    const EV_IDS_WRAPPED: u32 = 0x08;
    const EV_HISTORY_DONE: u32 = 0x10;
    const EV_ROOT_CHANGED: u32 = 0x20;
    const EV_MOUNT: u32 = 0x40;
    const EV_UNMOUNT: u32 = 0x80;

    struct Inner {
        history_done: Option<Instant>,
        fence_at: Option<Instant>,
        events: Vec<Event>,
        fence_id: Option<u64>,
        must_rebuild: Option<String>,
    }

    struct State {
        root: Vec<u8>,
        fence: Vec<u8>,
        inner: Mutex<Inner>,
        cv: Condvar,
    }

    extern "C" fn callback(
        _s: *const c_void,
        info: *mut c_void,
        n: usize,
        paths: *mut c_void,
        flags: *const u32,
        ids: *const u64,
    ) {
        let st = unsafe { &*(info as *const State) };
        let paths = paths as *const *const c_char;
        let mut g = st.inner.lock().unwrap();
        for i in 0..n {
            let (p, f, id) = unsafe {
                (
                    CStr::from_ptr(*paths.add(i)).to_bytes(),
                    *flags.add(i),
                    *ids.add(i),
                )
            };
            if f & EV_HISTORY_DONE != 0 {
                g.history_done.get_or_insert_with(Instant::now);
                continue;
            }
            if p == st.fence.as_slice() {
                g.fence_id.get_or_insert(id);
                g.fence_at.get_or_insert_with(Instant::now);
                continue;
            }
            if g.fence_id.is_some() {
                continue; // after the cut; the next replay delivers it again
            }
            if f & EV_IDS_WRAPPED != 0 {
                g.must_rebuild.get_or_insert("event IDs wrapped".into());
            }
            if f & EV_ROOT_CHANGED != 0 {
                g.must_rebuild
                    .get_or_insert("tree root moved or was replaced".into());
            }
            let inside = super::relative(&st.root, p).is_some();
            let ancestor = st.root.starts_with(p)
                && (p.ends_with(b"/") || st.root.get(p.len()) == Some(&b'/'));
            if f & (EV_MOUNT | EV_UNMOUNT) != 0 && inside {
                g.must_rebuild
                    .get_or_insert("mount point inside the tree".into());
            }
            let scan = f & (EV_MUST_SCAN_SUBDIRS | EV_USER_DROPPED | EV_KERNEL_DROPPED) != 0;
            if scan && ancestor && !inside {
                // Coalesced above the tree: everything under the root is suspect.
                g.events.push(Event {
                    path: st.root.clone(),
                    must_scan_subdirs: true,
                });
            } else if inside {
                g.events.push(Event {
                    path: p.to_vec(),
                    must_scan_subdirs: scan,
                });
            }
        }
        if g.fence_id.is_some() {
            st.cv.notify_all();
        }
    }

    pub fn volume_uuid(root: &Path, dev: i64) -> Option<[u8; 16]> {
        // Only local volumes keep an FSEvents history.
        let c = std::ffi::CString::new(root.as_os_str().as_bytes()).ok()?;
        let mut sfs: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(c.as_ptr(), &mut sfs) } != 0
            || sfs.f_flags & libc::MNT_LOCAL as u32 == 0
        {
            return None;
        }
        let u = unsafe { FSEventsCopyUUIDForDevice(dev as i32) };
        if u.is_null() {
            return None;
        }
        let b = unsafe { CFUUIDGetUUIDBytes(u) };
        unsafe { CFRelease(u) };
        Some(b.0)
    }

    fn cfstr(b: &[u8]) -> CFRef {
        unsafe { CFStringCreateWithBytes(std::ptr::null(), b.as_ptr(), b.len() as isize, UTF8, 0) }
    }

    /// Replays every event under `root` since `since` (or none, for a fresh index) up to a
    /// fence created in `cache`.
    pub fn replay(root: &Path, cache: &Path, since: Option<u64>) -> io::Result<Replay> {
        let fence_dir = cache.join("fence");
        std::fs::create_dir_all(&fence_dir)?;
        let fence_dir = std::fs::canonicalize(&fence_dir)?;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let fence = fence_dir.join(format!("f-{}-{}", std::process::id(), nanos));
        let state = Box::new(State {
            root: root.as_os_str().as_bytes().to_vec(),
            fence: fence.as_os_str().as_bytes().to_vec(),
            inner: Mutex::new(Inner {
                history_done: None,
                fence_at: None,
                events: Vec::new(),
                fence_id: None,
                must_rebuild: None,
            }),
            cv: Condvar::new(),
        });
        let ctx = StreamContext {
            version: 0,
            info: &*state as *const State as *mut c_void,
            retain: std::ptr::null(),
            release: std::ptr::null(),
            copy_description: std::ptr::null(),
        };
        let s_root = cfstr(&state.root);
        let s_fence = cfstr(fence_dir.as_os_str().as_bytes());
        let vals = [s_root, s_fence];
        let paths =
            unsafe { CFArrayCreate(std::ptr::null(), vals.as_ptr(), 2, &kCFTypeArrayCallBacks) };
        unsafe {
            CFRelease(s_root);
            CFRelease(s_fence);
        }
        let stream = unsafe {
            FSEventStreamCreate(
                std::ptr::null(),
                callback,
                &ctx,
                paths,
                since.unwrap_or(SINCE_NOW),
                0.0,
                CREATE_NO_DEFER | CREATE_WATCH_ROOT | CREATE_FILE_EVENTS,
            )
        };
        unsafe { CFRelease(paths) };
        if stream.is_null() {
            return Err(io::Error::other("FSEventStreamCreate failed"));
        }
        let queue = unsafe { dispatch_queue_create(c"xsv5.fsevents".as_ptr(), std::ptr::null()) };
        unsafe { FSEventStreamSetDispatchQueue(stream, queue) };
        let started = unsafe { FSEventStreamStart(stream) } != 0;
        let result = if !started {
            Err(io::Error::other("FSEventStreamStart failed"))
        } else {
            let t_start = Instant::now();
            let made = std::fs::File::create(&fence).map(drop);
            let t_made = Instant::now();
            let secs = std::env::var("XSV5_FENCE_TIMEOUT")
                .ok()
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(10.0);
            let deadline = Instant::now() + Duration::from_secs_f64(secs);
            let mut g = state.inner.lock().unwrap();
            while made.is_ok() && g.fence_id.is_none() {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                g = state.cv.wait_timeout(g, left).unwrap().0;
            }
            let fence_id = g.fence_id;
            if std::env::var_os("XSV5_DEBUG").is_some() {
                let rel = |t: Option<Instant>| {
                    t.map(|t| {
                        format!(
                            "{:.1}ms",
                            t.saturating_duration_since(t_start).as_secs_f64() * 1e3
                        )
                    })
                    .unwrap_or("-".into())
                };
                eprintln!(
                    "replay: fence written {:.1}ms, history done {}, fence arrived {}",
                    t_made.duration_since(t_start).as_secs_f64() * 1e3,
                    rel(g.history_done),
                    rel(g.fence_at)
                );
            }
            drop(g);
            match (made, fence_id) {
                (Err(e), _) => Err(e),
                (Ok(()), None) => Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "FSEvents fence did not arrive",
                )),
                (Ok(()), Some(_)) => Ok(()),
            }
        };
        unsafe {
            FSEventStreamStop(stream);
            FSEventStreamInvalidate(stream);
            FSEventStreamRelease(stream);
            dispatch_release(queue);
        }
        let _ = std::fs::remove_file(&fence);
        result?;
        // The stream is stopped and invalidated, so the callback no longer runs.
        let State { inner, .. } = *state;
        let inner = inner.into_inner().unwrap();
        Ok(Replay {
            events: inner.events,
            fence_id: inner.fence_id.unwrap(),
            must_rebuild: inner.must_rebuild,
        })
    }
}
