//! Import Dolphin's settings (settings backlog S39). Dolphin keeps them in `dolphinrc`, its
//! Trash and delete confirmations in KIO's `kiorc`, the view every folder starts with in
//! `view_properties/global/.directory`, Trash limits in `ktrashrc` and hidden service menus in
//! `kservicemenurc`. [`RULES`] maps each key that has an equivalent here onto [`Config`];
//! [`UNMATCHED`] names the ones that don't, so the import can say so.

use std::path::{Path, PathBuf};

use xx_core::config::{Config, FolderSize, OpenArchives, PreviewType, SplitClose, Startup};

use crate::kde::KdeGlobals;

/// Dolphin's files, parsed. A missing file is empty.
#[derive(Debug, Default)]
pub struct Dolphin {
    pub rc: KdeGlobals,
    pub kio: KdeGlobals,
    pub view: KdeGlobals,
    pub trash: KdeGlobals,
    pub menus: KdeGlobals,
    /// Whether any of the files was there.
    pub found: bool,
}

impl Dolphin {
    /// The user's files, from `$XDG_CONFIG_HOME` and `$XDG_DATA_HOME`.
    pub fn read() -> Self {
        let config = crate::xdg::config_home();
        let global = crate::xdg::data_home().join("dolphin/view_properties/global/.directory");
        Self::read_from(
            &config.join("dolphinrc"),
            &config.join("kiorc"),
            &global,
            &config.join("ktrashrc"),
            &config.join("kservicemenurc"),
        )
    }

    pub fn read_from(rc: &Path, kio: &Path, view: &Path, trash: &Path, menus: &Path) -> Self {
        let mut found = false;
        let mut read = |file: &Path| match std::fs::read_to_string(file) {
            Ok(text) => {
                found = true;
                KdeGlobals::parse(&text)
            }
            Err(_) => KdeGlobals::default(),
        };
        Self {
            rc: read(rc),
            kio: read(kio),
            view: read(view),
            trash: read(trash),
            menus: read(menus),
            found,
        }
    }
}

/// A Dolphin setting with an equivalent here: `apply` sets it in the config and answers
/// whether Dolphin's files have it; `shown` reads the setting back for the report.
pub struct Rule {
    /// The setting's name in xxplorer's Settings.
    pub setting: &'static str,
    /// Where Dolphin keeps it, for the tests and the docs.
    pub source: &'static str,
    apply: fn(&Dolphin, &mut Config, &Path) -> bool,
    shown: fn(&Config) -> String,
}

/// A Dolphin setting with no equivalent here yet: `(file, group, key, what it is)`.
pub const UNMATCHED: &[(&str, &str, &str, &str)] = &[
    (
        "dolphinrc",
        "General",
        "ShowFullPath",
        "the full path in the title bar",
    ),
    (
        "dolphinrc",
        "General",
        "EditableUrl",
        "an always-editable location bar",
    ),
    (
        "dolphinrc",
        "General",
        "ShowStatusBar",
        "hiding the status bar",
    ),
    (
        "dolphinrc",
        "General",
        "ShowZoomSlider",
        "the status bar's zoom slider",
    ),
    (
        "dolphinrc",
        "General",
        "ShowSpaceInfo",
        "the status bar's free space",
    ),
    (
        "dolphinrc",
        "General",
        "FilterBar",
        "the filter bar at startup",
    ),
    (
        "dolphinrc",
        "General",
        "RenameInline",
        "renaming in a dialog",
    ),
    (
        "dolphinrc",
        "General",
        "ShowSelectionToggle",
        "selection check marks",
    ),
    (
        "dolphinrc",
        "General",
        "OpenNewTabAfterLastTab",
        "where new tabs open",
    ),
    (
        "dolphinrc",
        "General",
        "UseTabForSwitchingSplitView",
        "Tab to switch panes",
    ),
    (
        "dolphinrc",
        "General",
        "GlobalViewProps",
        "one view for all folders",
    ),
    (
        "dolphinrc",
        "General",
        "ShowCopyMoveMenu",
        "Copy To and Move To in menus",
    ),
    (
        "dolphinrc",
        "General",
        "ConfirmClosingTerminalRunningProgram",
        "asking before closing a terminal panel",
    ),
];

fn yes(value: Option<&str>) -> Option<bool> {
    match value?.trim() {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        _ => None,
    }
}

fn general(d: &Dolphin, key: &str) -> Option<bool> {
    yes(d.rc.get("General", key))
}

fn on_off(on: bool) -> String {
    if on { "on" } else { "off" }.to_owned()
}

/// A folder as Dolphin writes it: `file:///path`, `~/path` or a plain path.
fn folder(url: &str, home: &Path) -> Option<PathBuf> {
    let url = url.trim();
    let path = if let Some(rest) = url.strip_prefix("file://") {
        PathBuf::from(percent_decode(rest))
    } else if url == "~" {
        home.to_owned()
    } else if let Some(rest) = url.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(url)
    };
    path.is_absolute().then_some(path)
}

/// `%20` and the like, as bytes (names are bytes; a broken escape stays as it is).
fn percent_decode(text: &str) -> std::ffi::OsString {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            )
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    #[cfg(unix)]
    return std::os::unix::ffi::OsStringExt::from_vec(out);
    #[cfg(not(unix))]
    String::from_utf8_lossy(&out).into_owned().into()
}

/// The thumbnail sizes the settings pane offers, in MB.
const LIMITS_MB: [u32; 7] = [1, 10, 50, 100, 250, 500, 1000];

/// Bytes, as the nearest size the pane offers.
fn limit_mb(bytes: &str) -> Option<u32> {
    let mb = bytes.trim().parse::<u64>().ok()? as f64 / (1024. * 1024.);
    LIMITS_MB.into_iter().min_by(|a, b| {
        (f64::from(*a) - mb)
            .abs()
            .total_cmp(&(f64::from(*b) - mb).abs())
    })
}

/// Dolphin's thumbnail plugins for each kind (KIO's `*thumbnail` names).
const PLUGINS: &[(PreviewType, &[&str])] = &[
    (
        PreviewType::Images,
        &[
            "imagethumbnail",
            "jpegthumbnail",
            "svgthumbnail",
            "exrthumbnail",
        ],
    ),
    (PreviewType::Video, &["ffmpegthumbs"]),
    (
        PreviewType::Pdf,
        &[
            "gsthumbnail",
            "popplerthumbnail",
            "ebookthumbnail",
            "djvuthumbnail",
        ],
    ),
    (PreviewType::Fonts, &["fontthumbnail"]),
    (PreviewType::Text, &["textthumbnail"]),
    (
        PreviewType::Office,
        &["opendocumentthumbnail", "officethumbnail"],
    ),
];

pub const RULES: &[Rule] = &[
    Rule {
        setting: "Start with",
        source: "dolphinrc [General] RememberOpenedTabs, HomeUrl",
        apply: |d, c, home| match general(d, "RememberOpenedTabs") {
            Some(true) => {
                c.general.startup = Startup::Session;
                true
            }
            Some(false) => {
                let url = d.rc.get("General", "HomeUrl").unwrap_or("~");
                c.general.startup = match folder(url, home) {
                    Some(path) if path != home => Startup::Folder(path),
                    _ => Startup::Home,
                };
                true
            }
            None => false,
        },
        shown: |c| match &c.general.startup {
            Startup::Session => "the last session's windows and tabs".to_owned(),
            Startup::Home => "the home folder".to_owned(),
            Startup::Folder(path) => path.display().to_string(),
        },
    },
    Rule {
        setting: "Split view at startup",
        source: "dolphinrc [General] SplitView",
        apply: |d, c, _| {
            general(d, "SplitView")
                .map(|on| c.general.startup_split = on)
                .is_some()
        },
        shown: |c| on_off(c.general.startup_split),
    },
    Rule {
        setting: "Closing split view",
        source: "dolphinrc [General] CloseActiveSplitView",
        apply: |d, c, _| {
            (general(d, "CloseActiveSplitView").map(|active| {
                c.general.split_close = if active {
                    SplitClose::Active
                } else {
                    SplitClose::Inactive
                };
            }))
            .is_some()
        },
        shown: |c| match c.general.split_close {
            SplitClose::Active => "closes the active pane".to_owned(),
            SplitClose::Inactive => "closes the other pane".to_owned(),
        },
    },
    Rule {
        setting: "Tooltips",
        source: "dolphinrc [General] ShowToolTips",
        apply: |d, c, _| {
            general(d, "ShowToolTips")
                .map(|on| c.tooltips = on)
                .is_some()
        },
        shown: |c| on_off(c.tooltips),
    },
    Rule {
        setting: "Ask before closing a window with tabs",
        source: "dolphinrc [General] ConfirmClosingMultipleTabs",
        apply: |d, c, _| {
            (general(d, "ConfirmClosingMultipleTabs"))
                .map(|on| c.general.confirm_close_tabs = on)
                .is_some()
        },
        shown: |c| on_off(c.general.confirm_close_tabs),
    },
    Rule {
        setting: "Names (sorting)",
        source: "dolphinrc [General] SortingChoice",
        apply: |d, c, _| {
            let (natural, case) = match d.rc.get("General", "SortingChoice").map(str::trim) {
                Some("NaturalSorting" | "0") => (true, c.general.case_sensitive),
                Some("CaseInsensitiveSorting" | "1") => (false, false),
                Some("CaseSensitiveSorting" | "2") => (false, true),
                _ => return false,
            };
            c.general.natural_sort = natural;
            c.general.case_sensitive = case;
            true
        },
        shown: |c| match (c.general.natural_sort, c.general.case_sensitive) {
            (true, _) => "natural (2 before 10)".to_owned(),
            (false, true) => "alphabetical, capitals first".to_owned(),
            (false, false) => "alphabetical".to_owned(),
        },
    },
    Rule {
        setting: "Archives (double-click)",
        source: "dolphinrc [General] BrowseThroughArchives",
        apply: |d, c, _| {
            (general(d, "BrowseThroughArchives").map(|browse| {
                c.archives.open = if browse {
                    OpenArchives::Browse
                } else {
                    OpenArchives::App
                };
            }))
            .is_some()
        },
        shown: |c| match c.archives.open {
            OpenArchives::Browse => "opened like a folder".to_owned(),
            OpenArchives::App => "opened in their app".to_owned(),
        },
    },
    Rule {
        setting: "Folder sizes",
        source: "dolphinrc [ContentDisplay] DirectorySizeMode or DirectorySizeCount",
        apply: |d, c, _| {
            let mode =
                d.rc.get("ContentDisplay", "DirectorySizeMode")
                    .map(str::trim);
            let count = yes(d.rc.get("ContentDisplay", "DirectorySizeCount"))
                .or_else(|| general(d, "DirectorySizeCount"));
            c.general.folder_size = match (mode, count) {
                (Some("ContentCount"), _) | (None, Some(true)) => FolderSize::Items,
                (Some("ContentSize"), _) | (None, Some(false)) => FolderSize::Size,
                (Some("None"), _) => FolderSize::None,
                _ => return false,
            };
            true
        },
        shown: |c| c.general.folder_size.token().to_owned(),
    },
    Rule {
        setting: "Thumbnails up to",
        source: "dolphinrc [PreviewSettings] MaximumSize",
        apply: |d, c, _| {
            (d.rc
                .get("PreviewSettings", "MaximumSize")
                .and_then(limit_mb))
            .map(|mb| c.previews.local_limit_mb = mb)
            .is_some()
        },
        shown: |c| format!("{} MB", c.previews.local_limit_mb),
    },
    Rule {
        setting: "Thumbnails on shares",
        source: "dolphinrc [PreviewSettings] MaximumRemoteSize",
        apply: |d, c, _| {
            let Some(bytes) = d.rc.get("PreviewSettings", "MaximumRemoteSize") else {
                return false;
            };
            match limit_mb(bytes) {
                _ if bytes.trim() == "0" => c.previews.remote = false,
                Some(mb) => {
                    c.previews.remote = true;
                    c.previews.remote_limit_mb = mb;
                }
                None => return false,
            }
            true
        },
        shown: |c| match c.previews.remote {
            true => format!("up to {} MB", c.previews.remote_limit_mb),
            false => "off".to_owned(),
        },
    },
    Rule {
        setting: "Thumbnail kinds",
        source: "dolphinrc [PreviewSettings] Plugins",
        apply: |d, c, _| {
            let Some(plugins) = d.rc.get("PreviewSettings", "Plugins") else {
                return false;
            };
            let plugins: Vec<&str> = plugins.split(',').map(str::trim).collect();
            for (kind, names) in PLUGINS {
                c.previews
                    .set_shows(*kind, names.iter().any(|n| plugins.contains(n)));
            }
            c.previews.folders = plugins.contains(&"directorythumbnail");
            true
        },
        shown: |c| {
            let mut on: Vec<&str> = (PLUGINS.iter())
                .filter(|(kind, _)| c.previews.shows(*kind))
                .map(|(kind, _)| kind.token())
                .collect();
            if c.previews.folders {
                on.push("folders");
            }
            if on.is_empty() {
                "none".to_owned()
            } else {
                on.join(", ")
            }
        },
    },
    Rule {
        setting: "Ask before moving to the Trash",
        source: "kiorc [Confirmations] ConfirmTrash",
        apply: |d, c, _| {
            (yes(d.kio.get("Confirmations", "ConfirmTrash")))
                .map(|on| c.general.confirm_trash = on)
                .is_some()
        },
        shown: |c| on_off(c.general.confirm_trash),
    },
    Rule {
        setting: "Ask before deleting permanently",
        source: "kiorc [Confirmations] ConfirmDelete",
        apply: |d, c, _| {
            (yes(d.kio.get("Confirmations", "ConfirmDelete")))
                .map(|on| c.general.confirm_delete = on)
                .is_some()
        },
        shown: |c| on_off(c.general.confirm_delete),
    },
    Rule {
        setting: "Ask before emptying the Trash",
        source: "kiorc [Confirmations] ConfirmEmptyTrash",
        apply: |d, c, _| {
            (yes(d.kio.get("Confirmations", "ConfirmEmptyTrash")))
                .map(|on| c.general.confirm_empty_trash = on)
                .is_some()
        },
        shown: |c| on_off(c.general.confirm_empty_trash),
    },
    Rule {
        setting: "Hidden items",
        source: "view_properties/global/.directory [Dolphin] HiddenFilesShown",
        apply: |d, c, _| {
            (yes(d.view.get("Dolphin", "HiddenFilesShown")))
                .map(|on| c.hidden.show = on)
                .is_some()
        },
        shown: |c| if c.hidden.show { "shown" } else { "hidden" }.to_owned(),
    },
    Rule {
        setting: "Folders first",
        source: "view_properties/global/.directory [Dolphin] SortFoldersFirst",
        apply: |d, c, _| {
            (yes(d.view.get("Dolphin", "SortFoldersFirst")))
                .map(|on| c.general.folders_first = on)
                .is_some()
        },
        shown: |c| on_off(c.general.folders_first),
    },
    Rule {
        setting: "Hidden items last",
        source: "view_properties/global/.directory [Dolphin] SortHiddenLast",
        apply: |d, c, _| {
            (yes(d.view.get("Dolphin", "SortHiddenLast")))
                .map(|on| c.hidden.last = on)
                .is_some()
        },
        shown: |c| on_off(c.hidden.last),
    },
];

/// What an import did: the settings it changed (name and new value), and what Dolphin has
/// that xxplorer doesn't.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub changed: Vec<(&'static str, String)>,
    pub unmatched: Vec<String>,
    /// Whether any of Dolphin's files was there.
    pub found: bool,
}

/// Map Dolphin's settings onto `config` (S39). Settings Dolphin's files don't have keep their
/// value here; so do those already the same.
pub fn import(dolphin: &Dolphin, config: &mut Config, home: &Path) -> Report {
    let mut report = Report {
        found: dolphin.found,
        ..Report::default()
    };
    for rule in RULES {
        let before = (rule.shown)(config);
        if (rule.apply)(dolphin, config, home) {
            let after = (rule.shown)(config);
            if after != before {
                report.changed.push((rule.setting, after));
            }
        }
    }
    for (_, group, key, what) in UNMATCHED {
        if dolphin.rc.get(group, key).is_some() {
            report.unmatched.push(format!("{what} ({key})"));
        }
    }
    let limited: Vec<&str> = (dolphin.trash.groups().into_iter())
        .filter(|g| {
            ["UseTimeLimit", "UseSizeLimit"]
                .iter()
                .any(|k| yes(dolphin.trash.get(g, k)) == Some(true))
        })
        .collect();
    if !limited.is_empty() {
        report
            .unmatched
            .push(format!("Trash limits on {} (ktrashrc)", limited.join(", ")));
    }
    // Context menu entries hidden in kservicemenurc need no import: xxplorer reads that file
    // each time it builds the menu (S34, `crate::servicemenus::hidden_by_dolphin`).
    report
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn dolphin(rc: &str, kio: &str, view: &str, trash: &str, menus: &str) -> Dolphin {
        Dolphin {
            rc: KdeGlobals::parse(rc),
            kio: KdeGlobals::parse(kio),
            view: KdeGlobals::parse(view),
            trash: KdeGlobals::parse(trash),
            menus: KdeGlobals::parse(menus),
            found: true,
        }
    }

    #[test]
    fn every_mapped_key_lands_in_the_config() {
        let home = Path::new("/home/u");
        // Each the opposite of xxplorer's default, so every rule changes something.
        let last = Config::default().hidden.last;
        let d = dolphin(
            "[General]\nRememberOpenedTabs=false\nHomeUrl=file:///home/u/My%20Work\nSplitView=true\n\
             CloseActiveSplitView=true\nShowToolTips=false\nConfirmClosingMultipleTabs=true\n\
             SortingChoice=CaseSensitiveSorting\nBrowseThroughArchives=false\nShowStatusBar=false\n\n\
             [ContentDisplay]\nDirectorySizeMode=ContentSize\n\n\
             [PreviewSettings]\nPlugins=imagethumbnail,fontthumbnail,directorythumbnail\n\
             MaximumSize=5242880\nMaximumRemoteSize=104857600\n",
            "[Confirmations]\nConfirmTrash=true\nConfirmDelete=false\nConfirmEmptyTrash=false\n",
            &format!(
                "[Dolphin]\nHiddenFilesShown=true\nSortFoldersFirst=false\nSortHiddenLast={}\n",
                !last
            ),
            "[/home/u/.local/share/Trash]\nDays=7\nUseTimeLimit=true\n",
            "[Show]\ncompressfileitemaction=false\nopenTerminalHere=true\n",
        );
        let mut c = Config::default();
        let report = import(&d, &mut c, home);
        assert_eq!(c.general.startup, Startup::Folder("/home/u/My Work".into()));
        assert!(c.general.startup_split);
        assert_eq!(c.general.split_close, SplitClose::Active);
        assert!(!c.tooltips);
        assert!(c.general.confirm_close_tabs);
        assert!(!c.general.natural_sort && c.general.case_sensitive);
        assert_eq!(c.archives.open, OpenArchives::App);
        assert_eq!(c.general.folder_size, FolderSize::Size);
        assert_eq!(
            c.previews.local_limit_mb, 1,
            "5 MB is nearest 1 of the pane's sizes"
        );
        assert!(c.previews.remote);
        assert_eq!(c.previews.remote_limit_mb, 100);
        assert!(c.previews.shows(PreviewType::Images) && c.previews.shows(PreviewType::Fonts));
        assert!(!c.previews.shows(PreviewType::Video));
        assert!(
            c.previews.shows(PreviewType::Archives),
            "kinds Dolphin has no plugin for stay"
        );
        assert!(c.previews.folders);
        assert!(c.general.confirm_trash && !c.general.confirm_delete);
        assert!(!c.general.confirm_empty_trash);
        assert!(c.hidden.show && c.hidden.last != last && !c.general.folders_first);
        assert_eq!(report.changed.len(), RULES.len(), "{:#?}", report.changed);
        assert_eq!(report.unmatched.len(), 2, "{:#?}", report.unmatched);
        assert!(report.unmatched[0].contains("ShowStatusBar"));
        assert!(report.unmatched[1].contains("Trash limits"));
    }

    #[test]
    fn missing_keys_and_same_values_change_nothing() {
        let d = Dolphin::default();
        let mut c = Config::default();
        let report = import(&d, &mut c, Path::new("/home/u"));
        assert_eq!(c, Config::default());
        assert_eq!(report, Report::default());
        let d = dolphin(
            "[General]\nShowToolTips=true\nRememberOpenedTabs=false\nHomeUrl=~\n",
            "",
            "",
            "",
            "",
        );
        let report = import(&d, &mut c, Path::new("/home/u"));
        assert_eq!(c.general.startup, Startup::Home);
        assert_eq!(
            report.changed,
            [("Start with", "the home folder".to_owned())]
        );
        assert!(c.tooltips, "already on: not listed");
    }

    #[test]
    fn folders_and_sizes_read_as_dolphin_writes_them() {
        let home = Path::new("/home/u");
        assert_eq!(folder("~/Music", home), Some("/home/u/Music".into()));
        assert_eq!(
            folder("file:///srv/caf%C3%A9", home),
            Some("/srv/café".into())
        );
        assert_eq!(folder("smb://nas/share", home), None, "only local folders");
        assert_eq!(limit_mb("0"), Some(1));
        assert_eq!(limit_mb("314572800"), Some(250));
        assert_eq!(limit_mb("x"), None);
        let rules: Vec<&str> = RULES.iter().map(|r| r.setting).collect();
        let mut unique = rules.clone();
        unique.dedup();
        assert_eq!(unique.len(), rules.len());
    }
}
