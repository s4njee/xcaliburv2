//! Exclude a destination inside the source tree using the native xs F_DEST identity.

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use xs_wire::{Decoder, Encoder};

use crate::protocol::{MAX_PATH_BYTES, bad, decode_err, path_field};

#[derive(Clone, Debug)]
pub(crate) struct SourceGuard {
    destination: PathBuf,
    device: u64,
    inode: u64,
    subtree: bool,
}

pub(crate) fn machine_identity() -> io::Result<Vec<u8>> {
    let mut host = [0; 256];
    // SAFETY: host is writable for 255 bytes and the remaining byte is a NUL terminator.
    if unsafe { libc::gethostname(host.as_mut_ptr().cast(), host.len() - 1) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let root = fs::metadata("/")?;
    let mut result = host.split(|&b| b == 0).next().unwrap_or_default().to_vec();
    result.extend_from_slice(format!(":{}:{}", root.dev(), root.ino()).as_bytes());
    Ok(result)
}

/// Resolve the part of a path that exists, then normalize the missing components.
pub(crate) fn weakly_canonical(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut ancestor = absolute.as_path();
    let mut missing = Vec::new();
    loop {
        match fs::canonicalize(ancestor) {
            Ok(mut resolved) => {
                for component in missing.into_iter().rev() {
                    match component {
                        Component::ParentDir => {
                            resolved.pop();
                        }
                        Component::CurDir => {}
                        other => resolved.push(other),
                    }
                }
                return Ok(resolved);
            }
            Err(error) if matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {
                let (Some(parent), Some(tail)) = (ancestor.parent(), ancestor.components().next_back()) else {
                    return Err(error);
                };
                missing.push(tail);
                ancestor = parent;
            }
            Err(error) => return Err(error),
        }
    }
}

/// Preserve the host identity and destination pathname for same-host copies
/// while the sandbox receiver works with confined paths internally.
#[derive(Clone, Debug)]
pub(crate) struct ReceiverNamespace {
    pub(crate) machine: Vec<u8>,
    pub(crate) root: PathBuf,
}

pub(crate) fn destination_payload(dest: &Path, namespace: Option<&ReceiverNamespace>) -> io::Result<Vec<u8>> {
    let dest = if dest.as_os_str().is_empty() { Path::new(".") } else { dest };
    let mut path = weakly_canonical(dest)?;
    let machine = if let Some(namespace) = namespace {
        path = namespace.root.join(path.strip_prefix("/").map_err(io::Error::other)?);
        namespace.machine.clone()
    } else {
        machine_identity().unwrap_or_default()
    };
    let metadata = fs::metadata(dest).ok().filter(|meta| meta.is_dir());
    let (dev, ino) = metadata.map_or((0, 0), |meta| (meta.dev(), meta.ino()));
    let mut frame = Encoder::new();
    frame.str(&machine).str(path.as_os_str().as_bytes()).var(dev).var(ino);
    Ok(frame.into_bytes())
}

impl SourceGuard {
    pub(crate) fn from_payload(payload: &[u8], sources: &[OsString]) -> io::Result<Option<Self>> {
        let mut decoder = Decoder::new(payload);
        let machine = path_field(&mut decoder, 320)?;
        let path = path_field(&mut decoder, MAX_PATH_BYTES)?;
        let dev = decoder.var().map_err(decode_err)?;
        let ino = decoder.var().map_err(decode_err)?;
        if !decoder.is_empty() || path.contains(&0) {
            return bad("protocol error: bad destination identity");
        }
        if machine.is_empty() || !machine_identity().is_ok_and(|id| machine == id) {
            return Ok(None);
        }
        let destination = PathBuf::from(OsString::from_vec(path.to_vec()));
        if !destination.is_absolute() {
            return bad("protocol error: destination identity is not an absolute path");
        }
        let subtree = sources.iter().any(|source| {
            let path = if source.is_empty() { Path::new(".") } else { Path::new(source) };
            weakly_canonical(path).is_ok_and(|root| destination.starts_with(root))
        });
        Ok(Some(Self { destination, device: dev, inode: ino, subtree }))
    }

    pub(crate) fn excludes(&self, path: &Path, device: u64, inode: u64, follows_aliases: bool) -> bool {
        if self.inode != 0 && self.inode == inode && self.device == device {
            return true;
        }
        (self.subtree || follows_aliases)
            && weakly_canonical(path)
                .is_ok_and(|source| source == self.destination || (self.subtree && source.starts_with(&self.destination)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excludes_a_new_destination_and_recognizes_aliases_on_the_same_host() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("source");
        fs::create_dir(&root).unwrap();
        let destination = root.join("backup");
        let roots = [root.into_os_string()];
        let guard = SourceGuard::from_payload(&destination_payload(&destination, None).unwrap(), &roots).unwrap().unwrap();
        assert!(guard.excludes(&destination, 0, 0, false));
        assert!(!guard.excludes(&destination.with_file_name("backup-extra"), 0, 0, false));

        fs::create_dir(&destination).unwrap();
        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink(&destination, &alias).unwrap();
        let metadata = fs::metadata(&alias).unwrap();
        let guard = SourceGuard::from_payload(&destination_payload(&destination, None).unwrap(), &roots).unwrap().unwrap();
        assert!(guard.excludes(&alias, metadata.dev(), metadata.ino(), false));

        let mut unrelated = Encoder::new();
        unrelated.str(b"different host").str(destination.as_os_str().as_bytes()).var(metadata.dev()).var(metadata.ino());
        assert!(SourceGuard::from_payload(&unrelated.bytes, &roots).unwrap().is_none());
    }
}
