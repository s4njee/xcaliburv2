//! WIN-R02. Read Linux persistence files captured before the Windows path codec.
#![cfg(target_os = "linux")]

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use xx_core::frecency::Frecency;
use xx_core::session::{Geometry, PaneView, SessionStore, TabState, WindowMode, WindowState};
use xx_core::tags::{KnownTag, TagStore};
use xx_core::{Column, IconStyle, SortKey, ViewMode, ViewSettings, ViewStore};

const NOW: u64 = 1_800_000_000;

fn raw_path() -> PathBuf {
    OsStr::from_bytes(b"/xxplorer-r02/project/byte-\xff\tname").into()
}

fn golden(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/linux-v1")
        .join(name)
}

fn read_fixture(name: &str, write: impl FnOnce(&Path)) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join(name);
    let fixture = golden(name);
    if std::env::var("XXPLORER_BLESS_LINUX_PERSISTENCE").as_deref() == Ok("1") {
        write(&copy);
        fs::create_dir_all(fixture.parent().unwrap()).unwrap();
        fs::copy(&copy, &fixture).unwrap();
    }
    // Readers may migrate an old store or truncate a torn file. Never run them on the golden.
    fs::copy(&fixture, &copy).unwrap_or_else(|error| panic!("{}: {error}", fixture.display()));
    (dir, copy)
}

fn windows() -> Vec<WindowState> {
    let raw = raw_path();
    vec![
        WindowState {
            tabs: vec![
                TabState::single("/xxplorer-r02".into()),
                TabState {
                    left: raw.clone(),
                    right: Some("/xxplorer-r02/Pictures".into()),
                    right_active: true,
                    split_ratio: 0.375,
                    left_view: PaneView {
                        selection: vec![raw.join("Résumé"), raw.join(OsStr::from_bytes(b"\xfe"))],
                        scroll: 144.5,
                    },
                    right_view: PaneView {
                        selection: vec!["/xxplorer-r02/Pictures/雪.png".into()],
                        scroll: 12.,
                    },
                    pinned: false,
                    disk_usage: false,
                },
            ],
            active_tab: 1,
            geometry: Some(Geometry {
                x: -480,
                y: 30,
                width: 1132,
                height: 748,
                mode: WindowMode::Maximized,
                display: None,
            }),
            sidebar_visible: false,
            native: None,
        },
        WindowState::single("/xxplorer-r02/Other".into()),
    ]
}

#[test]
fn linux_session_keeps_windows_tabs_panes_and_raw_paths() {
    let (_dir, file) = read_fixture("session.sqlite", |file| {
        SessionStore::open(file).unwrap().save(&windows()).unwrap();
    });
    assert_eq!(
        SessionStore::open(&file).unwrap().load().unwrap(),
        windows()
    );
}

fn custom_view() -> ViewSettings {
    let mut settings = ViewSettings::default();
    settings.mode = ViewMode::Columns;
    settings.sort.key = SortKey::Column(Column::Modified);
    settings.sort.descending = true;
    settings.columns = vec![Column::Kind, Column::Modified];
    settings.set_column_width(Column::Kind, 176);
    settings.set_pane_width(false, 288);
    settings
}

#[test]
fn linux_view_store_keeps_global_and_per_folder_settings() {
    let (_dir, file) = read_fixture("views", |file| {
        let mut views = ViewStore::load(file.to_owned());
        views.icon_style = IconStyle::Sonoma;
        views.set(&raw_path(), custom_view());
        views.toggle_global(ViewSettings::default());
        views.save().unwrap();
    });
    let mut views = ViewStore::load(file);
    assert_eq!(views.icon_style, IconStyle::Sonoma);
    assert!(views.is_global());
    assert_eq!(views.get(&raw_path()), ViewSettings::default());
    views.toggle_global(ViewSettings::default());
    assert!(!views.is_global());
    assert!(views.has_own(&raw_path()));
    assert_eq!(views.get(&raw_path()), custom_view());
}

#[test]
fn linux_tag_store_keeps_colour_slots_and_index_paths() {
    let tagged = Path::new("/xxplorer-r02/Résumé.txt");
    let raw = raw_path();
    let (_dir, file) = read_fixture("tags.toml", |file| {
        let mut tags = TagStore::load(file.to_owned());
        tags.note(tagged, "Work", true);
        tags.note(&raw, "Work", true);
        tags.note(tagged, "雪", true);
        tags.save().unwrap();
    });
    let tags = TagStore::load(file);
    assert_eq!(
        tags.tags,
        [
            KnownTag {
                name: "Work".into(),
                colour: 0,
                // The v1 reverse index writes text lossily. Freeze what the old file says,
                // not a claim that this index can reconstruct the original xattr path.
                paths: [
                    tagged.to_owned(),
                    "/xxplorer-r02/project/byte-�\tname".into()
                ]
                .into(),
                hidden: false,
            },
            KnownTag {
                name: "雪".into(),
                colour: 1,
                paths: [tagged.to_owned()].into(),
                hidden: false,
            },
        ]
    );
    assert_eq!(tags.find("work"), tags.tags.first());
}

#[test]
fn linux_frecency_keeps_raw_paths_rank_and_visit_time() {
    let recent = PathBuf::from("/xxplorer-r02/Recent");
    let old = raw_path();
    let (_dir, file) = read_fixture("frecency", |file| {
        let mut visits = Frecency::load(file.to_owned());
        for seconds in 0..3 {
            visits.visit(&old, NOW - 172_800 + seconds);
        }
        visits.visit(&recent, NOW - 60);
        visits.save().unwrap();
    });
    let visits = Frecency::load(file);
    assert_eq!(visits.top(2, NOW), [recent.clone(), old.clone()]);
    assert_eq!(visits.top(2, NOW + 8 * 86_400), [old, recent]);
}
