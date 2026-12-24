//! Every unsafe entry is refused and named, with its reason (backlog TRUST-1), and what xc can reach
//! while it extracts (DD6.2).
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tar::EntryType;

fn xc(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_xc"))
        .current_dir(root.join("work"))
        .env("XDG_CACHE_HOME", root.join("cache"))
        .arg("--no-config")
        .args(args)
        .output()
        .unwrap()
}

/// The entries, with the reason that xc gives for refusing one.
const ENTRIES: [(&str, EntryType, &str, Option<&str>); 7] = [
    ("good.txt", EntryType::Regular, "", None),
    (
        "../evil.txt",
        EntryType::Regular,
        "",
        Some("its path leads out of the destination"),
    ),
    (
        "/tmp/xc-evil.txt",
        EntryType::Regular,
        "",
        Some("its path starts at the root of the file system"),
    ),
    ("inside", EntryType::Symlink, "good.txt", None),
    (
        "outside",
        EntryType::Symlink,
        "../../etc/passwd",
        Some("it links to something outside the destination"),
    ),
    (
        "hard",
        EntryType::Link,
        "../secret",
        Some("it links to something outside the destination"),
    ),
    ("dir/last.txt", EntryType::Regular, "", None),
];

fn evil(path: &Path) {
    let mut archive = tar::Builder::new(fs::File::create(path).unwrap());
    for (name, kind, target, _) in ENTRIES {
        let mut header = tar::Header::new_gnu();
        // `set_path` refuses these names, as it should.
        header.as_gnu_mut().unwrap().name[..name.len()].copy_from_slice(name.as_bytes());
        header.as_gnu_mut().unwrap().linkname[..target.len()].copy_from_slice(target.as_bytes());
        header.set_entry_type(kind);
        header.set_mode(0o644);
        header.set_size(0);
        header.set_cksum();
        archive.append(&header, std::io::empty()).unwrap();
    }
    archive.finish().unwrap();
}

#[test]
fn each_unsafe_entry_is_named_with_its_reason() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("work")).unwrap();
    evil(&root.join("work/evil.tar"));
    let refused = ENTRIES.iter().filter(|entry| entry.3.is_some()).count();
    for args in [
        &["extract", "evil.tar"][..],
        &["extract", "evil.tar", "-C", "out"],
        &["extract", "evil.tar", "-C", "out2", "--dry-run"],
    ] {
        let output = xc(root, args);
        assert_eq!(output.status.code(), Some(6), "{args:?}: {output:?}");
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        for (name, _, _, reason) in ENTRIES {
            match reason {
                Some(reason) => assert!(
                    said.lines().any(|line| line.contains("refuse")
                        && line.contains(&format!("{name}: {reason}"))),
                    "{args:?} {name}: {said}"
                ),
                None => assert!(!said.contains(&format!("refused {name}")), "{said}"),
            }
        }
        let count = if args.contains(&"--dry-run") {
            format!("{refused} refused")
        } else {
            format!("refused {refused} unsafe entries")
        };
        assert!(said.contains(&count), "{args:?}: {said}");
        assert!(!root.join("evil.txt").exists());
        assert!(!root.join("work/evil.txt").exists());
        assert!(!Path::new("/tmp/xc-evil.txt").exists());
    }

    // The advice in the message works.
    let output = xc(
        root,
        &[
            "extract", "evil.tar", "-C", "rest", "good.txt", "inside", "dir",
        ],
    );
    assert!(output.status.success(), "{output:?}");
    assert!(root.join("work/rest/dir/last.txt").exists());
    let output = xc(
        root,
        &[
            "extract",
            "evil.tar",
            "-C",
            "rest2",
            "--exclude",
            "../evil.txt",
            "--exclude",
            "/tmp/xc-evil.txt",
            "--exclude",
            "outside",
            "--exclude",
            "hard",
        ],
    );
    assert!(output.status.success(), "{output:?}");
    assert!(root.join("work/rest2/dir/last.txt").exists());
}

#[test]
fn a_symlink_in_the_destination_is_not_followed_out_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("work/out")).unwrap();
    fs::create_dir(root.join("elsewhere")).unwrap();
    std::os::unix::fs::symlink(root.join("elsewhere"), root.join("work/out/sub")).unwrap();
    let mut archive = tar::Builder::new(fs::File::create(root.join("work/sub.tar")).unwrap());
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(0);
    archive
        .append_data(&mut header, "sub/file", std::io::empty())
        .unwrap();
    archive.finish().unwrap();
    for extra in [&[][..], &["--dry-run"]] {
        let output = xc(
            root,
            &[&["extract", "sub.tar", "-C", "out"], extra].concat(),
        );
        assert_eq!(output.status.code(), Some(6), "{output:?}");
        let said = [output.stdout, output.stderr].concat();
        let said = String::from_utf8_lossy(&said);
        assert!(
            said.contains("sub/file: sub blocks the parent directory"),
            "{said}"
        );
        assert_eq!(fs::read_dir(root.join("elsewhere")).unwrap().count(), 0);
    }
}

#[test]
fn an_entry_cannot_replace_the_archive_it_comes_from() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("work")).unwrap();
    let path = root.join("work/self.tar");
    let mut archive = tar::Builder::new(fs::File::create(&path).unwrap());
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o644);
    header.set_size(0);
    archive
        .append_data(&mut header, "self.tar", std::io::empty())
        .unwrap();
    archive.finish().unwrap();
    let before = fs::read(&path).unwrap();
    for extra in [
        &["--overwrite"][..],
        &["--overwrite", "--dry-run"],
        &["--backup"],
    ] {
        let output = xc(root, &[&["extract", "self.tar", "--here"], extra].concat());
        assert_eq!(output.status.code(), Some(6), "{extra:?}: {output:?}");
        let said = [output.stdout, output.stderr].concat();
        let said = String::from_utf8_lossy(&said);
        assert!(said.contains("would replace the input archive"), "{said}");
        assert_eq!(fs::read(&path).unwrap(), before);
    }
    let output = xc(root, &["extract", "self.tar", "--here", "--rename"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn what_is_left_out_is_counted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("work")).unwrap();
    let path = root.join("work/a.tar");
    let mut archive = tar::Builder::new(fs::File::create(path).unwrap());
    for (name, mode) in [("plain", 0o644), ("one", 0o4755), ("two", 0o2755)] {
        if name == "plain" {
            let note = ("SCHILY.xattr.user.note", &b"value"[..]);
            archive.append_pax_extensions([note]).unwrap();
        }
        let mut header = tar::Header::new_gnu();
        header.set_mode(mode);
        header.set_size(0);
        archive
            .append_data(&mut header, name, std::io::empty())
            .unwrap();
    }
    archive.finish().unwrap();
    drop(archive);
    for (args, bits, attributes) in [
        (&["extract", "a.tar", "-C", "all"][..], Some(2), Some(1)),
        (&["extract", "a.tar", "-C", "some", "one"], Some(1), None),
        (&["extract", "a.tar", "-C", "plain", "plain"], None, Some(1)),
    ] {
        let output = xc(root, &[args, &["--progress=always"]].concat());
        assert!(output.status.success(), "{output:?}");
        let said = String::from_utf8(output.stderr).unwrap();
        for (what, count) in [
            ("setuid, setgid or sticky bits", bits),
            ("extended attributes or ACLs", attributes),
        ] {
            match count {
                Some(count) => {
                    let expected = format!("left out the {what} of {count}");
                    assert!(said.contains(&expected), "{args:?}: {said}");
                }
                None => assert!(!said.contains(what), "{args:?}: {said}"),
            }
        }
    }
}

/// libarchive starts `lz4` for such an archive, or `grzip` for what is in it when it decodes lz4
/// itself. These, found in `PATH`, stand for a decoder that was taken over: they aren't installed
/// programs, so in a sandbox they can't even be started.
#[test]
#[cfg(feature = "libarchive")]
fn extraction_runs_in_a_sandbox() {
    use std::os::unix::fs::PermissionsExt;
    use xc_core::job::{Extract, Request};
    use xc_core::worker::Worker;

    if cfg!(target_os = "linux")
        && !fs::read_to_string("/sys/kernel/security/lsm")
            .is_ok_and(|modules| modules.contains("landlock"))
    {
        eprintln!("skipped: no Landlock here");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    // The system's folder for temporary files is in reach.
    let root = &dir.path().canonicalize().unwrap();
    for folder in ["work", "bin", "tmp"] {
        fs::create_dir(root.join(folder)).unwrap();
    }
    let mark = root.join("reached");
    for name in ["lz4", "grzip"] {
        let program = root.join("bin").join(name);
        fs::write(&program, format!("#!/bin/sh\n: > '{}'\n", mark.display())).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let archive = root.join("work/x.tar.lz4");
    let inside = [&b"GRZipII\0\x02\x04:)"[..], &[0; 32]].concat();
    // One block that is not compressed.
    let mut frame = b"\x04\x22\x4d\x18\x60\x40\x82".to_vec();
    frame.extend_from_slice(&(1 << 31 | inside.len() as u32).to_le_bytes());
    frame.extend_from_slice(&inside);
    frame.extend_from_slice(&[0; 4]);
    fs::write(&archive, frame).unwrap();
    let path = format!("{}:/usr/bin:/bin", root.join("bin").display());
    let temporary = root.join("tmp");
    let env = [
        ("PATH", path.as_str()),
        ("TMPDIR", temporary.to_str().unwrap()),
    ];

    let extract = |sandbox: bool| {
        Command::new(env!("CARGO_BIN_EXE_xc"))
            .current_dir(root.join("work"))
            .envs(env)
            .args(["--no-config", "extract", "x.tar.lz4", "-C", "out"])
            .args((!sandbox).then_some("--no-sandbox"))
            .output()
            .unwrap();
        fs::remove_file(&mark).is_ok()
    };
    assert!(extract(false));
    assert!(!extract(true));

    // The worker process gets its environment from the app, so a script sets it here.
    let wrapper = root.join("bin/worker");
    fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nPATH='{path}' TMPDIR='{}' exec '{}' worker\n",
            env[1].1,
            env!("CARGO_BIN_EXE_xc")
        ),
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    let work = |sandbox: bool| {
        Worker::new(&wrapper)
            .sandbox(sandbox)
            .start(Request::Extract(Extract {
                archive: archive.clone(),
                destination: root.join("work/other"),
                conflicts: Default::default(),
                strip_components: 0,
                members: Vec::new(),
                keep_going: false,
                limits: Default::default(),
            }))
            .unwrap()
            .wait();
        fs::remove_file(&mark).is_ok()
    };
    assert!(!work(true));
    assert!(work(false));
}

/// The kernel says how many filters for system calls a process has.
#[test]
#[cfg(target_os = "linux")]
fn extraction_filters_its_system_calls() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let filters = |process: &str| -> u32 {
        let status = fs::read_to_string(format!("/proc/{process}/status")).unwrap();
        let count = status
            .lines()
            .find_map(|line| line.strip_prefix("Seccomp_filters:"));
        count.map_or(0, |count| count.trim().parse().unwrap())
    };
    let here = filters("self");
    let dir = tempfile::tempdir().unwrap();
    for (option, added) in [(None, 1), (Some("--no-sandbox"), 0)] {
        // It waits for the rest of its input.
        let mut child = Command::new(env!("CARGO_BIN_EXE_xc"))
            .current_dir(dir.path())
            .args(["--no-config", "extract", "-", "-C", "out"])
            .args(option)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let until = Instant::now() + Duration::from_secs(if added == 0 { 1 } else { 10 });
        let process = child.id().to_string();
        while filters(&process) == here && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        let found = filters(&process) - here;
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(found, added, "{option:?}");
    }
}
