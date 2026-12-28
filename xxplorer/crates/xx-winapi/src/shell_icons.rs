//! The icons Windows draws for files, folders and drives (WIN-S05), without a shortcut's arrow.

use std::io;
use std::path::Path;

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::HBITMAP;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    IShellItem, IShellItemImageFactory, SHCreateItemFromIDList, SHCreateItemFromParsingName,
    SHSimpleIDListFromPath, SIIGBF_ICONONLY,
};
use windows::core::{Interface, PCWSTR};

use crate::openers::{Picture, failed, own_apartment, wide};
use crate::thumbnails::Bitmap;

/// The icon of the item at `path`, at most `size` pixels wide and high. The Shell may open a
/// program for the icon in it, and what a shortcut leads to.
pub fn of_item(path: &Path, size: u32) -> io::Result<Picture> {
    let path = wide(crate::shell_item::ordinary(path)?.as_os_str());
    let _apartment = own_apartment();
    // SAFETY: the path ends with a NUL.
    let item = unsafe { SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None) };
    draw(&item.map_err(failed)?, size)
}

struct IdList(*mut ITEMIDLIST);

impl Drop for IdList {
    fn drop(&mut self) {
        // SAFETY: the Shell allocated it for us, and it is freed once.
        unsafe { CoTaskMemFree(Some(self.0.cast())) };
    }
}

/// The icon files with `extension` have, or those without one. No file is read.
pub fn of_type(extension: Option<&std::ffi::OsStr>, size: u32) -> io::Result<Picture> {
    let mut name = std::ffi::OsString::from(r"C:\file");
    if let Some(extension) = extension {
        name.push(".");
        name.push(extension);
    }
    let name = wide(&name);
    let _apartment = own_apartment();
    // SAFETY: the name ends with a NUL. The list is only a name, of an item that needn't be there,
    // and `IdList` frees it after the item made of it.
    let (_list, item) = unsafe {
        let list = SHSimpleIDListFromPath(PCWSTR(name.as_ptr()));
        if list.is_null() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let list = IdList(list);
        let item: IShellItem = SHCreateItemFromIDList(list.0).map_err(failed)?;
        (list, item)
    };
    draw(&item, size)
}

fn draw(item: &IShellItem, size: u32) -> io::Result<Picture> {
    let wanted = SIZE {
        cx: size.clamp(1, 256) as i32,
        cy: size.clamp(1, 256) as i32,
    };
    let factory: IShellItemImageFactory = item.cast().map_err(failed)?;
    // SAFETY: a live item; the bitmap is ours to delete.
    let bitmap: HBITMAP = unsafe { factory.GetImage(wanted, SIIGBF_ICONONLY) }.map_err(failed)?;
    Bitmap(bitmap).read(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(picture: &Picture) -> usize {
        let pixels = picture.pixels.as_chunks::<4>().0;
        pixels.iter().filter(|pixel| pixel[3] > 200).count()
    }

    #[test]
    fn items_and_types_have_icons() {
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let folder = tempfile::tempdir().unwrap();
        for size in [32, 48, 256] {
            let notepad = of_item(&system.join("notepad.exe"), size).unwrap();
            let plain = of_item(folder.path(), size).unwrap();
            let drive = of_item(Path::new(r"C:\"), size).unwrap();
            let text = of_type(Some("txt".as_ref()), size).unwrap();
            let unknown = of_type(Some("no such type".as_ref()), size).unwrap();
            let none = of_type(None, size).unwrap();
            for picture in [&notepad, &plain, &drive, &text, &unknown, &none] {
                assert_eq!((picture.width, picture.height), (size, size));
                let part = seen(picture) as f64 / f64::from(size * size);
                assert!((0.1..1.0).contains(&part), "{size}: {part}");
            }
            let all = [&notepad.pixels, &plain.pixels, &drive.pixels, &text.pixels];
            for (n, one) in all.iter().enumerate() {
                assert!(all[..n].iter().all(|other| other != one), "{size}: {n}");
            }
            assert!(unknown.pixels == none.pixels);
        }
        assert!(of_item(&folder.path().join("gone"), 32).is_err());
    }
}
