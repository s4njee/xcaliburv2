//! WIN-U03. The public report is readable ncdu JSON, not a native-path cache.
#![cfg(windows)]

use std::{
    ffi::OsString,
    fs, io,
    os::windows::ffi::OsStringExt,
    sync::{Arc, atomic::AtomicBool},
};
use xx_du::{ROOT, ScanOptions, SizeMode, ncdu, scan_path, verify};

#[test]
fn round_trip_native_names_and_hardlinks_without_invalid_unicode() -> io::Result<()> {
    let tmp = tempfile::tempdir()?;
    let raw_root = OsString::from_wide(&[b'r' as u16, 0xd800, b'~' as u16, 46, 32]);
    let root = tmp.path().canonicalize()?.join(raw_root);
    fs::create_dir(&root)?;
    let a = root.join("a");
    let b = root.join("🚀");
    fs::create_dir(&a)?;
    fs::create_dir(&b)?;
    let raw = OsString::from_wide(&[0xd800, 46, 32]);
    let quoted = a.join(&raw);
    let collision = a.join("~uD800~. ");
    let link = b.join("physical-alias");
    fs::write(&quoted, vec![8; 8_192])?;
    fs::write(&collision, b"literal marker")?;
    fs::hard_link(&quoted, &link)?;

    let live = scan_path(
        &root,
        &ScanOptions::default(),
        &Arc::new(AtomicBool::new(false)),
        |_, _| {},
    );
    assert!(live.info.complete, "{:?}", live.errors);
    let mut report = Vec::new();
    ncdu::export(&live, &mut report)?;
    let unicode = std::str::from_utf8(&report).unwrap();
    assert!(
        unicode.contains("~uD800~. ") && unicode.contains("~~uD800~~. ") && unicode.contains('🚀')
    );
    serde_json::from_slice::<serde_json::Value>(&report).unwrap();

    let restored = ncdu::import(&report).unwrap();
    assert_eq!(restored.info.root, root);
    assert!(restored.info.imported);
    assert_ne!(restored.dev(ROOT), live.dev(ROOT));
    assert_eq!(restored.name_os(restored.find(&quoted).unwrap()), raw);
    assert_eq!(restored.path(restored.find(&collision).unwrap()), collision);
    let same_id = restored.hardlink(restored.find(&quoted).unwrap()).unwrap();
    assert_eq!(
        same_id,
        restored.hardlink(restored.find(&link).unwrap()).unwrap()
    );
    assert_eq!(same_id.1, 2);
    assert_eq!(restored.items(ROOT), live.items(ROOT));
    for mode in [SizeMode::Apparent, SizeMode::Allocated] {
        for path in [&root, &a, &b, &quoted, &collision, &link] {
            assert_eq!(
                restored.size(restored.find(path).unwrap(), mode),
                live.size(live.find(path).unwrap(), mode)
            );
        }
    }
    let mut again = Vec::new();
    ncdu::export(&restored, &mut again)?;
    assert_eq!(report, again);
    assert!(verify::prepare_delete(&restored, restored.find(&quoted).unwrap()).is_err());
    assert!(quoted.exists());

    if let Some(file) = std::env::var_os("XXDU_INTEROP_FIXTURE") {
        fs::write(file, report)?;
    }
    Ok(())
}

#[test]
fn reads_unmarked_ncdu_without_guessing_native_escapes() {
    let t = ncdu::import(
        br#"[1,2,{},[{"name":"/tmp","dev":18446744073709551615},
        {"name":"~uD800~","mtime":-9223372036854775808,"asize":4,"ino":8,"nlink":2},
        {"name":"\ud83d\ude80","asize":4,"ino":8,"nlink":2}]]"#,
    )
    .unwrap();
    assert_eq!(t.dev(ROOT).unwrap().serial, u64::MAX);
    let mut kids = t.children(ROOT);
    assert_eq!(t.name_os(kids.next().unwrap()), "~uD800~");
    assert_eq!(t.name_os(kids.next().unwrap()), "🚀");
    assert_eq!(t.size(ROOT, SizeMode::Apparent), 4);
}

#[test]
fn rejects_ambiguous_paths_and_corrupt_reports() {
    for invalid in [
        br#"[1,2,{},[{"name":"/tmp"},{"name":".."}]]"#.as_slice(),
        br#"[1,2,{},[{"name":"/tmp"},{"name":"C:\\elsewhere"}]]"#,
        br#"[1,2,{},[{"name":"/tmp"},{"name":"path/name"}]]"#,
        br#"[1,2,{},[{"name":"/tmp"},{"name":"one"},{"name":"one"}]]"#,
        br#"[1,2,{},[{"name":"/tmp"},{"name":"one","asize":9223372036854775808}]]"#,
        br#"[1,2,{},[{"name":"/tmp"},{"name":"one","asize":9223372036854775807},{"name":"two","asize":9223372036854775807},{"name":"three","asize":10}]]"#,
        br#"[1,2,{},[{"name":"/tmp"},{"name":"one","asize":1,"ino":1,"nlink":2},{"name":"two","asize":2,"ino":1,"nlink":2}]]"#,
        br#"[1,2,{},[{"name":"/tmp"},{"name":"\ud800"}]]"#,
        br#"[1,2,{"xxplorer_windows_names":"future"},[{"name":"/tmp"}]]"#,
        br#"[1,2,{"xxplorer_windows_names":"utf16-surrogate-escape-v1"},[{"name":"/tmp"},{"name":"~u0000~"}]]"#,
        br#"[1,2,{},[{"name":"/tmp"},]]"#,
        br#"[1,2,{},[{"name":"/tmp"}]]{}"#,
    ] {
        assert!(ncdu::import(invalid).is_err(), "accepted {:?}", String::from_utf8_lossy(invalid));
    }
}
