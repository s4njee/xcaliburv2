//! The file scanner only traverses local volumes with a stable identity.
use crate::tree::{DeviceId, FileId};

#[derive(Clone, Debug, Default)]
pub struct MountTable {
    windows: Option<(DeviceId, FileId)>,
}

impl MountTable {
    pub fn current() -> Self {
        Self {
            windows: xx_winapi::directory::disk_usage::installation_identity().ok(),
        }
    }

    pub fn same_fs(&self, root: DeviceId, device: DeviceId) -> bool {
        root == device
    }

    /// The drive or share `path` is on.
    pub fn top_of_path(&self, path: &std::path::Path) -> std::path::PathBuf {
        path.ancestors().last().unwrap_or(path).to_path_buf()
    }

    pub fn is_kernel_fs(&self, _: DeviceId) -> bool {
        false
    }

    pub(crate) fn is_windows_installation(&self, device: DeviceId, file: FileId) -> bool {
        self.windows == Some((device, file))
    }
}
