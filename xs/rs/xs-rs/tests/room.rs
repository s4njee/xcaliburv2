//! What a copy says about the room at its destination (UX-U23), and `--confirm` (UX-U2).

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// A source of one small file, and one that no test machine has room for but that takes none.
fn trees() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir_all(root.path().join("src")).unwrap();
    fs::write(root.path().join("src/small"), "small").unwrap();
    fs::File::create(root.path().join("src/vast")).unwrap().set_len(15 << 40).unwrap();
    root
}

fn command(root: &Path, way: &str, args: &[&str]) -> Command {
    let xs = env!("CARGO_BIN_EXE_xs");
    let ssh = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh");
    let mut command = Command::new(xs);
    command.env("XSYNC_CONFIG", "").env("XSYNC_FALLBACK", "0").args(args).arg("-e").arg(ssh).arg(format!("--rsync-path={xs}"));
    let at = |remote: bool, dir: &str| format!("{}{}/{dir}/", if remote { "fake:" } else { "" }, root.display());
    command.arg(at(way == "pull", "src")).arg(at(way == "push", "dst"));
    command
}

fn run(root: &Path, way: &str, args: &[&str]) -> Output {
    command(root, way, args).stdin(Stdio::null()).output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn a_copy_that_will_not_fit_is_warned_about() {
    let trees = trees();
    let root = trees.path();
    for way in ["push", "pull", "local"] {
        let output = run(root, way, &["-an", "--no-clone"]);
        assert_eq!(output.status.code(), Some(0), "{way}: {}", text(&output.stderr));
        let warnings = text(&output.stderr);
        assert_eq!(
            warnings.matches("xs: warning: this may not fit: it needs 16.5T or more, and the destination has ").count(),
            1,
            "{way}: {warnings}"
        );
        assert!(text(&output.stdout).contains("the destination needs 16.5T more, and "), "{way}: {}", text(&output.stdout));
        assert!(text(&output.stdout).trim_end().ends_with(" is free: too little"), "{way}: {}", text(&output.stdout));

        let json = text(&run(root, way, &["-an", "--no-clone", "--progress=json"]).stderr);
        assert!(json.lines().last().unwrap().contains(&format!("\"bytes_needed\":{}", (15u64 << 40) + 5)), "{way}: {json}");

        let small = run(root, way, &["-an", "--no-clone", "--exclude=vast"]);
        assert_eq!(text(&small.stderr), "", "{way}");
        assert!(text(&small.stdout).trim_end().ends_with(" is free"), "{way}: {}", text(&small.stdout));
    }
}

#[test]
fn a_file_replaced_by_one_of_its_size_needs_no_more_room() {
    let trees = trees();
    let root = trees.path();
    fs::create_dir(root.join("dst")).unwrap();
    fs::File::create(root.join("dst/vast")).unwrap().set_len(15 << 40).unwrap();
    for (more, needs) in [(&["-anI"][..], "5B"), (&["-anbI"], "16.5T")] {
        let output = run(root, "push", more);
        assert!(text(&output.stdout).contains(&format!("the destination needs {needs} more")), "{}", text(&output.stdout));
    }
    // How much a sparse copy takes is not known.
    assert_eq!(text(&run(root, "push", &["-anbIS"]).stderr), "");
}

/// Run on a terminal, with `answer` typed at its question.
fn on_a_terminal(command: &Command, answer: &str) -> (i32, String) {
    const SCRIPT: &str = r#"
import os, pty, sys
answer, args = sys.argv[1], sys.argv[2:]
pid, terminal = pty.fork()
if pid == 0:
    os.execv(args[0], args)
seen, answered = b"", False
while True:
    try:
        read = os.read(terminal, 4096)
    except OSError:
        break
    if not read:
        break
    seen += read
    if b"[y/N] " in seen and not answered:
        answered = True
        os.write(terminal, answer.encode() + b"\n")
os.write(1, seen)
sys.exit(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]))
"#;
    let output = Command::new("python3")
        .args(["-c", SCRIPT, answer])
        .arg(command.get_program())
        .args(command.get_args())
        .envs(command.get_envs().filter_map(|(name, value)| Some((name, value?))))
        .output()
        .unwrap();
    (output.status.code().unwrap(), text(&output.stdout))
}

#[test]
fn confirm_asks_before_it_copies() {
    let trees = trees();
    let root = trees.path();
    let ask = |way: &str, answer: &str, args: &[&str]| {
        on_a_terminal(&command(root, way, &[&["--confirm", "-a"], args].concat()), answer)
    };
    for way in ["push", "pull", "local"] {
        let (code, said) = ask(way, "n", &["--exclude=vast"]);
        assert_eq!(code, 0, "{way}: {said}");
        assert!(
            said.contains("This would transfer 1 files (5B), delete 0.") && said.contains("nothing was copied"),
            "{way}: {said}"
        );
        assert!(!root.join("dst").exists(), "{way}");

        let (code, said) = ask(way, "y", &["--no-clone"]);
        assert_eq!(code, 11, "{way}: {said}");
        assert!(said.contains("it would not fit, so nothing was copied") && !said.contains("[y/N]"), "{way}: {said}");
        assert!(!root.join("dst").exists(), "{way}");

        let (code, said) = ask(way, "y", &["--exclude=vast"]);
        assert_eq!(code, 0, "{way}: {said}");
        assert_eq!(fs::read(root.join("dst/small")).unwrap(), b"small", "{way}");
        fs::remove_dir_all(root.join("dst")).unwrap();
    }
}

#[test]
fn confirm_needs_someone_to_ask() {
    let trees = trees();
    let output = run(trees.path(), "push", &["-a", "--confirm"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).starts_with("xs: --confirm needs a terminal"), "{}", text(&output.stderr));
    assert!(!trees.path().join("dst").exists());
}
