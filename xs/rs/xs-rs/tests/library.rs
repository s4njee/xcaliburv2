//! xs-engine as a library (plan.md XS-LIB): transfers run in this process, to and from an
//! `xs --server` reached through fakessh.sh, several at once.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use xs_engine::{Cancel, Message, Stream, Transfer};

fn fakessh() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh")
}

fn server() -> &'static str {
    env!("CARGO_BIN_EXE_xs")
}

/// A transfer through fakessh: `push` copies `src/` to `fake:dst/`, else `fake:src/` to `dst/`.
fn transfer(src: &Path, dst: &Path, push: bool) -> Transfer {
    let (src, dst) = (format!("{}/", src.display()), format!("{}/", dst.display()));
    let (src, dst) = if push { (src, format!("fake:{dst}")) } else { (format!("fake:{src}"), dst) };
    Transfer::new(src, dst).archive().rsh(fakessh()).rsync_path(server())
}

fn tree(root: &Path, files: &[(&str, usize)]) {
    for (name, size) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, vec![name.len() as u8; *size]).unwrap();
    }
}

fn same(a: &Path, b: &Path, names: &[&str]) {
    for name in names {
        assert_eq!(fs::read(a.join(name)).unwrap(), fs::read(b.join(name)).unwrap(), "{name}");
    }
}

#[test]
fn a_push_and_a_pull_of_listed_files() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dst, back) = (dir.path().join("src"), dir.path().join("dst"), dir.path().join("back"));
    tree(&src, &[("a", 1000), ("sub/b", 70_000), ("sub/c", 3), ("left/out", 10)]);
    fs::create_dir_all(&dst).unwrap();
    let messages: Arc<Mutex<Vec<Message>>> = Arc::default();
    let seen = messages.clone();
    let report = transfer(&src, &dst, true)
        .files(["a", "sub/b", "sub/c"])
        .run(&Cancel::new(), move |m| seen.lock().unwrap().push(m.clone()));
    assert!(report.success(), "{report:?}");
    assert_eq!((report.files, report.bytes), (3, 71_003), "{report:?}");
    assert!(report.wire_sent > 0);
    same(&src, &dst, &["a", "sub/b", "sub/c"]);
    assert!(!dst.join("left").exists(), "only the listed files");
    assert!(messages.lock().unwrap().is_empty(), "{messages:?}");

    fs::create_dir_all(&back).unwrap();
    let report = transfer(&dst, &back, false).run(&Cancel::new(), |_| {});
    assert!(report.success(), "{report:?}");
    assert_eq!(report.files, 3, "{report:?}");
    same(&src, &back, &["a", "sub/b", "sub/c"]);
}

#[test]
fn runs_at_the_same_time_keep_their_own_counts_and_errors() {
    let dir = tempfile::tempdir().unwrap();
    let runs: Vec<_> = (0..8)
        .map(|i| {
            let (src, dst) = (dir.path().join(format!("src{i}")), dir.path().join(format!("dst{i}")));
            let names: Vec<String> = (0..=i).map(|n| format!("d/f{n}")).collect();
            let files: Vec<(&str, usize)> = names.iter().map(|n| (n.as_str(), 50_000 + i * 1000)).collect();
            tree(&src, &files);
            fs::create_dir_all(&dst).unwrap();
            (src, dst, names)
        })
        .collect();
    let threads: Vec<_> = runs
        .iter()
        .enumerate()
        .map(|(i, (src, dst, names))| {
            let mut listed: Vec<String> = names.clone();
            // Every other run lists a file that is not there: rsync's "vanished" (24).
            if i % 2 == 1 {
                listed.push("d/missing".into());
            }
            let transfer = transfer(src, dst, i % 3 != 0).files(listed);
            std::thread::spawn(move || transfer.run(&Cancel::new(), |_| {}))
        })
        .collect();
    for (i, thread) in threads.into_iter().enumerate() {
        let report = thread.join().unwrap();
        let (src, dst, names) = &runs[i];
        assert_eq!(report.files as usize, i + 1, "run {i}: {report:?}");
        assert_eq!(report.bytes as usize, (i + 1) * (50_000 + i * 1000), "run {i}: {report:?}");
        same(src, dst, &names.iter().map(String::as_str).collect::<Vec<_>>());
        if i % 2 == 1 {
            assert_ne!(report.exit_code, 0, "run {i}: {report:?}");
            assert!(
                report.errors.iter().any(|m| m.stream == Stream::Stderr && m.text.contains("missing")),
                "run {i}: {report:?}"
            );
        } else {
            assert!(report.success(), "run {i}: {report:?}");
            assert!(report.errors.is_empty(), "run {i}: {report:?}");
        }
    }
}

#[test]
fn a_cancelled_run_stops_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));
    fs::create_dir_all(&src).unwrap();
    // Incompressible, so that the limit holds it back: xorshift bytes.
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    let bytes: Vec<u8> = (0..8 << 20)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect();
    fs::write(src.join("big"), bytes).unwrap();
    fs::create_dir_all(&dst).unwrap();
    // 1 MB/s: eight seconds, unless cancelled.
    let transfer = transfer(&src, &dst, true).arg("--bwlimit=1000");
    let cancel = Cancel::new();
    let stopper = cancel.clone();
    let started = Instant::now();
    let thread = std::thread::spawn(move || transfer.run(&cancel, |_| {}));
    std::thread::sleep(Duration::from_millis(500));
    stopper.cancel();
    let report = thread.join().unwrap();
    assert!(report.cancelled && !report.success(), "{report:?}");
    assert!(started.elapsed() < Duration::from_secs(5), "took {:?}", started.elapsed());

    // A token already cancelled starts nothing.
    let report = transfer_after_cancel(&src, &dst);
    assert!(report.cancelled && report.files == 0, "{report:?}");
}

fn transfer_after_cancel(src: &Path, dst: &Path) -> xs_engine::Report {
    let cancel = Cancel::new();
    cancel.cancel();
    transfer(src, dst, true).run(&cancel, |_| {})
}

#[test]
fn a_local_copy_needs_the_program_for_its_peer() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));
    tree(&src, &[("x/y", 4321)]);
    let local = |t: Transfer| t.run(&Cancel::new(), |_| {});
    let paths = (format!("{}/", src.display()), format!("{}/", dst.display()));
    let report = local(Transfer::new(&paths.0, &paths.1).archive());
    assert_ne!(report.exit_code, 0, "{report:?}");
    assert!(report.describe().contains("Transfer::program"), "{}", report.describe());
    let report = local(Transfer::new(&paths.0, &paths.1).archive().program(server()));
    assert!(report.success(), "{report:?}");
    same(&src, &dst, &["x/y"]);
}

#[test]
fn program_only_options_are_refused() {
    let report = Transfer::new("a/", "b/").arg("--server").run(&Cancel::new(), |_| {});
    assert_eq!(report.exit_code, 1, "{report:?}");
    assert!(report.describe().contains("for the xs program"), "{}", report.describe());
}
