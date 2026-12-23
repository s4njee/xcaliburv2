//! Paths in specs and messages: keep the original JSON string for UTF-8 paths and use a byte
//! array for other Unix paths. Existing ledger rows and cache keys retain their encoding.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub struct PathBytes<'a>(pub &'a Path);

impl Serialize for PathBytes<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize(self.0, serializer)
    }
}

pub fn serialize<S: serde::Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    if let Some(text) = path.to_str() {
        return serializer.serialize_str(text);
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        serializer.serialize_bytes(path.as_os_str().as_bytes())
    }
    #[cfg(not(unix))]
    Err(serde::ser::Error::custom(
        "cannot encode this path as Unix bytes",
    ))
}

pub fn deserialize<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<PathBuf, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum PathValue {
        Text(String),
        #[cfg(unix)]
        Bytes(Vec<u8>),
    }
    match PathValue::deserialize(deserializer)? {
        PathValue::Text(text) => Ok(text.into()),
        #[cfg(unix)]
        PathValue::Bytes(bytes) => {
            use std::os::unix::ffi::OsStringExt;
            Ok(std::ffi::OsString::from_vec(bytes).into())
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    #[derive(Deserialize, Serialize)]
    struct Example(#[serde(with = "super")] PathBuf);

    #[test]
    fn paths_keep_the_old_encoding_and_round_trip_bytes() {
        let readable: Example = serde_json::from_str(r#""/old path""#).unwrap();
        assert_eq!(serde_json::to_string(&readable).unwrap(), r#""/old path""#);
        let bytes = b"/episode\xff.mkv";
        let sample = Example(std::ffi::OsStr::from_bytes(bytes).into());
        let encoded = serde_json::to_vec(&sample).unwrap();
        let back: Example = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(back.0.as_os_str().as_bytes(), bytes);
    }
}
