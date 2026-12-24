//! Launch an interactive terminal without putting a selected path into a shell command.

use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::Command;
use std::{env, fs, io};
use xx_core::terminal::TerminalApp;
use xx_winapi::known_folders::KnownFolder;

fn command(dir: &Path, app: TerminalApp, program: &Path) -> io::Result<Command> {
    let (args, console): (&[&str], bool) = match app {
        TerminalApp::WindowsTerminal => (&["-w", "new", "new-tab", "-d", "."], false),
        TerminalApp::WindowsPowerShell | TerminalApp::PowerShell => (&["-NoLogo"], true),
        TerminalApp::CommandPrompt => (&["/d"], true),
        TerminalApp::Alacritty => (&[], false),
        TerminalApp::WezTerm => (&["start", "--cwd", "."], false),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Not a Windows terminal choice",
            ));
        }
    };
    if app == TerminalApp::CommandPrompt
        && matches!(dir.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::UNC(..) | Prefix::VerbatimUNC(..)))
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Command Prompt cannot start in a UNC folder. Choose Windows Terminal or PowerShell in Settings.",
        ));
    }
    let mut command = Command::new(program);
    command.args(args).current_dir(dir);
    if console {
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        command.creation_flags(CREATE_NEW_CONSOLE);
    }
    Ok(command)
}

fn program(app: TerminalApp) -> io::Result<PathBuf> {
    let name = match app {
        TerminalApp::CommandPrompt => {
            return Ok(KnownFolder::Windows.path()?.join(r"System32\cmd.exe"));
        }
        TerminalApp::WindowsPowerShell => {
            return Ok(KnownFolder::Windows
                .path()?
                .join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
        }
        TerminalApp::WindowsTerminal => "wt.exe",
        TerminalApp::PowerShell => "pwsh.exe",
        TerminalApp::Alacritty => "alacritty.exe",
        TerminalApp::WezTerm => "wezterm.exe",
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Not a Windows terminal choice",
            ));
        }
    };
    let path = env::var_os("PATH").unwrap_or_default();
    let aliases = KnownFolder::LocalAppData
        .path()
        .ok()
        .map(|path| path.join(r"Microsoft\WindowsApps"));
    // Don't let CreateProcess search the current folder. WindowsApps aliases are
    // reparse points, so look at the directory entry rather than follow it.
    env::split_paths(&path)
        .chain(aliases)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| fs::symlink_metadata(path).is_ok_and(|metadata| !metadata.is_dir()))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("Could not find {} ({name})", app.label()),
            )
        })
}

pub fn open(dir: &Path, app: TerminalApp) -> io::Result<()> {
    if !dir.metadata()?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "The selected location is not a folder",
        ));
    }
    let launch = |app: TerminalApp| command(dir, app, &program(app)?)?.spawn().map(|_| ());
    if app == TerminalApp::Automatic {
        match launch(TerminalApp::WindowsTerminal) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                launch(TerminalApp::WindowsPowerShell)
            }
            result => result,
        }
    } else {
        launch(app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn working_directory_is_not_part_of_the_command_line() {
        let dir = Path::new(r"C:\a folder; still a folder");
        let program = Path::new(r"C:\Windows\System32\example.exe");
        for &app in TerminalApp::OPTIONS.iter().skip(1) {
            let command = command(dir, app, program).unwrap();
            assert_eq!(command.get_program(), program.as_os_str());
            assert_eq!(command.get_current_dir(), Some(dir));
            assert!(!command.get_args().any(|arg| arg == dir.as_os_str()));
        }
    }

    #[test]
    fn command_prompt_does_not_silently_use_the_wrong_directory_for_unc() {
        let dir = Path::new(r"\\?\UNC\server\share\folder");
        let program = Path::new(r"C:\Windows\System32\example.exe");
        assert_eq!(
            command(dir, TerminalApp::CommandPrompt, program)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Unsupported
        );
        assert!(command(dir, TerminalApp::WindowsPowerShell, program).is_ok());
    }
}
