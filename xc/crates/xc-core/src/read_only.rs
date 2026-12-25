//! The formats that xc only reads, through libarchive.

/// One of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadOnly {
    /// Its name, such as `cpio`.
    pub name: &'static str,
    /// The usual endings of file names.
    pub extensions: &'static [&'static str],
    /// The media type of such a file.
    pub mime: &'static str,
    /// What a file starts with. Empty when something else tells.
    magic: &'static [&'static [u8]],
    /// The program that libarchive runs to decompress it, unless it was built to do that itself.
    pub helper: Option<&'static str>,
}

const fn format(
    name: &'static str,
    extensions: &'static [&'static str],
    mime: &'static str,
    magic: &'static [&'static [u8]],
) -> ReadOnly {
    ReadOnly {
        name,
        extensions,
        mime,
        magic,
        helper: None,
    }
}

const fn with_program(mut format: ReadOnly, program: &'static str) -> ReadOnly {
    format.helper = Some(program);
    format
}

/// All of them. One that starts like another comes before it.
pub(crate) const ALL: &[ReadOnly] = &[
    format(
        "Debian package",
        &[".deb"],
        "application/vnd.debian.binary-package",
        &[b"!<arch>\ndebian-binary"],
    ),
    format(
        "ar",
        &[".ar", ".a"],
        "application/x-archive",
        &[b"!<arch>\n"],
    ),
    format(
        "RPM package",
        &[".rpm"],
        "application/x-rpm",
        &[b"\xed\xab\xee\xdb"],
    ),
    format(
        "cpio",
        &[".cpio"],
        "application/x-cpio",
        &[b"070701", b"070702", b"070707", b"\xc7\x71", b"\x71\xc7"],
    ),
    format(
        "Cabinet",
        &[".cab"],
        "application/vnd.ms-cab-compressed",
        &[b"MSCF"],
    ),
    format("LHA", &[".lha", ".lzh"], "application/x-lha", &[]),
    format("XAR", &[".xar", ".pkg"], "application/x-xar", &[b"xar!"]),
    format("ISO 9660", &[".iso"], "application/vnd.efi.iso", &[]),
    format(
        "tar.lz",
        &[".tar.lz"],
        "application/x-lzip-compressed-tar",
        &[b"LZIP"],
    ),
    format(
        "tar.lzma",
        &[".tar.lzma", ".tlz"],
        "application/x-lzma-compressed-tar",
        &[],
    ),
    format(
        "tar.Z",
        &[".tar.z", ".taz"],
        "application/x-tarz",
        &[b"\x1f\x9d"],
    ),
    with_program(
        format(
            "tar.lzo",
            &[".tar.lzo", ".tzo"],
            "application/x-tzo",
            &[b"\x89LZO\0\r\n\x1a"],
        ),
        "lzop",
    ),
    with_program(
        format(
            "tar.lrz",
            &[".tar.lrz", ".tlrz"],
            "application/x-lrzip-compressed-tar",
            &[b"LRZI"],
        ),
        "lrzip",
    ),
    with_program(
        format(
            "tar.grz",
            &[".tar.grz"],
            "application/octet-stream",
            &[b"GRZipII\0"],
        ),
        "grzip",
    ),
];

fn named(name: &str) -> Option<&'static ReadOnly> {
    ALL.iter().find(|format| format.name == name)
}

/// The format of a file that starts with `prefix`. An ISO 9660 image can't be told by its start.
pub(crate) fn detect(prefix: &[u8]) -> Option<&'static ReadOnly> {
    let magic = |format: &&ReadOnly| format.magic.iter().any(|magic| prefix.starts_with(magic));
    ALL.iter()
        .find(magic)
        .or_else(|| is_lha(prefix).then(|| named("LHA")).flatten())
        .or_else(|| is_lzma(prefix).then(|| named("tar.lzma")).flatten())
}

fn is_lha(prefix: &[u8]) -> bool {
    prefix.get(2..7).is_some_and(|method| {
        (method.starts_with(b"-lh") || method.starts_with(b"-lz")) && method.ends_with(b"-")
    })
}

/// Whether a file that starts like this is in the format of the old lzma program, which has no
/// signature: its usual properties, then the size of the dictionary, which is a power of two or
/// that and a half. In a tar whose first name is `]` there are only zeros.
fn is_lzma(prefix: &[u8]) -> bool {
    let [0x5d, size @ ..] = prefix else {
        return false;
    };
    let Some(size) = size.first_chunk().map(|size| u32::from_le_bytes(*size)) else {
        return false;
    };
    size >= 1 << 12 && (size.is_power_of_two() || size % 3 == 0 && (size / 3).is_power_of_two())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::Format;

    #[test]
    fn each_format_is_known_by_its_start() {
        for format in ALL {
            for magic in format.magic {
                assert_eq!(detect(magic), Some(format));
                // Only this many bytes are looked at before an archive is opened.
                let start = &magic[..magic.len().min(8)];
                assert_eq!(Format::detect(start), Format::ReadOnly, "{}", format.name);
            }
        }
        assert_eq!(detect(b"\x20\0-lh5-").unwrap().name, "LHA");
        for size in [1u32 << 12, 1 << 23, 3 << 19, 1 << 26] {
            let start = [&[0x5d][..], &size.to_le_bytes(), &[0xff; 3]].concat();
            assert_eq!(detect(&start).unwrap().name, "tar.lzma");
        }
        for tar in [&b"]\0\0\0\0\0\0\0"[..], b"]abcdefg", b"name.txt", b"]", b""] {
            assert_eq!(detect(tar), None);
        }
    }
}
