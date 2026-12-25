//! Kernel SMB and NFS mounts (share backlog N16) through `xxplorer-mount-helper`, a small
//! program run as root by pkexec. The kernel clients are faster than GVfs's, and the NFS one is
//! the only one that can be written to safely (`spikes/shares/RESULTS.md`).
//!
//! The helper trusts nothing it is given. This module is both sides of it:
//! - [`Request::check`] is what the helper accepts: `cifs`, `smb3`, `nfs` or `nfs4` only, a
//!   plain source (`//host/share`, `host:/export`), one folder name under
//!   `/run/media/$USER/net`, and options from a fixed list (`vers`, `sec`, `seal`, `ro`, `rw`,
//!   `soft`, `hard`, `timeo`, `retrans`, `port`, `mfsymlinks`, `guest`, `file_mode`,
//!   `dir_mode`, `uid` and `gid` of the caller only). `nosuid` and `nodev` are always added; a
//!   CIFS mount is always the caller's (`uid`, `gid`). A password comes on stdin and goes to
//!   mount.cifs in a credentials file only root can read, never on a command line.
//! - [`request_for`] and [`mount`] are xxplorer's: the request for a server and its options
//!   (N17), and running the helper through pkexec, which asks for the administrator password
//!   as the polkit action says (`assets/dev.xxplorer.mount-helper.policy`).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Where the helper is installed (`scripts/install-mount-helper.sh`); the polkit action names
/// this path. `XXPLORER_MOUNT_HELPER` points elsewhere for development, where pkexec asks for
/// the administrator password every time.
pub const HELPER: &str = "/usr/lib/xxplorer/xxplorer-mount-helper";

/// The helper's exit codes besides 0 and 1.
pub const REFUSED: i32 = 2;
/// The server turned down the name or password.
pub const DENIED: i32 = 13;

/// The share is in use and stays mounted.
pub const BUSY: i32 = 16;

/// The longest credentials the helper reads from stdin.
pub const CREDENTIALS_MAX: usize = 4096;

/// The share types the helper unmounts.
#[cfg(target_os = "linux")]
const KERNEL_TYPES: &[&str] = &["cifs", "smb3", "nfs", "nfs4"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fs {
    Cifs,
    Smb3,
    Nfs,
    Nfs4,
}

impl Fs {
    pub fn name(self) -> &'static str {
        match self {
            Self::Cifs => "cifs",
            Self::Smb3 => "smb3",
            Self::Nfs => "nfs",
            Self::Nfs4 => "nfs4",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Cifs, Self::Smb3, Self::Nfs, Self::Nfs4]
            .into_iter()
            .find(|fs| fs.name() == name)
    }

    pub fn is_smb(self) -> bool {
        matches!(self, Self::Cifs | Self::Smb3)
    }
}

/// Who asked: the user pkexec says ran it (`PKEXEC_UID`), with their name and group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    pub uid: u32,
    pub gid: u32,
    pub name: String,
}

impl Caller {
    /// The folder the caller's shares are mounted in: `/run/media/NAME/net`.
    pub fn base(&self) -> PathBuf {
        Path::new("/run/media").join(&self.name).join("net")
    }
}

/// One mount as asked: these four are all the helper is told.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub fs: Fs,
    /// `//host/share[/folder]` or `host:/export`.
    pub source: String,
    /// The mount point's name in [`Caller::base`].
    pub name: String,
    pub options: Vec<String>,
}

/// What the helper runs once a request passes: `mount -t FS -o OPTIONS SOURCE TARGET`, with
/// the credentials file's path to add when there is a password.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub fs: Fs,
    pub source: String,
    pub target: PathBuf,
    pub options: Vec<String>,
}

impl Plan {
    /// `mount`'s arguments; `credentials` is the file mount.cifs reads the password from.
    pub fn mount_args(&self, credentials: Option<&Path>) -> Vec<OsString> {
        let mut options = self.options.clone();
        if let Some(file) = credentials {
            options.push(format!("credentials={}", file.display()));
        }
        vec![
            "--no-canonicalize".into(),
            "-t".into(),
            self.fs.name().into(),
            "-o".into(),
            options.join(",").into(),
            self.source.clone().into(),
            self.target.clone().into(),
        ]
    }
}

/// Why the helper turned a request down.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(pub String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

fn refuse<T>(why: impl Into<String>) -> Result<T, Refused> {
    Err(Refused(why.into()))
}

/// A folder name for the mount point: one component, printable, not `.` or `..`.
pub fn check_name(name: &str) -> Result<(), Refused> {
    if name.is_empty() || name.len() > 128 {
        return refuse("the folder name must be 1 to 128 bytes");
    }
    if name == "." || name == ".." || name.contains('/') || name.chars().any(char::is_control) {
        return refuse(format!("not a folder name: {name:?}"));
    }
    Ok(())
}

/// A host as mount takes it: a name, an IPv4 address, or an IPv6 one in brackets.
fn check_host(host: &str) -> Result<(), Refused> {
    let plain = !host.is_empty()
        && host.len() <= 253
        && !host.starts_with(['-', '.'])
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    let v6 = host
        .strip_prefix('[')
        .and_then(|h| h.strip_suffix(']'))
        .is_some_and(|h| h.parse::<std::net::Ipv6Addr>().is_ok());
    if plain || v6 {
        Ok(())
    } else {
        refuse(format!("not a host name: {host:?}"))
    }
}

fn check_source(fs: Fs, source: &str) -> Result<(), Refused> {
    if source.len() > 1024 || source.chars().any(char::is_control) {
        return refuse("the source is too long or has control characters");
    }
    if fs.is_smb() {
        let Some(rest) = source.strip_prefix("//") else {
            return refuse("an SMB source is //host/share");
        };
        let (host, share) = rest.split_once('/').unwrap_or((rest, ""));
        check_host(host)?;
        if share.trim_matches('/').is_empty() || share.starts_with('/') {
            return refuse("an SMB source names its share: //host/share");
        }
        if share.split('/').any(|part| part == "..") {
            return refuse("an SMB source can't go up with ..");
        }
    } else {
        let (host, path) = match source.strip_prefix('[') {
            // [v6]:/export
            Some(_) => match source.find("]:") {
                Some(end) => (&source[..=end], &source[end + 2..]),
                None => return refuse("an NFS source is host:/export"),
            },
            None => match source.split_once(':') {
                Some(parts) => parts,
                None => return refuse("an NFS source is host:/export"),
            },
        };
        check_host(host)?;
        if !path.starts_with('/') || path.split('/').any(|part| part == "..") {
            return refuse("an NFS export is an absolute path without ..");
        }
    }
    Ok(())
}

fn number(value: &str, max: u32) -> bool {
    !value.is_empty()
        && value.len() <= 5
        && value.chars().all(|c| c.is_ascii_digit())
        && value.parse::<u32>().is_ok_and(|n| n <= max)
}

fn mode(value: &str) -> bool {
    value.len() == 4
        && value.starts_with('0')
        && value[1..].chars().all(|c| ('0'..='7').contains(&c))
}

/// One option against N16's list; `uid` and `gid` only as the caller's own.
fn check_option(fs: Fs, option: &str, caller: &Caller) -> Result<(), Refused> {
    let (key, value) = match option.split_once('=') {
        Some((key, value)) => (key, Some(value)),
        None => (option, None),
    };
    let ok = match (key, value) {
        ("ro" | "rw" | "soft" | "hard", None) => true,
        ("port", Some(v)) => number(v, 65535) && v != "0",
        ("vers", Some(v)) if fs.is_smb() => {
            matches!(
                v,
                "default" | "2.0" | "2.1" | "3" | "3.0" | "3.02" | "3.1.1"
            )
        }
        ("sec", Some(v)) if fs.is_smb() => matches!(
            v,
            "krb5" | "krb5i" | "ntlmssp" | "ntlmsspi" | "ntlmv2" | "ntlmv2i" | "none"
        ),
        ("seal" | "mfsymlinks" | "guest", None) if fs.is_smb() => true,
        ("file_mode" | "dir_mode", Some(v)) if fs.is_smb() => mode(v),
        ("uid", Some(v)) if fs.is_smb() => v == caller.uid.to_string(),
        ("gid", Some(v)) if fs.is_smb() => v == caller.gid.to_string(),
        ("vers" | "nfsvers", Some(v)) if !fs.is_smb() => {
            matches!(v, "3" | "4" | "4.0" | "4.1" | "4.2")
        }
        ("sec", Some(v)) if !fs.is_smb() => matches!(v, "sys" | "krb5" | "krb5i" | "krb5p"),
        ("timeo", Some(v)) if !fs.is_smb() => number(v, 6000) && v != "0",
        ("retrans", Some(v)) if !fs.is_smb() => number(v, 10),
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        refuse(format!(
            "the option {option:?} isn't allowed for {}",
            fs.name()
        ))
    }
}

impl Request {
    /// What the helper checks before anything happens: the request against N16's rules, for
    /// `caller`. The plan always has `nosuid,nodev`, and a CIFS one is the caller's.
    pub fn check(&self, caller: &Caller) -> Result<Plan, Refused> {
        if caller.name.is_empty()
            || caller.name.contains('/')
            || caller.name == "."
            || caller.name == ".."
        {
            return refuse("the caller has no usable user name");
        }
        check_name(&self.name)?;
        check_source(self.fs, &self.source)?;
        let mut options: Vec<String> = Vec::new();
        for option in &self.options {
            check_option(self.fs, option, caller)?;
            // The helper decides these itself.
            let key = option.split('=').next().unwrap_or_default();
            if !matches!(key, "uid" | "gid") && !options.contains(option) {
                options.push(option.clone());
            }
        }
        if options.iter().any(|o| o == "ro") && options.iter().any(|o| o == "rw") {
            return refuse("ro and rw both asked for");
        }
        if options.iter().any(|o| o == "soft") && options.iter().any(|o| o == "hard") {
            return refuse("soft and hard both asked for");
        }
        options.push("nosuid".into());
        options.push("nodev".into());
        if self.fs.is_smb() {
            options.push(format!("uid={}", caller.uid));
            options.push(format!("gid={}", caller.gid));
        }
        Ok(Plan {
            fs: self.fs,
            source: self.source.clone(),
            target: caller.base().join(&self.name),
            options,
        })
    }

    /// The helper's arguments for this request: `mount FS SOURCE NAME OPTIONS`.
    pub fn helper_args(&self) -> Vec<OsString> {
        vec![
            "mount".into(),
            self.fs.name().into(),
            self.source.clone().into(),
            self.name.clone().into(),
            self.options.join(",").into(),
        ]
    }
}

/// What the helper was asked to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Mount(Request),
    /// Unmount the share mounted at this name in the caller's folder.
    Unmount(String),
}

/// The helper's command line, after the program name.
pub fn parse_args(args: &[String]) -> Result<Command, Refused> {
    match args {
        [verb, fs, source, name, options] if verb == "mount" => {
            let fs = Fs::from_name(fs).ok_or_else(|| Refused(format!("not a share type: {fs}")))?;
            let options = options
                .split(',')
                .filter(|o| !o.is_empty())
                .map(str::to_owned)
                .collect();
            Ok(Command::Mount(Request {
                fs,
                source: source.clone(),
                name: name.clone(),
                options,
            }))
        }
        [verb, name] if verb == "unmount" => {
            check_name(name)?;
            Ok(Command::Unmount(name.clone()))
        }
        _ => refuse("usage: xxplorer-mount-helper mount FS SOURCE NAME OPTIONS | unmount NAME"),
    }
}

/// Name, password and domain for mount.cifs, as the helper reads them from stdin: one
/// `key=value` per line, `username`, `password` and `domain` only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Secret {
    pub username: String,
    pub password: String,
    pub domain: String,
}

impl Secret {
    /// What xxplorer writes to the helper's stdin.
    pub fn encode(&self) -> String {
        format!(
            "username={}\npassword={}\ndomain={}\n",
            self.username, self.password, self.domain
        )
    }

    /// The helper's reading of stdin. A value can't hold a line break, so nothing can add a
    /// line of its own to the credentials file.
    pub fn decode(text: &str) -> Result<Self, Refused> {
        let mut secret = Self::default();
        for line in text.lines().filter(|line| !line.is_empty()) {
            let Some((key, value)) = line.split_once('=') else {
                return refuse("credentials are key=value lines");
            };
            if value.contains('\r') || value.contains('\0') {
                return refuse("a credential has a control character");
            }
            match key {
                "username" => secret.username = value.to_owned(),
                "password" => secret.password = value.to_owned(),
                "domain" => secret.domain = value.to_owned(),
                _ => return refuse(format!("unknown credential {key:?}")),
            }
        }
        Ok(secret)
    }

    /// The credentials file mount.cifs reads.
    pub fn file_text(&self) -> String {
        let mut text = format!("username={}\npassword={}\n", self.username, self.password);
        if !self.domain.is_empty() {
            text.push_str(&format!("domain={}\n", self.domain));
        }
        text
    }
}

/// Whether `path` is where the helper mounts the shares of `user`.
pub fn is_helper_mount(path: &Path, user: &str) -> bool {
    !user.is_empty()
        && path.parent() == Some(&Path::new("/run/media").join(user).join("net"))
        && path.file_name().is_some()
}

/// The mount point's name for a share: "media on nas", "temp on freya" (an export's last
/// folder), with the port when it isn't the usual one.
pub fn mount_name(host: &str, share: &str, port: Option<u16>) -> String {
    let last = share
        .trim_end_matches('/')
        .rsplit('/')
        .find(|part| !part.is_empty())
        .unwrap_or(host);
    let mut name = format!("{last} on {host}");
    if let Some(port) = port {
        name.push_str(&format!(":{port}"));
    }
    name.chars()
        .map(|c| if c == '/' || c.is_control() { '-' } else { c })
        .take(128)
        .collect()
}

/// The options xxplorer asks for: N17's choices as mount options, `mfsymlinks` on SMB (links
/// stored as files, as Samba and Windows keep them), `guest` when signing in as one, and for
/// NFS without a choice of its own, `soft` with a 10 s timeout so a server that stops
/// answering can't hang the folder forever (the spike's mount).
pub fn options_for(
    fs: Fs,
    chosen: &xx_core::servers::ServerOptions,
    port: Option<u16>,
    guest: bool,
) -> Vec<String> {
    let scheme = if fs.is_smb() { "smb" } else { "nfs" };
    let mut options = chosen.kernel_options(scheme);
    if fs.is_smb() {
        options.push("mfsymlinks".into());
        if guest {
            options.push("guest".into());
        }
    } else if chosen.soft.is_none() {
        options.extend(["soft".into(), "timeo=100".into(), "retrans=2".into()]);
    }
    if let Some(port) = port {
        options.push(format!("port={port}"));
    }
    options
}

/// What the mount table says is mounted at `target`, if anything: its type.
#[cfg(target_os = "linux")]
fn mounted_type(mountinfo: &[u8], target: &Path) -> Option<String> {
    crate::mounts::parse_mountinfo(mountinfo)
        .into_iter()
        .rev()
        .find(|entry| entry.mount_point == target)
        .map(|entry| entry.fs_type)
}

#[cfg(target_os = "linux")]
pub use client::{available, mount, unmount};
#[cfg(target_os = "linux")]
pub use helper::main as helper_main;

/// The helper itself, run as root by pkexec.
#[cfg(target_os = "linux")]
mod helper {
    use std::io::Read;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use std::path::Path;
    use std::process::{Command as Process, Stdio};

    use super::*;

    /// Root's own folder for credentials files while a mount runs.
    const SECRETS: &str = "/run/xxplorer-mount-helper";

    struct Fail(i32, String);

    fn fail<T>(code: i32, why: impl Into<String>) -> Result<T, Fail> {
        Err(Fail(code, why.into()))
    }

    impl From<Refused> for Fail {
        fn from(refused: Refused) -> Self {
            Fail(REFUSED, refused.0)
        }
    }

    /// `xxplorer-mount-helper [--dry-run] mount FS SOURCE NAME OPTIONS | unmount NAME`.
    /// `--dry-run` checks the request for whoever runs it and prints the mount command,
    /// changing nothing; it needs no root.
    pub fn main(args: &[String]) -> i32 {
        let (dry, args) = match args.split_first() {
            Some((first, rest)) if first == "--dry-run" => (true, rest),
            _ => (false, args),
        };
        match run(dry, args) {
            Ok(()) => 0,
            Err(Fail(code, why)) => {
                eprintln!("xxplorer-mount-helper: {why}");
                code
            }
        }
    }

    fn run(dry: bool, args: &[String]) -> Result<(), Fail> {
        let command = parse_args(args)?;
        // SAFETY: geteuid and getuid have no preconditions.
        let (euid, uid) = unsafe { (libc::geteuid(), libc::getuid()) };
        let caller_uid = if dry {
            uid
        } else {
            if euid != 0 {
                return fail(REFUSED, "run through pkexec");
            }
            // pkexec names who asked; nothing else is believed.
            match std::env::var("PKEXEC_UID")
                .ok()
                .and_then(|v| v.parse().ok())
            {
                Some(0) | None => return fail(REFUSED, "run through pkexec, as a user"),
                Some(uid) => uid,
            }
        };
        let caller = caller(caller_uid)?;
        match command {
            Command::Mount(request) => {
                let plan = request.check(&caller)?;
                if dry {
                    let args: Vec<String> = plan
                        .mount_args(None)
                        .into_iter()
                        .map(|a| a.to_string_lossy().into_owned())
                        .collect();
                    println!("mount {}", args.join(" "));
                    return Ok(());
                }
                mount_as_root(&caller, &plan)
            }
            Command::Unmount(name) => {
                let target = caller.base().join(&name);
                if dry {
                    println!("umount {}", target.display());
                    return Ok(());
                }
                unmount_as_root(&caller, &target)
            }
        }
    }

    /// The caller's name and group from the password database.
    fn caller(uid: u32) -> Result<Caller, Fail> {
        let mut buffer = vec![0 as libc::c_char; 16 * 1024];
        // SAFETY: an all-zero passwd is valid (null pointers, zero ids); getpwuid_r fills it.
        let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
        let mut found: *mut libc::passwd = std::ptr::null_mut();
        // SAFETY: every pointer is to live, writable memory of the length given.
        let code = unsafe {
            libc::getpwuid_r(
                uid,
                &mut entry,
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            )
        };
        if code != 0 || found.is_null() || entry.pw_name.is_null() {
            return fail(REFUSED, format!("no user with id {uid}"));
        }
        // SAFETY: getpwuid_r succeeded, so pw_name points at a C string in `buffer`.
        let name = unsafe { std::ffi::CStr::from_ptr(entry.pw_name) }
            .to_str()
            .map_err(|_| Fail(REFUSED, "the user name isn't UTF-8".into()))?
            .to_owned();
        Ok(Caller {
            uid,
            gid: entry.pw_gid,
            name,
        })
    }

    /// A folder root owns that nobody else can change: what makes the mount point safe from a
    /// swapped-in link between the checks and the mount.
    fn root_folder(path: &Path) -> Result<(), Fail> {
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| Fail(1, format!("{}: {e}", path.display())))?;
        if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o022 != 0 {
            return fail(
                REFUSED,
                format!("{} isn't a folder only root can change", path.display()),
            );
        }
        Ok(())
    }

    /// `/run/media/NAME/net`, made where missing: root's, and readable by the caller.
    fn base(caller: &Caller) -> Result<(), Fail> {
        let media = Path::new("/run/media");
        let user = media.join(&caller.name);
        let net = caller.base();
        let builder = |mode| {
            let mut builder = std::fs::DirBuilder::new();
            builder.mode(mode);
            builder
        };
        let made = |r: std::io::Result<()>| match r {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                fail(1, format!("couldn't make the share folder: {e}"))
            }
            _ => Ok(()),
        };
        made(builder(0o755).create(media))?;
        root_folder(media)?;
        // As udisks2 makes it: root's, with an ACL letting the user in.
        if !user.exists() {
            made(builder(0o750).create(&user))?;
            let status = Process::new("/usr/bin/setfacl")
                .args(["-m", &format!("u:{}:rx", caller.uid)])
                .arg(&user)
                .env_clear()
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if !status.is_ok_and(|s| s.success()) {
                std::fs::set_permissions(
                    &user,
                    std::os::unix::fs::PermissionsExt::from_mode(0o755),
                )
                .map_err(|e| Fail(1, format!("{}: {e}", user.display())))?;
            }
        }
        root_folder(&user)?;
        made(builder(0o755).create(&net))?;
        root_folder(&net)
    }

    fn mountinfo() -> Vec<u8> {
        std::fs::read("/proc/self/mountinfo").unwrap_or_default()
    }

    fn mount_as_root(caller: &Caller, plan: &Plan) -> Result<(), Fail> {
        base(caller)?;
        let target = &plan.target;
        if mounted_type(&mountinfo(), target).is_some() {
            return fail(
                REFUSED,
                format!("something is already mounted at {}", target.display()),
            );
        }
        match std::fs::DirBuilder::new().mode(0o755).create(target) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                root_folder(target)?;
                if std::fs::read_dir(target)
                    .map(|mut d| d.next().is_some())
                    .unwrap_or(true)
                {
                    return fail(REFUSED, format!("{} isn't empty", target.display()));
                }
            }
            Err(e) => return fail(1, format!("couldn't make {}: {e}", target.display())),
        }
        let mut stdin = Vec::new();
        std::io::stdin()
            .take(CREDENTIALS_MAX as u64 + 1)
            .read_to_end(&mut stdin)
            .map_err(|e| Fail(1, format!("couldn't read the credentials: {e}")))?;
        if stdin.len() > CREDENTIALS_MAX {
            return fail(REFUSED, "the credentials are too long");
        }
        let secret = Secret::decode(
            std::str::from_utf8(&stdin)
                .map_err(|_| Fail(REFUSED, "credentials aren't UTF-8".into()))?,
        )?;
        let file = if plan.fs.is_smb() && !plan.options.iter().any(|o| o == "guest") {
            Some(credentials_file(&secret)?)
        } else {
            None
        };
        let output = Process::new("/usr/bin/mount")
            .args(plan.mount_args(file.as_deref()))
            .env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output();
        if let Some(file) = &file {
            let _ = std::fs::remove_file(file);
        }
        let output = output.map_err(|e| Fail(1, format!("couldn't run mount: {e}")))?;
        if output.status.success() {
            return Ok(());
        }
        let _ = std::fs::remove_dir(target);
        let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        // mount.cifs: "mount error(13): Permission denied"; the server refused the sign-in.
        let code = if plan.fs.is_smb() && message.contains("error(13)") {
            DENIED
        } else {
            1
        };
        fail(code, message)
    }

    /// The password for mount.cifs, in a file only root can read; removed after the mount.
    fn credentials_file(secret: &Secret) -> Result<std::path::PathBuf, Fail> {
        match std::fs::DirBuilder::new().mode(0o700).create(SECRETS) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => {
                return fail(1, format!("couldn't make {SECRETS}: {e}"));
            }
            _ => {}
        }
        let meta =
            std::fs::symlink_metadata(SECRETS).map_err(|e| Fail(1, format!("{SECRETS}: {e}")))?;
        if !meta.is_dir() || meta.uid() != 0 || meta.mode() & 0o077 != 0 {
            return fail(REFUSED, format!("{SECRETS} isn't root's alone"));
        }
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or_default();
        let path = Path::new(SECRETS).join(format!("{}-{nanos}", std::process::id()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .map_err(|e| Fail(1, format!("couldn't write the credentials: {e}")))?;
        use std::io::Write;
        file.write_all(secret.file_text().as_bytes())
            .map_err(|e| Fail(1, format!("couldn't write the credentials: {e}")))?;
        Ok(path)
    }

    fn unmount_as_root(caller: &Caller, target: &Path) -> Result<(), Fail> {
        root_folder(&caller.base())?;
        match mounted_type(&mountinfo(), target) {
            Some(fs) if KERNEL_TYPES.contains(&fs.as_str()) => {}
            Some(fs) => return fail(REFUSED, format!("{} is a {fs} mount", target.display())),
            None => {
                // Already gone: tidy the empty folder.
                let _ = std::fs::remove_dir(target);
                return Ok(());
            }
        }
        let output = Process::new("/usr/bin/umount")
            .arg("--no-canonicalize")
            .arg("--")
            .arg(target)
            .env_clear()
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .output()
            .map_err(|e| Fail(1, format!("couldn't run umount: {e}")))?;
        if !output.status.success() {
            let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let code = if message.contains("busy") { BUSY } else { 1 };
            return fail(code, message);
        }
        let _ = std::fs::remove_dir(target);
        Ok(())
    }
}

/// xxplorer's side: running the helper through pkexec.
#[cfg(target_os = "linux")]
mod client {
    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::process::{Command as Process, Stdio};

    use anyhow::{Context, bail};

    use super::*;
    use crate::network::{Authentication, Credentials, MountResult, Protocol, Server};

    fn helper() -> PathBuf {
        std::env::var_os("XXPLORER_MOUNT_HELPER")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| PathBuf::from(HELPER))
    }

    /// A stand-in pkexec for the tests.
    #[cfg(test)]
    pub(super) static PKEXEC: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

    fn pkexec() -> PathBuf {
        #[cfg(test)]
        if let Some(fake) = PKEXEC.lock().unwrap().clone() {
            return fake;
        }
        PathBuf::from("/usr/bin/pkexec")
    }

    /// The helper and pkexec are installed (`scripts/install-mount-helper.sh`).
    pub fn available() -> bool {
        helper().is_file() && pkexec().is_file()
    }

    fn user() -> String {
        std::env::var("USER").unwrap_or_default()
    }

    /// Run the helper; `Ok(code)` once it ran, with what it said on stderr.
    fn run(args: Vec<OsString>, stdin: &str) -> anyhow::Result<(i32, String)> {
        let mut child = Process::new(pkexec())
            .arg(helper())
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .context("Couldn't run pkexec")?;
        if let Some(mut pipe) = child.stdin.take() {
            // The helper reads nothing before polkit has said yes; a refusal closes the pipe.
            let _ = pipe.write_all(stdin.as_bytes());
        }
        let output = child.wait_with_output().context("pkexec didn't finish")?;
        // The first line says what went wrong; mount.cifs adds a pointer to its manual page.
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first = stderr.trim().lines().next().unwrap_or_default();
        let stderr = first
            .strip_prefix("xxplorer-mount-helper: ")
            .unwrap_or(first)
            .to_owned();
        Ok((output.status.code().unwrap_or(1), stderr))
    }

    /// Mount `server` (`smb://host/share[/folder]` or `nfs://host/export`) with the kernel
    /// client. SMB asks for a name and password first, unless they were given: there is no
    /// remembered password for kernel mounts yet.
    pub fn mount(
        server: &Server,
        credentials: Option<Credentials>,
        options: &xx_core::servers::ServerOptions,
    ) -> anyhow::Result<MountResult> {
        let host = server.host();
        let share_bytes = server
            .share()
            .context("Enter the share after the server, as in smb://server/share")?;
        let share = String::from_utf8(share_bytes)
            .context("The kernel client needs a share name in UTF-8")?;
        let port = server.url().port();
        let host_part = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.clone()
        };
        // smb://host/share/folder: the folder inside the share, opened once it's mounted.
        let inside: Vec<String> = server
            .url()
            .path_segments()
            .map(|segments| {
                segments
                    .skip(1)
                    .filter(|s| !s.is_empty())
                    .map(|s| {
                        percent_encoding::percent_decode_str(s)
                            .decode_utf8_lossy()
                            .into_owned()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let (fs, source) = match server.protocol() {
            Protocol::Smb => (Fs::Cifs, format!("//{host_part}/{share}")),
            Protocol::Nfs => (
                Fs::Nfs,
                format!("{host_part}:/{}", share.trim_start_matches('/')),
            ),
            _ => bail!("The kernel client mounts SMB and NFS shares"),
        };
        let name = mount_name(&host, &share, port);
        let target = Path::new("/run/media").join(user()).join("net").join(&name);
        let opened = |mut path: PathBuf| {
            if fs.is_smb() {
                path.extend(inside.iter().filter(|s| *s != ".."));
            }
            MountResult::Mounted(path)
        };
        // Mounted already, by an earlier Connect: open it.
        let table = std::fs::read("/proc/self/mountinfo").unwrap_or_default();
        if mounted_type(&table, &target).is_some_and(|t| KERNEL_TYPES.contains(&t.as_str())) {
            return Ok(opened(target));
        }
        let supplied = credentials.is_some();
        let secret = match (fs, credentials) {
            (Fs::Cifs, None) => {
                return Ok(MountResult::Authentication(Authentication {
                    username: server.user().unwrap_or_default(),
                    domain: server.domain().unwrap_or_default(),
                    guest_supported: true,
                    failed: false,
                    saving_supported: false,
                }));
            }
            (Fs::Cifs, Some(c)) => Some(c),
            _ => None,
        };
        let guest = secret.as_ref().is_some_and(|c| c.guest);
        let request = Request {
            fs,
            source,
            name: name.clone(),
            options: options_for(fs, options, port, guest),
        };
        let stdin = secret
            .as_ref()
            .filter(|c| !c.guest)
            .map(|c| {
                Secret {
                    username: c.username.clone(),
                    password: c.password.clone(),
                    domain: c.domain.clone(),
                }
                .encode()
            })
            .unwrap_or_default();
        let (code, message) = run(request.helper_args(), &stdin)?;
        match code {
            0 => Ok(opened(target)),
            DENIED if supplied => Ok(MountResult::Authentication(Authentication {
                username: secret
                    .as_ref()
                    .map(|c| c.username.clone())
                    .unwrap_or_default(),
                domain: secret.map(|c| c.domain).unwrap_or_default(),
                guest_supported: true,
                failed: true,
                saving_supported: false,
            })),
            // pkexec: the password dialog was dismissed, or polkit said no.
            126 | 127 => bail!("The administrator password is needed to use the kernel client"),
            REFUSED => bail!("The mount helper refused: {message}"),
            _ if message.is_empty() => bail!("The kernel client couldn't mount {name}"),
            _ => bail!("{message}"),
        }
    }

    /// Unmount a share the helper mounted.
    pub fn unmount(path: &Path) -> anyhow::Result<()> {
        let user = user();
        if !is_helper_mount(path, &user) {
            bail!(
                "{} wasn't mounted by xxplorer's mount helper",
                path.display()
            );
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .context("The mount point's name isn't UTF-8")?;
        let (code, message) = run(vec!["unmount".into(), name.into()], "")?;
        match code {
            0 => Ok(()),
            BUSY => Err(crate::mounts::Busy.into()),
            126 | 127 => bail!("The administrator password is needed to disconnect"),
            _ => bail!("{message}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_password_reaches_the_helper_on_stdin_only() {
        use crate::network::{Credentials, MountResult, Server};
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let fake = dir.path().join("pkexec");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > {d}/args\ncat > {d}/stdin\nexit $(cat {d}/code)\n",
                d = dir.path().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        *client::PKEXEC.lock().unwrap() = Some(fake);
        let code = |c: &str| std::fs::write(dir.path().join("code"), c).unwrap();
        let read = |f: &str| std::fs::read_to_string(dir.path().join(f)).unwrap_or_default();

        let server = Server::parse("smb://bob@127.0.0.1:4455/media/Films").unwrap();
        let options = xx_core::servers::ServerOptions {
            smb_encrypt: true,
            kernel: true,
            ..Default::default()
        };
        // No password yet: asked for, without running anything.
        match mount(&server, None, &options).unwrap() {
            MountResult::Authentication(auth) => assert_eq!(auth.username, "bob"),
            MountResult::Mounted(_) => panic!("mounted without a password"),
        }
        assert!(read("args").is_empty());

        let credentials = Credentials {
            username: "bob".into(),
            password: "s3cret pw".into(),
            ..Default::default()
        };
        code("0");
        let MountResult::Mounted(path) =
            mount(&server, Some(credentials.clone()), &options).unwrap()
        else {
            panic!("not mounted");
        };
        let user = std::env::var("USER").unwrap_or_default();
        assert_eq!(
            path,
            Path::new("/run/media")
                .join(&user)
                .join("net/media on 127.0.0.1:4455/Films")
        );
        assert_eq!(
            read("args").lines().collect::<Vec<_>>(),
            [
                HELPER,
                "mount",
                "cifs",
                "//127.0.0.1/media",
                "media on 127.0.0.1:4455",
                "rw,vers=default,seal,mfsymlinks,port=4455",
            ]
        );
        assert!(!read("args").contains("s3cret"));
        assert_eq!(read("stdin"), "username=bob\npassword=s3cret pw\ndomain=\n");

        // Turned down by the server: asked again, keeping the name.
        code("13");
        match mount(&server, Some(credentials.clone()), &options).unwrap() {
            MountResult::Authentication(auth) => assert!(auth.failed && auth.username == "bob"),
            MountResult::Mounted(_) => panic!("mounted after a refusal"),
        }
        // The administrator password wasn't given.
        code("126");
        let error = mount(&server, Some(credentials), &options).err().unwrap();
        assert!(
            error.to_string().contains("administrator password"),
            "{error}"
        );

        // NFS needs no password; nothing goes on stdin.
        code("0");
        let nfs = Server::parse("nfs://freya/mnt/raid6/temp").unwrap();
        assert!(matches!(
            mount(&nfs, None, &Default::default()).unwrap(),
            MountResult::Mounted(_)
        ));
        assert_eq!(
            read("args").lines().skip(1).collect::<Vec<_>>(),
            [
                "mount",
                "nfs",
                "freya:/mnt/raid6/temp",
                "temp on freya",
                "rw,soft,timeo=100,retrans=2"
            ]
        );
        assert_eq!(read("stdin"), "");
        *client::PKEXEC.lock().unwrap() = None;
    }

    fn me() -> Caller {
        Caller {
            uid: 1000,
            gid: 1000,
            name: "me".into(),
        }
    }

    fn smb(options: &[&str]) -> Request {
        Request {
            fs: Fs::Cifs,
            source: "//nas/media".into(),
            name: "media on nas".into(),
            options: options.iter().map(|o| o.to_string()).collect(),
        }
    }

    // Its paths are not Windows'.
    #[cfg(unix)]
    #[test]
    fn a_cifs_mount_is_the_callers_under_their_folder_and_never_suid() {
        let plan = smb(&["rw", "vers=3", "seal", "mfsymlinks"])
            .check(&me())
            .unwrap();
        assert_eq!(plan.target, Path::new("/run/media/me/net/media on nas"));
        assert_eq!(
            plan.options,
            [
                "rw",
                "vers=3",
                "seal",
                "mfsymlinks",
                "nosuid",
                "nodev",
                "uid=1000",
                "gid=1000"
            ]
        );
        let args = plan.mount_args(Some(Path::new("/run/xxplorer-mount/c")));
        assert_eq!(
            args,
            [
                "--no-canonicalize",
                "-t",
                "cifs",
                "-o",
                "rw,vers=3,seal,mfsymlinks,nosuid,nodev,uid=1000,gid=1000,credentials=/run/xxplorer-mount/c",
                "//nas/media",
                "/run/media/me/net/media on nas",
            ]
            .map(OsString::from)
        );
    }

    #[test]
    fn options_off_the_list_are_refused() {
        for bad in [
            "suid",
            "dev",
            "exec,suid",
            "credentials=/etc/shadow",
            "username=root",
            "password=x",
            "uid=0",
            "gid=0",
            "vers=1.0",
            "file_mode=4755",
            "port=0",
            "port=70000",
            "x-systemd.automount",
            "nfsvers=4.2",
        ] {
            assert!(smb(&[bad]).check(&me()).is_err(), "{bad}");
        }
        // The caller's own uid is fine, and is set once.
        let plan = smb(&["uid=1000"]).check(&me()).unwrap();
        assert_eq!(
            plan.options
                .iter()
                .filter(|o| o.starts_with("uid="))
                .count(),
            1
        );
        assert!(smb(&["ro", "rw"]).check(&me()).is_err());
        assert!(smb(&["soft", "hard"]).check(&me()).is_err());
    }

    #[test]
    fn nfs_takes_its_own_options_and_no_owner() {
        let nfs = Request {
            fs: Fs::Nfs,
            source: "freya:/mnt/raid6/temp".into(),
            name: "temp on freya".into(),
            options: ["nfsvers=4.2", "soft", "timeo=100", "retrans=2"]
                .map(String::from)
                .to_vec(),
        };
        let plan = nfs.check(&me()).unwrap();
        assert_eq!(
            plan.options,
            [
                "nfsvers=4.2",
                "soft",
                "timeo=100",
                "retrans=2",
                "nosuid",
                "nodev"
            ]
        );
        for bad in ["seal", "uid=1000", "vers=3.1.1", "sec=ntlmssp", "timeo=0"] {
            let mut request = nfs.clone();
            request.options = vec![bad.into()];
            assert!(request.check(&me()).is_err(), "{bad}");
        }
        let mut v6 = nfs.clone();
        v6.source = "[fd00::1]:/export".into();
        assert!(v6.check(&me()).is_ok());
    }

    #[test]
    fn sources_names_and_callers_are_plain() {
        let with = |fs, source: &str, name: &str| Request {
            fs,
            source: source.into(),
            name: name.into(),
            options: Vec::new(),
        };
        for (fs, source) in [
            (Fs::Cifs, "nas/media"),
            (Fs::Cifs, "//nas"),
            (Fs::Cifs, "//nas/"),
            (Fs::Cifs, "//-o/x"),
            (Fs::Cifs, "//nas/../etc"),
            (Fs::Cifs, "//nas/a\nb"),
            (Fs::Nfs, "freya/mnt"),
            (Fs::Nfs, "freya:relative"),
            (Fs::Nfs, "freya:/mnt/../etc"),
            (Fs::Nfs, "[nothost]:/x"),
        ] {
            assert!(with(fs, source, "x").check(&me()).is_err(), "{source}");
        }
        for name in ["", ".", "..", "a/b", "../x", "tab\there"] {
            assert!(
                with(Fs::Cifs, "//nas/media", name).check(&me()).is_err(),
                "{name:?}"
            );
        }
        assert!(
            with(Fs::Cifs, "//nas/media/Films 2026", "Films")
                .check(&me())
                .is_ok()
        );
        let nobody = Caller {
            name: "..".into(),
            ..me()
        };
        assert!(smb(&[]).check(&nobody).is_err());
    }

    #[test]
    fn the_command_line_and_credentials_round_trip() {
        let request = smb(&["vers=3", "seal"]);
        let args: Vec<String> = request
            .helper_args()
            .into_iter()
            .map(|a| a.into_string().unwrap())
            .collect();
        assert_eq!(parse_args(&args), Ok(Command::Mount(request)));
        assert_eq!(
            parse_args(&["unmount".into(), "media on nas".into()]),
            Ok(Command::Unmount("media on nas".into()))
        );
        assert!(parse_args(&["unmount".into(), "../../etc".into()]).is_err());
        assert!(
            parse_args(&[
                "mount".into(),
                "ext4".into(),
                "/dev/sda".into(),
                "x".into(),
                "".into()
            ])
            .is_err()
        );
        assert!(parse_args(&[]).is_err());

        let secret = Secret {
            username: "bob".into(),
            password: "p=ss word".into(),
            domain: "WORKGROUP".into(),
        };
        assert_eq!(Secret::decode(&secret.encode()), Ok(secret.clone()));
        assert_eq!(
            secret.file_text(),
            "username=bob\npassword=p=ss word\ndomain=WORKGROUP\n"
        );
        // Nothing smuggles in a line of its own.
        assert!(Secret::decode("username=bob\ncredentials=/etc/shadow\n").is_err());
        assert!(Secret::decode("password=a\rb\n").is_err());
    }

    #[test]
    fn names_and_options_for_a_server() {
        assert_eq!(mount_name("nas", "media", None), "media on nas");
        assert_eq!(
            mount_name("freya", "/mnt/raid6/temp/", None),
            "temp on freya"
        );
        assert_eq!(
            mount_name("127.0.0.1", "private", Some(4455)),
            "private on 127.0.0.1:4455"
        );
        assert!(is_helper_mount(
            Path::new("/run/media/me/net/media on nas"),
            "me"
        ));
        assert!(!is_helper_mount(Path::new("/run/media/me/net"), "me"));
        assert!(!is_helper_mount(Path::new("/run/media/me/stick"), "me"));
        assert!(!is_helper_mount(Path::new("/run/media/you/net/x"), "me"));

        let chosen = xx_core::servers::ServerOptions {
            smb_encrypt: true,
            ..Default::default()
        };
        assert_eq!(
            options_for(Fs::Cifs, &chosen, Some(4455), false),
            ["rw", "vers=default", "seal", "mfsymlinks", "port=4455"]
        );
        assert_eq!(
            options_for(Fs::Nfs, &Default::default(), None, false),
            ["rw", "soft", "timeo=100", "retrans=2"]
        );
        // What xxplorer asks for always passes the helper.
        for fs in [Fs::Cifs, Fs::Nfs] {
            let all = xx_core::servers::ServerOptions {
                read_only: true,
                smb_min: Some(xx_core::servers::SmbMin::Smb311),
                smb_encrypt: true,
                nfs_version: Some(xx_core::servers::NfsVersion::V4_1),
                soft: Some(true),
                timeout_s: Some(30),
                kernel: true,
            };
            let request = Request {
                fs,
                source: if fs.is_smb() {
                    "//nas/media"
                } else {
                    "nas:/srv"
                }
                .into(),
                name: "x".into(),
                options: options_for(fs, &all, Some(2049), fs.is_smb()),
            };
            assert!(request.check(&me()).is_ok(), "{:?}", request.options);
        }
    }
}
