//! Drags out of Ark, KDE's archiver.
//!
//! Ark doesn't offer the dragged files as a `text/uri-list`. It offers the D-Bus name and
//! object path of an `org.kde.ark.DndExtract` service, and the drop target asks it to
//! extract the selection into a folder (`extractSelectedFilesTo`), as KIO's DropJob does for
//! Dolphin. Ark then extracts with its own progress and overwrite prompts.
//!
//! GPUI has no payload for that. xxplorer's patched GPUI (`scripts/patch-gpui.sh`) hands it
//! over as one `ExternalPaths` entry that can never be a real path: NUL,
//! `x-kde-ark-dndextract`, NUL, the service, NUL, the object path. `from_paths` reads it
//! back. Without the patch, Ark's drag is refused before it reaches the app, as before.

use std::path::PathBuf;

const MARKER: &[u8] = b"\0x-kde-ark-dndextract\0";

/// Is this drop an Ark drag (well formed or not)? Used to keep a malformed marker away from
/// code that would treat it as a file.
pub fn is_ark_marker(paths: &[PathBuf]) -> bool {
    paths
        .iter()
        .any(|path| path.as_os_str().as_encoded_bytes().starts_with(MARKER))
}

#[cfg(unix)]
mod bus;
#[cfg(unix)]
pub use bus::*;
