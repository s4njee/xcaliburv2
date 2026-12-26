//! `xs pack` and `xs unpack` (FEAT-F21). They run with the xc that is built beside xs, or, where
//! there is none (or with `XS_TEST_XC=stub`), with a stand-in that does the same with tar.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Only what xs asks of xc, for .tar and .tar.gz.
const STUB: &str = r#"#!/bin/sh
trap 'exit 130' INT
what=$1; shift; dir=. policy= archive=-
while [ $# -gt 0 ]; do case $1 in
  --format) format=$2; shift 2;;
  --directory) dir=$2; shift 2;;
  --warnings-file) warned=$2; shift 2;;
  --color|--progress|--files-from|--level) shift 2;;
  --overwrite|--skip-existing) policy=$1; shift;;
  --dry-run) exit 0;;
  --*) shift;;
  *) archive=$1; shift;;
esac; done
if [ $what = create ]; then
  if tar --version | grep -q GNU; then tar --null --no-recursion -cf "$0.$$" -T -; else tar -cnf "$0.$$" --null -T -; fi || exit 4
  if [ $format = tar.gz ]; then gzip -c "$0.$$"; else cat "$0.$$"; fi; rm -f "$0.$$"; exit 0
fi
mkdir -p "$dir"; [ "$archive" = - ] || exec <"$archive"
cat >"$0.$$"; trap 'rm -f "$0.$$" "$0.$$.tar"' EXIT
if gzip -t "$0.$$" 2>/dev/null; then gzip -dc "$0.$$" >"$0.$$.tar"; else cp "$0.$$" "$0.$$.tar"; fi
tar -tf "$0.$$.tar" >/dev/null 2>&1 || exit 5
if [ -z "$policy" ]; then tar -tf "$0.$$.tar" | while read -r n; do [ ! -f "$dir/$n" ] || exit 6; done || exit 6; fi
[ "$policy" != --skip-existing ] || keep=-k
tar -xf "$0.$$.tar" $keep -C "$dir" 2>/dev/null || [ -n "$keep" ]
"#;

/// One test at a time: a program that is still being written cannot be started, and one that
/// another test starts meanwhile holds the file open for a moment.
static ONE: Mutex<()> = Mutex::new(());

struct Lab(tempfile::TempDir, #[allow(dead_code)] MutexGuard<'static, ()>);

impl Lab {
    fn new() -> Self {
        let one = ONE.lock().unwrap_or_else(|held| held.into_inner());
        let lab = Lab(tempfile::Builder::new().prefix("xs-archives").tempdir().unwrap(), one);
        let xs = support::xs_rs();
        // xs looks for xc beside itself.
        fs::create_dir(lab.path("bin")).unwrap();
        if fs::hard_link(xs, lab.path("bin/xs")).is_err() {
            fs::copy(xs, lab.path("bin/xs")).unwrap();
        }
        let real = xs.parent().unwrap().join("xc");
        if real.is_file() && std::env::var_os("XS_TEST_XC").is_none_or(|value| value != "stub") {
            symlink(real, lab.path("bin/xc")).unwrap();
        } else {
            lab.script("bin/xc", STUB);
        }
        // Each host has a folder of its own as its home; `gone` cannot be reached.
        lab.script("ssh", &format!("#!/bin/sh\nhost=$1; shift\n[ $host = gone ] && exit 255\nHOME='{0}/hosts/'$host; export HOME\ncd \"$HOME\" && exec sh -c \"$*\"\n", lab.0.path().display()));
        fs::create_dir_all(lab.path("hosts/nas")).unwrap();
        for (name, text) in [("src/a.txt", "a"), ("src/sub/b.log", "bb"), ("src/sub/-odd\nname", "odd"), ("src/keep/c", "ccc")] {
            fs::create_dir_all(lab.path(name).parent().unwrap()).unwrap();
            fs::write(lab.path(name), text).unwrap();
        }
        fs::create_dir(lab.path("src/empty")).unwrap();
        fs::set_permissions(lab.path("src/a.txt"), fs::Permissions::from_mode(0o640)).unwrap();
        symlink("a.txt", lab.path("src/link")).unwrap();
        lab
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn script(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).unwrap();
        fs::set_permissions(self.path(name), fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(self.path("bin/xs"));
        command.current_dir(self.0.path()).env("XSYNC_CONFIG", "").env("XSYNC_RSH", self.path("ssh")).stdin(Stdio::null());
        for (name, folder) in [("XDG_CACHE_HOME", "cache"), ("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data")] {
            command.env(name, self.path(folder));
        }
        command.args(args);
        command
    }

    fn xs(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    fn works(&self, args: &[&str]) -> String {
        let output = self.xs(args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    fn fails(&self, args: &[&str], code: i32, said: &str) {
        let output = self.xs(args);
        let text = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(code), "{args:?}: {text}");
        assert!(text.contains(said), "{args:?}: {text}");
    }

    fn names(&self, folder: &str) -> Vec<String> {
        let mut names: Vec<_> =
            fs::read_dir(self.path(folder)).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }
}

/// Every entry below `root`: its mode, and what it holds or points at.
fn tree(root: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut left = vec![root.to_path_buf()];
    while let Some(dir) = left.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let meta = fs::symlink_metadata(&path).unwrap();
            let what = if meta.is_symlink() {
                format!("-> {}", fs::read_link(&path).unwrap().display())
            } else if meta.is_dir() {
                left.push(path.clone());
                "folder".into()
            } else {
                format!("{:o} {}", meta.permissions().mode() & 0o777, fs::read_to_string(&path).unwrap())
            };
            found.insert(path.strip_prefix(root).unwrap().to_string_lossy().into_owned(), what);
        }
    }
    found
}

#[test]
fn a_folder_goes_into_an_archive_and_back() {
    let lab = Lab::new();
    let there = tree(&lab.path("src"));
    for (index, archive) in ["one.tar", "two.tar.gz", "nas:one.tar", "nas:~/two.tar.gz"].into_iter().enumerate() {
        // The folder itself, and what is in it.
        for (source, inside) in [("src", "src"), ("src/", "")] {
            let out = format!("out{index}{inside}");
            lab.works(&["pack", "--overwrite", source, archive]);
            lab.works(&["unpack", archive, &out]);
            assert_eq!(tree(&lab.path(&out).join(inside)), there, "{archive} from {source}");
        }
    }
    assert_eq!(lab.names("hosts/nas"), ["one.tar", "two.tar.gz"], "nothing else is left there");
    assert!(lab.names(".").iter().all(|name| !name.starts_with('.')), "{:?}", lab.names("."));
}

#[test]
fn filters_choose_what_goes_in() {
    let lab = Lab::new();
    fs::write(lab.path("src/.gitignore"), "keep/\n").unwrap();
    let args = ["pack", "--gitignore", "--exclude=*.log", "src/", "src/own.tar"];
    let named = lab.works(&[&args[..], &["-n"]].concat());
    assert_eq!(named.lines().collect::<Vec<_>>(), [".gitignore", "a.txt", "link", "empty", "sub", "sub/-odd\\#012name"]);
    assert!(!lab.path("src/own.tar").exists());
    lab.works(&args);
    // The archive that is replaced is not packed into the next.
    lab.works(&[&args[..], &["--overwrite"]].concat());
    lab.works(&["unpack", "src/own.tar", "out"]);
    assert_eq!(lab.names("out"), [".gitignore", "a.txt", "empty", "link", "sub"]);
    // Two sources, and one file.
    lab.works(&["pack", "src/a.txt", "src/sub", "two.tar"]);
    lab.works(&["unpack", "two.tar", "both"]);
    assert_eq!(lab.names("both"), ["a.txt", "sub"]);
}

#[test]
fn nothing_there_is_replaced_unasked() {
    let lab = Lab::new();
    for (archive, file) in [("a.tar", "a.tar"), ("nas:a.tar", "hosts/nas/a.tar")] {
        fs::write(lab.path(file), "precious").unwrap();
        lab.fails(&["pack", "src", archive], 25, "is there already");
        assert_eq!(fs::read_to_string(lab.path(file)).unwrap(), "precious");
        lab.works(&["pack", "--overwrite", "src", archive]);
        lab.works(&["unpack", archive, "out"]);
        fs::write(lab.path("out/src/a.txt"), "changed").unwrap();
        lab.fails(&["unpack", archive, "out"], 25, "nothing was changed");
        lab.works(&["unpack", "--skip-existing", archive, "out"]);
        assert_eq!(fs::read_to_string(lab.path("out/src/a.txt")).unwrap(), "changed");
        lab.works(&["unpack", "--overwrite", archive, "out"]);
        assert_eq!(fs::read_to_string(lab.path("out/src/a.txt")).unwrap(), "a");
        fs::remove_dir_all(lab.path("out")).unwrap();
        fs::create_dir(lab.path("folder.tar")).unwrap_or_default();
        lab.fails(&["pack", "--overwrite", "src", "folder.tar"], 1, "is a folder");
    }
    assert_eq!(lab.names("hosts/nas"), ["a.tar"]);
}

/// An ssh that is cut looks like an end to the shell at the other side, and to xc at this one.
#[test]
fn a_lost_connection_leaves_nothing() {
    let lab = Lab::new();
    lab.fails(&["pack", "src", "gone:a.tar"], 255, "connection");
    lab.fails(&["unpack", "gone:a.tar", "out"], 255, "connection");
    lab.works(&["pack", "src", "nas:a.tar"]);
    let ssh = fs::read_to_string(lab.path("ssh")).unwrap();
    // All but the last of what is sent arrives. The archive is whole; only the mark is not.
    lab.script("ssh", &ssh.replace("exec sh -c \"$*\"", "{ head -c 2000 | sh -c \"$*\"; }"));
    lab.fails(&["pack", "src", "nas:b.tar"], 12, "nothing is left of it");
    lab.fails(&["pack", "--overwrite", "src", "nas:a.tar"], 12, "nothing is left of it");
    // The whole archive comes, and then the connection fails.
    lab.script("ssh", &ssh.replace("exec sh -c \"$*\"", "{ sh -c \"$*\"; exit 255; }"));
    lab.fails(&["unpack", "nas:a.tar", "out"], 255, "connection");
    assert!(!lab.path("out/src").exists(), "{:?}", tree(&lab.path("out")));
    lab.script("ssh", &ssh);
    assert_eq!(lab.names("hosts/nas"), ["a.tar"]);
    lab.works(&["unpack", "nas:a.tar", "out"]);
    assert_eq!(tree(&lab.path("out/src")), tree(&lab.path("src")));
}

/// What xc cannot read makes the exit code 23, as in a copy, and the rest is packed.
#[test]
fn what_cannot_be_read_is_said() {
    let lab = Lab::new();
    // An xc that warns, whoever runs the test.
    fs::remove_file(lab.path("bin/xc")).unwrap();
    lab.script(
        "bin/xc",
        &STUB.replace(
            "if [ $what = create ]; then",
            "[ $what = extract ] || echo 'warning: a.txt' >\"$warned\"\nif [ $what = create ]; then",
        ),
    );
    lab.fails(&["pack", "src", "a.tar"], 23, "something was left out");
    lab.works(&["unpack", "a.tar", "out"]);
    // A folder that cannot be listed, which root could.
    fs::set_permissions(lab.path("src/sub"), fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(lab.path("src/sub")).is_err() {
        lab.script("bin/xc", STUB);
        lab.fails(&["pack", "--exclude=/src/sub/", "src", "nas:b.tar"], 0, "packed");
        lab.fails(&["pack", "src/", "nas:c.tar"], 23, "opendir");
    }
    fs::set_permissions(lab.path("src/sub"), fs::Permissions::from_mode(0o755)).unwrap();
}

/// It is unpacked as it arrives. Only a look at an archive that is elsewhere brings it here first.
#[test]
fn an_archive_is_encrypted_before_it_leaves() {
    let lab = Lab::new();
    lab.works(&["pack", "src", "nas:a.tar"]);
    lab.works(&["unpack", "-n", "nas:a.tar", "out"]);
    assert!(!lab.path("out").exists());
    if !lab.path("bin/xc").is_symlink() {
        return;
    }
    let mut key = Command::new(lab.path("bin/xc"));
    for (name, folder) in [("XDG_CACHE_HOME", "cache"), ("XDG_CONFIG_HOME", "config"), ("XDG_DATA_HOME", "data")] {
        key.env(name, lab.path(folder));
    }
    assert!(key.args(["key", "new", "me"]).output().unwrap().status.success());
    lab.works(&["pack", "--encrypt-to=me", "src", "nas:a.tar.zst.age"]);
    assert!(fs::read(lab.path("hosts/nas/a.tar.zst.age")).unwrap().starts_with(b"age-encryption.org/v1"));
    // Without a folder for temporary files, so there is no copy of it.
    let direct = lab.command(&["unpack", "nas:a.tar.zst.age", "out"]).env("TMPDIR", lab.path("none")).output().unwrap();
    assert!(direct.status.success(), "{direct:?}");
    assert_eq!(tree(&lab.path("out/src")), tree(&lab.path("src")));
    let whole = fs::read(lab.path("hosts/nas/a.tar.zst.age")).unwrap();
    fs::write(lab.path("hosts/nas/a.tar.zst.age"), &whole[..whole.len() - 20]).unwrap();
    lab.fails(&["unpack", "nas:a.tar.zst.age", "cut"], 23, "was not unpacked");
    assert!(!lab.path("cut/src").exists());
}

#[test]
fn a_damaged_archive_unpacks_nothing() {
    let lab = Lab::new();
    lab.works(&["pack", "src", "nas:a.tar.gz"]);
    let whole = fs::read(lab.path("hosts/nas/a.tar.gz")).unwrap();
    fs::write(lab.path("hosts/nas/a.tar.gz"), &whole[..whole.len() / 2]).unwrap();
    lab.fails(&["unpack", "nas:a.tar.gz", "out"], 23, "was not unpacked");
    assert!(!lab.path("out/src").exists());
}

#[test]
fn a_signal_stops_it_and_leaves_nothing() {
    let lab = Lab::new();
    // An xc that never ends, after some bytes.
    fs::remove_file(lab.path("bin/xc")).unwrap();
    lab.script("bin/xc", "#!/bin/sh\necho $$ > \"$0.pid\"; echo part; exec sleep 60\n");
    for (archive, folder) in [("a.tar", "."), ("nas:a.tar", "hosts/nas")] {
        let _ = fs::remove_file(lab.path("bin/xc.pid"));
        let mut child = lab.command(&["pack", "src", archive]).stderr(Stdio::null()).spawn().unwrap();
        let start = Instant::now();
        while !lab.names(folder).iter().any(|name| name.starts_with(".xs-pack.")) || !lab.path("bin/xc.pid").exists() {
            assert!(start.elapsed() < Duration::from_secs(20), "it never began");
            std::thread::sleep(Duration::from_millis(20));
        }
        Command::new("kill").arg("-TERM").arg(child.id().to_string()).status().unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(20));
        assert!(start.elapsed() < Duration::from_secs(40), "it waited for xc");
        // The other computer's shell ends a moment later.
        while lab.names(folder).iter().any(|name| name.starts_with(".xs-pack.")) {
            assert!(start.elapsed() < Duration::from_secs(40), "{:?}", lab.names(folder));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!lab.names(folder).contains(&"a.tar".into()));
        let pid = fs::read_to_string(lab.path("bin/xc.pid")).unwrap();
        assert!(!Command::new("kill").args(["-0", pid.trim()]).stderr(Stdio::null()).status().unwrap().success(), "xc goes on");
    }
}

/// xc undoes what it has unpacked, both when xs is told to stop and at a terminal's Ctrl-C,
/// which reaches the two of them.
#[test]
fn stopping_an_unpack_undoes_it() {
    let lab = Lab::new();
    for number in 0..300 {
        fs::write(lab.path(&format!("src/keep/{number}")), "x".repeat(9000)).unwrap();
    }
    lab.works(&["pack", "src", "nas:a.tar"]);
    let ssh = fs::read_to_string(lab.path("ssh")).unwrap();
    lab.script("ssh", &ssh.replace("exec sh -c \"$*\"", "{ sh -c \"$*\" | head -c 2000000; exec sleep 60; }"));
    for all in [false, true] {
        let mut command = lab.command(&["unpack", "nas:a.tar", "out"]);
        // The tests may run where SIGINT is ignored, as in a script's background job.
        // SAFETY: signal is async-signal-safe.
        unsafe {
            command.pre_exec(|| {
                libc::signal(libc::SIGINT, libc::SIG_DFL);
                Ok(())
            })
        };
        let mut child = command.process_group(0).stderr(Stdio::null()).spawn().unwrap();
        std::thread::sleep(Duration::from_millis(1500));
        let whom = if all { format!("-{}", child.id()) } else { child.id().to_string() };
        let start = Instant::now();
        Command::new("kill").args([if all { "-INT" } else { "-TERM" }, "--", &whom]).status().unwrap();
        assert_eq!(child.wait().unwrap().code(), Some(20));
        assert!(start.elapsed() < Duration::from_secs(20), "it waited for the other computer");
        let left = fs::read_dir(lab.path("out")).map_or(0, |dir| dir.count());
        assert_eq!(left, 0, "{:?}", lab.names("out"));
    }
}

#[test]
fn what_cannot_be_done_is_refused() {
    let lab = Lab::new();
    for (args, said) in [
        (&["pack", "a.tar"][..], "needs what to pack"),
        (&["pack", "src", "a.rar"], "must end in"),
        (&["pack", "-a", "src", "a.tar"], "does not work with -a"),
        (&["pack", "--delete", "src", "a.tar"], "does not work with --delete"),
        (&["pack", "nas:src", "a.tar"], "reads from this computer"),
        (&["pack", "src/a.txt", "src", "a.tar"], "only from one folder"),
        (&["pack", "src", "s3://bucket/a.tar"], "works with folders here and over ssh"),
        (&["pack", "src", "a.tar.zst.age"], "needs --encrypt-to"),
        (&["pack", "--encrypt-to=me", "src", "a.tar"], "ends in .age"),
        (&["unpack", "a.tar", "nas:out"], "writes on this computer"),
        (&["unpack", "--overwrite", "--skip-existing", "a.tar", "out"], "do not go together"),
    ] {
        lab.fails(args, 1, said);
    }
    lab.fails(&["pack", "missing", "a.tar"], 23, "");
    lab.fails(&["unpack", "missing.tar", "out"], 23, "missing.tar");
    lab.fails(&["unpack", "nas:missing.tar", "out"], 23, "no such file");
    fs::remove_file(lab.path("bin/xc")).unwrap();
    let output = lab.command(&["pack", "src", "a.tar"]).env("PATH", "/nowhere").output().unwrap();
    assert_eq!(output.status.code(), Some(4), "{output:?}");
    assert!(!lab.path("a.tar").exists());
}
