//! Connect to Server's recent servers (share backlog N3): the last [`LIMIT`] addresses that
//! mounted, newest first, in `$XDG_STATE_HOME/xxplorer/servers`, one address per line. An
//! address that carries a password is never written; callers pass the password-free form.
//!
//! Favourite servers aren't kept here: they are the network places in `user-places.xbel`, so
//! Dolphin and xxplorer show the same list.

#[cfg(unix)]
use std::{
    io::{self, Write},
    path::{Path, PathBuf},
};

#[cfg(windows)]
#[path = "servers_windows.rs"]
mod windows;
#[cfg(windows)]
pub use windows::{RecentServers, RememberedServer};

/// How many recent servers are kept (Finder keeps ten as well).
pub const LIMIT: usize = 10;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[cfg(unix)]
pub struct RecentServers {
    file: PathBuf,
    addresses: Vec<String>,
}

#[cfg(unix)]
impl RecentServers {
    /// Read `file`; a missing or unreadable file is an empty list.
    pub fn load(file: PathBuf) -> Self {
        let addresses = std::fs::read_to_string(&file)
            .map(|text| {
                let mut seen = Vec::<String>::new();
                for line in text.lines().map(str::trim) {
                    if !line.is_empty()
                        && !has_password(line)
                        && !seen.iter().any(|known| known == line)
                    {
                        seen.push(line.to_owned());
                    }
                }
                seen.truncate(LIMIT);
                seen
            })
            .unwrap_or_default();
        Self { file, addresses }
    }

    /// Newest first.
    pub fn addresses(&self) -> Vec<&str> {
        self.addresses.iter().map(String::as_str).collect()
    }

    /// Put `address` first (moving it up if it was already there) and drop the oldest beyond
    /// [`LIMIT`]. Returns false, changing nothing, for an empty address or one with a password.
    pub fn record_address(&mut self, address: &str) -> bool {
        let address = address.trim();
        if address.is_empty() || has_password(address) {
            return false;
        }
        self.addresses.retain(|known| known != address);
        self.addresses.insert(0, address.to_owned());
        self.addresses.truncate(LIMIT);
        true
    }

    /// Clear Recent.
    pub fn clear(&mut self) {
        self.addresses.clear();
    }

    /// Write the list (atomically, private to the user).
    pub fn save(&self) -> io::Result<()> {
        let dir = self
            .file
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        for address in &self.addresses {
            writeln!(temp, "{address}")?;
        }
        temp.as_file().sync_all()?;
        temp.persist(&self.file).map_err(|e| e.error)?;
        Ok(())
    }
}

/// `$XDG_STATE_HOME/xxplorer/servers`.
pub fn default_file() -> std::path::PathBuf {
    crate::paths::state_home()
        .join("xxplorer")
        .join(if cfg!(windows) {
            "servers.windows-v1.toml"
        } else {
            "servers"
        })
}

/// Whether an address names a password (`scheme://user:secret@host`). Such an address is never
/// remembered.
pub fn has_password(address: &str) -> bool {
    let Some((_, rest)) = address.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    authority
        .rsplit_once('@')
        .is_some_and(|(userinfo, _)| userinfo.contains(':'))
}

/// Whether a server row matches what is typed in the address field: every word of `query`
/// appears, ignoring case, in its title or its address. An empty query matches everything.
pub fn matches(query: &str, title: &str, address: &str) -> bool {
    let title = title.to_lowercase();
    let address = address.to_lowercase();
    query
        .split_whitespace()
        .map(str::to_lowercase)
        .all(|word| title.contains(&word) || address.contains(&word))
}

/// Move a highlight through `count` rows: `step` is +1 (Down) or −1 (Up). With nothing
/// highlighted, Down picks the first row and Up the last; moving past either end clears the
/// highlight, giving the typed address back to Enter.
pub fn step_highlight(current: Option<usize>, count: usize, step: isize) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match (current, step.signum()) {
        (None, 1) => Some(0),
        (None, -1) => Some(count - 1),
        (Some(i), 1) => (i + 1 < count).then_some(i + 1),
        (Some(i), -1) => i.checked_sub(1),
        (current, _) => current.filter(|&i| i < count),
    }
}

/// A favourite server's own options (share backlog N17), kept in its bookmark in
/// `user-places.xbel`, in a metadata block of xxplorer's that Dolphin keeps
/// (`spikes/places-metadata/RESULTS.md`). xxplorer honours Read only on any mount; the rest are
/// mount options for the kernel client ([`ServerOptions::kernel_options`]), which GVfs has no
/// way to take.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ServerOptions {
    /// xxplorer changes nothing on the share: copies off it only.
    pub read_only: bool,
    /// The oldest SMB dialect to accept.
    pub smb_min: Option<SmbMin>,
    /// Refuse an SMB connection the server won't encrypt.
    pub smb_encrypt: bool,
    pub nfs_version: Option<NfsVersion>,
    /// Soft (calls fail after the timeout) or hard (calls wait for the server); the client's
    /// own choice when `None`.
    pub soft: Option<bool>,
    /// How long an NFS call waits for an answer before it's sent again, in seconds (1 to 600).
    pub timeout_s: Option<u32>,
    /// Mount with the kernel client through xxplorer's mount helper (N16) instead of GVfs.
    pub kernel: bool,
}

/// The oldest SMB dialect a connection accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SmbMin {
    /// SMB 3.0 or later.
    Smb3,
    /// SMB 3.1.1 only.
    Smb311,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NfsVersion {
    V3,
    V4,
    V4_1,
    V4_2,
}

impl SmbMin {
    pub fn key(self) -> &'static str {
        match self {
            Self::Smb3 => "3.0",
            Self::Smb311 => "3.1.1",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        [Self::Smb3, Self::Smb311]
            .into_iter()
            .find(|v| v.key() == key.trim())
    }
}

impl NfsVersion {
    pub const ALL: [Self; 4] = [Self::V3, Self::V4, Self::V4_1, Self::V4_2];

    pub fn key(self) -> &'static str {
        match self {
            Self::V3 => "3",
            Self::V4 => "4",
            Self::V4_1 => "4.1",
            Self::V4_2 => "4.2",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.key() == key.trim())
    }
}

impl ServerOptions {
    /// Whether these are the defaults, which aren't written.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// The `(element, value)` pairs written in the bookmark's xxplorer metadata.
    pub fn to_fields(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if self.read_only {
            out.push(("ReadOnly", "true".to_owned()));
        }
        if let Some(min) = self.smb_min {
            out.push(("SmbMinVersion", min.key().to_owned()));
        }
        if self.smb_encrypt {
            out.push(("SmbEncrypt", "true".to_owned()));
        }
        if let Some(version) = self.nfs_version {
            out.push(("NfsVersion", version.key().to_owned()));
        }
        if let Some(soft) = self.soft {
            out.push(("Mount", if soft { "soft" } else { "hard" }.to_owned()));
        }
        if let Some(timeout) = self.timeout_s {
            out.push(("Timeout", timeout.to_string()));
        }
        if self.kernel {
            out.push(("KernelClient", "true".to_owned()));
        }
        out
    }

    /// Take one element of the metadata block; unknown ones and bad values are ignored.
    pub fn set_field(&mut self, name: &str, value: &str) {
        let value = value.trim();
        match name {
            "ReadOnly" => self.read_only = value == "true",
            "SmbMinVersion" => self.smb_min = SmbMin::from_key(value),
            "SmbEncrypt" => self.smb_encrypt = value == "true",
            "NfsVersion" => self.nfs_version = NfsVersion::from_key(value),
            "Mount" => {
                self.soft = match value {
                    "soft" => Some(true),
                    "hard" => Some(false),
                    _ => None,
                }
            }
            "Timeout" => self.timeout_s = value.parse().ok().filter(|t| (1..=600).contains(t)),
            "KernelClient" => self.kernel = value == "true",
            _ => {}
        }
    }

    /// The `-o` options for mounting `scheme` (`smb` or `nfs`) with the kernel client
    /// (`mount.cifs`, `mount.nfs`), for the mount helper (N16). Empty for other schemes.
    pub fn kernel_options(&self, scheme: &str) -> Vec<String> {
        let mut out = Vec::new();
        let ro = if self.read_only { "ro" } else { "rw" };
        match scheme {
            "smb" => {
                out.push(ro.to_owned());
                // cifs has no "at least": `vers=3` takes 3.0 or later; 3.1.1 is the newest.
                out.push(
                    match self.smb_min {
                        None => "vers=default",
                        Some(SmbMin::Smb3) => "vers=3",
                        Some(SmbMin::Smb311) => "vers=3.1.1",
                    }
                    .to_owned(),
                );
                if self.smb_encrypt {
                    out.push("seal".to_owned());
                }
                if let Some(soft) = self.soft {
                    out.push(if soft { "soft" } else { "hard" }.to_owned());
                }
            }
            "nfs" => {
                out.push(ro.to_owned());
                if let Some(version) = self.nfs_version {
                    out.push(format!("nfsvers={}", version.key()));
                }
                if let Some(soft) = self.soft {
                    out.push(if soft { "soft" } else { "hard" }.to_owned());
                }
                // `timeo` counts tenths of a second.
                if let Some(timeout) = self.timeout_s {
                    out.push(format!("timeo={}", timeout.saturating_mul(10)));
                }
            }
            _ => {}
        }
        out
    }
}

/// An address as a share is known by: scheme, host (lower case) and port, then the path
/// without a trailing `/`; the user is left out, as options are the share's, whoever signs in.
fn share_key(address: &str) -> Option<(String, String)> {
    let (scheme, rest) = address.trim().split_once("://")?;
    let (authority, path) = match rest.find('/') {
        Some(at) => rest.split_at(at),
        None => (rest, ""),
    };
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if host.is_empty() {
        return None;
    }
    let server = format!(
        "{}://{}",
        scheme.to_ascii_lowercase(),
        host.to_ascii_lowercase()
    );
    Some((server, path.trim_end_matches('/').to_owned()))
}

/// Whether a mounted share's address and a favourite's are the same share: the same server,
/// and one path holds the other. A favourite is often a folder inside the share
/// (`smb://nas/media/Films` on `smb://nas/media`), and GVfs may mount an NFS export above the
/// folder typed.
pub fn same_share(mounted: &str, favourite: &str) -> bool {
    let (Some((server_a, path_a)), Some((server_b, path_b))) =
        (share_key(mounted), share_key(favourite))
    else {
        return false;
    };
    let within = |inner: &str, outer: &str| {
        inner == outer
            || inner
                .strip_prefix(outer)
                .is_some_and(|r| r.starts_with('/'))
    };
    server_a == server_b && (within(&path_a, &path_b) || within(&path_b, &path_a))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn newest_first_without_duplicates_and_at_most_ten() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("xxplorer/servers");
        let mut recent = RecentServers::load(file.clone());
        assert!(recent.addresses().is_empty());
        for i in 0..12 {
            assert!(recent.record_address(&format!("smb://nas/share{i}")));
        }
        assert_eq!(recent.addresses().len(), LIMIT);
        assert_eq!(recent.addresses()[0], "smb://nas/share11");
        assert_eq!(recent.addresses()[9], "smb://nas/share2");
        // Mounting one again moves it up rather than adding it twice.
        recent.record_address("smb://nas/share5");
        assert_eq!(recent.addresses()[0], "smb://nas/share5");
        assert_eq!(recent.addresses().len(), LIMIT);
        recent.save().unwrap();
        assert_eq!(RecentServers::load(file.clone()), recent);
        recent.clear();
        recent.save().unwrap();
        assert!(RecentServers::load(file).addresses().is_empty());
    }

    #[test]
    fn passwords_are_never_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("servers");
        let mut recent = RecentServers::load(file.clone());
        assert!(!recent.record_address("smb://user:secret@nas/media"));
        assert!(!recent.record_address("  "));
        assert!(recent.record_address("smb://WORKGROUP%3Buser@nas/media"));
        assert!(recent.record_address("sftp://user@[::1]:2222/home"));
        recent.save().unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            text,
            "sftp://user@[::1]:2222/home\nsmb://WORKGROUP%3Buser@nas/media\n"
        );
        // A hand-edited line with a password is dropped on reading.
        std::fs::write(&file, "smb://u:pw@nas/x\nsmb://nas/y\nsmb://nas/y\n").unwrap();
        assert_eq!(RecentServers::load(file).addresses(), ["smb://nas/y"]);
    }

    #[test]
    fn a_password_is_spotted_only_in_the_userinfo() {
        assert!(has_password("smb://u:p@nas/share"));
        assert!(has_password("sftp://u:p@[::1]:22/"));
        assert!(!has_password("smb://u@nas:445/share"));
        assert!(!has_password("smb://[fe80::1]:445/a:b@c"));
        assert!(!has_password("nas/share"));
    }

    #[test]
    fn typing_filters_by_title_or_address() {
        assert!(matches("", "media on nas", "smb://nas/media"));
        assert!(matches("NAS", "media on nas", "smb://nas/media"));
        assert!(matches("med smb", "media on nas", "smb://nas/media"));
        assert!(matches("sftp", "mars", "sftp://mars/home"));
        assert!(!matches("freya", "media on nas", "smb://nas/media"));
    }

    #[test]
    fn the_highlight_walks_the_rows_and_off_either_end() {
        assert_eq!(step_highlight(None, 0, 1), None);
        assert_eq!(step_highlight(None, 3, 1), Some(0));
        assert_eq!(step_highlight(None, 3, -1), Some(2));
        assert_eq!(step_highlight(Some(0), 3, 1), Some(1));
        assert_eq!(step_highlight(Some(2), 3, 1), None);
        assert_eq!(step_highlight(Some(0), 3, -1), None);
        // The list shrank under the highlight (typing filtered it).
        assert_eq!(step_highlight(Some(5), 3, 0), None);
    }

    #[test]
    fn server_options_round_trip_their_fields() {
        let all = ServerOptions {
            read_only: true,
            smb_min: Some(SmbMin::Smb311),
            smb_encrypt: true,
            nfs_version: Some(NfsVersion::V4_2),
            soft: Some(true),
            timeout_s: Some(30),
            kernel: true,
        };
        let mut back = ServerOptions::default();
        for (name, value) in all.to_fields() {
            back.set_field(name, &value);
        }
        assert_eq!(back, all);
        assert!(ServerOptions::default().to_fields().is_empty());
        assert!(ServerOptions::default().is_default());
        // Bad values and unknown elements leave the default.
        let mut odd = ServerOptions::default();
        odd.set_field("NfsVersion", "5");
        odd.set_field("Mount", "sideways");
        odd.set_field("Timeout", "0");
        odd.set_field("Colour", "blue");
        assert!(odd.is_default());
    }

    #[test]
    fn kernel_options_for_cifs_and_nfs() {
        let defaults = ServerOptions::default();
        assert_eq!(defaults.kernel_options("smb"), ["rw", "vers=default"]);
        assert_eq!(defaults.kernel_options("nfs"), ["rw"]);
        assert!(defaults.kernel_options("sftp").is_empty());
        let smb = ServerOptions {
            read_only: true,
            smb_min: Some(SmbMin::Smb3),
            smb_encrypt: true,
            soft: Some(false),
            ..ServerOptions::default()
        };
        assert_eq!(smb.kernel_options("smb"), ["ro", "vers=3", "seal", "hard"]);
        let nfs = ServerOptions {
            nfs_version: Some(NfsVersion::V4_1),
            soft: Some(true),
            timeout_s: Some(15),
            ..ServerOptions::default()
        };
        assert_eq!(
            nfs.kernel_options("nfs"),
            ["rw", "nfsvers=4.1", "soft", "timeo=150"]
        );
    }

    #[test]
    fn a_mount_and_a_favourite_are_one_share_by_server_and_path() {
        assert!(same_share("smb://nas/media", "smb://bob@NAS/media/Films/"));
        assert!(same_share("smb://nas:445/media", "smb://nas:445/media"));
        assert!(same_share(
            "nfs://freya/mnt/raid6",
            "nfs://freya/mnt/raid6/temp"
        ));
        assert!(same_share("sftp://mars", "sftp://me@mars/home/me"));
        assert!(!same_share("smb://nas/media", "smb://nas/mediaold"));
        assert!(!same_share("smb://nas/media", "smb://nas:4455/media"));
        assert!(!same_share("smb://nas/media", "nfs://nas/media"));
        assert!(!same_share("smb://nas/media", "smb://other/media"));
        assert!(!same_share("not an address", "smb://nas/media"));
    }
}
