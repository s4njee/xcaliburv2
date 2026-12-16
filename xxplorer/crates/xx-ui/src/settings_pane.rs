//! The settings pane (backlog B27): "Settings…" in the More menu or Ctrl+Shift+, opens it in
//! a dialog. Sections sit in a sidebar like the main window's, the dialog's full height, and
//! each one is a form on the right, so later sections (single-click, dates, view defaults, confirmations) are one more
//! tab and one more `render_*` function. Changes apply at once; there is no Apply button.

use std::cell::RefCell;
use std::rc::Rc;

use crate::scale::px;
use gpui::{
    ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle, IntoElement, KeyDownEvent,
    ParentElement, Render, Role, Stateful, Styled, Subscription, Window, div, prelude::*,
};
use mkit::form_layout::{FormLayout, FormRow};
use mkit::select::{OptionItem, Select, ValueChanged as SelectChanged};
use mkit::slider::Slider;
use mkit::switch::Switch;
use xx_core::config::{
    Accent, ArchivePrefs, BackgroundTint, BadgeStyle, Click, ConsoleDetail, Corners,
    DiskUsagePrefs, DuColours, DuHidden, DuSize, ExternalTools, ExtractHere, GeneralPrefs,
    OpenArchives, PreviewPrefs, PreviewType, Scale, SearchIndex, Startup, Theme, Typing,
};
use xx_core::dates::DateStyle;
use xx_core::hidden::{HiddenFolders, HiddenPrefs, Remember};
use xx_core::terminal::TerminalApp;

use crate::theme::{Palette, palette};
use crate::widgets::{content_panel, icon_button, sidebar_column, sidebar_row, tip};
use crate::words::pick;

/// On a Mac only the terminals that are there, and the one chosen (MAC-S14).
fn offered(app: TerminalApp, cx: &gpui::App) -> bool {
    #[cfg(target_os = "macos")]
    return app == crate::settings::terminal(cx)
        || app.bundle_id().is_none_or(xx_sys::openers::installed);
    #[cfg(target_os = "linux")]
    {
        let _ = (app, cx);
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Appearance,
    General,
    Behaviour,
    Files,
    View,
    Previews,
    Confirmations,
    Archives,
    DiskUsage,
    Keyboard,
}

impl Section {
    const ALL: [Section; 10] = [
        Section::Appearance,
        Section::General,
        Section::Files,
        Section::View,
        Section::Behaviour,
        Section::Previews,
        Section::Confirmations,
        Section::Archives,
        Section::DiskUsage,
        Section::Keyboard,
    ];

    /// Its icon in the sidebar.
    fn icon(self) -> &'static str {
        match self {
            Section::Appearance => "palette",
            Section::General => "sliders",
            Section::Previews => "image",
            Section::Confirmations => "circle-check",
            Section::Behaviour => "pointer",
            Section::Files => "folder",
            Section::View => "columns",
            Section::Archives => "archive",
            Section::DiskUsage => "treemap",
            Section::Keyboard => "keyboard",
        }
    }

    fn token(self) -> &'static str {
        match self {
            Section::Appearance => "appearance",
            Section::General => "general",
            Section::Previews => "previews",
            Section::Confirmations => "confirmations",
            Section::Behaviour => "behaviour",
            Section::Files => "files",
            Section::View => "view",
            Section::Archives => "archives",
            Section::DiskUsage => "diskusage",
            Section::Keyboard => "keyboard",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Section::Appearance => "Appearance",
            Section::General => "General",
            Section::Previews => "Previews",
            Section::Confirmations => "Confirmations",
            Section::Behaviour => "Behaviour",
            Section::Files => "Files & folders",
            Section::View => "View",
            Section::Archives => "Archives",
            Section::DiskUsage => "Disk usage",
            Section::Keyboard => "Keyboard",
        }
    }
}

/// The hidden-item controls of "Files & folders" (settings backlog S1).
struct HiddenControls {
    show: Entity<Switch>,
    remember: Entity<Select>,
    folders: Entity<Select>,
    honour: Entity<Switch>,
    system_files: Entity<Switch>,
    last: Entity<Switch>,
    /// Globs separated by commas; applied a moment after typing stops.
    patterns: Entity<mkit::text_field::TextField>,
    /// The pending apply of `patterns`, replaced on each keystroke.
    patterns_apply: Option<gpui::Task<()>>,
}

/// The `[archives]` controls (plan-extract §9).
struct ArchiveControls {
    open: Entity<Select>,
    extract_here: Entity<Select>,
    console: Entity<Select>,
    encoding: Entity<Select>,
    trash_after: Entity<Switch>,
    close_when_done: Entity<Switch>,
    publish_damaged: Entity<Switch>,
    external_tools: Entity<Switch>,
}

impl ArchiveControls {
    fn new(prefs: &ArchivePrefs, cx: &mut Context<SettingsPane>) -> Self {
        let select = |label: &'static str,
                      options: &[(&str, &str)],
                      value: &str,
                      cx: &mut Context<SettingsPane>| {
            let options: Vec<OptionItem> = options
                .iter()
                .map(|(id, label)| OptionItem::new(*id, *label))
                .collect();
            let value = value.to_owned();
            cx.new(|_| Select::new(label, options, Some(value)))
        };
        let encoding = prefs.zip_encoding.clone().unwrap_or_default();
        let mut encodings: Vec<(&str, &str)> = crate::extract::options::ENCODINGS.to_vec();
        if !encodings.iter().any(|(id, _)| *id == encoding) {
            // A hand-written encoding not in the list: shown as itself.
            encodings.push((&encoding, &encoding));
        }
        Self {
            open: select(
                "Double-click on an archive",
                &[
                    ("browse", "Opens the archive browser"),
                    ("app", "Opens its application"),
                ],
                prefs.open.token(),
                cx,
            ),
            extract_here: select(
                "Extract Here",
                &[
                    ("smart", "One item: as is; several: a folder"),
                    ("folder", "Always into a folder"),
                ],
                prefs.extract_here.token(),
                cx,
            ),
            console: select(
                "Console",
                &[
                    ("verbose", "A line per file"),
                    ("summary", "Warnings and errors only"),
                ],
                prefs.console.token(),
                cx,
            ),
            encoding: select("Zip filename encoding", &encodings, &encoding, cx),
            trash_after: cx.new(|_| {
                Switch::controlled(
                    "Then move the archive to the Trash",
                    prefs.trash_archive_after,
                )
            }),
            close_when_done: cx
                .new(|_| Switch::controlled("Close the window when done", prefs.close_when_done)),
            publish_damaged: cx
                .new(|_| Switch::controlled("Extract the good files", prefs.publish_damaged)),
            external_tools: cx.new(|_| {
                Switch::controlled(
                    "Use them when needed",
                    prefs.external_tools == ExternalTools::Auto,
                )
            }),
        }
    }

    fn subscriptions(&self, cx: &mut Context<SettingsPane>) -> Vec<Subscription> {
        let switch = |entity: &Entity<Switch>,
                      cx: &mut Context<SettingsPane>,
                      set: fn(&mut ArchivePrefs, bool)| {
            cx.subscribe(
                entity,
                move |this, switch, ev: &mkit::switch::ChangeRequested, cx| {
                    let on = ev.0;
                    this.pick_archives(|p| set(p, on), cx);
                    switch.update(cx, |switch, cx| {
                        switch.set_checked(on);
                        cx.notify();
                    });
                },
            )
        };
        let select = |entity: &Entity<Select>,
                      cx: &mut Context<SettingsPane>,
                      set: fn(&mut ArchivePrefs, &str)| {
            cx.subscribe(entity, move |this, _, ev: &SelectChanged, cx| {
                if let Some(value) = ev.0.clone() {
                    this.pick_archives(|p| set(p, &value), cx);
                }
            })
        };
        vec![
            switch(&self.trash_after, cx, |p, on| p.trash_archive_after = on),
            switch(&self.close_when_done, cx, |p, on| p.close_when_done = on),
            switch(&self.publish_damaged, cx, |p, on| p.publish_damaged = on),
            switch(&self.external_tools, cx, |p, on| {
                p.external_tools = if on {
                    ExternalTools::Auto
                } else {
                    ExternalTools::Never
                }
            }),
            select(&self.open, cx, |p, v| {
                if let Some(o) = OpenArchives::from_token(v) {
                    p.open = o;
                }
            }),
            select(&self.extract_here, cx, |p, v| {
                if let Some(e) = ExtractHere::from_token(v) {
                    p.extract_here = e;
                }
            }),
            select(&self.console, cx, |p, v| {
                if let Some(c) = ConsoleDetail::from_token(v) {
                    p.console = c;
                }
            }),
            select(&self.encoding, cx, |p, v| {
                p.zip_encoding = (!v.is_empty()).then(|| v.to_owned());
            }),
        ]
    }

    /// Show what `config.toml` says after a hand edit (or the Extract dialog's checkbox).
    fn show(&self, prefs: &ArchivePrefs, cx: &mut Context<SettingsPane>) {
        let encoding = prefs.zip_encoding.clone().unwrap_or_default();
        for (select, token) in [
            (&self.open, prefs.open.token()),
            (&self.extract_here, prefs.extract_here.token()),
            (&self.console, prefs.console.token()),
            (&self.encoding, encoding.as_str()),
        ] {
            select.update(cx, |select, cx| {
                if select.value() != Some(token) {
                    select.set_value(Some(token.into()), cx);
                }
            });
        }
        for (switch, on) in [
            (&self.trash_after, prefs.trash_archive_after),
            (&self.close_when_done, prefs.close_when_done),
            (&self.publish_damaged, prefs.publish_damaged),
            (
                &self.external_tools,
                prefs.external_tools == ExternalTools::Auto,
            ),
        ] {
            switch.update(cx, |switch, cx| {
                if switch.is_checked() != on {
                    switch.set_checked(on);
                    cx.notify();
                }
            });
        }
    }
}

/// Startup (S10), sorting rules (S3) and typing (S20).
struct GeneralControls {
    startup: Entity<Select>,
    folder: Entity<mkit::text_field::TextField>,
    split: Entity<Switch>,
    typing: Entity<Select>,
    search_index: Entity<Select>,
    natural: Entity<Switch>,
    case_sensitive: Entity<Switch>,
    folders_first: Entity<Switch>,
    zfs_datasets: Entity<Switch>,
    cloud_section: Entity<Switch>,
    airdrop: Entity<Switch>,
    locations_computer: Entity<Switch>,
    locations_disks: Entity<Switch>,
    locations_external: Entity<Switch>,
    locations_images: Entity<Switch>,
    locations_servers: Entity<Switch>,
    companion_files: Entity<Switch>,
    system_quick_look: Entity<Switch>,
    keep_pairs: Entity<Switch>,
    external_open: Entity<Select>,
    tab_bar: Entity<Select>,
    middle_click: Entity<Select>,
    split_close: Entity<Select>,
    run_executables: Entity<Select>,
    extensions: Entity<Select>,
    folder_size: Entity<Select>,
    confirm_trash: Entity<Switch>,
    confirm_cloud_trash: Entity<Switch>,
    confirm_delete: Entity<Switch>,
    confirm_empty_trash: Entity<Switch>,
    confirm_close_tabs: Entity<Switch>,
}

fn startup_id(startup: &Startup) -> &'static str {
    match startup {
        Startup::Session => "session",
        Startup::Home => "home",
        Startup::Folder(_) => "folder",
    }
}

impl GeneralControls {
    fn new(prefs: &GeneralPrefs, cx: &mut Context<SettingsPane>) -> Self {
        let select = |label: &'static str,
                      options: &[(&str, &str)],
                      value: &str,
                      cx: &mut Context<SettingsPane>| {
            let options: Vec<OptionItem> = options
                .iter()
                .map(|(id, label)| OptionItem::new(*id, *label))
                .collect();
            let value = value.to_owned();
            cx.new(|_| Select::new(label, options, Some(value)))
        };
        let folder = match &prefs.startup {
            Startup::Folder(path) => path.to_string_lossy().into_owned(),
            _ => String::new(),
        };
        Self {
            startup: select(
                "Start with",
                &[
                    ("session", "The windows of last time"),
                    ("home", "Home"),
                    ("folder", "A folder"),
                ],
                startup_id(&prefs.startup),
                cx,
            ),
            folder: cx.new(|cx| {
                let mut field = mkit::text_field::TextField::new(cx)
                    .with_label("Folder")
                    .with_placeholder("/home/me/Projects");
                field.set_value(folder, cx);
                field
            }),
            split: cx.new(|_| Switch::controlled("New windows start split", prefs.startup_split)),
            typing: select(
                "Typing",
                &[
                    ("select", "Selects the matching item"),
                    ("filter", "Filters the folder"),
                    ("search", "Filters, then searches below"),
                ],
                prefs.typing.token(),
                cx,
            ),
            search_index: select(
                "Search with",
                if cfg!(target_os = "macos") {
                    &[
                        ("auto", "Automatic"),
                        ("spotlight", "Spotlight"),
                        ("walk", "A live search"),
                    ]
                } else {
                    &[
                        ("auto", "Automatic"),
                        ("baloo", "Baloo"),
                        ("plocate", "plocate"),
                        ("walk", "A live search"),
                    ]
                },
                prefs.search_index.token(),
                cx,
            ),
            natural: cx
                .new(|_| Switch::controlled("Numbers by value (2 before 10)", prefs.natural_sort)),
            case_sensitive: cx.new(|_| {
                Switch::controlled("Capitals first (case-sensitive)", prefs.case_sensitive)
            }),
            folders_first: cx.new(|_| Switch::controlled("Folders first", prefs.folders_first)),
            airdrop: cx.new(|_| Switch::controlled("Show AirDrop", prefs.airdrop)),
            locations_computer: cx
                .new(|_| Switch::controlled("Computer", prefs.locations_computer)),
            locations_disks: cx.new(|_| Switch::controlled("Hard disks", prefs.locations_disks)),
            locations_external: cx
                .new(|_| Switch::controlled("External disks", prefs.locations_external)),
            locations_images: cx.new(|_| Switch::controlled("Disk images", prefs.locations_images)),
            locations_servers: cx
                .new(|_| Switch::controlled("Connected servers", prefs.locations_servers)),
            cloud_section: cx
                .new(|_| Switch::controlled("Show cloud folders", prefs.cloud_section)),
            zfs_datasets: cx.new(|_| Switch::controlled("Show ZFS datasets", prefs.zfs_datasets)),
            companion_files: cx
                .new(|_| Switch::controlled("Keep tags in “._” files", prefs.companion_files)),
            system_quick_look: cx
                .new(|_| Switch::controlled("Use Apple’s Quick Look", prefs.system_quick_look)),
            keep_pairs: cx.new(|_| Switch::controlled("Keep pairs together", prefs.keep_pairs)),
            external_open: select(
                "From other apps",
                &[
                    ("reuse", "In the last window"),
                    ("tab", "In a new tab"),
                    ("window", "In a new window"),
                ],
                prefs.external_open.token(),
                cx,
            ),
            tab_bar: select(
                "Tab bar",
                &[
                    ("when-needed", "With two tabs or more"),
                    ("always", "Always"),
                ],
                prefs.tab_bar.token(),
                cx,
            ),
            middle_click: select(
                "Middle click",
                &[
                    ("background-tab", "A tab behind this one"),
                    ("foreground-tab", "A tab in front"),
                    ("window", "A new window"),
                ],
                prefs.middle_click.token(),
                cx,
            ),
            split_close: select(
                "Ending split view",
                &[
                    ("inactive", "Closes the other pane"),
                    ("active", "Closes this pane"),
                ],
                prefs.split_close.token(),
                cx,
            ),
            run_executables: select(
                "Programs",
                &[
                    ("ask", "Ask: run or open"),
                    ("run", "Run them"),
                    ("open", "Open them in their app"),
                ],
                prefs.run_executables.token(),
                cx,
            ),
            extensions: select(
                "Extensions",
                &[
                    ("show", "Shown"),
                    ("hide-known", "Hidden for known types"),
                    ("hide-all", "Hidden"),
                ],
                prefs.extensions.token(),
                cx,
            ),
            folder_size: select(
                "Folder size",
                &[
                    ("items", "Number of items"),
                    ("size", "Size of contents"),
                    ("none", "Nothing"),
                ],
                prefs.folder_size.token(),
                cx,
            ),
            confirm_trash: cx
                .new(|_| Switch::controlled("Moving to the Trash", prefs.confirm_trash)),
            confirm_cloud_trash: cx.new(|_| {
                Switch::controlled("Moving cloud items to the Trash", prefs.confirm_cloud_trash)
            }),
            confirm_delete: cx
                .new(|_| Switch::controlled("Deleting permanently", prefs.confirm_delete)),
            confirm_empty_trash: cx
                .new(|_| Switch::controlled("Emptying the Trash", prefs.confirm_empty_trash)),
            confirm_close_tabs: cx.new(|_| {
                Switch::controlled("Closing a window with tabs", prefs.confirm_close_tabs)
            }),
        }
    }

    fn subscriptions(&self, cx: &mut Context<SettingsPane>) -> Vec<Subscription> {
        let switch = |entity: &Entity<Switch>,
                      cx: &mut Context<SettingsPane>,
                      set: fn(&mut GeneralPrefs, bool)| {
            cx.subscribe(
                entity,
                move |this, switch, ev: &mkit::switch::ChangeRequested, cx| {
                    let on = ev.0;
                    this.pick_general(|p| set(p, on), cx);
                    switch.update(cx, |switch, cx| {
                        switch.set_checked(on);
                        cx.notify();
                    });
                },
            )
        };
        let select = |entity: &Entity<Select>,
                      cx: &mut Context<SettingsPane>,
                      set: fn(&mut GeneralPrefs, &str)| {
            cx.subscribe(entity, move |this, _, ev: &SelectChanged, cx| {
                if let Some(value) = ev.0.clone() {
                    this.pick_general(|p| set(p, &value), cx);
                }
            })
        };
        fn word<T>(slot: &mut T, value: Option<T>) {
            if let Some(value) = value {
                *slot = value;
            }
        }
        use xx_core::config::{ExternalOpen, MiddleClick, RunExecutables, SplitClose, TabBar};
        vec![
            switch(&self.split, cx, |p, on| p.startup_split = on),
            switch(&self.natural, cx, |p, on| p.natural_sort = on),
            switch(&self.case_sensitive, cx, |p, on| p.case_sensitive = on),
            switch(&self.folders_first, cx, |p, on| p.folders_first = on),
            switch(&self.cloud_section, cx, |p, on| p.cloud_section = on),
            switch(&self.airdrop, cx, |p, on| p.airdrop = on),
            switch(&self.locations_computer, cx, |p, on| {
                p.locations_computer = on
            }),
            switch(&self.locations_disks, cx, |p, on| p.locations_disks = on),
            switch(&self.locations_external, cx, |p, on| {
                p.locations_external = on
            }),
            switch(&self.locations_images, cx, |p, on| p.locations_images = on),
            switch(&self.locations_servers, cx, |p, on| {
                p.locations_servers = on
            }),
            switch(&self.zfs_datasets, cx, |p, on| p.zfs_datasets = on),
            switch(&self.companion_files, cx, |p, on| p.companion_files = on),
            switch(&self.system_quick_look, cx, |p, on| {
                p.system_quick_look = on
            }),
            switch(&self.keep_pairs, cx, |p, on| p.keep_pairs = on),
            switch(&self.confirm_trash, cx, |p, on| p.confirm_trash = on),
            switch(&self.confirm_cloud_trash, cx, |p, on| {
                p.confirm_cloud_trash = on
            }),
            switch(&self.confirm_delete, cx, |p, on| p.confirm_delete = on),
            switch(&self.confirm_empty_trash, cx, |p, on| {
                p.confirm_empty_trash = on
            }),
            switch(&self.confirm_close_tabs, cx, |p, on| {
                p.confirm_close_tabs = on
            }),
            select(&self.external_open, cx, |p, v| {
                word(&mut p.external_open, ExternalOpen::from_token(v))
            }),
            select(&self.tab_bar, cx, |p, v| {
                word(&mut p.tab_bar, TabBar::from_token(v))
            }),
            select(&self.middle_click, cx, |p, v| {
                word(&mut p.middle_click, MiddleClick::from_token(v))
            }),
            select(&self.split_close, cx, |p, v| {
                word(&mut p.split_close, SplitClose::from_token(v))
            }),
            select(&self.run_executables, cx, |p, v| {
                word(&mut p.run_executables, RunExecutables::from_token(v))
            }),
            select(&self.extensions, cx, |p, v| {
                word(
                    &mut p.extensions,
                    xx_core::config::Extensions::from_token(v),
                )
            }),
            select(&self.folder_size, cx, |p, v| {
                word(
                    &mut p.folder_size,
                    xx_core::config::FolderSize::from_token(v),
                )
            }),
            cx.subscribe(&self.search_index, |this, _, ev: &SelectChanged, cx| {
                if let Some(index) = ev.0.as_deref().and_then(SearchIndex::from_token) {
                    this.pick_general(|p| p.search_index = index, cx);
                }
            }),
            cx.subscribe(&self.typing, |this, _, ev: &SelectChanged, cx| {
                if let Some(typing) = ev.0.as_deref().and_then(Typing::from_token) {
                    this.pick_general(|p| p.typing = typing, cx);
                }
            }),
            cx.subscribe(&self.startup, |this, _, ev: &SelectChanged, cx| {
                let startup = match ev.0.as_deref() {
                    Some("session") => Startup::Session,
                    Some("home") => Startup::Home,
                    // The folder typed, or home to start from.
                    Some("folder") => {
                        let typed = this.general.folder.read(cx).text().trim().to_owned();
                        let path = if typed.starts_with('/') {
                            std::path::PathBuf::from(typed)
                        } else {
                            let home = xx_desktop::xdg::home();
                            let text = home.to_string_lossy().into_owned();
                            this.general
                                .folder
                                .update(cx, |field, cx| field.set_value(text, cx));
                            home
                        };
                        Startup::Folder(path)
                    }
                    _ => return,
                };
                this.pick_general(|p| p.startup = startup, cx);
            }),
            cx.subscribe(
                &self.folder,
                |this, field, _: &mkit::text_field::InputChanged, cx| {
                    let typed = field.read(cx).text().trim().to_owned();
                    if typed.starts_with('/') {
                        this.pick_general(|p| p.startup = Startup::Folder(typed.into()), cx);
                    }
                },
            ),
        ]
    }

    /// Show what `config.toml` says after a hand edit.
    fn show(&self, prefs: &GeneralPrefs, cx: &mut Context<SettingsPane>) {
        for (select, token) in [
            (&self.startup, startup_id(&prefs.startup)),
            (&self.typing, prefs.typing.token()),
            (&self.search_index, prefs.search_index.token()),
            (&self.external_open, prefs.external_open.token()),
            (&self.tab_bar, prefs.tab_bar.token()),
            (&self.middle_click, prefs.middle_click.token()),
            (&self.split_close, prefs.split_close.token()),
            (&self.run_executables, prefs.run_executables.token()),
            (&self.extensions, prefs.extensions.token()),
            (&self.folder_size, prefs.folder_size.token()),
        ] {
            select.update(cx, |select, cx| {
                if select.value() != Some(token) {
                    select.set_value(Some(token.into()), cx);
                }
            });
        }
        for (switch, on) in [
            (&self.split, prefs.startup_split),
            (&self.natural, prefs.natural_sort),
            (&self.case_sensitive, prefs.case_sensitive),
            (&self.folders_first, prefs.folders_first),
            (&self.cloud_section, prefs.cloud_section),
            (&self.airdrop, prefs.airdrop),
            (&self.locations_computer, prefs.locations_computer),
            (&self.locations_disks, prefs.locations_disks),
            (&self.locations_external, prefs.locations_external),
            (&self.locations_images, prefs.locations_images),
            (&self.locations_servers, prefs.locations_servers),
            (&self.zfs_datasets, prefs.zfs_datasets),
            (&self.companion_files, prefs.companion_files),
            (&self.system_quick_look, prefs.system_quick_look),
            (&self.keep_pairs, prefs.keep_pairs),
            (&self.confirm_trash, prefs.confirm_trash),
            (&self.confirm_cloud_trash, prefs.confirm_cloud_trash),
            (&self.confirm_delete, prefs.confirm_delete),
            (&self.confirm_empty_trash, prefs.confirm_empty_trash),
            (&self.confirm_close_tabs, prefs.confirm_close_tabs),
        ] {
            switch.update(cx, |switch, cx| {
                if switch.is_checked() != on {
                    switch.set_checked(on);
                    cx.notify();
                }
            });
        }
    }
}

/// Thumbnails (`[previews]`, S26).
struct PreviewControls {
    enabled: Entity<Switch>,
    folders: Entity<Switch>,
    local_limit: Entity<Select>,
    remote: Entity<Switch>,
    remote_limit: Entity<Select>,
    kinds: Vec<(PreviewType, Entity<mkit::checkbox::Checkbox>)>,
}

const LIMITS_MB: [u32; 7] = [1, 10, 50, 100, 250, 500, 1000];

fn preview_kind_label(kind: PreviewType) -> &'static str {
    match kind {
        PreviewType::Images => "Images",
        PreviewType::Video => "Videos",
        PreviewType::Pdf => "PDF and books",
        PreviewType::Fonts => "Fonts",
        PreviewType::Text => "Text",
        PreviewType::Office => "Office files",
        PreviewType::Archives => "Archives",
        PreviewType::Other => "Others",
    }
}

impl PreviewControls {
    fn new(prefs: &PreviewPrefs, cx: &mut Context<SettingsPane>) -> Self {
        let limit = |label: &'static str, value: u32, cx: &mut Context<SettingsPane>| {
            let mut values: Vec<u32> = LIMITS_MB.to_vec();
            if !values.contains(&value) {
                values.push(value);
                values.sort_unstable();
            }
            let options: Vec<OptionItem> = values
                .iter()
                .map(|mb| OptionItem::new(mb.to_string(), format!("{mb} MB")))
                .collect();
            cx.new(|_| Select::new(label, options, Some(value.to_string())))
        };
        Self {
            enabled: cx.new(|_| Switch::controlled("Show thumbnails", prefs.enabled)),
            folders: cx.new(|_| Switch::controlled("Folder previews", prefs.folders)),
            local_limit: limit("Largest file", prefs.local_limit_mb, cx),
            remote: cx.new(|_| Switch::controlled("Thumbnails on shares", prefs.remote)),
            remote_limit: limit("Largest file on a share", prefs.remote_limit_mb, cx),
            kinds: PreviewType::ALL
                .iter()
                .map(|kind| {
                    let on = prefs.shows(*kind);
                    let label = preview_kind_label(*kind);
                    (
                        *kind,
                        cx.new(|_| mkit::checkbox::Checkbox::controlled(label, on)),
                    )
                })
                .collect(),
        }
    }

    fn subscriptions(&self, cx: &mut Context<SettingsPane>) -> Vec<Subscription> {
        let switch = |entity: &Entity<Switch>,
                      cx: &mut Context<SettingsPane>,
                      set: fn(&mut PreviewPrefs, bool)| {
            cx.subscribe(
                entity,
                move |this, switch, ev: &mkit::switch::ChangeRequested, cx| {
                    let on = ev.0;
                    this.pick_previews(|p| set(p, on), cx);
                    switch.update(cx, |switch, cx| {
                        switch.set_checked(on);
                        cx.notify();
                    });
                },
            )
        };
        let limit = |entity: &Entity<Select>,
                     cx: &mut Context<SettingsPane>,
                     set: fn(&mut PreviewPrefs, u32)| {
            cx.subscribe(entity, move |this, _, ev: &SelectChanged, cx| {
                if let Some(mb) = ev.0.as_deref().and_then(|v| v.parse().ok()) {
                    this.pick_previews(|p| set(p, mb), cx);
                }
            })
        };
        let mut subs = vec![
            switch(&self.enabled, cx, |p, on| p.enabled = on),
            switch(&self.folders, cx, |p, on| p.folders = on),
            switch(&self.remote, cx, |p, on| p.remote = on),
            limit(&self.local_limit, cx, |p, mb| p.local_limit_mb = mb),
            limit(&self.remote_limit, cx, |p, mb| p.remote_limit_mb = mb),
        ];
        for (kind, checkbox) in &self.kinds {
            let kind = *kind;
            subs.push(cx.subscribe(
                checkbox,
                move |this, checkbox, ev: &mkit::checkbox::ChangeRequested, cx| {
                    let on = ev.0;
                    this.pick_previews(|p| p.set_shows(kind, on), cx);
                    checkbox.update(cx, |checkbox, cx| checkbox.set_checked(on, cx));
                },
            ));
        }
        subs
    }

    /// Show what `config.toml` says after a hand edit.
    fn show(&self, prefs: &PreviewPrefs, cx: &mut Context<SettingsPane>) {
        for (switch, on) in [
            (&self.enabled, prefs.enabled),
            (&self.folders, prefs.folders),
            (&self.remote, prefs.remote),
        ] {
            switch.update(cx, |switch, cx| {
                if switch.is_checked() != on {
                    switch.set_checked(on);
                    cx.notify();
                }
            });
        }
        for (select, mb) in [
            (&self.local_limit, prefs.local_limit_mb),
            (&self.remote_limit, prefs.remote_limit_mb),
        ] {
            let token = mb.to_string();
            select.update(cx, |select, cx| {
                if select.value() != Some(token.as_str()) {
                    select.set_value(Some(token.clone()), cx);
                }
            });
        }
        for (kind, checkbox) in &self.kinds {
            let on = prefs.shows(*kind);
            checkbox.update(cx, |checkbox, cx| {
                if checkbox.is_checked() != on {
                    checkbox.set_checked(on, cx);
                }
            });
        }
    }
}

/// The `[diskusage]` controls (plan-ncdu §10). Threads stay a `config.toml` key.
struct DiskUsageControls {
    size: Entity<Select>,
    colours: Entity<Select>,
    cushions: Entity<Switch>,
    labels: Entity<Switch>,
    min_tile: Entity<Select>,
    one_filesystem: Entity<Switch>,
    cache: Entity<Switch>,
    hidden: Entity<Select>,
    exclude: Entity<mkit::text_field::TextField>,
    exclude_apply: Rc<RefCell<Option<gpui::Task<()>>>>,
}

const MIN_TILES: [&str; 6] = ["2", "4", "6", "8", "12", "16"];

impl DiskUsageControls {
    fn new(prefs: &DiskUsagePrefs, cx: &mut Context<SettingsPane>) -> Self {
        let select = |label: &'static str,
                      options: &[(&str, &str)],
                      value: &str,
                      cx: &mut Context<SettingsPane>| {
            let options: Vec<OptionItem> = options
                .iter()
                .map(|(id, label)| OptionItem::new(*id, *label))
                .collect();
            let value = value.to_owned();
            cx.new(|_| Select::new(label, options, Some(value)))
        };
        let tile = prefs.min_tile.to_string();
        let mut tiles: Vec<(String, String)> = MIN_TILES
            .iter()
            .map(|t| ((*t).to_owned(), format!("{t} px")))
            .collect();
        if !MIN_TILES.contains(&tile.as_str()) {
            tiles.push((tile.clone(), format!("{tile} px")));
        }
        let tiles: Vec<(&str, &str)> = tiles
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        Self {
            size: select(
                "Sizes",
                &[
                    ("allocated", "On disk (what deleting frees)"),
                    ("apparent", "Apparent (file lengths)"),
                ],
                prefs.size.token(),
                cx,
            ),
            colours: select(
                "Colours",
                &[("type", "By file type"), ("age", "By age")],
                prefs.colours.token(),
                cx,
            ),
            cushions: cx.new(|_| Switch::controlled("Shaded tiles", prefs.cushions)),
            labels: cx.new(|_| Switch::controlled("Folder names on the map", prefs.labels)),
            min_tile: select("Smallest tile", &tiles, &tile, cx),
            one_filesystem: cx
                .new(|_| Switch::controlled("Stay on the scanned drive", prefs.one_filesystem)),
            cache: cx.new(|_| {
                Switch::controlled("Remember the last scan of each folder", prefs.cache_scans)
            }),
            hidden: select(
                "Hidden items",
                &[
                    ("include", "Counted (they use the space)"),
                    ("follow", "Left out, as file views hide them"),
                ],
                prefs.hidden.token(),
                cx,
            ),
            exclude: cx.new(|cx| {
                let mut field = mkit::text_field::TextField::new(cx)
                    .with_label("Skip")
                    .with_placeholder("node_modules, /proc");
                field.set_value(prefs.exclude.join(", "), cx);
                field
            }),
            exclude_apply: Rc::default(),
        }
    }

    fn subscriptions(&self, cx: &mut Context<SettingsPane>) -> Vec<Subscription> {
        let switch = |entity: &Entity<Switch>,
                      cx: &mut Context<SettingsPane>,
                      set: fn(&mut DiskUsagePrefs, bool)| {
            cx.subscribe(
                entity,
                move |this, switch, ev: &mkit::switch::ChangeRequested, cx| {
                    let on = ev.0;
                    this.pick_disk_usage(|p| set(p, on), cx);
                    switch.update(cx, |switch, cx| {
                        switch.set_checked(on);
                        cx.notify();
                    });
                },
            )
        };
        let select = |entity: &Entity<Select>,
                      cx: &mut Context<SettingsPane>,
                      set: fn(&mut DiskUsagePrefs, &str)| {
            cx.subscribe(entity, move |this, _, ev: &SelectChanged, cx| {
                if let Some(value) = ev.0.clone() {
                    this.pick_disk_usage(|p| set(p, &value), cx);
                }
            })
        };
        let pending = self.exclude_apply.clone();
        vec![
            switch(&self.cushions, cx, |p, on| p.cushions = on),
            switch(&self.labels, cx, |p, on| p.labels = on),
            switch(&self.one_filesystem, cx, |p, on| p.one_filesystem = on),
            switch(&self.cache, cx, |p, on| p.cache_scans = on),
            select(&self.size, cx, |p, v| {
                if let Some(s) = DuSize::from_token(v) {
                    p.size = s;
                }
            }),
            select(&self.colours, cx, |p, v| {
                if let Some(c) = DuColours::from_token(v) {
                    p.colours = c;
                }
            }),
            select(&self.hidden, cx, |p, v| {
                if let Some(h) = DuHidden::from_token(v) {
                    p.hidden = h;
                }
            }),
            select(&self.min_tile, cx, |p, v| {
                if let Ok(n) = v.parse() {
                    p.min_tile = n;
                }
            }),
            // Saved a moment after typing stops.
            cx.subscribe(
                &self.exclude,
                move |_, field, _: &mkit::text_field::InputChanged, cx| {
                    let globs = split_patterns(field.read(cx).text());
                    *pending.borrow_mut() = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(600))
                            .await;
                        this.update(cx, |this, cx| {
                            this.pick_disk_usage(|p| p.exclude = globs, cx)
                        })
                        .ok();
                    }));
                },
            ),
        ]
    }

    /// Show what `config.toml` says after a hand edit.
    fn show(&self, prefs: &DiskUsagePrefs, cx: &mut Context<SettingsPane>) {
        let tile = prefs.min_tile.to_string();
        for (select, token) in [
            (&self.size, prefs.size.token()),
            (&self.colours, prefs.colours.token()),
            (&self.hidden, prefs.hidden.token()),
            (&self.min_tile, tile.as_str()),
        ] {
            select.update(cx, |select, cx| {
                if select.value() != Some(token) {
                    select.set_value(Some(token.into()), cx);
                }
            });
        }
        for (switch, on) in [
            (&self.cushions, prefs.cushions),
            (&self.labels, prefs.labels),
            (&self.one_filesystem, prefs.one_filesystem),
            (&self.cache, prefs.cache_scans),
        ] {
            switch.update(cx, |switch, cx| {
                if switch.is_checked() != on {
                    switch.set_checked(on);
                    cx.notify();
                }
            });
        }
    }
}

/// Comma-separated globs as typed, trimmed, empty ones dropped.
fn split_patterns(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The pane's close button.
pub struct Close;
impl EventEmitter<Close> for SettingsPane {}

pub struct SettingsPane {
    section: Section,
    /// The sidebar, which the arrow keys move through.
    nav_focus: FocusHandle,
    theme: Entity<Select>,
    icons: Entity<Select>,
    badges: Entity<Select>,
    corners: Entity<Select>,
    tint: Entity<Select>,
    accent: Entity<Select>,
    /// A custom accent as `#rrggbb`; applied once it reads as a colour.
    accent_hex: Entity<mkit::text_field::TextField>,
    /// The custom colour last picked, offered again when "Custom" is chosen.
    last_custom: [u8; 3],
    /// The UI scale in percent; while dragging, `dragging` holds the value shown.
    scale: Entity<Slider>,
    dragging: Option<f64>,
    follow_plasma: Entity<Switch>,
    click: Entity<Select>,
    tooltips: Entity<Switch>,
    /// A tip line in empty folders (UI-41).
    tips: Entity<Switch>,
    dates: Entity<Select>,
    hidden: HiddenControls,
    archives: ArchiveControls,
    disk_usage: DiskUsageControls,
    general: GeneralControls,
    terminal: Entity<Select>,
    previews: PreviewControls,
    keyboard: Entity<crate::keymap_editor::KeymapEditor>,
    /// Saving `config.toml` failed; shown under the control.
    save_error: Option<String>,
    _subs: Vec<Subscription>,
}

impl SettingsPane {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let section = Section::Appearance;
        let current = crate::settings::get(cx).config.theme;
        let theme = cx.new(|_| {
            Select::new(
                "Theme",
                Theme::ALL
                    .iter()
                    .map(|t| OptionItem::new(t.token(), t.label()))
                    .collect(),
                Some(current.token().into()),
            )
        });
        let style = cx
            .try_global::<crate::IconPrefs>()
            .map(|p| p.style)
            .unwrap_or_default();
        let icons = cx.new(|_| {
            Select::new(
                "Icons",
                xx_core::IconStyle::ALL
                    .iter()
                    .map(|s| OptionItem::new(s.token(), s.label()))
                    .collect(),
                Some(style.token().into()),
            )
        });
        let current = crate::settings::get(cx).config.badges;
        let badges = cx.new(|_| {
            Select::new(
                "Badges",
                BadgeStyle::ALL
                    .iter()
                    .map(|b| OptionItem::new(b.token(), b.label()))
                    .collect(),
                Some(current.token().into()),
            )
        });
        let current = crate::settings::corners(cx);
        let corners = cx.new(|_| {
            Select::new(
                "Corners",
                Corners::ALL
                    .iter()
                    .map(|c| OptionItem::new(c.token(), c.label()))
                    .collect(),
                Some(current.token().into()),
            )
        });
        let current = crate::settings::tint(cx);
        let tint = cx.new(|_| {
            Select::new(
                "Background",
                BackgroundTint::ALL
                    .iter()
                    .map(|t| OptionItem::new(t.token(), t.label()))
                    .collect(),
                Some(current.token().into()),
            )
        });
        let current = crate::settings::accent_setting(cx);
        let accent = cx.new(|_| {
            Select::new(
                "Accent colour",
                [Accent::Plasma, Accent::Theme, Accent::Custom(PRESETS[0].1)]
                    .iter()
                    .map(|a| OptionItem::new(accent_id(*a), a.label()))
                    .collect(),
                Some(accent_id(current).into()),
            )
        });
        let last_custom = match crate::settings::get(cx).config.accent {
            Accent::Custom(colour) => colour,
            _ => PRESETS[0].1,
        };
        let accent_hex = cx.new(|cx| {
            let mut field = mkit::text_field::TextField::new(cx)
                .with_label("Accent colour code")
                .with_placeholder("#3478f6");
            if let Accent::Custom(_) = current {
                field.set_value(current.token(), cx);
            }
            field
        });
        let percent = f64::from((crate::scale::get() * 100.).round());
        let scale = cx.new(|_| {
            Slider::new(
                "Scale",
                percent,
                f64::from(Scale::MIN),
                f64::from(Scale::MAX),
                f64::from(Scale::STEP),
            )
        });
        let follows = crate::settings::get(cx).config.scale == Scale::Plasma;
        let follow_plasma = cx.new(|_| {
            Switch::controlled(
                pick("Follow Plasma's font size", "Use the usual size"),
                follows,
            )
        });
        let current = crate::settings::get(cx).config.click;
        let click = cx.new(|_| {
            Select::new(
                "Open items with",
                Click::ALL
                    .iter()
                    .map(|c| OptionItem::new(c.token(), c.label()))
                    .collect(),
                Some(current.token().into()),
            )
        });
        let style = crate::settings::get(cx).config.dates;
        let dates = cx.new(|_| {
            Select::new(
                "Dates",
                vec![
                    OptionItem::new("relative", "Relative"),
                    OptionItem::new("absolute", "Absolute"),
                ],
                Some(date_token(style).into()),
            )
        });
        let on = crate::settings::get(cx).config.tooltips;
        let tooltips = cx.new(|_| Switch::controlled("Show item tooltips", on));
        let on = crate::settings::get(cx).config.tips;
        let tips = cx.new(|_| Switch::controlled("Show tips in empty folders", on));
        let prefs = crate::settings::get(cx).config.hidden.clone();
        let hidden = HiddenControls {
            show: cx.new(|_| Switch::controlled("Show hidden items", prefs.show)),
            remember: cx.new(|_| {
                Select::new(
                    pick("Remember Ctrl+H", "Remember Show Hidden Files"),
                    Remember::ALL
                        .iter()
                        .map(|r| OptionItem::new(r.token(), r.label()))
                        .collect(),
                    Some(prefs.remember.token().into()),
                )
            }),
            folders: cx.new(|_| {
                Select::new(
                    "Dot-folders",
                    HiddenFolders::ALL
                        .iter()
                        .map(|h| OptionItem::new(h.token(), h.label()))
                        .collect(),
                    Some(prefs.folders.token().into()),
                )
            }),
            honour: cx.new(|_| {
                Switch::controlled("Hide names listed in .hidden", prefs.honour_hidden_file)
            }),
            system_files: cx
                .new(|_| Switch::controlled("Show macOS’s own files too", prefs.system_files)),
            last: cx.new(|_| Switch::controlled("Sort hidden items last", prefs.last)),
            patterns: cx.new(|cx| {
                let mut field = mkit::text_field::TextField::new(cx)
                    .with_label("Also hide")
                    .with_placeholder("*~, *.bak, node_modules");
                field.set_value(prefs.patterns.join(", "), cx);
                field
            }),
            patterns_apply: None,
        };
        let archives = ArchiveControls::new(&crate::settings::archives(cx), cx);
        let mut subs = Self::hidden_subscriptions(&hidden, cx);
        subs.extend(archives.subscriptions(cx));
        let disk_usage = DiskUsageControls::new(&crate::settings::disk_usage(cx), cx);
        subs.extend(disk_usage.subscriptions(cx));
        let terminal = cx.new(|cx| {
            Select::new(
                "Terminal application",
                TerminalApp::OPTIONS
                    .iter()
                    .filter(|app| offered(**app, cx))
                    .map(|app| OptionItem::new(app.token(), app.label()))
                    .collect(),
                Some(crate::settings::terminal(cx).token().into()),
            )
        });
        let general = GeneralControls::new(&crate::settings::general(cx), cx);
        subs.extend(general.subscriptions(cx));
        let previews = PreviewControls::new(&crate::settings::previews(cx), cx);
        subs.extend(previews.subscriptions(cx));
        subs.extend([
            cx.subscribe(&dates, |this, _, ev: &SelectChanged, cx| {
                let style = match ev.0.as_deref() {
                    Some("absolute") => DateStyle::Absolute,
                    Some("relative") => DateStyle::Relative,
                    _ => return,
                };
                if crate::settings::get(cx).config.dates != style || this.save_error.is_some() {
                    let task = crate::settings::set_date_style(style, cx);
                    this.saved(task, cx);
                }
            }),
            cx.subscribe(&tips, |this, _, ev: &mkit::switch::ChangeRequested, cx| {
                let task = crate::settings::set_tips(ev.0, cx);
                this.saved(task, cx);
                this.tips.update(cx, |switch, cx| {
                    switch.set_checked(ev.0);
                    cx.notify();
                });
            }),
            cx.subscribe(
                &tooltips,
                |this, _, ev: &mkit::switch::ChangeRequested, cx| {
                    let task = crate::settings::set_tooltips(ev.0, cx);
                    this.saved(task, cx);
                    this.tooltips.update(cx, |switch, cx| {
                        switch.set_checked(ev.0);
                        cx.notify();
                    });
                },
            ),
            cx.subscribe(&click, |this, _, ev: &SelectChanged, cx| {
                if let Some(click) = ev.0.as_deref().and_then(Click::from_token)
                    && (crate::settings::get(cx).config.click != click || this.save_error.is_some())
                {
                    let task = crate::settings::set_click(click, cx);
                    this.saved(task, cx);
                }
            }),
            cx.subscribe(&theme, |this, _, ev: &SelectChanged, cx| {
                if let Some(theme) = ev.0.as_deref().and_then(Theme::from_token)
                    && (crate::settings::get(cx).config.theme != theme || this.save_error.is_some())
                {
                    let task = crate::settings::set_theme(theme, cx);
                    this.saved(task, cx);
                }
            }),
            cx.subscribe(&icons, |_, _, ev: &SelectChanged, cx| {
                if let Some(style) = ev.0.as_deref().and_then(xx_core::IconStyle::from_token) {
                    crate::choose_icon_style(style, cx);
                }
            }),
            cx.subscribe(&badges, |this, _, ev: &SelectChanged, cx| {
                if let Some(badges) = ev.0.as_deref().and_then(BadgeStyle::from_token)
                    && (crate::settings::get(cx).config.badges != badges
                        || this.save_error.is_some())
                {
                    let task = crate::settings::set_badges(badges, cx);
                    this.saved(task, cx);
                }
            }),
            cx.subscribe(&corners, |this, _, ev: &SelectChanged, cx| {
                if let Some(corners) = ev.0.as_deref().and_then(Corners::from_token)
                    && (crate::settings::corners(cx) != corners || this.save_error.is_some())
                {
                    let task = crate::settings::set_corners(corners, cx);
                    this.saved(task, cx);
                }
            }),
            cx.subscribe(&tint, |this, _, ev: &SelectChanged, cx| {
                if let Some(tint) = ev.0.as_deref().and_then(BackgroundTint::from_token)
                    && (crate::settings::tint(cx) != tint || this.save_error.is_some())
                {
                    let task = crate::settings::set_tint(tint, cx);
                    this.saved(task, cx);
                }
            }),
            cx.subscribe(
                &accent_hex,
                |this, field, _: &mkit::text_field::InputChanged, cx| {
                    if let Some(colour) = xx_core::config::parse_hex(field.read(cx).text()) {
                        this.pick_accent(Accent::Custom(colour), cx);
                    }
                },
            ),
            cx.subscribe(&accent, |this, _, ev: &SelectChanged, cx| {
                let accent = match ev.0.as_deref() {
                    Some("custom") => Some(Accent::Custom(this.last_custom)),
                    Some(id) => Accent::from_token(id),
                    None => None,
                };
                if let Some(accent) = accent
                    && (crate::settings::accent_setting(cx) != accent || this.save_error.is_some())
                {
                    let task = crate::settings::set_accent(accent, cx);
                    this.saved(task, cx);
                }
            }),
            // The label follows a drag; the UI rescales once it ends (rescaling mid-drag would
            // move the slider under the pointer). Keys end their change at once.
            cx.subscribe(&scale, |this, _, ev: &mkit::slider::ChangeRequested, cx| {
                this.dragging = ev.0.first().copied();
                cx.notify();
            }),
            cx.subscribe(
                &scale,
                |this, _, ev: &mkit::slider::InteractionEnded, cx| {
                    this.dragging = None;
                    if let Some(&value) = ev.0.first() {
                        this.pick_scale(Scale::percent(value), cx);
                    }
                },
            ),
            cx.subscribe(
                &scale,
                |this, _, _: &mkit::slider::InteractionCancelled, cx| {
                    this.dragging = None;
                    cx.notify();
                },
            ),
            cx.subscribe(
                &follow_plasma,
                |this, _, ev: &mkit::switch::ChangeRequested, cx| {
                    let scale = if ev.0 {
                        Scale::Plasma
                    } else {
                        Scale::percent(f64::from(crate::scale::get()) * 100.)
                    };
                    this.pick_scale(scale, cx);
                },
            ),
            // Plasma's accent or font changed: what is in effect is shown.
            cx.observe_global::<crate::plasma::Plasma>(|this, cx| this.show_scale(cx)),
            cx.subscribe(&terminal, |this, _, event: &SelectChanged, cx| {
                if let Some(app) = event
                    .0
                    .as_deref()
                    .and_then(TerminalApp::from_platform_token)
                {
                    let save = crate::settings::set_terminal(app, cx);
                    this.saved(save, cx);
                }
            }),
            // A hand edit of config.toml while the pane is open.
            cx.observe_global::<crate::settings::Settings>(|this, cx| {
                let config = crate::settings::get(cx).config.clone();
                // A fixed file was read back: what it says is in effect now.
                if crate::settings::get(cx).problem.is_none() {
                    this.save_error = None;
                }
                for (select, token) in [
                    (&this.theme, config.theme.token()),
                    (&this.accent, accent_id(crate::settings::accent_setting(cx))),
                    (&this.badges, config.badges.token()),
                    (&this.corners, config.corners.token()),
                    (&this.tint, config.tint.token()),
                    (&this.click, config.click.token()),
                    (&this.dates, date_token(config.dates)),
                    (&this.terminal, config.terminal.token()),
                ] {
                    select.update(cx, |select, cx| {
                        if select.value() != Some(token) {
                            select.set_value(Some(token.into()), cx);
                        }
                    });
                }
                let on = config.tooltips;
                this.tooltips.update(cx, |switch, cx| {
                    if switch.is_checked() != on {
                        switch.set_checked(on);
                        cx.notify();
                    }
                });
                let on = config.tips;
                this.tips.update(cx, |switch, cx| {
                    if switch.is_checked() != on {
                        switch.set_checked(on);
                        cx.notify();
                    }
                });
                this.show_scale(cx);
                this.show_hidden_prefs(&config.hidden, cx);
                this.archives.show(&config.archives, cx);
                this.disk_usage.show(&config.disk_usage, cx);
                this.general.show(&config.general, cx);
                this.previews.show(&config.previews, cx);
            }),
        ]);
        Self {
            section,
            nav_focus: cx.focus_handle().tab_stop(true),
            theme,
            icons,
            badges,
            corners,
            tint,
            accent,
            accent_hex,
            last_custom,
            scale,
            dragging: None,
            follow_plasma,
            click,
            tooltips,
            tips,
            dates,
            hidden,
            archives,
            disk_usage,
            general,
            terminal,
            previews,
            keyboard: cx.new(crate::keymap_editor::KeymapEditor::new),
            save_error: None,
            _subs: subs,
        }
    }

    /// Apply a change to the thumbnail settings, unless nothing changed.
    fn pick_previews(&mut self, change: impl FnOnce(&mut PreviewPrefs), cx: &mut Context<Self>) {
        let mut prefs = crate::settings::previews(cx);
        change(&mut prefs);
        if crate::settings::previews(cx) != prefs || self.save_error.is_some() {
            let task = crate::settings::set_previews(prefs, cx);
            self.saved(task, cx);
        }
    }

    /// Apply a change to startup, sorting or typing, unless nothing changed.
    fn pick_general(&mut self, change: impl FnOnce(&mut GeneralPrefs), cx: &mut Context<Self>) {
        let mut prefs = crate::settings::general(cx);
        change(&mut prefs);
        if crate::settings::general(cx) != prefs || self.save_error.is_some() {
            let task = crate::settings::set_general(prefs, cx);
            self.saved(task, cx);
        }
    }

    /// Apply a change to the archive settings, unless nothing changed.
    fn pick_disk_usage(
        &mut self,
        change: impl FnOnce(&mut DiskUsagePrefs),
        cx: &mut Context<Self>,
    ) {
        let mut prefs = crate::settings::disk_usage(cx);
        change(&mut prefs);
        if crate::settings::disk_usage(cx) != prefs || self.save_error.is_some() {
            let task = crate::settings::set_disk_usage(prefs, cx);
            self.saved(task, cx);
        }
    }

    fn render_disk_usage(&self) -> impl IntoElement {
        let row = |selector: &'static str, control: gpui::AnyElement| {
            div().debug_selector(move || selector.into()).child(control)
        };
        let stack = |top: gpui::Div, below: gpui::Div| {
            div().flex().flex_col().gap(px(8.)).child(top).child(below)
        };
        let c = &self.disk_usage;
        FormLayout::new()
            .id(Section::DiskUsage as usize)
            .label("Disk usage")
            .label_width(120.)
            .row(FormRow::new(
                "Sizes",
                row("settings-du-size", c.size.clone().into_any_element()),
            ))
            .row(FormRow::new(
                "Colours",
                row("settings-du-colours", c.colours.clone().into_any_element()),
            ))
            .row(FormRow::new(
                "Map",
                stack(
                    row(
                        "settings-du-cushions",
                        c.cushions.clone().into_any_element(),
                    ),
                    row("settings-du-labels", c.labels.clone().into_any_element()),
                ),
            ))
            .row(FormRow::new(
                "Smallest tile",
                row(
                    "settings-du-min-tile",
                    c.min_tile.clone().into_any_element(),
                ),
            ))
            .row(FormRow::new(
                "Scans",
                stack(
                    row(
                        "settings-du-one-fs",
                        c.one_filesystem.clone().into_any_element(),
                    ),
                    row("settings-du-cache", c.cache.clone().into_any_element()),
                ),
            ))
            .row(FormRow::new(
                "Hidden items",
                row("settings-du-hidden", c.hidden.clone().into_any_element()),
            ))
            .row(FormRow::new(
                "Skip",
                row("settings-du-exclude", c.exclude.clone().into_any_element()),
            ))
    }

    fn pick_archives(&mut self, change: impl FnOnce(&mut ArchivePrefs), cx: &mut Context<Self>) {
        let mut prefs = crate::settings::archives(cx);
        change(&mut prefs);
        if crate::settings::archives(cx) != prefs || self.save_error.is_some() {
            let task = crate::settings::set_archives(prefs, cx);
            self.saved(task, cx);
        }
    }

    /// Apply a change to the hidden-item settings, unless nothing changed.
    fn pick_hidden(&mut self, change: impl FnOnce(&mut HiddenPrefs), cx: &mut Context<Self>) {
        let mut prefs = crate::settings::get(cx).config.hidden.clone();
        change(&mut prefs);
        if crate::settings::get(cx).config.hidden != prefs || self.save_error.is_some() {
            let task = crate::settings::set_hidden(prefs, cx);
            self.saved(task, cx);
        }
    }

    fn hidden_subscriptions(h: &HiddenControls, cx: &mut Context<Self>) -> Vec<Subscription> {
        let switch =
            |entity: &Entity<Switch>, cx: &mut Context<Self>, set: fn(&mut HiddenPrefs, bool)| {
                cx.subscribe(
                    entity,
                    move |this, switch, ev: &mkit::switch::ChangeRequested, cx| {
                        let on = ev.0;
                        this.pick_hidden(|p| set(p, on), cx);
                        switch.update(cx, |switch, cx| {
                            switch.set_checked(on);
                            cx.notify();
                        });
                    },
                )
            };
        vec![
            switch(&h.show, cx, |p, on| p.show = on),
            switch(&h.honour, cx, |p, on| p.honour_hidden_file = on),
            switch(&h.system_files, cx, |p, on| p.system_files = on),
            switch(&h.last, cx, |p, on| p.last = on),
            cx.subscribe(&h.remember, |this, _, ev: &SelectChanged, cx| {
                if let Some(r) = ev.0.as_deref().and_then(Remember::from_token) {
                    this.pick_hidden(|p| p.remember = r, cx);
                }
            }),
            cx.subscribe(&h.folders, |this, _, ev: &SelectChanged, cx| {
                if let Some(f) = ev.0.as_deref().and_then(HiddenFolders::from_token) {
                    this.pick_hidden(|p| p.folders = f, cx);
                }
            }),
            // Every pane relists on a change, so wait for a pause in typing; a half-typed "*"
            // would hide everything for a moment.
            cx.subscribe(
                &h.patterns,
                |this, field, _: &mkit::text_field::InputChanged, cx| {
                    let patterns = split_patterns(field.read(cx).text());
                    this.hidden.patterns_apply = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(600))
                            .await;
                        this.update(cx, |this, cx| {
                            this.hidden.patterns_apply = None;
                            this.pick_hidden(|p| p.patterns = patterns, cx)
                        })
                        .ok();
                    }));
                    cx.notify();
                },
            ),
        ]
    }

    /// Show what `config.toml` says after a hand edit.
    fn show_hidden_prefs(&mut self, prefs: &HiddenPrefs, cx: &mut Context<Self>) {
        for (switch, on) in [
            (&self.hidden.show, prefs.show),
            (&self.hidden.honour, prefs.honour_hidden_file),
            (&self.hidden.system_files, prefs.system_files),
            (&self.hidden.last, prefs.last),
        ] {
            switch.update(cx, |switch, cx| {
                if switch.is_checked() != on {
                    switch.set_checked(on);
                    cx.notify();
                }
            });
        }
        for (select, token) in [
            (&self.hidden.remember, prefs.remember.token()),
            (&self.hidden.folders, prefs.folders.token()),
        ] {
            select.update(cx, |select, cx| {
                if select.value() != Some(token) {
                    select.set_value(Some(token.into()), cx);
                }
            });
        }
        // Rewrite the field only when it means something else, so typing isn't disturbed.
        let typed = split_patterns(self.hidden.patterns.read(cx).text());
        if typed != prefs.patterns && self.hidden.patterns_apply.is_none() {
            let text = prefs.patterns.join(", ");
            self.hidden
                .patterns
                .update(cx, |field, cx| field.set_value(&text, cx));
        }
    }

    fn pick_scale(&mut self, scale: Scale, cx: &mut Context<Self>) {
        if crate::settings::get(cx).config.scale != scale || self.save_error.is_some() {
            let task = crate::settings::set_scale(scale, cx);
            self.saved(task, cx);
        }
        self.show_scale(cx);
    }

    /// Put the scale in effect on the slider and the switch.
    fn show_scale(&mut self, cx: &mut Context<Self>) {
        let percent = f64::from((crate::scale::get() * 100.).round());
        let follows = crate::settings::get(cx).config.scale == Scale::Plasma;
        if self.dragging.is_none() {
            self.scale.update(cx, |slider, cx| {
                if slider.values().first() != Some(&percent) {
                    slider.set_value(vec![percent], cx);
                }
            });
        }
        self.follow_plasma.update(cx, |switch, cx| {
            if switch.is_checked() != follows {
                switch.set_checked(follows);
                cx.notify();
            }
        });
        cx.notify();
    }

    /// A swatch or a typed colour (or Plasma/Theme from the select): apply and save it.
    fn pick_accent(&mut self, accent: Accent, cx: &mut Context<Self>) {
        if let Accent::Custom(colour) = accent {
            self.last_custom = colour;
        }
        if crate::settings::accent_setting(cx) == accent && self.save_error.is_none() {
            return;
        }
        let task = crate::settings::set_accent(accent, cx);
        self.saved(task, cx);
        self.accent.update(cx, |select, cx| {
            if select.value() != Some(accent_id(accent)) {
                select.set_value(Some(accent_id(accent).into()), cx);
            }
        });
        cx.notify();
    }

    /// The preset colours and the colour-code field, under the accent select.
    fn render_swatches(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let current = crate::settings::accent_setting(cx);
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .children(PRESETS.iter().enumerate().map(|(i, &(name, colour))| {
                let chosen = current == Accent::Custom(colour);
                let [r, g, b] = colour;
                div()
                    .id(("accent-swatch", i))
                    .debug_selector(move || format!("accent-swatch-{i}"))
                    .role(gpui::Role::RadioButton)
                    .aria_label(name)
                    .aria_selected(chosen)
                    .size(px(20.))
                    .flex_none()
                    .rounded_full()
                    .cursor_pointer()
                    .bg(gpui::rgb(
                        (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
                    ))
                    .border_2()
                    .border_color(if chosen { p.text } else { p.background })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.accent_hex.update(cx, |field, cx| {
                            field.set_value(Accent::Custom(colour).token(), cx)
                        });
                        this.pick_accent(Accent::Custom(colour), cx);
                    }))
            }))
            .child(
                div()
                    .w(px(96.))
                    .ml(px(6.))
                    .debug_selector(|| "accent-hex".into())
                    .child(self.accent_hex.clone()),
            )
    }

    /// A change was applied; say so if saving it fails.
    fn saved(&mut self, task: gpui::Task<std::io::Result<()>>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                let broken = crate::settings::get(cx).problem.is_some();
                this.save_error = result.err().map(|e| {
                    if broken {
                        "Applied for now; not saved while config.toml has the error below."
                            .to_owned()
                    } else {
                        format!("Applied for now, but not saved: {e}")
                    }
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn render_appearance(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let accent = match (
            crate::settings::accent_setting(cx),
            crate::plasma::accent(cx),
        ) {
            // Short: FormLayout's helper text doesn't wrap, and a long line widens the form.
            (Accent::Plasma, Some(_)) => pick(
                "Follows the accent colour set in Plasma.",
                "Follows the accent colour in System Settings.",
            ),
            (Accent::Plasma, None) => pick(
                "No Plasma accent found; using the theme's.",
                "Multicolour in System Settings; using the theme's.",
            ),
            (Accent::Theme, _) => "The theme's own accent colour.",
            (Accent::Custom(_), _) => pick(
                "Your own colour; Plasma's is ignored.",
                "Your own colour; the system's is ignored.",
            ),
        };
        let shown = self
            .dragging
            .unwrap_or_else(|| f64::from((crate::scale::get() * 100.).round()));
        let source = match (
            crate::settings::get(cx).config.scale,
            crate::plasma::font_points(cx),
        ) {
            (Scale::Plasma, Some(points)) => format!(
                "From {} {points} pt font.",
                pick("Plasma's", "the system's")
            ),
            (Scale::Plasma, None) => {
                let at = pick(" at Plasma's default font size", ", the usual size");
                format!("{shown:.0} %{at}.")
            }
            (Scale::Percent(_), _) => {
                pick("Set here; Plasma's font size is ignored.", "Set here.").to_owned()
            }
        };
        // A fixed id: FormLayout's default takes a new one per construction, i.e. per frame,
        // which loses a click on the controls inside when a frame lands between press and
        // release (mkit bug, same class as Tooltip's; see plan §11).
        FormLayout::new()
            .id(Section::Appearance as usize)
            .label("Appearance")
            .label_width(120.)
            .row(
                FormRow::new(
                    "Theme",
                    div()
                        .debug_selector(|| "settings-theme".into())
                        .child(self.theme.clone()),
                )
                .description("System follows your desktop's light or dark setting."),
            )
            .row(
                FormRow::new(
                    "Icons",
                    div()
                        .debug_selector(|| "settings-icons".into())
                        .child(self.icons.clone()),
                )
                .description(
                    match cx.try_global::<crate::IconPrefs>().map(|p| p.style) {
                        Some(style) if style.bundled_set().is_some() => {
                            "Colour icons for 86 kinds of file and folder."
                        }
                        Some(xx_core::IconStyle::System) => pick(
                            "Your desktop's icon theme, like Dolphin.",
                            "The Mac's own icons, like Finder.",
                        ),
                        _ => "The design's monochrome line icons.",
                    },
                ),
            )
            .row(
                FormRow::new(
                    "Badges",
                    div()
                        .debug_selector(|| "settings-badges".into())
                        .child(self.badges.clone()),
                )
                .description("The marks for cloud files and items you can't open."),
            )
            .row(
                FormRow::new(
                    "Corners",
                    div()
                        .debug_selector(|| "settings-corners".into())
                        .child(self.corners.clone()),
                )
                .description(
                    "Rounded, or sharp: square panels, rows, buttons and menus everywhere.",
                ),
            )
            .row(
                FormRow::new(
                    "Background",
                    div()
                        .debug_selector(|| "settings-tint".into())
                        .child(self.tint.clone()),
                )
                .description("Dark themes only: all but black, with a barely noticeable colour, or the theme's own."),
            )
            .row(
                FormRow::new(
                    "Accent colour",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .debug_selector(|| "settings-accent".into())
                                .child(self.accent.clone()),
                        )
                        .child(self.render_swatches(cx)),
                )
                .description(accent),
            )
            .row(
                FormRow::new(
                    "Scale",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .child(
                                    div()
                                        .flex_1()
                                        .debug_selector(|| "settings-scale".into())
                                        .child(self.scale.clone()),
                                )
                                .child(
                                    div()
                                        .w(px(48.))
                                        .flex_none()
                                        .text_right()
                                        .child(format!("{shown:.0} %")),
                                ),
                        )
                        .child(
                            div()
                                .debug_selector(|| "settings-follow-plasma".into())
                                .child(self.follow_plasma.clone()),
                        ),
                )
                .description(source),
            )
    }

    fn render_behaviour(&self, cx: &Context<Self>) -> impl IntoElement {
        let plasma = if crate::plasma::single_click(cx) {
            "single"
        } else {
            "double"
        };
        let open = match crate::settings::get(cx).config.click {
            Click::Plasma => format!("{} choice: a {plasma} click.", pick("Plasma's", "Finder's")),
            Click::Single => "Hover an icon for its select toggle.".to_owned(),
            Click::Double => "A click selects; a double click opens.".to_owned(),
        };
        let general = crate::settings::general(cx);
        FormLayout::new()
            .id(Section::Behaviour as usize)
            .label("Behaviour")
            .label_width(120.)
            .row(
                FormRow::new(
                    "Open items",
                    div()
                        .debug_selector(|| "settings-click".into())
                        .child(self.click.clone()),
                )
                .description(open),
            )
            .row(
                FormRow::new(
                    "Tooltips",
                    div()
                        .debug_selector(|| "settings-tooltips".into())
                        .child(self.tooltips.clone()),
                )
                .description("Preview and details after resting on an item."),
            )
            .row(
                FormRow::new(
                    "Tips",
                    div()
                        .debug_selector(|| "settings-tips".into())
                        .child(self.tips.clone()),
                )
                .description("A shortcut or feature worth knowing, under an empty folder."),
            )
            .row(
                FormRow::new(
                    "Typing",
                    div()
                        .debug_selector(|| "settings-typing".into())
                        .child(self.general.typing.clone()),
                )
                .description(match general.typing {
                    Typing::Select => "Jumps to the first name starting with what's typed.",
                    Typing::Filter => "Goes to the header field and narrows the folder.",
                    Typing::Search => "Narrows the folder; a pause searches everything below.",
                }),
            )
            .row(
                FormRow::new(
                    "Search with",
                    div()
                        .debug_selector(|| "settings-search-index".into())
                        .child(self.general.search_index.clone()),
                )
                .description(match general.search_index {
                    SearchIndex::Auto if cfg!(target_os = "macos") => {
                        "Spotlight where it indexes the folder; else a live search."
                    }
                    SearchIndex::Auto => {
                        "Baloo where it indexes the folder; plocate for searches of home or above."
                    }
                    SearchIndex::Spotlight => {
                        "Spotlight's index wherever it can answer; else a live search."
                    }
                    SearchIndex::Baloo => {
                        "Baloo's index wherever it can answer; else a live search."
                    }
                    SearchIndex::Plocate => {
                        "plocate's index for names wherever it can answer; it may be a day old."
                    }
                    SearchIndex::Walk => "Always looks through the folder itself.",
                }),
            )
            .row(
                FormRow::new(
                    "Programs",
                    div()
                        .debug_selector(|| "settings-run-executables".into())
                        .child(self.general.run_executables.clone()),
                )
                .description(
                    "Scripts and binaries marked executable. On drives and shares, always ask.",
                ),
            )
    }

    fn render_general(&self, cx: &Context<Self>) -> impl IntoElement {
        let general = crate::settings::general(cx);
        let folder = matches!(general.startup, Startup::Folder(_));
        let startup = match &general.startup {
            Startup::Folder(path) if !path.is_dir() => "That folder isn't there; home opens.",
            _ => "A folder another app opens always shows.",
        };
        let row = |selector: &'static str, control: gpui::AnyElement| {
            div().debug_selector(move || selector.into()).child(control)
        };
        let g = &self.general;
        FormLayout::new()
            .id(Section::General as usize)
            .label("General")
            .label_width(120.)
            .row(
                FormRow::new(
                    "Start with",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .debug_selector(|| "settings-startup".into())
                                .child(self.general.startup.clone()),
                        )
                        .when(folder, |d| {
                            d.child(
                                div()
                                    .debug_selector(|| "settings-startup-folder".into())
                                    .child(self.general.folder.clone()),
                            )
                        })
                        .child(
                            div()
                                .debug_selector(|| "settings-startup-split".into())
                                .child(self.general.split.clone()),
                        ),
                )
                .description(startup),
            )
            .row(
                FormRow::new(
                    "Other apps",
                    row(
                        "settings-external-open",
                        g.external_open.clone().into_any_element(),
                    ),
                )
                .description("Where a folder opens when another app or a second xxplorer asks."),
            )
            .row(FormRow::new(
                "Tab bar",
                row("settings-tab-bar", g.tab_bar.clone().into_any_element()),
            ))
            .row(
                FormRow::new(
                    "Terminal application",
                    row(
                        "settings-terminal",
                        self.terminal.clone().into_any_element(),
                    ),
                )
                .description("Used by Open Terminal Here."),
            )
            .row(
                FormRow::new(
                    "Middle click",
                    row(
                        "settings-middle-click",
                        g.middle_click.clone().into_any_element(),
                    ),
                )
                .description(pick(
                    "On a folder, or Ctrl+click on a place.",
                    "On a folder, or ⌘-click on a place.",
                )),
            )
            .row(FormRow::new(
                "Split view",
                row(
                    "settings-split-close",
                    g.split_close.clone().into_any_element(),
                ),
            ))
    }

    fn render_confirmations(&self) -> impl IntoElement {
        let row = |selector: &'static str, control: gpui::AnyElement| {
            div().debug_selector(move || selector.into()).child(control)
        };
        let g = &self.general;
        FormLayout::new()
            .id(Section::Confirmations as usize)
            .label("Confirmations")
            .label_width(120.)
            .row(
                FormRow::new(
                    "Ask before",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(row("settings-confirm-trash", g.confirm_trash.clone().into_any_element()))
                        .when(cfg!(target_os = "macos"), |d| {
                            let cloud = g.confirm_cloud_trash.clone();
                            d.child(row("settings-confirm-cloud-trash", cloud.into_any_element()))
                        })
                        .child(row("settings-confirm-delete", g.confirm_delete.clone().into_any_element()))
                        .child(row(
                            "settings-confirm-empty-trash",
                            g.confirm_empty_trash.clone().into_any_element(),
                        ))
                        .child(row(
                            "settings-confirm-close-tabs",
                            g.confirm_close_tabs.clone().into_any_element(),
                        )),
                )
                .description("Each dialog's \u{201c}Don't ask again\u{201d} turns its switch off. Undo works either way."),
            )
    }

    fn render_previews(&self) -> impl IntoElement {
        let row = |selector: &'static str, control: gpui::AnyElement| {
            div().debug_selector(move || selector.into()).child(control)
        };
        let c = &self.previews;
        let kinds: Vec<gpui::AnyElement> = c
            .kinds
            .iter()
            .map(|(_, checkbox)| div().w(px(140.)).child(checkbox.clone()).into_any_element())
            .collect();
        FormLayout::new()
            .id(Section::Previews as usize)
            .label("Previews")
            .label_width(120.)
            .row(FormRow::new(
                "Thumbnails",
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(row(
                        "settings-previews-enabled",
                        c.enabled.clone().into_any_element(),
                    ))
                    .child(row(
                        "settings-previews-folders",
                        c.folders.clone().into_any_element(),
                    )),
            ))
            .when(cfg!(target_os = "macos"), |form| {
                form.row(
                    FormRow::new(
                        "Quick Look",
                        div().child(self.general.system_quick_look.clone()),
                    )
                    .description(
                        "Space opens Apple’s panel. Ours zooms further and shows code and tables.",
                    ),
                )
            })
            .row(FormRow::new(
                "Up to",
                row(
                    "settings-previews-local-limit",
                    c.local_limit.clone().into_any_element(),
                ),
            ))
            .row(
                FormRow::new(
                    "Network",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(row(
                            "settings-previews-remote",
                            c.remote.clone().into_any_element(),
                        ))
                        .child(row(
                            "settings-previews-remote-limit",
                            c.remote_limit.clone().into_any_element(),
                        )),
                )
                .description("SFTP, SMB, NFS and other mounted shares: every tile reads the file."),
            )
            .row(FormRow::new(
                "Kinds",
                div()
                    .debug_selector(|| "settings-previews-kinds".into())
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .children(kinds),
            ))
    }

    fn render_view(&self, cx: &Context<Self>) -> impl IntoElement {
        // An example in the session's own date format: an hour ago.
        let now = xx_core::dates::now();
        let example = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        let style = crate::settings::get(cx).config.dates;
        let shown =
            xx_core::dates::format_date(example, &now, xx_core::dates::DateFormat::system(), style);
        let description = match style {
            DateStyle::Relative => format!("\u{201c}{shown}\u{201d}, then the full date."),
            DateStyle::Absolute => format!("Always the full date: \u{201c}{shown}\u{201d}."),
        };
        FormLayout::new()
            .id(Section::View as usize)
            .label("View")
            .label_width(120.)
            .row(
                FormRow::new(
                    "Dates",
                    div()
                        .debug_selector(|| "settings-dates".into())
                        .child(self.dates.clone()),
                )
                .description(description),
            )
            .row(
                FormRow::new(
                    "Names",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .debug_selector(|| "settings-sort-natural".into())
                                .child(self.general.natural.clone()),
                        )
                        .child(
                            div()
                                .debug_selector(|| "settings-sort-case".into())
                                .child(self.general.case_sensitive.clone()),
                        ),
                )
                .description("How names sort in every folder."),
            )
            .row(
                FormRow::new(
                    "Folders",
                    div()
                        .debug_selector(|| "settings-sort-folders-first".into())
                        .child(self.general.folders_first.clone()),
                )
                .description("For folders without a sort order of their own."),
            )
            .row(
                FormRow::new(
                    "Extensions",
                    div()
                        .debug_selector(|| "settings-extensions".into())
                        .child(self.general.extensions.clone()),
                )
                .description("Renaming shows the whole name; the Kind column keeps the type."),
            )
            .row(
                FormRow::new(
                    "Folder sizes",
                    div()
                        .debug_selector(|| "settings-folder-size".into())
                        .child(self.general.folder_size.clone()),
                )
                .description("In the Size column and under icons, worked out in the background."),
            )
            // The Mac lists what is in /Volumes, where a pool's datasets never are.
            .when(cfg!(target_os = "linux"), |form| {
                form.row(
                    FormRow::new(
                        "Sidebar",
                        div()
                            .debug_selector(|| "settings-zfs-datasets".into())
                            .child(self.general.zfs_datasets.clone()),
                    )
                    .description("Off lists a ZFS pool without the datasets inside it."),
                )
            })
            .when(cfg!(target_os = "macos"), |form| {
                form.row(
                    FormRow::new(
                        "Sidebar",
                        div()
                            .debug_selector(|| "settings-cloud-section".into())
                            .child(self.general.cloud_section.clone()),
                    )
                    .description("iCloud Drive and other providers' folders."),
                )
                .row(
                    FormRow::new("AirDrop", div().child(self.general.airdrop.clone()))
                        .description("Drop files on it in the sidebar to send them."),
                )
                .row(
                    FormRow::new(
                        "Locations",
                        div()
                            .debug_selector(|| "settings-locations".into())
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(self.general.locations_computer.clone())
                            .child(self.general.locations_disks.clone())
                            .child(self.general.locations_external.clone())
                            .child(self.general.locations_images.clone())
                            .child(self.general.locations_servers.clone())
                    )
                    .description("What the sidebar lists under Locations, as in Finder."),
                )
                .row(
                    FormRow::new(
                        "USB drives and shares",
                        div()
                            .debug_selector(|| "settings-companion-files".into())
                            .child(self.general.companion_files.clone()),
                    )
                    .description(
                        "Some can’t store tags, comments or download warnings. Off leaves those out \
                         of copies instead of adding a hidden “._” file for each.",
                    ),
                )
                .row(
                    FormRow::new(
                        "Photo pairs",
                        div().child(self.general.keep_pairs.clone()),
                    )
                    .description(
                        "Moving or trashing half of a Live Photo, or of a RAW and its JPEG, asks \
                         about the other half.",
                    ),
                )
            })
    }

    fn render_files(&self, cx: &Context<Self>) -> impl IntoElement {
        let prefs = &crate::settings::get(cx).config.hidden;
        let row = |selector: &'static str, control: gpui::AnyElement| {
            div().debug_selector(move || selector.into()).child(control)
        };
        let typed = split_patterns(self.hidden.patterns.read(cx).text());
        let patterns = match xx_core::hidden::first_invalid(&typed) {
            Some(bad) => format!("\u{201c}{bad}\u{201d} isn't a valid pattern; it's skipped."),
            None => "Comma-separated, like *~ or node_modules.".into(),
        };
        FormLayout::new()
            .id(Section::Files as usize)
            .label("Files & folders")
            .label_width(120.)
            .row(
                FormRow::new(
                    "Hidden items",
                    row(
                        "settings-hidden-show",
                        self.hidden.show.clone().into_any_element(),
                    ),
                )
                .description(pick(
                    "For folders without a Ctrl+H choice of their own.",
                    "For folders without a choice of their own.",
                )),
            )
            .row(
                FormRow::new(
                    pick("Ctrl+H", "Show Hidden Files"),
                    row(
                        "settings-hidden-remember",
                        self.hidden.remember.clone().into_any_element(),
                    ),
                )
                .description(match prefs.remember {
                    Remember::Folder => "Each folder remembers its own choice.",
                    Remember::Global => "One choice for every folder.",
                }),
            )
            .row(
                FormRow::new(
                    "Dot-folders",
                    row(
                        "settings-hidden-folders",
                        self.hidden.folders.clone().into_any_element(),
                    ),
                )
                .description(match prefs.folders {
                    HiddenFolders::WithFiles => pick(
                        "Shown with hidden files under Ctrl+H.",
                        "Shown with hidden files.",
                    ),
                    HiddenFolders::Hide => pick(
                        "Ctrl+H shows .bashrc but not .cache or .config.",
                        "Show Hidden Files shows .zshrc but not .cache or .config.",
                    ),
                }),
            )
            .row(FormRow::new(
                ".hidden",
                row(
                    "settings-hidden-honour",
                    self.hidden.honour.clone().into_any_element(),
                ),
            ))
            .when(cfg!(target_os = "macos"), |form| {
                form.row(
                    FormRow::new(
                        "System files",
                        row(
                            "settings-hidden-system",
                            self.hidden.system_files.clone().into_any_element(),
                        ),
                    )
                    .description("Such as .DS_Store, and the “._” files on USB drives."),
                )
            })
            .row(FormRow::new(
                "Sort",
                row(
                    "settings-hidden-last",
                    self.hidden.last.clone().into_any_element(),
                ),
            ))
            .row(
                FormRow::new(
                    "Also hide",
                    row(
                        "settings-hidden-patterns",
                        self.hidden.patterns.clone().into_any_element(),
                    ),
                )
                .description(patterns),
            )
    }

    fn render_archives(&self, cx: &Context<Self>) -> impl IntoElement {
        let prefs = crate::settings::archives(cx);
        let row = |selector: &'static str, control: gpui::AnyElement| {
            div().debug_selector(move || selector.into()).child(control)
        };
        let a = &self.archives;
        // A select with its follow-up switch under it, in one row.
        let stack = |top: gpui::Div, below: gpui::Div| {
            div().flex().flex_col().gap(px(8.)).child(top).child(below)
        };
        FormLayout::new()
            .id(Section::Archives as usize)
            .label("Archives")
            .label_width(120.)
            .row(FormRow::new(
                "Double-click",
                row("settings-archives-open", a.open.clone().into_any_element()),
            ))
            .row(FormRow::new(
                "Extract Here",
                stack(
                    row(
                        "settings-archives-extract-here",
                        a.extract_here.clone().into_any_element(),
                    ),
                    row(
                        "settings-archives-trash",
                        a.trash_after.clone().into_any_element(),
                    ),
                ),
            ))
            .row(FormRow::new(
                "Console",
                stack(
                    row(
                        "settings-archives-console",
                        a.console.clone().into_any_element(),
                    ),
                    row(
                        "settings-archives-close",
                        a.close_when_done.clone().into_any_element(),
                    ),
                ),
            ))
            .row(
                FormRow::new(
                    "Damaged",
                    row(
                        "settings-archives-damaged",
                        a.publish_damaged.clone().into_any_element(),
                    ),
                )
                .description(if prefs.publish_damaged {
                    "Zip, 7z, RAR: damaged files are left out and listed."
                } else {
                    "Nothing is extracted if a file is damaged."
                }),
            )
            .row(
                FormRow::new(
                    "7-Zip, unrar",
                    row(
                        "settings-archives-tools",
                        a.external_tools.clone().into_any_element(),
                    ),
                )
                .description(external_tools_note(&prefs)),
            )
            .row(FormRow::new(
                "Zip names",
                row(
                    "settings-archives-encoding",
                    a.encoding.clone().into_any_element(),
                ),
            ))
    }

    /// The sections as the command palette offers them (UI-8): token, label and icon.
    pub(crate) fn sections() -> Vec<(&'static str, &'static str, String)> {
        (Section::ALL.into_iter())
            .map(|s| (s.token(), s.label(), format!("icons/{}.svg", s.icon())))
            .collect()
    }

    /// Open on the section `token` names, from the command palette.
    pub(crate) fn show(&mut self, token: &str, cx: &mut Context<Self>) {
        if let Some(section) = Section::ALL.into_iter().find(|s| s.token() == token) {
            self.go(section, cx);
        }
    }

    /// Show `section`, from the sidebar or the arrow keys.
    fn go(&mut self, section: Section, cx: &mut Context<Self>) {
        self.section = section;
        cx.notify();
    }

    /// The sections, in a sidebar like the main window's.
    fn render_nav(
        &self,
        p: Palette,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let focused = self.nav_focus.is_focused(window) && window.last_input_was_keyboard();
        let rows = Section::ALL.into_iter().enumerate().map(|(i, section)| {
            let on = section == self.section;
            sidebar_row(
                ("settings-section", i),
                section.icon(),
                section.label(),
                on,
                false,
                p,
            )
            .debug_selector(move || format!("settings-section-{}", section.token()))
            .role(Role::Tab)
            .aria_label(section.label())
            .aria_selected(on)
            // Reserved so that the focus outline doesn't shift the row.
            .border_1()
            .border_color(if on && focused {
                p.focus
            } else {
                gpui::transparent_black()
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                window.focus(&this.nav_focus, cx);
                this.go(section, cx);
            }))
        });
        sidebar_column(width, p)
            .id("settings-sidebar")
            .child(
                div()
                    .h(px(48.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .px(px(8.))
                    .font_weight(p.title_weight())
                    .child("Settings"),
            )
            .child(
                div()
                    .id("settings-sections")
                    .role(Role::TabList)
                    .aria_label("Settings sections")
                    .track_focus(&self.nav_focus)
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                        let last = Section::ALL.len() - 1;
                        let at = Section::ALL
                            .iter()
                            .position(|s| *s == this.section)
                            .unwrap_or(0);
                        let to = match e.keystroke.key.as_str() {
                            "up" => at.checked_sub(1).unwrap_or(last),
                            "down" if at == last => 0,
                            "down" => at + 1,
                            "home" => 0,
                            "end" => last,
                            _ => return,
                        };
                        cx.stop_propagation();
                        this.go(Section::ALL[to], cx);
                    }))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .when(p.panels, |nav| nav.gap(px(2.)))
                    .children(rows),
            )
    }

    /// The bar over the section: its name and the close button.
    fn render_header(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        div()
            .h(px(48.))
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .pl(px(20.))
            .pr(px(10.))
            .bg(p.toolbar_fill())
            .border_b_1()
            .border_color(p.chrome_edge)
            .font_weight(p.title_weight())
            .text_color(p.text)
            .child(self.section.label())
            .child(tip(
                "Close (Esc)",
                icon_button("settings-close", "close", 28., p.text_muted, p)
                    .debug_selector(|| "settings-close".into())
                    .role(Role::Button)
                    .aria_label("Close settings")
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(Close))),
            ))
    }

    /// Why a change wasn't saved and what is wrong with `config.toml`, wrapped to the pane's
    /// width (FormLayout's helper text doesn't wrap and would widen the form).
    fn render_problems(&self, cx: &Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let problem = crate::settings::get(cx)
            .problem
            .as_ref()
            .map(|p| p.to_string());
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .text_size(px(12.))
            .line_height(px(16.))
            .text_color(p.danger)
            .whitespace_normal()
            .children(self.save_error.clone())
            .children(problem)
    }
}

impl Render for SettingsPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        // As large as the sections need, or as the window has room for; the section scrolls in a
        // short one.
        let viewport = window.viewport_size();
        let room = |side: gpui::Pixels| crate::scale::units(side) - 2. * MARGIN;
        let width = WIDTH.min(room(viewport.width));
        let height = HEIGHT.min(room(viewport.height)).max(240.);
        let body = match self.section {
            Section::Appearance => self.render_appearance(cx).into_any_element(),
            Section::Behaviour => self.render_behaviour(cx).into_any_element(),
            Section::General => self.render_general(cx).into_any_element(),
            Section::Confirmations => self.render_confirmations().into_any_element(),
            Section::Previews => self.render_previews().into_any_element(),
            Section::Files => self.render_files(cx).into_any_element(),
            Section::View => self.render_view(cx).into_any_element(),
            Section::Archives => self.render_archives(cx).into_any_element(),
            Section::DiskUsage => self.render_disk_usage().into_any_element(),
            Section::Keyboard => self.keyboard.clone().into_any_element(),
        };
        // mkit's dialog pads its content and puts the title above it. The sidebar runs the
        // dialog's full height, so the pane takes that room over: it is laid out at the size
        // left inside, and paints over the whole surface.
        let t = cx.global::<mkit::core::theme::Theme>();
        let (pad, gap, edge) = (t.spacing.xlarge, t.spacing.large, t.borders.regular);
        let radius = t.radii.large - edge;
        let above = pad + gap + f32::from(px(p.text_size.1));
        let (w, h) = (f32::from(px(width)), f32::from(px(height)));
        let corner = gpui::px(radius);
        let nav = self.render_nav(p, if width < WIDTH { 168. } else { 208. }, window, cx);
        div()
            .relative()
            .w(gpui::px(w - 2. * (pad + edge)))
            .h(gpui::px(h - above - pad - 2. * edge))
            .child(
                div()
                    .absolute()
                    .left(gpui::px(-pad))
                    .top(gpui::px(-above))
                    .w(gpui::px(w - 2. * edge))
                    .h(gpui::px(h - 2. * edge))
                    .rounded(gpui::px(radius))
                    .overflow_hidden()
                    .bg(p.window)
                    .text_size(px(p.text_size.0))
                    .flex()
                    // These paint the dialog's corners, where they reach them.
                    .child(nav.when(!p.panels && !crate::mac_frame::active(), |nav| {
                        nav.rounded_tl(corner).rounded_bl(corner)
                    }))
                    .child(
                        content_panel(p)
                            .child(self.render_header(p, cx).rounded_tr(corner))
                            .child(
                                div()
                                    .id("settings-body")
                                    .flex_1()
                                    .min_h_0()
                                    .p(px(20.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(16.))
                                    // Only in too short a window, as a scroll area also clips
                                    // mkit controls wider than it.
                                    .when(height < HEIGHT, |d| d.overflow_y_scroll())
                                    .child(body)
                                    .child(self.render_problems(cx)),
                            ),
                    ),
            )
    }
}

/// Whether the external tools are there: encrypted 7z and Deflate64 zips need 7-Zip.
fn external_tools_note(prefs: &ArchivePrefs) -> &'static str {
    if prefs.external_tools == ExternalTools::Never {
        "Encrypted 7z and some zips won't extract."
    } else if xx_ops::archive::seven_zip_installed() {
        "For encrypted 7z and Deflate64 zips."
    } else {
        "7-Zip isn't installed (the 7zip package)."
    }
}

/// The dialog's size when the window has room: the tallest section fits unscrolled.
const WIDTH: f32 = 840.;
const HEIGHT: f32 = 640.;
/// The least room left around it.
const MARGIN: f32 = 16.;

/// Accent colours to pick from (macOS's set, tuned to read on light and dark backgrounds).
const PRESETS: [(&str, [u8; 3]); 8] = [
    ("Blue", [0x34, 0x78, 0xf6]),
    ("Purple", [0x9b, 0x59, 0xd0]),
    ("Pink", [0xe0, 0x56, 0x9e]),
    ("Red", [0xe5, 0x48, 0x4d]),
    ("Orange", [0xf0, 0x8c, 0x2c]),
    ("Yellow", [0xe7, 0xb4, 0x16]),
    ("Green", [0x3f, 0xa9, 0x4f]),
    ("Graphite", [0x8e, 0x8e, 0x93]),
];

/// The accent select's option for `accent`: one "custom" for every picked colour.
fn accent_id(accent: Accent) -> &'static str {
    match accent {
        Accent::Plasma => "plasma",
        Accent::Theme => "theme",
        Accent::Custom(_) => "custom",
    }
}

fn date_token(style: DateStyle) -> &'static str {
    match style {
        DateStyle::Relative => "relative",
        DateStyle::Absolute => "absolute",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext};

    /// Open the select in `row` and pick its second option.
    fn pick_second(visual: &mut gpui::VisualTestContext, row: &'static str) {
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let trigger = visual.debug_bounds(row).expect("select bounds");
        visual.simulate_click(trigger.center(), Modifiers::none());
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let option = visual
            .debug_bounds("mkit-select-option-1")
            .expect("an open list");
        visual.simulate_click(option.center(), Modifiers::none());
        visual.run_until_parked();
    }

    /// Clicks reach the controls inside the form, and a pick applies at once (the test's
    /// settings have no file, so nothing is written).
    #[gpui::test]
    fn picking_a_theme_in_the_pane_applies_it(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::settings::install(
                xx_core::config::Config {
                    theme: Theme::Dark,
                    ..Default::default()
                },
                cx,
            );
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
        });
        let (pane, visual) = cx.add_window_view(|_, cx| SettingsPane::new(cx));
        pick_second(visual, "settings-theme");
        visual.read(|cx| {
            assert_eq!(crate::settings::get(cx).config.theme, Theme::Blackbird);
            assert!(
                crate::theme::palette(cx).dense,
                "every window repaints in Blackbird"
            );
        });
        pick_second(visual, "settings-badges");
        visual.read(|cx| assert_eq!(crate::settings::badges(cx), BadgeStyle::Metal));
        pick_second(visual, "settings-corners");
        visual.read(|cx| {
            assert_eq!(crate::settings::corners(cx), Corners::Sharp);
            let p = crate::theme::palette(cx);
            assert!(
                p.sharp && p.row_radius == 0.,
                "every window repaints square"
            );
            let radii = cx.global::<mkit::core::theme::Theme>().radii;
            assert_eq!(radii.large, 0.);
        });
        pick_second(visual, "settings-accent");
        visual.read(|cx| {
            assert_eq!(crate::settings::get(cx).config.accent, Accent::Theme);
            assert!(!pane.read(cx).theme.read(cx).is_open());
        });
    }

    /// Files & folders (S1): a pick reaches the settings and the rules every pane lists with.
    #[gpui::test]
    fn picking_a_hidden_items_setting_applies_it(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::settings::install(xx_core::config::Config::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            crate::hidden::install(xx_core::hidden::HiddenStore::default(), cx);
        });
        let (pane, visual) = cx.add_window_view(|_, cx| SettingsPane::new(cx));
        visual.update(|_, cx| {
            pane.update(cx, |pane, cx| {
                pane.section = Section::Files;
                cx.notify();
            })
        });
        pick_second(visual, "settings-hidden-folders");
        visual.read(|cx| {
            assert_eq!(
                crate::settings::get(cx).config.hidden.folders,
                HiddenFolders::Hide
            );
            assert!(crate::hidden::rules(cx).always_hidden(".cache", true));
        });
        assert_eq!(
            split_patterns(" *~, ,node_modules "),
            ["*~", "node_modules"]
        );
    }

    /// S20, S10, S12, S26, S8: picks in Behaviour, General, Previews and Confirmations reach
    /// the settings.
    /// The pane with room round it: it paints over the padding and title of the dialog it is in.
    struct Surround(Entity<SettingsPane>);
    impl Render for Surround {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().p(px(100.)).child(self.0.clone())
        }
    }

    /// The sidebar picks the section by click and by arrow key, and the close button says so.
    #[gpui::test]
    fn the_sidebar_moves_between_sections(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::settings::install(xx_core::config::Config::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
        });
        let (surround, visual) = cx.add_window_view(|_, cx| Surround(cx.new(SettingsPane::new)));
        let pane = visual.update(|_, cx| surround.read(cx).0.clone());
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let click = |selector: &'static str, visual: &mut gpui::VisualTestContext| {
            let bounds = visual.debug_bounds(selector).expect("the control's bounds");
            visual.simulate_click(bounds.center(), Modifiers::none());
            visual.run_until_parked();
        };
        let section =
            |visual: &mut gpui::VisualTestContext| visual.update(|_, cx| pane.read(cx).section);
        click("settings-section-keyboard", visual);
        assert_eq!(section(visual), Section::Keyboard);
        visual.simulate_keystrokes("down");
        assert_eq!(section(visual), Section::Appearance, "round the end");
        visual.simulate_keystrokes("down up up");
        assert_eq!(section(visual), Section::Keyboard);
        visual.simulate_keystrokes("home");
        assert_eq!(section(visual), Section::Appearance);
        let closed = Rc::new(std::cell::Cell::new(false));
        let seen = closed.clone();
        visual.update(|_, cx| {
            cx.subscribe(&pane, move |_, _: &Close, _| seen.set(true))
                .detach()
        });
        click("settings-close", visual);
        assert!(closed.get());
    }

    #[gpui::test]
    fn picking_typing_and_startup_applies_them(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::settings::install(xx_core::config::Config::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
        });
        let (pane, visual) = cx.add_window_view(|_, cx| SettingsPane::new(cx));
        visual.update(|_, cx| {
            pane.update(cx, |pane, cx| {
                pane.section = Section::Behaviour;
                cx.notify();
            })
        });
        pick_second(visual, "settings-typing");
        let show = |section: Section, visual: &mut gpui::VisualTestContext| {
            visual.update(|_, cx| {
                pane.update(cx, |pane, cx| {
                    pane.section = section;
                    cx.notify();
                })
            });
        };
        show(Section::General, visual);
        pick_second(visual, "settings-startup");
        pick_second(visual, "settings-tab-bar");
        show(Section::Previews, visual);
        pick_second(visual, "settings-previews-local-limit");
        show(Section::Confirmations, visual);
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let trash = visual
            .debug_bounds("settings-confirm-trash")
            .expect("the trash switch");
        visual.simulate_click(trash.center(), Modifiers::none());
        visual.run_until_parked();
        visual.read(|cx| {
            let general = crate::settings::general(cx);
            assert_eq!(general.typing, Typing::Filter);
            assert_eq!(general.startup, Startup::Home);
            assert_eq!(general.tab_bar, xx_core::config::TabBar::Always);
            assert!(general.confirm_trash, "moving to the Trash now asks");
            assert_eq!(crate::settings::previews(cx).local_limit_mb, 10);
        });
    }
}
