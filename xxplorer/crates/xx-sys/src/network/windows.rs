//! Shares on Windows. The system connects to `\\server\share` by itself, as this session's user
//! or with what Credential Manager holds; xxplorer only signs in where that is refused, until the
//! user signs out of Windows, or for good with Remember.
//!
//! NFS exports open in the same way, `\\server\folder`, where Windows' own Client for NFS is turned
//! on (WIN-N05). xxplorer never turns it on, and only reads there ([`xx_core::shares`]).

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, bail, ensure};
use percent_encoding::percent_decode_str;
use xx_winapi::shares;

use super::{Authentication, Credentials, MountResult, Protocol, Server, Share, ShareList};

/// `\\server`, for an address Windows can take: it has no way to name a port.
fn host(server: &Server) -> anyhow::Result<String> {
    let own = match server.protocol {
        Protocol::Smb => 445,
        Protocol::Nfs => 2049,
        _ => bail!("Expected an SMB or NFS address"),
    };
    ensure!(
        server.uri.port().is_none_or(|port| port == own),
        "Windows connects to these folders on port {own} only"
    );
    let host = server.host();
    ensure!(!host.is_empty(), "Server address is missing its host");
    // An IPv6 address has colons, which no path may.
    Ok(match host.contains(':') {
        true => format!(r"\\{}.ipv6-literal.net", host.replace(':', "-")),
        false => format!(r"\\{host}"),
    })
}

/// The address's share (`\\server\share`), and the folder in it.
fn paths(server: &Server) -> anyhow::Result<(OsString, PathBuf)> {
    let host = host(server)?;
    let mut names = Vec::new();
    for name in server.uri.path().split('/').filter(|name| !name.is_empty()) {
        let name = percent_decode_str(name)
            .decode_utf8()
            .context("Windows can't open a folder with this name")?;
        // One that would lead elsewhere than it says.
        ensure!(
            !matches!(&*name, "." | "..") && !name.contains(['\\', '/', ':', '\0']),
            "Windows can't open a folder named “{name}”"
        );
        names.push(name.into_owned());
    }
    let share = names
        .first()
        .context("Enter the shared folder after the server")?;
    let share = OsString::from(format!(r"{host}\{share}"));
    // With the backslash it is the share's root folder.
    let mut folder = share.clone();
    folder.push(r"\");
    let mut folder = PathBuf::from(folder);
    folder.extend(&names[1..]);
    Ok((share, folder))
}

/// The server wants a sign-in, or another one: ERROR_ACCESS_DENIED, _NETWORK_ACCESS_DENIED,
/// _INVALID_PASSWORD, _LOGON_FAILURE, _ACCOUNT_RESTRICTION, _LOGON_TYPE_NOT_GRANTED,
/// _BAD_USERNAME, _NOT_AUTHENTICATED.
fn wants_sign_in(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(5 | 65 | 86 | 1244 | 1326 | 1327 | 1385 | 2202)
    )
}

fn ask(server: &Server, supplied: Option<&Credentials>) -> Authentication {
    let given = |pick: fn(&Credentials) -> &String| {
        supplied
            .map(|c| pick(c).clone())
            .filter(|text| !text.is_empty())
    };
    Authentication {
        username: given(|c| &c.username)
            .or_else(|| server.user())
            .or_else(|| std::env::var("USERNAME").ok())
            .unwrap_or_default(),
        domain: given(|c| &c.domain)
            .or_else(|| server.domain())
            .unwrap_or_default(),
        guest_supported: true,
        failed: supplied.is_some(),
        saving_supported: true,
    }
}

/// The account to sign in as, as Windows writes it.
fn account(server: &Server, credentials: &Credentials) -> Option<String> {
    let named = |given: &str, own: Option<String>| match given.is_empty() {
        true => own,
        false => Some(given.to_owned()),
    };
    let user = named(&credentials.username, server.user())?;
    Some(match named(&credentials.domain, server.domain()) {
        Some(domain) => format!(r"{domain}\{user}"),
        None => user,
    })
}

fn sign_in(server: &Server, share: &OsStr, credentials: &Credentials) -> io::Result<()> {
    if credentials.guest {
        return shares::connect(share, Some("Guest"), Some(""));
    }
    let user = account(server, credentials);
    shares::connect(share, user.as_deref(), Some(&credentials.password))
}

/// Keep a password that has worked, if the user wants that.
fn keep(server: &Server, credentials: Option<&Credentials>) {
    if let Some(credentials) = credentials.filter(|given| given.remember && !given.guest)
        && let Some(user) = account(server, credentials)
        && let Ok(host) = host(server)
        && let Err(error) = shares::remember(&host[2..], &user, &credentials.password)
    {
        // It is open all the same.
        tracing::warn!("Credential Manager didn't take the password: {error}");
    }
}

/// Connect without asking. A name in the address goes along, unless Credential Manager has the
/// password for it: Windows only looks there when it is given no name.
fn connect_quietly(server: &Server, share: &OsStr) -> io::Result<()> {
    let user = server.user().filter(|user| {
        let kept = (host(server).ok()).and_then(|host| shares::remembered(&host[2..]));
        !kept.is_some_and(|kept| {
            let name = kept.rsplit('\\').next().unwrap_or(&kept);
            name.eq_ignore_ascii_case(user)
        })
    });
    shares::connect(share, user.as_deref(), None)
}

/// Open an SMB share, or a folder in one.
pub fn mount_smb(server: &Server, supplied: Option<Credentials>) -> anyhow::Result<MountResult> {
    let (share, folder) = paths(server)?;
    let label = server.label();
    let connected = match &supplied {
        Some(credentials) => sign_in(server, &share, credentials),
        // Nothing to do if Windows is connected already.
        None => connect_quietly(server, &share),
    };
    match connected {
        Ok(()) => {}
        Err(error) if wants_sign_in(&error) => {
            return Ok(MountResult::Authentication(ask(server, supplied.as_ref())));
        }
        // ERROR_SESSION_CREDENTIAL_CONFLICT
        Err(error) if error.raw_os_error() == Some(1219) => bail!(
            "Windows is already signed in to “{}” under another name, and allows only one at a time",
            server.host()
        ),
        Err(error) => return Err(error).with_context(|| format!("Can't connect to {label}")),
    }
    // Windows connects to a share even where the account may not open it. A folder in the share may
    // be open to one who can't list the share itself.
    let opened = match server.uri.path().trim_matches('/').contains('/') {
        true => std::fs::metadata(&folder).map(drop),
        false => std::fs::read_dir(&folder).map(drop),
    };
    if opened.is_err_and(|error| error.kind() == io::ErrorKind::PermissionDenied) {
        // Another account can't sign in while this one is connected.
        let _ = shares::leave(&share);
        return Ok(MountResult::Authentication(ask(server, supplied.as_ref())));
    }
    match std::fs::metadata(&folder) {
        Ok(meta) if meta.is_dir() => {
            keep(server, supplied.as_ref());
            Ok(MountResult::Mounted(folder))
        }
        Ok(_) => bail!("{label} is not a folder"),
        Err(error) => Err(error).with_context(|| format!("Can't open {label}")),
    }
}

/// The folders `server` shares.
pub fn list_smb_shares(
    server: &Server,
    supplied: Option<Credentials>,
) -> anyhow::Result<ShareList> {
    let host = host(server)?;
    if let Some(credentials) = &supplied {
        // The share every server has, for signing in to the server itself.
        let ipc = OsString::from(format!(r"{host}\IPC$"));
        match sign_in(server, &ipc, credentials) {
            Err(error) if wants_sign_in(&error) => {
                return Ok(ShareList::Authentication(ask(server, supplied.as_ref())));
            }
            result => result.context("Could not sign in to the server")?,
        }
    }
    let listed = match shares::list(OsStr::new(&host)) {
        Err(error) if wants_sign_in(&error) => {
            return Ok(ShareList::Authentication(ask(server, supplied.as_ref())));
        }
        listed => listed.context("Could not list the server's shares")?,
    };
    keep(server, supplied.as_ref());
    let mut shares: Vec<Share> = listed
        .into_iter()
        .map(|(name, special)| {
            let name = name.to_string_lossy().into_owned();
            Share {
                hidden: special || name.ends_with('$'),
                name: name.into_bytes(),
            }
        })
        .collect();
    shares.sort_by_key(|share| (share.hidden, share.name.to_ascii_lowercase()));
    Ok(ShareList::Listed(shares))
}

/// The share that holds `path`, as Connect to Server takes it (`\\server\name`), and its root
/// folder: a drive letter's, or the one the path names. For an NFS share that is its `nfs://`
/// address. Nothing is asked of the server.
pub fn share_at(path: &Path) -> Option<(String, PathBuf)> {
    use std::path::{Component, Prefix};
    let Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };
    let share = match prefix.kind() {
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
            let mut name = OsString::from(r"\\");
            name.push(server);
            name.push(r"\");
            name.push(share);
            name
        }
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            shares::mapped(char::from(letter)).ok()?
        }
        _ => return None,
    };
    let mut root = prefix.as_os_str().to_owned();
    root.push(r"\");
    let share = share.into_string().ok()?;
    if xx_core::shares::windows::known_nfs(path) {
        // An export's path can have more than one part, which only its server knows.
        if let Some(export) = EXPORTS.lock().ok().and_then(|exports| {
            (exports.iter())
                .filter(|(_, root)| path.starts_with(root))
                .max_by_key(|(_, root)| root.components().count())
                .cloned()
        }) {
            return Some(export);
        }
        let (host, folder) = share.trim_start_matches('\\').split_once('\\')?;
        let server = Server::parse(&format!("nfs://{host}")).ok()?;
        let folder = format!("/{}", folder.replace('\\', "/"));
        let address = server.with_share(folder.as_bytes()).uri().to_owned();
        return Some((address, root.into()));
    }
    Some((share, root.into()))
}

/// Windows connects again by itself.
pub fn remount(server: &Server) -> anyhow::Result<()> {
    if server.protocol == Protocol::Nfs {
        return mount_nfs(server).map(drop);
    }
    match mount_smb(server, None)? {
        MountResult::Mounted(_) => Ok(()),
        MountResult::Authentication(_) => bail!("needs a password that isn't remembered"),
    }
}

/// The NFS exports opened in this run: their addresses and folders.
static EXPORTS: Mutex<Vec<(String, PathBuf)>> = Mutex::new(Vec::new());

/// Open an NFS export, or a folder in one. Windows does it, if it has its client for that.
pub fn mount_nfs(server: &Server) -> anyhow::Result<PathBuf> {
    ensure!(server.protocol == Protocol::Nfs, "Expected an NFS address");
    ensure!(
        has_nfs_client(),
        "Windows' Client for NFS isn't turned on. Turn it on in “Turn Windows features on or off”, \
         under Services for NFS, and try again. Windows Home doesn't have it."
    );
    let host = server.host();
    let (shown, export) = super::nfs_folder_exported(server)?;
    let (_, folder) = paths(server)?;
    match std::fs::metadata(&folder) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => bail!("{shown} on “{host}” is not a folder"),
        Err(error) => {
            return Err(error).with_context(|| {
                format!("Windows couldn't open {shown} on “{host}”. Its allowed hosts may leave this computer out")
            });
        }
    }
    // Windows asks its own kind of server first, and both can have a folder of this name.
    ensure!(
        xx_core::shares::windows::look(&folder),
        "“{host}” offers this folder as a Windows share too, and Windows opens that one. \
         Connect to smb://{host} instead"
    );
    let export = server.with_share(&export);
    if let (Ok((_, root)), Ok(mut exports)) = (paths(&export), EXPORTS.lock())
        && !exports.iter().any(|(_, known)| *known == root)
    {
        exports.push((export.uri().to_owned(), root));
    }
    Ok(folder)
}

/// Whether Windows can open NFS exports. It is a feature that somebody has to turn on.
fn has_nfs_client() -> bool {
    std::env::var_os("SystemRoot")
        .is_some_and(|root| Path::new(&root).join(r"System32\nfsclnt.exe").exists())
}

pub fn unmount_gvfs(_: &Path) -> anyhow::Result<()> {
    bail!("Windows disconnects shared folders by itself")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_says_which_share_it_is_on() {
        for (path, address, root) in [
            (
                r"\\nas\Media Files\Films",
                r"\\nas\Media Files",
                r"\\nas\Media Files\",
            ),
            (r"\\nas\media", r"\\nas\media", r"\\nas\media\"),
            (
                r"\\?\UNC\nas\media\a",
                r"\\nas\media",
                r"\\?\UNC\nas\media\",
            ),
        ] {
            let found = share_at(Path::new(path)).unwrap();
            assert_eq!(found, (address.to_owned(), PathBuf::from(root)));
            assert_eq!(Server::parse(&found.0).unwrap().host(), "nas");
        }
        assert_eq!(share_at(&std::env::temp_dir()), None);
        assert_eq!(share_at(Path::new("relative")), None);
    }

    #[test]
    fn an_address_is_a_windows_path() {
        let path = |address: &str| paths(&Server::parse(address).unwrap()).map(|(_, path)| path);
        for (address, expected) in [
            (r"\\nas\Media Files\Films", r"\\nas\Media Files\Films"),
            ("smb://nas/media", r"\\nas\media\"),
            ("smb://me@nas/caf%C3%A9/a%20b", r"\\nas\café\a b"),
            ("smb://[fe80::1]/x", r"\\fe80--1.ipv6-literal.net\x\"),
        ] {
            assert_eq!(path(address).unwrap(), PathBuf::from(expected));
        }
        assert_eq!(
            path("nfs://nas/srv/media%20files").unwrap(),
            PathBuf::from(r"\\nas\srv\media files")
        );
        assert!(path("nfs://nas:111/srv").is_err());
        assert!(path("smb://nas").is_err());
        assert!(path("smb://nas:1445/media").is_err());
        assert!(path("smb://nas/media/a%5C..%5Cb").is_err());
        assert!(path("smb://nas/media/x%3Astream").is_err());
    }

    #[test]
    fn this_computer_can_be_asked_and_a_missing_share_says_so() {
        let server = Server::parse("smb://localhost").unwrap();
        assert!(matches!(
            list_smb_shares(&server, None).unwrap(),
            ShareList::Listed(_)
        ));
        let missing = Server::parse("smb://localhost/xxplorer-no-such-share").unwrap();
        assert!(mount_smb(&missing, None).is_err());
    }
}
