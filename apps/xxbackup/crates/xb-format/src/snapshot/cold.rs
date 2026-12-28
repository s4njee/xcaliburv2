//! Storage where objects have to be asked for some time before they can be read.

use serde::{Deserialize, Serialize};

/// How an object is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Archive {
    /// S3 Glacier Flexible Retrieval, and the archive of Intelligent-Tiering.
    Flexible,
    /// S3 Glacier Deep Archive, and the deep one of Intelligent-Tiering.
    Deep,
    /// The archive tier of Azure.
    Azure,
}

/// An object that cannot be read now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cold {
    pub archive: Archive,
    /// Whether somebody asked for it already.
    pub asked: bool,
}

/// The faster, the more a storage service charges.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Speed {
    #[default]
    Bulk,
    Standard,
    Expedited,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thaw {
    pub speed: Speed,
    /// How long S3 keeps the copy that can be read.
    pub days: u16,
}

impl Archive {
    /// The longest time that the service names, in minutes. `None` if it does
    /// not have this speed.
    pub fn minutes(self, speed: Speed) -> Option<u32> {
        Some(match (self, speed) {
            (Self::Flexible, Speed::Bulk) => 12 * 60,
            (Self::Flexible, Speed::Standard) => 5 * 60,
            (Self::Flexible, Speed::Expedited) => 5,
            (Self::Deep, Speed::Bulk) => 48 * 60,
            (Self::Deep, Speed::Standard) => 12 * 60,
            (Self::Deep, Speed::Expedited) => return None,
            // Azure has no slower one.
            (Self::Azure, Speed::Bulk | Speed::Standard) => 15 * 60,
            (Self::Azure, Speed::Expedited) => 60,
        })
    }
}
