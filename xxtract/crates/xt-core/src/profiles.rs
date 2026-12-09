//! Named Add presets. Profiles can hold only supported request choices,
//! never paths, input selections, comments, passwords, or overwrite consent.

use std::{
    fs::{self, OpenOptions},
    io,
    os::unix::fs::OpenOptionsExt,
    path::Path,
};

use rustix::fs::{FlockOperation, OFlags, flock};
use serde::{Deserialize, Serialize};
use xc_core::{archive::Format, capabilities::Support};

use crate::{caps::unavailable_reason, compression::CompressionPreset, state::save_file};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    pub format: Format,
    pub level: CompressionPreset,
    pub verify: bool,
    pub offer_trash: bool,
}

impl Profile {
    pub fn builtins() -> [Self; 3] {
        [
            ("Default", Format::Zip, CompressionPreset::Normal),
            ("Fast zip for sharing", Format::Zip, CompressionPreset::Fast),
            ("Max 7z", Format::SevenZip, CompressionPreset::Ultra),
        ]
        .map(|(name, format, level)| Self {
            name: name.into(),
            format,
            level,
            verify: true,
            offer_trash: false,
        })
    }

    pub fn unavailable(&self, formats: &[Support]) -> Option<String> {
        let Some(support) = formats.iter().find(|s| s.format == self.format) else {
            return Some("The archive format is not in this build.".into());
        };
        if let Some(reason) = unavailable_reason(&support.create) {
            return Some(reason);
        }
        if support.levels.is_some() && self.level.level(support.levels).is_none()
            || support.levels.is_none() && self.level != CompressionPreset::Normal
        {
            return Some("This format does not offer the saved compression level.".into());
        }
        if self.offer_trash && !self.verify {
            return Some("Moving originals requires a successful archive test.".into());
        }
        if self.verify
            && let Some(reason) = unavailable_reason(&support.test)
        {
            return Some(reason);
        }
        None
    }
}

#[derive(Default, Deserialize, Serialize)]
struct ProfileFile {
    profiles: Vec<Profile>,
}

fn read(path: &Path) -> io::Result<ProfileFile> {
    match fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(ProfileFile::default()),
        Err(error) => Err(error),
    }
}

pub fn load(path: &Path) -> io::Result<Vec<Profile>> {
    Ok(Profile::builtins()
        .into_iter()
        .chain(read(path)?.profiles)
        .collect())
}

/// Atomically append a new profile. Reread the live file while holding the
/// lock so two windows saving at once do not clobber each other's entries.
pub fn save_new(path: &Path, mut profile: Profile) -> io::Result<Vec<Profile>> {
    profile.name = profile.name.trim().to_owned();
    if profile.name.is_empty() || profile.name.chars().any(char::is_control) {
        return Err(io::Error::other("Enter a name without control characters."));
    }
    if profile.offer_trash && !profile.verify {
        return Err(io::Error::other(
            "Moving originals requires a successful archive test.",
        ));
    }
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(OFlags::NOFOLLOW.bits() as i32)
        .open(path.with_extension("lock"))?;
    flock(&lock, FlockOperation::LockExclusive)?;
    let mut data = read(path)?;
    let builtins = Profile::builtins();
    if builtins
        .iter()
        .chain(&data.profiles)
        .any(|p| p.name.to_lowercase() == profile.name.to_lowercase())
    {
        return Err(io::Error::other("A profile with that name already exists."));
    }
    data.profiles.push(profile);
    save_file(path, &data)?;
    Ok(builtins.into_iter().chain(data.profiles).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::Caps;

    #[test]
    fn profiles_round_trip_without_paths_and_preserve_existing_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config/profiles.toml");
        assert_eq!(load(&path).unwrap(), Profile::builtins());
        let mut photo = Profile {
            name: "  Photo RAID  ".into(),
            offer_trash: true,
            ..Profile::builtins()[1].clone()
        };
        let saved = save_new(&path, photo.clone()).unwrap();
        photo.name = "Photo RAID".into();
        assert_eq!(saved.last(), Some(&photo));
        assert_eq!(load(&path).unwrap(), saved);
        let before = fs::read_to_string(&path).unwrap();
        assert!(!before.contains("password") && !before.contains("path"));
        assert!(
            save_new(
                &path,
                Profile {
                    name: "photo raid".into(),
                    ..photo.clone()
                }
            )
            .is_err()
        );
        assert!(
            save_new(
                &path,
                Profile {
                    name: "invalid".into(),
                    verify: false,
                    ..photo.clone()
                }
            )
            .is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        fs::write(&path, b"invalid !!").unwrap();
        assert!(
            save_new(
                &path,
                Profile {
                    name: "new".into(),
                    ..photo
                }
            )
            .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), b"invalid !!");
    }

    #[test]
    fn a_profile_cannot_enable_a_level_the_engine_does_not_support() {
        let caps = Caps::load(None).unwrap();
        let available = Profile::builtins()[1].clone();
        assert!(available.unavailable(caps.formats()).is_none());
        let missing = Profile {
            format: Format::Tar(xc_core::codec::Filter::None),
            level: CompressionPreset::Store,
            ..available
        };
        assert!(missing.unavailable(caps.formats()).is_some());
    }
}
