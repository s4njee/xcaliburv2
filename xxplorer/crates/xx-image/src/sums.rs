//! Checksums (plan-imager.md §3.4): the SHA-256 of a downloaded image, and the expected one
//! from a sums file next to it.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use sha2::{Digest, Sha256};

/// Sums files a distribution puts next to its images, checked in this order. `{}` is the
/// image's file name.
const SIDECARS: &[&str] = &[
    "{}.sha256",
    "{}.sha256sum",
    "{}.sha256.txt",
    "SHA256SUMS",
    "SHA256SUMS.txt",
    "sha256sum.txt",
    "sha256sums.txt",
];

/// Where an expected checksum came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Expected {
    pub file: PathBuf,
    /// Lower-case hex.
    pub sha256: String,
}

/// The expected SHA-256 of `image` from a sums file in its folder, if one names it.
pub fn find(image: &Path) -> Option<Expected> {
    let dir = image.parent()?;
    let name = image.file_name()?.to_str()?;
    let mut candidates: Vec<PathBuf> = SIDECARS
        .iter()
        .map(|pattern| dir.join(pattern.replace("{}", name)))
        .collect();
    // Fedora: Fedora-Workstation-43-1.6-x86_64-CHECKSUM, one per release.
    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut fedora: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with("-CHECKSUM") || n == "CHECKSUM")
            })
            .collect();
        fedora.sort();
        candidates.extend(fedora);
    }
    candidates.into_iter().find_map(|file| {
        // Sums files are small; anything big isn't one.
        if std::fs::metadata(&file).ok()?.len() > 1 << 20 {
            return None;
        }
        let text = std::fs::read_to_string(&file).ok()?;
        let sha256 = parse(&text, name)?;
        Some(Expected { file, sha256 })
    })
}

/// The SHA-256 a sums file gives for `name`, in any common shape:
/// GNU (`HEX  name`, `HEX *name`), BSD/Fedora (`SHA256 (name) = HEX`), or a bare hash (a
/// `.sha256` file for one image). PGP armour lines are skipped.
pub fn parse(text: &str, name: &str) -> Option<String> {
    let is_hex = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let lines = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("-----"))
        .filter(|l| !l.starts_with("Hash:"));
    let mut only: Option<String> = None;
    let mut count = 0;
    for line in lines {
        count += 1;
        if let Some(rest) = line.strip_prefix("SHA256 (")
            && let Some((file, hash)) = rest.split_once(") = ")
        {
            if file == name && is_hex(hash.trim()) {
                return Some(hash.trim().to_ascii_lowercase());
            }
            continue;
        }
        let mut parts = line.splitn(2, char::is_whitespace);
        let hash = parts.next().unwrap_or("");
        let file = parts.next().map(|f| f.trim_start().trim_start_matches('*'));
        match file {
            Some(file) if is_hex(hash) => {
                let file = file.trim_start_matches("./");
                if file == name {
                    return Some(hash.to_ascii_lowercase());
                }
            }
            None if is_hex(hash) => only = Some(hash.to_ascii_lowercase()),
            _ => {}
        }
    }
    // A bare hash only counts when it's the file's whole content.
    only.filter(|_| count == 1)
}

/// The SHA-256 of a file, reporting bytes read now and then; `None` when cancelled.
pub fn sha256_file(
    path: &Path,
    cancel: &AtomicBool,
    progress: &dyn Fn(u64),
) -> io::Result<Option<String>> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 4 << 20];
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&buf[..n]);
        done += n as u64;
        progress(done);
    }
    Ok(Some(hex(&hasher.finalize())))
}

/// Lower-case hex.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A SHA-256 typed or pasted by the user, cleaned (spaces and case); `None` if it isn't one.
pub fn clean_typed(text: &str) -> Option<String> {
    let cleaned: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    let cleaned = cleaned
        .strip_prefix("sha256:")
        .unwrap_or(&cleaned)
        .to_owned();
    (cleaned.len() == 64 && cleaned.bytes().all(|b| b.is_ascii_hexdigit())).then_some(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "a3f19c620b7e00000000000000000000000000000000000000000000041d29c02";
    const B: &str = "b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0";

    #[test]
    fn gnu_bsd_fedora_and_bare_shapes() {
        let a = &A[..64];
        let gnu = format!("{B}  other.iso\n{a}  debian-13.2.0-amd64-netinst.iso\n");
        assert_eq!(
            parse(&gnu, "debian-13.2.0-amd64-netinst.iso").as_deref(),
            Some(a)
        );
        let binary = format!("{a} *ubuntu.iso\n");
        assert_eq!(parse(&binary, "ubuntu.iso").as_deref(), Some(a));
        let fedora = format!(
            "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\n# Fedora-43.iso: 2.4 GB\nSHA256 (Fedora-43.iso) = {}\n-----BEGIN PGP SIGNATURE-----\nxyz\n-----END PGP SIGNATURE-----\n",
            a.to_ascii_uppercase()
        );
        assert_eq!(parse(&fedora, "Fedora-43.iso").as_deref(), Some(a));
        assert_eq!(
            parse(&format!("{a}\n"), "anything.iso").as_deref(),
            Some(a),
            "a bare .sha256"
        );
        assert_eq!(parse(&gnu, "missing.iso"), None);
        assert_eq!(
            parse(&format!("{a}\n{B}\n"), "x.iso"),
            None,
            "two bare hashes: ambiguous"
        );
    }

    #[test]
    fn finds_the_sidecar_next_to_the_image() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("debian.iso");
        std::fs::write(&image, b"iso").unwrap();
        assert_eq!(find(&image), None);
        std::fs::write(dir.path().join("SHA256SUMS"), format!("{B}  other.iso\n")).unwrap();
        assert_eq!(find(&image), None, "a sums file that doesn't name it");
        let a = &A[..64];
        std::fs::write(
            dir.path().join("debian.iso.sha256"),
            format!("{a}  debian.iso\n"),
        )
        .unwrap();
        let found = find(&image).unwrap();
        assert_eq!(found.sha256, a);
        assert!(found.file.ends_with("debian.iso.sha256"));
    }

    #[test]
    fn hashes_files_and_cleans_typed_sums() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x");
        std::fs::write(&path, b"abc").unwrap();
        let cancel = AtomicBool::new(false);
        assert_eq!(
            sha256_file(&path, &cancel, &|_| {}).unwrap().as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(sha256_file(&path, &cancel, &|_| {}).unwrap(), None);
        let typed = " BA7816BF 8F01CFEA 414140DE 5DAE2223 B00361A3 96177A9C B410FF61 F20015AD ";
        assert_eq!(
            clean_typed(typed).as_deref(),
            Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );
        assert_eq!(clean_typed("sha256:abc"), None);
    }
}
