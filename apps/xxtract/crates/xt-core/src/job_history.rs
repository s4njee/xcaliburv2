//! Durable archive job requests and results. Interactive answers do not enter
//! history: only the request that started the job and its terminal result do.

use crate::native_path;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};
use xc_core::{
    diagnostics::Warning,
    error::{ErrorKind, ErrorReport},
    job::{Extract, JobResult, MemberSelector, Request},
};

const VERSION: u32 = 1;
#[cfg(unix)]
const RAW_PATH: &str = "\0xxtract-path:";
#[cfg(windows)]
const RAW_PATH: &str = "\0xxtract-path-utf16:";

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct JobHistory {
    version: u32,
    pub request: Request,
    pub result: JobResult,
}

impl JobHistory {
    pub fn write(path: &Path, request: &Request, result: &JobResult) -> io::Result<()> {
        let mut entry = Self {
            version: VERSION,
            request: request.clone(),
            result: result.clone(),
        };
        entry.map_paths(encode_path)?;
        let dir = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        let mut writer = BufWriter::new(tmp.as_file_mut());
        serde_json::to_writer(&mut writer, &entry)?;
        writer.write_all(b"\n")?;
        writer.flush()?;
        drop(writer);
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(path).map_err(|error| error.error)?;
        Ok(())
    }

    pub fn read(path: &Path) -> io::Result<Self> {
        let mut entry: Self = serde_json::from_reader(BufReader::new(File::open(path)?))?;
        if entry.version != VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unknown job history version",
            ));
        }
        entry.map_paths(decode_path)?;
        Ok(entry)
    }

    // xc's JSON path fields are strings. Keep ordinary paths readable and
    // escape native non-Unicode names in those fields, preserving retries.
    fn map_paths(&mut self, map: fn(&mut PathBuf) -> io::Result<()>) -> io::Result<()> {
        match &mut self.request {
            Request::Extract(request) => map_extraction_paths(request, map)?,
            Request::ExtractSelected(request) | Request::Salvage(request) => {
                map_extraction_paths(&mut request.extract, map)?;
                for selector in &mut request.selection {
                    if let MemberSelector::Path(path) | MemberSelector::Tree(path) = selector {
                        map(path)?;
                    }
                }
            }
            Request::Create(request) => {
                map(&mut request.archive)?;
                for source in &mut request.sources {
                    map(source)?;
                }
            }
            Request::CreateMapped(request) => {
                map(&mut request.archive)?;
                for source in &mut request.sources {
                    map(&mut source.source)?;
                    map(&mut source.member)?;
                }
                if let Some(rar) = &mut request.encoding.rar {
                    map(rar)?;
                }
            }
            Request::Convert(request) => {
                map(&mut request.archive)?;
                map(&mut request.output)?;
            }
            Request::CheckedEdit(request) => {
                let edit = &mut request.edit;
                map(&mut edit.archive)?;
                for path in edit.add.iter_mut().chain(&mut edit.remove) {
                    map(path)?;
                }
                for source in &mut edit.add_as {
                    map(&mut source.source)?;
                    map(&mut source.member)?;
                }
                for rename in &mut edit.rename {
                    map(&mut rename.from)?;
                    map(&mut rename.to)?;
                }
            }
            Request::Test(request) => map(&mut request.archive)?,
            Request::Decompress(request) => {
                map(&mut request.input)?;
                map(&mut request.output)?;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unsupported job history request",
                ));
            }
        }
        for written in &mut self.result.written {
            map(written)?;
        }
        for entry in self
            .result
            .failed
            .iter_mut()
            .chain(self.result.skipped.iter_mut())
        {
            map(&mut entry.path)?;
            map_error_paths(&mut entry.reason, map)?;
        }
        if let Some(error) = &mut self.result.error {
            map_error_paths(error, map)?;
        }
        for warning in &mut self.result.warnings {
            match warning {
                Warning::ArchiveContainsItself { path }
                | Warning::OtherFilesystem { path }
                | Warning::AttributeNotStored { path, .. }
                | Warning::SelinuxRead { path, .. }
                | Warning::SelinuxWrite { path, .. } => map(path)?,
                _ => {}
            }
        }
        Ok(())
    }
}

fn map_extraction_paths(
    request: &mut Extract,
    map: fn(&mut PathBuf) -> io::Result<()>,
) -> io::Result<()> {
    map(&mut request.archive)?;
    map(&mut request.destination)?;
    for member in &mut request.members {
        map(member)?;
    }
    Ok(())
}

fn map_error_paths(
    report: &mut ErrorReport,
    map: fn(&mut PathBuf) -> io::Result<()>,
) -> io::Result<()> {
    for path in [&mut report.archive, &mut report.member]
        .into_iter()
        .flatten()
    {
        map(path)?;
    }
    match &mut report.kind {
        ErrorKind::Corrupt {
            entry: Some(path), ..
        }
        | ErrorKind::Io {
            path: Some(path), ..
        }
        | ErrorKind::UnsafePath { entry: path } => map(path),
        _ => Ok(()),
    }
}

fn encode_path(path: &mut PathBuf) -> io::Result<()> {
    if path.to_str().is_none_or(|text| text.starts_with(RAW_PATH)) {
        use std::fmt::Write as _;
        let bytes = native_path::encode(path.as_os_str());
        let mut encoded = String::with_capacity(RAW_PATH.len() + bytes.len() * 2);
        encoded.push_str(RAW_PATH);
        for byte in bytes {
            write!(&mut encoded, "{byte:02x}").expect("writing to a string");
        }
        *path = encoded.into();
    }
    Ok(())
}

fn decode_path(path: &mut PathBuf) -> io::Result<()> {
    let Some(encoded) = path.to_str().and_then(|text| text.strip_prefix(RAW_PATH)) else {
        return Ok(());
    };
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid byte path in job history",
        )
    };
    if !encoded.is_ascii() || !encoded.len().is_multiple_of(2) {
        return Err(invalid());
    }
    let bytes = (0..encoded.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&encoded[i..i + 2], 16).map_err(|_| invalid()))
        .collect::<io::Result<Vec<_>>>()?;
    *path = native_path::decode(bytes).ok_or_else(invalid)?.into();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    use xc_core::{
        job::{EntryReport, ExtractSelected, Outcome, Status},
        questions::OnConflict,
    };

    #[test]
    fn round_trips_partial_result_and_retry_with_raw_paths() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("job.json");
        #[cfg(unix)]
        let raw = |bytes: &[u8]| PathBuf::from(native_path::decode(bytes.to_vec()).unwrap());
        #[cfg(windows)]
        let raw = |bytes: &[u8]| {
            let units = bytes
                .iter()
                .flat_map(|&byte| {
                    let unit = if byte.is_ascii() {
                        u16::from(byte)
                    } else {
                        0xd800 + u16::from(byte)
                    };
                    unit.to_le_bytes()
                })
                .collect();
            PathBuf::from(native_path::decode(units).unwrap())
        };
        let archive = raw(b"/archive-\xff.tar");
        let destination = raw(b"/destination-\xfe");
        let failed = raw(b"folder/member-\xfd");
        let second = PathBuf::from(format!("{RAW_PATH}beef"));
        let request = Request::Extract(Extract {
            archive: archive.clone(),
            destination: destination.clone(),
            members: vec![failed.clone(), second],
            conflicts: OnConflict::Ask,
            strip_components: 1,
            keep_going: true,
            limits: Default::default(),
        });
        let report = EntryReport {
            path: failed.clone(),
            reason: ErrorReport {
                kind: ErrorKind::Corrupt {
                    entry: Some(failed.clone()),
                    offset: Some(100),
                },
                message: "Member data is damaged".into(),
                suggestion: None,
                archive: Some(archive),
                member: Some(failed.clone()),
            },
        };
        let result = JobResult {
            status: Status::Partial,
            outcome: Some(Outcome::Extracted { entries: 1 }),
            error: None,
            entries: 1,
            bytes_in: 0,
            bytes_out: 30,
            ratio: None,
            duration: Duration::from_millis(123),
            written: vec![destination],
            skipped: Vec::new(),
            failed: vec![report],
            warnings: vec![Warning::OtherFilesystem {
                path: raw(b"folder/\xfa"),
            }],
            limitations: Vec::new(),
        };

        JobHistory::write(&file, &request, &result).unwrap();
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let history = JobHistory::read(&file).unwrap();
        assert_eq!(history.request, request);
        assert_eq!(history.result, result);
        let Some(Request::Extract(retry)) = history.result.retry(&history.request) else {
            panic!("missing partial retry");
        };
        assert_eq!(retry.members, vec![failed]);
        assert_eq!(
            JobHistory::write(&file, &request, &result)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );

        let Request::Extract(extract) = request else {
            unreachable!()
        };
        let selected = Request::ExtractSelected(ExtractSelected {
            extract,
            selection: vec![
                MemberSelector::Path(raw(b"alias-\xfb")),
                MemberSelector::Tree(raw(b"folder-\xfc")),
            ],
            re_root: false,
            flatten: false,
            special_permissions: Default::default(),
            matching: Default::default(),
        });
        let selected_file = temp.path().join("selected.json");
        JobHistory::write(&selected_file, &selected, &result).unwrap();
        assert_eq!(JobHistory::read(&selected_file).unwrap().request, selected);
    }
}
