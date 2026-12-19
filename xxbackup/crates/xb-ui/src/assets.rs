// Ported from xxtract crates/xt-ui/src/assets.rs @ 2a7f19a07d; keep in step.
//! Icons for GPUI. Use `svg().path(Icon::Restore.path())` for a tintable mask.
//! The full-colour application mark is also the freedesktop launcher icon.

use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

macro_rules! icons {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum Icon { $($variant),+ }

        impl Icon {
            pub const ALL: &[Self] = &[$(Self::$variant),+];

            pub const fn path(self) -> &'static str {
                match self {
                    $(Self::$variant => concat!("icons/", $name, ".svg")),+
                }
            }

            fn bytes(self) -> &'static [u8] {
                match self {
                    $(Self::$variant => include_bytes!(concat!("../../../assets/icons/", $name, ".svg"))),+
                }
            }
        }
    };
}

icons! {
    App => "dev.xxbackup.Xxbackup",
    Overview => "overview",
    Plans => "plans",
    Snapshots => "snapshots",
    Restore => "restore",
    Repositories => "repositories",
    Jobs => "jobs",
    Hosts => "hosts",
    Reports => "reports",
    Settings => "settings",
    Search => "search",
    Backup => "backup",
    Minimize => "minimize",
    Maximize => "maximize",
    RestoreWindow => "restore-window",
    Close => "close",
    Diff => "diff",
    Mount => "mount",
    Download => "download",
    Copy => "copy",
    Check => "check",
    Replicate => "replicate",
    Add => "add",
    Prune => "prune",
    Unlock => "unlock",
    Key => "key",
    Print => "print",
    Rotate => "rotate",
    Folder => "folder",
    Database => "database",
    Terminal => "terminal",
    File => "file",
    DryRun => "dry-run",
    Save => "save",
    Background => "background",
    ChevronRight => "chevron-right",
    ChevronDown => "chevron-down",
}

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(Icon::ALL
            .iter()
            .find(|icon| icon.path() == path)
            .map(|icon| Cow::Borrowed(icon.bytes())))
    }

    fn list(&self, prefix: &str) -> Result<Vec<SharedString>> {
        Ok(Icon::ALL
            .iter()
            .map(|icon| icon.path())
            .filter(|path| path.starts_with(prefix))
            .map(SharedString::from)
            .collect())
    }
}
