//! Process-local confinement for the standalone filesystem receiver.

use std::io;
use std::path::Path;

use crate::source_guard::ReceiverNamespace;

#[cfg(any(not(target_os = "linux"), not(any(target_arch = "x86_64", target_arch = "aarch64"))))]
pub(crate) fn close_inherited() -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "receiver sandbox requires Linux x86-64 or aarch64"))
}

#[cfg(any(not(target_os = "linux"), not(any(target_arch = "x86_64", target_arch = "aarch64"))))]
pub(crate) enum Prepared {}

#[cfg(any(not(target_os = "linux"), not(any(target_arch = "x86_64", target_arch = "aarch64"))))]
impl Prepared {
    pub(crate) fn enter(self) -> io::Result<(Vec<u8>, ReceiverNamespace)> {
        match self {}
    }
}

#[cfg(any(not(target_os = "linux"), not(any(target_arch = "x86_64", target_arch = "aarch64"))))]
pub(crate) fn prepare(_root: &Path, _destination: &[u8]) -> io::Result<Prepared> {
    close_inherited()?;
    unreachable!()
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(crate) use linux::{close_inherited, prepare};

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "aarch64")))]
mod linux {
    use super::*;
    use std::ffi::OsStr;
    use std::fs::{self, File, OpenOptions};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
    use std::path::Component;

    const FS_EXECUTE: u64 = 1 << 0;
    const FS_MAKE_CHAR: u64 = 1 << 6;
    const FS_MAKE_SOCK: u64 = 1 << 9;
    const FS_MAKE_BLOCK: u64 = 1 << 11;
    const FS_TRUNCATE: u64 = 1 << 14;
    const FS_IOCTL_DEV: u64 = 1 << 15;

    const RULESET_VERSION: libc::c_uint = 1;
    const PATH_BENEATH: libc::c_int = 1;

    #[repr(C, packed)]
    struct PathBeneath {
        allowed_access: u64,
        parent_fd: libc::c_int,
    }

    fn checked(result: libc::c_long) -> io::Result<libc::c_long> {
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(result)
    }

    fn step<T>(operation: &str, result: io::Result<T>) -> io::Result<T> {
        result.map_err(|error| io::Error::new(error.kind(), format!("{operation}: {error}")))
    }

    pub(crate) fn close_inherited() -> io::Result<()> {
        // This is the standalone command, before it duplicates the protocol
        // descriptors or opens any data sockets. Only the operator's stdio stays.
        checked(unsafe { libc::syscall(libc::SYS_close_range, 3u32, u32::MAX, 0u32) })?;
        Ok(())
    }

    fn allowed_path(configured: &Path, canonical: &Path, destination: &[u8]) -> io::Result<Vec<u8>> {
        let requested = Path::new(OsStr::from_bytes(destination));
        if requested.components().any(|part| part == Component::ParentDir) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "parent components are forbidden in a sandbox destination",
            ));
        }
        let absolute = if requested.is_absolute() { requested.to_owned() } else { std::env::current_dir()?.join(requested) };
        let child = absolute
            .strip_prefix(canonical)
            .or_else(|_| absolute.strip_prefix(configured))
            .map_err(|_| io::Error::new(io::ErrorKind::PermissionDenied, "destination is outside the receiver sandbox"))?;
        let mut inside = Path::new("/").join(child).as_os_str().as_bytes().to_vec();
        if !inside.ends_with(b"/") && destination.ends_with(b"/") {
            inside.push(b'/');
        }
        Ok(inside)
    }

    fn ruleset(directory: &File) -> io::Result<OwnedFd> {
        let abi = checked(unsafe {
            libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<u64>(), 0usize, RULESET_VERSION)
        })?;
        if abi < 3 {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "receiver sandbox requires Landlock ABI 3 or later"));
        }
        let mut access = (FS_TRUNCATE << 1) - 1;
        if abi >= 5 {
            access |= FS_IOCTL_DEV;
        }
        // The first u64 of landlock_ruleset_attr is handled_access_fs. Older
        // and newer kernels accept this prefix when no other rules are requested.
        let fd = checked(unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, &access, size_of::<u64>(), 0u32) })?;
        let fd = unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) };
        let rule = PathBeneath {
            allowed_access: access & !(FS_EXECUTE | FS_MAKE_CHAR | FS_MAKE_SOCK | FS_MAKE_BLOCK | FS_IOCTL_DEV),
            parent_fd: directory.as_raw_fd(),
        };
        checked(unsafe { libc::syscall(libc::SYS_landlock_add_rule, fd.as_raw_fd(), PATH_BENEATH, &rule, 0u32) })?;
        Ok(fd)
    }

    fn join_namespace() -> io::Result<()> {
        // A private user namespace supplies CAP_SYS_CHROOT without giving the
        // receiver privilege over host inodes. Keep the operator's uid and gid.
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        step("creating a user namespace", checked(unsafe { libc::unshare(libc::CLONE_NEWUSER) }.into()))?;
        step("mapping the sandbox uid", fs::write("/proc/self/uid_map", format!("{uid} {uid} 1\n")))?;
        step("disabling changes to supplementary groups", fs::write("/proc/self/setgroups", "deny\n"))?;
        step("mapping the sandbox gid", fs::write("/proc/self/gid_map", format!("{gid} {gid} 1\n")))?;
        Ok(())
    }

    fn isolate_root(directory: &File) -> io::Result<()> {
        checked(unsafe { libc::fchdir(directory.as_raw_fd()) }.into())?;
        checked(unsafe { libc::chroot(c".".as_ptr()) }.into())?;
        checked(unsafe { libc::chdir(c"/".as_ptr()) }.into())?;

        // Linux capability ABI v3 has a two-word header and two sets of three
        // words (effective, permitted and inheritable). pid zero means self.
        let header = [0x2008_0522u32, 0];
        let empty = [0u32; 6];
        checked(unsafe { libc::syscall(libc::SYS_capset, &header, &empty) })?;
        checked(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) }.into())?;
        Ok(())
    }

    pub(crate) struct Prepared {
        inside: Vec<u8>,
        namespace: ReceiverNamespace,
        directory: File,
        policy: OwnedFd,
    }

    impl Prepared {
        pub(crate) fn enter(self) -> io::Result<(Vec<u8>, ReceiverNamespace)> {
            let Self { inside, namespace, directory, policy } = self;
            step("changing the receiver root", isolate_root(&directory))?;
            step(
                "enforcing Landlock",
                checked(unsafe { libc::syscall(libc::SYS_landlock_restrict_self, policy.as_raw_fd(), 0u32) }),
            )?;
            drop(policy);
            drop(directory);
            step("enforcing seccomp", syscall_filter())?;
            Ok((inside, namespace))
        }
    }

    pub(crate) fn prepare(root: &Path, destination: &[u8]) -> io::Result<Prepared> {
        let configured = if root.is_absolute() { root.to_owned() } else { std::env::current_dir()?.join(root) };
        let canonical = configured.canonicalize()?;
        if canonical == Path::new("/") {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "receiver sandbox root must be a dedicated directory"));
        }
        let inside = allowed_path(&configured, &canonical, destination)?;
        let machine = crate::source_guard::machine_identity()?;
        let directory =
            OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW).open(&canonical)?;
        let policy = step("preparing the Landlock ruleset", ruleset(&directory))?;
        // Mapping through procfs must precede the direct transport's no-dump
        // guard. Its record keys stay protected during the later root change.
        join_namespace()?;
        Ok(Prepared { inside, namespace: ReceiverNamespace { machine, root: canonical }, directory, policy })
    }

    fn syscall_filter() -> io::Result<()> {
        use libc::*;
        #[cfg(target_arch = "x86_64")]
        const ARCH: u32 = 0xc000_003e;
        #[cfg(target_arch = "aarch64")]
        const ARCH: u32 = 0xc000_00b7;

        const LOAD_WORD: u16 = 0x20;
        const JUMP_EQUAL: u16 = 0x15;
        const JUMP_SET: u16 = 0x45;
        const RETURN: u16 = 0x06;
        const KILL: u32 = 0x8000_0000;
        const ERRNO: u32 = 0x0005_0000;
        const ALLOW: u32 = 0x7fff_0000;
        const SET_MODE_FILTER: libc::c_uint = 1;
        // Linux assigns this number on both supported architectures. libc
        // does not declare it on every target.
        const FCHMODAT2: libc::c_long = 452;
        let instruction = |code, jt, jf, k| sock_filter { code, jt, jf, k };
        let process_id = std::process::id();
        let mut filter = vec![
            instruction(LOAD_WORD, 0, 0, 4), // seccomp_data.arch
            instruction(JUMP_EQUAL, 1, 0, ARCH),
            instruction(RETURN, 0, 0, KILL),
            instruction(LOAD_WORD, 0, 0, 0), // seccomp_data.nr
            instruction(JUMP_EQUAL, 0, 1, SYS_clone3 as u32),
            instruction(RETURN, 0, 0, ERRNO | ENOSYS as u32), // glibc retries with clone
            instruction(JUMP_EQUAL, 0, 4, SYS_clone as u32),
            instruction(LOAD_WORD, 0, 0, 16), // low word of clone flags on these architectures
            instruction(JUMP_SET, 0, 1, CLONE_THREAD as u32),
            instruction(RETURN, 0, 0, ALLOW),
            instruction(RETURN, 0, 0, ERRNO | EPERM as u32),
            instruction(JUMP_EQUAL, 0, 4, SYS_tgkill as u32),
            instruction(LOAD_WORD, 0, 0, 16), // target process id
            instruction(JUMP_EQUAL, 0, 1, process_id),
            instruction(RETURN, 0, 0, ALLOW),
            instruction(RETURN, 0, 0, ERRNO | EPERM as u32),
            instruction(JUMP_EQUAL, 1, 0, SYS_mmap as u32),
            instruction(JUMP_EQUAL, 0, 4, SYS_mprotect as u32),
            instruction(LOAD_WORD, 0, 0, 32), // memory protection flags
            instruction(JUMP_SET, 0, 1, PROT_EXEC as u32),
            instruction(RETURN, 0, 0, ERRNO | EPERM as u32),
            instruction(RETURN, 0, 0, ALLOW),
        ];
        // Runtime services, descriptor I/O, and filesystem operations inside the
        // jail. Connection creation, execution and namespace changes are denied.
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
            SYS_openat2,
            SYS_fstat,
            SYS_newfstatat,
            SYS_statx,
            SYS_statfs,
            SYS_fstatfs,
            SYS_getdents64,
            SYS_lseek,
            SYS_faccessat,
            SYS_faccessat2,
            SYS_readlinkat,
            SYS_getcwd,
            SYS_chdir,
            SYS_mkdirat,
            SYS_unlinkat,
            SYS_renameat2,
            SYS_linkat,
            SYS_symlinkat,
            SYS_mknodat,
            SYS_fchmod,
            SYS_fchmodat,
            FCHMODAT2,
            SYS_fchown,
            SYS_fchownat,
            SYS_utimensat,
            SYS_listxattr,
            SYS_llistxattr,
            SYS_flistxattr,
            SYS_getxattr,
            SYS_lgetxattr,
            SYS_fgetxattr,
            SYS_setxattr,
            SYS_lsetxattr,
            SYS_fsetxattr,
            SYS_removexattr,
            SYS_lremovexattr,
            SYS_fremovexattr,
            SYS_truncate,
            SYS_ftruncate,
            SYS_fallocate,
            SYS_fsync,
            SYS_fdatasync,
            SYS_syncfs,
            SYS_sync_file_range,
            SYS_flock,
            SYS_gettid,
            SYS_getpid,
            SYS_getuid,
            SYS_geteuid,
            SYS_getgid,
            SYS_getegid,
            SYS_getgroups,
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
            SYS_rt_sigtimedwait,
            SYS_restart_syscall,
            SYS_clock_gettime,
            SYS_clock_nanosleep,
            SYS_nanosleep,
            SYS_ppoll,
            SYS_pselect6,
            SYS_getsockopt,
            SYS_shutdown,
            SYS_recvfrom,
            SYS_sendto,
        ];
        #[cfg(target_arch = "x86_64")]
        let extra = [
            SYS_open,
            SYS_stat,
            SYS_lstat,
            SYS_access,
            SYS_readlink,
            SYS_unlink,
            SYS_rmdir,
            SYS_mkdir,
            SYS_rename,
            SYS_renameat,
            SYS_link,
            SYS_symlink,
            SYS_chmod,
            SYS_chown,
            SYS_lchown,
            SYS_mknod,
            SYS_poll,
            SYS_select,
        ];
        #[cfg(target_arch = "aarch64")]
        let extra = [];
        for syscall in common.into_iter().chain(extra) {
            filter.push(instruction(JUMP_EQUAL, 0, 1, syscall as u32));
            filter.push(instruction(RETURN, 0, 0, ALLOW));
        }
        filter.push(instruction(RETURN, 0, 0, ERRNO | EPERM as u32));
        let program = sock_fprog { len: filter.len() as u16, filter: filter.as_mut_ptr() };
        checked(unsafe { libc::syscall(SYS_seccomp, SET_MODE_FILTER, 0u32, &program) })?;
        Ok(())
    }
}
