//! WIN-C01 integration tests. All writes stay in disposable fixtures.

#![cfg(windows)]

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use xx_core::{
    Column, IconStyle, ViewSettings, ViewStore,
    frecency::Frecency,
    pinned::Pinned,
    searches::{SavedSearch, SavedSearches},
};

#[test]
fn native_path_round_trips_in_each_windows_text_store() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let folder = root.join(OsString::from_wide(&[0x61, 0xd800, 0x2e]));
    fs::create_dir(&folder)?;
    let file = folder.join(OsString::from_wide(&[0x62, 0xdc00, 0x20]));
    fs::write(&file, b"fixture")?;

    let mut pins = Pinned::open_in(tmp.path())?;
    assert!(pins.pin(&file));
    pins.set_section_hidden("drives", true);
    pins.save()?;
    let mut pins = Pinned::open_in(tmp.path())?;
    assert!(pins.section_hidden("drives"));
    let pinned = &pins.files[0];
    assert!(
        pinned
            .as_os_str()
            .encode_wide()
            .eq(file.as_os_str().encode_wide())
    );
    assert_eq!(fs::read(pinned)?, b"fixture");
    pins.unpin(&file);
    pins.save()?;
    assert!(Pinned::open_in(tmp.path())?.files.is_empty());

    let mut searches = SavedSearches::open_in(tmp.path())?;
    let saved = SavedSearch {
        name: "Pictures".into(),
        folder: folder.clone(),
        query: "size:>1GB".into(),
    };
    searches.add(saved.clone());
    searches.save()?;
    assert_eq!(SavedSearches::open_in(tmp.path())?.list, [saved]);
    searches.remove("Pictures");
    searches.save()?;
    assert!(SavedSearches::open_in(tmp.path())?.list.is_empty());

    let mut frecency = Frecency::open_in(tmp.path())?;
    frecency.visit(&folder, 1000);
    frecency.visit(&folder, 1001);
    frecency.save()?;
    assert_eq!(
        Frecency::open_in(tmp.path())?.top(1, 1002).as_slice(),
        std::slice::from_ref(&folder)
    );

    let mut views = ViewStore::open_in(tmp.path())?;
    let mut settings = ViewSettings::default();
    settings.set_column_width(Column::Size, 260);
    views.set(&folder, settings.clone());
    views.icon_style = IconStyle::Graphite;
    views.toggle_global(ViewSettings::default());
    views.save()?;
    let mut views = ViewStore::open_in(tmp.path())?;
    assert!(views.is_global());
    assert_eq!(views.icon_style, IconStyle::Graphite);
    views.toggle_global(ViewSettings::default());
    assert!(views.has_own(&folder));
    assert_eq!(views.get(&folder), settings);
    Ok(())
}

#[test]
fn windows_stores_refuse_to_overwrite_an_unrecognized_or_corrupt_file() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let old_pins = tmp.path().join("pinned.toml");
    fs::write(&old_pins, b"legacy data")?;
    let pins = Pinned::open_in(tmp.path())?;
    let searches = SavedSearches::open_in(tmp.path())?;
    let history = Frecency::open_in(tmp.path())?;
    let views = ViewStore::open_in(tmp.path())?;
    pins.save()?;
    assert_eq!(fs::read(old_pins)?, b"legacy data");

    let future = "path_format = 'xxp2-windows'\nfiles = []\nhidden_sections = []\n";
    let corrupt =
        "path_format = 'xxp1-windows'\n[[search]]\nname = 'test'\nfolder = 'broken'\nquery = ''\n";
    let malformed = "xxplorer-frecency-windows-v1\n4\t0\tbroken\n";
    let bad_views = "xxplorer-views-windows-v1\nunknown-settings\t\n";
    for (leaf, text) in [
        ("pinned.windows-v1.toml", future),
        ("searches.windows-v1.toml", corrupt),
        ("frecency.windows-v1", malformed),
        ("views.windows-v1", bad_views),
    ] {
        fs::write(tmp.path().join(leaf), text)?;
    }
    assert!(pins.save().is_err());
    assert!(searches.save().is_err());
    assert!(history.save().is_err());
    assert!(views.save().is_err());
    assert!(Pinned::open_in(tmp.path()).is_err());
    assert!(SavedSearches::open_in(tmp.path()).is_err());
    assert!(Frecency::open_in(tmp.path()).is_err());
    assert!(ViewStore::open_in(tmp.path()).is_err());
    assert_eq!(
        fs::read_to_string(tmp.path().join("pinned.windows-v1.toml"))?,
        future
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join("searches.windows-v1.toml"))?,
        corrupt
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join("frecency.windows-v1"))?,
        malformed
    );
    assert_eq!(
        fs::read_to_string(tmp.path().join("views.windows-v1"))?,
        bad_views
    );
    Ok(())
}

#[test]
fn invalid_native_frecency_path_does_not_replace_existing_state() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut frecency = Frecency::open_in(tmp.path())?;
    let valid = PathBuf::from(r"\\?\UNC\unused-server\share\existing");
    frecency.visit(&valid, 1000);
    frecency.save()?;
    frecency.visit(&PathBuf::from(r"C:relative"), 1001);
    assert!(frecency.save().is_err());
    assert_eq!(Frecency::open_in(tmp.path())?.top(10, 1002), [valid]);
    Ok(())
}
