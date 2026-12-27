//! Addresses, paths and links that are typed, dropped or given on the command line.
#![no_main]

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use xx_core::path_codec;
use xx_sys::network::Server;
use xxplorer_fuzz::fuzz_target;

fuzz_target!(|bytes: &[u8]| {
    if let Ok(path) = path_codec::decode(bytes) {
        assert_eq!(path_codec::encode(&path).unwrap(), bytes);
    }
    if let Ok(paths) = path_codec::decode_list(bytes) {
        assert_eq!(path_codec::encode_list(&paths).unwrap(), bytes);
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    if let Ok(path) = path_codec::decode_text(text) {
        assert_eq!(path_codec::encode_text(&path).unwrap(), text);
    }
    let _ = xx_desktop::address::Command::parse(text);
    let _ = xx_desktop::places::parse_location(text, Path::new("/home/me"));
    let _ = Server::parse_typed(text);
    let _ = xx_core::servers::has_password(text);
    let _ = xx_core::name_pattern::NamePattern::parse(text);
    let _ = xx_sys::link_dnd::from_paths(&[PathBuf::from(text)]);
    let _ = xx_core::names::split_extension(OsStr::new(text));
    if let Some((pattern, name)) = text.split_once('\n') {
        let _ = xx_desktop::glob::matches(pattern, name);
    }
    #[cfg(windows)]
    windows(text);
});

#[cfg(windows)]
fn windows(text: &str) {
    use xx_core::windows_path;
    let _ = xx_sys::windows_cli::resolve_open_argument(OsStr::new(text));
    let _ = windows_path::validate_persisted_path(Path::new(text));
    let _ = windows_path::display_folder(Path::new(text));
    let _ = windows_path::ordinary(PathBuf::from(text));
    // What it makes of a name must be one that Windows takes.
    if let Ok(name) = windows_path::usable_name(OsStr::new(text)) {
        windows_path::validate_new_name(&name).unwrap();
    }
}
