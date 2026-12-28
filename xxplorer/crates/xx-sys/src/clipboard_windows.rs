//! File clipboard shared with Explorer.

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, ensure};
use image::codecs::bmp::BmpDecoder;
use image::{DynamicImage, ImageFormat};
use xx_core::windows_path::usable_name;
use xx_winapi::clipboard::{self, Picture};
use xx_winapi::virtual_files::{self, Source};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileClipboard {
    pub paths: Vec<PathBuf>,
    pub cut: bool,
}

pub fn publish(selection: &FileClipboard) -> anyhow::Result<()> {
    ensure!(!selection.paths.is_empty(), "No selected files");
    clipboard::put_files(&selection.paths, selection.cut)
        .context("Could not write to the clipboard")
}

pub fn publish_text(text: &str) -> anyhow::Result<()> {
    clipboard::put_text(text).context("Could not write to the clipboard")
}

pub fn read() -> anyhow::Result<FileClipboard> {
    let files = clipboard::files().context("Could not read the clipboard")?;
    let (paths, cut) = files.context("Clipboard contains no files")?;
    ensure!(
        paths.iter().all(|path| path.is_absolute()),
        "Invalid clipboard filename"
    );
    Ok(FileClipboard { paths, cut })
}

/// The picture or the text on the clipboard, to paste as a new file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Contents {
    pub bytes: Vec<u8>,
    pub extension: &'static str,
}

impl Contents {
    pub fn is_text(&self) -> bool {
        self.extension == "txt"
    }
}

/// Files that a program offers without having them on disk, such as an attachment in Outlook
/// (WIN-D02). They are written to a private folder first, whose items this returns: pasting copies
/// those like any other. Their program may take long to give them.
pub fn receive_files() -> anyhow::Result<Vec<PathBuf>> {
    receive_into(&received()?)?.context("Clipboard contains no files")
}

/// Whether there is something for [`receive_files`].
pub fn offers_files() -> bool {
    virtual_files::on_clipboard()
}

/// The folder of what was received.
pub(crate) fn received() -> anyhow::Result<PathBuf> {
    Ok(xx_core::dirs::windows::local_app_dir()?.join("received"))
}

/// How long what was received is kept: the job that copies it may have to wait.
const KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);

fn receive_into(folder: &Path) -> anyhow::Result<Option<Vec<PathBuf>>> {
    let taken = virtual_files::with_clipboard(|source| keep(source, folder));
    taken.context("Could not get the copied files from their program")
}

/// Write what `source` offers into a new folder in `folder`, and return the items in it.
pub(crate) fn keep(source: &Source, folder: &Path) -> io::Result<Vec<PathBuf>> {
    fs::create_dir_all(folder)?;
    forget_old(folder);
    let own = tempfile::Builder::new()
        .prefix("received-")
        .tempdir_in(folder)?;
    let items = write_all(source, own.path())?;
    // From here on `forget_old` removes it.
    let _ = own.keep();
    Ok(items)
}

fn forget_old(folder: &Path) {
    let old = |entry: &fs::DirEntry| {
        let made = entry.metadata().and_then(|about| about.modified());
        made.is_ok_and(|at| at.elapsed().is_ok_and(|age| age > KEPT))
    };
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if old(&entry) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// Write what `source` offers into `folder`, which is empty, and return the items in it.
fn write_all(source: &Source, folder: &Path) -> io::Result<Vec<PathBuf>> {
    let from_internet = source.zone().is_some_and(|zone| zone >= 3);
    let mut items = Vec::new();
    for (index, item) in source.items().iter().enumerate() {
        let parts = parts(&item.name)?;
        let (name, folders) = parts.split_last().ok_or(io::ErrorKind::InvalidData)?;
        let mut path = folder.to_owned();
        let mut place = |path: PathBuf| {
            if path.parent() == Some(folder) && !items.contains(&path) {
                items.push(path.clone());
            }
            path
        };
        for name in folders {
            path = place(path.join(name));
            make_folder(&path)?;
        }
        if item.folder {
            make_folder(&place(path.join(name)))?;
            continue;
        }
        let (path, mut file) = new_file(&path, name)?;
        let path = place(path);
        source.write(index, &mut file, || Ok(()))?;
        if from_internet {
            let mut mark = path.into_os_string();
            mark.push(":Zone.Identifier");
            fs::write(mark, "[ZoneTransfer]\r\nZoneId=3\r\n")?;
        }
        if let Some(modified) = item.modified {
            file.set_modified(modified)?;
        }
    }
    Ok(items)
}

/// The folders and the name in what a program calls its file. It can't lead out of a folder, and
/// what Windows doesn't take in a name becomes `_`.
fn parts(name: &OsStr) -> io::Result<Vec<OsString>> {
    let wide: Vec<u16> = name.encode_wide().collect();
    let separator = |&unit: &u16| unit == u16::from(b'\\') || unit == u16::from(b'/');
    wide.split(separator)
        .map(|part| {
            usable_name(&OsString::from_wide(part)).map_err(|error| {
                let name = name.to_string_lossy();
                io::Error::new(io::ErrorKind::InvalidData, format!("{name}: {error}"))
            })
        })
        .collect()
}

fn make_folder(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => Ok(()),
        made => made,
    }
}

/// A new file in `folder`. Two messages in Outlook can have the same name: the second is
/// "name (2)".
fn new_file(folder: &Path, name: &OsStr) -> io::Result<(PathBuf, File)> {
    let (stem, extension) = xx_core::names::split_extension(name);
    for number in 1..10_000 {
        let mut named = stem.to_owned();
        if number > 1 {
            named.push(format!(" ({number})"));
        }
        if let Some(extension) = extension {
            named.push(".");
            named.push(extension);
        }
        let path = folder.join(named);
        match File::create_new(&path) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            made => return made.map(|file| (path, file)),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

/// The picture on the clipboard as a PNG file.
fn picture() -> Option<Vec<u8>> {
    let bitmap = match clipboard::picture().ok()?? {
        Picture::Png(bytes) => return Some(bytes),
        Picture::Bitmap(bitmap) => bitmap,
    };
    let decoder = BmpDecoder::new_without_file_header(io::Cursor::new(bitmap)).ok()?;
    let mut png = Vec::new();
    DynamicImage::from_decoder(decoder)
        .ok()?
        .write_to(&mut io::Cursor::new(&mut png), ImageFormat::Png)
        .ok()?;
    Some(png)
}

/// None for a list of files, which pastes as files.
pub fn read_contents() -> Option<Contents> {
    if clipboard::files().ok()?.is_some() {
        return None;
    }
    if let Some(bytes) = picture() {
        return Some(Contents {
            bytes,
            extension: "png",
        });
    }
    let text = clipboard::text().ok()??;
    (!text.is_empty()).then(|| Contents {
        bytes: text.into_bytes(),
        extension: "txt",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use xx_winapi::virtual_files::testing::{offer, offer_from_shell};

    /// One test: the clipboard is the whole session's.
    #[test]
    fn what_is_not_on_disk_is_received() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let folder = root.join("received");
        let receive = || receive_into(&folder);
        let names = |items: &[PathBuf]| -> Vec<String> {
            let name = |item: &PathBuf| item.file_name().unwrap().to_str().unwrap().to_owned();
            items.iter().map(name).collect()
        };

        // As Outlook and remote desktops do.
        let long = vec![7; 300_000];
        let offered: [(&str, Option<&[u8]>); 7] = [
            ("RE: Sommar \u{2600}.msg", Some(b"first")),
            ("re: sommar \u{2600}.msg", Some(b"second")),
            ("Album", None),
            ("Album\\deep", None),
            ("Album\\deep\\big.bin", Some(&long)),
            ("not/said\\before.txt", Some(b"x")),
            ("nothing.txt", Some(b"")),
        ];
        let items = offer(&offered, Some(3), receive).unwrap().unwrap().unwrap();
        assert_eq!(
            names(&items),
            [
                "RE_ Sommar \u{2600}.msg",
                "re_ sommar \u{2600} (2).msg",
                "Album",
                "not",
                "nothing.txt"
            ]
        );
        assert_eq!(fs::read(&items[0]).unwrap(), b"first");
        assert_eq!(fs::read(&items[1]).unwrap(), b"second");
        assert_eq!(fs::read(items[2].join("deep/big.bin")).unwrap(), long);
        assert_eq!(fs::read(items[3].join("said/before.txt")).unwrap(), b"x");
        assert_eq!(fs::read(&items[4]).unwrap(), b"");
        let mark = |item: &Path| fs::read_to_string(format!("{}:Zone.Identifier", item.display()));
        assert!(mark(&items[0]).unwrap().contains("ZoneId=3"));

        // A name that leads elsewhere, and nothing stays.
        let before = fs::read_dir(&folder).unwrap().count();
        for name in ["..\\out.txt", "a\\..\\..\\out.txt", "\\out.txt", ""] {
            assert!(
                offer(&[(name, Some(b"x"))], None, receive)
                    .unwrap()
                    .is_err()
            );
        }
        assert_eq!(fs::read_dir(&folder).unwrap().count(), before);
        assert!(!root.join("out.txt").exists());
        // The colon of a drive, or of a second stream, is no such thing here.
        let colon = [("C:out.txt:hidden", Some(&b"x"[..]))];
        let items = offer(&colon, None, receive).unwrap().unwrap().unwrap();
        assert_eq!(names(&items), ["C_out.txt_hidden"]);
        assert!(mark(&items[0]).is_err());

        // From inside a zip folder, by the Shell itself.
        let zip = root.join("archive.zip");
        fs::write(&zip, include_bytes!("../tests/data/two.zip")).unwrap();
        let plain = |path: &Path| PathBuf::from(path.to_str().unwrap().trim_start_matches(r"\\?\"));
        let inside = [plain(&zip).join("hello.txt"), plain(&zip).join("Folder")];
        let items = offer_from_shell(&inside, || {
            assert!(virtual_files::on_clipboard());
            receive()
        });
        let items = items.unwrap().unwrap().unwrap();
        assert_eq!(names(&items), ["hello.txt", "Folder"]);
        assert_eq!(fs::read(&items[0]).unwrap(), b"hello\n");
        assert_eq!(fs::read(items[1].join("inner.txt")).unwrap(), b"inner\n");

        // Files on disk are no such files, and neither is text.
        publish(&FileClipboard {
            paths: vec![plain(&zip)],
            cut: false,
        })
        .unwrap();
        assert!(receive().unwrap().is_none());
        publish_text("words").unwrap();
        assert!(!virtual_files::on_clipboard());
        assert_eq!(read_contents().unwrap().extension, "txt");

        // A red picture of two by one, as Paint copies it.
        let mut bitmap = Vec::new();
        for (value, bytes) in [(40, 4), (2, 4), (1, 4), (1, 2), (24, 2), (0, 4), (8, 4)] {
            bitmap.extend(&u32::to_le_bytes(value)[..bytes]);
        }
        bitmap.extend([0; 16]);
        bitmap.extend([0, 0, 255, 0, 0, 255, 0, 0]);
        clipboard::put_bitmap(&bitmap).unwrap();
        let contents = read_contents().unwrap();
        assert_eq!(contents.extension, "png");
        let picture = image::load_from_memory(&contents.bytes).unwrap().to_rgb8();
        assert_eq!(picture.dimensions(), (2, 1));
        assert_eq!(picture.get_pixel(1, 0).0, [255, 0, 0]);
    }
}
