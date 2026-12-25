//! Keep a fault in a decoder away from everything but the extraction (backlog DD6.2).
//!
//! [`Plan::confine`] takes rights away from the calling thread and the threads it starts later, on
//! macOS from the whole process, and can't be undone. Files that are open already stay open. On
//! Linux it uses Landlock and seccomp, on macOS the system's sandbox.

use crate::entry::Extractor;
use crate::error::Result;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// What stays allowed.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// Files and folders to read, folders with everything below them.
    pub read: Vec<PathBuf>,
    /// Folders to change anything in.
    pub write: Vec<PathBuf>,
    /// Empty folders that may be removed again.
    pub remove: Vec<PathBuf>,
    /// New connections are allowed.
    pub network: bool,
    /// The names in every folder can be read. What is in the files can't.
    pub names: bool,
    /// Installed programs may be started, and are as limited as this process.
    pub programs: bool,
    /// Files in `write` may get setuid and setgid bits.
    pub set_id: bool,
}

/// Folders made for an extraction. They are removed again when dropped, if they are empty.
#[derive(Debug, Default)]
#[must_use]
pub struct Created(Vec<PathBuf>);

impl Created {
    /// They belong to a result now.
    pub fn keep(mut self) {
        self.0.clear();
    }
}

impl Drop for Created {
    fn drop(&mut self) {
        for folder in self.0.iter().rev() {
            if fs::remove_dir(folder).is_err() {
                break;
            }
        }
    }
}

impl Plan {
    /// What it takes to extract `archive` to `destination`, which is made if it is missing: rights
    /// can be given only for what exists.
    pub fn extraction(archive: &Path, destination: &Path, left: Left) -> Result<(Self, Created)> {
        // What a killed one left can be above the destination, out of reach later.
        match left {
            Left::Undo => Extractor::recover_killed(destination)?,
            Left::Ignore => {}
        }
        let mut created = Created::default();
        let missing = |path: &Path| matches!(path.symlink_metadata(), Err(error) if error.kind() == io::ErrorKind::NotFound);
        let new: Vec<_> = destination
            .ancestors()
            .take_while(|path| !path.as_os_str().is_empty() && missing(path))
            .map(Path::to_owned)
            .collect();
        for folder in new.into_iter().rev() {
            match fs::create_dir(&folder) {
                Ok(()) => created.0.push(std::path::absolute(folder)?),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
        let mut plan = Self {
            read: Self::beside(archive),
            write: vec![destination.to_owned(), std::env::temp_dir()],
            remove: created.0.clone(),
            network: false,
            names: false,
            programs: needs_program(archive),
            set_id: false,
        };
        if destination.as_os_str().is_empty() {
            plan.write[0] = PathBuf::from(".");
        }
        Ok((plan, created))
    }

    /// An archive, or the file that one inside it is in, and what may belong to it.
    pub fn beside(archive: &Path) -> Vec<PathBuf> {
        // It can also be a named pipe.
        let is_archive = |path: &&Path| path.metadata().is_ok_and(|metadata| !metadata.is_dir());
        let Some(file) = archive.ancestors().find(is_archive) else {
            return Vec::new();
        };
        let mut files = vec![file.to_owned()];
        // What is wrong with a split archive is reported when it is read.
        if let Ok(Some(volumes)) = crate::browse::volumes::Volumes::find(file) {
            files.extend_from_slice(volumes.paths());
        }
        for suffix in [".manifest", ".manifest.sig", ".manifest.minisig", ".sha256"] {
            let mut name = file.as_os_str().to_owned();
            name.push(suffix);
            files.push(name.into());
        }
        files
    }

    /// Give up everything else. `false` where the system has no sandbox that fits, or this process
    /// is in one that allows no other.
    pub fn confine(&self) -> Result<bool> {
        // Read once, from files that are out of reach afterwards.
        crate::resources::detect();
        Ok(system::confine(self)?)
    }
}

/// Whether [`Plan::confine`] can work here. It confines nothing.
pub fn available() -> bool {
    system::available()
}

/// Whether libarchive starts a program to decode `archive`: `lzop`, `lrzip` or `grzip`.
/// What can't be looked at in advance may need one.
pub fn needs_program(archive: &Path) -> bool {
    use std::io::Read;
    if !archive.is_file() {
        // A pipe can't be read twice.
        return archive == Path::new("-")
            || archive.metadata().is_ok_and(|metadata| !metadata.is_dir());
    }
    let mut start = Vec::new();
    // What is wrong with it is reported when it is read.
    let _ = fs::File::open(archive).and_then(|file| file.take(16).read_to_end(&mut start));
    crate::read_only::detect(&start).is_some_and(|format| format.helper.is_some())
}

/// What to do about an extraction to the same destination that was killed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Left {
    /// Take back what it did.
    Undo,
    /// Nothing.
    Ignore,
}

#[cfg(target_os = "macos")]
mod system {
    use super::Plan;
    use std::ffi::{CStr, CString, c_char, c_int};
    use std::io;
    use std::path::Path;

    unsafe extern "C" {
        fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
        fn sandbox_check(pid: libc::pid_t, operation: *const c_char, kind: c_int, ...) -> c_int;
        fn sandbox_free_error(error: *mut c_char);
    }

    /// Nothing of the user's is there.
    const SYSTEM: [&str; 6] = [
        "/usr",
        "/System",
        "/Library/Preferences",
        "/private/etc",
        "/private/var/db",
        "/dev",
    ];

    /// `path` as the kernel sees it, quoted. Its last part may be missing.
    fn quoted(path: &Path) -> Option<String> {
        let real = path.canonicalize().ok().or_else(|| {
            let parent = crate::parent_of(path).canonicalize().ok()?;
            Some(parent.join(path.file_name()?))
        })?;
        let text = real.to_str()?;
        Some(format!(
            "\"{}\"",
            text.replace('\\', "\\\\").replace('"', "\\\"")
        ))
    }

    fn profile(plan: &Plan) -> Option<String> {
        use std::fmt::Write;
        let mut profile = String::from(
            "(version 1)\n(allow default)\n(deny process-exec process-fork)\n\
             (deny signal (target others))\n(deny mach-lookup)\n\
             (allow mach-lookup (global-name \"com.apple.system.opendirectoryd.libinfo\"\
              \"com.apple.system.notification_center\" \"com.apple.system.logger\"))\n\
             (deny file-write* file-read-data file-read-xattr)\n",
        );
        if !plan.network {
            profile.push_str("(deny network*)\n");
        }
        if plan.programs {
            // Loading one reads the first folder itself.
            profile.push_str(
                "(allow process-fork)\n(allow file-read-data (literal \"/\") (subpath \"/private/preboot\"))\n",
            );
            for path in ["/usr", "/bin", "/opt"] {
                let _ = writeln!(
                    profile,
                    "(allow process-exec file-read-data (subpath \"{path}\"))"
                );
            }
        }
        if plan.names {
            profile.push_str("(allow file-read-data (vnode-type DIRECTORY))\n");
        }
        // Looking up the current folder opens it. That shows its names, not what is in its files.
        if let Some(path) = quoted(Path::new(".")) {
            let _ = writeln!(profile, "(allow file-read-data (literal {path}))");
        }
        for path in SYSTEM {
            let _ = writeln!(
                profile,
                "(allow file-read-data file-read-xattr (subpath \"{path}\"))"
            );
        }
        profile.push_str(
            "(allow file-write-data file-ioctl (literal \"/dev/null\") (literal \"/dev/tty\")\n\
             (regex #\"^/dev/ttys?[0-9]*$\") (subpath \"/dev/fd\"))\n",
        );
        for path in &plan.read {
            let _ = writeln!(
                profile,
                "(allow file-read-data file-read-xattr (subpath {}))",
                quoted(path)?
            );
        }
        for path in &plan.write {
            let path = quoted(path)?;
            let _ = writeln!(
                profile,
                "(allow file-read-data file-read-xattr file-write* (subpath {path}))"
            );
            // The rule above does not cover it.
            if plan.set_id {
                let _ = writeln!(profile, "(allow file-write-setugid (subpath {path}))");
            }
        }
        for path in &plan.remove {
            let _ = writeln!(
                profile,
                "(allow file-write-unlink (literal {}))",
                quoted(path)?
            );
        }
        Some(profile)
    }

    pub(super) fn available() -> bool {
        // SAFETY: without an operation this only tells whether the process is in one.
        unsafe { sandbox_check(libc::getpid(), std::ptr::null(), 0) == 0 }
    }

    pub(super) fn confine(plan: &Plan) -> io::Result<bool> {
        let Some(profile) = profile(plan).and_then(|profile| CString::new(profile).ok()) else {
            return Ok(false);
        };
        // A process that is in a sandbox can't enter another.
        // SAFETY: without an operation this only tells whether the process is in one.
        if unsafe { sandbox_check(libc::getpid(), std::ptr::null(), 0) } != 0 {
            return Ok(false);
        }
        let mut message = std::ptr::null_mut();
        // SAFETY: the profile ends with NUL, and `message` can hold the error's address. Without a
        // flag the profile is its text.
        if unsafe { sandbox_init(profile.as_ptr(), 0, &mut message) } == 0 {
            return Ok(true);
        }
        let mut error = String::from("the sandbox was refused");
        if !message.is_null() {
            // SAFETY: the system made this string, which it frees after the copy.
            unsafe {
                error = CStr::from_ptr(message).to_string_lossy().into_owned();
                sandbox_free_error(message);
            }
        }
        Err(io::Error::other(error))
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod system {
    use super::Plan;
    use rustix::fs::{Mode, OFlags};
    use rustix::io::Errno;
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::path::Path;

    const EXECUTE: u64 = 1 << 0;
    const WRITE_FILE: u64 = 1 << 1;
    const READ_FILE: u64 = 1 << 2;
    const READ_DIR: u64 = 1 << 3;
    const REMOVE_DIR: u64 = 1 << 4;
    const REMOVE_FILE: u64 = 1 << 5;
    const MAKE_DIR: u64 = 1 << 7;
    const MAKE_REG: u64 = 1 << 8;
    const MAKE_FIFO: u64 = 1 << 10;
    const MAKE_SYM: u64 = 1 << 12;
    const REFER: u64 = 1 << 13;
    const TRUNCATE: u64 = 1 << 14;

    const READ: u64 = READ_FILE | READ_DIR;
    const CHANGE: u64 = READ
        | WRITE_FILE
        | REMOVE_DIR
        | REMOVE_FILE
        | MAKE_DIR
        | MAKE_REG
        | MAKE_FIFO
        | MAKE_SYM
        | REFER
        | TRUNCATE;
    /// What applies to a file that is not a folder.
    const OF_FILES: u64 = WRITE_FILE | READ_FILE | TRUNCATE;

    const RULESET_VERSION: libc::c_uint = 1;
    const PATH_BENEATH: libc::c_int = 1;

    /// Nothing of the user's is there. `/proc/self` is this process and no other.
    const SYSTEM: [&str; 7] = [
        "/usr",
        "/lib",
        "/lib64",
        "/etc",
        "/nix/store",
        "/proc/self",
        "/sys/fs/cgroup",
    ];
    const DEVICES: [&str; 5] = [
        "/dev/null",
        "/dev/zero",
        "/dev/urandom",
        "/dev/random",
        "/dev/tty",
    ];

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

    struct Rules {
        fd: OwnedFd,
        handled: u64,
    }

    impl Rules {
        /// None where the kernel can't, or can't move files between folders under rules.
        fn new() -> io::Result<Option<Self>> {
            // SAFETY: this form only asks for the version.
            let version = unsafe {
                libc::syscall(
                    libc::SYS_landlock_create_ruleset,
                    std::ptr::null::<u64>(),
                    0usize,
                    RULESET_VERSION,
                )
            };
            if version < 2 {
                return Ok(None);
            }
            // Everything the version knows, up to TRUNCATE. What is not allowed below is denied.
            let handled = if version == 2 {
                TRUNCATE - 1
            } else {
                2 * TRUNCATE - 1
            };
            // SAFETY: the kernel reads one u64, the first field of its attribute structure.
            let fd = checked(unsafe {
                libc::syscall(
                    libc::SYS_landlock_create_ruleset,
                    &handled,
                    size_of::<u64>(),
                    0u32,
                )
            })?;
            // SAFETY: the call returned a new descriptor.
            let fd = unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) };
            Ok(Some(Self { fd, handled }))
        }

        /// What is missing needs no rule.
        fn allow(&self, path: &Path, access: u64) -> io::Result<()> {
            // Not with `OpenOptions`, which drops this flag with musl.
            let file = match rustix::fs::open(path, OFlags::PATH | OFlags::CLOEXEC, Mode::empty()) {
                Ok(fd) => File::from(fd),
                Err(Errno::NOENT) => return Ok(()),
                Err(error) => return Err(error.into()),
            };
            let mut access = access & self.handled;
            if !file.metadata()?.is_dir() {
                access &= OF_FILES;
            }
            let rule = PathBeneath {
                allowed_access: access,
                parent_fd: file.as_raw_fd(),
            };
            // SAFETY: both descriptors are open, and the rule has the kernel's layout.
            checked(unsafe {
                libc::syscall(
                    libc::SYS_landlock_add_rule,
                    self.fd.as_raw_fd(),
                    PATH_BENEATH,
                    &rule,
                    0u32,
                )
            })?;
            Ok(())
        }
    }

    pub(super) fn available() -> bool {
        // Making the rules changes nothing for this process until they are applied.
        Rules::new().is_ok_and(|rules| rules.is_some())
    }

    pub(super) fn confine(plan: &Plan) -> io::Result<bool> {
        let Some(rules) = Rules::new()? else {
            return Ok(false);
        };
        for path in SYSTEM {
            rules.allow(Path::new(path), READ)?;
        }
        if plan.programs {
            for path in ["/usr", "/bin", "/lib", "/lib64", "/opt", "/nix/store"] {
                rules.allow(Path::new(path), READ | EXECUTE)?;
            }
        }
        if plan.network {
            // `/etc/resolv.conf` can be a link to there.
            rules.allow(Path::new("/run/systemd/resolve"), READ)?;
        }
        for path in DEVICES {
            rules.allow(Path::new(path), READ_FILE | WRITE_FILE)?;
        }
        for path in &plan.read {
            rules.allow(path, READ)?;
        }
        for path in &plan.write {
            rules.allow(path, CHANGE)?;
        }
        if plan.names {
            rules.allow(Path::new("/"), READ_DIR)?;
        }
        // Removing a folder is a right of the one it is in. It works for empty ones only.
        if let Some(first) = plan.remove.first() {
            rules.allow(crate::parent_of(first), REMOVE_DIR)?;
        }
        // SAFETY: neither call takes a pointer, and the descriptor is open.
        unsafe {
            checked(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0).into())?;
            checked(libc::syscall(
                libc::SYS_landlock_restrict_self,
                rules.fd.as_raw_fd(),
                0u32,
            ))?;
        }
        filter(plan)?;
        Ok(true)
    }

    /// Refuse the system calls that lead out of the process, which no decoder needs.
    fn filter(plan: &Plan) -> io::Result<()> {
        #[cfg(target_arch = "x86_64")]
        const ARCH: u32 = 0xc000_003e;
        #[cfg(target_arch = "aarch64")]
        const ARCH: u32 = 0xc000_00b7;
        const LOAD_WORD: u16 = 0x20;
        const JUMP_EQUAL: u16 = 0x15;
        const JUMP_AT_LEAST: u16 = 0x35;
        const RETURN: u16 = 0x06;
        const KILL: u32 = 0x8000_0000;
        const REFUSE: u32 = 0x0005_0000 | libc::EPERM as u32;
        const ALLOW: u32 = 0x7fff_0000;
        const SET_MODE_FILTER: libc::c_uint = 1;
        /// Calls of the x32 kind, which have other numbers.
        const X32: u32 = 0x4000_0000;

        let mut refused = vec![
            libc::SYS_ptrace,
            libc::SYS_process_vm_readv,
            libc::SYS_process_vm_writev,
            libc::SYS_kill,
            libc::SYS_mount,
            libc::SYS_umount2,
            libc::SYS_pivot_root,
            libc::SYS_chroot,
            libc::SYS_unshare,
            libc::SYS_setns,
            libc::SYS_bpf,
            libc::SYS_perf_event_open,
            libc::SYS_userfaultfd,
            libc::SYS_io_uring_setup,
            libc::SYS_add_key,
            libc::SYS_request_key,
            libc::SYS_keyctl,
            libc::SYS_open_by_handle_at,
            libc::SYS_init_module,
            libc::SYS_finit_module,
            libc::SYS_delete_module,
            libc::SYS_kexec_load,
        ];
        if !plan.programs {
            refused.extend([libc::SYS_execve, libc::SYS_execveat]);
        }
        if !plan.network {
            refused.extend([libc::SYS_socket, libc::SYS_connect, libc::SYS_bind]);
        }
        let step = |code, jt, jf, k| libc::sock_filter { code, jt, jf, k };
        let mut program = vec![
            step(LOAD_WORD, 0, 0, 4), // seccomp_data.arch
            step(JUMP_EQUAL, 1, 0, ARCH),
            step(RETURN, 0, 0, KILL),
            step(LOAD_WORD, 0, 0, 0), // seccomp_data.nr
            step(JUMP_AT_LEAST, 0, 1, X32),
            step(RETURN, 0, 0, REFUSE),
        ];
        for number in refused {
            program.push(step(JUMP_EQUAL, 0, 1, number as u32));
            program.push(step(RETURN, 0, 0, REFUSE));
        }
        program.push(step(RETURN, 0, 0, ALLOW));
        let program = libc::sock_fprog {
            len: program.len() as libc::c_ushort,
            filter: program.as_mut_ptr(),
        };
        // SAFETY: the program and its steps live until the call returns, which copies them.
        let result =
            checked(unsafe { libc::syscall(libc::SYS_seccomp, SET_MODE_FILTER, 0u32, &program) });
        match result {
            // A kernel without seccomp still has the rules for files.
            Err(error) if error.raw_os_error() == Some(libc::ENOSYS) => Ok(()),
            result => result.map(|_| ()),
        }
    }
}

#[cfg(not(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
mod system {
    pub(super) fn available() -> bool {
        false
    }

    pub(super) fn confine(_: &super::Plan) -> std::io::Result<bool> {
        Ok(false)
    }
}
