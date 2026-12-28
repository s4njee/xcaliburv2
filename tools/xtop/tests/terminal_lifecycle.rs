#![cfg(unix)]

use std::{
    fs::File,
    io::{Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::process::CommandExt,
    },
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Pty {
    master: File,
    slave: File,
    child: Child,
    original_flags: libc::tcflag_t,
    output: Vec<u8>,
    screen: vt100::Parser,
}

impl Pty {
    // macOS declares openpty's winsize pointer mutable; Linux declares it const.
    #[allow(clippy::unnecessary_mut_passed)]
    fn spawn(command: Command, width: u16, height: u16) -> Self {
        Self::open(command, width, height, false)
    }

    /// With `controlling`, the PTY is the terminal of the child's session, as a login's is.
    #[allow(clippy::unnecessary_mut_passed)]
    fn open(mut command: Command, width: u16, height: u16, controlling: bool) -> Self {
        // A child of another test must not keep this PTY open.
        static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _alone = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
        let mut master = -1;
        let mut slave = -1;
        let mut size = libc::winsize {
            ws_col: width,
            ws_row: height,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        // SAFETY: openpty initializes the two descriptors and reads the supplied winsize.
        // macOS declares the winsize pointer mutable; Linux declares it const.
        assert_eq!(
            unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut size,
                )
            },
            0
        );
        // SAFETY: each descriptor returned above is uniquely owned by its File.
        let master = unsafe { File::from_raw_fd(master) };
        let slave = unsafe { File::from_raw_fd(slave) };
        for end in [&master, &slave] {
            // SAFETY: fcntl operates on an open descriptor.
            unsafe { libc::fcntl(end.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        let mut original = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: tcgetattr writes initialized termios on success.
        assert_eq!(
            unsafe { libc::tcgetattr(slave.as_raw_fd(), original.as_mut_ptr()) },
            0
        );
        let original_flags = unsafe { original.assume_init() }.c_lflag;
        // SAFETY: fcntl operates on the open master descriptor.
        let flags = unsafe { libc::fcntl(master.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(
            unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) },
            0
        );
        command
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave.try_clone().unwrap()))
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env_remove("NO_COLOR");
        // SAFETY: this pre-exec closure only uses async-signal-safe system calls.
        // Leave the PTY without a controlling session so macOS does not revoke its
        // termios state as soon as the child exits. Crossterm falls back to stdin.
        unsafe {
            command.pre_exec(move || {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if controlling && libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        Self {
            master,
            slave,
            child,
            original_flags,
            output: Vec::new(),
            screen: vt100::Parser::new(height, width, 0),
        }
    }

    fn drain(&mut self) {
        let mut bytes = [0; 8192];
        loop {
            match self.master.read(&mut bytes) {
                Ok(0) => break,
                Ok(size) => {
                    self.output.extend_from_slice(&bytes[..size]);
                    self.screen.process(&bytes[..size]);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
                Err(error) => panic!("PTY read: {error}"),
            }
        }
    }

    fn wait_for(&mut self, needle: &[u8]) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            // Asked first: what it wrote before it ended is then in what is read.
            let ended = self.child.try_wait().unwrap();
            self.drain();
            if self
                .output
                .windows(needle.len())
                .any(|value| value == needle)
                || self
                    .screen
                    .screen()
                    .contents()
                    .contains(std::str::from_utf8(needle).unwrap())
            {
                return;
            }
            if let Some(status) = ended {
                panic!(
                    "child exited {status}: {}",
                    String::from_utf8_lossy(&self.output)
                );
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!(
            "PTY timed out waiting for {:?}: {}",
            String::from_utf8_lossy(needle),
            String::from_utf8_lossy(&self.output[self.output.len().saturating_sub(600)..])
        );
    }

    fn wait_screen(&mut self, needle: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            self.drain();
            if self.screen.screen().contents().contains(needle) {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!(
            "PTY screen did not show {needle:?}: {}",
            self.screen.screen().contents()
        );
    }

    fn finish(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(20);
        let status = loop {
            self.drain();
            if let Some(status) = self.child.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "PTY child did not exit");
            thread::sleep(Duration::from_millis(10));
        };
        self.drain();
        let mut current = std::mem::MaybeUninit::<libc::termios>::uninit();
        // SAFETY: the retained slave descriptor remains valid after the child exits.
        assert_eq!(
            unsafe { libc::tcgetattr(self.slave.as_raw_fd(), current.as_mut_ptr()) },
            0
        );
        // macOS may set the kernel-managed PENDIN flag after tcsetattr; compare the
        // behavioral flags raw mode changes, rather than that transient status bit.
        let mode_flags = libc::ECHO | libc::ECHONL | libc::ICANON | libc::ISIG | libc::IEXTEN;
        assert_eq!(
            unsafe { current.assume_init() }.c_lflag & mode_flags,
            self.original_flags & mode_flags,
            "raw-mode flags were not restored"
        );
        assert!(
            self.output.windows(8).any(|v| v == b"\x1b[?1049l"),
            "alternate screen was not left"
        );
        assert!(
            self.output.windows(6).any(|v| v == b"\x1b[?25h"),
            "cursor was not restored"
        );
        assert!(
            self.output.windows(8).any(|v| v == b"\x1b[?1006l"),
            "mouse mode was not restored"
        );
        assert!(
            self.output.windows(8).any(|v| v == b"\x1b[?2004l"),
            "bracketed paste was not restored"
        );
        status
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        // macOS lets a session end only once its terminal's output is read or its master closed.
        self.master = File::open("/dev/null").unwrap();
        let _ = self.child.wait();
    }
}

/// Machines to watch: `nas` over ssh (a stand-in that runs the sampler here), `down` that does not
/// answer, `lab` over xsh without an xtop, and `extra`, which only xsh knows.
struct Fleet(tempfile::TempDir);

impl Fleet {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
        write("config.yaml", "{}\n");
        write(
            "hosts.toml",
            "[[host]]\nname = \"desk\"\n\
             [[host]]\nname = \"nas\"\nssh = \"me@nas\"\ngroups = [\"home\"]\n\
             [[host]]\nname = \"down\"\nssh = \"down\"\n\
             [[host]]\nname = \"lab\"\nssh = \"lab\"\ntransport = \"xsh\"\n",
        );
        write(
            "ssh",
            r#"#!/bin/sh
while [ "$1" != -- ]; do shift; done
shift
if [ "$1" = down ]; then
  echo 'ssh: connect to host down port 22: No route to host' >&2
  exit 255
fi
echo "$$" >> "$FLEET/pids"
# The command is one "/bin/sh -c ...". Without exec, dash stays as its parent.
exec /bin/sh -c "exec $2"
"#,
        );
        write(
            "xsh",
            r#"#!/bin/sh
case "$*" in
  'peers --json') echo '[{"name":"lab"},{"name":"extra","reachable":true,"path":"direct"}]' ;;
  'stats -- lab'|'stats -- extra')
    echo "$$" >> "$FLEET/pids"
    while cat "$FLEET/$3.json"; do sleep 0.5; done ;;
  *) echo 'xtop is not installed there' >&2; exit 127 ;;
esac
"#,
        );
        for name in ["ssh", "xsh"] {
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(root.join(name), mode).unwrap();
        }
        for (name, load) in [("lab", 33), ("extra", 72)] {
            let sample = x_hosts::stats::HostSample {
                host: x_hosts::stats::HostStats {
                    cpus: vec![load, load],
                    cpu_mhz: vec![3100, 3100],
                    mem_total: 8 << 30,
                    mem_available: 3 << 30,
                    net_rx: 3 << 20,
                    ..Default::default()
                },
                gpus: Vec::new(),
            };
            write(
                &format!("{name}.json"),
                &(serde_json::to_string(&sample).unwrap() + "\n"),
            );
        }
        Self(directory)
    }

    fn xtop(&self, options: &[&str]) -> Command {
        let root = self.0.path();
        let path = std::env::var_os("PATH").unwrap_or_default();
        let all = std::iter::once(root.to_owned()).chain(std::env::split_paths(&path));
        let mut command = Command::new(env!("CARGO_BIN_EXE_xtop"));
        command
            .args(options)
            .arg("--config")
            .arg(root.join("config.yaml"))
            .env("PATH", std::env::join_paths(all).unwrap())
            .env("FLEET", root)
            .env("XCAL_HOSTS", root.join("hosts.toml"))
            .env("XCAL_SSH", root.join("ssh"))
            .env("XCAL_XTOP_REMOTE_BIN", env!("CARGO_BIN_EXE_xtop"))
            .env("XDG_RUNTIME_DIR", root);
        command
    }

    fn pids(&self) -> Vec<libc::pid_t> {
        let text = std::fs::read_to_string(self.0.path().join("pids")).unwrap_or_default();
        text.lines().map(|line| line.parse().unwrap()).collect()
    }

    /// Nothing it started is still running.
    #[track_caller]
    fn all_gone(&self) {
        assert!(!self.pids().is_empty());
        for pid in self.pids() {
            let deadline = Instant::now() + Duration::from_secs(5);
            // SAFETY: signal zero only checks whether the process exists.
            while unsafe { libc::kill(pid, 0) } == 0 {
                assert!(Instant::now() < deadline, "process {pid} is still there");
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

#[test]
fn the_overview_opens_machines_and_comes_back() {
    let fleet = Fleet::new();
    let mut tty = Pty::spawn(fleet.xtop(&["--hosts", "all"]), 130, 50);
    tty.wait_screen("5 machines");
    for panel in ["desk  Live", "nas  Live", "lab  Live", "extra  Live"] {
        tty.wait_screen(panel);
    }
    tty.wait_screen("down  Unavailable");
    tty.wait_screen("No route to host");
    tty.wait_screen(" 33%");

    // One with an xtop opens as this machine would, processes and all.
    tty.master.write_all(b"j\r").unwrap();
    tty.wait_screen("esc back");
    tty.wait_screen("processes / all");
    tty.wait_screen("| live |");
    // Its process ids mean something else here.
    tty.master.write_all(b"x").unwrap();
    tty.wait_screen("Process actions work only on this machine, not on nas");
    tty.master.write_all(b"N").unwrap();
    tty.wait_screen("Process actions work only on this machine, not on nas");
    tty.master.write_all(b"\x1b").unwrap();
    tty.wait_screen("| live |");
    tty.master.write_all(b"\x1b").unwrap();
    tty.wait_screen("5 machines");

    // One that does not answer says why and stays in the overview.
    tty.master.write_all(b"j\r").unwrap();
    tty.wait_screen(" down: ssh: connect to host down");

    // One without an xtop shows what xsh has.
    tty.master.write_all(b"j\r").unwrap();
    tty.wait_screen("No xtop there, so only its totals");
    tty.wait_screen("> lab  Live");
    tty.wait_screen("3.1G");
    tty.master.write_all(b"\x1b").unwrap();
    tty.wait_screen("5 machines");
    tty.master.write_all(b"q").unwrap();
    assert!(tty.finish().success());
    fleet.all_gone();
}

#[test]
fn a_selector_picks_machines() {
    let fleet = Fleet::new();
    let mut tty = Pty::spawn(fleet.xtop(&["--hosts", "@home"]), 80, 24);
    tty.wait_screen("1 machine ");
    tty.wait_screen("nas  Live");
    tty.master.write_all(b"q").unwrap();
    assert!(tty.finish().success());
    fleet.all_gone();

    let typo = fleet.xtop(&["--hosts", "nsa"]).output().unwrap();
    assert!(!typo.status.success());
    let said = String::from_utf8_lossy(&typo.stderr);
    assert!(said.contains("no host named \"nsa\""), "{said}");
}

#[test]
fn one_machine_fills_the_screen_and_reconnects() {
    let fleet = Fleet::new();
    let mut tty = Pty::spawn(fleet.xtop(&["--host", "nas"]), 130, 40);
    tty.wait_screen("| live |");
    let first = fleet.pids();
    // SAFETY: the sampler this test started, which the stand-in's process became.
    unsafe { libc::kill(first[0], libc::SIGKILL) };
    tty.wait_screen("sampler error: nas: ");
    tty.wait_screen("ERROR");
    tty.wait_screen("| live |");
    assert_eq!(fleet.pids().len(), 2);
    tty.master.write_all(b"q").unwrap();
    assert!(tty.finish().success());
    fleet.all_gone();

    let mut extra = Pty::spawn(fleet.xtop(&["--host", "extra"]), 80, 24);
    extra.wait_screen("> extra  Live  direct");
    extra.master.write_all(b"q").unwrap();
    assert!(extra.finish().success());

    let mut down = Pty::spawn(fleet.xtop(&["--host", "down"]), 80, 24);
    down.wait_for(b"xtop: down: ssh: connect to host down port 22: No route to host");
    assert!(!down.finish().success());
}

#[test]
fn the_sampler_takes_orders_and_ends_with_its_input() {
    use std::io::BufRead;
    let fleet = Fleet::new();
    for kind in ["full", "host"] {
        let mut child = fleet
            .xtop(&["--sample", kind, "--interval", "5"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
        let first = lines.next().unwrap().unwrap();
        assert!(first.starts_with('{') && first.ends_with('}'));
        input.write_all(b"something new\ninterval 0.5\n").unwrap();
        let asked = Instant::now();
        lines.next().unwrap().unwrap();
        lines.next().unwrap().unwrap();
        assert!(asked.elapsed() < Duration::from_secs(5), "{kind}");
        drop(input);
        assert!(child.wait().unwrap().success(), "{kind}");
    }
}

#[test]
fn settings_save_preferences_and_pause_remains_keyboard_responsive() {
    struct Directory(std::path::PathBuf);
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root =
        Directory(std::env::temp_dir().join(format!("xtop-pty-settings-{}", std::process::id())));
    std::fs::create_dir(&root.0).unwrap();
    let config = root.0.join("config.yaml");
    std::fs::write(&config, "{}\n").unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtop"));
    command.args(["--fixture", "--config", config.to_str().unwrap()]);
    let mut pty = Pty::spawn(command, 120, 40);
    pty.wait_screen("FIXTURE DATA");
    pty.wait_for(b"c/m/d sort");
    pty.master.write_all(b"p").unwrap();
    pty.wait_screen("PROCS PAUSED");
    pty.master.write_all(b"s").unwrap();
    pty.wait_screen("settings / w save");
    pty.master
        .write_all(b"\x1b[C\x1b[B\x1b[C\x1b[B\x1b[C\x1b[B\x1b[Cw")
        .unwrap();
    pty.wait_screen("Saved preferences");
    pty.master.write_all(b"\x1b").unwrap();
    // Wait until the settings overlay closes before sending another key.
    pty.wait_screen("WindowServer");
    pty.wait_screen("PROCS PAUSED");
    pty.master.write_all(b"q").unwrap();
    assert!(pty.finish().success());
    let xtop::config::Command::Run(saved) =
        xtop::config::Config::parse(["--config".into(), config.to_str().unwrap().into()]).unwrap()
    else {
        panic!()
    };
    assert_eq!(saved.themes.name(), "ceres");
    assert_eq!(saved.interval, Duration::from_secs(2));
    assert_eq!(saved.layout, xtop::config::LayoutPreset::Compact);
    assert!(!saved.columns.pid);
    assert_eq!(std::fs::read_to_string(config).unwrap(), "{}\n");
}

#[cfg(target_os = "macos")]
#[test]
fn live_ui_finds_inspects_and_confirms_quit_of_an_owned_disposable_child() {
    use std::os::unix::process::ExitStatusExt;
    struct Disposable(Child);
    impl Drop for Disposable {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut disposable = Disposable(Command::new("/bin/sleep").arg("60").spawn().unwrap());
    let pid = disposable.0.id();
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtop"));
    command.args(["--interval", "0.5"]);
    let mut pty = Pty::spawn(command, 120, 40);
    pty.wait_screen("LIVE");
    pty.master
        .write_all(format!("/{pid}\r\r").as_bytes())
        .unwrap();
    pty.wait_screen("process / up down");
    pty.wait_screen(&format!("PID {pid}"));
    pty.master.write_all(b"x").unwrap();
    pty.wait_screen("process action / esc");
    pty.master.write_all(b"\r").unwrap();
    pty.wait_screen("confirm exact process");
    assert!(disposable.0.try_wait().unwrap().is_none());
    pty.master.write_all(b"y").unwrap();
    pty.wait_screen(&format!("sent to PID {pid}"));
    let began = Instant::now();
    loop {
        if let Some(status) = disposable.0.try_wait().unwrap() {
            assert_eq!(status.signal(), Some(libc::SIGTERM));
            break;
        }
        assert!(began.elapsed() < Duration::from_secs(3));
        thread::sleep(Duration::from_millis(10));
    }
    pty.master.write_all(b"q").unwrap();
    assert!(pty.finish().success());
}

#[test]
fn theme_keys_redraw_in_a_terminal_and_preserve_cleanup() {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtop"));
    command.args(["--fixture", "--theme", "md7-dracula", "--color", "rgb"]);
    let mut pty = Pty::spawn(command, 120, 40);
    pty.wait_screen("t:md7-dracula");
    pty.wait_for(b"c/m/d sort");
    pty.master.write_all(b"t").unwrap();
    pty.wait_screen("t:md7-dracula-light");
    pty.master.write_all(b"T").unwrap();
    pty.wait_screen("t:md7-dracula ");
    pty.master.write_all(b"q").unwrap();
    assert!(pty.finish().success());
}

#[test]
fn live_sampler_keeps_keyboard_responsive_and_restores_terminal() {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtop"));
    command.args(["--interval", "5"]);
    let mut pty = Pty::spawn(command, 120, 40);
    pty.wait_for(b"LIVE");
    pty.master.write_all(b"q").unwrap();
    let began = Instant::now();
    assert!(pty.finish().success());
    assert!(began.elapsed() < Duration::from_secs(2));
}

#[test]
fn without_a_terminal_it_says_what_an_installed_program_needs() {
    let output = Command::new(env!("CARGO_BIN_EXE_xtop"))
        .args(["--fixture", "--no-preferences"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(said.contains("a terminal is needed"), "{said}");
    assert!(!said.contains("cargo"), "{said}");
}

#[test]
fn normal_quit_restores_terminal_after_resize() {
    let mut pty = Pty::spawn(
        {
            let mut command = Command::new(env!("CARGO_BIN_EXE_xtop"));
            command.arg("--fixture");
            command
        },
        120,
        40,
    );
    pty.wait_for(b"FIXTURE DATA");
    // Drain the entire first frame so stdout cannot block before input polling starts.
    pty.wait_for(b"c/m/d sort");
    thread::sleep(Duration::from_millis(100));
    let size = libc::winsize {
        ws_col: 60,
        ws_row: 18,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    pty.screen.screen_mut().set_size(18, 60);
    // SAFETY: ioctl reads a winsize and notifies the PTY foreground process group.
    assert_eq!(
        unsafe { libc::ioctl(pty.master.as_raw_fd(), libc::TIOCSWINSZ, &size) },
        0
    );
    // No controlling process group in this harness; deliver the normal resize signal explicitly.
    assert_eq!(
        unsafe { libc::kill(pty.child.id() as i32, libc::SIGWINCH) },
        0
    );
    // Match the compact summary on screen after the resize is drawn.
    pty.wait_screen("MEM 18.4/32 GiB");
    pty.master.write_all(b"q").unwrap();
    assert!(pty.finish().success());
}

/// A shell with job control, in which someone starts xtop.
fn in_a_shell(options: &str) -> Pty {
    let mut shell = Command::new("/bin/sh");
    shell
        .arg("-i")
        .env_remove("ENV")
        .env("PS1", "ready> ")
        .env("XTOP", env!("CARGO_BIN_EXE_xtop"));
    let mut pty = Pty::open(shell, 100, 30, true);
    pty.wait_prompt();
    pty.type_line(&format!("\"$XTOP\" {options}"));
    pty
}

impl Pty {
    fn wait_prompt(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !self
            .screen
            .screen()
            .contents()
            .trim_end()
            .ends_with("ready>")
        {
            let screen = self.screen.screen().contents();
            assert!(Instant::now() < deadline, "no prompt: {screen}");
            thread::sleep(Duration::from_millis(10));
            self.drain();
        }
    }

    fn type_line(&mut self, line: &str) {
        self.master.write_all(line.as_bytes()).unwrap();
        self.master.write_all(b"\n").unwrap();
    }

    /// The shell is back, and the terminal is as programs expect it.
    #[track_caller]
    fn check_shell(&mut self) {
        self.wait_prompt();
        // The words are put together by the shell, so that what was typed does not count.
        self.type_line(
            "case $(stty -a) in *-icanon*|*-isig*) echo is-$((1+0));; *) echo is-$((1+1));; esac",
        );
        self.wait_screen("is-2");
        self.wait_prompt();
        self.type_line("clear");
        self.wait_prompt();
        assert!(!self.screen.screen().hide_cursor());
    }

    fn job(&self) -> libc::pid_t {
        // SAFETY: only asks which process group is in the foreground.
        let group = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        assert!(group > 0 && group != self.child.id() as libc::pid_t);
        group
    }

    fn resize(&mut self, width: u16, height: u16) {
        let size = libc::winsize {
            ws_col: width,
            ws_row: height,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        self.screen.screen_mut().set_size(height, width);
        // SAFETY: ioctl reads a winsize.
        let done = unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size) };
        assert_eq!(done, 0);
    }
}

#[test]
fn ctrl_z_gives_the_shell_its_terminal_and_fg_brings_xtop_back() {
    let mut pty = in_a_shell("--fixture");
    pty.wait_screen("fixture processes  |  static");
    pty.master.write_all(&[26]).unwrap();
    pty.check_shell();
    // The window can change while xtop is not looking.
    pty.resize(120, 40);
    pty.type_line("fg");
    pty.wait_screen("fixture processes  |  static sample");
    // Keys work at once.
    let asked = Instant::now();
    pty.master.write_all(b"/safari").unwrap();
    pty.wait_screen("2 matches");
    assert!(asked.elapsed() < Duration::from_secs(2));
    pty.master.write_all(b"\x1b").unwrap();
    pty.wait_screen("filter: safari");
    pty.master.write_all(b"q").unwrap();
    pty.check_shell();
}

#[test]
fn stop_signals_from_outside_leave_a_working_terminal() {
    let mut pty = in_a_shell("--interval 0.5");
    pty.wait_screen("| live |");
    // SAFETY: the job this test's shell started.
    unsafe { libc::kill(-pty.job(), libc::SIGTSTP) };
    pty.check_shell();
    // Longer than the three samples after which rates start afresh.
    thread::sleep(Duration::from_secs(2));
    pty.type_line("fg");
    pty.wait_screen("| live |");
    pty.master.write_all(b"q").unwrap();
    pty.check_shell();
}

#[test]
fn a_stop_that_was_not_seen_coming_is_repaired_on_the_way_back() {
    let mut pty = in_a_shell("--fixture");
    pty.wait_screen("fixture processes  |  static");
    // SAFETY: the job this test's shell started.
    unsafe { libc::kill(-pty.job(), libc::SIGSTOP) };
    thread::sleep(Duration::from_millis(500));
    pty.drain();
    pty.output.clear();
    pty.type_line("fg");
    pty.wait_for(b"\x1b[?1049h");
    pty.master.write_all(b"/safari").unwrap();
    pty.wait_screen("2 matches");
    pty.master.write_all(&[3]).unwrap();
    pty.check_shell();
}

#[test]
fn xtop_ends_quietly_when_its_terminal_goes_away() {
    for options in [
        &["--fixture"][..],
        &["--interval", "5"],
        &["--hosts", "all"],
    ] {
        for controlling in [false, true] {
            let mut command = Command::new(env!("CARGO_BIN_EXE_xtop"));
            let none = tempfile::tempdir().unwrap();
            command
                .args(options)
                .env("XCAL_HOSTS", none.path().join("none"));
            let mut pty = Pty::open(command, 100, 30, controlling);
            pty.wait_for(b"xtop");
            thread::sleep(Duration::from_millis(200));
            pty.drain();
            // Both ends this test holds, as when a terminal's window closes.
            pty.master = File::open("/dev/null").unwrap();
            pty.slave = File::open("/dev/null").unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            let status = loop {
                if let Some(status) = pty.child.try_wait().unwrap() {
                    break status;
                }
                assert!(Instant::now() < deadline, "{options:?} is still running");
                thread::sleep(Duration::from_millis(10));
            };
            assert!(status.success(), "{options:?} {controlling}: {status}");
        }
    }
}

#[test]
fn ctrl_c_restores_terminal() {
    let mut pty = Pty::spawn(
        {
            let mut command = Command::new(env!("CARGO_BIN_EXE_xtop"));
            command.arg("--fixture");
            command
        },
        80,
        24,
    );
    pty.wait_for(b"FIXTURE DATA");
    pty.master.write_all(&[3]).unwrap();
    assert!(pty.finish().success());
}

#[test]
fn termination_signal_restores_terminal() {
    let mut pty = Pty::spawn(
        {
            let mut command = Command::new(env!("CARGO_BIN_EXE_xtop"));
            command.args(["--interval", "5"]);
            command
        },
        120,
        40,
    );
    pty.wait_for(b"LIVE");
    // SAFETY: the PID belongs to this test's live child process.
    assert_eq!(
        unsafe { libc::kill(pty.child.id() as i32, libc::SIGTERM) },
        0
    );
    assert!(pty.finish().success());
}

#[test]
fn panic_and_error_paths_restore_terminal() {
    for mode in ["panic", "error", "worker-panic"] {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "pty_probe_child", "--nocapture"])
            .env("XTOP_PTY_PROBE", mode);
        let mut pty = Pty::spawn(command, 80, 24);
        let status = pty.finish();
        assert_eq!(status.success(), mode != "panic");
        if mode == "worker-panic" {
            let text = String::from_utf8_lossy(&pty.output);
            assert!(text.find("worker error shown").unwrap() < text.find("\x1b[?1049l").unwrap());
        }
    }
}

/// This child is launched by the test above; no production test-only hooks are needed.
#[test]
fn pty_probe_child() {
    let Ok(mode) = std::env::var("XTOP_PTY_PROBE") else {
        return;
    };
    let mut session = xtop::terminal::Session::enter(true).unwrap();
    session
        .terminal
        .draw(|frame| frame.render_widget("probe ready", frame.area()))
        .unwrap();
    if mode == "panic" {
        panic!("intentional terminal cleanup probe");
    }
    if mode == "worker-panic" {
        struct Broken;
        impl xtop::collectors::Source for Broken {
            fn sample(&mut self) -> Result<xtop::model::Snapshot, String> {
                panic!("intentional worker probe")
            }
        }
        let sampler = xtop::collectors::Sampler::spawn(Duration::from_secs(1), || Broken).unwrap();
        let began = Instant::now();
        loop {
            if let Some(result) = sampler.take() {
                assert!(result.unwrap_err().contains("panic"));
                println!("worker error shown");
                break;
            }
            assert!(began.elapsed() < Duration::from_secs(2));
            thread::sleep(Duration::from_millis(10));
        }
        drop(sampler);
        session.finish().unwrap();
        return;
    }
    let result: std::io::Result<()> = Err(std::io::Error::other("intentional error path"));
    assert!(result.is_err());
    drop(session);
}
