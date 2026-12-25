//! Disk images on a Mac (MAC-D2): DMG, ISO, CD masters and sparse images and bundles, attached
//! with `hdiutil` as Finder's DiskImageMounter does. An encrypted image asks for its password
//! in the system's own dialog, which offers to keep it in the Keychain. Where that dialog can't
//! show (measured: over ssh, `hdiutil` fails at once with "Authentication error"), the app asks
//! and the password goes to `hdiutil` over stdin, never as an argument.
//!
//! Making images from a folder (MAC-D7) is here too: compressed, read-only, read/write, sparse
//! bundles and CD/DVD masters, optionally encrypted.
//!
//! Parsing is plain data and tested on every platform; `hdiutil` runs only on a Mac.

use std::path::{Path, PathBuf};

/// What macOS opens as a disk image, by extension (lower case). `.img` too, as Finder does.
pub const EXTENSIONS: [&str; 6] = ["dmg", "iso", "cdr", "img", "sparseimage", "sparsebundle"];

/// What Linux attaches (V9), by extension: raw images, with a filesystem or partitions.
pub const RAW_EXTENSIONS: [&str; 2] = ["iso", "img"];

/// Whether `path` is named like an image [`attach`] can open on Linux.
pub fn is_raw_image(path: &Path) -> bool {
    has_extension(path, &RAW_EXTENSIONS)
}

/// Whether `path` is named like a disk image.
pub fn is_image(path: &Path) -> bool {
    has_extension(path, &EXTENSIONS)
}

fn has_extension(path: &Path, among: &[&str]) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| among.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Why an image didn't attach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachError {
    /// The password dialog was cancelled.
    Cancelled,
    /// It is encrypted and the system didn't ask for the password: ask, then
    /// [`attach_with_password`].
    NeedsPassword,
    Failed(String),
}

impl std::fmt::Display for AttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AttachError::Cancelled => write!(f, "cancelled"),
            AttachError::NeedsPassword => write!(f, "it needs its password"),
            AttachError::Failed(why) => write!(f, "{why}"),
        }
    }
}

/// The folders `hdiutil attach -plist` mounted, in its order.
pub fn mount_points(plist: &[u8]) -> Vec<PathBuf> {
    let Ok(value) = plist::Value::from_reader(std::io::Cursor::new(plist)) else {
        return Vec::new();
    };
    value
        .as_dictionary()
        .and_then(|root| root.get("system-entities"))
        .and_then(plist::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entity| entity.as_dictionary()?.get("mount-point")?.as_string())
        .map(PathBuf::from)
        .collect()
}

/// Whether `hdiutil isencrypted -plist` said yes.
pub fn says_encrypted(plist: &[u8]) -> bool {
    plist::Value::from_reader(std::io::Cursor::new(plist))
        .ok()
        .and_then(|value| value.as_dictionary()?.get("encrypted")?.as_boolean())
        .unwrap_or(false)
}

/// What `hdiutil` said when it failed, as a sentence.
pub fn attach_error(stderr: &str) -> AttachError {
    let line = stderr
        .lines()
        .map(str::trim)
        .rfind(|line| line.starts_with("hdiutil:"))
        .unwrap_or_else(|| stderr.trim());
    let lower = line.to_lowercase();
    if lower.contains("canceled") || lower.contains("cancelled") {
        return AttachError::Cancelled;
    }
    let why = line
        .trim_start_matches("hdiutil:")
        .trim()
        .trim_start_matches("attach failed -")
        .trim_start_matches("attach:")
        .trim();
    let known = match why.to_lowercase().as_str() {
        "image not recognized" | "not recognized" => "macOS doesn't recognise it as a disk image",
        "authentication error" => "The password wasn't accepted",
        "no mountable file systems" => "It has nothing macOS can open",
        "corrupt image" => "The image is damaged",
        _ => "",
    };
    if !known.is_empty() {
        return AttachError::Failed(known.into());
    }
    let mut chars = why.chars();
    AttachError::Failed(match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => "hdiutil failed".into(),
    })
}

/// Attach `image` and mount what is on it, as a double-click in Finder does: an image already
/// attached gives its folders again. The folders it mounted, possibly none.
#[cfg(target_os = "macos")]
pub fn attach(image: &Path) -> Result<Vec<PathBuf>, AttachError> {
    // Not a terminal, so a password is asked for in the system's dialog.
    match hdiutil_attach(image, None) {
        Err(AttachError::Failed(_)) if encrypted(image) => Err(AttachError::NeedsPassword),
        result => result,
    }
}

/// Attach `image` read-only through udisks2 and mount what is on it (V9). An encrypted volume
/// on it is listed under Devices, where it is unlocked.
#[cfg(windows)]
pub fn attach(_: &Path) -> Result<Vec<PathBuf>, AttachError> {
    Err(AttachError::Failed(
        "Disk images can't be opened on Windows yet".into(),
    ))
}

#[cfg(target_os = "linux")]
pub fn attach(image: &Path) -> Result<Vec<PathBuf>, AttachError> {
    let attached = crate::drives::with(None, |udisks| udisks.attach_image(image))
        .map_err(|e| AttachError::Failed(e.message))?;
    match attached.folders {
        none if none.is_empty() => Err(AttachError::NeedsPassword),
        folders => Ok(folders),
    }
}

/// [`attach`] an encrypted image with its password.
#[cfg(target_os = "macos")]
pub fn attach_with_password(image: &Path, password: &str) -> Result<Vec<PathBuf>, AttachError> {
    hdiutil_attach(image, Some(password))
}

#[cfg(target_os = "macos")]
fn encrypted(image: &Path) -> bool {
    std::process::Command::new("/usr/bin/hdiutil")
        .args(["isencrypted", "-plist"])
        .arg(image)
        .stdin(std::process::Stdio::null())
        .output()
        .is_ok_and(|output| says_encrypted(&output.stdout))
}

#[cfg(target_os = "macos")]
fn hdiutil_attach(image: &Path, password: Option<&str>) -> Result<Vec<PathBuf>, AttachError> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let failed = |e: std::io::Error| AttachError::Failed(format!("Couldn't run hdiutil: {e}"));
    let mut command = Command::new("/usr/bin/hdiutil");
    command.args(["attach", "-plist"]);
    if password.is_some() {
        command.arg("-stdinpass");
    }
    let mut child = command
        .arg(image)
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(if password.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(failed)?;
    if let (Some(mut pipe), Some(password)) = (child.stdin.take(), password) {
        // NUL-terminated, as -stdinpass reads it. A refusal shows in the result.
        let _ = pipe.write_all(password.as_bytes());
        let _ = pipe.write_all(b"\0");
    }
    let output = child.wait_with_output().map_err(failed)?;
    if output.status.success() {
        Ok(mount_points(&output.stdout))
    } else {
        Err(attach_error(&String::from_utf8_lossy(&output.stderr)))
    }
}

/// What kind of image to make from a folder (MAC-D7), as Disk Utility offers them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Read-only and compressed (UDZO): the usual DMG for sending.
    Compressed,
    ReadOnly,
    ReadWrite,
    /// A folder of bands that grows as it is filled (UDSB).
    SparseBundle,
    /// A CD/DVD master (UDTO, `.cdr`).
    Master,
}

impl Format {
    pub const ALL: [Format; 5] = [
        Format::Compressed,
        Format::ReadOnly,
        Format::ReadWrite,
        Format::SparseBundle,
        Format::Master,
    ];

    /// `hdiutil create -format`.
    pub fn code(self) -> &'static str {
        match self {
            Format::Compressed => "UDZO",
            Format::ReadOnly => "UDRO",
            Format::ReadWrite => "UDRW",
            Format::SparseBundle => "UDSB",
            Format::Master => "UDTO",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::SparseBundle => "sparsebundle",
            Format::Master => "cdr",
            _ => "dmg",
        }
    }

    pub fn token(self) -> &'static str {
        match self {
            Format::Compressed => "compressed",
            Format::ReadOnly => "read-only",
            Format::ReadWrite => "read-write",
            Format::SparseBundle => "sparse",
            Format::Master => "master",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|format| format.token() == token)
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Compressed => "Compressed",
            Format::ReadOnly => "Read-only",
            Format::ReadWrite => "Read/write",
            Format::SparseBundle => "Sparse bundle",
            Format::Master => "CD/DVD master",
        }
    }
}

/// AES, as `hdiutil create -encryption` takes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encryption {
    Aes128,
    Aes256,
}

impl Encryption {
    fn code(self) -> &'static str {
        match self {
            Encryption::Aes128 => "AES-128",
            Encryption::Aes256 => "AES-256",
        }
    }
}

/// A disk image to make from a folder.
#[derive(Clone, PartialEq, Eq)]
pub struct Create {
    pub folder: PathBuf,
    /// The image, its extension included.
    pub output: PathBuf,
    pub volume_name: String,
    pub format: Format,
    /// Encrypted with this password, given to `hdiutil` over stdin.
    pub encryption: Option<(Encryption, String)>,
}

impl std::fmt::Debug for Create {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Create")
            .field("folder", &self.folder)
            .field("output", &self.output)
            .field("volume_name", &self.volume_name)
            .field("format", &self.format)
            .field("encryption", &self.encryption.as_ref().map(|(e, _)| e))
            .finish()
    }
}

impl Create {
    /// Where `hdiutil` writes first: a hidden name beside the image, renamed when it is done,
    /// so a cancelled or failed run leaves nothing that looks whole.
    pub fn partial(&self) -> PathBuf {
        let name = self
            .output
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let stem = name
            .strip_suffix(&format!(".{}", self.format.extension()))
            .unwrap_or(&name);
        self.output.with_file_name(format!(
            ".{stem}.xxplorer-partial.{}",
            self.format.extension()
        ))
    }

    /// `hdiutil` arguments, the password not among them.
    pub fn args(&self) -> Vec<std::ffi::OsString> {
        let mut args: Vec<std::ffi::OsString> = vec!["create".into(), "-puppetstrings".into()];
        args.extend(["-srcfolder".into(), self.folder.clone().into_os_string()]);
        args.extend(["-volname".into(), self.volume_name.clone().into()]);
        args.extend(["-format".into(), self.format.code().into()]);
        if let Some((encryption, _)) = &self.encryption {
            args.extend(["-encryption".into(), encryption.code().into()]);
            args.push("-stdinpass".into());
        }
        args.push(self.partial().into_os_string());
        args
    }
}

/// The percentage in one line of `hdiutil -puppetstrings` output (`PERCENT:42.5`); -1 is "not
/// known yet".
pub fn percent(line: &str) -> Option<f32> {
    let value: f32 = line.trim().strip_prefix("PERCENT:")?.parse().ok()?;
    (0.0..=100.0).contains(&value).then_some(value)
}

/// Make the image, reporting progress as a percentage. `cancelled` is asked between lines of
/// output; a cancelled or failed run leaves no file behind.
#[cfg(target_os = "macos")]
pub fn create(
    request: &Create,
    progress: &mut dyn FnMut(f32),
    cancelled: &dyn Fn() -> bool,
) -> anyhow::Result<bool> {
    use std::io::{BufRead, Write};
    use std::process::{Command, Stdio};
    if std::fs::symlink_metadata(&request.output).is_ok() {
        anyhow::bail!(
            "“{}” already exists",
            request
                .output
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        );
    }
    let partial = request.partial();
    let remove_partial = || {
        let _ = std::fs::remove_file(&partial);
        let _ = std::fs::remove_dir_all(&partial);
    };
    remove_partial();
    let mut child = Command::new("/usr/bin/hdiutil")
        .args(request.args())
        .env("LC_ALL", "en_US.UTF-8")
        .stdin(if request.encryption.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| anyhow::anyhow!("Couldn't run hdiutil: {e}"))?;
    if let (Some(mut pipe), Some((_, password))) = (child.stdin.take(), &request.encryption) {
        let _ = pipe.write_all(password.as_bytes());
        let _ = pipe.write_all(b"\0");
    }
    let stderr = child.stderr.take();
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut pipe) = stderr {
            let _ = std::io::Read::read_to_string(&mut pipe, &mut text);
        }
        text
    });
    let mut stopped = false;
    if let Some(stdout) = child.stdout.take() {
        for line in std::io::BufReader::new(stdout).lines() {
            if cancelled() {
                let _ = child.kill();
                stopped = true;
                break;
            }
            if let Some(value) = line.as_deref().ok().and_then(percent) {
                progress(value);
            }
        }
    }
    let status = child.wait()?;
    let said = errors.join().unwrap_or_default();
    if stopped || cancelled() {
        remove_partial();
        return Ok(false);
    }
    if !status.success() {
        remove_partial();
        let why = said
            .lines()
            .map(str::trim)
            .rfind(|line| line.starts_with("hdiutil:"))
            .unwrap_or("hdiutil failed")
            .trim_start_matches("hdiutil:")
            .trim()
            .trim_start_matches("create failed -")
            .trim()
            .to_owned();
        anyhow::bail!("{why}");
    }
    if let Err(error) = std::fs::rename(&partial, &request.output) {
        remove_partial();
        return Err(error.into());
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_by_name() {
        for name in [
            "a.dmg",
            "B.ISO",
            "c.sparsebundle",
            "d.sparseimage",
            "e.cdr",
            "pi.img",
        ] {
            assert!(is_image(Path::new(name)), "{name}");
        }
        for name in ["a.dmg.part", "iso", "a.zip", "a.toast2"] {
            assert!(!is_image(Path::new(name)), "{name}");
        }
    }

    // Its paths are not Windows'.
    #[cfg(unix)]
    #[test]
    fn new_images_are_written_aside_then_named() {
        let request = Create {
            folder: "/Users/me/Photos 2026".into(),
            output: "/Users/me/Photos 2026.dmg".into(),
            volume_name: "Photos 2026".into(),
            format: Format::Compressed,
            encryption: Some((Encryption::Aes256, "secret".into())),
        };
        assert_eq!(
            request.partial(),
            PathBuf::from("/Users/me/.Photos 2026.xxplorer-partial.dmg")
        );
        let args: Vec<String> = request
            .args()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args.join("|"),
            "create|-puppetstrings|-srcfolder|/Users/me/Photos 2026|-volname|Photos 2026|\
             -format|UDZO|-encryption|AES-256|-stdinpass|/Users/me/.Photos 2026.xxplorer-partial.dmg"
        );
        assert!(!format!("{request:?}").contains("secret"));
        let sparse = Create {
            output: "/x/Box.sparsebundle".into(),
            format: Format::SparseBundle,
            encryption: None,
            ..request
        };
        assert_eq!(
            sparse.partial(),
            PathBuf::from("/x/.Box.xxplorer-partial.sparsebundle")
        );
        assert!(!sparse.args().iter().any(|arg| arg == "-stdinpass"));
        assert_eq!(percent("PERCENT:42.5"), Some(42.5));
        assert_eq!(percent("PERCENT:-1.000000"), None);
        assert_eq!(percent("Preparing imaging engine…"), None);
        for format in Format::ALL {
            assert_eq!(Format::from_token(format.token()), Some(format));
        }
    }

    #[test]
    fn attach_output_and_errors() {
        let plist = br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>system-entities</key><array>
<dict><key>dev-entry</key><string>/dev/disk10</string></dict>
<dict><key>dev-entry</key><string>/dev/disk13s1</string>
<key>mount-point</key><string>/Volumes/D2 Test</string></dict>
<dict><key>mount-point</key><string>/Volumes/Second</string></dict>
</array></dict></plist>"#;
        assert_eq!(
            mount_points(plist),
            [PathBuf::from("/Volumes/D2 Test"), "/Volumes/Second".into()]
        );
        assert!(mount_points(b"not a plist").is_empty());
        let encrypted = br#"<plist version="1.0"><dict><key>blocksize</key><integer>512</integer>
<key>encrypted</key><true/></dict></plist>"#;
        assert!(says_encrypted(encrypted));
        assert!(!says_encrypted(
            b"<plist><dict><key>encrypted</key><false/></dict></plist>"
        ));
        assert!(!says_encrypted(b""));
        assert_eq!(
            attach_error("hdiutil: attach canceled\n"),
            AttachError::Cancelled
        );
        assert_eq!(
            attach_error("hdiutil: attach failed - image not recognized\n"),
            AttachError::Failed("macOS doesn't recognise it as a disk image".into())
        );
        assert_eq!(
            attach_error("hdiutil: attach failed - Authentication error"),
            AttachError::Failed("The password wasn't accepted".into())
        );
        assert_eq!(
            attach_error("hdiutil: attach failed - No such file or directory"),
            AttachError::Failed("No such file or directory".into())
        );
    }

    /// `cargo test -p xx-sys --lib images -- --ignored` on a Mac.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "attaches a disk image"]
    fn a_real_image_attaches_twice_and_ejects() {
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("src");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("a.txt"), "hi").unwrap();
        let image = dir.path().join("t.dmg");
        let made = Command::new("/usr/bin/hdiutil")
            .args([
                "create",
                "-quiet",
                "-format",
                "UDZO",
                "-volname",
                "XX Image Test",
            ])
            .arg("-srcfolder")
            .arg(&source)
            .arg(&image)
            .status()
            .unwrap();
        assert!(made.success());
        let folders = attach(&image).unwrap();
        let eject = || {
            let _ = Command::new("/usr/sbin/diskutil")
                .args(["eject", "/Volumes/XX Image Test"])
                .output();
        };
        let again = attach(&image);
        eject();
        assert_eq!(folders, [PathBuf::from("/Volumes/XX Image Test")]);
        assert_eq!(
            again.unwrap(),
            folders,
            "an attached image gives its folders again"
        );
        // Encrypted: asked for here (no dialog over ssh), then the password over stdin.
        let locked = dir.path().join("locked.dmg");
        let mut create = Command::new("/usr/bin/hdiutil")
            .args([
                "create",
                "-quiet",
                "-size",
                "10m",
                "-fs",
                "APFS",
                "-encryption",
                "AES-256",
            ])
            .args(["-stdinpass", "-volname", "XX Locked Test"])
            .arg(&locked)
            .stdin(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        std::io::Write::write_all(&mut create.stdin.take().unwrap(), b"open sesame\0").unwrap();
        assert!(create.wait().unwrap().success());
        if std::env::var_os("SSH_CONNECTION").is_some() {
            assert_eq!(attach(&locked), Err(AttachError::NeedsPassword));
        }
        assert_eq!(
            attach_with_password(&locked, "wrong"),
            Err(AttachError::Failed("The password wasn't accepted".into()))
        );
        let opened = attach_with_password(&locked, "open sesame");
        let _ = Command::new("/usr/sbin/diskutil")
            .args(["eject", "/Volumes/XX Locked Test"])
            .output();
        assert_eq!(opened.unwrap(), [PathBuf::from("/Volumes/XX Locked Test")]);
        let junk = dir.path().join("junk.dmg");
        std::fs::write(&junk, "not an image").unwrap();
        assert!(
            matches!(attach(&junk), Err(AttachError::Failed(_))),
            "{:?}",
            attach(&junk)
        );
    }

    /// MAC-D7 on a Mac: each kind is made, opens, and holds the folder; an encrypted one needs
    /// its password; a cancelled one leaves nothing.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "makes and attaches disk images"]
    fn images_are_made_from_a_folder() {
        use std::process::Command;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Holiday");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("note.txt"), "sun").unwrap();
        let eject = |name: &str| {
            let _ = Command::new("/usr/sbin/diskutil")
                .args(["eject", &format!("/Volumes/{name}")])
                .output();
        };
        for format in Format::ALL {
            let name = format!("XX Make {}", format.token());
            let request = Create {
                folder: folder.clone(),
                output: dir.path().join(format!("{name}.{}", format.extension())),
                volume_name: name.clone(),
                format,
                encryption: (format == Format::Compressed)
                    .then(|| (Encryption::Aes256, "pass word".into())),
            };
            let mut seen = Vec::new();
            let made = create(&request, &mut |p| seen.push(p), &|| false).unwrap();
            assert!(made && request.output.exists() && !request.partial().exists());
            assert!(!seen.is_empty(), "{format:?}: progress");
            let opened = match &request.encryption {
                Some((_, password)) => {
                    assert_eq!(attach(&request.output), Err(AttachError::NeedsPassword));
                    attach_with_password(&request.output, password)
                }
                None => attach(&request.output),
            };
            let text = std::fs::read_to_string(format!("/Volumes/{name}/note.txt"));
            eject(&name);
            assert_eq!(opened.unwrap(), [PathBuf::from(format!("/Volumes/{name}"))]);
            assert_eq!(text.unwrap(), "sun", "{format:?}");
            // It exists now: refused, and the existing one stays.
            assert!(create(&request, &mut |_| {}, &|| false).is_err());
            assert!(request.output.exists());
        }
        let cancelled = Create {
            folder: folder.clone(),
            output: dir.path().join("Cancelled.dmg"),
            volume_name: "Cancelled".into(),
            format: Format::Compressed,
            encryption: None,
        };
        assert!(!create(&cancelled, &mut |_| {}, &|| true).unwrap());
        assert!(!cancelled.output.exists() && !cancelled.partial().exists());
    }
}
