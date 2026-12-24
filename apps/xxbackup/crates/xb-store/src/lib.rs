//! Repository storage backends for xxbackup.

mod key;
mod limit;
mod local;
mod remote;

pub use limit::Limited;
pub use local::LocalStore;
pub use remote::RemoteStore;
pub use xb_format::snapshot::{Object, Store};

use std::io::{self, ErrorKind, Read, SeekFrom};
use std::ops::Range;
use std::sync::Arc;
use std::time::SystemTime;
use xs_wire as _;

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

    /// Delete an object during prune. Missing keys return NotFound.
    fn delete(&self, key: &str) -> io::Result<()>;

    fn stat(&self, key: &str) -> io::Result<ObjectStat>;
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
    fn delete(&self, key: &str) -> io::Result<()> {
        (**self).delete(key)
    }
    fn stat(&self, key: &str) -> io::Result<ObjectStat> {
        (**self).stat(key)
    }
}
