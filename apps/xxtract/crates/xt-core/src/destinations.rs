//! Local extraction destinations. Call these functions off the UI thread.

use std::{
    env,
    ffi::OsStr,
    fs, io,
    path::{Component, Path, PathBuf},
};

#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStringExt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Space {
    pub free: u64,
    pub total: u64,
}

pub struct DestinationRoot {
    pub path: PathBuf,
    pub space: Option<Space>,
}

#[cfg(unix)]
fn filesystem_space(path: &Path) -> io::Result<Space> {
    let stats = rustix::fs::statvfs(path)?;
    Ok(Space {
        free: stats.f_bavail.saturating_mul(stats.f_frsize),
        total: stats.f_blocks.saturating_mul(stats.f_frsize),
    })
}

#[cfg(windows)]
fn filesystem_space(path: &Path) -> io::Result<Space> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let path = crate::filesystem::wide_path(path)?;
    let mut free = 0;
    let mut total = 0;
    // SAFETY: path is nul-terminated and both output pointers are valid.
    let status =
        unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
    if status == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Space { free, total })
}

pub fn space_for(path: &Path) -> Option<Space> {
    for parent in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        match filesystem_space(parent) {
            Ok(space) => return Some(space),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(_) => return None,
        }
    }
    None
}

pub fn children(parent: &Path) -> io::Result<Vec<PathBuf>> {
    let mut directories = fs::read_dir(parent)?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect::<Vec<_>>();
    directories.sort_unstable_by(|a, b| {
        crate::browse::natural(
            &a.file_name().unwrap_or_default().to_string_lossy(),
            &b.file_name().unwrap_or_default().to_string_lossy(),
        )
    });
    Ok(directories)
}

pub fn local_roots() -> Vec<DestinationRoot> {
    roots()
        .into_iter()
        .map(|path| DestinationRoot {
            space: filesystem_space(&path).ok(),
            path,
        })
        .collect()
}

#[cfg(unix)]
fn roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
    {
        roots.push(home);
    }
    if roots.first().is_none_or(|home| home != Path::new("/")) {
        roots.push(PathBuf::from("/"));
    }
    // Volumes other than the startup disk, which is a link to `/` here.
    #[cfg(target_os = "macos")]
    roots.extend(children(Path::new("/Volumes")).unwrap_or_default());
    #[cfg(target_os = "linux")]
    if let Ok(mounts) = fs::read("/proc/self/mountinfo") {
        for mount in mounts.split(|byte| *byte == b'\n') {
            if let Some(path) = mount.split(|byte| *byte == b' ').nth(4) {
                let path = PathBuf::from(std::ffi::OsString::from_vec(unescape_mount(path)));
                if ["/mnt", "/media", "/run/media"]
                    .iter()
                    .any(|root| path.starts_with(root))
                    && !roots.contains(&path)
                {
                    roots.push(path);
                }
            }
        }
    }
    roots
}

#[cfg(windows)]
fn roots() -> Vec<PathBuf> {
    use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;
    let mut roots: Vec<_> = env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_dir())
        .into_iter()
        .collect();
    // SAFETY: GetLogicalDrives has no arguments and returns a drive-letter bitmask.
    let drives = unsafe { GetLogicalDrives() };
    roots.extend(
        (b'A'..=b'Z')
            .filter(|&letter| drives & (1 << (letter - b'A')) != 0)
            .map(|letter| PathBuf::from(format!("{}:\\", char::from(letter)))),
    );
    roots
}

pub fn new_folder(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let mut parts = Path::new(name).components();
    if !matches!(parts.next(), Some(Component::Normal(component)) if component == name)
        || parts.next().is_some()
        || name.chars().any(char::is_control)
        || !crate::native_path::valid_filename(OsStr::new(name))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Enter one folder name.",
        ));
    }
    let path = parent.join(name);
    fs::create_dir(&path)?;
    Ok(path)
}

#[cfg(target_os = "linux")]
fn unescape_mount(mut raw: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(raw.len());
    while let Some((&byte, remaining)) = raw.split_first() {
        raw = remaining;
        if byte == b'\\'
            && raw.len() >= 3
            && let Ok(text) = std::str::from_utf8(&raw[..3])
            && let Ok(decoded) = u8::from_str_radix(text, 8)
        {
            bytes.push(decoded);
            raw = &raw[3..];
            continue;
        }
        bytes.push(byte);
    }
    bytes
}

#[cfg(test)]
#[test]
fn destination_estimates_and_new_folder_names() {
    let dir = tempfile::tempdir().unwrap();
    let folder = new_folder(dir.path(), "Album").unwrap();
    assert_eq!(children(dir.path()).unwrap(), vec![folder.clone()]);
    assert!(space_for(&folder.join("not-created")).is_some());
    assert!(new_folder(dir.path(), "../outside").is_err());
    #[cfg(target_os = "linux")]
    assert_eq!(unescape_mount(br"/mnt/Photo\040Disk"), b"/mnt/Photo Disk");
    #[cfg(unix)]
    assert!(
        local_roots()
            .iter()
            .any(|root| root.path == Path::new("/") && root.space.is_some())
    );
    #[cfg(windows)]
    {
        assert!(new_folder(dir.path(), "CON.txt").is_err());
        assert!(new_folder(dir.path(), "name.").is_err());
        assert!(
            local_roots()
                .iter()
                .any(|root| root.path.has_root() && root.space.is_some())
        );
    }
}
