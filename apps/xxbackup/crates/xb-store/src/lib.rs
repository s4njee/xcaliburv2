//! Repository storage backends for xxbackup.

mod cloud;
mod cold;
#[cfg(feature = "iroh")]
pub mod iroh;
mod key;
mod limit;
mod local;
mod object_lock;
mod rclone;
mod remote;
mod requests;
pub mod serve;
mod sftp;
mod ssh;
mod window;

pub use limit::{Limited, Limits};
pub use local::LocalStore;
pub use remote::RemoteStore;
pub use requests::{Requests, requests};
pub use serve::ServeStore;
pub use sftp::SftpStore;
pub use xb_format::snapshot::{Cold, Object, ObjectLock, Store, Thaw};

use std::borrow::Cow;
use std::io::{self, ErrorKind, Read, SeekFrom};
use std::ops::Range;
use std::sync::Arc;
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capabilities {
    pub atomic_create: bool,
    pub range_read: bool,
    pub object_lock: bool,
    pub storage_classes: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ObjectStat {
    pub size: u64,
    pub modified: SystemTime,
}

/// Repository storage. The inherited publication API exposes new objects
/// atomically and never replaces an existing key.
pub trait Backend: Store + Send + Sync {
    fn capabilities(&self) -> Capabilities;

    fn get(&self, key: &str) -> io::Result<Box<dyn Object>> {
        self.open(key)
    }

    /// Open exactly the specified byte range (exclusive end).
    /// A range outside the object returns an error, including empty ranges
    /// whose start is past EOF.
    fn get_range(&self, key: &str, range: Range<u64>) -> io::Result<Box<dyn Read>> {
        let len = range
            .end
            .checked_sub(range.start)
            .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "reversed object range"))?;
        let mut object = self.get(key)?;
        if range.end > object.seek(SeekFrom::End(0))? {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "object range past end of file",
            ));
        }
        object.seek(SeekFrom::Start(range.start))?;
        Ok(Box::new(object.take(len)))
    }

    /// List object keys with the given byte prefix in ascending order.
    /// An empty prefix lists all objects. Missing prefixes return an empty list.
    fn list(&self, prefix: &str) -> io::Result<Vec<String>>;

    /// The same with sizes and times, without objects that go meanwhile.
    fn list_stats(&self, prefix: &str) -> io::Result<Vec<(String, ObjectStat)>> {
        let mut found = Vec::new();
        for key in self.list(prefix)? {
            match self.stat(&key) {
                Ok(stat) => found.push((key, stat)),
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(found)
    }

    /// Delete an object during prune. Missing keys return NotFound.
    fn delete(&self, key: &str) -> io::Result<()>;

    fn stat(&self, key: &str) -> io::Result<ObjectStat>;

    /// From now on store what a restore needs so that nobody can delete it
    /// for a time, and delete the only version of an object when prune does.
    fn lock_objects(&self, _lock: ObjectLock) -> io::Result<()> {
        Err(io::Error::new(
            ErrorKind::Unsupported,
            "this storage cannot lock objects; S3 can",
        ))
    }

    /// Lock an object for the full time again, if some of it is over.
    /// Returns whether that was so.
    fn extend_lock(&self, _key: &str) -> io::Result<bool> {
        Ok(false)
    }

    /// Remove what is no object: temporary files of writers that ended before
    /// the given time, and empty directories in `snapshots/`. Nobody else may
    /// write meanwhile. Returns the number of files.
    fn clean(&self, _before: SystemTime) -> io::Result<u64> {
        Ok(0)
    }
}

impl<T: Backend + ?Sized> Backend for Arc<T> {
    fn capabilities(&self) -> Capabilities {
        (**self).capabilities()
    }
    fn get(&self, key: &str) -> io::Result<Box<dyn Object>> {
        (**self).get(key)
    }
    fn get_range(&self, key: &str, range: Range<u64>) -> io::Result<Box<dyn Read>> {
        (**self).get_range(key, range)
    }
    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        (**self).list(prefix)
    }
    fn list_stats(&self, prefix: &str) -> io::Result<Vec<(String, ObjectStat)>> {
        (**self).list_stats(prefix)
    }
    fn delete(&self, key: &str) -> io::Result<()> {
        (**self).delete(key)
    }
    fn stat(&self, key: &str) -> io::Result<ObjectStat> {
        (**self).stat(key)
    }
    fn lock_objects(&self, lock: ObjectLock) -> io::Result<()> {
        (**self).lock_objects(lock)
    }
    fn extend_lock(&self, key: &str) -> io::Result<bool> {
        (**self).extend_lock(key)
    }
    fn clean(&self, before: SystemTime) -> io::Result<u64> {
        (**self).clean(before)
    }
}

/// Whether an address names remote storage. Everything else is a path.
pub fn is_address(address: &str) -> bool {
    RemoteStore::is_address(address)
        || address.starts_with("sftp://")
        || ["ssh://", "ssh+udp://", "iroh://", "iroh+udp://"]
            .iter()
            .any(|scheme| address.starts_with(scheme))
}

/// `ssh+udp://` and `iroh+udp://` are the same places, but large objects go there over UDP.
pub(crate) fn over_udp(address: &str) -> (Cow<'_, str>, bool) {
    match address.split_once("+udp://") {
        Some((scheme @ ("ssh" | "iroh"), rest)) => (format!("{scheme}://{rest}").into(), true),
        _ => (address.into(), false),
    }
}

/// What an address says about a repository, without a look at it.
#[derive(Debug, PartialEq, Eq)]
pub enum Place {
    S3 {
        bucket: String,
        prefix: String,
        region: Option<String>,
    },
    /// The path is below the home directory if it is relative.
    Ssh { path: String },
    /// Storage without roles, or a directory.
    Other,
}

pub fn place(address: &str) -> io::Result<Place> {
    let address = &*over_udp(address).0;
    if address.starts_with("ssh://") {
        let path = ssh::Target::parse("ssh://", address)?.root;
        return Ok(Place::Ssh { path });
    }
    if address.starts_with("s3://") {
        return remote::place(address);
    }
    Ok(Place::Other)
}

/// Open remote storage. The error is `InvalidInput` for a wrong address.
pub fn open_address(address: &str) -> io::Result<Arc<dyn Backend>> {
    let plain = over_udp(address).0;
    let place_is = |scheme: &str| plain.split_once("://").is_some_and(|(it, _)| it == scheme);
    Ok(if address.starts_with("sftp://") {
        Arc::new(SftpStore::open(address)?)
    } else if place_is("ssh") {
        Arc::new(ServeStore::open(address)?)
    } else if place_is("iroh") {
        #[cfg(feature = "iroh")]
        {
            Arc::new(iroh::open(address)?)
        }
        #[cfg(not(feature = "iroh"))]
        return Err(ErrorKind::Unsupported.into());
    } else {
        Arc::new(RemoteStore::open(address)?)
    })
}

/// Whether only pieces of this object are needed. All others are read from
/// their start to their end.
pub(crate) fn read_in_pieces(name: &str) -> bool {
    name.starts_with("parts/") && name.contains(".tar")
}

pub(crate) fn random_name(prefix: &str) -> io::Result<String> {
    let mut random = [0u8; 16];
    getrandom::fill(&mut random).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(format!("{prefix}{:032x}", u128::from_ne_bytes(random)))
}

/// Make sure that a server refuses to replace an object. Some ignore the
/// condition, and two backups could then destroy each other's data.
pub fn check_write_once(store: &dyn Backend) -> io::Result<()> {
    let name = random_name("probe-")?;
    store.put_once(&name, &mut b"first".as_slice())?;
    let second = store.put_once(&name, &mut b"second".as_slice());
    store.delete(&name)?;
    match second {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
        Ok(()) => Err(io::Error::new(
            ErrorKind::Unsupported,
            "this server replaces objects although it was told not to, so it cannot hold a \
             repository",
        )),
    }
}
