//! `xxplorer`, `xxdu` and `xximg` in Terminal (MAC-H9). The app's programs live inside its bundle, so
//! Settings writes small scripts into a folder on the PATH. `xxplorer PATH…` hands the
//! paths to the running app through `open`, as Finder would, so a second launch never starts a
//! second copy; the other two run the bundle's own programs. Each script carries a marker line, and only
//! files with it are replaced or removed.

use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub const TOOLS: [&str; 3] = ["xxplorer", "xxdu", "xximg"];
const MARKER: &str = "# Installed by xxplorer's Settings (MAC-H9).";

/// Where the scripts go: the first of these that is there and writable. A Mac without Homebrew
/// has no writable folder on its default PATH, so the last is `~/.local/bin`, made if missing.
pub fn folders(home: &Path) -> [PathBuf; 3] {
    [
        "/usr/local/bin".into(),
        "/opt/homebrew/bin".into(),
        home.join(".local/bin"),
    ]
}

fn writable(dir: &Path) -> bool {
    dir.is_dir() && rustix::fs::access(dir, rustix::fs::Access::WRITE_OK).is_ok()
}

/// The folder [`install`] would use.
pub fn choose(home: &Path) -> PathBuf {
    let [a, b, local] = folders(home);
    [a, b]
        .into_iter()
        .find(|dir| writable(dir))
        .unwrap_or(local)
}

/// The folder holding xxplorer's scripts, if they are installed.
pub fn installed(home: &Path) -> Option<PathBuf> {
    folders(home)
        .into_iter()
        .find(|dir| TOOLS.iter().any(|tool| ours(&dir.join(tool))))
}

fn ours(path: &Path) -> bool {
    fs::read_to_string(path).is_ok_and(|text| text.lines().nth(1) == Some(MARKER))
}

/// POSIX sh quoting for a fixed string.
fn quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

fn script(tool: &str, app: &str) -> String {
    let body = match tool {
        "xxplorer" => format!(
            r#"app={}
if [ $# -eq 0 ]; then
    exec /usr/bin/open -a "$app"
fi
# open(1) wants whole paths; it hands them to the running app or starts it.
for path do
    shift
    case $path in
        /*) ;;
        *) path=$PWD/$path ;;
    esac
    set -- "$@" "$path"
done
exec /usr/bin/open -a "$app" "$@"
"#,
            quote(app)
        ),
        _ => format!("exec {}/Contents/MacOS/{tool} \"$@\"\n", quote(app)),
    };
    format!("#!/bin/sh\n{MARKER}\n{body}")
}

/// Write the scripts into `dir` for the app at `app`. A file of the same name that xxplorer
/// didn't write is left alone, and the install fails saying so.
pub fn install(app: &Path, dir: &Path) -> io::Result<Vec<PathBuf>> {
    let app = app
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the app's path isn't UTF-8"))?;
    fs::create_dir_all(dir)?;
    for tool in TOOLS {
        let path = dir.join(tool);
        if path.symlink_metadata().is_ok() && !ours(&path) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} is another program's", path.display()),
            ));
        }
    }
    let mut written = Vec::new();
    for tool in TOOLS {
        let path = dir.join(tool);
        // Written beside it and renamed over it, so a half-written script never runs.
        let temp = dir.join(format!(".{tool}.xxplorer-{}", std::process::id()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(&temp)?;
        let done = file
            .write_all(script(tool, app).as_bytes())
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&temp, &path));
        if let Err(error) = done {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        written.push(path);
    }
    Ok(written)
}

/// Remove xxplorer's scripts from `dir`; anything else there stays.
pub fn remove(dir: &Path) -> io::Result<()> {
    for tool in TOOLS {
        let path = dir.join(tool);
        if ours(&path) {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// Whether `dir` is on the PATH a new Terminal window gets: /etc/paths and /etc/paths.d, as
/// `path_helper` reads them, then the shell's own (`~/.local/bin` is usually added there).
pub fn on_login_path(dir: &Path) -> bool {
    let mut listed: Vec<PathBuf> = Vec::new();
    let files = std::iter::once(PathBuf::from("/etc/paths")).chain(
        fs::read_dir("/etc/paths.d")
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path()),
    );
    for file in files {
        if let Ok(text) = fs::read_to_string(file) {
            listed.extend(
                text.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(PathBuf::from),
            );
        }
    }
    listed.iter().any(|p| p == dir)
        || std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|p| p == dir))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    use super::*;

    /// Runs an installed script with `open` swapped for one that prints its arguments.
    fn run(script: &Path, cwd: &Path, args: &[&str]) -> String {
        let text = fs::read_to_string(script)
            .unwrap()
            .replace("/usr/bin/open", "printf '<%s>'");
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(&text)
            .arg("xxplorer")
            .args(args)
            .current_dir(cwd)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn the_xxplorer_script_hands_whole_paths_to_the_installed_app() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let app = Path::new("/Users/me/Applications/It's XXplorer.app");
        let written = install(app, &bin).unwrap();
        assert_eq!(written, TOOLS.map(|tool| bin.join(tool)));
        let mode = fs::metadata(&written[0]).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        let cwd = dir.path().join("here");
        fs::create_dir(&cwd).unwrap();
        let cwd = cwd.canonicalize().unwrap();
        let shown = run(&written[0], &cwd, &["sub dir", "/abs/x", "-odd"]);
        let app = app.display();
        assert_eq!(
            shown,
            format!("<-a><{app}><{0}/sub dir></abs/x><{0}/-odd>", cwd.display())
        );
        assert_eq!(run(&written[0], &cwd, &[]), format!("<-a><{app}>"));
        assert!(
            fs::read_to_string(&written[1])
                .unwrap()
                .contains("/Contents/MacOS/xxdu")
        );
    }

    #[test]
    fn only_xxplorers_own_scripts_are_replaced_or_removed() {
        let dir = tempfile::tempdir().unwrap();
        let app = Path::new("/Applications/XXplorer.app");
        fs::write(dir.path().join("xxdu"), "#!/bin/sh\necho someone else's\n").unwrap();
        let error = install(app, dir.path()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(!dir.path().join("xxplorer").exists(), "nothing written");
        fs::remove_file(dir.path().join("xxdu")).unwrap();
        install(app, dir.path()).unwrap();
        install(app, dir.path()).unwrap();
        fs::write(dir.path().join("other"), "keep").unwrap();
        remove(dir.path()).unwrap();
        let left: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["other"]);
    }

    #[test]
    fn a_mac_without_homebrew_gets_a_folder_in_home() {
        let home = Path::new("/nonexistent-home");
        let chosen = choose(home);
        assert!(
            chosen == home.join(".local/bin") || writable(&chosen),
            "{}",
            chosen.display()
        );
    }
}
