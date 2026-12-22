//! Job JSON uses a string for UTF-8 paths and a byte array otherwise.
//! This encoding is independent of the on-disk repository format.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobPath(pub PathBuf);

impl<T: Into<PathBuf>> From<T> for JobPath {
    fn from(value: T) -> Self {
        Self(value.into())
    }
}

impl AsRef<Path> for JobPath {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl JobPath {
    pub(super) fn is_empty(&self) -> bool {
        self.0.as_os_str().is_empty()
    }
}

impl Serialize for JobPath {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0.to_str() {
            Some(path) => serializer.serialize_str(path),
            None => serializer.serialize_bytes(self.0.as_os_str().as_bytes()),
        }
    }
}

impl<'de> Deserialize<'de> for JobPath {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Text(String),
            Bytes(Vec<u8>),
        }
        Ok(match Repr::deserialize(deserializer)? {
            Repr::Text(text) => text.into(),
            Repr::Bytes(bytes) => OsString::from_vec(bytes).into(),
        })
    }
}
