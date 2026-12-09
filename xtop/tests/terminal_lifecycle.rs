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
    fn spawn(mut command: Command, width: u16, height: u16) -> Self {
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
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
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
            if let Some(status) = self.child.try_wait().unwrap() {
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
        let deadline = Instant::now() + Duration::from_secs(8);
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
        let deadline = Instant::now() + Duration::from_secs(8);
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
        let _ = self.child.wait();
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
