//! Naming and request mapping for archive creation and conversion.

use std::{
    ffi::OsStr,
    fs, io,
    num::NonZeroU64,
    path::{Path, PathBuf},
};

use xc_core::{
    archive::Format,
    cancel::CancelToken,
    capabilities::Support,
    codec::Filter,
    error::Error,
    job::{Convert, Create, CreateMapped, OverwritePolicy, Request, SourceMapping},
};

use crate::{
    caps::unavailable_reason,
    compression::{CompressionPreset, CompressionTuning},
    filesystem,
    messages::destination_error,
    native_path,
};

/// Display and filename spelling only. Format availability comes from xc.
pub const fn suffix(format: Format) -> &'static str {
    match format {
        Format::Tar(Filter::None) => "tar",
        Format::Tar(Filter::Gzip) => "tar.gz",
        Format::Tar(Filter::Bzip2) => "tar.bz2",
        Format::Tar(Filter::Bzip3) => "tar.bz3",
        Format::Tar(Filter::Xz) => "tar.xz",
        Format::Tar(Filter::Zstd) => "tar.zst",
        Format::Tar(Filter::Lz4) => "tar.lz4",
        Format::Zip => "zip",
        Format::SevenZip => "7z",
        Format::Rar => "rar",
        // Read through libarchive only; xc never creates it, so it is never an output format.
        Format::ReadOnly => "",
    }
}

/// Replace the longest suffix xc recognizes, preserving the directory and
/// filename bytes. Keep the caller's spelling if it already names the format.
pub fn with_format(path: &Path, format: Format) -> PathBuf {
    if Format::from_path(path) == Some(format) && path != Path::new("-") {
        return path.to_path_buf();
    }
    let name = path.file_name().unwrap_or(OsStr::new("Archive"));
    let bytes = name.as_encoded_bytes();
    let end = Format::from_path(Path::new(name))
        .into_iter()
        .flat_map(Format::suffixes)
        .filter_map(|extension| {
            bytes.len().checked_sub(extension.len()).filter(|&start| {
                start != 0 && bytes[start..].eq_ignore_ascii_case(extension.as_bytes())
            })
        })
        .min()
        .unwrap_or(bytes.len());
    let mut file = native_path::prefix(name, end).to_owned();
    file.push(".");
    file.push(suffix(format));
    if path.file_name().is_some() {
        path.with_file_name(file)
    } else {
        path.join(file)
    }
}

pub fn suggested_archive(sources: &[PathBuf], format: Format) -> PathBuf {
    let Some(first) = sources.first() else {
        return with_format(Path::new("Archive"), format);
    };
    if sources.len() == 1 {
        // Keep the complete source name and never suggest writing over it.
        let mut name = first
            .file_name()
            .unwrap_or(OsStr::new("Archive"))
            .to_owned();
        name.push(".");
        name.push(suffix(format));
        first.with_file_name(name)
    } else {
        with_format(&first.with_file_name("Archive"), format)
    }
}

/// Quick creation can infer a name only for one item or a group of siblings.
/// Return no destination for a virtual selection spanning different folders.
pub fn quick_archive_path(sources: &[PathBuf], format: Format) -> io::Result<Option<PathBuf>> {
    let Some(first) = sources.first() else {
        return Ok(None);
    };
    let Some(parent) = first.parent() else {
        return Ok(None);
    };
    if !sources.iter().all(|source| source.parent() == Some(parent)) {
        return Ok(None);
    }
    let name = if sources.len() > 1 {
        parent.file_name()
    } else if fs::symlink_metadata(first)?.is_dir() {
        first.file_name()
    } else {
        first.file_stem()
    };
    let Some(name) = name else { return Ok(None) };
    let mut name = name.to_owned();
    name.push(".");
    name.push(suffix(format));
    if !native_path::valid_filename(&name) {
        return Ok(None);
    }
    let target = parent.join(name);
    match filesystem::path_stamp(&target, true) {
        Ok((meta, target_stamp)) => {
            if meta.is_dir() {
                return Ok(None);
            }
            for source in sources {
                let (_, source_stamp) = filesystem::path_stamp(source, true)?;
                if source_stamp.identity == target_stamp.identity {
                    return Ok(None);
                }
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    Ok(Some(target))
}

pub fn verified_quick_create(
    sources: Vec<PathBuf>,
    archive: PathBuf,
    format: Format,
) -> xc_core::Result<Request> {
    let support = format.support_with(&xc_core::capabilities::Build::compiled());
    ArchiveOutput {
        path: archive,
        support: &support,
        preset: CompressionPreset::Normal,
        overwrite: false,
    }
    .create_verified(sources)
}

pub struct ArchiveOutput<'a> {
    pub path: PathBuf,
    pub support: &'a Support,
    pub preset: CompressionPreset,
    pub overwrite: bool,
}

impl ArchiveOutput<'_> {
    fn level(&self) -> xc_core::Result<Option<u32>> {
        if self.path.file_name().is_none() || self.path == Path::new("-") {
            return Err(Error::invalid_request("Choose an archive filename."));
        }
        let Some(levels) = self.support.levels else {
            return Ok(None);
        };
        self.preset.level(Some(levels)).map(Some).ok_or_else(|| {
            Error::invalid_request("This format does not offer that compression level.")
        })
    }

    pub fn create(self, sources: Vec<PathBuf>) -> xc_core::Result<Request> {
        if let Some(reason) = unavailable_reason(&self.support.create) {
            return Err(Error::unsupported_format(reason));
        }
        let level = self.level()?;
        let request = Request::Create(Create {
            archive: self.path,
            sources,
            format: Some(self.support.format),
            level,
            overwrite: self.overwrite,
        });
        request.validate()?;
        Ok(request)
    }

    pub fn create_verified(self, sources: Vec<PathBuf>) -> xc_core::Result<Request> {
        self.create_tuned(sources, &CompressionTuning::default(), true, false, None)
    }

    pub fn create_encrypted(self, sources: Vec<PathBuf>) -> xc_core::Result<Request> {
        self.create_tuned(sources, &CompressionTuning::default(), true, true, None)
    }

    pub fn create_tuned(
        self,
        sources: Vec<PathBuf>,
        tuning: &CompressionTuning,
        verify: bool,
        encrypt: bool,
        volume_size: Option<NonZeroU64>,
    ) -> xc_core::Result<Request> {
        if let Some(reason) = unavailable_reason(&self.support.create) {
            return Err(Error::unsupported_format(reason));
        }
        let sources = sources
            .into_iter()
            .map(|source| {
                let member = source
                    .file_name()
                    .ok_or_else(|| Error::invalid_request("Choose a file or folder with a name."))?
                    .into();
                Ok(SourceMapping { source, member })
            })
            .collect::<xc_core::Result<Vec<_>>>()?;
        self.level()?;
        let mut encoding = tuning.encoding(self.support, self.preset)?;
        encoding.verify = verify || encrypt;
        encoding.encrypt_with_password = encrypt;
        encoding.volume_size = volume_size;
        let request = Request::CreateMapped(CreateMapped {
            archive: self.path,
            sources,
            encoding,
            overwrite: if volume_size.is_some() {
                OverwritePolicy::Refuse
            } else {
                OverwritePolicy::Ask
            },
            excludes: Vec::new(),
            follow_symlinks: false,
            one_file_system: false,
        });
        request.validate()?;
        Ok(request)
    }

    pub fn convert(self, archive: PathBuf) -> xc_core::Result<Request> {
        if let Some(reason) = unavailable_reason(&self.support.convert) {
            return Err(Error::unsupported_format(reason));
        }
        if self.path == archive {
            return Err(Error::invalid_request(SAME_ARCHIVE));
        }
        let level = self.level()?;
        let request = Request::Convert(Convert {
            rar: None,
            archive,
            output: self.path,
            format: Some(self.support.format),
            level,
            overwrite: self.overwrite,
        });
        request.validate()?;
        Ok(request)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SourceSummary {
    pub files: u64,
    pub folders: u64,
    pub bytes: u64,
}

impl SourceSummary {
    /// UI estimate only. xc is authoritative about the entries it writes.
    /// Don't follow directory symlinks while walking the input selection.
    pub fn scan(paths: &[PathBuf], cancel: &CancelToken) -> io::Result<Self> {
        fn visit(path: &Path, cancel: &CancelToken, summary: &mut SourceSummary) -> io::Result<()> {
            if cancel.is_cancelled() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "Input scan cancelled",
                ));
            }
            let meta = fs::symlink_metadata(path)?;
            if meta.is_dir() && !filesystem::is_reparse_point(&meta) {
                summary.folders = summary.folders.saturating_add(1);
                for child in fs::read_dir(path)? {
                    visit(&child?.path(), cancel, summary)?;
                }
            } else {
                summary.files = summary.files.saturating_add(1);
                if meta.is_file() && !filesystem::is_reparse_point(&meta) {
                    summary.bytes = summary.bytes.saturating_add(meta.len());
                }
            }
            Ok(())
        }
        let mut summary = Self::default();
        for source in paths {
            visit(source, cancel, &mut summary)?;
        }
        Ok(summary)
    }
}

/// Advisory check for an overwrite question. xc's publication policy is the
/// authority, including if this pathname changes after the check.
pub fn output_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !filesystem::is_reparse_point(&meta) => {
            Err(io::Error::other("The archive path is a directory."))
        }
        Ok(_) => Ok(true),
        Err(err) if filesystem::path_missing(&err) => Ok(false),
        Err(err) => Err(err),
    }
}

const SAME_ARCHIVE: &str = "Choose a different output. Conversion cannot replace its source.";

/// The worker-side overwrite probe also rejects aliases of the input archive.
pub fn convert_output_exists(archive: &Path, output: &Path) -> io::Result<bool> {
    checked_output_exists(archive, output, SAME_ARCHIVE)
}

pub(crate) fn checked_output_exists(
    source: &Path,
    output: &Path,
    same_source: &str,
) -> io::Result<bool> {
    let (source, source_stamp) = filesystem::path_stamp(source, true)?;
    if !source.is_file() {
        return Err(io::Error::other(
            "The source archive is not a regular file.",
        ));
    }
    let exists = output_exists(output).map_err(|error| destination_error(output, error))?;
    if exists {
        match filesystem::path_stamp(output, true) {
            Ok((_, target)) if source_stamp.identity == target.identity => {
                return Err(io::Error::other(same_source));
            }
            Ok(_) => {}
            // A dangling symbolic link is still an existing directory entry.
            Err(err) if filesystem::path_missing(&err) => {}
            Err(err) => return Err(destination_error(output, err)),
        }
    }
    Ok(exists)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        caps::Caps,
        engine::job::{Engine, List, MemberKind, Outcome, Status},
    };

    #[test]
    fn quick_create_verifies_zip_and_7z_with_native_file_and_folder_names() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("Photos & notes");
        let folder = parent.join("写真");
        fs::create_dir_all(folder.join("empty")).unwrap();
        fs::write(folder.join("child.txt"), b"child").unwrap();
        let file = parent.join("another.txt");
        fs::write(&file, b"file").unwrap();
        let sources = vec![folder, file.clone()];
        for format in [Format::Zip, Format::SevenZip] {
            let output = quick_archive_path(&sources, format).unwrap().unwrap();
            assert_eq!(
                output.file_name().unwrap(),
                format!("Photos & notes.{}", suffix(format)).as_str()
            );
            let request = verified_quick_create(sources.clone(), output.clone(), format).unwrap();
            let result = Engine::new().start(request).unwrap().wait();
            assert_eq!(result.status, Status::Succeeded, "{:?}", result.error);
            let result =
                Engine::new().run(Request::Test(crate::engine::job::Test { archive: output }));
            assert_eq!(result.status, Status::Succeeded, "{:?}", result.error);
        }
        assert_eq!(fs::read(file).unwrap(), b"file");
        let elsewhere = tmp.path().join("another.txt");
        assert!(
            quick_archive_path(&[sources[0].clone(), elsewhere], Format::Zip)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn verified_create_refuses_to_publish_over_a_selected_input_alias() {
        let tmp = tempfile::tempdir().unwrap();
        let first = tmp.path().join("one.txt");
        let second = tmp.path().join("two.txt");
        let output = tmp.path().join("output.zip");
        fs::write(&first, b"one").unwrap();
        fs::write(&second, b"two").unwrap();
        fs::hard_link(&first, &output).unwrap();
        let request =
            verified_quick_create(vec![first.clone(), second], output.clone(), Format::Zip)
                .unwrap();
        let Request::CreateMapped(mut request) = request else {
            unreachable!()
        };
        request.overwrite = OverwritePolicy::Replace;
        let result = Engine::new().run(Request::CreateMapped(request));
        assert_eq!(result.status, Status::Failed);
        assert_eq!(fs::read(first).unwrap(), b"one");
        assert_eq!(fs::read(output).unwrap(), b"one");
    }

    #[test]
    fn suffix_replaces_a_compound_extension_without_reencoding_the_path() {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let raw = Path::new(OsStr::from_bytes(b"/tmp/a\xff.tar.gz"));
            assert_eq!(
                with_format(raw, Format::Zip).as_os_str().as_bytes(),
                b"/tmp/a\xff.zip"
            );
        }
        assert_eq!(
            with_format(Path::new("folder/a.TGZ"), Format::Tar(Filter::Gzip)),
            Path::new("folder/a.TGZ")
        );
        assert_eq!(
            with_format(Path::new("v1.0"), Format::Zip),
            Path::new("v1.0.zip")
        );
        assert_eq!(
            with_format(Path::new("notes.txt.zip"), Format::SevenZip),
            Path::new("notes.txt.7z")
        );
        assert_eq!(
            with_format(Path::new("notes.2026.tar.gz"), Format::Zip),
            Path::new("notes.2026.zip")
        );
    }

    #[test]
    #[cfg(unix)]
    fn input_summary_does_not_follow_directory_links() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("child")).unwrap();
        fs::write(tmp.path().join("child/file"), b"data").unwrap();
        std::os::unix::fs::symlink(tmp.path(), tmp.path().join("child/link")).unwrap();
        assert_eq!(
            SourceSummary::scan(&[tmp.path().into()], &CancelToken::new()).unwrap(),
            SourceSummary {
                files: 2,
                folders: 2,
                bytes: 4
            }
        );
        assert!(output_exists(tmp.path()).is_err());
        assert!(output_exists(&tmp.path().join("child/link")).unwrap());
        assert!(!output_exists(&tmp.path().join("new.zip")).unwrap());
    }

    #[test]
    fn engine_creates_and_lists_every_writable_format() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("member.txt");
        fs::write(&source, b"archive contents").unwrap();
        let engine = Engine::default();
        for support in Caps::load(None).unwrap().formats() {
            let path = with_format(&tmp.path().join("output"), support.format);
            let request = ArchiveOutput {
                path: path.clone(),
                support,
                preset: CompressionPreset::Normal,
                overwrite: false,
            }
            .create(vec![source.clone()]);
            if !support.create.is_available() {
                assert!(request.is_err(), "{:?}", support.format);
                continue;
            }
            let result = engine.run(request.unwrap());
            assert_eq!(
                result.status,
                Status::Succeeded,
                "{:?}: {:?}",
                support.format,
                result.error
            );
            let list = engine.run(Request::List(List {
                archive: path,
                print_names: false,
            }));
            let Some(Outcome::Listed { members }) = list.outcome else {
                panic!("{:?}: {:?}", support.format, list.error);
            };
            // Some writers emit surrounding directory records as well.
            let files: Vec<_> = members
                .iter()
                .filter(|member| member.kind == MemberKind::File)
                .collect();
            assert_eq!(files.len(), 1, "{:?}", support.format);
            assert!(files[0].path.ends_with("member.txt"), "{:?}", files[0].path);
            assert_eq!(files[0].size, 16);
        }
    }

    #[test]
    fn conversion_overwrite_probe_rejects_a_source_alias() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("original.zip");
        let hardlink = tmp.path().join("hardlink.7z");
        fs::write(&source, b"source").unwrap();
        fs::hard_link(&source, &hardlink).unwrap();
        for alias in [&source, &hardlink] {
            assert_eq!(
                convert_output_exists(&source, alias)
                    .unwrap_err()
                    .to_string(),
                SAME_ARCHIVE
            );
        }
        #[cfg(unix)]
        {
            let symlink = tmp.path().join("symlink.tar.zst");
            std::os::unix::fs::symlink(&source, &symlink).unwrap();
            assert_eq!(
                convert_output_exists(&source, &symlink)
                    .unwrap_err()
                    .to_string(),
                SAME_ARCHIVE
            );
        }
        let other = tmp.path().join("different.7z");
        assert!(!convert_output_exists(&source, &other).unwrap());
        fs::write(&other, b"not the source").unwrap();
        assert!(convert_output_exists(&source, &other).unwrap());
    }

    #[test]
    fn convert_between_zip_seven_zip_and_tar_zstd_in_both_directions() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("nested");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("notes.txt"), b"information").unwrap();
        let empty = tmp.path().join("empty.txt");
        fs::write(&empty, b"").unwrap();
        let engine = Engine::new();
        let caps = Caps::load(None).unwrap();
        let listing = |archive| {
            let result = engine.run(Request::List(List {
                archive,
                print_names: false,
            }));
            let Some(Outcome::Listed { members }) = result.outcome else {
                panic!("{:?}", result.error);
            };
            let mut files: Vec<_> = members
                .into_iter()
                .filter(|member| member.kind == MemberKind::File)
                .map(|member| (member.path, member.size))
                .collect();
            files.sort();
            files
        };
        let expected = vec![("empty.txt".into(), 0), ("nested/notes.txt".into(), 11)];
        let formats = [Format::Zip, Format::SevenZip, Format::Tar(Filter::Zstd)];
        for source_format in formats {
            let source = with_format(&tmp.path().join("original"), source_format);
            source_format
                .create(
                    xc_core::Sink::File(&source),
                    None,
                    [
                        (dir.clone(), "nested".into()),
                        (empty.clone(), "empty.txt".into()),
                    ],
                    false,
                    &xc_core::progress::Progress::default(),
                )
                .unwrap();
            assert_eq!(listing(source.clone()), expected);
            let original = fs::read(&source).unwrap();
            for target in formats
                .into_iter()
                .filter(|format| *format != source_format)
            {
                let support = caps.formats().iter().find(|s| s.format == target).unwrap();
                let output = with_format(
                    &tmp.path().join(format!("from-{}", suffix(source_format))),
                    target,
                );
                let result = engine.run(
                    ArchiveOutput {
                        path: output.clone(),
                        support,
                        preset: CompressionPreset::Normal,
                        overwrite: false,
                    }
                    .convert(source.clone())
                    .unwrap(),
                );
                assert_eq!(
                    result.status,
                    Status::Succeeded,
                    "{source_format:?} to {target:?}: {:?}",
                    result.error
                );
                assert!(
                    matches!(result.outcome, Some(Outcome::Converted { format, .. }) if format == target)
                );
                assert_eq!(listing(output), expected);
            }
            assert_eq!(fs::read(&source).unwrap(), original);
        }
    }
}
