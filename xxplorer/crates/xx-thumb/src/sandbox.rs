//! What the thumbnail helper may still do once it meets a file's contents (plan §10, R8).
//!
//! Landlock says which files it can reach, seccomp which system calls it can make. Both are for
//! the calling thread and what it starts, and can't be taken back.
//!
//! - The built-in decoders ([`decode_only`]) read the one item and use the thumbnail cache.
//!   They start no programs and open no connections.
//! - Installed thumbnailers ([`Confined`]) are other people's programs that load what they need
//!   from anywhere, so they may read, but write only to their own temporary folder, and have no
//!   network, message bus or namespaces of their own.
//!
//! A kernel without one of the two still gets the other: old and unusual systems keep their
//! thumbnails, with the limits in `helper::confine`.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use libc::{c_int, c_long, sock_filter, sock_fprog};

// Landlock's rights for files (linux/landlock.h).
const EXECUTE: u64 = 1;
const WRITE_FILE: u64 = 1 << 1;
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;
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

/// From here on this thread only decodes: it reads `source` (a file, or a folder whose pictures
/// are previewed) and reads and writes under `cache`, which must exist.
pub fn decode_only(source: &Path, cache: &Path) -> io::Result<()> {
    let in_cache =
        READ_FILE | READ_DIR | WRITE_FILE | TRUNCATE | MAKE_REG | MAKE_DIR | REMOVE_FILE | REFER;
    let rules = rules(
        u64::MAX,
        &[(source, READ_FILE | READ_DIR), (cache, in_cache)],
    )?;
    enter(rules.as_ref(), &filter::decoder())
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

    /// What decoding, reading a file and writing a cache entry take. All else is refused.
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
            SYS_pwrite64,
            SYS_close,
            SYS_fcntl,
            SYS_openat,
            SYS_fstat,
            SYS_newfstatat,
            SYS_statx,
            SYS_getdents64,
            SYS_lseek,
            SYS_faccessat,
            SYS_faccessat2,
            SYS_readlinkat,
            SYS_getcwd,
            SYS_mkdirat,
            SYS_unlinkat,
            SYS_renameat,
            SYS_renameat2,
            SYS_linkat,
            SYS_fchmod,
            SYS_ftruncate,
            SYS_fsync,
            SYS_fdatasync,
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
        let older = [
            SYS_open,
            SYS_stat,
            SYS_lstat,
            SYS_access,
            SYS_readlink,
            SYS_unlink,
            SYS_mkdir,
            SYS_rename,
            SYS_link,
            SYS_time,
            SYS_gettimeofday,
        ];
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
            // The network, the message bus, and the way around this list.
            SYS_socket,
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
    fn a_decoder_reaches_only_its_file_and_the_cache() {
        let temp = tempfile::tempdir().unwrap();
        let at = |name: &str| temp.path().join(name);
        let (source, secret, cache) = (at("a.png"), at("secret"), at("cache"));
        fs::write(&source, "picture").unwrap();
        fs::write(&secret, "secret").unwrap();
        fs::create_dir(&cache).unwrap();
        let landlock = landlock_version() > 0;
        on_a_thread(|| {
            decode_only(&source, &cache).unwrap();
            assert_eq!(fs::read(&source).unwrap(), b"picture");
            fs::create_dir(cache.join("large")).unwrap();
            fs::write(cache.join("large/.new"), "x").unwrap();
            fs::rename(cache.join("large/.new"), cache.join("large/x")).unwrap();
            assert_eq!(fs::read(cache.join("large/x")).unwrap(), b"x");
            assert_eq!(std::thread::spawn(|| 7).join().unwrap(), 7);

            assert!(TcpListener::bind("127.0.0.1:0").is_err());
            assert!(Command::new("true").status().is_err());
            if landlock {
                assert!(fs::read(&secret).is_err());
                assert!(fs::write(&source, "changed").is_err());
                assert!(fs::write(at("new"), "x").is_err());
                assert!(fs::remove_file(&secret).is_err());
            }
        });
        assert_eq!(fs::read(&source).unwrap(), b"picture");
        assert!(landlock || std::env::var_os("CI").is_some(), "no Landlock");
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
}
