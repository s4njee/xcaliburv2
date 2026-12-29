//! Why Windows refuses an access (WIN-V06). It is asked for that access itself, which changes and
//! downloads nothing, and what it answers is looked into: the item's own rules, who has it open,
//! the drive it is on.

mod controlled_folder;
use std::fs::OpenOptions;
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation as f;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows_sys::Win32::Security::{
    AccessCheck, AdjustTokenPrivileges, CheckTokenMembership, DACL_SECURITY_INFORMATION,
    DuplicateToken, GENERIC_MAPPING, GROUP_SECURITY_INFORMATION, GetTokenInformation,
    LookupPrivilegeValueW, OWNER_SECURITY_INFORMATION, PRIVILEGE_SET, PSECURITY_DESCRIPTOR,
    SE_BACKUP_NAME, SE_RESTORE_NAME, SecurityIdentification, TOKEN_ADJUST_PRIVILEGES,
    TOKEN_DUPLICATE, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ADD_FILE, FILE_ALL_ACCESS, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_ENCRYPTED,
    FILE_ATTRIBUTE_READONLY, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_EXECUTE,
    FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
    FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_DATA,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use crate::owner::Sid;

/// What is to be done with an item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    List,
    Read,
    Write,
    /// Make a file in a folder.
    Add,
    /// Delete, move or rename it.
    Remove,
}

impl Want {
    fn right(self) -> u32 {
        match self {
            Self::List => FILE_LIST_DIRECTORY,
            Self::Read => FILE_READ_DATA,
            Self::Write => FILE_WRITE_DATA,
            Self::Add => FILE_ADD_FILE,
            Self::Remove => DELETE,
        }
    }
}

#[derive(Debug)]
pub enum Refusal {
    Missing,
    /// Programs have it open and share it with nobody. Those that are known, by name.
    InUse(Vec<String>),
    /// The attribute that Properties calls Read-only.
    ReadOnly,
    /// The disk takes no changes.
    WriteProtected,
    /// The rules of the item leave it out for this account.
    Rules {
        /// None if even that can't be read.
        owner: Option<Sid>,
        /// The owner can change the rules.
        yours: bool,
    },
    /// Windows Security recorded a Controlled Folder Access block for this app and path.
    ControlledFolder,
    /// Encrypted by Windows (EFS) for another account.
    Encrypted,
    /// Its drive is locked by BitLocker.
    LockedDrive,
    /// The computer, drive or cloud provider that has it doesn't answer.
    Offline,
    /// The app that supplies this cloud placeholder isn't running.
    CloudProviderStopped,
    /// Windows Security keeps it from being opened.
    Infected,
    /// Something else, or access denied although the rules allow it.
    Other(io::Error),
}

const LOCKED_DRIVE: u32 = 0x8031_0000;

/// Whether Windows refused the operation because the cloud provider isn't running.
pub fn is_cloud_provider_stopped(error: &io::Error) -> bool {
    error.raw_os_error() == Some(f::ERROR_CLOUD_FILE_PROVIDER_NOT_RUNNING as i32)
}

/// Why this account can't do `want` with the item at `path` now, if it can't. Of a link, it's
/// about the link itself.
pub fn of(path: &Path, want: Want) -> Option<Refusal> {
    if matches!(want, Want::Read | Want::List)
        && std::fs::symlink_metadata(path)
            .is_ok_and(|meta| crate::cloud::attributes_are_online_only(meta.file_attributes()))
        && let Ok(file) = open(path, FILE_READ_ATTRIBUTES)
    {
        let metadata = crate::file_identity::MetadataHandle(file);
        if metadata.is_cloud_item().unwrap_or(false) {
            // Data access can recall a placeholder even when the probe won't read any bytes.
            let (rules, owner) = match rules(path) {
                Ok(known) => known,
                Err(error) => return Some(Refusal::Other(error)),
            };
            return match allowed(&rules, want.right()) {
                Ok(false) => Some(Refusal::Rules {
                    yours: is_one_of_us(&owner),
                    owner: Some(owner),
                }),
                Ok(true) => None,
                Err(error) => Some(Refusal::Other(error)),
            };
        }
    }
    let error = open(path, want.right()).err()?;
    let code = error.raw_os_error().unwrap_or_default() as u32;
    Some(match code {
        f::ERROR_FILE_NOT_FOUND | f::ERROR_PATH_NOT_FOUND => Refusal::Missing,
        f::ERROR_SHARING_VIOLATION | f::ERROR_LOCK_VIOLATION => {
            Refusal::InUse(crate::eject::users(path))
        }
        f::ERROR_WRITE_PROTECT => Refusal::WriteProtected,
        f::ERROR_ACCESS_DENIED => denied(path, want, error),
        f::ERROR_CLOUD_FILE_PROVIDER_NOT_RUNNING => Refusal::CloudProviderStopped,
        f::ERROR_VIRUS_INFECTED | f::ERROR_VIRUS_DELETED => Refusal::Infected,
        LOCKED_DRIVE => Refusal::LockedDrive,
        f::ERROR_NOT_READY
        | f::ERROR_BAD_NETPATH
        | f::ERROR_NETNAME_DELETED
        | f::ERROR_BAD_NET_NAME
        | f::ERROR_SEM_TIMEOUT
        | f::ERROR_NETWORK_UNREACHABLE
        | f::ERROR_HOST_UNREACHABLE
        | f::ERROR_CLOUD_FILE_NETWORK_UNAVAILABLE => Refusal::Offline,
        _ => Refusal::Other(error),
    })
}

fn open(path: &Path, right: u32) -> io::Result<std::fs::File> {
    // Only a folder needs this flag. Under an administrator it can get around the rules.
    let folder = std::fs::symlink_metadata(path)
        .is_ok_and(|meta| meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0);
    let flag = if folder {
        FILE_FLAG_BACKUP_SEMANTICS
    } else {
        0
    };
    OpenOptions::new()
        .access_mode(right)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(flag | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL)
        .open(path)
}

fn denied(path: &Path, want: Want, error: io::Error) -> Refusal {
    // Finding this in the folder's listing needs no access to the item.
    let attributes = std::fs::symlink_metadata(path).map_or(0, |meta| meta.file_attributes());
    if want == Want::Write && attributes & FILE_ATTRIBUTE_READONLY != 0 {
        return Refusal::ReadOnly;
    }
    let (allowed, owner) = match rules(path) {
        Ok((rules, owner)) => (allowed(&rules, want.right()).ok(), Some(owner)),
        Err(_) => (None, None),
    };
    // Another computer decides about its own: what it says of its rules isn't all.
    if crate::volumes::is_remote(path) || allowed != Some(true) {
        let yours = owner.as_ref().is_some_and(is_one_of_us);
        return Refusal::Rules { owner, yours };
    }
    if matches!(want, Want::Read | Want::Write) && attributes & FILE_ATTRIBUTE_ENCRYPTED != 0 {
        return Refusal::Encrypted;
    }
    if !matches!(want, Want::List | Want::Read) && controlled_folder::blocked(path) {
        return Refusal::ControlledFolder;
    }
    Refusal::Other(error)
}

fn token(rights: u32) -> io::Result<OwnedHandle> {
    let mut token = null_mut();
    // SAFETY: the pseudo handle of this process, and an output that outlives the call.
    if unsafe { OpenProcessToken(GetCurrentProcess(), rights, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just opened, and ours alone.
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

/// Who owns an item, and who may do what with it.
struct Rules(PSECURITY_DESCRIPTOR);

impl Drop for Rules {
    fn drop(&mut self) {
        // SAFETY: Windows allocated it for us, and it is freed once.
        unsafe { LocalFree(self.0) };
    }
}

/// The rules of the item at `path`. Its owner may always read them, but not through a file that is
/// opened as usual: that asks for more.
fn rules(path: &Path) -> io::Result<(Rules, Sid)> {
    let mut name = crate::names::verbatim(path);
    if name.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    name.push(0);
    let (mut record, mut owner) = (null_mut(), null_mut());
    // SAFETY: the name ends in NUL, and the outputs outlive the call. Those not asked for may be
    // null.
    let status = unsafe {
        GetNamedSecurityInfoW(
            name.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut record,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let rules = Rules(record);
    if owner.is_null() {
        return Err(io::Error::other("Windows names no owner"));
    }
    // SAFETY: a valid SID inside `record`, which is still there.
    let owner = unsafe { Sid::copy(owner) };
    Ok((rules, owner))
}

/// What the rules of an item let this account do with it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rights {
    /// Of a folder: list it.
    pub read: bool,
    /// Of a folder: add to it.
    pub change: bool,
    /// Move and rename it too.
    pub delete: bool,
}

/// What this account may do with the item at `path`. Only of a disk here: a server knows other
/// groups than this computer does.
pub fn rights(path: &Path) -> io::Result<Rights> {
    let (own, _) = rules(path)?;
    let from_folder = || {
        let folder = path.parent().and_then(|folder| rules(folder).ok());
        folder.is_some_and(|(rules, _)| allowed(&rules, FILE_DELETE_CHILD).unwrap_or(false))
    };
    Ok(Rights {
        read: allowed(&own, FILE_READ_DATA)?,
        change: allowed(&own, FILE_WRITE_DATA)?,
        delete: allowed(&own, DELETE)? || from_folder(),
    })
}

/// Whether `rules` give this account `right`.
fn allowed(rules: &Rules, right: u32) -> io::Result<bool> {
    let own = token(TOKEN_DUPLICATE | TOKEN_QUERY)?;
    let mut asking = null_mut();
    // SAFETY: a live token, and an output that outlives the call.
    if unsafe { DuplicateToken(own.as_raw_handle(), SecurityIdentification, &mut asking) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: just made, and ours alone.
    let asking = unsafe { OwnedHandle::from_raw_handle(asking) };
    let mapping = GENERIC_MAPPING {
        GenericRead: FILE_GENERIC_READ,
        GenericWrite: FILE_GENERIC_WRITE,
        GenericExecute: FILE_GENERIC_EXECUTE,
        GenericAll: FILE_ALL_ACCESS,
    };
    let mut privileges = [PRIVILEGE_SET::default(); 8];
    let mut length = size_of_val(&privileges) as u32;
    let (mut granted, mut yes) = (0, 0);
    // SAFETY: the descriptor that Windows wrote above, a live token for impersonation, and
    // outputs that outlive the call and are as long as they say.
    let done = unsafe {
        AccessCheck(
            rules.0,
            asking.as_raw_handle(),
            right,
            &mapping,
            privileges.as_mut_ptr(),
            &mut length,
            &mut granted,
            &mut yes,
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(yes != 0)
}

/// Whether this program acts as `account`: the user, or a group they are in.
fn is_one_of_us(account: &Sid) -> bool {
    let mut member = 0;
    // SAFETY: a valid SID. Without a token, Windows takes this program's own.
    unsafe { CheckTokenMembership(null_mut(), account.as_raw(), &mut member) != 0 && member != 0 }
}

/// The account this program runs as.
pub fn user() -> io::Result<Sid> {
    let token = token(TOKEN_QUERY)?;
    // A SID has at most 68 bytes.
    let mut record = [0u64; 16];
    let mut needed = 0;
    // SAFETY: a live token, and a buffer that is as long as it says and aligned for the record.
    unsafe {
        if GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            record.as_mut_ptr().cast(),
            size_of_val(&record) as u32,
            &mut needed,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        // It points into `record`, which is still here.
        Ok(Sid::copy((*record.as_ptr().cast::<TOKEN_USER>()).User.Sid))
    }
}

/// Give up the rights of a backup program, which go around every item's rules. For tests: an app
/// has them switched off, but what runs tests on a server may have them on.
#[doc(hidden)]
pub fn without_backup_rights() -> io::Result<()> {
    let token = token(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY)?;
    for name in [SE_BACKUP_NAME, SE_RESTORE_NAME] {
        let mut off = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            ..Default::default()
        };
        // SAFETY: constant names that end in NUL, a live token, and a record of one privilege.
        unsafe {
            if LookupPrivilegeValueW(null(), name, &mut off.Privileges[0].Luid) == 0
                || AdjustTokenPrivileges(token.as_raw_handle(), 0, &off, 0, null_mut(), null_mut())
                    == 0
            {
                return Err(io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_can_be_done_is_not_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        std::fs::write(&file, "x").unwrap();
        for (path, want) in [
            (dir.path(), Want::List),
            (dir.path(), Want::Add),
            (&file, Want::Read),
            (&file, Want::Write),
            (&file, Want::Remove),
        ] {
            assert!(of(path, want).is_none(), "{want:?}");
            let (rules, _) = rules(path).unwrap();
            assert!(allowed(&rules, want.right()).unwrap(), "{want:?}");
        }
        let all = Rights {
            read: true,
            change: true,
            delete: true,
        };
        assert_eq!(rights(&file).unwrap(), all);
        assert_eq!(rights(dir.path()).unwrap(), all);
        let gone = of(&dir.path().join("b"), Want::Read);
        assert!(matches!(gone, Some(Refusal::Missing)), "{gone:?}");
        assert_eq!(std::fs::read(&file).unwrap(), b"x");
        assert!(user().unwrap().text().starts_with("S-1-5-"));
        assert!(is_one_of_us(&user().unwrap()));
    }

    #[test]
    fn what_belongs_to_windows_can_only_be_read() {
        let system = std::env::var_os("SystemRoot").unwrap();
        let program = Path::new(&system).join(r"System32\kernel32.dll");
        let read = Rights {
            read: true,
            ..Default::default()
        };
        assert_eq!(rights(&program).unwrap(), read);
    }

    #[test]
    fn a_read_only_file_can_be_read_but_not_changed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        std::fs::write(&file, "x").unwrap();
        crate::names::set_attributes(&file, FILE_ATTRIBUTE_READONLY).unwrap();
        assert!(of(&file, Want::Read).is_none());
        let found = of(&file, Want::Write);
        assert!(matches!(found, Some(Refusal::ReadOnly)), "{found:?}");
        crate::names::set_attributes(&file, 0x80).unwrap();
    }

    #[test]
    fn an_open_file_names_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        std::fs::write(&file, "x").unwrap();
        // It opens the file for itself alone, says so, and ends with its input.
        let script = format!(
            "$f = [IO.File]::Open('{}', 'Open', 'Read', 'None'); 'open'; [Console]::In.ReadLine()",
            file.display()
        );
        let mut child = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut said = String::new();
        let mut out = io::BufReader::new(child.stdout.take().unwrap());
        io::BufRead::read_line(&mut out, &mut said).unwrap();
        let found = of(&file, Want::Read);
        drop(child.stdin.take());
        child.wait().unwrap();
        assert_eq!(said.trim(), "open");
        match found {
            Some(Refusal::InUse(names)) => {
                let named = |name: &String| name.eq_ignore_ascii_case("powershell.exe");
                assert!(names.iter().any(named), "{names:?}");
            }
            other => panic!("{other:?}"),
        }
    }
}
