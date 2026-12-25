//! Extraction. Whatever the archive says, nothing may appear or change outside the destination.
#![no_main]

use libfuzzer_sys::fuzz_target;
use std::fs;
use xc_core::job::{self, ConflictPolicy, Extract, ExtractSelected, Limits, Request};
use xc_core::progress::Progress;

mod common;

fuzz_target!(|bytes: &[u8]| {
    extract(bytes, false);
    extract(bytes, true);
});

fn extract(bytes: &[u8], salvage: bool) {
    let work = common::work().join("extract");
    let _ = fs::remove_dir_all(&work);
    fs::create_dir_all(work.join("beside")).unwrap();
    fs::write(work.join("beside/kept"), "kept").unwrap();
    fs::write(work.join("archive"), bytes).unwrap();
    let extract = Extract {
        archive: work.join("archive"),
        destination: work.join("out"),
        conflicts: ConflictPolicy::Replace,
        strip_components: 0,
        members: Vec::new(),
        keep_going: true,
        limits: Limits {
            members: Some(200),
            total_bytes: Some(common::MOST),
            ..Limits::default()
        },
    };
    let request = if salvage {
        Request::Salvage(ExtractSelected {
            extract,
            selection: Vec::new(),
            re_root: false,
            flatten: false,
            special_permissions: Default::default(),
            matching: Default::default(),
        })
    } else {
        Request::Extract(extract)
    };
    let _ = job::run(&request, None, &Progress::default());

    let names = |dir| {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let mut around = names(work.clone());
    around.retain(|name| name != "out");
    assert_eq!(around, ["archive", "beside"]);
    assert_eq!(names(work.join("beside")), ["kept"]);
    assert_eq!(fs::read(work.join("beside/kept")).unwrap(), b"kept");
    assert_eq!(fs::read(work.join("archive")).unwrap(), bytes);
}
