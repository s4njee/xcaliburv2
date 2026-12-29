//! Thumbnail scheduling for the views (plan §6.3). Views ask for a thumbnail while rendering
//! the items on screen; the cache lookup and any generation happen off the UI thread, and
//! generation runs in the `xxplorer-thumbnailer` helper process. Newest requests run first, so
//! whatever is on screen now wins; navigating drops requests that haven't started.
//!
//! Each request runs on a thread of its own, not the app's shared background threads: a read
//! on a share that stopped answering can block for minutes. When a share drops (N18), what
//! waits for it is dropped, its helpers are killed, and its lanes are freed at once, so
//! thumbnails elsewhere go on; nothing new on it starts until it answers again.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use gpui::{App, Global};
use xx_core::Entry;
use xx_thumb::thumbnailers::{self, Thumbnailer};
use xx_thumb::{Flavor, Lookup, Source};

use crate::Desktop;

/// Helpers running at once.
/// The Mac draws them in a service of its own, and waiting for it costs us nothing.
const MAX_RUNNING: usize = if cfg!(target_os = "macos") { 8 } else { 4 };
/// Cache lookups at once. Each is a stat and a read of a small file, so one already made comes
/// back at once instead of waiting behind the ones being drawn.
const MAX_LOOKING: usize = 16;

/// What the cache may take on a Mac, where it is ours alone to keep small; room for a Gallery
/// of about 10,000 photos made all at once.
#[cfg(target_os = "macos")]
const CACHE_LIMIT: u64 = 4_000_000_000;

/// A shared-cache flavor, or Quick Look's private full-size render.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Size {
    Shared(Flavor),
    Full,
}

/// The path, its date, the size asked for, and whether it was online only: such an item is asked
/// about again once it is here.
type Key = (PathBuf, i64, Size, bool);

enum State {
    Pending,
    Ready(PathBuf),
    Unavailable,
}

struct Request {
    key: Key,
    /// None: nothing here can make one, but another program may have.
    mimes: Option<String>,
    size: u64,
    prefs: xx_core::config::PreviewPrefs,
    /// The cache had none: its turn is with the helpers.
    looked: bool,
}

struct Inner {
    root: PathBuf,
    helper: Option<PathBuf>,
    registry: Arc<Vec<Thumbnailer>>,
    registry_ready: bool,
    /// Per MIME type: the `;`-joined type and ancestors if something can thumbnail it.
    supported: HashMap<Arc<str>, Option<String>>,
    states: HashMap<Key, State>,
    /// The thumbnail files seen, and which date of their item each is of. A changed item's new
    /// thumbnail has the name of the old one.
    made: HashMap<PathBuf, i64>,
    /// Items being drawn now; served first, newest first.
    queue: Vec<Request>,
    /// One screen ahead of the scroll position; served when nothing visible is waiting.
    lookahead: Vec<Request>,
    /// Every thumbnail of a set asked for at once ([`make_all`]); served last, in order, and
    /// kept when the user navigates.
    bulk: std::collections::VecDeque<Request>,
    /// Of the current set: how many are done, and how many it has.
    bulk_done: usize,
    bulk_total: usize,
    /// Which set: one asked for earlier doesn't count toward it.
    bulk_set: u64,
    running: usize,
    looking: usize,
    enabled: bool,
    /// Requests started and not yet back, by number. One on a share that dropped is let go
    /// of: its lane is free again, and what it brings back, if ever, is ignored.
    in_flight: HashMap<u64, InFlight>,
    next_task: u64,
}

struct InFlight {
    key: Key,
    drawing: bool,
    lane: Lane,
    /// Tells its thread to kill the helper it is waiting for.
    cancel: Arc<AtomicBool>,
}

/// Shares that stopped answering or are going away (N18): nothing under them is read.
static DROPPED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Whether `path` is on a share that dropped. Lexical: it touches nothing.
fn on_dropped_share(path: &Path) -> bool {
    DROPPED
        .lock()
        .unwrap()
        .iter()
        .any(|root| path.starts_with(root))
}

pub struct Thumbs(RefCell<Inner>);
impl Global for Thumbs {}

/// The helper sits next to the main binary (both are built by `cargo build -p xxplorer`).
fn helper_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let helper = exe.with_file_name(format!(
        "xxplorer-thumbnailer{}",
        std::env::consts::EXE_SUFFIX
    ));
    helper.is_file().then_some(helper)
}

/// The helper, if thumbnails are on: it plays media too.
#[cfg(target_os = "linux")]
pub(crate) fn helper(cx: &App) -> Option<PathBuf> {
    cx.try_global::<Thumbs>()?.0.borrow().helper.clone()
}

/// For tests: a stand-in for the helper.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn set_helper(helper: PathBuf, cx: &App) {
    cx.global::<Thumbs>().0.borrow_mut().helper = Some(helper);
}

pub fn init(cx: &mut App) {
    let enabled = std::env::var("XXPLORER_THUMBNAILS").as_deref() != Ok("0");
    let helper = helper_path();
    if helper.is_none() {
        tracing::warn!(
            "xxplorer-thumbnailer not found next to the binary; only cached thumbnails are shown"
        );
    }
    cx.set_global(Thumbs(RefCell::new(Inner {
        root: xx_thumb::cache::cache_root(),
        helper,
        registry: Arc::new(Vec::new()),
        registry_ready: false,
        supported: HashMap::new(),
        states: HashMap::new(),
        made: HashMap::new(),
        queue: Vec::new(),
        lookahead: Vec::new(),
        bulk: Default::default(),
        bulk_done: 0,
        bulk_total: 0,
        bulk_set: 0,
        running: 0,
        looking: 0,
        enabled,
        in_flight: HashMap::new(),
        next_task: 0,
    })));
    #[cfg(target_os = "macos")]
    if enabled && !cfg!(test) {
        let timer = cx
            .background_executor()
            .timer(std::time::Duration::from_secs(60));
        cx.background_executor()
            .spawn(async move {
                timer.await;
                for root in [xx_thumb::cache::cache_root(), xx_thumb::cache::full_root()] {
                    xx_thumb::cache::prune(&root, CACHE_LIMIT, CACHE_LIMIT / 4 * 3);
                }
            })
            .detach();
    }
    let task = cx
        .background_executor()
        .spawn(async { thumbnailers::load() });
    cx.spawn(async move |cx| {
        let registry = task.await;
        cx.update(|cx| {
            if let Some(t) = cx.try_global::<Thumbs>() {
                let mut inner = t.0.borrow_mut();
                inner.registry = Arc::new(registry);
                inner.registry_ready = true;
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
    // Quick Look draws text too, but a page of tiny words says less than our icon, and the
    // previews show the text itself.
    let text = ancestry.iter().any(|mime| mime == "text/plain") && !mime.ends_with("/rtf");
    // On Windows the programs installed there know by the file's extension: `produce` asks.
    let ok = (cfg!(any(target_os = "macos", windows)) && !text)
        || xx_thumb::generate::builtin_supports(mime)
        || thumbnailers::find(&inner.registry, &ancestry).is_some();
    let joined = ok.then(|| ancestry.join(";"));
    inner.supported.insert(mime.clone(), joined.clone());
    joined
}

/// Whether `e` looks like what is in it. Folders keep their own look, and so do apps, but a Mac
/// has documents that are folders.
pub fn shows_contents(e: &Entry) -> bool {
    !e.is_dir || document_package(&e.path)
}

fn document_package(path: &Path) -> bool {
    crate::shell::is_package(path) && path.extension().is_some_and(|ext| ext != "app")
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

/// Whether `e` may get a thumbnail under `[previews]`: its type and the settings, if so.
fn allowed(e: &Entry, cx: &App) -> Option<(Arc<str>, xx_core::config::PreviewPrefs)> {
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
    allowed.then_some((mime, prefs))
}

fn key_of(e: &Entry, size: Size) -> Key {
    let mtime = e
        .modified
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    (e.path.clone(), mtime, size, e.online_only)
}

/// Make thumbnails of all of `entries` at about `px` logical pixels, behind whatever is on
/// screen, replacing a set asked for before. How many it has; None until the thumbnailers are
/// known (ask again).
pub fn make_all<'a>(
    entries: impl IntoIterator<Item = &'a Entry>,
    px: f32,
    cx: &App,
) -> Option<usize> {
    let size = Size::Shared(Flavor::for_pixels(px * 2.));
    let thumbs = cx.try_global::<Thumbs>()?;
    let (ready, enabled) = {
        let inner = thumbs.0.borrow();
        (inner.registry_ready, inner.enabled)
    };
    if !ready {
        return None;
    }
    if !enabled {
        return Some(0);
    }
    let mut bulk = std::collections::VecDeque::new();
    for e in entries {
        let Some((mime, prefs)) = allowed(e, cx) else {
            continue;
        };
        let mut inner = thumbs.0.borrow_mut();
        let key = key_of(e, size);
        if matches!(
            inner.states.get(&key),
            Some(State::Ready(_) | State::Unavailable)
        ) {
            continue;
        }
        let mimes = support(&mut inner, &mime, cx);
        if mimes.is_none() && !mime.starts_with("image/") {
            continue;
        }
        bulk.push_back(Request {
            key,
            mimes,
            size: e.size,
            prefs,
            looked: false,
        });
    }
    let total = bulk.len();
    {
        let mut inner = thumbs.0.borrow_mut();
        inner.bulk = bulk;
        inner.bulk_done = 0;
        inner.bulk_total = total;
        inner.bulk_set += 1;
    }
    pump(cx);
    Some(total)
}

/// The set [`make_all`] is making: done and total. None when there is none, or it is done.
pub fn making_all(cx: &App) -> Option<(usize, usize)> {
    let inner = cx.try_global::<Thumbs>()?.0.borrow();
    (inner.bulk_total > 0 && inner.bulk_done < inner.bulk_total)
        .then_some((inner.bulk_done, inner.bulk_total))
}

/// Stop making the set: the ones already made stay.
pub fn stop_making_all(cx: &App) {
    if let Some(thumbs) = cx.try_global::<Thumbs>() {
        let mut inner = thumbs.0.borrow_mut();
        inner.bulk.clear();
        inner.bulk_total = 0;
        inner.bulk_done = 0;
        inner.bulk_set += 1;
    }
}

fn request(e: &Entry, size: Size, ahead: bool, cx: &App) -> Option<PathBuf> {
    let (mime, prefs) = allowed(e, cx)?;
    let thumbs = cx.try_global::<Thumbs>()?;
    let mut inner = thumbs.0.borrow_mut();
    if !inner.enabled {
        return None;
    }
    let key = key_of(e, size);
    match inner.states.get(&key) {
        Some(State::Ready(p)) => return Some(p.clone()),
        Some(State::Pending) if !ahead => {
            // Now on screen: move it from the lookahead queue to the visible one.
            if let Some(i) = inner.lookahead.iter().position(|r| r.key == key) {
                let r = inner.lookahead.remove(i);
                inner.queue.push(r);
            }
            return other_size(&inner, &key).map(|(_, p)| p);
        }
        Some(_) => return other_size(&inner, &key).map(|(_, p)| p),
        None => {}
    }
    // At another size already (the view was zoomed): a larger one serves as it is, and a smaller
    // one stands in, rather than the kind's icon, until this size is ready.
    let stand_in = other_size(&inner, &key);
    if let (Some((larger, p)), Size::Shared(want)) = (&stand_in, size)
        && *larger > want
    {
        let p = p.clone();
        inner.states.insert(key, State::Ready(p.clone()));
        return Some(p);
    }
    // Nothing on a share that stopped answering: what is made already still shows.
    if on_dropped_share(&e.path) {
        return stand_in.map(|(_, p)| p);
    }
    let mimes = support(&mut inner, &mime, cx);
    // Dolphin may already have cached a preview for an image format our own helper can't read.
    let can_reuse_image =
        inner.registry_ready && matches!(size, Size::Shared(_)) && mime.starts_with("image/");
    if mimes.is_none() && !can_reuse_image {
        return None;
    }
    inner.states.insert(key.clone(), State::Pending);
    let req = Request {
        key,
        mimes,
        size: e.size,
        prefs,
        looked: false,
    };
    if ahead {
        inner.lookahead.push(req);
    } else {
        inner.queue.push(req);
    }
    drop(inner);
    pump(cx);
    stand_in.map(|(_, p)| p)
}

/// The largest thumbnail of the same file at another shared size that is ready.
fn other_size(inner: &Inner, key: &Key) -> Option<(Flavor, PathBuf)> {
    let (path, mtime, Size::Shared(want), online) = key else {
        return None;
    };
    Flavor::ALL.into_iter().rev().find_map(|flavor| {
        if flavor == *want {
            return None;
        }
        match inner
            .states
            .get(&(path.clone(), *mtime, Size::Shared(flavor), *online))
        {
            Some(State::Ready(p)) => Some((flavor, p.clone())),
            _ => None,
        }
    })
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

/// A share stopped answering or is being unmounted (N18): drop what waits for it, let go of
/// what is under way there (killing its helpers) so other folders' thumbnails go on, and start
/// nothing more on it until [`share_back`].
pub fn share_dropped(root: &Path, cx: &App) {
    {
        let mut dropped = DROPPED.lock().unwrap();
        if !dropped.iter().any(|d| root.starts_with(d)) {
            dropped.retain(|d| !d.starts_with(root));
            dropped.push(root.to_path_buf());
        }
    }
    let Some(thumbs) = cx.try_global::<Thumbs>() else {
        return;
    };
    let let_go = drop_share(&mut thumbs.0.borrow_mut(), root);
    if let_go > 0 {
        tracing::info!(
            "stopped {let_go} thumbnail reads on {}, which isn't answering",
            root.display()
        );
    }
    pump(cx);
}

/// The share answers again (a folder on it listed): its items are asked for again.
pub fn share_back(root: &Path, cx: &mut App) {
    let was = {
        let mut dropped = DROPPED.lock().unwrap();
        let before = dropped.len();
        dropped.retain(|d| !d.starts_with(root) && !root.starts_with(d));
        dropped.len() != before
    };
    if !was {
        return;
    }
    if let Some(thumbs) = cx.try_global::<Thumbs>() {
        thumbs
            .0
            .borrow_mut()
            .states
            .retain(|key, state| !(key.0.starts_with(root) && matches!(state, State::Unavailable)));
    }
    cx.refresh_windows();
}

/// [`share_dropped`]'s bookkeeping: requests under `root` that wait are dropped, and those
/// under way are let go of, their helpers told to stop. Their items are forgotten, so they're
/// asked again once the share is back. Returns how many were under way.
fn drop_share(inner: &mut Inner, root: &Path) -> usize {
    let mut forgotten = Vec::new();
    let mut keep = |r: &Request| {
        let under = r.key.0.starts_with(root);
        if under {
            forgotten.push(r.key.clone());
        }
        !under
    };
    inner.queue.retain(&mut keep);
    inner.lookahead.retain(&mut keep);
    let before = inner.bulk.len();
    inner.bulk.retain(&mut keep);
    // A set being made finishes without them.
    inner.bulk_done += before - inner.bulk.len();
    let ids: Vec<u64> = (inner.in_flight.iter())
        .filter(|(_, task)| task.key.0.starts_with(root))
        .map(|(id, _)| *id)
        .collect();
    for id in &ids {
        let task = inner.in_flight.remove(id).expect("listed above");
        task.cancel.store(true, Ordering::Relaxed);
        if task.drawing {
            inner.running -= 1;
        } else {
            inner.looking -= 1;
        }
        if task.lane == Lane::Bulk(inner.bulk_set) {
            inner.bulk_done += 1;
        }
        forgotten.push(task.key);
    }
    for key in forgotten {
        inner.states.remove(&key);
    }
    ids.len()
}

/// Where a request waits.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lane {
    Screen,
    Ahead,
    /// Of this set.
    Bulk(u64),
}

/// The next request with a free lane, and where it came from: newest on screen first, then the
/// next screen, nearest first, then a set being made, in order.
fn next(inner: &mut Inner) -> Option<(Request, Lane)> {
    let (look, draw) = (inner.looking < MAX_LOOKING, inner.running < MAX_RUNNING);
    let free = |r: &Request| if r.looked { draw } else { look };
    if let Some(i) = inner.queue.iter().rposition(free) {
        return Some((inner.queue.remove(i), Lane::Screen));
    }
    if let Some(i) = inner.lookahead.iter().position(free) {
        return Some((inner.lookahead.remove(i), Lane::Ahead));
    }
    // The set waits while the screen does, and goes in order; it skips what the screen made.
    if !inner.queue.is_empty() {
        return None;
    }
    while let Some(r) = inner.bulk.front() {
        if matches!(
            inner.states.get(&r.key),
            Some(State::Ready(_) | State::Unavailable)
        ) {
            inner.bulk.pop_front();
            inner.bulk_done += 1;
            continue;
        }
        let set = inner.bulk_set;
        return free(r).then(|| (inner.bulk.pop_front().unwrap(), Lane::Bulk(set)));
    }
    None
}

impl Inner {
    /// A request's answer. Returns the file whose decoded picture is an old one now, if any.
    fn finished(&mut self, key: Key, result: Option<PathBuf>) -> Option<PathBuf> {
        let Some(file) = result else {
            self.states.insert(key, State::Unavailable);
            return None;
        };
        let before = self.made.insert(file.clone(), key.1);
        let changed = before.is_some_and(|date| date != key.1);
        if changed {
            self.states.retain(|other, state| {
                other.1 == key.1 || !matches!(state, State::Ready(p) if *p == file)
            });
        }
        self.states.insert(key, State::Ready(file.clone()));
        changed.then_some(file)
    }
}

enum Outcome {
    Done(Option<PathBuf>),
    /// Not in the cache: back in line for a helper.
    Draw(Request, Lane),
}

fn pump(cx: &App) {
    loop {
        let Some(thumbs) = cx.try_global::<Thumbs>() else {
            return;
        };
        let mut inner = thumbs.0.borrow_mut();
        let Some((req, lane)) = next(&mut inner) else {
            return;
        };
        let drawing = req.looked;
        if drawing {
            inner.running += 1;
        } else {
            inner.looking += 1;
        }
        let root = inner.root.clone();
        let helper = inner.helper.clone();
        let key = req.key.clone();
        let id = inner.next_task;
        inner.next_task += 1;
        let cancel = Arc::new(AtomicBool::new(false));
        inner.in_flight.insert(
            id,
            InFlight {
                key: key.clone(),
                drawing,
                lane,
                cancel: cancel.clone(),
            },
        );
        drop(inner);
        let work = move || {
            if drawing {
                return Outcome::Done(produce(&root, helper.as_deref(), &req, &cancel));
            }
            match look(&root, &req) {
                Found::Fresh(p) => Outcome::Done(Some(p)),
                Found::Never => Outcome::Done(None),
                Found::Draw { .. } => Outcome::Draw(
                    Request {
                        looked: true,
                        ..req
                    },
                    lane,
                ),
            }
        };
        // A thread of its own: a read on a dead share may never come back. Tests use the
        // executor: gpui's test scheduler fails a test that a thread of its own wakes.
        let (tx, rx) = async_channel::bounded(1);
        if cfg!(test) {
            cx.background_executor()
                .spawn(async move {
                    let _ = tx.send(work()).await;
                })
                .detach();
        } else if std::thread::Builder::new()
            .name("xx-thumbnail".into())
            .spawn(move || {
                let _ = tx.send_blocking(work());
            })
            .is_err()
        {
            tracing::warn!("couldn't start a thumbnail thread");
        }
        cx.spawn(async move |cx| {
            // A thread that couldn't start, or ended without an answer, made nothing.
            let outcome = rx.recv().await.unwrap_or(Outcome::Done(None));
            cx.update(|cx| {
                let mut old = None;
                if let Some(t) = cx.try_global::<Thumbs>() {
                    let mut inner = t.0.borrow_mut();
                    // Let go of when its share dropped: its lane is already free.
                    if inner.in_flight.remove(&id).is_none() {
                        drop(inner);
                        pump(cx);
                        return;
                    }
                    if drawing {
                        inner.running -= 1;
                    } else {
                        inner.looking -= 1;
                    }
                    match outcome {
                        Outcome::Done(result) => {
                            if lane == Lane::Bulk(inner.bulk_set) {
                                inner.bulk_done += 1;
                            }
                            old = inner.finished(key, result);
                        }
                        // Unless the user navigated away meanwhile (`forget_pending`), or
                        // stopped the set.
                        Outcome::Draw(req, Lane::Bulk(set)) => {
                            if set == inner.bulk_set {
                                inner.bulk.push_front(req);
                            }
                        }
                        Outcome::Draw(req, lane) => {
                            if matches!(inner.states.get(&key), Some(State::Pending)) {
                                if lane == Lane::Screen {
                                    inner.queue.push(req);
                                } else {
                                    inner.lookahead.insert(0, req);
                                }
                            }
                        }
                    }
                }
                if let Some(old) = old {
                    crate::image_lru::LruImageCache::shared(cx)
                        .update(cx, |cache, cx| cache.forget(old, cx));
                }
                pump(cx);
                cx.refresh_windows();
            });
        })
        .detach();
    }
}

/// What the cache holds for a request, after the rules that keep an item from getting one.
enum Found {
    Fresh(PathBuf),
    Never,
    Draw {
        known: Lookup,
        src: Source,
        limit_mb: u32,
    },
}

/// Runs on a background thread.
fn look(root: &Path, req: &Request) -> Found {
    let (path, _, size, _) = &req.key;
    if xx_thumb::cache::should_skip(path, root) {
        return Found::Never;
    }
    let remote = on_network_mount(path);
    if remote && !req.prefs.remote {
        return Found::Never;
    }
    let limit_mb = if remote {
        req.prefs.remote_limit_mb
    } else {
        req.prefs.local_limit_mb
    };
    if req.size > u64::from(limit_mb) * 1_000_000 {
        return Found::Never;
    }
    let Ok(src) = Source::of(path) else {
        return Found::Never;
    };
    match lookup(root, *size, &src) {
        Lookup::Fresh(p) => Found::Fresh(p),
        known => Found::Draw {
            known,
            src,
            limit_mb,
        },
    }
}

fn lookup(root: &Path, size: Size, src: &Source) -> Lookup {
    match size {
        Size::Shared(flavor) => xx_thumb::cache::lookup(root, flavor, src),
        Size::Full => xx_thumb::cache::lookup_full(&xx_thumb::cache::full_root(), src)
            .map_or(Lookup::Missing, Lookup::Fresh),
    }
}

/// Cache lookup, then the helper if needed. Runs on a thread of its own; `cancel` stops the
/// helper (its share dropped).
fn produce(
    root: &Path,
    helper: Option<&Path>,
    req: &Request,
    cancel: &AtomicBool,
) -> Option<PathBuf> {
    let (path, _, size, _) = &req.key;
    let (known, src, limit_mb) = match look(root, req) {
        Found::Fresh(p) => return Some(p),
        Found::Never => return None,
        Found::Draw {
            known,
            src,
            limit_mb,
        } => (known, src, limit_mb),
    };
    // Only Quick Look draws from it.
    #[cfg(not(target_os = "macos"))]
    let _ = src;
    // The helper would refuse too; this saves starting it.
    if xx_core::cloud::online_only(path) {
        return None;
    }
    #[cfg(target_os = "macos")]
    if let Size::Shared(flavor) = size
        && req.mimes.is_some()
        && (!path.is_dir() || document_package(path))
    {
        if let Some(p) = system(root, *flavor, &src, req.mimes.as_deref()) {
            return Some(p);
        }
        if path.is_dir() {
            return None;
        }
    }
    if known == Lookup::Failed {
        return None;
    }
    #[cfg(windows)]
    {
        let mime = req.mimes.as_deref().and_then(|all| all.split(';').next());
        let ours = mime.is_some_and(xx_thumb::generate::builtin_supports);
        if !ours && !xx_thumb::helper::windows_supports(path) {
            return None;
        }
    }
    let (target, flavor) = match size {
        Size::Shared(flavor) => (root.to_path_buf(), flavor.dir()),
        Size::Full => (xx_thumb::cache::full_root(), "full"),
    };
    if cancel.load(Ordering::Relaxed) || on_dropped_share(path) {
        return None;
    }
    let child = xx_core::paths::no_window(&mut Command::new(helper?))
        .arg(&target)
        .arg(flavor)
        .arg(req.mimes.as_ref()?)
        .arg(path)
        .env(
            xx_thumb::generate::MAX_BYTES_VAR,
            (u64::from(limit_mb) * 1_000_000).to_string(),
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    // Without it a hostile file's helper would go on after the app ended, until its limits.
    #[cfg(windows)]
    let _bound = xx_thumb::helper::Bound::to_us(&child)
        .inspect_err(|error| tracing::warn!(%error, "a thumbnail helper may outlive the app"));
    if !wait_unless_cancelled(child, cancel)?.success() {
        return None;
    }
    match lookup(root, *size, &Source::of(path).ok()?) {
        Lookup::Fresh(p) => Some(p),
        _ => None,
    }
}

/// Wait for a helper, killing it once `cancel` is set. It is our own child, not yet waited
/// for, so the kill can't reach another process. `None` when killed.
fn wait_unless_cancelled(
    mut child: std::process::Child,
    cancel: &AtomicBool,
) -> Option<std::process::ExitStatus> {
    let mut pause = Duration::from_millis(2);
    loop {
        if let Some(status) = child.try_wait().ok()? {
            return Some(status);
        }
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(50));
    }
}

/// Drawn by Quick Look. It isn't written down when it can't: another app may add the type.
#[cfg(target_os = "macos")]
fn system(root: &Path, flavor: Flavor, src: &Source, mimes: Option<&str>) -> Option<PathBuf> {
    let drawn = xx_sys::quick_look::thumbnail(&src.path, flavor.size())?;
    if Source::of(&src.path).ok().as_ref() != Some(src) {
        return None;
    }
    let mime = mimes.and_then(|mimes| mimes.split(';').next());
    let (w, h) = (drawn.width, drawn.height);
    xx_thumb::cache::store(root, flavor, src, mime, w, h, &drawn.rgba, &[]).ok()
}

/// Network filesystems are off by default (plan §6.3): reading whole files over the wire to
/// draw tiles is slow and can hang on a dead server.
fn on_network_mount(path: &Path) -> bool {
    xx_core::fs::on_network_mount(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_with_no_available_generator_uses_a_fresh_shared_thumbnail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.avif");
        let root = dir.path().join("cache");
        std::fs::write(&path, b"fixture").unwrap();
        let src = Source::of(&path).unwrap();
        let req = Request {
            key: (path, src.mtime, Size::Shared(Flavor::Normal), false),
            mimes: None,
            size: src.size,
            prefs: Default::default(),
            looked: false,
        };
        let go = AtomicBool::new(false);
        assert!(produce(&root, None, &req, &go).is_none());
        let img = xx_thumb::cache::store(
            &root,
            Flavor::Normal,
            &src,
            None,
            1,
            1,
            &[1, 2, 3, 255],
            &[],
        )
        .unwrap();
        assert_eq!(produce(&root, None, &req, &go), Some(img));
    }

    fn inner() -> Inner {
        Inner {
            root: PathBuf::new(),
            helper: None,
            registry: Arc::new(Vec::new()),
            registry_ready: true,
            supported: HashMap::new(),
            states: HashMap::new(),
            made: HashMap::new(),
            queue: Vec::new(),
            lookahead: Vec::new(),
            bulk: Default::default(),
            bulk_done: 0,
            bulk_total: 0,
            bulk_set: 1,
            running: 0,
            looking: 0,
            enabled: true,
            in_flight: HashMap::new(),
            next_task: 0,
        }
    }

    fn req(name: &str, looked: bool) -> Request {
        Request {
            key: (name.into(), 1, Size::Shared(Flavor::Normal), false),
            mimes: None,
            size: 1,
            prefs: Default::default(),
            looked,
        }
    }

    /// A thumbnail already made doesn't wait behind the ones being drawn.
    #[test]
    fn cache_lookups_go_ahead_while_the_helpers_are_busy() {
        let mut inner = inner();
        inner.queue = vec![req("old", false), req("drawing", true)];
        inner.lookahead = vec![req("next-screen", false)];
        let name = |r: (Request, Lane)| (r.0.key.0, r.1);
        let screen = |n: &str| (PathBuf::from(n), Lane::Screen);
        assert_eq!(
            name(next(&mut inner).unwrap()),
            screen("drawing"),
            "newest first"
        );
        inner.queue.insert(0, req("waiting", true));
        inner.running = MAX_RUNNING;
        assert_eq!(name(next(&mut inner).unwrap()), screen("old"));
        assert_eq!(
            name(next(&mut inner).unwrap()),
            ("next-screen".into(), Lane::Ahead)
        );
        assert!(next(&mut inner).is_none(), "the draw waits for a helper");
        inner.running -= 1;
        assert_eq!(name(next(&mut inner).unwrap()), screen("waiting"));
    }

    /// A changed picture's new thumbnail has the old one's name, and so has the old one again
    /// after Undo.
    #[test]
    fn a_new_thumbnail_replaces_the_one_of_the_older_file() {
        let mut inner = inner();
        let key = |date| ("a.jpg".into(), date, Size::Shared(Flavor::Normal), false);
        let file = || Some(PathBuf::from("cache/a.png"));
        assert_eq!(inner.finished(key(1), file()), None);
        assert_eq!(inner.finished(key(1), file()), None, "the same one");
        assert_eq!(inner.finished(key(2), file()), file());
        assert!(!inner.states.contains_key(&key(1)), "asked for again");
        assert_eq!(inner.finished(key(1), file()), file());
        assert!(!inner.states.contains_key(&key(2)));
        assert_eq!(inner.finished(key(3), None), None);
        assert!(inner.states.contains_key(&key(1)));
    }

    /// A Gallery made all at once goes behind the screen, in order, and skips what is made.
    #[test]
    fn a_set_waits_for_the_screen_and_skips_what_is_made() {
        let mut inner = inner();
        inner.bulk = ["one", "two", "three"].map(|n| req(n, false)).into();
        inner.bulk_total = 3;
        inner.queue = vec![req("on-screen", true)];
        inner.running = MAX_RUNNING;
        assert!(next(&mut inner).is_none(), "the screen's draw goes first");
        inner.running = 0;
        assert_eq!(next(&mut inner).unwrap().1, Lane::Screen);
        let two = inner.bulk[1].key.clone();
        inner.states.insert(two, State::Ready("two.png".into()));
        let (first, lane) = next(&mut inner).unwrap();
        assert_eq!((first.key.0, lane), ("one".into(), Lane::Bulk(1)));
        let (then, _) = next(&mut inner).unwrap();
        assert_eq!(then.key.0, PathBuf::from("three"), "two is made already");
        assert_eq!(inner.bulk_done, 1);
        assert!(next(&mut inner).is_none());
    }

    /// A share that drops takes its waiting requests with it and frees the lanes its reads
    /// held, so thumbnails elsewhere go on (N18).
    #[test]
    fn a_dropped_share_frees_its_lanes_and_keeps_the_rest() {
        let mut inner = inner();
        let share = Path::new("/run/user/7/gvfs/smb-share:server=nas,share=media");
        let on_share = |n: &str| share.join(n).to_string_lossy().into_owned();
        inner.queue = vec![req(&on_share("a.jpg"), false), req("/home/me/b.jpg", false)];
        inner.lookahead = vec![req(&on_share("c.jpg"), false)];
        inner.bulk = [on_share("d.jpg"), "/home/me/e.jpg".into()]
            .map(|n| req(&n, false))
            .into();
        inner.bulk_total = 2;
        for r in [&inner.queue[0], &inner.lookahead[0]] {
            inner.states.insert(r.key.clone(), State::Pending);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let stuck = req(&on_share("stuck.jpg"), true).key;
        inner.states.insert(stuck.clone(), State::Pending);
        inner.in_flight.insert(
            7,
            InFlight {
                key: stuck.clone(),
                drawing: true,
                lane: Lane::Screen,
                cancel: cancel.clone(),
            },
        );
        let local = Arc::new(AtomicBool::new(false));
        inner.in_flight.insert(
            8,
            InFlight {
                key: req("/home/me/f.jpg", false).key,
                drawing: false,
                lane: Lane::Bulk(1),
                cancel: local.clone(),
            },
        );
        inner.running = MAX_RUNNING;
        inner.looking = 1;

        assert_eq!(drop_share(&mut inner, share), 1);
        let names = |v: &[Request]| v.iter().map(|r| r.key.0.clone()).collect::<Vec<_>>();
        assert_eq!(names(&inner.queue), [PathBuf::from("/home/me/b.jpg")]);
        assert!(inner.lookahead.is_empty());
        assert_eq!(
            inner
                .bulk
                .iter()
                .map(|r| r.key.0.clone())
                .collect::<Vec<_>>(),
            [PathBuf::from("/home/me/e.jpg")]
        );
        assert_eq!(inner.bulk_done, 1, "the set finishes without it");
        assert!(cancel.load(Ordering::Relaxed), "its helper is told to stop");
        assert!(!local.load(Ordering::Relaxed));
        assert_eq!(inner.running, MAX_RUNNING - 1, "its lane is free");
        assert_eq!(inner.looking, 1);
        assert!(
            inner.states.is_empty(),
            "asked again once the share is back"
        );
        assert_eq!(inner.in_flight.keys().collect::<Vec<_>>(), [&8]);
    }

    /// A helper stuck reading a dead share is killed when told to.
    #[test]
    fn a_cancelled_helper_is_killed() {
        let cancel = Arc::new(AtomicBool::new(false));
        #[cfg(unix)]
        let child = Command::new("sleep").arg("30").spawn().unwrap();
        #[cfg(windows)]
        let child = Command::new("ping.exe")
            .args(["-n", "31", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        let stop = cancel.clone();
        let started = std::time::Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            stop.store(true, Ordering::Relaxed);
        });
        assert!(wait_unless_cancelled(child, &cancel).is_none());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists() || cfg!(not(target_os = "linux")),
            "the helper is gone"
        );
        #[cfg(unix)]
        let done = Command::new("true").spawn().unwrap();
        #[cfg(windows)]
        let done = Command::new("cmd.exe")
            .args(["/D", "/C", "exit 0"])
            .spawn()
            .unwrap();
        assert!(
            wait_unless_cancelled(done, &AtomicBool::new(false))
                .unwrap()
                .success()
        );
    }

    #[test]
    fn dropped_shares_are_matched_by_path() {
        let root = Path::new("/run/user/7/xxplorer/sftp/host-n18test");
        assert!(!on_dropped_share(&root.join("x.jpg")));
        DROPPED.lock().unwrap().push(root.to_path_buf());
        assert!(on_dropped_share(&root.join("deep/x.jpg")));
        assert!(!on_dropped_share(Path::new(
            "/run/user/7/xxplorer/sftp/host-n18other/x"
        )));
        DROPPED.lock().unwrap().retain(|d| d != root);
        assert!(!on_dropped_share(&root.join("x.jpg")));
    }

    /// Zooming shows the picture already made at another size, not the kind's icon.
    #[test]
    fn another_size_stands_in() {
        let mut inner = inner();
        let key = |flavor| (PathBuf::from("a.jpg"), 1, Size::Shared(flavor), false);
        assert!(other_size(&inner, &key(Flavor::Large)).is_none());
        inner
            .states
            .insert(key(Flavor::Normal), State::Ready("n.png".into()));
        inner
            .states
            .insert(key(Flavor::XLarge), State::Ready("x.png".into()));
        inner.states.insert(key(Flavor::XXLarge), State::Pending);
        assert_eq!(
            other_size(&inner, &key(Flavor::Large)),
            Some((Flavor::XLarge, "x.png".into())),
            "the largest ready"
        );
        assert_eq!(
            other_size(&inner, &key(Flavor::XLarge)),
            Some((Flavor::Normal, "n.png".into()))
        );
        let other_file = (
            PathBuf::from("b.jpg"),
            1,
            Size::Shared(Flavor::Large),
            false,
        );
        assert!(other_size(&inner, &other_file).is_none());
    }
}
