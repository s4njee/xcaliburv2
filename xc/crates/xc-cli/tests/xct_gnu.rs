//! `xct` against GNU tar 1.35, one small shell script a case: both must end with the same status,
//! output and messages, and leave the same files. Skipped where `tar` isn't GNU tar.
use std::path::Path;
use std::process::{Command, Stdio};
use tempfile::tempdir;

const XCT: &str = env!("CARGO_BIN_EXE_xct");

const SETUP: &str = "\
umask 022
mkdir -p t/d; echo a >t/a; echo bb >t/d/b; ln -s a t/l; ln t/a t/h
head -c 30000 /dev/zero >t/z
touch -h -d '2020-01-02 03:04:05' t/l; touch -d '2020-01-02 03:04:05' t/a t/z t/d/b t/d t
";

fn gnu_tar() -> bool {
    let version = Command::new("tar").arg("--version").output();
    let found = version.is_ok_and(|run| run.stdout.starts_with(b"tar (GNU tar) 1.35"));
    if !found {
        eprintln!("skipping: tar isn't GNU tar 1.35");
    }
    found
}

/// What a script gave with one of the two programs, with their names made equal.
fn run(program: &str, script: &str) -> String {
    let tmp = tempdir().unwrap();
    // Two levels, so that a script can use `../w`.
    let root = tmp.path().join("w");
    std::fs::create_dir(&root).unwrap();
    let out = Command::new("sh")
        .arg("-c")
        .arg(format!("{SETUP}{script}"))
        .env("T", program)
        .env("LC_ALL", "C")
        .env("TZ", "UTC")
        .env_remove("TAR_OPTIONS")
        .current_dir(&root)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let plain = |bytes: &[u8]| {
        let text = String::from_utf8_lossy(bytes)
            .replace(
                &*tmp.path().canonicalize().unwrap().to_string_lossy(),
                "TMP",
            )
            .replace(&*tmp.path().to_string_lossy(), "TMP");
        let mut lines = text
            .lines()
            // xct says this only for member names (docs/xct-compatibility.md).
            .filter(|line| !line.ends_with("from hard link targets"))
            .map(|line| {
                let line = line.replace("xct: ", "tar: ");
                // The rate of `--totals` depends on the clock.
                match (line.contains("Total bytes"), line.split_once(" (")) {
                    (true, Some((bytes, _))) => bytes.to_owned(),
                    _ => line,
                }
            })
            .collect::<Vec<_>>();
        lines.push(String::new());
        lines
    };
    // xct looks at all sources before it writes, so its messages can come in another order.
    let mut errors = plain(&out.stderr);
    errors.sort();
    format!(
        "status {:?}\n{}--\n{}\n--\n{}",
        out.status.code(),
        plain(&out.stdout).join("\n"),
        errors.join("\n"),
        files(&root).join("\n")
    )
}

/// The files that a script left, without its archives: those may differ in padding and order.
fn files(root: &Path) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let meta = path.symlink_metadata().unwrap();
            let name = path.strip_prefix(root).unwrap().display().to_string();
            if meta.is_dir() {
                found.push(format!("{name}/"));
                folders.push(path);
            } else if meta.is_file() && !name.contains(".tar") && !name.starts_with("snap") {
                found.push(format!("{name} {}", meta.len()));
            } else {
                found.push(name);
            }
        }
    }
    found.sort();
    found
}

fn same(scripts: &[&str]) {
    if !gnu_tar() {
        return;
    }
    for script in scripts {
        assert_eq!(run(XCT, script), run("tar", script), "{script}");
    }
}

#[test]
fn gnu_tar_files_that_vanish_are_changes_and_not_failures() {
    if !gnu_tar() {
        return;
    }
    let write = "$T -c -f 1.tar --sort=name -b1 --checkpoint=20 --checkpoint-action=exec=\"$GONE\"";
    // GNU tar says of the folder too that it changed, which xct doesn't look at.
    let without_folder = |text: String| {
        text.lines()
            .filter(|line| *line != "tar: t: file changed as we read it")
            .map(|line| format!("{line}\n"))
            .collect::<String>()
    };
    for (gone, options) in [
        ("rm -f t/zz", ""),
        ("rm -f t/zz", "--ignore-failed-read"),
        ("rm -f t/zz", "--warning=no-file-removed"),
        ("rm -f top", ""),
        ("rm -f top", "--ignore-failed-read"),
    ] {
        let script = format!(
            "echo zz >t/zz; echo top >top; GONE='{gone}'; {write} {options} t top; echo $?; $T -tf 1.tar"
        );
        let [ours, theirs] = [XCT, "tar"].map(|program| without_folder(run(program, &script)));
        assert_eq!(ours, theirs, "{gone} {options}");
        let status = if gone.ends_with("top") && options.is_empty() {
            "\n2\n"
        } else if gone.ends_with("top") {
            "\n0\n"
        } else {
            "\n1\n"
        };
        assert!(ours.contains(status), "{gone} {options}: {ours}");
    }
}

/// The snapshot goes on from a backup during which files changed or vanished, and the next backup
/// has what the first one lacks.
#[test]
fn gnu_tar_listed_incremental_goes_on_after_files_change_or_vanish() {
    if !gnu_tar() {
        return;
    }
    let script = "\
mkdir u; head -c 200000 /dev/zero >u/a; echo b >u/b; echo c >u/c; touch -d '2020-01-02' u/a u/b u/c
$T -cf 0.tar -g snap --sort=name -b1 --checkpoint=100 \
  --checkpoint-action=exec='rm -f u/b; echo more >>u/a; echo new >u/new' u
echo $?; ls snap
$T -cf 1.tar -g snap --sort=name u; echo $?
mkdir out; $T -xf 0.tar -g /dev/null -C out; $T -xf 1.tar -g /dev/null -C out
diff -r u out/u && echo restored";
    let [ours, theirs] = [XCT, "tar"].map(|program| run(program, script));
    assert_eq!(ours, theirs);
    assert!(ours.contains("\n1\nsnap\n0\nrestored\n"), "{ours}");
}

#[test]
fn gnu_tar_removes_parent_prefixes_from_stored_names() {
    same(&[
        "$T -cf a.tar ../w/t; $T -tf a.tar",
        "$T -cf a.tar ../w/t/a t/../t/d /etc/hosts nope; $T -tf a.tar",
        "$T -cf a.tar ..//w/t/a; $T -tf a.tar",
        "$T -cPf a.tar ../w/t/a; $T -tPf a.tar; $T -tf a.tar",
        "$T -cf a.tar -C t/d ../a b ../d/b; $T -tf a.tar",
        "$T -cf a.tar t/a; $T -rf a.tar ../w/t/z; $T -uf a.tar ../w/t/d; $T -tf a.tar",
        "$T -cf a.tar -g snap ../w/t; $T -tf a.tar; echo x >t/new; $T -cf b.tar -g snap ../w/t; $T -tf b.tar",
        // Patterns see the name as it was given.
        "$T -cf a.tar --exclude='../w/t/a' ../w/t; $T -tf a.tar",
        "$T -cf a.tar --anchored --exclude='w/t/a' ../w/t; $T -tf a.tar",
        "$T -cf a.tar --exclude=\"$PWD/t/a\" \"$PWD/t\" 2>/dev/null; $T -tf a.tar | wc -l",
        "$T -cf a.tar --remove-files ../w/t/d; $T -tf a.tar",
    ]);
}

#[test]
fn xct_verifies_hard_links_whose_names_lost_a_prefix() {
    for operand in ["../w/t", "\"$PWD/t\""] {
        let result = run(XCT, &format!("$T -cWf a.tar {operand}"));
        assert!(
            result.starts_with("status Some(0)\n"),
            "{operand}: {result}"
        );
        assert!(!result.contains("Not linked"), "{operand}: {result}");
    }
}

#[test]
fn gnu_tar_reads_on_after_bad_headers() {
    same(&[
        "printf hello >x; $T -tf x",
        "head -c 1537 /dev/zero | tr '\\0' q >x; $T -tf x",
        "$T -cf a.tar t; (head -c 1024 /dev/zero | tr '\\0' z; cat a.tar) >b.tar; $T -xvf b.tar",
        "$T -cf a.tar t; (head -c 1024 /dev/zero | tr '\\0' z; cat a.tar) >b.tar; $T -df b.tar",
        "$T -cf a.tar t; (head -c 1024 a.tar; head -c 700 /dev/zero | tr '\\0' z; tail -c +1025 a.tar) >b.tar; $T -tf b.tar",
        "$T -cf a.tar t; (head -c 1024 /dev/zero | tr '\\0' z; cat a.tar) | gzip >b.tar.gz; $T -tzf b.tar.gz",
        "$T -tf t",
    ]);
}

#[test]
fn gnu_tar_messages_for_what_cannot_be_opened() {
    same(&[
        "$T -tf nothere",
        "$T -xf nothere.tar.gz",
        "$T -df ho/st:a.tar",
        "$T -cf no/dir/x t",
        "$T -tMf nothere",
        "$T --test-label -f nothere",
        "$T --delete -f nothere x",
        "$T -cf a.tar t -X nolist; rm -f a.tar",
    ]);
}

#[test]
fn gnu_tar_warns_of_patterns_that_match_nothing() {
    same(&[
        "$T -cf a.tar t; $T -tf a.tar 'q?' '*z'; $T -tf a.tar 'q?' nope",
        "$T -cf a.tar t; $T -tf a.tar '[z' --no-wildcards; $T -tf a.tar --wildcards 'z*'",
        "$T -cf a.tar t; $T --delete -f a.tar 'x*'; $T -xf a.tar 'a\\*b'; $T -df a.tar 'g?'",
    ]);
}

#[test]
fn gnu_tar_incremental_restore_asks_and_says_what_it_deletes() {
    let backups = "mkdir -p u/sub/x v; echo i >\"u/sub/it's\"
tar -cf a.tar -g snap u; mv u/sub v; tar -cf b.tar -g snap u; mkdir o; $T -xGf a.tar -C o; ";
    same(&[
        &format!("{backups} $T -xvGf b.tar -C o"),
        &format!("{backups} yes | $T -xwGf b.tar -C o"),
        &format!("{backups} printf 'y\\nn\\n' | $T -xwGf b.tar -C o"),
    ]);
}

#[test]
fn gnu_tar_device_checks_levels_and_local_names() {
    same(&[
        "$T -cf a.tar --check-device -g snap t; $T -cf b.tar --no-check-device -g snap t; $T -tf b.tar",
        "$T -cf a.tar --no-check-device t; $T -tf a.tar",
        "$T --force-local -cf host:a.tar t; $T --force-local -tvf host:a.tar; $T --force-local -rf host:a.tar t/a; $T --force-local -tf host:a.tar",
        "$T -cf a.tar --level=0 -g snap t; $T -cf b.tar -g snap --level=0 t; $T -tf b.tar",
        "$T -cf a.tar --level=1 -g snap t",
        "$T -cf a.tar --level=0 t",
        "$T -cf a.tar --level=2 -G t",
        "$T -cf a.tar -g snap --exclude=d t; $T -cf b.tar -g snap t; $T -tvGf b.tar",
        "$T -cf a.tar -g snap t t; $T -tf a.tar; $T -cf b.tar -g snap t/a; $T -tf b.tar",
        "$T -cf a.tar -g snap t; rm t/a; echo n >t/n; $T -cf b.tar -g snap t; mkdir o; $T -xGf a.tar -C o; $T -xvGf b.tar -C o",
        "$T -Gcf a.tar t; $T -tvvGf a.tar; mkdir o; touch o/x; $T -xGf a.tar -C o",
    ]);
}

#[test]
fn gnu_tar_totals_checkpoints_and_prompts() {
    same(&[
        "$T -cf a.tar --totals t; $T -xf a.tar --totals; $T -tf a.tar --totals; $T -df a.tar --totals; $T --delete -f a.tar t/a --totals; $T -rf a.tar --totals t/a; $T -uf a.tar --totals t",
        "$T -cf a.tar --totals=USR1 t; $T -cf a.tar --totals=SIGUSR2 t",
        // One at a time, or their messages mix.
        "$T -czf a.tar.gz --totals t; $T -tzf a.tar.gz --totals; $T -cf - --totals t | cat >b.tar; cat b.tar | $T -tf - --totals; rm b.tar",
        "$T -cf a.tar --checkpoint t; $T -cf a.tar --checkpoint=1 t; $T -cf a.tar --checkpoint=. t",
        "$T -cf a.tar --checkpoint=0 t; $T -cf a.tar --checkpoint=x t",
        "$T -cf a.tar --checkpoint=1 --checkpoint-action=dot t; $T -cf a.tar --checkpoint-action=dot t",
        "$T -cf a.tar --checkpoint=1 --checkpoint-action=echo=hello%u%%%s%d t",
        "$T -cf a.tar --checkpoint=1 --checkpoint-action=ttyout=x --checkpoint-action=sleep=0 t",
        "$T -cf a.tar --checkpoint=1 --checkpoint-action=exec='echo $TAR_CHECKPOINT $TAR_SUBCOMMAND $TAR_ARCHIVE $TAR_BLOCKING_FACTOR $TAR_FORMAT' t",
        "$T -cf a.tar --checkpoint=1 --checkpoint-action=exec='exit 3' t",
        "$T -cf a.tar --checkpoint=1 --checkpoint-action=echo --checkpoint-action=. t",
        "yes n | $T -cwf a.tar t; yes | $T -cwf a.tar t; $T -tf a.tar; yes | $T -twf a.tar; yes | $T -w --delete -f a.tar t/a; $T -tf a.tar",
        "$T -cf a.tar t; mkdir o; yes n | $T -xwvf a.tar -C o; yes | $T -xwf a.tar -C o",
        "$T -cwf a.tar t",
    ]);
}

#[test]
fn gnu_tar_volume_replies_and_scripts() {
    same(&[
        "$T -cML 10 -f 1.tar -f 2.tar -f 3.tar -f 4.tar -f 5.tar t; $T -tMf 1.tar -f 2.tar -f 3.tar -f 4.tar -f 5.tar",
        "printf 'n 2.tar\\nn 3.tar\\nn 4.tar\\nn 5.tar\\n' | $T -cML 10 -f 1.tar t",
        "printf '?\\nq\\n' | $T -cML 10 -f 1.tar t",
        "$T -cML 10 -f 1.tar -f 2.tar t",
        "$T -cML 10 -F 'echo $TAR_VOLUME $TAR_ARCHIVE $TAR_SUBCOMMAND $TAR_BLOCKING_FACTOR $TAR_FORMAT; echo v$TAR_VOLUME.tar >&$TAR_FD' -f 1.tar t; $T -tM -F 'echo v$TAR_VOLUME.tar >&$TAR_FD' -f 1.tar",
        "$T -cM -f 1.tar t; $T -tMf 1.tar; $T -xMf 1.tar --totals",
    ]);
}
