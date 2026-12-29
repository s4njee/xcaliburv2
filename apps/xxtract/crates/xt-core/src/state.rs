//! On-disk desktop preferences and recents, preserving native filenames.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
use xc_core::questions::OnConflict;

const RECENT_LIMIT: usize = 20;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    #[default]
    Details,
    List,
    Thumbnails,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub folder_width: f32,
    pub details_width: f32,
    pub show_folders: bool,
    pub show_details: bool,
    pub column_widths: [f32; 9],
    pub hidden_columns: [bool; 9],
    pub reopen_tabs: bool,
    pub default_view: ViewMode,
    pub extract: ExtractPreferences,
    pub temp: TempLimits,
    #[cfg_attr(windows, serde(rename = "use_windows_credential_manager"))]
    pub use_keyring: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            folder_width: 220.,
            details_width: 280.,
            show_folders: true,
            show_details: true,
            column_widths: [18., 200., 84., 84., 52., 126., 36., 78., 92.],
            hidden_columns: [false; 9],
            reopen_tabs: false,
            default_view: ViewMode::Details,
            extract: ExtractPreferences::default(),
            temp: TempLimits::default(),
            use_keyring: !cfg!(windows),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TempLimits {
    pub open_mib: u16,
    pub drag_mib: u16,
}

impl Default for TempLimits {
    fn default() -> Self {
        Self {
            open_mib: 512,
            drag_mib: (crate::member_run::DRAG_BYTES >> 20) as u16,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ExtractPreferences {
    pub conflicts: OnConflict,
    pub archive_folder: bool,
    pub strip_top_directory: bool,
    pub open_when_done: bool,
    pub trash: crate::trash::TrashPolicy,
}

impl Default for ExtractPreferences {
    fn default() -> Self {
        Self {
            conflicts: OnConflict::Ask,
            archive_folder: true,
            strip_top_directory: false,
            open_when_done: true,
            trash: crate::trash::TrashPolicy::Never,
        }
    }
}

impl Settings {
    fn clamp(&mut self) {
        let default = Self::default();
        self.folder_width = finite(self.folder_width, default.folder_width).clamp(180., 360.);
        self.details_width = finite(self.details_width, default.details_width).clamp(240., 420.);
        for (value, default) in self.column_widths.iter_mut().zip(default.column_widths) {
            *value = finite(*value, default).clamp(18., 420.);
        }
        self.hidden_columns[1] = false;
        self.temp.open_mib = self.temp.open_mib.clamp(1, 2048);
        self.temp.drag_mib = self.temp.drag_mib.clamp(1, TempLimits::default().drag_mib);
    }
}

fn finite(value: f32, fallback: f32) -> f32 {
    if value.is_finite() { value } else { fallback }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecentArchive {
    #[serde(with = "path_bytes")]
    pub path: PathBuf,
    pub size: u64,
    #[serde(skip)]
    pub missing: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Favorite {
    #[serde(with = "path_bytes")]
    pub path: PathBuf,
    pub swatch: u8,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Recent {
    pub archives: Vec<RecentArchive>,
    pub destinations: Vec<SavedTab>,
}

impl Recent {
    pub fn remember_destination(&mut self, path: PathBuf) {
        self.destinations.retain(|old| old.path != path);
        self.destinations.insert(0, SavedTab { path });
        self.destinations.truncate(12);
    }

    pub fn touch(&mut self, path: PathBuf, size: u64) {
        self.remove(&path);
        self.archives.insert(
            0,
            RecentArchive {
                path,
                size,
                missing: false,
            },
        );
        self.archives.truncate(RECENT_LIMIT);
    }

    pub fn remove(&mut self, path: &Path) {
        self.archives.retain(|item| item.path != path);
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Favorites {
    pub folders: Vec<Favorite>,
}

impl Favorites {
    pub fn add(&mut self, path: PathBuf) {
        if !self.folders.iter().any(|item| item.path == path) {
            self.folders.push(Favorite {
                path,
                swatch: (self.folders.len() % 3) as u8,
            });
        }
    }

    pub fn remove(&mut self, path: &Path) {
        self.folders.retain(|item| item.path != path);
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub tabs: Vec<SavedTab>,
    pub views: ArchiveViews,
}

/// Explicit choices are independent of both the recent list and whether
/// reopening last session's tabs is enabled.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ArchiveViews(Vec<ArchiveView>);

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ArchiveView {
    #[serde(with = "path_bytes")]
    path: PathBuf,
    mode: ViewMode,
}

impl ArchiveViews {
    pub fn get(&self, path: &Path) -> Option<ViewMode> {
        self.0
            .iter()
            .find(|view| view.path == path)
            .map(|view| view.mode)
    }

    pub fn set(&mut self, path: PathBuf, mode: ViewMode) {
        if let Some(view) = self.0.iter_mut().find(|view| view.path == path) {
            view.mode = mode;
        } else {
            self.0.push(ArchiveView { path, mode });
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedTab {
    #[serde(with = "path_bytes")]
    pub path: PathBuf,
}

#[derive(Clone, Debug, Default)]
pub struct SavedState {
    pub settings: Settings,
    pub recent: Recent,
    pub favorites: Favorites,
    pub session: Session,
}

#[derive(Clone, Debug)]
pub struct Store {
    config: PathBuf,
    state: PathBuf,
}

impl Store {
    pub fn jobs_dir(&self) -> PathBuf {
        self.state.join("jobs")
    }

    pub fn profiles_file(&self) -> PathBuf {
        self.config.join("profiles.toml")
    }

    pub fn discover() -> Option<Self> {
        #[cfg(windows)]
        {
            let folder = |key| {
                env::var_os(key)
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .map(|path| path.join("xxtract"))
            };
            Some(Self {
                config: folder("APPDATA")?,
                state: folder("LOCALAPPDATA")?,
            })
        }
        #[cfg(unix)]
        {
            let home = env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute());
            let xdg = |key, fallback| {
                env::var_os(key)
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
                    .or_else(|| home.as_ref().map(|path| path.join(fallback)))
                    .map(|path| path.join("xxtract"))
            };
            Some(Self {
                config: xdg("XDG_CONFIG_HOME", ".config")?,
                state: xdg("XDG_STATE_HOME", ".local/state")?,
            })
        }
    }

    /// Off-thread only. Missing files create defaults. A malformed file is reported
    /// to the caller so opening an archive won't silently overwrite it.
    pub fn load(&self) -> (SavedState, Vec<String>) {
        let mut problems = Vec::new();
        let mut settings: Settings = load_file(&self.config.join("settings.toml"), &mut problems);
        settings.clamp();
        let mut recent: Recent = load_file(&self.state.join("recent.toml"), &mut problems);
        recent.archives.truncate(RECENT_LIMIT);
        recent.destinations.truncate(12);
        for archive in &mut recent.archives {
            archive.missing = !archive.path.is_file();
        }
        let favorites = load_file(&self.config.join("favorites.toml"), &mut problems);
        let session = load_file(&self.state.join("session.toml"), &mut problems);
        (
            SavedState {
                settings,
                recent,
                favorites,
                session,
            },
            problems,
        )
    }

    pub fn save(&self, data: &SavedState) -> io::Result<()> {
        save_file(&self.config.join("settings.toml"), &data.settings)?;
        save_file(&self.config.join("favorites.toml"), &data.favorites)?;
        save_file(&self.state.join("recent.toml"), &data.recent)?;
        save_file(&self.state.join("session.toml"), &data.session)
    }
}

fn load_file<T: DeserializeOwned + Default>(path: &Path, problems: &mut Vec<String>) -> T {
    let result = match fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).map_err(io::Error::other),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return T::default(),
        Err(error) => Err(error),
    };
    match result {
        Ok(value) => value,
        Err(error) => {
            problems.push(format!("{}: {error}", path.display()));
            T::default()
        }
    }
}

pub(crate) fn save_file<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let text = toml::to_string_pretty(value).map_err(io::Error::other)?;
    let dir = path.parent().expect("state files have a directory");
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(text.as_bytes())?;
    tmp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

mod path_bytes {
    use super::*;
    use crate::native_path;

    pub fn serialize<S: serde::Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
        native_path::encode(path.as_os_str()).serialize(serializer)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<PathBuf, D::Error> {
        let bytes = Vec::<u8>::deserialize(deserializer)?;
        native_path::decode(bytes)
            .map(PathBuf::from)
            .ok_or_else(|| serde::de::Error::custom("invalid native filename"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_name() -> std::ffi::OsString {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            std::ffi::OsString::from_vec(b"photos\xff.tar".to_vec())
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            std::ffi::OsString::from_wide(&[0xd800, b'.'.into(), b'z'.into()])
        }
    }

    #[test]
    fn settings_load_older_files_and_persist_extraction_limits() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            config: dir.path().join("config"),
            state: dir.path().join("state"),
        };
        fs::create_dir(&store.config).unwrap();
        fs::write(
            store.config.join("settings.toml"),
            "reopen_tabs = true\nuse_keyring = true\n",
        )
        .unwrap();
        let (mut data, errors) = store.load();
        assert!(errors.is_empty());
        assert!(data.settings.reopen_tabs);
        assert_eq!(data.settings.use_keyring, !cfg!(windows));
        assert_eq!(data.settings.temp, TempLimits::default());
        data.settings.extract.conflicts = OnConflict::Skip;
        data.settings.extract.open_when_done = false;
        data.settings.temp.open_mib = 128;
        data.settings.temp.drag_mib = 64;
        data.settings.use_keyring = cfg!(windows);
        store.save(&data).unwrap();
        let (saved, errors) = store.load();
        assert!(errors.is_empty());
        assert_eq!(saved.settings.use_keyring, cfg!(windows));
        assert!(!saved.settings.extract.open_when_done);
        assert_eq!(saved.settings.temp, data.settings.temp);
        assert_eq!(saved.settings.extract.conflicts, OnConflict::Skip);
    }

    #[test]
    fn archive_views_persist_independently_of_recent_or_reopened_tabs() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            config: dir.path().join("config"),
            state: dir.path().join("state"),
        };
        let mut data = SavedState::default();
        data.settings.default_view = ViewMode::List;
        let raw = dir.path().join(raw_name());
        data.session.views.set(raw.clone(), ViewMode::Thumbnails);
        data.session.views.set(raw.clone(), ViewMode::Details);
        let second = dir.path().join("second.zip");
        data.session.views.set(second.clone(), ViewMode::Thumbnails);
        store.save(&data).unwrap();
        let (again, errors) = store.load();
        assert!(errors.is_empty(), "{errors:?}");
        assert!(again.session.tabs.is_empty() && again.recent.archives.is_empty());
        assert_eq!(again.settings.default_view, ViewMode::List);
        assert_eq!(again.session.views.get(&raw), Some(ViewMode::Details));
        assert_eq!(again.session.views.get(&second), Some(ViewMode::Thumbnails));
        assert_eq!(again.session.views.get(Path::new("anything")), None);
        // TOML written before XR-4 has no view fields.
        fs::write(store.state.join("session.toml"), "tabs = []\n").unwrap();
        let (old, errors) = store.load();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(old.session.views.get(&raw), None);
    }

    #[test]
    #[cfg_attr(target_os = "macos", ignore = "macOS file names are UTF-8")]
    fn ordering_missing_and_byte_paths_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            config: dir.path().join("config"),
            state: dir.path().join("state"),
        };
        let mut data = SavedState::default();
        for i in 0..25 {
            data.recent.touch(dir.path().join(i.to_string()), i);
        }
        assert_eq!(data.recent.archives.len(), 20);
        let raw = dir.path().join(raw_name());
        fs::write(&raw, "hello").unwrap();
        data.recent.touch(raw.clone(), 5);
        data.recent.touch(raw.clone(), 5);
        data.recent.remember_destination(dir.path().join("earlier"));
        data.recent.remember_destination(raw.clone());
        data.recent.remember_destination(raw.clone());
        assert_eq!(
            data.recent
                .archives
                .iter()
                .filter(|a| a.path == raw)
                .count(),
            1
        );
        data.favorites.add(raw.clone());
        data.favorites.add(raw.clone());
        assert_eq!(data.favorites.folders.len(), 1);
        data.session.tabs.push(SavedTab { path: raw.clone() });
        data.settings.reopen_tabs = true;
        data.settings.folder_width = 236.;
        store.save(&data).unwrap();
        let (mut data, problems) = store.load();
        assert!(problems.is_empty());
        assert_eq!(data.recent.archives[0].path, raw);
        assert_eq!(data.recent.destinations.len(), 2);
        assert_eq!(data.recent.destinations[0].path, raw);
        assert!(!data.recent.archives[0].missing);
        assert!(data.recent.archives[1].missing);
        assert_eq!(data.settings.folder_width, 236.);
        assert_eq!(data.session.tabs[0].path, raw);
        data.favorites.remove(&raw);
        data.recent.remove(&raw);
        assert!(data.favorites.folders.is_empty());
        assert!(data.recent.archives.iter().all(|item| item.path != raw));
    }
}
