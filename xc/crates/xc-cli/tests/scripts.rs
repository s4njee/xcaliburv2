//! What scripts rely on: no command waits for input that cannot come (backlog SCR-3), and an empty
//! pipe is named as such (XS-7).
use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

const XC: &str = env!("CARGO_BIN_EXE_xc");
const XCT: &str = env!("CARGO_BIN_EXE_xct");
const LIMIT: Duration = Duration::from_secs(10);

/// Run with standard input closed. A command that waits is killed, and fails the test.
fn run(root: &Path, program: &str, args: &[&str]) -> Output {
    let mut child = Command::new(program)
        .current_dir(root)
        .env("HOME", root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("PAGER", "cat")
        .args(args)
        .stdin(Stdio::null())
        .stdout(fs::File::create(root.join("stdout")).unwrap())
        .stderr(fs::File::create(root.join("stderr")).unwrap())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > LIMIT {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("{args:?} was still waiting after {LIMIT:?}");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    Output {
        status,
        stdout: fs::read(root.join("stdout")).unwrap(),
        stderr: fs::read(root.join("stderr")).unwrap(),
    }
}

fn commands(root: &Path) -> Vec<String> {
    let help = run(root, XC, &["--help"]);
    let help = String::from_utf8(help.stdout).unwrap();
    help.lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| !line.is_empty())
        .filter(|line| line.starts_with("  ") && !line.starts_with("   "))
        .map(|line| line.split_whitespace().next().unwrap().to_owned())
        .collect()
}

#[test]
fn no_command_waits_when_standard_input_is_closed() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::create_dir(root.join("p")).unwrap();
    fs::write(root.join("p/a"), "contents\n").unwrap();
    fs::write(root.join("pass"), "a synthetic password\n").unwrap();
    for args in [
        &["create", "a.tar.zst", "p", "--manifest"][..],
        &["create", "b.tar.zst", "p"],
        &[
            "create",
            "s.tar.age",
            "p",
            "--encrypt",
            "age",
            "--weak-ok",
            "--password-file",
            "pass",
        ],
        &["compress", "p/a", "raw.gz"],
    ] {
        let made = run(root, XC, args);
        assert!(made.status.success(), "{args:?}: {made:?}");
    }
    // One line at least for every command, so that a new one has to be added here.
    let cases: &[&[&str]] = &[
        &["create", "new.tar", "p"],
        &["create", "new.tar", "p"],
        &["create", "new.age", "p", "--encrypt", "age"],
        &["verify", "a.tar.zst"],
        &["sign", "a.tar.zst", "--key", "absent"],
        &["key", "list"],
        &["key", "new", "me", "--sign", "--protect"],
        &["rekey", "s.tar.age"],
        &["rekey", "s.tar.age", "--new-password-file", "pass"],
        &["manifest", "a.tar.zst"],
        &["convert", "a.tar.zst", "c.tar.gz"],
        &["convert", "a.tar.zst", "c.tar.age"],
        &["convert", "s.tar.age", "e.tar"],
        &["recompress", "a.tar.zst", "d.tar.zst"],
        &["append", "b.tar.zst", "pass"],
        &["add", "b.tar.zst", "pass"],
        &["rm", "b.tar.zst", "pass"],
        &["mv", "b.tar.zst", "p/a", "p/b"],
        &["grep", "contents", "a.tar.zst"],
        &["diff", "a.tar.zst", "a.tar.zst"],
        &["find", "--name", "a"],
        &["sum", "a.tar.zst"],
        &["catalog", "."],
        &["desktop", "remove"],
        &["list", "a.tar.zst"],
        &["list", "-"],
        &["list", "s.tar.age"],
        &["info", "a.tar.zst"],
        &["cat", "a.tar.zst", "p/a"],
        &["cat", "s.tar.age", "p/a"],
        &["view", "a.tar.zst", "p/a"],
        &["browse", "a.tar.zst"],
        &["extract", "a.tar.zst"],
        &["extract", "a.tar.zst"],
        &["extract", "s.tar.age", "-C", "out"],
        &["extract", "-"],
        &["compress", "p/a"],
        &["compress", "p/a"],
        &["compress", "-"],
        &["decompress", "raw.gz"],
        &["decompress", "raw.gz"],
        &["decompress", "-"],
        &["test", "a.tar.zst"],
        &["test", "s.tar.age"],
        &["worker"],
        &["config"],
        &["doctor"],
        &["help"],
        &["help", "formats"],
    ];
    for args in cases {
        run(root, XC, args);
    }
    for command in commands(root) {
        assert!(
            cases.iter().any(|args| args[0] == command),
            "add a case for xc {command}"
        );
    }
    for args in [
        &["-tf", "-"][..],
        &["-xf", "-"],
        &["-df", "-"],
        &["-tf", "a.tar.zst", "-w"],
        &["-xwf", "a.tar.zst"],
        &["-cwf", "e.tar", "p"],
        &["-xf", "a.tar.zst", "-M", "-C", "p"],
    ] {
        run(root, XCT, args);
    }
}

#[test]
fn an_empty_pipe_is_named_as_empty() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for (program, args) in [
        (XC, &["extract", "-"][..]),
        (XC, &["list", "-"]),
        (XC, &["list", "--json", "-"]),
        (XC, &["test", "-"]),
        (XCT, &["-x", "-f", "-"]),
        (XCT, &["-t", "-f", "-"]),
        (XCT, &["-t", "-z", "-f", "-"]),
    ] {
        let result = run(root, program, args);
        assert!(!result.status.success(), "{args:?}: {result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("no input: the archive is empty"),
            "{args:?}: {result:?}"
        );
    }
    fs::write(root.join("text"), "not an archive, but not empty\n").unwrap();
    let text = run(root, XC, &["list", "text"]);
    assert!(!String::from_utf8_lossy(&text.stderr).contains("no input"));
}
