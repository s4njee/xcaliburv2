use std::fs::{self, File};
use std::path::Path;
use xc_core::ErrorKind;
use xc_core::browse::{ArchiveIndex, EntryId, OpenOptions};
use xc_core::job::{Engine, Extract, ExtractSelected, ExtractionLimits, MemberSelector, Request};
use xc_core::questions::OnConflict;

fn fixture(path: &Path, entries: &[(&str, &[u8])]) {
    let mut archive = tar::Builder::new(File::create(path).unwrap());
    for (name, data) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(0o644);
        archive.append_data(&mut header, name, *data).unwrap();
    }
    archive.finish().unwrap();
}

fn request(archive: &Path, output: &Path) -> Extract {
    Extract {
        archive: archive.into(),
        destination: output.into(),
        conflicts: OnConflict::Replace,
        strip_components: 0,
        members: Vec::new(),
        keep_going: true,
    }
}

fn expect_limit(error: xc_core::Error, label: &str) {
    assert_eq!(
        error.kind(),
        &ErrorKind::LimitExceeded {
            limit: label.into()
        },
        "{error:#}",
    );
}

#[test]
fn preflight_bounds_declared_members_without_creating_the_destination() {
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("fixture.tar");
    fixture(&archive, &[("dir/one", b"abc"), ("dir/two", b"def")]);
    let destination = temp.path().join("out");
    for (name, configure) in [
        (
            "member count",
            (|limits: &mut ExtractionLimits| limits.entries = 1) as fn(&mut ExtractionLimits),
        ),
        ("member bytes", |limits| limits.member_bytes = 2),
        ("total expanded bytes", |limits| limits.total_bytes = 5),
        ("path bytes", |limits| limits.path_bytes = 6),
        ("path depth", |limits| limits.path_depth = 1),
        ("temporary bytes", |limits| limits.temporary_bytes = 2),
    ] {
        let mut limits = ExtractionLimits::default();
        configure(&mut limits);
        let engine = Engine::new().with_extraction_limits(limits);
        let error = engine
            .plan(Request::Extract(request(&archive, &destination)))
            .err()
            .expect("fixture exceeds the configured budget");
        expect_limit(error, name);
        assert!(!destination.exists());
    }
}

#[test]
fn selection_counts_all_headers_and_respects_limits_on_a_cached_index() {
    let temp = tempfile::tempdir().unwrap();
    let archive = temp.path().join("fixture.tar");
    fixture(&archive, &[("one", b"abc"), ("two", b"def")]);
    let destination = temp.path().join("out");
    let mut limits = ExtractionLimits::default();
    limits.entries = 1;
    let engine = Engine::new().with_extraction_limits(limits);
    let error = engine
        .plan(Request::ExtractSelected(ExtractSelected {
            extract: request(&archive, &destination),
            selection: vec![MemberSelector::Path("one".into())],
            re_root: false,
        }))
        .err()
        .expect("the whole index must fit the member budget");
    expect_limit(error, "member count");
    assert!(!destination.exists());

    let cache = xc_core::browse::IndexCache::new(temp.path().join("cache"));
    let options = OpenOptions::new().cache(cache);
    let full = ArchiveIndex::open_with(&archive, &options).unwrap();
    assert_eq!(full.len(), 2);
    let error = ArchiveIndex::open_with(&archive, &options.extraction_limits(limits)).unwrap_err();
    expect_limit(error, "member count");
}

#[test]
fn limits_expansion_and_actual_decoded_bytes() {
    use std::io::Write as _;
    let temp = tempfile::tempdir().unwrap();
    let plain = temp.path().join("fixture.tar");
    fixture(
        &plain,
        &[
            ("text", b"some ordinary content"),
            ("other", b"archive data"),
        ],
    );
    let archive = temp.path().join("fixture.tar.gz");
    let mut encoder = flate2::write::GzEncoder::new(
        File::create(&archive).unwrap(),
        flate2::Compression::default(),
    );
    encoder.write_all(&fs::read(&plain).unwrap()).unwrap();
    encoder.finish().unwrap();
    let destination = temp.path().join("out");

    let mut limits = ExtractionLimits::default();
    limits.decoded_bytes = 514;
    let engine = Engine::new().with_extraction_limits(limits);
    let error = engine
        .plan(Request::Extract(request(&archive, &destination)))
        .err()
        .unwrap();
    expect_limit(error, "decoded stream bytes");
    limits.decoded_bytes = ExtractionLimits::default().decoded_bytes;
    limits.expansion_ratio = 2;
    let engine = Engine::new().with_extraction_limits(limits);
    let error = engine
        .plan(Request::Extract(request(&archive, &destination)))
        .err()
        .unwrap();
    expect_limit(error, "expansion ratio");
    assert!(!destination.exists());
}

#[test]
fn rejects_decoder_memory_above_the_configured_limit() {
    use std::io::Write as _;
    let temp = tempfile::tempdir().unwrap();
    let plain = temp.path().join("fixture.tar");
    fixture(&plain, &[("text", b"ordinary archive contents")]);
    let archive = temp.path().join("fixture.tar.xz");
    let mut encoder = xz2::write::XzEncoder::new(File::create(&archive).unwrap(), 4);
    encoder.write_all(&fs::read(&plain).unwrap()).unwrap();
    encoder.finish().unwrap();
    let output = temp.path().join("out");
    let mut limits = ExtractionLimits::default();
    limits.decoder_memory_bytes = 256 << 10;
    let engine = Engine::new().with_extraction_limits(limits);
    let error = engine
        .plan(Request::Extract(request(&archive, &output)))
        .err()
        .unwrap();
    expect_limit(error, "decoder memory");
    assert!(!output.exists());
}

#[test]
fn nested_archives_inherit_the_outermost_depth_limit() {
    let temp = tempfile::tempdir().unwrap();
    let inner = temp.path().join("inner.tar");
    fixture(&inner, &[("file", b"content")]);
    let outer = temp.path().join("outer.tar");
    fixture(&outer, &[("inner.tar", &fs::read(&inner).unwrap())]);
    let mut limits = ExtractionLimits::default();
    limits.nesting_depth = 0;
    let options = OpenOptions::new().extraction_limits(limits);
    let index = ArchiveIndex::open_with(&outer, &options).unwrap();
    let error = index
        .open_member(EntryId(0), Engine::new().temp_area(), &OpenOptions::new())
        .unwrap_err();
    expect_limit(error, "nesting depth");
}
