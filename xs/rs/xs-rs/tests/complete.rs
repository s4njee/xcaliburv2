//! Tab for a path on another computer (UX-U26): `xs --complete-path`, and bash's use of it.

mod support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

struct Lab(tempfile::TempDir);

impl Lab {
    fn new() -> Self {
        let lab = Lab(tempfile::tempdir().unwrap());
        for folder in ["home/media/new films", "home/meals", "bin"] {
            fs::create_dir_all(lab.path().join(folder)).unwrap();
        }
        for file in ["home/memo.txt", "home/.hidden", "home/it's", "home/media/a:b", "home/bad\u{1b}[2J"] {
            fs::write(lab.path().join(file), "").unwrap();
        }
        // Its own arguments are kept, to see that ssh is told not to ask for anything.
        let ssh = "#!/bin/sh\necho \"$*\" >> \"$LAB/asked\"\nwhile case \"$1\" in -*) true;; *) false;; esac; do shift; done\nshift\ncd \"$LAB/home\" && exec sh -c \"$*\"\n";
        script(&lab.path().join("bin/ssh"), ssh);
        std::os::unix::fs::symlink(support::xs_rs(), lab.path().join("bin/xs")).unwrap();
        fs::create_dir_all(lab.path().join("config/xsync")).unwrap();
        fs::write(lab.path().join("config/xsync/places"), "films nas:media\n").unwrap();
        lab
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        let path = format!("{}:{}", self.path().join("bin").display(), std::env::var("PATH").unwrap());
        command
            .env("PATH", path)
            .env("LAB", self.path())
            .env_remove("XSYNC_CONFIG")
            .env("XDG_CONFIG_HOME", self.path().join("config"));
        command.env_remove("XSYNC_RSH").env_remove("RSYNC_RSH").current_dir(self.path());
        command
    }

    fn complete(&self, word: &str) -> Vec<String> {
        let output = self.command(support::xs_rs().to_str().unwrap()).args(["--complete-path", word]).output().unwrap();
        assert!(output.status.success() && output.stderr.is_empty(), "{word}: {output:?}");
        String::from_utf8(output.stdout).unwrap().lines().map(String::from).collect()
    }
}

fn script(path: &Path, text: &str) {
    fs::write(path, text).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn paths_on_another_computer_are_listed() {
    let lab = Lab::new();
    assert_eq!(lab.complete("nas:me"), ["nas:meals/", "nas:media/", "nas:memo.txt"]);
    assert_eq!(lab.complete("me@nas:~/media/"), ["me@nas:~/media/a:b", "me@nas:~/media/new films/"]);
    let whole = format!("nas:{}/home/mea", lab.path().display());
    assert_eq!(lab.complete(&whole), [format!("{whole}ls/")]);
    assert_eq!(lab.complete("nas:."), ["nas:.hidden"]);
    // Nothing with an escape code in its name.
    assert_eq!(lab.complete("nas:"), ["nas:it's", "nas:meals/", "nas:media/", "nas:memo.txt"]);
    // A place's own name stays.
    assert_eq!(lab.complete("films:n"), ["films:new films/"]);
    let asked = fs::read_to_string(lab.path().join("asked")).unwrap();
    assert!(asked.lines().all(|line| line.contains("-oBatchMode=yes") && line.contains("-oConnectTimeout=3")), "{asked}");
    fs::remove_file(lab.path().join("asked")).unwrap();
    for other in ["me", "-oProxyCommand=x:", "http://a/b", "nas::module/", "./a:b", "iroh:x/", ":x"] {
        assert_eq!(lab.complete(other), [""; 0], "{other}");
    }
    assert!(!lab.path().join("asked").exists(), "a host was asked");
}

#[test]
fn bash_puts_them_on_the_line() {
    let lab = Lab::new();
    let completions = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../completions/bash/xs");
    let tab = |line: &str| {
        let ask = r#"source "$1" 2>/dev/null; COMP_LINE="$2"; COMP_POINT=${#2}; read -ra COMP_WORDS <<< "$2"; COMP_CWORD=$((${#COMP_WORDS[@]} - 1))
_xs_or_remote xs "${COMP_WORDS[COMP_CWORD]}" "" 2>/dev/null; printf '%s\n' "${COMPREPLY[@]}""#;
        let output = lab.command("bash").args(["--norc", "-c", ask, "bash"]).arg(&completions).arg(line).output().unwrap();
        String::from_utf8(output.stdout).unwrap().lines().map(String::from).collect::<Vec<_>>()
    };
    assert_eq!(tab("xs -a nas:me"), ["meals/", "media/", "memo.txt"]);
    assert_eq!(tab("xs -a nas:media/n"), ["media/new\\ films/"]);
    assert_eq!(tab(r"xs -a nas:media/new\ f"), ["media/new\\ films/"]);
    assert_eq!(tab("xs -a nas:media/a:"), ["b"]);
    assert!(tab("xs --explain-c").contains(&"--explain-cmd".to_string()));
}
