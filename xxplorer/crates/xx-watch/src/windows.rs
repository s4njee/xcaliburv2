//! `notify`'s Windows part doesn't say when changes were lost, which leaves a busy folder wrong
//! on screen. This says so, in the same words as the other systems' parts.
//!
//! A folder on another computer is looked after for as long as it is wanted (WIN-L03): once its
//! server is back it is watched and read again, and where the server can't tell of changes, the
//! folder is looked at now and then (see `keep`).

use std::collections::HashMap;
use std::ffi::OsString;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc::Sender};

use notify::event::Flag;
use notify::{Event, EventKind, RecursiveMode};
use xx_winapi::directory::{Directory, rename::NameCase};
use xx_winapi::folder_watch::{FolderWatch, Heard};
use xx_winapi::volumes::is_remote;

use crate::keep::{Folder, InitialWatch, Kept, Tell, Waits};

pub(crate) struct Native {
    events: Sender<notify::Result<Event>>,
    watches: HashMap<PathBuf, Watch>,
}

/// Dropping either ends it.
#[expect(dead_code, reason = "kept for their drops")]
enum Watch {
    Here(FolderWatch),
    Remote(Kept),
}

pub(crate) fn native(events: Sender<notify::Result<Event>>) -> notify::Result<Native> {
    Ok(Native {
        events,
        watches: HashMap::new(),
    })
}

/// What is watched, and who is told.
#[derive(Clone)]
struct Wanted {
    /// The path asked for, which is `folder` or a file in it.
    whole: PathBuf,
    folder: PathBuf,
    only: Option<(OsString, NameCase)>,
    below: bool,
    events: Sender<notify::Result<Event>>,
}

impl Wanted {
    fn changed(&self, names: Vec<OsString>) {
        let paths: Vec<_> = names
            .into_iter()
            .filter(|name| {
                (self.only.as_ref()).is_none_or(|(only, case)| {
                    case.same_name(only, name).unwrap_or_else(|_| only == name)
                })
            })
            .map(|name| match &self.only {
                Some(_) => self.whole.clone(),
                None => self.folder.join(name),
            })
            .collect();
        if !paths.is_empty() {
            let _ = self.events.send(Ok(Event {
                paths,
                ..Event::new(EventKind::Any)
            }));
        }
    }

    fn follow(
        &self,
        stopped: Option<Arc<AtomicBool>>,
        ended: impl Fn() + Send + 'static,
    ) -> io::Result<FolderWatch> {
        let wanted = self.clone();
        FolderWatch::new(&self.folder, self.below, move |heard| {
            if stopped
                .as_ref()
                .is_some_and(|stopped| stopped.load(Ordering::Acquire))
            {
                return;
            }
            match heard {
                Heard::Changed(names) => wanted.changed(names),
                Heard::Lost => wanted.lost(),
                Heard::Ended => ended(),
            }
        })
    }
}

impl Native {
    pub(crate) fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
        // A file is watched through its folder.
        let (folder, only) = match path.parent().zip(path.file_name()) {
            Some((folder, name)) if path.is_file() => {
                let case = Directory::open_verbatim(folder)
                    .and_then(|directory| directory.name_case())
                    .unwrap_or(NameCase::Insensitive);
                (folder.to_owned(), Some((name.to_owned(), case)))
            }
            _ => (path.to_owned(), None),
        };
        let wanted = Wanted {
            whole: path.to_owned(),
            folder,
            below: only.is_none() && mode == RecursiveMode::Recursive,
            only,
            events: self.events.clone(),
        };
        self.attach(wanted, false)
    }

    pub(crate) fn watch_dir(&mut self, path: &Path) -> notify::Result<()> {
        // The caller supplied a directory. Don't ask an unresponsive server to stat it here.
        let wanted = Wanted {
            whole: path.to_owned(),
            folder: path.to_owned(),
            only: None,
            below: false,
            events: self.events.clone(),
        };
        self.attach(wanted, true)
    }

    fn attach(&mut self, wanted: Wanted, defer_remote: bool) -> notify::Result<()> {
        let path = wanted.whole.clone();
        // One that ended is replaced.
        self.watches.remove(&path);
        let watch = if is_remote(&path) {
            Kept::start(wanted, Waits::default(), defer_remote).map(Watch::Remote)
        } else {
            let lost = wanted.clone();
            (wanted.follow(None, move || lost.lost())).map(Watch::Here)
        }
        .map_err(|error| notify::Error::io(error).add_path(path.clone()))?;
        self.watches.insert(path, watch);
        Ok(())
    }

    pub(crate) fn initial_watches(&self) -> Vec<Arc<InitialWatch>> {
        self.watches
            .values()
            .filter_map(|watch| match watch {
                Watch::Here(_) => None,
                Watch::Remote(kept) => kept.initial(),
            })
            .collect()
    }

    pub(crate) fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
        self.watches.remove(path);
        Ok(())
    }
}

impl Folder for Wanted {
    type Watch = FolderWatch;

    fn watch(&self, ended: Sender<Tell>, stopped: &Arc<AtomicBool>) -> io::Result<FolderWatch> {
        self.follow(Some(stopped.clone()), move || {
            let _ = ended.send(Tell::Ended);
        })
    }

    fn look(&self) -> Option<u64> {
        let mut sum = 0_u64;
        for entry in std::fs::read_dir(&self.folder).ok()? {
            let entry = entry.ok()?;
            let data = entry.metadata().ok()?;
            let mut hasher = DefaultHasher::new();
            (entry.file_name(), data.len(), data.is_dir()).hash(&mut hasher);
            data.modified().ok().hash(&mut hasher);
            // They come in any order.
            sum = sum.wrapping_add(hasher.finish());
        }
        Some(sum)
    }

    fn lost(&self) {
        let _ = self.events.send(Ok(Event::new(EventKind::Other)
            .set_flag(Flag::Rescan)
            .add_path(self.whole.clone())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::windows::ffi::OsStringExt;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn a_file_watch_follows_windows_case_matching() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let on_disk = temp.path().join("\u{03c3}.txt");
        let watched = temp.path().join("\u{03a3}.txt");
        fs::write(&on_disk, b"original")?;
        assert!(
            watched.is_file(),
            "Windows resolves both spellings to the file"
        );
        let (tx, rx) = mpsc::channel();
        let mut watch = native(tx).map_err(io::Error::other)?;
        watch
            .watch(&watched, RecursiveMode::NonRecursive)
            .map_err(io::Error::other)?;
        fs::write(&on_disk, b"updated")?;
        let event = rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        assert!(!event.paths.is_empty() && event.paths.iter().all(|path| path == &watched));
        assert!(!event.need_rescan());
        Ok(())
    }

    #[test]
    fn a_file_watch_keeps_distinct_utf16_names_distinct() {
        let (tx, rx) = mpsc::channel();
        let folder = PathBuf::from(r"C:\fixture");
        let watched = OsString::from_wide(&[0xd800]);
        let whole = folder.join(&watched);
        let wanted = Wanted {
            whole: whole.clone(),
            folder,
            only: Some((watched.clone(), NameCase::Insensitive)),
            below: false,
            events: tx,
        };
        wanted.changed(vec![OsString::from_wide(&[0xd801])]);
        assert!(rx.try_recv().is_err());
        wanted.changed(vec![watched]);
        assert_eq!(rx.try_recv().unwrap().unwrap().paths, [whole]);
    }

    #[test]
    fn a_file_watch_uses_the_parent_case_policy() {
        let (tx, rx) = mpsc::channel();
        let folder = PathBuf::from(r"C:\fixture");
        let whole = folder.join("notes");
        let wanted = Wanted {
            whole: whole.clone(),
            folder,
            only: Some(("notes".into(), NameCase::Sensitive)),
            below: false,
            events: tx,
        };
        wanted.changed(vec!["Notes".into()]);
        assert!(rx.try_recv().is_err());
        wanted.changed(vec!["notes".into()]);
        assert_eq!(rx.try_recv().unwrap().unwrap().paths, [whole]);
    }
}
