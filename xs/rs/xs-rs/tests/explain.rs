//! `--explain=PATH` (UX-U21).

mod support;

use std::fs;
use std::process::{Command, Output};
use std::time::Duration;

#[test]
fn it_says_why_a_file_is_sent_or_is_not() {
    let lab = tempfile::tempdir().unwrap();
    let path = |name: &str| lab.path().join(name);
    fs::create_dir_all(path("src/sub")).unwrap();
    fs::create_dir_all(path("dst/sub")).unwrap();
    let old = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    let write = |name: &str, text: &str, later: u64| {
        fs::write(path(name), text).unwrap();
        fs::File::options().write(true).open(path(name)).unwrap().set_modified(old + Duration::from_secs(later)).unwrap();
    };
    for name in ["same", "size", "zone", "sub/deep"] {
        write(&format!("src/{name}"), "contents", 3600);
        write(
            &format!("dst/{name}"),
            if name == "size" { "more contents" } else { "contents" },
            if name == "zone" { 0 } else { 3600 },
        );
    }
    write("src/new", "x", 0);
    write("src/left.o", "x", 0);
    write("dst/extra", "x", 0);
    for remote in [false, true] {
        let run = |file: &str, options: &[&str]| -> Output {
            let mut command = Command::new(support::xs_rs());
            command
                .env("XSYNC_CONFIG", "")
                .args(["-rt", "--delete", "--exclude=*.o", &format!("--explain={file}")])
                .args(options);
            if remote {
                command.arg("-e").arg(support::fakessh()).arg(format!("--rsync-path={}", support::xs_rs().display()));
            }
            let host = if remote { "host:" } else { "" };
            command.arg(path("src/")).arg(format!("{host}{}", path("dst/").display())).output().unwrap()
        };
        for (file, options, said) in [
            ("same", &[][..], "same would not be sent: the size and the time are the same"),
            ("same", &["-c"], "same would not be sent: the contents are the same"),
            ("same", &["-I"], "same would be sent: the options ask to look at every file"),
            ("size", &[], "size would be sent: the size differs (13 there, 8 in the source)"),
            ("zone", &[], "zone would be sent: the source is 3,600 seconds newer"),
            ("new", &[], "new would be sent: it is not at the destination"),
            ("extra", &[], "extra would be deleted: it is not in the source"),
            ("deep", &[], "sub/deep would not be sent"),
        ] {
            let output = run(file, options);
            let text = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && text.starts_with(said) && text.lines().count() == 1,
                "{file} {options:?} remote {remote}: {output:?}"
            );
        }
        let output = run("left.o", &[]);
        assert!(
            output.status.code() == Some(23) && String::from_utf8_lossy(&output.stderr).contains("is no part of this copy"),
            "{output:?}"
        );
        assert!(!path("dst/new").exists() && path("dst/extra").exists());
    }
}
