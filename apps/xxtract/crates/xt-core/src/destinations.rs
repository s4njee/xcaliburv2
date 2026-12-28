//! Local extraction destinations. Call these functions off the UI thread.

use std::{
    env, fs, io,
    os::unix::ffi::OsStringExt,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Space {
    pub free: u64,
    pub total: u64,
}

pub struct DestinationRoot {
    pub path: PathBuf,
    pub space: Option<Space>,
}

fn filesystem_space(path: &Path) -> rustix::io::Result<Space> {
    let stats = rustix::fs::statvfs(path)?;
    Ok(Space {
        free: stats.f_bavail.saturating_mul(stats.f_frsize),
        total: stats.f_blocks.saturating_mul(stats.f_frsize),
    })
}

pub fn space_for(path: &Path) -> Option<Space> {
    for parent in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
        match filesystem_space(parent) {
            Ok(space) => return Some(space),
            Err(rustix::io::Errno::NOENT) => continue,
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
    if cfg!(target_os = "macos") {
        roots.extend(children(Path::new("/Volumes")).unwrap_or_default());
    }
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
        .into_iter()
        .map(|path| DestinationRoot {
            space: filesystem_space(&path).ok(),
            path,
        })
        .collect()
}

pub fn new_folder(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let mut parts = Path::new(name).components();
    if !matches!(parts.next(), Some(Component::Normal(component)) if component == name)
        || parts.next().is_some()
        || name.chars().any(char::is_control)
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
    assert_eq!(unescape_mount(br"/mnt/Photo\040Disk"), b"/mnt/Photo Disk");
    assert!(
        local_roots()
            .iter()
            .any(|root| root.path == Path::new("/") && root.space.is_some())
    );
}
