//! What the thumbnail helper may still do once it meets a file's contents (plan §10, R8).
//!
//! Landlock says which files it can reach, seccomp which system calls it can make. Both are for
//! the calling thread and what it starts, and can't be taken back.
//!
//! - The built-in decoders run in a child ([`decode`]) that is given the open file and says what
//!   picture it made. It can open nothing, start nothing and connect to nothing.
//! - Installed thumbnailers ([`Confined`]) are other people's programs that load what they need
//!   from anywhere, so they may read, but write only to their own temporary folder, and have no
//!   network, message bus or namespaces of their own.
//!
//! A kernel without one of the two still gets the other: old and unusual systems keep their
//! thumbnails, with the limits in `helper::confine`.

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::ptr::null_mut;

use anyhow::{Context, bail};
use image::RgbaImage;
use libc::{c_int, c_long, sock_filter, sock_fprog};

use crate::generate::Thumb;

// Landlock's rights for files (linux/landlock.h).
const EXECUTE: u64 = 1;
const WRITE_FILE: u64 = 1 << 1;
const READ_FILE: u64 = 1 << 2;
const REMOVE_DIR: u64 = 1 << 4;
const REMOVE_FILE: u64 = 1 << 5;
const MAKE_DIR: u64 = 1 << 7;
const MAKE_REG: u64 = 1 << 8;
const MAKE_SOCK: u64 = 1 << 9;
const MAKE_FIFO: u64 = 1 << 10;
const MAKE_SYM: u64 = 1 << 12;
const REFER: u64 = 1 << 13;
const TRUNCATE: u64 = 1 << 14;
const IOCTL_DEV: u64 = 1 << 15;
/// Every right that a file which isn't a folder can have.
const FILE_RIGHTS: u64 = EXECUTE | WRITE_FILE | READ_FILE | TRUNCATE | IOCTL_DEV;
const CHANGE: u64 = WRITE_FILE
    | REMOVE_DIR
    | REMOVE_FILE
    | MAKE_DIR
    | MAKE_REG
    | MAKE_SOCK
    | MAKE_FIFO
    | MAKE_SYM
    | REFER
    | TRUNCATE;

fn checked(result: c_long) -> io::Result<c_long> {
    match result {
        ..0 => Err(io::Error::last_os_error()),
        ok => Ok(ok),
    }
}

/// The Landlock version this kernel has on, or 0.
pub fn landlock_version() -> u32 {
    let version = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<u64>(),
            0usize,
            1u32,
        )
    };
    u32::try_from(version).unwrap_or(0)
}

/// The rights a kernel with this version knows.
fn known(version: u32) -> u64 {
    match version {
        0 => 0,
        1 => REFER - 1,
        2 => TRUNCATE - 1,
        3 | 4 => IOCTL_DEV - 1,
        _ => (IOCTL_DEV << 1) - 1,
    }
}

/// Rules that refuse the `handled` rights everywhere but where `allowed` gives them. `None`
/// when the kernel has no Landlock.
fn rules(handled: u64, allowed: &[(&Path, u64)]) -> io::Result<Option<OwnedFd>> {
    let version = landlock_version();
    if version == 0 {
        return Ok(None);
    }
    let handled = handled & known(version);
    // Files, network, and what else is out of reach: abstract sockets and signals to programs
    // outside. Older kernels take the first number alone.
    let attributes = [handled, 0, 0b11];
    let size = if version >= 6 { 24usize } else { 8 };
    let fd = checked(unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            attributes.as_ptr(),
            size,
            0u32,
        )
    })?;
    let set = unsafe { OwnedFd::from_raw_fd(fd as c_int) };

    #[repr(C, packed)]
    struct Beneath {
        rights: u64,
        parent: c_int,
    }
    for (path, rights) in allowed {
        let at = match std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH)
            .open(path)
        {
            Ok(at) => at,
            // Nothing there, so nothing to allow.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let mut rights = rights & handled;
        if !at.metadata()?.is_dir() {
            rights &= FILE_RIGHTS;
        }
        let rule = Beneath {
            rights,
            parent: at.as_raw_fd(),
        };
        checked(unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                set.as_raw_fd(),
                1 as c_int,
                &rule,
                0u32,
            )
        })?;
    }
    Ok(Some(set))
}

/// Put both in force. Only system calls, so it can run between fork and exec.
fn enter(rules: Option<&OwnedFd>, filter: &[sock_filter]) -> io::Result<()> {
    let program = sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_ptr().cast_mut(),
    };
    unsafe {
        checked(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
        if let Some(rules) = rules {
            checked(libc::syscall(
                libc::SYS_landlock_restrict_self,
                rules.as_raw_fd(),
                0u32,
            ))?;
        }
        if filter.is_empty() {
            return Ok(());
        }
        match checked(libc::syscall(libc::SYS_seccomp, 1u32, 0u32, &program)) {
            // A kernel built without filters.
            Err(e) if matches!(e.raw_os_error(), Some(libc::ENOSYS | libc::EINVAL)) => Ok(()),
            result => result.map(drop),
        }
    }
}

/// From here on this thread only computes: it may read and write what is open, and open nothing.
fn compute_only() -> io::Result<()> {
    enter(rules(u64::MAX, &[])?.as_ref(), &filter::decoder())
}

/// Run `work` in a child that can only compute and tell us its picture, at most `max` wide and
/// high. What it reads must be open. Not a rule for each file instead: Landlock knows files by
/// their inodes, and some file systems outside the kernel give a file a new one each time.
pub fn decode(max: u32, work: impl FnOnce() -> anyhow::Result<Thumb>) -> anyhow::Result<Thumb> {
    let (from, to) = io::pipe()?;
    let parent = std::process::id();
    // SAFETY: the helper has one thread, so the child has all of it. It ends in `_exit`.
    let child = unsafe { libc::fork() };
    if child < 0 {
        return Err(io::Error::last_os_error()).context("Can't start the decoder");
    }
    if child == 0 {
        drop(from);
        let told = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            // SAFETY: plain system calls. When the app stops the helper, this ends too.
            unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) };
            if std::os::unix::process::parent_id() != parent {
                return;
            }
            let made = compute_only()
                .context("Can't confine the decoder")
                .and_then(|()| work());
            let _ = tell(made, to);
        }));
        // SAFETY: nothing of the parent's is run on the way out.
        unsafe { libc::_exit(told.is_err().into()) };
    }
    drop(to);
    let made = hear(max, io::BufReader::new(from));
    // SAFETY: our own child, waited for once.
    while unsafe { libc::waitpid(child, null_mut(), 0) } < 0
        && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
    {}
    made
}

fn tell(made: anyhow::Result<Thumb>, mut to: impl Write) -> io::Result<()> {
    match made {
        Ok(thumb) => {
            let (width, height) = thumb.original.unwrap_or_default();
            to.write_all(b"T")?;
            for size in [thumb.image.width(), thumb.image.height(), width, height] {
                to.write_all(&size.to_le_bytes())?;
            }
            to.write_all(thumb.image.as_raw())
        }
        Err(error) => {
            to.write_all(b"E")?;
            to.write_all(format!("{error:#}").as_bytes())
        }
    }
}

/// The child met the file's contents, so what it says isn't trusted.
fn hear(max: u32, mut from: impl Read) -> anyhow::Result<Thumb> {
    let mut what = [0];
    from.read_exact(&mut what)
        .context("The decoder stopped before it was done")?;
    if what != *b"T" {
        let mut why = Vec::new();
        from.take(2000).read_to_end(&mut why)?;
        bail!("{}", String::from_utf8_lossy(&why));
    }
    let mut size = || {
        let mut size = [0; 4];
        from.read_exact(&mut size)?;
        io::Result::Ok(u32::from_le_bytes(size))
    };
    let (width, height) = (size()?, size()?);
    let original = (size()?, size()?);
    if !(1..=max).contains(&width) || !(1..=max).contains(&height) {
        bail!("The decoder made a picture of the wrong size");
    }
    let mut pixels = vec![0; width as usize * height as usize * 4];
    from.read_exact(&mut pixels)?;
    Ok(Thumb {
        image: RgbaImage::from_raw(width, height, pixels).context("Not a picture")?,
        original: (original != (0, 0)).then_some(original),
    })
}

/// From here on this process plays media with the system's GStreamer: it may read and use the
/// sound and graphics devices, and write only to GStreamer's list of plugins (`list`). Sound
/// goes over a local socket, so those stay; the network doesn't.
pub fn play_only(list: Option<&Path>) -> io::Result<()> {
    let devices = [
        "/dev/null",
        "/dev/dri",
        "/dev/snd",
        "/dev/nvidia0",
        "/dev/nvidiactl",
        "/dev/nvidia-modeset",
        "/dev/nvidia-uvm",
    ];
    let mut allowed: Vec<_> = devices
        .iter()
        .map(|at| (Path::new(at), WRITE_FILE | TRUNCATE))
        .collect();
    allowed.extend(list.map(|list| (list, CHANGE)));
    enter(rules(CHANGE, &allowed)?.as_ref(), &filter::player())
}

/// The limits for an installed thumbnailer, made before it starts.
pub struct Confined {
    rules: Option<OwnedFd>,
    filter: Vec<sock_filter>,
}

impl Confined {
    /// It may write only under `folder`, which becomes its `TMPDIR`.
    pub fn new(folder: &Path) -> io::Result<Self> {
        let devices = WRITE_FILE | TRUNCATE;
        let allowed = [
            (folder, CHANGE),
            (Path::new("/dev/null"), devices),
            // Decoding video on the graphics card.
            (Path::new("/dev/dri"), devices),
        ];
        Ok(Self {
            rules: rules(CHANGE, &allowed)?,
            filter: filter::program(),
        })
    }

    pub fn apply(self, command: &mut Command) {
        // SAFETY: `enter` makes only system calls and allocates nothing.
        unsafe { command.pre_exec(move || enter(self.rules.as_ref(), &self.filter)) };
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod filter {
    //! System call numbers are known for two processors; elsewhere there is only Landlock.
    pub fn decoder() -> Vec<libc::sock_filter> {
        Vec::new()
    }
    pub fn program() -> Vec<libc::sock_filter> {
        Vec::new()
    }
    pub fn player() -> Vec<libc::sock_filter> {
        Vec::new()
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
mod filter {
    use libc::*;

    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = 0xc000_003e;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = 0xc000_00b7;

    const LOAD: u16 = 0x20;
    const EQUAL: u16 = 0x15;
    const AT_LEAST: u16 = 0x35;
    const ANY_BIT: u16 = 0x45;
    const RETURN: u16 = 0x06;

    const ALLOW: u32 = 0x7fff_0000;
    const KILL: u32 = 0x8000_0000;
    const fn refuse(errno: c_int) -> u32 {
        0x0005_0000 | errno as u32
    }

    /// Where the number and the low half of an argument are.
    const NUMBER: u32 = 0;
    const fn argument(n: u32) -> u32 {
        16 + 8 * n
    }

    const fn step(code: u16, jt: u8, jf: u8, k: u32) -> sock_filter {
        sock_filter { code, jt, jf, k }
    }

    /// Only this processor's own system calls, each by its one number.
    fn start() -> Vec<sock_filter> {
        vec![
            step(LOAD, 0, 0, 4),
            step(EQUAL, 1, 0, ARCH),
            step(RETURN, 0, 0, KILL),
            step(LOAD, 0, 0, NUMBER),
            // x86-64's second set of numbers (x32).
            step(AT_LEAST, 0, 1, 0x4000_0000),
            step(RETURN, 0, 0, KILL),
        ]
    }

    fn answer(filter: &mut Vec<sock_filter>, call: c_long, with: u32) {
        filter.push(step(EQUAL, 0, 1, call as u32));
        filter.push(step(RETURN, 0, 0, with));
    }

    /// For `call`, `yes` if its argument `n` has any of `bits`, else `no`.
    fn by_bits(
        filter: &mut Vec<sock_filter>,
        call: c_long,
        n: u32,
        bits: c_int,
        yes: u32,
        no: u32,
    ) {
        filter.extend([
            step(EQUAL, 0, 4, call as u32),
            step(LOAD, 0, 0, argument(n)),
            step(ANY_BIT, 0, 1, bits as u32),
            step(RETURN, 0, 0, yes),
            step(RETURN, 0, 0, no),
        ]);
    }

    /// What decoding an open file and writing to an open pipe take. All else is refused.
    pub fn decoder() -> Vec<sock_filter> {
        let mut filter = start();
        let denied = refuse(EPERM);
        // The C library then uses `clone`, whose flags can be looked at.
        answer(&mut filter, SYS_clone3, refuse(ENOSYS));
        by_bits(&mut filter, SYS_clone, 0, CLONE_THREAD, ALLOW, denied);
        by_bits(&mut filter, SYS_mmap, 2, PROT_EXEC, denied, ALLOW);
        by_bits(&mut filter, SYS_mprotect, 2, PROT_EXEC, denied, ALLOW);
        // A crash may end this process, not another.
        filter.extend([
            step(EQUAL, 0, 4, SYS_tgkill as u32),
            step(LOAD, 0, 0, argument(0)),
            step(EQUAL, 0, 1, std::process::id()),
            step(RETURN, 0, 0, ALLOW),
            step(RETURN, 0, 0, denied),
        ]);
        let common = [
            SYS_read,
            SYS_write,
            SYS_readv,
            SYS_writev,
            SYS_pread64,
            SYS_close,
            SYS_fcntl,
            SYS_fstat,
            SYS_newfstatat,
            SYS_statx,
            SYS_lseek,
            SYS_gettid,
            SYS_getpid,
            SYS_getuid,
            SYS_geteuid,
            SYS_getgid,
            SYS_getegid,
            SYS_munmap,
            SYS_brk,
            SYS_madvise,
            SYS_mremap,
            SYS_exit,
            SYS_exit_group,
            SYS_sched_getaffinity,
            SYS_sched_yield,
            SYS_getrandom,
            SYS_uname,
            SYS_futex,
            SYS_rseq,
            SYS_set_robust_list,
            SYS_sigaltstack,
            SYS_rt_sigaction,
            SYS_rt_sigprocmask,
            SYS_rt_sigreturn,
            SYS_restart_syscall,
            SYS_clock_gettime,
            SYS_clock_nanosleep,
            SYS_nanosleep,
        ];
        #[cfg(target_arch = "x86_64")]
        let older = [SYS_time, SYS_gettimeofday];
        #[cfg(target_arch = "aarch64")]
        let older = [];
        for call in common.into_iter().chain(older) {
            answer(&mut filter, call, ALLOW);
        }
        filter.push(step(RETURN, 0, 0, denied));
        filter
    }

    /// What no thumbnailer needs. All else is allowed.
    pub fn program() -> Vec<sock_filter> {
        let mut filter = start();
        // No network and no message bus.
        answer(&mut filter, SYS_socket, refuse(EPERM));
        without_ways_out(filter)
    }

    /// The same, but a player's sound goes over a local socket.
    pub fn player() -> Vec<sock_filter> {
        let mut filter = start();
        filter.extend([
            step(EQUAL, 0, 4, SYS_socket as u32),
            step(LOAD, 0, 0, argument(0)),
            step(EQUAL, 0, 1, AF_UNIX as u32),
            step(RETURN, 0, 0, ALLOW),
            step(RETURN, 0, 0, refuse(EPERM)),
        ]);
        without_ways_out(filter)
    }

    fn without_ways_out(mut filter: Vec<sock_filter>) -> Vec<sock_filter> {
        let denied = refuse(EPERM);
        answer(&mut filter, SYS_clone3, refuse(ENOSYS));
        by_bits(&mut filter, SYS_clone, 0, CLONE_NEWUSER, denied, ALLOW);
        // Typing into the terminal xxplorer was started from.
        filter.extend([
            step(EQUAL, 0, 4, SYS_ioctl as u32),
            step(LOAD, 0, 0, argument(1)),
            step(EQUAL, 0, 1, TIOCSTI as u32),
            step(RETURN, 0, 0, denied),
            step(RETURN, 0, 0, ALLOW),
        ]);
        let refused = [
            // A way around this list.
            SYS_io_uring_setup,
            // Other programs, and this one's own limits.
            SYS_ptrace,
            SYS_process_vm_readv,
            SYS_process_vm_writev,
            SYS_pidfd_getfd,
            SYS_unshare,
            SYS_setns,
            // Parts of the kernel often used to break out.
            SYS_bpf,
            SYS_perf_event_open,
            SYS_userfaultfd,
            SYS_add_key,
            SYS_request_key,
            SYS_keyctl,
        ];
        for call in refused {
            answer(&mut filter, call, denied);
        }
        filter.push(step(RETURN, 0, 0, ALLOW));
        filter
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::net::TcpListener;

    /// The limits stay with the thread they are put on.
    fn on_a_thread(run: impl FnOnce() + Send) {
        std::thread::scope(|scope| scope.spawn(run).join().unwrap());
    }

    #[test]
    fn a_decoder_reaches_nothing_but_what_is_open() {
        let temp = tempfile::tempdir().unwrap();
        let secret = temp.path().join("secret");
        fs::write(&secret, "secret").unwrap();
        on_a_thread(|| {
            let mut open = fs::File::open(&secret).unwrap();
            compute_only().unwrap();
            let mut read = String::new();
            open.read_to_string(&mut read).unwrap();
            assert_eq!(read, "secret");
            assert_eq!(std::thread::spawn(|| 7).join().unwrap(), 7);

            assert!(fs::read(&secret).is_err());
            assert!(fs::write(temp.path().join("new"), "x").is_err());
            assert!(fs::remove_file(&secret).is_err());
            assert!(TcpListener::bind("127.0.0.1:0").is_err());
            assert!(Command::new("true").status().is_err());
        });
        assert!(secret.exists());
        assert!(landlock_version() > 0 || std::env::var_os("CI").is_some());
    }

    #[test]
    fn a_decoder_says_what_it_made_or_why_not() {
        let thumb = |original| Thumb {
            image: RgbaImage::from_pixel(3, 2, image::Rgba([1, 2, 3, 4])),
            original,
        };
        for original in [None, Some((30, 20))] {
            assert_eq!(decode(3, || Ok(thumb(original))).unwrap(), thumb(original));
        }
        let error = |max, work: fn() -> anyhow::Result<Thumb>| {
            format!("{:#}", decode(max, work).unwrap_err())
        };
        assert_eq!(error(9, || bail!("no such luck")), "no such luck");
        // A crash is one bad picture, and what comes back is checked.
        let crash = || unsafe { libc::_exit(1) };
        assert!(error(9, crash).contains("stopped"));
        let large = || {
            Ok(Thumb {
                image: RgbaImage::new(5, 5),
                original: None,
            })
        };
        assert!(error(4, large).contains("wrong size"));
    }

    #[test]
    fn a_thumbnailer_writes_only_to_its_own_folder() {
        let temp = tempfile::tempdir().unwrap();
        let own = temp.path().join("own");
        fs::create_dir(&own).unwrap();
        fs::write(temp.path().join("in"), "picture").unwrap();
        let run = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]).current_dir(temp.path());
            Confined::new(&own).unwrap().apply(&mut command);
            command.status().unwrap().success()
        };
        assert!(run(
            "cat in > own/out && mkdir own/d && mv own/out own/d/ && ls / > /dev/null"
        ));
        assert_eq!(fs::read(own.join("d/out")).unwrap(), b"picture");
        if landlock_version() > 0 {
            assert!(!run("echo x > in"));
            assert!(!run("echo x > new"));
            assert!(!run("rm -f in"));
            assert_eq!(fs::read(temp.path().join("in")).unwrap(), b"picture");
        }
    }

    #[test]
    fn a_thumbnailer_has_no_sockets() {
        on_a_thread(|| {
            let own = tempfile::tempdir().unwrap();
            let confined = Confined::new(own.path()).unwrap();
            enter(None, &confined.filter).unwrap();
            assert!(TcpListener::bind("127.0.0.1:0").is_err());
            assert!(std::os::unix::net::UnixDatagram::unbound().is_err());
            // A pair that leads nowhere is fine.
            assert!(std::os::unix::net::UnixStream::pair().is_ok());
            assert!(Command::new("true").status().unwrap().success());
        });
    }

    #[test]
    fn a_player_has_local_sockets_only() {
        on_a_thread(|| {
            play_only(None).unwrap();
            assert!(TcpListener::bind("127.0.0.1:0").is_err());
            assert!(std::os::unix::net::UnixDatagram::unbound().is_ok());
        });
    }
}
