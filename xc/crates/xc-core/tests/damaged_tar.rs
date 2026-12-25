//! A tar with any byte of its headers changed is damaged, never an unclassified failure.
use std::fs;
use std::io;
use xc_core::archive;

#[test]
fn a_changed_header_byte_is_damage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.tar");
    let mut good = Vec::new();
    let mut add = |name: &str, kind: u8, link: &str, body: &[u8]| {
        let mut header = tar::Header::new_ustar();
        header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
        header.set_entry_type(tar::EntryType::new(kind));
        if !link.is_empty() {
            header.set_link_name(link).unwrap();
        }
        header.set_mode(0o644);
        header.set_mtime(1_700_000_000);
        header.set_size(body.len() as u64);
        header.set_cksum();
        good.extend_from_slice(header.as_bytes());
        good.extend_from_slice(body);
        good.resize(good.len().next_multiple_of(512), 0);
    };
    let sparse = b"22 GNU.sparse.major=1\n22 GNU.sparse.minor=0\n\
        26 GNU.sparse.name=sparse\n29 GNU.sparse.realsize=10000\n";
    add(
        "pax",
        b'x',
        "",
        b"30 mtime=1700000000.123456789\n12 path=one\n",
    );
    add("one", b'0', "", b"contents");
    add("pax", b'x', "", sparse);
    let mut body = b"1\n5000\n4\n".to_vec();
    body.resize(512, 0);
    body.extend_from_slice(b"data");
    add("sparse", b'0', "", &body);
    add("link", b'2', "one", b"");
    good.resize(good.len() + 1024, 0);
    let read = |bytes: &[u8]| {
        fs::write(&path, bytes).unwrap();
        archive::visit(&path, |_, data| {
            io::copy(data, &mut io::sink())?;
            Ok(())
        })
    };
    read(&good).unwrap();

    let mut other = std::collections::BTreeSet::new();
    // The first header says what the file is.
    for at in 512..good.len() - 1024 {
        for change in [0x01, 0x5a] {
            let mut bad = good.clone();
            bad[at] ^= change;
            // With a right checksum too, so that the fields themselves are looked at.
            for fix in [false, true] {
                if fix {
                    let block = at / 512 * 512;
                    let mut header = tar::Header::new_old();
                    header
                        .as_mut_bytes()
                        .copy_from_slice(&bad[block..block + 512]);
                    header.set_cksum();
                    bad[block..block + 512].copy_from_slice(header.as_bytes());
                }
                if let Err(error) = read(&bad)
                    && !matches!(error.code(), "corrupt" | "truncated" | "limit_exceeded")
                {
                    other.insert(format!("{}: {error:#}", error.code()));
                }
            }
        }
    }
    assert!(other.is_empty(), "{other:#?}");
}
