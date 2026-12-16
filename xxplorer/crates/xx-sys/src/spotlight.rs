//! Spotlight, asked one question at a time (MAC-S1, S9), or for a search's results as they
//! come (MAC-X1). macOS only.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use objc2_core_foundation::{
    CFArray, CFDate, CFRetained, CFRunLoop, CFString, CFType, kCFAllocatorDefault,
    kCFRunLoopDefaultMode,
};
use objc2_core_services::{
    MDItem, MDQuery, MDQueryBatchingParams, MDQueryOptionFlags, kMDQueryScopeComputer,
};

/// Seconds between 1970 and 2001, where the system's dates begin.
const EPOCH: f64 = 978_307_200.;

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub path: PathBuf,
    /// When it was last opened.
    pub used: Option<SystemTime>,
}

/// What matches `query`, in Spotlight's own language, at most `most`. Takes a moment; not for
/// the main thread. Nothing if Spotlight is off or the query is wrong.
pub fn find(query: &str, most: usize) -> Vec<Found> {
    let query = CFString::from_str(query);
    // SAFETY: a new query of our own, run to its end on this thread; results are its items,
    // which it keeps for as long as it lives.
    unsafe {
        let Some(query) = MDQuery::new(kCFAllocatorDefault, Some(&query), None, None) else {
            return Vec::new();
        };
        query.set_max_count(most as isize);
        if !query.execute(MDQueryOptionFlags::Synchronous.0 as _) {
            return Vec::new();
        }
        (0..query.result_count())
            .filter_map(|i| {
                let item = query.result_at_index(i).cast::<MDItem>().as_ref()?;
                let path = item.attribute(Some(&CFString::from_static_str("kMDItemPath")))?;
                let used = item
                    .attribute(Some(&CFString::from_static_str("kMDItemLastUsedDate")))
                    .and_then(|date| CFRetained::downcast::<CFDate>(date).ok())
                    .and_then(|date| time(&date));
                Some(Found {
                    path: path.downcast::<CFString>().ok()?.to_string().into(),
                    used,
                })
            })
            .collect()
    }
}

/// The paths that match `query` (Spotlight's language), below `scope` or on every volume
/// Spotlight indexes when `None`, sent to `sink` in batches as Spotlight finds them. The first
/// batch comes within about 150 ms; the whole answer can take seconds. Returns when Spotlight
/// has gathered everything or `cancel` is set. Runs this thread's run loop: not for the main
/// thread. An error when Spotlight refuses the query.
pub fn stream(
    query: &str,
    scope: Option<&Path>,
    cancel: &AtomicBool,
    sink: &mut dyn FnMut(Vec<PathBuf>),
) -> Result<(), String> {
    let text = CFString::from_str(query);
    // SAFETY: a query of our own, run on this thread's run loop until it ends; results are read
    // with updates held, so the list doesn't change under us, and each is checked to be an item.
    unsafe {
        let Some(found) = MDQuery::new(kCFAllocatorDefault, Some(&text), None, None) else {
            return Err("Spotlight can't read this query".into());
        };
        let scopes: CFRetained<CFArray<CFString>> = match scope {
            Some(path) => {
                CFArray::from_retained_objects(&[CFString::from_str(&path.to_string_lossy())])
            }
            None => CFArray::from_objects(&[kMDQueryScopeComputer.ok_or("No scope")?]),
        };
        found.set_search_scope(Some(scopes.as_opaque()), 0);
        found.set_batching_parameters(MDQueryBatchingParams {
            first_max_num: 50,
            first_max_ms: 50,
            progress_max_num: 1000,
            progress_max_ms: 100,
            update_max_num: 100,
            update_max_ms: 1000,
        });
        if !found.execute(0) {
            return Err("Spotlight didn't start the search".into());
        }
        let path_key = CFString::from_static_str("kMDItemPath");
        let mut sent = 0;
        loop {
            let stop = cancel.load(Ordering::Relaxed);
            if !stop {
                CFRunLoop::run_in_mode(kCFRunLoopDefaultMode, 0.03, false);
            }
            found.disable_updates();
            let complete = found.is_gathering_complete();
            let count = found.result_count();
            let batch: Vec<PathBuf> = (sent..count)
                .filter_map(|i| {
                    let item = found.result_at_index(i).cast::<MDItem>().as_ref()?;
                    let path = item.attribute(Some(&path_key))?;
                    Some(path.downcast::<CFString>().ok()?.to_string().into())
                })
                .collect();
            sent = sent.max(count);
            found.enable_updates();
            if !batch.is_empty() && !stop {
                sink(batch);
            }
            if complete || stop || cancel.load(Ordering::Relaxed) {
                break;
            }
        }
        found.stop();
    }
    Ok(())
}

/// Whether Spotlight has `path` itself in its index. For a folder it skips (`~/Library/Caches`,
/// hidden ones, temporary ones, volumes with indexing off, network shares) it works out the
/// file system's facts and the kind on the spot, but has none of what only indexing records,
/// such as the display name with its extension.
pub fn knows(path: &Path) -> bool {
    attribute(path, "_kMDItemDisplayNameWithExtensions").is_some()
}

/// The value Spotlight holds for `path` under `name` (`kMDItemAuthors`, say), as text: a list
/// is joined with commas. Asks the index, or the file's importer for a file it hasn't seen.
pub fn attribute(path: &Path, name: &str) -> Option<String> {
    let path = CFString::from_str(&path.to_string_lossy());
    // SAFETY: an item of our own for a path; the attribute is checked to be text or a list.
    unsafe {
        let item = MDItem::new(kCFAllocatorDefault, Some(&path))?;
        let value = item.attribute(Some(&CFString::from_str(name)))?;
        text(&value)
    }
}

fn text(value: &CFType) -> Option<String> {
    if let Some(text) = value.downcast_ref::<CFString>() {
        return Some(text.to_string());
    }
    let list = value.downcast_ref::<CFArray>()?;
    // SAFETY: an array from Spotlight holds CF values; each is checked below.
    let list = unsafe { list.cast_unchecked::<CFType>() };
    let parts: Vec<String> = list.iter().filter_map(|part| text(&part)).collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

pub(crate) fn time(date: &CFDate) -> Option<SystemTime> {
    let seconds = Duration::try_from_secs_f64(date.absolute_time() + EPOCH).ok()?;
    SystemTime::UNIX_EPOCH.checked_add(seconds)
}

/// `text` as a quoted string in a query.
pub fn quoted(text: &str) -> String {
    let mut quoted = String::from("\"");
    for c in text.chars() {
        if matches!(c, '"' | '\\' | '*' | '?') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted + "\""
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_are_answered() {
        // Whether anything is indexed depends on the machine; that the calls work doesn't.
        for found in find("kMDItemContentType == \"com.apple.application-bundle\"", 5) {
            assert!(found.path.is_absolute(), "{found:?}");
        }
        assert!(find("this is = not a query (", 5).is_empty());
        assert_eq!(quoted(r#"a "b" 5*"#), r#""a \"b\" 5\*""#);
    }

    #[test]
    fn searches_stream_and_stop() {
        let applications = Path::new("/System/Applications");
        let cancel = AtomicBool::new(false);
        let mut found = Vec::new();
        let query = "kMDItemContentType == \"com.apple.application-bundle\"";
        stream(query, Some(applications), &cancel, &mut |batch| {
            found.extend(batch)
        })
        .unwrap();
        // Spotlight may be off on a test machine; whatever it finds is below the scope.
        assert!(
            found.iter().all(|path| path.starts_with(applications)),
            "{found:?}"
        );
        cancel.store(true, Ordering::Relaxed);
        let mut after = 0;
        stream(query, None, &cancel, &mut |batch| after += batch.len()).unwrap();
        assert_eq!(after, 0, "a cancelled search sends nothing");
        assert!(stream("this is = not a query (", None, &cancel, &mut |_| ()).is_err());
    }

    #[test]
    fn folders_outside_the_index_are_known_as_such() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!knows(&dir.path().join("missing")));
        // A temporary folder is never indexed.
        assert!(!knows(dir.path()));
        assert_eq!(
            attribute(dir.path(), "kMDItemFSName"),
            dir.path()
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        );
    }
}
