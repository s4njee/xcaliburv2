//! Launching applications (plan §6.2): Exec-line tokenising and field codes per the Desktop
//! Entry spec, each launch in its own systemd user scope (as Plasma does) so apps outlive the
//! file manager, with an optional xdg-activation token.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::apps::DesktopEntry;
#[cfg(unix)]
use xx_core::terminal::TerminalApp;

/// Split an Exec value into arguments. Double-quoted arguments may contain spaces and the
/// escapes `\"`, `` \` ``, `\$`, `\\`; everything else is whitespace-separated.
pub fn tokenize(exec: &str) -> Option<Vec<String>> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_arg = false;
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                in_arg = true;
                loop {
                    match chars.next()? {
                        '"' => break,
                        '\\' => match chars.next()? {
                            e @ ('"' | '`' | '$' | '\\') => cur.push(e),
                            o => {
                                cur.push('\\');
                                cur.push(o);
                            }
                        },
                        o => cur.push(o),
                    }
                }
            }
            c if c.is_whitespace() => {
                if in_arg {
                    args.push(std::mem::take(&mut cur));
                    in_arg = false;
                }
            }
            c => {
                in_arg = true;
                cur.push(c);
            }
        }
    }
    if in_arg {
        args.push(cur);
    }
    Some(args)
}

fn uri(p: &Path) -> String {
    url::Url::from_file_path(p)
        .map(|u| u.to_string())
        .unwrap_or_else(|_| p.display().to_string())
}

/// Expand field codes for `files`. Returns one argv per process: apps that take a single file
/// (`%f`/`%u`) get one process per file; `%F`/`%U` get all files in one process.
pub fn expand(entry: &DesktopEntry, files: &[PathBuf]) -> Option<Vec<Vec<OsString>>> {
    let raw = tokenize(entry.exec.as_deref()?)?;
    let multi = raw.iter().any(|a| a == "%F" || a == "%U");
    let single = raw.iter().any(|a| {
        a.contains("%f")
            || a.contains("%u")
            || ["%F", "%U"]
                .into_iter()
                .any(|code| a != code && a.contains(code))
    });
    let groups: Vec<Vec<PathBuf>> = if single && !multi && files.len() > 1 {
        files.iter().map(|f| vec![f.clone()]).collect()
    } else {
        vec![files.to_vec()]
    };
    let mut out = Vec::new();
    for group in groups {
        let mut argv = Vec::new();
        for a in &raw {
            match a.as_str() {
                "%F" => argv.extend(group.iter().map(|p| p.as_os_str().to_owned())),
                "%U" => argv.extend(group.iter().map(|p| OsString::from(uri(p)))),
                "%i" => {
                    if let Some(icon) = &entry.icon {
                        argv.push("--icon".into());
                        argv.push(OsString::from(icon));
                    }
                }
                _ => {
                    let mut s = OsString::new();
                    let mut it = a.chars();
                    while let Some(c) = it.next() {
                        if c != '%' {
                            s.push(c.encode_utf8(&mut [0; 4]) as &str);
                            continue;
                        }
                        match it.next() {
                            Some('%') => s.push("%"),
                            Some('f' | 'F') => {
                                if let Some(p) = group.first() {
                                    s.push(p);
                                }
                            }
                            Some('u' | 'U') => {
                                if let Some(p) = group.first() {
                                    s.push(uri(p));
                                }
                            }
                            Some('c') => s.push(&entry.name),
                            Some('k') => s.push(&entry.path),
                            // Deprecated or unknown codes are removed.
                            _ => {}
                        }
                    }
                    if !s.is_empty() {
                        argv.push(s);
                    }
                }
            }
        }
        if !argv.is_empty() {
            out.push(argv);
        }
    }
    Some(out)
}

/// Options for one launch.
#[derive(Debug, Default, Clone)]
pub struct Launch {
    pub cwd: Option<PathBuf>,
    pub activation_token: Option<String>,
    /// Used in the scope name: `app-<id>-<n>.scope`.
    pub app_id: String,
}

fn has_systemd_run() -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join("systemd-run").is_file()))
        .unwrap_or(false)
        && Path::new("/run/systemd/system").exists()
}

fn scope_name(app_id: &str) -> String {
    let clean: String = app_id
        .trim_end_matches(".desktop")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("app-{clean}-{}-{nanos:x}.scope", std::process::id())
}

/// Build the command that runs `argv`, wrapped in `systemd-run --user --scope` when available.
pub fn command(argv: &[impl AsRef<OsStr>], opts: &Launch) -> Option<Command> {
    let (prog, args) = argv.split_first()?;
    let mut cmd = if has_systemd_run() {
        let mut c = Command::new("systemd-run");
        c.args([
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--slice=app.slice",
        ])
        .arg(format!("--unit={}", scope_name(&opts.app_id)))
        .arg("--")
        .arg(prog)
        .args(args);
        c
    } else {
        let mut c = Command::new(prog);
        c.args(args);
        c
    };
    if let Some(dir) = opts.cwd.as_ref().filter(|d| d.is_dir()) {
        cmd.current_dir(dir);
    }
    cmd.env_remove("XDG_ACTIVATION_TOKEN")
        .env_remove("DESKTOP_STARTUP_ID");
    if let Some(t) = &opts.activation_token {
        cmd.env("XDG_ACTIVATION_TOKEN", t)
            .env("DESKTOP_STARTUP_ID", t);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Some(cmd)
}

/// Spawn without waiting; a thread reaps the child so no zombies are left.
pub fn spawn_detached(mut cmd: Command) -> io::Result<()> {
    let mut child = cmd.spawn()?;
    std::thread::Builder::new()
        .name("xx-reap".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    Ok(())
}

/// Launch `entry` on `files`.
pub fn launch(entry: &DesktopEntry, files: &[PathBuf], opts: &Launch) -> io::Result<()> {
    let argvs = expand(entry, files)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "bad Exec line"))?;
    let mut opts = opts.clone();
    if opts.cwd.is_none() {
        opts.cwd = entry.working_dir.clone();
    }
    opts.app_id = entry.id.clone();
    for argv in argvs {
        let argv = if entry.terminal {
            let mut t = terminal_command(None);
            t.push("-e".into());
            t.extend(argv);
            t
        } else {
            argv
        };
        if let Some(cmd) = command(&argv, &opts) {
            spawn_detached(cmd)?;
        }
    }
    Ok(())
}

/// The user's terminal: `TerminalApplication` from kdeglobals, else `$TERMINAL`, else the first
/// installed of konsole/alacritty/kitty/foot/xterm. With `dir`, adds that terminal's
/// working-directory flag where one is known (we also set the process cwd).
pub fn terminal_command(dir: Option<&Path>) -> Vec<OsString> {
    let from_kde = std::fs::read_to_string(crate::xdg::config_home().join("kdeglobals"))
        .ok()
        .and_then(|t| {
            let mut in_general = false;
            t.lines().find_map(|l| {
                let l = l.trim();
                if l.starts_with('[') {
                    in_general = l == "[General]";
                    return None;
                }
                l.strip_prefix("TerminalApplication=")
                    .filter(|_| in_general)
                    .map(str::to_string)
            })
        });
    let installed = |p: &str| {
        std::env::var_os("PATH")
            .map(|path| std::env::split_paths(&path).any(|d| d.join(p).is_file()))
            .unwrap_or(false)
    };
    let base = from_kde
        .or_else(|| std::env::var("TERMINAL").ok())
        .and_then(|t| tokenize(&t))
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            let t = ["konsole", "alacritty", "kitty", "foot", "xterm"]
                .into_iter()
                .find(|t| installed(t))
                .unwrap_or("xterm");
            vec![t.to_string()]
        });
    let args = base.into_iter().map(Into::into).collect();
    match dir {
        Some(dir) => terminal_directory_args(args, dir),
        None => args,
    }
}

fn terminal_directory_args(mut argv: Vec<OsString>, dir: &Path) -> Vec<OsString> {
    let program = Path::new(&argv[0]).file_name().and_then(OsStr::to_str);
    let option = match program {
        Some("konsole") => "--workdir",
        Some("alacritty" | "foot") => "--working-directory",
        Some("kitty") => "--directory",
        Some("wezterm") if argv.len() == 1 => {
            argv.push("start".into());
            "--cwd"
        }
        Some("wezterm") if argv[1] == "start" => "--cwd",
        Some("ghostty" | "gnome-terminal") => {
            let mut arg = OsString::from("--working-directory=");
            arg.push(dir);
            argv.push(arg);
            return argv;
        }
        _ => return argv,
    };
    argv.push(option.into());
    argv.push(dir.as_os_str().into());
    argv
}

#[cfg(target_os = "linux")]
fn terminal_available(program: &OsStr) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let path = Path::new(program);
    let executable = |path: &Path| {
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if path.components().count() > 1 {
        executable(path)
    } else {
        std::env::var_os("PATH").is_some_and(|value| {
            std::env::split_paths(&value).any(|p| executable(&p.join(program)))
        })
    }
}

/// Open the selected interactive terminal in `dir` without shell interpolation.
#[cfg(target_os = "linux")]
pub fn open_terminal(dir: &Path, app: TerminalApp, token: Option<String>) -> io::Result<()> {
    let argv = if app == TerminalApp::Automatic {
        terminal_command(Some(dir))
    } else {
        terminal_directory_args(vec![app.token().into()], dir)
    };
    if !terminal_available(&argv[0]) {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "{} isn't installed or isn't on PATH",
                argv[0].to_string_lossy()
            ),
        ));
    }
    let opts = Launch {
        cwd: Some(dir.to_path_buf()),
        activation_token: token,
        app_id: "terminal".into(),
    };
    match command(&argv, &opts) {
        Some(mut cmd) => {
            // Unlike a generic launch, Open Terminal Here must not fall back to a different cwd.
            cmd.current_dir(dir);
            spawn_detached(cmd)
        }
        None => Err(io::Error::other("no terminal")),
    }
}

/// What `open` is asked for: apps that take a folder as a document get it as one; the others
/// are started as a new instance with their own working-directory option.
#[cfg(target_os = "macos")]
fn terminal_open_args(app: TerminalApp, dir: &Path) -> Vec<OsString> {
    let name = app.label();
    let mut args: Vec<OsString> = match app {
        TerminalApp::Alacritty | TerminalApp::Kitty | TerminalApp::WezTerm => {
            let own = terminal_directory_args(vec![app.token().into()], dir);
            let mut args: Vec<OsString> = ["-n", "-a", name, "--args"].map(Into::into).into();
            args.extend(own.into_iter().skip(1));
            return args;
        }
        _ => ["-a", name, "--"].map(Into::into).into(),
    };
    args.push(dir.as_os_str().into());
    args
}

#[cfg(target_os = "macos")]
pub fn open_terminal(dir: &Path, app: TerminalApp, _: Option<String>) -> io::Result<()> {
    let output = Command::new("/usr/bin/open")
        .args(terminal_open_args(app, dir))
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    let name = app.label();
    let missing = String::from_utf8_lossy(&output.stderr).contains("Unable to find application");
    Err(io::Error::other(if missing {
        format!("{name} isn't installed")
    } else {
        format!("{name} did not open ({})", output.status)
    }))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn terminal_directory_arguments_preserve_raw_paths() {
        use std::os::unix::ffi::OsStrExt;
        let path = Path::new(OsStr::from_bytes(b"/folder with ; shell bytes \xff"));
        assert_eq!(
            terminal_directory_args(vec!["konsole".into()], path),
            [
                OsStr::new("konsole"),
                OsStr::new("--workdir"),
                path.as_os_str()
            ]
        );
        assert_eq!(
            terminal_directory_args(vec!["wezterm".into()], path),
            [
                OsStr::new("wezterm"),
                OsStr::new("start"),
                OsStr::new("--cwd"),
                path.as_os_str()
            ]
        );
        assert_eq!(
            terminal_directory_args(vec!["ghostty".into()], path)[1].as_bytes(),
            b"--working-directory=/folder with ; shell bytes \xff"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_terminals_get_the_folder_as_they_take_it() {
        let dir = Path::new("/a b");
        let args = |app| terminal_open_args(app, dir);
        assert_eq!(
            args(TerminalApp::Automatic),
            ["-a", "Terminal", "--", "/a b"]
        );
        assert_eq!(args(TerminalApp::ITerm), ["-a", "iTerm", "--", "/a b"]);
        assert_eq!(
            args(TerminalApp::WezTerm),
            ["-n", "-a", "WezTerm", "--args", "start", "--cwd", "/a b"]
        );
    }

    fn entry(exec: &str) -> DesktopEntry {
        DesktopEntry {
            id: "t.desktop".into(),
            path: "/usr/share/applications/t.desktop".into(),
            name: "T".into(),
            exec: Some(exec.into()),
            icon: Some("t-icon".into()),
            terminal: false,
            no_display: false,
            hidden: false,
            mime_types: vec![],
            working_dir: None,
            try_exec: None,
        }
    }

    #[test]
    fn tokenizer_quotes() {
        assert_eq!(tokenize(r#"a "b c" d"#).unwrap(), ["a", "b c", "d"]);
        assert_eq!(tokenize(r#""x\"y" z\$"#).unwrap(), ["x\"y", "z\\$"]);
        assert_eq!(tokenize("  ").unwrap(), Vec::<String>::new());
        assert!(tokenize("\"unterminated").is_none());
    }

    #[test]
    fn field_codes() {
        let files = vec![PathBuf::from("/a b.txt"), PathBuf::from("/c.txt")];
        let multi = expand(&entry("kate -b %U"), &files).unwrap();
        assert_eq!(
            multi,
            [vec!["kate", "-b", "file:///a%20b.txt", "file:///c.txt"]]
        );
        let single = expand(&entry("gwenview %f"), &files).unwrap();
        assert_eq!(
            single,
            [vec!["gwenview", "/a b.txt"], vec!["gwenview", "/c.txt"]]
        );
        let none = expand(&entry("app %f --x %%"), &[]).unwrap();
        assert_eq!(none, [vec!["app", "--x", "%"]]);
        let icon = expand(&entry("app %i %c %d"), &[]).unwrap();
        assert_eq!(icon, [vec!["app", "--icon", "t-icon", "T"]]);
    }

    #[test]
    fn file_arguments_keep_raw_path_bytes() {
        use std::os::unix::ffi::OsStrExt;

        let files = [PathBuf::from(OsStr::from_bytes(b"/data-\xff"))];
        let args = expand(&entry("app %F --working-directory=%F %k"), &files).unwrap();
        assert_eq!(args[0][1].as_bytes(), b"/data-\xff");
        assert_eq!(args[0][2].as_bytes(), b"--working-directory=/data-\xff");
    }

    #[test]
    fn scope_names_are_valid_units() {
        let s = scope_name("org.kde.kate.desktop");
        assert!(
            s.starts_with("app-org.kde.kate-") && s.ends_with(".scope"),
            "{s}"
        );
        assert!(
            scope_name("we ird/id")
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._".contains(c))
        );
    }
}
