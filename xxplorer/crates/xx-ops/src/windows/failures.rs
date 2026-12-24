//! WIN-O07: preserve the original error while exposing per-item diagnosis and skip grouping.

use super::{Dir, delete::ReadOnlyNeedsConfirmation};
use std::{error::Error, ffi::OsStr, io};
use xx_winapi::{
    directory::{LockHolder, copy::CopyError},
    errors::FileFailure,
    file_identity::{RecheckError, Stamp},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FailureKind {
    Native(FileFailure),
    /// Windows returned access denied and the relevant, checked regular file was read-only.
    /// The attribute may explain the failure. It does not establish what the ACL allows.
    PossiblyReadOnlyFile,
    ReadOnlyNeedsConfirmation,
    ReparsePoint,
    DeletePending,
    WeakIdentity,
    EntryChanged,
    NeedsEncryptionSupport,
    CannotPreserveMarkOfTheWeb,
    Unclassified,
}

#[derive(Clone, Copy, Debug)]
pub enum AccessCheck {
    Other,
    /// Only for an operation that is documented to fail on a read-only regular file.
    RequiresWritableFile(Stamp),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Classification {
    pub kind: FailureKind,
    pub win32_code: Option<i32>,
}

impl Classification {
    pub fn of(error: &(dyn Error + 'static), access: AccessCheck) -> Self {
        let mut current = Some(error);
        let mut fallback = FailureKind::Unclassified;
        // Unwrap io::Error explicitly: Error::source can skip its immediate payload.
        // Bound traversal in case a caller supplies a pathological custom error chain.
        for _ in 0..32 {
            let Some(error) = current else { break };
            if let Some(error) = error.downcast_ref::<io::Error>() {
                if let Some(code) = error.raw_os_error() {
                    let native = FileFailure::from_win32(code);
                    let kind = if native == FileFailure::AccessDenied
                        && matches!(access, AccessCheck::RequiresWritableFile(stamp)
                            if stamp.is_read_only_file() && !stamp.is_reparse_point() && !stamp.delete_pending)
                    {
                        FailureKind::PossiblyReadOnlyFile
                    } else {
                        FailureKind::Native(native)
                    };
                    return Self {
                        kind,
                        win32_code: Some(code),
                    };
                }
                if fallback == FailureKind::Unclassified {
                    fallback = match error.kind() {
                        io::ErrorKind::NotFound => FailureKind::Native(FileFailure::NotFound),
                        io::ErrorKind::AlreadyExists => {
                            FailureKind::Native(FileFailure::AlreadyExists)
                        }
                        io::ErrorKind::DirectoryNotEmpty => {
                            FailureKind::Native(FileFailure::DirectoryNotEmpty)
                        }
                        io::ErrorKind::StorageFull => FailureKind::Native(FileFailure::OutOfSpace),
                        io::ErrorKind::QuotaExceeded => FailureKind::Native(FileFailure::DiskQuota),
                        io::ErrorKind::CrossesDevices => {
                            FailureKind::Native(FileFailure::AcrossVolumes)
                        }
                        _ => FailureKind::Unclassified,
                    };
                }
                current = error.get_ref().map(|inner| inner as &dyn Error);
                continue;
            }
            let kind = if let Some(error) = error.downcast_ref::<RecheckError>() {
                match error {
                    RecheckError::ReparsePoint => Some(FailureKind::ReparsePoint),
                    RecheckError::DeletePending => Some(FailureKind::DeletePending),
                    RecheckError::WeakIdentity => Some(FailureKind::WeakIdentity),
                    RecheckError::Changed => Some(FailureKind::EntryChanged),
                    RecheckError::Io(_) => None,
                }
            } else if let Some(error) = error.downcast_ref::<CopyError>() {
                match error {
                    CopyError::NeedsEncryptionSupport => Some(FailureKind::NeedsEncryptionSupport),
                    CopyError::CannotPreserveMarkOfTheWeb => {
                        Some(FailureKind::CannotPreserveMarkOfTheWeb)
                    }
                    CopyError::Io(_) => None,
                }
            } else if error.is::<ReadOnlyNeedsConfirmation>() {
                Some(FailureKind::ReadOnlyNeedsConfirmation)
            } else {
                None
            };
            if let Some(kind) = kind {
                return Self {
                    kind,
                    win32_code: None,
                };
            }
            current = error.source();
        }
        Self {
            kind: fallback,
            win32_code: None,
        }
    }
}

#[derive(Debug)]
pub enum HolderLookup {
    NotRequested,
    Reported(Vec<LockHolder>),
    Unavailable(io::Error),
}

#[derive(Debug)]
pub struct Diagnosis {
    pub classification: Classification,
    pub holders: HolderLookup,
}

impl Dir {
    /// Inspect the relevant name and original identity after a failed operation. Other entry
    /// failures do not start Restart Manager. This only supplies optional detail to the caller.
    pub fn diagnose_file_failure(
        &self,
        name: &OsStr,
        expected: Stamp,
        error: &(dyn Error + 'static),
        access: AccessCheck,
    ) -> Diagnosis {
        let classification = Classification::of(error, access);
        let holders = if matches!(classification.kind, FailureKind::Native(error) if error.is_lock())
        {
            match self.0.lock_holders(name, expected) {
                Ok(holders) => HolderLookup::Reported(holders),
                Err(error) => HolderLookup::Unavailable(error),
            }
        } else {
            HolderLookup::NotRequested
        };
        Diagnosis {
            classification,
            holders,
        }
    }
}

/// Pending decisions for one batch. Keys are unique item identifiers. This is a queue of
/// decisions only. Marking an item skipped never mutates files or replays a failed operation.
pub struct PendingFailures<K>(Vec<(K, FailureKind)>);

impl<K: Eq> Default for PendingFailures<K> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<K: Eq> PendingFailures<K> {
    pub fn record(&mut self, item: K, kind: FailureKind) {
        if let Some((_, status)) = self.0.iter_mut().find(|(key, _)| key == &item) {
            *status = kind;
        } else {
            self.0.push((item, kind));
        }
    }

    pub fn count_like(&self, selected: &K) -> usize {
        let Some(kind) = self.kind_of(selected) else {
            return 0;
        };
        self.0
            .iter()
            .filter(|(item, candidate)| same_failure(selected, kind, item, *candidate))
            .count()
    }

    pub fn skip_all_like(&mut self, selected: &K) -> Vec<K> {
        let Some(kind) = self.kind_of(selected) else {
            return Vec::new();
        };
        self.0
            .extract_if(.., |(item, candidate)| {
                same_failure(selected, kind, item, *candidate)
            })
            .map(|(item, _)| item)
            .collect()
    }

    fn kind_of(&self, selected: &K) -> Option<FailureKind> {
        self.0
            .iter()
            .find(|(item, _)| item == selected)
            .map(|(_, kind)| *kind)
    }
}

fn same_failure<K: Eq>(selected: &K, kind: FailureKind, item: &K, candidate: FailureKind) -> bool {
    item == selected || (kind != FailureKind::Unclassified && kind == candidate)
}
