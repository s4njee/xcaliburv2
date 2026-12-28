//! Files as the Shell's own item lists (`Shell IDList Array`), which some programs read instead of
//! a list of paths.

use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr::null_mut;

use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows_sys::Win32::UI::Shell::{
    Common::ITEMIDLIST, ILGetSize, ILIsParent, SHParseDisplayName,
};

/// Each item is looked up on its disk, so a very large selection is left to the list of paths.
const MOST: usize = 1000;

/// The end of a list, which alone is the desktop, above everything.
const END: [u8; 2] = [0, 0];

/// COM on this thread, until dropped.
struct Com;

impl Com {
    fn new() -> Option<Self> {
        // SAFETY: a thread may ask again, and each success is paired with one `CoUninitialize`.
        (unsafe { CoInitializeEx(null_mut(), COINIT_APARTMENTTHREADED as u32) } >= 0)
            .then_some(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: made only after `CoInitializeEx` succeeded on this thread.
        unsafe { CoUninitialize() };
    }
}

/// `path` as the Shell's list, from the desktop down.
fn absolute(path: &std::path::Path) -> Option<Vec<u8>> {
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut list: *mut ITEMIDLIST = null_mut();
    // SAFETY: the name is NUL-terminated and outlives the call. The list it makes is as long as
    // `ILGetSize` says, is copied, and is freed once.
    unsafe {
        if SHParseDisplayName(name.as_ptr(), null_mut(), &mut list, 0, null_mut()) < 0
            || list.is_null()
        {
            return None;
        }
        let bytes =
            std::slice::from_raw_parts(list.cast::<u8>(), ILGetSize(list) as usize).to_vec();
        CoTaskMemFree(list.cast());
        Some(bytes)
    }
}

/// Where the last item of a list begins. None if the list is empty or cut short.
fn last(list: &[u8]) -> Option<usize> {
    let (mut at, mut last) = (0, None);
    loop {
        let size = usize::from(u16::from_ne_bytes(*list.get(at..)?.first_chunk()?));
        if size == 0 {
            return last;
        }
        if size < END.len() {
            return None;
        }
        last = Some(at);
        at += size;
    }
}

/// Whether `list` is right inside `folder`. The Shell says so: its items have dates and the like in
/// them, which may differ from one time to the next.
fn is_inside(folder: &[u8], list: &[u8]) -> bool {
    // SAFETY: both are whole lists with their END, and a list needs no alignment.
    unsafe { ILIsParent(folder.as_ptr().cast(), list.as_ptr().cast(), 1) != 0 }
}

/// `lists` as `CIDA` has them: how many, where each begins, their folder, then each within it.
fn array(lists: &[Vec<u8>]) -> Option<Vec<u8>> {
    let first = lists.first()?;
    let folder: Vec<u8> = first[..last(first)?].iter().copied().chain(END).collect();
    let mut parts = if lists.iter().all(|list| is_inside(&folder, list)) {
        vec![&folder[..]]
    } else {
        // Items of several folders are given from the desktop down.
        vec![&END[..]]
    };
    let together = parts[0] != END;
    for list in lists {
        parts.push(if together { &list[last(list)?..] } else { list });
    }
    let mut bytes = u32::try_from(lists.len()).ok()?.to_ne_bytes().to_vec();
    let mut start = size_of::<u32>() * (parts.len() + 1);
    for part in &parts {
        bytes.extend(u32::try_from(start).ok()?.to_ne_bytes());
        start += part.len();
    }
    parts.iter().for_each(|part| bytes.extend(*part));
    Some(bytes)
}

/// `paths` for the clipboard. None if the Shell doesn't know one of them, or if asking could take
/// long: on a server, or for very many. The list of paths is there for all of these.
pub(crate) fn of(paths: &[PathBuf]) -> Option<Vec<u8>> {
    if paths.len() > MOST || paths.iter().any(|path| crate::volumes::is_remote(path)) {
        return None;
    }
    let _com = Com::new()?;
    let lists: Option<Vec<_>> = paths.iter().map(|path| absolute(path)).collect();
    array(&lists?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::UI::Shell::SHGetPathFromIDListW;

    /// The paths in a `CIDA`, and whether they are given within one folder.
    pub(crate) fn paths(bytes: &[u8]) -> (Vec<PathBuf>, bool) {
        let number = |n: usize| u32::from_ne_bytes(*bytes[n * 4..].first_chunk().unwrap()) as usize;
        let list = |n: usize| {
            let list = &bytes[number(n + 1)..];
            let end = last(list).map_or(0, |last| {
                last + usize::from(u16::from_ne_bytes(*list[last..].first_chunk().unwrap()))
            });
            &list[..end]
        };
        let found = (1..=number(0)).map(|n| {
            // As aligned as the Shell's own.
            let whole: Vec<u8> = [list(0), list(n), &END].concat();
            let mut aligned = vec![0u64; whole.len().div_ceil(8)];
            let mut path = [0u16; 260];
            // SAFETY: the copy fits, the list ends in END, and the path has the size asked for.
            unsafe {
                std::ptr::copy_nonoverlapping(
                    whole.as_ptr(),
                    aligned.as_mut_ptr().cast(),
                    whole.len(),
                );
                assert_ne!(
                    SHGetPathFromIDListW(aligned.as_ptr().cast(), path.as_mut_ptr()),
                    0
                );
            }
            let end = path.iter().position(|&unit| unit == 0).unwrap();
            PathBuf::from(OsString::from_wide(&path[..end]))
        });
        (found.collect(), !list(0).is_empty())
    }

    #[test]
    fn a_list_cut_short_is_refused() {
        assert_eq!(last(&[3, 0, 7, 4, 0, 1, 2, 0, 0]), Some(3));
        for wrong in [&[][..], &[0, 0], &[3, 0, 7], &[9, 0, 1, 0, 0], &[1, 0, 0]] {
            assert_eq!(last(wrong), None, "{wrong:?}");
        }
    }
}
