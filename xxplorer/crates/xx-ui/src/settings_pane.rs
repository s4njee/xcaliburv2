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
use mkit::button::{Button, Size as ButtonSize, Variant};
use mkit::combobox::{
    Combobox, Commit, InputChanged, OpenNext, OptionItem as FontItem, OptionSelected,
};
use mkit::form_layout::{FormLayout, FormRow};
use mkit::search_field::{ClearSearch, SearchChanged, SearchField};
use mkit::select::{OptionItem, Select, ValueChanged as SelectChanged};
use mkit::slider::Slider;
use mkit::switch::Switch;
use xx_core::config::{
    Accent, ArchivePrefs, BackgroundTint, BadgeStyle, ClearFinished, Click, ConsoleDetail, Corners,
    DiskUsagePrefs, DownloadPrefs, DuColours, DuHidden, DuSize, ExternalTools, ExtractHere,
    GeneralPrefs, OpenArchives, PreviewPrefs, PreviewType, Scale, SearchIndex, Startup, StatusBar,
    Theme, Typing,
};
use xx_core::dates::DateStyle;
use xx_core::hidden::{HiddenFolders, HiddenPrefs, Remember};
use xx_core::terminal::TerminalApp;

use crate::theme::{Palette, palette};
use crate::widgets::{content_panel, icon_button, sidebar_column, sidebar_row, tip};
use crate::words::{self, pick};

/// On a Mac only the terminals that are there, and the one chosen (MAC-S14).
fn offered(app: TerminalApp, cx: &gpui::App) -> bool {
    #[cfg(target_os = "macos")]
    return app == crate::settings::terminal(cx)
        || app.bundle_id().is_none_or(xx_sys::openers::installed);
    #[cfg(not(target_os = "macos"))]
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
    Downloads,
    Keyboard,
    Advanced,
    ContextMenu,
}

impl Section {
    const ALL: [Section; 13] = [
        Section::Appearance,
        Section::General,
        Section::Files,
        Section::View,
        Section::Behaviour,
        Section::Previews,
        Section::Confirmations,
        Section::ContextMenu,
        Section::Archives,
        Section::DiskUsage,
        Section::Downloads,
        Section::Keyboard,
        Section::Advanced,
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
            Section::ContextMenu => "list",
            Section::DiskUsage => "treemap",
            Section::Downloads => "download",
            Section::Keyboard => "keyboard",
            Section::Advanced => "file-text",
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
            Section::ContextMenu => "menu",
            Section::DiskUsage => "diskusage",
            Section::Downloads => "downloads",
            Section::Keyboard => "keyboard",
            Section::Advanced => "advanced",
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
            Section::ContextMenu => "Context menu",
            Section::DiskUsage => "Disk usage",
            Section::Downloads => "Downloads",
            Section::Keyboard => "Keyboard",
            Section::Advanced => "Advanced",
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

/// The `[menu]` controls (S34): a box per built-in item that can go, per service menu action,
/// and Delete beside Move to Trash.
struct MenuControls {
    items: Vec<(
        crate::menu_choices::Choice,
        Entity<mkit::checkbox::Checkbox>,
    )>,
    /// Ticked when shown; those Dolphin turned off can't be ticked here.
    services: Vec<(
        crate::shell::service_menus::ServiceAction,
        Entity<mkit::checkbox::Checkbox>,
        bool,
    )>,
    show_delete: Entity<Switch>,
}

impl MenuControls {
    fn new(prefs: &GeneralPrefs, cx: &mut Context<SettingsPane>) -> Self {
        let items = crate::menu_choices::choices()
            .into_iter()
            .map(|choice| {
                let on = !prefs.menu_hidden.contains(&choice.key);
                let label = choice.label.clone();
                (
                    choice,
                    cx.new(|_| mkit::checkbox::Checkbox::controlled(label, on)),
                )
            })
            .collect();
        let dolphin = xx_desktop::servicemenus::hidden_by_dolphin();
        let services = crate::shell::Shell::all_service_actions(cx)
            .into_iter()
            .map(|action| {
                let by_dolphin = dolphin.contains(&action.name);
                let on = !by_dolphin && !prefs.services_disabled.contains(&action.name);
                let label = match &action.submenu {
                    Some(submenu) => format!("{} ({submenu})", action.label),
                    None => action.label.clone(),
                };
                let checkbox = cx
                    .new(|_| mkit::checkbox::Checkbox::controlled(label, on).disabled(by_dolphin));
                (action, checkbox, by_dolphin)
            })
            .collect();
        Self {
            items,
            services,
            show_delete: cx.new(|_| {
                Switch::controlled(
                    words::bin("Delete permanently next to Move to Trash"),
                    prefs.show_delete,
                )
            }),
        }
    }

    fn subscriptions(&self, cx: &mut Context<SettingsPane>) -> Vec<Subscription> {
        use mkit::checkbox::ChangeRequested;
        // `hide` keeps the menu's order; a name this version doesn't know stays in the file.
        fn set(list: &mut Vec<String>, name: &str, shown: bool) {
            list.retain(|n| n != name);
            if !shown {
                list.push(name.to_owned());
            }
        }
        let mut subs: Vec<Subscription> = (self.items.iter())
            .map(|(choice, checkbox)| {
                let key = choice.key.clone();
                cx.subscribe(checkbox, move |this, checkbox, ev: &ChangeRequested, cx| {
                    let on = ev.0;
                    this.pick_general(|p| set(&mut p.menu_hidden, &key, on), cx);
                    checkbox.update(cx, |checkbox, cx| checkbox.set_checked(on, cx));
                })
            })
            .collect();
        subs.extend(self.services.iter().filter(|(_, _, dolphin)| !dolphin).map(
            |(action, checkbox, _)| {
                let name = action.name.clone();
                cx.subscribe(checkbox, move |this, checkbox, ev: &ChangeRequested, cx| {
                    let on = ev.0;
                    this.pick_general(|p| set(&mut p.services_disabled, &name, on), cx);
                    checkbox.update(cx, |checkbox, cx| checkbox.set_checked(on, cx));
                })
            },
        ));
        subs.push(cx.subscribe(
            &self.show_delete,
            |this, switch, ev: &mkit::switch::ChangeRequested, cx| {
                let on = ev.0;
                this.pick_general(|p| p.show_delete = on, cx);
                switch.update(cx, |switch, cx| {
                    switch.set_checked(on);
                    cx.notify();
                });
            },
        ));
        subs
    }

    /// Show `prefs`, as the file now has them.
    fn show(&self, prefs: &GeneralPrefs, cx: &mut Context<SettingsPane>) {
        let boxes = (self.items.iter())
            .map(|(choice, checkbox)| (checkbox, !prefs.menu_hidden.contains(&choice.key)))
            .chain(self.services.iter().map(|(action, checkbox, dolphin)| {
                (
                    checkbox,
                    !dolphin && !prefs.services_disabled.contains(&action.name),
                )
            }));
        for (checkbox, on) in boxes {
            checkbox.update(cx, |checkbox, cx| {
                if checkbox.is_checked() != on {
                    checkbox.set_checked(on, cx);
                }
            });
        }
        self.show_delete.update(cx, |switch, cx| {
            if switch.is_checked() != prefs.show_delete {
                switch.set_checked(prefs.show_delete);
                cx.notify();
            }
        });
    }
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
                    ("flat", "Never into a folder"),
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
                    words::bin("Then move the archive to the Trash"),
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

/// The shared thumbnail cache, as Settings ▸ Previews shows it (S27).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ThumbCache {
    Unmeasured,
    Measuring,
    Measured(xx_thumb::cache::Usage),
    Clearing,
    Cleared(xx_thumb::cache::Usage),
}

/// Startup (S10), sorting rules (S3) and typing (S20).
struct GeneralControls {
    startup: Entity<Select>,
    folder: Entity<mkit::text_field::TextField>,
    split: Entity<Switch>,
    typing: Entity<Select>,
    rename: Entity<Select>,
    rename_select: Entity<Select>,
    drop: Entity<Select>,
    spring_loading: Entity<Select>,
    select_toggles: Entity<Select>,
    permissions: Entity<Select>,
    new_window_size: Entity<Select>,
    title_full_path: Entity<Switch>,
    location_editable: Entity<Switch>,
    /// The view for folders with none of their own (S16).
    new_mode: Entity<Select>,
    new_icon_size: Entity<Select>,
    new_list_size: Entity<Select>,
    /// Lines an icon's name may wrap to (S18).
    icon_lines: Entity<Select>,
    /// How far apart the icons are (MAC-A14).
    icon_spacing: Entity<Select>,
    /// Folders mostly of pictures, music or videos open in that type's view (V21).
    match_contents: Entity<Switch>,
    /// Their columns (S17): the header menu's, then its media ones.
    columns: Vec<(xx_core::Column, Entity<mkit::checkbox::Checkbox>)>,
    /// The preview pane's rows (S19), in its order.
    preview_fields: Vec<(
        xx_core::config::PreviewField,
        Entity<mkit::checkbox::Checkbox>,
    )>,
    /// Audio and video play in the preview (S19).
    play_media: Entity<Switch>,
    search_index: Entity<Select>,
    natural: Entity<Switch>,
    case_sensitive: Entity<Switch>,
    folders_first: Entity<Switch>,
    zfs_datasets: Entity<Switch>,
    usage_bars: Entity<Switch>,
    date_format: Entity<Select>,
    clock: Entity<Select>,
    record_recent: Entity<Switch>,
    recent_by_activity: Entity<Switch>,
    search_in: Entity<Select>,
    search_contents: Entity<Switch>,
    search_archives: Entity<Switch>,
    search_hidden: Entity<Select>,
    search_exclude: Entity<mkit::text_field::TextField>,
    /// The pending save of `search_exclude`, replaced on each keystroke.
    search_exclude_apply: Rc<std::cell::RefCell<Option<gpui::Task<()>>>>,
    system_mounts: Entity<Switch>,
    empty_drives: Entity<Switch>,
    cloud_section: Entity<Switch>,
    airdrop: Entity<Switch>,
    menu_bar_item: Entity<Switch>,
    search_for: Entity<Switch>,
    flash_verify: Entity<Switch>,
    flash_eject: Entity<Switch>,
    flash_check_sums: Entity<Switch>,
    locations_computer: Entity<Switch>,
    locations_disks: Entity<Switch>,
    locations_external: Entity<Switch>,
    locations_images: Entity<Switch>,
    locations_servers: Entity<Switch>,
    companion_files: Entity<Switch>,
    system_quick_look: Entity<Switch>,
    keep_pairs: Entity<Switch>,
    git_status: Entity<Switch>,
    expandable_folders: Entity<Switch>,
    external_open: Entity<Select>,
    tab_bar: Entity<Select>,
    status_bar: Entity<Select>,
    status_zoom: Entity<Switch>,
    status_free_space: Entity<Switch>,
    middle_click: Entity<Select>,
    split_close: Entity<Select>,
    run_executables: Entity<Select>,
    extensions: Entity<Select>,
    folder_size: Entity<Select>,
    size_units: Entity<Select>,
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

/// The word for the view new folders open in (S16): "last" for the last-used view.
/// Windows opens a program by running it, so there "open" asks.
fn run_executables_token(prefs: &GeneralPrefs) -> &'static str {
    use xx_core::config::RunExecutables;
    match prefs.run_executables {
        RunExecutables::Open if cfg!(windows) => RunExecutables::Ask.token(),
        setting => setting.token(),
    }
}

fn new_mode_token(prefs: &GeneralPrefs) -> &'static str {
    prefs.default_mode.map_or("last", xx_core::ViewMode::token)
}

/// A zoom level as the Select's option id.
fn level_token(level: u8) -> &'static str {
    const LEVELS: [&str; 9] = ["0", "1", "2", "3", "4", "5", "6", "7", "8"];
    LEVELS[(level as usize).min(LEVELS.len() - 1)]
}

/// The date formats offered besides the region's (S6), with 1 December 2026 in each.
const DATE_FORMATS: [(&str, &str); 6] = [
    ("iso", "2026-12-01"),
    ("%d/%m/%Y", "01/12/2026"),
    ("%m/%d/%Y", "12/01/2026"),
    ("%d.%m.%Y", "01.12.2026"),
    ("%-d %b %Y", "1 Dec 2026"),
    ("%a %-d %b %Y", "Tue 1 Dec 2026"),
];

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
            preview_fields: xx_core::config::PreviewField::ALL
                .into_iter()
                .map(|field| {
                    let on = prefs.preview_fields.contains(&field);
                    let checkbox =
                        cx.new(|_| mkit::checkbox::Checkbox::controlled(field.label(), on));
                    (field, checkbox)
                })
                .collect(),
            play_media: cx.new(|_| Switch::controlled("Play audio and video", prefs.play_media)),
            columns: xx_core::Column::choosable(false)
                .into_iter()
                .chain(xx_core::Column::MEDIA)
                .map(|column| {
                    let on = prefs.default_columns.contains(&column);
                    let checkbox =
                        cx.new(|_| mkit::checkbox::Checkbox::controlled(column.label(), on));
                    (column, checkbox)
                })
                .collect(),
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
            new_mode: select(
                "New folders open in",
                &[
                    ("last", "The view used last"),
                    ("list", "List"),
                    ("icons", "Icons"),
                    ("columns", "Columns"),
                    ("gallery", "Gallery"),
                ],
                new_mode_token(prefs),
                cx,
            ),
            new_icon_size: select(
                "Icon view",
                &[
                    ("0", "Icon view at 32 px"),
                    ("1", "Icon view at 48 px"),
                    ("2", "Icon view at 64 px"),
                    ("3", "Icon view at 96 px"),
                    ("4", "Icon view at 128 px"),
                    ("5", "Icon view at 192 px"),
                    ("6", "Icon view at 256 px"),
                    ("7", "Icon view at 384 px"),
                    ("8", "Icon view at 512 px"),
                ],
                level_token(prefs.default_icon_zoom),
                cx,
            ),
            icon_lines: select(
                "Icon names",
                &[
                    ("1", "One line"),
                    ("2", "Up to two lines"),
                    ("3", "Up to three lines"),
                    ("4", "Up to four lines"),
                ],
                level_token(prefs.icon_label_lines),
                cx,
            ),
            icon_spacing: select(
                "Icon spacing",
                &[("close", "Close"), ("normal", "Normal"), ("wide", "Wide")],
                prefs.icon_spacing.token(),
                cx,
            ),
            new_list_size: select(
                "List and columns",
                &[
                    ("0", "Lists at 16 px"),
                    ("1", "Lists at 22 px"),
                    ("2", "Lists at 32 px"),
                    ("3", "Lists at 48 px"),
                    ("4", "Lists at 64 px"),
                    ("5", "Lists at 96 px"),
                ],
                level_token(prefs.default_list_zoom),
                cx,
            ),
            rename: select(
                "Rename",
                &[("inline", "In the view"), ("dialog", "In a dialog")],
                prefs.rename.token(),
                cx,
            ),
            drop: select(
                "Dropping items",
                &[
                    ("menu", "Asks what to do"),
                    ("move", "Moves them"),
                    ("auto", "Moves on the same disk, copies to another"),
                ],
                prefs.drop.token(),
                cx,
            ),
            spring_loading: select(
                "Folders open while dragging",
                &[
                    ("off", "Never"),
                    ("short", "After a short rest"),
                    ("normal", "After a moment"),
                    ("long", "After a long rest"),
                ],
                prefs.spring_loading.token(),
                cx,
            ),
            select_toggles: select(
                "Check marks",
                &[
                    ("single-click", "When a single click opens"),
                    ("always", "Always"),
                    ("never", "Never"),
                ],
                prefs.select_toggles.token(),
                cx,
            ),
            permissions: select(
                "Permissions",
                &[
                    ("symbolic", "drwxr-xr-x"),
                    ("numeric", "755"),
                    ("combined", "drwxr-xr-x 755"),
                ],
                prefs.permissions.token(),
                cx,
            ),
            new_window_size: select(
                "New windows",
                &[
                    ("last", "The size of the last one"),
                    ("default", "The standard size"),
                ],
                prefs.new_window_size.token(),
                cx,
            ),
            title_full_path: cx
                .new(|_| Switch::controlled("Full path in the title", prefs.title_full_path)),
            location_editable: cx.new(|_| {
                Switch::controlled("Location bar always editable", prefs.location_editable)
            }),
            rename_select: select(
                "Renaming selects",
                &[
                    ("stem", "The name without its extension"),
                    ("all", "The whole name"),
                ],
                prefs.rename_select.token(),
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
                } else if cfg!(windows) {
                    &[
                        ("auto", "Automatic"),
                        ("windows", "Windows Search"),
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
            match_contents: cx.new(|_| {
                Switch::controlled("Match pictures, music and videos", prefs.match_contents)
            }),
            airdrop: cx.new(|_| Switch::controlled("Show AirDrop", prefs.airdrop)),
            menu_bar_item: cx
                .new(|_| Switch::controlled("Show in the menu bar", prefs.menu_bar_item)),
            search_for: cx.new(|_| Switch::controlled("Show Search for", prefs.search_for)),
            flash_verify: cx
                .new(|_| Switch::controlled("Verify after writing", prefs.flash_verify)),
            flash_eject: cx.new(|_| Switch::controlled("Eject when done", prefs.flash_eject)),
            flash_check_sums: cx.new(|_| {
                Switch::controlled("Check against a checksum file", prefs.flash_check_sums)
            }),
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
            date_format: {
                let mut formats = vec![("locale", "As your region writes them")];
                formats.extend(DATE_FORMATS);
                let own = prefs.date_format.token();
                if !formats.iter().any(|(id, _)| *id == own) {
                    // A pattern written in config.toml: shown as itself.
                    formats.push((&own, &own));
                }
                select("Date format", &formats, &own, cx)
            },
            clock: select(
                "Clock",
                &[
                    ("locale", "Your region\u{2019}s clock"),
                    ("24-hour", "24-hour clock"),
                    ("12-hour", "12-hour clock"),
                ],
                prefs.clock.token(),
                cx,
            ),
            search_in: select(
                "Look in",
                &[
                    ("here", "The folder that is open"),
                    (
                        "everywhere",
                        words::on_windows("The home folder", pick("The home folder", "This Mac")),
                    ),
                ],
                prefs.search_in.token(),
                cx,
            ),
            search_contents: cx
                .new(|_| Switch::controlled("Look inside files too", prefs.search_contents)),
            search_archives: cx
                .new(|_| Switch::controlled("Look inside archives too", prefs.search_archives)),
            search_hidden: select(
                "Hidden items",
                &[
                    ("follow-view", "Hidden items as the folder shows them"),
                    ("include", "Include hidden items"),
                    ("exclude", "Leave out hidden items"),
                ],
                prefs.search_hidden.token(),
                cx,
            ),
            search_exclude: cx.new(|cx| {
                let mut field = mkit::text_field::TextField::new(cx)
                    .with_label("Pass over")
                    .with_placeholder("node_modules, *.o");
                field.set_value(prefs.search_exclude.join(", "), cx);
                field
            }),
            search_exclude_apply: Rc::default(),
            recent_by_activity: cx.new(|_| {
                Switch::controlled("Only from the current activity", prefs.recent_by_activity)
            }),
            record_recent: cx
                .new(|_| Switch::controlled("Remember what I open", prefs.record_recent)),
            usage_bars: cx
                .new(|_| Switch::controlled("Show how full drives are", prefs.usage_bars)),
            system_mounts: cx
                .new(|_| Switch::controlled("Show system mounts", prefs.system_mounts)),
            empty_drives: cx.new(|_| Switch::controlled("Show empty drives", prefs.empty_drives)),
            companion_files: cx
                .new(|_| Switch::controlled("Keep tags in “._” files", prefs.companion_files)),
            system_quick_look: cx
                .new(|_| Switch::controlled("Use Apple’s Quick Look", prefs.system_quick_look)),
            keep_pairs: cx.new(|_| Switch::controlled("Keep pairs together", prefs.keep_pairs)),
            git_status: cx.new(|_| Switch::controlled("Show Git status", prefs.git_status)),
            expandable_folders: cx
                .new(|_| Switch::controlled("Open folders in place", prefs.expandable_folders)),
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
            status_bar: select(
                "Status bar",
                &[
                    ("full", "Full"),
                    ("compact", "Compact"),
                    ("hidden", "Hidden"),
                ],
                prefs.status_bar.token(),
                cx,
            ),
            status_zoom: cx.new(|_| Switch::controlled("Zoom slider", prefs.status_zoom)),
            status_free_space: cx
                .new(|_| Switch::controlled("Free space", prefs.status_free_space)),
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
                if cfg!(windows) {
                    &[("ask", "Ask before running"), ("run", "Run them")]
                } else {
                    &[
                        ("ask", "Ask: run or open"),
                        ("run", "Run them"),
                        ("open", "Open them in their app"),
                    ]
                },
                run_executables_token(prefs),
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
            size_units: select(
                "Size units",
                &[
                    ("decimal", "Decimal (1 KB = 1,000 bytes)"),
                    ("binary", "Binary (1 KiB = 1,024 bytes)"),
                    ("plasma", words::on_linux("As Plasma", "Usual")),
                ],
                prefs.size_units.token(),
                cx,
            ),
            confirm_trash: cx.new(|_| {
                Switch::controlled(words::bin("Moving to the Trash"), prefs.confirm_trash)
            }),
            confirm_cloud_trash: cx.new(|_| {
                Switch::controlled(
                    words::bin("Moving cloud items to the Trash"),
                    prefs.confirm_cloud_trash,
                )
            }),
            confirm_delete: cx
                .new(|_| Switch::controlled("Deleting permanently", prefs.confirm_delete)),
            confirm_empty_trash: cx.new(|_| {
                Switch::controlled(words::bin("Emptying the Trash"), prefs.confirm_empty_trash)
            }),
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
            switch(&self.match_contents, cx, |p, on| p.match_contents = on),
            switch(&self.cloud_section, cx, |p, on| p.cloud_section = on),
            switch(&self.airdrop, cx, |p, on| p.airdrop = on),
            switch(&self.menu_bar_item, cx, |p, on| p.menu_bar_item = on),
            switch(&self.search_for, cx, |p, on| p.search_for = on),
            switch(&self.flash_verify, cx, |p, on| p.flash_verify = on),
            switch(&self.flash_eject, cx, |p, on| p.flash_eject = on),
            switch(&self.flash_check_sums, cx, |p, on| p.flash_check_sums = on),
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
            switch(&self.record_recent, cx, |p, on| p.record_recent = on),
            switch(&self.recent_by_activity, cx, |p, on| {
                p.recent_by_activity = on
            }),
            switch(&self.search_contents, cx, |p, on| p.search_contents = on),
            switch(&self.search_archives, cx, |p, on| p.search_archives = on),
            select(&self.search_in, cx, |p, v| {
                word(&mut p.search_in, xx_core::config::SearchIn::from_token(v))
            }),
            select(&self.search_hidden, cx, |p, v| {
                word(
                    &mut p.search_hidden,
                    xx_core::config::SearchHidden::from_token(v),
                )
            }),
            // Saved a moment after typing stops.
            cx.subscribe(&self.search_exclude, {
                let pending = self.search_exclude_apply.clone();
                move |_, field, _: &mkit::text_field::InputChanged, cx| {
                    let globs = split_patterns(field.read(cx).text());
                    let done = pending.clone();
                    *pending.borrow_mut() = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(600))
                            .await;
                        this.update(cx, |this, cx| {
                            this.pick_general(|p| p.search_exclude = globs, cx);
                        })
                        .ok();
                        done.borrow_mut().take();
                    }));
                }
            }),
            select(&self.date_format, cx, |p, v| {
                word(
                    &mut p.date_format,
                    xx_core::config::DatePattern::from_token(v),
                )
            }),
            select(&self.clock, cx, |p, v| {
                word(&mut p.clock, xx_core::config::Clock::from_token(v))
            }),
            switch(&self.usage_bars, cx, |p, on| p.usage_bars = on),
            switch(&self.title_full_path, cx, |p, on| p.title_full_path = on),
            switch(&self.location_editable, cx, |p, on| {
                p.location_editable = on
            }),
            switch(&self.system_mounts, cx, |p, on| p.system_mounts = on),
            switch(&self.empty_drives, cx, |p, on| p.empty_drives = on),
            switch(&self.companion_files, cx, |p, on| p.companion_files = on),
            switch(&self.play_media, cx, |p, on| p.play_media = on),
            switch(&self.system_quick_look, cx, |p, on| {
                p.system_quick_look = on
            }),
            switch(&self.keep_pairs, cx, |p, on| p.keep_pairs = on),
            switch(&self.git_status, cx, |p, on| p.git_status = on),
            switch(&self.expandable_folders, cx, |p, on| {
                p.expandable_folders = on
            }),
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
            select(&self.status_bar, cx, |p, v| {
                word(&mut p.status_bar, StatusBar::from_token(v))
            }),
            switch(&self.status_zoom, cx, |p, on| p.status_zoom = on),
            switch(&self.status_free_space, cx, |p, on| {
                p.status_free_space = on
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
            select(&self.new_mode, cx, |p, v| {
                p.default_mode = xx_core::ViewMode::from_token(v);
            }),
            select(&self.new_icon_size, cx, |p, v| {
                word(&mut p.default_icon_zoom, v.parse().ok())
            }),
            select(&self.icon_lines, cx, |p, v| {
                word(&mut p.icon_label_lines, v.parse().ok())
            }),
            select(&self.icon_spacing, cx, |p, v| {
                word(
                    &mut p.icon_spacing,
                    xx_core::config::IconSpacing::from_token(v),
                )
            }),
            select(&self.new_list_size, cx, |p, v| {
                word(&mut p.default_list_zoom, v.parse().ok())
            }),
            select(&self.rename, cx, |p, v| {
                word(&mut p.rename, xx_core::config::RenameStyle::from_token(v))
            }),
            select(&self.drop, cx, |p, v| {
                word(&mut p.drop, xx_core::config::DropAction::from_token(v))
            }),
            select(&self.spring_loading, cx, |p, v| {
                word(
                    &mut p.spring_loading,
                    xx_core::config::SpringLoading::from_token(v),
                )
            }),
            select(&self.select_toggles, cx, |p, v| {
                word(
                    &mut p.select_toggles,
                    xx_core::config::SelectToggles::from_token(v),
                )
            }),
            select(&self.permissions, cx, |p, v| {
                word(
                    &mut p.permissions,
                    xx_core::config::PermissionStyle::from_token(v),
                )
            }),
            select(&self.new_window_size, cx, |p, v| {
                word(
                    &mut p.new_window_size,
                    xx_core::config::NewWindowSize::from_token(v),
                )
            }),
            select(&self.rename_select, cx, |p, v| {
                word(
                    &mut p.rename_select,
                    xx_core::config::RenameSelect::from_token(v),
                )
            }),
            select(&self.folder_size, cx, |p, v| {
                word(
                    &mut p.folder_size,
                    xx_core::config::FolderSize::from_token(v),
                )
            }),
            select(&self.size_units, cx, |p, v| {
                word(&mut p.size_units, xx_core::config::SizeUnits::from_token(v))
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
                        let path = if std::path::Path::new(&typed).is_absolute() {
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
                    if std::path::Path::new(&typed).is_absolute() {
                        this.pick_general(|p| p.startup = Startup::Folder(typed.into()), cx);
                    }
                },
            ),
        ]
        .into_iter()
        // S19: the pane keeps its own order, whatever order they're ticked in.
        .chain(
            self.preview_fields
                .iter()
                .map(|(field, checkbox)| {
                    let field = *field;
                    cx.subscribe(
                        checkbox,
                        move |this, checkbox, ev: &mkit::checkbox::ChangeRequested, cx| {
                            let on = ev.0;
                            this.pick_general(
                                |p| {
                                    let shown: Vec<_> = xx_core::config::PreviewField::ALL
                                        .into_iter()
                                        .filter(|f| {
                                            if *f == field {
                                                on
                                            } else {
                                                p.preview_fields.contains(f)
                                            }
                                        })
                                        .collect();
                                    p.preview_fields = shown;
                                },
                                cx,
                            );
                            checkbox.update(cx, |checkbox, cx| checkbox.set_checked(on, cx));
                        },
                    )
                })
                .collect::<Vec<_>>(),
        )
        // S17: a column ticked goes last; one unticked goes.
        .chain(self.columns.iter().map(|(column, checkbox)| {
            let column = *column;
            cx.subscribe(
                checkbox,
                move |this, checkbox, ev: &mkit::checkbox::ChangeRequested, cx| {
                    let on = ev.0;
                    this.pick_general(
                        |p| {
                            p.default_columns.retain(|c| *c != column);
                            if on {
                                p.default_columns.push(column);
                            }
                        },
                        cx,
                    );
                    checkbox.update(cx, |checkbox, cx| checkbox.set_checked(on, cx));
                },
            )
        }))
        .collect()
    }

    /// Show what `config.toml` says after a hand edit.
    fn show(&self, prefs: &GeneralPrefs, cx: &mut Context<SettingsPane>) {
        let date_format = prefs.date_format.token();
        // Not while it is being typed in.
        let typed = split_patterns(self.search_exclude.read(cx).text());
        if typed != prefs.search_exclude && self.search_exclude_apply.borrow().is_none() {
            let text = prefs.search_exclude.join(", ");
            self.search_exclude
                .update(cx, |field, cx| field.set_value(&text, cx));
        }
        for (select, token) in [
            (&self.search_in, prefs.search_in.token()),
            (&self.search_hidden, prefs.search_hidden.token()),
            (&self.date_format, date_format.as_str()),
            (&self.clock, prefs.clock.token()),
            (&self.startup, startup_id(&prefs.startup)),
            (&self.typing, prefs.typing.token()),
            (&self.rename, prefs.rename.token()),
            (&self.new_mode, new_mode_token(prefs)),
            (&self.new_icon_size, level_token(prefs.default_icon_zoom)),
            (&self.new_list_size, level_token(prefs.default_list_zoom)),
            (&self.icon_lines, level_token(prefs.icon_label_lines)),
            (&self.icon_spacing, prefs.icon_spacing.token()),
            (&self.rename_select, prefs.rename_select.token()),
            (&self.drop, prefs.drop.token()),
            (&self.spring_loading, prefs.spring_loading.token()),
            (&self.select_toggles, prefs.select_toggles.token()),
            (&self.permissions, prefs.permissions.token()),
            (&self.new_window_size, prefs.new_window_size.token()),
            (&self.search_index, prefs.search_index.token()),
            (&self.external_open, prefs.external_open.token()),
            (&self.tab_bar, prefs.tab_bar.token()),
            (&self.status_bar, prefs.status_bar.token()),
            (&self.middle_click, prefs.middle_click.token()),
            (&self.split_close, prefs.split_close.token()),
            (&self.run_executables, run_executables_token(prefs)),
            (&self.extensions, prefs.extensions.token()),
            (&self.folder_size, prefs.folder_size.token()),
            (&self.size_units, prefs.size_units.token()),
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
            (&self.match_contents, prefs.match_contents),
            (&self.cloud_section, prefs.cloud_section),
            (&self.airdrop, prefs.airdrop),
            (&self.menu_bar_item, prefs.menu_bar_item),
            (&self.search_for, prefs.search_for),
            (&self.flash_verify, prefs.flash_verify),
            (&self.flash_eject, prefs.flash_eject),
            (&self.flash_check_sums, prefs.flash_check_sums),
            (&self.locations_computer, prefs.locations_computer),
            (&self.locations_disks, prefs.locations_disks),
            (&self.locations_external, prefs.locations_external),
            (&self.locations_images, prefs.locations_images),
            (&self.locations_servers, prefs.locations_servers),
            (&self.zfs_datasets, prefs.zfs_datasets),
            (&self.usage_bars, prefs.usage_bars),
            (&self.record_recent, prefs.record_recent),
            (&self.recent_by_activity, prefs.recent_by_activity),
            (&self.search_contents, prefs.search_contents),
            (&self.search_archives, prefs.search_archives),
            (&self.title_full_path, prefs.title_full_path),
            (&self.location_editable, prefs.location_editable),
            (&self.system_mounts, prefs.system_mounts),
            (&self.empty_drives, prefs.empty_drives),
            (&self.companion_files, prefs.companion_files),
            (&self.system_quick_look, prefs.system_quick_look),
            (&self.play_media, prefs.play_media),
            (&self.keep_pairs, prefs.keep_pairs),
            (&self.git_status, prefs.git_status),
            (&self.expandable_folders, prefs.expandable_folders),
            (&self.status_zoom, prefs.status_zoom),
            (&self.status_free_space, prefs.status_free_space),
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
        for (field, checkbox) in &self.preview_fields {
            let on = prefs.preview_fields.contains(field);
            checkbox.update(cx, |checkbox, cx| {
                if checkbox.is_checked() != on {
                    checkbox.set_checked(on, cx);
                }
            });
        }
        for (column, checkbox) in &self.columns {
            let on = prefs.default_columns.contains(column);
            checkbox.update(cx, |checkbox, cx| {
                if checkbox.is_checked() != on {
                    checkbox.set_checked(on, cx);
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
    kind_badge: Entity<Switch>,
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
            kind_badge: cx.new(|_| Switch::controlled("Kind on thumbnails", prefs.kind_badge)),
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
            switch(&self.kind_badge, cx, |p, on| p.kind_badge = on),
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
            (&self.kind_badge, prefs.kind_badge),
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

/// The `[downloads]` controls (DL-03.8).
struct DownloadControls {
    streams: Entity<Select>,
    at_once: Entity<Select>,
    per_server: Entity<Select>,
    speed: Entity<Select>,
    clear: Entity<Select>,
    button: Entity<Switch>,
    headers: Entity<crate::downloads::headers::HeaderList>,
}

/// The numbers a select offers, with the one in `config.toml` if it is another.
fn counts(usual: &[u32], now: u32) -> Vec<OptionItem> {
    let mut all = usual.to_vec();
    if !all.contains(&now) {
        all.push(now);
        all.sort_unstable();
    }
    all.into_iter()
        .map(|n| OptionItem::new(n.to_string(), n.to_string()))
        .collect()
}

/// The speeds the limit's select offers, in KB per second.
const SPEEDS: [u32; 8] = [0, 500, 1000, 2000, 5000, 10_000, 25_000, 50_000];

fn speeds(now: u32) -> Vec<OptionItem> {
    let mut all = SPEEDS.to_vec();
    if !all.contains(&now) {
        all.push(now);
        all.sort_unstable();
    }
    all.into_iter()
        .map(|kb| OptionItem::new(kb.to_string(), speed_text(kb)))
        .collect()
}

fn speed_text(kb: u32) -> String {
    match kb {
        0 => "No limit".into(),
        kb if kb % 1000 == 0 => format!("{} MB/s", kb / 1000),
        kb if kb > 1000 => format!("{} MB/s", f64::from(kb) / 1000.),
        kb => format!("{kb} KB/s"),
    }
}

impl DownloadControls {
    fn new(prefs: &DownloadPrefs, cx: &mut Context<SettingsPane>) -> Self {
        let count =
            |label: &'static str, usual: &[u32], now: u32, cx: &mut Context<SettingsPane>| {
                let options = counts(usual, now);
                cx.new(|_| Select::new(label, options, Some(now.to_string())))
            };
        Self {
            streams: count("Streams", &[1, 2, 4, 8, 16], prefs.streams, cx),
            at_once: count("At once", &[1, 2, 3, 4, 6, 8, 16], prefs.at_once, cx),
            per_server: count("Per server", &[2, 4, 8, 16, 32], prefs.per_server, cx),
            speed: cx.new(|_| {
                Select::new(
                    "Speed limit",
                    speeds(prefs.speed_limit),
                    Some(prefs.speed_limit.to_string()),
                )
            }),
            clear: cx.new(|_| {
                Select::new(
                    "Finished downloads",
                    vec![
                        OptionItem::new("never", "Stay until cleared"),
                        OptionItem::new("quit", "Clear on quit"),
                        OptionItem::new("day", "Clear after a day"),
                    ],
                    Some(prefs.clear_finished.token().to_owned()),
                )
            }),
            button: cx
                .new(|_| Switch::controlled("Show the Downloads button", prefs.toolbar_button)),
            headers: cx.new(crate::downloads::headers::HeaderList::new),
        }
    }

    fn subscriptions(&self, cx: &mut Context<SettingsPane>) -> Vec<Subscription> {
        let select = |entity: &Entity<Select>,
                      cx: &mut Context<SettingsPane>,
                      set: fn(&mut DownloadPrefs, &str)| {
            cx.subscribe(entity, move |this, _, ev: &SelectChanged, cx| {
                if let Some(value) = ev.0.clone() {
                    this.pick_downloads(|p| set(p, &value), cx);
                }
            })
        };
        vec![
            select(&self.streams, cx, |p, v| {
                p.streams = v.parse().unwrap_or(p.streams)
            }),
            select(&self.at_once, cx, |p, v| {
                p.at_once = v.parse().unwrap_or(p.at_once)
            }),
            select(&self.per_server, cx, |p, v| {
                p.per_server = v.parse().unwrap_or(p.per_server)
            }),
            select(&self.speed, cx, |p, v| {
                p.speed_limit = v.parse().unwrap_or(p.speed_limit)
            }),
            select(&self.clear, cx, |p, v| {
                p.clear_finished = ClearFinished::from_token(v).unwrap_or(p.clear_finished)
            }),
            cx.subscribe(
                &self.button,
                |this, switch, ev: &mkit::switch::ChangeRequested, cx| {
                    let on = ev.0;
                    this.pick_downloads(|p| p.toolbar_button = on, cx);
                    switch.update(cx, |switch, cx| {
                        switch.set_checked(on);
                        cx.notify();
                    });
                },
            ),
        ]
    }

    /// Show what `config.toml` says after a hand edit.
    fn show(&self, prefs: &DownloadPrefs, cx: &mut Context<SettingsPane>) {
        for (select, value) in [
            (&self.streams, prefs.streams.to_string()),
            (&self.at_once, prefs.at_once.to_string()),
            (&self.per_server, prefs.per_server.to_string()),
            (&self.speed, prefs.speed_limit.to_string()),
            (&self.clear, prefs.clear_finished.token().to_owned()),
        ] {
            select.update(cx, |select, cx| {
                if select.value() != Some(value.as_str()) {
                    select.set_value(Some(value), cx);
                }
            });
        }
        self.button.update(cx, |switch, cx| {
            if switch.is_checked() != prefs.toolbar_button {
                switch.set_checked(prefs.toolbar_button);
                cx.notify();
            }
        });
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
                    .with_placeholder(words::on_windows(
                        r"node_modules, C:\Windows",
                        "node_modules, /proc",
                    ));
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
/// A setting's row, as the search sees it (S29): its label and its description, with the words
/// in [`KEYWORDS`] for its label.
struct Row {
    label: String,
    control: gpui::AnyElement,
    description: Option<String>,
    /// What the search also finds the row by: the labels of the choices in it.
    also: String,
}

impl Row {
    fn new(label: impl Into<String>, control: impl IntoElement) -> Self {
        Self {
            label: label.into(),
            control: control.into_any_element(),
            description: None,
            also: String::new(),
        }
    }

    fn also(mut self, words: impl Into<String>) -> Self {
        self.also = words.into();
        self
    }

    fn description(mut self, text: impl Into<String>) -> Self {
        self.description = Some(text.into());
        self
    }
}

/// How many of each section's rows the search found, by `Section as usize`.
type Found = Rc<RefCell<[usize; Section::ALL.len()]>>;

/// One section's form. While searching it keeps only the rows that match, and counts them.
#[derive(IntoElement)]
struct Form {
    layout: FormLayout,
    rows: Vec<Row>,
    section: Section,
    words: Rc<[String]>,
    found: Found,
}

impl Form {
    /// A row that only some systems have.
    fn row_if(self, there: bool, row: Row) -> Self {
        if there { self.row(row) } else { self }
    }

    fn row(mut self, row: Row) -> Self {
        let haystack = [
            self.section.label(),
            &row.label,
            row.description.as_deref().unwrap_or(""),
            keywords(&row.label),
            &row.also,
        ];
        if !found(&self.words, &haystack) {
            return self;
        }
        self.found.borrow_mut()[self.section as usize] += 1;
        self.rows.push(row);
        self
    }
}

impl RenderOnce for Form {
    fn render(self, _: &mut Window, cx: &mut gpui::App) -> impl IntoElement {
        let t = *cx.global::<mkit::core::theme::Theme>();
        self.rows.into_iter().fold(self.layout, |layout, row| {
            // FormLayout's own description never wraps, and is cut off at the pane's edge. This
            // one asks for no width, so it can't widen the form, and then fills the column.
            let description = row.description.map(|text| {
                div()
                    .w(px(0.))
                    .min_w_full()
                    .whitespace_normal()
                    .text_size(px(t.typography.caption))
                    .line_height(px(16.))
                    .text_color(t.colors.text_muted)
                    .child(text)
            });
            let control = div()
                .flex()
                .flex_col()
                .gap(px(t.spacing.small))
                .child(row.control)
                .children(description);
            layout.row(FormRow::new(row.label, control))
        })
    }
}

/// Whether every word typed is in one of the row's texts. Case doesn't matter, and plain quotes
/// and dashes typed match the typographic ones the labels use.
fn found(words: &[String], texts: &[&str]) -> bool {
    let texts: Vec<String> = texts.iter().map(|t| fold(t)).collect();
    words
        .iter()
        .all(|w| texts.iter().any(|t| t.contains(w.as_str())))
}

/// Lower case, without the quotes and dashes that labels write typographically.
fn fold(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            '\u{2013}' | '\u{2014}' => '-',
            c => c,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

/// Words a row is also found by, which its label and description don't use: other apps' names
/// for the setting, and what it's about. By label, as a label can show in two places.
const KEYWORDS: &[(&str, &str)] = &[
    ("Theme", "dark light mode appearance colour scheme"),
    ("Icons", "icon theme symbols"),
    ("Badges", "emblems tags overlay"),
    ("Corners", "rounded radius"),
    (
        "Density",
        "compact comfortable spacing dense rows padding tight",
    ),
    ("Background", "tint window colour"),
    ("Font", "typeface family text interface ui"),
    (
        "Monospace font",
        "typeface family fixed width code terminal",
    ),
    ("Accent colour", "color highlight selection"),
    ("Scale", "zoom size bigger smaller interface ui text font"),
    ("Open items", "single click double click activate launch"),
    ("Tooltips", "hover popup info"),
    ("Tips", "hints help"),
    ("Typing", "type ahead find as you type filter keyboard"),
    (
        "Rename",
        "rename name inline in place dialog select extension stem f2",
    ),
    (
        "Search with",
        "index baloo spotlight windows plocate locate find",
    ),
    ("Programs", "executable run script binary launch"),
    (
        "Start with",
        "startup launch open home restore session last",
    ),
    ("Other apps", "open folder default file manager"),
    (
        "Status bar",
        "statusbar footer free space zoom slider selection",
    ),
    ("Devices", "plugged usb stick card camera autoplay import"),
    #[cfg(target_os = "macos")]
    (
        "Flash",
        "write iso image usb stick sd card verify eject checksum sha256 disk imager burn",
    ),
    ("Tab bar", "tabs"),
    #[cfg(target_os = "macos")]
    (
        "Menu bar",
        "status item icon jobs progress free space recent folders",
    ),
    (
        "Terminal application",
        "console shell konsole terminal command line",
    ),
    ("Middle click", "new tab wheel button"),
    ("Split view", "dual pane two panes side by side"),
    (
        "Ask before",
        "confirm confirmation dialog warn trash delete empty close tabs",
    ),
    ("Thumbnails", "previews images pictures photos video"),
    ("Quick Look", "space preview"),
    ("Up to", "size limit large files"),
    ("Network", "shares remote smb nfs sftp"),
    ("Kinds", "file types pdf video images"),
    (
        "Cache",
        "thumbnail cache clear delete size disk space cleanup thumbnails",
    ),
    (
        "Preview pane",
        "preview pane inspector information panel details rows fields metadata f11 width",
    ),
    (
        "Media",
        "preview pane play audio video music sound playback inline",
    ),
    ("Dates", "time format modified clock 24-hour"),
    ("Names", "file names truncate wrap"),
    ("Folders", "directories first sort"),
    ("Extensions", "file extension suffix type"),
    ("Folder sizes", "item count size column"),
    (
        "Size units",
        "bytes kb kib mb mib gb gib decimal binary plasma",
    ),
    (
        "Folder views",
        "per folder global view remember forget reset display style",
    ),
    (
        "Icon names",
        "icon label name lines wrap long names truncate",
    ),
    ("Icon spacing", "icon grid gap distance close wide apart"),
    (
        "New folders",
        "default view mode new folder icons list columns gallery zoom icon size folder type \
         optimise pictures music videos photos match contents",
    ),
    (
        "Sidebar",
        "places side bar usage bars system mounts empty drives card reader zfs",
    ),
    ("Locations", "places drives devices"),
    ("USB drives and shares", "removable network mount eject"),
    ("Photo pairs", "raw jpeg heic live photos"),
    ("Git", "version control repository vcs badges"),
    ("Hidden items", "dotfiles dot files show hidden"),
    ("Dot-folders", "dotfiles hidden"),
    (".hidden", "hidden list file"),
    ("System files", "hidden protected"),
    ("Sort", "order natural numbers"),
    ("Also hide", "patterns filter ignore"),
    ("Double-click", "archive open zip"),
    ("Extract Here", "unzip unpack archive"),
    ("Console", "output log extract"),
    ("Damaged", "corrupt broken archive"),
    ("7-Zip, unrar", "external tools rar 7z"),
    ("Zip names", "encoding codepage characters"),
    ("Sizes", "disk usage space"),
    ("Colours", "colors map kinds"),
    ("Map", "treemap"),
    ("Scans", "disk usage cache"),
    (
        "Streams",
        "download connections segments split aria2 parallel speed",
    ),
    (
        "At once",
        "downloads parallel simultaneous queue concurrent",
    ),
    ("Per server", "downloads connections host limit site"),
    ("Speed limit", "downloads bandwidth throttle slow rate cap"),
    ("Save to", "download folder destination location links"),
    ("Finished downloads", "clear list remove history day quit"),
    ("Toolbar", "downloads button hide show"),
    (
        "Sign-in headers",
        "downloads authorization token password site http keychain keyring",
    ),
    ("Settings file", "config.toml edit text editor open"),
    (
        "Problem report",
        "diagnostics bug log warnings crash version save",
    ),
    ("Reset", "defaults restore factory backup"),
    (
        pick("Trash limits", ""),
        "ktrashrc days old size percent delete automatically",
    ),
    (
        pick("Default file manager", ""),
        "open folders other apps show in folder mimeapps",
    ),
    #[cfg(windows)]
    (
        "Folders from other apps",
        "default file manager explorer open show",
    ),
    (pick("Dolphin", ""), "import kde dolphinrc migrate settings"),
];

fn keywords(label: &str) -> &'static str {
    KEYWORDS
        .iter()
        .find(|(l, _)| *l == label)
        .map_or("", |(_, words)| words)
}

/// What was typed in the search, as words to find.
fn search_words(query: &str) -> Rc<[String]> {
    query.split_whitespace().map(fold).collect()
}

/// `path` for reading, with the home folder as `~`.
fn tilde(path: &std::path::Path) -> String {
    match path.strip_prefix(xx_core::paths::home()) {
        // Put together again, for Windows' own separators.
        Ok(rest) => {
            let rest: std::path::PathBuf = rest.components().collect();
            format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display())
        }
        Err(_) => path.display().to_string(),
    }
}

/// The diagnostics report's text (S41).
fn report_text(config: Option<&std::path::Path>, theme: String) -> String {
    let logs = xx_core::logs::folder();
    let about = [
        ("Version", format!("{} ({})", crate::VERSION, crate::COMMIT)),
        (
            "System",
            format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        ),
        ("Theme", theme),
        (
            "Crash reports kept",
            xx_core::logs::crash_reports(&logs).to_string(),
        ),
        (
            "Made",
            jiff::Zoned::now()
                .strftime("%Y-%m-%d %H:%M %:z")
                .to_string(),
        ),
    ];
    let config = config.and_then(|file| std::fs::read_to_string(file).ok());
    xx_core::diagnostics::report(
        &about,
        &config.unwrap_or_default(),
        &xx_core::logs::read_all(&logs),
        &xx_core::paths::home(),
    )
}

/// The font pickers' option for the theme's own family.
const THEME_FONT: &str = "theme";

/// A font picker (S30): the theme's own family, then the installed ones.
fn font_picker(
    label: &str,
    installed: &[String],
    current: Option<&str>,
    cx: &mut Context<SettingsPane>,
) -> Entity<Combobox> {
    let options = font_options(installed, current);
    let value = current.unwrap_or(THEME_FONT).to_owned();
    cx.new(|_| Combobox::new(label, options, Some(value)))
}

/// The theme's own family, then each installed family once, in alphabetical order, leaving out
/// the platform's hidden ones (names starting with a dot). A family in the settings that isn't
/// installed is offered too, so the picker shows what the file says.
fn font_options(installed: &[String], current: Option<&str>) -> Vec<FontItem> {
    let mut names: Vec<&str> = installed
        .iter()
        .map(|n| n.as_str())
        .filter(|n| !n.is_empty() && !n.starts_with('.'))
        .collect();
    names.sort_by_cached_key(|n| (n.to_lowercase(), *n));
    names.dedup();
    let mut options = vec![FontItem::new(THEME_FONT, THEME_FONT_LABEL)];
    if let Some(current) = current.filter(|c| !names.contains(c)) {
        options.push(FontItem::new(current, format!("{current} (not installed)")));
    }
    options.extend(names.into_iter().map(|n| FontItem::new(n, n)));
    options
}

/// The theme's own family in the font pickers.
const THEME_FONT_LABEL: &str = "Theme\u{2019}s own";

/// Typing into a font picker that shows a family's name replaces the name rather than adding to
/// its end: mkit's combobox keeps the label in the field and has no select-all.
fn type_over_label(picker: &Entity<Combobox>, query: &str, cx: &mut gpui::App) {
    let value = picker.read(cx).value().map(str::to_owned);
    if let Some(typed) = typed_over(query, value.as_deref()) {
        picker.update(cx, |picker, cx| picker.set_query(typed, cx));
    }
}

/// What was typed after the label of `value` (a font picker's option id), if `query` is that
/// label with something typed after it.
fn typed_over(query: &str, value: Option<&str>) -> Option<String> {
    let value = value?;
    let shown = if value == THEME_FONT {
        THEME_FONT_LABEL.to_owned()
    } else {
        value.to_owned()
    };
    [format!("{value} (not installed)"), shown]
        .into_iter()
        .find(|label| query.len() > label.len() && query.starts_with(label.as_str()))
        .map(|label| query[label.len()..].to_owned())
}

/// The words the Keyboard section is found by: it's one editor, not a form of rows.
const KEYBOARD_WORDS: [&str; 2] = ["Keyboard", "shortcuts keys bindings hotkeys accelerators"];

pub struct Close;
impl EventEmitter<Close> for SettingsPane {}

/// S15: the folders' own views that "Forget All Folders' Views…" took away, for its Undo, until
/// xxplorer quits.
#[derive(Default)]
struct ForgottenViews(xx_core::view::Forgotten);
impl gpui::Global for ForgottenViews {}

pub struct SettingsPane {
    section: Section,
    /// The search over the sidebar (S29), and the words typed in it.
    search: Entity<SearchField>,
    words: Rc<[String]>,
    found: Found,
    /// The sidebar, which the arrow keys move through.
    nav_focus: FocusHandle,
    theme: Entity<Select>,
    icons: Entity<Select>,
    badges: Entity<Select>,
    corners: Entity<Select>,
    /// Comfortable or compact (S31).
    density: Entity<Select>,
    /// The interface and monospace font families (S30).
    font: Entity<Combobox>,
    mono_font: Entity<Combobox>,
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
    downloads: DownloadControls,
    general: GeneralControls,
    /// What the context menu shows (S34).
    menu: MenuControls,
    terminal: Entity<Select>,
    previews: PreviewControls,
    keyboard: Entity<crate::keymap_editor::KeymapEditor>,
    /// Saving `config.toml` failed; shown under the control.
    save_error: Option<String>,
    /// What the last reset did (S40), shown under the section.
    reset_note: Option<String>,
    /// What became of saving a diagnostics report (S41).
    report_note: Option<String>,
    /// "Reset All Settings…" was clicked and waits for its confirmation.
    confirm_reset_all: bool,
    /// S15: one view for all folders, as the View menu's "Use these settings for all folders".
    one_view: Entity<Switch>,
    /// "Forget All Folders' Views…" was clicked and waits for its confirmation.
    confirm_forget_views: bool,
    /// The shared thumbnail cache's size, and clearing it (S27).
    thumb_cache: ThumbCache,
    /// "Clear Thumbnails…" was clicked and waits for its confirmation.
    confirm_clear_thumbs: bool,
    /// What the last import from Dolphin did, or why it failed (S39); None while it runs too.
    #[cfg(target_os = "linux")]
    dolphin: Option<Result<xx_desktop::dolphin::Report, String>>,
    #[cfg(target_os = "linux")]
    importing: bool,
    /// Dolphin's Trash limits as they were when the pane opened (S9).
    #[cfg(target_os = "linux")]
    trash_limits: Vec<String>,
    #[cfg(target_os = "linux")]
    default_app: Entity<crate::default_app::DefaultApp>,
    #[cfg(windows)]
    folder_opener: Entity<crate::folder_opener::FolderOpener>,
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
        let installed = cx.text_system().all_font_names();
        let config = crate::settings::get(cx).config.clone();
        let font = font_picker("Font", &installed, config.font.as_deref(), cx);
        let mono_font = font_picker(
            "Monospace font",
            &installed,
            config.mono_font.as_deref(),
            cx,
        );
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
        let current = crate::settings::density(cx);
        let density = cx.new(|_| {
            Select::new(
                "Density",
                xx_core::config::Density::ALL
                    .iter()
                    .map(|d| OptionItem::new(d.token(), d.label()))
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
                words::on_linux(
                    "Follow Plasma's font size",
                    words::on_windows("Follow Windows' text size", "Use the usual size"),
                ),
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
        let downloads = DownloadControls::new(&crate::settings::downloads(cx), cx);
        subs.extend(downloads.subscriptions(cx));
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
        let menu = MenuControls::new(&crate::settings::general(cx), cx);
        subs.extend(menu.subscriptions(cx));
        let global = cx
            .try_global::<crate::Views>()
            .is_some_and(|v| v.0.is_global());
        let one_view = cx.new(|_| Switch::controlled("One view for all folders", global));
        subs.extend([
            cx.subscribe(&one_view, |_, _, ev: &mkit::switch::ChangeRequested, cx| {
                let on = ev.0;
                if cx.has_global::<crate::Views>() {
                    cx.update_global::<crate::Views, _>(|v, _| {
                        let current = v.0.default.clone();
                        v.0.set_global(on, current);
                        if let Err(e) = v.0.save() {
                            tracing::warn!("saving view properties: {e}");
                        }
                    });
                }
            }),
            // The View menu switches it too.
            cx.observe_global::<crate::Views>(|this, cx| {
                let on = cx.global::<crate::Views>().0.is_global();
                this.one_view.update(cx, |switch, cx| {
                    switch.set_checked(on);
                    cx.notify();
                });
                cx.notify();
            }),
        ]);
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
            cx.subscribe(&font, |this, _, ev: &OptionSelected, cx| {
                this.pick_font(false, &ev.0, cx);
            }),
            cx.subscribe(&mono_font, |this, _, ev: &OptionSelected, cx| {
                this.pick_font(true, &ev.0, cx);
            }),
            cx.subscribe(&font, |_, picker, ev: &InputChanged, cx| {
                type_over_label(&picker, &ev.0, cx);
            }),
            cx.subscribe(&mono_font, |_, picker, ev: &InputChanged, cx| {
                type_over_label(&picker, &ev.0, cx);
            }),
            cx.subscribe(&corners, |this, _, ev: &SelectChanged, cx| {
                if let Some(corners) = ev.0.as_deref().and_then(Corners::from_token)
                    && (crate::settings::corners(cx) != corners || this.save_error.is_some())
                {
                    let task = crate::settings::set_corners(corners, cx);
                    this.saved(task, cx);
                }
            }),
            cx.subscribe(&density, |this, _, ev: &SelectChanged, cx| {
                if let Some(density) =
                    ev.0.as_deref()
                        .and_then(xx_core::config::Density::from_token)
                    && (crate::settings::density(cx) != density || this.save_error.is_some())
                {
                    let task = crate::settings::set_density(density, cx);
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
                    (&this.density, config.density.token()),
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
                for (picker, family) in [
                    (&this.font, &config.font),
                    (&this.mono_font, &config.mono_font),
                ] {
                    let id = family.as_deref().unwrap_or(THEME_FONT);
                    picker.update(cx, |picker, cx| {
                        if picker.value() != Some(id) {
                            picker.set_value(Some(id.into()), cx);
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
                this.downloads.show(&config.downloads, cx);
                this.general.show(&config.general, cx);
                this.menu.show(&config.general, cx);
                this.previews.show(&config.previews, cx);
            }),
        ]);
        let search = cx.new(|_| SearchField::new("Search settings").placeholder("Search"));
        subs.push(
            cx.subscribe(&search, |this: &mut Self, _, ev: &SearchChanged, cx| {
                this.words = search_words(&ev.query);
                cx.notify();
            }),
        );
        Self {
            section,
            search,
            words: Rc::from([]),
            found: Rc::default(),
            nav_focus: cx.focus_handle().tab_stop(true),
            theme,
            icons,
            badges,
            corners,
            density,
            font,
            mono_font,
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
            downloads,
            general,
            menu,
            terminal,
            previews,
            keyboard: cx.new(crate::keymap_editor::KeymapEditor::new),
            save_error: None,
            reset_note: None,
            report_note: None,
            confirm_reset_all: false,
            one_view,
            confirm_forget_views: false,
            thumb_cache: ThumbCache::Unmeasured,
            confirm_clear_thumbs: false,
            #[cfg(target_os = "linux")]
            dolphin: None,
            #[cfg(target_os = "linux")]
            importing: false,
            #[cfg(target_os = "linux")]
            trash_limits: crate::trash_limits::lines(),
            #[cfg(target_os = "linux")]
            default_app: cx.new(crate::default_app::DefaultApp::new),
            #[cfg(windows)]
            folder_opener: cx.new(crate::folder_opener::FolderOpener::new),
            _subs: subs,
        }
    }

    /// A font picker, where Enter takes the first family that matches what is typed: mkit's
    /// combobox commits only a row highlighted with the arrow keys, so its Commit is caught on
    /// the way down and sent again after the first row is highlighted.
    fn render_font_picker(&self, mono: bool, cx: &mut Context<Self>) -> Div {
        let picker = if mono { &self.mono_font } else { &self.font };
        let keys = picker.clone();
        div()
            .debug_selector(move || {
                if mono {
                    "settings-mono-font"
                } else {
                    "settings-font"
                }
                .into()
            })
            .capture_action(cx.listener(move |_, _: &Commit, window, cx| {
                let picker = keys.read(cx);
                if picker.is_open() && picker.active_option().is_none() {
                    cx.stop_propagation();
                    window.dispatch_action(Box::new(OpenNext), cx);
                    window.dispatch_action(Box::new(Commit), cx);
                }
            }))
            .child(picker.clone())
    }

    /// Use the font family `id` names (or the theme's own) and save it, unless it is in use.
    fn pick_font(&mut self, mono: bool, id: &str, cx: &mut Context<Self>) {
        let family = (id != THEME_FONT).then(|| id.to_owned());
        let config = &crate::settings::get(cx).config;
        let now = if mono {
            &config.mono_font
        } else {
            &config.font
        };
        if *now != family || self.save_error.is_some() {
            let task = crate::settings::set_font(mono, family, cx);
            self.saved(task, cx);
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

    /// Apply a change to the download settings, unless nothing changed.
    fn pick_downloads(&mut self, change: impl FnOnce(&mut DownloadPrefs), cx: &mut Context<Self>) {
        let mut prefs = crate::settings::downloads(cx);
        change(&mut prefs);
        if crate::settings::downloads(cx) != prefs || self.save_error.is_some() {
            let task = crate::settings::set_downloads(prefs, cx);
            self.saved(task, cx);
        }
    }

    fn choose_download_folder(&mut self, cx: &mut Context<Self>) {
        let pick = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Save here".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = pick.await
                && let Some(folder) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| {
                    this.pick_downloads(|p| p.folder = Some(folder), cx);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn render_downloads(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let row = |selector: &'static str, control: gpui::AnyElement| {
            div().debug_selector(move || selector.into()).child(control)
        };
        let c = &self.downloads;
        let prefs = crate::settings::downloads(cx);
        let own = prefs.folder.is_some();
        let folder = crate::downloads::downloads_folder(&prefs);
        self.form(Section::Downloads)
            .row(
                Row::new(
                    "Streams",
                    row("settings-dl-streams", c.streams.clone().into_any_element()),
                )
                .description("Connections per file. Applies to links added from now on."),
            )
            .row(
                Row::new(
                    "At once",
                    row("settings-dl-at-once", c.at_once.clone().into_any_element()),
                )
                .description("Files that download together. The others wait their turn."),
            )
            .row(
                Row::new(
                    "Per server",
                    row(
                        "settings-dl-per-server",
                        c.per_server.clone().into_any_element(),
                    ),
                )
                .description("The most connections to one server, over all files."),
            )
            .row(
                Row::new(
                    "Speed limit",
                    row("settings-dl-speed", c.speed.clone().into_any_element()),
                )
                .description("For all downloads together. A change applies at once."),
            )
            .row(
                Row::new(
                    "Save to",
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(p.text)
                                .child(tilde(&folder)),
                        )
                        .child(
                            Button::new("Choose…")
                                .id(46)
                                .size(ButtonSize::Small)
                                .variant(Variant::Outline)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.choose_download_folder(cx)),
                                ),
                        )
                        .children(own.then(|| {
                            Button::new("Reset")
                                .id(47)
                                .size(ButtonSize::Small)
                                .variant(Variant::Ghost)
                                .aria_label("Use the Downloads folder")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pick_downloads(|p| p.folder = None, cx);
                                    cx.notify();
                                }))
                        })),
                )
                .description("Used when the folder in view can’t take files."),
            )
            .row(
                Row::new(
                    "Finished downloads",
                    row("settings-dl-clear", c.clear.clone().into_any_element()),
                )
                .description("Only the list is cleared. The files stay."),
            )
            .row(
                Row::new(
                    "Toolbar",
                    row("settings-dl-button", c.button.clone().into_any_element()),
                )
                .description("The panel stays in the menus when the button is hidden."),
            )
            .row(
                Row::new("Sign-in headers", c.headers.clone())
                    .description(crate::downloads::headers::description(cx)),
            )
    }

    fn render_disk_usage(&self) -> impl IntoElement {
        let row = |selector: &'static str, control: gpui::AnyElement| {
            div().debug_selector(move || selector.into()).child(control)
        };
        let stack = |top: gpui::Div, below: gpui::Div| {
            div().flex().flex_col().gap(px(8.)).child(top).child(below)
        };
        let c = &self.disk_usage;
        self.form(Section::DiskUsage)
            .row(Row::new(
                "Sizes",
                row("settings-du-size", c.size.clone().into_any_element()),
            ))
            .row(Row::new(
                "Colours",
                row("settings-du-colours", c.colours.clone().into_any_element()),
            ))
            .row(Row::new(
                "Map",
                stack(
                    row(
                        "settings-du-cushions",
                        c.cushions.clone().into_any_element(),
                    ),
                    row("settings-du-labels", c.labels.clone().into_any_element()),
                ),
            ))
            .row(Row::new(
                "Smallest tile",
                row(
                    "settings-du-min-tile",
                    c.min_tile.clone().into_any_element(),
                ),
            ))
            .row(Row::new(
                "Scans",
                stack(
                    row(
                        "settings-du-one-fs",
                        c.one_filesystem.clone().into_any_element(),
                    ),
                    row("settings-du-cache", c.cache.clone().into_any_element()),
                ),
            ))
            .row(Row::new(
                "Hidden items",
                row("settings-du-hidden", c.hidden.clone().into_any_element()),
            ))
            .row(Row::new(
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
            (Accent::Plasma, Some(_)) => words::on_linux(
                "Follows the accent colour set in Plasma.",
                words::on_windows(
                    "Follows the accent colour in Windows' Settings.",
                    "Follows the accent colour in System Settings.",
                ),
            ),
            (Accent::Plasma, None) => words::on_linux(
                "No Plasma accent found; using the theme's.",
                words::on_windows(
                    "No accent colour found; using the theme's.",
                    "Multicolour in System Settings; using the theme's.",
                ),
            ),
            (Accent::Theme, _) => "The theme's own accent colour.",
            (Accent::Custom(_), _) => words::on_linux(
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
            (Scale::Plasma, Some(_)) if cfg!(windows) => {
                "From the text size in Windows' Settings.".to_owned()
            }
            (Scale::Plasma, Some(points)) => format!(
                "From {} {points} pt font.",
                words::on_linux("Plasma's", "the system's")
            ),
            (Scale::Plasma, None) => {
                let at = words::on_linux(" at Plasma's default font size", ", the usual size");
                format!("{shown:.0} %{at}.")
            }
            (Scale::Percent(_), _) => {
                words::on_linux("Set here; Plasma's font size is ignored.", "Set here.").to_owned()
            }
        };
        // A fixed id: FormLayout's default takes a new one per construction, i.e. per frame,
        // which loses a click on the controls inside when a frame lands between press and
        // release (mkit bug, same class as Tooltip's; see plan §11).
        self.form(Section::Appearance)
            .row(
                Row::new(
                    "Theme",
                    div()
                        .debug_selector(|| "settings-theme".into())
                        .child(self.theme.clone()),
                )
                .description("System follows your desktop's light or dark setting."),
            )
            .row(
                Row::new(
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
                        Some(xx_core::IconStyle::System) => words::on_windows(
                            "Windows' own icons.",
                            pick(
                                "Your desktop's icon theme, like Dolphin.",
                                "The Mac's own icons, like Finder.",
                            ),
                        ),
                        _ => "The design's monochrome line icons.",
                    },
                ),
            )
            .row(
                Row::new(
                    "Badges",
                    div()
                        .debug_selector(|| "settings-badges".into())
                        .child(self.badges.clone()),
                )
                .description("The marks for cloud files and items you can't open."),
            )
            .row(
                Row::new(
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
                Row::new("Font", self.render_font_picker(false, cx))
                .description("The text of every window. Type to find a family."),
            )
            .row(
                Row::new("Monospace font", self.render_font_picker(true, cx))
                .description("Paths, file contents and consoles, and sizes in some themes."),
            )
            .row(
                Row::new(
                    "Background",
                    div()
                        .debug_selector(|| "settings-tint".into())
                        .child(self.tint.clone()),
                )
                .description("Dark themes only: all but black, with a barely noticeable colour, or the theme's own."),
            )
            .row(
                Row::new(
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
                Row::new(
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
            .row(
                Row::new(
                    "Density",
                    div()
                        .debug_selector(|| "settings-density".into())
                        .child(self.density.clone()),
                )
                .description("Compact: shorter rows, tighter icon tiles and sidebar."),
            )
    }

    fn render_behaviour(&self, cx: &Context<Self>) -> impl IntoElement {
        let plasma = if crate::plasma::single_click(cx) {
            "single"
        } else {
            "double"
        };
        let open = match crate::settings::get(cx).config.click {
            Click::Plasma => format!(
                "{} choice: a {plasma} click.",
                words::on_linux("Plasma's", words::on_windows("Explorer's", "Finder's"))
            ),
            Click::Single => "Hover an icon for its select toggle.".to_owned(),
            Click::Double => "A click selects; a double click opens.".to_owned(),
        };
        let general = crate::settings::general(cx);
        self.form(Section::Behaviour)
            .row(
                Row::new(
                    "Open items",
                    div()
                        .debug_selector(|| "settings-click".into())
                        .child(self.click.clone()),
                )
                .description(open),
            )
            .row(
                Row::new(
                    "Check marks",
                    div()
                        .debug_selector(|| "settings-select-toggles".into())
                        .child(self.general.select_toggles.clone()),
                )
                .description("On an item\u{2019}s icon: click one to select or deselect the item."),
            )
            .row(
                Row::new(
                    "Drag and drop",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .debug_selector(|| "settings-drop".into())
                                .child(self.general.drop.clone()),
                        )
                        .child(
                            div()
                                .debug_selector(|| "settings-spring".into())
                                .child(self.general.spring_loading.clone()),
                        ),
                )
                .description(pick(
                    "With no key held; Ctrl copies, Shift moves. Items from other apps are copied. Below: when folders open under a drag.",
                    "With no key held; ⌃ copies, ⇧ moves. Items from other apps are copied. Below: when folders open under a drag.",
                ))
                .also("spring loading"),
            )
            .row(
                Row::new(
                    "Tooltips",
                    div()
                        .debug_selector(|| "settings-tooltips".into())
                        .child(self.tooltips.clone()),
                )
                .description("Preview and details after resting on an item."),
            )
            .row(
                Row::new(
                    "Tips",
                    div()
                        .debug_selector(|| "settings-tips".into())
                        .child(self.tips.clone()),
                )
                .description("A shortcut or feature worth knowing, under an empty folder."),
            )
            .row(
                Row::new(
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
                Row::new(
                    "Rename",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .debug_selector(|| "settings-rename".into())
                                .child(self.general.rename.clone()),
                        )
                        .child(
                            div()
                                .debug_selector(|| "settings-rename-select".into())
                                .child(self.general.rename_select.clone()),
                        ),
                )
                .description("For one item; several get the batch dialog."),
            )
            .row(
                Row::new(
                    "Search with",
                    div()
                        .debug_selector(|| "settings-search-index".into())
                        .child(self.general.search_index.clone()),
                )
                .description(match general.search_index {
                    SearchIndex::Auto if cfg!(target_os = "macos") => {
                        "Spotlight where it indexes the folder; else a live search."
                    }
                    SearchIndex::Auto if cfg!(windows) => {
                        "Windows Search for names where it indexes the folder; else a live search."
                    }
                    SearchIndex::Auto => {
                        "Baloo where it indexes the folder; plocate for searches of home or above."
                    }
                    SearchIndex::Spotlight => {
                        "Spotlight's index wherever it can answer; else a live search."
                    }
                    SearchIndex::Windows => {
                        "Windows Search wherever it can answer, for contents too; else a live search."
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
                Row::new(
                    "Searches",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .debug_selector(|| "settings-search-defaults".into())
                        .child(self.general.search_in.clone())
                        .child(self.general.search_contents.clone())
                        .child(self.general.search_archives.clone())
                        .child(self.general.search_hidden.clone())
                        .child(self.general.search_exclude.clone()),
                )
                .description(
                    "How a new search starts; its Options menu changes them for the pane. \
                     Archives are looked through for names, which takes longer. \
                     Names to pass over are comma-separated, like node_modules or *.o.",
                )
                .also("search scope content archives zip hidden exclude skip ignore"),
            )
            .row(
                Row::new(
                    "Programs",
                    div()
                        .debug_selector(|| "settings-run-executables".into())
                        .child(self.general.run_executables.clone()),
                )
                .description(words::on_windows(
                    "Programs, installers, scripts and shortcuts. On removable drives and \
                     shares, always ask.",
                    "Scripts and binaries marked executable. On drives and shares, always ask.",
                )),
            )
            .row(
                Row::new("Devices", self.render_plugged(cx))
                    .description("Chosen in a drive’s sidebar menu, under When Plugged In."),
            )
            // IMG-I3: the Flash view is on the Mac so far.
            .when(cfg!(target_os = "macos"), |form| {
                form.row(
                    Row::new(
                        "Flash",
                        div()
                            .debug_selector(|| "settings-flash".into())
                            .flex()
                            .flex_col()
                            .gap(px(8.))
                            .child(self.general.flash_verify.clone())
                            .child(self.general.flash_eject.clone())
                            .child(self.general.flash_check_sums.clone()),
                    )
                    .description(
                        "Writing disk images to USB drives. Verifying reads the drive back.",
                    ),
                )
            })
    }

    /// MAC-E8: each device with a choice, and its choices as links; the one in effect in bold.
    fn render_plugged(&self, cx: &Context<Self>) -> gpui::AnyElement {
        use xx_core::plugged::OnPlug;
        let p = palette(cx);
        let devices = crate::plugged::devices(cx);
        if devices.is_empty() {
            return div()
                .debug_selector(|| "settings-devices".into())
                .text_color(p.text_muted)
                .child("None yet")
                .into_any_element();
        }
        div()
            .debug_selector(|| "settings-devices".into())
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(devices.into_iter().enumerate().map(|(i, device)| {
                // Import is for a camera's card, which only the sidebar can tell.
                let choices = (OnPlug::ALL.into_iter())
                    .filter(|on| *on != OnPlug::Import || device.plugged == OnPlug::Import)
                    .map(|on| {
                        let now = on == device.plugged;
                        let (id, name) = (device.id.clone(), device.name.clone());
                        div()
                            .id(gpui::SharedString::from(format!(
                                "plugged-{i}-{}",
                                on.token()
                            )))
                            .debug_selector(move || format!("settings-plugged-{i}-{}", on.token()))
                            .when(now, |d| d.text_color(p.text).font_weight(p.title_weight()))
                            .when(!now, |d| {
                                d.role(Role::Button)
                                    .text_color(p.link)
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                                        crate::plugged::choose(&id, &name, on, cx);
                                    }))
                            })
                            .child(on.label())
                    });
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .min_w(px(140.))
                            .text_color(p.text)
                            .child(device.name.clone()),
                    )
                    .children(choices)
            }))
            .into_any_element()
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
        self.form(Section::General)
            .row(
                Row::new(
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
                Row::new(
                    "Other apps",
                    row(
                        "settings-external-open",
                        g.external_open.clone().into_any_element(),
                    ),
                )
                .description("Where a folder opens when another app or a second xxplorer asks."),
            )
            .row(
                Row::new(
                    "Windows",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(row(
                            "settings-new-window-size",
                            g.new_window_size.clone().into_any_element(),
                        ))
                        .child(row(
                            "settings-title-path",
                            g.title_full_path.clone().into_any_element(),
                        ))
                        .child(row(
                            "settings-location-editable",
                            g.location_editable.clone().into_any_element(),
                        )),
                )
                .description("Windows reopened from last time keep the size they had."),
            )
            .row(self.recent_row(cx))
            .row(Row::new(
                "Tab bar",
                row("settings-tab-bar", g.tab_bar.clone().into_any_element()),
            ))
            .when(cfg!(target_os = "macos"), |form| {
                form.row(
                    Row::new(
                        "Menu bar",
                        row(
                            "settings-menu-bar-item",
                            g.menu_bar_item.clone().into_any_element(),
                        ),
                    )
                    .description(
                        "A folder at the right of the menu bar, with the jobs, free space and \
                         recent folders.",
                    ),
                )
            })
            .row(
                Row::new(
                    "Terminal application",
                    row(
                        "settings-terminal",
                        self.terminal.clone().into_any_element(),
                    ),
                )
                .description("Used by Open Terminal Here."),
            )
            .row(
                Row::new(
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
            .row(Row::new(
                "Split view",
                row(
                    "settings-split-close",
                    g.split_close.clone().into_any_element(),
                ),
            ))
    }

    /// S34: the context menu's items, grouped as the menu shows them, then service menus.
    fn render_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        use crate::menu_choices::Group;
        let p = palette(cx);
        let m = &self.menu;
        let mut form = self.form(Section::ContextMenu);
        for group in Group::ALL {
            let boxes: Vec<_> = (m.items.iter())
                .filter(|(choice, _)| choice.group == group)
                .map(|(_, checkbox)| div().w(px(210.)).child(checkbox.clone()))
                .collect();
            if boxes.is_empty() {
                continue;
            }
            let labels: Vec<&str> = (m.items.iter())
                .filter(|(choice, _)| choice.group == group)
                .map(|(choice, _)| choice.label.as_str())
                .collect();
            let row = Row::new(
                group.label(),
                div()
                    .debug_selector(move || format!("settings-menu-{}", group.label()))
                    .flex()
                    .flex_wrap()
                    .gap_x(px(14.))
                    .gap_y(px(6.))
                    .children(boxes),
            )
            .also(labels.join(" "));
            form = form.row(match group {
                Group::Items => row.description(words::bin(
                    "Open, Cut, Copy, Rename, Move to Trash and Properties are always there.",
                )),
                Group::Space => row,
                Group::Tools => row
                    .description("In both menus, under Tools when there are two or more of them."),
            });
        }
        let services: Vec<gpui::AnyElement> = if m.services.is_empty() {
            vec![
                div()
                    .text_color(p.text_muted)
                    .child("No service menus are installed.")
                    .into_any_element(),
            ]
        } else {
            (m.services.iter())
                .map(|(_, checkbox, _)| div().child(checkbox.clone()).into_any_element())
                .collect()
        };
        form.row(
            Row::new(
                "Delete",
                div()
                    .debug_selector(|| "settings-menu-delete".into())
                    .child(m.show_delete.clone()),
            )
            .description("Shift+Delete deletes permanently either way."),
        )
        // Plasma's, and the Mac's Quick Actions.
        .row_if(
            !cfg!(windows),
            Row::new(
                "Service menus",
                div()
                    .debug_selector(|| "settings-menu-services".into())
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(services),
            )
            .also(
                (m.services.iter())
                    .map(|(action, ..)| action.label.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            )
            .description(words::on_linux(
                "KDE's service menus, Dolphin's too. Those turned off in Dolphin's Configure \
                 \u{25b8} Context Menu stay off here.",
                "Actions installed as service menus.",
            )),
        )
    }

    fn render_confirmations(&self) -> impl IntoElement {
        let row = |selector: &'static str, control: gpui::AnyElement| {
            div().debug_selector(move || selector.into()).child(control)
        };
        let g = &self.general;
        self.form(Section::Confirmations)
            .row(
                Row::new(
                    "Ask before",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(row("settings-confirm-trash", g.confirm_trash.clone().into_any_element()))
                        .when(cfg!(any(target_os = "macos", windows)), |d| {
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
            .when(cfg!(target_os = "linux"), |form| {
                #[cfg(target_os = "linux")]
                let lines = self.trash_limits.clone();
                #[cfg(not(target_os = "linux"))]
                let lines = Vec::<String>::new();
                let none = lines.is_empty();
                form.row(
                    Row::new(
                        pick("Trash limits", ""),
                        div()
                            .debug_selector(|| "settings-trash-limits".into())
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .whitespace_normal()
                            .when(none, |d| d.child("None"))
                            .children(lines),
                    )
                    .description(pick(
                        "Set in Dolphin, under Configure \u{25b8} Trash. xxplorer follows them: it deletes items past a limit for good when it starts and after you trash something. It never makes room by deleting something trashed in the last day.",
                        "",
                    )),
                )
            })
    }

    fn render_previews(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let row = |selector: &'static str, control: gpui::AnyElement| {
            div().debug_selector(move || selector.into()).child(control)
        };
        let c = &self.previews;
        let kinds: Vec<gpui::AnyElement> = c
            .kinds
            .iter()
            .map(|(_, checkbox)| div().w(px(140.)).child(checkbox.clone()).into_any_element())
            .collect();
        self.form(Section::Previews)
            .row(Row::new(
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
                    ))
                    .child(row(
                        "settings-previews-kind-badge",
                        c.kind_badge.clone().into_any_element(),
                    )),
            ))
            .when(cfg!(target_os = "macos"), |form| {
                form.row(
                    Row::new(
                        "Quick Look",
                        div().child(self.general.system_quick_look.clone()),
                    )
                    .description(
                        "Space opens Apple’s panel. Ours zooms further and shows code and tables.",
                    ),
                )
            })
            .row(Row::new(
                "Up to",
                row(
                    "settings-previews-local-limit",
                    c.local_limit.clone().into_any_element(),
                ),
            ))
            .row(
                Row::new(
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
            .row(Row::new(
                "Kinds",
                div()
                    .debug_selector(|| "settings-previews-kinds".into())
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .children(kinds),
            ))
            // S19: the preview pane (F11).
            .row(
                Row::new(
                    "Preview pane",
                    div()
                        .debug_selector(|| "settings-preview-fields".into())
                        .flex()
                        .flex_wrap()
                        .gap_x(px(14.))
                        .gap_y(px(6.))
                        .children(
                            self.general
                                .preview_fields
                                .iter()
                                .map(|(_, checkbox)| div().w(px(120.)).child(checkbox.clone())),
                        ),
                )
                .description("The rows beside the files. Drag its left edge to resize it."),
            )
            // Nothing plays on Windows yet.
            .row_if(
                !cfg!(windows),
                Row::new(
                    "Media",
                    div()
                        .debug_selector(|| "settings-play-media".into())
                        .child(self.general.play_media.clone()),
                )
                .description(if cfg!(target_os = "macos") {
                    "In Quick Look. Off: a still frame and the details."
                } else {
                    "In Quick Look, where GStreamer is installed. Off: a still frame and the details."
                }),
            )
            .row(self.render_thumbnail_cache(cx))
    }

    /// S27: work out, in the background, what the shared thumbnail folders hold.
    fn measure_thumbnails(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.thumb_cache,
            ThumbCache::Measuring | ThumbCache::Clearing
        ) {
            return;
        }
        self.thumb_cache = ThumbCache::Measuring;
        cx.notify();
        // Tests never read the real cache.
        if cfg!(test) {
            return;
        }
        let task =
            cx.background_spawn(async { xx_thumb::cache::usage(&xx_thumb::cache::cache_root()) });
        cx.spawn(async move |this, cx| {
            let usage = task.await;
            this.update(cx, |this, cx| {
                if this.thumb_cache == ThumbCache::Measuring {
                    this.thumb_cache = ThumbCache::Measured(usage);
                    cx.notify();
                }
            })
        })
        .detach();
    }

    /// S27: delete the shared folders' thumbnails, in the background; the views make them
    /// again for what they show.
    fn clear_thumbnails(&mut self, cx: &mut Context<Self>) {
        self.confirm_clear_thumbs = false;
        if self.thumb_cache == ThumbCache::Clearing {
            return;
        }
        self.thumb_cache = ThumbCache::Clearing;
        cx.notify();
        let task =
            cx.background_spawn(async { xx_thumb::cache::clear(&xx_thumb::cache::cache_root()) });
        cx.spawn(async move |this, cx| {
            let cleared = task.await;
            this.update(cx, |this, cx| {
                this.thumb_cache = ThumbCache::Cleared(cleared);
                crate::thumbnails::settings_changed(cx);
                cx.notify();
            })
        })
        .detach();
    }

    fn render_thumbnail_cache(&self, cx: &mut Context<Self>) -> Row {
        let p = palette(cx);
        let this = cx.entity().downgrade();
        let size = |usage: xx_thumb::cache::Usage| {
            let n = usage.files;
            format!(
                "{} in {} thumbnail{}",
                xx_core::format_size(usage.bytes),
                xx_core::format_count(n),
                if n == 1 { "" } else { "s" }
            )
        };
        let line = |text: String| {
            div()
                .debug_selector(|| "settings-thumbnail-cache-size".into())
                .whitespace_normal()
                .child(text)
        };
        let button = |label: &str, id: usize, variant: Variant| {
            Button::new(label.to_owned())
                .id(id)
                .size(ButtonSize::Small)
                .variant(variant)
        };
        let control: gpui::AnyElement = match self.thumb_cache {
            ThumbCache::Measured(usage) if self.confirm_clear_thumbs => {
                let (yes, no) = (this.clone(), this);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .whitespace_normal()
                            .child(format!("Delete {}?", size(usage))),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                div()
                                    .debug_selector(|| "settings-clear-thumbnails-yes".into())
                                    .child(button("Clear", 60, Variant::Destructive).on_activate(
                                        move |_, cx| {
                                            let _ = yes
                                                .update(cx, |this, cx| this.clear_thumbnails(cx));
                                        },
                                    )),
                            )
                            .child(button("Cancel", 61, Variant::Outline).on_activate(
                                move |_, cx| {
                                    let _ = no.update(cx, |this, cx| {
                                        this.confirm_clear_thumbs = false;
                                        cx.notify();
                                    });
                                },
                            )),
                    )
                    .into_any_element()
            }
            ThumbCache::Measured(usage) => div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(line(if usage.files == 0 {
                    "Empty".to_owned()
                } else {
                    size(usage)
                }))
                .when(usage.files > 0, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .debug_selector(|| "settings-clear-thumbnails".into())
                            .child(
                                button(
                                    pick("Clear thumbnails…", "Clear Thumbnails…"),
                                    62,
                                    Variant::Outline,
                                )
                                .on_activate(move |_, cx| {
                                    let _ = this.update(cx, |this, cx| {
                                        this.confirm_clear_thumbs = true;
                                        cx.notify();
                                    });
                                }),
                            ),
                    )
                })
                .into_any_element(),
            ThumbCache::Cleared(usage) => {
                line(format!("Cleared {}.", size(usage))).into_any_element()
            }
            ThumbCache::Clearing => line("Clearing…".to_owned()).into_any_element(),
            ThumbCache::Unmeasured | ThumbCache::Measuring => {
                line("Working out the size…".to_owned()).into_any_element()
            }
        };
        let root = xx_thumb::cache::cache_root();
        let shown = tilde(&root);
        Row::new("Cache", div().text_color(p.text).child(control)).description(format!(
            "{} {shown}, and made again as needed.",
            words::on_linux("Shared with Dolphin and GNOME, in", "In")
        ))
    }

    /// S36: whether folders and files are remembered, and forgetting those that are.
    fn recent_row(&self, cx: &Context<Self>) -> Row {
        let this = cx.entity().downgrade();
        Row::new(
            pick("Recent items", "Recent Items"),
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .debug_selector(|| "settings-record-recent".into())
                        .child(self.general.record_recent.clone()),
                )
                .when(crate::plasma::is_session(), |rows| {
                    rows.child(
                        div()
                            .debug_selector(|| "settings-recent-by-activity".into())
                            .child(self.general.recent_by_activity.clone()),
                    )
                })
                .child(
                    div().flex().child(
                        Button::new(pick("Forget them…", "Forget Them…"))
                            .id(64)
                            .variant(Variant::Outline)
                            .on_click(move |_, window, cx| {
                                let _ = this.update(cx, |_, cx| Self::forget_recent(window, cx));
                            }),
                    ),
                ),
        )
        .description(pick(
            "The folders you visit, for the command palette and Frequent folders. Recent files come from other apps, which keep their own lists.",
            "The folders you visit, and the files you open from here, which the Mac lists as recent. Other apps keep their own lists.",
        ))
        .also("privacy history clear plasma activities")
    }

    fn forget_recent(window: &mut Window, cx: &mut Context<Self>) {
        let answer = window.prompt(
            gpui::PromptLevel::Warning,
            "Forget the folders and files xxplorer remembers?",
            Some(
                "Only what xxplorer recorded. The files stay, and so do other apps\u{2019} lists.",
            ),
            &["Forget Them", "Cancel"],
            cx,
        );
        cx.spawn(async move |_, cx| {
            if answer.await != Ok(0) {
                return;
            }
            cx.update(|cx| {
                #[cfg(all(target_os = "macos", not(test)))]
                xx_sys::activation::forget_recent();
                if let Err(error) = crate::visits::clear(cx) {
                    tracing::warn!("forgetting visited folders: {error}");
                }
                cx.refresh_windows();
            });
        })
        .detach();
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
        // S33: what each status bar shows, and where the selection goes without one.
        let mode = crate::settings::general(cx).status_bar;
        let (full, hidden) = (mode == StatusBar::Full, mode == StatusBar::Hidden);
        let status_bar = match mode {
            StatusBar::Full => "The path, the item count and selection, free space and zoom.",
            StatusBar::Compact => "A slimmer bar with the item count, selection and free space.",
            StatusBar::Hidden => {
                "The selection shows in the window’s title; notices still show in a slim bar."
            }
        };
        self.form(Section::View)
            .row(
                Row::new(
                    "Dates",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .debug_selector(|| "settings-dates".into())
                                .child(self.dates.clone()),
                        )
                        .child(
                            div()
                                .debug_selector(|| "settings-date-format".into())
                                .child(self.general.date_format.clone()),
                        )
                        .child(
                            div()
                                .debug_selector(|| "settings-clock".into())
                                .child(self.general.clock.clone()),
                        ),
                )
                .description(description),
            )
            .row(
                Row::new(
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
                Row::new(
                    "Folders",
                    div()
                        .debug_selector(|| "settings-sort-folders-first".into())
                        .child(self.general.folders_first.clone()),
                )
                .description("For folders without a sort order of their own."),
            )
            .row(
                Row::new(
                    "Extensions",
                    div()
                        .debug_selector(|| "settings-extensions".into())
                        .child(self.general.extensions.clone()),
                )
                .description("Renaming shows the whole name; the Kind column keeps the type."),
            )
            .row(
                Row::new(
                    "Folder sizes",
                    div()
                        .debug_selector(|| "settings-folder-size".into())
                        .child(self.general.folder_size.clone()),
                )
                .description("In the Size column and under icons, worked out in the background."),
            )
            .when(cfg!(not(windows)), |form| {
                form.row(
                    Row::new(
                        "Permissions",
                        div()
                            .debug_selector(|| "settings-permissions".into())
                            .child(self.general.permissions.clone()),
                    )
                    .description("In the list, the preview pane and Properties."),
                )
            })
            .when(cfg!(not(target_os = "macos")), |form| {
                form.row(
                    Row::new(
                        "Size units",
                        div()
                            .debug_selector(|| "settings-size-units".into())
                            .child(self.general.size_units.clone()),
                    )
                    .description(
                        words::on_linux(
                            "Everywhere sizes show: the list, status bar, Properties and jobs. Plasma\u{2019}s are binary unless set otherwise.",
                            "Everywhere sizes show: the list, status bar, Properties and jobs.",
                        ),
                    ),
                )
            })
            .row(self.render_folder_views(cx))
            .row(self.render_new_folders(&crate::settings::general(cx), cx))
            .row(
                Row::new(
                    "Icon names",
                    div()
                        .debug_selector(|| "settings-icon-names".into())
                        .child(self.general.icon_lines.clone()),
                )
                .description("In the icon view. The selected item shows its whole name."),
            )
            .row(
                Row::new(
                    "Icon spacing",
                    div()
                        .debug_selector(|| "settings-icon-spacing".into())
                        .child(self.general.icon_spacing.clone()),
                )
                .description("Between the icons in the icon view."),
            )
            .row(
                Row::new(
                    "Folders in the list",
                    div()
                        .debug_selector(|| "settings-expandable-folders".into())
                        .child(self.general.expandable_folders.clone()),
                )
                .description(
                    "An arrow beside each folder lists what is in it below. The Right and Left \
                     keys open and close it.",
                ),
            )
            .row(
                Row::new(
                    "Status bar",
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .debug_selector(|| "settings-status-bar".into())
                                .child(self.general.status_bar.clone()),
                        )
                        .when(full, |d| {
                            d.child(
                                div()
                                    .debug_selector(|| "settings-status-zoom".into())
                                    .child(self.general.status_zoom.clone()),
                            )
                        })
                        .when(!hidden, |d| {
                            d.child(
                                div()
                                    .debug_selector(|| "settings-status-free".into())
                                    .child(self.general.status_free_space.clone()),
                            )
                        }),
                )
                .description(status_bar),
            )
            .row(
                Row::new("Search for", div().child(self.general.search_for.clone())).description(
                    "Documents, images, audio, videos and today's files, from anywhere in Home.",
                ),
            )
            // The Mac lists what is in /Volumes, where a pool's datasets never are.
            .when(cfg!(target_os = "linux"), |form| {
                form.row(
                    Row::new(
                        "Sidebar",
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .debug_selector(|| "settings-usage-bars".into())
                                    .child(self.general.usage_bars.clone()),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "settings-zfs-datasets".into())
                                    .child(self.general.zfs_datasets.clone()),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "settings-system-mounts".into())
                                    .child(self.general.system_mounts.clone()),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "settings-empty-drives".into())
                                    .child(self.general.empty_drives.clone()),
                            ),
                    )
                    .description("System mounts: /boot, /home and so on. Empty drives: no card or disc in."),
                )
            })
            .when(cfg!(windows), |form| {
                form.row(
                    Row::new("Sidebar", div().child(self.general.cloud_section.clone()))
                        .description("The folders of OneDrive and other providers."),
                )
            })
            .when(cfg!(target_os = "macos"), |form| {
                form.row(
                    Row::new(
                        "Sidebar",
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                div()
                                    .debug_selector(|| "settings-cloud-section".into())
                                    .child(self.general.cloud_section.clone()),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "settings-usage-bars".into())
                                    .child(self.general.usage_bars.clone()),
                            ),
                    )
                    .description("iCloud Drive and other providers' folders."),
                )
                .row(
                    Row::new("AirDrop", div().child(self.general.airdrop.clone()))
                        .description("Drop files on it in the sidebar to send them."),
                )
                .row(
                    Row::new(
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
                    Row::new(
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
                    Row::new(
                        "Photo pairs",
                        div().child(self.general.keep_pairs.clone()),
                    )
                    .description(
                        "Moving or trashing half of a Live Photo, or of a RAW and its JPEG, asks \
                         about the other half.",
                    ),
                )
                .row(
                    Row::new(
                        "Git",
                        div()
                            .debug_selector(|| "settings-git-status".into())
                            .child(self.general.git_status.clone()),
                    )
                    .description("Badges on changed, new and unknown items in a repository."),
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
        self.form(Section::Files)
            .row(
                Row::new(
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
                Row::new(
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
                Row::new(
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
            .row(Row::new(
                ".hidden",
                row(
                    "settings-hidden-honour",
                    self.hidden.honour.clone().into_any_element(),
                ),
            ))
            .when(cfg!(target_os = "macos"), |form| {
                form.row(
                    Row::new(
                        "System files",
                        row(
                            "settings-hidden-system",
                            self.hidden.system_files.clone().into_any_element(),
                        ),
                    )
                    .description("Such as .DS_Store, and the “._” files on USB drives."),
                )
            })
            .row(Row::new(
                "Sort",
                row(
                    "settings-hidden-last",
                    self.hidden.last.clone().into_any_element(),
                ),
            ))
            .row(
                Row::new(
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
        self.form(Section::Archives)
            .row(Row::new(
                "Double-click",
                row("settings-archives-open", a.open.clone().into_any_element()),
            ))
            .row(Row::new(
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
            .row(Row::new(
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
                Row::new(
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
                Row::new(
                    "7-Zip, unrar",
                    row(
                        "settings-archives-tools",
                        a.external_tools.clone().into_any_element(),
                    ),
                )
                .description(external_tools_note(&prefs)),
            )
            .row(Row::new(
                "Zip names",
                row(
                    "settings-archives-encoding",
                    a.encoding.clone().into_any_element(),
                ),
            ))
    }

    /// The sections as the command palette offers them (UI-8): token, label and icon.
    /// `section`'s form, which keeps only the rows the search finds.
    fn form(&self, section: Section) -> Form {
        Form {
            layout: FormLayout::new()
                .id(section as usize)
                .label(section.label())
                .label_width(120.),
            rows: Vec::new(),
            section,
            words: self.words.clone(),
            found: self.found.clone(),
        }
    }

    fn searching(&self) -> bool {
        !self.words.is_empty()
    }

    /// The search field's focus, where the pane's keyboard focus starts (S29).
    pub(crate) fn search_focus(&self, cx: &gpui::App) -> FocusHandle {
        gpui::Focusable::focus_handle(self.search.read(cx), cx)
    }

    fn render_section(&self, section: Section, cx: &mut Context<Self>) -> gpui::AnyElement {
        match section {
            Section::Appearance => self.render_appearance(cx).into_any_element(),
            Section::Behaviour => self.render_behaviour(cx).into_any_element(),
            Section::General => self.render_general(cx).into_any_element(),
            Section::Confirmations => self.render_confirmations().into_any_element(),
            Section::Previews => {
                // S27: measured the first time the section, or a search, shows it.
                if self.thumb_cache == ThumbCache::Unmeasured {
                    let this = cx.entity().downgrade();
                    cx.defer(move |cx| {
                        let _ = this.update(cx, |this, cx| this.measure_thumbnails(cx));
                    });
                }
                self.render_previews(cx).into_any_element()
            }
            Section::Files => self.render_files(cx).into_any_element(),
            Section::View => self.render_view(cx).into_any_element(),
            Section::Archives => self.render_archives(cx).into_any_element(),
            Section::ContextMenu => self.render_menu(cx).into_any_element(),
            Section::DiskUsage => self.render_disk_usage().into_any_element(),
            Section::Downloads => self.render_downloads(cx).into_any_element(),
            Section::Keyboard => self.keyboard.clone().into_any_element(),
            Section::Advanced => self.render_advanced(cx).into_any_element(),
        }
    }

    /// Reset `section`'s settings, or all of them (S40), and say where the old file is.
    fn reset(&mut self, section: Option<Section>, cx: &mut Context<Self>) {
        let task = crate::settings::reset(section.map(Section::token), cx);
        // The icon style lives with the views, not in config.toml.
        if matches!(section, None | Some(Section::Appearance)) {
            let style = xx_core::IconStyle::default();
            crate::choose_icon_style(style, cx);
            self.icons.update(cx, |icons, cx| {
                icons.set_value(Some(style.token().into()), cx)
            });
        }
        self.confirm_reset_all = false;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(backup) => {
                        let what = if section.is_some() {
                            "This section is back to its defaults."
                        } else {
                            "Every section is back to its defaults."
                        };
                        this.reset_note = Some(match backup {
                            Some(backup) => format!(
                                "{what} The file as it was is kept beside it, as {}.",
                                backup
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default()
                            ),
                            None => what.to_owned(),
                        });
                        this.save_error = None;
                    }
                    Err(e) => this.save_error = Some(format!("Couldn't reset: {e}")),
                }
                cx.notify();
            })
        })
        .detach();
    }

    /// Bring Dolphin's settings over, then say what changed and what had no match (S39).
    #[cfg(target_os = "linux")]
    fn import_dolphin(&mut self, cx: &mut Context<Self>) {
        if self.importing {
            return;
        }
        self.importing = true;
        self.dolphin = None;
        let task = crate::settings::import_dolphin(cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.importing = false;
                this.dolphin = Some(result.map_err(|e| format!("Couldn't import: {e}")));
                cx.notify();
            })
        })
        .detach();
        cx.notify();
    }

    /// Ask where to, and save a diagnostics report there (S41).
    fn save_report(&mut self, cx: &mut Context<Self>) {
        self.report_note = None;
        cx.notify();
        let pick = cx.prompt_for_new_path(&xx_desktop::xdg::home(), Some("xxplorer-report.txt"));
        let config = crate::settings::file(cx);
        let theme = format!("{:?}", crate::theme::choice(cx));
        cx.spawn(async move |this, cx| {
            let saved = match pick.await {
                Ok(Ok(Some(path))) => {
                    let write = cx.background_spawn(async move {
                        let text = report_text(config.as_deref(), theme);
                        xx_core::logs::write_private(&path, &text).map(|()| path)
                    });
                    write.await.map_err(anyhow::Error::from)
                }
                Ok(Err(error)) => Err(error),
                _ => return,
            };
            let _ = this.update(cx, |this, cx| {
                this.report_note = Some(match saved {
                    Ok(path) => format!(
                        "Saved as {}. Read it before you give it to anyone.",
                        tilde(&path)
                    ),
                    Err(error) => format!("Couldn't save the report: {error}"),
                });
                cx.notify();
            });
        })
        .detach();
    }

    /// The Dolphin row's control: its button, then what the last import did.
    #[cfg(target_os = "linux")]
    fn render_dolphin(&self, p: Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let this = cx.entity().downgrade();
        let line = |text: String| {
            div()
                .whitespace_normal()
                .text_size(px(12.))
                .text_color(p.text_muted)
                .child(text)
        };
        let mut lines: Vec<gpui::Div> = Vec::new();
        match &self.dolphin {
            None if self.importing => lines.push(line(
                pick("Reading Dolphin\u{2019}s settings\u{2026}", "").into(),
            )),
            None => {}
            Some(Err(error)) => lines.push(line(error.clone()).text_color(p.danger)),
            Some(Ok(report)) if !report.found => lines.push(line(
                pick("Dolphin\u{2019}s settings aren\u{2019}t here.", "").into(),
            )),
            Some(Ok(report)) => {
                if report.changed.is_empty() {
                    lines.push(line(
                        pick(
                            "Nothing to change: Dolphin\u{2019}s settings match these, or are its \
                         defaults.",
                            "",
                        )
                        .into(),
                    ));
                } else {
                    lines.push(line("Changed:".into()).text_color(p.text));
                    lines.extend(
                        (report.changed.iter())
                            .map(|(setting, value)| line(format!("{setting}: {value}"))),
                    );
                    lines.push(line(
                        "The file as it was is kept beside it, as config.toml.bak.".into(),
                    ));
                }
                if !report.unmatched.is_empty() {
                    lines.push(line("No equivalent here yet:".into()).text_color(p.text));
                    lines.extend(report.unmatched.iter().map(|what| line(what.clone())));
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap(px(4.))
            .child(
                div()
                    .debug_selector(|| "settings-import-dolphin".into())
                    .child(
                        Button::new(pick("Import Dolphin\u{2019}s Settings", ""))
                            .id(45)
                            .size(ButtonSize::Small)
                            .variant(Variant::Outline)
                            .disabled(self.importing)
                            .on_activate(move |_, cx| {
                                let _ = this.update(cx, |this, cx| this.import_dolphin(cx));
                            }),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "settings-dolphin-report".into())
                    .pt(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(lines),
            )
            .into_any_element()
    }

    /// The button under a section that resets it, and what the last reset did.
    fn render_reset_section(&self, p: Palette, cx: &mut Context<Self>) -> Div {
        let this = cx.entity().downgrade();
        let section = self.section;
        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .pt(px(8.))
            .border_t_1()
            .border_color(p.subtle_border)
            .child(
                div()
                    .debug_selector(|| "settings-reset-section".into())
                    .child(
                        Button::new("Reset This Section")
                            .id(40)
                            .size(ButtonSize::Small)
                            .variant(Variant::Outline)
                            .on_activate(move |_, cx| {
                                let _ = this.update(cx, |this, cx| this.reset(Some(section), cx));
                            }),
                    ),
            )
            .children(self.reset_note.clone().map(|note| {
                div()
                    .debug_selector(|| "settings-reset-note".into())
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(note)
            }))
    }

    /// S15: one view for all folders or one each, and forgetting the folders' own views, which
    /// asks first and can be undone until xxplorer quits.
    /// S16: the view folders with none of their own open in.
    fn render_new_folders(&self, general: &GeneralPrefs, cx: &Context<Self>) -> Row {
        let chosen = general.default_mode.is_some();
        Row::new(
            "New folders",
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .debug_selector(|| "settings-new-folders".into())
                        .child(self.general.new_mode.clone()),
                )
                .child(
                    div()
                        .debug_selector(|| "settings-match-contents".into())
                        .child(self.general.match_contents.clone()),
                )
                .when(chosen, |controls| {
                    controls
                        .child(self.general.new_icon_size.clone())
                        .child(self.general.new_list_size.clone())
                        .child(self.render_default_columns(general, cx))
                }),
        )
        .description(if chosen {
            format!(
                "Drag to reorder the columns. View ▸ {} copies a folder's view.",
                crate::words::pick("Use as default for new folders", "Use as Defaults")
            )
        } else {
            "Folders with no view of their own open as you last viewed one.".to_owned()
        })
    }

    /// S17: the columns new folders' lists show after Name, in order and dragged to reorder,
    /// then the others to tick, as the header menu offers them.
    fn render_default_columns(&self, general: &GeneralPrefs, cx: &Context<Self>) -> gpui::Div {
        let p = crate::theme::palette(cx);
        let checkbox = |column: xx_core::Column| {
            self.general
                .columns
                .iter()
                .find(|(c, _)| *c == column)
                .map(|(_, checkbox)| checkbox.clone())
        };
        let caption = |text: &'static str| {
            div()
                .text_size(px(11.))
                .text_color(p.text_muted)
                .child(text)
        };
        let shown = general
            .default_columns
            .iter()
            .enumerate()
            .filter_map(|(ix, &column)| {
                let checkbox = checkbox(column)?;
                Some(
                    div()
                        .id(("settings-default-column", ix))
                        .debug_selector(move || {
                            format!("settings-default-column-{}", column.token())
                        })
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(6.))
                        .py(px(3.))
                        .rounded(p.corner(4.))
                        .border_1()
                        .border_color(p.border)
                        .cursor_grab()
                        .child(crate::widgets::icon("grip", 14., p.text_muted))
                        .child(checkbox)
                        .on_drag(column, |column, _, _, cx| {
                            cx.new(|_| crate::shell::DraggedColumn(*column))
                        })
                        .drag_over::<xx_core::Column>(move |row, _, _, _| {
                            row.border_color(p.accent)
                        })
                        .on_drop(cx.listener(move |this, dragged: &xx_core::Column, _, cx| {
                            let dragged = *dragged;
                            this.pick_general(
                                |prefs| {
                                    xx_core::view::place_column(
                                        &mut prefs.default_columns,
                                        dragged,
                                        column,
                                    );
                                },
                                cx,
                            );
                        })),
                )
            });
        let others = |media: bool| {
            div()
                .flex()
                .flex_wrap()
                .gap_x(px(14.))
                .gap_y(px(6.))
                .children(
                    self.general
                        .columns
                        .iter()
                        .filter(|(column, _)| {
                            column.is_media() == media && !general.default_columns.contains(column)
                        })
                        .map(|(_, checkbox)| checkbox.clone()),
                )
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(caption("Columns after Name"))
            .child(div().flex().flex_col().gap(px(4.)).children(shown))
            .when(general.default_columns.is_empty(), |list| {
                list.child(div().text_color(p.text_muted).child("Name only"))
            })
            .child(caption("More columns"))
            .child(others(false))
            .child(caption("From inside files"))
            .child(others(true))
    }

    fn render_folder_views(&self, cx: &Context<Self>) -> Row {
        let count = cx
            .try_global::<crate::Views>()
            .map_or(0, |v| v.0.folder_count());
        let forgotten = cx.try_global::<ForgottenViews>().map_or(0, |f| f.0.len());
        let folders = |n: usize| match n {
            1 => "1 folder".to_owned(),
            n => format!("{n} folders"),
        };
        let this = cx.entity().downgrade();
        let button = |label: &str, id: usize, variant: Variant| {
            Button::new(label.to_owned())
                .id(id)
                .size(ButtonSize::Small)
                .variant(variant)
        };
        let controls: gpui::AnyElement = if self.confirm_forget_views {
            let (yes, no) = (this.clone(), this);
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(div().whitespace_normal().child(format!(
                    "Forget the views of {}? Undo stays offered until xxplorer quits.",
                    folders(count)
                )))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .debug_selector(|| "settings-forget-views-yes".into())
                                .child(button("Forget", 46, Variant::Destructive).on_activate(
                                    move |_, cx| {
                                        let _ = yes.update(cx, |this, cx| this.forget_views(cx));
                                    },
                                )),
                        )
                        .child(
                            button("Cancel", 47, Variant::Outline).on_activate(move |_, cx| {
                                let _ = no.update(cx, |this, cx| {
                                    this.confirm_forget_views = false;
                                    cx.notify();
                                });
                            }),
                        ),
                )
                .into_any_element()
        } else if forgotten > 0 {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .debug_selector(|| "settings-forget-views-undo".into())
                        .child(
                            button("Undo", 48, Variant::Outline).on_activate(move |_, cx| {
                                let _ = this.update(cx, |this, cx| this.undo_forget_views(cx));
                            }),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(palette(cx).text_muted)
                        .child(format!("Forgot the views of {}.", folders(forgotten))),
                )
                .into_any_element()
        } else if count > 0 {
            // In a row, so the button keeps its own width.
            div()
                .flex()
                .debug_selector(|| "settings-forget-views".into())
                .child(
                    button(
                        "Forget All Folders\u{2019} Views\u{2026}",
                        49,
                        Variant::Outline,
                    )
                    .on_activate(move |_, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.confirm_forget_views = true;
                            cx.notify();
                        });
                    }),
                )
                .into_any_element()
        } else {
            div().into_any_element()
        };
        Row::new(
            "Folder views",
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .debug_selector(|| "settings-one-view".into())
                        .child(self.one_view.clone()),
                )
                .child(controls),
        )
        .description(match count {
            0 => "No folder has a view of its own.".to_owned(),
            n => format!(
                "{} have a view of their own, kept while one is used for all.",
                folders(n)
            ),
        })
    }

    fn forget_views(&mut self, cx: &mut Context<Self>) {
        self.confirm_forget_views = false;
        if cx.has_global::<crate::Views>() {
            let gone = cx.update_global::<crate::Views, _>(|v, _| {
                let gone = v.0.forget_folders();
                if let Err(e) = v.0.save() {
                    tracing::warn!("saving view properties: {e}");
                }
                gone
            });
            cx.set_global(ForgottenViews(gone));
        }
        cx.notify();
    }

    fn undo_forget_views(&mut self, cx: &mut Context<Self>) {
        let gone = cx
            .try_global::<ForgottenViews>()
            .map(|f| f.0.clone())
            .unwrap_or_default();
        cx.set_global(ForgottenViews::default());
        if cx.has_global::<crate::Views>() {
            cx.update_global::<crate::Views, _>(|v, _| {
                v.0.restore_folders(gone);
                if let Err(e) = v.0.save() {
                    tracing::warn!("saving view properties: {e}");
                }
            });
        }
        cx.notify();
    }

    /// The settings file and resetting everything (S40).
    fn render_advanced(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let shown = crate::settings::file(cx).map_or_else(
            || "None (the settings aren't saved)".to_owned(),
            |file| tilde(&file),
        );
        let open = Button::new("Open in Text Editor")
            .id(41)
            .size(ButtonSize::Small)
            .variant(Variant::Outline)
            .on_activate(|_, cx| crate::settings::open_file_in_editor(cx));
        let this = cx.entity().downgrade();
        let reset: gpui::AnyElement = if self.confirm_reset_all {
            let (yes, no) = (this.clone(), this);
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .whitespace_normal()
                        .child("Reset every section to its defaults?"),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .debug_selector(|| "settings-reset-all-yes".into())
                                .child(
                                    Button::new("Reset All")
                                        .id(43)
                                        .size(ButtonSize::Small)
                                        .variant(Variant::Destructive)
                                        .on_activate(move |_, cx| {
                                            let _ = yes.update(cx, |this, cx| this.reset(None, cx));
                                        }),
                                ),
                        )
                        .child(
                            Button::new("Cancel")
                                .id(44)
                                .size(ButtonSize::Small)
                                .variant(Variant::Outline)
                                .on_activate(move |_, cx| {
                                    let _ = no.update(cx, |this, cx| {
                                        this.confirm_reset_all = false;
                                        cx.notify();
                                    });
                                }),
                        ),
                )
                .into_any_element()
        } else {
            div()
                .debug_selector(|| "settings-reset-all".into())
                .child(
                    Button::new("Reset All Settings\u{2026}")
                        .id(42)
                        .size(ButtonSize::Small)
                        .variant(Variant::Outline)
                        .on_activate(move |_, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.confirm_reset_all = true;
                                cx.notify();
                            });
                        }),
                )
                .into_any_element()
        };
        let reporter = cx.entity().downgrade();
        self.form(Section::Advanced)
            .row(
                Row::new(
                    "Settings file",
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(8.))
                        .child(
                            div()
                                .debug_selector(|| "settings-file".into())
                                .font_family(crate::theme::mono())
                                .text_size(px(12.))
                                .child(shown),
                        )
                        .child(
                            div()
                                .debug_selector(|| "settings-open-file".into())
                                .child(open),
                        ),
                )
                .description("What the pane saves. Changes made there apply at once."),
            )
            .row(
                Row::new(
                    "Problem report",
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(8.))
                        .child(
                            div()
                                .debug_selector(|| "settings-save-report".into())
                                .child(
                                    Button::new("Save a Diagnostics Report\u{2026}")
                                        .id(86)
                                        .size(ButtonSize::Small)
                                        .variant(Variant::Outline)
                                        .on_activate(move |_, cx| {
                                            let _ = reporter
                                                .update(cx, |this, cx| this.save_report(cx));
                                        }),
                                ),
                        )
                        .children(self.report_note.clone().map(|note| {
                            div()
                                .whitespace_normal()
                                .text_size(px(12.))
                                .text_color(p.text_muted)
                                .child(note)
                        })),
                )
                .description(
                    "The version, changed settings and warnings, without folders or accounts. Not sent.",
                ),
            )
            .row(
                Row::new(
                    "Reset",
                    div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(8.))
                        .child(reset)
                        .children(self.reset_note.clone().map(|note| {
                            div()
                                .debug_selector(|| "settings-reset-note".into())
                                .whitespace_normal()
                                .text_size(px(12.))
                                .text_color(p.text_muted)
                                .child(note)
                        })),
                )
                .description("Your own keys and comments in the file stay."),
            )
            .when(cfg!(target_os = "linux"), |form| {
                #[cfg(target_os = "linux")]
                let control = self.default_app.clone();
                #[cfg(not(target_os = "linux"))]
                let control = div();
                form.row(Row::new(pick("Default file manager", ""), control))
            })
            .when(cfg!(windows), |form| {
                #[cfg(windows)]
                let control = self.folder_opener.clone();
                #[cfg(not(windows))]
                let control = div();
                form.row(Row::new("Folders from other apps", control))
            })
            .when(cfg!(target_os = "linux"), |form| {
                #[cfg(target_os = "linux")]
                let control = self.render_dolphin(p, cx);
                #[cfg(not(target_os = "linux"))]
                let control = div().into_any_element();
                form.row(
                    Row::new(pick("Dolphin", ""), control)
                        .description("Startup, sorting, hidden items, thumbnails and more."),
                )
            })
    }

    /// What the search found: each section with rows that match, under its name, which opens
    /// the whole section. The rows' controls work here as they do in their section.
    fn render_found(&self, p: Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        *self.found.borrow_mut() = Default::default();
        let mut parts = Vec::new();
        for section in Section::ALL {
            let body = if section == Section::Keyboard {
                if !found(&self.words, &KEYBOARD_WORDS) {
                    continue;
                }
                self.found.borrow_mut()[section as usize] = 1;
                div()
                    .text_color(p.text_muted)
                    .child("Every command's keys can be changed there.")
                    .into_any_element()
            } else {
                let body = self.render_section(section, cx);
                if self.found.borrow()[section as usize] == 0 {
                    continue;
                }
                body
            };
            let heading = div()
                .id(("settings-found", section as usize))
                .debug_selector(move || format!("settings-found-{}", section.token()))
                .role(Role::Link)
                .aria_label(format!("Open {}", section.label()))
                .cursor_pointer()
                .text_color(p.link)
                .font_weight(p.title_weight())
                .child(section.label())
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.leave_search(section, window, cx);
                }));
            parts.push(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(heading)
                    .child(body),
            );
        }
        if parts.is_empty() {
            return div()
                .debug_selector(|| "settings-found-nothing".into())
                .text_color(p.text_muted)
                .child(format!(
                    "No settings match \u{201c}{}\u{201d}.",
                    self.words.join(" ")
                ))
                .into_any_element();
        }
        div()
            .flex()
            .flex_col()
            .gap(px(28.))
            .children(parts)
            .into_any_element()
    }

    /// The first section the search found anything in.
    fn first_found(&self) -> Option<Section> {
        let found = self.found.borrow();
        Section::ALL.into_iter().find(|s| found[*s as usize] > 0)
    }

    /// Empty the search and show `section`, with the sidebar focused.
    fn leave_search(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |field, cx| field.set_query("", cx));
        self.words = Rc::from([]);
        window.focus(&self.nav_focus, cx);
        self.go(section, cx);
    }

    /// The search over the sections: Enter opens the first section it found, and Escape in an
    /// empty field closes Settings as it does elsewhere in the pane. The field binds Escape to
    /// its own clear, which would swallow it even with nothing to clear, so that is caught on
    /// its way down.
    fn render_search(&self, cx: &mut Context<Self>) -> Div {
        div()
            .debug_selector(|| "settings-search".into())
            .px(px(8.))
            .pb(px(8.))
            .flex_none()
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "enter"
                    && this.searching()
                    && let Some(section) = this.first_found()
                {
                    cx.stop_propagation();
                    this.leave_search(section, window, cx);
                }
            }))
            .capture_action(cx.listener(|this, _: &ClearSearch, _, cx| {
                if !this.searching() {
                    cx.stop_propagation();
                    cx.emit(Close);
                }
            }))
            .child(self.search.clone())
    }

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
        if section != self.section {
            self.reset_note = None;
            self.report_note = None;
            self.confirm_reset_all = false;
        }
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
        let search = self.render_search(cx);
        let searching = self.searching();
        let found = *self.found.borrow();
        let rows = Section::ALL.into_iter().enumerate().map(|(i, section)| {
            let on = section == self.section && !searching;
            sidebar_row(
                ("settings-section", i),
                section.icon(),
                section.label(),
                on,
                searching && found[section as usize] == 0,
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
                this.leave_search(section, window, cx);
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
            .child(search)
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
            .child(if self.searching() {
                "Search"
            } else {
                self.section.label()
            })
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
    /// width.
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
        let viewport = window.viewport_size();
        let room = |side: gpui::Pixels| crate::scale::units(side) - 2. * MARGIN;
        let width = WIDTH.min(room(viewport.width));
        let height = HEIGHT.min(room(viewport.height)).max(240.);
        let body = if self.searching() {
            self.render_found(p, cx)
        } else {
            self.render_section(self.section, cx)
        };
        let reset = (!self.searching()
            && !xx_core::config::section_keys(self.section.token()).is_empty())
        .then(|| self.render_reset_section(p, cx));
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
                                    // Each section scrolls on its own.
                                    .id(("settings-body", self.section as usize))
                                    .flex_1()
                                    .min_h_0()
                                    .p(px(20.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(16.))
                                    .overflow_y_scroll()
                                    .child(body)
                                    .children(reset)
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
        crate::words::on_linux(
            "7-Zip isn't installed (the 7zip package).",
            "7-Zip isn't installed.",
        )
    }
}

/// The dialog's size when the window has room. Longer sections scroll.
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
            .unwrap_or_else(|| panic!("an open list for {row}"));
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
        // The section is longer than the pane, which scrolls to the rest of it.
        let above = visual.debug_bounds("settings-corners").unwrap().center();
        visual.simulate_event(gpui::ScrollWheelEvent {
            position: above,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.), gpui::px(-300.))),
            ..Default::default()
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

    /// Downloads (DL-03.8): picks reach the settings, and a number set by hand stays on offer.
    #[gpui::test]
    fn picking_download_settings_applies_them(cx: &mut TestAppContext) {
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
                pane.section = Section::Downloads;
                cx.notify();
            })
        });
        pick_second(visual, "settings-dl-streams");
        pick_second(visual, "settings-dl-clear");
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let button = visual.debug_bounds("settings-dl-button").expect("bounds");
        visual.simulate_click(button.center(), Modifiers::none());
        visual.run_until_parked();
        visual.read(|cx| {
            let prefs = crate::settings::downloads(cx);
            assert_eq!(prefs.streams, 2);
            assert_eq!(prefs.clear_finished, ClearFinished::Quit);
            assert!(!prefs.toolbar_button);
        });
        assert_eq!(counts(&[1, 2, 4], 3).len(), 4);
        assert_eq!(counts(&[1, 2, 4], 2).len(), 3);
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
        click("settings-section-advanced", visual);
        assert_eq!(section(visual), Section::Advanced);
        visual.simulate_keystrokes("down");
        assert_eq!(section(visual), Section::Appearance, "round the end");
        visual.simulate_keystrokes("down up up");
        assert_eq!(section(visual), Section::Advanced);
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

    #[test]
    fn the_search_finds_rows_by_any_of_their_words() {
        let words = search_words("  Dark   MODE ");
        assert!(found(
            &words,
            &["Appearance", "Theme", "", keywords("Theme")]
        ));
        assert!(!found(
            &words,
            &["Appearance", "Icons", "", keywords("Icons")]
        ));
        // Typographic quotes in a description match plain ones typed.
        let words = search_words("don't ask");
        assert!(found(
            &words,
            &["Each dialog\u{2019}s \u{201c}Don\u{2019}t ask again\u{201d}"]
        ));
        assert!(
            found(&search_words(""), &["anything"]),
            "no words, every row"
        );
        // Rows only Linux has are nameless on a Mac.
        for (label, _) in KEYWORDS.iter().filter(|(label, _)| !label.is_empty()) {
            assert!(
                KEYWORDS.iter().filter(|(l, _)| l == label).count() == 1,
                "{label} is listed once"
            );
        }
    }

    /// "Reset This Section" takes only that section's keys out of the file, keeps a backup and
    /// applies the defaults at once; Reset All asks first.
    #[gpui::test]
    fn resetting_a_section_applies_its_defaults(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config.toml");
        std::fs::write(
            &file,
            "[confirm]\ndelete = false # mine\n\n[behaviour]\ntooltips = false\n",
        )
        .unwrap();
        cx.update(|cx| {
            crate::settings::install_file(file.clone(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
        });
        let (surround, visual) = cx.add_window_view(|_, cx| Surround(cx.new(SettingsPane::new)));
        let pane = visual.update(|_, cx| surround.read(cx).0.clone());
        pane.update(visual, |pane, cx| pane.go(Section::Confirmations, cx));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let click = |selector: &'static str, visual: &mut gpui::VisualTestContext| {
            visual.update(|window, cx| window.draw(cx).clear(cx));
            let bounds = visual.debug_bounds(selector).expect(selector);
            visual.simulate_click(bounds.center(), Modifiers::none());
            visual.run_until_parked();
        };
        click("settings-reset-section", visual);
        visual.read(|cx| {
            let config = &crate::settings::get(cx).config;
            assert!(config.general.confirm_delete, "back to asking");
            assert!(!config.tooltips, "Behaviour is untouched");
        });
        assert!(xx_core::config::backup_of(&file).exists());
        assert!(visual.update(|_, cx| pane.read(cx).reset_note.is_some()));
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("settings-reset-note").is_some());

        pane.update(visual, |pane, cx| pane.go(Section::Advanced, cx));
        click("settings-reset-all", visual);
        visual.read(|cx| assert!(!crate::settings::get(cx).config.tooltips, "it asks first"));
        click("settings-reset-all-yes", visual);
        visual.read(|cx| assert!(crate::settings::get(cx).config.tooltips));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(!text.contains("tooltips"), "{text}");
    }

    #[test]
    fn the_font_list_is_the_themes_then_each_family_once() {
        let installed =
            ["Noto Sans", ".SF NS", "inter", "Noto Sans", "", "Geist"].map(String::from);
        let ids = |current| -> Vec<String> {
            font_options(&installed, current)
                .into_iter()
                .map(|o| o.id)
                .collect()
        };
        assert_eq!(ids(None), [THEME_FONT, "Geist", "inter", "Noto Sans"]);
        assert_eq!(
            ids(Some("Geist")).len(),
            4,
            "an installed pick isn't added again"
        );
        let gone = font_options(&installed, Some("Comic Neue"));
        assert_eq!(gone[1].id, "Comic Neue");
        assert!(gone[1].label.contains("not installed"));
    }

    #[test]
    fn typing_after_a_fonts_name_replaces_it() {
        assert_eq!(
            typed_over("Theme\u{2019}s ownd", Some(THEME_FONT)).as_deref(),
            Some("d")
        );
        assert_eq!(typed_over("Geistje", Some("Geist")).as_deref(), Some("je"));
        assert_eq!(
            typed_over("Comic Neue (not installed)x", Some("Comic Neue")).as_deref(),
            Some("x")
        );
        assert_eq!(
            typed_over("Geis", Some("Geist")),
            None,
            "a deletion is an edit"
        );
        assert_eq!(typed_over("Geist", Some("Geist")), None);
        assert_eq!(typed_over("xGeist", Some("Geist")), None);
        assert_eq!(typed_over("abc", None), None);
    }

    /// A family picked in the pane is every window's font at once, and the theme's own comes
    /// back when picked.
    #[gpui::test]
    fn picking_a_font_applies_it(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::settings::install(xx_core::config::Config::default(), cx);
            crate::theme::refresh(cx);
        });
        let theirs = cx.update(|cx| crate::theme::palette(cx).font);
        let (pane, visual) = cx.add_window_view(|_, cx| SettingsPane::new(cx));
        pane.update(visual, |pane, cx| pane.pick_font(false, "Noto Sans", cx));
        visual.read(|cx| {
            assert_eq!(
                crate::settings::get(cx).config.font.as_deref(),
                Some("Noto Sans")
            );
            assert_eq!(crate::theme::palette(cx).font, "Noto Sans");
        });
        pane.update(visual, |pane, cx| pane.pick_font(false, THEME_FONT, cx));
        visual.read(|cx| {
            assert_eq!(crate::settings::get(cx).config.font, None);
            assert_eq!(crate::theme::palette(cx).font, theirs);
        });
    }

    /// Typing in the search shows only the rows that match, under their sections; Enter opens
    /// the first section, and Escape clears the search, then closes Settings.
    #[gpui::test]
    fn typing_in_the_search_filters_the_rows(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::settings::install(xx_core::config::Config::default(), cx);
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
        });
        cx.update(|cx| cx.bind_keys(mkit::search_field::default_key_bindings()));
        let (surround, visual) = cx.add_window_view(|_, cx| Surround(cx.new(SettingsPane::new)));
        let pane = visual.update(|_, cx| surround.read(cx).0.clone());
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.update(|window, cx| {
            let search = pane.read(cx).search_focus(cx);
            window.focus(&search, cx);
        });
        visual.simulate_input("trash");
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        let found = |visual: &mut gpui::VisualTestContext, section: Section| {
            visual.update(|_, cx| pane.read(cx).found.borrow()[section as usize])
        };
        assert!(
            found(visual, Section::Confirmations) > 0,
            "Ask before: Trash"
        );
        assert_eq!(found(visual, Section::Appearance), 0);
        assert_eq!(found(visual, Section::Keyboard), 0);
        assert!(
            visual
                .debug_bounds("settings-found-confirmations")
                .is_some()
        );
        assert!(visual.debug_bounds("settings-confirm-trash").is_some());
        assert!(
            visual.debug_bounds("settings-theme").is_none(),
            "the rest is hidden"
        );

        // Enter opens the first section with a match: Confirmations, or on a Mac View, whose
        // Photo pairs row mentions trashing.
        let first = (Section::ALL.into_iter())
            .find(|&section| found(visual, section) > 0)
            .unwrap();
        assert_eq!(
            first,
            if cfg!(target_os = "macos") {
                Section::View
            } else {
                Section::Confirmations
            }
        );
        visual.simulate_keystrokes("enter");
        visual.update(|window, cx| window.draw(cx).clear(cx));
        visual.update(|_, cx| {
            let pane = pane.read(cx);
            assert!(!pane.searching());
            assert_eq!(pane.section, first);
        });

        visual.update(|window, cx| {
            let search = pane.read(cx).search_focus(cx);
            window.focus(&search, cx);
        });
        visual.simulate_input("zzq");
        visual.run_until_parked();
        visual.update(|window, cx| window.draw(cx).clear(cx));
        assert!(visual.debug_bounds("settings-found-nothing").is_some());

        let closed = Rc::new(std::cell::Cell::new(false));
        let seen = closed.clone();
        visual.update(|_, cx| {
            cx.subscribe(&pane, move |_, _: &Close, _| seen.set(true))
                .detach()
        });
        visual.simulate_keystrokes("escape");
        visual.run_until_parked();
        assert!(!visual.update(|_, cx| pane.read(cx).searching()));
        assert!(!closed.get(), "the first Escape only clears");
        visual.simulate_keystrokes("escape");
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
