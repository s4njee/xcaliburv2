//! Tab for the paths in an archive (USE-3): `xc __complete`, and what bash and fish make of it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const XC: &str = env!("CARGO_BIN_EXE_xc");

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        fs::create_dir_all(root.join("p/docs/deep")).unwrap();
        fs::create_dir(root.join("p/empty")).unwrap();
        fs::write(root.join("p/docs/a file.txt"), "a").unwrap();
        fs::write(root.join("p/docs/deep/b"), "b").unwrap();
        fs::write(root.join("p/dot: colon"), "c").unwrap();
        fs::write(root.join("p/\x1b[2Jodd"), "d").unwrap();
        let fixture = Self(temp);
        for args in [
            &["create", "a.tar.gz", "p"][..],
            &["create", "an archive.zip", "p"],
            &["create", "dots.tar", "./p"],
        ] {
            let output = fixture.xc(args);
            assert!(output.status.success(), "{output:?}");
        }
        fixture
    }

    fn root(&self) -> &Path {
        self.0.path()
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(self.root())
            .env("XDG_CACHE_HOME", self.root().join("cache"))
            .env("XDG_CONFIG_HOME", self.root().join("config"))
            .env("XDG_DATA_HOME", self.root().join("data"));
        // The scripts call it by its name.
        let folder = Path::new(XC).parent().unwrap().to_owned();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let folders = std::iter::once(folder).chain(std::env::split_paths(&path));
        command.env("PATH", std::env::join_paths(folders).unwrap());
        command
    }

    fn xc(&self, args: &[&str]) -> Output {
        self.command(XC).args(args).output().unwrap()
    }

    /// What is offered after `line`, or None if that is not a path in an archive.
    fn asked(&self, line: &str) -> Option<Vec<String>> {
        let output = self.xc(&["__complete", "line", line]);
        assert!(output.stderr.is_empty(), "{output:?}");
        output.status.success().then(|| lines(&output))
    }
}

fn lines(output: &Output) -> Vec<String> {
    (String::from_utf8(output.stdout.clone()).unwrap().lines())
        .map(str::to_owned)
        .collect()
}

fn script(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../completions");
    root.join(name).canonicalize().unwrap()
}

#[test]
fn the_next_part_of_each_path_is_offered() {
    let fixture = Fixture::new();
    for archive in ["a.tar.gz", "'an archive.zip'", "dots.tar"] {
        let asked = |word: &str| fixture.asked(&format!("xc cat {archive} {word}")).unwrap();
        assert_eq!(asked(""), ["p/"]);
        assert_eq!(asked("p/"), ["p/docs/", "p/dot: colon", "p/empty/"]);
        assert_eq!(asked("p/docs/a"), ["p/docs/a file.txt"]);
        assert_eq!(asked("p/docs/a\\ f"), ["p/docs/a file.txt"]);
        assert_eq!(asked("./p/docs/d"), ["./p/docs/deep/"]);
        assert!(asked("absent").is_empty());
    }
    assert_eq!(fixture.asked("xc create a.tar.gz p"), None);
}

#[test]
fn an_archive_that_cannot_be_read_offers_nothing() {
    let fixture = Fixture::new();
    for args in [
        &["key", "new", "me"][..],
        &["create", "sealed.tar.zst.age", "p", "-r", "me"],
    ] {
        let output = fixture.xc(args);
        assert!(output.status.success(), "{output:?}");
    }
    fs::write(fixture.root().join("text"), "no archive").unwrap();
    for archive in ["sealed.tar.zst.age", "text", "absent.zip", "p"] {
        let offered = fixture.asked(&format!("xc extract {archive} "));
        assert_eq!(offered, Some(vec![]), "{archive}");
    }
}

/// What bash has at the end of `line`.
fn bash(fixture: &Fixture, line: &str) -> Vec<String> {
    let ask = r#"source "$1" 2>/dev/null; COMP_LINE="$2"; COMP_POINT=${#2}; read -ra COMP_WORDS <<< "$2"
COMP_CWORD=$((${#COMP_WORDS[@]} - 1)); word="${2##*[ :\'\"]}"
_xc_or_members xc "$word" "" 2>/dev/null; printf '%s\n' "${COMPREPLY[@]}""#;
    let output = (fixture.command("bash"))
        .args(["--norc", "-c", ask, "bash"])
        .arg(script("bash/xc"))
        .arg(line)
        .output()
        .unwrap();
    lines(&output)
}

#[test]
fn bash_offers_them() {
    if Command::new("bash").arg("--version").output().is_err() {
        return;
    }
    let fixture = Fixture::new();
    let offered = bash(&fixture, "xc cat a.tar.gz p/do");
    assert_eq!(offered, ["p/docs/", "p/dot:\\ colon"]);
    assert_eq!(
        bash(&fixture, "xc x a.tar.gz p/docs/"),
        ["p/docs/a\\ file.txt", "p/docs/deep/"]
    );
    // After the colon, bash puts back only the rest, and in quotes, what is given.
    assert_eq!(bash(&fixture, "xc cat a.tar.gz p/dot:"), ["\\ colon"]);
    assert_eq!(
        bash(&fixture, "xc cat a.tar.gz \"p/docs/a"),
        ["p/docs/a file.txt"]
    );
    // Other words are left to the rest of the script.
    assert!(bash(&fixture, "xc cat --verif").contains(&"--verify".to_owned()));
}

#[test]
fn fish_offers_them() {
    if Command::new("fish").arg("--version").output().is_err() {
        return;
    }
    let fixture = Fixture::new();
    let fish = |line: &str| {
        let output = (fixture.command("fish"))
            .args(["--no-config", "-c", "source $argv[1]; complete -C $argv[2]"])
            .arg(script("fish/xc.fish"))
            .arg(line)
            .output()
            .unwrap();
        lines(&output)
    };
    assert_eq!(fish("xc cat a.tar.gz p/d"), ["p/docs/", "p/dot: colon"]);
    assert_eq!(
        fish("xc cat 'an archive.zip' p/docs/a"),
        ["p/docs/a file.txt"]
    );
    assert!(fish("xc cat a.t").contains(&"a.tar.gz".to_owned()));
}
