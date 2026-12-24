//! File-type classes for the treemap's colours and legend (plan-ncdu.md §5.3). A class comes
//! from the extension, unless the file sits inside a folder that says more: anything below
//! `target/`, `node_modules/` or `.cache/` is build output or cache, and anything below
//! container or VM storage is that. Decided once per file at scan time, without reading files.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Class {
    #[default]
    Other,
    Video,
    Audio,
    Image,
    Archive,
    DiskImage,
    Document,
    Code,
    Build,
    Executable,
    Database,
    Vm,
    #[cfg(windows)]
    OnlineOnly,
}

impl Class {
    pub const COUNT: usize = 12 + cfg!(windows) as usize;
    pub const ALL: [Class; Class::COUNT] = [
        Class::Video,
        Class::Audio,
        Class::Image,
        Class::Archive,
        Class::DiskImage,
        Class::Document,
        Class::Code,
        Class::Build,
        Class::Executable,
        Class::Database,
        Class::Vm,
        #[cfg(windows)]
        Class::OnlineOnly,
        Class::Other,
    ];

    pub fn from_u8(v: u8) -> Self {
        Class::ALL
            .into_iter()
            .find(|c| *c as u8 == v)
            .unwrap_or(Class::Other)
    }

    /// The class's data colour on the map and in the legend (plan-ncdu.md §5.3; D3 tunes the
    /// palette against both themes). Not chrome: chrome colours come from the theme.
    pub fn rgb(self) -> [u8; 3] {
        match self {
            Class::Video => [0x4e, 0x79, 0xa7],
            Class::Audio => [0xf2, 0x8e, 0x2b],
            Class::Image => [0x59, 0xa1, 0x4f],
            Class::Archive => [0xb0, 0x7a, 0xa1],
            Class::DiskImage => [0xed, 0xc9, 0x48],
            Class::Document => [0x76, 0xb7, 0xb2],
            Class::Code => [0xff, 0x9d, 0xa7],
            Class::Build => [0x9c, 0x75, 0x5f],
            Class::Executable => [0x5f, 0x8f, 0xd6],
            Class::Database => [0xd3, 0x72, 0x95],
            Class::Vm => [0x8c, 0xd1, 0x7d],
            Class::Other => [0xba, 0xb0, 0xac],
            #[cfg(windows)]
            Class::OnlineOnly => [0x77, 0x95, 0xaf],
        }
    }

    /// The colour on light map backgrounds: the same hues, darker, so each is at least 3:1
    /// against the light themes' backgrounds (VM moves to olive to stay apart from Images).
    pub fn rgb_light(self) -> [u8; 3] {
        match self {
            Class::Video => [0x4e, 0x79, 0xa7],
            Class::Audio => [0xb6, 0x60, 0x0b],
            Class::Image => [0x48, 0x82, 0x40],
            Class::Archive => [0xa1, 0x60, 0x8f],
            Class::DiskImage => [0x8e, 0x72, 0x0e],
            Class::Document => [0x43, 0x7f, 0x7a],
            Class::Code => [0xe9, 0x00, 0x18],
            Class::Build => [0x92, 0x6e, 0x59],
            Class::Executable => [0x3a, 0x75, 0xcd],
            Class::Database => [0xc6, 0x47, 0x75],
            Class::Vm => [0x5d, 0x6d, 0x1e],
            Class::Other => [0x81, 0x71, 0x6b],
            #[cfg(windows)]
            Class::OnlineOnly => [0x48, 0x67, 0x83],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Class::Video => "Video",
            Class::Audio => "Audio",
            Class::Image => "Images",
            Class::Archive => "Archives & packages",
            Class::DiskImage => "Disk images",
            Class::Document => "Documents",
            Class::Code => "Code & text",
            Class::Build => "Build output & caches",
            Class::Executable => "Programs & libraries",
            Class::Database => "Databases",
            Class::Vm => "VMs & containers",
            Class::Other => "Other",
            #[cfg(windows)]
            Class::OnlineOnly => "Online only",
        }
    }

    /// The class a folder named `name` gives everything below it, if any.
    pub fn of_folder(name: &[u8]) -> Option<Class> {
        match name {
            b"target" | b"node_modules" | b".cache" | b"__pycache__" | b".gradle" | b".m2"
            | b".npm" | b".cargo" | b".rustup" | b"build" | b".next" | b".venv" | b"venv"
            | b".tox" | b"dist" | b".ccache" | b".sccache" => Some(Class::Build),
            b"docker" | b"containers" | b"libvirt" | b".vagrant" | b"VirtualBox VMs"
            | b".docker" | b"flatpak" => Some(Class::Vm),
            _ => None,
        }
    }

    /// A file's class from its name alone.
    pub fn of_file(name: &[u8]) -> Class {
        let Some(dot) = name.iter().rposition(|&b| b == b'.') else {
            return Class::Other;
        };
        if dot == 0 {
            return Class::Other;
        }
        let ext = name[dot + 1..].to_ascii_lowercase();
        // Versioned shared libraries: libfoo.so.1.2
        if name.windows(4).any(|w| w == b".so.") {
            return Class::Executable;
        }
        match ext.as_slice() {
            b"mkv" | b"mp4" | b"m4v" | b"avi" | b"mov" | b"webm" | b"wmv" | b"flv" | b"mpg"
            | b"mpeg" | b"m2ts" | b"mts" | b"vob" | b"ogv" | b"3gp" => Class::Video,
            b"mp3" | b"flac" | b"ogg" | b"opus" | b"m4a" | b"m4b" | b"aac" | b"wav" | b"wma"
            | b"alac" | b"ape" | b"aiff" | b"mka" => Class::Audio,
            b"jpg" | b"jpeg" | b"png" | b"gif" | b"webp" | b"avif" | b"heic" | b"heif" | b"bmp"
            | b"tif" | b"tiff" | b"svg" | b"raw" | b"cr2" | b"cr3" | b"nef" | b"arw" | b"dng"
            | b"psd" | b"xcf" | b"kra" | b"ico" | b"jxl" => Class::Image,
            b"zip" | b"7z" | b"rar" | b"tar" | b"gz" | b"tgz" | b"bz2" | b"xz" | b"zst" | b"lz"
            | b"lz4" | b"lzma" | b"cab" | b"deb" | b"rpm" | b"apk" | b"pkg" | b"cbz" | b"cbr"
            | b"jar" | b"whl" | b"crate" | b"appimage" | b"flatpakref" | b"snap" => Class::Archive,
            b"iso" | b"img" | b"dmg" | b"bin" | b"cue" | b"nrg" | b"squashfs" | b"sfs" => {
                Class::DiskImage
            }
            b"qcow2" | b"qcow" | b"vdi" | b"vmdk" | b"vhd" | b"vhdx" | b"ova" | b"ovf" => Class::Vm,
            b"pdf" | b"epub" | b"mobi" | b"azw3" | b"djvu" | b"doc" | b"docx" | b"odt" | b"rtf"
            | b"xls" | b"xlsx" | b"ods" | b"ppt" | b"pptx" | b"odp" | b"pages" | b"numbers"
            | b"key" | b"tex" | b"cbt" => Class::Document,
            b"rs" | b"c" | b"h" | b"cc" | b"cpp" | b"hpp" | b"py" | b"js" | b"mjs" | b"ts"
            | b"tsx" | b"jsx" | b"go" | b"java" | b"kt" | b"swift" | b"rb" | b"php" | b"sh"
            | b"zsh" | b"bash" | b"lua" | b"zig" | b"hs" | b"ml" | b"cs" | b"dart" | b"scala"
            | b"txt" | b"md" | b"rst" | b"json" | b"toml" | b"yaml" | b"yml" | b"xml" | b"html"
            | b"css" | b"scss" | b"csv" | b"tsv" | b"log" | b"ini" | b"conf" | b"cfg" | b"sql" => {
                Class::Code
            }
            b"o" | b"obj" | b"a" | b"rlib" | b"rmeta" | b"d" | b"pyc" | b"class" | b"pch"
            | b"gch" | b"tmp" | b"cache" | b"lock" => Class::Build,
            b"so" | b"dll" | b"exe" | b"msi" | b"dylib" | b"elf" | b"out" | b"wasm" | b"ko" => {
                Class::Executable
            }
            b"db" | b"sqlite" | b"sqlite3" | b"mdb" | b"accdb" | b"ldb" | b"wal" | b"frm"
            | b"ibd" | b"realm" => Class::Database,
            _ => Class::Other,
        }
    }

    /// A file's class: its folder context if any, else its name. `.ts` is both TypeScript and
    /// an MPEG transport stream; 4 MiB and over is taken as video.
    pub fn of(name: &[u8], size: u64, context: Option<Class>) -> Class {
        if let Some(c) = context {
            return c;
        }
        let class = Class::of_file(name);
        if class == Class::Code && size >= 4 << 20 && name.to_ascii_lowercase().ends_with(b".ts") {
            return Class::Video;
        }
        class
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensions_and_folder_context() {
        assert_eq!(Class::of_file(b"Movie.MKV"), Class::Video);
        assert_eq!(Class::of_file(b"disk.qcow2"), Class::Vm);
        assert_eq!(Class::of_file(b"libssl.so.3"), Class::Executable);
        assert_eq!(
            Class::of_file(b".bashrc"),
            Class::Other,
            "a dotfile has no extension"
        );
        assert_eq!(Class::of_file(b"README"), Class::Other);
        assert_eq!(
            Class::of_file(b"\xff\xfe.flac"),
            Class::Audio,
            "bytes, not UTF-8"
        );
        assert_eq!(Class::of_folder(b"node_modules"), Some(Class::Build));
        assert_eq!(Class::of(b"index.js", 10, Some(Class::Build)), Class::Build);
        assert_eq!(Class::of(b"index.js", 10, None), Class::Code);
        assert_eq!(Class::of(b"app.ts", 2_000, None), Class::Code);
        assert_eq!(Class::of(b"show.TS", 900 << 20, None), Class::Video);
        for c in Class::ALL {
            assert_eq!(Class::from_u8(c as u8), c);
        }
    }
}
