#![cfg(target_os = "macos")]

use std::fs;
use std::os::macos::fs::MetadataExt;
use std::process::Command;

#[test]
fn pax_round_trips_bsd_flags_and_quarantine() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("input");
    let quarantine = b"0083;00000000;xc fixture;";
    fs::write(&input, b"data fork").unwrap();
    xattr::set(&input, "com.apple.quarantine", quarantine).unwrap();
    assert!(
        Command::new("chflags")
            .arg("nodump,hidden")
            .arg(&input)
            .status()
            .unwrap()
            .success()
    );

    fs::create_dir(temp.path().join("out")).unwrap();
    for args in [
        &["-cf", "metadata.tar", "--xattrs", "input"][..],
        &["-xf", "metadata.tar", "--xattrs", "-C", "out"][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_xct"))
            .current_dir(temp.path())
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    let file = temp.path().join("out/input");
    assert_eq!(fs::read(&file).unwrap(), b"data fork");
    let mask = libc::UF_NODUMP | libc::UF_HIDDEN;
    assert_eq!(fs::metadata(&file).unwrap().st_flags() & mask, mask);
    assert_eq!(
        xattr::get(&file, "com.apple.quarantine")
            .unwrap()
            .as_deref(),
        Some(quarantine.as_slice())
    );
}
