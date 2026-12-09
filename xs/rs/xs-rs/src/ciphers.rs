//! Choosing ssh's cipher by hardware (backlog-crypto K1).
//!
//! OpenSSH puts chacha20-poly1305 first, so the client's preference wins even when both
//! ends have AES instructions, where AES-GCM costs about a third of the CPU per byte
//! (docs/crypto.md §3: 16.2 against 5.6 GB/s on a Ryzen, 2.2 against 0.71 on a Pi 5). On a
//! machine without AES instructions (a Pi 4, a Pi Zero 2 W) the reverse holds, 4.6 times
//! over, so the choice has to know both ends.
//!
//! Each end says in HELLO whether it has AES instructions (`feature::AES_HARDWARE`): the
//! client advertises the bit when it has them, the server keeps it only when it has them
//! too, so the negotiated bit means "both". The client remembers the answer per host, and
//! from the next run puts AES-GCM first with `-c`, but only when the remote shell is ssh,
//! `-e` names no cipher, and `ssh -G` shows the user's config leaves the cipher list at
//! OpenSSH's default. The first run to a host, and every run to a host without AES, keep
//! ssh's own choice.

use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

use xs_wire::feature;

/// OpenSSH's default cipher list since 6.9 (`ssh -G` prints it when nothing overrides it).
const OPENSSH_DEFAULT: &str =
    "chacha20-poly1305@openssh.com,aes128-gcm@openssh.com,aes256-gcm@openssh.com,aes128-ctr,aes192-ctr,aes256-ctr";
/// The same ciphers with AES-GCM first, so any server that accepted the default still
/// finds one it supports.
const AES_FIRST: &str =
    "aes128-gcm@openssh.com,chacha20-poly1305@openssh.com,aes256-gcm@openssh.com,aes128-ctr,aes192-ctr,aes256-ctr";

/// Whether this machine has AES instructions.
pub fn local_has_aes() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("aes") && std::arch::is_x86_feature_detected!("pclmulqdq")
    }
    #[cfg(target_arch = "aarch64")]
    {
        std::arch::is_aarch64_feature_detected!("aes")
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        false
    }
}

/// `feature::AES_HARDWARE` when this machine has AES instructions, for HELLO.
pub fn feature_bit() -> u64 {
    if local_has_aes() { feature::AES_HARDWARE } else { 0 }
}

fn cache_file() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").filter(|dir| !dir.is_empty()).map(|home| PathBuf::from(home).join(".cache")))?;
    Some(base.join("xs-rs").join("ssh-aes"))
}

/// The cache's lines: `HOST yes` or `HOST no`.
fn parse(text: &[u8], host: &[u8]) -> Option<bool> {
    text.split(|&byte| byte == b'\n').find_map(|line| {
        let (name, value) = line.rsplit_once_byte(b' ')?;
        (name == host).then_some(value == b"yes")
    })
}

trait SplitByte {
    fn rsplit_once_byte(&self, byte: u8) -> Option<(&[u8], &[u8])>;
}

impl SplitByte for [u8] {
    fn rsplit_once_byte(&self, byte: u8) -> Option<(&[u8], &[u8])> {
        let at = self.iter().rposition(|&b| b == byte)?;
        Some((&self[..at], &self[at + 1..]))
    }
}

/// What the last run to `host` learned: both ends have AES instructions, or not.
pub fn remembered(host: &[u8]) -> Option<bool> {
    parse(&std::fs::read(cache_file()?).ok()?, host)
}

/// Record what this run to `host` negotiated, if it changed. Errors are ignored: the
/// cache only saves a choice, and is rebuilt by the next run.
pub fn remember(host: &[u8], both: bool) {
    if host.is_empty() || host.contains(&b'\n') || remembered(host) == Some(both) {
        return;
    }
    let Some(path) = cache_file() else { return };
    let mut text: Vec<u8> = std::fs::read(&path)
        .unwrap_or_default()
        .split(|&byte| byte == b'\n')
        .filter(|line| !line.is_empty() && line.rsplit_once_byte(b' ').is_some_and(|(name, _)| name != host))
        .flat_map(|line| line.iter().copied().chain(*b"\n"))
        .collect();
    text.extend_from_slice(host);
    text.extend_from_slice(if both { b" yes\n" } else { b" no\n" });
    let Some(dir) = path.parent() else { return };
    let _ = std::fs::create_dir_all(dir);
    let temp = dir.join(format!(".ssh-aes.{}", std::process::id()));
    let written = std::fs::File::create(&temp).and_then(|mut file| file.write_all(&text));
    if written.is_err() || std::fs::rename(&temp, &path).is_err() {
        let _ = std::fs::remove_file(&temp);
    }
}

/// Whether `-e`'s words already choose a cipher: `-c LIST`, `-cLIST`, or `-o Ciphers=…`.
fn names_cipher(words: &[OsString]) -> bool {
    words.iter().skip(1).any(|word| {
        let word = word.as_bytes();
        word.starts_with(b"-c") || word.to_ascii_lowercase().windows(7).any(|window| window == b"ciphers")
    })
}

/// Whether the remote shell is OpenSSH's client, the only one whose ciphers this chooses.
pub fn is_ssh(words: &[OsString]) -> bool {
    words.first().and_then(|program| std::path::Path::new(program).file_name()) == Some(OsStr::new("ssh"))
}

/// The arguments to add before the host: `-c AES_FIRST` when ssh carries the transfer,
/// both ends were seen to have AES instructions, and neither `-e` nor the user's ssh
/// config chooses a cipher. Otherwise none, and ssh chooses as it always has.
pub fn choose(words: &[OsString], host: &[u8], config: Option<&[u8]>) -> Vec<OsString> {
    if !is_ssh(words) || names_cipher(words) || !local_has_aes() || remembered(host) != Some(true) {
        return Vec::new();
    }
    // The user's ~/.ssh/config (and -e's options) as ssh resolves them for this host.
    let default =
        config.and_then(|config| crate::transport::config_value(config, b"ciphers")) == Some(OPENSSH_DEFAULT.as_bytes());
    if !default {
        return Vec::new();
    }
    vec![OsString::from("-c"), OsString::from(AES_FIRST)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(text: &str) -> Vec<OsString> {
        text.split(' ').map(OsString::from).collect()
    }

    #[test]
    fn the_aes_list_holds_the_same_ciphers_as_the_default() {
        let mut default: Vec<_> = OPENSSH_DEFAULT.split(',').collect();
        let mut first: Vec<_> = AES_FIRST.split(',').collect();
        assert_eq!(first[0], "aes128-gcm@openssh.com");
        default.sort_unstable();
        first.sort_unstable();
        assert_eq!(default, first);
    }

    #[test]
    fn a_cipher_named_in_e_is_left_alone() {
        assert!(names_cipher(&words("ssh -c chacha20-poly1305@openssh.com")));
        assert!(names_cipher(&words("ssh -caes128-ctr")));
        assert!(names_cipher(&words("ssh -o Ciphers=aes256-gcm@openssh.com")));
        assert!(names_cipher(&words("ssh -oCiphers=+aes128-cbc")));
        assert!(!names_cipher(&words("ssh -p 2222 -i key")));
        assert!(choose(&words("ssh -c aes128-ctr"), b"host", None).is_empty());
    }

    #[test]
    fn only_ssh_gets_a_cipher() {
        assert!(choose(&words("/usr/local/bin/fakessh.sh"), b"host", None).is_empty());
        assert!(choose(&words("rsh"), b"host", None).is_empty());
    }

    #[test]
    fn the_cache_keeps_one_line_per_host() {
        let dir = std::env::temp_dir().join(format!("xs-rs-ciphers-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // SAFETY: tests in this module are the only readers of XDG_CACHE_HOME.
        unsafe { std::env::set_var("XDG_CACHE_HOME", &dir) };
        assert_eq!(remembered(b"neo.local"), None);
        remember(b"neo.local", true);
        remember(b"sanjee@orion.local", false);
        remember(b"neo.local", false);
        remember(b"neo.local", true);
        assert_eq!(remembered(b"neo.local"), Some(true));
        assert_eq!(remembered(b"sanjee@orion.local"), Some(false));
        assert_eq!(remembered(b"orion.local"), None);
        let text = std::fs::read_to_string(dir.join("xs-rs/ssh-aes")).unwrap();
        assert_eq!(text.lines().count(), 2, "{text}");
        unsafe { std::env::remove_var("XDG_CACHE_HOME") };
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
