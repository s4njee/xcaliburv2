//! Repositories, their keys and how they are made (GUI-7).

use serde::{Deserialize, Serialize};
use std::fmt;
use zeroize::Zeroizing;

/// A password or a key on its way over the socket, which only the user of the
/// daemon and root can use. It does not show itself in any output.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Hidden(Zeroizing<String>);

impl Hidden {
    pub fn new(text: String) -> Self {
        Self(Zeroizing::new(text))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Hidden {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Hidden")
    }
}

impl Serialize for Hidden {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Hidden {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::new)
    }
}

/// How long storage refuses to delete what is new in a repository.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Immutable {
    /// `governance` or `compliance`.
    pub mode: String,
    pub days: u32,
}

/// What the daemon learns when it opens a repository.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct About {
    pub id: String,
    /// RFC 3339.
    pub created: String,
    pub encrypted: bool,
    pub immutable: Option<Immutable>,
    /// Bytes that a part has at most, about.
    pub part_size: u64,
    pub keys: Vec<Key>,
}

/// A way into a repository.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Key {
    pub id: String,
    /// Who can open it: "a passphrase" or "1 X25519 key".
    pub kind: String,
    /// No way in: a rotation made it for the repository itself.
    pub internal: bool,
}

/// A lock that was ended, because nobody holds it any more.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ended {
    pub host: String,
    pub pid: u64,
    /// Since the holder was last seen.
    pub seconds: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_secret_does_not_show_itself() {
        let secret = Hidden::new("correct horse".into());
        assert_eq!(format!("{:?}", Some(&secret)), "Some(Hidden)");
        let text = serde_json::to_string(&secret).unwrap();
        assert_eq!(serde_json::from_str::<Hidden>(&text).unwrap(), secret);
    }
}
