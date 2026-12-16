use crate::diagnostics::Result;
use crate::progress::{self, Job, Kind, Mode};
use crate::trust::Signer;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use xc_core::error::Context;
use xc_core::manifest::{self, Algorithm, ArchiveCheck, Verification};
use xc_core::{Error, ErrorKind};

pub(crate) fn run(
    path: &Path,
    members: bool,
    json: bool,
    key: Option<&Path>,
    mode: Mode,
) -> Result<()> {
    if path == Path::new("-") {
        return Err(Error::invalid_request("xc verify needs a named archive").into());
    }
    let sidecar_path = crate::backup::manifest_path(path);
    let checksum_path = crate::backup::checksum_path(path);
    for input in [path, sidecar_path.as_path(), checksum_path.as_path()] {
        crate::warnings::protect(input)?;
    }
    let display = display(path, json, mode);
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let sidecar = match File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&sidecar_path)
    {
        Ok(file) => {
            if !file.metadata()?.is_file() {
                return Err(
                    Error::invalid_request("archive manifest must be a regular file").into(),
                );
            }
            Some(file)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(Error::io(error, "opening manifest", &sidecar_path).into()),
    };
    let authenticated = crate::signing::authenticated_manifest(
        &sidecar_path,
        sidecar,
        Some(&mut file),
        path.file_name(),
        key,
    )?;
    let signer = authenticated.signer.as_ref();
    let (source, report) =
        match manifest::verify(&mut file, authenticated.file, members, display.progress())? {
            Some(report) => ("manifest", report),
            None if members => {
                return Err(Error::invalid_request("--members needs an archive manifest").into());
            }
            None => (
                "sha256",
                check_sha256(&checksum_path, &mut file, display.progress())?,
            ),
        };
    if json {
        #[derive(serde::Serialize)]
        struct Output<'a> {
            schema_version: u32,
            path: String,
            source: &'a str,
            ok: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            signer: Option<&'a Signer>,
            #[serde(flatten)]
            report: &'a Verification,
        }
        write_report(&Output {
            schema_version: 1,
            path: manifest::encode_path(path.as_os_str()),
            source,
            ok: report.matches(),
            signer,
            report: &report,
        })?;
    } else if let Some(members) = &report.members {
        for problem in &members.problems {
            progress::warning_line(format!(
                "xc: {}: {}",
                crate::listing::safe(&problem.path),
                problem.message
            ));
        }
        for frame in &members.frames {
            progress::warning_line(format!(
                "xc: zstd frame {} (archive bytes {}-{}): {}",
                frame.frame,
                frame.compressed.start,
                frame.compressed.end - 1,
                frame.message
            ));
        }
        for block in &members.tar_headers {
            progress::warning_line(format!("xc: invalid tar header at decoded byte {block}"));
        }
        if let Some(error) = &members.scan_error {
            progress::warning_line(format!("xc: {}", crate::listing::safe(error)));
        }
    }
    if !report.matches() {
        let detail = if let Some(layout) = &report.archive.layout_error {
            layout.as_str()
        } else if !report.archive.matches() {
            if source == "sha256" {
                "SHA-256 checksum did not match"
            } else {
                "archive digests or length did not match the manifest"
            }
        } else {
            "members did not match the manifest"
        };
        return Err(Error::corrupt(format!("{}: {detail}", crate::input_name(path))).into());
    }
    if json {
        display.finish(None);
    } else {
        let name = crate::input_name(path);
        let message = match &report.members {
            Some(members) => format!("Verified {name} and {} members", members.checked),
            None if source == "sha256" => format!("Verified {name} (SHA-256)"),
            None => format!("Verified {name} against its manifest"),
        };
        finish_named(display, message, signer);
    }
    Ok(())
}

pub(crate) fn run_tree(
    manifest_path: &Path,
    root: &Path,
    content_only: bool,
    json: bool,
    key: Option<&Path>,
    mode: Mode,
) -> Result<()> {
    crate::warnings::protect(manifest_path)?;
    crate::warnings::protect(root)?;
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(manifest_path)
        .with_context(|| format!("opening manifest {}", manifest_path.display()))?;
    let before = file.metadata()?;
    if !before.is_file() {
        return Err(Error::invalid_request("--tree needs a regular manifest file").into());
    }
    let presented = manifest_path.file_name().map(|name| {
        let bytes = name.as_bytes();
        OsStr::from_bytes(bytes.strip_suffix(b".manifest").unwrap_or(bytes))
    });
    let authenticated =
        crate::signing::authenticated_manifest(manifest_path, Some(file), None, presented, key)?;
    let signer = authenticated.signer.as_ref();
    let file = authenticated
        .file
        .expect("an explicit manifest was supplied");
    let before = file.metadata()?;
    let display = display(root, json, mode);
    let report = manifest::verify_tree(
        root,
        BufReader::new(&file),
        content_only,
        display.progress(),
    )?;
    if !xc_core::entry::unchanged_file(&before, &file.metadata()?) {
        return Err(Error::source_changed("manifest changed during tree verification").into());
    }
    if json {
        #[derive(serde::Serialize)]
        struct Output<'a> {
            schema_version: u32,
            path: String,
            manifest: String,
            content_only: bool,
            ok: bool,
            #[serde(skip_serializing_if = "Option::is_none")]
            signer: Option<&'a Signer>,
            #[serde(flatten)]
            report: &'a manifest::TreeVerification,
        }
        write_report(&Output {
            schema_version: 1,
            path: manifest::encode_path(root.as_os_str()),
            manifest: manifest::encode_path(manifest_path.as_os_str()),
            content_only,
            ok: report.matches(),
            signer,
            report: &report,
        })?;
    } else {
        for problem in &report.problems {
            progress::warning_line(format!(
                "xc: {}: {}",
                crate::listing::safe(&problem.path),
                crate::listing::safe(&problem.message)
            ));
        }
    }
    if !report.matches() {
        return Err(Error::corrupt(format!(
            "{} differs from its manifest ({} differences)",
            crate::input_name(root),
            report.problems.len()
        ))
        .into());
    }
    if json {
        display.finish(None);
    } else {
        finish_named(
            display,
            format!(
                "Verified {} against its manifest ({} paths)",
                crate::input_name(root),
                report.checked
            ),
            signer,
        );
    }
    Ok(())
}

fn finish_named(display: progress::Display, mut message: String, signer: Option<&Signer>) {
    if let Some(signer) = signer {
        use std::fmt::Write as _;
        write!(message, ", signed by {signer}").expect("writing to String");
    }
    display.finish_named(&message);
}

fn display(path: &Path, json: bool, mode: Mode) -> progress::Display {
    progress::terminal(
        if json && !matches!(mode, Mode::Json) {
            Mode::Never
        } else {
            mode
        },
        Job {
            doing: "Verifying",
            done: "Verified",
            target: crate::input_name(path),
            context: None,
            kind: Kind::Inspection,
        },
    )
}

fn write_report(report: &impl serde::Serialize) -> Result<()> {
    let mut output = crate::stdout::stdout();
    serde_json::to_writer(&mut output, report).map_err(io::Error::from)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}

fn check_sha256(
    path: &Path,
    archive: &mut File,
    progress: &xc_core::progress::Progress,
) -> xc_core::Result<Verification> {
    let input = File::open(path).with_context(|| format!("opening checksum {}", path.display()))?;
    let mut bytes = Vec::new();
    input.take(8193).read_to_end(&mut bytes)?;
    let line = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    let line = line.strip_prefix(b"\\").unwrap_or(line);
    let expected = line
        .get(..64)
        .filter(|value| value.iter().all(u8::is_ascii_hexdigit))
        .filter(|_| line.get(64).is_none_or(|byte| byte.is_ascii_whitespace()))
        .filter(|_| bytes.len() <= 8192 && !line.contains(&b'\n'))
        .ok_or_else(|| {
            Error::corrupt(format!(
                "{} does not contain a single SHA-256 record",
                path.display()
            ))
        })?;
    let expected = std::str::from_utf8(expected)
        .expect("ASCII hex")
        .to_ascii_lowercase();
    let before = archive.metadata()?;
    archive.rewind()?;
    progress.begin(Some(before.len()), xc_core::progress::Phase::Reading);
    let mut digest = crate::backup::Hashing::new(io::sink());
    let hashed_bytes = xc_core::copy(&mut progress.reader(&mut *archive), &mut digest)?;
    let actual = digest.hex();
    if !xc_core::entry::unchanged_file(&before, &archive.metadata()?) {
        return Err(Error::source_changed("archive changed during verification"));
    }
    Ok(Verification {
        archive: ArchiveCheck {
            file_bytes: before.len(),
            expected_bytes: None,
            hashed_bytes,
            expected: [(Algorithm::Sha256, expected)].into(),
            actual: [(Algorithm::Sha256, actual)].into(),
            layout_error: None,
        },
        members: None,
    })
}

pub(crate) fn exit_status(error: &Error) -> i32 {
    if error.is::<crate::warnings::StrictWarnings>() {
        return 7;
    }
    match error.kind() {
        ErrorKind::InvalidRequest => 2,
        ErrorKind::Io {
            os_error: Some(libc::ENOENT | libc::ENOTDIR),
            ..
        } => 3,
        ErrorKind::NotAnArchive
        | ErrorKind::UnsupportedFormat
        | ErrorKind::UnsupportedMethod { .. } => 4,
        ErrorKind::Corrupt { .. } | ErrorKind::Truncated => 5,
        ErrorKind::Conflict => 6,
        ErrorKind::UnknownSigner { .. } => 8,
        ErrorKind::SignerOutOfScope { .. } => 9,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_warnings_have_their_own_verification_exit_status() {
        let error = Error::from(io::Error::other(crate::warnings::StrictWarnings))
            .with_kind(ErrorKind::InvalidRequest);
        assert_eq!(exit_status(&error), 7);
        assert_eq!(exit_status(&Error::new(ErrorKind::Other, "failure")), 1);
    }
}
