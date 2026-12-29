//! Network mount requests. SMB and NFS use the session's GVfs and its POSIX bridge; NFS is
//! read-only in xxplorer while it goes through GVfs (share backlog N6, `xx_core::shares`).

// What a Mac's loopback NFS and Windows' drives ask of the far side; tested on Linux too.
#[cfg(any(target_os = "macos", windows, all(test, unix)))]
#[allow(dead_code, reason = "each system uses its part")]
mod far;
#[cfg(any(windows, all(test, unix)))]
mod folder;
#[cfg(any(windows, test))]
mod windows_names;
// Loopback NFS on the Mac (MAC-N5); tested on Linux too.
#[cfg(any(target_os = "macos", all(test, unix)))]
mod nfs_bridge;
#[cfg(target_os = "macos")]
pub(crate) use nfs_bridge::bridged;
#[cfg(windows)]
mod drive;
#[cfg(windows)]
pub(crate) use drive::bridged;
#[cfg(target_os = "linux")]
pub mod leftovers;
pub mod sftp;
#[cfg_attr(windows, path = "network/xs_windows.rs")]
pub mod xs;

#[cfg(target_os = "macos")]
#[path = "network/macos.rs"]
pub(crate) mod macos;
#[cfg(target_os = "macos")]
pub use macos::{
    list_smb_shares, mount_netfs, mount_nfs, mount_smb, open_screen_sharing, remount, unmount_gvfs,
};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{list_smb_shares, mount_nfs, mount_smb, remount, share_at, unmount_gvfs};

#[cfg(target_os = "linux")]
use std::cell::RefCell;
use std::path::PathBuf;
#[cfg(target_os = "linux")]
use std::rc::Rc;
use std::time::Duration;

use anyhow::{Context, bail, ensure};
#[cfg(target_os = "linux")]
use gio::prelude::*;
use percent_encoding::{percent_decode_str, percent_encode};
use url::Url;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Protocol {
    Smb,
    Sftp,
    /// NFSv3 through GVfs: no sign-in, read-only in xxplorer (share backlog N6).
    Nfs,
    /// Another machine through an xs browse session (`xs --browse` over ssh), read-only
    /// through FUSE. Linux only: a Mac has no FUSE (backlog.md, MAC-DEC7).
    Xs,
    /// A WebDAV folder (`http://` or `https://`) through NetFS. Mac only (MAC-N6).
    WebDav,
    /// An AFP volume (`afp://server/volume`), for older Macs and Time Capsules, through NetFS.
    /// Mac only (MAC-N6).
    Afp,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Server {
    uri: Url,
    protocol: Protocol,
}

/// An address as typed: the server, and a password if the address carried one
/// (`smb://user:secret@nas/share`). The password signs in once and is then dropped; it is never
/// part of [`Server`], so it can't reach a bookmark, the history, a log or a message.
pub struct Typed {
    pub server: Server,
    pub password: Option<String>,
}

#[cfg(not(target_os = "linux"))]
const ADDRESS_HELP: &str = "Enter an address such as smb://server/share, \\\\server\\share, \
     nfs://server/export, sftp://server/folder, afp://server/volume, \
     https://server/folder, or a server name";
#[cfg(target_os = "linux")]
const ADDRESS_HELP: &str = "Enter an address such as smb://server/share, \\\\server\\share, \
     nfs://server/export, sftp://server/folder, xs://host/folder, or a server name";

/// Whether a typed address is only a host, perhaps with a user: `nas`, `mbp.local`,
/// `alice@mbp`. No scheme, port, password, share or path. Connect to Server tries SSH (xs, then
/// SFTP) for one before SMB.
pub fn host_only(address: &str) -> bool {
    let address = address.trim();
    !address.is_empty()
        && !address.contains("://")
        && !address.contains(['/', '\\', ':', ' ', '\t'])
}

/// The SFTP address of the folder an `xs://` link names: both go through SSH and name folders
/// alike. A name from hosts.toml becomes its SSH destination, which SFTP wouldn't find. None
/// for any other address.
pub fn sftp_for_xs(address: &str) -> Option<anyhow::Result<String>> {
    let (scheme, rest) = address.trim().split_once("://")?;
    if !scheme.eq_ignore_ascii_case("xs") {
        return None;
    }
    let sftp = format!("sftp://{rest}");
    #[cfg(unix)]
    {
        let Ok(url) = Url::parse(&sftp) else {
            return Some(Ok(sftp));
        };
        // As xs reads one: with a name or a port it isn't looked up.
        if let Some(name) = url.host_str()
            && url.username().is_empty()
            && url.port().is_none()
        {
            return Some(match xs_browse::Target::resolve(name) {
                Ok(xs_browse::Target::Host(host)) => at_host(url, &host),
                Ok(_) => Ok(sftp),
                Err(error) => Err(error.into()),
            });
        }
    }
    Some(Ok(sftp))
}

/// `url` with the SSH destination of `host`: `HOST`, `USER@HOST` or `ssh://USER@HOST:PORT`.
#[cfg(unix)]
fn at_host(mut url: Url, host: &x_hosts::Host) -> anyhow::Result<String> {
    let destination = (host.ssh.as_deref())
        .with_context(|| format!("{} is this computer in hosts.toml", host.name))?;
    let plain = destination.strip_prefix("ssh://").unwrap_or(destination);
    let at = Url::parse(&format!("sftp://{plain}"))
        .with_context(|| format!("{} has an SSH destination xxplorer can't read", host.name))?;
    let option = |name: &str| {
        (host.ssh_options.iter())
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    };
    let port = at.port().or_else(|| option("Port")?.parse().ok());
    let unusable = |()| anyhow::anyhow!("{} has an unusable SSH destination", host.name);
    url.set_host(at.host_str())?;
    url.set_port(port).map_err(unusable)?;
    let user = match at.username() {
        "" => option("User").unwrap_or_default().to_owned(),
        user => percent_decode_str(user).decode_utf8()?.into_owned(),
    };
    url.set_username(&user).map_err(unusable)?;
    Ok(url.into())
}

impl Server {
    /// Parse an address and drop any password in it ([`Server::parse_typed`] keeps it).
    pub fn parse(address: &str) -> anyhow::Result<Self> {
        Ok(Self::parse_typed(address)?.server)
    }

    /// Every form Finder's Connect to Server takes for SMB (share backlog N1):
    /// - `smb://server[/share[/folder]]`, with `cifs://` as another name for it;
    /// - `smb://user@server/share` and `smb://DOMAIN;user@server/share`;
    /// - a port (`smb://server:445/share`) and IPv6 hosts in brackets;
    /// - Windows paths, `\\server\share\folder` (or with forward slashes);
    /// - a bare `server`, `server/share` or IP address, which means SMB.
    ///
    /// `sftp://` addresses parse as before. `nfs://server[:port]/export[/folder]` takes no name
    /// or password (an NFS server decides by this computer's address). A share or export is
    /// optional here: without one the server's shares or exports are listed (N2, N6).
    pub fn parse_typed(address: &str) -> anyhow::Result<Typed> {
        let address = address.trim();
        ensure!(!address.is_empty(), "{ADDRESS_HELP}");
        let mut uri = if let Some(unc) = address
            .strip_prefix("\\\\")
            .or_else(|| address.strip_prefix("//"))
        {
            windows_path(unc)?
        } else if address.contains("://") {
            Url::parse(address).context(ADDRESS_HELP)?
        } else {
            Url::parse(&format!("smb://{address}")).context(ADDRESS_HELP)?
        };
        let protocol = match uri.scheme() {
            "smb" => Protocol::Smb,
            "cifs" => {
                uri.set_scheme("smb")
                    .map_err(|()| anyhow::anyhow!("{ADDRESS_HELP}"))?;
                Protocol::Smb
            }
            "sftp" => Protocol::Sftp,
            "nfs" => Protocol::Nfs,
            #[cfg(target_os = "linux")]
            "xs" => Protocol::Xs,
            #[cfg(target_os = "macos")]
            "http" | "https" => Protocol::WebDav,
            #[cfg(target_os = "macos")]
            "afp" => Protocol::Afp,
            #[cfg(target_os = "linux")]
            _ => bail!("Connect to Server supports SMB, NFS, SFTP and xs addresses"),
            #[cfg(not(target_os = "linux"))]
            _ => bail!("Connect to Server supports SMB, AFP, NFS, SFTP and WebDAV addresses"),
        };
        ensure!(
            uri.host_str().is_some_and(|host| !host.is_empty()),
            "Server address is missing its host"
        );
        ensure!(
            uri.query().is_none() && uri.fragment().is_none(),
            "Server address cannot contain a query or fragment"
        );
        ensure!(
            protocol != Protocol::Nfs || (uri.username().is_empty() && uri.password().is_none()),
            "NFS addresses don't take a name or password: the server decides by this \
             computer's address"
        );
        let password = uri
            .password()
            .map(|secret| percent_decode_str(secret).decode_utf8_lossy().into_owned());
        if password.is_some() {
            uri.set_password(None)
                .map_err(|()| anyhow::anyhow!("{ADDRESS_HELP}"))?;
        }
        Ok(Typed {
            server: Self { uri, protocol },
            password,
        })
    }

    pub fn protocol(&self) -> Protocol {
        self.protocol
    }
    pub fn uri(&self) -> &str {
        self.uri.as_str()
    }
    pub fn url(&self) -> &Url {
        &self.uri
    }

    /// The user named in the address, without the SMB domain.
    pub fn user(&self) -> Option<String> {
        let userinfo = self.userinfo()?;
        Some(match userinfo.split_once(';') {
            Some((_, user)) if self.protocol == Protocol::Smb => user.to_owned(),
            _ => userinfo,
        })
    }

    /// The SMB domain in `DOMAIN;user@server`.
    pub fn domain(&self) -> Option<String> {
        if self.protocol != Protocol::Smb {
            return None;
        }
        let userinfo = self.userinfo()?;
        let (domain, _) = userinfo.split_once(';')?;
        (!domain.is_empty()).then(|| domain.to_owned())
    }

    fn userinfo(&self) -> Option<String> {
        let raw = self.uri.username();
        (!raw.is_empty()).then(|| percent_decode_str(raw).decode_utf8_lossy().into_owned())
    }

    /// The SMB share or AFP volume, the first path segment; for NFS and WebDAV, the whole path
    /// (the export and any folder in it, `/srv/media/Films`). Bytes, as names needn't be UTF-8.
    pub fn share(&self) -> Option<Vec<u8>> {
        if matches!(self.protocol, Protocol::Nfs | Protocol::WebDav) {
            let path: Vec<u8> = percent_decode_str(self.uri.path()).collect();
            let path = path.strip_suffix(b"/").unwrap_or(&path);
            return (!path.is_empty()).then(|| path.to_vec());
        }
        let first = self.uri.path_segments()?.next()?;
        (!first.is_empty()).then(|| percent_decode_str(first).collect())
    }

    /// This server's address for one of its shares (keeps the user, domain and port). For NFS
    /// `share` is an export's path, `/srv/media`.
    pub fn with_share(&self, share: &[u8]) -> Self {
        let mut uri = self.uri.clone();
        if self.protocol == Protocol::Nfs {
            uri.set_path(&encode_path(share));
        } else {
            uri.set_path(&format!("/{}", percent_encode(share, SEGMENT)));
        }
        Self {
            uri,
            protocol: self.protocol,
        }
    }

    /// The host as a resolver takes it: IPv6 without brackets.
    pub fn host(&self) -> String {
        match self.uri.host() {
            Some(url::Host::Ipv6(address)) => address.to_string(),
            Some(host) => host.to_string(),
            None => String::new(),
        }
    }

    /// A favourite's name, as Finder and the sidebar show a mounted share: "media on nas" for
    /// an SMB share or an NFS folder (its last name, so `nfs://nas/srv/media` is "media on
    /// nas"), the host alone for a server without one and for SFTP.
    pub fn title(&self) -> String {
        let host = self.uri.host_str().unwrap_or_default();
        match self.share() {
            Some(share) if matches!(self.protocol, Protocol::Smb | Protocol::Afp) => {
                format!("{} on {host}", String::from_utf8_lossy(&share))
            }
            Some(path) if matches!(self.protocol, Protocol::Nfs | Protocol::WebDav) => {
                let name = path.rsplit(|&b| b == b'/').next().unwrap_or(&path);
                format!("{} on {host}", String::from_utf8_lossy(name))
            }
            _ => host.to_owned(),
        }
    }

    /// "nas/Media Files": the host and the decoded path, for people.
    pub fn label(&self) -> String {
        let host = self.uri.host_str().unwrap_or_default();
        let path = percent_decode_str(self.uri.path().trim_matches('/')).decode_utf8_lossy();
        if path.is_empty() {
            host.to_owned()
        } else {
            format!("{host}/{path}")
        }
    }
}

const SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// An absolute path as a URL path: each name percent-encoded, `/` kept.
fn encode_path(path: &[u8]) -> String {
    let mut out = String::new();
    for name in path.split(|&b| b == b'/').filter(|name| !name.is_empty()) {
        out.push('/');
        out.extend(percent_encode(name, SEGMENT));
    }
    if out.is_empty() {
        out.push('/');
    }
    out
}

/// `server\share\folder` (after the leading `\\`) as an `smb://` URL. The names are typed
/// as they are, so each is percent-encoded on the way in.
fn windows_path(unc: &str) -> anyhow::Result<Url> {
    let mut parts = unc.split(['\\', '/']).filter(|part| !part.is_empty());
    let host = parts.next().context("Server address is missing its host")?;
    let mut uri = Url::parse(&format!("smb://{host}/")).context(ADDRESS_HELP)?;
    {
        let mut segments = uri
            .path_segments_mut()
            .map_err(|()| anyhow::anyhow!("{ADDRESS_HELP}"))?;
        segments.clear();
        for part in parts {
            segments.push(part);
        }
    }
    Ok(uri)
}

#[derive(Clone, Default)]
pub struct Credentials {
    pub username: String,
    pub domain: String,
    pub password: String,
    pub guest: bool,
    /// "Remember this password" (share backlog N4): GVfs stores it in the Secret Service under
    /// its own attributes (`server`, `user`, `domain`, `protocol`, `port`), and finds it there
    /// on the next mount without asking. Without it, the password is used once and dropped.
    pub remember: bool,
}

pub struct Authentication {
    pub username: String,
    pub domain: String,
    pub guest_supported: bool,
    /// The server turned down the credentials this attempt supplied: the sheet says "The name
    /// or password is incorrect" and keeps the name.
    pub failed: bool,
    /// A Secret Service is there to remember the password in (GVfs says so per request).
    pub saving_supported: bool,
}

pub enum MountResult {
    Mounted(PathBuf),
    Authentication(Authentication),
}

/// Mount a share that dropped (after sleep or a network change) without asking anything: a
/// remembered password or guest access, else it stays dropped (N9).
#[cfg(target_os = "linux")]
pub fn remount(server: &Server) -> anyhow::Result<()> {
    match server.protocol {
        // Asked for a password: there's none remembered, and nobody to ask.
        Protocol::Smb => match mount_smb(server, None)? {
            MountResult::Mounted(_) => Ok(()),
            MountResult::Authentication(_) => bail!("needs a password that isn't remembered"),
        },
        Protocol::Nfs => mount_nfs(server).map(drop),
        Protocol::Sftp | Protocol::Xs => bail!("xxplorer's own mounts reconnect from the bar"),
        Protocol::WebDav | Protocol::Afp => bail!("Only a Mac connects to WebDAV and AFP"),
    }
}

/// Mount SMB through the session's credential and share negotiation service.
/// Credentials are supplied in memory, and GIO is asked not to save them.
#[cfg(target_os = "linux")]
pub fn mount_smb(server: &Server, supplied: Option<Credentials>) -> anyhow::Result<MountResult> {
    ensure!(server.protocol == Protocol::Smb, "Expected an SMB address");
    with_gio(|| async {
        let file = gio::File::for_uri(server.uri());
        if let Mounting::Authentication(auth) = mount_location(&file, supplied)
            .await
            .context("Could not mount the SMB share")?
        {
            return Ok(MountResult::Authentication(auth));
        }
        let path = file.path().context(
            "SMB mounted but GVfs did not provide a local path. Check that the GVfs FUSE bridge is available.",
        )?;
        // Straight after a Disconnect, the FUSE bridge can answer "no such folder" from its
        // cache for a moment, though the share is mounted again.
        for _ in 0..20 {
            if path.is_dir() {
                break;
            }
            gio::glib::timeout_future(Duration::from_millis(100)).await;
        }
        ensure!(path.is_dir(), "The requested SMB folder does not exist");
        Ok(MountResult::Mounted(path))
    })
}

/// A share a server offers (share backlog N2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Share {
    /// The share's name as bytes (`media`, `hidden$`).
    pub name: Vec<u8>,
    /// An administrative share (its name ends in `$`), hidden unless asked for.
    pub hidden: bool,
}

pub enum ShareList {
    #[cfg(target_os = "macos")]
    SystemPicker,
    Listed(Vec<Share>),
    Authentication(Authentication),
}

/// The shares `server` (an `smb://host` address without a share) offers, through GVfs's SMB
/// browser. Signs in like [`mount_smb`]; the browse mount is removed again afterwards unless it
/// was already there.
#[cfg(target_os = "linux")]
pub fn list_smb_shares(
    server: &Server,
    supplied: Option<Credentials>,
) -> anyhow::Result<ShareList> {
    ensure!(server.protocol == Protocol::Smb, "Expected an SMB address");
    with_gio(|| async {
        let mut root = server.uri.clone();
        root.set_path("/");
        let file = gio::File::for_uri(root.as_str());
        let fresh = match mount_location(&file, supplied)
            .await
            .context("Could not list the server's shares")?
        {
            Mounting::Authentication(auth) => return Ok(ShareList::Authentication(auth)),
            Mounting::Mounted { fresh } => fresh,
        };
        let listed = async {
            let children = file
                .enumerate_children_future(
                    "standard::name,standard::type",
                    gio::FileQueryInfoFlags::NONE,
                    gio::glib::Priority::DEFAULT,
                )
                .await?;
            let mut shares = Vec::new();
            loop {
                let infos = children
                    .next_files_future(64, gio::glib::Priority::DEFAULT)
                    .await?;
                if infos.is_empty() {
                    break;
                }
                for info in infos {
                    if !matches!(
                        info.file_type(),
                        gio::FileType::Mountable
                            | gio::FileType::Directory
                            | gio::FileType::Shortcut
                    ) {
                        continue;
                    }
                    use std::os::unix::ffi::OsStrExt;
                    let name = info.name().as_os_str().as_bytes().to_vec();
                    if name.is_empty() || name.eq_ignore_ascii_case(b"IPC$") {
                        continue;
                    }
                    shares.push(Share {
                        hidden: name.ends_with(b"$"),
                        name,
                    });
                }
            }
            Ok::<_, gio::glib::Error>(shares)
        }
        .await;
        if fresh && let Ok(mount) = file.find_enclosing_mount(gio::Cancellable::NONE) {
            let _ = mount
                .unmount_with_operation_future(
                    gio::MountUnmountFlags::NONE,
                    gio::MountOperation::NONE,
                )
                .await;
        }
        let mut shares = listed.context("Could not list the server's shares")?;
        shares.sort_by(|a, b| {
            (a.hidden, a.name.to_ascii_lowercase()).cmp(&(b.hidden, b.name.to_ascii_lowercase()))
        });
        Ok(ShareList::Listed(shares))
    })
}

/// How long to wait for an NFS server's export list before saying it isn't responding.
const NFS_ASK: Duration = Duration::from_secs(10);

/// The folders an NFS server exports (share backlog N6, `nfs://server` in Connect to Server),
/// asked from the server itself as `showmount -e` does. Every one is listed, whatever clients
/// the server names for it: those rules (netgroups, networks, wildcards) are the server's to
/// apply, and a refused mount says so.
pub fn list_nfs_exports(server: &Server) -> anyhow::Result<Vec<Share>> {
    ensure!(server.protocol == Protocol::Nfs, "Expected an NFS address");
    let mut exports: Vec<Share> = crate::nfs::exports(&server.host(), NFS_ASK)?
        .into_iter()
        .map(|export| Share {
            name: export.path,
            hidden: false,
        })
        .collect();
    exports.sort_by(|a, b| a.name.cmp(&b.name));
    exports.dedup();
    if exports.is_empty() {
        bail!("“{}” doesn't export any folders", server.host());
    }
    Ok(exports)
}

/// The folder an NFS address names, for people, and the path of the export that holds it. Fails if
/// the server doesn't answer, or doesn't export it.
#[cfg(any(target_os = "linux", windows))]
fn nfs_folder_exported(server: &Server) -> anyhow::Result<(String, Vec<u8>)> {
    let host = server.host();
    let path = server
        .share()
        .context("Enter the exported folder after the server, as in nfs://server/srv/media")?;
    let shown = String::from_utf8_lossy(&path).into_owned();
    let exports = crate::nfs::exports(&host, NFS_ASK)?;
    let Some(export) = crate::nfs::export_for(&exports, &path) else {
        bail!("“{host}” doesn't export {shown} to this computer");
    };
    Ok((shown, export.path.clone()))
}

/// Mount an NFS export (or a folder in one) through GVfs, read-only in xxplorer (N6). The
/// server is asked for its exports first: GVfs reports every failure as "Mount point does not
/// exist", and the export list tells a missing server, a silent one and an unexported folder
/// apart.
#[cfg(target_os = "linux")]
pub fn mount_nfs(server: &Server) -> anyhow::Result<PathBuf> {
    ensure!(server.protocol == Protocol::Nfs, "Expected an NFS address");
    let host = server.host();
    let (shown, _) = nfs_folder_exported(server)?;
    with_gio(|| async {
        let file = gio::File::for_uri(server.uri());
        match mount_location(&file, None).await {
            Ok(_) => {}
            Err(error)
                if error
                    .downcast_ref::<gio::glib::Error>()
                    .is_some_and(|e| e.matches(gio::IOErrorEnum::TimedOut)) =>
            {
                bail!("“{host}” isn't responding")
            }
            // Exported, yet refused: the export's allowed hosts leave this computer out, or it
            // wants a privileged port that GVfs couldn't use.
            Err(_) => bail!(
                "“{host}” refused to share {shown} with this computer. Its allowed hosts may \
                 leave this computer out, or it may need a privileged port (ask its admin to \
                 add `insecure` to the export)"
            ),
        }
        let path = file.path().context(
            "The share mounted but GVfs gave no local path. Check that the GVfs FUSE bridge \
             is available.",
        )?;
        for _ in 0..20 {
            if path.is_dir() {
                break;
            }
            gio::glib::timeout_future(Duration::from_millis(100)).await;
        }
        ensure!(path.is_dir(), "There's no folder {shown} on “{host}”");
        Ok(path)
    })
}

/// Disconnect the GVfs share mounted at `path` (its directory under the GVfs FUSE bridge), as
/// Dolphin's and Finder's eject buttons do (share backlog N8). GVfs itself unmounts under open
/// files, which then fail in the programs holding them; so while another program has a file or
/// its working folder on the share, this refuses with an error [`is_busy`] recognises.
#[cfg(target_os = "linux")]
pub fn unmount_gvfs(path: &std::path::Path) -> anyhow::Result<()> {
    let me = std::process::id();
    if crate::udisks::busy_processes(path)
        .iter()
        .any(|(pid, _)| *pid != me)
    {
        return Err(crate::mounts::Busy.into());
    }
    with_gio(|| async {
        let file = gio::File::for_path(path);
        let mount = file
            .find_enclosing_mount(gio::Cancellable::NONE)
            .context("GVfs doesn't know this share")?;
        let attempt = async {
            mount
                .unmount_with_operation_future(
                    gio::MountUnmountFlags::NONE,
                    gio::MountOperation::NONE,
                )
                .await
        };
        let timeout = async {
            gio::glib::timeout_future(Duration::from_secs(25)).await;
            Err(gio::glib::Error::new(
                gio::IOErrorEnum::TimedOut,
                "The server didn't answer in time",
            ))
        };
        futures_lite::future::race(attempt, timeout).await?;
        Ok(())
    })
}

/// Whether an unmount failed because files on the share are still in use.
pub fn is_busy(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        #[cfg(target_os = "linux")]
        if cause
            .downcast_ref::<gio::glib::Error>()
            .is_some_and(|e| e.matches(gio::IOErrorEnum::Busy))
        {
            return true;
        }
        cause.is::<crate::mounts::Busy>()
    })
}

/// Run a GIO future on a private main context, on this thread.
#[cfg(target_os = "linux")]
fn with_gio<T, F: std::future::Future<Output = anyhow::Result<T>>>(
    task: impl FnOnce() -> F,
) -> anyhow::Result<T> {
    let worker = gio::glib::MainContext::new();
    worker.with_thread_default(|| worker.block_on(task()))?
}

#[cfg(target_os = "linux")]
enum Mounting {
    /// Mounted; `fresh` when this call made the mount (rather than finding it).
    Mounted {
        fresh: bool,
    },
    Authentication(Authentication),
}

/// Mount `file`'s location, answering GVfs's password question from `supplied`. Without
/// usable credentials it reports what GVfs asked for instead.
#[cfg(target_os = "linux")]
async fn mount_location(
    file: &gio::File,
    supplied: Option<Credentials>,
) -> anyhow::Result<Mounting> {
    let operation = gio::MountOperation::new();
    let requested = Rc::new(RefCell::new(None));
    let requested_by_gio = requested.clone();
    let supplied = RefCell::new(supplied);
    // GVfs asks again in the same attempt when the server refuses what it was given.
    let answered = std::cell::Cell::new(false);
    operation.connect_ask_password(move |operation, _, username, domain, flags| {
        let guest_supported = flags.contains(gio::AskPasswordFlags::ANONYMOUS_SUPPORTED);
        let saving_supported = flags.contains(gio::AskPasswordFlags::SAVING_SUPPORTED);
        let creds = supplied.borrow_mut().take();
        if let Some(creds) = creds.filter(|cred| !cred.guest || guest_supported) {
            if creds.guest {
                operation.set_anonymous(true);
            } else {
                // A password typed into the address comes without a name: keep the user and
                // domain GIO proposes (from the address, or the local user).
                let pick = |given: &str, proposed: &str| {
                    if given.is_empty() {
                        proposed.to_owned()
                    } else {
                        given.to_owned()
                    }
                };
                operation.set_anonymous(false);
                operation.set_username(Some(&pick(&creds.username, username)));
                operation.set_domain(Some(&pick(&creds.domain, domain)));
                operation.set_password(Some(&creds.password));
            }
            // GVfs keeps the password in the Secret Service only when asked to, and only once
            // the mount succeeds with it.
            operation.set_password_save(if creds.remember && !creds.guest && saving_supported {
                gio::PasswordSave::Permanently
            } else {
                gio::PasswordSave::Never
            });
            answered.set(true);
            operation.reply(gio::MountOperationResult::Handled);
        } else {
            requested_by_gio.replace(Some(Authentication {
                username: username.to_owned(),
                domain: domain.to_owned(),
                guest_supported,
                failed: answered.get(),
                saving_supported,
            }));
            operation.reply(gio::MountOperationResult::Aborted);
        }
    });
    operation.connect_local("ask-question", false, |args| {
        if let Ok(operation) = args[0].get::<gio::MountOperation>() {
            operation.reply(gio::MountOperationResult::Aborted);
        }
        None
    });
    let attempt = async {
        file.mount_enclosing_volume_future(gio::MountMountFlags::NONE, Some(&operation))
            .await
    };
    let timeout = async {
        gio::glib::timeout_future(Duration::from_secs(25)).await;
        Err(gio::glib::Error::new(
            gio::IOErrorEnum::TimedOut,
            "The server didn't answer in time",
        ))
    };
    let result = futures_lite::future::race(attempt, timeout).await;
    operation.set_password(None);
    match result {
        Ok(()) => Ok(Mounting::Mounted { fresh: true }),
        Err(error) if error.matches(gio::IOErrorEnum::AlreadyMounted) => {
            Ok(Mounting::Mounted { fresh: false })
        }
        Err(error) => match requested.take() {
            Some(auth) => Ok(Mounting::Authentication(auth)),
            None => Err(error.into()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_xs_link_becomes_the_same_folder_over_sftp() {
        let sftp = |address| sftp_for_xs(address).map(Result::unwrap);
        assert_eq!(
            sftp(" xs://al%40b@freya:2222/a%20b ").as_deref(),
            Some("sftp://al%40b@freya:2222/a%20b")
        );
        assert_eq!(sftp("XS://me@freya").as_deref(), Some("sftp://me@freya"));
        for address in ["sftp://freya", "freya", "smb://nas/x", ""] {
            assert!(sftp_for_xs(address).is_none(), "{address}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_name_in_hosts_toml_becomes_its_ssh_destination() {
        let at = |ssh: Option<&str>, options: &[(&str, &str)]| {
            let mut host = x_hosts::Host::new("box", ssh.map(str::to_owned));
            host.ssh_options = (options.iter())
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect();
            at_host(Url::parse("sftp://box/music").unwrap(), &host)
        };
        assert_eq!(at(Some("nas"), &[]).unwrap(), "sftp://nas/music");
        assert_eq!(
            at(Some("ssh://al@10.0.0.2:2222"), &[]).unwrap(),
            "sftp://al@10.0.0.2:2222/music"
        );
        assert_eq!(
            at(Some("al@nas"), &[("port", "2200")]).unwrap(),
            "sftp://al@nas:2200/music"
        );
        assert!(at(None, &[]).is_err(), "this computer");
    }

    #[test]
    fn a_host_alone_is_told_from_a_full_address() {
        for host in ["nas", " mbp.local ", "alice@mbp", "192.168.1.85"] {
            assert!(host_only(host), "{host}");
        }
        for address in [
            "",
            "smb://nas",
            "sftp://mbp.local",
            "nas/share",
            "\\\\nas\\share",
            "//nas/share",
            "nas:2222",
            "alice:secret@nas",
            "[::1]",
            "two words",
        ] {
            assert!(!host_only(address), "{address}");
        }
    }

    #[test]
    fn addresses_keep_encoded_names() {
        let server = Server::parse(" smb://nas/Media%20Files/2026 ").unwrap();
        assert_eq!(server.uri(), "smb://nas/Media%20Files/2026");
        assert_eq!(server.protocol(), Protocol::Smb);
        assert_eq!(server.label(), "nas/Media Files/2026");
        assert!(Server::parse("sftp://").is_err());
        assert!(Server::parse("file:///home").is_err());
        assert!(Server::parse("").is_err());
        assert_eq!(
            Server::parse("sftp://user@[::1]:2222/").unwrap().protocol(),
            Protocol::Sftp
        );
    }

    fn smb(address: &str) -> Server {
        let typed = Server::parse_typed(address).unwrap();
        assert!(typed.password.is_none(), "{address}");
        assert_eq!(typed.server.protocol(), Protocol::Smb, "{address}");
        typed.server
    }

    #[test]
    fn every_smb_form_finder_takes() {
        // A server alone: the share is picked afterwards (N2).
        let server = smb("smb://nas");
        assert_eq!(server.share(), None);
        assert_eq!(server.label(), "nas");
        // Share and folder.
        let server = smb("smb://nas/media/Films");
        assert_eq!(server.share().as_deref(), Some(&b"media"[..]));
        // A user, and a domain with a user.
        let server = smb("smb://sanjee@nas/media");
        assert_eq!(server.user().as_deref(), Some("sanjee"));
        assert_eq!(server.domain(), None);
        let server = smb("smb://WORKGROUP;sanjee@nas/media");
        assert_eq!(server.user().as_deref(), Some("sanjee"));
        assert_eq!(server.domain().as_deref(), Some("WORKGROUP"));
        // Port and IPv6.
        let server = smb("smb://nas:445/media");
        assert_eq!(server.url().port(), Some(445));
        let server = smb("smb://[fe80::1]/media");
        assert_eq!(server.url().host_str(), Some("[fe80::1]"));
        // cifs:// is another name for smb://.
        assert_eq!(smb("cifs://nas/media").uri(), "smb://nas/media");
        // Bare names and addresses mean SMB.
        assert_eq!(smb("nas").uri(), "smb://nas");
        assert_eq!(smb("nas/media").uri(), "smb://nas/media");
        assert_eq!(smb("192.168.1.20/media").uri(), "smb://192.168.1.20/media");
        assert_eq!(smb("sanjee@nas/media").user().as_deref(), Some("sanjee"));
        // Windows paths, with either slash; names are taken literally and encoded.
        assert_eq!(
            smb(r"\\nas\Media Files\2026").uri(),
            "smb://nas/Media%20Files/2026"
        );
        assert_eq!(smb("//nas/media").uri(), "smb://nas/media");
        assert_eq!(smb(r"\\nas").share(), None);
        assert_eq!(
            smb(r"\\nas\50% off#1").share().as_deref(),
            Some(&b"50% off#1"[..])
        );
    }

    #[test]
    fn favourite_titles_read_like_the_sidebar() {
        assert_eq!(smb("smb://nas/media/Films").title(), "media on nas");
        assert_eq!(smb("smb://nas").title(), "nas");
        assert_eq!(
            Server::parse("sftp://mars/home/me").unwrap().title(),
            "mars"
        );
    }

    #[test]
    fn share_names_round_trip_as_bytes() {
        // Share names are bytes: Latin-1 é is %E9, not UTF-8.
        let server = smb("smb://nas/caf%E9/x");
        assert_eq!(server.uri(), "smb://nas/caf%E9/x");
        assert_eq!(server.share().as_deref(), Some(&b"caf\xe9"[..]));
        let server = smb("smb://nas/Café");
        assert_eq!(server.uri(), "smb://nas/Caf%C3%A9");
        assert_eq!(server.share().as_deref(), Some("Café".as_bytes()));
        assert_eq!(server.label(), "nas/Café");
    }

    #[test]
    fn a_typed_password_is_lifted_out_of_the_address() {
        let typed = Server::parse_typed("smb://WORKGROUP;sanjee:s%3Acret@nas/media").unwrap();
        assert_eq!(typed.password.as_deref(), Some("s:cret"));
        let server = typed.server;
        assert_eq!(server.uri(), "smb://WORKGROUP%3Bsanjee@nas/media");
        assert!(!server.uri().contains("cret"));
        assert!(!format!("{server:?}").contains("cret"));
        assert!(!server.label().contains("cret"));
        assert_eq!(server.user().as_deref(), Some("sanjee"));
        // parse() drops it too.
        assert!(
            !Server::parse("smb://u:secret@nas/x")
                .unwrap()
                .uri()
                .contains("secret")
        );
        let sftp = Server::parse_typed("sftp://user:pw@host/path").unwrap();
        assert_eq!(sftp.password.as_deref(), Some("pw"));
        assert_eq!(sftp.server.uri(), "sftp://user@host/path");
    }

    #[test]
    fn a_share_address_keeps_the_user_domain_and_port() {
        let server = smb("smb://WORKGROUP;sanjee@nas:4450");
        assert_eq!(
            server.with_share(b"media").uri(),
            "smb://WORKGROUP%3Bsanjee@nas:4450/media"
        );
        let odd = server.with_share(b"caf\xe9 & $");
        assert_eq!(
            odd.uri(),
            "smb://WORKGROUP%3Bsanjee@nas:4450/caf%E9%20%26%20%24"
        );
        assert_eq!(odd.share().as_deref(), Some(&b"caf\xe9 & $"[..]));
        assert_eq!(
            smb("smb://nas/old/path").with_share(b"new").uri(),
            "smb://nas/new"
        );
    }

    #[test]
    fn nfs_addresses_name_an_export_and_a_folder() {
        let server = Server::parse("nfs://nas/srv/media/Films").unwrap();
        assert_eq!(server.protocol(), Protocol::Nfs);
        assert_eq!(server.share().as_deref(), Some(&b"/srv/media/Films"[..]));
        assert_eq!(server.title(), "Films on nas");
        assert_eq!(server.host(), "nas");
        let server = Server::parse("nfs://nas:2049/srv/media/").unwrap();
        assert_eq!(server.url().port(), Some(2049));
        assert_eq!(server.share().as_deref(), Some(&b"/srv/media"[..]));
        assert_eq!(server.title(), "media on nas");
        // A server alone lists its exports.
        for bare in ["nfs://nas", "nfs://nas/"] {
            let server = Server::parse(bare).unwrap();
            assert_eq!(server.share(), None, "{bare}");
            assert_eq!(server.title(), "nas");
        }
        // An export path is kept whole, with odd bytes encoded.
        let server = Server::parse("nfs://[fe80::1]").unwrap();
        assert_eq!(server.host(), "fe80::1");
        let export = server.with_share(b"/srv/caf\xe9 & co");
        assert_eq!(export.uri(), "nfs://[fe80::1]/srv/caf%E9%20%26%20co");
        assert_eq!(export.share().as_deref(), Some(&b"/srv/caf\xe9 & co"[..]));
        assert_eq!(server.with_share(b"/").uri(), "nfs://[fe80::1]/");
        // No names or passwords: the server decides by address.
        let error = Server::parse("nfs://me@nas/srv").unwrap_err().to_string();
        assert!(error.contains("name or password"), "{error}");
        assert!(Server::parse_typed("nfs://me:pw@nas/srv").is_err());
    }

    #[test]
    fn other_schemes_are_refused_with_a_reason() {
        let ftp = Server::parse("ftp://nas/export").unwrap_err().to_string();
        assert!(ftp.contains("SMB") && ftp.contains("NFS"), "{ftp}");
        // WebDAV and AFP go through NetFS: a Mac only (MAC-N6).
        let mac = cfg!(target_os = "macos");
        for address in [
            "https://dav.example/files/",
            "http://nas:8080/dav",
            "afp://old/Data",
        ] {
            assert_eq!(Server::parse(address).is_ok(), mac, "{address}");
        }
        if mac {
            let dav = Server::parse("https://me@dav.example/remote.php/files/").unwrap();
            assert_eq!(dav.protocol(), Protocol::WebDav);
            assert_eq!(dav.user().as_deref(), Some("me"));
            assert_eq!(dav.title(), "files on dav.example");
            let afp = Server::parse("afp://old/Data").unwrap();
            assert_eq!(afp.protocol(), Protocol::Afp);
            assert_eq!(afp.share().as_deref(), Some(&b"Data"[..]));
            assert_eq!(afp.title(), "Data on old");
        }
        // xs:// needs FUSE: Linux only.
        assert_eq!(
            Server::parse("xs://mac").is_ok(),
            cfg!(target_os = "linux"),
            "xs://"
        );
        assert!(Server::parse("smb://nas/x?y=1").is_err());
        assert!(Server::parse(r"\\").is_err());
    }
}
