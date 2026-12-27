//! Windows: files dropped or pasted from other programs, and shortcuts. Does nothing elsewhere.
#![no_main]

use xxplorer_fuzz::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    #[cfg(windows)]
    {
        let _ = xx_winapi::virtual_files::describe(bytes);
        let file = tempfile::Builder::new().suffix(".lnk").tempfile().unwrap();
        std::fs::write(file.path(), bytes).unwrap();
        let _ = xx_winapi::shortcut::targets(&[file.path().to_owned()]);
    }
    #[cfg(not(windows))]
    let _ = bytes;
});
