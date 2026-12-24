//! Settings in `~/.config/xxplorer/config.toml` (plan §4.5): human-editable, so saving changes
//! only the keys the settings pane sets and keeps the owner's comments, layout and any keys this
//! version doesn't know. A file that doesn't parse is never overwritten.
//!
//! ```toml
//! [appearance]
//! theme = "blackbird" # blackbird, blackbird-light, dark, light, high-contrast or system
//! accent = "#e5484d" # a colour, plasma (the desktop's accent colour) or theme
//! badges = "blue"    # the cloud and lock badges: blue or metal
//! corners = "rounded" # rounded, or sharp (square corners everywhere)
//! density = "comfortable" # comfortable, or compact (shorter rows, tighter tiles and sidebar)
//! scale = "plasma"   # "plasma" (follow Plasma's font size) or a percentage, 80 to 160
//!
//! [behaviour]
//! system_quick_look = false    # Mac: Space opens Apple's Quick Look panel (MAC-Q2)
//! click = "plasma"   # plasma (System Settings' choice), single or double
//! tooltips = true    # show a file's preview and details after hovering it
//!
//! typing = "select" # select (jump to the typed name), filter (filter the folder) or
//!                    # search (filter, and search below the folder after a pause)
//!
//! drop = "menu"      # dropping with no key held: menu, move, or auto (move on the same disk,
//!                    # copy to another; S22). Items from other apps are always copied
//! spring_loading = "normal" # how long a drag rests on a folder to open it: off, short, normal
//!                    # or long
//! select_toggles = "single-click" # check marks on icons: single-click (while a single click
//!                    # opens, on the item under the pointer), always or never (S25)
//!
//! [toolbar]
//! buttons = ["view", "search", "split"] # the header's own buttons, in order: also new-folder
//!                    # and terminal (UI-24). Search stays on its key when hidden.
//!
//! [privacy]
//! record_recent = true # count the folders visited, and on a Mac tell the system which files were
//!                    # opened here (S36)
//! recent_by_activity = false # Plasma: recent items without those of other activities (B25)
//!
//! [search]
//! index = "auto"     # auto (Spotlight or Baloo where it indexes the folder, plocate for
//!                    # searches of home or above, else a live walk), spotlight, baloo, plocate
//!                    # or walk (never an index)
//! # Where a search starts from (S35); its own menu changes these for the pane.
//! scope = "here"     # here (the folder) or everywhere (This Mac; the home folder on Linux)
//! content = false    # look for typed words inside files too, not only in names
//! archives = false   # look at the names inside archives too, in folder searches
//! hidden = "follow-view" # follow-view (as the folder shows them), include or exclude
//! exclude = []       # names to pass over, with what is in such folders: ["node_modules"]
//!
//! [view]
//! dates = "relative" # relative ("Today, 14:02") or absolute
//! date_format = "locale" # full dates: locale, iso (2026-12-01 14:02) or a strftime pattern for
//!                    # the date, such as "%d/%m/%Y" (S6)
//! clock = "locale"   # locale, 24-hour or 12-hour
//! default_mode = "last"        # what folders with no view of their own open in (S16): last
//!                              # (the view used last), list, icons, columns or gallery
//! default_icon_size = 64       # with a mode chosen: icon view's icons, 32 to 512 px
//! default_list_icon_size = 16  # the list and column views' icons, 16 to 96 px
//! default_columns = ["modified", "size", "kind"] # the list view's columns after Name
//! icon_label_lines = 1         # lines an icon's name may wrap to, 1 to 4 (S18)
//! icon_spacing = "normal"      # between the icon view's icons: normal, close or wide (MAC-A14)
//! expandable_folders = false   # arrows that open folders in place in the list view (S17)
//! match_contents = false       # folders with no view of their own that are mostly pictures,
//!                              # music or videos open in that type's view (V21)
//!
//! [general]                    # settings backlog S10
//! startup = "session"          # session (reopen the last windows), home, or a folder's path
//! startup_split = false        # begin new windows in split view
//! menu_bar_item = false        # on a Mac: jobs, free space and recent folders in the menu bar (MAC-H10)
//! new_window_size = "last"     # last (that of the window used last) or default (S13)
//! title_full_path = false      # the window's title is the folder's whole path (S11)
//! location_editable = false    # the location bar is always a field, not breadcrumbs (S11)
//! terminal_app = "automatic"   # what Open Terminal Here starts: konsole, ghostty, iterm…
//!
//! [files]                      # hidden items (settings backlog S1)
//! show_hidden = false          # for folders without a Ctrl+H choice of their own
//! remember_hidden = "folder"   # folder (Ctrl+H per folder) or global
//! hidden_folders = "with-files" # with-files, or hide: dot-folders stay hidden under Ctrl+H
//! honour_hidden_file = true    # names in a folder's .hidden file are hidden
//! hidden_last = true           # sort hidden items after the others
//! hide_patterns = ["*~"]       # globs that count as hidden
//! system_files = false         # Mac: Ctrl+H also shows ._*, .DS_Store and the like (MAC-F6)
//! companion_files = true       # Mac: keep tags in ._* files on disks that can't store them
//! keep_pairs = false           # moving IMG_1.HEIC asks about IMG_1.MOV too (MAC-Q6)
//! git_status = true            # badges on changed, new and unknown items in a Git work tree
//! natural_sort = true          # "file2" before "file10" (S3)
//! case_sensitive = false       # "B" before "a" when true
//! folders_first = true         # for folders that haven't set their own
//! permissions = "symbolic"     # symbolic (drwxr-xr-x), numeric (755) or combined (S7)
//!
//! [preview]                    # the preview pane, F11 (settings backlog S19)
//! fields = ["kind", "size", "modified", "where"] # its rows, of: kind, size, created,
//!                              # modified, cloud, dimensions, duration, codecs, audio, taken,
//!                              # camera, pages, title, artist, album, track, authors, where,
//!                              # permissions. Left out: all of them
//! play_media = true            # audio and video play where the system can play them
//!
//! [menu]                       # the context menu (settings backlog S34)
//! hide = ["paste-from"]        # built-in items left out, by their ids in Settings
//! servicemenus_disabled = []   # service menu actions left out, by their action names, as
//!                              # Dolphin's kservicemenurc names them (also honoured)
//! show_delete = false          # Delete permanently next to Move to Trash
//!
//! [statusbar]                 # settings backlog S33
//! mode = "full"                # full (path, counts, free space, zoom), compact or hidden
//! zoom = true                  # the zoom slider, in the full bar
//! free_space = true            # "12 GB free"
//!
//! [sidebar]
//! zfs_datasets = false         # list the ZFS datasets inside a listed pool or dataset too
//! usage_bars = true            # a bar under each drive, how full it is
//! system_mounts = false        # Linux: /boot, /home and the other disk mounts left out
//! search_for = true            # "Search for": Documents, Images, Audio, Videos, Modified today
//! empty_drives = false         # Linux: card readers and disc drives with nothing in them
//! computer = true              # Mac, Locations (MAC-D3): the computer, then hard_disks,
//!                              # external_disks, disk_images and servers, each true or false
//!
//! [imager]                     # writing images to USB drives (plan-imager.md §10)
//! verify = true                # read the drive back and compare
//! eject_after = false          # eject the drive once it is written
//! check_sums = true            # check the image against SHA256SUMS and the like beside it
//!
//! [archives]                   # plan-extract.md §9
//! open = "browse"              # browse (the archive browser) or app (the default application)
//! extract_here = "smart"       # smart (one top item lands as is), folder (always a folder) or flat (never)
//! console = "verbose"          # verbose (a line per member) or summary
//! close_when_done = false      # the Extract dialog's checkbox, remembered
//! trash_archive_after = false  # Extract Here then moves the archive to the Trash
//! publish_damaged = true       # extract the good members when some fail their checksum
//! external_tools = "auto"      # auto (7-Zip/unrar for what libarchive can't read) or never
//! zip_encoding = "auto"        # auto, or an encoding for zip names not stored as UTF-8
//!
//! [diskusage]                  # plan-ncdu.md §10
//! size = "allocated"           # allocated (what deleting frees) or apparent
//! one_filesystem = true        # don't cross into other drives
//! hidden = "include"           # include hidden items, or follow (the [files] rules hide them)
//! exclude = []                 # globs not entered: names, or paths when they hold a "/"
//! colours = "type"             # type or age
//! cushions = true              # shaded tiles (always flat in high contrast)
//! labels = true                # folder names on the map
//! min_tile = 4                 # px; smaller items merge into their folder
//! cache_scans = true           # keep the last scan of each folder to show at once next time
//! threads = "auto"             # auto (min(32, 2 × CPUs)) or a number
//!
//! [downloads]                  # plan-downloads.md DL-03.8
//! streams = 4                  # connections per download, 1–16
//! at_once = 4                  # downloads running together, 1–16
//! per_server = 8               # connections to one server over all downloads, 1–64
//! speed_limit = 0              # KB per second over all downloads; 0 is no limit
//! folder = "~/Downloads"       # where links go when the folder in view can't take files
//! clear_finished = "never"     # never, quit (gone at the next start) or day (a day later)
//! toolbar_button = true        # the button; the panel stays in the menus and on its key
//! ```

use std::io::Write;
use std::path::Path;

use toml_edit::{DocumentMut, Item, Table};

use crate::hidden::{HiddenFolders, HiddenPrefs, Remember};

/// The colour theme (B27), Blackbird unless one is picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Theme {
    /// mkit dark when the desktop is dark, Metal Light when it is light.
    System,
    /// The Blackbird design system: dark, dense, one accent (2026-12-03).
    #[default]
    Blackbird,
    /// Blackbird's light version (BLACKBIRD, 2026-12-09).
    BlackbirdLight,
    /// mkit's shadcn dark.
    Dark,
    /// Metal Light: Finder's grey metal round white content.
    Light,
    /// Finder on macOS Tahoe, dark and light (2026-12-16).
    MacDark,
    MacLight,
    HighContrast,
}

impl Theme {
    pub const ALL: [Theme; 8] = [
        Theme::System,
        Theme::Blackbird,
        Theme::BlackbirdLight,
        Theme::Dark,
        Theme::Light,
        Theme::MacDark,
        Theme::MacLight,
        Theme::HighContrast,
    ];

    /// The value written in `config.toml`.
    pub fn token(self) -> &'static str {
        match self {
            Theme::System => "system",
            Theme::Blackbird => "blackbird",
            Theme::BlackbirdLight => "blackbird-light",
            Theme::Dark => "dark",
            Theme::Light => "light",
            Theme::MacDark => "macos-dark",
            Theme::MacLight => "macos-light",
            Theme::HighContrast => "high-contrast",
        }
    }

    /// A value from `config.toml`. "dark-chrome" (dark round light file views), dropped with
    /// BLACKBIRD (2026-12-09), reads as its nearest theme left, dark.
    pub fn from_token(token: &str) -> Option<Theme> {
        if token == "dark-chrome" {
            return Some(Theme::Dark);
        }
        Theme::ALL.into_iter().find(|t| t.token() == token)
    }

    pub fn label(self) -> &'static str {
        match self {
            Theme::System => "System",
            Theme::Blackbird => "Blackbird",
            Theme::BlackbirdLight => "Blackbird light",
            Theme::Dark => "Dark",
            Theme::Light => "Light",
            Theme::MacDark => "macOS dark",
            Theme::MacLight => "macOS light",
            Theme::HighContrast => "High contrast",
        }
    }
}

/// Where the accent colour comes from (B13), or one picked by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accent {
    /// Plasma's accent colour, when there is one; the theme's otherwise.
    Plasma,
    /// The theme's own.
    Theme,
    /// A colour picked in Settings, written `"#rrggbb"`.
    Custom([u8; 3]),
}

impl Default for Accent {
    fn default() -> Self {
        Self::RED
    }
}

impl Accent {
    /// The red that a new installation starts with, one of the pane's swatches.
    pub const RED: Accent = Accent::Custom([0xe5, 0x48, 0x4d]);

    /// The value written in `config.toml`: `"plasma"`, `"theme"` or `"#rrggbb"`.
    pub fn token(self) -> String {
        match self {
            Accent::Plasma => "plasma".into(),
            Accent::Theme => "theme".into(),
            Accent::Custom([r, g, b]) => format!("#{r:02x}{g:02x}{b:02x}"),
        }
    }

    pub fn from_token(token: &str) -> Option<Accent> {
        match token.trim() {
            "plasma" => Some(Accent::Plasma),
            "theme" => Some(Accent::Theme),
            other => parse_hex(other).map(Accent::Custom),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Accent::Plasma if cfg!(target_os = "macos") => "System",
            Accent::Plasma => "Plasma",
            Accent::Theme => "Theme",
            Accent::Custom(_) => "Custom",
        }
    }
}

/// How the cloud and lock badges are drawn (MAC-C2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BadgeStyle {
    #[default]
    Blue,
    /// Brushed metal outlines.
    Metal,
}

impl BadgeStyle {
    pub const ALL: [BadgeStyle; 2] = [BadgeStyle::Blue, BadgeStyle::Metal];

    pub fn token(self) -> &'static str {
        match self {
            BadgeStyle::Blue => "blue",
            BadgeStyle::Metal => "metal",
        }
    }

    pub fn from_token(token: &str) -> Option<BadgeStyle> {
        Self::ALL.into_iter().find(|s| s.token() == token)
    }

    pub fn label(self) -> &'static str {
        match self {
            BadgeStyle::Blue => "Blue",
            BadgeStyle::Metal => "Metal",
        }
    }
}

/// How tightly the window is spaced (S31): the theme's own spacing, or shorter rows, tighter
/// tiles and a tighter sidebar in any theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Density {
    #[default]
    Comfortable,
    Compact,
}

impl Density {
    pub const ALL: [Density; 2] = [Density::Comfortable, Density::Compact];

    pub fn token(self) -> &'static str {
        match self {
            Density::Comfortable => "comfortable",
            Density::Compact => "compact",
        }
    }

    pub fn from_token(token: &str) -> Option<Density> {
        Self::ALL.into_iter().find(|d| d.token() == token)
    }

    pub fn label(self) -> &'static str {
        match self {
            Density::Comfortable => "Comfortable",
            Density::Compact => "Compact",
        }
    }
}

/// The shape of the window's corners: the theme's rounding, or square everywhere (2026-12-14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Corners {
    #[default]
    Rounded,
    /// Square panels, rows, buttons, menus and bars; dots and switches stay round.
    Sharp,
}

impl Corners {
    pub const ALL: [Corners; 2] = [Corners::Rounded, Corners::Sharp];

    pub fn token(self) -> &'static str {
        match self {
            Corners::Rounded => "rounded",
            Corners::Sharp => "sharp",
        }
    }

    pub fn from_token(token: &str) -> Option<Corners> {
        Self::ALL.into_iter().find(|s| s.token() == token)
    }

    pub fn label(self) -> &'static str {
        match self {
            Corners::Rounded => "Rounded",
            Corners::Sharp => "Sharp",
        }
    }
}

/// The dark themes' backgrounds (2026-12-16): the theme's own, or all but black (under half the
/// theme's brightness) in plain grey or with a hue barely there, at most 2 levels of 255.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackgroundTint {
    #[default]
    Theme,
    Neutral,
    Blue,
    Violet,
    Green,
    Teal,
    Red,
    Brown,
}

impl BackgroundTint {
    pub const ALL: [BackgroundTint; 8] = [
        BackgroundTint::Theme,
        BackgroundTint::Neutral,
        BackgroundTint::Blue,
        BackgroundTint::Violet,
        BackgroundTint::Green,
        BackgroundTint::Teal,
        BackgroundTint::Red,
        BackgroundTint::Brown,
    ];

    pub fn token(self) -> &'static str {
        match self {
            BackgroundTint::Theme => "theme",
            BackgroundTint::Neutral => "neutral",
            BackgroundTint::Blue => "blue",
            BackgroundTint::Violet => "violet",
            BackgroundTint::Green => "green",
            BackgroundTint::Teal => "teal",
            BackgroundTint::Red => "red",
            BackgroundTint::Brown => "brown",
        }
    }

    pub fn from_token(token: &str) -> Option<BackgroundTint> {
        Self::ALL.into_iter().find(|t| t.token() == token)
    }

    pub fn label(self) -> &'static str {
        match self {
            BackgroundTint::Theme => "Theme's own",
            BackgroundTint::Neutral => "Neutral",
            BackgroundTint::Blue => "Blue",
            BackgroundTint::Violet => "Violet",
            BackgroundTint::Green => "Green",
            BackgroundTint::Teal => "Teal",
            BackgroundTint::Red => "Red",
            BackgroundTint::Brown => "Brown",
        }
    }

    /// The hue leaned toward, in degrees; None for the theme's own and for neutral grey.
    pub fn hue(self) -> Option<f32> {
        match self {
            BackgroundTint::Theme | BackgroundTint::Neutral => None,
            BackgroundTint::Blue => Some(220.),
            BackgroundTint::Violet => Some(265.),
            BackgroundTint::Green => Some(145.),
            BackgroundTint::Teal => Some(180.),
            BackgroundTint::Red => Some(0.),
            BackgroundTint::Brown => Some(28.),
        }
    }
}

/// `#rrggbb` (or `rrggbb`) as a colour.
pub fn parse_hex(text: &str) -> Option<[u8; 3]> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// The UI scale (B13): follow Plasma's general font size, or a fixed percentage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scale {
    #[default]
    Plasma,
    /// A percentage, [`Scale::MIN`]..=[`Scale::MAX`] in steps of [`Scale::STEP`].
    Percent(u16),
}

impl Scale {
    pub const MIN: u16 = 80;
    pub const MAX: u16 = 160;
    pub const STEP: u16 = 5;

    /// The nearest allowed percentage.
    pub fn percent(value: f64) -> Scale {
        let step = f64::from(Scale::STEP);
        let snapped =
            ((value / step).round() * step).clamp(f64::from(Scale::MIN), f64::from(Scale::MAX));
        Scale::Percent(snapped as u16)
    }
}

/// How items open (B14): as Plasma says, or always on a single or a double click.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Click {
    #[default]
    Plasma,
    Single,
    Double,
}

impl Click {
    pub const ALL: [Click; 3] = [Click::Plasma, Click::Single, Click::Double];

    pub fn token(self) -> &'static str {
        match self {
            Click::Plasma => "plasma",
            Click::Single => "single",
            Click::Double => "double",
        }
    }

    pub fn from_token(token: &str) -> Option<Click> {
        Click::ALL.into_iter().find(|c| c.token() == token)
    }

    pub fn label(self) -> &'static str {
        match self {
            Click::Plasma if cfg!(target_os = "macos") => "System",
            Click::Plasma => "Plasma",
            Click::Single => "Single click",
            Click::Double => "Double click",
        }
    }
}

/// The `config.toml` keys behind each section of the settings pane (S40), by the section's
/// token, as `(table, key)`. Resetting a section takes these out of the file, so they read as
/// their defaults; every other key and comment stays. `[gallery]` is not here: it records the
/// Gallery's folders and its own state rather than settings.
pub const SECTION_KEYS: &[(&str, &[(&str, &str)])] = &[
    (
        "appearance",
        &[
            ("appearance", "theme"),
            ("appearance", "accent"),
            ("appearance", "badges"),
            ("appearance", "corners"),
            ("appearance", "density"),
            ("appearance", "tint"),
            ("appearance", "scale"),
            ("appearance", "font"),
            ("appearance", "mono_font"),
        ],
    ),
    (
        "general",
        &[
            ("general", "startup"),
            ("general", "startup_split"),
            ("general", "menu_bar_item"),
            ("general", "external_open"),
            ("general", "tab_bar"),
            ("general", "terminal_app"),
            ("general", "middle_click"),
            ("general", "split_close"),
            ("toolbar", "buttons"),
            ("privacy", "record_recent"),
            ("privacy", "recent_by_activity"),
            ("general", "new_window_size"),
            ("general", "title_full_path"),
            ("general", "location_editable"),
            ("imager", "verify"),
            ("imager", "eject_after"),
            ("imager", "check_sums"),
        ],
    ),
    (
        "files",
        &[
            ("files", "show_hidden"),
            ("files", "remember_hidden"),
            ("files", "hidden_folders"),
            ("files", "honour_hidden_file"),
            ("files", "hidden_last"),
            ("files", "system_files"),
            ("files", "hide_patterns"),
        ],
    ),
    (
        "view",
        &[
            ("view", "dates"),
            ("view", "date_format"),
            ("view", "clock"),
            ("view", "default_mode"),
            ("view", "default_icon_size"),
            ("view", "default_list_icon_size"),
            ("view", "default_columns"),
            ("view", "icon_label_lines"),
            ("view", "icon_spacing"),
            ("view", "expandable_folders"),
            ("view", "match_contents"),
            ("files", "natural_sort"),
            ("files", "case_sensitive"),
            ("files", "folders_first"),
            ("files", "extensions"),
            ("files", "folder_size"),
            ("files", "size_units"),
            ("files", "permissions"),
            ("files", "companion_files"),
            ("files", "keep_pairs"),
            ("files", "git_status"),
            ("statusbar", "mode"),
            ("statusbar", "zoom"),
            ("statusbar", "free_space"),
            ("sidebar", "zfs_datasets"),
            ("sidebar", "usage_bars"),
            ("sidebar", "system_mounts"),
            ("sidebar", "empty_drives"),
            ("sidebar", "cloud"),
            ("sidebar", "cloud_apps"),
            ("sidebar", "airdrop"),
            ("sidebar", "search_for"),
            ("sidebar", "computer"),
            ("sidebar", "hard_disks"),
            ("sidebar", "external_disks"),
            ("sidebar", "disk_images"),
            ("sidebar", "servers"),
        ],
    ),
    (
        "behaviour",
        &[
            ("behaviour", "click"),
            ("behaviour", "tooltips"),
            ("behaviour", "tips"),
            ("behaviour", "typing"),
            ("behaviour", "rename"),
            ("behaviour", "rename_select"),
            ("behaviour", "drop"),
            ("behaviour", "spring_loading"),
            ("behaviour", "select_toggles"),
            ("search", "index"),
            ("search", "scope"),
            ("search", "content"),
            ("search", "archives"),
            ("search", "hidden"),
            ("search", "exclude"),
            ("confirm", "run_executables"),
        ],
    ),
    (
        "previews",
        &[
            ("previews", "enabled"),
            ("previews", "folders"),
            ("previews", "kind_badge"),
            ("previews", "local_limit_mb"),
            ("previews", "remote"),
            ("previews", "remote_limit_mb"),
            ("previews", "types"),
            ("behaviour", "system_quick_look"),
            ("preview", "fields"),
            ("preview", "play_media"),
        ],
    ),
    (
        "menu",
        &[
            ("menu", "hide"),
            ("menu", "servicemenus_disabled"),
            ("menu", "show_delete"),
        ],
    ),
    (
        "confirmations",
        &[
            ("confirm", "trash"),
            ("confirm", "cloud_trash"),
            ("confirm", "delete"),
            ("confirm", "empty_trash"),
            ("confirm", "close_tabs"),
        ],
    ),
    (
        "archives",
        &[
            ("archives", "open"),
            ("archives", "extract_here"),
            ("archives", "console"),
            ("archives", "close_when_done"),
            ("archives", "trash_archive_after"),
            ("archives", "publish_damaged"),
            ("archives", "external_tools"),
            ("archives", "zip_encoding"),
        ],
    ),
    (
        "diskusage",
        &[
            ("diskusage", "size"),
            ("diskusage", "one_filesystem"),
            ("diskusage", "hidden"),
            ("diskusage", "exclude"),
            ("diskusage", "colours"),
            ("diskusage", "cushions"),
            ("diskusage", "labels"),
            ("diskusage", "min_tile"),
            ("diskusage", "cache_scans"),
            ("diskusage", "threads"),
        ],
    ),
    (
        "downloads",
        &[
            ("downloads", "streams"),
            ("downloads", "at_once"),
            ("downloads", "per_server"),
            ("downloads", "speed_limit"),
            ("downloads", "folder"),
            ("downloads", "clear_finished"),
            ("downloads", "toolbar_button"),
        ],
    ),
];

/// The keys of the section `token` names (none for one without keys in this file).
pub fn section_keys(token: &str) -> &'static [(&'static str, &'static str)] {
    SECTION_KEYS
        .iter()
        .find(|(t, _)| *t == token)
        .map_or(&[], |(_, keys)| keys)
}

/// Where [`Config::reset`] keeps the file as it was: `config.toml.bak` beside it.
pub fn backup_of(file: &Path) -> std::path::PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".bak");
    std::path::PathBuf::from(name)
}

/// Everything read from `config.toml`. Missing keys take their defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub theme: Theme,
    pub accent: Accent,
    /// Whether `accent` is in the file or was picked, rather than the default.
    pub accent_chosen: bool,
    pub badges: BadgeStyle,
    /// Rounded or square corners on panels, rows, buttons and menus.
    pub corners: Corners,
    /// The theme's spacing, or compact (S31).
    pub density: Density,
    /// The dark themes' background tint (`appearance.tint`).
    pub tint: BackgroundTint,
    pub scale: Scale,
    /// The interface font family (`appearance.font`, S30); `None` is the theme's own.
    pub font: Option<String>,
    /// The monospace font family (`appearance.mono_font`); `None` is the theme's own.
    pub mono_font: Option<String>,
    pub click: Click,
    /// Hover tooltips on items (B15), on unless turned off.
    pub tooltips: bool,
    /// A tip line in empty folders (backlog-ui.md UI-41), on unless turned off.
    pub tips: bool,
    /// Dates in listings (B16).
    pub dates: crate::dates::DateStyle,
    /// Hidden items (`[files]`, settings backlog S1).
    pub hidden: HiddenPrefs,
    /// Archives (`[archives]`, plan-extract §9).
    pub archives: ArchivePrefs,
    /// Disk usage (`[diskusage]`, plan-ncdu §10).
    pub disk_usage: DiskUsagePrefs,
    /// Downloads (`[downloads]`, plan-downloads DL-03.8).
    pub downloads: DownloadPrefs,
    /// Startup, sorting rules and typing (S10, S3, S20).
    pub general: GeneralPrefs,
    /// Application used by Open Terminal Here (`[general]`).
    pub terminal: crate::terminal::TerminalApp,
    /// Thumbnails (`[previews]`, S26).
    pub previews: PreviewPrefs,
    /// The Gallery's folders (`[gallery]`).
    pub gallery: GalleryPrefs,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            accent: Accent::default(),
            accent_chosen: false,
            badges: BadgeStyle::default(),
            corners: Corners::default(),
            density: Density::default(),
            tint: BackgroundTint::default(),
            scale: Scale::default(),
            font: None,
            mono_font: None,
            click: Click::default(),
            tooltips: true,
            tips: true,
            dates: crate::dates::DateStyle::Relative,
            hidden: HiddenPrefs::default(),
            archives: ArchivePrefs::default(),
            disk_usage: DiskUsagePrefs::default(),
            downloads: DownloadPrefs::default(),
            general: GeneralPrefs::default(),
            terminal: crate::terminal::TerminalApp::default(),
            previews: PreviewPrefs::default(),
            gallery: GalleryPrefs::default(),
        }
    }
}

/// A two-way choice stored as a token (`"browse"`, `"app"`…).
macro_rules! token_enum {
    ($(#[$m:meta])* $name:ident { $($(#[$vm:meta])* $variant:ident = $token:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
        pub enum $name {
            #[default]
            $($(#[$vm])* $variant),+
        }
        impl $name {
            pub const ALL: &[$name] = &[$($name::$variant),+];
            pub fn token(self) -> &'static str {
                match self { $($name::$variant => $token),+ }
            }
            pub fn from_token(token: &str) -> Option<$name> {
                match token { $($token => Some($name::$variant),)+ _ => None }
            }
        }
    };
}
pub(crate) use token_enum;

/// Where a new session starts (`[general] startup`, S10).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Startup {
    /// Reopen the windows and tabs of last time.
    #[default]
    Session,
    Home,
    /// This folder (an absolute path).
    Folder(std::path::PathBuf),
}

impl Startup {
    pub fn token(&self) -> String {
        match self {
            Startup::Session => "session".into(),
            Startup::Home => "home".into(),
            Startup::Folder(path) => path.to_string_lossy().into_owned(),
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        match token {
            "session" => Some(Startup::Session),
            "home" => Some(Startup::Home),
            path if path.starts_with('/') => Some(Startup::Folder(path.into())),
            _ => None,
        }
    }
}

token_enum!(
    /// What typing in a folder does (`[behaviour] typing`, S20).
    Typing {
        /// Jump to the first item whose name starts with what's typed (type-ahead).
        Select = "select",
        /// Put it in the header field, which filters the folder.
        Filter = "filter",
        /// Filter, then search everything below the folder after a pause.
        Search = "search",
    }
);

token_enum!(
    /// Which desktop index answers searches (`[search] index`, plan §6.8, M8). Whatever answers,
    /// every result is checked against the files as they are now.
    SearchIndex {
        /// Spotlight or Baloo where it indexes the folder; plocate for searches of home or
        /// above; else walk.
        Auto = "auto",
        Baloo = "baloo",
        Plocate = "plocate",
        /// macOS (MAC-X1).
        Spotlight = "spotlight",
        /// Always walk the folder.
        Walk = "walk",
    }
);

token_enum!(
    /// How names show their extension (`[files] extensions`, S2).
    Extensions {
        Show = "show",
        /// Hidden when the type is known and an app opens it.
        HideKnown = "hide-known",
        HideAll = "hide-all",
    }
);
token_enum!(
    /// What a folder shows in the Size column and under its icon (`[files] folder_size`, S4).
    FolderSize {
        /// How many items it holds, counted in the background.
        Items = "items",
        /// The size of everything inside, measured in the background and cached.
        Size = "size",
        None = "none",
    }
);
token_enum!(
    /// How sizes are written on Linux (`[files] size_units`, S5); the Mac writes them as Finder.
    SizeUnits {
        /// 1 KB is 1,000 bytes, as the design writes them.
        Decimal = "decimal",
        /// As Plasma's KFormat: binary KiB unless kdeglobals' `[Locale] BinaryUnitDialect` says
        /// otherwise, as Dolphin.
        Plasma = "plasma",
        /// 1 KiB is 1,024 bytes.
        Binary = "binary",
    }
);
impl SizeUnits {
    /// The style to write sizes in, given Plasma's `BinaryUnitDialect` (0 IEC, 1 JEDEC, 2 metric).
    pub fn style(self, plasma: Option<u8>) -> crate::entry::SizeStyle {
        use crate::entry::SizeStyle;
        match (self, plasma) {
            (SizeUnits::Decimal, _) | (SizeUnits::Plasma, Some(2)) => SizeStyle::Decimal,
            (SizeUnits::Plasma, Some(1)) => SizeStyle::Jedec,
            (SizeUnits::Binary | SizeUnits::Plasma, _) => SizeStyle::Binary,
        }
    }
}
token_enum!(
    /// Opening an executable file (`[confirm] run_executables`, S24).
    RunExecutables {
        /// Ask: Run, Run in terminal or Open.
        Ask = "ask",
        Run = "run",
        /// Open it like any file (a script in the editor).
        Open = "open",
    }
);
token_enum!(
    /// Another app (or `xxplorer PATH`) asking to open a folder (`[general] external_open`, S12).
    ExternalOpen {
        /// Show it in the last-used window's active pane.
        Reuse = "reuse",
        Tab = "tab",
        Window = "window",
    }
);
token_enum!(
    /// When the tab bar shows (`[general] tab_bar`, S12).
    TabBar { WhenNeeded = "when-needed", Always = "always" }
);
token_enum!(
    /// How much status bar shows (`[statusbar] mode`, S33).
    StatusBar {
        /// The path, the counts and selection, free space and the zoom slider.
        Full = "full",
        /// A slimmer bar with only the counts, selection and free space.
        Compact = "compact",
        /// None; the selection goes to the window's title, and a notice still shows.
        Hidden = "hidden",
    }
);
token_enum!(
    /// How far apart the icon view's icons are (`[view] icon_spacing`, MAC-A14).
    IconSpacing { Normal = "normal", Close = "close", Wide = "wide" }
);
token_enum!(
    /// Middle-clicking a folder (`[general] middle_click`, S12).
    MiddleClick {
        BackgroundTab = "background-tab",
        ForegroundTab = "foreground-tab",
        Window = "window",
    }
);
token_enum!(
    /// How renaming one item starts (`[behaviour] rename`, S21): in the view, as Dolphin and
    /// Finder do, or in a dialog. Several items always get the batch dialog.
    RenameStyle { Inline = "inline", Dialog = "dialog" }
);
token_enum!(
    /// What renaming selects first (`[behaviour] rename_select`, S21).
    RenameSelect {
        /// The name without its extension.
        Stem = "stem",
        All = "all",
    }
);
token_enum!(
    /// A button of the header that can be moved or hidden (`[toolbar] buttons`, UI-24). The
    /// others, Up, Back, Forward, the path and More, are always there.
    Tool {
        /// The switch between the view modes.
        View = "view",
        Search = "search",
        Split = "split",
        NewFolder = "new-folder",
        Terminal = "terminal",
    }
);

impl Tool {
    /// What the header has until told otherwise.
    pub const DEFAULT: [Tool; 3] = [Tool::View, Tool::Search, Tool::Split];

    pub fn label(self) -> &'static str {
        match self {
            Tool::View => "View switcher",
            Tool::Search => "Search",
            Tool::Split => "Split view",
            Tool::NewFolder => "New folder",
            Tool::Terminal => "Terminal",
        }
    }

    /// `tools` with this one shown at the end, or no longer shown.
    pub fn toggle(self, tools: &mut Vec<Tool>) {
        match tools.iter().position(|tool| *tool == self) {
            Some(at) => drop(tools.remove(at)),
            None => tools.push(self),
        }
    }

    /// Move it one place towards the start or the end of `tools`, if it can go there.
    pub fn shift(self, tools: &mut [Tool], later: bool) {
        if let Some(at) = tools.iter().position(|tool| *tool == self) {
            let to = if later { at + 1 } else { at.wrapping_sub(1) };
            if to < tools.len() {
                tools.swap(at, to);
            }
        }
    }
}

token_enum!(
    /// Where a search looks until told otherwise (`[search] scope`, S35).
    SearchIn {
        Here = "here",
        /// The whole Mac with Spotlight; the home folder elsewhere.
        Everywhere = "everywhere",
    }
);

token_enum!(
    /// Whether searches find hidden items (`[search] hidden`, S35).
    SearchHidden {
        /// As the folder shows them.
        FollowView = "follow-view",
        Include = "include",
        Exclude = "exclude",
    }
);

token_enum!(
    /// The clock that times are shown on (`[view] clock`, S6).
    Clock {
        Locale = "locale",
        TwentyFour = "24-hour",
        Twelve = "12-hour",
    }
);

/// How full dates are written (`[view] date_format`, S6).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DatePattern {
    /// As the session's region writes them.
    #[default]
    Locale,
    /// `2026-12-01`
    Iso,
    /// A strftime pattern for the date, such as `%d/%m/%Y`.
    Custom(String),
}

impl DatePattern {
    pub fn token(&self) -> String {
        match self {
            Self::Locale => "locale".into(),
            Self::Iso => "iso".into(),
            Self::Custom(pattern) => pattern.clone(),
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        match token {
            "locale" => Some(Self::Locale),
            "iso" => Some(Self::Iso),
            pattern => {
                crate::dates::is_date_pattern(pattern).then(|| Self::Custom(pattern.to_owned()))
            }
        }
    }
}

token_enum!(
    /// How permissions read in the list, the preview pane and Properties
    /// (`[files] permissions`, S7).
    PermissionStyle {
        /// `drwxr-xr-x`
        Symbolic = "symbolic",
        /// `755`
        Numeric = "numeric",
        /// `drwxr-xr-x 755`
        Combined = "combined",
    }
);
token_enum!(
    /// What dropping items does with no key held (`[behaviour] drop`, S22).
    DropAction {
        /// Ask: copy, move or link.
        Menu = "menu",
        Move = "move",
        /// Explorer's rule: move on the same disk, copy to another.
        Auto = "auto",
    }
);
token_enum!(
    /// How long a drag rests on a folder before it opens (`[behaviour] spring_loading`, S22).
    SpringLoading {
        Normal = "normal",
        Off = "off",
        Short = "short",
        Long = "long",
    }
);
token_enum!(
    /// When icons carry a check mark that selects them (`[behaviour] select_toggles`, S25).
    SelectToggles {
        /// While the pointer is on an item, when a single click opens.
        SingleClick = "single-click",
        Always = "always",
        Never = "never",
    }
);
token_enum!(
    /// The size new windows get (`[general] new_window_size`, S13).
    NewWindowSize {
        /// That of the window used last.
        Last = "last",
        Default = "default",
    }
);

impl SpringLoading {
    pub fn delay(self) -> Option<std::time::Duration> {
        let ms = match self {
            Self::Off => return None,
            Self::Short => 400,
            Self::Normal => 700,
            Self::Long => 1200,
        };
        Some(std::time::Duration::from_millis(ms))
    }
}

token_enum!(
    /// Which pane goes when split view is turned off (`[general] split_close`, S12).
    SplitClose { Inactive = "inactive", Active = "active" }
);

/// The first-week settings (settings backlog P1): startup (S10), sorting rules (S3), typing
/// (S20), extensions (S2), confirmations (S8), executables (S24), tabs and windows (S12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneralPrefs {
    pub startup: Startup,
    pub startup_split: bool,
    /// An item in the Mac's menu bar with jobs, free space and recent folders (MAC-H10).
    pub menu_bar_item: bool,
    pub natural_sort: bool,
    pub case_sensitive: bool,
    /// Folders first for folders without view settings of their own.
    pub folders_first: bool,
    pub typing: Typing,
    /// How renaming starts, and what it selects (S21).
    pub rename: RenameStyle,
    pub rename_select: RenameSelect,
    /// Dragging and dropping, and the check marks on icons (S22, S25).
    pub drop: DropAction,
    pub spring_loading: SpringLoading,
    pub select_toggles: SelectToggles,
    /// How permissions read (S7).
    pub permissions: PermissionStyle,
    /// Windows and their title and location bars (S11, S13).
    pub new_window_size: NewWindowSize,
    pub title_full_path: bool,
    /// Full dates and the clock (S6).
    pub date_format: DatePattern,
    pub clock: Clock,
    /// Count the folders visited, and tell the system which files were opened (S36).
    pub record_recent: bool,
    /// Recent items follow Plasma's current activity (B25).
    pub recent_by_activity: bool,
    pub location_editable: bool,
    /// The search backend (`[search] index`).
    /// The header's own buttons, in order (UI-24).
    pub toolbar: Vec<Tool>,
    pub search_index: SearchIndex,
    /// Defaults for a new search (S35), which its menu changes for the pane.
    pub search_in: SearchIn,
    /// Words typed alone are also looked for inside files.
    pub search_contents: bool,
    /// Names inside archives are looked at too.
    pub search_archives: bool,
    pub search_hidden: SearchHidden,
    /// Globs of names that searches pass over, with what is in such folders.
    pub search_exclude: Vec<String>,
    pub extensions: Extensions,
    /// What folders show for their size (S4).
    pub folder_size: FolderSize,
    /// The units sizes are written in (S5).
    pub size_units: SizeUnits,
    /// The cloud folders in the sidebar, and those of apps under iCloud Drive (MAC-C4).
    pub cloud_section: bool,
    pub cloud_apps: bool,
    /// AirDrop in the sidebar (MAC-S5).
    pub airdrop: bool,
    /// The sidebar's "Search for" group (V13).
    pub search_for: bool,
    /// Writing images to drives (`[imager]`, plan-imager.md §10): read the drive back and
    /// compare, eject it when done, and check the image against a checksum file beside it.
    pub flash_verify: bool,
    pub flash_eject: bool,
    pub flash_check_sums: bool,
    /// What the Mac's Locations section lists (MAC-D3), as Finder's settings choose.
    pub locations_computer: bool,
    pub locations_disks: bool,
    pub locations_external: bool,
    pub locations_images: bool,
    pub locations_servers: bool,
    pub confirm_trash: bool,
    /// Before the Trash takes an item off every device (MAC-C5).
    pub confirm_cloud_trash: bool,
    pub confirm_delete: bool,
    pub confirm_empty_trash: bool,
    pub confirm_close_tabs: bool,
    pub run_executables: RunExecutables,
    pub external_open: ExternalOpen,
    pub tab_bar: TabBar,
    pub middle_click: MiddleClick,
    pub split_close: SplitClose,
    /// The sidebar and My Computer list a ZFS pool's nested datasets, not the pool alone.
    pub zfs_datasets: bool,
    /// S32: the sidebar draws how full each drive is.
    pub usage_bars: bool,
    /// S32, Linux: the sidebar also lists `/boot`, `/home` and the other disk mounts.
    pub system_mounts: bool,
    /// S32, Linux: the sidebar also lists card readers and disc drives with nothing in them.
    pub empty_drives: bool,
    /// Mac: a copy to a disk that can't store tags and comments gets a `._name` file with them.
    pub companion_files: bool,
    /// Mac: Space opens Apple's Quick Look panel instead of ours.
    pub system_quick_look: bool,
    /// Moving or trashing one of a pair (a Live Photo, RAW and JPEG) asks about the other.
    pub keep_pairs: bool,
    /// Items in a Git work tree get a badge for how they stand with Git (B24).
    pub git_status: bool,
    /// How much status bar shows (S33).
    pub status_bar: StatusBar,
    /// The status bar's zoom slider.
    pub status_zoom: bool,
    /// The status bar's free space.
    pub status_free_space: bool,
    /// What folders with no view of their own open in (S16): `None` is the last-used view.
    /// The zooms and columns go with a chosen mode, and are kept while it is `None`.
    pub default_mode: Option<crate::view::ViewMode>,
    pub default_icon_zoom: u8,
    pub default_list_zoom: u8,
    pub default_columns: Vec<crate::view::Column>,
    /// How many lines an icon's name may wrap to, 1 to 4 (S18).
    pub icon_label_lines: u8,
    pub icon_spacing: IconSpacing,
    /// Arrows in the list view that open a folder in place (S17, PLAN-TREE).
    pub expandable_folders: bool,
    /// Folders with no view of their own that are mostly pictures, music or videos open in
    /// that folder type's view (V21).
    pub match_contents: bool,
    /// The preview pane's rows (S19), in [`PreviewField::ALL`] order.
    pub preview_fields: Vec<PreviewField>,
    /// Audio and video play in the preview where the system can play them (S19).
    pub play_media: bool,
    /// The context menu's built-in items left out (`[menu] hide`, S34), by their ids.
    pub menu_hidden: Vec<String>,
    /// Service menu actions left out (`[menu] servicemenus_disabled`), by action name.
    pub services_disabled: Vec<String>,
    /// Delete permanently next to Move to Trash (`[menu] show_delete`).
    pub show_delete: bool,
}

impl Default for GeneralPrefs {
    fn default() -> Self {
        Self {
            startup: Startup::Session,
            startup_split: false,
            menu_bar_item: false,
            natural_sort: true,
            case_sensitive: false,
            folders_first: true,
            typing: Typing::Select,
            rename: RenameStyle::Inline,
            rename_select: RenameSelect::Stem,
            drop: DropAction::Menu,
            spring_loading: SpringLoading::Normal,
            select_toggles: SelectToggles::SingleClick,
            permissions: PermissionStyle::Symbolic,
            new_window_size: NewWindowSize::Last,
            title_full_path: false,
            date_format: DatePattern::Locale,
            clock: Clock::Locale,
            record_recent: true,
            recent_by_activity: false,
            location_editable: false,
            toolbar: Tool::DEFAULT.to_vec(),
            search_index: SearchIndex::Auto,
            search_in: SearchIn::Here,
            search_contents: false,
            search_archives: false,
            search_hidden: SearchHidden::FollowView,
            search_exclude: Vec::new(),
            extensions: Extensions::Show,
            folder_size: FolderSize::Items,
            size_units: SizeUnits::Decimal,
            cloud_section: true,
            cloud_apps: false,
            airdrop: true,
            search_for: true,
            flash_verify: true,
            flash_eject: false,
            flash_check_sums: true,
            locations_computer: true,
            locations_disks: true,
            locations_external: true,
            locations_images: true,
            locations_servers: true,
            confirm_trash: false,
            confirm_cloud_trash: true,
            confirm_delete: true,
            confirm_empty_trash: true,
            confirm_close_tabs: false,
            run_executables: RunExecutables::Ask,
            external_open: ExternalOpen::Reuse,
            tab_bar: TabBar::WhenNeeded,
            middle_click: MiddleClick::BackgroundTab,
            split_close: SplitClose::Inactive,
            zfs_datasets: false,
            usage_bars: true,
            system_mounts: false,
            empty_drives: false,
            companion_files: true,
            system_quick_look: false,
            keep_pairs: false,
            git_status: true,
            status_bar: StatusBar::Full,
            status_zoom: true,
            status_free_space: true,
            default_mode: None,
            default_icon_zoom: crate::view::NewFolderView::default().icon_zoom,
            default_list_zoom: crate::view::NewFolderView::default().list_zoom,
            default_columns: crate::view::NewFolderView::default().columns,
            icon_label_lines: 1,
            icon_spacing: IconSpacing::Normal,
            expandable_folders: false,
            match_contents: false,
            preview_fields: PreviewField::ALL.to_vec(),
            play_media: true,
            menu_hidden: Vec::new(),
            services_disabled: Vec::new(),
            show_delete: false,
        }
    }
}

impl GeneralPrefs {
    /// The view chosen for folders with none of their own (S16), if one is.
    pub fn new_folder_view(&self) -> Option<crate::view::NewFolderView> {
        self.default_mode.map(|mode| crate::view::NewFolderView {
            mode,
            icon_zoom: self.default_icon_zoom,
            list_zoom: self.default_list_zoom,
            columns: self.default_columns.clone(),
        })
    }

    /// The `true`/`false` keys: table, key, field.
    fn switches(&mut self) -> [(&'static str, &'static str, &mut bool); 42] {
        [
            ("general", "startup_split", &mut self.startup_split),
            ("general", "menu_bar_item", &mut self.menu_bar_item),
            ("files", "natural_sort", &mut self.natural_sort),
            ("files", "case_sensitive", &mut self.case_sensitive),
            ("files", "folders_first", &mut self.folders_first),
            ("confirm", "trash", &mut self.confirm_trash),
            ("confirm", "cloud_trash", &mut self.confirm_cloud_trash),
            ("confirm", "delete", &mut self.confirm_delete),
            ("confirm", "empty_trash", &mut self.confirm_empty_trash),
            ("confirm", "close_tabs", &mut self.confirm_close_tabs),
            ("sidebar", "zfs_datasets", &mut self.zfs_datasets),
            ("sidebar", "usage_bars", &mut self.usage_bars),
            ("sidebar", "system_mounts", &mut self.system_mounts),
            ("sidebar", "empty_drives", &mut self.empty_drives),
            ("sidebar", "cloud", &mut self.cloud_section),
            ("sidebar", "cloud_apps", &mut self.cloud_apps),
            ("sidebar", "airdrop", &mut self.airdrop),
            ("sidebar", "search_for", &mut self.search_for),
            ("imager", "verify", &mut self.flash_verify),
            ("imager", "eject_after", &mut self.flash_eject),
            ("imager", "check_sums", &mut self.flash_check_sums),
            ("sidebar", "computer", &mut self.locations_computer),
            ("sidebar", "hard_disks", &mut self.locations_disks),
            ("sidebar", "external_disks", &mut self.locations_external),
            ("sidebar", "disk_images", &mut self.locations_images),
            ("sidebar", "servers", &mut self.locations_servers),
            ("files", "companion_files", &mut self.companion_files),
            (
                "behaviour",
                "system_quick_look",
                &mut self.system_quick_look,
            ),
            ("files", "keep_pairs", &mut self.keep_pairs),
            ("files", "git_status", &mut self.git_status),
            ("statusbar", "zoom", &mut self.status_zoom),
            ("statusbar", "free_space", &mut self.status_free_space),
            ("view", "match_contents", &mut self.match_contents),
            ("view", "expandable_folders", &mut self.expandable_folders),
            ("preview", "play_media", &mut self.play_media),
            ("menu", "show_delete", &mut self.show_delete),
            ("search", "content", &mut self.search_contents),
            ("search", "archives", &mut self.search_archives),
            ("privacy", "record_recent", &mut self.record_recent),
            (
                "privacy",
                "recent_by_activity",
                &mut self.recent_by_activity,
            ),
            ("general", "title_full_path", &mut self.title_full_path),
            ("general", "location_editable", &mut self.location_editable),
        ]
    }

    /// The keys with a word for a value: table, key, the value now.
    fn words(&self) -> [(&'static str, &'static str, String); 25] {
        [
            ("general", "startup", self.startup.token()),
            ("behaviour", "typing", self.typing.token().into()),
            ("behaviour", "rename", self.rename.token().into()),
            (
                "behaviour",
                "rename_select",
                self.rename_select.token().into(),
            ),
            ("view", "date_format", self.date_format.token()),
            ("view", "clock", self.clock.token().into()),
            ("behaviour", "drop", self.drop.token().into()),
            (
                "behaviour",
                "spring_loading",
                self.spring_loading.token().into(),
            ),
            (
                "behaviour",
                "select_toggles",
                self.select_toggles.token().into(),
            ),
            ("files", "permissions", self.permissions.token().into()),
            (
                "general",
                "new_window_size",
                self.new_window_size.token().into(),
            ),
            ("search", "index", self.search_index.token().into()),
            ("search", "scope", self.search_in.token().into()),
            ("search", "hidden", self.search_hidden.token().into()),
            ("files", "extensions", self.extensions.token().into()),
            ("files", "folder_size", self.folder_size.token().into()),
            ("files", "size_units", self.size_units.token().into()),
            (
                "confirm",
                "run_executables",
                self.run_executables.token().into(),
            ),
            (
                "general",
                "external_open",
                self.external_open.token().into(),
            ),
            ("general", "tab_bar", self.tab_bar.token().into()),
            ("general", "middle_click", self.middle_click.token().into()),
            ("general", "split_close", self.split_close.token().into()),
            ("statusbar", "mode", self.status_bar.token().into()),
            ("view", "icon_spacing", self.icon_spacing.token().into()),
            (
                "view",
                "default_mode",
                self.default_mode.map_or("last", |mode| mode.token()).into(),
            ),
        ]
    }

    /// Set the word-valued `key` from `text`; false if it isn't one of its words.
    fn set_word(&mut self, key: &str, text: &str) -> bool {
        fn set<T>(slot: &mut T, value: Option<T>) -> bool {
            value.map(|v| *slot = v).is_some()
        }
        match key {
            "startup" => set(&mut self.startup, Startup::from_token(text)),
            "typing" => set(&mut self.typing, Typing::from_token(text)),
            "rename" => set(&mut self.rename, RenameStyle::from_token(text)),
            "rename_select" => set(&mut self.rename_select, RenameSelect::from_token(text)),
            "date_format" => set(&mut self.date_format, DatePattern::from_token(text)),
            "clock" => set(&mut self.clock, Clock::from_token(text)),
            "drop" => set(&mut self.drop, DropAction::from_token(text)),
            "spring_loading" => set(&mut self.spring_loading, SpringLoading::from_token(text)),
            "select_toggles" => set(&mut self.select_toggles, SelectToggles::from_token(text)),
            "permissions" => set(&mut self.permissions, PermissionStyle::from_token(text)),
            "new_window_size" => set(&mut self.new_window_size, NewWindowSize::from_token(text)),
            "scope" => set(&mut self.search_in, SearchIn::from_token(text)),
            "hidden" => set(&mut self.search_hidden, SearchHidden::from_token(text)),
            "index" => set(&mut self.search_index, SearchIndex::from_token(text)),
            "extensions" => set(&mut self.extensions, Extensions::from_token(text)),
            "folder_size" => set(&mut self.folder_size, FolderSize::from_token(text)),
            "size_units" => set(&mut self.size_units, SizeUnits::from_token(text)),
            "run_executables" => set(&mut self.run_executables, RunExecutables::from_token(text)),
            "external_open" => set(&mut self.external_open, ExternalOpen::from_token(text)),
            "tab_bar" => set(&mut self.tab_bar, TabBar::from_token(text)),
            "middle_click" => set(&mut self.middle_click, MiddleClick::from_token(text)),
            "split_close" => set(&mut self.split_close, SplitClose::from_token(text)),
            "mode" => set(&mut self.status_bar, StatusBar::from_token(text)),
            "icon_spacing" => set(&mut self.icon_spacing, IconSpacing::from_token(text)),
            "default_mode" if text == "last" => {
                self.default_mode = None;
                true
            }
            "default_mode" => {
                let mode = crate::view::ViewMode::from_token(text);
                set(&mut self.default_mode, mode.map(Some))
            }
            _ => false,
        }
    }
}

token_enum!(
    /// A kind of file, for turning its thumbnails off (`[previews] types`, S26).
    PreviewType {
        Images = "images",
        Video = "video",
        Pdf = "pdf",
        Fonts = "fonts",
        Text = "text",
        Office = "office",
        Archives = "archives",
        /// Whatever an installed `.thumbnailer` handles that isn't one of the above.
        Other = "other",
    }
);

impl PreviewType {
    /// Which kind a MIME type is.
    pub fn of(mime: &str) -> Self {
        let (top, sub) = mime.split_once('/').unwrap_or((mime, ""));
        match top {
            "image" => return PreviewType::Images,
            "video" => return PreviewType::Video,
            "font" => return PreviewType::Fonts,
            "text" => return PreviewType::Text,
            _ => {}
        }
        if matches!(sub, "pdf" | "postscript" | "x-dvi" | "epub+zip" | "x-djvu") {
            PreviewType::Pdf
        } else if sub.starts_with("x-font") || sub.starts_with("font-") {
            PreviewType::Fonts
        } else if sub.starts_with("vnd.oasis.opendocument")
            || sub.starts_with("vnd.openxmlformats")
            || sub.starts_with("vnd.ms-")
            || sub == "msword"
            || sub == "rtf"
        {
            PreviewType::Office
        } else if matches!(
            sub,
            "zip"
                | "x-tar"
                | "x-compressed-tar"
                | "x-7z-compressed"
                | "vnd.rar"
                | "x-rar"
                | "gzip"
                | "x-bzip2-compressed-tar"
                | "x-xz-compressed-tar"
                | "x-zstd-compressed-tar"
                | "x-cd-image"
                | "x-iso9660-image"
        ) {
            PreviewType::Archives
        } else {
            PreviewType::Other
        }
    }
}

/// The Gallery's folders (`[gallery] folders`, 2026-12-03). `None`: the XDG Pictures folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GalleryPrefs {
    pub folders: Option<Vec<std::path::PathBuf>>,
    /// The thumbnails' size in design units, as the zoom slider left it (`[gallery] size`,
    /// 2026-12-16). `None`: the page's own default.
    pub size: Option<u16>,
    /// Whether the Gallery has offered to make all its thumbnails (`[gallery] offered`): it
    /// asks on the first visit only.
    pub offered: bool,
}

/// The sizes `[gallery] size` accepts.
pub const GALLERY_SIZES: std::ops::RangeInclusive<u16> = 32..=512;

/// A row of the preview pane (S19), in the pane's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PreviewField {
    Kind,
    Size,
    Created,
    Modified,
    /// A cloud file's status (here, in the cloud, on its way).
    Cloud,
    Dimensions,
    Duration,
    Codecs,
    /// A recording's sample rate and channels.
    Audio,
    Taken,
    Camera,
    Pages,
    Title,
    Artist,
    Album,
    Track,
    Authors,
    Where,
    Permissions,
}

impl PreviewField {
    pub const ALL: [PreviewField; 19] = [
        PreviewField::Kind,
        PreviewField::Size,
        PreviewField::Created,
        PreviewField::Modified,
        PreviewField::Cloud,
        PreviewField::Dimensions,
        PreviewField::Duration,
        PreviewField::Codecs,
        PreviewField::Audio,
        PreviewField::Taken,
        PreviewField::Camera,
        PreviewField::Pages,
        PreviewField::Title,
        PreviewField::Artist,
        PreviewField::Album,
        PreviewField::Track,
        PreviewField::Authors,
        PreviewField::Where,
        PreviewField::Permissions,
    ];

    /// The row's label in the pane.
    pub fn label(self) -> &'static str {
        match self {
            PreviewField::Kind => "Kind",
            PreviewField::Size => "Size",
            PreviewField::Created => "Created",
            PreviewField::Modified => "Modified",
            PreviewField::Cloud => "Cloud",
            PreviewField::Dimensions => "Dimensions",
            PreviewField::Duration => "Duration",
            PreviewField::Codecs => "Codecs",
            PreviewField::Audio => "Audio",
            PreviewField::Taken => "Taken",
            PreviewField::Camera => "Camera",
            PreviewField::Pages => "Pages",
            PreviewField::Title => "Title",
            PreviewField::Artist => "Artist",
            PreviewField::Album => "Album",
            PreviewField::Track => "Track",
            PreviewField::Authors => "Authors",
            PreviewField::Where => "Where",
            PreviewField::Permissions => "Permissions",
        }
    }

    /// The word in `[preview] fields`: the label, lower case.
    pub fn token(self) -> &'static str {
        match self {
            PreviewField::Kind => "kind",
            PreviewField::Size => "size",
            PreviewField::Created => "created",
            PreviewField::Modified => "modified",
            PreviewField::Cloud => "cloud",
            PreviewField::Dimensions => "dimensions",
            PreviewField::Duration => "duration",
            PreviewField::Codecs => "codecs",
            PreviewField::Audio => "audio",
            PreviewField::Taken => "taken",
            PreviewField::Camera => "camera",
            PreviewField::Pages => "pages",
            PreviewField::Title => "title",
            PreviewField::Artist => "artist",
            PreviewField::Album => "album",
            PreviewField::Track => "track",
            PreviewField::Authors => "authors",
            PreviewField::Where => "where",
            PreviewField::Permissions => "permissions",
        }
    }

    pub fn from_token(token: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.token() == token)
    }

    /// The field a row labelled `label` belongs to; None for rows that are always shown
    /// (an online-only file's "Contents").
    pub fn of_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|f| f.label() == label)
    }
}

/// Thumbnails (`[previews]`, S26). `XXPLORER_THUMBNAILS=0` still turns them all off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreviewPrefs {
    pub enabled: bool,
    /// Files larger than this (MB) get their icon.
    pub local_limit_mb: u32,
    /// Thumbnails for files on SFTP, SMB, NFS and FUSE mounts.
    pub remote: bool,
    pub remote_limit_mb: u32,
    /// The 2×2 previews of a folder's images.
    pub folders: bool,
    /// The icon of its kind in the corner of a thumbnail, as Explorer has it (S28).
    pub kind_badge: bool,
    /// Kinds turned off, one bit per [`PreviewType`] in `ALL` order.
    off: u16,
}

impl Default for PreviewPrefs {
    fn default() -> Self {
        Self {
            enabled: true,
            local_limit_mb: 100,
            remote: false,
            remote_limit_mb: 10,
            folders: true,
            kind_badge: false,
            off: 0,
        }
    }
}

impl PreviewPrefs {
    fn bit(kind: PreviewType) -> u16 {
        1 << PreviewType::ALL
            .iter()
            .position(|k| *k == kind)
            .unwrap_or(0)
    }

    pub fn shows(&self, kind: PreviewType) -> bool {
        self.off & Self::bit(kind) == 0
    }

    pub fn set_shows(&mut self, kind: PreviewType, on: bool) {
        if on {
            self.off &= !Self::bit(kind);
        } else {
            self.off |= Self::bit(kind);
        }
    }

    /// Whether a file of `size` bytes and type `mime` gets a thumbnail; `remote` is whether
    /// it's on a network or FUSE mount.
    pub fn allows(&self, mime: &str, size: u64, remote: bool) -> bool {
        let limit = if remote {
            if !self.remote {
                return false;
            }
            self.remote_limit_mb
        } else {
            self.local_limit_mb
        };
        self.enabled && size <= u64::from(limit) * 1_000_000 && self.shows(PreviewType::of(mime))
    }
}

token_enum!(
    /// What double-clicking an archive does (`[archives] open`, settings backlog S23).
    OpenArchives { Browse = "browse", App = "app" }
);
token_enum!(
    /// Extract Here's placement (`[archives] extract_here`).
    ExtractHere {
        /// One top-level item lands as is; several get a folder (plan-extract §5.1).
        Smart = "smart",
        /// Always a folder named after the archive.
        Folder = "folder",
        /// Never a folder: the contents go in with the files there.
        Flat = "flat",
    }
);
token_enum!(
    /// How much the Extract dialog's console shows (`[archives] console`).
    ConsoleDetail {
        Verbose = "verbose",
        /// Warnings, errors and phases only.
        Summary = "summary",
    }
);
token_enum!(
    /// Whether 7-Zip and unrar take what libarchive can't read (`[archives] external_tools`).
    ExternalTools { Auto = "auto", Never = "never" }
);

token_enum!(
    /// The size the disk usage view measures (`[diskusage] size`).
    DuSize { Allocated = "allocated", Apparent = "apparent" }
);
token_enum!(
    /// Hidden items in disk usage scans (`[diskusage] hidden`).
    DuHidden {
        /// Counted like everything else: they take the space.
        Include = "include",
        /// Left out, as `[files]` hides them.
        Follow = "follow",
    }
);
token_enum!(
    /// How the map is coloured (`[diskusage] colours`).
    DuColours { Type = "type", Age = "age" }
);

token_enum!(
    /// When finished downloads leave the list (`[downloads] clear_finished`).
    ClearFinished {
        Never = "never",
        /// Gone at the next start.
        Quit = "quit",
        Day = "day",
    }
);

/// The `[downloads]` settings (plan-downloads DL-03.8).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadPrefs {
    /// Connections per download, 1–16.
    pub streams: u32,
    /// Downloads running together, 1–16.
    pub at_once: u32,
    /// Connections to one server over all downloads, 1–64.
    pub per_server: u32,
    /// KB (1000 bytes) per second over all downloads; 0 is no limit.
    pub speed_limit: u32,
    /// Where links go when the folder in view can't take files; `None` is the system's
    /// Downloads folder.
    pub folder: Option<std::path::PathBuf>,
    pub clear_finished: ClearFinished,
    pub toolbar_button: bool,
}

impl Default for DownloadPrefs {
    fn default() -> Self {
        Self {
            streams: 4,
            at_once: 4,
            per_server: 8,
            speed_limit: 0,
            folder: None,
            clear_finished: ClearFinished::Never,
            toolbar_button: true,
        }
    }
}

/// The `[diskusage]` settings (plan-ncdu §10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskUsagePrefs {
    pub size: DuSize,
    pub one_filesystem: bool,
    pub hidden: DuHidden,
    pub exclude: Vec<String>,
    pub colours: DuColours,
    pub cushions: bool,
    pub labels: bool,
    /// Pixels, 1–64.
    pub min_tile: u32,
    pub cache_scans: bool,
    /// `None` is "auto".
    pub threads: Option<u32>,
}

impl Default for DiskUsagePrefs {
    fn default() -> Self {
        Self {
            size: DuSize::Allocated,
            one_filesystem: true,
            hidden: DuHidden::Include,
            exclude: Vec::new(),
            colours: DuColours::Type,
            cushions: true,
            labels: true,
            min_tile: 4,
            cache_scans: true,
            threads: None,
        }
    }
}

/// The `[archives]` settings (plan-extract §9).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivePrefs {
    pub open: OpenArchives,
    pub extract_here: ExtractHere,
    pub console: ConsoleDetail,
    pub close_when_done: bool,
    pub trash_archive_after: bool,
    pub publish_damaged: bool,
    pub external_tools: ExternalTools,
    /// `None` is "auto" (the zip's own flag, else CP437 as libarchive guesses).
    pub zip_encoding: Option<String>,
}

impl Default for ArchivePrefs {
    fn default() -> Self {
        Self {
            open: OpenArchives::Browse,
            extract_here: ExtractHere::Smart,
            console: ConsoleDetail::Verbose,
            close_when_done: false,
            trash_archive_after: false,
            publish_damaged: true,
            external_tools: ExternalTools::Auto,
            zip_encoding: None,
        }
    }
}

/// Why `config.toml` couldn't be used; the defaults apply meanwhile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem(pub String);

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Config {
    /// Read `file`. A missing file is the defaults; a broken one is the defaults plus the
    /// reason, so the UI can say why its settings aren't taking effect.
    pub fn load(file: &Path) -> (Config, Option<Problem>) {
        match std::fs::read_to_string(file) {
            Ok(text) => Config::parse(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Config::default(), None),
            Err(e) => (
                Config::default(),
                Some(Problem(format!("Couldn't read {}: {e}", file.display()))),
            ),
        }
    }

    pub fn parse(text: &str) -> (Config, Option<Problem>) {
        let doc = match text.parse::<DocumentMut>() {
            Ok(doc) => doc,
            Err(e) => return (Config::default(), Some(Problem(syntax_error(text, &e)))),
        };
        let mut config = Config::default();
        let mut problem = None;
        let appearance = |key: &str| {
            doc.get("appearance")
                .and_then(|a| a.get(key))
                .and_then(Item::as_value)
        };
        let invalid = |key: &str, tokens: &[&str]| {
            let tokens: Vec<String> = tokens.iter().map(|t| format!("\"{t}\"")).collect();
            Problem(format!(
                "config.toml: appearance.{key} must be one of {}",
                tokens.join(", ")
            ))
        };
        if let Some(theme) = appearance("theme") {
            match theme.as_str().and_then(Theme::from_token) {
                Some(t) => config.theme = t,
                None => problem = Some(invalid("theme", &Theme::ALL.map(Theme::token))),
            }
        }
        if let Some(scale) = appearance("scale") {
            let parsed = match (scale.as_str(), scale.as_integer(), scale.as_float()) {
                (Some("plasma"), ..) => Some(Scale::Plasma),
                (_, Some(n), _) => Some(Scale::percent(n as f64)),
                (_, _, Some(f)) => Some(Scale::percent(f)),
                _ => None,
            };
            match parsed {
                Some(s) => config.scale = s,
                None => {
                    problem = Some(Problem(format!(
                        "config.toml: appearance.scale must be \"plasma\" or a percentage, {} to {}",
                        Scale::MIN,
                        Scale::MAX
                    )))
                }
            }
        }
        if let Some(click) = doc
            .get("behaviour")
            .and_then(|b| b.get("click"))
            .and_then(Item::as_value)
        {
            match click.as_str().and_then(Click::from_token) {
                Some(c) => config.click = c,
                None => {
                    problem = Some(Problem(
                        "config.toml: behaviour.click must be one of \"plasma\", \"single\", \"double\""
                            .into(),
                    ))
                }
            }
        }
        if let Some(tooltips) = doc
            .get("behaviour")
            .and_then(|b| b.get("tooltips"))
            .and_then(Item::as_value)
        {
            match tooltips.as_bool() {
                Some(on) => config.tooltips = on,
                None => {
                    problem = Some(Problem(
                        "config.toml: behaviour.tooltips must be true or false".into(),
                    ))
                }
            }
        }
        if let Some(tips) = doc
            .get("behaviour")
            .and_then(|b| b.get("tips"))
            .and_then(Item::as_value)
        {
            match tips.as_bool() {
                Some(on) => config.tips = on,
                None => {
                    problem = Some(Problem(
                        "config.toml: behaviour.tips must be true or false".into(),
                    ))
                }
            }
        }
        if let Some(dates) = doc
            .get("view")
            .and_then(|v| v.get("dates"))
            .and_then(Item::as_value)
        {
            match dates.as_str() {
                Some("relative") => config.dates = crate::dates::DateStyle::Relative,
                Some("absolute") => config.dates = crate::dates::DateStyle::Absolute,
                _ => {
                    problem = Some(Problem(
                        "config.toml: view.dates must be \"relative\" or \"absolute\"".into(),
                    ))
                }
            }
        }
        if let Some(p) = parse_files(&doc, &mut config.hidden) {
            problem = Some(p);
        }
        if let Some(p) = parse_general(&doc, &mut config.general) {
            problem = Some(p);
        }
        if let Some(item) = doc
            .get("general")
            .and_then(|table| table.get("terminal_app"))
        {
            match item
                .as_str()
                .and_then(crate::terminal::TerminalApp::from_platform_token)
            {
                Some(terminal) => config.terminal = terminal,
                None => {
                    problem = Some(Problem(
                        "config.toml: general.terminal_app is not a supported terminal choice"
                            .into(),
                    ))
                }
            }
        }
        if let Some(p) = parse_archives(&doc, &mut config.archives) {
            problem = Some(p);
        }
        if let Some(p) = parse_downloads(&doc, &mut config.downloads) {
            problem = Some(p);
        }
        if let Some(p) = parse_disk_usage(&doc, &mut config.disk_usage) {
            problem = Some(p);
        }
        if let Some(p) = parse_previews(&doc, &mut config.previews) {
            problem = Some(p);
        }
        if let Some(p) = parse_gallery(&doc, &mut config.gallery) {
            problem = Some(p);
        }
        if let Some(p) = parse_gallery_size(&doc, &mut config.gallery) {
            problem = Some(p);
        }
        if let Some(badges) = appearance("badges") {
            match badges.as_str().and_then(BadgeStyle::from_token) {
                Some(b) => config.badges = b,
                None => {
                    problem = Some(Problem(
                        "config.toml: appearance.badges must be \"blue\" or \"metal\"".into(),
                    ))
                }
            }
        }
        if let Some(density) = appearance("density") {
            match density.as_str().and_then(Density::from_token) {
                Some(d) => config.density = d,
                None => {
                    problem = Some(Problem(
                        "config.toml: appearance.density must be \"comfortable\" or \"compact\""
                            .into(),
                    ))
                }
            }
        }
        if let Some(corners) = appearance("corners") {
            match corners.as_str().and_then(Corners::from_token) {
                Some(c) => config.corners = c,
                None => {
                    problem = Some(Problem(
                        "config.toml: appearance.corners must be \"rounded\" or \"sharp\"".into(),
                    ))
                }
            }
        }
        for (key, font) in [
            ("font", &mut config.font),
            ("mono_font", &mut config.mono_font),
        ] {
            match appearance(key).map(|v| v.as_str()) {
                None => {}
                Some(Some(family)) => {
                    let family = family.trim();
                    *font = (!family.is_empty()).then(|| family.to_owned());
                }
                Some(None) => {
                    problem = Some(Problem(format!(
                        "config.toml: appearance.{key} must be a font family's name, in quotes"
                    )))
                }
            }
        }
        if let Some(tint) = appearance("tint") {
            match tint.as_str().and_then(BackgroundTint::from_token) {
                Some(t) => config.tint = t,
                None => {
                    let names: Vec<_> = BackgroundTint::ALL.iter().map(|t| t.token()).collect();
                    problem = Some(Problem(format!(
                        "config.toml: appearance.tint must be one of {}",
                        names.join(", ")
                    )))
                }
            }
        }
        if let Some(accent) = appearance("accent") {
            match accent.as_str().and_then(Accent::from_token) {
                Some(a) => {
                    config.accent = a;
                    config.accent_chosen = true;
                }
                None => {
                    problem = Some(Problem(
                        "config.toml: appearance.accent must be \"plasma\", \"theme\" or a colour like \"#3478f6\""
                            .into(),
                    ))
                }
            }
        }
        (config, problem)
    }

    /// Write `theme` into `file`, creating it if needed, keeping everything else in it.
    pub fn save_theme(file: &Path, theme: Theme) -> std::io::Result<()> {
        save_appearance(file, "theme", theme.token().into())
    }

    /// Write `scale` into `file`, as [`Config::save_theme`] does: `"plasma"` or a number.
    pub fn save_scale(file: &Path, scale: Scale) -> std::io::Result<()> {
        let value: toml_edit::Value = match scale {
            Scale::Plasma => "plasma".into(),
            Scale::Percent(p) => i64::from(p).into(),
        };
        save_appearance(file, "scale", value)
    }

    /// Write `click` into `file` (`[behaviour] click`), as [`Config::save_theme`] does.
    pub fn save_click(file: &Path, click: Click) -> std::io::Result<()> {
        save_value(file, "behaviour", "click", click.token().into())
    }

    /// Write `tooltips` into `file` (`[behaviour] tooltips`), as [`Config::save_theme`] does.
    pub fn save_tooltips(file: &Path, on: bool) -> std::io::Result<()> {
        save_value(file, "behaviour", "tooltips", on.into())
    }

    /// Write `tips` into `file` (`[behaviour] tips`), as [`Config::save_theme`] does.
    pub fn save_tips(file: &Path, on: bool) -> std::io::Result<()> {
        save_value(file, "behaviour", "tips", on.into())
    }

    /// Write `dates` into `file` (`[view] dates`), as [`Config::save_theme`] does.
    pub fn save_dates(file: &Path, style: crate::dates::DateStyle) -> std::io::Result<()> {
        let token = match style {
            crate::dates::DateStyle::Relative => "relative",
            crate::dates::DateStyle::Absolute => "absolute",
        };
        save_value(file, "view", "dates", token.into())
    }

    /// Write the `[files]` keys whose values differ between `old` and `new`, as
    /// [`Config::save_theme`] does.
    pub fn save_hidden(file: &Path, old: &HiddenPrefs, new: &HiddenPrefs) -> std::io::Result<()> {
        let mut changes: Vec<(&str, toml_edit::Value)> = Vec::new();
        if old.show != new.show {
            changes.push(("show_hidden", new.show.into()));
        }
        if old.remember != new.remember {
            changes.push(("remember_hidden", new.remember.token().into()));
        }
        if old.folders != new.folders {
            changes.push(("hidden_folders", new.folders.token().into()));
        }
        if old.honour_hidden_file != new.honour_hidden_file {
            changes.push(("honour_hidden_file", new.honour_hidden_file.into()));
        }
        if old.last != new.last {
            changes.push(("hidden_last", new.last.into()));
        }
        if old.system_files != new.system_files {
            changes.push(("system_files", new.system_files.into()));
        }
        if old.patterns != new.patterns {
            let array: toml_edit::Array = new.patterns.iter().map(String::as_str).collect();
            changes.push(("hide_patterns", array.into()));
        }
        if changes.is_empty() {
            return Ok(());
        }
        for (key, value) in changes {
            save_value(file, "files", key, value)?;
        }
        Ok(())
    }

    /// Write the `[archives]` keys whose values differ between `old` and `new`, as
    /// [`Config::save_theme`] does.
    /// Write `[gallery] folders` (absolute paths; names that aren't UTF-8 can't be written).
    pub fn save_gallery(file: &Path, prefs: &GalleryPrefs) -> std::io::Result<()> {
        let folders: toml_edit::Array = prefs
            .folders
            .iter()
            .flatten()
            .filter_map(|p| p.to_str())
            .collect();
        save_value(file, "gallery", "folders", folders.into())
    }

    /// Write `[gallery] offered = true`.
    pub fn save_gallery_offered(file: &Path) -> std::io::Result<()> {
        save_value(file, "gallery", "offered", true.into())
    }

    /// Write `[gallery] size`.
    pub fn save_gallery_size(file: &Path, size: u16) -> std::io::Result<()> {
        save_value(file, "gallery", "size", i64::from(size).into())
    }

    /// Write the `[previews]` keys whose values differ between `old` and `new`.
    pub fn save_previews(
        file: &Path,
        old: &PreviewPrefs,
        new: &PreviewPrefs,
    ) -> std::io::Result<()> {
        for (key, before, after) in [
            ("enabled", old.enabled, new.enabled),
            ("remote", old.remote, new.remote),
            ("folders", old.folders, new.folders),
            ("kind_badge", old.kind_badge, new.kind_badge),
        ] {
            if before != after {
                save_value(file, "previews", key, after.into())?;
            }
        }
        for (key, before, after) in [
            ("local_limit_mb", old.local_limit_mb, new.local_limit_mb),
            ("remote_limit_mb", old.remote_limit_mb, new.remote_limit_mb),
        ] {
            if before != after {
                save_value(file, "previews", key, i64::from(after).into())?;
            }
        }
        if old.off != new.off {
            // Only the kinds turned off are written.
            let mut types = toml_edit::InlineTable::new();
            for kind in PreviewType::ALL.iter().filter(|k| !new.shows(**k)) {
                types.insert(kind.token(), false.into());
            }
            save_value(file, "previews", "types", types.into())?;
        }
        Ok(())
    }

    /// Write the `[downloads]` keys whose values differ between `old` and `new`.
    pub fn save_downloads(
        file: &Path,
        old: &DownloadPrefs,
        new: &DownloadPrefs,
    ) -> std::io::Result<()> {
        for (key, old, new) in [
            ("streams", old.streams, new.streams),
            ("at_once", old.at_once, new.at_once),
            ("per_server", old.per_server, new.per_server),
            ("speed_limit", old.speed_limit, new.speed_limit),
        ] {
            if old != new {
                save_value(file, "downloads", key, i64::from(new).into())?;
            }
        }
        if old.folder != new.folder {
            // Empty is the system's Downloads folder.
            let folder = match &new.folder {
                Some(folder) => folder.to_str().ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "the folder's name isn't valid text",
                    )
                })?,
                None => "",
            };
            save_value(file, "downloads", "folder", folder.into())?;
        }
        if old.clear_finished != new.clear_finished {
            let token = new.clear_finished.token();
            save_value(file, "downloads", "clear_finished", token.into())?;
        }
        if old.toolbar_button != new.toolbar_button {
            save_value(
                file,
                "downloads",
                "toolbar_button",
                new.toolbar_button.into(),
            )?;
        }
        Ok(())
    }

    /// Write the `[diskusage]` keys whose values differ between `old` and `new`, as
    /// [`Config::save_theme`] does.
    pub fn save_disk_usage(
        file: &Path,
        old: &DiskUsagePrefs,
        new: &DiskUsagePrefs,
    ) -> std::io::Result<()> {
        let mut changes: Vec<(&str, toml_edit::Value)> = Vec::new();
        if old.size != new.size {
            changes.push(("size", new.size.token().into()));
        }
        if old.one_filesystem != new.one_filesystem {
            changes.push(("one_filesystem", new.one_filesystem.into()));
        }
        if old.hidden != new.hidden {
            changes.push(("hidden", new.hidden.token().into()));
        }
        if old.exclude != new.exclude {
            let array: toml_edit::Array = new.exclude.iter().map(String::as_str).collect();
            changes.push(("exclude", array.into()));
        }
        if old.colours != new.colours {
            changes.push(("colours", new.colours.token().into()));
        }
        if old.cushions != new.cushions {
            changes.push(("cushions", new.cushions.into()));
        }
        if old.labels != new.labels {
            changes.push(("labels", new.labels.into()));
        }
        if old.min_tile != new.min_tile {
            changes.push(("min_tile", i64::from(new.min_tile).into()));
        }
        if old.cache_scans != new.cache_scans {
            changes.push(("cache_scans", new.cache_scans.into()));
        }
        if old.threads != new.threads {
            changes.push((
                "threads",
                match new.threads {
                    Some(n) => i64::from(n).into(),
                    None => "auto".into(),
                },
            ));
        }
        for (key, value) in changes {
            save_value(file, "diskusage", key, value)?;
        }
        Ok(())
    }

    pub fn save_archives(
        file: &Path,
        old: &ArchivePrefs,
        new: &ArchivePrefs,
    ) -> std::io::Result<()> {
        let mut changes: Vec<(&str, toml_edit::Value)> = Vec::new();
        if old.open != new.open {
            changes.push(("open", new.open.token().into()));
        }
        if old.extract_here != new.extract_here {
            changes.push(("extract_here", new.extract_here.token().into()));
        }
        if old.console != new.console {
            changes.push(("console", new.console.token().into()));
        }
        if old.close_when_done != new.close_when_done {
            changes.push(("close_when_done", new.close_when_done.into()));
        }
        if old.trash_archive_after != new.trash_archive_after {
            changes.push(("trash_archive_after", new.trash_archive_after.into()));
        }
        if old.publish_damaged != new.publish_damaged {
            changes.push(("publish_damaged", new.publish_damaged.into()));
        }
        if old.external_tools != new.external_tools {
            changes.push(("external_tools", new.external_tools.token().into()));
        }
        if old.zip_encoding != new.zip_encoding {
            changes.push((
                "zip_encoding",
                new.zip_encoding.as_deref().unwrap_or("auto").into(),
            ));
        }
        for (key, value) in changes {
            save_value(file, "archives", key, value)?;
        }
        Ok(())
    }

    /// Write the S3/S10/S20 keys that differ between `old` and `new`, each in its table.
    pub fn save_general(
        file: &Path,
        old: &GeneralPrefs,
        new: &GeneralPrefs,
    ) -> std::io::Result<()> {
        let (mut was, mut now) = (old.clone(), new.clone());
        for ((table, key, before), (_, _, after)) in was.switches().into_iter().zip(now.switches())
        {
            if *before != *after {
                save_value(file, table, key, (*after).into())?;
            }
        }
        for ((table, key, before), (_, _, after)) in old.words().into_iter().zip(new.words()) {
            if before != after {
                save_value(file, table, key, after.into())?;
            }
        }
        // S16's sizes are written in pixels, and the columns as their words.
        if old.default_icon_zoom != new.default_icon_zoom {
            let px = new_folder_icon_px(new.default_icon_zoom);
            save_value(file, "view", "default_icon_size", px.into())?;
        }
        if old.default_list_zoom != new.default_list_zoom {
            let px = new_folder_list_px(new.default_list_zoom);
            save_value(file, "view", "default_list_icon_size", px.into())?;
        }
        if old.icon_label_lines != new.icon_label_lines {
            let lines = i64::from(new.icon_label_lines);
            save_value(file, "view", "icon_label_lines", lines.into())?;
        }
        if old.preview_fields != new.preview_fields {
            let words: toml_edit::Array = new.preview_fields.iter().map(|f| f.token()).collect();
            save_value(file, "preview", "fields", words.into())?;
        }
        if old.default_columns != new.default_columns {
            let words: toml_edit::Array = new.default_columns.iter().map(|c| c.token()).collect();
            save_value(file, "view", "default_columns", words.into())?;
        }
        if old.toolbar != new.toolbar {
            let words: toml_edit::Array = new.toolbar.iter().map(|tool| tool.token()).collect();
            save_value(file, "toolbar", "buttons", words.into())?;
        }
        if old.search_exclude != new.search_exclude {
            let globs: toml_edit::Array = new.search_exclude.iter().collect();
            save_value(file, "search", "exclude", globs.into())?;
        }
        if old.menu_hidden != new.menu_hidden {
            let words: toml_edit::Array = new.menu_hidden.iter().collect();
            save_value(file, "menu", "hide", words.into())?;
        }
        if old.services_disabled != new.services_disabled {
            let words: toml_edit::Array = new.services_disabled.iter().collect();
            save_value(file, "menu", "servicemenus_disabled", words.into())?;
        }
        Ok(())
    }

    pub fn save_terminal(
        file: &Path,
        terminal: crate::terminal::TerminalApp,
    ) -> std::io::Result<()> {
        save_value(file, "general", "terminal_app", terminal.token().into())
    }

    /// Write `accent` into `file`, as [`Config::save_theme`] does.
    pub fn save_accent(file: &Path, accent: Accent) -> std::io::Result<()> {
        save_appearance(file, "accent", accent.token().into())
    }

    /// Write `density` into `file`, as [`Config::save_theme`] does.
    pub fn save_density(file: &Path, density: Density) -> std::io::Result<()> {
        save_appearance(file, "density", density.token().into())
    }

    /// Write `corners` into `file`, as [`Config::save_theme`] does.
    pub fn save_corners(file: &Path, corners: Corners) -> std::io::Result<()> {
        save_appearance(file, "corners", corners.token().into())
    }

    /// Write the interface (`mono` false) or monospace font family into `file`; `None` takes the
    /// key out, so the theme's own font is used.
    pub fn save_font(file: &Path, mono: bool, family: Option<&str>) -> std::io::Result<()> {
        let key = if mono { "mono_font" } else { "font" };
        match family {
            Some(family) => save_appearance(file, key, family.into()),
            None => edit(file, |doc| {
                if let Some(table) = doc.get_mut("appearance").and_then(Item::as_table_like_mut) {
                    table.remove(key);
                }
                Ok(())
            }),
        }
    }

    /// Take `keys` (`(table, key)`) out of `file`, so they read as their defaults (S40). The file
    /// as it was is copied to [`backup_of`] first; every other key and every comment outside
    /// the keys taken out stay. A missing file needs no reset.
    pub fn reset(file: &Path, keys: &[(&str, &str)]) -> std::io::Result<()> {
        if !file.exists() {
            return Ok(());
        }
        std::fs::copy(file, backup_of(file))?;
        edit(file, |doc| {
            for (table, key) in keys {
                if let Some(table) = doc.get_mut(table).and_then(Item::as_table_like_mut) {
                    table.remove(key);
                }
            }
            Ok(())
        })
    }

    /// Write what differs between `old` and `new` in the settings an import from another file
    /// manager sets (S39): tooltips, the general, hidden-item, thumbnail and archive settings.
    /// The file is copied to [`backup_of`] first.
    pub fn save_changes(file: &Path, old: &Config, new: &Config) -> std::io::Result<()> {
        if file.exists() {
            std::fs::copy(file, backup_of(file))?;
        }
        if old.tooltips != new.tooltips {
            Config::save_tooltips(file, new.tooltips)?;
        }
        Config::save_general(file, &old.general, &new.general)?;
        Config::save_hidden(file, &old.hidden, &new.hidden)?;
        Config::save_previews(file, &old.previews, &new.previews)?;
        Config::save_archives(file, &old.archives, &new.archives)
    }

    /// Reset every section's keys ([`SECTION_KEYS`]), as [`Config::reset`] does.
    pub fn reset_all(file: &Path) -> std::io::Result<()> {
        let keys: Vec<(&str, &str)> = SECTION_KEYS
            .iter()
            .flat_map(|(_, keys)| keys.iter().copied())
            .collect();
        Config::reset(file, &keys)
    }

    /// Write `tint` into `file`, as [`Config::save_theme`] does.
    pub fn save_tint(file: &Path, tint: BackgroundTint) -> std::io::Result<()> {
        save_appearance(file, "tint", tint.token().into())
    }

    /// Write `badges` into `file`, as [`Config::save_theme`] does.
    pub fn save_badges(file: &Path, badges: BadgeStyle) -> std::io::Result<()> {
        save_appearance(file, "badges", badges.token().into())
    }
}

/// Read the `[files]` table into `hidden`; the last problem found, if any. A key with a bad
/// value keeps its default.
fn parse_files(doc: &DocumentMut, hidden: &mut HiddenPrefs) -> Option<Problem> {
    let files = |key: &str| {
        doc.get("files")
            .and_then(|f| f.get(key))
            .and_then(Item::as_value)
    };
    let mut problem = None;
    let mut bad = |key: &str, what: &str| {
        problem = Some(Problem(format!("config.toml: files.{key} must be {what}")));
    };
    for (key, slot) in [
        ("show_hidden", &mut hidden.show),
        ("honour_hidden_file", &mut hidden.honour_hidden_file),
        ("hidden_last", &mut hidden.last),
        ("system_files", &mut hidden.system_files),
    ] {
        if let Some(value) = files(key) {
            match value.as_bool() {
                Some(on) => *slot = on,
                None => bad(key, "true or false"),
            }
        }
    }
    if let Some(value) = files("remember_hidden") {
        match value.as_str().and_then(Remember::from_token) {
            Some(r) => hidden.remember = r,
            None => bad("remember_hidden", "\"folder\" or \"global\""),
        }
    }
    if let Some(value) = files("hidden_folders") {
        match value.as_str().and_then(HiddenFolders::from_token) {
            Some(h) => hidden.folders = h,
            None => bad("hidden_folders", "\"with-files\" or \"hide\""),
        }
    }
    if let Some(value) = files("hide_patterns") {
        let patterns = value.as_array().and_then(|a| {
            a.iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        });
        match patterns {
            Some(p) => hidden.patterns = p,
            None => bad("hide_patterns", "a list of strings, like [\"*~\"]"),
        }
    }
    problem
}

/// Read the `[downloads]` table into `prefs`; the last problem found, if any. A key with a bad
/// value keeps its default.
fn parse_downloads(doc: &DocumentMut, prefs: &mut DownloadPrefs) -> Option<Problem> {
    let table = doc.get("downloads")?;
    let get = |key: &str| table.get(key).and_then(Item::as_value);
    let mut problem = None;
    let mut bad = |key: &str, what: String| {
        problem = Some(Problem(format!(
            "config.toml: downloads.{key} must be {what}"
        )));
    };
    for (key, least, most, slot) in [
        ("streams", 1, 16, &mut prefs.streams),
        ("at_once", 1, 16, &mut prefs.at_once),
        ("per_server", 1, 64, &mut prefs.per_server),
        ("speed_limit", 0, 10_000_000, &mut prefs.speed_limit),
    ] {
        if let Some(value) = get(key) {
            match value.as_integer().filter(|n| (least..=most).contains(n)) {
                Some(n) => *slot = n as u32,
                None => bad(key, format!("a number from {least} to {most}")),
            }
        }
    }
    if let Some(value) = get("folder") {
        match value.as_str() {
            Some("") => prefs.folder = None,
            Some("~") => prefs.folder = Some(crate::paths::home()),
            Some(text) if text.starts_with("~/") => {
                prefs.folder = Some(crate::paths::home().join(&text[2..]));
            }
            Some(text) if text.starts_with('/') => prefs.folder = Some(text.into()),
            _ => bad("folder", "an absolute path or a ~/ path".into()),
        }
    }
    if let Some(value) = get("clear_finished") {
        match value.as_str().and_then(ClearFinished::from_token) {
            Some(when) => prefs.clear_finished = when,
            None => bad("clear_finished", "\"never\" or \"quit\" or \"day\"".into()),
        }
    }
    if let Some(value) = get("toolbar_button") {
        match value.as_bool() {
            Some(on) => prefs.toolbar_button = on,
            None => bad("toolbar_button", "true or false".into()),
        }
    }
    problem
}

/// Read the `[diskusage]` table into `prefs`; the last problem found, if any. A key with a bad
/// value keeps its default.
fn parse_disk_usage(doc: &DocumentMut, prefs: &mut DiskUsagePrefs) -> Option<Problem> {
    let get = |key: &str| {
        doc.get("diskusage")
            .and_then(|f| f.get(key))
            .and_then(Item::as_value)
    };
    let mut problem = None;
    let mut bad = |key: &str, what: String| {
        problem = Some(Problem(format!(
            "config.toml: diskusage.{key} must be {what}"
        )));
    };
    fn one_of(tokens: &[&str]) -> String {
        let quoted: Vec<String> = tokens.iter().map(|t| format!("\"{t}\"")).collect();
        quoted.join(" or ")
    }
    macro_rules! token {
        ($key:literal, $ty:ident, $slot:expr) => {
            if let Some(value) = get($key) {
                match value.as_str().and_then($ty::from_token) {
                    Some(v) => $slot = v,
                    None => bad(
                        $key,
                        one_of(&$ty::ALL.iter().map(|v| v.token()).collect::<Vec<_>>()),
                    ),
                }
            }
        };
    }
    token!("size", DuSize, prefs.size);
    token!("hidden", DuHidden, prefs.hidden);
    token!("colours", DuColours, prefs.colours);
    for (key, slot) in [
        ("one_filesystem", &mut prefs.one_filesystem),
        ("cushions", &mut prefs.cushions),
        ("labels", &mut prefs.labels),
        ("cache_scans", &mut prefs.cache_scans),
    ] {
        if let Some(value) = get(key) {
            match value.as_bool() {
                Some(on) => *slot = on,
                None => bad(key, "true or false".into()),
            }
        }
    }
    if let Some(value) = get("exclude") {
        let globs = value.as_array().and_then(|a| {
            a.iter()
                .map(|v| v.as_str().map(str::to_owned))
                .collect::<Option<Vec<_>>>()
        });
        match globs {
            Some(g) => prefs.exclude = g,
            None => bad(
                "exclude",
                "a list of strings, like [\"node_modules\"]".into(),
            ),
        }
    }
    if let Some(value) = get("min_tile") {
        match value.as_integer().filter(|n| (1..=64).contains(n)) {
            Some(n) => prefs.min_tile = n as u32,
            None => bad("min_tile", "a number of pixels from 1 to 64".into()),
        }
    }
    if let Some(value) = get("threads") {
        match (value.as_str(), value.as_integer()) {
            (Some("auto"), _) => prefs.threads = None,
            (_, Some(n)) if (1..=256).contains(&n) => prefs.threads = Some(n as u32),
            _ => bad("threads", "\"auto\" or a number from 1 to 256".into()),
        }
    }
    problem
}

/// Read the `[archives]` table into `prefs`; the last problem found, if any. A key with a bad
/// value keeps its default.
fn parse_general(doc: &DocumentMut, prefs: &mut GeneralPrefs) -> Option<Problem> {
    let get = |table: &str, key: &str| {
        doc.get(table)
            .and_then(|t| t.get(key))
            .and_then(Item::as_value)
    };
    let mut problem = None;
    for (table, key, slot) in prefs.switches() {
        if let Some(value) = get(table, key) {
            match value.as_bool() {
                Some(on) => *slot = on,
                None => {
                    problem = Some(Problem(format!(
                        "config.toml: {table}.{key} must be true or false"
                    )))
                }
            }
        }
    }
    for (table, key, _) in prefs.words() {
        let Some(value) = get(table, key) else {
            continue;
        };
        if !value.as_str().is_some_and(|text| prefs.set_word(key, text)) {
            let words = match key {
                "startup" => "\"session\", \"home\" or a folder's path".to_owned(),
                "date_format" => {
                    "\"locale\", \"iso\" or a date pattern such as \"%d/%m/%Y\"".to_owned()
                }
                _ => word_list(key),
            };
            problem = Some(Problem(format!(
                "config.toml: {table}.{key} must be {words}"
            )));
        }
    }
    // S16: sizes in pixels, each one of the zoom levels'.
    let sizes = [
        (
            "default_icon_size",
            &mut prefs.default_icon_zoom,
            new_folder_icon_px as fn(u8) -> i64,
            crate::view::ICON_SIZES.len(),
        ),
        (
            "default_list_icon_size",
            &mut prefs.default_list_zoom,
            new_folder_list_px,
            crate::view::ROW_SIZES.len(),
        ),
    ];
    for (key, slot, px, levels) in sizes {
        let Some(value) = get("view", key) else {
            continue;
        };
        let allowed: Vec<i64> = (0..levels as u8).map(px).collect();
        match value
            .as_integer()
            .and_then(|n| allowed.iter().position(|&size| size == n))
        {
            Some(level) => *slot = level as u8,
            None => {
                let listed: Vec<String> = allowed.iter().map(i64::to_string).collect();
                problem = Some(Problem(format!(
                    "config.toml: view.{key} must be one of {}",
                    listed.join(", ")
                )));
            }
        }
    }
    if let Some(value) = get("view", "icon_label_lines") {
        match value.as_integer().filter(|n| (1..=4).contains(n)) {
            Some(lines) => prefs.icon_label_lines = lines as u8,
            None => {
                problem = Some(Problem(
                    "config.toml: view.icon_label_lines must be 1, 2, 3 or 4".into(),
                ))
            }
        }
    }
    // S34: lists of names; ids this version doesn't know are kept and do nothing. S35: globs.
    for (table, key, slot, example) in [
        ("menu", "hide", &mut prefs.menu_hidden, "paste-from"),
        (
            "menu",
            "servicemenus_disabled",
            &mut prefs.services_disabled,
            "paste-from",
        ),
        (
            "search",
            "exclude",
            &mut prefs.search_exclude,
            "node_modules",
        ),
    ] {
        let Some(value) = get(table, key) else {
            continue;
        };
        let words: Option<Vec<String>> = value.as_array().and_then(|array| {
            (array.iter())
                .map(|word| word.as_str().map(str::to_owned))
                .collect()
        });
        match words {
            Some(words) => *slot = words,
            None => {
                problem = Some(Problem(format!(
                    "config.toml: {table}.{key} must be a list of names, such as [\"{example}\"]"
                )))
            }
        }
    }
    if let Some(value) = get("preview", "fields") {
        let fields: Option<Vec<PreviewField>> = value.as_array().and_then(|array| {
            array
                .iter()
                .map(|word| word.as_str().and_then(PreviewField::from_token))
                .collect()
        });
        match fields {
            Some(fields) => {
                prefs.preview_fields = PreviewField::ALL
                    .into_iter()
                    .filter(|f| fields.contains(f))
                    .collect();
            }
            None => {
                problem = Some(Problem(
                    "config.toml: preview.fields must be a list of row names, such as \
                     [\"kind\", \"size\", \"modified\"]"
                        .into(),
                ))
            }
        }
    }
    if let Some(value) = get("toolbar", "buttons") {
        let tools: Option<Vec<Tool>> = value.as_array().and_then(|array| {
            (array.iter())
                .map(|word| word.as_str().and_then(Tool::from_token))
                .collect()
        });
        match tools {
            Some(mut tools) => {
                let mut seen = Vec::new();
                tools.retain(|tool| {
                    !seen.contains(tool) && {
                        seen.push(*tool);
                        true
                    }
                });
                prefs.toolbar = tools;
            }
            None => {
                let words: Vec<String> = Tool::ALL
                    .iter()
                    .map(|tool| format!("\"{}\"", tool.token()))
                    .collect();
                let words = words.join(", ");
                problem = Some(Problem(format!(
                    "config.toml: toolbar.buttons must be a list of any of {words}"
                )))
            }
        }
    }
    if let Some(value) = get("view", "default_columns") {
        let columns: Option<Vec<crate::view::Column>> = value.as_array().and_then(|array| {
            array
                .iter()
                .map(|word| {
                    word.as_str()
                        .and_then(crate::view::Column::from_token)
                        .filter(|column| !column.trash_only())
                })
                .collect()
        });
        match columns {
            Some(mut columns) => {
                let mut seen = std::collections::HashSet::new();
                columns.retain(|column| seen.insert(*column));
                prefs.default_columns = columns;
            }
            None => {
                problem = Some(Problem(
                    "config.toml: view.default_columns must be a list of column names, such as \
                     [\"modified\", \"size\", \"kind\"]"
                        .into(),
                ))
            }
        }
    }
    problem
}

/// The icon view's icon size, in pixels, at a zoom level (S16's `default_icon_size`).
fn new_folder_icon_px(level: u8) -> i64 {
    let sizes = crate::view::ICON_SIZES;
    sizes[(level as usize).min(sizes.len() - 1)] as i64
}

/// The list's icon size, in pixels, at a zoom level (S16's `default_list_icon_size`).
fn new_folder_list_px(level: u8) -> i64 {
    let sizes = crate::view::ROW_SIZES;
    sizes[(level as usize).min(sizes.len() - 1)].1 as i64
}

/// "a", "b" or "c": the words a word-valued general key takes.
fn word_list(key: &str) -> String {
    let words: Vec<&str> = match key {
        "typing" => Typing::ALL.iter().map(|v| v.token()).collect(),
        "rename" => RenameStyle::ALL.iter().map(|v| v.token()).collect(),
        "rename_select" => RenameSelect::ALL.iter().map(|v| v.token()).collect(),
        "clock" => Clock::ALL.iter().map(|v| v.token()).collect(),
        "drop" => DropAction::ALL.iter().map(|v| v.token()).collect(),
        "spring_loading" => SpringLoading::ALL.iter().map(|v| v.token()).collect(),
        "select_toggles" => SelectToggles::ALL.iter().map(|v| v.token()).collect(),
        "permissions" => PermissionStyle::ALL.iter().map(|v| v.token()).collect(),
        "new_window_size" => NewWindowSize::ALL.iter().map(|v| v.token()).collect(),
        "scope" => SearchIn::ALL.iter().map(|v| v.token()).collect(),
        "hidden" => SearchHidden::ALL.iter().map(|v| v.token()).collect(),
        "index" => SearchIndex::ALL.iter().map(|v| v.token()).collect(),
        "extensions" => Extensions::ALL.iter().map(|v| v.token()).collect(),
        "folder_size" => FolderSize::ALL.iter().map(|v| v.token()).collect(),
        "size_units" => SizeUnits::ALL.iter().map(|v| v.token()).collect(),
        "run_executables" => RunExecutables::ALL.iter().map(|v| v.token()).collect(),
        "external_open" => ExternalOpen::ALL.iter().map(|v| v.token()).collect(),
        "tab_bar" => TabBar::ALL.iter().map(|v| v.token()).collect(),
        "middle_click" => MiddleClick::ALL.iter().map(|v| v.token()).collect(),
        "split_close" => SplitClose::ALL.iter().map(|v| v.token()).collect(),
        "icon_spacing" => IconSpacing::ALL.iter().map(|v| v.token()).collect(),
        "mode" => StatusBar::ALL.iter().map(|v| v.token()).collect(),
        "default_mode" => std::iter::once("last")
            .chain(crate::view::ViewMode::ALL.iter().map(|v| v.token()))
            .collect(),
        _ => Vec::new(),
    };
    let quoted: Vec<String> = words.iter().map(|w| format!("\"{w}\"")).collect();
    match quoted.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

fn parse_gallery_size(doc: &DocumentMut, prefs: &mut GalleryPrefs) -> Option<Problem> {
    let table = doc.get("gallery")?;
    if let Some(offered) = table.get("offered") {
        match offered.as_bool() {
            Some(offered) => prefs.offered = offered,
            None => {
                return Some(Problem(
                    "config.toml: gallery.offered must be true or false".into(),
                ));
            }
        }
    }
    let value = table.get("size")?;
    match value
        .as_integer()
        .and_then(|n| u16::try_from(n).ok())
        .filter(|n| GALLERY_SIZES.contains(n))
    {
        Some(size) => {
            prefs.size = Some(size);
            None
        }
        None => Some(Problem(format!(
            "config.toml: gallery.size must be a whole number from {} to {}",
            GALLERY_SIZES.start(),
            GALLERY_SIZES.end()
        ))),
    }
}

fn parse_gallery(doc: &DocumentMut, prefs: &mut GalleryPrefs) -> Option<Problem> {
    let value = doc.get("gallery")?.get("folders")?;
    let Some(array) = value.as_array() else {
        return Some(Problem(
            "config.toml: gallery.folders must be a list of folders".into(),
        ));
    };
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let mut folders = Vec::new();
    let mut problem = None;
    for text in array.iter() {
        let path = match (text.as_str(), &home) {
            (Some("~"), Some(home)) => home.clone(),
            (Some(t), Some(home)) if t.starts_with("~/") => home.join(&t[2..]),
            (Some(t), _) if t.starts_with('/') => std::path::PathBuf::from(t),
            _ => {
                problem = Some(Problem(
                    "config.toml: gallery.folders holds absolute paths or ~/ paths".into(),
                ));
                continue;
            }
        };
        if !folders.contains(&path) {
            folders.push(path);
        }
    }
    prefs.folders = Some(folders);
    problem
}

fn parse_previews(doc: &DocumentMut, prefs: &mut PreviewPrefs) -> Option<Problem> {
    let table = doc.get("previews")?;
    let get = |key: &str| table.get(key).and_then(Item::as_value);
    let mut problem = None;
    for (key, slot) in [
        ("enabled", &mut prefs.enabled),
        ("remote", &mut prefs.remote),
        ("folders", &mut prefs.folders),
        ("kind_badge", &mut prefs.kind_badge),
    ] {
        if let Some(value) = get(key) {
            match value.as_bool() {
                Some(on) => *slot = on,
                None => {
                    problem = Some(Problem(format!(
                        "config.toml: previews.{key} must be true or false"
                    )))
                }
            }
        }
    }
    for (key, slot) in [
        ("local_limit_mb", &mut prefs.local_limit_mb),
        ("remote_limit_mb", &mut prefs.remote_limit_mb),
    ] {
        if let Some(value) = get(key) {
            match value.as_integer().and_then(|n| u32::try_from(n).ok()) {
                Some(n) => *slot = n,
                None => {
                    problem = Some(Problem(format!(
                        "config.toml: previews.{key} must be a whole number of MB"
                    )))
                }
            }
        }
    }
    if let Some(types) = table.get("types").and_then(Item::as_table_like) {
        for (name, value) in types.iter() {
            match (PreviewType::from_token(name), value.as_bool()) {
                (Some(kind), Some(on)) => prefs.set_shows(kind, on),
                _ => {
                    problem = Some(Problem(format!(
                        "config.toml: previews.types.{name} isn't a kind of file \
                         (images, video, pdf, fonts, text, office, archives, other) set to \
                         true or false"
                    )))
                }
            }
        }
    }
    problem
}

fn parse_archives(doc: &DocumentMut, prefs: &mut ArchivePrefs) -> Option<Problem> {
    let get = |key: &str| {
        doc.get("archives")
            .and_then(|f| f.get(key))
            .and_then(Item::as_value)
    };
    let mut problem = None;
    let mut bad = |key: &str, what: String| {
        problem = Some(Problem(format!(
            "config.toml: archives.{key} must be {what}"
        )));
    };
    fn one_of(tokens: &[&str]) -> String {
        let quoted: Vec<String> = tokens.iter().map(|t| format!("\"{t}\"")).collect();
        quoted.join(" or ")
    }
    macro_rules! token {
        ($key:literal, $ty:ident, $slot:expr) => {
            if let Some(value) = get($key) {
                match value.as_str().and_then($ty::from_token) {
                    Some(v) => $slot = v,
                    None => bad(
                        $key,
                        one_of(&$ty::ALL.iter().map(|v| v.token()).collect::<Vec<_>>()),
                    ),
                }
            }
        };
    }
    token!("open", OpenArchives, prefs.open);
    token!("extract_here", ExtractHere, prefs.extract_here);
    token!("console", ConsoleDetail, prefs.console);
    token!("external_tools", ExternalTools, prefs.external_tools);
    for (key, slot) in [
        ("close_when_done", &mut prefs.close_when_done),
        ("trash_archive_after", &mut prefs.trash_archive_after),
        ("publish_damaged", &mut prefs.publish_damaged),
    ] {
        if let Some(value) = get(key) {
            match value.as_bool() {
                Some(on) => *slot = on,
                None => bad(key, "true or false".into()),
            }
        }
    }
    if let Some(value) = get("zip_encoding") {
        match value.as_str() {
            Some("auto") => prefs.zip_encoding = None,
            Some(name)
                if !name.is_empty()
                    && name.len() <= 32
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b)) =>
            {
                prefs.zip_encoding = Some(name.to_owned())
            }
            _ => bad(
                "zip_encoding",
                "\"auto\" or an encoding name like \"CP437\"".into(),
            ),
        }
    }
    problem
}

/// Set `[appearance] key = "token"`, keeping a comment written after an existing value.
fn save_appearance(file: &Path, key: &str, new: toml_edit::Value) -> std::io::Result<()> {
    save_value(file, "appearance", key, new)
}

/// Set `[table] key = value`, keeping a comment written after an existing value.
fn save_value(file: &Path, table: &str, key: &str, new: toml_edit::Value) -> std::io::Result<()> {
    edit(file, |doc| {
        let entry = doc
            .entry(table)
            .or_insert_with(|| Item::Table(Table::new()));
        let Some(table) = entry.as_table_like_mut() else {
            return Err(invalid(&format!("[{table}] is not a table")));
        };
        match table.get_mut(key).and_then(Item::as_value_mut) {
            Some(old) => {
                let decor = old.decor().clone();
                *old = new;
                *old.decor_mut() = decor;
            }
            None => {
                table.insert(key, Item::Value(new));
            }
        }
        Ok(())
    })
}

/// A parse error on one line: where it is and what is wrong, without TOML's source excerpt.
fn syntax_error(text: &str, error: &toml_edit::TomlError) -> String {
    let message = error.message().trim().replace('\n', " ");
    match error.span() {
        Some(span) => {
            let before = &text[..span.start.min(text.len())];
            let line = before.matches('\n').count() + 1;
            let column = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
            format!("config.toml, line {line}, column {column}: {message}")
        }
        None => format!("config.toml: {message}"),
    }
}

fn invalid(message: &str) -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("config.toml: {message}"),
    )
}

/// Parse `file` (or start empty), change it with `change`, and replace it atomically.
fn edit(
    file: &Path,
    change: impl FnOnce(&mut DocumentMut) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let text = match std::fs::read_to_string(file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    // Never overwrite a file the owner is in the middle of fixing.
    let mut doc = text.parse::<DocumentMut>().map_err(|e| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, syntax_error(&text, &e))
    })?;
    change(&mut doc)?;
    let dir = file
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(doc.to_string().as_bytes())?;
    if let Ok(meta) = std::fs::metadata(file) {
        temp.as_file().set_permissions(meta.permissions())?;
    }
    temp.as_file().sync_all()?;
    temp.persist(file).map_err(|e| e.error)?;
    std::fs::File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_app_round_trips_without_changing_other_settings() {
        use crate::terminal::TerminalApp;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(
            &file,
            "[general]\nterminal_app = \"automatic\" # keep\n[custom]\nother = true\n",
        )
        .unwrap();
        Config::save_terminal(&file, TerminalApp::Kitty).unwrap();
        let (config, problem) = Config::load(&file);
        assert_eq!(problem, None);
        assert_eq!(config.terminal, TerminalApp::Kitty);
        assert!(
            std::fs::read_to_string(file)
                .unwrap()
                .contains("# keep\n[custom]\nother = true")
        );
        assert_eq!(Config::default().terminal, TerminalApp::Automatic);
        let other = if cfg!(target_os = "macos") {
            "konsole"
        } else {
            "iterm"
        };
        for value in ["unknown", other] {
            let text = format!("[general]\nterminal_app = '{value}'");
            assert!(Config::parse(&text).1.is_some(), "{value}");
        }
    }

    #[test]
    fn downloads_table_reads_and_saves() {
        let (config, problem) = Config::parse(
            "[downloads]\nstreams = 8\nat_once = 0\nfolder = \"~/Inbox\"\n\
             clear_finished = \"day\"\ntoolbar_button = false\n",
        );
        assert_eq!(
            config.downloads,
            DownloadPrefs {
                streams: 8,
                folder: Some(crate::paths::home().join("Inbox")),
                clear_finished: ClearFinished::Day,
                toolbar_button: false,
                ..DownloadPrefs::default()
            }
        );
        assert!(problem.unwrap().0.contains("at_once"));
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "[downloads]\nstreams = 4 # keep\n").unwrap();
        let new = DownloadPrefs {
            per_server: 16,
            speed_limit: 2500,
            folder: Some("/data/in".into()),
            clear_finished: ClearFinished::Quit,
            ..DownloadPrefs::default()
        };
        Config::save_downloads(&file, &DownloadPrefs::default(), &new).unwrap();
        assert_eq!(Config::load(&file).0.downloads, new);
        assert!(std::fs::read_to_string(&file).unwrap().contains("# keep"));
        Config::save_downloads(&file, &new, &DownloadPrefs::default()).unwrap();
        assert_eq!(Config::load(&file).0.downloads, DownloadPrefs::default());
    }

    #[test]
    fn diskusage_table_reads_and_saves() {
        let (config, problem) = Config::parse(
            "[diskusage]\nsize = \"apparent\"\none_filesystem = false\nhidden = \"follow\"\n\
             exclude = [\"node_modules\", \"/proc\"]\ncolours = \"age\"\ncushions = false\n\
             labels = false\nmin_tile = 8\ncache_scans = false\nthreads = 6\n",
        );
        assert_eq!(problem, None);
        assert_eq!(
            config.disk_usage,
            DiskUsagePrefs {
                size: DuSize::Apparent,
                one_filesystem: false,
                hidden: DuHidden::Follow,
                exclude: vec!["node_modules".into(), "/proc".into()],
                colours: DuColours::Age,
                cushions: false,
                labels: false,
                min_tile: 8,
                cache_scans: false,
                threads: Some(6),
            }
        );
        let (config, problem) =
            Config::parse("[diskusage]\nmin_tile = 0\nthreads = \"many\"\nsize = 3\n");
        assert_eq!(config.disk_usage, DiskUsagePrefs::default());
        assert!(problem.is_some());

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "# mine\n[diskusage]\nsize = \"allocated\" # keep\n").unwrap();
        let new = DiskUsagePrefs {
            size: DuSize::Apparent,
            exclude: vec!["*.tmp".into()],
            threads: Some(4),
            ..DiskUsagePrefs::default()
        };
        Config::save_disk_usage(&file, &DiskUsagePrefs::default(), &new).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("size = \"apparent\" # keep"), "{text}");
        assert!(!text.contains("cushions"), "only changed keys: {text}");
        assert_eq!(Config::parse(&text).0.disk_usage, new);
        Config::save_disk_usage(&file, &new, &DiskUsagePrefs::default()).unwrap();
        assert_eq!(Config::load(&file).0.disk_usage, DiskUsagePrefs::default());
    }

    #[test]
    fn archives_table_reads_and_saves() {
        let (config, problem) = Config::parse(
            "[archives]\nopen = \"app\"\nextract_here = \"folder\"\nconsole = \"summary\"\n\
             close_when_done = true\ntrash_archive_after = true\npublish_damaged = false\n\
             external_tools = \"never\"\nzip_encoding = \"CP866\"\n",
        );
        assert_eq!(problem, None);
        assert_eq!(
            config.archives,
            ArchivePrefs {
                open: OpenArchives::App,
                extract_here: ExtractHere::Folder,
                console: ConsoleDetail::Summary,
                close_when_done: true,
                trash_archive_after: true,
                publish_damaged: false,
                external_tools: ExternalTools::Never,
                zip_encoding: Some("CP866".into()),
            }
        );
        // Bad values keep the defaults and say why.
        let (config, problem) =
            Config::parse("[archives]\nextract_here = \"none\"\nzip_encoding = \"a b\"\n");
        assert_eq!(config.archives, ArchivePrefs::default());
        assert!(problem.is_some());
        let (_, problem) = Config::parse("[archives]\nextract_here = 3\n");
        assert!(
            problem
                .unwrap()
                .0
                .contains("\"smart\" or \"folder\" or \"flat\""),
            "the message lists the values"
        );

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "# mine\n[archives]\nopen = \"browse\" # keep\n").unwrap();
        let new = ArchivePrefs {
            open: OpenArchives::App,
            zip_encoding: Some("SHIFT_JIS".into()),
            ..ArchivePrefs::default()
        };
        Config::save_archives(&file, &ArchivePrefs::default(), &new).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("# mine\n"), "{text}");
        assert!(text.contains("open = \"app\" # keep"), "{text}");
        assert!(
            !text.contains("console"),
            "only changed keys are written: {text}"
        );
        assert_eq!(Config::parse(&text).0.archives, new);
        // Back to auto.
        Config::save_archives(&file, &new, &ArchivePrefs::default()).unwrap();
        assert_eq!(Config::load(&file).0.archives, ArchivePrefs::default());
    }

    #[test]
    fn files_table_reads_and_saves_hidden_settings() {
        let (config, problem) = Config::parse(
            "[files]\nshow_hidden = true\nremember_hidden = \"global\"\n\
             hidden_folders = \"hide\"\nhonour_hidden_file = false\nhidden_last = false\n\
             system_files = true\n\
             hide_patterns = [\"*~\", \"node_modules\"]\n",
        );
        assert_eq!(problem, None);
        assert_eq!(
            config.hidden,
            HiddenPrefs {
                show: true,
                remember: Remember::Global,
                folders: HiddenFolders::Hide,
                honour_hidden_file: false,
                last: false,
                patterns: vec!["*~".into(), "node_modules".into()],
                system_files: true,
            }
        );
        let (config, problem) =
            Config::parse("[files]\nhidden_folders = \"sometimes\"\nhide_patterns = [1]\n");
        assert_eq!(config.hidden, HiddenPrefs::default());
        assert!(problem.is_some_and(|p| p.0.contains("files.")));

        // Only changed keys are written, and comments elsewhere survive.
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("config.toml");
        std::fs::write(&file, "# mine\n[files]\nshow_hidden = false # keep\n").unwrap();
        let old = HiddenPrefs::default();
        let new = HiddenPrefs {
            show: true,
            patterns: vec!["*.bak".into()],
            ..old.clone()
        };
        Config::save_hidden(&file, &old, &new).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("# mine"));
        assert!(text.contains("show_hidden = true # keep"), "{text}");
        assert!(
            !text.contains("hidden_last"),
            "unchanged keys aren't written: {text}"
        );
        assert_eq!(Config::load(&file).0.hidden, new);
    }

    #[test]
    fn missing_and_empty_files_are_the_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            Config::load(&dir.path().join("config.toml")),
            (Config::default(), None)
        );
        assert_eq!(Config::parse(""), (Config::default(), None));
    }

    #[test]
    fn reads_the_theme_and_reports_bad_values() {
        let (config, problem) = Config::parse("[appearance]\ntheme = \"high-contrast\"\n");
        assert_eq!(config.theme, Theme::HighContrast);
        assert_eq!(problem, None);
        let (config, problem) = Config::parse("[appearance]\naccent = \"neon\"\n");
        assert_eq!(config.accent, Accent::RED);
        assert!(problem.unwrap().0.contains("\"theme\""));
        let (config, problem) = Config::parse("[appearance]\naccent = \"#E5484D\"\n");
        assert_eq!(config.accent, Accent::Custom([0xe5, 0x48, 0x4d]));
        assert!(config.accent_chosen, "the default red, but picked");
        assert!(!Config::parse("").0.accent_chosen);
        assert_eq!(problem, None);
        assert_eq!(config.accent.token(), "#e5484d");
        assert_eq!(Accent::from_token("#12345"), None);
        assert_eq!(Accent::from_token("#12345g"), None);
        let (config, problem) = Config::parse("[appearance]\ntheme = \"purple\"\n");
        assert_eq!(config.theme, Theme::Blackbird);
        assert!(problem.unwrap().0.contains("\"high-contrast\""));
        let (config, problem) = Config::parse("# hi\n[appearance\n");
        assert_eq!(config, Config::default());
        let problem = problem.unwrap().0;
        assert!(
            problem.starts_with("config.toml, line 2, column "),
            "{problem}"
        );
        assert!(!problem.contains('\n'), "one line: {problem}");
    }

    #[test]
    fn the_dropped_dark_chrome_theme_reads_as_dark() {
        assert_eq!(Theme::from_token("dark-chrome"), Some(Theme::Dark));
        for theme in Theme::ALL {
            assert_eq!(Theme::from_token(theme.token()), Some(theme));
        }
    }

    #[test]
    fn saving_keeps_comments_and_unknown_keys() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("xxplorer/config.toml");
        Config::save_theme(&file, Theme::Dark).unwrap();
        assert_eq!(Config::load(&file).0.theme, Theme::Dark);
        Config::save_theme(&file, Theme::BlackbirdLight).unwrap();
        assert_eq!(Config::load(&file).0.theme, Theme::BlackbirdLight);
        Config::save_theme(&file, Theme::Dark).unwrap();

        let hand = "# my settings\n[appearance]\ntheme = \"dark\" # night owl\nfuture = 3\n\n[other]\nx = 1\n";
        std::fs::write(&file, hand).unwrap();
        Config::save_theme(&file, Theme::Light).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, hand.replace("\"dark\"", "\"light\""));
        assert_eq!(
            Config::load(&file),
            (
                Config {
                    theme: Theme::Light,
                    accent: Accent::RED,
                    accent_chosen: false,
                    badges: BadgeStyle::Blue,
                    corners: Corners::Rounded,
                    density: Density::Comfortable,
                    tint: BackgroundTint::Theme,
                    scale: Scale::Plasma,
                    font: None,
                    mono_font: None,
                    click: Click::Plasma,
                    tooltips: true,
                    tips: true,
                    dates: crate::dates::DateStyle::Relative,
                    hidden: HiddenPrefs::default(),
                    archives: ArchivePrefs::default(),
                    disk_usage: DiskUsagePrefs::default(),
                    downloads: DownloadPrefs::default(),
                    general: GeneralPrefs::default(),
                    terminal: crate::terminal::TerminalApp::Automatic,
                    previews: PreviewPrefs::default(),
                    gallery: GalleryPrefs::default(),
                },
                None
            )
        );
        Config::save_accent(&file, Accent::Custom([0x34, 0x78, 0xf6])).unwrap();
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("accent = \"#3478f6\"")
        );
        assert_eq!(
            Config::load(&file).0.accent,
            Accent::Custom([0x34, 0x78, 0xf6])
        );
        Config::save_accent(&file, Accent::Theme).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("theme = \"light\" # night owl\nfuture = 3\naccent = \"theme\"\n"),
            "{text}"
        );
        assert_eq!(Config::load(&file).0.accent, Accent::Theme);
        Config::save_badges(&file, BadgeStyle::Metal).unwrap();
        assert_eq!(Config::load(&file).0.badges, BadgeStyle::Metal);
        let (config, problem) = Config::parse("[appearance]\nbadges = \"gold\"\n");
        assert_eq!(config.badges, BadgeStyle::Blue);
        assert!(problem.is_some());
        assert_eq!(Config::load(&file).0.corners, Corners::Rounded);
        Config::save_corners(&file, Corners::Sharp).unwrap();
        assert_eq!(Config::load(&file).0.corners, Corners::Sharp);
        let (config, problem) = Config::parse("[appearance]\ncorners = \"bevelled\"\n");
        assert_eq!(config.corners, Corners::Rounded);
        assert!(problem.unwrap().0.contains("\"sharp\""));
        assert_eq!(Config::load(&file).0.density, Density::Comfortable);
        Config::save_density(&file, Density::Compact).unwrap();
        assert_eq!(Config::load(&file).0.density, Density::Compact);
        let (config, problem) = Config::parse("[appearance]\ndensity = \"cosy\"\n");
        assert_eq!(config.density, Density::Comfortable);
        assert!(problem.unwrap().0.contains("\"compact\""));
        assert_eq!(Config::load(&file).0.tint, BackgroundTint::Theme);
        Config::save_tint(&file, BackgroundTint::Violet).unwrap();
        assert_eq!(Config::load(&file).0.tint, BackgroundTint::Violet);
        let (config, problem) = Config::parse("[appearance]\ntint = \"plaid\"\n");
        assert_eq!(config.tint, BackgroundTint::Theme);
        assert!(problem.unwrap().0.contains("violet"));
        assert_eq!(Config::load(&file).0.font, None);
        Config::save_font(&file, false, Some("Noto Sans")).unwrap();
        Config::save_font(&file, true, Some("JetBrains Mono")).unwrap();
        let config = Config::load(&file).0;
        assert_eq!(config.font.as_deref(), Some("Noto Sans"));
        assert_eq!(config.mono_font.as_deref(), Some("JetBrains Mono"));
        Config::save_font(&file, false, None).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.lines().any(|l| l.starts_with("font ")), "{text}");
        assert!(text.contains("mono_font = \"JetBrains Mono\""));
        assert_eq!(Config::load(&file).0.font, None, "the theme's own again");
        assert_eq!(
            Config::parse("[appearance]\nfont = \"  \"\n").0.font,
            None,
            "blank is the theme's own"
        );
        assert!(Config::parse("[appearance]\nmono_font = 3\n").1.is_some());
        Config::save_scale(&file, Scale::Percent(125)).unwrap();
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("scale = 125\n")
        );
        assert_eq!(Config::load(&file).0.scale, Scale::Percent(125));
        Config::save_scale(&file, Scale::Plasma).unwrap();
        assert_eq!(Config::load(&file).0.scale, Scale::Plasma);
        Config::save_click(&file, Click::Single).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.ends_with("[behaviour]\nclick = \"single\"\n"),
            "{text}"
        );
        assert_eq!(Config::load(&file).0.click, Click::Single);
        Config::save_tooltips(&file, false).unwrap();
        assert!(!Config::load(&file).0.tooltips);
        assert!(Config::parse("").0.tooltips, "on by default");
        Config::save_tips(&file, false).unwrap();
        assert!(!Config::load(&file).0.tips);
        assert!(Config::parse("").0.tips, "on by default");
        Config::save_dates(&file, crate::dates::DateStyle::Absolute).unwrap();
        assert!(
            std::fs::read_to_string(&file)
                .unwrap()
                .contains("[view]\ndates = \"absolute\"\n")
        );
        assert_eq!(
            Config::load(&file).0.dates,
            crate::dates::DateStyle::Absolute
        );
        let (_, problem) = Config::parse("[view]\ndates = \"fuzzy\"\n");
        assert!(problem.unwrap().0.contains("view.dates"));
        let (_, problem) = Config::parse("[behaviour]\ntooltips = \"yes\"\n");
        assert!(problem.unwrap().0.contains("tooltips"));
        let (_, problem) = Config::parse("[behaviour]\ntips = 1\n");
        assert!(problem.unwrap().0.contains("behaviour.tips"));
        let (_, problem) = Config::parse("[behaviour]\nclick = \"triple\"\n");
        assert!(problem.unwrap().0.contains("behaviour.click"));
    }

    /// Every key the pane saves belongs to one section, so "Reset all" reaches it.
    #[test]
    fn every_saved_key_belongs_to_one_section() {
        let all: Vec<(&str, &str)> = SECTION_KEYS
            .iter()
            .flat_map(|(_, keys)| keys.iter().copied())
            .collect();
        let mut sorted = all.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), all.len(), "no key is in two sections");
        let mut general = GeneralPrefs::default();
        let words = general.words();
        let switches = general.switches();
        for (table, key) in switches
            .iter()
            .map(|(t, k, _)| (*t, *k))
            .chain(words.iter().map(|(t, k, _)| (*t, *k)))
        {
            assert!(all.contains(&(table, key)), "[{table}] {key}");
        }
        assert_eq!(section_keys("confirmations").len(), 5);
        assert!(section_keys("keyboard").is_empty());
    }

    /// Resetting a section takes out only its keys, keeps comments and unknown keys, and keeps
    /// the file as it was beside it; resetting everything leaves a file that reads as defaults.
    #[test]
    fn a_reset_takes_out_only_its_keys() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let text = "# mine\n[appearance]\ntheme = \"light\" # picked in June\nwallpaper = \"x\"\n\n[confirm]\ntrash = false\ndelete = false\n\n[behaviour]\ntooltips = false\n";
        std::fs::write(&file, text).unwrap();
        Config::reset(&file, section_keys("confirmations")).unwrap();
        assert_eq!(std::fs::read_to_string(backup_of(&file)).unwrap(), text);
        let after = std::fs::read_to_string(&file).unwrap();
        assert!(after.contains("# mine") && after.contains("# picked in June"));
        assert!(after.contains("wallpaper = \"x\""), "unknown keys stay");
        let config = Config::load(&file).0;
        let defaults = GeneralPrefs::default();
        assert_eq!(config.general.confirm_trash, defaults.confirm_trash);
        assert!(config.general.confirm_delete, "back to asking");
        assert_eq!(config.theme, Theme::Light, "other sections stay");
        assert!(!config.tooltips);

        Config::reset_all(&file).unwrap();
        let after = std::fs::read_to_string(&file).unwrap();
        assert!(after.contains("# mine") && after.contains("wallpaper = \"x\""));
        assert_eq!(Config::load(&file), (Config::default(), None));
        assert!(
            std::fs::read_to_string(backup_of(&file))
                .unwrap()
                .contains("theme = \"light\""),
            "the backup is the file before this reset"
        );
        let mut new = Config::load(&file).0;
        new.tooltips = false;
        new.general.startup_split = true;
        new.hidden.show = true;
        new.previews.remote = true;
        new.archives.open = OpenArchives::App;
        Config::save_changes(&file, &Config::default(), &new).unwrap();
        assert_eq!(
            Config::load(&file).0,
            new,
            "every imported setting is saved"
        );
        assert!(std::fs::read_to_string(&file).unwrap().contains("# mine"));
        let missing = dir.path().join("none.toml");
        Config::reset_all(&missing).unwrap();
        assert!(!missing.exists() && !backup_of(&missing).exists());
    }

    #[test]
    fn scales_are_plasma_or_a_snapped_percentage() {
        let scale = |v: &str| Config::parse(&format!("[appearance]\nscale = {v}\n"));
        assert_eq!(scale("\"plasma\"").0.scale, Scale::Plasma);
        assert_eq!(scale("120").0.scale, Scale::Percent(120));
        assert_eq!(scale("123").0.scale, Scale::Percent(125), "snapped to 5 %");
        assert_eq!(scale("117.4").0.scale, Scale::Percent(115));
        assert_eq!(scale("40").0.scale, Scale::Percent(80), "clamped");
        assert_eq!(scale("400").0.scale, Scale::Percent(160));
        let (config, problem) = scale("\"huge\"");
        assert_eq!(config.scale, Scale::Plasma);
        assert!(problem.unwrap().0.contains("percentage"));
    }

    #[test]
    fn a_broken_file_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "[appearance\ntheme = \"dark\"\n").unwrap();
        assert!(Config::save_theme(&file, Theme::Light).is_err());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "[appearance\ntheme = \"dark\"\n"
        );
        std::fs::write(&file, "appearance = 3\n").unwrap();
        assert!(Config::save_theme(&file, Theme::Light).is_err());
    }

    #[test]
    fn general_prefs_parse_and_save_into_their_tables() {
        let (config, problem) = Config::parse(
            "[general]\nstartup = \"/home/u/work\"\nstartup_split = true\n\
             [files]\nnatural_sort = false\ncase_sensitive = true\nfolders_first = false\n\
             [behaviour]\ntyping = \"filter\"\n[sidebar]\nzfs_datasets = true\n\
             usage_bars = false\nsystem_mounts = true\nempty_drives = true\n",
        );
        assert!(problem.is_none(), "{problem:?}");
        assert!(config.general.zfs_datasets && !GeneralPrefs::default().zfs_datasets);
        // S32's three, each the other way from its default.
        let d = GeneralPrefs::default();
        assert!(d.usage_bars && !d.system_mounts && !d.empty_drives);
        let g = &config.general;
        assert!(!g.usage_bars && g.system_mounts && g.empty_drives);
        let g = &config.general;
        assert_eq!(g.startup, Startup::Folder("/home/u/work".into()));
        assert!(g.startup_split && !g.natural_sort && g.case_sensitive && !g.folders_first);
        assert_eq!(g.typing, Typing::Filter);
        let (_, problem) = Config::parse("[general]\nstartup = \"somewhere\"\n");
        assert!(problem.is_some());
        let (_, problem) = Config::parse("[behaviour]\ntyping = \"shout\"\n");
        assert!(problem.is_some());
        let (config, problem) = Config::parse("[search]\nindex = \"plocate\"\n");
        assert!(problem.is_none(), "{problem:?}");
        assert_eq!(config.general.search_index, SearchIndex::Plocate);
        let (config, problem) = Config::parse("[search]\nindex = \"google\"\n");
        assert!(
            problem
                .unwrap()
                .0
                .contains("\"auto\", \"baloo\", \"plocate\", \"spotlight\" or \"walk\"")
        );
        assert_eq!(config.general.search_index, SearchIndex::Auto);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "# mine\n[behaviour]\nclick = \"single\"\n").unwrap();
        let new = GeneralPrefs {
            startup: Startup::Home,
            typing: Typing::Search,
            case_sensitive: true,
            ..GeneralPrefs::default()
        };
        Config::save_general(&file, &GeneralPrefs::default(), &new).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("# mine"), "{text}");
        let (again, problem) = Config::parse(&text);
        assert!(problem.is_none());
        assert_eq!(again.general, new);
        assert_eq!(again.click, Click::Single, "other keys kept");
    }

    #[test]
    fn confirmations_tabs_and_extensions_parse_and_save() {
        let (config, problem) = Config::parse(
            "[files]\nextensions = \"hide-known\"\n\
             [confirm]\ntrash = true\ncloud_trash = false\ndelete = false\nrun_executables = \"open\"\n\
             [general]\nexternal_open = \"tab\"\ntab_bar = \"always\"\n\
             middle_click = \"window\"\nsplit_close = \"active\"\n",
        );
        assert!(problem.is_none(), "{problem:?}");
        let g = &config.general;
        assert_eq!(g.extensions, Extensions::HideKnown);
        assert!(g.confirm_trash && !g.confirm_delete && g.confirm_empty_trash);
        assert!(!g.confirm_cloud_trash);
        assert_eq!(g.run_executables, RunExecutables::Open);
        assert_eq!(g.external_open, ExternalOpen::Tab);
        assert_eq!(g.tab_bar, TabBar::Always);
        assert_eq!(g.middle_click, MiddleClick::Window);
        assert_eq!(g.split_close, SplitClose::Active);
        let (_, problem) = Config::parse("[general]\ntab_bar = \"never\"\n");
        assert_eq!(
            problem.unwrap().0,
            "config.toml: general.tab_bar must be \"when-needed\" or \"always\""
        );

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        Config::save_general(&file, &GeneralPrefs::default(), g).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("[confirm]") && !text.contains("empty_trash"),
            "{text}"
        );
        assert_eq!(&Config::parse(&text).0.general, g);
    }

    #[test]
    fn the_status_bar_parses_saves_and_names_its_words() {
        let g = Config::default().general;
        assert_eq!(g.status_bar, StatusBar::Full);
        assert!(g.status_zoom && g.status_free_space);
        let (config, problem) =
            Config::parse("[statusbar]\nmode = \"compact\"\nzoom = false\nfree_space = false\n");
        assert!(problem.is_none(), "{problem:?}");
        let g = config.general;
        assert_eq!(g.status_bar, StatusBar::Compact);
        assert!(!g.status_zoom && !g.status_free_space);
        let (_, problem) = Config::parse("[statusbar]\nmode = \"small\"\n");
        assert_eq!(
            problem.unwrap().0,
            "config.toml: statusbar.mode must be \"full\", \"compact\" or \"hidden\""
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let hidden = GeneralPrefs {
            status_bar: StatusBar::Hidden,
            ..GeneralPrefs::default()
        };
        Config::save_general(&file, &GeneralPrefs::default(), &hidden).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("[statusbar]\nmode = \"hidden\""), "{text}");
        assert_eq!(Config::parse(&text).0.general, hidden);
    }

    #[test]
    fn icon_spacing_parses_saves_and_names_its_words() {
        assert_eq!(Config::default().general.icon_spacing, IconSpacing::Normal);
        let (_, problem) = Config::parse("[view]\nicon_spacing = \"far\"\n");
        assert_eq!(
            problem.unwrap().0,
            "config.toml: view.icon_spacing must be \"normal\", \"close\" or \"wide\""
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let wide = GeneralPrefs {
            icon_spacing: IconSpacing::Wide,
            ..GeneralPrefs::default()
        };
        Config::save_general(&file, &GeneralPrefs::default(), &wide).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("[view]\nicon_spacing = \"wide\""), "{text}");
        assert_eq!(Config::parse(&text).0.general, wide);
    }

    #[test]
    fn folder_size_parses_saves_and_names_its_words() {
        assert_eq!(Config::default().general.folder_size, FolderSize::Items);
        let (config, problem) = Config::parse("[files]\nfolder_size = \"size\"\n");
        assert!(problem.is_none(), "{problem:?}");
        assert_eq!(config.general.folder_size, FolderSize::Size);
        let (_, problem) = Config::parse("[files]\nfolder_size = \"bytes\"\n");
        assert_eq!(
            problem.unwrap().0,
            "config.toml: files.folder_size must be \"items\", \"size\" or \"none\""
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let none = GeneralPrefs {
            folder_size: FolderSize::None,
            ..GeneralPrefs::default()
        };
        Config::save_general(&file, &GeneralPrefs::default(), &none).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("[files]\nfolder_size = \"none\""), "{text}");
        assert_eq!(Config::parse(&text).0.general.folder_size, FolderSize::None);
    }

    #[test]
    fn context_menu_choices_parse_and_save() {
        let general = Config::default().general;
        assert!(general.menu_hidden.is_empty() && general.services_disabled.is_empty());
        assert!(!general.show_delete);
        let (config, problem) = Config::parse(
            "[menu]\nhide = [\"paste-from\", \"future-item\"]\n\
             servicemenus_disabled = [\"compressHere\"]\nshow_delete = true\n",
        );
        assert!(problem.is_none(), "{problem:?}");
        assert_eq!(config.general.menu_hidden, ["paste-from", "future-item"]);
        assert_eq!(config.general.services_disabled, ["compressHere"]);
        assert!(config.general.show_delete);
        let (_, problem) = Config::parse("[menu]\nhide = \"paste-from\"\n");
        assert!(problem.unwrap().0.contains("menu.hide must be a list"));

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(&file, "# mine\n[menu]\nhide = [\"select-all\"] # keep\n").unwrap();
        let chosen = GeneralPrefs {
            menu_hidden: vec!["select-all".into(), "tags".into()],
            services_disabled: vec!["openTerminalHere".into()],
            show_delete: true,
            ..GeneralPrefs::default()
        };
        let before = GeneralPrefs {
            menu_hidden: vec!["select-all".into()],
            ..GeneralPrefs::default()
        };
        Config::save_general(&file, &before, &chosen).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("# mine\n"), "{text}");
        assert_eq!(Config::parse(&text).0.general, chosen);
    }

    #[test]
    fn preview_pane_settings_parse_and_save() {
        let general = Config::default().general;
        assert_eq!(general.preview_fields, PreviewField::ALL);
        assert!(general.play_media);
        // Any order in the file; the pane's order in the settings.
        let (config, problem) =
            Config::parse("[preview]\nfields = [\"where\", \"kind\"]\nplay_media = false\n");
        assert!(problem.is_none(), "{problem:?}");
        assert_eq!(
            config.general.preview_fields,
            [PreviewField::Kind, PreviewField::Where]
        );
        assert!(!config.general.play_media);
        let (config, problem) = Config::parse("[preview]\nfields = [\"kind\", \"colour\"]\n");
        assert!(
            problem
                .unwrap()
                .0
                .starts_with("config.toml: preview.fields must be a list")
        );
        assert_eq!(config.general.preview_fields, PreviewField::ALL);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let few = GeneralPrefs {
            preview_fields: vec![PreviewField::Size, PreviewField::Track],
            play_media: false,
            ..GeneralPrefs::default()
        };
        Config::save_general(&file, &GeneralPrefs::default(), &few).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("[preview]\n"), "{text}");
        assert!(text.contains("fields = [\"size\", \"track\"]\n"), "{text}");
        assert!(text.contains("play_media = false\n"), "{text}");
        assert_eq!(Config::parse(&text).0.general, few);
        assert_eq!(PreviewField::of_label("Track"), Some(PreviewField::Track));
        assert_eq!(PreviewField::of_label("Contents"), None);
    }

    #[test]
    fn match_contents_parses_and_saves() {
        assert!(!Config::default().general.match_contents);
        let (config, problem) = Config::parse("[view]\nmatch_contents = true\n");
        assert!(problem.is_none(), "{problem:?}");
        assert!(config.general.match_contents);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let on = GeneralPrefs {
            match_contents: true,
            ..GeneralPrefs::default()
        };
        Config::save_general(&file, &GeneralPrefs::default(), &on).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("[view]\nmatch_contents = true"), "{text}");
        assert!(Config::parse(&text).0.general.match_contents);
    }

    #[test]
    fn icon_label_lines_parse_and_save() {
        assert_eq!(Config::default().general.icon_label_lines, 1);
        let (config, problem) = Config::parse("[view]\nicon_label_lines = 3\n");
        assert!(problem.is_none(), "{problem:?}");
        assert_eq!(config.general.icon_label_lines, 3);
        for bad in ["0", "5", "\"two\""] {
            let (config, problem) = Config::parse(&format!("[view]\nicon_label_lines = {bad}\n"));
            assert_eq!(
                problem.unwrap().0,
                "config.toml: view.icon_label_lines must be 1, 2, 3 or 4"
            );
            assert_eq!(config.general.icon_label_lines, 1);
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let four = GeneralPrefs {
            icon_label_lines: 4,
            ..GeneralPrefs::default()
        };
        Config::save_general(&file, &GeneralPrefs::default(), &four).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("[view]\nicon_label_lines = 4"), "{text}");
        assert_eq!(Config::parse(&text).0.general, four);
    }

    #[test]
    fn new_folder_view_parses_and_saves() {
        use crate::view::{Column, ViewMode};
        let g = Config::default().general;
        assert_eq!(g.new_folder_view(), None, "the last-used view, as before");
        let (config, problem) = Config::parse(
            "[view]\ndefault_mode = \"icons\"\ndefault_icon_size = 128\n\
             default_list_icon_size = 22\ndefault_columns = [\"size\", \"created\", \"size\"]\n",
        );
        assert!(problem.is_none(), "{problem:?}");
        let view = config.general.new_folder_view().unwrap();
        assert_eq!(
            (view.mode, view.icon_zoom, view.list_zoom),
            (ViewMode::Icons, 4, 1)
        );
        assert_eq!(view.columns, [Column::Size, Column::Created], "once each");
        for (text, says) in [
            (
                "default_mode = \"tiles\"",
                "view.default_mode must be \"last\", \"list\", \"icons\", \"columns\" or \"gallery\"",
            ),
            (
                "default_icon_size = 100",
                "view.default_icon_size must be one of 32, 48, 64, 96, 128, 192, 256, 384, 512",
            ),
            (
                "default_list_icon_size = \"big\"",
                "view.default_list_icon_size must be one of 16, 22, 32, 48, 64, 96",
            ),
            (
                "default_columns = [\"origin\"]",
                "view.default_columns must be a list",
            ),
            (
                "default_columns = \"size\"",
                "view.default_columns must be a list",
            ),
        ] {
            let (_, problem) = Config::parse(&format!("[view]\n{text}\n"));
            let problem = problem.unwrap().0;
            assert!(
                problem.starts_with(&format!("config.toml: {says}")),
                "{problem}"
            );
        }
        // Saved as pixels and words, and read back the same.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let chosen = GeneralPrefs {
            default_mode: Some(ViewMode::Columns),
            default_icon_zoom: 0,
            default_list_zoom: 5,
            default_columns: vec![Column::Kind, Column::Modified],
            ..GeneralPrefs::default()
        };
        Config::save_general(&file, &GeneralPrefs::default(), &chosen).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        for line in [
            "default_mode = \"columns\"",
            "default_icon_size = 32",
            "default_list_icon_size = 96",
            "default_columns = [\"kind\", \"modified\"]",
        ] {
            assert!(text.contains(line), "{line} in {text}");
        }
        assert_eq!(Config::parse(&text).0.general, chosen);
        // Back to the last-used view keeps the chosen sizes and columns for next time.
        let last = GeneralPrefs {
            default_mode: None,
            ..chosen.clone()
        };
        Config::save_general(&file, &chosen, &last).unwrap();
        let back = Config::parse(&std::fs::read_to_string(&file).unwrap())
            .0
            .general;
        assert_eq!(back, last);
    }

    #[test]
    fn rename_settings_parse_and_save() {
        let g = Config::default().general;
        assert_eq!(
            (g.rename, g.rename_select),
            (RenameStyle::Inline, RenameSelect::Stem)
        );
        let (config, problem) =
            Config::parse("[behaviour]\nrename = \"dialog\"\nrename_select = \"all\"\n");
        assert!(problem.is_none(), "{problem:?}");
        let g = config.general;
        assert_eq!(
            (g.rename, g.rename_select),
            (RenameStyle::Dialog, RenameSelect::All)
        );
        let (_, problem) = Config::parse("[behaviour]\nrename = \"popup\"\n");
        assert_eq!(
            problem.unwrap().0,
            "config.toml: behaviour.rename must be \"inline\" or \"dialog\""
        );
        let (_, problem) = Config::parse("[behaviour]\nrename_select = \"name\"\n");
        assert_eq!(
            problem.unwrap().0,
            "config.toml: behaviour.rename_select must be \"stem\" or \"all\""
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let dialog = GeneralPrefs {
            rename: RenameStyle::Dialog,
            rename_select: RenameSelect::All,
            ..GeneralPrefs::default()
        };
        Config::save_general(&file, &GeneralPrefs::default(), &dialog).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(
            text.contains("[behaviour]\nrename = \"dialog\"\nrename_select = \"all\""),
            "{text}"
        );
        assert_eq!(Config::parse(&text).0.general, dialog);
    }

    #[test]
    fn toolbar_buttons_round_trip() {
        let (config, problem) =
            Config::parse("[toolbar]\nbuttons = [\"terminal\", \"view\", \"terminal\"]\n");
        assert_eq!(problem, None);
        assert_eq!(config.general.toolbar, [Tool::Terminal, Tool::View]);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        Config::save_general(&file, &GeneralPrefs::default(), &config.general).unwrap();
        assert_eq!(Config::load(&file).0.general, config.general);
        assert_eq!(
            Config::parse("[toolbar]\nbuttons = []\n").0.general.toolbar,
            []
        );
        let (config, problem) = Config::parse("[toolbar]\nbuttons = [\"up\"]\n");
        assert!(
            problem
                .unwrap()
                .0
                .contains("toolbar.buttons must be a list")
        );
        assert_eq!(config.general.toolbar, Tool::DEFAULT);

        let mut tools = Tool::DEFAULT.to_vec();
        Tool::View.shift(&mut tools, false);
        Tool::Split.shift(&mut tools, true);
        assert_eq!(tools, Tool::DEFAULT);
        Tool::View.shift(&mut tools, true);
        Tool::Split.toggle(&mut tools);
        Tool::NewFolder.toggle(&mut tools);
        assert_eq!(tools, [Tool::Search, Tool::View, Tool::NewFolder]);
    }

    #[test]
    fn search_defaults_round_trip() {
        let (config, problem) = Config::parse(
            "[search]\nscope = \"everywhere\"\ncontent = true\narchives = true\nhidden = \"exclude\"\n\
             exclude = [\"node_modules\", \"*.o\"]\n",
        );
        assert_eq!(problem, None);
        let g = &config.general;
        assert_eq!(
            (g.search_in, g.search_contents, g.search_hidden),
            (SearchIn::Everywhere, true, SearchHidden::Exclude)
        );
        assert!(g.search_archives && !GeneralPrefs::default().search_archives);
        assert_eq!(g.search_exclude, ["node_modules", "*.o"]);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        Config::save_general(&file, &GeneralPrefs::default(), g).unwrap();
        assert_eq!(&Config::load(&file).0.general, g);
        let (_, problem) = Config::parse("[search]\nexclude = \"node_modules\"\n");
        assert!(problem.unwrap().0.contains("search.exclude must be a list"));
    }

    #[test]
    fn date_and_privacy_settings_round_trip() {
        let (config, problem) = Config::parse(
            "[view]\ndate_format = \"%d/%m/%Y\"\nclock = \"12-hour\"\n\
             [privacy]\nrecord_recent = false\nrecent_by_activity = true\n",
        );
        assert_eq!(problem, None);
        let g = &config.general;
        assert_eq!(g.date_format, DatePattern::Custom("%d/%m/%Y".into()));
        assert_eq!(g.clock, Clock::Twelve);
        assert!(!g.record_recent);
        assert!(g.recent_by_activity);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        Config::save_general(&file, &GeneralPrefs::default(), g).unwrap();
        assert_eq!(&Config::load(&file).0.general, g);

        for bad in ["", "today", "%", "%d/%Q", "%s\\n"] {
            let (config, problem) = Config::parse(&format!("[view]\ndate_format = \"{bad}\"\n"));
            assert!(problem.unwrap().0.contains("view.date_format"), "{bad:?}");
            assert_eq!(config.general.date_format, DatePattern::Locale);
        }
    }

    #[test]
    fn window_drag_and_permission_settings_round_trip() {
        let text = "[general]\nnew_window_size = \"default\"\ntitle_full_path = true\n\
             location_editable = true\n[files]\npermissions = \"combined\"\n\
             [behaviour]\ndrop = \"auto\"\nspring_loading = \"off\"\nselect_toggles = \"always\"\n";
        let (config, problem) = Config::parse(text);
        assert_eq!(problem, None);
        let g = &config.general;
        assert_eq!(g.new_window_size, NewWindowSize::Default);
        assert!(g.title_full_path && g.location_editable);
        assert_eq!(g.permissions, PermissionStyle::Combined);
        assert_eq!(g.drop, DropAction::Auto);
        assert_eq!(g.spring_loading.delay(), None);
        assert_eq!(g.select_toggles, SelectToggles::Always);

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        Config::save_general(&file, &GeneralPrefs::default(), g).unwrap();
        assert_eq!(&Config::load(&file).0.general, g);

        let (_, problem) = Config::parse("[behaviour]\ndrop = \"copy\"\n");
        assert_eq!(
            problem.unwrap().0,
            "config.toml: behaviour.drop must be \"menu\", \"move\" or \"auto\""
        );
    }

    #[test]
    fn size_units_parse_save_and_follow_plasma() {
        use crate::entry::SizeStyle;
        assert_eq!(Config::default().general.size_units, SizeUnits::Decimal);
        let (config, problem) = Config::parse("[files]\nsize_units = \"plasma\"\n");
        assert!(problem.is_none(), "{problem:?}");
        assert_eq!(config.general.size_units, SizeUnits::Plasma);
        let (_, problem) = Config::parse("[files]\nsize_units = \"kib\"\n");
        assert_eq!(
            problem.unwrap().0,
            "config.toml: files.size_units must be \"decimal\", \"plasma\" or \"binary\""
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        let binary = GeneralPrefs {
            size_units: SizeUnits::Binary,
            ..GeneralPrefs::default()
        };
        Config::save_general(&file, &GeneralPrefs::default(), &binary).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("size_units = \"binary\""), "{text}");
        assert_eq!(Config::parse(&text).0.general.size_units, SizeUnits::Binary);
        // Plasma's: KFormat's IEC unless kdeglobals picks JEDEC (1) or metric (2).
        let plasma = SizeUnits::Plasma;
        assert_eq!(plasma.style(None), SizeStyle::Binary);
        assert_eq!(plasma.style(Some(0)), SizeStyle::Binary);
        assert_eq!(plasma.style(Some(1)), SizeStyle::Jedec);
        assert_eq!(plasma.style(Some(2)), SizeStyle::Decimal);
        assert_eq!(SizeUnits::Decimal.style(Some(0)), SizeStyle::Decimal);
        assert_eq!(SizeUnits::Binary.style(Some(2)), SizeStyle::Binary);
    }

    #[test]
    fn previews_parse_save_and_decide() {
        let (config, problem) = Config::parse(
            "[previews]\nlocal_limit_mb = 20\nremote = true\nfolders = false\nkind_badge = true\n\
             types = { video = false, office = false }\n",
        );
        assert!(problem.is_none(), "{problem:?}");
        let p = config.previews;
        assert!(p.enabled && p.remote && !p.folders && p.kind_badge);
        assert!(!p.shows(PreviewType::Video) && !p.shows(PreviewType::Office));
        assert!(p.allows("image/png", 20_000_000, false));
        assert!(
            !p.allows("image/png", 20_000_001, false),
            "over the local limit"
        );
        assert!(!p.allows("video/mp4", 10, false), "videos off");
        assert!(p.allows("image/png", 10_000_000, true));
        assert!(
            !p.allows("image/png", 10_000_001, true),
            "over the remote limit"
        );
        assert!(
            !PreviewPrefs::default().allows("image/png", 1, true),
            "remote off by default"
        );
        let (_, problem) = Config::parse("[previews]\ntypes = { movies = false }\n");
        assert!(problem.is_some());

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        Config::save_previews(&file, &PreviewPrefs::default(), &p).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(Config::parse(&text).0.previews, p, "{text}");
    }

    #[test]
    fn mime_types_sort_into_preview_kinds() {
        for (mime, kind) in [
            ("image/jpeg", PreviewType::Images),
            ("video/x-matroska", PreviewType::Video),
            ("application/pdf", PreviewType::Pdf),
            ("font/ttf", PreviewType::Fonts),
            ("application/x-font-otf", PreviewType::Fonts),
            ("text/x-rust", PreviewType::Text),
            (
                "application/vnd.oasis.opendocument.text",
                PreviewType::Office,
            ),
            (
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
                PreviewType::Office,
            ),
            ("application/zip", PreviewType::Archives),
            ("application/x-blender", PreviewType::Other),
        ] {
            assert_eq!(PreviewType::of(mime), kind, "{mime}");
        }
    }

    #[test]
    fn gallery_folders_parse_save_and_default_to_pictures() {
        assert_eq!(Config::parse("").0.gallery.folders, None, "unset: Pictures");
        let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
        let (config, problem) = Config::parse(
            "[gallery]\nfolders = [\"~/Pictures\", \"/mnt/raid6/photos\", \"~/Pictures\", \"rel\"]\n",
        );
        assert!(problem.is_some(), "rel isn't absolute");
        let folders = config.gallery.folders.clone().unwrap();
        assert_eq!(folders, [home.join("Pictures"), "/mnt/raid6/photos".into()]);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        Config::save_gallery(&file, &config.gallery).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(Config::parse(&text).0.gallery, config.gallery, "{text}");
        assert!(Config::parse("[gallery]\nfolders = 3\n").1.is_some());
        // The tile size the zoom slider leaves, beside the folders.
        assert_eq!(config.gallery.size, None);
        Config::save_gallery_size(&file, 180).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let again = Config::parse(&text).0.gallery;
        assert_eq!(
            (again.size, again.folders),
            (Some(180), config.gallery.folders),
            "{text}"
        );
        assert!(!again.offered, "not offered yet");
        Config::save_gallery_offered(&file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let again = Config::parse(&text).0.gallery;
        assert!(again.offered, "{text}");
        assert_eq!(again.size, Some(180));
        assert!(Config::parse("[gallery]\noffered = 1\n").1.is_some());
        for bad in ["0", "9000", "\"big\""] {
            let (config, problem) = Config::parse(&format!("[gallery]\nsize = {bad}\n"));
            assert_eq!(config.gallery.size, None);
            assert!(problem.is_some_and(|p| p.0.contains("32 to 512")), "{bad}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn no_choice_is_named_after_a_linux_desktop() {
        let labels = [Accent::Plasma.label(), Click::Plasma.label()];
        for label in labels
            .into_iter()
            .chain(crate::keymap::Preset::ALL.map(crate::keymap::Preset::label))
        {
            assert!(
                !["Plasma", "KDE", "Dolphin"]
                    .iter()
                    .any(|w| label.contains(w))
            );
        }
    }
}
