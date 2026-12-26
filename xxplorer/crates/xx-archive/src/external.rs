//! The external fallback (plan-extract §3.3, spike E0.2): 7-Zip for what libarchive can't read
//! (encrypted 7z, encrypted RAR, Deflate64 zip), unrar for RAR when 7-Zip is missing, and on a
//! Mac, macOS's own tools for Apple's formats (MAC-Z4): `aa` for Apple Archive, `xip` for Xcode's
//! signed archives and `pkgutil` for installer packages, whose signatures are checked first.
//!
//! The tool extracts into a private staging folder only; the caller validates the staged tree
//! before publishing anything. The password goes to the tool's stdin, never its arguments
//! (where `/proc/<pid>/cmdline` would show it).

use std::ffi::OsStr;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use crate::reader::Error;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    SevenZip,
    Unrar,
    /// `aa` for Apple Archive (`.aar`, `.yaa`).
    AppleArchive,
    /// `xip`, which expands only archives Apple signed.
    Xip,
    /// `pkgutil --expand-full`: an installer package with its payloads unpacked.
    Pkg,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tool {
    pub kind: ToolKind,
    pub program: PathBuf,
}

/// The program `name` on the path, or on Windows where its installer puts it (`folder` in
/// Program Files), which isn't on the path.
fn installed(name: &str, folder: &str) -> Option<PathBuf> {
    let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let own = ["ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter(|_| cfg!(windows))
        .filter_map(|base| Some(PathBuf::from(std::env::var_os(base)?).join(folder)));
    std::env::split_paths(&path)
        // A relative one would find a program in whatever folder this runs in.
        .filter(|d| !cfg!(windows) || d.is_absolute())
        .chain(own)
        .map(|d| d.join(&name))
        .find(|p| p.is_file())
}

impl Tool {
    /// 7-Zip (`7z`, `7zz`, `7za`) if installed.
    pub fn seven_zip() -> Option<Tool> {
        ["7z", "7zz", "7za"].iter().find_map(|n| {
            installed(n, "7-Zip").map(|program| Tool {
                kind: ToolKind::SevenZip,
                program,
            })
        })
    }

    pub fn unrar() -> Option<Tool> {
        installed("unrar", "WinRAR").map(|program| Tool {
            kind: ToolKind::Unrar,
            program,
        })
    }

    /// macOS's tool for one of Apple's formats, by its suffix; None elsewhere.
    pub fn apple(archive: &Path) -> Option<Tool> {
        if !cfg!(target_os = "macos") {
            return None;
        }
        let suffix = archive.extension()?.to_str()?.to_ascii_lowercase();
        let (kind, program) = match suffix.as_str() {
            "aar" | "yaa" => (ToolKind::AppleArchive, "/usr/bin/aa"),
            "xip" => (ToolKind::Xip, "/usr/bin/xip"),
            "pkg" | "mpkg" => (ToolKind::Pkg, "/usr/sbin/pkgutil"),
            _ => return None,
        };
        let program = PathBuf::from(program);
        program.is_file().then_some(Tool { kind, program })
    }

    /// The tool for an archive libarchive can't read: macOS's for Apple's formats, 7-Zip, else
    /// unrar for RAR.
    pub fn for_archive(archive: &Path) -> Option<Tool> {
        Tool::apple(archive).or_else(Tool::seven_zip).or_else(|| {
            let rar = archive
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("rar") || e.eq_ignore_ascii_case("cbr"));
            rar.then(Tool::unrar).flatten()
        })
    }

    pub fn name(&self) -> &'static str {
        match self.kind {
            ToolKind::SevenZip => "7-Zip",
            ToolKind::Unrar => "unrar",
            ToolKind::AppleArchive => "Apple Archive",
            ToolKind::Xip => "xip",
            ToolKind::Pkg => "pkgutil",
        }
    }

    /// What `pkgutil --check-signature` says of a package or `.xip`, for the console: its status
    /// line, with the signer when there is one. An Err when the signature is there but broken
    /// or untrusted: nothing is extracted. None for the formats that carry no signature.
    pub fn signature(&self, archive: &Path) -> Result<Option<String>, Error> {
        if !matches!(self.kind, ToolKind::Xip | ToolKind::Pkg) {
            return Ok(None);
        }
        let out = Command::new("/usr/sbin/pkgutil")
            .arg("--check-signature")
            .arg(archive)
            .env("LC_ALL", "C")
            .output()
            .map_err(|e| Error::Unsupported(format!("pkgutil couldn't start: {e}")))?;
        let text = String::from_utf8_lossy(&out.stdout);
        let status = text
            .lines()
            .find_map(|l| l.trim().strip_prefix("Status: "))
            .map(str::to_owned);
        let signer = text
            .lines()
            .skip_while(|l| !l.contains("Certificate Chain"))
            .find_map(|l| l.trim().strip_prefix("1. "))
            .map(str::to_owned);
        match status {
            Some(s) if s == "no signature" => Ok(Some("the package isn't signed".into())),
            Some(s) if out.status.success() && s.starts_with("signed") => Ok(Some(match signer {
                Some(who) => format!("signature checked: {s} ({who})"),
                None => format!("signature checked: {s}"),
            })),
            Some(s) => Err(Error::Corrupt(format!(
                "the signature isn't valid ({s}); nothing was extracted"
            ))),
            None => Err(Error::Corrupt(format!(
                "pkgutil couldn't read the package: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ))),
        }
    }

    /// What 7-Zip takes `archive` to be: the outermost `Type` of `7z l -slt` ("7z", "Dmg",
    /// "SquashFS", "PE"). None for the other tools, or when 7-Zip can't say.
    pub fn archive_type(&self, archive: &Path) -> Option<String> {
        if self.kind != ToolKind::SevenZip {
            return None;
        }
        let out = quiet(&self.program)
            .args(["l", "-slt", "--"])
            .arg(archive)
            .env("LC_ALL", "C")
            // No password to give: one asked for fails at once rather than waits.
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        archive_type_in(&String::from_utf8_lossy(&out.stdout))
    }

    /// The command for extracting `archive` into `dest`. No password in it: that goes on stdin.
    pub fn command(&self, archive: &Path, dest: &Path, password: bool) -> Command {
        let mut c = quiet(&self.program);
        match self.kind {
            ToolKind::SevenZip => {
                let mut out = std::ffi::OsString::from("-o");
                out.push(dest);
                // `-sns-`: no alternate streams, which would come out as files named
                // `name:com.apple.provenance` (a Mac disk image has one per file, EXT-FMT).
                c.args(["x", "-y", "-sns-", "-bb1", "-bso1", "-bse2", "-bsp1"])
                    // Names in its output, and the password: elsewhere the locale says so.
                    .args(cfg!(windows).then_some("-sccUTF-8"))
                    .arg(out)
                    .arg("--")
                    .arg(archive);
            }
            ToolKind::Unrar => {
                // `-p-`: never ask when there's no password. With one, unrar reads it from stdin
                // (checked by `unrar_takes_the_password_on_stdin` in xx-ops).
                let mut d = dest.as_os_str().to_owned();
                d.push(std::path::MAIN_SEPARATOR_STR);
                c.args(["x", "-y", "-o-"]);
                if !password {
                    c.arg("-p-");
                }
                c.arg("--").arg(archive).arg(d);
            }
            ToolKind::AppleArchive => {
                c.args(["extract", "-i"]).arg(archive).arg("-d").arg(dest);
            }
            // xip expands into the folder it runs in.
            ToolKind::Xip => {
                c.arg("--expand").arg(archive).current_dir(dest);
            }
            // pkgutil makes the folder itself; `extract` removes the empty one first.
            ToolKind::Pkg => {
                c.arg("--expand-full").arg(archive).arg(dest);
            }
        }
        c.env("LC_ALL", "C.UTF-8");
        c
    }
}

/// A command that opens no console window of its own on Windows.
fn quiet(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// The first `Type = …` of 7-Zip's technical listing: the file itself, before its members.
fn archive_type_in(listing: &str) -> Option<String> {
    listing
        .lines()
        .find_map(|l| l.strip_prefix("Type = "))
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
}

/// Whether 7-Zip's type for a file is a program's: its sections are all 7-Zip would extract
/// (EXT-FMT). A self-extracting archive reports the archive inside ("7z", "Nsis") instead.
pub fn is_program_type(kind: &str) -> bool {
    ["PE", "ELF", "MachO", "Mub", "TE", "COFF"]
        .iter()
        .any(|p| kind.eq_ignore_ascii_case(p))
}

/// What the tool reported, as it ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolEvent {
    /// A line of the tool's output, verbatim.
    Line(String),
    /// A member it extracted (from 7-Zip's `-bb1` "- path" lines).
    Member(String),
    /// Percent done (7-Zip's `-bsp1`).
    Percent(u8),
    /// A member the tool refused to write, and why (7-Zip's "Dangerous link path was
    /// ignored : path : target").
    Refused(String, String),
}

/// Run `tool` to extract `archive` into the empty folder `dest`. `cancelled` is polled; when it
/// turns true the tool is killed. Errors are typed as the in-process reader's are.
pub fn extract(
    tool: &Tool,
    archive: &Path,
    dest: &Path,
    password: Option<&[u8]>,
    cancelled: &dyn Fn() -> bool,
    mut event: impl FnMut(ToolEvent),
) -> Result<(), Error> {
    if tool.kind == ToolKind::Pkg {
        std::fs::remove_dir(dest)
            .map_err(|e| Error::Unsupported(format!("couldn't prepare for pkgutil: {e}")))?;
    }
    let mut cmd = tool.command(archive, dest, password.is_some());
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::Unsupported(format!("{} couldn't start: {e}", tool.name())))?;
    {
        let mut stdin = child.stdin.take().expect("piped stdin");
        if let Some(pw) = password {
            let _ = stdin.write_all(pw);
            let _ = stdin.write_all(b"\n");
        }
        // Dropped: closed, so a tool asking for a(nother) password stops instead of waiting.
    }
    let (tx, rx) = mpsc::channel::<(bool, String)>();
    let pump = |stream: Box<dyn Read + Send>, is_err: bool, tx: mpsc::Sender<(bool, String)>| {
        std::thread::spawn(move || {
            let mut r = BufReader::new(stream);
            let mut buf = Vec::new();
            // Split on newlines and on the backspaces 7-Zip draws progress with.
            let mut byte = [0u8; 1];
            while r.read(&mut byte).is_ok_and(|n| n == 1) {
                match byte[0] {
                    b'\n' | b'\r' | 0x08 => {
                        if !buf.is_empty() {
                            let _ = tx.send((is_err, String::from_utf8_lossy(&buf).into_owned()));
                            buf.clear();
                        }
                    }
                    b => buf.push(b),
                }
            }
            if !buf.is_empty() {
                let _ = tx.send((is_err, String::from_utf8_lossy(&buf).into_owned()));
            }
        });
    };
    pump(
        Box::new(child.stdout.take().expect("piped")),
        false,
        tx.clone(),
    );
    pump(Box::new(child.stderr.take().expect("piped")), true, tx);
    let mut errors = Vec::new();
    let mut refusals = 0usize;
    let status = loop {
        if cancelled() {
            kill(&mut child);
            return Err(Error::Corrupt("cancelled".into()));
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok((is_err, line)) => {
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                if let Some(p) = percent(t) {
                    event(ToolEvent::Percent(p));
                    continue;
                }
                if let Some(member) = t.strip_prefix("- ") {
                    event(ToolEvent::Member(member.to_owned()));
                    continue;
                }
                if let Some((path, why)) = refused(t) {
                    refusals += 1;
                    event(ToolEvent::Refused(path, why));
                    continue;
                }
                if is_err {
                    errors.push(t.to_owned());
                }
                event(ToolEvent::Line(t.to_owned()));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Ok(Some(status)) = child.try_wait() {
                    // Drain what's left.
                    while let Ok((is_err, line)) = rx.recv_timeout(Duration::from_millis(50)) {
                        let t = line.trim().to_owned();
                        if let Some((path, why)) = refused(&t) {
                            refusals += 1;
                            event(ToolEvent::Refused(path, why));
                        } else if !t.is_empty() {
                            if is_err {
                                errors.push(t.clone());
                            }
                            event(ToolEvent::Line(t));
                        }
                    }
                    break status;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                break child.wait().map_err(|e| Error::Corrupt(e.to_string()))?;
            }
        }
    };
    let all = errors.join("; ").to_lowercase();
    match status.code() {
        Some(0) => Ok(()),
        // 1 is "warning" for 7-Zip (e.g. a file it couldn't set times on): kept.
        Some(1) if tool.kind == ToolKind::SevenZip => Ok(()),
        // 2 with nothing wrong but links it refused (and reported): the rest was written.
        Some(2) if refusals > 0 && only_summary(&errors) => Ok(()),
        // No password given: any complaint about one means it's needed (unrar with `-p-`
        // also says "incorrect").
        _ if password.is_none() && all.contains("password") => Err(Error::PasswordRequired),
        _ if all.contains("can not open the file as archive")
            || all.contains("cannot open the file as archive") =>
        {
            Err(Error::NotAnArchive(format!(
                "{} can't open it as an archive",
                tool.name()
            )))
        }
        // 7-Zip: "Wrong password"; unrar: "The specified password is incorrect".
        _ if all.contains("wrong password")
            || all.contains("incorrect password")
            || all.contains("password is incorrect") =>
        {
            Err(Error::WrongPassword)
        }
        // stdin closed while it asked for a password.
        Some(255) | Some(3)
            if password.is_none() && (all.contains("break") || all.contains("password")) =>
        {
            Err(Error::PasswordRequired)
        }
        _ => Err(Error::Corrupt(if errors.is_empty() {
            format!("{} exited with {status}", tool.name())
        } else {
            errors.join("; ")
        })),
    }
}

/// 7-Zip's progress line: "45%", "45% 3", "45% 3 - name".
fn percent(line: &str) -> Option<u8> {
    let (n, rest) = line.split_once('%')?;
    let p = n.trim().parse::<u8>().ok().filter(|p| *p <= 100)?;
    let rest = rest.trim_start();
    (rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_digit())).then_some(p)
}

/// 7-Zip's line for a link it won't create: "ERROR: Dangerous link path was ignored : path :
/// target".
fn refused(line: &str) -> Option<(String, String)> {
    let rest = line
        .strip_prefix("ERROR: ")
        .unwrap_or(line)
        .strip_prefix("Dangerous link path was ignored : ")?;
    let (path, target) = rest.split_once(" : ").unwrap_or((rest, ""));
    Some((
        path.to_owned(),
        format!("a link out of the output ({target})"),
    ))
}

/// Whether the error lines are only 7-Zip's closing summary ("Sub items Errors: 1", "Archives
/// with Errors: 1"…), not a real failure.
fn only_summary(errors: &[String]) -> bool {
    errors.iter().all(|e| {
        let e = e.to_lowercase();
        e.contains("errors:") || e.starts_with("sub items") || e.starts_with("archives with")
    })
}

fn kill(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Whether `s` mentions `needle` (for tests of command lines).
pub fn mentions(args: &[&OsStr], needle: &str) -> bool {
    args.iter().any(|a| a.to_string_lossy().contains(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// EXT-FMT: a self-extracting archive is its archive; a plain program is a program.
    #[test]
    fn tells_programs_from_self_extracting_archives() {
        let sfx = "--\nPath = setup.exe\nType = 7z\nOffset = 412104\n\n----------\nPath = pack\n";
        assert_eq!(archive_type_in(sfx).as_deref(), Some("7z"));
        let plain = "--\nPath = true.exe\nType = ELF\n\n----------\nPath = NULL\nType = NULL\n";
        assert_eq!(archive_type_in(plain).as_deref(), Some("ELF"));
        assert_eq!(archive_type_in("Can not open the file as archive"), None);
        assert!(is_program_type("PE") && is_program_type("ELF") && is_program_type("MachO"));
        for archive in ["7z", "Nsis", "SquashFS", "Dmg", "zip"] {
            assert!(!is_program_type(archive), "{archive}");
        }
    }

    #[test]
    fn reads_seven_zip_progress_and_refusals() {
        assert_eq!(percent("45%"), Some(45));
        assert_eq!(percent("100% 1"), Some(100));
        assert_eq!(percent(" 7% 3 - tree/a.txt"), Some(7));
        assert_eq!(percent("50% off.txt"), None);
        assert_eq!(percent("- 50%.txt"), None);
        assert_eq!(
            refused("ERROR: Dangerous link path was ignored : tree/out : ../../etc/passwd"),
            Some((
                "tree/out".into(),
                "a link out of the output (../../etc/passwd)".into()
            ))
        );
        assert!(only_summary(&["Sub items Errors: 1".into()]));
        assert!(!only_summary(&["Data Error : a.txt".into()]));
    }

    /// 7-Zip takes the password from its input on every system. Needs 7-Zip.
    #[test]
    fn seven_zip_reads_the_password_from_its_input() {
        let Some(tool) = Tool::seven_zip() else {
            eprintln!("7-Zip isn't installed: skipped");
            return;
        };
        let folder = tempfile::tempdir().unwrap();
        let name = "Gr\u{fc}\u{df}e \u{65e5}.txt";
        std::fs::write(folder.path().join(name), "hello").unwrap();
        let archive = folder.path().join("secret.7z");
        // Only a test may put a password here.
        let made = quiet(&tool.program)
            .args(["a", "-psesame", "-mhe=on"])
            .arg(&archive)
            .arg(name)
            .current_dir(folder.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let run = |password: Option<&[u8]>| {
            let out = tempfile::tempdir().unwrap();
            let mut members = Vec::new();
            let result = extract(&tool, &archive, out.path(), password, &|| false, |event| {
                if let ToolEvent::Member(name) = event {
                    // On a Mac, 7-Zip writes an umlaut as a letter and its dots.
                    members.push(name.replace("u\u{308}", "\u{fc}"));
                }
            });
            let text = std::fs::read_to_string(out.path().join(name)).ok();
            result.map(|()| (members, text))
        };
        assert_eq!(
            run(Some(b"sesame")),
            Ok((vec![name.to_owned()], Some("hello".to_owned())))
        );
        assert_eq!(run(Some(b"wrong")), Err(Error::WrongPassword));
        assert_eq!(run(None), Err(Error::PasswordRequired));
    }

    #[test]
    fn the_password_is_never_an_argument() {
        for tool in [
            Tool {
                kind: ToolKind::SevenZip,
                program: "7z".into(),
            },
            Tool {
                kind: ToolKind::Unrar,
                program: "unrar".into(),
            },
        ] {
            let c = tool.command(Path::new("/a/secret.7z"), Path::new("/stage"), true);
            let args: Vec<&OsStr> = c.get_args().collect();
            // No `-p<password>` (unrar's `-p-` means "don't ask" and only appears without one).
            assert!(
                !args.iter().any(|a| a.to_string_lossy().starts_with("-p")),
                "{args:?}"
            );
            assert!(mentions(&args, "/a/secret.7z"));
        }
    }
}
