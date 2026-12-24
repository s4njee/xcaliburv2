//! Reaching a remote host: the remote shell command, the lookup that finds a remote xs
//! (or the C++ `xs`, which speaks the same protocol), and `--install`, which puts a release
//! binary at `~/.local/bin/xs`. The C++ `run_client` lookup and `install_remote`
//! (`src/remote.cpp`, `src/install.cpp`) are the models.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use crate::cli::{self, Cli};
use crate::release::{version_components, Mirror};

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
    let mut words = cli::split_words(&shell_string(cli));
    if is_ssh(&words) {
        if cli.ip_version != 0 {
            words.push(format!("-{}", char::from(cli.ip_version)).into());
        }
        words.extend(ssh_options(cli));
    }
    words
}

pub fn is_ssh(words: &[OsString]) -> bool {
    words.first().is_some_and(|word| std::path::Path::new(word).file_name() == Some(OsStr::new("ssh")))
}

/// ssh's words for `--port` and `--contimeout`.
fn ssh_options(cli: &Cli) -> Vec<OsString> {
    let port = cli.ssh_port.map(|port| format!("-p{port}").into());
    let wait = cli.ssh_wait.map(|wait| format!("-oConnectTimeout={wait}").into());
    port.into_iter().chain(wait).collect()
}

/// `-e`'s value for rsync, which has `--port` and `--contimeout` for its daemon only.
pub fn rsync_shell(cli: &Cli) -> Option<OsString> {
    let options = ssh_options(cli);
    let mut shell = shell_string(cli);
    if options.is_empty() || !is_ssh(&cli::split_words(&shell)) {
        return None;
    }
    for option in options {
        shell.push(" ");
        shell.push(option);
    }
    Some(shell)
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
    let pq = crate::transport::require_pq(cli, host);
    if pq {
        crate::transport::refuse_kex_in_e(&words)?;
        require_pq(&mut command, &words[0])?;
    }
    if transfer && crate::ciphers::is_ssh(&words) {
        let config = crate::transport::ssh_config(&words, host);
        let cipher = crate::ciphers::choose(&words, host, config.as_deref());
        if cli.verbose >= 2 && !cipher.is_empty() {
            eprintln!("xs: both ends have AES instructions; asking ssh for aes128-gcm first");
        }
        command.args(cipher);
        watch = crate::transport::watch(&mut command, &words, config.as_deref());
    }
    command.arg(OsStr::from_bytes(host));
    Ok((command, watch))
}

/// ssh's post-quantum key exchanges, best first: ML-KEM hybrids (OpenSSH 9.9, the default
/// from 10.0), then Streamlined NTRU Prime (OpenSSH 8.5, the default from 9.0).
const PQ_KEX: &[&str] = &["mlkem768x25519-sha256", "sntrup761x25519-sha512", "sntrup761x25519-sha512@openssh.com"];

/// `--require-pq` on the remote shell. For ssh: `-o KexAlgorithms=` with the post-quantum
/// exchanges this ssh knows (`ssh -Q kex`), so a server without any of them fails to connect
/// instead of agreeing on a classical one. xs-helper gets XS_HELPER_REQUIRE_PQ after a local
/// capability check.
fn require_pq(command: &mut Command, program: &OsStr) -> io::Result<()> {
    let name = std::path::Path::new(program).file_name().unwrap_or(program).as_bytes();
    if name == b"xs-helper" {
        return crate::transport::require_pq_of_helper(command);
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
    // A multiplexed session skips key exchange. Force a fresh connection even for shell
    // operations that do not observe a negotiation, such as the two commands used by --install.
    command.args(["-S", "none", "-o"]).arg(format!("KexAlgorithms={}", usable.join(",")));
    Ok(())
}

/// The remote command that starts the server when no `--rsync-path` names one: `xs-rs` on
/// the remote PATH, then `~/.local/bin/xs-rs` (the name before MONO-7; `--install` now
/// links it to `xs`), then the program `$XSYNC_REMOTE_PATH` names (the local environment's,
/// else the remote's), then `xs` the same two ways, which may also be the retired C++ one. Nothing found exits 127, which the client reports or falls back
/// on. It runs under `sh -c`, so the remote login shell's syntax does not matter.
///
/// With `sudo` (`--remote-sudo`), what is found is run as root, if sudo lets it without a password.
pub fn lookup_command(override_path: Option<&OsStr>, sudo: bool) -> Vec<u8> {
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
    in_shell(&script, sudo)
}

/// `script`, which ends in `exec PROGRAM "$@"`, for the remote login shell.
fn in_shell(script: &[u8], sudo: bool) -> Vec<u8> {
    let script = if sudo { [AS_ROOT.as_bytes(), &with_sudo(script)].concat() } else { script.to_vec() };
    let mut command = b"sh -c ".to_vec();
    command.extend_from_slice(&shell_quote(&script));
    command.extend_from_slice(b" xs");
    command
}

/// Runs a program as root, or says what sudo would need for it.
const AS_ROOT: &str = r#"as_root() { program=$(command -v "$1"); shift; \
if sudo -n -- "$program" --version >/dev/null 2>&1; then exec sudo -n -- "$program" "$@"; fi; \
echo "xs: --remote-sudo: sudo on this host does not run $program without a password. To let it, run 'sudo visudo' there and add this line, which lets $(id -un) change any file as root:" >&2; \
echo "    $(id -un) ALL=(root) NOPASSWD: $program" >&2; exit 1; }; "#;

fn with_sudo(script: &[u8]) -> Vec<u8> {
    String::from_utf8_lossy(script).replace("exec ", "as_root ").into_bytes()
}

/// `--rsync-path=PROGRAM` with `--remote-sudo`.
pub fn sudo_command(program: &OsStr) -> Vec<u8> {
    in_shell(&[b"exec ", program.as_bytes(), b" \"$@\""].concat(), true)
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

/// `xs 1.2.3 (…)`, or `xs-rs 1.2.3 (…)` from a build before MONO-7, → `[1, 2, 3]`. The
/// C++ engine's `xs  version 1.2.3` is not one.
fn parse_version(text: &str) -> Option<[u64; 3]> {
    let rest = text.strip_prefix("xs ").or_else(|| text.strip_prefix("xs-rs "))?;
    version_components(rest.split(' ').next()?)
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
    Download(File, String),
}

impl Source {
    fn open(self) -> io::Result<File> {
        match self {
            Source::Release(path) | Source::Running(path) => File::open(path),
            Source::Download(file, _) => Ok(file),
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

/// An explicit mirror selects a signed download. The default install can also use a
/// trusted local artifact or the current same-platform binary.
fn find_binary(asset: &str, mirror: Option<Mirror>, verbose: bool) -> io::Result<Source> {
    let version = env!("CARGO_PKG_VERSION");
    if let Some(mirror) = mirror {
        let (file, url) = mirror.download(asset, version, verbose)?;
        return Ok(Source::Download(file, url));
    }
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
    match Mirror::default(version).download(asset, version, verbose) {
        Ok((path, url)) => Ok(Source::Download(path, url)),
        Err(error) if error.kind() != io::ErrorKind::InvalidData && same_platform && running.is_some() => {
            eprintln!("xs: {error}; installing this binary instead");
            Ok(Source::Running(running.unwrap()))
        }
        Err(error) => Err(error),
    }
}

fn fail(code: i32, message: String) -> io::Result<i32> {
    eprintln!("xs: {message}");
    Ok(code)
}

/// The retired C++ engine's `--version` line: `--install` replaces it (MONO-7).
fn is_cpp_engine(installed: &str) -> bool {
    installed.starts_with("xs  version ")
}

fn replacing_is_allowed(installed: &str, candidate: &str, force: bool) -> bool {
    force
        || installed.is_empty()
        || is_cpp_engine(installed)
        || match (parse_version(installed), version_components(candidate)) {
            (Some(current), Some(next)) => current <= next,
            _ => false,
        }
}

fn same_executable(before: &Metadata, now: &Metadata) -> bool {
    now.is_file()
        && (before.dev(), before.ino(), before.len(), before.mtime(), before.mtime_nsec())
            == (now.dev(), now.ino(), now.len(), now.mtime(), now.mtime_nsec())
}

fn staged_version(path: &Path) -> io::Result<Output> {
    let mut command = Command::new(path);
    command.arg("--version").stdin(Stdio::null());
    // A concurrent fork can briefly hold the closed write descriptor until
    // it execs and releases its close-on-exec descriptors.
    for _ in 0..40 {
        match command.output() {
            Err(error) if error.kind() == io::ErrorKind::ExecutableFileBusy => std::thread::sleep(Duration::from_millis(25)),
            result => return result,
        }
    }
    command.output()
}

fn replace_executable(path: &Path, original: &Metadata, mut candidate: File, version: &str) -> io::Result<()> {
    let directory = path.parent().ok_or_else(|| io::Error::other("the running binary has no parent directory"))?;
    let mut staged = tempfile::Builder::new().prefix(".xs-upgrade.").tempfile_in(directory)?;
    io::copy(&mut candidate, staged.as_file_mut())?;
    staged.as_file().set_permissions(fs::Permissions::from_mode(original.mode() & 0o777))?;
    staged.as_file().sync_all()?;
    let staged = staged.into_temp_path();

    let expected = version_components(version);
    let reported = staged_version(&staged)?;
    let observed = std::str::from_utf8(&reported.stdout).ok().and_then(|text| text.lines().next()).and_then(parse_version);
    if expected.is_none() || !reported.status.success() || observed != expected {
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("the verified asset does not run as xs {version}")));
    }

    // Serialize concurrent upgrades through the final check and atomic rename.
    let lock = File::open(directory)?;
    lock.lock()?;
    if !same_executable(original, &fs::symlink_metadata(path)?) {
        return Err(io::Error::other("the local executable changed during upgrade; retry"));
    }
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

pub fn upgrade(cli: &Cli) -> io::Result<i32> {
    let Some(asset) = own_asset() else {
        return fail(UNSUPPORTED, "this platform has no xs-rs release".into());
    };
    let executable = std::env::current_exe()?;
    let metadata = fs::symlink_metadata(&executable)?;
    if !metadata.is_file() {
        return fail(UNSUPPORTED, "the running executable is not a regular file".into());
    }
    let mirror = Mirror::configured(cli.insecure_mirror)?.unwrap_or_else(Mirror::latest);
    let release = mirror.signed_release(cli.verbose > 0)?;
    let current = env!("CARGO_PKG_VERSION");
    let version = release.version();
    if !replacing_is_allowed(&format!("xs {current}"), version, cli.options.force) {
        return fail(UNSUPPORTED, format!("refusing to downgrade xs {current} to {version}; use --force"));
    }
    if version_components(current) == version_components(version) && !cli.options.force {
        println!("xs {current} is already current");
        return Ok(0);
    }
    let (file, _) = release.asset(asset)?;
    replace_executable(&executable, &metadata, file, version)?;
    println!("Upgraded {} to xs {version}", executable.display());
    Ok(0)
}

/// `xs --install HOST`: probe the host, choose the release for it and install it at
/// `~/.local/bin/xs` atomically, refusing to replace a newer or unrecognised version
/// without `--force`. A failed or interrupted upload leaves the old binary in place.
pub fn install(cli: &Cli, host: &OsStr, force: bool) -> io::Result<i32> {
    let host_bytes = host.as_bytes();
    if host_bytes.is_empty() || host_bytes[0] == b'-' || host_bytes.iter().any(|&b| b == b'\n' || b == b'\r' || b == 0) {
        return fail(SYNTAX, "invalid install host".into());
    }
    let mirror = match Mirror::configured(cli.insecure_mirror) {
        Ok(mirror) => mirror,
        Err(error) => return fail(FILE_IO, error.to_string()),
    };
    // The version installed: `xs`, else `xs-rs` from before MONO-7.
    let probe = b"set -e; uname -s; uname -m; target=\"$HOME/.local/bin/xs\"; \
        if [ -e \"$target\" ] && [ ! -f \"$target\" ]; then echo 'xs: install target is not a regular file' >&2; exit 4; fi; \
        [ -e \"$target\" ] || target=\"$HOME/.local/bin/xs-rs\"; \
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
    let current = env!("CARGO_PKG_VERSION");
    let verbose = cli.verbose > 0;
    let check_latest = !installed.is_empty()
        && (mirror.is_some() || (Mirror::has_trusted_keys() && std::env::var_os("XSYNC_RELEASE_DIR").is_none()));
    let (source, version) = if check_latest {
        let mirror = mirror.unwrap_or_else(Mirror::latest);
        let release = mirror.signed_release(verbose)?;
        let version = release.version();
        if !replacing_is_allowed(installed, version, force) {
            return fail(UNSUPPORTED, format!("refusing to replace the remote's '{installed}' with {version}; use --force"));
        }
        if parse_version(installed) == version_components(version) && !force {
            println!("xs {version} is already current on {}", host.to_string_lossy());
            return Ok(0);
        }
        let (file, url) = release.asset(asset)?;
        (Source::Download(file, url), version.to_owned())
    } else {
        if !replacing_is_allowed(installed, current, force) {
            return fail(UNSUPPORTED, format!("refusing to replace the remote's '{installed}' with {current}; use --force"));
        }
        let explicit_mirror = mirror.is_some();
        let source = match find_binary(asset, mirror, verbose) {
            Ok(source) => source,
            Err(error) if explicit_mirror => {
                return fail(FILE_IO, format!("could not install {asset} from the release mirror: {error}"))
            }
            Err(error) => return fail(FILE_IO, format!("no {asset} binary to install: {error}; set XSYNC_RELEASE_DIR")),
        };
        (source, current.to_owned())
    };
    let source_description = source.describe();
    let file = source.open()?;
    // The remote checks the upload runs as this version and the target is still the one probed.
    let mut script = format!(
        "set -eu; umask 077; mkdir -p \"$HOME/.local/bin\"; target=\"$HOME/.local/bin/xs\"; \
         tmp=$(mktemp \"$HOME/.local/bin/.xs-install.XXXXXXXX\"); \
         trap 'rm -f \"$tmp\"' EXIT; trap 'exit 20' HUP INT TERM; \
         cat >\"$tmp\"; chmod 755 \"$tmp\"; \
         if ! new=$(\"$tmp\" --version 2>&1); then echo \"xs: the uploaded binary does not run on this host: $new\" >&2; exit 4; fi; \
         new=$(printf '%s\\n' \"$new\" | head -n 1); \
         case \"$new\" in 'xs {version} '*|'xs-rs {version} '*) ;; *) echo \"xs: the uploaded binary does not run on this host: $new\" >&2; exit 4;; esac; "
    )
    .into_bytes();
    script.extend_from_slice(
        b"was=\"$target\"; [ -e \"$was\" ] || was=\"$HOME/.local/bin/xs-rs\"; \
          current=''; if [ -x \"$was\" ]; then current=$(\"$was\" --version 2>/dev/null | head -n 1); fi; if [ \"$current\" != ",
    );
    script.extend_from_slice(&shell_quote(installed.as_bytes()));
    script.extend_from_slice(b" ]; then echo 'xs: the remote version changed during install; retry' >&2; exit 4; fi; ");
    script.extend_from_slice(
        b"if [ -e \"$target\" ] && [ ! -f \"$target\" ]; then echo 'xs: install target is not a regular file' >&2; exit 4; fi; \
          mv -f \"$tmp\" \"$target\"; trap - EXIT; \
          ln -sfn xs \"$HOME/.local/bin/xs-rs\"; printf '%s\\n' \"$new\"; \
          found=$(command -v xs-rs 2>/dev/null || true); \
          if [ -n \"$found\" ] && [ \"$found\" != \"$HOME/.local/bin/xs-rs\" ]; then printf 'shadowed by %s\\n' \"$found\"; fi",
    );
    let (code, output) = remote(cli, host_bytes, &script, Some(file))?;
    if code != 0 {
        return Ok(code);
    }
    let mut lines = output.lines();
    let new = lines.next().unwrap_or_default();
    println!("Installed {asset} ({source_description}) on {} at ~/.local/bin/xs: {new}", host.to_string_lossy());
    if let Some(other) = lines.next().and_then(|line| line.strip_prefix("shadowed by ")) {
        println!(
            "Note: {other} comes first on the remote PATH, so transfers run that one; remove it, or pass --rsync-path='~/.local/bin/xs'."
        );
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_platforms() {
        assert_eq!(parse_version("xs 0.1.0 (protocol 4, git abc)"), Some([0, 1, 0]));
        assert_eq!(parse_version("xs 10.2.33"), Some([10, 2, 33]));
        assert_eq!(parse_version("xs version 1.0.0"), None);
        assert_eq!(parse_version("xs 1.2"), None);
        assert_eq!(asset_for("Linux", "aarch64"), Some("xs-rs-linux-arm64"));
        assert_eq!(asset_for("Linux", "armv7l"), None);
        assert_eq!(asset_for("Darwin", "arm64"), Some("xs-rs-darwin-universal"));
    }

    #[test]
    fn upgrades_compare_numeric_versions_and_require_force_for_downgrades() {
        assert!(replacing_is_allowed("xs 1.9.0 (protocol 4)", "1.10.0", false));
        assert!(!replacing_is_allowed("xs 1.10.0", "1.9.0", false));
        assert!(replacing_is_allowed("xs 1.10.0", "1.9.0", true));
        assert!(!replacing_is_allowed("unrecognised binary", "1.9.0", false));
        assert_eq!(parse_version("xs-rs 0.1.0 (protocol 4, git abc)"), Some([0, 1, 0]));
        assert_eq!(parse_version("xs  version 0.1.0  protocol version 4"), None);
        assert!(replacing_is_allowed("xs  version 0.1.0  protocol version 4  git 2a7f19a07dc7", "0.1.0", false));
    }

    #[test]
    fn invalid_upgrade_and_changed_target_keep_the_executable_in_place() {
        let sandbox = tempfile::tempdir().unwrap();
        let target = sandbox.path().join("xs-rs");
        let asset = sandbox.path().join("asset");
        let bundle = |version| format!("#!/bin/sh\nprintf 'xs {version} (protocol 4)\\n'\n");
        let write_executable = |path: &Path, version| {
            fs::write(path, bundle(version)).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o751)).unwrap();
        };
        write_executable(&target, "0.1.0");
        write_executable(&asset, "0.2.0");
        let original = fs::symlink_metadata(&target).unwrap();
        assert!(replace_executable(&target, &original, File::open(&asset).unwrap(), "0.3.0").is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), bundle("0.1.0"));
        replace_executable(&target, &original, File::open(&asset).unwrap(), "0.2.0").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), bundle("0.2.0"));
        assert_eq!(fs::symlink_metadata(&target).unwrap().mode() & 0o777, 0o751);
        assert!(replace_executable(&target, &original, File::open(&asset).unwrap(), "0.2.0").is_err());
        assert_eq!(fs::read_dir(sandbox.path()).unwrap().count(), 2);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn version_check_waits_for_a_staged_executable_to_be_released() {
        let sandbox = tempfile::tempdir().unwrap();
        let asset = sandbox.path().join("staged");
        fs::write(&asset, "#!/bin/sh\nprintf 'xs 0.2.0 (protocol 4)\\n'\n").unwrap();
        fs::set_permissions(&asset, fs::Permissions::from_mode(0o700)).unwrap();
        let writer = fs::OpenOptions::new().write(true).open(&asset).unwrap();
        assert_eq!(Command::new(&asset).output().unwrap_err().kind(), io::ErrorKind::ExecutableFileBusy);
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(75));
            drop(writer);
        });
        let output = staged_version(&asset).unwrap();
        release.join().unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"xs 0.2.0 (protocol 4)\n");
    }

    #[test]
    fn quoting_survives_a_shell() {
        let text = b"it's a \"test\" $HOME `x`";
        let output = Command::new("sh")
            .arg("-c")
            .arg(OsStr::from_bytes(&[b"printf %s ", &shell_quote(text)[..]].concat()))
            .output()
            .unwrap();
        assert_eq!(output.stdout, text);
    }
}
