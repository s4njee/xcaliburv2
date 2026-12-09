//! Reaching a remote host: the remote shell command, the lookup that finds a remote xs-rs
//! (or the C++ `xs`, which speaks the same protocol), and `--install`, which puts a release
//! binary at `~/.local/bin/xs-rs`. The C++ `run_client` lookup and `install_remote`
//! (`src/remote.cpp`, `src/install.cpp`) are the models.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::cli::{self, Cli};

/// GitHub releases of xs-rs, tagged with the bare version (`0.1.0`).
const RELEASES: &str = "https://github.com/s4njee/xsyncv4/releases/download";

/// rsync's `RERR_CMD_NOTFOUND`: what a remote shell returns when the program is missing.
pub const NOT_FOUND: i32 = 127;
const SYNTAX: i32 = 1;
const UNSUPPORTED: i32 = 4;
const FILE_IO: i32 = 11;

/// `'text'`, with each `'` written as `'\''`: one word to a POSIX shell.
pub fn shell_quote(text: &[u8]) -> Vec<u8> {
    let mut quoted = vec![b'\''];
    for &byte in text {
        if byte == b'\'' {
            quoted.extend_from_slice(b"'\\''");
        } else {
            quoted.push(byte);
        }
    }
    quoted.push(b'\'');
    quoted
}

/// The remote shell: `-e`, else `$XSYNC_RSH`, else `$RSYNC_RSH`, else ssh.
pub fn shell_string(cli: &Cli) -> OsString {
    cli.rsh
        .clone()
        .or_else(|| std::env::var_os("XSYNC_RSH"))
        .or_else(|| std::env::var_os("RSYNC_RSH"))
        .unwrap_or_else(|| OsString::from("ssh"))
}

/// The remote shell's words.
pub fn shell_words(cli: &Cli) -> Vec<OsString> {
    cli::split_words(&shell_string(cli))
}

/// The remote shell's words, then the host.
pub fn shell_command(cli: &Cli, host: &[u8]) -> io::Result<Command> {
    Ok(shell(cli, host, false)?.0)
}

/// The command that carries a transfer: over ssh it may also get a cipher list
/// (`ciphers::choose`) and have its log watched for what it negotiated (`transport`).
pub fn transfer_command(cli: &Cli, host: &[u8]) -> io::Result<(Command, Option<crate::transport::Watch>)> {
    shell(cli, host, true)
}

fn shell(cli: &Cli, host: &[u8], transfer: bool) -> io::Result<(Command, Option<crate::transport::Watch>)> {
    let words = shell_words(cli);
    if words.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty remote shell command"));
    }
    let mut command = Command::new(&words[0]);
    command.args(&words[1..]);
    let mut watch = None;
    let pq = crate::transport::require_pq(cli);
    if pq {
        crate::transport::refuse_kex_in_e(&words)?;
        require_pq(&mut command, &words[0])?;
    }
    if transfer && crate::ciphers::is_ssh(&words) {
        let config = crate::transport::ssh_config(&words, host);
        let cipher = crate::ciphers::choose(&words, host, config.as_deref());
        if cli.verbose >= 2 && !cipher.is_empty() {
            eprintln!("xs-rs: both ends have AES instructions; asking ssh for aes128-gcm first");
        }
        command.args(cipher);
        watch = crate::transport::watch(&mut command, &words, config.as_deref());
        if pq && watch.is_none() {
            crate::transport::unwatched_pq_check(config.as_deref())?;
        }
    }
    command.arg(OsStr::from_bytes(host));
    Ok((command, watch))
}

/// ssh's post-quantum key exchanges, best first: ML-KEM hybrids (OpenSSH 9.9, the default
/// from 10.0), then Streamlined NTRU Prime (OpenSSH 8.5, the default from 9.0).
const PQ_KEX: &[&str] = &["mlkem768x25519-sha256", "sntrup761x25519-sha512", "sntrup761x25519-sha512@openssh.com"];

/// `--require-pq` on the remote shell. For ssh: `-o KexAlgorithms=` with the post-quantum
/// exchanges this ssh knows (`ssh -Q kex`), so a server without any of them fails to connect
/// instead of agreeing on a classical one. xs-helper (as `-e 'xs-helper connect'`) gets
/// XS_HELPER_REQUIRE_PQ from the caller. Anything else cannot be told, so it is refused.
fn require_pq(command: &mut Command, program: &OsStr) -> io::Result<()> {
    let name = std::path::Path::new(program).file_name().unwrap_or(program).as_bytes();
    if name == b"xs-helper" {
        return Ok(());
    }
    if name != b"ssh" {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "--require-pq works with ssh and xs-helper; {} is neither (require it in that program's own settings and leave out --require-pq)",
                program.to_string_lossy()
            ),
        ));
    }
    let known = Command::new(program).args(["-Q", "kex"]).stdin(Stdio::null()).stderr(Stdio::null()).output()?;
    let known = String::from_utf8_lossy(&known.stdout).into_owned();
    let usable: Vec<&str> = PQ_KEX.iter().copied().filter(|kex| known.lines().any(|line| line.trim() == *kex)).collect();
    if usable.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "--require-pq: this ssh has no post-quantum key exchange (it needs OpenSSH 9.0 or later, see ssh -V)",
        ));
    }
    command.arg("-o").arg(format!("KexAlgorithms={}", usable.join(",")));
    Ok(())
}

/// The remote command that starts the server when no `--rsync-path` names one: `xs-rs` on
/// the remote PATH, then `~/.local/bin/xs-rs` (where `--install` puts it), then the program
/// `$XSYNC_REMOTE_PATH` names (the local environment's, else the remote's), then the C++
/// `xs` the same two ways. Nothing found exits 127, which the client reports or falls back
/// on. It runs under `sh -c`, so the remote login shell's syntax does not matter.
pub fn lookup_command(override_path: Option<&OsStr>) -> Vec<u8> {
    let mut script = Vec::new();
    script.extend_from_slice(
        b"if command -v xs-rs >/dev/null 2>&1; then exec xs-rs \"$@\"; fi; \
          if [ -x \"$HOME/.local/bin/xs-rs\" ]; then exec \"$HOME/.local/bin/xs-rs\" \"$@\"; fi; ",
    );
    match override_path.filter(|path| !path.is_empty()) {
        Some(path) => {
            script.extend_from_slice(b"extra=");
            script.extend_from_slice(&shell_quote(path.as_bytes()));
            script.extend_from_slice(b"; ");
        }
        None => script.extend_from_slice(b"extra=${XSYNC_REMOTE_PATH:-}; "),
    }
    script.extend_from_slice(
        b"case \"$extra\" in '~/'*) extra=\"$HOME/${extra#??}\";; esac; \
          if [ -n \"$extra\" ] && [ -x \"$extra\" ]; then exec \"$extra\" \"$@\"; fi; \
          if command -v xs >/dev/null 2>&1; then exec xs \"$@\"; fi; \
          if [ -x \"$HOME/.local/bin/xs\" ]; then exec \"$HOME/.local/bin/xs\" \"$@\"; fi; exit 127",
    );
    let mut command = b"sh -c ".to_vec();
    command.extend_from_slice(&shell_quote(&script));
    command.extend_from_slice(b" xs-rs");
    command
}

/// A release asset's name for a remote `uname -s` / `uname -m`.
fn asset_for(system: &str, machine: &str) -> Option<&'static str> {
    match (system, machine) {
        ("Linux", "x86_64" | "amd64") => Some("xs-rs-linux-amd64"),
        ("Linux", "aarch64" | "arm64") => Some("xs-rs-linux-arm64"),
        ("Darwin", "x86_64" | "arm64") => Some("xs-rs-darwin-universal"),
        _ => None,
    }
}

/// The asset this binary would be, when it runs on Linux or macOS.
fn own_asset() -> Option<&'static str> {
    let system = match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "Darwin",
        _ => return None,
    };
    asset_for(system, std::env::consts::ARCH)
}

/// `xs-rs 1.2.3 (…)` → `[1, 2, 3]`.
fn parse_version(text: &str) -> Option<[u64; 3]> {
    let rest = text.strip_prefix("xs-rs ")?;
    let number = rest.split(' ').next()?;
    let mut parts = number.split('.').map(|part| part.parse::<u64>().ok());
    let version = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(version)
}

/// Whether an ELF file asks for a dynamic loader: a release build is static and runs on
/// any Linux of its architecture, a development build usually is not.
fn elf_is_static(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else { return false };
    let mut bytes = Vec::new();
    if file.read_to_end(&mut bytes).is_err() || bytes.len() < 64 || &bytes[..4] != b"\x7fELF" || bytes[4] != 2 {
        return false;
    }
    let little = bytes[5] == 1;
    let read = |at: usize, len: usize| -> u64 {
        let mut value = 0u64;
        for i in 0..len {
            let byte = bytes[at + if little { i } else { len - 1 - i }] as u64;
            value |= byte << (8 * i);
        }
        value
    };
    let (phoff, phentsize, phnum) = (read(0x20, 8) as usize, read(0x36, 2) as usize, read(0x38, 2) as usize);
    (0..phnum).all(|index| {
        let at = phoff + index * phentsize;
        // PT_INTERP is 3.
        at + 4 <= bytes.len() && read(at, 4) != 3
    })
}

/// Run a remote shell command, feeding it `input`, and keep what it prints (at most 64 KiB:
/// more means shell startup output is in the way).
fn remote(cli: &Cli, host: &[u8], script: &[u8], input: Option<File>) -> io::Result<(i32, String)> {
    let mut command = shell_command(cli, host)?;
    let mut remote_command = b"sh -c ".to_vec();
    remote_command.extend_from_slice(&shell_quote(script));
    command.arg(OsStr::from_bytes(&remote_command));
    command.stdin(input.map(Stdio::from).unwrap_or_else(Stdio::null)).stdout(Stdio::piped()).stderr(Stdio::inherit());
    let mut child = command.spawn()?;
    let mut output = Vec::new();
    child.stdout.take().unwrap().take(64 << 10).read_to_end(&mut output)?;
    let status = child.wait()?;
    let code = status.code().unwrap_or(crate::signals::EXIT_SIGNAL);
    Ok((code, String::from_utf8_lossy(&output).into_owned()))
}

/// Where a release binary comes from, for the message after installing.
enum Source {
    Release(PathBuf),
    Running(PathBuf),
    Download(PathBuf, String),
}

impl Source {
    fn path(&self) -> &Path {
        match self {
            Source::Release(path) | Source::Running(path) | Source::Download(path, _) => path,
        }
    }

    fn describe(&self) -> String {
        match self {
            Source::Release(path) => format!("from {}", path.display()),
            Source::Running(path) => format!("this binary, {}", path.display()),
            Source::Download(_, url) => format!("downloaded from {url}"),
        }
    }
}

/// `$XSYNC_RELEASE_DIR` alone when set; otherwise beside this binary, its `../dist` and its
/// `../share/xs-rs/releases`.
fn release_dirs() -> Vec<PathBuf> {
    if let Some(dir) = std::env::var_os("XSYNC_RELEASE_DIR") {
        return vec![PathBuf::from(dir)];
    }
    let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)) else {
        return Vec::new();
    };
    vec![dir.clone(), dir.join("../dist"), dir.join("../share/xs-rs/releases")]
}

fn hex_sha256(path: &Path) -> io::Result<String> {
    for (program, args) in [("sha256sum", &[][..]), ("shasum", &["-a", "256"][..])] {
        if let Ok(output) = Command::new(program).args(args).arg(path).output() {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout);
                if let Some(hash) = text.split_whitespace().next() {
                    return Ok(hash.to_string());
                }
            }
        }
    }
    Err(io::Error::other("cannot compute a SHA-256: neither sha256sum nor shasum runs"))
}

/// Download `asset` from the release of this version, and check it against the release's
/// SHA256SUMS. `$XSYNC_RELEASE_URL` replaces the GitHub base (a mirror, or a test). A
/// mismatch is `InvalidData`, which is never worked around.
fn download(asset: &str) -> io::Result<(PathBuf, String)> {
    let version = env!("CARGO_PKG_VERSION");
    let base = std::env::var("XSYNC_RELEASE_URL").unwrap_or_else(|_| format!("{RELEASES}/{version}"));
    let dir = std::env::temp_dir().join(format!("xs-rs-install-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let fetch = |name: &str| -> io::Result<PathBuf> {
        let target = dir.join(name);
        let mut command = Command::new("curl");
        command.args(["-fsSL", "--retry", "2", "-o"]).arg(&target).arg(format!("{base}/{name}"));
        if std::env::var_os("XSYNC_RELEASE_URL").is_none() {
            command.args(["--proto", "=https"]);
        }
        let status = command.status().map_err(|error| io::Error::other(format!("cannot run curl: {error}")))?;
        if !status.success() {
            return Err(io::Error::other(format!("could not download {base}/{name}")));
        }
        Ok(target)
    };
    let checked = || -> io::Result<(PathBuf, String)> {
        let binary = fetch(asset)?;
        let sums = std::fs::read_to_string(fetch("SHA256SUMS")?)?;
    let expected = sums
        .lines()
        .filter_map(|line| line.split_once(char::is_whitespace))
        .find(|(_, name)| name.trim_start().trim_start_matches('*') == asset)
        .map(|(hash, _)| hash.to_string())
        .ok_or_else(|| io::Error::other(format!("{asset} is not in the release's SHA256SUMS")))?;
    if hex_sha256(&binary)? != expected {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{asset} does not match the release's SHA256SUMS")));
    }
        Ok((binary, format!("{base}/{asset}")))
    };
    checked().inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&dir);
    })
}

/// The binary to install for `asset`: a release file, then this binary when it is a static
/// build for the same platform, then the GitHub release of this version, and last this
/// binary on the same platform whatever it is (the remote checks that it runs).
fn find_binary(asset: &str) -> io::Result<Source> {
    for dir in release_dirs() {
        let path = dir.join(asset);
        if path.is_file() {
            return Ok(Source::Release(path));
        }
    }
    let same_platform = own_asset() == Some(asset);
    let running = std::env::current_exe().ok();
    if let Some(path) = running.as_ref().filter(|_| same_platform) {
        if std::env::consts::OS != "linux" || elf_is_static(path) {
            return Ok(Source::Running(path.clone()));
        }
    }
    match download(asset) {
        Ok((path, url)) => Ok(Source::Download(path, url)),
        Err(error) if error.kind() != io::ErrorKind::InvalidData && same_platform && running.is_some() => {
            eprintln!("xs-rs: {error}; installing this binary instead");
            Ok(Source::Running(running.unwrap()))
        }
        Err(error) => Err(error),
    }
}

fn fail(code: i32, message: String) -> io::Result<i32> {
    eprintln!("xs-rs: {message}");
    Ok(code)
}

/// `xs-rs --install HOST`: probe the host, choose the release for it and install it at
/// `~/.local/bin/xs-rs` atomically, refusing to replace a newer or unrecognised version
/// without `--force`. A failed or interrupted upload leaves the old binary in place.
pub fn install(cli: &Cli, host: &OsStr, force: bool) -> io::Result<i32> {
    let host_bytes = host.as_bytes();
    if host_bytes.is_empty() || host_bytes[0] == b'-' || host_bytes.iter().any(|&b| b == b'\n' || b == b'\r' || b == 0) {
        return fail(SYNTAX, "invalid install host".into());
    }
    let probe = b"set -e; uname -s; uname -m; target=\"$HOME/.local/bin/xs-rs\"; \
        if [ -e \"$target\" ] && [ ! -f \"$target\" ]; then echo 'xs-rs: install target is not a regular file' >&2; exit 4; fi; \
        v=''; if [ -x \"$target\" ]; then v=$(\"$target\" --version 2>/dev/null | head -n 1) || true; fi; printf '%s\\n' \"$v\"";
    let (code, output) = remote(cli, host_bytes, probe, None)?;
    if code != 0 {
        return fail(code, format!("could not probe {} (remote shell exited with code {code})", host.to_string_lossy()));
    }
    let lines: Vec<&str> = output.lines().collect();
    let [system, machine, installed] = lines[..] else {
        return fail(2, "invalid remote platform response (check the remote shell's startup output)".into());
    };
    let Some(asset) = asset_for(system, machine) else {
        return fail(UNSUPPORTED, format!("no xs-rs release for the remote platform {system}/{machine}"));
    };
    let version = env!("CARGO_PKG_VERSION");
    let ours = parse_version(&format!("xs-rs {version}")).unwrap();
    if !force && !installed.is_empty() && parse_version(installed).is_none_or(|current| current > ours) {
        return fail(UNSUPPORTED, format!("refusing to replace the remote's '{installed}' with {version}; use --force"));
    }
    let source = match find_binary(asset) {
        Ok(source) => source,
        Err(error) => return fail(FILE_IO, format!("no {asset} binary to install: {error}; set XSYNC_RELEASE_DIR")),
    };
    let file = File::open(source.path())?;
    // The remote checks the upload runs and is this version, and (without --force) that the
    // installed version is still the one probed, before renaming it into place.
    let mut script = format!(
        "set -eu; umask 077; mkdir -p \"$HOME/.local/bin\"; target=\"$HOME/.local/bin/xs-rs\"; \
         tmp=$(mktemp \"$HOME/.local/bin/.xs-rs-install.XXXXXXXX\"); \
         trap 'rm -f \"$tmp\"' EXIT; trap 'exit 20' HUP INT TERM; \
         cat >\"$tmp\"; chmod 755 \"$tmp\"; \
         new=$(\"$tmp\" --version 2>&1 | head -n 1) || true; \
         case \"$new\" in 'xs-rs {version} '*) ;; *) echo \"xs-rs: the uploaded binary does not run on this host: $new\" >&2; exit 4;; esac; "
    )
    .into_bytes();
    if !force {
        script.extend_from_slice(b"current=''; if [ -x \"$target\" ]; then current=$(\"$target\" --version 2>/dev/null | head -n 1); fi; if [ \"$current\" != ");
        script.extend_from_slice(&shell_quote(installed.as_bytes()));
        script.extend_from_slice(b" ]; then echo 'xs-rs: the remote version changed during install; retry or use --force' >&2; exit 4; fi; ");
    }
    script.extend_from_slice(
        b"if [ -e \"$target\" ] && [ ! -f \"$target\" ]; then echo 'xs-rs: install target is not a regular file' >&2; exit 4; fi; \
          mv -f \"$tmp\" \"$target\"; trap - EXIT; printf '%s\\n' \"$new\"; \
          found=$(command -v xs-rs 2>/dev/null || true); \
          if [ -n \"$found\" ] && [ \"$found\" != \"$target\" ]; then printf 'shadowed by %s\\n' \"$found\"; fi",
    );
    let (code, output) = remote(cli, host_bytes, &script, Some(file))?;
    if let Source::Download(path, _) = &source {
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
    if code != 0 {
        return Ok(code);
    }
    let mut lines = output.lines();
    let new = lines.next().unwrap_or_default();
    println!("Installed {asset} ({}) on {} at ~/.local/bin/xs-rs: {new}", source.describe(), host.to_string_lossy());
    if let Some(other) = lines.next().and_then(|line| line.strip_prefix("shadowed by ")) {
        println!(
            "Note: {other} comes first on the remote PATH, so transfers run that one; remove it, or pass --rsync-path='~/.local/bin/xs-rs'."
        );
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_platforms() {
        assert_eq!(parse_version("xs-rs 0.1.0 (protocol 4, git abc)"), Some([0, 1, 0]));
        assert_eq!(parse_version("xs-rs 10.2.33"), Some([10, 2, 33]));
        assert_eq!(parse_version("xs version 1.0.0"), None);
        assert_eq!(parse_version("xs-rs 1.2"), None);
        assert_eq!(asset_for("Linux", "aarch64"), Some("xs-rs-linux-arm64"));
        assert_eq!(asset_for("Linux", "armv7l"), None);
        assert_eq!(asset_for("Darwin", "arm64"), Some("xs-rs-darwin-universal"));
    }

    #[test]
    fn quoting_survives_a_shell() {
        let text = b"it's a \"test\" $HOME `x`";
        let output = Command::new("sh").arg("-c").arg(OsStr::from_bytes(&[b"printf %s ", &shell_quote(text)[..]].concat())).output().unwrap();
        assert_eq!(output.stdout, text);
    }
}
