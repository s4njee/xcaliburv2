//! What a confined process can still do (DD6.2). Each case runs in a process of its own, because
//! nothing gives the rights back.

use std::fs;
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use xc_core::sandbox::{Left, Plan};

const ROOT: &str = "XC_TEST_SANDBOX";

/// Runs `test` again with `root`, where it is confined.
fn alone(test: &str, root: &Path) {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture"])
        .env(ROOT, root)
        .env("TMPDIR", root.join("tmp"))
        .output()
        .unwrap();
    let told = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "{told}{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(told.contains("1 passed"), "{told}");
}

/// A home with a key, an archive with a manifest beside it, and a folder with a file in it.
fn home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let at = |name: &str| home.path().join(name);
    for folder in [".ssh", "dl", "full", "tmp"] {
        fs::create_dir(at(folder)).unwrap();
    }
    for file in [
        ".ssh/id",
        "dl/x.tar",
        "dl/x.tar.manifest",
        "dl/other",
        "full/mine",
    ] {
        fs::write(at(file), file).unwrap();
    }
    home
}

fn no<T>(result: std::io::Result<T>, what: &str) {
    let Err(error) = result else {
        panic!("{what} was allowed");
    };
    // Moving a file out of reach is refused as if it went to another disk.
    let refused = [libc::EPERM, libc::EACCES, libc::EXDEV];
    assert!(
        error
            .raw_os_error()
            .is_some_and(|code| refused.contains(&code)),
        "{what}: {error}"
    );
}

#[test]
fn only_the_archive_and_the_destination_are_in_reach() {
    let Some(root) = std::env::var_os(ROOT) else {
        let home = home();
        alone(
            "only_the_archive_and_the_destination_are_in_reach",
            home.path(),
        );
        // The destination was made for nothing.
        assert!(!home.path().join("out").exists());
        assert_eq!(fs::read(home.path().join(".ssh/id")).unwrap(), b".ssh/id");
        return;
    };
    let root = Path::new(&root);
    let at = |name: &str| root.join(name);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let mut open = fs::File::create(at("full/open")).unwrap();

    let (plan, created) = Plan::extraction(&at("dl/x.tar"), &at("out/deep"), Left::Undo).unwrap();
    if !plan.confine().unwrap() {
        eprintln!("skipped: no sandbox here");
        return;
    }
    // What extraction needs.
    fs::read(at("dl/x.tar")).unwrap();
    fs::read(at("dl/x.tar.manifest")).unwrap();
    fs::create_dir_all(at("out/deep/a/b")).unwrap();
    fs::write(at("out/deep/a/file"), "x").unwrap();
    fs::rename(at("out/deep/a/file"), at("out/deep/a/b/file")).unwrap();
    fs::hard_link(at("out/deep/a/b/file"), at("out/deep/link")).unwrap();
    std::os::unix::fs::symlink("/", at("out/deep/sym")).unwrap();
    fs::remove_file(at("out/deep/sym")).unwrap();
    assert_eq!(fs::read_dir(at("out/deep")).unwrap().count(), 2);
    fs::remove_file(at("out/deep/link")).unwrap();
    fs::remove_dir_all(at("out/deep/a")).unwrap();
    tempfile::tempfile().unwrap().write_all(b"x").unwrap();
    open.write_all(b"still").unwrap();
    std::thread::spawn(|| ()).join().unwrap();

    // Also from a thread that starts later.
    let at = |name: &str| root.join(name);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            no(fs::read(at(".ssh/id")), "reading a key");
        });
    });
    no(fs::read_dir(at(".ssh")), "listing keys");
    no(fs::read_dir(root), "listing the home");
    no(fs::read(at("dl/other")), "reading beside the archive");
    no(fs::write(at("dl/x.tar"), ""), "changing the archive");
    no(fs::write(at(".ssh/id"), ""), "replacing a key");
    no(fs::write(at(".ssh/new"), ""), "adding a key");
    no(fs::write(at("new"), ""), "writing above the destination");
    no(fs::remove_file(at(".ssh/id")), "removing a key");
    no(fs::rename(at(".ssh/id"), at("out/deep/id")), "taking a key");
    no(
        fs::hard_link(at(".ssh/id"), at("out/deep/id")),
        "linking a key",
    );
    no(
        fs::rename(at(".ssh"), at("out/deep/ssh")),
        "taking the keys",
    );
    std::os::unix::fs::symlink(at(".ssh/id"), at("out/deep/sym")).unwrap();
    no(fs::read(at("out/deep/sym")), "following a link to a key");
    fs::remove_file(at("out/deep/sym")).unwrap();
    no(
        Command::new("/bin/sh").arg("-c").arg("true").status(),
        "a shell",
    );
    no(TcpStream::connect(address), "a connection");
    drop(created);
}

#[test]
fn an_existing_destination_stays_and_the_network_can_be_kept() {
    let Some(root) = std::env::var_os(ROOT) else {
        let home = home();
        alone(
            "an_existing_destination_stays_and_the_network_can_be_kept",
            home.path(),
        );
        assert!(home.path().join("full/mine").exists());
        return;
    };
    let root = Path::new(&root);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::env::set_current_dir(root.join("full")).unwrap();
    // As `--here` does.
    let (mut plan, created) =
        Plan::extraction(Path::new("../dl/x.tar"), Path::new("."), Left::Undo).unwrap();
    plan.network = true;
    if !plan.confine().unwrap() {
        eprintln!("skipped: no sandbox here");
        return;
    }
    fs::read("../dl/x.tar").unwrap();
    fs::write("new", "x").unwrap();
    fs::write("mine", "x").unwrap();
    no(fs::read("../.ssh/id"), "reading a key");
    no(fs::write("../new", "x"), "writing beside");
    TcpStream::connect(address).unwrap();
    drop(created);
}
