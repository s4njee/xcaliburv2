//! `--log-file`: rsync's log, written by the client whichever side sends, with the same
//! lines rsync writes: the file-list line, each changed item, diagnostics and the totals.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{SystemTime, UNIX_EPOCH};

fn xs_rs() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_xs"))
}

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

fn fixture(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("xs-logfile-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(root.join("src/sub")).unwrap();
    fs::write(root.join("src/a"), b"hello").unwrap();
    fs::write(root.join("src/sub/b"), b"world!").unwrap();
    std::os::unix::fs::symlink("a", root.join("src/link")).unwrap();
    root
}

#[derive(Clone, Copy, Debug)]
enum Way {
    Local,
    Push,
    Pull,
}

fn sync(root: &Path, way: Way, args: &[&str]) -> Output {
    let mut command = Command::new(xs_rs());
    command.env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0").args(args);
    command.arg(format!("--log-file={}", root.join("log").display()));
    let (src, dst) = (format!("{}/src/", root.display()), format!("{}/dst/", root.display()));
    let remote = ["-e".to_string(), fakessh().display().to_string(), format!("--rsync-path={}", xs_rs().display())];
    match way {
        Way::Local => command.arg(src).arg(dst),
        Way::Push => command.args(remote).arg(src).arg(format!("fake:{dst}")),
        Way::Pull => command.args(remote).arg(format!("fake:{src}")).arg(dst),
    };
    command.output().unwrap()
}

/// The log's lines without their `YYYY/MM/DD HH:MM:SS [pid] ` stamps (checked here), and
/// with the byte counts of the totals line as N.
fn log(root: &Path) -> Vec<String> {
    let text = fs::read_to_string(root.join("log")).unwrap();
    text.lines()
        .map(|line| {
            let (stamp, rest) = line.split_at(line.find("] ").expect(line) + 2);
            assert!(
                stamp.len() > 22 && stamp.as_bytes()[4] == b'/' && stamp.as_bytes()[19] == b' ' && stamp.as_bytes()[20] == b'[',
                "{line}"
            );
            if rest.starts_with("sent ") {
                let total = rest.rsplit(' ').next().unwrap();
                format!("sent N bytes  received N bytes  total size {total}")
            } else {
                rest.to_string()
            }
        })
        .collect()
}

#[test]
fn the_log_reads_as_rsyncs_in_every_direction() {
    for way in [Way::Local, Way::Push, Way::Pull] {
        let first = if matches!(way, Way::Pull) { "receiving file list" } else { "building file list" };

        // Quiet on stdout, but every new item and the totals are logged.
        let root = fixture("new");
        let output = sync(&root, way, &["-aq"]);
        assert!(output.status.success(), "{way:?}: {}", String::from_utf8_lossy(&output.stderr));
        assert!(output.stdout.is_empty(), "{way:?}");
        // A push itemizes a sent file as `<f`, as rsync does.
        let file = if matches!(way, Way::Push) { "<f+++++++++" } else { ">f+++++++++" };
        let expected = [
            first.to_string(),
            "cd+++++++++ ./".into(),
            format!("{file} a"),
            "cL+++++++++ link -> a".into(),
            "cd+++++++++ sub/".into(),
            format!("{file} sub/b"),
            "sent N bytes  received N bytes  total size 12".into(),
        ];
        assert_eq!(log(&root), expected, "{way:?}");

        // Nothing changed: nothing but the totals. A deletion is logged where rsync logs
        // it: always when this side deletes (a pull), with -v or -i otherwise.
        fs::remove_file(root.join("log")).unwrap();
        fs::write(root.join("dst/extra"), b"x").unwrap();
        // Writing `extra` moved dst/'s mtime to now; put it back, or a run that crosses a second
        // boundary also logs dst/'s time change (`.d..t...... ./`) (xcalibur plan.md, MONO-11).
        let src_time = fs::metadata(root.join("src")).unwrap().modified().unwrap();
        fs::File::open(root.join("dst")).unwrap().set_modified(src_time).unwrap();
        let output = sync(&root, way, &["-a", "--delete"]);
        assert!(output.status.success(), "{way:?}: {}", String::from_utf8_lossy(&output.stderr));
        let mut expected = vec![first, "sent N bytes  received N bytes  total size 12"];
        if matches!(way, Way::Pull) {
            expected.insert(1, "*deleting   extra");
        }
        assert_eq!(log(&root), expected, "{way:?}");
        let _ = fs::remove_dir_all(&root);

        // -v: "created directory", logged and printed; a dry run logs no regular file; the
        // format is the log's own.
        let root = fixture("verbose");
        let output = sync(&root, way, &["-anv", "--log-file-format=%o %n %l"]);
        assert!(output.status.success(), "{way:?}: {}", String::from_utf8_lossy(&output.stderr));
        let created = format!("created directory {}/dst", root.display());
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(&format!("\n{created}\n")),
            "{way:?}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let text = log(&root);
        assert_eq!(text[..2], [first.to_string(), created], "{way:?}");
        assert!(text.iter().any(|line| line.starts_with("send ./ ") || line.starts_with("recv ./ ")), "{way:?}: {text:?}");
        assert!(text.iter().any(|line| line.ends_with(" link 1")), "{way:?}: {text:?}");
        assert!(!text.iter().any(|line| line.contains(" a 5 ")), "{way:?}: {text:?}");
        assert!(text.last().unwrap().starts_with("total size is 12"), "{way:?}: {text:?}");
        assert!(!root.join("dst").exists(), "{way:?}");
        let _ = fs::remove_dir_all(&root);
    }
}

#[test]
fn a_log_that_cannot_be_opened_is_reported_and_ignored() {
    let root = fixture("bad");
    let mut command = Command::new(xs_rs());
    command
        .env("XSYNC_CONFIG", "")
        .env("XSYNC_FALLBACK", "0")
        .arg("-a")
        .arg(format!("--log-file={}/missing/log", root.display()));
    let output = command.arg(format!("{}/src/", root.display())).arg(format!("{}/dst/", root.display())).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("failed to open log-file") && stderr.contains("Ignoring \"log file\" setting."), "{stderr}");
    assert_eq!(fs::read(root.join("dst/a")).unwrap(), b"hello");
    let _ = fs::remove_dir_all(&root);
}
