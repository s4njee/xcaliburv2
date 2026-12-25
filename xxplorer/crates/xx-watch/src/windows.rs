//! `notify`'s Windows part doesn't say when changes were lost, which leaves a busy folder wrong
//! on screen. This says so, in the same words as the other systems' parts.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

use notify::event::Flag;
use notify::{Event, EventKind, RecursiveMode};
use xx_winapi::folder_watch::{FolderWatch, Heard};

pub(crate) struct Native {
    events: Sender<notify::Result<Event>>,
    watches: HashMap<PathBuf, FolderWatch>,
}

pub(crate) fn native(events: Sender<notify::Result<Event>>) -> notify::Result<Native> {
    Ok(Native {
        events,
        watches: HashMap::new(),
    })
}

impl Native {
    pub(crate) fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
        // A file is watched through its folder.
        let (folder, only) = match path.parent().zip(path.file_name()) {
            Some((folder, name)) if path.is_file() => (folder.to_owned(), Some(name.to_owned())),
            _ => (path.to_owned(), None),
        };
        let below = only.is_none() && mode == RecursiveMode::Recursive;
        let whole = path.to_owned();
        let events = self.events.clone();
        // One that ended is replaced.
        self.watches.remove(path);
        let watch = FolderWatch::new(&folder.clone(), below, move |heard| {
            let event = match heard {
                Heard::Changed(names) => {
                    let paths: Vec<_> = names
                        .into_iter()
                        .filter(|name| {
                            (only.as_ref()).is_none_or(|only| {
                                only.to_string_lossy().to_lowercase()
                                    == name.to_string_lossy().to_lowercase()
                            })
                        })
                        .map(|name| match &only {
                            Some(_) => whole.clone(),
                            None => folder.join(name),
                        })
                        .collect();
                    if paths.is_empty() {
                        return;
                    }
                    Event {
                        paths,
                        ..Event::new(EventKind::Any)
                    }
                }
                Heard::Lost | Heard::Ended => Event::new(EventKind::Other)
                    .set_flag(Flag::Rescan)
                    .add_path(whole.clone()),
            };
            let _ = events.send(Ok(event));
        })
        .map_err(|error| notify::Error::io(error).add_path(path.to_owned()))?;
        self.watches.insert(path.to_owned(), watch);
        Ok(())
    }

    pub(crate) fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
        self.watches.remove(path);
        Ok(())
    }
}
