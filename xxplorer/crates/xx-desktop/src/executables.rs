//! Opening executable files (settings backlog S24): which files count as programs, what the
//! `[confirm] run_executables` setting decides for them, and the command that runs one.
//!
//! A program is a regular file with an executable bit that is an ELF binary or starts with
//! `#!`. Anything else opens in its app, executable bit or not. A program on a removable or
//! network mount always asks, whatever the setting (plan §11).

use std::ffi::OsString;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use xx_core::config::RunExecutables;

use crate::launch::{Launch, command, spawn_detached, terminal_command};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Program {
    Elf,
    Script,
}

/// What opening a file does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Run,
    Open,
    Ask,
}

/// Whether `path` is a program (see the module docs). Reads at most four bytes.
pub fn program(path: &Path) -> Option<Program> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return None;
    }
    let mut magic = [0u8; 4];
    let mut file = std::fs::File::open(path).ok()?;
    let n = file.read(&mut magic).ok()?;
    match &magic[..n] {
        [0x7f, b'E', b'L', b'F'] => Some(Program::Elf),
        [b'#', b'!', ..] => Some(Program::Script),
        _ => None,
    }
}

/// What to do on opening a file: `program` is [`program`]'s answer, `untrusted` whether it
/// lives on a removable or network mount.
pub fn decide(setting: RunExecutables, program: Option<Program>, untrusted: bool) -> Decision {
    match (program, setting) {
        (None, _) => Decision::Open,
        (Some(_), _) if untrusted => Decision::Ask,
        (Some(_), RunExecutables::Ask) => Decision::Ask,
        (Some(_), RunExecutables::Run) => Decision::Run,
        (Some(_), RunExecutables::Open) => Decision::Open,
    }
}

/// The command line that runs `path`, in the user's terminal if `terminal`.
pub fn argv(path: &Path, terminal: bool) -> Vec<OsString> {
    let mut argv: Vec<OsString> = Vec::new();
    if terminal {
        argv.extend(terminal_command(path.parent()).into_iter().map(Into::into));
        argv.push("-e".into());
    }
    argv.push(path.as_os_str().to_owned());
    argv
}

/// Run `path` in its own folder.
pub fn run(path: &Path, terminal: bool, activation_token: Option<String>) -> io::Result<()> {
    let opts = Launch {
        cwd: path.parent().map(Path::to_path_buf),
        activation_token,
        app_id: if terminal { "terminal" } else { "program" }.into(),
    };
    match command(&argv(path, terminal), &opts) {
        Some(cmd) => spawn_detached(cmd),
        None => Err(io::Error::other("nothing to run")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(dir: &Path, name: &str, body: &[u8], mode: u32) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn programs_need_the_bit_and_a_program_header() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert_eq!(
            program(&file(d, "s", b"#!/bin/sh\necho\n", 0o755)),
            Some(Program::Script)
        );
        assert_eq!(
            program(&file(d, "b", b"\x7fELF\x02\x01", 0o700)),
            Some(Program::Elf)
        );
        assert_eq!(
            program(&file(d, "plain", b"#!/bin/sh\n", 0o644)),
            None,
            "no x bit"
        );
        assert_eq!(
            program(&file(d, "notes.txt", b"hello", 0o755)),
            None,
            "text with x"
        );
        assert_eq!(program(&file(d, "empty", b"", 0o755)), None);
        assert_eq!(program(d), None, "a folder");
        assert_eq!(program(&d.join("missing")), None);
    }

    #[test]
    fn untrusted_mounts_always_ask() {
        use RunExecutables::*;
        let p = Some(Program::Script);
        assert_eq!(decide(Run, p, false), Decision::Run);
        assert_eq!(decide(Open, p, false), Decision::Open);
        assert_eq!(decide(Ask, p, false), Decision::Ask);
        for setting in [Run, Open, Ask] {
            assert_eq!(decide(setting, p, true), Decision::Ask);
            assert_eq!(decide(setting, None, true), Decision::Open, "not a program");
        }
    }

    #[test]
    fn terminal_runs_go_through_the_terminal() {
        let path = Path::new("/home/u/bin/build.sh");
        assert_eq!(argv(path, false), [OsString::from("/home/u/bin/build.sh")]);
        let t = argv(path, true);
        assert_eq!(t.last().unwrap(), "/home/u/bin/build.sh");
        assert_eq!(t[t.len() - 2], "-e");
    }
}
