//! Writes the starting inputs: archives xc makes here, and the fixtures its tests read.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{FileExt, symlink};
use std::path::{Path, PathBuf};
use xc_core::archive::{Format, visit};
use xc_core::browse::{IndexCache, OpenOptions};
use xc_core::codec::Filter;
use xc_core::job::{self, Create, Request};
use xc_core::progress::Progress;
use xc_core::stream::frame::{FrameSettings, FramedEncoder};

#[path = "fuzz_targets/common.rs"]
mod common;

fn main() {
    let corpus = PathBuf::from(std::env::args_os().nth(1).expect("the corpus directory"));
    let save = |target: &str, name: &str, bytes: &[u8]| {
        let dir = corpus.join(target);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(name), bytes).unwrap();
    };
    let archive = |name: &str, bytes: &[u8]| {
        for target in ["index", "stream", "extract"] {
            save(target, name, bytes);
        }
    };

    // The lengths are right, and the contents are not: decoding doesn't check them.
    let minisign = b"untrusted comment: x\nAAAA\ntrusted comment: xc manifest v1\nAAAA\n";
    for version in 1..=3u8 {
        let mut bytes = [&b"XCMFSIG\0"[..], &[version]].concat();
        if version > 1 {
            bytes.extend([&b"Ed"[..], &[1; 40], &[2; 1952]].concat());
            bytes.extend([3; 48].iter().filter(|_| version == 3));
            bytes.extend(b"\x05\0a.tar");
        }
        bytes.extend((minisign.len() as u16).to_le_bytes());
        bytes.extend(minisign);
        bytes.extend([4; 3309]);
        bytes.extend([5; 35_664].iter().filter(|_| version == 3));
        save("signature", &format!("v{version}"), &bytes);
    }

    let work = common::work().join("seeds");
    fs::create_dir_all(work.join("t/dir")).unwrap();
    fs::write(work.join("t/a"), "some text\n".repeat(50)).unwrap();
    // A name that needs a PAX or GNU long-name record.
    fs::write(work.join("t/dir").join("long-".repeat(30)), "long").unwrap();
    fs::hard_link(work.join("t/a"), work.join("t/hard")).unwrap();
    symlink("../a", work.join("t/dir/link")).unwrap();
    let sparse = fs::File::create(work.join("t/sparse")).unwrap();
    sparse.set_len(1 << 20).unwrap();
    sparse.write_all_at(b"data after a hole", 1 << 19).unwrap();
    std::env::set_current_dir(&work).unwrap();

    let filters = [
        Filter::Gzip,
        Filter::Bzip2,
        Filter::Xz,
        Filter::Zstd,
        Filter::Lz4,
    ];
    let mut formats = vec![("tar", Format::Tar(Filter::None))];
    formats.extend(
        ["tar.gz", "tar.bz2", "tar.xz", "tar.zst", "tar.lz4"]
            .into_iter()
            .zip(filters.map(Format::Tar)),
    );
    if cfg!(feature = "libarchive") {
        formats.extend([("zip", Format::Zip), ("7z", Format::SevenZip)]);
    }
    for (name, format) in formats {
        let path = work.join(format!("a.{name}"));
        let request = Request::Create(Create {
            archive: path.clone(),
            // Neither ZIP nor 7z holds hard links, so they get one file.
            sources: vec![if matches!(format, Format::Tar(_)) {
                "t".into()
            } else {
                "t/dir".into()
            }],
            format: Some(format),
            level: None,
            overwrite: true,
        });
        job::run(&request, None, &Progress::default()).expect(name);
        visit(&path, |_, _| Ok(())).expect(name);
        archive(name, &fs::read(path).unwrap());
    }

    for (choice, filter) in filters.into_iter().enumerate() {
        let mut encoder = filter.encoder(vec![choice as u8], None).unwrap();
        encoder.write_all(&b"text to compress ".repeat(20)).unwrap();
        save("codec", &choice.to_string(), &encoder.finish().unwrap());
    }
    for (choice, filter) in [Filter::Zstd, Filter::Xz].into_iter().enumerate() {
        let mut settings = FrameSettings::new(filter);
        settings.frame_size = Some(1000);
        let mut encoder = FramedEncoder::new(vec![choice as u8, 0x80], settings).unwrap();
        encoder
            .write_all(&b"text to compress ".repeat(200))
            .unwrap();
        save("frames", &choice.to_string(), &encoder.finish().unwrap().0);
    }

    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crates");
    for dir in ["xc-core/tests/fixtures", "xc-cli/tests/fixtures"] {
        for file in fs::read_dir(crates.join(dir)).unwrap() {
            let file = file.unwrap();
            let name = file.file_name().into_string().unwrap();
            let size = file.metadata().unwrap().len();
            let kind = name.rsplit('.').next().unwrap();
            if ["7z", "zip", "tar", "rar", "cab", "lzh", "rpm"].contains(&kind) && size < 65_536 {
                archive(&name, &fs::read(file.path()).unwrap());
            }
        }
    }
    save(
        "manifest",
        "v1",
        &fs::read(crates.join("xc-core/tests/fixtures/manifest/v1.jsonl")).unwrap(),
    );

    let listing = fs::read(crates.join("xc-cli/tests/fixtures/listing.tar")).unwrap();
    let dir = work.join("cache");
    let options = OpenOptions::new().cache(IndexCache::new(&dir));
    common::open(&listing, Some("same"), &options).expect("the fixture opens");
    let file = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
    save(
        "cache",
        "listing",
        &fs::read(file).unwrap()[common::IDENTITY..],
    );

    save("age", "header", b"age-encryption.org/v1\n-> X25519 TEiF0ypqr+bpvcqXNyCVJpL7OuwPdVwPL7KQEbFDOCc\nEmECAEcKN+n/Vs9SbWiV+Hu0r+E8R77DdWYyd83nw7U\n--- Vn+54jqiiUCE+WZcEVY3f1sqHjlu/z1LCQ/T7Xm7qI0\n");
    save(
        "age",
        "recipient",
        b"# a comment\nage1zvkyg2lqzraa2lnjvqej32nkuu0ues2s82hzrye869xeexvn73equnujwj\n",
    );
}
