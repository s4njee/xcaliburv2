//! WIN-T03. Ordinary Delete either recycles, reports an error, or returns an
//! explicit, single-use permanent-delete offer. It never silently erases bytes.

use super::*;
use crate::windows::delete::{DeleteFailure, DeleteProgress, PreparedDelete, ReadOnlyPolicy};
use std::path::Path;
use xx_winapi::directory::delete::HeldRemoteDelete;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NoRecycle {
    NetworkShare,
    Shell(RecycleRefused),
}

pub use xx_winapi::directory::trash::RecycleRefused;

impl fmt::Display for NoRecycle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NetworkShare => {
                f.write_str("The Windows Recycle Bin does not handle this network share")
            }
            Self::Shell(reason) => reason.fmt(f),
        }
    }
}

#[derive(Debug)]
enum VerifiedDelete {
    Local(PreparedDelete),
    Remote(HeldRemoteDelete),
}

/// Holding this value does not delete anything. Dismissing it releases any remote
/// handles. The explicit confirmation consumes this exact snapshot.
#[must_use]
#[derive(Debug)]
pub struct PermanentOffer {
    pub reason: NoRecycle,
    prepared: VerifiedDelete,
}

impl PermanentOffer {
    pub fn name(&self) -> &OsStr {
        match &self.prepared {
            VerifiedDelete::Local(item) => item.name(),
            VerifiedDelete::Remote(item) => item.name(),
        }
    }

    pub fn confirm(
        self,
        report: impl FnMut(&Path, DeleteProgress) -> io::Result<()>,
    ) -> Result<DeleteProgress, DeleteFailure> {
        match self.prepared {
            VerifiedDelete::Local(item) => item.confirm(ReadOnlyPolicy::Keep, report),
            VerifiedDelete::Remote(item) => item.confirm(report),
        }
    }
}

#[derive(Debug)]
pub enum DeleteRoute {
    Recycled(Box<Receipt>),
    Ask(Box<PermanentOffer>),
}

impl Dir {
    pub fn is_remote_delete_location(&self) -> io::Result<bool> {
        self.0.is_remote_delete_location()
    }

    /// Route a Delete command. Only an authoritative location or a known Shell
    /// refusal, with the exact original still in place, can offer permanent erase.
    pub fn route_delete(&self, name: &OsStr) -> io::Result<DeleteRoute> {
        if self.0.is_remote_delete_location()? {
            return Ok(DeleteRoute::Ask(Box::new(PermanentOffer {
                reason: NoRecycle::NetworkShare,
                prepared: VerifiedDelete::Remote(self.0.hold_remote_delete(name)?),
            })));
        }

        let source = self.prepare_trash(name)?;
        self.route_recycle(source, |prepared| Trash.recycle(prepared))
    }

    fn route_recycle(
        &self,
        source: PreparedTrash,
        put: impl FnOnce(PreparedTrash) -> Result<Receipt, TrashFailure>,
    ) -> io::Result<DeleteRoute> {
        match put(source.clone()) {
            Ok(entry) => Ok(DeleteRoute::Recycled(Box::new(entry))),
            Err(failure) => {
                let reason = failure
                    .source
                    .get_ref()
                    .and_then(|err| err.downcast_ref::<RecycleRefused>())
                    .copied();
                let Some(reason) =
                    reason.filter(|_| failure.staged.is_none() && !failure.check_recycle_bin)
                else {
                    return Err(io::Error::new(failure.source.kind(), failure));
                };
                // A possible/staged recycle handoff must not be confused with a
                // refusal. Reopen the pinned parent, verify the original full ID
                // and metadata after rollback, then capture a new local delete stamp.
                let parent = source.parent.open()?;
                let current = parent.0.inspect_batch_rename(&source.name)?;
                preserved(source.stamp, current, false)?;
                let selection = parent.prepare_permanent_delete(&source.name)?;
                if selection.observed() != current.stamp {
                    return Err(io::Error::other(
                        "The original file changed while preparing confirmation",
                    ));
                }
                Ok(DeleteRoute::Ask(Box::new(PermanentOffer {
                    reason: NoRecycle::Shell(reason),
                    prepared: VerifiedDelete::Local(selection),
                })))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn ordinary_errors_and_uncertain_handoffs_never_offer_permanent_delete() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let name = OsStr::new("retained.txt");
        let path = temp.path().join(name);
        fs::write(&path, b"retained")?;
        let dir = Dir::open_absolute(temp.path())?;
        let source = dir.prepare_trash(name)?;
        for (error, staged, check_recycle_bin) in [
            (io::Error::from_raw_os_error(32), None, false),
            (io::Error::from_raw_os_error(5), None, false),
            (
                io::Error::new(io::ErrorKind::Unsupported, RecycleRefused::TooLarge),
                Some(path.clone()),
                false,
            ),
            (
                io::Error::new(io::ErrorKind::Unsupported, RecycleRefused::TooLarge),
                None,
                true,
            ),
        ] {
            assert!(
                dir.route_recycle(source.clone(), |_| Err(TrashFailure {
                    source: error,
                    staged,
                    check_recycle_bin,
                }))
                .is_err()
            );
            assert_eq!(fs::read(&path)?, b"retained");
        }
        fs::rename(&path, temp.path().join("moved"))?;
        fs::write(&path, b"replacement")?;
        assert!(
            dir.route_recycle(source, |_| Err(TrashFailure {
                source: io::Error::new(io::ErrorKind::Unsupported, RecycleRefused::TooLarge),
                staged: None,
                check_recycle_bin: false,
            }))
            .is_err()
        );
        assert_eq!(fs::read(&path)?, b"replacement");
        assert_eq!(fs::read(temp.path().join("moved"))?, b"retained");
        Ok(())
    }
}
