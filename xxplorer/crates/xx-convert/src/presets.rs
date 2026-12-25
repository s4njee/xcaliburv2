use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{Existing, Job};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    pub settings: Job,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Presets {
    pub named: Vec<Preset>,
    /// Most recent first, split by kind. IDs are stable across edits and app restarts.
    pub recent_images: Vec<String>,
    pub recent_video: Vec<String>,
}

impl Presets {
    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => {
                return Err(err).with_context(|| format!("Could not read {}", path.display()));
            }
        };
        toml::from_str(&text).with_context(|| format!("Invalid presets in {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let folder = path.parent().context("Preset file has no parent")?;
        fs::create_dir_all(folder)?;
        let mut staged = tempfile::NamedTempFile::new_in(folder)?;
        staged.write_all(toml::to_string_pretty(self)?.as_bytes())?;
        staged.as_file().sync_all()?;
        staged.persist(path)?;
        // Windows can't open a folder like this, nor needs it to keep the new name.
        #[cfg(unix)]
        File::open(folder)?.sync_all()?;
        Ok(())
    }

    pub fn add(&mut self, name: &str, mut settings: Job) -> Result<()> {
        let name = name.trim();
        self.check_name(name)?;
        match &mut settings {
            Job::Image(image) => {
                image.output.folder = None;
                image.trash_originals = false;
                if image.output.existing == Existing::Overwrite {
                    image.output.existing = Existing::Number;
                }
            }
            Job::Video(video) => {
                video.output.folder = None;
                if video.output.existing == Existing::Overwrite {
                    video.output.existing = Existing::Number;
                }
                video.start_ms = 0;
                video.end_ms = None;
                video.precise_range = None;
                video.subtitles.clear();
                if let Some(metadata) = &mut video.metadata {
                    metadata.title = None;
                }
            }
        }
        self.named.push(Preset {
            name: name.to_owned(),
            settings,
        });
        Ok(())
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let to = to.trim();
        if from == to {
            return Ok(());
        }
        self.check_name(to)?;
        let preset = self
            .named
            .iter_mut()
            .find(|p| p.name == from)
            .context("Preset no longer exists")?;
        preset.name = to.to_owned();
        let from = format!("named:{from}");
        for id in self
            .recent_images
            .iter_mut()
            .chain(self.recent_video.iter_mut())
        {
            if *id == from {
                *id = format!("named:{to}");
            }
        }
        Ok(())
    }

    pub fn delete(&mut self, name: &str) {
        self.named.retain(|p| p.name != name);
        let key = format!("named:{name}");
        self.recent_images.retain(|id| *id != key);
        self.recent_video.retain(|id| *id != key);
    }

    pub fn note(&mut self, images: bool, id: String) {
        let recent = if images {
            &mut self.recent_images
        } else {
            &mut self.recent_video
        };
        if recent.first() == Some(&id) {
            return;
        }
        recent.retain(|old| old != &id);
        recent.insert(0, id);
        recent.truncate(3);
    }

    fn check_name(&self, name: &str) -> Result<()> {
        ensure!(
            !name.is_empty() && name.chars().count() <= 80 && !name.chars().any(char::is_control),
            "Enter a preset name up to 80 characters"
        );
        ensure!(
            !self.named.iter().any(|p| p.name == name),
            "A preset already has that name"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_preset;

    #[test]
    fn saved_presets_survive_renaming_and_do_not_capture_destructive_options() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("convert-presets.toml");
        let mut doc = Presets::load(&path).unwrap();
        let mut image = image_preset(2);
        image.trash_originals = true;
        image.output.folder = Some("/tmp/one-off".into());
        doc.add("Mail", Job::Image(image)).unwrap();
        doc.note(true, "named:Mail".into());
        doc.save(&path).unwrap();
        let mut doc = Presets::load(&path).unwrap();
        let Job::Image(saved) = &doc.named[0].settings else {
            panic!("expected image preset")
        };
        assert!(!saved.trash_originals);
        assert!(saved.output.folder.is_none());
        doc.rename("Mail", "Low size mail").unwrap();
        assert_eq!(doc.recent_images, ["named:Low size mail"]);
        doc.delete("Low size mail");
        assert!(doc.recent_images.is_empty());
        assert!(doc.named.is_empty());
        fs::write(&path, "not a valid [ document").unwrap();
        assert!(Presets::load(&path).is_err());
    }
}
