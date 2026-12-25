//! Copy a snapshot into another repository as a standalone one (FMT-8).

use super::*;
use crate::restore::{self, Fetch, Selected};

/// `spec` says what the new snapshot is called. Of its sources only the
/// names are used. An error leaves no snapshot.
pub fn export<S: Store + Sync, D: Store + Sync>(
    from: &Repository<S>,
    snapshot: &Snapshot,
    to: &Repository<D>,
    spec: &BackupSpec,
    index: &mut dyn DedupIndex,
    reporter: &mut dyn Reporter,
    check: &mut dyn FnMut() -> job::Result<()>,
) -> job::Result<Report> {
    let work = Work::fed(Box::new(|run, reporter| run.copy(from, snapshot, reporter)))?;
    carry_out(to, spec, work, None, index, reporter, check)
}

impl<S: Store> Run<'_, S> {
    fn copy<F: Store + Sync>(
        &mut self,
        from: &Repository<F>,
        snapshot: &Snapshot,
        reporter: &mut dyn Reporter,
    ) -> job::Result<()> {
        let selected = Selected::new(&restore::RestoreOptions::default())?;
        let items = restore::gather(from, snapshot, &selected)?;
        let mut links: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
        let mut wanted = Vec::new();
        for row in items.iter()? {
            let (_, item) = row?;
            match &item.link {
                Some(first) => {
                    let names = links.entry(first.0.clone()).or_default();
                    names.push(item.entry.path.0);
                }
                None => wanted.extend(restore::wanted_chunks([&item])?),
            }
        }
        let reporter = RefCell::new(reporter);
        reporter.borrow_mut().report(Event::Totals {
            entries: Some(snapshot.stats.entries),
            bytes: Some(snapshot.stats.bytes),
        })?;
        let mut fetch = Fetch::new(from, snapshot, wanted)?;
        for row in items.iter()? {
            reporter.borrow().cancelled()?;
            let (id, item) = row?;
            let entry = &item.entry;
            let path = &entry.path.0;
            self.counters.entries += 1;
            self.counters.files += u64::from(entry.is_regular());
            reporter.borrow_mut().report(Event::EntryStarted {
                id,
                path: Path::new("/").join(path).into(),
                size: entry.is_regular().then_some(entry.size),
            })?;
            if item.link.is_some() {
                // It came with the first name, which counts its bytes once.
                self.counters.logical_bytes += entry.size;
            } else if entry.is_regular() {
                let names = links.remove(path).unwrap_or_default();
                let mut meta = entry.metadata()?;
                // Another name may have been the first one there.
                meta.kind = Kind::File;
                let read = fetch.read(&item, |data| {
                    let (len, b3, loc) = self.content_of(data, path, &meta, &names, &reporter)?;
                    if len != entry.size || b3 != entry.b3 {
                        return Err(Error::corrupt(
                            "the content does not have the digest in the manifest",
                        ));
                    }
                    let entry = Entry::new(path.clone(), meta, len, b3, loc, None);
                    Ok(self.wait_linked(entry, &names)?)
                });
                reporter.borrow().cancelled()?;
                read.map_err(|error| restore::named(&item, &error))?;
            } else if let Some(entry) = self.contentless(path, entry.metadata()?)? {
                self.wait(entry, None)?;
            }
            reporter.borrow_mut().report(Event::EntryFinished {
                id,
                outcome: EntryOutcome::Done,
                entries_done: self.counters.entries,
            })?;
        }
        Ok(())
    }
}
