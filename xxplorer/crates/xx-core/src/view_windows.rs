//! Windows view store. Only the path records use the platform codec.

use super::{IconStyle, ViewSettings, ViewStore};
use crate::windows_state;
use std::{
    io,
    path::{Path, PathBuf},
};

/// Before the path of a view applied to everything below a folder.
const BELOW: &str = "@below";
const HEADER: &str = "xxplorer-views-windows-v1\n";

impl ViewStore {
    pub fn open_default() -> io::Result<Self> {
        Self::open_in(&crate::dirs::windows::local_app_dir()?)
    }

    pub fn open_in(state_dir: &Path) -> io::Result<Self> {
        let file = state_dir.join(Self::FILE);
        let mut store = Self::read_windows(&file)?;
        store.file = Some(file);
        Ok(store)
    }

    /// Read `file`, which is [`Self::FILE`]; one that can't be read is empty, and
    /// [`Self::save`] leaves it alone.
    pub fn load(file: PathBuf) -> Self {
        let mut store = Self::read_windows(&file).unwrap_or_default();
        store.file = Some(file);
        store
    }

    fn read_windows(path: &Path) -> io::Result<Self> {
        let Some(text) = windows_state::read_text(path)? else {
            return Ok(Self::default());
        };
        let text = text
            .strip_prefix(HEADER)
            .ok_or_else(|| windows_state::invalid("Unrecognized Windows folder views format"))?;
        let mut store = Self::default();
        let mut have_default = false;
        let mut have_icons = false;
        let invalid = || windows_state::invalid("Invalid Windows folder view record");
        for line in text.split_terminator('\n') {
            let (encoded, key) = line.split_once('\t').ok_or_else(invalid)?;
            if key == "@icons" {
                if have_icons {
                    return Err(invalid());
                }
                store.icon_style = IconStyle::from_token(encoded).ok_or_else(invalid)?;
                have_icons = true;
                continue;
            }
            let settings = ViewSettings::decode(encoded);
            // The Unix parser ignores unknown settings for its legacy files. A marked Windows
            // file must contain only canonical settings we can write back without data loss.
            if settings.encode() != encoded {
                return Err(invalid());
            }
            match key {
                "" if !have_default => {
                    store.default = settings;
                    have_default = true;
                }
                "@global" if store.global.is_none() => store.global = Some(settings),
                "" | "@global" => return Err(invalid()),
                path => {
                    let (path, views) = match path.strip_prefix(BELOW) {
                        Some(path) => (path, &mut store.below),
                        None => (path, &mut store.folders),
                    };
                    if views
                        .insert(windows_state::decode_path(path)?, settings)
                        .is_some()
                    {
                        return Err(invalid());
                    }
                }
            }
        }
        if !have_default {
            return Err(invalid());
        }
        Ok(store)
    }

    /// Save only the versioned Windows format. Preserve unrecognized/corrupt existing data.
    pub fn save(&self) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        Self::read_windows(file)?;
        let mut out = String::from(HEADER);
        let mut record = |setting: &str, key: &str| {
            out.push_str(setting);
            out.push('\t');
            out.push_str(key);
            out.push('\n');
        };
        let encode = |settings: &ViewSettings| {
            let encoded = settings.encode();
            if ViewSettings::decode(&encoded).encode() != encoded {
                return Err(windows_state::invalid(
                    "Cannot represent Windows folder view settings",
                ));
            }
            Ok(encoded)
        };
        record(&encode(&self.default)?, "");
        if self.icon_style != IconStyle::default() {
            record(self.icon_style.token(), "@icons");
        }
        if let Some(settings) = &self.global {
            record(&encode(settings)?, "@global");
        }
        let mut folders: Vec<_> = self.folders.iter().collect();
        folders.sort_by(|a, b| a.0.cmp(b.0));
        for (path, settings) in folders {
            record(&encode(settings)?, &windows_state::encode_path(path)?);
        }
        let mut below: Vec<_> = self.below.iter().collect();
        below.sort_by(|a, b| a.0.cmp(b.0));
        for (path, settings) in below {
            let path = windows_state::encode_path(path)?;
            record(&encode(settings)?, &format!("{BELOW}{path}"));
        }
        windows_state::replace(file, &out)
    }
}
