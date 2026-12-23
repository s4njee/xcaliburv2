//! XDO-04: what xdis relies on when it runs xs under its own supervisor. A transfer in its
//! own session with no terminal stops cleanly on SIGTERM, on both hosts; a client killed
//! outright leaves no remote server behind and can simply be run again; concurrent pushes
//! create shared parent directories without tripping over each other; and a pull takes a
//! local list of awkward names. Each "remote" is this machine through fakessh.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod support;

fn xs_rs() -> &'static Path {
    support::xs_rs()
}

fn fakessh() -> &'static Path {
    support::fakessh()
}

fn temp_root(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("xs-supervised-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    root
}

fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 8);
    let mut x = seed | 1;
    while out.len() < len {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out.truncate(len);
    out
}

/// 32 directories, each with a 1 MB file and a small one: several seconds at 4 MB/s.
fn make_tree(source: &Path) {
    for i in 0..32 {
        let dir = source.join(format!("d{i:02}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("f"), noise(1 << 20, i + 1)).unwrap();
        fs::write(dir.join("small"), format!("{i}\n")).unwrap();
    }
}

/// Every file under `dir`, relative to it, with its contents. A copy may be running there: what is
/// renamed or removed between listing and reading is left out.
fn files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in fs::read_dir(&next).unwrap().flatten() {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                stack.push(path);
                continue;
            }
            match fs::read(&path) {
                Ok(contents) => out.push((path.strip_prefix(dir).unwrap().to_path_buf(), contents)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => panic!("{}: {e}", path.display()),
            }
        }
    }
    out.sort();
    out
}

/// Temporary files (`.NAME.XXXXXX`) anywhere under `dir`.
fn temporaries(dir: &Path) -> Vec<PathBuf> {
    files(dir).into_iter().map(|(path, _)| path).filter(|path| path.file_name().unwrap().as_bytes().starts_with(b".")).collect()
}

/// Processes other than this one whose command line mentions `needle` (Linux's /proc).
fn processes_naming(needle: &Path) -> Vec<String> {
    let needle = needle.as_os_str().as_bytes();
    let own = std::process::id().to_string();
    let mut out = Vec::new();
    for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
        let pid = entry.file_name().to_string_lossy().into_owned();
        if pid == own || !pid.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(cmdline) = fs::read(entry.path().join("cmdline")) {
            if cmdline.windows(needle.len()).any(|window| window == needle) {
                out.push(format!("{pid}: {}", String::from_utf8_lossy(&cmdline).replace('\0', " ")));
            }
        }
    }
    out
}

/// Wait up to `limit` for `check` to hold.
fn within(limit: Duration, mut check: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if check() {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// `xs -a ARGS SRC DST` in a session of its own (`setsid`), with no terminal: as xdis's
/// supervisor starts it.
fn supervised(args: &[&str], src: String, dst: String, stderr: &Path) -> Child {
    Command::new("setsid")
        .arg(xs_rs())
        .arg("-a")
        .args(args)
        .arg("-e")
        .arg(fakessh())
        .arg(format!("--rsync-path={}", xs_rs().display()))
        .arg(src)
        .arg(dst)
        .env("XSYNC_CONFIG", "")
        .env("XSYNC_FALLBACK", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(fs::File::create(stderr).unwrap())
        .spawn()
        .unwrap()
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_default()
}

fn have(tool: &str) -> bool {
    Command::new("sh").arg("-c").arg(format!("command -v {tool} >/dev/null")).status().is_ok_and(|status| status.success())
}

fn ends(src: &Path, dst: &Path, push: bool) -> (String, String) {
    if push {
        (format!("{}/", src.display()), format!("fake:{}/", dst.display()))
    } else {
        (format!("fake:{}/", src.display()), format!("{}/", dst.display()))
    }
}

/// XDO-04.1.
#[test]
fn sigterm_under_a_supervisor_stops_cleanly_on_both_hosts() {
    if !have("setsid") || !Path::new("/proc/self/cmdline").exists() {
        return;
    }
    for push in [true, false] {
        let root = temp_root(if push { "term-push" } else { "term-pull" });
        let (src, dst) = (root.join("src"), root.join("dst"));
        make_tree(&src);
        fs::create_dir_all(&dst).unwrap();
        let (from, to) = ends(&src, &dst, push);
        let log = root.join("stderr");
        let mut child = supervised(&["--bwlimit=4000"], from, to, &log);
        // Some files finished, the rest still to come.
        let started = within(Duration::from_secs(20), || files(&dst).iter().filter(|(path, _)| path.ends_with("f")).count() >= 3);
        assert!(started, "the transfer never got going");
        Command::new("kill").arg("-TERM").arg(child.id().to_string()).status().unwrap();
        let signalled = Instant::now();
        let mut status = None;
        assert!(within(Duration::from_secs(3), || {
            status = child.try_wait().unwrap();
            status.is_some()
        }));
        assert_eq!(status.unwrap().code(), Some(20), "push {push}: {}", read(&log));
        assert!(signalled.elapsed() <= Duration::from_secs(3));
        // The far end cleans up once its connection closes.
        assert!(within(Duration::from_secs(3), || processes_naming(&root).is_empty()), "{:?}", processes_naming(&root));
        assert_eq!(temporaries(&dst), Vec::<PathBuf>::new(), "push {push}");
        let source: std::collections::BTreeMap<_, _> = files(&src).into_iter().collect();
        let copied = files(&dst);
        assert!(copied.len() < source.len(), "it finished before the signal");
        for (path, bytes) in copied {
            assert_eq!(Some(&bytes), source.get(&path), "{} is not intact", path.display());
        }
        let _ = fs::remove_dir_all(&root);
    }
}

/// XDO-04.2.
#[test]
fn a_client_killed_outright_leaves_no_remote_and_can_run_again() {
    if !have("setsid") || !Path::new("/proc/self/cmdline").exists() {
        return;
    }
    let root = temp_root("kill");
    let (src, dst) = (root.join("src"), root.join("dst"));
    make_tree(&src);
    fs::create_dir_all(&dst).unwrap();
    let (from, to) = ends(&src, &dst, false);
    let log = root.join("stderr");
    let mut child = supervised(&["--bwlimit=4000"], from.clone(), to.clone(), &log);
    assert!(within(Duration::from_secs(20), || files(&dst).len() >= 3), "the pull never got going");
    child.kill().unwrap();
    child.wait().unwrap();
    // The remote sender sees its connection close and exits.
    assert!(within(Duration::from_secs(10), || processes_naming(&root).is_empty()), "{:?}", processes_naming(&root));
    // A killed process cannot remove its temporary files: those it was writing stay, under
    // their `.NAME.XXXXXX` names, and the next run neither needs nor removes them.
    let stale = temporaries(&dst);
    for path in &stale {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(".f.") && name.len() == 9, "{stale:?}");
    }
    let again_log = root.join("again");
    let mut again = supervised(&[], from, to, &again_log);
    assert_eq!(again.wait().unwrap().code(), Some(0), "{}", read(&again_log));
    let copied: Vec<_> = files(&dst).into_iter().filter(|(path, _)| !stale.contains(path)).collect();
    assert_eq!(copied, files(&src));
    let _ = fs::remove_dir_all(&root);
}

/// XDO-04.3: xdis's layout, `in/units/<u>/tasks/<t>/`, four tasks of one unit at once.
#[test]
fn concurrent_pushes_create_shared_parents_without_eexist() {
    let root = temp_root("concurrent");
    let stage = root.join("stage");
    let mut lists = Vec::new();
    for task in 0..4 {
        let dir = stage.join(format!("units/u1/tasks/t{task}"));
        fs::create_dir_all(&dir).unwrap();
        let mut list = Vec::new();
        for page in 0..3 {
            fs::write(dir.join(format!("p{page}")), format!("task {task} page {page}\n")).unwrap();
            list.extend_from_slice(format!("units/u1/tasks/t{task}/p{page}\0").as_bytes());
        }
        let path = root.join(format!("list{task}"));
        fs::write(&path, list).unwrap();
        lists.push(path);
    }
    let dest = root.join("in");
    for repetition in 0..200 {
        let _ = fs::remove_dir_all(&dest);
        fs::create_dir_all(&dest).unwrap();
        let children: Vec<Child> = lists
            .iter()
            .map(|list| {
                Command::new(xs_rs())
                    .args(["-a", "--no-fallback", "-0"])
                    .arg(format!("--files-from={}", list.display()))
                    .arg("-e")
                    .arg(fakessh())
                    .arg(format!("--rsync-path={}", xs_rs().display()))
                    .arg(format!("{}/", stage.display()))
                    .arg(format!("fake:{}/", dest.display()))
                    .env("XSYNC_CONFIG", "")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        for child in children {
            let output = child.wait_with_output().unwrap();
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success() && stderr.is_empty(), "repetition {repetition}: {stderr}");
        }
        assert_eq!(files(&dest), files(&stage), "repetition {repetition}");
    }
    let _ = fs::remove_dir_all(&root);
}

/// XDO-04.4: `--files-from` names a local file on a pull, as on a push.
#[test]
fn a_pull_takes_a_local_nul_separated_list() {
    let root = temp_root("list");
    let (src, dst) = (root.join("src"), root.join("dst"));
    fs::create_dir_all(src.join("dir")).unwrap();
    fs::create_dir_all(&dst).unwrap();
    let mut names: Vec<&[u8]> = vec![b"a b", b"new\nline", b"\xff\xfe not utf-8", b"dir/x y", b"unlisted"];
    // A file system that takes only UTF-8 names (ZFS with utf8only, APFS) refuses the third.
    names.retain(|name| match fs::write(src.join(OsStr::from_bytes(name)), [b"content of ", *name].concat()) {
        Ok(()) => true,
        Err(error) if error.raw_os_error() == Some(if cfg!(target_os = "macos") { 92 } else { 84 }) => false,
        Err(error) => panic!("{error}"),
    });
    let listed = names.len() - 1;
    let mut list = Vec::new();
    for name in &names[..listed] {
        list.extend_from_slice(name);
        list.push(0);
    }
    fs::write(root.join("list"), list).unwrap();
    let output = Command::new(xs_rs())
        .args(["-a", "--no-fallback", "-0"])
        .arg(format!("--files-from={}", root.join("list").display()))
        .arg("-e")
        .arg(fakessh())
        .arg(format!("--rsync-path={}", xs_rs().display()))
        .arg(format!("fake:{}/", src.display()))
        .arg(format!("{}/", dst.display()))
        .env("XSYNC_CONFIG", "")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let expected: Vec<(PathBuf, Vec<u8>)> = {
        let mut expected: Vec<_> = names[..listed]
            .iter()
            .map(|name| (PathBuf::from(OsStr::from_bytes(name)), [b"content of " as &[u8], name].concat()))
            .collect();
        expected.sort();
        expected
    };
    assert_eq!(files(&dst), expected);
    let _ = fs::remove_dir_all(&root);
}
