//! Thumbnail scheduling for the views (plan §6.3). Views ask for a thumbnail while rendering
//! the items on screen; the cache lookup and any generation happen off the UI thread, and
//! generation runs in the `xxplorer-thumbnailer` helper process. Newest requests run first, so
//! whatever is on screen now wins; navigating drops requests that haven't started.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use gpui::{App, Global};
use xx_core::Entry;
use xx_thumb::thumbnailers::{self, Thumbnailer};
use xx_thumb::{Flavor, Lookup, Source};

use crate::Desktop;

/// Helpers running at once.
const MAX_RUNNING: usize = 4;

/// A shared-cache flavor, or Quick Look's private full-size render.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Size {
    Shared(Flavor),
    Full,
}

type Key = (PathBuf, i64, Size);

enum State {
    Pending,
    Ready(PathBuf),
    Unavailable,
}

struct Request {
    key: Key,
    mimes: String,
    size: u64,
    prefs: xx_core::config::PreviewPrefs,
}

struct Inner {
    root: PathBuf,
    helper: Option<PathBuf>,
    registry: Arc<Vec<Thumbnailer>>,
    /// Per MIME type: the `;`-joined type and ancestors if something can thumbnail it.
    supported: HashMap<Arc<str>, Option<String>>,
    states: HashMap<Key, State>,
    /// Items being drawn now; served first, newest first.
    queue: Vec<Request>,
    /// One screen ahead of the scroll position; served when nothing visible is waiting.
    lookahead: Vec<Request>,
    running: usize,
    enabled: bool,
}

pub struct Thumbs(RefCell<Inner>);
impl Global for Thumbs {}

/// The helper sits next to the main binary (both are built by `cargo build -p xxplorer`).
fn helper_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let helper = exe.with_file_name("xxplorer-thumbnailer");
    helper.is_file().then_some(helper)
}

pub fn init(cx: &mut App) {
    let enabled = std::env::var("XXPLORER_THUMBNAILS").as_deref() != Ok("0");
    let helper = helper_path();
    if helper.is_none() {
        tracing::warn!("xxplorer-thumbnailer not found next to the binary; no thumbnails");
    }
    cx.set_global(Thumbs(RefCell::new(Inner {
        root: xx_thumb::cache::cache_root(),
        helper,
        registry: Arc::new(Vec::new()),
        supported: HashMap::new(),
        states: HashMap::new(),
        queue: Vec::new(),
        lookahead: Vec::new(),
        running: 0,
        enabled,
    })));
    let task = cx
        .background_executor()
        .spawn(async { thumbnailers::load() });
    cx.spawn(async move |cx| {
        let registry = task.await;
        cx.update(|cx| {
            if let Some(t) = cx.try_global::<Thumbs>() {
                let mut inner = t.0.borrow_mut();
                inner.registry = Arc::new(registry);
                inner.supported.clear();
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Whether something can thumbnail this type; returns the type and its ancestors.
fn support(inner: &mut Inner, mime: &Arc<str>, cx: &App) -> Option<String> {
    if let Some(s) = inner.supported.get(mime) {
        return s.clone();
    }
    let ancestry = cx
        .try_global::<Desktop>()
        .map(|d| d.mime.ancestry(mime))
        .unwrap_or_else(|| vec![mime.to_string()]);
    let ok = xx_thumb::generate::builtin_supports(mime)
        || thumbnailers::find(&inner.registry, &ancestry).is_some();
    let joined = ok.then(|| ancestry.join(";"));
    inner.supported.insert(mime.clone(), joined.clone());
    joined
}

/// The thumbnail file for `e` at about `px` logical pixels, if there is one yet. The first
/// call for an item schedules it; the views repaint when it's ready.
pub fn get(e: &Entry, px: f32, cx: &App) -> Option<PathBuf> {
    // Twice the logical size keeps thumbnails sharp at 2× scale.
    request(e, Size::Shared(Flavor::for_pixels(px * 2.)), false, cx)
}

/// Ask for a thumbnail that will be needed soon (the next screen), behind visible items.
pub fn prefetch(e: &Entry, px: f32, cx: &App) {
    request(e, Size::Shared(Flavor::for_pixels(px * 2.)), true, cx);
}

/// A render of an image up to 4096 px for zooming in Quick Look (made by the helper too).
pub fn full(e: &Entry, cx: &App) -> Option<PathBuf> {
    if !e.mime.as_deref().is_some_and(|m| m.starts_with("image/")) {
        return None;
    }
    request(e, Size::Full, false, cx)
}

fn request(e: &Entry, size: Size, ahead: bool, cx: &App) -> Option<PathBuf> {
    // Folders get a preview of the images inside; other files need content.
    if !e.is_dir && (!e.is_regular_file() || e.size == 0) {
        return None;
    }
    let mime = e.mime.clone()?;
    // `[previews]` (S26): folders, kinds and the local size limit here; network mounts when
    // the helper's turn comes (finding out reads the disk).
    let prefs = crate::settings::previews(cx);
    let allowed = if e.is_dir {
        prefs.enabled && prefs.folders
    } else {
        // Under one of the limits; which one applies is known once the mount is.
        let biggest = if prefs.remote {
            prefs.local_limit_mb.max(prefs.remote_limit_mb)
        } else {
            prefs.local_limit_mb
        };
        prefs.enabled
            && prefs.shows(xx_core::config::PreviewType::of(&mime))
            && e.size <= u64::from(biggest) * 1_000_000
    };
    if !allowed {
        return None;
    }
    let thumbs = cx.try_global::<Thumbs>()?;
    let mut inner = thumbs.0.borrow_mut();
    if !inner.enabled || inner.helper.is_none() {
        return None;
    }
    let mtime = e
        .modified
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    let key = (e.path.clone(), mtime, size);
    match inner.states.get(&key) {
        Some(State::Ready(p)) => return Some(p.clone()),
        Some(State::Pending) if !ahead => {
            // Now on screen: move it from the lookahead queue to the visible one.
            if let Some(i) = inner.lookahead.iter().position(|r| r.key == key) {
                let r = inner.lookahead.remove(i);
                inner.queue.push(r);
            }
            return None;
        }
        Some(_) => return None,
        None => {}
    }
    let mimes = support(&mut inner, &mime, cx)?;
    inner.states.insert(key.clone(), State::Pending);
    let req = Request {
        key,
        mimes,
        size: e.size,
        prefs,
    };
    if ahead {
        inner.lookahead.push(req);
    } else {
        inner.queue.push(req);
    }
    drop(inner);
    pump(cx);
    None
}

/// `[previews]` changed: forget what was decided, so items are asked again under the new rules.
/// Files in `~/.cache/thumbnails` stay; a kind turned off just stops being shown.
pub fn settings_changed(cx: &mut App) {
    if let Some(thumbs) = cx.try_global::<Thumbs>() {
        let mut inner = thumbs.0.borrow_mut();
        inner
            .states
            .retain(|_, state| matches!(state, State::Pending));
    }
    cx.refresh_windows();
}

/// Drop requests that haven't started (the user navigated away); they're asked again if
/// their items come back on screen.
pub fn forget_pending(cx: &App) {
    let Some(thumbs) = cx.try_global::<Thumbs>() else {
        return;
    };
    let mut inner = thumbs.0.borrow_mut();
    let mut dropped: Vec<Key> = inner.queue.drain(..).map(|r| r.key).collect();
    dropped.extend(inner.lookahead.drain(..).map(|r| r.key));
    for k in dropped {
        inner.states.remove(&k);
    }
}

fn pump(cx: &App) {
    loop {
        let Some(thumbs) = cx.try_global::<Thumbs>() else {
            return;
        };
        let mut inner = thumbs.0.borrow_mut();
        if inner.running >= MAX_RUNNING {
            return;
        }
        // Newest first: the items on screen now; then the next screen, nearest first.
        let req = match inner.queue.pop() {
            Some(r) => r,
            None if !inner.lookahead.is_empty() => inner.lookahead.remove(0),
            None => return,
        };
        inner.running += 1;
        let root = inner.root.clone();
        let helper = inner.helper.clone();
        drop(inner);
        let key = req.key.clone();
        let task = cx
            .background_executor()
            .spawn(async move { produce(&root, helper.as_deref(), &req) });
        cx.spawn(async move |cx| {
            let result = task.await;
            cx.update(|cx| {
                if let Some(t) = cx.try_global::<Thumbs>() {
                    let mut inner = t.0.borrow_mut();
                    inner.running -= 1;
                    inner.states.insert(
                        key,
                        match result {
                            Some(p) => State::Ready(p),
                            None => State::Unavailable,
                        },
                    );
                }
                pump(cx);
                cx.refresh_windows();
            });
        })
        .detach();
    }
}

/// Cache lookup, then the helper if needed. Runs on a background thread.
fn produce(root: &Path, helper: Option<&Path>, req: &Request) -> Option<PathBuf> {
    let (path, _, size) = &req.key;
    if xx_thumb::cache::should_skip(path, root) {
        return None;
    }
    let remote = on_network_mount(path);
    if remote && !req.prefs.remote {
        return None;
    }
    let limit_mb = if remote {
        req.prefs.remote_limit_mb
    } else {
        req.prefs.local_limit_mb
    };
    if req.size > u64::from(limit_mb) * 1_000_000 {
        return None;
    }
    let full_root = xx_thumb::cache::full_root();
    let lookup = |src: &Source| -> Lookup {
        match size {
            Size::Shared(flavor) => xx_thumb::cache::lookup(root, *flavor, src),
            Size::Full => {
                xx_thumb::cache::lookup_full(&full_root, src).map_or(Lookup::Missing, Lookup::Fresh)
            }
        }
    };
    let src = Source::of(path).ok()?;
    match lookup(&src) {
        Lookup::Fresh(p) => return Some(p),
        Lookup::Failed => return None,
        Lookup::Missing => {}
    }
    let (target, flavor) = match size {
        Size::Shared(flavor) => (root.to_path_buf(), flavor.dir()),
        Size::Full => (full_root.clone(), "full"),
    };
    let status = Command::new(helper?)
        .arg(&target)
        .arg(flavor)
        .arg(&req.mimes)
        .arg(path)
        .env(
            xx_thumb::generate::MAX_BYTES_VAR,
            (u64::from(limit_mb) * 1_000_000).to_string(),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?;
    if !status.success() {
        return None;
    }
    match lookup(&Source::of(path).ok()?) {
        Lookup::Fresh(p) => Some(p),
        _ => None,
    }
}

/// Network filesystems are off by default (plan §6.3): reading whole files over the wire to
/// draw tiles is slow and can hang on a dead server.
fn on_network_mount(path: &Path) -> bool {
    xx_core::fs::on_network_mount(path)
}
