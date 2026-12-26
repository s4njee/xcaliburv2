//! Hand-off to the Shell through guarded local filesystem directories.

use super::*;
use crate::{directory::rename::RenameStamp, shell_recycle};
use windows_sys::Win32::{
    Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom},
    Storage::{
        CloudFilters::{CF_REVERT_FLAG_NONE, CfRevertPlaceholder},
        FileSystem::{FILE_ADD_FILE, GetDriveTypeW},
    },
    System::WindowsProgramming::DRIVE_FIXED,
};

const PUT: &str = ".xxpart-trash-put-";
const GET: &str = ".xxpart-trash-get-";

/// These are explicit Shell refusal codes, not a mapping of generic IO failures.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecycleRefused {
    TooLarge,
    Disabled,
    BinUnavailable,
    PathTooLong,
}

impl std::fmt::Display for RecycleRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::TooLarge => "Windows reported that this item is too large for the Recycle Bin",
            Self::Disabled => "Windows reported that recycling is disabled for this item",
            Self::BinUnavailable => "Windows reported no Recycle Bin for this item",
            Self::PathTooLong => "The path of this item is too long for the Recycle Bin",
        })
    }
}

impl std::error::Error for RecycleRefused {}

/// Identified Shell result, never a name assembled from the contents of $Recycle.Bin.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Recycled {
    receipt: shell_recycle::Receipt,
    observed: RenameStamp,
}

impl Recycled {
    pub fn stamp(&self) -> RenameStamp {
        self.observed
    }

    /// Where the Shell put it. For saving, together with [`stamp`](Self::stamp).
    pub fn path(&self) -> &Path {
        &self.receipt.0
    }

    /// The item there is still this one. Changes nothing.
    pub fn check(&self) -> io::Result<()> {
        let (parent, leaf) = receipt_parts(&self.receipt)?;
        ShellFolder::open(parent)?
            .dir()
            .require_trash_stamp(leaf, self.observed)
    }

    /// A saved one. Taking it back out checks that the item there is still this one.
    pub fn saved(path: PathBuf, observed: RenameStamp) -> Self {
        Self {
            receipt: shell_recycle::Receipt(path),
            observed,
        }
    }
}

#[derive(Debug)]
pub struct BinRow {
    pub recycled: Option<Recycled>,
    pub name: std::ffi::OsString,
    pub exact_name: bool,
    pub original_folder: Option<PathBuf>,
    pub deleted: Option<u64>,
    pub date_label: Option<std::ffi::OsString>,
}

pub struct PurgeReport {
    pub removed: Vec<Recycled>,
    pub missing: usize,
    pub failed: usize,
    pub first_error: Option<io::Error>,
}

/// Read the system namespace without opening the original folders or traversing a
/// deleted directory. Unavailable rows remain visible but cannot authorize changes.
pub fn read_bin() -> io::Result<Vec<BinRow>> {
    use std::collections::HashMap;
    let mut parents = HashMap::new();
    Ok(shell_recycle::bin::read()?
        .into_iter()
        .map(|row| {
            let recycled = row.receipt.and_then(|receipt| {
                let (parent, leaf) = receipt_parts(&receipt).ok()?;
                // Read-only opens use normal share flags and releases happen before
                // returning the view. There is at most one open per Bin directory.
                let parent = parents.entry(parent.to_owned()).or_insert_with(|| {
                    let mut path = std::ffi::OsString::from(r"\\?\");
                    path.push(parent);
                    Directory::open_verbatim(Path::new(&path))
                        .ok()
                        .filter(|dir| dir.publication_volume().is_ok())
                });
                let observed = parent.as_ref()?.inspect_batch_rename(leaf).ok()?;
                (observed.reparse_tag.is_none()).then_some(Recycled { receipt, observed })
            });
            BinRow {
                recycled,
                name: row.name,
                exact_name: row.exact_name,
                original_folder: row.original_folder,
                deleted: row.deleted,
                date_label: row.date_label,
            }
        })
        .collect())
}

/// No global SHEmptyRecycleBin call is made. The exact receipt must still be in
/// the system namespace and match the snapshot's checked object before removal.
pub fn purge_bin(expected: &[Recycled]) -> io::Result<PurgeReport> {
    use std::collections::HashMap;
    if expected.is_empty() {
        return Ok(PurgeReport {
            removed: Vec::new(),
            missing: 0,
            failed: 0,
            first_error: None,
        });
    }
    let mut proofs = HashMap::new();
    for item in expected {
        if let Some(existing) = proofs.insert(item.receipt.clone(), item)
            && existing != item
        {
            return Err(invalid(
                "Conflicting identities in Windows Recycle Bin confirmation",
            ));
        }
    }
    let receipts: Vec<_> = proofs.keys().cloned().collect();
    let report = shell_recycle::bin::purge(&receipts, |receipt| {
        let expected = proofs
            .get(receipt)
            .ok_or_else(|| invalid("Unconfirmed recycle receipt"))?;
        let (parent, name) = receipt_parts(receipt)?;
        let guard = ShellFolder::open(parent)?;
        guard.dir().publication_volume()?;
        guard.dir().require_trash_stamp(name, expected.observed)?;
        Ok(guard)
    })?;
    Ok(PurgeReport {
        removed: report
            .removed
            .iter()
            .filter_map(|receipt| proofs.get(receipt).map(|p| (*p).clone()))
            .collect(),
        missing: report.missing,
        failed: report.failed,
        first_error: report.first_error,
    })
}

impl Directory {
    pub fn recycle_display_folder(&self) -> io::Result<PathBuf> {
        shell_recycle::drive_path(&self.0.diagnostic_drive_path()?)
    }

    /// Claim a hidden, exclusively owned stage before offering its path to the Shell.
    pub fn create_recycle_stage(&self, restoring: bool) -> io::Result<(String, Self)> {
        self.publication_volume()?;
        let mut bytes = [0u8; 16];
        // SAFETY: the system RNG requires no algorithm handle with this flag and
        // receives a writable buffer for the precise supplied length.
        let code = unsafe {
            BCryptGenRandom(
                ptr::null_mut(),
                bytes.as_mut_ptr(),
                bytes.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if code != 0 {
            return Err(nt_error(code));
        }
        // Keep the two prefixes the same length. A put path admitted near the Shell's
        // path limit must not become too long simply because it is an undo request.
        let phase = if restoring { GET } else { PUT };
        let nonce = format!("{:032x}", u128::from_be_bytes(bytes));
        let name = format!("{phase}{nonce}");
        validate_stage_name(&name)?;
        if restoring {
            // The Shell reapplies inherited permissions when moving out of the bin.
            // Give the incoming payload the original parent's inheritance, not the
            // protected DACL used on a source stage.
            return self.create_stage(&name).map(|stage| (name, stage));
        }
        let protection = crate::private_directory::PrivateDirectory::for_user()?;
        let file = self.relative_open_with_security(
            component_wide(OsStr::new(&name))?,
            RelativeOpen {
                access: DIRECTORY_ACCESS | FILE_WRITE_ATTRIBUTES,
                share: SHARE,
                options: FILE_DIRECTORY_FILE,
                disposition: FILE_CREATE,
                attributes: STAGE_ATTRIBUTES,
                object_attributes: OBJ_DONT_REPARSE,
                retry_locks: false,
            },
            Some(&protection),
        )?;
        let stage = Self::from_file(file)?;
        stage.confirm_stage_attributes()?;
        Ok((name, stage))
    }

    /// Verify the drive and name before parking the user's selection.
    pub fn check_recycle_support(&self, name: &OsStr) -> io::Result<()> {
        self.publication_volume()?;
        if !matches!(self.0.file_system()?, FileSystem::Ntfs) {
            return Err(unsupported("Recycle Bin is only verified on local NTFS"));
        }
        let path = self.0.diagnostic_drive_path()?;
        let ordinary = shell_recycle::drive_path(&path)?;
        if !valid_component(name) {
            return Err(invalid("Expected a literal Windows recycle name"));
        }
        // The volume itself: it may be mounted in a folder of a drive of another kind.
        let volume = self.volume_path()?;
        let root: Vec<_> = (volume.as_os_str().encode_wide().take(49))
            .chain([0])
            .collect();
        // SAFETY: root is `\\?\Volume{…}\`, which `volume_path` checked, and NUL.
        if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
            return Err(unsupported(
                "This drive has no verified Windows Recycle Bin",
            ));
        }
        shell_recycle::drive_path(&ordinary.join(name))?;
        Ok(())
    }

    /// Whether the item can go there from a stage beside it, which makes its path longer.
    pub fn recycle_stage_fits(&self, name: &OsStr) -> io::Result<()> {
        let folder = shell_recycle::drive_path(&self.0.diagnostic_drive_path()?)?;
        let stage = folder.join(format!("{PUT}{:032x}", 0));
        shell_recycle::drive_path(&stage.join(name)).map(drop)
    }

    /// Recycle an exact item in a stage exclusively claimed by the application.
    pub fn recycle_staged(&self, name: &OsStr, expected: RenameStamp) -> io::Result<Recycled> {
        self.check_recycle_support(name)?;
        let expected = self.leave_cloud(name, expected)?;
        let guarded = ShellFolder::from_directory(self)?;
        let receipt = shell_recycle::recycle(&guarded.path, name, || {
            self.require_trash_stamp(name, expected)
        })?;
        let (parent, leaf) = receipt_parts(&receipt)?;
        let bin = ShellFolder::open(parent)?;
        self.require_same_publication_volume(bin.dir())?;
        let observed = bin.dir().inspect_batch_rename(leaf)?;
        preserved(expected, observed, false)?;
        Ok(Recycled { receipt, observed })
    }

    /// Make a cloud provider's folder an ordinary one. The Shell refuses to recycle one that
    /// isn't empty ("The directory is not empty"); Explorer copies such a folder instead. Only
    /// the folder itself matters, not what is inside.
    fn leave_cloud(&self, name: &OsStr, expected: RenameStamp) -> io::Result<RenameStamp> {
        if !expected.stamp.directory {
            return Ok(expected);
        }
        self.require_trash_stamp(name, expected)?;
        let folder = self.open_rename(name, FILE_ADD_FILE | FILE_WRITE_ATTRIBUTES, None)?;
        if !folder.is_cloud_item()? {
            return Ok(expected);
        }
        // SAFETY: the live handle of the checked folder, used without overlapped I/O.
        crate::errors::check(unsafe {
            CfRevertPlaceholder(
                folder.0.as_raw_handle(),
                CF_REVERT_FLAG_NONE,
                ptr::null_mut(),
            )
        })?;
        drop(folder);
        // Windows sets the folder's change time. Nothing else may be different.
        let ordinary = self.inspect_batch_rename(name)?;
        preserved(expected, ordinary, false)?;
        Ok(ordinary)
    }

    /// Pull the exact Shell result into an empty app-owned stage. Final publication
    /// stays handle-based and no-replace, outside the Shell's normal conflict rules.
    pub fn pull_recycled(&self, recycled: &Recycled, name: &OsStr) -> io::Result<()> {
        self.check_recycle_support(name)?;
        let destination = ShellFolder::from_directory(self)?;
        let (parent, leaf) = receipt_parts(&recycled.receipt)?;
        let bin = ShellFolder::open(parent)?;
        self.require_same_publication_volume(bin.dir())?;
        shell_recycle::recover(&recycled.receipt, &destination.path, name, || {
            bin.dir().require_trash_stamp(leaf, recycled.observed)?;
            if self.rename_name_occupied(name, self.name_case()?)? {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "Restore stage is occupied",
                ));
            }
            Ok(())
        })
    }

    fn require_trash_stamp(&self, name: &OsStr, expected: RenameStamp) -> io::Result<()> {
        if self.inspect_batch_rename(name)? != expected {
            return Err(io::Error::other(
                crate::file_identity::RecheckError::Changed,
            ));
        }
        Ok(())
    }
}

/// Nothing here opens or parses a Recycle Bin metadata file. The namespace handler
/// issues an exact item path, which we then bind with our ordinary file identity checks.
fn receipt_parts(receipt: &shell_recycle::Receipt) -> io::Result<(&Path, &OsStr)> {
    receipt
        .0
        .parent()
        .zip(receipt.0.file_name())
        .ok_or_else(|| invalid("The Windows Recycle Bin returned an invalid receipt"))
}

struct ShellFolder {
    path: PathBuf,
    /// No ancestor binding is released while the Shell is using its path.
    chain: Vec<Directory>,
    /// The folders on the way that a drive is mounted in.
    _mounts: Vec<MetadataHandle>,
}

impl ShellFolder {
    fn from_directory(dir: &Directory) -> io::Result<Self> {
        let path = shell_recycle::drive_path(&dir.0.diagnostic_drive_path()?)?;
        let folder = Self::open(&path)?;
        let (expected, seen) = (dir.stamp()?, folder.dir().stamp()?);
        if expected.file_id != seen.file_id
            || expected.created != seen.created
            || expected.volume_guid != seen.volume_guid
            || expected.reliability != Reliability::Strong
            || seen.reliability != Reliability::Strong
        {
            return Err(io::Error::other(
                crate::file_identity::RecheckError::Changed,
            ));
        }
        Ok(folder)
    }

    fn open(path: &Path) -> io::Result<Self> {
        let ordinary = shell_recycle::drive_path(path)?;
        let mut verbatim = std::ffi::OsString::from(r"\\?\");
        verbatim.push(&ordinary);
        let verbatim = Path::new(&verbatim);
        validate_path(verbatim)?;
        let mut components = verbatim.components();
        let Some(Component::Prefix(prefix)) = components.next() else {
            return Err(invalid("Missing Windows drive prefix for recycle"));
        };
        let mut root = prefix.as_os_str().to_os_string();
        root.push("\\");
        const HELD: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
        let mut chain = vec![Directory::open_root(Path::new(&root), HELD)?];
        let mut mounts = Vec::new();
        for component in components {
            match component {
                Component::RootDir => (),
                Component::Normal(name) => {
                    let parent = chain.last().expect("retained root");
                    let child = parent.relative(
                        name,
                        DIRECTORY_ACCESS,
                        HELD,
                        FILE_DIRECTORY_FILE,
                        FILE_OPEN,
                        0,
                    );
                    let child = match child.and_then(Directory::from_file) {
                        Err(error) if is_link_refusal(&error) => {
                            let (folder, root) = parent.drive_in(name, HELD)?.ok_or(error)?;
                            mounts.push(folder);
                            Directory::open_root(&root, HELD)?
                        }
                        child => child?,
                    };
                    chain.push(child);
                }
                _ => return Err(invalid("Expected a literal Windows recycle directory")),
            }
        }
        let guarded = Self {
            path: ordinary,
            chain,
            _mounts: mounts,
        };
        let actual = shell_recycle::drive_path(&guarded.dir().0.diagnostic_drive_path()?)?;
        if actual != guarded.path {
            return Err(invalid(
                "The checked Windows recycle directory changed spelling",
            ));
        }
        Ok(guarded)
    }

    fn dir(&self) -> &Directory {
        self.chain.last().expect("retained root")
    }
}

/// A same-volume namespace move changes the NTFS change time. Birth times at
/// previously occupied destination names can tunnel and must be separately repaired.
pub fn preserved(before: RenameStamp, after: RenameStamp, allow_tunnel: bool) -> io::Result<()> {
    let first = before.stamp;
    let second = after.stamp;
    if first.reliability != Reliability::Strong
        || first.delete_pending
        || second.delete_pending
        || !matches!(first.file_id, FileId::Full { .. })
        || (!allow_tunnel && first.created != second.created)
        || after
            != (RenameStamp {
                stamp: Stamp {
                    changed: second.changed,
                    created: second.created,
                    ..first
                },
                ..before
            })
    {
        return Err(io::Error::other(
            crate::file_identity::RecheckError::Changed,
        ));
    }
    Ok(())
}
