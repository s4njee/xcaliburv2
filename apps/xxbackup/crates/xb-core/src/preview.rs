//! What the exclusions of a plan do to its sources, before a backup (GUI-3).

use crate::job::Result;
use crate::scan::{Entry, Filter, InterimScanner, Item, Kind, ScanOptions, Scanner};
use crate::select::{Excludes, Patterns, Selection};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::ops::ControlFlow;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Amount {
    pub files: u64,
    pub bytes: u64,
}

impl Amount {
    fn add(&mut self, entry: &Entry) {
        if entry.kind == Kind::File {
            self.files += 1;
            self.bytes += entry.stamp.size;
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preview {
    /// What the backup takes.
    pub taken: Amount,
    /// What each rule leaves out, as the user wrote it, the biggest first.
    pub excluded: Vec<(String, Amount)>,
    /// Whether all was counted in the time.
    pub complete: bool,
}

/// Leaves out what the backup does, and remembers why.
#[derive(Debug)]
struct Watcher {
    selection: Selection,
    /// Each pattern by itself, with its name.
    rules: Vec<(String, Patterns)>,
    /// The rule, and the root of what it leaves out.
    hits: Mutex<Vec<(String, PathBuf)>>,
}

impl Watcher {
    fn hit(&self, rule: String, path: PathBuf) {
        self.hits.lock().unwrap().push((rule, path));
    }
}

impl Filter for Watcher {
    fn names(&self, directory: &Path, names: &mut Vec<Vec<u8>>) {
        let before = names.clone();
        self.selection.names(directory, names);
        if names.len() == before.len() {
            return;
        }
        // Only the file that marks the directory is left.
        let marker = names.first().map(|name| String::from_utf8_lossy(name));
        let marker = marker.unwrap_or_default().into_owned();
        for name in before.into_iter().filter(|name| !names.contains(name)) {
            self.hit(marker.clone(), directory.join(OsString::from_vec(name)));
        }
    }

    fn keep(&self, entry: &Entry) -> bool {
        if self.selection.keep(entry) {
            return true;
        }
        let directory = entry.kind == Kind::Directory;
        let rule = self
            .rules
            .iter()
            .rev()
            .find(|(_, rule)| rule.matched(&entry.path, directory) == Some(true));
        let rule = rule.map_or("larger files", |(name, _)| name);
        self.hit(rule.to_owned(), entry.path.clone());
        false
    }
}

/// Count for no longer than `time`.
pub fn preview(
    sources: &[PathBuf],
    excludes: &Excludes,
    one_file_system: bool,
    time: Duration,
) -> Result<Preview> {
    let until = Instant::now() + time;
    let watcher = Arc::new(Watcher {
        selection: Selection::new(excludes)?,
        rules: excludes.rules()?,
        hits: Mutex::default(),
    });
    let mut preview = Preview {
        complete: true,
        ..Preview::default()
    };
    let count = |root: &Path, filter: Option<Arc<dyn Filter>>, amount: &mut Amount| {
        let options = ScanOptions {
            one_file_system,
            filter,
            ..ScanOptions::default()
        };
        let mut complete = true;
        // What cannot be read is not counted. The backup warns of it.
        let _ = InterimScanner.scan(root, &options, &mut |item| {
            if let Item::Entry(entry) = item {
                amount.add(&entry);
            }
            if Instant::now() < until {
                return ControlFlow::Continue(());
            }
            complete = false;
            ControlFlow::Break(())
        });
        complete
    };
    for source in sources {
        let filter: Arc<dyn Filter> = watcher.clone();
        preview.complete &= count(source, Some(filter), &mut preview.taken);
    }
    let hits = std::mem::take(&mut *watcher.hits.lock().unwrap());
    let mut excluded: BTreeMap<String, Amount> = BTreeMap::new();
    for (rule, path) in hits {
        let amount = excluded.entry(rule).or_default();
        preview.complete &= count(&path, None, amount);
    }
    preview.excluded = excluded.into_iter().collect();
    preview
        .excluded
        .sort_by_key(|(_, amount)| std::cmp::Reverse((amount.bytes, amount.files)));
    Ok(preview)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn each_rule_says_what_it_leaves_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for (path, size) in [
            ("a.txt", 10),
            ("b.tmp", 20),
            ("keep.tmp", 5),
            ("node_modules/x/y.js", 300),
            ("node_modules/z.tmp", 1),
            ("cached/data", 40),
            ("big", 5000),
        ] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![0; size]).unwrap();
        }
        let tag = "Signature: 8a477f597d28d172789f06886806bc55";
        fs::write(root.join("cached/CACHEDIR.TAG"), tag).unwrap();
        let excludes = Excludes {
            patterns: vec!["*.tmp".into(), "!keep.tmp".into()],
            presets: vec!["node_modules".into()],
            caches: true,
            larger_than: Some(1000),
            ..Excludes::default()
        };
        let all = std::slice::from_ref(&root);
        let time = Duration::from_secs(60);
        let found = preview(all, &excludes, false, time).unwrap();
        let amount = |files, bytes| Amount { files, bytes };
        assert_eq!(found.taken, amount(3, 15 + tag.len() as u64));
        let excluded = [
            ("larger files", amount(1, 5000)),
            ("node_modules", amount(2, 301)),
            ("CACHEDIR.TAG", amount(1, 40)),
            ("*.tmp", amount(1, 20)),
        ];
        assert_eq!(
            found.excluded,
            excluded.map(|(rule, amount)| (rule.to_owned(), amount))
        );
        assert!(found.complete);
        let found = preview(all, &excludes, false, Duration::ZERO).unwrap();
        assert!(!found.complete);
    }
}
