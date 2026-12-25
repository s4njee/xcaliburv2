//! WIN-C01. Windows-only persistence tests. No network names are resolved.
#![cfg(windows)]

use std::{
    ffi::OsString,
    fs, io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::PathBuf,
};
use xx_core::{
    servers::{RecentServers, RememberedServer},
    tags::TagStore,
};

#[test]
fn tag_index_preserves_the_exact_native_file_and_keeps_the_linux_store() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let file = root.join(OsString::from_wide(&[0xd83d, 0xdc31, 0xd800, 46, 32]));
    fs::write(&file, b"tag fixture")?;
    fs::write(temp.path().join("tags.toml"), b"legacy tag list")?;

    let mut tags = TagStore::open_in(temp.path())?;
    assert!(tags.note(&file, "Blue", true));
    tags.tags[0].colour = 5;
    tags.save()?;
    let mut again = TagStore::open_in(temp.path())?;
    let loaded = again.find("blue").unwrap();
    assert_eq!(loaded.colour, 5);
    let path = loaded.paths.first().unwrap();
    assert!(
        path.as_os_str()
            .encode_wide()
            .eq(file.as_os_str().encode_wide())
    );
    assert_eq!(fs::read(path)?, b"tag fixture");
    again.forget("Blue");
    again.save()?;
    assert!(TagStore::open_in(temp.path())?.tags.is_empty());
    assert_eq!(fs::read(temp.path().join("tags.toml"))?, b"legacy tag list");
    assert_eq!(fs::read(file)?, b"tag fixture");
    Ok(())
}

#[test]
fn windows_recent_servers_keep_uri_and_verbatim_unc_separate() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let mut recent = RecentServers::open_in(temp.path())?;
    let old = temp.path().join("servers");
    fs::write(&old, b"smb://old.invalid/share\n")?;
    for i in 0..11 {
        recent.record(RememberedServer::new(
            &format!("smb://unit.invalid/share{i}"),
            None,
        )?);
    }
    let path =
        PathBuf::from(r"\\?\UNC\unit.invalid\share10").join(OsString::from_wide(&[0xdc00, 0x20]));
    let entry = RememberedServer::new("smb://unit.invalid/share10", Some(path.clone()))?;
    recent.record(entry.clone());
    recent.save()?;

    let loaded = RecentServers::open_in(temp.path())?;
    assert_eq!(loaded.entries().len(), 10);
    assert_eq!(loaded.entries()[0], entry);
    assert_eq!(loaded.entries()[9].address(), "smb://unit.invalid/share1");
    assert!(
        loaded.entries()[0]
            .unc()
            .unwrap()
            .as_os_str()
            .encode_wide()
            .eq(path.as_os_str().encode_wide())
    );
    let text = fs::read_to_string(temp.path().join("servers.windows-v1.toml"))?;
    assert!(text.contains("address = \"smb://unit.invalid/share10\""));
    assert!(text.contains("unc = \"xxp:"));
    assert_eq!(fs::read(old)?, b"smb://old.invalid/share\n");
    for invalid in [
        "smb://user:secret@unit.invalid/share",
        "smb://unit.invalid/share?password=secret",
        "smb://unit.invalid/x\nsmb://unit.invalid/y",
        "xxp:wrong-field",
    ] {
        assert!(RememberedServer::new(invalid, None).is_err());
    }
    assert!(RememberedServer::new("smb://unit.invalid/x", Some(r"C:\local".into())).is_err());
    Ok(())
}

#[test]
fn corrupt_foreign_or_credential_bearing_state_is_not_replaced() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let tags = TagStore::open_in(temp.path())?;
    let recent = RecentServers::open_in(temp.path())?;
    let tag_file = temp.path().join("tags.windows-v1.toml");
    let servers_file = temp.path().join("servers.windows-v1.toml");
    const BAD_TAGS: &str = "path_format = 'xxp2-windows'\n";
    const BAD_SERVERS: &str =
        "path_format = 'xxp1-windows'\n[[server]]\naddress = 'smb://u:p@unit.invalid/share'\n";
    fs::write(&tag_file, BAD_TAGS)?;
    fs::write(&servers_file, BAD_SERVERS)?;
    assert!(TagStore::open_in(temp.path()).is_err());
    assert!(RecentServers::open_in(temp.path()).is_err());
    assert!(tags.save().is_err());
    assert!(recent.save().is_err());
    assert_eq!(fs::read_to_string(&tag_file)?, BAD_TAGS);
    assert_eq!(fs::read_to_string(&servers_file)?, BAD_SERVERS);
    Ok(())
}
