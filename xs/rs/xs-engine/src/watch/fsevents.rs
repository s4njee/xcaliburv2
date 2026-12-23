//! Changes from macOS's FSEvents, as inotify's are elsewhere in `watch`.
//!
//! One stream covers the whole source, so no folder needs a watch of its own. macOS merges
//! events that are close together and may deliver one late: its flags say what happened to a
//! path at some time, and what is there now is looked up. An event too many costs a listing.
//!
//! The framework is loaded when a watch starts. Linked, it would add 1.6 ms to every run of xs.

use std::collections::HashMap;
use std::ffi::{c_char, c_void, CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use super::{parent, Pending, Shared};
use crate::filter::FilterList;

const NO_DEFER: u32 = 0x2;
const WATCH_ROOT: u32 = 0x4;
const FILE_EVENTS: u32 = 0x10;
const SINCE_NOW: u64 = u64::MAX;
const UTF8: u32 = 0x0800_0100;
/// Seconds that macOS gathers events before it hands them over.
const LATENCY: f64 = 0.1;

const MUST_SCAN: u32 = 0x1;
const HISTORY_DONE: u32 = 0x10;
const ROOT_CHANGED: u32 = 0x20;
const MOUNT: u32 = 0x40;
const UNMOUNT: u32 = 0x80;
const CREATED: u32 = 0x100;
const RENAMED: u32 = 0x800;
const MODIFIED: u32 = 0x1000;
const IS_DIR: u32 = 0x2_0000;

type Callback = extern "C" fn(*const c_void, *mut c_void, usize, *mut c_void, *const u32, *const u64);

/// `FSEventStreamContext`.
#[repr(C)]
struct Context {
    version: isize,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    description: *const c_void,
}

extern "C" {
    fn dispatch_queue_create(label: *const c_char, attributes: *const c_void) -> *mut c_void;
}

/// A function of the framework at `$library`, as the type its header gives it.
macro_rules! function {
    ($library:expr, $name:literal, fn($($arg:ty),*) $(-> $out:ty)?) => {{
        // SAFETY: the library is open and the name ends in a NUL.
        let found = unsafe { libc::dlsym($library, $name.as_ptr()) };
        if found.is_null() {
            return Err(format!("macOS has no {}", $name.to_string_lossy()));
        }
        // SAFETY: the type is the one in Apple's header for this name.
        unsafe { std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($arg),*) $(-> $out)?>(found) }
    }};
}

struct Watcher {
    /// The source without links in its path, as events name it.
    base: PathBuf,
    id: (u64, u64),
    filters: FilterList,
    /// Per-directory filter files change what is excluded below them.
    merges: Vec<Vec<u8>>,
    one_fs: bool,
    shared: Arc<Shared>,
}

/// Changes on a network drive made elsewhere are not reported.
fn is_local(path: &Path) -> bool {
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    let mut found = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: a NUL-terminated path and room for the answer, read only on success.
    unsafe { libc::statfs(name.as_ptr(), found.as_mut_ptr()) == 0 && found.assume_init().f_flags & libc::MNT_LOCAL as u32 != 0 }
}

/// Watch `source` until the process ends.
pub fn start(source: &Path, opts: &crate::protocol::Options, shared: Arc<Shared>) -> Result<(), String> {
    let cannot = |error: std::io::Error| format!("cannot start watching: {}", crate::errors::describe(&error));
    let base = std::fs::canonicalize(source).map_err(cannot)?;
    if !is_local(&base) {
        return Err("macOS does not report every change on a network drive".into());
    }
    let meta = std::fs::metadata(&base).map_err(cannot)?;
    let mut merges = opts.filters.merge_names();
    if opts.cvs_exclude {
        merges.push(b".cvsignore".to_vec());
    }
    let path = base.as_os_str().as_bytes().to_vec();
    let watcher = Watcher {
        base,
        id: (meta.dev(), meta.ino()),
        filters: opts.filters.clone(),
        merges,
        one_fs: opts.one_fs > 0,
        shared,
    };

    let file = c"/System/Library/Frameworks/CoreServices.framework/CoreServices";
    // SAFETY: a system library, opened by its full path and never closed.
    let library = unsafe { libc::dlopen(file.as_ptr(), libc::RTLD_LAZY) };
    if library.is_null() {
        return Err("cannot load macOS's CoreServices".into());
    }
    let string = function!(library, c"CFStringCreateWithBytes", fn(*const c_void, *const u8, isize, u32, u8) -> *const c_void);
    let array = function!(library, c"CFArrayCreate", fn(*const c_void, *const *const c_void, isize, *const c_void) -> *const c_void);
    let create = function!(
        library,
        c"FSEventStreamCreate",
        fn(*const c_void, Callback, *const Context, *const c_void, u64, f64, u32) -> *mut c_void
    );
    let set_queue = function!(library, c"FSEventStreamSetDispatchQueue", fn(*mut c_void, *mut c_void));
    let begin = function!(library, c"FSEventStreamStart", fn(*mut c_void) -> u8);

    // SAFETY: arguments as the headers ask. What is made here, the watcher too, is kept until
    // the process ends, so the stream can never use anything freed; the callback runs on one
    // serial queue, so it alone has the watcher.
    let started = unsafe {
        let name = string(std::ptr::null(), path.as_ptr(), path.len() as isize, UTF8, 0);
        if name.is_null() {
            return Err("the path of the source is not valid text".into());
        }
        let paths = array(std::ptr::null(), &name, 1, std::ptr::null());
        let none = std::ptr::null();
        let info = Box::into_raw(Box::new(watcher)).cast();
        let context = Context { version: 0, info, retain: none, release: none, description: none };
        let stream = create(none, on_events, &context, paths, SINCE_NOW, LATENCY, NO_DEFER | WATCH_ROOT | FILE_EVENTS);
        if stream.is_null() {
            return Err("macOS did not start reporting changes".into());
        }
        set_queue(stream, dispatch_queue_create(c"xs.watch".as_ptr(), std::ptr::null()));
        begin(stream) != 0
    };
    if started {
        Ok(())
    } else {
        Err("macOS did not start reporting changes".into())
    }
}

extern "C" fn on_events(_: *const c_void, info: *mut c_void, count: usize, paths: *mut c_void, flags: *const u32, _: *const u64) {
    // SAFETY: `info` is the watcher given to the stream and never freed. Without the flag for
    // CF types, `paths` is `count` C strings, and `flags` has one entry for each.
    let (watcher, events) = unsafe {
        let paths = std::slice::from_raw_parts(paths as *const *const c_char, count);
        let flags = std::slice::from_raw_parts(flags, count);
        let events = paths.iter().zip(flags).map(|(path, flags)| (CStr::from_ptr(*path).to_bytes(), *flags));
        (&*(info as *const Watcher), events)
    };
    watcher.take(events);
}

/// A folder on the way to a change, and the filters inside it. None if it is left out.
type Folders = HashMap<Vec<u8>, Option<(Vec<u8>, Arc<FilterList>)>>;

impl Watcher {
    fn path(&self, rel: &[u8]) -> PathBuf {
        if rel.is_empty() {
            self.base.clone()
        } else {
            self.base.join(OsStr::from_bytes(rel))
        }
    }

    fn take<'a>(&self, events: impl Iterator<Item = (&'a [u8], u32)>) {
        // Looked up before the lock: a filter file may have to be read.
        let mut seen = Pending::default();
        let mut folders = Folders::new();
        let mut noted = false;
        for (path, flags) in events {
            noted |= self.handle(path, flags, &mut seen, &mut folders);
        }
        if !noted {
            return;
        }
        let mut pending = self.shared.pending.lock().unwrap();
        pending.full |= seen.full;
        pending.root_gone |= seen.root_gone;
        pending.batch.complete.append(&mut seen.batch.complete);
        pending.batch.walk.append(&mut seen.batch.walk);
        pending.files.append(&mut seen.files);
        let now = Instant::now();
        pending.first.get_or_insert(now);
        pending.last = Some(now);
        drop(pending);
        self.shared.changed.notify_all();
    }

    /// The folder `rel`: its name as it is on disk (events may spell it as a program did, with
    /// other capitals), and the filters inside it.
    fn folder(&self, rel: &[u8], folders: &mut Folders) -> Option<(Vec<u8>, Arc<FilterList>)> {
        if let Some(found) = folders.get(rel) {
            return found.clone();
        }
        let found = if rel.is_empty() {
            Some((Vec::new(), Arc::new(self.filters.in_directory(&self.base, b"", false))))
        } else {
            self.folder(parent(rel), folders).and_then(|(_, filters)| {
                let path = self.path(rel);
                // Gone or not to be read: its removal has an event of its own.
                let meta = std::fs::symlink_metadata(&path).ok().filter(|meta| meta.is_dir())?;
                if self.one_fs && meta.dev() != self.id.0 {
                    return None;
                }
                let real = std::fs::canonicalize(&path).ok()?;
                let real = real.strip_prefix(&self.base).ok()?.as_os_str().as_bytes().to_vec();
                if filters.excluded(&real, true) {
                    return None;
                }
                let inside = if self.merges.is_empty() { filters } else { Arc::new(filters.in_directory(&path, rel, false)) };
                Some((real, inside))
            })
        };
        folders.insert(rel.to_vec(), found.clone());
        found
    }

    /// One event: what it means for the next run. True if it named something to copy.
    fn handle(&self, path: &[u8], flags: u32, pending: &mut Pending, folders: &mut Folders) -> bool {
        if flags & HISTORY_DONE != 0 {
            return false;
        }
        let base = self.base.as_os_str().as_bytes();
        let inside = path.strip_prefix(base).filter(|rest| rest.is_empty() || rest[0] == b'/' || base == b"/");
        let rel = inside.map(|rest| rest.strip_prefix(b"/").unwrap_or(rest));
        if flags & ROOT_CHANGED != 0 || rel == Some(b"") {
            let there = std::fs::symlink_metadata(&self.base).is_ok_and(|meta| (meta.dev(), meta.ino()) == self.id);
            pending.root_gone |= !there;
        }
        let Some(rel) = rel.filter(|_| flags & (MUST_SCAN | ROOT_CHANGED | MOUNT | UNMOUNT) == 0) else {
            // Events were lost, or whole trees came or went.
            pending.full = true;
            return true;
        };
        if rel.is_empty() {
            pending.complete(b"");
            return true;
        }
        let Some((dir, filters)) = self.folder(parent(rel), folders) else { return false };
        let name = rel.rsplit(|&b| b == b'/').next().unwrap_or_default();
        let is_dir = flags & IS_DIR != 0;
        if !is_dir && self.merges.iter().any(|merge| merge == name) {
            // What is excluded below may have changed.
            pending.walk(&dir);
            return true;
        }
        let child = if dir.is_empty() { name.to_vec() } else { [&dir, &b"/"[..], name].concat() };
        if filters.excluded(&child, is_dir) {
            return false;
        }
        pending.complete(&dir);
        if is_dir && flags & (CREATED | RENAMED) != 0 {
            // Its name on disk, if it is still there.
            if let Some((child, _)) = self.folder(&child, folders) {
                pending.walk(&child);
            }
        } else if !is_dir && flags & MODIFIED != 0 {
            pending.files.insert(child);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_events_ask_for_everything_and_names_are_those_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(base.join("Photos/New")).unwrap();
        let meta = std::fs::metadata(&base).unwrap();
        let watcher = Watcher {
            base: base.clone(),
            id: (meta.dev(), meta.ino()),
            filters: FilterList::default(),
            merges: Vec::new(),
            one_fs: false,
            shared: Arc::new(Shared::default()),
        };
        let see = |rel: &str, flags: u32| {
            let mut pending = Pending::default();
            let noted = watcher.handle(base.join(rel).as_os_str().as_bytes(), flags, &mut pending, &mut Folders::new());
            (noted, pending)
        };
        let set = |names: &[&str]| names.iter().map(|name| name.as_bytes().to_vec()).collect::<std::collections::BTreeSet<_>>();
        assert!(see("Photos", MUST_SCAN | IS_DIR).1.full);
        assert!(!see("Photos/a", HISTORY_DONE).0);
        let (_, pending) = see("Photos/New", CREATED | IS_DIR);
        assert_eq!((pending.batch.complete, pending.batch.walk), (set(&["Photos"]), set(&["Photos/New"])));
        let (_, pending) = see("Photos/Gone", RENAMED | IS_DIR);
        assert_eq!((pending.batch.complete, pending.batch.walk), (set(&["Photos"]), set(&[])));
        // Only where the disk takes both spellings for one.
        if base.join("photos").exists() {
            let (_, pending) = see("photos/a", MODIFIED);
            assert_eq!((pending.batch.complete, pending.files), (set(&["Photos"]), set(&["Photos/a"])));
        }
        // A neighbour whose name starts the same is not inside.
        let mut pending = Pending::default();
        let beside = [base.as_os_str().as_bytes(), b"-2/x"].concat();
        assert!(watcher.handle(&beside, MODIFIED, &mut pending, &mut Folders::new()) && pending.full);
    }
}
