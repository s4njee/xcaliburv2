//! What happens when a device is plugged in (Mac backlog MAC-E8, backlog V23): nothing, open
//! it, or start an import, chosen for each device and remembered by its filesystem's UUID in
//! `$XDG_CONFIG_HOME/xxplorer/devices.toml`. A device with no entry does nothing.
//!
//! ```toml
//! [[device]]
//! id = "3D2F-1A0B"
//! name = "NIKON D750"
//! plugged = "import"
//! ```

use std::io;
use std::path::{Path, PathBuf};

use toml_edit::{ArrayOfTables, DocumentMut, Item, Table, value};

/// What to do when a device is plugged in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OnPlug {
    #[default]
    Nothing,
    /// Open it in a new tab.
    Open,
    /// Import Photos…, for a camera's card.
    Import,
}

impl OnPlug {
    pub const ALL: [Self; 3] = [Self::Nothing, Self::Open, Self::Import];

    pub fn token(self) -> &'static str {
        match self {
            Self::Nothing => "nothing",
            Self::Open => "open",
            Self::Import => "import",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|on| on.token() == token)
    }

    /// As menus and Settings say it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Nothing => "Do Nothing",
            Self::Open => "Open",
            Self::Import => "Import Photos…",
        }
    }
}

/// A device that has a choice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// The filesystem's UUID.
    pub id: String,
    /// Its name when the choice was made, for Settings.
    pub name: String,
    pub plugged: OnPlug,
}

/// The remembered choices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plugged {
    file: PathBuf,
    devices: Vec<Device>,
}

impl Plugged {
    /// Read `file`; a missing or unreadable file, or a bad entry, is no choice.
    pub fn load(file: PathBuf) -> Self {
        let devices = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| text.parse::<DocumentMut>().ok())
            .map(|doc| parse(&doc))
            .unwrap_or_default();
        Self { file, devices }
    }

    pub fn file(&self) -> &Path {
        &self.file
    }

    /// Every device with a choice, in the order they were chosen.
    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    /// What to do when the device `id` is plugged in.
    pub fn get(&self, id: &str) -> OnPlug {
        (self.devices.iter())
            .find(|device| device.id == id)
            .map_or(OnPlug::Nothing, |device| device.plugged)
    }

    /// Choose for the device `id`, called `name`. Nothing forgets it. Returns whether anything
    /// changed.
    pub fn set(&mut self, id: &str, name: &str, plugged: OnPlug) -> bool {
        let at = self.devices.iter().position(|device| device.id == id);
        match (at, plugged) {
            (None, OnPlug::Nothing) => false,
            (Some(at), OnPlug::Nothing) => {
                self.devices.remove(at);
                true
            }
            (Some(at), _) => {
                let device = &mut self.devices[at];
                let changed = device.plugged != plugged || device.name != name;
                device.plugged = plugged;
                device.name = name.to_owned();
                changed
            }
            (None, _) => {
                self.devices.push(Device {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    plugged,
                });
                true
            }
        }
    }

    /// Write the file (atomically).
    pub fn save(&self) -> io::Result<()> {
        let dir = (self.file.parent())
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let mut tables = ArrayOfTables::new();
        for device in &self.devices {
            let mut table = Table::new();
            table["id"] = value(device.id.as_str());
            table["name"] = value(device.name.as_str());
            table["plugged"] = value(device.plugged.token());
            tables.push(table);
        }
        let mut doc = DocumentMut::new();
        doc.decor_mut().set_prefix(
            "# What xxplorer does when each device is plugged in: open or import.\n\
             # Settings ▸ Devices changes it, as does a drive's menu in the sidebar.\n",
        );
        doc["device"] = Item::ArrayOfTables(tables);
        let temp = tempfile::NamedTempFile::new_in(dir)?;
        std::fs::write(temp.path(), doc.to_string())?;
        temp.as_file().sync_all()?;
        temp.persist(&self.file).map_err(|e| e.error)?;
        Ok(())
    }
}

fn parse(doc: &DocumentMut) -> Vec<Device> {
    let Some(tables) = doc.get("device").and_then(Item::as_array_of_tables) else {
        return Vec::new();
    };
    let mut devices: Vec<Device> = Vec::new();
    for table in tables {
        let text = |key| table.get(key).and_then(Item::as_str);
        let (Some(id), Some(plugged)) = (text("id"), text("plugged").and_then(OnPlug::from_token))
        else {
            continue;
        };
        if id.is_empty() || plugged == OnPlug::Nothing || devices.iter().any(|d| d.id == id) {
            continue;
        }
        devices.push(Device {
            id: id.to_owned(),
            name: text("name").unwrap_or(id).to_owned(),
            plugged,
        });
    }
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_is_kept_per_device_and_nothing_is_the_default() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("xxplorer/devices.toml");
        let mut plugged = Plugged::load(file.clone());
        assert_eq!(plugged.get("3D2F-1A0B"), OnPlug::Nothing);
        assert!(
            !plugged.set("3D2F-1A0B", "CARD", OnPlug::Nothing),
            "nothing to forget"
        );
        assert!(plugged.set("3D2F-1A0B", "NIKON D750", OnPlug::Import));
        assert!(plugged.set("8C1E-77F0", "Backup", OnPlug::Open));
        assert!(
            !plugged.set("8C1E-77F0", "Backup", OnPlug::Open),
            "the same again"
        );
        plugged.save().unwrap();

        let again = Plugged::load(file.clone());
        assert_eq!(again, plugged);
        assert_eq!(again.get("3D2F-1A0B"), OnPlug::Import);
        assert_eq!(again.get("8C1E-77F0"), OnPlug::Open);
        assert_eq!(again.get("0000-0000"), OnPlug::Nothing);
        assert_eq!(again.devices()[0].name, "NIKON D750");

        // Do Nothing forgets the device.
        let mut again = again;
        assert!(again.set("3D2F-1A0B", "NIKON D750", OnPlug::Nothing));
        again.save().unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            !text.contains("3D2F") && text.contains("8C1E-77F0"),
            "{text}"
        );
    }

    #[test]
    fn a_hand_edited_file_keeps_what_makes_sense() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("devices.toml");
        std::fs::write(
            &file,
            "[[device]]\nid = \"A\"\nplugged = \"open\"\n\
             [[device]]\nid = \"B\"\nname = \"Bad\"\nplugged = \"explode\"\n\
             [[device]]\nid = \"A\"\nname = \"Again\"\nplugged = \"import\"\n\
             [[device]]\nname = \"No id\"\nplugged = \"open\"\n",
        )
        .unwrap();
        let plugged = Plugged::load(file);
        assert_eq!(
            plugged.devices(),
            [Device {
                id: "A".into(),
                name: "A".into(),
                plugged: OnPlug::Open
            }]
        );
        assert_eq!(Plugged::load(dir.path().join("missing.toml")).devices(), []);
        std::fs::write(dir.path().join("broken.toml"), "[[device").unwrap();
        assert_eq!(Plugged::load(dir.path().join("broken.toml")).devices(), []);
    }
}
