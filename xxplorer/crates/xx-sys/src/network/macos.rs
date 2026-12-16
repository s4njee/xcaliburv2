//! Connect through NetFS, using the system's authentication dialog for interactive mounts.

use std::path::{Path, PathBuf};
use std::ptr::{NonNull, null, null_mut};

use anyhow::{Context, bail, ensure};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFRetained, CFString, CFType, CFURL,
};

use super::{Authentication, Credentials, MountResult, Protocol, Server, ShareList};

type Options = CFDictionary<CFType, CFType>;

#[link(name = "NetFS", kind = "framework")]
unsafe extern "C" {
    fn NetFSMountURLSync(
        url: *const CFURL,
        mount_path: *const CFURL,
        user: *const CFString,
        password: *const CFString,
        open_options: *const Options,
        mount_options: *const Options,
        mounts: *mut *mut CFArray<CFString>,
    ) -> libc::c_int;
}

/// Mount an SMB share, signing in as Linux does (MAC-N4): a password saved in the Keychain,
/// else no sign-in (guest shares), else xxplorer's own sheet, never the system's dialog. A
/// password typed with Remember goes to the login Keychain, as Finder keeps server passwords,
/// once it has worked.
pub fn mount_smb(server: &Server, credentials: Option<Credentials>) -> anyhow::Result<MountResult> {
    ensure!(
        server.protocol() == Protocol::Smb,
        "Expected an SMB address"
    );
    mount_signed_in(&keychain::Store::default(), server, credentials)
}

/// Mount an AFP volume or a WebDAV folder, signing in as for SMB (MAC-N6).
pub fn mount_netfs(
    server: &Server,
    credentials: Option<Credentials>,
) -> anyhow::Result<MountResult> {
    ensure!(
        matches!(server.protocol(), Protocol::Afp | Protocol::WebDav),
        "Expected an AFP or WebDAV address"
    );
    mount_signed_in(&keychain::Store::default(), server, credentials)
}

fn mount_signed_in(
    store: &keychain::Store,
    server: &Server,
    credentials: Option<Credentials>,
) -> anyhow::Result<MountResult> {
    let scheme = server.url().scheme();
    let host = server.host();
    let port = server.url().port();
    let smb = server.protocol() == Protocol::Smb;
    let ask = |username: Option<String>, domain: Option<String>, failed: bool| {
        MountResult::Authentication(Authentication {
            username: username
                .filter(|name| !name.is_empty())
                .or_else(|| server.user())
                .or_else(|| std::env::var("USER").ok())
                .unwrap_or_default(),
            domain: domain.or_else(|| server.domain()).unwrap_or_default(),
            // WebDAV has no guest: a folder that needs no sign-in has already mounted.
            guest_supported: server.protocol() != Protocol::WebDav,
            failed,
            saving_supported: true,
        })
    };
    if let Some(credentials) = credentials {
        let (username, domain) = (credentials.username.clone(), credentials.domain.clone());
        let save = (credentials.remember && !credentials.guest).then(|| credentials.clone());
        return match mount_with(server, Some(credentials), true) {
            Ok(path) => {
                if let Some(saved) = save {
                    let account = if saved.username.is_empty() {
                        server.user().unwrap_or_default()
                    } else {
                        saved.username
                    };
                    let domain = if smb { &saved.domain[..] } else { "" };
                    if let Err(error) =
                        store.save(scheme, &host, port, &account, domain, &saved.password)
                    {
                        tracing::warn!("the password for {host} was not saved: {error}");
                    }
                }
                Ok(MountResult::Mounted(path))
            }
            Err(error) if refused(&error) => Ok(ask(Some(username), Some(domain), true)),
            Err(error) => Err(error),
        };
    }
    if let Some((account, password)) = store.find(scheme, &host, port, server.user().as_deref()) {
        let saved = Credentials {
            username: account.clone(),
            domain: server.domain().unwrap_or_default(),
            password,
            guest: false,
            remember: false,
        };
        return match mount_with(server, Some(saved), true) {
            Ok(path) => Ok(MountResult::Mounted(path)),
            // Kept: the server may be the one that's wrong, and Finder may own the item.
            Err(error) if refused(&error) => Ok(ask(Some(account), None, true)),
            Err(error) => Err(error),
        };
    }
    match mount_unsigned(server) {
        Ok(path) => Ok(MountResult::Mounted(path)),
        Err(error) if refused(&error) => Ok(ask(None, None, false)),
        Err(error) => Err(error),
    }
}

/// Mount with no password. An address that names no user tries a guest first, as GVfs does on
/// Linux (MAC-N1); NetFS doesn't try one by itself. Then, or for a named user, it tries with no
/// sign-in at all (Kerberos, or a server that asks nothing).
fn mount_unsigned(server: &Server) -> anyhow::Result<PathBuf> {
    let guest_first =
        server.user().is_none() && matches!(server.protocol(), Protocol::Smb | Protocol::Afp);
    if !guest_first {
        return mount_with(server, None, true);
    }
    let guest = Credentials {
        guest: true,
        ..Credentials::default()
    };
    match mount_with(server, Some(guest), true) {
        Err(error) if refused(&error) => mount_with(server, None, true),
        result => result,
    }
}

/// Whether NetFS said the server wants a (different) sign-in.
fn refused(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<std::io::Error>()
        .and_then(std::io::Error::raw_os_error)
        .is_some_and(|code| matches!(code, libc::EAUTH | libc::EACCES | libc::EPERM))
}

/// Server passwords in the Keychain (MAC-N4): internet passwords for protocol `smb `, as
/// Finder keeps them, so each finds the other's. Nothing is written to a file.
pub mod keychain {
    use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
    use security_framework::os::macos::keychain::SecKeychain;
    use security_framework::os::macos::passwords::{
        SecAuthenticationType, SecProtocolType, find_internet_password,
    };

    /// How the Keychain names a server's protocol, by the address's scheme: the type, and the
    /// four letters its attributes show.
    pub fn protocol(scheme: &str) -> Option<(SecProtocolType, &'static str)> {
        Some(match scheme {
            "smb" => (SecProtocolType::SMB, "smb "),
            "afp" => (SecProtocolType::AFP, "afp "),
            "http" => (SecProtocolType::HTTP, "http"),
            "https" => (SecProtocolType::HTTPS, "htps"),
            _ => return None,
        })
    }

    /// Where passwords are kept: the user's keychains, or one file (tests: the login keychain
    /// is locked over ssh).
    #[derive(Default)]
    pub struct Store(Option<SecKeychain>);

    impl Store {
        #[cfg(test)]
        pub fn file(keychain: SecKeychain) -> Self {
            Store(Some(keychain))
        }

        fn list(&self) -> Option<&[SecKeychain]> {
            self.0.as_ref().map(std::slice::from_ref)
        }

        /// The account and password saved for `host` (any case): for the address's user, or
        /// else the first account saved for it. Only that item's password is read (macOS may
        /// ask whether xxplorer may use an item another app saved).
        pub fn find(
            &self,
            scheme: &str,
            host: &str,
            port: Option<u16>,
            user: Option<&str>,
        ) -> Option<(String, String)> {
            let (kind, _) = protocol(scheme)?;
            let (server, account) = self
                .entry(scheme, host, user)
                .unwrap_or_else(|| (host.to_owned(), user.unwrap_or_default().to_owned()));
            let (password, _) = find_internet_password(
                self.list(),
                &server,
                None,
                &account,
                "",
                port,
                kind,
                SecAuthenticationType::Any,
            )
            .ok()?;
            Some((account, String::from_utf8(password.to_vec()).ok()?))
        }

        /// The server name (as saved) and account of a password for `host` and `scheme`, from
        /// the items' attributes alone: the Keychain matches names exactly, DNS ignores case.
        fn entry(&self, scheme: &str, host: &str, user: Option<&str>) -> Option<(String, String)> {
            let (_, letters) = protocol(scheme)?;
            let mut search = ItemSearchOptions::new();
            search
                .class(ItemClass::internet_password())
                .load_attributes(true)
                .limit(Limit::All);
            if let Some(list) = self.list() {
                search.keychains(list);
            }
            search.search().ok()?.iter().find_map(|item| {
                let attributes = item.simplify_dict()?;
                let server = attributes.get("srvr")?;
                let account = attributes.get("acct")?;
                let same = attributes.get("ptcl").is_some_and(|p| p == letters);
                (same && server.eq_ignore_ascii_case(host) && user.is_none_or(|u| u == account))
                    .then(|| (server.clone(), account.clone()))
            })
        }

        pub fn save(
            &self,
            scheme: &str,
            host: &str,
            port: Option<u16>,
            account: &str,
            domain: &str,
            password: &str,
        ) -> Result<(), String> {
            let (kind, _) = protocol(scheme).ok_or("not a protocol the Keychain names")?;
            let keychain = match &self.0 {
                Some(keychain) => keychain.clone(),
                None => SecKeychain::default().map_err(|e| e.to_string())?,
            };
            keychain
                .set_internet_password(
                    host,
                    (!domain.is_empty()).then_some(domain),
                    account,
                    "",
                    port,
                    kind,
                    SecAuthenticationType::Default,
                    password.as_bytes(),
                )
                .map_err(|e| e.to_string())
        }

        #[cfg(test)]
        pub fn forget(&self, scheme: &str, host: &str, port: Option<u16>, account: &str) {
            let Some((kind, _)) = protocol(scheme) else {
                return;
            };
            let server = self
                .entry(scheme, host, Some(account))
                .map_or_else(|| host.to_owned(), |(server, _)| server);
            if let Ok((_, item)) = find_internet_password(
                self.list(),
                &server,
                None,
                account,
                "",
                port,
                kind,
                SecAuthenticationType::Any,
            ) {
                item.delete();
            }
        }
    }
}

pub fn mount_nfs(server: &Server) -> anyhow::Result<PathBuf> {
    ensure!(
        server.protocol() == Protocol::Nfs,
        "Expected an NFS address"
    );
    let host = server.host();
    let path = server
        .share()
        .context("Enter the exported folder after the server, as in nfs://server/srv/media")?;
    let shown = String::from_utf8_lossy(&path).into_owned();
    // Asked first, as on Linux: the export list tells a missing server, a silent one and an
    // unexported folder apart, which a refused mount doesn't.
    let exports = crate::nfs::exports(&host, super::NFS_ASK)?;
    if crate::nfs::export_for(&exports, &path).is_none() {
        bail!("“{host}” doesn't export {shown} to this computer");
    }
    // Exported, yet maybe refused: its allowed hosts leave this Mac out, or (Linux's default
    // `secure`) it wants a privileged port, which a Mac user's NFS mounts don't use. The
    // mount itself takes up to minutes to give up on that (MAC-N1); MOUNT, asked the same way,
    // says so at once. A server that doesn't answer that is left to the mount.
    let refused = || {
        anyhow::anyhow!(
            "“{host}” refused to share {shown} with this computer. Its allowed hosts may leave \
             this computer out, or it may need a privileged port (ask its admin to add \
             `insecure` to the export)"
        )
    };
    if let Ok(crate::nfs::MountAnswer::Refused(_)) =
        crate::nfs::would_mount(&host, &path, super::NFS_ASK)
    {
        return Err(refused());
    }
    mount(server, None).map_err(|error| {
        let code = error
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::raw_os_error);
        match code {
            Some(libc::ETIMEDOUT) => anyhow::anyhow!("“{host}” isn't responding"),
            Some(libc::EPERM | libc::EACCES) => refused(),
            _ => error,
        }
    })
}

/// The shares an SMB server (`smb://server` without a share) or an AFP server offers. SMB
/// servers are asked by `smbutil view` without a password (as a guest, or as the address's user
/// through Kerberos or the Keychain), which lists them for xxplorer's own picker, as on Linux
/// (MAC-N1); one that wants a sign-in for that, and AFP servers, get the system's picker.
pub fn list_smb_shares(
    server: &Server,
    credentials: Option<Credentials>,
) -> anyhow::Result<ShareList> {
    ensure!(
        matches!(server.protocol(), Protocol::Smb | Protocol::Afp),
        "Expected an SMB or AFP address"
    );
    ensure!(
        credentials.is_none(),
        "Enter an address that includes the share name"
    );
    if server.protocol() == Protocol::Smb {
        match smbutil_view(server) {
            Ok(shares) => return Ok(ShareList::Listed(shares)),
            Err(error) => tracing::info!("{} listed by the system: {error:#}", server.label()),
        }
    }
    // Launch Services opens the system share picker for a bare server URL.
    let status = std::process::Command::new("/usr/bin/open")
        .arg(server.uri())
        .status()?;
    ensure!(status.success(), "Could not open the macOS share picker");
    Ok(ShareList::SystemPicker)
}

/// How long `smbutil view` may take before the system's picker is used instead.
const LIST_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15);

fn smbutil_view(server: &Server) -> anyhow::Result<Vec<super::Share>> {
    // `smbutil view` ignores a port in the address and would list port 445's shares instead.
    ensure!(
        server.url().port().is_none(),
        "smbutil can't ask another port"
    );
    let host = server.url().host_str().unwrap_or_default();
    let mut command = std::process::Command::new("/usr/bin/smbutil");
    command.arg("view");
    match server.url().username() {
        "" => command.args(["-g", &format!("//{host}")]),
        user => command.args(["-N", &format!("//{user}@{host}")]),
    };
    let mut child = command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > LIST_DEADLINE {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{} took too long to list its shares", server.label());
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let mut out = Vec::new();
    let mut err = Vec::new();
    use std::io::Read;
    if let Some(mut stdout) = child.stdout.take() {
        stdout.read_to_end(&mut out)?;
    }
    if let Some(mut stderr) = child.stderr.take() {
        stderr.read_to_end(&mut err)?;
    }
    ensure!(status.success(), "{}", String::from_utf8_lossy(&err).trim());
    Ok(parse_smbutil_view(&out))
}

/// `smbutil view`'s table: a header (`Share`, `Type`, `Comments`), a rule, then one share a
/// line; only disks are shares to mount. Names may hold spaces, so a line is split at its type.
fn parse_smbutil_view(out: &[u8]) -> Vec<super::Share> {
    let text = String::from_utf8_lossy(out);
    let mut lines = text.lines();
    let Some(column) = lines.by_ref().find_map(|line| {
        line.starts_with("Share")
            .then(|| line.find("Type"))
            .flatten()
    }) else {
        return Vec::new();
    };
    let mut shares = Vec::new();
    for line in lines.skip_while(|line| line.starts_with('-')) {
        if line.trim().is_empty() {
            break;
        }
        let at_column = line
            .get(column..)
            .filter(|rest| {
                line.as_bytes().get(column.wrapping_sub(1)) == Some(&b' ') && !rest.starts_with(' ')
            })
            .map(|rest| (column, rest));
        // A name longer than the column pushes the rest along: find the type after it.
        let found = at_column.or_else(|| {
            [" Disk", " Pipe", " Printer", " Device"]
                .iter()
                .filter_map(|word| line.find(word).map(|at| (at + 1, &line[at + 1..])))
                .min_by_key(|(at, _)| *at)
        });
        let Some((at, rest)) = found else {
            continue;
        };
        if !rest.starts_with("Disk") {
            continue;
        }
        let name = line[..at].trim_end();
        if name.is_empty() {
            continue;
        }
        shares.push(super::Share {
            name: name.as_bytes().to_vec(),
            hidden: name.ends_with('$'),
        });
    }
    shares
}

/// Open `vnc://host[:port]` in the Mac's Screen Sharing app, as Finder's Share Screen and
/// Connect to Server do (MAC-N6). Launch Services opens it; nothing is asked here.
pub fn open_screen_sharing(address: &str) -> anyhow::Result<()> {
    let url = url::Url::parse(address.trim()).context("Enter an address such as vnc://host")?;
    ensure!(
        url.scheme() == "vnc" && url.host_str().is_some_and(|host| !host.is_empty()),
        "Enter an address such as vnc://host"
    );
    let status = std::process::Command::new("/usr/bin/open")
        .arg(url.as_str())
        .stdin(std::process::Stdio::null())
        .status()?;
    ensure!(status.success(), "Could not open Screen Sharing");
    Ok(())
}

pub fn unmount_gvfs(path: &Path) -> anyhow::Result<()> {
    crate::mounts::unmount_as_user(path)
}

/// Mount a share that dropped (after sleep or a network change), or one chosen to connect at
/// login, without showing anything: the Keychain's password or guest access, else it stays
/// dropped (MAC-N3, MAC-N7).
pub fn remount(server: &Server) -> anyhow::Result<()> {
    remount_in(&keychain::Store::default(), server).map(drop)
}

pub(crate) fn remount_in(store: &keychain::Store, server: &Server) -> anyhow::Result<PathBuf> {
    ensure!(
        !matches!(server.protocol(), Protocol::Sftp | Protocol::Xs),
        "xxplorer's own mounts reconnect from the bar"
    );
    let saved = store
        .find(
            server.url().scheme(),
            &server.host(),
            server.url().port(),
            server.user().as_deref(),
        )
        .map(|(username, password)| Credentials {
            username,
            domain: server.domain().unwrap_or_default(),
            password,
            guest: false,
            remember: false,
        });
    match saved {
        Some(saved) => mount_with(server, Some(saved), true),
        None => mount_unsigned(server),
    }
}

fn mount(server: &Server, credentials: Option<Credentials>) -> anyhow::Result<PathBuf> {
    let quiet = credentials.is_some();
    mount_with(server, credentials, quiet)
}

/// `quiet`: never show the system's sign-in dialog.
fn mount_with(
    server: &Server,
    credentials: Option<Credentials>,
    quiet: bool,
) -> anyhow::Result<PathBuf> {
    let url = CFURL::from_string(None, &CFString::from_str(server.uri()), None)
        .context("Invalid server address")?;
    let ui_key = CFString::from_str("UIOption");
    let ui = CFString::from_str(if quiet { "NoUI" } else { "AllowUI" });
    let guest_key = CFString::from_str("Guest");
    let guest = CFBoolean::new(credentials.as_ref().is_some_and(|c| c.guest));
    let open = Options::from_slices(&[&**ui_key, &**guest_key], &[&**ui, &**guest]);
    let user = credentials.as_ref().and_then(|c| {
        if c.username.is_empty() {
            None
        } else if c.domain.is_empty() {
            Some(CFString::from_str(&c.username))
        } else {
            Some(CFString::from_str(&format!("{};{}", c.domain, c.username)))
        }
    });
    let password = credentials
        .as_ref()
        .map(|c| CFString::from_str(&c.password));
    let mut mounts = null_mut();
    // SAFETY: All CF inputs live through the call, and NetFS writes an owned array to mounts.
    let result = unsafe {
        NetFSMountURLSync(
            &*url,
            null(),
            user.as_deref().map_or(null(), std::ptr::from_ref),
            password.as_deref().map_or(null(), std::ptr::from_ref),
            &*open,
            null(),
            &mut mounts,
        )
    };
    // SAFETY: A non-null mount array was returned at +1 by the framework.
    let mounts = NonNull::new(mounts).map(|mounts| unsafe { CFRetained::from_raw(mounts) });
    match result {
        0 => mounts
            .and_then(|mounts| mounts.get(0))
            .map(|path| PathBuf::from(path.to_string()))
            .context("macOS did not return a mount point"),
        -128 => bail!("Connection canceled"),
        status if status > 0 => {
            Err(std::io::Error::from_raw_os_error(status)).context("Could not mount the server")
        }
        status => bail!("macOS could not mount the server ({status})"),
    }
}

#[cfg(test)]
mod tests {
    use security_framework::os::macos::keychain::CreateOptions;

    use super::*;

    fn file_keychain(dir: &Path) -> keychain::Store {
        let mut file = CreateOptions::new()
            .password("test")
            .create(dir.join("test.keychain"))
            .unwrap();
        file.unlock(Some("test")).unwrap();
        keychain::Store::file(file)
    }

    #[test]
    fn smbutil_shares_are_read_from_its_table() {
        let out = "\
Share                                           Type    Comments
-------------------------------
tmp                                             Disk    Temporary file space
Media Files                                     Disk    Pipe dreams and Disk images
IPC$                                            Pipe    IPC Service (Samba Server)
admin$                                          Disk
A share whose name is longer than the column is  Disk    still a disk
printer                                         Printer

5 shares listed
";
        let shares: Vec<_> = parse_smbutil_view(out.as_bytes())
            .into_iter()
            .map(|share| (String::from_utf8(share.name).unwrap(), share.hidden))
            .collect();
        assert_eq!(
            shares,
            [
                ("tmp".into(), false),
                ("Media Files".into(), false),
                ("admin$".into(), true),
                (
                    "A share whose name is longer than the column is".into(),
                    false
                ),
            ]
        );
        assert!(parse_smbutil_view(b"smbutil: server rejected the connection").is_empty());
    }

    #[test]
    fn server_passwords_are_found_by_host_and_forgotten() {
        let dir = tempfile::tempdir().unwrap();
        let store = file_keychain(dir.path());
        assert_eq!(store.find("smb", "nas.example", None, None), None);
        store
            .save("smb", "nas.example", None, "me", "", "first secret")
            .unwrap();
        store
            .save(
                "smb",
                "other.example",
                Some(4450),
                "someone",
                "WORK",
                "second",
            )
            .unwrap();
        // The account comes from the item when the address names none.
        assert_eq!(
            store.find("smb", "nas.example", None, None),
            Some(("me".into(), "first secret".into()))
        );
        assert_eq!(
            store.find("smb", "NAS.example", None, Some("me")),
            Some(("me".into(), "first secret".into()))
        );
        assert_eq!(store.find("smb", "nas.example", None, Some("you")), None);
        assert_eq!(
            store.find("smb", "other.example", Some(4450), None),
            Some(("someone".into(), "second".into()))
        );
        // Saving again replaces the password.
        store
            .save("smb", "nas.example", None, "me", "", "new secret")
            .unwrap();
        assert_eq!(
            store
                .find("smb", "nas.example", None, Some("me"))
                .unwrap()
                .1,
            "new secret"
        );
        // Each protocol has its own: an AFP or WebDAV password for the same host is another.
        assert_eq!(store.find("afp", "nas.example", None, None), None);
        store
            .save("https", "nas.example", None, "web", "", "third")
            .unwrap();
        assert_eq!(
            store.find("https", "nas.example", None, None),
            Some(("web".into(), "third".into()))
        );
        assert_eq!(store.find("http", "nas.example", None, None), None);
        store.forget("smb", "nas.example", None, "me");
        assert_eq!(store.find("smb", "nas.example", None, None), None);
        // No file holds a password as text, the keychain's own included.
        for entry in std::fs::read_dir(dir.path()).unwrap() {
            let bytes = std::fs::read(entry.unwrap().path()).unwrap();
            for secret in [&b"first secret"[..], b"new secret", b"second"] {
                assert!(!bytes.windows(secret.len()).any(|w| w == secret));
            }
        }
    }

    /// The sign-in steps for one server that takes no guests (MAC-N4, MAC-N6): mounted and
    /// unmounted, nothing is written to it.
    /// Tests that mount the same server can't run side by side: run them with
    /// `--test-threads=1`.
    ///
    /// Run it with no recent sign-in from this Mac to the server: macOS keeps an SMB session for
    /// some minutes after the last unmount and lets the next mount reuse it whatever password
    /// it is given, and for a while it also refuses a server that just refused it. Five quiet
    /// minutes were enough here.
    fn signs_in_through_the_sheet_and_the_keychain(address: &str, password: &str) {
        let server = Server::parse(address).unwrap();
        let scheme = server.url().scheme().to_owned();
        let scheme = &scheme[..];
        let password = password.to_owned();
        let dir = tempfile::tempdir().unwrap();
        let store = file_keychain(dir.path());
        let host = server.host();
        let port = server.url().port();
        let user = server.user().unwrap();
        let credentials = |password: &str, remember: bool| Credentials {
            username: user.clone(),
            domain: String::new(),
            password: password.into(),
            guest: false,
            remember,
        };
        // Every mount is undone, even when a check fails.
        struct Unmount(PathBuf);
        impl Drop for Unmount {
            fn drop(&mut self) {
                let _ = crate::mounts::unmount_as_user(&self.0);
            }
        }
        let mounted = |result: MountResult, what: &str| match result {
            MountResult::Mounted(path) => Unmount(path),
            MountResult::Authentication(auth) => panic!("{what} (asked, failed: {})", auth.failed),
        };
        let asked = |result: MountResult, what: &str| match result {
            MountResult::Authentication(auth) => auth,
            MountResult::Mounted(path) => {
                drop(Unmount(path));
                panic!("{what}");
            }
        };

        // Nothing saved: the sheet asks, with the address's name.
        let auth = asked(
            mount_signed_in(&store, &server, None).unwrap(),
            "nothing saved asks",
        );
        assert!(!auth.failed && auth.saving_supported);
        assert_eq!(auth.username, user);

        // A wrong password is refused, says so, and is not saved.
        let wrong = mount_signed_in(&store, &server, Some(credentials("wrong", true))).unwrap();
        assert!(asked(wrong, "a wrong password mounted").failed);
        assert_eq!(store.find(scheme, &host, port, None), None);

        // A password in the Keychain (as Finder or an earlier Remember left it) mounts without
        // asking. No sign-in has worked yet, so only the Keychain can have supplied it.
        store
            .save(scheme, &host, port, &user, "", &password)
            .unwrap();
        let saved = mount_signed_in(&store, &server, None).unwrap();
        drop(mounted(saved, "the saved password mounts without asking"));
        store.forget(scheme, &host, port, &user);
        assert_eq!(store.find(scheme, &host, port, None), None, "deleted");

        // The sheet's Remember saves the password once it works; without it nothing is saved.
        let once = mount_signed_in(&store, &server, Some(credentials(&password, false))).unwrap();
        drop(mounted(once, "the right password mounts"));
        assert_eq!(
            store.find(scheme, &host, port, None),
            None,
            "used once, not saved"
        );
        let kept = mount_signed_in(&store, &server, Some(credentials(&password, true))).unwrap();
        let kept = mounted(kept, "the right password mounts");
        // After a wake it reconnects by what the mount table says (MAC-N3).
        let volume = crate::mounts::current_volumes()
            .into_iter()
            .find(|volume| volume.mount_point.as_deref() == Some(kept.0.as_path()))
            .expect("listed among the volumes");
        let again = crate::mounts::share_address(&volume.fs_type, &volume.source)
            .unwrap_or_else(|| panic!("{} {}", volume.fs_type, volume.source));
        println!("{} {} reconnects as {again}", volume.fs_type, volume.source);
        let again = Server::parse(&again).unwrap();
        assert_eq!(
            (again.protocol(), again.host()),
            (server.protocol(), host.clone())
        );
        drop(kept);
        let saved = store.find(scheme, &host, port, None).map(|(_, p)| p);
        assert_eq!(saved.as_deref(), Some(password.as_str()));
    }

    /// XXPLORER_SMB_ADDRESS=smb://user@host:port/share XXPLORER_SMB_PASSWORD=…
    #[test]
    #[ignore = "needs an SMB server with a login"]
    fn smb_signs_in_through_the_sheet_and_the_keychain() {
        signs_in_through_the_sheet_and_the_keychain(
            &std::env::var("XXPLORER_SMB_ADDRESS").unwrap(),
            &std::env::var("XXPLORER_SMB_PASSWORD").unwrap(),
        );
    }

    /// XXPLORER_DAV_ADDRESS=http://user@host:port/folder/ XXPLORER_DAV_PASSWORD=…
    #[test]
    #[ignore = "needs a WebDAV server with a login"]
    fn webdav_signs_in_through_the_sheet_and_the_keychain() {
        signs_in_through_the_sheet_and_the_keychain(
            &std::env::var("XXPLORER_DAV_ADDRESS").unwrap(),
            &std::env::var("XXPLORER_DAV_PASSWORD").unwrap(),
        );
    }
}
