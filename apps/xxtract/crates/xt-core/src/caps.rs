//! A snapshot of the engine's answers, suitable for sharing between views.

use std::path::Path;
use xc_core::archive::Format;
use xc_core::capabilities::{self, ArchiveSupport, Availability, Support};
use xc_core::codec::Filter;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    Create,
    List,
    Extract,
    Test,
    Edit,
    Convert,
    ReadEncrypted,
    WriteEncrypted,
    Volumes,
}

pub struct Caps {
    formats: Vec<Support>,
    pub archive: Option<ArchiveSupport>,
}

impl Caps {
    /// Takes a snapshot of the helper environment and optionally probes an archive.
    /// Call off the GUI thread, as the engine may open a file or run a helper.
    pub fn load(archive: Option<&Path>) -> xc_core::Result<Self> {
        Ok(Self {
            formats: capabilities::all(),
            archive: archive.map(capabilities::of_archive).transpose()?,
        })
    }

    pub fn formats(&self) -> &[Support] {
        &self.formats
    }

    /// Desktop MIME names for containers we can list and standalone streams
    /// we can decompress. A TAR codec and its bare stream have distinct types.
    pub fn archive_mime_types(&self) -> Vec<&'static str> {
        self.formats
            .iter()
            .filter(|support| support.list.is_available())
            .flat_map(|support| archive_mime_types(support.format).iter().copied())
            .chain(
                self.formats
                    .iter()
                    .filter_map(|support| match support.format {
                        Format::Tar(filter) if filter.check_available().is_ok() => {
                            stream_mime_type(filter)
                        }
                        _ => None,
                    }),
            )
            .collect()
    }

    pub fn why_not(&self, format: Format, feature: Feature) -> Option<String> {
        let support = self
            .archive
            .as_ref()
            .filter(|archive| archive.format == format)
            .map(|archive| &archive.support)
            .or_else(|| self.formats.iter().find(|support| support.format == format));
        let Some(support) = support else {
            return Some("This archive format is not recognized by xc".into());
        };
        let availability = match feature {
            Feature::Create => &support.create,
            Feature::List => &support.list,
            Feature::Extract => &support.extract,
            Feature::Test => &support.test,
            Feature::Edit => &support.edit,
            Feature::Convert => &support.convert,
            Feature::ReadEncrypted => &support.read_encrypted,
            Feature::WriteEncrypted => &support.write_encrypted,
            Feature::Volumes => &support.volumes,
        };
        if matches!(availability, Availability::Unsupported)
            && matches!(feature, Feature::List | Feature::Extract | Feature::Test)
            && self.archive.as_ref().is_some_and(|archive| {
                archive.format == format
                    && !archive.seekable
                    && support.read_from == capabilities::ReadFrom::SeekableFile
            })
        {
            return Some("This format requires a seekable archive file".into());
        }
        unavailable_reason(availability)
    }
}

/// Explorer uses the final suffix only as a menu visibility hint. It never
/// chooses a reader, and the Shell can evaluate it without opening the file.
pub fn archive_extensions() -> Vec<&'static str> {
    use std::collections::BTreeSet;

    let mut extensions = BTreeSet::new();
    let build = capabilities::Build::compiled();
    for support in capabilities::all() {
        if !support.list.is_available() {
            continue;
        }
        let format = support.format;
        let suffixes = if let Format::Tar(filter) = format {
            filter.suffixes()
        } else {
            &[]
        };
        extensions.extend(
            format
                .suffixes()
                .iter()
                .chain(suffixes)
                .filter_map(|suffix| suffix.rsplit('.').next()),
        );
    }
    if Format::ReadOnly.support_with(&build).list.is_available() {
        extensions.extend([
            "ar", "cab", "cpio", "deb", "iso", "lha", "lzh", "rpm", "xar",
        ]);
    }
    extensions.into_iter().collect()
}

pub fn archive_mime_types(format: Format) -> &'static [&'static str] {
    match format {
        Format::Zip => &["application/zip"],
        Format::SevenZip => &["application/x-7z-compressed"],
        Format::Rar => &[
            "application/vnd.rar",
            "application/x-rar",
            "application/x-rar-compressed",
        ],
        Format::Tar(Filter::None) => &["application/x-tar"],
        Format::Tar(Filter::Gzip) => &["application/x-compressed-tar"],
        Format::Tar(Filter::Bzip2) => &[
            "application/x-bzip2-compressed-tar",
            "application/x-bzip-compressed-tar",
        ],
        Format::Tar(Filter::Bzip3) => &["application/x-bzip3-compressed-tar"],
        Format::Tar(Filter::Xz) => &["application/x-xz-compressed-tar"],
        Format::Tar(Filter::Zstd) => &["application/x-zstd-compressed-tar"],
        Format::Tar(Filter::Lz4) => &["application/x-lz4-compressed-tar"],
        // Many formats behind one variant (libarchive decides); xc lists no extensions either.
        Format::ReadOnly => &[],
    }
}

fn stream_mime_type(filter: Filter) -> Option<&'static str> {
    Some(match filter {
        Filter::None => return None,
        Filter::Gzip => "application/gzip",
        Filter::Bzip2 => "application/x-bzip2",
        Filter::Bzip3 => "application/vnd.bzip3",
        Filter::Xz => "application/x-xz",
        Filter::Zstd => "application/zstd",
        Filter::Lz4 => "application/x-lz4",
    })
}

/// Filename hints only. Open still uses engine signatures, never a suffix to
/// decide which decompressor should read an input.
pub fn readable_path_hint(path: &Path) -> bool {
    let whole = xc_core::browse::volumes::whole_name(path);
    let extension = path.extension().map(std::ffi::OsStr::as_encoded_bytes);
    let archive_path = match (whole, extension) {
        (Some(name), Some(ext)) if ext.iter().all(u8::is_ascii_digit) => Path::new(name),
        _ => path,
    };
    Format::from_path(archive_path)
        .or(match (whole, extension) {
            (Some(_), Some([b'z' | b'Z', ..])) => Some(Format::Zip),
            (Some(_), Some([b'r'..=b'y' | b'R'..=b'Y', _, _])) => Some(Format::Rar),
            _ => None,
        })
        .map(|format| {
            format
                .support_with(&capabilities::Build::compiled())
                .list
                .is_available()
        })
        .unwrap_or_else(|| {
            Filter::from_suffix(archive_path).is_some_and(|filter| filter.check_available().is_ok())
        })
}

pub fn unavailable_reason(availability: &Availability) -> Option<String> {
    Some(match availability {
        Availability::Available => return None,
        Availability::NotInBuild { feature } => {
            format!("Not available in this build (requires {feature})")
        }
        Availability::HelperMissing { helper } => {
            format!("Install {helper} to enable this operation")
        }
        Availability::NotImplemented { story } => {
            format!("Not implemented in xc yet (needs {story})")
        }
        Availability::Unsupported => "This format does not support this operation".into(),
        _ => "The archive engine does not support this operation".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mime_types_and_chooser_hints_reflect_the_compiled_stream_codecs() {
        let mimes = Caps::load(None).unwrap().archive_mime_types();
        for (filter, name) in [
            (Filter::Gzip, "report.gz"),
            (Filter::Bzip2, "report.bz2"),
            (Filter::Bzip3, "report.bz3"),
            (Filter::Xz, "report.xz"),
            (Filter::Zstd, "report.zst"),
        ] {
            let compiled = filter.check_available().is_ok();
            assert_eq!(mimes.contains(&stream_mime_type(filter).unwrap()), compiled);
            assert_eq!(readable_path_hint(Path::new(name)), compiled);
        }
        assert!(mimes.contains(&"application/x-bzip2-compressed-tar"));
        assert!(mimes.contains(&"application/x-7z-compressed"));
        assert!(!readable_path_hint(Path::new("report.txt")));
    }

    #[test]
    fn availability_reasons() {
        for (state, expected) in [
            (Availability::Available, None),
            (
                Availability::NotInBuild {
                    feature: "libarchive".into(),
                },
                Some("Not available in this build (requires libarchive)"),
            ),
            (
                Availability::HelperMissing {
                    helper: "rar".into(),
                },
                Some("Install rar to enable this operation"),
            ),
            (
                Availability::NotImplemented {
                    story: "ENC-1".into(),
                },
                Some("Not implemented in xc yet (needs ENC-1)"),
            ),
            (
                Availability::Unsupported,
                Some("This format does not support this operation"),
            ),
        ] {
            assert_eq!(unavailable_reason(&state).as_deref(), expected);
        }
    }

    #[test]
    fn rar_without_helper() {
        // Run in a child to isolate PATH from any parallel test.
        if std::env::var_os("XT_TEST_NO_RAR").is_none() {
            assert!(
                std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--exact", "caps::tests::rar_without_helper"])
                    .env("XT_TEST_NO_RAR", "1")
                    .env("PATH", "")
                    .status()
                    .unwrap()
                    .success()
            );
            return;
        }
        let caps = Caps::load(None).unwrap();
        assert_eq!(
            caps.why_not(Format::Rar, Feature::Create).as_deref(),
            Some("Install rar to enable this operation")
        );
    }
}
