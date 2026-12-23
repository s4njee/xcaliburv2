#![cfg(feature = "libarchive")]
//! Names keep the exact bytes they have on disk. libarchive decomposes them on macOS and
//! composes them elsewhere.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::ffi::OsStrExt;

use xc_core::archive::{self, Format};
use xc_core::browse::ArchiveIndex;
use xc_core::entry::Kind;
use xc_core::job::{Create, Engine, Request};

#[test]
fn composed_and_decomposed_names_are_stored_and_read_as_they_are() {
    // "é" as one character, "ï" as two, a Hangul syllable, and enough files for 7z to keep
    // sizes and checksums for each beside the names.
    let names = [
        "caf\u{e9}.txt",
        "nai\u{308}ve.txt",
        "\u{d55c}.txt",
        "plain.txt",
        "empty\u{e9}",
    ];
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("s\u{e9}");
    fs::create_dir(&source).unwrap();
    for name in names {
        let text = if name.starts_with("empty") { "" } else { name };
        fs::write(source.join(name), text).unwrap();
    }
    let targets = ["caf\u{e9}", "nai\u{308}ve"];
    for (n, target) in targets.iter().enumerate() {
        std::os::unix::fs::symlink(target, source.join(format!("link{n}"))).unwrap();
    }
    for format in [Format::Zip, Format::SevenZip] {
        let archive = temp.path().join(format!("{format:?}"));
        Engine::new()
            .run(Request::Create(Create {
                archive: archive.clone(),
                sources: vec![source.clone()],
                format: Some(format),
                level: None,
                overwrite: false,
            }))
            .into_outcome()
            .unwrap();

        let mut visited = Vec::new();
        let mut links = BTreeSet::new();
        archive::visit(&archive, |entry, _| {
            visited.push(entry.path.clone());
            if let Kind::Symlink(target) = &entry.kind {
                links.insert(target.as_os_str().as_bytes().to_vec());
            }
            Ok(())
        })
        .unwrap();
        let expected = targets.map(|target| target.as_bytes().to_vec());
        assert_eq!(links, BTreeSet::from(expected), "{format:?}");
        let visited: BTreeSet<_> = visited
            .iter()
            .map(|path| path.file_name().unwrap().as_bytes().to_vec())
            .collect();
        let index = ArchiveIndex::open(&archive).unwrap();
        let indexed: BTreeSet<_> = index
            .entries()
            .map(|info| info.name.rsplit('/').next().unwrap().as_bytes().to_vec())
            .collect();
        for name in names.iter().copied().chain(["s\u{e9}"]) {
            assert!(
                visited.contains(name.as_bytes()),
                "{format:?} {name:?}: {visited:?}"
            );
            assert!(
                indexed.contains(name.as_bytes()),
                "{format:?} {name:?}: {indexed:?}"
            );
        }
        for info in index.entries().filter(|info| info.name.ends_with(".txt")) {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut index.read(info.id).unwrap(), &mut text).unwrap();
            assert!(
                info.name.ends_with(&text),
                "{format:?} {:?}: {text:?}",
                info.name
            );
        }
    }
}
