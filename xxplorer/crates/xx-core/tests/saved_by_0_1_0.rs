//! WIN-R02. What xxplorer 0.1.0 saved must still load. The samples in `fixtures/0.1.0` were
//! written by that release: copy this file into its source and run it there with
//! `XXPLORER_WRITE_SAMPLES=1` (`record_address` is `record` there). Never write them again with
//! newer code.

use std::fs;
use std::path::{Path, PathBuf};

use xx_core::config::{Accent, Click, Config, Density, Startup};
use xx_core::dates::DateStyle;
use xx_core::hidden::HiddenPrefs;
use xx_core::keymap::{Keymap, Preset};

/// A copy of the sample `name`, since loading may change a file.
fn sample(name: &str, write: impl FnOnce(PathBuf)) -> (tempfile::TempDir, PathBuf) {
    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/0.1.0");
    let sample = samples.join(name);
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join(name);
    if std::env::var_os("XXPLORER_WRITE_SAMPLES").is_some() {
        write(copy.clone());
        fs::create_dir_all(&samples).unwrap();
        fs::copy(&copy, &sample).unwrap();
    }
    fs::copy(&sample, &copy).unwrap_or_else(|e| panic!("{}: {e}", sample.display()));
    (dir, copy)
}

#[test]
fn settings() {
    let mut wanted = Config {
        accent: Accent::Custom([0x12, 0xab, 0xef]),
        density: Density::Compact,
        click: Click::Double,
        tooltips: false,
        dates: DateStyle::Absolute,
        font: Some("Résumé Sans".into()),
        hidden: HiddenPrefs {
            show: true,
            patterns: vec!["*.bak".into(), "雪*".into()],
            ..HiddenPrefs::default()
        },
        ..Config::default()
    };
    wanted.general.startup = Startup::Home;
    wanted.general.folders_first = !wanted.general.folders_first;
    wanted.general.record_recent = false;
    let (_dir, file) = sample("config.toml", |file| {
        Config::save_changes(&file, &Config::default(), &wanted).unwrap();
        Config::save_accent(&file, wanted.accent).unwrap();
        Config::save_density(&file, wanted.density).unwrap();
        Config::save_click(&file, wanted.click).unwrap();
        Config::save_dates(&file, wanted.dates).unwrap();
        Config::save_font(&file, false, wanted.font.as_deref()).unwrap();
    });
    let (read, problem) = Config::load(&file);
    assert!(problem.is_none(), "{problem:?}");
    assert_eq!(read.accent, wanted.accent);
    assert_eq!(read.density, wanted.density);
    assert_eq!(read.click, wanted.click);
    assert_eq!(read.tooltips, wanted.tooltips);
    assert_eq!(read.dates, wanted.dates);
    assert_eq!(read.font, wanted.font);
    assert_eq!(read.hidden, wanted.hidden);
    assert_eq!(read.general, wanted.general);
}

#[test]
fn keys() {
    let (_dir, file) = sample("keymap.toml", |file| {
        let mut keys = Keymap::load(file);
        keys.preset = Preset::Finder;
        keys.set("Rename", vec!["f2".into(), "ctrl-shift-r".into()]);
        keys.set("Trash", Vec::new());
        keys.save().unwrap();
    });
    let keys = Keymap::load(file);
    assert_eq!(keys.preset, Preset::Finder);
    let own: Vec<_> = keys.overrides.into_iter().collect();
    assert_eq!(
        own,
        [
            (
                "Rename".to_owned(),
                vec!["f2".to_owned(), "ctrl-shift-r".into()]
            ),
            ("Trash".to_owned(), Vec::new()),
        ]
    );
}

/// Windows keeps these in files of its own, in another form (`windows_text_state.rs`).
#[cfg(unix)]
mod paths {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    use xx_core::hidden::HiddenStore;
    use xx_core::libraries::{Libraries, Library};
    use xx_core::pinned::Pinned;
    use xx_core::searches::{SavedSearch, SavedSearches};
    use xx_core::servers::RecentServers;

    use super::*;

    const FOLDER: &str = "/samples/Résumés \"2026\"";

    #[test]
    fn libraries() {
        let (_dir, file) = sample("libraries.toml", |file| {
            let mut libraries = Libraries::load(file);
            libraries.add("Work", Path::new(FOLDER));
            libraries.add("Work", Path::new("/samples/雪"));
            libraries.save_to("Work", Path::new("/samples/雪"));
            libraries.save().unwrap();
        });
        assert_eq!(
            Libraries::load(file).list,
            [Library {
                name: "Work".into(),
                folders: vec![FOLDER.into(), "/samples/雪".into()],
                save_to: "/samples/雪".into(),
            }]
        );
    }

    #[test]
    fn saved_searches() {
        let search = SavedSearch {
            name: "Large “videos”".into(),
            folder: FOLDER.into(),
            query: "kind:video size:>1GB".into(),
        };
        let (_dir, file) = sample("searches.toml", |file| {
            let mut searches = SavedSearches::load(file);
            searches.add(search.clone());
            searches.save().unwrap();
        });
        assert_eq!(SavedSearches::load(file).list, [search]);
    }

    #[test]
    fn pinned_items() {
        let (_dir, file) = sample("pinned.toml", |file| {
            let mut pinned = Pinned::load(file);
            pinned.pin(Path::new(FOLDER));
            pinned.pin(Path::new("/samples/note.txt"));
            pinned.set_section_hidden("recent", true);
            pinned.save().unwrap();
        });
        let pinned = Pinned::load(file);
        assert!(pinned.is_pinned(Path::new(FOLDER)));
        assert!(pinned.is_pinned(Path::new("/samples/note.txt")));
        assert_eq!(pinned.files.len(), 2);
        assert!(pinned.section_hidden("recent"));
        assert!(!pinned.section_hidden("devices"));
    }

    #[test]
    fn recent_servers() {
        let (_dir, file) = sample("servers", |file| {
            let mut servers = RecentServers::load(file);
            servers.record_address("smb://nas.invalid/films");
            servers.record_address("sftp://me@host.invalid:2222/srv");
            servers.save().unwrap();
        });
        assert_eq!(
            RecentServers::load(file).addresses(),
            ["sftp://me@host.invalid:2222/srv", "smb://nas.invalid/films"]
        );
    }

    #[test]
    fn folders_that_show_hidden_items() {
        let raw = Path::new(OsStr::from_bytes(b"/samples/byte-\xff\tname"));
        let prefs = HiddenPrefs::default();
        let (_dir, file) = sample("hidden", |file| {
            let mut hidden = HiddenStore::load(file);
            hidden.set(raw, true, &prefs);
            hidden.set(Path::new(FOLDER), true, &prefs);
            hidden.save().unwrap();
        });
        let hidden = HiddenStore::load(file);
        assert!(hidden.shown(raw, &prefs));
        assert!(hidden.shown(Path::new(FOLDER), &prefs));
        assert!(!hidden.shown(Path::new("/samples"), &prefs));
    }
}
