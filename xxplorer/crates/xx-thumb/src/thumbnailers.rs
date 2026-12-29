//! External thumbnailers registered in `<data dir>/thumbnailers/*.thumbnailer` (the
//! freedesktop convention GNOME and many packages use: ffmpegthumbnailer for video, evince or
//! papers for PDF, gsf-office for documents).

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumbnailer {
    pub id: String,
    pub exec: Vec<String>,
    pub mime_types: Vec<String>,
}

fn installed(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
}

/// Parse one `.thumbnailer` file (a desktop-entry-style `[Thumbnailer Entry]` group).
pub fn parse(id: &str, text: &str) -> Option<Thumbnailer> {
    let mut in_group = false;
    let (mut exec, mut try_exec, mut mimes) = (None, None, Vec::new());
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_group = line == "[Thumbnailer Entry]";
            continue;
        }
        let Some((k, v)) = line.split_once('=').filter(|_| in_group) else {
            continue;
        };
        match k.trim() {
            "Exec" => exec = Some(v.trim().to_string()),
            "TryExec" => try_exec = Some(v.trim().to_string()),
            "MimeType" => {
                mimes = v
                    .split(';')
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                    .map(String::from)
                    .collect()
            }
            _ => {}
        }
    }
    let exec = xx_desktop::launch::tokenize(&exec?)?;
    if exec.is_empty() || mimes.is_empty() {
        return None;
    }
    if !installed(try_exec.as_deref().unwrap_or(&exec[0])) {
        return None;
    }
    Some(Thumbnailer {
        id: id.to_string(),
        exec,
        mime_types: mimes,
    })
}

/// All installed thumbnailers; the first directory wins for a given file name.
pub fn load_from(dirs: impl IntoIterator<Item = PathBuf>) -> Vec<Thumbnailer> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut names: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        names.sort();
        for path in names {
            let Some(id) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".thumbnailer"))
            else {
                continue;
            };
            if !seen.insert(id.to_string()) {
                continue;
            }
            if let Some(t) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| parse(id, &text))
            {
                out.push(t);
            }
        }
    }
    out
}

pub fn load() -> Vec<Thumbnailer> {
    load_from(
        xx_desktop::xdg::data_search_path()
            .into_iter()
            .map(|d| d.join("thumbnailers")),
    )
}

/// The first thumbnailer for the most specific type in `mimes` (a type and its ancestors).
pub fn find<'a>(all: &'a [Thumbnailer], mimes: &[String]) -> Option<&'a Thumbnailer> {
    mimes
        .iter()
        .find_map(|m| all.iter().find(|t| t.mime_types.iter().any(|x| x == m)))
}

/// Expand `%i` (path), `%u` (URI), `%o` (output), `%s` (size) and `%%`.
pub fn command(
    t: &Thumbnailer,
    input: &Path,
    uri: &str,
    output: &Path,
    size: u32,
) -> Vec<OsString> {
    t.exec
        .iter()
        .map(|arg| {
            let mut s = OsString::new();
            let mut it = arg.chars();
            while let Some(c) = it.next() {
                if c != '%' {
                    s.push(c.encode_utf8(&mut [0; 4]) as &str);
                    continue;
                }
                match it.next() {
                    Some('i') => s.push(input),
                    Some('u') => s.push(uri),
                    Some('o') => s.push(output),
                    Some('s') => s.push(size.to_string()),
                    Some('%') => s.push("%"),
                    _ => {}
                }
            }
            s
        })
        .collect()
}

/// GNOME's picture thumbnailer runs each decoder in a sandbox of its own, stricter than ours,
/// which it couldn't set up inside ours.
#[cfg(target_os = "linux")]
fn confines_itself(program: &std::ffi::OsStr) -> bool {
    Path::new(program).file_name() == Some("glycin-thumbnailer".as_ref())
}

/// Run a thumbnailer, killing it after `timeout`. It inherits the helper's rlimits. With `own`,
/// on Linux, that folder is the only place it can write to, and it has no network.
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
pub fn run(argv: &[OsString], timeout: Duration, own: Option<&Path>) -> anyhow::Result<()> {
    let (prog, args) = argv.split_first().context("Empty thumbnailer command")?;
    let mut command = Command::new(prog);
    #[cfg(target_os = "linux")]
    if let Some(own) = own.filter(|_| !confines_itself(prog)) {
        crate::sandbox::Confined::new(own)
            .context("Can't confine the thumbnailer")?
            .apply(&mut command);
        command.env("TMPDIR", own);
    }
    let mut child = command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("Starting {}", prog.to_string_lossy()))?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            if status.success() {
                return Ok(());
            }
            bail!("{} failed ({status})", prog.to_string_lossy());
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            bail!("{} timed out", prog.to_string_lossy());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn parses_registry_and_expands_codes() {
        let t = parse(
            "video",
            "[Thumbnailer Entry]\nTryExec=sh\nExec=sh -c \"echo %i\" -o %o -s %s %u 100%%\n\
             MimeType=video/mp4;video/webm;\n",
        )
        .unwrap();
        assert_eq!(t.mime_types, ["video/mp4", "video/webm"]);
        let argv = command(
            &t,
            Path::new("/v/a b.mp4"),
            "file:///v/a%20b.mp4",
            Path::new("/tmp/o.png"),
            256,
        );
        assert_eq!(
            argv,
            [
                "sh",
                "-c",
                "echo /v/a b.mp4",
                "-o",
                "/tmp/o.png",
                "-s",
                "256",
                "file:///v/a%20b.mp4",
                "100%"
            ]
        );
        assert!(
            parse(
                "x",
                "[Thumbnailer Entry]\nTryExec=definitely-missing-xx\nExec=x\nMimeType=a/b;\n"
            )
            .is_none()
        );
        assert!(parse("x", "[Other]\nExec=sh\nMimeType=a/b;\n").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn find_prefers_the_most_specific_type_and_first_dir() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(
            a.join("t.thumbnailer"),
            "[Thumbnailer Entry]\nExec=sh first\nMimeType=text/plain;\n",
        )
        .unwrap();
        std::fs::write(
            b.join("t.thumbnailer"),
            "[Thumbnailer Entry]\nExec=sh second\nMimeType=text/plain;\n",
        )
        .unwrap();
        std::fs::write(
            b.join("md.thumbnailer"),
            "[Thumbnailer Entry]\nExec=sh md\nMimeType=text/markdown;\n",
        )
        .unwrap();
        let all = load_from([a, b]);
        assert_eq!(all.len(), 2);
        let mimes = ["text/markdown".to_string(), "text/plain".to_string()];
        assert_eq!(find(&all, &mimes).unwrap().id, "md");
        assert_eq!(find(&all, &mimes[1..]).unwrap().exec, ["sh", "first"]);
    }

    #[cfg(unix)]
    #[test]
    fn thumbnailer_arguments_keep_non_unicode_paths() {
        use std::os::unix::ffi::OsStrExt;
        let t = parse(
            "x",
            "[Thumbnailer Entry]\nExec=true --input=%i %o\nMimeType=image/png;\n",
        )
        .unwrap();
        let native = |bytes: &[u8]| std::ffi::OsStr::from_bytes(bytes).to_os_string();
        let input = native(b"/images/one\xff.png");
        let output = native(b"/tmp/output\xf0.png");
        let argv = command(&t, Path::new(&input), "unused", Path::new(&output), 128);
        assert_eq!(
            argv,
            [
                "true".into(),
                native(b"--input=/images/one\xff.png"),
                output
            ]
        );
    }

    #[test]
    fn timeouts_kill_the_child() {
        #[cfg(unix)]
        let commands: [&[&str]; 3] = [&["sleep", "5"], &["true"], &["false"]];
        #[cfg(windows)]
        let commands: [&[&str]; 3] = [
            &[
                "powershell.exe",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 5",
            ],
            &["cmd.exe", "/d", "/c", "exit", "0"],
            &["cmd.exe", "/d", "/c", "exit", "1"],
        ];
        let launch = |args: &[&str], timeout| {
            let argv: Vec<_> = args.iter().map(OsString::from).collect();
            run(&argv, timeout, None)
        };
        let started = Instant::now();
        let err = launch(commands[0], Duration::from_millis(200)).unwrap_err();
        assert!(err.to_string().contains("timed out"), "{err:#}");
        assert!(started.elapsed() < Duration::from_secs(2));
        launch(commands[1], Duration::from_secs(2)).unwrap();
        assert!(launch(commands[2], Duration::from_secs(2)).is_err());
    }
}
