//! Names inside archives (S35). The archive is the result, since it is what can be opened, moved
//! or trashed; [`Inside`] says what in it matched. Only headers are read: nothing is unpacked to
//! the disk, no password is asked for, and `7z` and `unrar` aren't run.
//!
//! Windows has no archive reader yet (WIN-DEC5), so no query suits archives there.

use std::path::{Path, PathBuf};

use crate::query::{Query, Test};

#[cfg(unix)]
#[path = "archives_unix.rs"]
mod reader;
#[cfg(unix)]
pub(crate) use reader::look;

/// No query suits archives here, so none is looked into.
#[cfg(not(unix))]
pub(crate) fn look(
    _: &Path,
    _: &Archives,
    _: &Query,
    _: &crate::Options,
    _: &std::sync::atomic::AtomicBool,
) -> std::io::Result<Option<Inside>> {
    Ok(None)
}

/// Which files are looked inside.
#[derive(Clone, Debug)]
pub struct Archives {
    /// Whether a file's name is an archive's.
    pub named: fn(&Path) -> bool,
    /// The encoding of zip names that aren't stored as UTF-8.
    pub zip_charset: Option<String>,
    /// A compressed tar is unpacked in memory to get from one name to the next. Past this many
    /// bytes the rest of it isn't looked at, and it counts as unreadable.
    pub unpacked_limit: u64,
}

impl Archives {
    pub fn new(named: fn(&Path) -> bool) -> Self {
        Self {
            named,
            zip_charset: None,
            unpacked_limit: 8 << 30,
        }
    }
}

/// What matched in an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Inside {
    /// The first match, as a path in the archive.
    pub first: PathBuf,
    /// How many others there are.
    pub more: usize,
}

impl Query {
    /// Whether names inside archives can answer this: it asks for a name, and nothing only a
    /// file on the disk has.
    pub fn suits_archives(&self) -> bool {
        let named = |test: &Test| {
            matches!(
                test,
                Test::Name(_) | Test::Glob(_) | Test::Ext(_) | Test::Text(_)
            )
        };
        let unknown =
            |test: &Test| matches!(test, Test::Tag(_) | Test::Content(_) | Test::Meta(..));
        cfg!(unix)
            && self.terms.iter().any(|t| !t.negated && named(&t.test))
            && !self.terms.iter().any(|t| unknown(&t.test))
    }
}
