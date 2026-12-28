//! What is in a repository (GUI-5).

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;

/// A name or a path. Text as far as it is UTF-8, and a list of bytes otherwise,
/// as in the paths of `xb_core::job::Request`.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name(pub Vec<u8>);

impl Name {
    /// For people.
    pub fn text(&self) -> Cow<'_, str> {
        String::from_utf8_lossy(&self.0)
    }

    /// The part after the last slash.
    pub fn last(&self) -> Self {
        let last = self.0.rsplit(|&byte| byte == b'/').next();
        Self(last.unwrap_or_default().to_vec())
    }

    /// Of an absolute path, and nothing for `/`.
    pub fn parent(&self) -> Option<Self> {
        let slash = self.0.iter().rposition(|&byte| byte == b'/')?;
        (self.0.len() > 1).then(|| Self(self.0[..slash.max(1)].to_vec()))
    }

    pub fn join(&self, name: &Self) -> Self {
        let mut path = self.0.clone();
        if path.last() != Some(&b'/') {
            path.push(b'/');
        }
        path.extend_from_slice(&name.0);
        Self(path)
    }
}

impl From<&str> for Name {
    fn from(text: &str) -> Self {
        Self(text.as_bytes().to_vec())
    }
}

impl Serialize for Name {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match std::str::from_utf8(&self.0) {
            Ok(text) => serializer.serialize_str(text),
            Err(_) => serializer.serialize_bytes(&self.0),
        }
    }
}

impl<'de> Deserialize<'de> for Name {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Either {
            Text(String),
            Bytes(Vec<u8>),
        }
        Ok(Self(match Either::deserialize(deserializer)? {
            Either::Text(text) => text.into_bytes(),
            Either::Bytes(bytes) => bytes,
        }))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub id: String,
    /// RFC 3339.
    pub time: String,
    pub host: String,
    pub paths: Vec<Name>,
    pub tags: Vec<String>,
    pub description: String,
    pub files: u64,
    pub bytes: u64,
    /// The one before of the same computer and paths, if there is one.
    pub previous: Option<String>,
}

impl Snapshot {
    /// The plan that made it.
    pub fn plan(&self) -> Option<&str> {
        self.tags.iter().find_map(|tag| tag.strip_prefix("plan:"))
    }

    /// Enough of the ID to tell snapshots apart.
    pub fn short(&self) -> &str {
        let random = self.id.split_once('-').map_or("", |(_, random)| random);
        random.get(..8).unwrap_or(random)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    #[default]
    File,
    Dir,
    Symlink,
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Added,
    Removed,
    Modified,
    /// Only the time, the owner, the mode or an attribute.
    #[serde(other)]
    Metadata,
}

/// An entry of a snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileEntry {
    /// The name in its directory, or the whole path in a list of changes.
    pub name: Name,
    pub kind: EntryKind,
    pub size: u64,
    /// Nanoseconds since 1970.
    pub mtime_ns: i64,
    pub mode: u32,
    /// Its name, or its number without one.
    pub user: String,
    pub group: String,
    /// BLAKE3 of a file, in hexadecimal digits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub b3: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Name>,
    /// How it differs from the snapshot before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<Change>,
}

/// A part of what a directory has.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folder {
    pub entries: Vec<FileEntry>,
    /// There are more after the last name.
    pub more: bool,
}

/// What a directory has other than in the snapshot before.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Changes {
    /// For those with `Added` nothing but the name matters.
    pub entries: Vec<FileEntry>,
    /// There are more than fit here.
    pub more: bool,
}

/// All that some snapshots have of one file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Versions {
    /// The newest first. Those that follow each other differ in content.
    pub versions: Vec<Version>,
    /// The snapshots of the same computer and paths that were looked at.
    pub snapshots: u64,
    /// Those that were not. The next call goes on with them.
    pub unread: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Version {
    /// The newest snapshot that has it.
    pub snapshot: String,
    /// The time of the oldest one.
    pub since: String,
    /// The time of the newest one.
    pub until: String,
    /// How many have it.
    pub count: u64,
    pub entry: FileEntry,
}

/// What a search found.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Matches {
    pub matches: Vec<Match>,
    /// Those that `matches` names.
    pub within: Vec<Snapshot>,
    /// There are more than fit here.
    pub more: bool,
    /// The snapshots that were looked at.
    pub snapshots: u64,
    /// Those that were not. The next call goes on with them.
    pub unread: u64,
}

/// A file or directory with all of its versions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Match {
    /// As in the newest snapshot that has it, with the whole path.
    pub entry: FileEntry,
    /// The ID of that snapshot.
    pub snapshot: String,
    /// How many differ in content.
    pub versions: u64,
    /// How many snapshots have it.
    pub snapshots: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_all_bytes() {
        for (name, json) in [
            (Name::from("/a/ä"), "\"/a/ä\""),
            (Name(vec![47, 255]), "[47,255]"),
        ] {
            assert_eq!(serde_json::to_string(&name).unwrap(), json);
            assert_eq!(serde_json::from_str::<Name>(json).unwrap(), name);
        }
        let root = Name::from("/");
        assert_eq!(root.parent(), None);
        assert_eq!(root.join(&"a".into()), "/a".into());
        assert_eq!(Name::from("/a").parent(), Some(root));
        assert_eq!(Name::from("/a/b").parent(), Some("/a".into()));
        assert_eq!(Name::from("/a/b").last(), "b".into());
    }
}
