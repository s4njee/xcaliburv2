//! `--tui` and `--metrics` (FEAT-F20): a copy watched on a pseudo-terminal, held, slowed down and
//! given fewer workers by keys, and its counts asked for over HTTP. However a run ends, the
//! terminal is as it was before.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const XS: &str = env!("CARGO_BIN_EXE_xs");
const MB: usize = 1 << 20;

struct Lab {
    root: tempfile::TempDir,
    port: u16,
}

impl Lab {
    /// A source of `size` bytes in one file, and some small files.
    fn new(size: usize) -> Lab {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("src/sub")).unwrap();
        let (mut big, mut x) = (Vec::with_capacity(size + 8), 0x9e37_79b9_7f4a_7c15u64);
        while big.len() < size {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            big.extend_from_slice(&x.to_le_bytes());
        }
        fs::write(root.path().join("src/big"), &big).unwrap();
        for n in 0..200 {
            fs::write(root.path().join(format!("src/sub/file {n}")), format!("{n}\n")).unwrap();
        }
        // Free a moment ago: good enough here.
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        Lab { root, port }
    }

    fn src(&self) -> String {
        format!("{}/", self.root.path().join("src").display())
    }

    fn dst(&self) -> PathBuf {
        self.root.path().join("dst")
    }

    /// `xs -a --tui --metrics=PORT ARGS` on a terminal of its own.
    fn start(&self, args: &[&str]) -> Terminal {
        let ssh = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fakessh.sh");
        // The shell leads the session: on a Mac the terminal is gone once its leader has ended.
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "\"$0\" \"$@\"; echo \"ended with $?.\"; read done", XS]);
        command.arg("-a").arg("-e").arg(ssh).arg(format!("--rsync-path={XS}")).arg(format!("--metrics={}", self.port)).args(args);
        Terminal::run(command)
    }

    fn metric(&self, name: &str) -> Option<f64> {
        let mut connection = TcpStream::connect(("127.0.0.1", self.port)).ok()?;
        connection.write_all(b"GET /metrics HTTP/1.1\r\n\r\n").ok()?;
        let mut answer = String::new();
        connection.read_to_string(&mut answer).ok()?;
        answer.lines().find_map(|line| line.strip_prefix(&format!("xs_{name} "))?.parse().ok())
    }

    fn wait_for(&self, terminal: &Terminal, name: &str, fits: impl Fn(f64) -> bool) -> f64 {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(value) = self.metric(name).filter(|value| fits(*value)) {
                return value;
            }
            assert!(Instant::now() < until, "{name} is {:?}\n{}", self.metric(name), terminal.text());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn assert_copied(&self) {
        assert!(fs::read(self.root.path().join("src/big")).unwrap() == fs::read(self.dst().join("big")).unwrap());
        for n in 0..200 {
            assert_eq!(fs::read(self.dst().join(format!("sub/file {n}"))).unwrap(), format!("{n}\n").as_bytes());
        }
    }
}

struct Terminal {
    child: Child,
    master: File,
    /// Kept open, so that the settings can be read after the program has ended.
    slave: OwnedFd,
    before: libc::termios,
    output: Arc<Mutex<Vec<u8>>>,
}

fn settings(fd: &impl AsRawFd) -> libc::termios {
    // SAFETY: `settings` is written before it is read.
    unsafe {
        let mut settings = std::mem::zeroed();
        assert_eq!(libc::tcgetattr(fd.as_raw_fd(), &mut settings), 0);
        settings
    }
}

impl Terminal {
    fn run(mut command: Command) -> Terminal {
        let (mut master, mut slave) = (0, 0);
        let mut size = libc::winsize { ws_row: 30, ws_col: 110, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: plain calls; both descriptors are new and owned from here on.
        #[allow(clippy::unnecessary_mut_passed)] // A Mac wants it mutable, Linux does not.
        let (master, slave) = unsafe {
            assert_eq!(libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), &mut size), 0);
            libc::fcntl(master, libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(slave, libc::F_SETFD, libc::FD_CLOEXEC);
            (File::from_raw_fd(master), OwnedFd::from_raw_fd(slave))
        };
        let before = settings(&slave);
        command.stdin(slave.try_clone().unwrap()).stdout(slave.try_clone().unwrap()).stderr(slave.try_clone().unwrap());
        command.env("TERM", "xterm-256color").env("LC_ALL", "en_US.UTF-8").env("XSYNC_CONFIG", "").env_remove("XSYNC_PROGRESS");
        // SAFETY: both calls are safe between fork and exec.
        unsafe {
            command.pre_exec(|| {
                libc::setsid();
                libc::ioctl(0, libc::TIOCSCTTY as _, 0);
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        let output = Arc::new(Mutex::new(Vec::new()));
        std::thread::spawn({
            let (output, mut master) = (output.clone(), master.try_clone().unwrap());
            move || {
                let mut part = [0; 4096];
                while let Ok(count @ 1..) = master.read(&mut part) {
                    output.lock().unwrap().extend_from_slice(&part[..count]);
                }
            }
        });
        Terminal { child, master, slave, before, output }
    }

    fn press(&mut self, keys: &str) {
        self.master.write_all(keys.as_bytes()).unwrap();
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.output.lock().unwrap()).into_owned()
    }

    fn wait_for(&self, text: &str) {
        let until = Instant::now() + Duration::from_secs(60);
        while !self.text().contains(text) {
            assert!(Instant::now() < until, "no {text:?} in\n{}", self.text());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The process id of xs itself.
    fn xs(&self) -> i32 {
        let ids = child_ids(self.child.id());
        assert_eq!(ids.len(), 1, "{ids:?}");
        ids[0]
    }

    /// The exit code and what was printed after the view had closed, once the run has ended.
    fn end(mut self) -> (i32, String) {
        self.wait_for("ended with ");
        std::thread::sleep(Duration::from_millis(100));
        let after = settings(&self.slave);
        assert_eq!(after.c_lflag, self.before.c_lflag, "the terminal's settings");
        assert_eq!(after.c_cc, self.before.c_cc, "the terminal's keys");
        let text = self.text();
        let (opened, closed) = (text.matches("\x1b[?1049h").count(), text.matches("\x1b[?1049l").count());
        assert_eq!((opened, closed), (1, 1), "{text}");
        let rest = text.rsplit("\x1b[?1049l").next().unwrap().to_string();
        assert!(!rest.contains("\x1b[?25l") || rest.contains("\x1b[?25h"), "the cursor is back: {rest:?}");
        let _ = self.child.kill();
        let _ = self.child.wait();
        let code = rest.rsplit("ended with ").next().unwrap().split('.').next().unwrap().parse().unwrap();
        (code, rest)
    }
}

fn child_ids(parent: u32) -> Vec<i32> {
    let found = Command::new("pgrep").arg("-P").arg(parent.to_string()).output().unwrap();
    String::from_utf8(found.stdout).unwrap().lines().map(|id| id.parse().unwrap()).collect()
}

/// Held, a copy stands still; then it goes on and is whole.
fn hold_and_go_on(args: &[&str], lab: &Lab) {
    let mut terminal = lab.start(args);
    lab.wait_for(&terminal, "copied_bytes", |bytes| bytes > 0.0);
    terminal.press(" ");
    terminal.wait_for("PAUSED");
    lab.wait_for(&terminal, "paused", |paused| paused == 1.0);
    // What was on its way arrives.
    std::thread::sleep(Duration::from_millis(1000));
    let held = lab.metric("copied_bytes").unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let later = lab.metric("copied_bytes").unwrap();
    assert!(later - held < 100_000.0, "{held} to {later} while it was held");
    let planned = (12 * MB) as f64;
    assert!(held < planned, "{held} of {planned} were there while it was held");
    terminal.press("p0");
    let (code, rest) = terminal.end();
    assert_eq!(code, 0, "{rest}");
    assert!(rest.contains("Copied 201 files"), "{rest}");
    lab.assert_copied();
}

#[test]
fn a_copy_here_is_held() {
    let lab = Lab::new(12 * MB);
    hold_and_go_on(&["--tui", "--bwlimit=3M", &lab.src(), lab.dst().to_str().unwrap()], &lab);
}

#[test]
fn a_push_is_held() {
    let lab = Lab::new(12 * MB);
    hold_and_go_on(&["--tui", "--bwlimit=3M", &lab.src(), &format!("fake:{}", lab.dst().display())], &lab);
}

#[test]
fn a_pull_is_held() {
    let lab = Lab::new(12 * MB);
    hold_and_go_on(&["--tui", "--bwlimit=3M", &format!("fake:{}", lab.src()), lab.dst().to_str().unwrap()], &lab);
}

#[test]
fn a_copy_between_two_hosts_is_held() {
    let lab = Lab::new(12 * MB);
    hold_and_go_on(&["--tui", "--bwlimit=3M", &format!("one:{}", lab.src()), &format!("two:{}", lab.dst().display())], &lab);
}

#[test]
fn a_held_push_outlives_its_timeout() {
    let lab = Lab::new(6 * MB);
    let mut terminal = lab.start(&["--tui", "--bwlimit=2M", "--timeout=1", &lab.src(), &format!("fake:{}", lab.dst().display())]);
    lab.wait_for(&terminal, "copied_bytes", |bytes| bytes > 0.0);
    terminal.press(" ");
    lab.wait_for(&terminal, "paused", |paused| paused == 1.0);
    std::thread::sleep(Duration::from_secs(4));
    terminal.press(" 0");
    let (code, rest) = terminal.end();
    assert_eq!(code, 0, "{rest}");
    lab.assert_copied();
}

#[test]
fn a_pull_with_a_timeout_is_not_held() {
    let lab = Lab::new(6 * MB);
    let mut terminal =
        lab.start(&["--tui", "--bwlimit=2M", "--timeout=5", &format!("fake:{}", lab.src()), lab.dst().to_str().unwrap()]);
    lab.wait_for(&terminal, "copied_bytes", |bytes| bytes > 0.0);
    terminal.press(" ");
    terminal.wait_for("not possible here: with --timeout, the other end would give up");
    let (code, rest) = terminal.end();
    assert_eq!(code, 0, "{rest}");
    lab.assert_copied();
}

#[test]
fn the_rate_and_the_workers_follow_the_keys() {
    for pull in [false, true] {
        let lab = Lab::new(12 * MB);
        let (source, dest) = if pull {
            (format!("fake:{}", lab.src()), lab.dst().display().to_string())
        } else {
            (lab.src(), format!("fake:{}", lab.dst().display()))
        };
        let mut terminal = lab.start(&["--tui", "-j4", "--bwlimit=3M", &source, &dest]);
        lab.wait_for(&terminal, "copied_bytes", |bytes| bytes > 0.0);
        let own = lab.metric("limit_bytes_per_second").unwrap();
        assert_eq!(own, (3 * MB) as f64);
        terminal.press("-");
        lab.wait_for(&terminal, "limit_bytes_per_second", |rate| rate == 2e6);
        terminal.press("\x1b[B");
        lab.wait_for(&terminal, "limit_bytes_per_second", |rate| rate == 1e6);
        let (from, started) = (lab.metric("copied_bytes").unwrap(), Instant::now());
        std::thread::sleep(Duration::from_secs(3));
        let rate = (lab.metric("copied_bytes").unwrap() - from) / started.elapsed().as_secs_f64();
        // A block or two of 1 MB were on their way, so it is only roughly the rate.
        assert!(rate < 2.2e6, "{rate} bytes a second at 1 MB/s");
        terminal.press("[[[[[[");
        lab.wait_for(&terminal, "workers_allowed", |allowed| allowed == 1.0);
        assert_eq!(lab.metric("workers"), Some(4.0));
        terminal.press("]");
        lab.wait_for(&terminal, "workers_allowed", |allowed| allowed == 2.0);
        // Held meanwhile: without a limit the rest is copied before anyone can ask.
        terminal.press(" ");
        lab.wait_for(&terminal, "paused", |paused| paused == 1.0);
        terminal.press("[0");
        // The other end of a pull keeps to its --bwlimit.
        lab.wait_for(&terminal, "limit_bytes_per_second", |rate| rate == if pull { own } else { 0.0 });
        terminal.press(" ");
        let (code, rest) = terminal.end();
        assert_eq!(code, 0, "{rest}");
        lab.assert_copied();
    }
}

#[test]
fn q_goes_back_to_the_usual_display_and_nothing_said_is_lost() {
    let lab = Lab::new(8 * MB);
    // SAFETY: a plain call.
    let root = unsafe { libc::geteuid() } == 0;
    let secret = lab.root.path().join("src/secret");
    fs::write(&secret, "x").unwrap();
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o000)).unwrap();
    let mut terminal = lab.start(&["--tui", "-v", "--bwlimit=2M", &lab.src(), lab.dst().to_str().unwrap()]);
    lab.wait_for(&terminal, "copied_bytes", |bytes| bytes > 0.0);
    terminal.press("q");
    terminal.wait_for("\x1b[?1049l");
    let (code, rest) = terminal.end();
    assert_eq!(code, if root { 0 } else { 23 }, "{rest}");
    assert!((0..200).all(|n| rest.contains(&format!("sub/file {n}\r\n"))), "{rest}");
    assert!(root || rest.contains("secret"), "{rest}");
    assert!(rest.contains("\x1b[?2026h"), "the usual display goes on: {rest}");
    lab.assert_copied();
}

#[test]
fn a_signal_while_it_is_held_leaves_the_terminal_and_the_destination_clean() {
    let lab = Lab::new(12 * MB);
    let mut terminal = lab.start(&["--tui", "--bwlimit=3M", &lab.src(), &format!("fake:{}", lab.dst().display())]);
    lab.wait_for(&terminal, "copied_bytes", |bytes| bytes > 0.0);
    terminal.press(" ");
    lab.wait_for(&terminal, "paused", |paused| paused == 1.0);
    // SAFETY: a signal to a child that has not been waited for.
    unsafe { libc::kill(terminal.xs(), libc::SIGTERM) };
    let (code, rest) = terminal.end();
    assert_eq!(code, 20, "{rest}");
    assert!(rest.contains("code 20"), "{rest}");
}

#[test]
fn the_other_end_may_die_while_the_copy_is_held() {
    let lab = Lab::new(12 * MB);
    let mut terminal = lab.start(&["--tui", "--bwlimit=3M", &lab.src(), lab.dst().to_str().unwrap()]);
    lab.wait_for(&terminal, "copied_bytes", |bytes| bytes > 0.0);
    terminal.press(" ");
    lab.wait_for(&terminal, "paused", |paused| paused == 1.0);
    let children = child_ids(terminal.xs() as u32);
    assert_eq!(children.len(), 1, "{children:?}");
    // SAFETY: a signal to the copy's own second process.
    unsafe { libc::kill(children[0], libc::SIGKILL) };
    let (code, rest) = terminal.end();
    assert_ne!(code, 0, "{rest}");
}

fn refused(args: &[&str]) -> (i32, String) {
    let output = Command::new(XS).args(args).env("XSYNC_CONFIG", "").stdin(Stdio::null()).output().unwrap();
    (output.status.code().unwrap(), String::from_utf8_lossy(&output.stderr).into_owned())
}

#[test]
fn without_a_terminal_or_with_another_display_it_is_refused() {
    let lab = Lab::new(10);
    let (src, dst) = (lab.src(), lab.dst().display().to_string());
    let (code, said) = refused(&["-a", "--tui", &src, &dst]);
    assert_eq!((code, said.as_str()), (1, "xs: --tui needs a terminal on standard error\n"));
    for other in ["--progress=json", "--no-progress", "-q", "--watch"] {
        let (code, said) = refused(&["-a", "--tui", other, &src, &dst]);
        assert_eq!(code, 1, "{other}: {said}");
        assert!(said.contains(&format!("--tui cannot be combined with {other}")), "{other}: {said}");
    }
    assert!(!lab.dst().exists());
}

#[test]
fn a_port_that_is_taken_or_wrong_is_said_before_anything_is_copied() {
    let lab = Lab::new(10);
    let taken = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = format!("--metrics={}", taken.local_addr().unwrap().port());
    let (code, said) = refused(&["-a", &port, &lab.src(), lab.dst().to_str().unwrap()]);
    assert_eq!(code, 10, "{said}");
    assert!(said.contains("--metrics: 127.0.0.1:"), "{said}");
    let (code, said) = refused(&["-a", "--metrics=example.org:80", &lab.src(), lab.dst().to_str().unwrap()]);
    assert_eq!(code, 1, "{said}");
    assert!(!lab.dst().exists());
}
