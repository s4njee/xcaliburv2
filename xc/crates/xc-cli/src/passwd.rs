//! Password inputs that never put the passphrase on a command line.
use crate::diagnostics::{Diagnostic, Result};
use std::fs::File;
use std::io::{self, IsTerminal, Read, Write};
use std::os::fd::FromRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use xc_core::archive::{Container, Format};
use xc_core::archive_secret::{self, Secret, ZipEncryption};
use xc_core::{Error, ErrorKind};
use zeroize::Zeroizing;

#[derive(clap::Args, Default)]
pub(crate) struct Input {
    /// Read one password from a file. A final newline is optional.
    #[arg(
        long,
        alias = "passphrase-file",
        conflicts_with = "password_fd",
        value_name = "FILE"
    )]
    password_file: Option<PathBuf>,
    /// Read the password from an already-open descriptor.
    #[arg(long, alias = "passphrase-fd", value_name = "FD")]
    password_fd: Option<i32>,

    /// What the descriptor gave. It can be read only once, and an archive in an age file needs the
    /// password for the file and for what is in it.
    #[arg(skip)]
    from_fd: OnceLock<Arc<Secret>>,
}
#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum Encryption {
    Aes,
    Zipcrypto,
    /// The whole archive inside an age file, as a name ending in .age chooses.
    Age,
}
impl From<Encryption> for ZipEncryption {
    fn from(value: Encryption) -> Self {
        match value {
            Encryption::Aes => Self::Aes,
            Encryption::Zipcrypto => Self::ZipCrypto,
            Encryption::Age => unreachable!("backup::create handles age before ZIP passwords"),
        }
    }
}

pub fn reject_argv() {
    for arg in std::env::args_os().skip(1) {
        let bytes = arg.as_encoded_bytes();
        if bytes == b"--password" || bytes.starts_with(b"--password=") {
            Diagnostic::with_hint(
                Error::invalid_request("passwords on the command line are not accepted"),
                "Use --password-file, --password-fd, or a terminal prompt.",
            )
            .report();
            std::process::exit(2);
        }
    }
}
/// A copy of the open descriptor `fd`.
pub(crate) fn descriptor(fd: i32) -> xc_core::Result<File> {
    // SAFETY: F_DUPFD_CLOEXEC duplicates the supplied descriptor or fails.
    let copy = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
    if copy < 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: a successful duplication returned a newly owned fd.
    Ok(unsafe { File::from_raw_fd(copy) })
}

impl Input {
    /// The password in `file`, if there is one.
    pub(crate) fn from_file(file: Option<PathBuf>) -> Self {
        Self {
            password_file: file,
            password_fd: None,
            from_fd: OnceLock::new(),
        }
    }

    /// Whether a password file or descriptor was given.
    pub(crate) fn given(&self) -> bool {
        self.password_file.is_some() || self.password_fd.is_some()
    }

    pub(crate) fn read(&self, archive: &Path) -> xc_core::Result<Option<Arc<Secret>>> {
        let file = if let Some(path) = &self.password_file {
            Some(File::open(path)?)
        } else if let Some(fd) = self.password_fd {
            if fd == 0 && archive == Path::new("-") {
                return Err(Error::invalid_request(
                    "the archive and password cannot both use stdin",
                ));
            }
            if let Some(password) = self.from_fd.get() {
                return Ok(Some(password.clone()));
            }
            Some(descriptor(fd)?)
        } else {
            None
        };
        let Some(file) = file else {
            return Ok(None);
        };
        archive_secret::no_core_dumps();
        // Read a byte at a time into one buffer: growing it, or a reader's own buffer, would leave
        // copies that nothing wipes.
        let mut bytes = Vec::with_capacity(4098);
        let mut byte = Zeroizing::new([0]);
        let mut file = file.take(4098);
        while file.read(&mut *byte)? == 1 {
            bytes.push(byte[0]);
            if byte[0] == b'\n' {
                break;
            }
        }
        let password = Arc::new(Secret::from_input(bytes)?);
        if self.password_fd.is_some() {
            let _ = self.from_fd.set(password.clone());
        }
        Ok(Some(password))
    }

    pub fn create(
        &self,
        archive: &Path,
        encryption: Option<Encryption>,
        hides_names: bool,
        weak_ok: bool,
        run: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let password = self.read(archive)?;
        let Some(encryption) = encryption else {
            if password.is_some() {
                return Err(Error::invalid_request(
                    "use --encrypt to set an output archive password",
                )
                .into());
            }
            return run();
        };
        let password = if let Some(password) = password {
            password
        } else {
            let first = prompt_with("Password for the new archive: ")?;
            if first != prompt_with("The same password again: ")? {
                return Err(Error::invalid_request("the passwords differ").into());
            }
            first
        };
        // A password that is not text can't be judged by its words.
        if let Ok(text) = std::str::from_utf8(password.expose()) {
            crate::strength::check(text, weak_ok)?;
        }
        if !hides_names && crate::config::get().encrypt_zip_note() {
            crate::warnings::tip(
                "names, sizes and dates in an encrypted ZIP stay readable without the password; \
                 an archive named .tar.zst.age hides them",
            );
        }
        if matches!(encryption, Encryption::Zipcrypto) {
            crate::warnings::note(
                crate::warnings::Kind::WeakEncryption,
                "ZipCrypto is weak; use AES or a 7z archive with AES instead",
            );
            crate::warnings::check()?;
        }
        archive_secret::with(Some(password), Some(encryption.into()), run)
    }
    pub fn access<T>(
        &self,
        archive: &Path,
        allow_prompt: bool,
        run: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let mut password = self.read(archive)?;
        if password.is_none() && allow_prompt && terminal() && needs_password(archive, true) {
            password = Some(prompt()?);
        }
        archive_secret::with(password, None, run)
    }
    /// Like [`access`](Self::access), for a command that reads only names, sizes and dates: it
    /// asks for a password only when those are encrypted too.
    pub fn access_names<T>(&self, archive: &Path, run: impl FnOnce() -> Result<T>) -> Result<T> {
        let mut password = self.read(archive)?;
        if password.is_none() && terminal() && needs_password(archive, false) {
            password = Some(prompt()?);
        }
        archive_secret::with(password, None, run)
    }
}
fn terminal() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}
fn needs_password(path: &Path, contents: bool) -> bool {
    if path == Path::new("-") {
        return false;
    }
    if !std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return false;
    }
    let mut prefix = [0; 8];
    if file.read_exact(&mut prefix).is_err() {
        return false;
    }
    if !matches!(
        Container::detect(&prefix),
        Some(Container::Zip | Container::SevenZip)
    ) {
        return false;
    }
    match xc_core::browse::ArchiveIndex::open(path) {
        Ok(index) => {
            let info = index.info();
            matches!(info.format, Format::Zip | Format::SevenZip)
                && (info.encrypted_headers || (contents && info.encrypted_entries > 0))
        }
        Err(error) => *error.kind() == ErrorKind::PasswordRequired,
    }
}
fn prompt() -> Result<Arc<Secret>> {
    prompt_with("Archive password: ")
}

/// Ask on the terminal for a secret, without echo, after `label`.
pub(crate) fn prompt_with(label: &str) -> Result<Arc<Secret>> {
    if !terminal() {
        return Err(Diagnostic::with_hint(
            Error::new(
                ErrorKind::PasswordRequired,
                "an archive password is required",
            ),
            "Supply --password-file or --password-fd.",
        ));
    }
    let fd = libc::STDIN_FILENO;
    struct Echo(libc::termios);
    impl Drop for Echo {
        fn drop(&mut self) {
            // SAFETY: saved settings are initialized for standard input.
            unsafe {
                libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0);
            }
            let _ = writeln!(io::stderr().lock());
        }
    }
    let mut saved = std::mem::MaybeUninit::uninit();
    // SAFETY: the initialized fd and writable result pointer are valid.
    if unsafe { libc::tcgetattr(fd, saved.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    // SAFETY: tcgetattr succeeded.
    let saved = unsafe { saved.assume_init() };
    let mut hidden = saved;
    hidden.c_lflag &= !(libc::ECHO | libc::ECHONL);
    // SAFETY: copies the initialized settings.
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &hidden) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    let _echo = Echo(saved);
    write!(io::stderr().lock(), "{label}")?;
    io::stderr().flush()?;
    archive_secret::no_core_dumps();
    let mut bytes = Vec::with_capacity(4098);
    loop {
        xc_core::check_interrupt()?;
        let mut input = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: poll and read use live writable storage.
        let status = unsafe { libc::poll(&mut input, 1, 100) };
        if status == 0 {
            continue;
        }
        if status < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        let mut byte = 0u8;
        let n = unsafe { libc::read(fd, (&mut byte as *mut u8).cast(), 1) };
        if n < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.into());
        }
        if n == 0 || byte == b'\n' {
            break;
        }
        if bytes.len() <= 4096 {
            bytes.push(byte);
        }
    }
    Ok(Arc::new(Secret::from_input(bytes)?))
}
