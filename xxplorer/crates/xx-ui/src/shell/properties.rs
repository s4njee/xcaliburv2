//! Properties dialog (plan §5 "Metadata", §9 M6; tabs and parallel totals 2026-12-03, plan
//! §11): a General tab with the size, dates and default application, a Permissions tab with
//! ownership, a Checksums tab for files, a Details tab for songs and photos, and a Drive tab for a volume's mount point (drive
//! health, scrub and TRIM; research.md "Drive tools"). Several selected items get one
//! combined total.
//! Every filesystem read and write runs off the UI thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use crate::scale::px;
use crate::words::{PROPERTIES, pick};
use gpui::{
    App, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, Role, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, actions,
    div, prelude::*,
};
use mkit::button::{Button, Size, Variant};
use mkit::checkbox::Checkbox;
use mkit::dialog::{Dialog, OpenChanged};
use mkit::select::{OptionItem, Select, ValueChanged};
use mkit::tabs::{Item as TabItem, Tabs, ValueChanged as TabChanged};
use mkit::text_field::TextField;
use xx_core::fs::format_modified;
use xx_core::info::{Checksums, DirSize};
use xx_core::{Entry, format_size};
use xx_ops::EntryAttributes;

#[cfg(target_os = "linux")]
mod access;
mod details;
#[cfg(target_os = "macos")]
mod get_info;
mod look;
#[cfg(any(not(target_os = "macos"), test))]
mod notes;
#[cfg(windows)]
mod windows;

use super::Shell;
use crate::operations::admin::{self, Again};
use crate::theme::{Palette, palette};

actions!(xxplorer, [ShowProperties]);

enum SizeState {
    /// Counting, with the last total for the same items while the new one catches up.
    Counting {
        partial: DirSize,
        previous: Option<(DirSize, Instant)>,
    },
    Done(DirSize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    General,
    Details,
    Permissions,
    Checksums,
    Drive,
}

impl Tab {
    fn token(self) -> &'static str {
        match self {
            Tab::General => "general",
            Tab::Details => "details",
            Tab::Permissions => "permissions",
            Tab::Checksums => "checksums",
            Tab::Drive => "drive",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Tab::General => "General",
            Tab::Details => "Details",
            Tab::Permissions => "Permissions",
            Tab::Checksums => "Checksums",
            Tab::Drive => "Drive",
        }
    }
}

/// Several items at once: what they are and where.
struct Selection {
    folders: usize,
    files: usize,
    /// The folder they're all in, if it's one.
    location: Option<PathBuf>,
}

/// The last total counted for each set of items, shown while Properties counts them again.
type RecentTotals = Mutex<HashMap<Vec<PathBuf>, (DirSize, Instant)>>;

fn recent_totals() -> &'static RecentTotals {
    static RECENT: OnceLock<RecentTotals> = OnceLock::new();
    RECENT.get_or_init(Default::default)
}

enum Sums {
    Idle,
    Running(u64),
    Done(Checksums),
    Failed(String),
}

struct Info {
    entry: Entry,
    created: Option<SystemTime>,
    accessed: Option<SystemTime>,
    link_target: Option<PathBuf>,
    /// For a folder that can be given an icon or a colour (V8).
    look: Option<look::LookState>,
    cloud: Option<xx_core::cloud::CloudStatus>,
    sharing: Option<xx_sys::cloud::Sharing>,
    versions: Vec<xx_core::versions::Version>,
    attributes: EntryAttributes,
    owner: String,
    group: String,
    /// On Windows, what this account may do with it (WIN-V05).
    rights: Option<String>,
    /// A server's share, when this is its root (N12), with its size and free space.
    share: Option<(xx_sys::share_info::ShareInfo, Option<(u64, u64)>)>,
}

/// DU-LINKS: a folder's size row asked for a disk usage scan of it.
pub(crate) struct AnalyzeRequested(pub PathBuf);
impl gpui::EventEmitter<AnalyzeRequested> for PropertiesView {}

pub(crate) struct PropertiesView {
    path: PathBuf,
    /// Everything Properties was opened on; more than one shows a combined summary.
    paths: Vec<PathBuf>,
    selection: Option<Selection>,
    tab: Tab,
    tabs: Option<Entity<Tabs>>,
    info: Option<Info>,
    error: Option<String>,
    size: Option<SizeState>,
    sums: Sums,
    perms: Vec<Entity<Checkbox>>,
    recursive: Entity<Checkbox>,
    mode: u32,
    apps: Option<Entity<Select>>,
    chosen_app: Option<String>,
    default_app: Option<String>,
    compare: Entity<TextField>,
    owner_id: Entity<TextField>,
    group_id: Entity<TextField>,
    saving: bool,
    /// The change that was just refused, to try as administrator (PLAN-ADMIN).
    again: Option<Again>,
    cancel: Arc<AtomicBool>,
    notice: Option<String>,
    /// Whether the item is a regular file (it gets Checksums), once loaded.
    is_file: Option<bool>,
    /// Drive tools when the item is a volume's mount point.
    drive: Option<xx_sys::drive_tools::Tools>,
    #[cfg(windows)]
    native_drive_tools: bool,
    /// For songs and photos (V10).
    details: Option<details::DetailsTab>,
    /// A scrub or trim being started (its pkexec prompt may be up).
    drive_busy: bool,
    /// The last drive action's outcome, and whether it failed.
    drive_note: Option<(String, bool)>,
    /// The tab to open on once it exists (Drive, from a volume's sidebar menu).
    preferred: Option<Tab>,
    /// What only a Mac has, once read.
    #[cfg(target_os = "macos")]
    get_info: Option<get_info::GetInfo>,
    #[cfg(not(target_os = "macos"))]
    notes: Entity<notes::NotesPanel>,
    /// Once read.
    #[cfg(target_os = "linux")]
    access: Option<access::AccessTab>,
    /// Once read.
    #[cfg(windows)]
    flags: Option<windows::Flags>,
    _subs: Vec<Subscription>,
}

const PERM_BITS: [(&str, u32); 9] = [
    ("Read", 0o400),
    ("Write", 0o200),
    ("Execute", 0o100),
    ("Read", 0o040),
    ("Write", 0o020),
    ("Execute", 0o010),
    ("Read", 0o004),
    ("Write", 0o002),
    ("Execute", 0o001),
];

/// Windows has no such number: nobody's.
#[cfg(windows)]
fn current_uid() -> u32 {
    u32::MAX
}

#[cfg(unix)]
fn current_uid() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Windows has access lists instead, which only its own Properties change.
#[cfg(windows)]
fn can_edit(_: &Info) -> bool {
    false
}

#[cfg(unix)]
fn can_edit(info: &Info) -> bool {
    !info.entry.is_symlink && (current_uid() == 0 || info.attributes.uid == current_uid())
}

/// Whether a change may be tried: by the owner, or by anyone where a refusal can be tried again
/// as administrator (PLAN-ADMIN).
fn can_try(info: &Info) -> bool {
    can_edit(info) || (!info.entry.is_symlink && admin::available())
}

impl PropertiesView {
    fn action_button(
        id: usize,
        label: &'static str,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &Context<Self>,
    ) -> Button {
        let view = cx.weak_entity();
        Button::new(label)
            .id(id)
            .size(Size::Small)
            .on_activate(move |_, cx| {
                let _ = view.update(cx, &action);
            })
    }

    fn new(mut paths: Vec<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut seen = std::collections::HashSet::new();
        paths.retain(|p| seen.insert(p.clone()));
        let path = paths.first().cloned().unwrap_or_else(|| "/".into());
        let compare = cx.new(|cx| TextField::new(cx).with_label("Compare with a checksum"));
        let owner_id = cx.new(|cx| TextField::new(cx).with_label("Owner ID"));
        let group_id = cx.new(|cx| TextField::new(cx).with_label("Group ID"));
        let recursive = cx.new(|_| Checkbox::new("Apply changes to folder contents", false));
        let mut subscribers: Vec<_> = [&compare, &owner_id, &group_id]
            .into_iter()
            .map(|field| cx.observe(field, |_, _, cx| cx.notify()))
            .collect();
        subscribers.push(cx.observe(&recursive, |_, _, cx| cx.notify()));
        #[cfg(not(target_os = "macos"))]
        let notes = cx.new(|cx| notes::NotesPanel::new(paths.clone(), cx));
        let mut view = Self {
            path,
            paths,
            selection: None,
            tab: Tab::General,
            tabs: None,
            info: None,
            error: None,
            size: None,
            sums: Sums::Idle,
            perms: Vec::new(),
            recursive,
            mode: 0,
            apps: None,
            chosen_app: None,
            default_app: None,
            compare,
            owner_id,
            group_id,
            saving: false,
            again: None,
            cancel: Arc::new(AtomicBool::new(false)),
            notice: None,
            is_file: None,
            drive: None,
            #[cfg(windows)]
            native_drive_tools: false,
            details: None,
            drive_busy: false,
            drive_note: None,
            preferred: None,
            #[cfg(target_os = "macos")]
            get_info: None,
            #[cfg(not(target_os = "macos"))]
            notes,
            #[cfg(target_os = "linux")]
            access: None,
            #[cfg(windows)]
            flags: None,
            _subs: subscribers,
        };
        #[cfg(target_os = "macos")]
        view.load_get_info(cx);
        #[cfg(target_os = "linux")]
        view.load_access(cx);
        if view.paths.len() > 1 {
            view.load_selection(cx);
        } else {
            view.load(cx);
            view.load_drive(cx);
        }
        view
    }

    /// Open on the Drive tab when it appears (a volume's sidebar menu).
    pub(crate) fn prefer_drive(&mut self) {
        self.preferred = Some(Tab::Drive);
    }

    /// Drive tools when the item is a volume's mount point, off the UI thread.
    fn load_drive(&mut self, cx: &mut Context<Self>) {
        let path = self.path.clone();
        #[cfg(target_os = "linux")]
        let task = cx.background_spawn(async move {
            xx_sys::udisks::UDisks::system().ok()?.drive_tools(&path)
        });
        // diskutil's SMART status and NVMe log (MAC-D11).
        #[cfg(target_os = "macos")]
        let task = cx.background_spawn(async move { xx_sys::drive_tools::mac_drive_tools(&path) });
        #[cfg(windows)]
        let task = cx.background_spawn(async move {
            xx_core::worker::within(std::time::Duration::from_secs(8), move || {
                let tools = xx_sys::drive_tools::windows_drive_tools(&path)?;
                let native = xx_sys::drives::has_tools(&path);
                Some((tools, native))
            })
            .flatten()
        });
        cx.spawn(async move |this, cx| {
            let tools = task.await;
            this.update(cx, |this, cx| {
                #[cfg(windows)]
                let tools = {
                    this.native_drive_tools = tools.as_ref().is_some_and(|(_, native)| *native);
                    tools.map(|(health, _)| health)
                };
                let changed = this.drive.is_some() != tools.is_some();
                this.drive = tools;
                if changed && this.is_file.is_some() {
                    this.make_tabs(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Start a scrub (`scrub`) or a trim through pkexec; the Drive tab reloads afterwards.
    fn drive_action(&mut self, scrub: bool, cx: &mut Context<Self>) {
        let Some(tools) = self.drive.clone() else {
            return;
        };
        let args = if scrub {
            xx_sys::drive_tools::scrub_args(&tools)
        } else {
            xx_sys::drive_tools::trim_args(&tools)
        };
        let args = match args {
            Ok(args) => args,
            Err(why) => {
                self.drive_note = Some((why, true));
                cx.notify();
                return;
            }
        };
        let zfs = matches!(tools.volume, xx_sys::drive_tools::Volume::Zfs { .. });
        self.drive_busy = true;
        self.drive_note = Some(("Waiting for the administrator password…".into(), false));
        cx.notify();
        let what = if scrub { "Scrub" } else { "Trim" };
        let task = cx.background_spawn(async move { xx_sys::drive_tools::run(&args, what) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.drive_busy = false;
                this.drive_note = Some(match result {
                    Ok(_) if scrub => (
                        "Scrub started. It runs in the background and can take hours; its \
                         progress shows here."
                            .into(),
                        false,
                    ),
                    Ok(_) if zfs => (
                        "TRIM started; the pool trims its free space in the background.".into(),
                        false,
                    ),
                    Ok(out) => (trimmed(&out), false),
                    Err(why) => (format!("{what}: {why}"), true),
                });
                #[cfg(unix)]
                this.load_drive(cx);
                #[cfg(not(unix))]
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Several items: count folders and files, find their folder, then total them.
    fn load_selection(&mut self, cx: &mut Context<Self>) {
        let paths = self.paths.clone();
        let task = cx.background_spawn(async move {
            let (mut folders, mut files) = (0, 0);
            for p in &paths {
                match std::fs::symlink_metadata(p) {
                    Ok(m) if m.is_dir() => folders += 1,
                    Ok(_) => files += 1,
                    Err(_) => {}
                }
            }
            let parent = paths[0].parent().map(Path::to_path_buf);
            let location = parent.filter(|d| paths.iter().all(|p| p.parent() == Some(d)));
            Selection {
                folders,
                files,
                location,
            }
        });
        cx.spawn(async move |this, cx| {
            let selection = task.await;
            this.update(cx, |this, cx| {
                this.selection = Some(selection);
                this.count(this.paths.clone(), cx);
                this.load_details(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The tabs this item has: Checksums only for regular files, Drive only for a volume's
    /// mount point. Keeps the current tab when it still exists.
    fn make_tabs(&mut self, cx: &mut Context<Self>) {
        let mut tabs = vec![Tab::General];
        if self.details.is_some() {
            tabs.push(Tab::Details);
        }
        if self.paths.len() == 1 && cfg!(unix) {
            tabs.push(Tab::Permissions);
        }
        if self.is_file == Some(true) {
            tabs.push(Tab::Checksums);
        }
        if self.drive.is_some() {
            tabs.push(Tab::Drive);
        }
        if let Some(want) = self.preferred.filter(|t| tabs.contains(t)) {
            self.tab = want;
            self.preferred = None;
        } else if !tabs.contains(&self.tab) {
            self.tab = Tab::General;
        }
        let items = tabs
            .iter()
            .map(|t| TabItem::new(t.token(), t.label()))
            .collect();
        let selected = self.tab.token();
        let entity = cx.new(|_| Tabs::new(PROPERTIES, items, Some(selected.into())));
        let sub = cx.subscribe(&entity, move |this, _, ev: &TabChanged, cx| {
            if let Some(t) = tabs.iter().find(|t| ev.0.as_deref() == Some(t.token())) {
                this.tab = *t;
                cx.notify();
            }
        });
        self._subs.push(sub);
        self.tabs = Some(entity);
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let mime = cx.try_global::<crate::Desktop>().map(|d| d.mime.clone());
        let own = super::network::own_mounts(cx);
        let task = cx.background_spawn(async move {
            let meta = std::fs::symlink_metadata(&path).map_err(|_| "Can't read the item")?;
            let attributes = EntryAttributes::from(&meta);
            let mut entry = xx_core::fs::stat_entry(&path).ok_or("The item no longer exists")?;
            if let Some(db) = &mime {
                db.annotate(&mut entry);
            }
            if std::fs::symlink_metadata(&path)
                .ok()
                .as_ref()
                .map(EntryAttributes::from)
                != Some(attributes)
            {
                return Err(pick(
                    "The item changed while opening Properties",
                    "The item changed while opening its information",
                ));
            }
            entry.mode = attributes.mode;
            let share = (entry.is_dir && !entry.is_symlink)
                .then(|| {
                    xx_sys::share_info::lookup(&path, &|at| {
                        own.iter()
                            .find(|(mount, _)| mount == at)
                            .map(|(_, address)| address.clone())
                    })
                })
                .flatten()
                .map(|share| (share, xx_sys::share_info::space(&path)));
            let link_target = entry
                .is_symlink
                .then(|| std::fs::read_link(&path).ok())
                .flatten()
                .or_else(|| {
                    (entry.is_alias)
                        .then(|| xx_core::alias::resolve(&path, false).ok())
                        .flatten()
                });
            Ok::<_, &'static str>(Info {
                created: meta.created().ok(),
                accessed: meta.accessed().ok(),
                link_target,
                look: look::state(&path, &entry),
                cloud: xx_sys::cloud::status(&path),
                sharing: xx_sys::cloud::sharing(&path),
                versions: if entry.is_symlink {
                    Vec::new()
                } else {
                    xx_core::versions::of(&path)
                },
                owner: if cfg!(windows) {
                    xx_sys::owner::name(&path).to_string()
                } else {
                    xx_core::info::user_name(attributes.uid)
                        .unwrap_or_else(|| attributes.uid.to_string())
                },
                rights: xx_sys::owner::rights(&path),
                group: xx_core::info::group_name(attributes.gid)
                    .unwrap_or_else(|| attributes.gid.to_string()),
                attributes,
                entry,
                share,
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(info) => this.loaded(info, cx),
                Err(e) => {
                    this.error = Some(e.to_string());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn loaded(&mut self, info: Info, cx: &mut Context<Self>) {
        let mode = info.entry.mode;
        let own = can_try(&info);
        self.mode = mode;
        self.update_owner_fields(info.attributes, cx);
        self.perms = PERM_BITS
            .iter()
            .map(|(label, bit)| {
                let checked = mode & bit != 0;
                cx.new(|_| Checkbox::new(*label, checked).disabled(!own))
            })
            .collect();
        for p in &self.perms {
            self._subs.push(cx.observe(p, |_, _, cx| cx.notify()));
        }
        self.is_file = Some(info.entry.is_regular_file() && !info.entry.is_symlink);
        self.make_tabs(cx);
        if self.is_file == Some(true) {
            self.load_details(cx);
        }
        if info.entry.is_dir && !info.entry.is_symlink {
            self.count(vec![info.entry.path.clone()], cx);
        } else {
            self.size = Some(SizeState::Done(DirSize {
                files: 1,
                bytes: info.entry.size,
                ..Default::default()
            }));
            self.app_choices(&info.entry, cx);
        }
        #[cfg(windows)]
        self.load_flags(info.attributes, cx);
        self.info = Some(info);
        #[cfg(target_os = "macos")]
        self.sync_levels(cx);
        cx.notify();
    }

    /// Total size of folders (or a selection), counted in parallel in the background
    /// (`xx_du::total`) with live totals. The last total for the same items shows until the
    /// new count passes it; a finished count is remembered for next time.
    fn count(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let previous = recent_totals()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&paths)
            .copied();
        self.size = Some(SizeState::Counting {
            partial: DirSize::default(),
            previous,
        });
        let cancel = self.cancel.clone();
        let (tx, rx) = async_channel::unbounded::<(DirSize, bool)>();
        let roots = paths.clone();
        cx.background_spawn(async move {
            let total = xx_du::total_size(&roots, 0, &cancel, |partial| {
                let _ = tx.send_blocking((*partial, false));
            });
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send_blocking((total, true));
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Ok((size, done)) = rx.recv().await {
                if done {
                    let mut recent = recent_totals().lock().unwrap_or_else(|e| e.into_inner());
                    if recent.len() >= 256 {
                        recent.clear();
                    }
                    recent.insert(paths.clone(), (size, Instant::now()));
                }
                if this
                    .update(cx, |this, cx| {
                        this.size = Some(if done {
                            SizeState::Done(size)
                        } else {
                            SizeState::Counting {
                                partial: size,
                                previous,
                            }
                        });
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
    }

    fn app_choices(&mut self, e: &Entry, cx: &mut Context<Self>) {
        let mime = (e.mime.as_deref()).unwrap_or(xx_desktop::mime::OCTET_STREAM);
        let default = crate::openers::default(&e.path, mime, cx).map(|app| app.id);
        let mut seen = std::collections::HashSet::new();
        let options: Vec<OptionItem> = crate::openers::for_file(&e.path, mime, cx)
            .into_iter()
            .filter(|app| seen.insert(app.id.clone()))
            .map(|app| OptionItem::new(app.id, app.name))
            .collect();
        // Windows lets nobody but its own Settings choose the default.
        if options.is_empty() || cfg!(windows) {
            return;
        }
        let select = cx.new(|_| Select::new("Open with", options, default.clone()));
        let sub = cx.subscribe(&select, |this, _, ev: &ValueChanged, cx| {
            this.chosen_app = ev.0.clone();
            cx.notify();
        });
        self._subs.push(sub);
        self.chosen_app = default.clone();
        self.default_app = default;
        self.apps = Some(select);
    }

    /// What the chosen app can become the default for.
    fn default_buttons(&self, differs: bool, cx: &Context<Self>) -> Vec<Button> {
        #[cfg(target_os = "macos")]
        {
            use xx_sys::openers::Scope;
            let button = |id, label, scope| {
                Self::action_button(id, label, move |this, cx| this.set_opener(scope, cx), cx)
                    .variant(Variant::Outline)
            };
            vec![
                button(2, "This file", Scope::File).disabled(self.saving || !differs),
                button(5, "Change all", Scope::Type).disabled(self.saving),
            ]
        }
        #[cfg(target_os = "linux")]
        return vec![
            Self::action_button(2, "Set as default", Self::set_default, cx)
                .variant(Variant::Outline)
                .disabled(self.saving || !differs),
        ];
        #[cfg(windows)]
        {
            let _ = (differs, cx);
            Vec::new()
        }
    }

    /// Finder too opens this file, or every file of its type, with the chosen app (MAC-S2).
    #[cfg(target_os = "macos")]
    fn set_opener(&mut self, scope: xx_sys::openers::Scope, cx: &mut Context<Self>) {
        use xx_sys::openers::Scope;
        let (Some(app), Some(info)) = (self.chosen_app.clone(), self.info.as_ref()) else {
            return;
        };
        if self.saving {
            return;
        }
        let file = info.entry.path.clone();
        self.saving = true;
        self.notice = None;
        cx.notify();
        let answer = xx_sys::openers::set_default(Path::new(&app), &file, scope);
        cx.spawn(async move |this, cx| {
            let answer = answer.recv().await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                this.notice = Some(match answer {
                    Ok(Ok(())) => {
                        this.default_app = Some(app.clone());
                        let name = xx_sys::openers::name(Path::new(&app));
                        match scope {
                            Scope::File => format!("This file opens with {name} now"),
                            Scope::Type => format!("Every file like this opens with {name} now"),
                        }
                    }
                    Ok(Err(why)) => format!("Couldn't set the app: {why}"),
                    Err(_) => "macOS didn't say whether it worked".into(),
                });
                cx.notify();
            });
        })
        .detach();
    }

    #[cfg(target_os = "linux")]
    fn set_default(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let (Some(app), Some(info)) = (self.chosen_app.clone(), self.info.as_ref()) else {
            return;
        };
        let mime = info
            .entry
            .mime
            .as_deref()
            .unwrap_or(xx_desktop::mime::OCTET_STREAM)
            .to_string();
        self.saving = true;
        self.notice = None;
        cx.notify();
        let task = cx.background_spawn(async move {
            xx_desktop::apps::set_user_default_app(&mime, &app)?;
            Ok::<_, std::io::Error>((app, mime, Arc::new(xx_desktop::apps::AppIndex::load())))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map(|(app, mime, index)| {
                let mut default = None;
                cx.update(|cx| {
                    if let Some(d) = cx.try_global::<crate::Desktop>().cloned() {
                        default = index
                            .default_for(&d.mime, &mime)
                            .map(|current| current.id.clone());
                        cx.set_global(crate::Desktop {
                            mime: d.mime,
                            apps: index,
                        });
                    }
                });
                (app, default)
            });
            this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok((app, default)) => {
                        this.default_app = default;
                        this.notice = Some(if this.default_app.as_deref() == Some(app.as_str()) {
                            "Default application updated".into()
                        } else {
                            "A higher-priority desktop preference still sets the default".into()
                        });
                    }
                    Err(e) => this.notice = Some(format!("Couldn't set the default: {e}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn new_mode(&self, cx: &App) -> u32 {
        let mut mode = self.mode & !0o777;
        for (p, (_, bit)) in self.perms.iter().zip(PERM_BITS) {
            if p.read(cx).is_checked() {
                mode |= bit;
            }
        }
        mode | (self.mode & 0o7000)
    }

    fn apply_mode(&mut self, cx: &mut Context<Self>) {
        let mode = self.new_mode(cx);
        let recursive = self.recursive.read(cx).is_checked();
        let again = Again::Permissions {
            path: self.path.clone(),
            mask: (self.mode ^ mode) & 0o777,
            mode: mode & 0o777,
            inside: recursive,
        };
        if self.not_mine() {
            // Someone else's: the system says no, and the notice offers the administrator.
            self.save_attributes(
                move |attributes, path| Ok((attributes.chmod(path, mode)?, None)),
                "Permissions changed",
                Some(again),
                cx,
            );
            return;
        }
        if recursive && let Some(attributes) = self.editable_folder() {
            // Folder contents: a journaled job on the operations panel (per-item retry,
            // resumes after a restart).
            let edit = attributes.permission_edit(mode);
            self.queue_recursive(attributes, edit, cx);
            return;
        }
        self.save_attributes(
            move |attributes, path| {
                if recursive {
                    let report = attributes.chmod_recursive(path, mode)?;
                    Ok((report.root, Some(report)))
                } else {
                    Ok((attributes.chmod(path, mode)?, None))
                }
            },
            "Permissions changed",
            None,
            cx,
        );
    }

    fn not_mine(&self) -> bool {
        self.info.as_ref().is_some_and(|info| !can_edit(info))
    }

    fn show_attributes(&mut self, attributes: EntryAttributes, cx: &mut Context<Self>) {
        self.mode = attributes.mode;
        if let Some(info) = self.info.as_mut() {
            info.attributes = attributes;
            info.entry.mode = attributes.mode;
            info.owner = xx_core::info::user_name(attributes.uid)
                .unwrap_or_else(|| attributes.uid.to_string());
            info.group = xx_core::info::group_name(attributes.gid)
                .unwrap_or_else(|| attributes.gid.to_string());
        }
        for (field, (_, bit)) in self.perms.iter().zip(PERM_BITS) {
            field.update(cx, |field, cx| {
                field.set_checked(attributes.mode & bit != 0, cx)
            });
        }
        self.update_owner_fields(attributes, cx);
        #[cfg(target_os = "macos")]
        self.sync_levels(cx);
        #[cfg(target_os = "linux")]
        self.load_access(cx);
    }

    fn update_owner_fields(&self, attributes: EntryAttributes, cx: &mut Context<Self>) {
        self.owner_id.update(cx, |field, cx| {
            field.set_value(attributes.uid.to_string(), cx)
        });
        self.group_id.update(cx, |field, cx| {
            field.set_value(attributes.gid.to_string(), cx)
        });
    }

    fn ownership(&self, cx: &App) -> Option<(Option<u32>, Option<u32>)> {
        let attributes = self.info.as_ref()?.attributes;
        let id = |field: &Entity<TextField>| {
            field
                .read(cx)
                .text()
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|&value| value != u32::MAX)
        };
        let uid = if self.names_owner() {
            id(&self.owner_id)?
        } else {
            attributes.uid
        };
        let gid = id(&self.group_id)?;
        Some((
            (uid != attributes.uid).then_some(uid),
            (gid != attributes.gid).then_some(gid),
        ))
    }

    /// Whether the owner can be changed too, not only the group.
    fn names_owner(&self) -> bool {
        current_uid() == 0 || admin::available()
    }

    fn apply_ownership(&mut self, cx: &mut Context<Self>) {
        let recursive = self.recursive.read(cx).is_checked();
        if let Some((uid, gid)) = self
            .ownership(cx)
            .filter(|&(uid, gid)| uid.is_some() || gid.is_some())
        {
            // Only the administrator gives something away. One try says so, or does it.
            if self.not_mine() || (uid.is_some() && current_uid() != 0) {
                let again = Again::Owner {
                    path: self.path.clone(),
                    uid,
                    gid,
                    inside: recursive,
                };
                self.save_attributes(
                    move |attributes, path| Ok((attributes.chown(path, uid, gid)?, None)),
                    "Ownership changed",
                    Some(again),
                    cx,
                );
                return;
            }
            if recursive && let Some(attributes) = self.editable_folder() {
                let edit = xx_ops::AttributeChange::Ownership { uid, gid };
                self.queue_recursive(attributes, edit, cx);
                return;
            }
            self.save_attributes(
                move |attributes, path| {
                    if recursive {
                        let report = attributes.chown_recursive(path, uid, gid)?;
                        Ok((report.root, Some(report)))
                    } else {
                        Ok((attributes.chown(path, uid, gid)?, None))
                    }
                },
                "Ownership changed",
                None,
                cx,
            );
        }
    }

    /// The folder's attributes when it can be edited recursively now.
    fn editable_folder(&self) -> Option<EntryAttributes> {
        self.info
            .as_ref()
            .filter(|info| !self.saving && can_edit(info) && info.entry.is_dir)
            .map(|info| info.attributes)
    }

    fn queue_recursive(
        &mut self,
        attributes: EntryAttributes,
        edit: xx_ops::AttributeChange,
        cx: &mut Context<Self>,
    ) {
        crate::operations::enqueue_attributes(self.path.clone(), attributes, edit, cx);
        self.notice = Some(
            "Changing the folder and its contents · progress and any items that need \
             attention appear in the operations panel"
                .into(),
        );
        cx.notify();
    }

    fn save_attributes(
        &mut self,
        operation: impl FnOnce(
            EntryAttributes,
            &Path,
        )
            -> std::io::Result<(EntryAttributes, Option<xx_ops::AttributeReport>)>
        + Send
        + 'static,
        success: &'static str,
        again: Option<Again>,
        cx: &mut Context<Self>,
    ) {
        let Some(info) = self
            .info
            .as_ref()
            .filter(|info| !self.saving && can_try(info))
        else {
            return;
        };
        self.saving = true;
        self.notice = None;
        self.again = None;
        cx.notify();
        let original = info.attributes;
        let path = self.path.clone();
        let task = cx.background_spawn(async move {
            let (attributes, report) = operation(original, &path)?;
            let notice = match &report {
                Some(report) if let Some(error) = &report.first_error => {
                    format!(
                        "{} updated · {} failed · {error}",
                        report.updated, report.failed
                    )
                }
                Some(report) => format!("{success} · {} items updated", report.updated),
                None => success.to_owned(),
            };
            Ok::<_, std::io::Error>((attributes, notice))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok((attributes, notice)) => {
                        this.show_attributes(attributes, cx);
                        this.notice = Some(notice);
                    }
                    Err(e) => {
                        this.again = again
                            .filter(|_| xx_core::access::is_permission_error(&e))
                            .filter(|_| admin::available());
                        this.notice = Some(format!("Couldn't update attributes · {e}"));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The refused change again, as administrator (PLAN-ADMIN). What it did is read back.
    fn try_as_admin(&mut self, cx: &mut Context<Self>) {
        let Some(again) = self.again.take() else {
            return;
        };
        self.notice = None;
        self.saving = true;
        cx.notify();
        let result = admin::enqueue_admin(again, cx);
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            // Closed without a word: not done, or not all of it. The card says so.
            let _ = result.recv().await;
            let read = cx
                .background_spawn(async move { std::fs::symlink_metadata(path) })
                .await;
            this.update(cx, |this, cx| {
                this.saving = false;
                if let Ok(meta) = read {
                    this.show_attributes(EntryAttributes::from(&meta), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn compute_sums(&mut self, cx: &mut Context<Self>) {
        self.sums = Sums::Running(0);
        let path = self.path.clone();
        let cancel = self.cancel.clone();
        let (tx, rx) =
            async_channel::unbounded::<Result<Option<Checksums>, (u64, Option<String>)>>();
        cx.background_spawn(async move {
            let mut last = std::time::Instant::now();
            let r = xx_core::info::checksums(&path, &cancel, |done| {
                if last.elapsed().as_millis() > 100 {
                    last = std::time::Instant::now();
                    let _ = tx.send_blocking(Err((done, None)));
                }
            });
            let _ = tx.send_blocking(match r {
                Ok(c) => Ok(Some(c)),
                Err(e) => Err((0, Some(e.to_string()))),
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            while let Ok(msg) = rx.recv().await {
                let alive = this.update(cx, |this, cx| {
                    this.sums = match msg {
                        Ok(Some(c)) => Sums::Done(c),
                        Ok(None) => Sums::Idle,
                        Err((done, None)) => Sums::Running(done),
                        Err((_, Some(e))) => Sums::Failed(e),
                    };
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    pub(crate) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Drop for PropertiesView {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn row(
    label: &'static str,
    value: impl Into<SharedString>,
    mono: bool,
    p: Palette,
) -> impl IntoElement {
    let value = value.into();
    div()
        .id(label)
        .role(Role::Label)
        .aria_value(format!("{label}: {value}"))
        .flex()
        .gap(px(12.))
        .text_size(px(13.))
        .line_height(px(18.))
        .child(
            div()
                .w(px(96.))
                .flex_none()
                .text_color(p.text_muted)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .when(mono, |d| {
                    d.font_family(crate::theme::mono()).text_size(px(12.))
                })
                .child(value),
        )
}

fn id_field(label: &'static str, field: Entity<TextField>, p: Palette) -> impl IntoElement {
    div()
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .text_size(px(12.))
                .text_color(p.text_muted)
                .child(label),
        )
        .child(field)
}

fn checksum_row(id: usize, label: &'static str, value: &str, p: Palette) -> impl IntoElement {
    let copy = value.to_owned();
    let displayed = value
        .as_bytes()
        .chunks(32)
        .map(String::from_utf8_lossy)
        .collect::<Vec<_>>()
        .join("\n");
    div()
        .flex()
        .items_start()
        .gap(px(12.))
        .child(
            div()
                .w(px(96.))
                .flex_none()
                .text_size(px(13.))
                .text_color(p.text_muted)
                .child(label),
        )
        .child(
            div()
                .id(("checksum-value", id))
                .role(Role::Label)
                .aria_value(format!("{label}: {value}"))
                .flex_1()
                .text_size(px(12.))
                .line_height(px(18.))
                .font_family(crate::theme::mono())
                .child(displayed),
        )
        .child(
            Button::new("Copy")
                .id(id)
                .size(Size::Small)
                .variant(Variant::Outline)
                .aria_label(format!("Copy {label} checksum"))
                .on_activate(move |_, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()))
                }),
        )
}

/// A share's address with a button that copies it (N12). The address never has a password.
fn address_row(address: &str, p: Palette) -> impl IntoElement {
    let copy = address.to_owned();
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .child(
            div()
                .w(px(96.))
                .flex_none()
                .text_size(px(13.))
                .text_color(p.text_muted)
                .child("Address"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .text_ellipsis()
                .text_size(px(12.))
                .font_family(crate::theme::mono())
                .child(address.to_owned()),
        )
        .child(
            Button::new("Copy")
                .id(20)
                .size(Size::Small)
                .variant(Variant::Outline)
                .aria_label(pick("Copy address", "Copy Address"))
                .on_activate(move |_, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.clone()))
                }),
        )
}

fn section(title: &'static str, p: Palette) -> impl IntoElement {
    div()
        .pt(px(8.))
        .mt(px(4.))
        .border_t_1()
        .border_color(p.border)
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(p.text_muted)
        .child(title)
}

/// The size row: the total, then a muted line of details (disk usage, progress, problems).
fn describe_size(s: &DirSize, dir: bool, counting: bool) -> (String, Option<String>) {
    if !dir {
        return (
            format!("{} ({} bytes)", format_size(s.bytes), s.bytes),
            None,
        );
    }
    let plural = |n: u64, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let main = format!(
        "{} · {}, {}",
        format_size(s.bytes),
        plural(s.files, "file", "files"),
        plural(s.dirs, "folder", "folders"),
    );
    let mut detail = Vec::new();
    if counting {
        detail.push("counting…".to_string());
    } else if s.allocated > 0 {
        detail.push(format!("{} on disk", format_size(s.allocated)));
    }
    if s.unreadable > 0 {
        detail.push(format!("{} unreadable", s.unreadable));
    }
    if s.other_fs > 0 {
        detail.push(format!(
            "{} on other drives not counted",
            plural(s.other_fs, "folder", "folders")
        ));
    }
    (main, (!detail.is_empty()).then(|| detail.join(" · ")))
}

/// What the size row says for `state`: while counting, the last total stands in until the
/// new count passes it.
fn size_text(state: &SizeState, dir: bool) -> (String, Option<String>) {
    match state {
        SizeState::Done(s) => describe_size(s, dir, false),
        SizeState::Counting {
            partial,
            previous: Some((before, at)),
        } if partial.files + partial.dirs < before.files + before.dirs => {
            let (main, _) = describe_size(before, dir, false);
            (
                main,
                Some(format!("as of {}, counting again…", ago(at.elapsed()))),
            )
        }
        SizeState::Counting { partial, .. } => describe_size(partial, dir, true),
    }
}

fn ago(d: Duration) -> String {
    match d.as_secs() {
        0..60 => "a moment ago".into(),
        s @ 60..3600 => format!("{} min ago", s / 60),
        s => format!("{} h ago", s / 3600),
    }
}

fn size_row(
    main: String,
    detail: Option<String>,
    analyze: Option<mkit::link::Link>,
    p: Palette,
) -> impl IntoElement {
    let size_label = detail.as_ref().map_or_else(
        || format!("Size: {main}"),
        |detail| format!("Size: {main}, {detail}"),
    );
    div()
        .flex()
        .gap(px(12.))
        .text_size(px(13.))
        .line_height(px(18.))
        .child(
            div()
                .w(px(96.))
                .flex_none()
                .text_color(p.text_muted)
                .child("Size"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(10.))
                        .child(
                            div()
                                .id("properties-size")
                                .role(Role::Label)
                                .aria_value(size_label)
                                .child(main),
                        )
                        .children(analyze),
                )
                .when_some(detail, |d, text| {
                    d.child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.text_muted)
                            .child(text),
                    )
                }),
        )
}

impl PropertiesView {
    /// DU-LINKS: "Analyze…" beside a folder's size, for a disk usage scan of it.
    fn analyze_link(&self, e: &Entry, cx: &Context<Self>) -> Option<mkit::link::Link> {
        if !e.is_dir || e.is_symlink || self.paths.len() != 1 {
            return None;
        }
        let this = cx.weak_entity();
        let path = e.path.clone();
        Some(
            mkit::link::Link::new("Analyze…")
                .id(7301)
                .aria_label("Analyze disk usage")
                .on_activate(move |_, cx| {
                    let path = path.clone();
                    let _ = this.update(cx, |_, cx| cx.emit(AnalyzeRequested(path)));
                }),
        )
    }

    fn general(&self, info: &Info, p: Palette, cx: &Context<Self>) -> gpui::Div {
        let e = &info.entry;
        let kind = e
            .type_name
            .as_deref()
            .unwrap_or(if e.is_dir { "Folder" } else { "File" })
            .to_string();
        let (size, detail) = self
            .size
            .as_ref()
            .map(|s| size_text(s, e.is_dir && !e.is_symlink))
            .unwrap_or(("—".into(), None));
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(row("Kind", kind, false, p))
            .child(row(
                "Location",
                e.path
                    .parent()
                    .map(|d| d.display().to_string())
                    .unwrap_or_default(),
                true,
                p,
            ))
            .when_some(info.link_target.as_ref(), |d, t| {
                d.child(row("Points to", t.display().to_string(), true, p))
            })
            .child(size_row(size, detail, self.analyze_link(e, cx), p))
            .when_some(info.created, |d, t| {
                d.child(row("Created", format_modified(Some(t)), false, p))
            })
            .child(row("Modified", format_modified(e.modified), false, p))
            .when_some(info.accessed, |d, t| {
                d.child(row("Accessed", format_modified(Some(t)), false, p))
            })
            .children(self.more_dates(p))
            // Elsewhere the owner is with the permissions.
            .when(cfg!(windows) && !info.owner.is_empty(), |d| {
                d.child(row("Owner", info.owner.clone(), false, p))
            })
            .when_some(info.rights.clone(), |d, rights| {
                d.child(row("Permissions", rights, false, p))
            })
            .when_some(info.cloud.as_ref(), |d, status| {
                d.child(row("Cloud", status.text(), false, p))
            });
        if let Some((share, space)) = &info.share {
            body = body.child(section("Server", p));
            if let Some(address) = &share.address {
                body = body.child(address_row(address, p));
            }
            body = body
                .child(row("Protocol", share.protocol_text(), false, p))
                .when_some(share.user.clone(), |d, user| {
                    d.child(row("Connected as", user, false, p))
                })
                .child(row("Mounted by", share.backend.text(), false, p))
                .when_some(*space, |d, (size, free)| {
                    d.child(row("Capacity", format_size(size), false, p))
                        .child(row("Available", format_size(free), false, p))
                });
        }
        for (label, text) in info.sharing.iter().flat_map(|sharing| sharing.rows()) {
            body = body.child(row(label, text, false, p));
        }
        body = body
            .children(self.look_panel(info, p, cx))
            .children(self.get_info_panel(p, cx));
        if let Some(select) = &self.apps {
            let differs = self.chosen_app.is_some() && self.chosen_app != self.default_app;
            body = body.child(section("Open with", p)).child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().child(select.clone()))
                    .children(self.default_buttons(differs, cx)),
            );
        }
        if !info.versions.is_empty() {
            body = body
                .child(section("Versions", p))
                .child(self.versions(info, p, cx));
        }
        body
    }

    /// Earlier versions, the newest first (MAC-F12).
    fn versions(&self, info: &Info, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let rows = info.versions.iter().enumerate().map(|(i, version)| {
            let view = cx.weak_entity();
            let when = format_modified(Some(version.saved));
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(div().flex_1().min_w_0().truncate().child(when).when_some(
                    version.conflict.as_ref(),
                    |d, computer| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(p.text_muted)
                                .truncate()
                                .child(format!("Conflict, from {computer}")),
                        )
                    },
                ))
                .child(
                    Button::new("Restore a copy")
                        .id(100 + i)
                        .size(Size::Small)
                        .variant(Variant::Outline)
                        .disabled(self.saving)
                        .on_activate(move |_, cx| {
                            let _ = view.update(cx, |this, cx| this.restore_version(i, cx));
                        }),
                )
        });
        div()
            .id("versions")
            .flex()
            .flex_col()
            .gap(px(6.))
            .max_h(px(180.))
            .overflow_y_scroll()
            .children(rows)
    }

    fn restore_version(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(version) = self.info.as_ref().and_then(|info| info.versions.get(index)) else {
            return;
        };
        let (file, contents) = (self.path.clone(), version.contents.clone());
        let when = jiff::Timestamp::try_from(version.saved)
            .unwrap_or_default()
            .to_zoned(jiff::tz::TimeZone::system())
            .strftime("%Y-%m-%d %H.%M.%S")
            .to_string();
        self.saving = true;
        self.notice = None;
        let task = cx.background_spawn(async move {
            #[cfg(target_os = "macos")]
            return xx_ops::UndoHistory::new(crate::operations::job_directory())
                .restore_version(&file, &contents, &when);
            // Only a Mac keeps versions, so nothing gets here.
            #[cfg(not(target_os = "macos"))]
            anyhow::bail!("{file:?} {contents:?} {when}")
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                this.notice = Some(match result {
                    Ok::<PathBuf, _>(path) => format!(
                        "Saved as “{}”",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ),
                    Err(error) => format!("Could not restore the version · {error:#}"),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn permissions(&self, info: &Info, p: Palette, cx: &Context<Self>) -> gpui::Div {
        let e = &info.entry;
        let own = can_try(info);
        let changed = !self.perms.is_empty() && self.new_mode(cx) != self.mode;
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(row(
                "Owner",
                format!("{} ({})", info.owner, info.attributes.uid),
                false,
                p,
            ))
            .child(row(
                "Group",
                format!("{} ({})", info.group, info.attributes.gid),
                false,
                p,
            ))
            .child(row("Mode", e.permissions(), true, p));
        let (levels, each) = match self.level_rows(p, cx) {
            Some((levels, each)) => (Some(levels), each),
            None => (None, true),
        };
        body = body.children(levels);
        let own_group = self.masked_group(e.is_dir);
        let group = if own_group.is_some() { "Mask" } else { "Group" };
        body = body.children(own_group.map(|rights| row("Group may", rights, false, p)));
        for (i, who) in ["Owner", group, "Others"]
            .iter()
            .enumerate()
            .filter(|_| each)
        {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .text_size(px(13.))
                    .child(
                        div()
                            .w(px(96.))
                            .flex_none()
                            .text_color(p.text_muted)
                            .child(*who),
                    )
                    .children(self.perms.iter().skip(i * 3).take(3).cloned()),
            );
        }
        body.when(own && e.is_dir, |d| d.child(self.recursive.clone()))
            .when(!own, |d| {
                d.child(
                    div()
                        .text_size(px(12.))
                        .text_color(p.text_muted)
                        .child(if e.is_symlink {
                            pick(
                                "Open Properties on the target to edit its permissions.",
                                "Get Info on the original to edit its permissions.",
                            )
                        } else {
                            "Only the owner or administrator can change permissions."
                        }),
                )
            })
            .when(own && changed, |d| {
                d.child(
                    div().flex().justify_end().child(
                        Self::action_button(1, "Apply permissions", Self::apply_mode, cx)
                            .disabled(self.saving),
                    ),
                )
            })
            .when(own, |d| {
                let changed = self
                    .ownership(cx)
                    .is_some_and(|(uid, gid)| uid.is_some() || gid.is_some());
                d.child(
                    div()
                        .flex()
                        .items_end()
                        .gap(px(8.))
                        .when(self.names_owner(), |d| {
                            d.child(id_field("Owner ID", self.owner_id.clone(), p))
                        })
                        .child(id_field("Group ID", self.group_id.clone(), p))
                        .child(
                            Self::action_button(4, "Apply ownership", Self::apply_ownership, cx)
                                .variant(Variant::Outline)
                                .disabled(self.saving || !changed),
                        ),
                )
            })
            .child(self.access_list(info, p, cx))
    }

    fn checksums(&self, info: &Info, p: Palette, cx: &Context<Self>) -> gpui::Div {
        let body = div().flex().flex_col().gap(px(8.));
        match &self.sums {
            Sums::Idle => body.child(
                div().flex().child(
                    Self::action_button(3, "Calculate checksums", Self::compute_sums, cx)
                        .variant(Variant::Outline),
                ),
            ),
            Sums::Running(done) => body.child(row(
                "Calculating",
                format!("{} of {}", format_size(*done), format_size(info.entry.size)),
                false,
                p,
            )),
            Sums::Failed(err) => body.child(row("Error", err.clone(), false, p)),
            Sums::Done(c) => {
                let typed = self.compare.read(cx).text().trim().to_ascii_lowercase();
                let verdict = (!typed.is_empty()).then(|| {
                    [("MD5", &c.md5), ("SHA-1", &c.sha1), ("SHA-256", &c.sha256)]
                        .iter()
                        .find(|(_, v)| **v == typed)
                        .map_or("Doesn't match".to_string(), |(n, _)| format!("Matches {n}"))
                });
                body.child(checksum_row(11, "MD5", &c.md5, p))
                    .child(checksum_row(12, "SHA-1", &c.sha1, p))
                    .child(checksum_row(13, "SHA-256", &c.sha256, p))
                    .child(self.compare.clone())
                    .when_some(verdict, |d, v| {
                        let ok = v.starts_with("Matches");
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(if ok { p.text } else { p.danger })
                                .child(v),
                        )
                    })
            }
        }
    }

    /// Several items: what they are, where, and their combined size.
    fn summary(&self, selection: &Selection, p: Palette, cx: &Context<Self>) -> gpui::Div {
        let plural =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let what = match (selection.folders, selection.files) {
            (0, f) => plural(f, "file", "files"),
            (d, 0) => plural(d, "folder", "folders"),
            (d, f) => format!(
                "{}, {}",
                plural(d, "folder", "folders"),
                plural(f, "file", "files")
            ),
        };
        let (size, detail) = self
            .size
            .as_ref()
            .map(|s| size_text(s, true))
            .unwrap_or(("—".into(), None));
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(row("Selected", what, false, p))
            .when_some(selection.location.as_ref(), |d, l| {
                d.child(row("Location", l.display().to_string(), true, p))
            })
            .child(size_row(size, detail, None, p))
            .children(self.get_info_panel(p, cx))
    }

    #[cfg(not(target_os = "macos"))]
    fn more_dates(&self, _: Palette) -> Option<gpui::Div> {
        None
    }

    #[cfg(target_os = "linux")]
    fn get_info_panel(&self, _: Palette, _: &Context<Self>) -> Option<gpui::AnyElement> {
        Some(self.notes.clone().into_any_element())
    }

    /// Owner, group and everyone as one choice each, and whether to show every permission.
    #[cfg(not(target_os = "macos"))]
    fn level_rows(&self, _: Palette, _: &Context<Self>) -> Option<(gpui::Div, bool)> {
        None
    }

    /// An access list is part of what makes an item "changed since this was opened", and of
    /// its mode.
    #[cfg(unix)]
    fn refresh_attributes(&mut self, cx: &mut Context<Self>) {
        if let (Some(info), Ok(meta)) = (self.info.as_mut(), std::fs::symlink_metadata(&self.path))
        {
            info.attributes = EntryAttributes::from(&meta);
            info.entry.mode = info.attributes.mode;
            // What was ticked and not applied yet stays if the mode did.
            if self.mode != info.attributes.mode {
                self.mode = info.attributes.mode;
                for (field, (_, bit)) in self.perms.iter().zip(PERM_BITS) {
                    field.update(cx, |field, cx| field.set_checked(self.mode & bit != 0, cx));
                }
            }
        }
        cx.notify();
    }

    /// What the mode's group bits don't say (V20). Only Linux has this.
    #[cfg(not(target_os = "linux"))]
    fn masked_group(&self, _: bool) -> Option<String> {
        None
    }

    #[cfg(windows)]
    fn access_list(&self, _: &Info, _: Palette, _: &Context<Self>) -> gpui::Div {
        div()
    }
}

/// fstrim's "/mnt/nvme: 12.3 GiB (13207024640 bytes) trimmed" as "Trimmed 12.3 GiB".
fn trimmed(out: &str) -> String {
    out.lines()
        .next()
        .and_then(|l| l.rsplit_once(": ")?.1.split(" (").next().map(str::to_owned))
        .map_or_else(
            || "Free space trimmed.".into(),
            |amount| format!("Trimmed {amount}."),
        )
}

/// 85811 as "85,811".
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What a scrub's status says, and whether it is overdue (a muted or warning second line).
fn scrub_lines(
    scrub: &xx_sys::drive_tools::Scrub,
    today: jiff::civil::Date,
) -> (String, Option<String>) {
    use xx_sys::drive_tools::{Scrub, scrub_overdue};
    let day = |d: &Option<jiff::civil::Date>| {
        d.map_or_else(
            || "an unknown date".into(),
            |d| d.strftime("%-d %b %Y").to_string(),
        )
    };
    let main = match scrub {
        Scrub::Never => "Never scrubbed".into(),
        Scrub::Running { percent, left } => {
            let mut s = "Scrub running".to_owned();
            if let Some(p) = percent {
                s.push_str(&format!(": {p:.0}% done"));
            }
            if let Some(left) = left {
                s.push_str(&format!(", {left} left"));
            }
            s
        }
        Scrub::Paused => "Scrub paused".into(),
        Scrub::Finished {
            date, errors, took, ..
        } => {
            let errors = match errors {
                0 => "no errors".to_owned(),
                1 => "1 error".to_owned(),
                n => format!("{n} errors"),
            };
            if took.is_empty() {
                format!("Last scrub {}: {errors}", day(date))
            } else {
                format!("Last scrub {}: {errors} (took {took})", day(date))
            }
        }
        Scrub::Canceled { date } => format!("Last scrub canceled on {}", day(date)),
        Scrub::Resilver(text) | Scrub::Unknown(text) => text.clone(),
    };
    let note = match scrub {
        Scrub::Never => Some("A monthly scrub finds silent corruption early.".to_owned()),
        _ => scrub_overdue(scrub, today)
            .map(|days| format!("That was {days} days ago; a monthly scrub is recommended.")),
    };
    (main, note)
}

impl PropertiesView {
    fn drive_panel(&self, p: Palette, cx: &Context<Self>) -> gpui::Div {
        use xx_sys::drive_tools::{Scrub, Trim, Verdict};
        let mut body = div().flex().flex_col().gap(px(8.));
        let Some(tools) = &self.drive else {
            return body.child(div().text_color(p.text_muted).child("Reading the drives…"));
        };
        let colour = |v: &Verdict| match v {
            Verdict::Good => p.text,
            Verdict::Warning(_) => p.warning,
            Verdict::Failing(_) => p.danger,
            Verdict::Unknown => p.text_muted,
        };
        let small = |text: String, colour| {
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(12.))
                .line_height(px(16.))
                .text_color(colour)
                .child(text)
        };
        body = body.child(section("Health", p));
        #[cfg(windows)]
        if tools.drives.is_empty() {
            body = body.child(row("Status", "Not reported", false, p));
        }
        if tools.drives.len() > 1 {
            let good = tools
                .drives
                .iter()
                .filter(|d| d.verdict == Verdict::Good)
                .count();
            let rest = tools.drives.len() - good;
            body = body.child(row(
                "Drives",
                if rest == 0 {
                    format!("{} drives, all good", tools.drives.len())
                } else {
                    format!(
                        "{} drives: {good} good, {rest} {}",
                        tools.drives.len(),
                        if rest == 1 {
                            "needs attention"
                        } else {
                            "need attention"
                        }
                    )
                },
                false,
                p,
            ));
        }
        for (i, d) in tools.drives.iter().enumerate() {
            let temp = d
                .temperature_c
                .map(|c| format!("{c:.0} °C"))
                .unwrap_or_default();
            body = body.child(
                div()
                    .id(("drive-health", i))
                    .when(cfg!(windows), |el| {
                        let mut spoken = format!("{}: {}", d.name, d.verdict.label());
                        for extra in [Some(temp.as_str()), d.verdict.detail()]
                            .into_iter()
                            .flatten()
                        {
                            if !extra.is_empty() {
                                spoken.push_str(", ");
                                spoken.push_str(extra);
                            }
                        }
                        el.role(Role::Label).aria_value(spoken)
                    })
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .text_size(px(13.))
                            .line_height(px(18.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(SharedString::from(d.name.clone()))
                                    .when(!d.serial.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_color(p.text_muted)
                                                .child(format!("  {}", d.serial)),
                                        )
                                        .flex()
                                    }),
                            )
                            .child(div().text_color(p.text_muted).child(temp))
                            .child(
                                div()
                                    .w(px(112.))
                                    .flex_none()
                                    .text_color(colour(&d.verdict))
                                    .font_weight(if d.verdict == Verdict::Good {
                                        FontWeight::NORMAL
                                    } else {
                                        FontWeight::SEMIBOLD
                                    })
                                    .child(d.verdict.label()),
                            ),
                    )
                    .when_some(d.verdict.detail(), |el, why| {
                        el.child(small(why.to_owned(), colour(&d.verdict)))
                    }),
            );
        }
        if let [d] = &tools.drives[..] {
            if let Some(h) = d.power_on_hours {
                body = body.child(row(
                    "Powered on",
                    format!("{} hours ({:.1} years)", thousands(h), h as f64 / 8766.),
                    false,
                    p,
                ));
            }
            if let Some(w) = d.worn_percent {
                body = body.child(row(
                    "Wear",
                    format!("{w}% of its rated endurance"),
                    false,
                    p,
                ));
            }
            if let Some(t) = &d.selftest {
                body = body.child(row("Self-test", t.clone(), false, p));
            }
            if d.verdict == Verdict::Unknown {
                body = body.child(small(
                    "This drive doesn't report its health (most USB sticks and card readers \
                     don't)."
                        .into(),
                    p.text_muted,
                ));
            }
        }
        if let Some(scrub) = &tools.scrub {
            let today = jiff::Zoned::now().date();
            let (main, note) = scrub_lines(scrub, today);
            let overdue = xx_sys::drive_tools::scrub_overdue(scrub, today).is_some();
            let errors = matches!(scrub, Scrub::Finished { errors, .. } if *errors > 0);
            let running = matches!(scrub, Scrub::Running { .. });
            body = body
                .child(section("Integrity", p))
                .child(row("Scrub", main, false, p))
                .when_some(note, |el, note| {
                    el.child(small(note, if overdue { p.warning } else { p.text_muted }))
                })
                .when(errors, |el| {
                    el.child(small(
                        "The scrub found errors; check the pool's status (zpool status -v) \
                         and your backups."
                            .into(),
                        p.danger,
                    ))
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Self::action_button(
                                41,
                                "Scrub now",
                                |v, cx| v.drive_action(true, cx),
                                cx,
                            )
                            .variant(Variant::Outline)
                            .disabled(self.drive_busy || running),
                        )
                        .child(small(
                            "Reads every block and repairs what it can from redundancy. Asks \
                             for the administrator password."
                                .into(),
                            p.text_muted,
                        )),
                );
        }
        if let Some(trim) = tools.trim {
            let state = match trim {
                Trim::Automatic => "Automatic (ZFS autotrim)",
                Trim::Weekly => "Weekly (fstrim.timer)",
                Trim::Off => "Off: free space is trimmed only when asked",
            };
            body = body
                .child(section("Optimize", p))
                .child(row("TRIM", state, false, p))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Self::action_button(
                                42,
                                "Trim now",
                                |v, cx| v.drive_action(false, cx),
                                cx,
                            )
                            .variant(Variant::Outline)
                            .disabled(self.drive_busy),
                        )
                        .child(small(
                            "Tells the SSD which blocks are free. Asks for the administrator \
                             password."
                                .into(),
                            p.text_muted,
                        )),
                );
        }
        #[cfg(windows)]
        if self.native_drive_tools {
            body = body.child(
                div().flex().child(
                    Self::action_button(43, "Check or Optimize…", Self::open_drive_tools, cx)
                        .variant(Variant::Outline),
                ),
            );
        }
        #[cfg(windows)]
        if crate::volumes::listed(cx).iter().any(|volume| {
            volume.mount_point.as_deref() == Some(self.path.as_path())
                && xx_sys::drives::can_format_in_windows(volume)
        }) {
            body = body.child(section("Format", p)).child(row(
                "Filesystems",
                "Windows cannot format ext4, Btrfs, XFS or ZFS.",
                false,
                p,
            ));
        }
        body.when_some(self.drive_note.clone(), |el, (note, failed)| {
            el.child(small(note, if failed { p.danger } else { p.text_muted }))
        })
    }
}

impl Render for PropertiesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        let max_height = (window.viewport_size().height - px(166.)).clamp(px(120.), px(700.));
        let viewport = div()
            .id("properties")
            .role(Role::Group)
            .aria_label(PROPERTIES)
            .w(px(460.))
            .max_w_full()
            .max_h(max_height)
            .overflow_y_scroll();
        let body = div().w_full().flex().flex_col().gap(px(8.));
        if let Some(e) = &self.error {
            return viewport.child(body.child(div().text_color(p.danger).child(e.clone())));
        }
        let title = |text: String| {
            div()
                .text_size(px(16.))
                .line_height(px(24.))
                .font_weight(FontWeight::SEMIBOLD)
                .overflow_hidden()
                .text_ellipsis()
                .child(SharedString::from(text))
        };
        let body = if let Some(selection) = &self.selection {
            body.child(title(format!("{} items", self.paths.len())))
                .when_some(self.tabs.clone(), |d, tabs| d.child(tabs))
                .child(match self.tab {
                    Tab::Details => self.details_panel(p, cx),
                    _ => self.summary(selection, p, cx),
                })
        } else if let Some(info) = &self.info {
            let panel = match self.tab {
                Tab::General => self.general(info, p, cx),
                Tab::Details => self.details_panel(p, cx),
                Tab::Permissions => self.permissions(info, p, cx),
                Tab::Checksums => self.checksums(info, p, cx),
                Tab::Drive => self.drive_panel(p, cx),
            };
            // "/" has no name of its own.
            let name = if info.entry.display_name.is_empty() {
                self.path.display().to_string()
            } else {
                info.entry.display_name.clone()
            };
            body.child(title(name))
                .when_some(self.tabs.clone(), |d, tabs| d.child(tabs))
                .child(panel.pt(px(4.)))
        } else {
            return viewport.child(body.child(div().text_color(p.text_muted).child("Loading…")));
        };
        viewport.child(body.when_some(self.notice.clone(), |d, n| {
            d.child(
                div()
                    .pt(px(4.))
                    .text_size(px(12.))
                    .text_color(p.text_muted)
                    .child(n),
            )
            .when(self.again.is_some(), |d| {
                d.child(div().flex().child(Self::action_button(
                    90,
                    "Try as Administrator",
                    Self::try_as_admin,
                    cx,
                )))
            })
        }))
    }
}

pub(super) struct PropertiesPrompt {
    pub dialog: Entity<Dialog>,
    view: Entity<PropertiesView>,
    _dismissed: Subscription,
    _analyze: Subscription,
}

impl Shell {
    pub(crate) fn properties_dialog(&self) -> Option<Entity<Dialog>> {
        self.properties.as_ref().map(|prompt| prompt.dialog.clone())
    }

    /// Open Properties for `path` (Alt+Enter, the context menu, or D-Bus ShowItemProperties).
    pub(crate) fn show_properties(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_properties_for(vec![path], window, cx);
    }

    /// Open Properties for a volume's mount point on its Drive tab.
    pub(crate) fn show_drive_properties(
        &mut self,
        mount: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_properties_for(vec![mount], window, cx);
        if let Some(prompt) = &self.properties {
            prompt.view.update(cx, |view, _| view.prefer_drive());
        }
    }

    /// Open Properties for one item, or a combined summary for several.
    pub(crate) fn show_properties_for(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        self.close_properties(window, cx);
        let view = cx.new(|cx| PropertiesView::new(paths, cx));
        let content = view.clone();
        let close = cx.weak_entity();
        let dialog = cx.new(move |cx| {
            let mut d = Dialog::with_content(pick("Properties", "Info"), move || {
                let close = close.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(content.clone())
                    .child(
                        div().flex().justify_end().child(
                            Button::new("Close")
                                .id(0)
                                .variant(Variant::Outline)
                                .on_activate(move |window, cx| {
                                    let _ =
                                        close.update(cx, |s, cx| s.close_properties(window, cx));
                                }),
                        ),
                    )
            });
            d.set_open(true, cx);
            d
        });
        let dismissed =
            cx.subscribe_in(&dialog, window, |shell, _, ev: &OpenChanged, window, cx| {
                if !ev.0 {
                    shell.close_properties(window, cx);
                }
            });
        // DU-LINKS: Analyze… closes Properties and opens the scan in a tab.
        let analyze = cx.subscribe_in(
            &view,
            window,
            |shell, _, ev: &AnalyzeRequested, window, cx| {
                shell.close_properties(window, cx);
                cx.emit(super::PaneEvent::AnalyzeDiskUsage(ev.0.clone()));
            },
        );
        self.properties = Some(PropertiesPrompt {
            dialog,
            view,
            _dismissed: dismissed,
            _analyze: analyze,
        });
        cx.notify();
    }

    pub(crate) fn close_properties(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.properties.take() {
            p.view.read(cx).cancel();
            window.focus(&self.list_focus, cx);
            cx.notify();
        }
    }

    /// Properties for the selection, or the current folder when nothing is selected.
    pub(super) fn properties_for_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut targets = self.selected_paths();
        if targets.is_empty() {
            targets.push(self.location.clone());
        }
        self.show_properties_for(targets, window, cx);
    }
}

pub(crate) fn overlay(dialog: Entity<Dialog>) -> impl IntoElement {
    // Let mkit's deferred Select listbox paint above the dialog surface.
    div()
        .absolute()
        .inset_0()
        .child(div().size_full().child(dialog))
}

/// The `step`th of several dialogs open at once, moved down and right of the one before so
/// that they show as a stack, each one's title showing above the next (EXT-JOBS).
pub(crate) fn overlay_at(dialog: Entity<Dialog>, step: usize) -> impl IntoElement {
    let step = step.min(5) as f32;
    let (down, right) = (px(56. * step), px(28. * step));
    div()
        .absolute()
        .top(down)
        .left(right)
        .right(-right)
        .bottom(-down)
        .child(div().size_full().child(dialog))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_tab_words() {
        use xx_sys::drive_tools::Scrub;
        let today = jiff::civil::date(2026, 12, 3);
        let tank = Scrub::Finished {
            date: Some(jiff::civil::date(2026, 2, 8)),
            errors: 0,
            repaired: "0B".into(),
            took: "17:36:53".into(),
        };
        assert_eq!(
            scrub_lines(&tank, today),
            (
                "Last scrub 8 Feb 2026: no errors (took 17:36:53)".into(),
                Some("That was 298 days ago; a monthly scrub is recommended.".into())
            )
        );
        assert_eq!(scrub_lines(&Scrub::Never, today).0, "Never scrubbed");
        let running = Scrub::Running {
            percent: Some(3.03),
            left: Some("01:23:23".into()),
        };
        assert_eq!(
            scrub_lines(&running, today),
            ("Scrub running: 3% done, 01:23:23 left".into(), None)
        );
        assert_eq!(
            trimmed("/mnt/nvme: 12.3 GiB (13207024640 bytes) trimmed\n"),
            "Trimmed 12.3 GiB."
        );
        assert_eq!(trimmed(""), "Free space trimmed.");
        assert_eq!(thousands(85811), "85,811");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1_000_000), "1,000,000");
    }

    #[test]
    fn size_descriptions() {
        let s = DirSize {
            files: 3,
            dirs: 1,
            bytes: 2_500_000,
            allocated: 2_600_000,
            ..DirSize::default()
        };
        assert_eq!(
            describe_size(&s, true, false),
            (
                "2.5 MB · 3 files, 1 folder".to_string(),
                Some("2.6 MB on disk".to_string())
            )
        );
        assert_eq!(
            describe_size(&s, true, true).1.as_deref(),
            Some("counting…")
        );
        assert_eq!(
            describe_size(&s, false, false),
            ("2.5 MB (2500000 bytes)".to_string(), None)
        );
        let odd = DirSize {
            unreadable: 2,
            other_fs: 1,
            ..s
        };
        assert_eq!(
            describe_size(&odd, true, false).1.as_deref(),
            Some("2.6 MB on disk · 2 unreadable · 1 folder on other drives not counted")
        );
    }

    pub(super) fn open<'a>(
        cx: &'a mut gpui::TestAppContext,
        dir: &Path,
    ) -> (Entity<Shell>, &'a mut gpui::VisualTestContext) {
        cx.update(|cx| {
            crate::theme::apply(
                crate::theme::ThemeChoice::Dark,
                gpui::WindowAppearance::Dark,
                cx,
            );
            cx.set_global(crate::Views(xx_core::ViewStore::default()));
        });
        let path = dir.to_path_buf();
        let (shell, visual) = cx.add_window_view(|_, cx| Shell::new(path, cx));
        visual.run_until_parked();
        (shell, visual)
    }

    pub(super) fn view_of(
        shell: &Entity<Shell>,
        visual: &mut gpui::VisualTestContext,
    ) -> Entity<PropertiesView> {
        visual.update(|_, cx| shell.read(cx).properties.as_ref().unwrap().view.clone())
    }

    fn done_size(view: &Entity<PropertiesView>, visual: &mut gpui::VisualTestContext) -> DirSize {
        visual.update(|_, cx| match &view.read(cx).size {
            Some(SizeState::Done(s)) => *s,
            _ => panic!("the count hasn't finished"),
        })
    }

    #[gpui::test]
    fn tabs_and_folder_totals(cx: &mut gpui::TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("sub/deeper")).unwrap();
        std::fs::write(r.join("sub/a"), vec![0u8; 100]).unwrap();
        std::fs::write(r.join("sub/deeper/b"), vec![0u8; 200]).unwrap();
        std::fs::write(r.join("c.txt"), vec![0u8; 50]).unwrap();
        let (shell, visual) = open(cx, r);

        let sub = r.join("sub");
        visual.update(|window, cx| {
            shell.update(cx, |s, cx| s.show_properties(sub.clone(), window, cx))
        });
        visual.run_until_parked();
        let view = view_of(&shell, visual);
        let size = done_size(&view, visual);
        assert_eq!((size.files, size.dirs, size.bytes), (2, 1, 300));
        visual.update(|_, cx| {
            let v = view.read(cx);
            assert_eq!(v.tab, Tab::General);
            let tabs = v.tabs.clone().expect("a folder has tabs");
            tabs.update(cx, |_, cx| {
                cx.emit(TabChanged(Some("permissions".into())));
            });
        });
        let shown = if cfg!(windows) {
            Tab::General
        } else {
            Tab::Permissions
        };
        visual.update(|_, cx| assert_eq!(view.read(cx).tab, shown));
        // The total is remembered for the next time.
        let remembered = recent_totals()
            .lock()
            .unwrap()
            .get(std::slice::from_ref(&sub))
            .map(|(s, _)| *s);
        assert_eq!(remembered, Some(size));

        // A file gets a Checksums tab; switching to it works.
        let file = r.join("c.txt");
        visual.update(|window, cx| {
            shell.update(cx, |s, cx| s.show_properties(file.clone(), window, cx))
        });
        visual.run_until_parked();
        let view = view_of(&shell, visual);
        visual.update(|_, cx| {
            let tabs = view.read(cx).tabs.clone().unwrap();
            tabs.update(cx, |_, cx| cx.emit(TabChanged(Some("checksums".into()))));
        });
        visual.update(|_, cx| assert_eq!(view.read(cx).tab, Tab::Checksums));
        assert_eq!(done_size(&view, visual).bytes, 50);
    }

    #[cfg(unix)]
    #[gpui::test]
    fn a_folder_gets_a_colour_and_loses_it(cx: &mut gpui::TestAppContext) {
        use xx_desktop::folder_look::{COLOURS, FolderLook};
        let d = tempfile::tempdir().unwrap();
        let sub = d.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(d.path().join("c.txt"), "x").unwrap();
        let (shell, visual) = open(cx, d.path());
        let show = |path: &Path, visual: &mut gpui::VisualTestContext| {
            let path = path.to_path_buf();
            visual
                .update(|window, cx| shell.update(cx, |s, cx| s.show_properties(path, window, cx)));
            visual.run_until_parked();
            view_of(&shell, visual)
        };
        let view = show(&sub, visual);
        let look = |visual: &mut gpui::VisualTestContext| {
            view.read_with(visual, |v, _| {
                v.info.as_ref().unwrap().look.clone().unwrap()
            })
        };
        assert!(!look(visual).own);
        let red = FolderLook::Colour(COLOURS[0]);
        view.update(visual, |v, cx| v.set_look(Some(red.clone()), cx));
        visual.run_until_parked();
        let notice = view.read_with(visual, |v, _| v.notice.clone());
        assert!(look(visual).own, "{notice:?}");
        #[cfg(not(target_os = "macos"))]
        assert_eq!(xx_desktop::folder_look::read(&sub), Some(red));
        #[cfg(target_os = "macos")]
        assert!(xx_sys::icons::has_own(&sub));
        view.update(visual, |v, cx| v.set_look(None, cx));
        visual.run_until_parked();
        assert!(!look(visual).own);
        assert_eq!(std::fs::read_dir(&sub).unwrap().count(), 0);
        // Not for a file.
        let view = show(&d.path().join("c.txt"), visual);
        view.read_with(visual, |v, _| {
            assert!(v.info.as_ref().unwrap().look.is_none())
        });
    }

    #[cfg(unix)]
    #[gpui::test]
    fn a_refused_new_folder_offers_the_administrator(cx: &mut gpui::TestAppContext) {
        use std::os::unix::fs::PermissionsExt;
        if current_uid() == 0 {
            return; // Nothing is refused.
        }
        let d = tempfile::tempdir().unwrap();
        let locked = d.path().canonicalize().unwrap().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        let (shell, visual) = open(cx, &locked);
        let make = |folder: &Path, visual: &mut gpui::VisualTestContext| {
            let folder = folder.to_owned();
            shell.update(visual, |s, cx| {
                s.create_entry(folder, "new".into(), None, true, cx)
            });
            visual.run_until_parked();
            shell.read_with(visual, |s, _| (s.notice.clone(), s.notice_admin.clone()))
        };
        let (notice, again) = make(&locked, visual);
        assert!(notice.unwrap().starts_with("Could not create item"));
        assert_eq!(
            again,
            Some(Again::NewFolder {
                folder: locked.clone(),
                name: "new".into()
            })
        );
        assert!(visual.debug_bounds("notice-admin").is_some());
        // Another failure isn't one the administrator would be spared.
        let (notice, again) = make(&locked.join("gone"), visual);
        assert!(notice.is_some() && again.is_none(), "{notice:?}");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[gpui::test]
    fn several_items_get_one_combined_total(cx: &mut gpui::TestAppContext) {
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        std::fs::create_dir_all(r.join("sub")).unwrap();
        std::fs::write(r.join("sub/a"), vec![0u8; 100]).unwrap();
        std::fs::write(r.join("c.txt"), vec![0u8; 50]).unwrap();
        let (shell, visual) = open(cx, r);
        let picked = vec![r.join("sub"), r.join("c.txt")];
        visual.update(|window, cx| {
            shell.update(cx, |s, cx| s.show_properties_for(picked, window, cx))
        });
        visual.run_until_parked();
        let view = view_of(&shell, visual);
        visual.update(|_, cx| {
            let v = view.read(cx);
            let sel = v.selection.as_ref().expect("a selection summary");
            assert_eq!((sel.folders, sel.files), (1, 1));
            assert_eq!(sel.location.as_deref(), Some(r));
            assert!(v.tabs.is_none(), "no tabs for a selection");
        });
        let size = done_size(&view, visual);
        assert_eq!((size.files, size.dirs, size.bytes), (2, 0, 150));
    }

    #[cfg(target_os = "macos")]
    #[gpui::test]
    fn the_macs_get_info_and_dialogs(cx: &mut gpui::TestAppContext) {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let r = d.path();
        let file = r.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let (shell, visual) = open(cx, r);
        visual.update(|window, cx| {
            shell.update(cx, |s, cx| s.show_properties(file.clone(), window, cx))
        });
        visual.run_until_parked();
        let view = view_of(&shell, visual);
        // Reading is off the UI thread.
        let settled = |visual: &mut gpui::VisualTestContext,
                       done: &dyn Fn(&PropertiesView) -> bool| {
            for _ in 0..500 {
                visual.run_until_parked();
                if visual.update(|_, cx| done(view.read(cx))) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("the panel never got there");
        };
        settled(visual, &|v| v.get_info.is_some());
        visual.update(|_, cx| {
            view.update(cx, |v, cx| {
                v.choose_level(2, 0, false, cx);
                assert_eq!(v.new_mode(cx) & 0o7, 0);
                v.tab = Tab::Permissions;
                cx.notify();
            })
        });
        visual.run_until_parked();
        assert_eq!(
            file.metadata().unwrap().permissions().mode() & 0o4,
            0o4,
            "not saved yet"
        );

        visual.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.prompt_batch_rename(vec![file.clone()], window, cx)
            })
        });
        visual.run_until_parked();
        assert!(visual.update(|_, cx| shell.read(cx).file_prompt.is_some()));
        let found = vec![(file.clone(), 4096), (r.join("b"), 0)];
        visual.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.show_uninstall("Tool".into(), found, window, cx)
            })
        });
        visual.run_until_parked();
        visual.update(|window, cx| shell.update(cx, |s, cx| s.dismiss_prompt(window, cx)));
        assert!(file.exists());
    }

    #[test]
    fn the_last_total_stands_in_until_the_new_count_passes_it() {
        let before = DirSize {
            files: 1000,
            dirs: 10,
            bytes: 5_200_000,
            ..DirSize::default()
        };
        let early = SizeState::Counting {
            partial: DirSize {
                files: 10,
                ..DirSize::default()
            },
            previous: Some((before, Instant::now())),
        };
        let (main, detail) = size_text(&early, true);
        assert_eq!(main, "5.2 MB · 1000 files, 10 folders");
        assert_eq!(
            detail.as_deref(),
            Some("as of a moment ago, counting again…")
        );
        let past = SizeState::Counting {
            partial: DirSize {
                files: 2000,
                ..DirSize::default()
            },
            previous: Some((before, Instant::now())),
        };
        assert!(size_text(&past, true).0.contains("2000 files"));
        assert_eq!(ago(Duration::from_secs(600)), "10 min ago");
        assert_eq!(ago(Duration::from_secs(7300)), "2 h ago");
    }
}
