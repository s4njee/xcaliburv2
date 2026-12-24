//! Extract an archive only if it has the digest that the user was told (backlog DD5.1), or a
//! signature by the right key (DD5.2).
//!
//! The digest is worked out while the archive is extracted out of sight, and compared before
//! anything appears in the destination. Where extraction has nowhere to hide, the comparison comes
//! first.

use crate::diagnostics::{self, Diagnostic, Result};
use crate::signing;
use clap::Args;
use sha2::{Digest as _, Sha256, Sha512};
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;
use xc_core::error::Context;
use xc_core::job::BeforePublish;
use xc_core::{Error, ErrorKind};

const BUFFER: usize = 1 << 20;
/// More than any signature.
const LARGEST_SIGNATURE: u64 = 1 << 20;
/// Far more than the sums of any release.
const LARGEST_SUMS: u64 = 16 << 20;

#[derive(Args)]
pub struct Options {
    /// Extract only if the archive has this digest: sha256:HEX, sha512:HEX or blake3:HEX.
    #[arg(long, value_name = "DIGEST")]
    expect: Option<Expected>,
    /// Extract only if the archive matches its line in this file, such as SHA256SUMS.
    #[arg(long, value_name = "FILE")]
    sums: Option<PathBuf>,
    /// Extract only if this signature of the archive is good: a .minisig, or the .manifest.sig of xc.
    #[arg(long, value_name = "FILE")]
    sig: Option<PathBuf>,
    /// Who must have signed: a trusted signer, a public key file or a minisign public key.
    ///
    /// Without it, any signer that `xc key trust` pinned will do.
    #[arg(long, value_name = "KEY", requires = "sig")]
    by: Option<PathBuf>,
}

/// A digest that the archive must have.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Expected {
    Sha256([u8; 32]),
    Sha512([u8; 64]),
    Blake3([u8; 32]),
    /// From a line that does not say which. Matching either proves as much.
    Sha256OrBlake3([u8; 32]),
}

fn from_hex<const N: usize>(hex: &[u8]) -> Option<[u8; N]> {
    if hex.len() != 2 * N {
        return None;
    }
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let mut bytes = [0; N];
    for (byte, pair) in bytes.iter_mut().zip(hex.as_chunks::<2>().0) {
        *byte = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
    }
    Some(bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl Expected {
    fn named(algorithm: &[u8], hex: &[u8]) -> Option<Self> {
        match algorithm.to_ascii_lowercase().as_slice() {
            b"sha256" => from_hex(hex).map(Self::Sha256),
            b"sha512" => from_hex(hex).map(Self::Sha512),
            b"blake3" => from_hex(hex).map(Self::Blake3),
            _ => None,
        }
    }

    fn unnamed(hex: &[u8]) -> Option<Self> {
        from_hex(hex)
            .map(Self::Sha256OrBlake3)
            .or_else(|| from_hex(hex).map(Self::Sha512))
    }
}

impl FromStr for Expected {
    type Err = String;

    fn from_str(value: &str) -> std::result::Result<Self, String> {
        let Some((algorithm, digest)) = value.split_once(':') else {
            return Err("start with the kind of digest, as in sha256:9f2c…".to_owned());
        };
        let digits = match algorithm.to_ascii_lowercase().as_str() {
            "sha256" | "blake3" => 64,
            "sha512" => 128,
            _ => return Err("use sha256, sha512 or blake3".to_owned()),
        };
        Self::named(algorithm.as_bytes(), digest.as_bytes())
            .ok_or_else(|| format!("{algorithm} needs {digits} hexadecimal digits"))
    }
}

/// What the archive turned out to have.
#[derive(Clone)]
struct Digests {
    sha256: Option<[u8; 32]>,
    sha512: Option<[u8; 64]>,
    blake3: Option<[u8; 32]>,
    /// What is wrong with the signature.
    signature: Option<String>,
}

impl Digests {
    fn check(&self, expected: &[Expected]) -> xc_core::Result<()> {
        for expected in expected {
            let (matches, wanted, found) = match expected {
                Expected::Sha256(digest) => (
                    self.sha256.as_ref() == Some(digest),
                    format!("sha256:{}", hex(digest)),
                    self.sha256.map(|digest| format!("sha256:{}", hex(&digest))),
                ),
                Expected::Sha512(digest) => (
                    self.sha512.as_ref() == Some(digest),
                    format!("sha512:{}", hex(digest)),
                    self.sha512.map(|digest| format!("sha512:{}", hex(&digest))),
                ),
                Expected::Blake3(digest) => (
                    self.blake3.as_ref() == Some(digest),
                    format!("blake3:{}", hex(digest)),
                    self.blake3.map(|digest| format!("blake3:{}", hex(&digest))),
                ),
                Expected::Sha256OrBlake3(digest) => (
                    [self.sha256, self.blake3].contains(&Some(*digest)),
                    hex(digest),
                    self.sha256.map(|digest| format!("sha256:{}", hex(&digest))),
                ),
            };
            if !matches {
                return Err(Error::corrupt(format!(
                    "the archive is not the expected one: expected {wanted}, found {}",
                    found.unwrap_or_default()
                )));
            }
        }
        match &self.signature {
            Some(problem) => Err(BadSignature(problem.clone()).into()),
            None => Ok(()),
        }
    }
}

/// The signature given with `--sig` is missing, or is not one of this archive by the right key.
#[derive(Debug)]
pub struct BadSignature(String);

impl fmt::Display for BadSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BadSignature {}

impl From<BadSignature> for Error {
    fn from(error: BadSignature) -> Self {
        io::Error::new(io::ErrorKind::InvalidData, error).into()
    }
}

/// A minisign signature of the whole archive, and the key that must have made it.
struct Signature {
    key: minisign::PublicKey,
    signature: minisign::SignatureBox,
}

/// Hands on what is read from `input`, and hashes it.
struct Tap<R, W> {
    input: R,
    output: Option<W>,
    hashers: Hashers,
    failed: Option<io::Error>,
}

impl<R: Read, W: Write> Read for Tap<R, W> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut pass = || {
            let n = loop {
                match self.input.read(buffer) {
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    result => break result?,
                }
            };
            self.hashers.update(&buffer[..n]);
            if let Some(output) = &mut self.output {
                output.write_all(&buffer[..n])?;
            }
            Ok(n)
        };
        pass().map_err(|error: io::Error| {
            let copy = io::Error::from(error.kind());
            self.failed.get_or_insert(error);
            copy
        })
    }
}

impl<R, W> Seek for Tap<R, W> {
    /// minisign goes back only to print what it verified, which it is not asked to.
    fn seek(&mut self, _: io::SeekFrom) -> io::Result<u64> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// Works out only the digests that are asked for.
struct Hashers {
    sha256: Option<Sha256>,
    sha512: Option<Sha512>,
    blake3: Option<Box<blake3::Hasher>>,
}

impl Hashers {
    fn new(expected: &[Expected]) -> Self {
        let any = |wanted: fn(&Expected) -> bool| expected.iter().any(wanted);
        Self {
            sha256: any(|e| matches!(e, Expected::Sha256(_) | Expected::Sha256OrBlake3(_)))
                .then(Sha256::new),
            sha512: any(|e| matches!(e, Expected::Sha512(_))).then(Sha512::new),
            blake3: any(|e| matches!(e, Expected::Blake3(_) | Expected::Sha256OrBlake3(_)))
                .then(Box::default),
        }
    }

    fn update(&mut self, bytes: &[u8]) {
        if let Some(hasher) = &mut self.sha256 {
            hasher.update(bytes);
        }
        if let Some(hasher) = &mut self.sha512 {
            hasher.update(bytes);
        }
        if let Some(hasher) = &mut self.blake3 {
            hasher.update(bytes);
        }
    }

    /// Hash all of `input`, handing it on to `output` if there is one.
    fn run(
        self,
        signature: Option<&Signature>,
        input: impl Read,
        output: Option<impl Write>,
    ) -> io::Result<Digests> {
        let mut tap = Tap {
            input,
            output,
            hashers: self,
            failed: None,
        };
        let mut problem = None;
        if let Some(Signature { key, signature }) = signature {
            // Reads to the end before it decides.
            if let Err(error) = minisign::verify(key, signature, &mut tap, true, false, false) {
                problem = Some(format!("the signature is not good: {error}"));
            }
        } else {
            let mut buffer = vec![0; BUFFER];
            while tap.read(&mut buffer)? != 0 {}
        }
        if let Some(error) = tap.failed {
            return Err(error);
        }
        let hashers = tap.hashers;
        Ok(Digests {
            sha256: hashers.sha256.map(|hasher| hasher.finalize().into()),
            sha512: hashers.sha512.map(|hasher| hasher.finalize().into()),
            blake3: hashers.blake3.map(|hasher| hasher.finalize().into()),
            signature: problem,
        })
    }
}

/// The digests of the archive called `name` in a file made by `sha256sum`, `sha512sum`, `b3sum`,
/// or one of them with `--tag`. Lines with other digests are passed over.
fn find(sums: &[u8], name: &[u8]) -> xc_core::Result<Vec<Expected>> {
    let lines = || {
        sums.split(|&byte| byte == b'\n')
            .map(<[u8]>::trim_ascii_end)
            .filter(|line| !line.is_empty())
    };
    let mut exact = Vec::new();
    // The same file name in some folder.
    let mut elsewhere: Vec<(Vec<u8>, Expected)> = Vec::new();
    let mut other_kind = false;
    for line in lines() {
        let Some((path, digest)) = parse(line) else {
            continue;
        };
        let path = path.strip_prefix(b"./").unwrap_or(&path);
        if path != name && path.rsplit(|&byte| byte == b'/').next() != Some(name) {
            continue;
        }
        match digest {
            None => other_kind = true,
            Some(digest) if path == name => exact.push(digest),
            Some(digest) => elsewhere.push((path.to_vec(), digest)),
        }
    }
    if !exact.is_empty() {
        return Ok(exact);
    }
    let shown = String::from_utf8_lossy(name);
    if let Some((first, _)) = elsewhere.first() {
        if elsewhere.iter().any(|(path, _)| path != first) {
            return Err(Error::invalid_request(format!(
                "several folders have a {shown} there; give the digest with --expect"
            )));
        }
        return Ok(elsewhere.into_iter().map(|(_, digest)| digest).collect());
    }
    // One digest and nothing else, as many a .sha256 file has.
    let mut all = lines();
    if let (Some(line), None) = (all.next(), all.next())
        && let Some(digest) = Expected::unnamed(line)
    {
        return Ok(vec![digest]);
    }
    if other_kind {
        return Err(Error::invalid_request(format!(
            "{shown} has no SHA-256, SHA-512 or BLAKE3 digest there"
        )));
    }
    let missing = NoLine(shown.into_owned());
    Err(io::Error::new(io::ErrorKind::NotFound, missing).into())
}

/// A sums file that says nothing about the archive.
#[derive(Debug)]
pub struct NoLine(String);

impl fmt::Display for NoLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no line for {}", self.0)
    }
}

impl std::error::Error for NoLine {}

/// The path of one line, and its digest if that is of a kind that is known here.
fn parse(line: &[u8]) -> Option<(Vec<u8>, Option<Expected>)> {
    let (line, escaped) = match line.strip_prefix(b"\\") {
        Some(line) => (line, true),
        None => (line, false),
    };
    let digits = line.iter().take_while(|b| b.is_ascii_hexdigit()).count();
    let (path, digest) = if digits >= 32
        && let Some(path) = line[digits..]
            .strip_prefix(b"  ")
            .or_else(|| line[digits..].strip_prefix(b" *"))
    {
        (path, Expected::unnamed(&line[..digits]))
    } else {
        // ALGORITHM (path) = digest
        let open = line.windows(2).position(|pair| pair == b" (")?;
        let close = line.windows(4).rposition(|part| part == b") = ")?;
        let path = line.get(open + 2..close)?;
        (path, Expected::named(&line[..open], &line[close + 4..]))
    };
    let path = if escaped {
        unescape(path)?
    } else {
        path.to_vec()
    };
    Some((path, digest))
}

fn unescape(path: &[u8]) -> Option<Vec<u8>> {
    let mut output = Vec::with_capacity(path.len());
    let mut input = path.iter();
    while let Some(&byte) = input.next() {
        output.push(match byte {
            b'\\' => match input.next()? {
                b'\\' => b'\\',
                b'n' => b'\n',
                b'r' => b'\r',
                _ => return None,
            },
            byte => byte,
        });
    }
    Some(output)
}

type Outcome = std::result::Result<Digests, Arc<io::Error>>;

struct Work {
    result: mpsc::Receiver<io::Result<Digests>>,
    finished: Option<Outcome>,
}

/// Compares the digest of an archive that is being extracted.
pub struct Check {
    expected: Vec<Expected>,
    work: Mutex<Work>,
    source: Source,
}

enum Source {
    /// The file as it was before.
    File(PathBuf, Metadata),
    /// All of it was read, and matched.
    Spooled,
    /// Standard input, handed on through a pipe.
    Pipe,
}

impl Check {
    /// For an archive that was compared before.
    fn done(archive: PathBuf, before: Metadata) -> Self {
        let digests = Digests {
            sha256: None,
            sha512: None,
            blake3: None,
            signature: None,
        };
        Self {
            expected: Vec::new(),
            work: Mutex::new(Work {
                result: mpsc::channel().1,
                finished: Some(Ok(digests)),
            }),
            source: Source::File(archive, before),
        }
    }

    /// Wait for the digest, and compare it.
    fn finish(&self) -> xc_core::Result<()> {
        if let Source::Pipe = self.source {
            // What follows the archive's own end counts too.
            io::copy(&mut xc_core::cancel::stdin()?, &mut io::sink())?;
        }
        let mut work = self.work.lock().unwrap_or_else(PoisonError::into_inner);
        while work.finished.is_none() {
            match work.result.recv_timeout(Duration::from_millis(50)) {
                Ok(result) => work.finished = Some(result.map_err(Arc::new)),
                Err(RecvTimeoutError::Timeout) => xc_core::check_interrupt()?,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("computing the archive's digest failed").into());
                }
            }
        }
        match work.finished.as_ref().expect("just waited for it") {
            Ok(digests) => digests.check(&self.expected)?,
            Err(error) => {
                let copy = io::Error::new(error.kind(), error.clone());
                return Err(Error::from(copy).context("reading the archive for its digest"));
            }
        }
        if let Source::File(path, before) = &self.source
            && !xc_core::entry::unchanged_file(before, &fs::metadata(path)?)
        {
            return Err(Error::source_changed(
                "the archive changed while its digest was computed",
            ));
        }
        Ok(())
    }

    /// Called by the engine, before anything is written where it can be seen.
    fn before_publish(&self, out_of_sight: bool) -> xc_core::Result<()> {
        if !out_of_sight && matches!(self.source, Source::Pipe) {
            return Err(Error::invalid_request(
                "the destination can't hold files back until the digest is known; save the archive first, or extract to an empty folder",
            ));
        }
        self.finish()
    }

    pub fn hook(self: &Arc<Self>) -> BeforePublish {
        let check = self.clone();
        Arc::new(move |out_of_sight| check.before_publish(out_of_sight))
    }

    /// What to report when extraction failed: that this is another archive, if it is.
    pub fn explain(&self, archive: &Path, error: Diagnostic) -> Diagnostic {
        let telling = matches!(
            error.error.kind(),
            ErrorKind::NotAnArchive
                | ErrorKind::UnsupportedFormat
                | ErrorKind::UnsupportedMethod { .. }
                | ErrorKind::Corrupt { .. }
                | ErrorKind::Truncated
                | ErrorKind::LimitExceeded { .. }
                | ErrorKind::UnsafePath { .. }
        );
        if telling && let Err(mismatch) = self.finish() {
            let mut diagnostic = report(archive, mismatch);
            diagnostic.undone = error.undone;
            return diagnostic;
        }
        error
    }

    /// Nothing may succeed without the comparison.
    pub fn conclude(&self, archive: &Path) -> Result<()> {
        self.finish().map_err(|error| report(archive, error))
    }
}

fn report(archive: &Path, error: Error) -> Diagnostic {
    if error.is::<BadSignature>() {
        Diagnostic::with_hint(
            error.context(crate::input_name(archive)),
            "Nothing was extracted. Get the archive and its signature again, and check whose key it is.",
        )
    } else if matches!(error.kind(), ErrorKind::Corrupt { .. }) {
        Diagnostic::with_hint(
            error.context(crate::input_name(archive)),
            "Nothing was extracted. Download the archive again, and check where the digest comes from.",
        )
    } else {
        diagnostics::archive_error(archive, error)
    }
}

impl fmt::Debug for Check {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Check")
            .field("expected", &self.expected)
            .finish_non_exhaustive()
    }
}

/// What a signature covers.
enum Signed {
    Archive(Signature),
    /// xc signs the manifest. This is the archive that matches it.
    Manifest(Metadata),
}

fn read_signature(path: &Path, archive: &Path, by: Option<&Path>) -> xc_core::Result<Signed> {
    let shown = path.display().to_string();
    let bytes = match File::open(path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(LARGEST_SIGNATURE).read_to_end(&mut bytes)?;
            bytes
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(BadSignature(format!("the signature {shown} is missing")).into());
        }
        Err(error) => return Err(Error::io(error, "opening", path)),
    };
    let name = archive.file_name().filter(|_| *archive != *Path::new("-"));
    if signing::is_manifest_signature(&bytes) {
        let manifest = (path.extension().is_some_and(|extension| extension == "sig"))
            .then(|| path.with_extension(""))
            .ok_or_else(|| Error::invalid_request(format!("{shown} must end in .manifest.sig")))?;
        if !archive.is_file() {
            return Err(Error::invalid_request(
                "a signed manifest needs the archive in a file; save it first",
            ));
        }
        let sidecar = File::open(&manifest)
            .map_err(|error| Error::io(error, "opening manifest", &manifest))?;
        let mut file = File::open(archive)?;
        let before = file.metadata()?;
        let authenticated =
            signing::authenticated_manifest(&manifest, Some(sidecar), Some(&mut file), name, by)?;
        let progress = xc_core::progress::Progress::default();
        let matches = xc_core::manifest::verify(&mut file, authenticated.file, false, &progress)?
            .is_some_and(|report| report.matches());
        if !matches {
            return Err(BadSignature(format!(
                "the archive is not the one that {shown} was made for"
            ))
            .into());
        }
        return Ok(Signed::Manifest(before));
    }
    let signature = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| minisign::SignatureBox::from_string(text).ok())
        .ok_or_else(|| BadSignature(format!("{shown} is not a signature by minisign or xc")))?;
    if !signature.is_prehashed() {
        return Err(BadSignature(format!(
            "{shown} is of an old kind that is not supported; check it with minisign -V"
        ))
        .into());
    }
    if signature
        .trusted_comment()
        .is_ok_and(|comment| comment.starts_with("xc manifest v"))
    {
        return Err(Error::invalid_request(format!(
            "{shown} signs the manifest and not the archive; use the .manifest.sig file next to it"
        )));
    }
    let key = signing::minisign_key(&signature, name, by)?;
    Ok(Signed::Archive(Signature { key, signature }))
}

/// How the archive will be extracted.
pub struct Plan<'a> {
    /// Nothing is written in the destination before the engine says so.
    pub held_back: bool,
    pub destination: Option<&'a Path>,
}

fn start(
    (expected, signature): (Vec<Expected>, Option<Signature>),
    source: Source,
    input: impl Read + Send + 'static,
    output: Option<File>,
) -> io::Result<Check> {
    let hashers = Hashers::new(&expected);
    let (sender, result) = mpsc::channel();
    thread::Builder::new()
        .name("xc-digest".to_owned())
        .spawn(move || {
            let _ = sender.send(hashers.run(signature.as_ref(), input, output));
        })?;
    Ok(Check {
        expected,
        work: Mutex::new(Work {
            result,
            finished: None,
        }),
        source,
    })
}

impl Options {
    /// Begin to check `archive`. It becomes `-` when it is a pipe, which can be read only once and
    /// so is taken over as standard input.
    pub fn begin(self, archive: &mut PathBuf, plan: &Plan<'_>) -> Result<Option<Arc<Check>>> {
        let mut expected = Vec::from_iter(self.expect);
        if let Some(path) = &self.sums {
            let shown = path.display().to_string();
            let mut sums = Vec::new();
            File::open(path)
                .and_then(|file| file.take(LARGEST_SUMS + 1).read_to_end(&mut sums))
                .with_context(|| format!("reading {shown}"))?;
            if sums.len() as u64 > LARGEST_SUMS {
                return Err(Error::invalid_request(format!("{shown} is too large")).into());
            }
            let Some(name) = archive.file_name().filter(|_| *archive != Path::new("-")) else {
                return Err(Error::invalid_request(
                    "--sums needs the archive's name; use --expect for standard input",
                )
                .into());
            };
            expected.extend(find(&sums, name.as_bytes()).context(shown.clone())?);
        }
        let mut signature = None;
        if let Some(path) = &self.sig {
            let bad = |error: Error| match error.kind() {
                ErrorKind::Corrupt { .. } | ErrorKind::Truncated => {
                    BadSignature(error.to_string()).into()
                }
                _ => error,
            };
            match read_signature(path, archive, self.by.as_deref())
                .map_err(bad)
                .map_err(|error| report(archive, error))?
            {
                Signed::Archive(found) => signature = Some(found),
                // Its manifest has the digests, and was just compared with the archive.
                Signed::Manifest(before) if expected.is_empty() => {
                    return Ok(Some(Arc::new(Check::done(archive.clone(), before))));
                }
                Signed::Manifest(_) => {}
            }
        }
        if expected.is_empty() && signature.is_none() {
            return Ok(None);
        }
        let wanted = (expected, signature);
        let named = *archive != Path::new("-");
        let file = if named {
            File::open(&archive).with_context(|| format!("opening {}", archive.display()))?
        } else {
            File::from(rustix::io::dup(io::stdin()).map_err(io::Error::from)?)
        };
        let before = file.metadata()?;
        if before.is_dir() {
            return Err(Error::invalid_request(format!(
                "{} is a folder, not an archive",
                archive.display()
            ))
            .into());
        }
        if named && before.is_file() {
            let source = Source::File(archive.clone(), before);
            let check = start(wanted, source, file, None)?;
            if !plan.held_back {
                check.conclude(archive)?;
            }
            return Ok(Some(Arc::new(check)));
        }
        let hidden = plan.held_back && plan.destination.is_some_and(is_empty);
        let (input, check) = if hidden {
            let (input, output) = io::pipe()?;
            let output = File::from(std::os::fd::OwnedFd::from(output));
            let check = start(wanted, Source::Pipe, file, Some(output))?;
            (File::from(std::os::fd::OwnedFd::from(input)), check)
        } else {
            let mut spool =
                tempfile::tempfile().context("creating a temporary copy of the archive stream")?;
            let copy = spool.try_clone()?;
            let check = start(wanted, Source::Spooled, file, Some(copy))?;
            check.conclude(archive)?;
            spool.rewind()?;
            (spool, check)
        };
        rustix::stdio::dup2_stdin(&input).map_err(io::Error::from)?;
        *archive = PathBuf::from("-");
        Ok(Some(Arc::new(check)))
    }
}

fn is_empty(directory: &Path) -> bool {
    match fs::read_dir(directory) {
        Ok(mut entries) => entries.next().is_none(),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";

    fn a() -> Expected {
        Expected::Sha256OrBlake3([0xaa; 32])
    }

    #[test]
    fn sums_files_of_every_kind_are_read() {
        let find = |sums: &str, name: &str| find(sums.as_bytes(), name.as_bytes());
        let one = |sums: &str| find(sums, "x.tgz").unwrap();
        assert_eq!(one(&format!("{B}  y\n{A}  x.tgz\n")), [a()]);
        assert_eq!(one(&format!("{A} *x.tgz\r\n")), [a()]);
        assert_eq!(one(&format!("{A}  ./x.tgz")), [a()]);
        assert_eq!(one(&format!("{A}  dist/x.tgz\n{B}  x.tgz.sig\n")), [a()]);
        assert_eq!(one(&format!("{A}\n")), [a()]);
        assert_eq!(
            one(&format!("BLAKE3 (x.tgz) = {A}\nSHA256 (x.tgz) = {B}\n")),
            [Expected::Blake3([0xaa; 32]), Expected::Sha256([0xbb; 32])]
        );
        assert_eq!(
            one(&format!("{A}{A}  x.tgz\n")),
            [Expected::Sha512([0xaa; 64])]
        );
        // Around it: a signature's text, comments, and a digest of an old kind.
        let signed = format!(
            "-----BEGIN PGP SIGNED MESSAGE-----\n\n# sums\n{}  x.tgz\n{A}  x.tgz\n",
            &A[..32]
        );
        assert_eq!(one(&signed), [a()]);
        assert_eq!(
            find(&format!("\\{A}  a\\\\b\\nc\n"), "a\\b\nc").unwrap(),
            [a()]
        );
        // The file's own name counts first.
        assert_eq!(one(&format!("{B}  old/x.tgz\n{A}  x.tgz\n")), [a()]);

        let fails = |sums: &str| find(sums, "x.tgz").unwrap_err().to_string();
        assert!(fails(&format!("{A}  y\n")).contains("no line for x.tgz"));
        assert!(fails(&format!("{A}  1/x.tgz\n{B}  2/x.tgz\n")).contains("several folders"));
        assert!(fails(&format!("{}  x.tgz\n", &A[..40])).contains("no SHA-256"));
        assert!(fails("").contains("no line"));
        assert!(fails(&format!("{A}\n{B}\n")).contains("no line"));
        assert!(fails(&format!("{A}  notx.tgz\n")).contains("no line"));
    }

    #[test]
    fn a_digest_names_its_kind() {
        assert_eq!(
            format!("SHA256:{B}").parse(),
            Ok(Expected::Sha256([0xbb; 32]))
        );
        for wrong in [A, "md5:00", "sha256:00", &format!("sha512:{A}"), "sha256:"] {
            assert!(wrong.parse::<Expected>().is_err(), "{wrong}");
        }
        assert!(format!("blake3:{}é", &A[..62]).parse::<Expected>().is_err());
    }
}
