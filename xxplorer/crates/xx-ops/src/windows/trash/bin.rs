//! Recycle Bin view, exact restore preparation and reviewed Empty transactions.
use super::*;
use std::path::{Component, Prefix};
use xx_winapi::directory::trash::{PurgeReport, purge_bin, read_bin};

#[derive(Clone, Debug)]
pub struct BinItem {
    pub name: OsString,
    pub original_folder: Option<PathBuf>,
    pub deleted: Option<u64>,
    pub date_label: Option<OsString>,
    recycled: Option<Recycled>,
    origin: Option<PreparedTrash>,
    exact_name: bool,
}

impl BinItem {
    pub fn can_restore(&self) -> bool {
        self.recycled.is_some()
            && (self.origin.is_some()
                || self.exact_name
                    && validate_new_name(&self.name).is_ok()
                    && self.original_folder.as_deref().is_some_and(local_drive))
    }

    /// Where Windows keeps it, if it says.
    pub fn stored(&self) -> Option<&std::path::Path> {
        self.recycled.as_ref().map(Recycled::path)
    }

    pub fn can_empty(&self) -> bool {
        self.recycled.is_some()
    }

    pub fn matches_undo(&self, entry: &Receipt) -> bool {
        self.recycled.as_ref() == Some(&entry.recycled)
    }

    /// Prepare before mutating anything. The recorded app origin, when available,
    /// takes priority over the physical handoff directory seen by the Shell.
    pub fn prepare_restore(&self) -> io::Result<Receipt> {
        if !self.can_restore() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "This Recycle Bin item's exact restore location is not available",
            ));
        }
        let recycled = self.recycled.clone().expect("checked receipt");
        let original = match &self.origin {
            Some(original) => original.clone(),
            None => {
                let folder = self.original_folder.as_ref().expect("checked folder");
                let dir = Dir::open_shown(folder)?;
                dir.0.check_recycle_support(&self.name)?;
                PreparedTrash {
                    parent: dir.pin()?,
                    display_folder: folder.clone(),
                    name: self.name.clone(),
                    stamp: recycled.stamp(),
                    disk_usage: false,
                }
            }
        };
        Ok(Receipt {
            original,
            recycled,
            restored_stage: None,
            restored: false,
        })
    }
}

/// Until 2026-12-25 items went to the bin from a hidden folder made beside them, which Windows then
/// took for the place they came from.
fn without_stage(folder: PathBuf) -> PathBuf {
    let stage = (folder.file_name().and_then(OsStr::to_str))
        .and_then(|name| name.strip_prefix(".xxpart-trash-put-"))
        .is_some_and(|nonce| nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_hexdigit()));
    match folder.parent() {
        Some(parent) if stage => parent.to_owned(),
        _ => folder,
    }
}

fn local_drive(path: &std::path::Path) -> bool {
    path.is_absolute()
        && matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
}

#[must_use]
pub struct EmptyPlan {
    rows: Vec<BinItem>,
    unavailable: usize,
}

impl EmptyPlan {
    /// Take the snapshot offered to the confirmation. An unavailable item is left
    /// untouched. Items that arrive while the question is open are not in this plan.
    pub fn from_displayed(rows: &[BinItem]) -> Self {
        let available: Vec<_> = rows.iter().filter(|row| row.can_empty()).cloned().collect();
        Self {
            unavailable: rows.len() - available.len(),
            rows: available,
        }
    }

    pub fn count(&self) -> usize {
        self.rows.len()
    }

    pub fn unavailable(&self) -> usize {
        self.unavailable
    }

    /// Run only on explicit confirmation of the immutable display snapshot.
    pub fn confirm(self) -> io::Result<EmptyOutcome> {
        let receipts: Vec<_> = self
            .rows
            .iter()
            .filter_map(|row| row.recycled.clone())
            .collect();
        let PurgeReport {
            removed,
            missing,
            failed,
            first_error,
        } = purge_bin(&receipts)?;
        Ok(EmptyOutcome {
            removed,
            missing,
            failed,
            unavailable: self.unavailable,
            first_error,
        })
    }
}

pub struct EmptyOutcome {
    removed: Vec<Recycled>,
    pub missing: usize,
    pub failed: usize,
    pub unavailable: usize,
    pub first_error: Option<io::Error>,
}

impl EmptyOutcome {
    pub fn removed(&self) -> usize {
        self.removed.len()
    }

    pub fn removed_undo(&self, entry: &Receipt) -> bool {
        self.removed.contains(&entry.recycled)
    }
}

impl Trash {
    pub fn list_bin(&self, session_undo: &[Receipt]) -> io::Result<Vec<BinItem>> {
        Ok(read_bin()?
            .into_iter()
            .map(|row| {
                let origin = session_undo
                    .iter()
                    .find(|entry| !entry.restored && row.recycled.as_ref() == Some(&entry.recycled))
                    .map(|entry| entry.original.clone());
                let original_folder = origin
                    .as_ref()
                    .map(|entry| entry.display_folder.clone())
                    .or(row.original_folder.map(without_stage));
                let name = origin
                    .as_ref()
                    .map(|entry| entry.name.clone())
                    .unwrap_or(row.name);
                BinItem {
                    name,
                    original_folder,
                    deleted: row.deleted,
                    date_label: row.date_label,
                    recycled: row.recycled,
                    origin,
                    exact_name: row.exact_name,
                }
            })
            .collect())
    }
}
