//! One host reads a whole source to index it; the others copy that index. BestSource's index is a
//! megabyte or less, and reading a remux again costs minutes of disk and decoder time per host.
//!
//! The copy is an optimisation, never a dependency: each host still opens the source through the
//! index and compares the frames with the plan (`Agent::index`), and a host whose copy failed
//! builds its own.

use super::*;
use std::path::Path;

impl Coordinator {
    /// Starts copying `key`'s index to host `index`. False when there is nothing to copy or this
    /// host already had its one attempt, so it should index the source itself.
    pub(super) fn copy_index(
        &mut self,
        index: usize,
        job: &JobRow,
        key: &str,
        sources: &[SourceRow],
    ) -> bool {
        let entry = (index, key.to_owned());
        if self.copied_indexes.contains(&entry) {
            return false;
        }
        let has_index = |host: &usize| {
            let session = &self.hosts[*host];
            *host != index
                && session.present()
                && session.facts.is_some()
                && sources.iter().any(|source| {
                    source.host == session.target.defaults.name
                        && source.key == key
                        && !source.evicting
                        && source.index_state == Some(TaskState::Verified)
                })
        };
        let Some(from) = std::iter::once(self.here)
            .chain(0..self.hosts.len())
            .find(has_index)
        else {
            return false;
        };
        let place = |host: usize| {
            let root = self.hosts[host].facts.as_ref()?.scratch_root.clone();
            Some(Layout { root }.index_file(key, job.spec.decision.video_index))
        };
        let (Some(source), Some(target)) = (place(from), place(index)) else {
            return false;
        };
        let name = format!("{key}-{index}.bsindex");
        let cancel = transfer::copy_index(
            transfer::IndexCopy {
                host: index,
                from,
                job: job.id,
                key: key.to_owned(),
                source: (self.remote(from), source),
                target: (self.remote(index), target),
                relay: self.layout.root.join("incoming/indexes").join(name),
            },
            self.transfer.clone(),
        );
        self.copied_indexes.insert(entry.clone());
        self.index_copies.insert(entry, cancel);
        true
    }

    pub(super) fn index_copied(
        &mut self,
        host: usize,
        from: usize,
        job: i64,
        key: String,
        result: Result<u64>,
        millis: u128,
    ) -> Result<()> {
        self.index_copies.remove(&(host, key));
        match result {
            Ok(bytes) => self.transfer_event(job, host, "index", bytes, millis, 1, None),
            Err(error) => {
                let name = |index: usize| &self.hosts[index].target.defaults.name;
                let body = json!({"host":name(host),"from":name(from),"direction":"index",
                    "error":format!("{error:#}; indexing the source there")});
                self.store.event("transfer", Some(job), &body)?;
                Ok(())
            }
        }
    }
}

/// Replaces `to` with a checked copy of `from` on this host.
pub(crate) fn install(from: &Path, to: &Path) -> Result<()> {
    let (size, xxh3) = files::hash_file(from)?;
    let folder = to.parent().context("index has no folder")?;
    std::fs::create_dir_all(folder)?;
    let part = Layout::partial(to);
    files::remove_durably(&part)?;
    files::copy_checked(from, &part, size, &xxh3)?;
    std::fs::rename(part, to)?;
    std::fs::File::open(folder)?.sync_all()?;
    Ok(())
}
