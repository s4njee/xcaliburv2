#![cfg(target_os = "macos")]
//! LIB-16: a folder of macOS goes through a tar and comes back with everything that Finder shows.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Cursor;
use std::os::macos::fs::MetadataExt as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};
use xc_core::job::Limitation;
use xc_core::restore::{Owner, RestorePolicy, Restorer};
use xc_core::stream::meta::Keep;
use xc_core::stream::tar::{MemberReader, TarWriter};
use xc_core::stream::walk::Walker;

const TAG: &str = "com.apple.metadata:_kMDItemUserTags";

fn run(program: &str, args: &[&str], path: &Path) -> String {
    let output = Command::new(program).args(args).arg(path).output().unwrap();
    assert!(output.status.success(), "{program} {args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Everything about a file that its owner can see and change.
#[derive(Debug, PartialEq)]
struct Seen {
    contents: Vec<u8>,
    mode: u32,
    modified: (i64, i64),
    created: (i64, i64),
    flags: u32,
    acl: Vec<String>,
    attributes: BTreeMap<OsString, Vec<u8>>,
    links: u64,
}

fn see(path: &Path) -> Seen {
    let metadata = fs::symlink_metadata(path).unwrap();
    let link = metadata.is_symlink();
    Seen {
        contents: if metadata.is_file() {
            fs::read(path).unwrap()
        } else {
            Vec::new()
        },
        mode: metadata.mode(),
        modified: (metadata.mtime(), metadata.mtime_nsec()),
        created: (metadata.st_birthtime(), metadata.st_birthtime_nsec()),
        flags: metadata.st_flags(),
        acl: run("/bin/ls", &["-led"], path)
            .lines()
            .skip(1)
            .map(str::to_owned)
            .collect(),
        attributes: xattr::list(path)
            .unwrap()
            .filter(|name| !link && name != "com.apple.provenance")
            .map(|name| {
                let value = xattr::get(path, &name).unwrap().unwrap();
                (name, value)
            })
            .collect(),
        links: if metadata.is_file() {
            metadata.nlink()
        } else {
            0
        },
    }
}

fn tree(root: &Path) -> Vec<PathBuf> {
    let finder = |kind: &[u8; 8], flags: u8| {
        let mut info = [0; 32];
        info[..8].copy_from_slice(kind);
        info[8] = flags;
        info
    };
    let made = |path: &Path, seconds: u64| {
        // A time before a file was made moves that back too.
        for time in [
            Duration::new(seconds, 123_456_789),
            Duration::new(seconds + 86_400, 5_000),
        ] {
            let time = SystemTime::UNIX_EPOCH + time;
            let times = fs::FileTimes::new().set_accessed(time).set_modified(time);
            fs::set_times_nofollow(path, times).unwrap();
        }
    };
    fs::create_dir_all(root.join("folder/inner")).unwrap();
    let file = root.join("folder/tagged.txt");
    fs::write(&file, "contents").unwrap();
    xattr::set(&file, TAG, b"bplist00\xa1\x01UGreen\n2\x08\x0a").unwrap();
    xattr::set(&file, "com.apple.FinderInfo", &finder(b"TEXTttxt", 0x04)).unwrap();
    xattr::set(&file, "com.apple.ResourceFork", &vec![7; 300_000]).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    fs::hard_link(&file, root.join("folder/zz another name")).unwrap();
    let locked = root.join("folder/inner/locked");
    fs::write(&locked, "locked").unwrap();
    run("/bin/chmod", &["+a", "everyone deny delete,write"], &locked);
    let hidden = root.join("folder/hidden");
    fs::write(&hidden, "").unwrap();
    symlink("tagged.txt", root.join("folder/link")).unwrap();
    let folder = root.join("folder");
    xattr::set(&folder, "com.apple.FinderInfo", &finder(&[0; 8], 0x40)).unwrap();
    run(
        "/bin/chmod",
        &[
            "+a",
            "group:staff allow list,search,file_inherit,directory_inherit",
        ],
        &folder.join("inner"),
    );
    run(
        "/bin/chmod",
        &["+a", "everyone deny delete,delete_child"],
        &folder,
    );
    let paths = [
        &locked,
        &folder.join("inner"),
        &file,
        &hidden,
        &folder.join("link"),
        &folder,
    ];
    for (number, path) in paths.into_iter().enumerate() {
        made(path, 1_000_000_000 + 1000 * number as u64);
    }
    run("/usr/bin/chflags", &["hidden,nodump"], &hidden);
    run("/usr/bin/chflags", &["uchg"], &locked);
    run("/usr/bin/chflags", &["uappnd"], &file);
    run("/usr/bin/chflags", &["uchg"], &folder);
    [
        "folder",
        "folder/hidden",
        "folder/inner",
        "folder/inner/locked",
        "folder/link",
        "folder/tagged.txt",
        "folder/zz another name",
    ]
    .map(PathBuf::from)
    .into()
}

/// Unlocks everything, so that the temporary folder can go.
struct Unlock(PathBuf);

impl Drop for Unlock {
    fn drop(&mut self) {
        for args in [&["/usr/bin/chflags", "-R", "0"][..], &["/bin/chmod", "-RN"]] {
            let _ = Command::new(args[0]).args(&args[1..]).arg(&self.0).status();
        }
    }
}

fn archive(folder: &Path) -> Vec<u8> {
    let mut tar = TarWriter::new(Vec::new());
    for found in Walker::new(folder, "folder").keep(Keep::All) {
        tar.append_file(&found.unwrap(), &mut ()).unwrap();
    }
    tar.finish().unwrap()
}

fn restore(tar: &[u8], to: &Path, policy: RestorePolicy) -> Vec<Limitation> {
    let mut restorer = Restorer::new(to, policy).unwrap();
    let mut offset = 0;
    while let Some((meta, mut member)) = MemberReader::next(Cursor::new(tar), offset).unwrap() {
        restorer.restore(&meta, &meta.path, &mut member).unwrap();
        offset = member.end();
    }
    restorer.finish().unwrap()
}

#[test]
fn what_finder_shows_comes_back() {
    let folder = tempfile::tempdir().unwrap();
    let _unlock = Unlock(folder.path().to_owned());
    let (from, to) = (folder.path().join("from"), folder.path().join("to"));
    let paths = tree(&from);
    let tar = archive(&from.join("folder"));
    // What is made here gets an ACL, which the restored files must not have.
    fs::create_dir(&to).unwrap();
    run(
        "/bin/chmod",
        &["+a", "everyone allow read,file_inherit,directory_inherit"],
        &to,
    );
    let mut policy = RestorePolicy::everything();
    policy.owner = Owner::Current;
    assert_eq!(restore(&tar, &to, policy), []);
    for path in &paths {
        let expected = see(&from.join(path));
        assert_eq!(see(&to.join(path)), expected, "{}", path.display());
    }
    let locked = see(&to.join("folder/inner/locked"));
    assert_eq!(locked.flags & libc::UF_IMMUTABLE, libc::UF_IMMUTABLE);
    assert_eq!(locked.acl.len(), 1);
    assert_eq!(see(&to.join("folder/tagged.txt")).attributes.len(), 3);
    assert_eq!(see(&to.join("folder/link")).created.0, 1_000_004_000);

    // Without all that, for someone else's files.
    let plain = folder.path().join("plain");
    restore(&tar, &plain, RestorePolicy::default());
    let locked = see(&plain.join("folder/inner/locked"));
    assert_eq!((locked.flags, locked.acl.len()), (0, 0));
    let hidden = see(&plain.join("folder/hidden"));
    assert_eq!(hidden.flags, libc::UF_HIDDEN | libc::UF_NODUMP);
}

#[test]
fn bsdtar_writes_and_reads_the_same_records() {
    let folder = tempfile::tempdir().unwrap();
    let _unlock = Unlock(folder.path().to_owned());
    let from = folder.path().join("from");
    let paths = tree(&from);
    let bsdtar = |args: &[&str]| {
        let output = Command::new("/usr/bin/bsdtar")
            .args(args)
            .args(["--no-mac-metadata", "--acls", "--fflags", "--xattrs"])
            .current_dir(folder.path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    let output = Command::new("/usr/bin/bsdtar")
        .args(["--format", "pax", "--no-mac-metadata", "--acls", "--fflags"])
        .args(["--xattrs", "-cf", "theirs.tar", "-C", "from", "folder"])
        .current_dir(folder.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let theirs = fs::read(folder.path().join("theirs.tar")).unwrap();
    let ours = archive(&from.join("folder"));
    let read = |tar: &[u8]| {
        let mut found = BTreeMap::new();
        let mut offset = 0;
        while let Some((meta, member)) = MemberReader::next(Cursor::new(tar), offset).unwrap() {
            offset = member.end();
            found.insert(
                meta.path.clone(),
                (meta.nfs4_acl, meta.flags, meta.created, meta.modified),
            );
        }
        found
    };
    let (ours_read, theirs_read) = (read(&ours), read(&theirs));
    for path in paths
        .iter()
        .filter(|path| !path.ends_with("zz another name"))
    {
        assert_eq!(ours_read[path], theirs_read[path], "{}", path.display());
    }

    fs::write(folder.path().join("ours.tar"), ours).unwrap();
    fs::create_dir(folder.path().join("out")).unwrap();
    bsdtar(&["-xpf", "ours.tar", "-C", "out"]);
    let locked = Path::new("folder/inner/locked");
    let (mut out, mut original) = (
        see(&folder.path().join("out").join(locked)),
        see(&from.join(locked)),
    );
    // It gives a file the time it was made only by way of the time it changed.
    (out.created, original.created) = Default::default();
    // Version 3.7.4 also sets the flag for appending.
    out.flags &= !libc::UF_APPEND;
    assert_eq!(out, original);
}
