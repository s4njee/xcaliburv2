mod games;
mod transfers;
mod ui;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use blackbird::theme;
use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, FocusHandle, Subscription, Task, Window,
};
use mkit::context_menu::ContextMenu;
use mkit::slider::{ChangeRequested, Slider};
use mkit::text_field::{InputChanged, TextField};
use xxv_core::diagnostics::{GraphicsAdapter, Journal, LauncherEvent, RouteKind};
use xxv_core::machines::{self, Check, Last, Layout, Machine, Nearby, Saved};
use xxv_core::sharing::{self, Device, PendingPairing, Status as Sharing};
use xxv_core::{Appearance, Choice, session};

gpui::actions!(
    xxv_session,
    [
        Submit,
        ViewOnly,
        Search,
        AddMachine,
        Wake,
        CopyAddress,
        Rename,
        Forget,
        Properties,
        PreviousMachine,
        NextMachine,
        Dismiss,
        MachineSettings,
        MachineMenu,
        OpenShell,
        SendFiles,
        GameLeft,
        GameRight
    ]
);

pub fn bind_keys(cx: &mut App) {
    use gpui::KeyBinding;
    cx.bind_keys(mkit::context_menu::default_key_bindings());
    cx.bind_keys(mkit::slider::default_key_bindings());
    let mac = cfg!(target_os = "macos");
    let primary = if mac { "cmd" } else { "ctrl" };
    cx.bind_keys([
        KeyBinding::new("enter", Submit, Some("XxvSession")),
        KeyBinding::new("shift-enter", ViewOnly, Some("XxvSession")),
        KeyBinding::new(&format!("{primary}-f"), Search, Some("XxvSession")),
        KeyBinding::new(&format!("{primary}-n"), AddMachine, Some("XxvSession")),
        KeyBinding::new(&format!("{primary}-w"), Wake, Some("XxvRows")),
        KeyBinding::new(&format!("shift-{primary}-c"), CopyAddress, Some("XxvRows")),
        KeyBinding::new("f2", Rename, Some("XxvRows")),
        KeyBinding::new("delete", Forget, Some("XxvRows")),
        KeyBinding::new("alt-enter", Properties, Some("XxvRows")),
        KeyBinding::new("ctrl-,", MachineSettings, Some("XxvRows")),
        KeyBinding::new("shift-f10", MachineMenu, Some("XxvRows")),
        KeyBinding::new(&format!("{primary}-s"), SendFiles, Some("XxvRows")),
        KeyBinding::new(&format!("{primary}-t"), OpenShell, Some("XxvRows")),
        KeyBinding::new("left", GameLeft, Some("XxvRows")),
        KeyBinding::new("right", GameRight, Some("XxvRows")),
        KeyBinding::new("up", PreviousMachine, Some("XxvRows")),
        KeyBinding::new("down", NextMachine, Some("XxvRows")),
        KeyBinding::new("escape", Dismiss, Some("XxvSession")),
    ]);
}

pub struct Startup {
    pub host: String,
    pub invited: bool,
    pub codec: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    All,
    Nearby,
    Games,
    Sharing,
    Transfers,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::All => "All machines",
            Self::Nearby => "Nearby",
            Self::Games => "Games",
            Self::Sharing => "Sharing",
            Self::Transfers => "Transfers",
        }
    }
}

enum Dialog {
    Add { invited: bool },
    Rename(Machine),
    EditAddress(Machine),
    Forget(Machine),
    Repair(Machine),
    Approve(PendingPairing),
    Revoke(Device),
    Invite { minutes: u16 },
}

pub struct Launcher {
    focus: FocusHandle,
    rows_focus: FocusHandle,
    modal_focus: FocusHandle,
    return_focus: Option<FocusHandle>,
    window: Option<gpui::AnyWindowHandle>,
    search: Entity<TextField>,
    game_search: Entity<TextField>,
    controller: Option<Task<()>>,
    input: Entity<TextField>,
    pin: Entity<TextField>,
    slider: Entity<Slider>,
    menu: Option<(Entity<ContextMenu>, [Subscription; 3])>,
    sessions: Vec<Entry>,
    file_jobs: transfers::FileJobs,
    games: games::Library,
    selected_session: Option<usize>,
    selected: Option<String>,
    transient: Option<Machine>,
    page: Page,
    saved: Vec<Saved>,
    inventory_loaded: bool,
    nearby: Vec<Nearby>,
    rows: Vec<Machine>,
    history: HashMap<String, Last>,
    shell_hosts: Vec<String>,
    inspections: HashMap<String, machines::Inspection>,
    inspecting: HashSet<String>,
    waiting_for_free: HashSet<String>,
    sharing: Sharing,
    devices: Vec<Device>,
    device_use: HashMap<String, u64>,
    sharing_busy: bool,
    sharing_events: Option<Task<()>>,
    sharing_events_failed: Option<u32>,
    sharing_tick: Option<Task<()>>,
    sign_in: Option<bool>,
    sign_in_busy: bool,
    invitation: Option<(session::Pin, Instant)>,
    source_error: Option<String>,
    notice: Option<String>,
    session_announcement: Option<String>,
    journal: Journal,
    appearance: Appearance,
    config: Option<PathBuf>,
    layout: Layout,
    save_layout: Option<Task<()>>,
    refreshing: bool,
    discovering: bool,
    show_details: bool,
    sidebar_visible: bool,
    resize_drag: Option<ui::Drag>,
    dialog: Option<Dialog>,
    working: bool,
    refresh_queued: bool,
    _subscriptions: [Subscription; 4],
}

struct Entry {
    host: String,
    machine: Machine,
    commands: async_channel::Sender<session::Command>,
    state: State,
    stage: session::Stage,
    stats: Option<session::Stats>,
    offer: Option<session::FileOffer>,
    checks: Vec<Check>,
    identity: Option<(Option<String>, String)>,
    cancelled: bool,
    invited: bool,
    view_only: bool,
    codec: Option<String>,
    app: Option<String>,
    measurement_started: Option<Instant>,
    adapter: Option<GraphicsAdapter>,
    route: RouteKind,
    journal: Journal,
}

#[derive(Default)]
struct SessionOptions {
    invited: bool,
    view_only: bool,
    codec: Option<String>,
    app: Option<String>,
}

enum State {
    Connecting,
    Waking {
        elapsed: u64,
        limit: u64,
    },
    ShowPin(session::Pin, String),
    NeedPin,
    Open,
    Reconnecting,
    Finished {
        message: String,
        failed: bool,
        code: u8,
    },
}

impl State {
    fn is_finished(&self) -> bool {
        matches!(self, Self::Finished { .. })
    }

    fn presenting(&self) -> bool {
        matches!(self, Self::Open | Self::Reconnecting)
    }
}

impl Launcher {
    pub fn new(
        appearance: Appearance,
        layout: Layout,
        config: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            TextField::new(cx)
                .with_label("Search machines")
                .with_placeholder("Search machines")
        });
        let game_search = cx.new(|cx| {
            TextField::new(cx)
                .with_label("Search games")
                .with_placeholder("Search games")
        });
        let input = cx.new(|cx| {
            TextField::new(cx)
                .with_label("Address")
                .with_placeholder("Name, host:port or user@host")
        });
        let pin = cx.new(|cx| TextField::new(cx).with_label("PIN").secure(true));
        let slider =
            cx.new(|_| Slider::new("Tile size", f64::from(layout.tile_width), 160., 420., 10.));
        let subscriptions = [
            cx.subscribe(&search, |this, _, _: &InputChanged, cx| {
                if !this
                    .shown(cx)
                    .iter()
                    .any(|m| Some(m.key()) == this.selected.as_deref())
                {
                    this.selected = this.shown(cx).first().map(|m| m.key().to_owned());
                    this.selected_session = None;
                }
                cx.notify();
            }),
            cx.subscribe(&game_search, |this, _, _: &InputChanged, cx| {
                this.games.selection = None;
                cx.notify();
            }),
            cx.subscribe(&slider, |this, view, event: &ChangeRequested, cx| {
                if let Some(size) = event.0.first() {
                    this.layout.tile_width = *size as f32;
                    view.update(cx, |slider, cx| slider.set_value(vec![*size], cx));
                    this.queue_save(cx);
                    cx.notify();
                }
            }),
            cx.on_app_quit(|this: &mut Self, cx| {
                this.save_layout.take();
                let layout = this.layout.clone();
                let config = this.config.clone();
                cx.background_executor().spawn(async move {
                    if let Some(path) = config
                        && let Err(error) = layout.save(&path)
                    {
                        eprintln!("xxv: could not save window settings: {error}");
                    }
                })
            }),
        ];
        let show_details = !layout.tiles;
        Self {
            focus: cx.focus_handle(),
            rows_focus: cx.focus_handle(),
            modal_focus: cx.focus_handle(),
            return_focus: None,
            window: None,
            search,
            game_search,
            controller: None,
            input,
            pin,
            slider,
            menu: None,
            sessions: Vec::new(),
            file_jobs: transfers::FileJobs::default(),
            games: games::Library::default(),
            selected_session: None,
            selected: None,
            transient: None,
            page: Page::All,
            saved: Vec::new(),
            inventory_loaded: false,
            nearby: Vec::new(),
            rows: Vec::new(),
            history: HashMap::new(),
            shell_hosts: Vec::new(),
            inspections: HashMap::new(),
            inspecting: HashSet::new(),
            waiting_for_free: HashSet::new(),
            sharing: Sharing::Unknown,
            devices: Vec::new(),
            device_use: HashMap::new(),
            sharing_busy: false,
            sharing_events: None,
            sharing_events_failed: None,
            sharing_tick: None,
            sign_in: None,
            sign_in_busy: false,
            invitation: None,
            source_error: None,
            notice: None,
            session_announcement: None,
            journal: {
                let mut journal = Journal::default();
                journal.launcher(LauncherEvent::Opened);
                journal
            },
            appearance,
            config,
            layout,
            save_layout: None,
            refreshing: false,
            discovering: false,
            show_details,
            sidebar_visible: true,
            resize_drag: None,
            dialog: None,
            working: false,
            refresh_queued: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn open_sharing(&mut self, invite: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.page = Page::Sharing;
        self.refresh_sign_in(cx);
        if invite {
            self.open_dialog(Dialog::Invite { minutes: 60 }, "", window, cx);
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.rows_focus, cx);
    }

    pub fn dialog_focus(&self) -> Option<FocusHandle> {
        self.dialog.as_ref().map(|_| self.modal_focus.clone())
    }

    pub fn start_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.window = Some(window.window_handle());
        cx.observe_window_activation(window, |this, window, cx| {
            this.sync_controller(window, cx);
        })
        .detach();
        self.sync_controller(window, cx);
        self.refresh(cx);
        self.discover(cx);
        self.refresh_sharing(cx);
        let owner = cx.weak_entity();
        let handle = window.window_handle();
        cx.on_system_notification_response(move |response, cx| {
            let Some(fingerprint) = response.tag.strip_prefix("xxv-pair-") else {
                return;
            };
            let _ = cx.update_window(handle, |_, window, cx| {
                let _ = owner.update(cx, |this, cx| {
                    if let Some(pending) = this
                        .sharing
                        .pending()
                        .filter(|pending| pending.fingerprint == fingerprint)
                        .cloned()
                    {
                        cx.activate(true);
                        this.page = Page::Sharing;
                        this.open_dialog(Dialog::Approve(pending), "", window, cx);
                    }
                });
            });
        });
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(10))
                    .await;
                if cx
                    .update(|window, cx| {
                        this.update(cx, |this, cx| {
                            if window.is_window_active() {
                                this.refresh(cx);
                                this.discover(cx);
                            }
                            this.refresh_inspections(window.is_window_active(), cx);
                        })
                        .is_ok()
                    })
                    .ok()
                    != Some(true)
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn schedule_sharing_tick(&mut self, cx: &mut Context<Self>) {
        let need_tick = self.sharing_events.is_none()
            || self.invitation.is_some()
            || matches!(&self.sharing, Sharing::On(status) if status.viewer.is_some());
        if !need_tick {
            self.sharing_tick.take();
            return;
        }
        if self.sharing_tick.is_some() {
            return;
        }
        self.sharing_tick = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(3)).await;
            let _ = this.update(cx, |this, cx| {
                this.sharing_tick.take();
                if this.sharing_events.is_none() {
                    this.refresh_sharing(cx);
                } else {
                    this.refresh_local_transfers(cx);
                    if this
                        .invitation
                        .as_ref()
                        .is_some_and(|(_, expires)| Instant::now() >= *expires)
                    {
                        this.invitation = None;
                    }
                    cx.notify();
                }
                this.schedule_sharing_tick(cx);
            });
        }));
    }

    fn copy_diagnostics(&self, window: &Window, cx: &mut Context<Self>) {
        let selected = self
            .selected_session
            .and_then(|i| self.sessions.get(i))
            .or_else(|| self.sessions.last());
        let adapter = selected
            .and_then(|entry| entry.adapter.clone())
            .or_else(|| crate::diagnostics::local_adapter(Some(window)));
        let route = selected.map_or(RouteKind::Unknown, |entry| entry.route);
        let session = selected.map_or_else(Journal::default, |entry| entry.journal.clone());
        let launcher = self.journal.clone();
        self.background(
            cx,
            move || crate::diagnostics::report(adapter.as_ref(), route, &launcher, &session),
            |this, report, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(report));
                this.notice = Some("Diagnostics copied.".into());
                cx.notify();
            },
        );
    }

    fn background<R: Send + 'static>(
        &self,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> R + Send + 'static,
        finish: impl FnOnce(&mut Self, R, &mut Context<Self>) + 'static,
    ) {
        let task = cx.background_executor().spawn(async move { work() });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| finish(this, result, cx));
        })
        .detach();
    }

    fn queue_save(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.config.clone() {
            let timer = cx.background_executor().timer(Duration::from_millis(350));
            let layout = self.layout.clone();
            self.save_layout = Some(cx.background_executor().spawn(async move {
                timer.await;
                if let Err(error) = layout.save(&path) {
                    eprintln!("xxv: could not save window settings: {error}");
                }
            }));
        }
    }

    pub fn resize(&mut self, width: f32, height: f32, cx: &mut Context<Self>) {
        if width >= 640.
            && height >= 400.
            && (width, height) != (self.layout.width, self.layout.height)
        {
            self.layout.width = width;
            self.layout.height = height;
            self.queue_save(cx);
        }
    }

    pub fn saved_machines(&self) -> &[Saved] {
        &self.saved
    }

    pub fn saved_inventory_count(&self) -> Option<usize> {
        self.inventory_loaded.then_some(self.saved.len())
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            self.refresh_queued = true;
            return;
        }
        self.refreshing = true;
        self.background(cx, machines::saved, |this, result, cx| {
            this.refreshing = false;
            match result {
                Ok(saved) => {
                    this.clear_changed_pictures(&saved, cx);
                    this.inspections
                        .retain(|key, _| saved.iter().any(|machine| &machine.fingerprint == key));
                    this.waiting_for_free
                        .retain(|key| saved.iter().any(|machine| &machine.fingerprint == key));
                    let new_host = saved.iter().any(|next| {
                        !this.saved.iter().any(|old| {
                            old.fingerprint == next.fingerprint && old.address == next.address
                        })
                    });
                    crate::window::update_dock(&this.saved, &saved, cx);
                    this.saved = saved;
                    this.inventory_loaded = true;
                    this.journal.launcher(LauncherEvent::InventoryLoaded);
                    this.source_error = None;
                    this.update_rows();
                    if new_host && this.page == Page::Games {
                        this.refresh_games(cx);
                    }
                    this.inspect_selected(cx);
                }
                Err(error) => {
                    this.journal.launcher(LauncherEvent::InventoryUnavailable);
                    this.source_error = Some(error.to_string());
                }
            }
            if std::mem::take(&mut this.refresh_queued) {
                this.refresh(cx);
            }
            cx.notify();
        });
        self.background(cx, crate::shell::configured, |this, hosts, cx| {
            this.shell_hosts = hosts;
            cx.notify();
        });
        self.background(cx, machines::history, |this, result, cx| {
            if let Ok(history) = result {
                this.history = history;
                cx.notify();
            }
        });
    }

    fn inspect_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(saved) = self.machine().and_then(|machine| machine.saved.clone())
            && !self.inspections.contains_key(&saved.fingerprint)
        {
            self.inspect(saved, cx);
        }
    }

    fn refresh_inspections(&mut self, active: bool, cx: &mut Context<Self>) {
        let selected = self
            .selected
            .as_deref()
            .filter(|_| active && self.page != Page::Sharing);
        let wanted: Vec<_> = self
            .saved
            .iter()
            .filter(|saved| {
                selected == Some(saved.fingerprint.as_str())
                    || self.waiting_for_free.contains(&saved.fingerprint)
            })
            .cloned()
            .collect();
        for saved in wanted {
            self.inspect(saved, cx);
        }
    }

    fn inspect(&mut self, saved: Saved, cx: &mut Context<Self>) {
        if !self.inspecting.insert(saved.fingerprint.clone()) {
            return;
        }
        let name = saved.name.clone();
        self.background(
            cx,
            move || machines::inspect(&name),
            move |this, result, cx| {
                let key = saved.fingerprint;
                this.inspecting.remove(&key);
                if !this
                    .saved
                    .iter()
                    .any(|machine| machine.fingerprint == key && machine.address == saved.address)
                {
                    return;
                }
                match result {
                    Ok(inspection) if inspection.fingerprint == key => {
                        if inspection.busy == Some(false) && this.waiting_for_free.remove(&key) {
                            this.notice = Some(format!("{} is available.", saved.name));
                            cx.show_system_notification(gpui::SystemNotification {
                                tag: format!("xxv-free-{key}").into(),
                                title: format!("{} is available", saved.name).into(),
                                body: "The other viewer has disconnected.".into(),
                                actions: Vec::new(),
                            });
                        }
                        this.inspections.insert(key, inspection);
                    }
                    Ok(_) | Err(_) => {
                        this.inspections.remove(&key);
                    }
                }
                cx.notify();
            },
        );
    }

    fn tell_when_free(&mut self, cx: &mut Context<Self>) {
        if let Some(saved) = self.machine().and_then(|machine| machine.saved.clone()) {
            self.waiting_for_free.insert(saved.fingerprint.clone());
            self.inspect(saved, cx);
            cx.notify();
        }
    }

    fn refresh_sharing(&mut self, cx: &mut Context<Self>) {
        if self.sharing_busy {
            return;
        }
        self.sharing_busy = true;
        self.background(cx, sharing::status, |this, result, cx| {
            this.sharing_busy = false;
            let incoming = result.unwrap_or(Sharing::Unknown);
            if let Sharing::On(status) = &incoming
                && this.sharing_events.is_none()
                && this.sharing_events_failed != Some(status.pid)
            {
                this.watch_sharing(status.pid, cx);
            }
            this.apply_sharing(incoming, cx);
        });
    }

    fn watch_sharing(&mut self, pid: u32, cx: &mut Context<Self>) {
        let Ok(events) = sharing::events() else {
            self.sharing_events_failed = Some(pid);
            return;
        };
        self.sharing_events = Some(cx.spawn(async move |this, cx| {
            let mut received = false;
            while let Ok(status) = events.updates.recv().await {
                received = true;
                if this
                    .update(cx, |this, cx| {
                        this.apply_sharing(Sharing::On(Box::new(status)), cx)
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.sharing_events.take();
                this.sharing_events_failed = (!received).then_some(pid);
                this.refresh_sharing(cx);
            });
        }));
    }

    fn apply_sharing(&mut self, incoming: Sharing, cx: &mut Context<Self>) {
        let previous = self.sharing.pending();
        let next = incoming.pending();
        if previous.map(|p| &p.fingerprint) != next.map(|p| &p.fingerprint) {
            if let Some(previous) = previous {
                cx.dismiss_system_notification(&format!("xxv-pair-{}", previous.fingerprint));
            }
            if let Some(pending) = next {
                cx.show_system_notification(gpui::SystemNotification {
                    tag: format!("xxv-pair-{}", pending.fingerprint).into(),
                    title: format!("{} wants to pair", pending.client_name).into(),
                    body: "Open xxv to enter the PIN shown on that computer.".into(),
                    actions: vec![gpui::SystemNotificationAction {
                        id: "review".into(),
                        label: "Review request".into(),
                    }],
                });
            }
        }
        self.sharing = incoming;
        if matches!(self.sharing, Sharing::Off) {
            self.sharing_events_failed = None;
        }
        self.refresh_local_transfers(cx);
        if !matches!(self.sharing, Sharing::On(_))
            || self
                .invitation
                .as_ref()
                .is_some_and(|(_, expiry)| Instant::now() >= *expiry)
        {
            self.invitation = None;
        }
        if self.page == Page::Sharing && matches!(self.sharing, Sharing::On(_)) {
            self.refresh_devices(cx);
        }
        self.schedule_sharing_tick(cx);
        cx.notify();
    }

    fn refresh_sign_in(&mut self, cx: &mut Context<Self>) {
        if self.sign_in_busy || !cfg!(any(target_os = "linux", target_os = "macos")) {
            return;
        }
        self.sign_in_busy = true;
        self.background(cx, sharing::sign_in, |this, result, cx| {
            this.sign_in_busy = false;
            this.sign_in = result.ok();
            cx.notify();
        });
    }

    fn change_sign_in(&mut self, cx: &mut Context<Self>) {
        if self.sign_in_busy || self.working {
            return;
        }
        if let Some(installed) = self.sign_in {
            self.server_action(cx, move || sharing::set_sign_in(!installed));
        }
    }

    fn refresh_devices(&self, cx: &mut Context<Self>) {
        self.background(cx, sharing::devices, |this, result, cx| {
            if let Ok(devices) = result {
                this.devices = devices;
                cx.notify();
            }
        });
        self.background(cx, sharing::last_used, |this, result, cx| {
            if let Ok(last_used) = result {
                this.device_use = last_used;
                cx.notify();
            }
        });
    }

    fn server_action(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> std::io::Result<()> + Send + 'static,
    ) {
        if self.working {
            return;
        }
        self.working = true;
        self.notice = None;
        self.background(cx, work, |this, result, cx| {
            this.working = false;
            match result {
                Ok(()) => {
                    this.dismiss_dialog(cx);
                    this.refresh_sharing(cx);
                    this.refresh_devices(cx);
                    if this.page == Page::Sharing {
                        this.refresh_sign_in(cx);
                    }
                }
                Err(error) => this.notice = Some(error.to_string()),
            }
            cx.notify();
        });
        cx.notify();
    }

    fn discover(&mut self, cx: &mut Context<Self>) {
        if self.discovering {
            return;
        }
        self.discovering = true;
        self.background(cx, machines::nearby, |this, result, cx| {
            this.discovering = false;
            if let Ok(nearby) = result {
                this.nearby = nearby;
                this.update_rows();
            }
            cx.notify();
        });
    }

    fn update_rows(&mut self) {
        self.rows = machines::inventory(&self.saved, &self.nearby);
        for entry in &mut self.sessions {
            if entry.machine.saved.is_none()
                && !entry.invited
                && let Some(found) = self.rows.iter().find(|machine| {
                    machine.saved.is_some()
                        && (machine.address == entry.machine.address
                            || machine.name.eq_ignore_ascii_case(&entry.host))
                })
            {
                if self.selected.as_deref() == Some(entry.machine.key()) {
                    self.selected = Some(found.key().to_owned());
                }
                entry.machine = found.clone();
            }
        }
        if let Some(key) = &self.selected
            && !self.rows.iter().any(|m| m.key() == key)
            && self.transient.as_ref().is_none_or(|m| m.key() != key)
        {
            self.selected = None;
        }
        if self.selected.is_none() {
            self.selected = self.rows.first().map(|m| m.key().to_owned());
        }
    }

    pub fn set_appearance(&mut self, appearance: Appearance) {
        self.appearance = appearance;
    }

    pub fn saves_pictures(&self) -> bool {
        self.layout.save_pictures
    }

    pub fn toggle_pictures(&mut self, cx: &mut Context<Self>) {
        self.layout.save_pictures = !self.layout.save_pictures;
        self.queue_save(cx);
        cx.notify();
    }

    pub fn shows_capture_indicator(&self) -> bool {
        self.layout.capture_indicator
    }

    pub fn toggle_capture_indicator(&mut self, cx: &mut Context<Self>) {
        self.layout.capture_indicator = !self.layout.capture_indicator;
        self.queue_save(cx);
        cx.notify();
    }

    fn clear_changed_pictures(&self, saved: &[Saved], cx: &mut Context<Self>) {
        for old in &self.saved {
            if let Some(path) = &old.picture
                && saved.iter().all(|new| {
                    new.fingerprint != old.fingerprint
                        || new.picture_saved_ms != old.picture_saved_ms
                })
            {
                gpui::ImageSource::from(path.clone()).remove_asset(cx);
            }
        }
    }

    pub fn start(&mut self, startup: Startup, window: &Window, cx: &mut Context<Self>) {
        let machine = self.for_address(startup.host);
        self.begin(machine, startup.invited, false, startup.codec, window, cx);
    }

    fn for_address(&self, target: String) -> Machine {
        self.rows
            .iter()
            .find(|m| m.address == target || m.name.eq_ignore_ascii_case(&target))
            .cloned()
            .unwrap_or_else(|| Machine {
                name: target.clone(),
                address: target,
                saved: None,
                nearby: false,
                advertised_paired: false,
            })
    }

    fn select(&mut self, machine: &Machine, cx: &mut Context<Self>) {
        self.selected = Some(machine.key().to_owned());
        self.selected_session = self
            .sessions
            .iter()
            .rposition(|entry| entry.machine.key() == machine.key());
        if self.rows.iter().all(|m| m.key() != machine.key()) {
            self.transient = Some(machine.clone());
        }
        if !self.layout.tiles {
            self.show_details = true;
        }
        self.notice = None;
        self.inspect_selected(cx);
    }

    fn machine(&self) -> Option<&Machine> {
        let key = self.selected.as_deref()?;
        self.rows
            .iter()
            .chain(self.transient.as_ref())
            .find(|m| m.key() == key)
    }

    fn begin(
        &mut self,
        machine: Machine,
        invited: bool,
        view_only: bool,
        codec: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_session(
            machine,
            SessionOptions {
                invited,
                view_only,
                codec,
                app: None,
            },
            window,
            cx,
        );
    }

    fn begin_session(
        &mut self,
        machine: Machine,
        options: SessionOptions,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let started = Instant::now();
        let SessionOptions {
            invited,
            view_only,
            codec,
            app,
        } = options;
        self.select(&machine, cx);
        self.show_details = true;
        if let Some(index) = self.selected_session
            && !self.sessions[index].state.is_finished()
        {
            if app.is_some() && self.sessions[index].app != app {
                self.notice =
                    Some("Disconnect the open session before starting a different game.".into());
                cx.notify();
            } else {
                self.raise(index, window, cx);
            }
            return;
        }
        if app.is_some() {
            self.page = Page::All;
        }
        self.selected_session = None;
        let host = machine.target().to_owned();
        let scheme = theme::palette(cx).scheme;
        let choice = Choice::from_token(scheme.name()).expect("a concrete Blackbird theme");
        let activation = crate::activation::token(window);
        let measurement = self
            .sessions
            .is_empty()
            .then(crate::measure::viewer)
            .flatten();
        let measurement_started = measurement.as_ref().map(|_| started);
        let launch = session::Launch {
            host: &host,
            invited,
            view_only,
            ssh: machine.saved.is_none() && host.contains('@'),
            save_picture: self.layout.save_pictures && measurement.is_none(),
            capture_indicator: self.layout.capture_indicator,
            codec: codec.as_deref(),
            app: app.as_deref(),
            theme: choice.token(),
            background: self.appearance.background.token(),
            activation_token: activation.as_deref(),
            measurement,
        };
        let session = match session::Session::launch(launch) {
            Ok(session) => session,
            Err(error) => {
                self.journal.launcher(LauncherEvent::ViewerLaunchFailed);
                self.notice = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        let index = self.sessions.len();
        self.journal.launcher(LauncherEvent::ViewerStarted);
        self.sessions.push(Entry {
            host,
            machine,
            commands: session.commands,
            state: State::Connecting,
            stage: session::Stage::Configuration,
            stats: None,
            offer: None,
            checks: Vec::new(),
            identity: None,
            cancelled: false,
            invited,
            view_only,
            codec,
            app,
            measurement_started,
            adapter: None,
            route: RouteKind::Unknown,
            journal: Journal::default(),
        });
        self.selected_session = Some(index);
        self.clear_pin(cx);
        cx.spawn(async move |this, cx| {
            while let Ok(update) = session.updates.recv().await {
                if this
                    .update(cx, |this, cx| this.update_session(index, update, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn update_session(&mut self, index: usize, update: session::Update, cx: &mut Context<Self>) {
        use session::{EndReason, Event, Update};
        if let Update::Event(Event::ChooseFiles) = update {
            cx.activate(true);
            self.choose_files(self.sessions[index].machine.clone(), Some(index), cx);
            return;
        }
        let entry = &mut self.sessions[index];
        entry.journal.session(&update);
        let announcement = match &update {
            Update::Event(Event::FirstFrame { .. }) => Some("Connected to"),
            Update::Event(Event::Reconnecting { .. })
                if !matches!(entry.state, State::Reconnecting) =>
            {
                Some("Connection interrupted. Reconnecting to")
            }
            Update::Event(Event::Reconnected) => Some("Reconnected to"),
            Update::Event(Event::Ended { .. }) | Update::ProtocolLost | Update::Exited(_)
                if !entry.state.is_finished() =>
            {
                Some("Session ended with")
            }
            _ => None,
        };
        if let Some(announcement) = announcement {
            self.session_announcement = Some(format!("{announcement} {}.", entry.machine.name));
        }
        let asked_for_pin = matches!(entry.state, State::NeedPin);
        let mut refresh = false;
        let mut doctor = None;
        match update {
            Update::Event(Event::Hello | Event::Settings { .. } | Event::ChooseFiles) => {}
            Update::Event(Event::FileOfferChanged { offer }) => entry.offer = offer,
            Update::Event(Event::FileProgress { transfer }) => self.file_jobs.update(
                transfers::Origin::Session(index),
                entry.machine.name.clone(),
                transfer,
            ),
            Update::Event(Event::Connecting { stage }) => {
                entry.stage = stage;
                entry.state = State::Connecting;
            }
            Update::Event(Event::Waking {
                elapsed_seconds,
                limit_seconds,
            }) => {
                entry.state = State::Waking {
                    elapsed: elapsed_seconds,
                    limit: limit_seconds,
                };
            }
            Update::Event(Event::ShowPin {
                pin, fingerprint, ..
            }) => entry.state = State::ShowPin(pin, fingerprint),
            Update::Event(Event::IdentityChanged {
                expected,
                presented,
            }) => {
                entry.identity = Some((expected, presented));
            }
            Update::Event(Event::NeedPin) => entry.state = State::NeedPin,
            Update::Event(Event::FirstFrame {
                width,
                height,
                adapter,
                route,
            }) => {
                entry.adapter = adapter;
                entry.route = route;
                if let Some(started) = entry.measurement_started.take() {
                    crate::measure::first_frame(started, width, height);
                }
                entry.state = State::Open;
                refresh = true;
            }
            Update::Event(Event::Reconnected) => {
                entry.state = State::Open;
                refresh = true;
            }
            Update::Event(Event::Reconnecting { .. }) => entry.state = State::Reconnecting,
            Update::Event(Event::Stats { stats, route }) => {
                entry.stats = Some(stats);
                if route != RouteKind::Unknown {
                    entry.route = route;
                }
            }
            Update::Event(Event::CycleSession {
                forward,
                activation_token,
            }) => {
                self.cycle_session(index, forward, activation_token, cx);
                return;
            }
            Update::Event(Event::Rejected { reason })
                if self.selected_session == Some(index) || self.page == Page::Transfers =>
            {
                self.notice = Some(reason)
            }
            Update::Event(Event::Rejected { .. }) => {}
            Update::Event(Event::Ended {
                reason,
                message,
                code,
            }) => {
                let failed = matches!(reason, EndReason::Lost | EndReason::Error);
                let was_open = entry.state.presenting();
                if code == 11 {
                    entry.checks.clear();
                    if let Some(status) = self.inspections.get_mut(entry.machine.key()) {
                        status.busy = Some(true);
                    }
                }
                if failed
                    && !was_open
                    && matches!(code, 1 | 2 | 6 | 10)
                    && !entry.host.contains('@')
                {
                    doctor = Some(entry.host.clone());
                }
                entry.state = State::Finished {
                    failed,
                    code,
                    message: message.unwrap_or_else(|| {
                        match (was_open, reason) {
                            (_, EndReason::Error) => "The session failed",
                            (_, EndReason::Lost) => "The connection was lost",
                            (false, EndReason::Disconnected | EndReason::Stopped) => {
                                "Connection cancelled"
                            }
                            _ => "Disconnected",
                        }
                        .into()
                    }),
                };
                entry.stats = None;
                refresh = was_open;
            }
            Update::ProtocolLost => {
                entry.state = State::Finished {
                    failed: true,
                    code: 1,
                    message: "xv returned an unexpected session response.".into(),
                }
            }
            Update::Exited(status) if !entry.state.is_finished() => {
                entry.state = State::Finished {
                    failed: true,
                    code: 1,
                    message: match status {
                        Ok(status) => format!("xv exited unexpectedly ({status})."),
                        Err(error) => format!("Could not check the xv process: {error}"),
                    },
                };
                entry.stats = None;
                refresh = true;
            }
            Update::Exited(_) => {}
        }
        if entry.state.is_finished() {
            entry.offer = None;
            self.file_jobs
                .fail_unfinished(transfers::Origin::Session(index), "The session ended.");
        }
        if asked_for_pin
            && self.selected_session == Some(index)
            && !matches!(entry.state, State::NeedPin)
        {
            self.clear_pin(cx);
        }
        if refresh {
            self.refresh(cx);
        }
        if let Some(host) = doctor {
            self.background(
                cx,
                move || machines::doctor(&host),
                move |this, result, cx| {
                    if let Ok(checks) = result {
                        this.sessions[index].checks = checks;
                        cx.notify();
                    }
                },
            );
        }
        cx.notify();
    }

    fn clear_pin(&self, cx: &mut App) {
        self.pin.update(cx, |pin, cx| pin.set_value("", cx));
    }

    fn send(&mut self, index: usize, command: session::Command, cx: &mut Context<Self>) -> bool {
        let sent = self.sessions[index].commands.try_send(command).is_ok();
        self.notice = (!sent).then(|| "The session is unable to accept commands.".into());
        cx.notify();
        sent
    }

    fn cycle_session(
        &mut self,
        from: usize,
        forward: bool,
        activation_token: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let target = if forward {
            (from + 1..self.sessions.len())
                .chain(0..from)
                .find(|&index| self.sessions[index].state.presenting())
        } else {
            (0..from)
                .rev()
                .chain((from + 1..self.sessions.len()).rev())
                .find(|&index| self.sessions[index].state.presenting())
        };
        if let Some(index) = target {
            self.select_session(index, cx);
            self.send(index, session::Command::Raise { activation_token }, cx);
        }
    }

    fn select_session(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.selected_session != Some(index) {
            self.clear_pin(cx);
        }
        self.selected_session = Some(index);
        self.selected = Some(self.sessions[index].machine.key().to_owned());
        self.page = Page::All;
        self.show_details = true;
    }

    fn raise(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) {
        self.select_session(index, cx);
        if self.sessions[index].state.presenting() {
            self.send(
                index,
                session::Command::Raise {
                    activation_token: crate::activation::token(window),
                },
                cx,
            );
        }
        cx.notify();
    }

    fn submit_pin(&mut self, index: usize, cx: &mut Context<Self>) {
        let Ok(pin) = session::Pin::try_from(self.pin.read(cx).text().to_owned()) else {
            self.notice = Some("Enter the four digits from the invitation.".into());
            cx.notify();
            return;
        };
        if self.send(index, session::Command::Pin { pin }, cx) {
            self.clear_pin(cx);
        }
    }

    fn open_dialog(
        &mut self,
        dialog: Dialog,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.notice = None;
        if self.dialog.is_none() {
            self.return_focus = window.focused(cx);
        }
        self.dialog = Some(dialog);
        self.input
            .update(cx, |field, cx| field.set_value(value, cx));
        let focus = match self.dialog {
            Some(Dialog::Approve(_)) => {
                self.clear_pin(cx);
                self.pin
                    .read(cx)
                    .focus_handle_for_demo()
                    .unwrap_or_else(|| self.modal_focus.clone())
            }
            Some(
                Dialog::Forget(_) | Dialog::Repair(_) | Dialog::Revoke(_) | Dialog::Invite { .. },
            ) => self.modal_focus.clone(),
            _ => self
                .input
                .read(cx)
                .focus_handle_for_demo()
                .unwrap_or_else(|| self.modal_focus.clone()),
        };
        window.focus(&focus, cx);
        cx.notify();
    }

    fn dismiss_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialog.take() else {
            return;
        };
        if matches!(dialog, Dialog::Approve(_)) {
            self.clear_pin(cx);
        }
        self.notice = None;
        let focus = self.return_focus.take().unwrap_or_else(|| {
            if matches!(self.page, Page::All | Page::Nearby | Page::Games) {
                self.rows_focus.clone()
            } else {
                self.focus.clone()
            }
        });
        if let Some(window) = self.window {
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| window.focus(&focus, cx));
            });
        }
    }

    fn close_dialog(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.working {
            self.dismiss_dialog(cx);
            cx.notify();
        }
    }

    fn add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_dialog(Dialog::Add { invited: false }, "", window, cx);
        self.discover(cx);
    }

    fn submit(&mut self, view_only: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.working {
            return;
        }
        let value = self.input.read(cx).text().trim().to_owned();
        match &self.dialog {
            Some(Dialog::Add { invited }) => {
                if value.is_empty() {
                    self.notice = Some("Enter a machine name or address.".into());
                    cx.notify();
                    return;
                }
                let invited = *invited;
                self.layout.recent.retain(|addr| addr != &value);
                self.layout.recent.insert(0, value.clone());
                self.layout.recent.truncate(8);
                self.queue_save(cx);
                self.close_dialog(window, cx);
                self.page = Page::All;
                self.begin(
                    self.for_address(value),
                    invited,
                    view_only,
                    None,
                    window,
                    cx,
                );
            }
            Some(Dialog::Rename(machine) | Dialog::EditAddress(machine)) => {
                if value.is_empty() {
                    self.notice = Some("Enter a value.".into());
                    cx.notify();
                    return;
                }
                let target = machine.target().to_owned();
                let rename = matches!(self.dialog, Some(Dialog::Rename(_)));
                self.mutate(cx, move || {
                    if rename {
                        machines::rename(&target, &value)
                    } else {
                        machines::set_address(&target, &value)
                    }
                });
            }
            Some(Dialog::Forget(machine)) => {
                let target = machine.target().to_owned();
                self.mutate(cx, move || machines::forget(&target));
            }
            Some(Dialog::Repair(machine)) => {
                let machine = machine.clone();
                self.repair(machine, window, cx);
            }
            Some(Dialog::Approve(pending)) => {
                let Ok(pin) = session::Pin::try_from(self.pin.read(cx).text().to_owned()) else {
                    self.notice = Some("Enter the four digits shown on the other computer.".into());
                    cx.notify();
                    return;
                };
                let fingerprint = pending.fingerprint.clone();
                self.clear_pin(cx);
                self.server_action(cx, move || sharing::allow_pending(&fingerprint, pin));
            }
            Some(Dialog::Invite { minutes }) => {
                let minutes = *minutes;
                self.working = true;
                self.background(
                    cx,
                    move || sharing::invite(minutes),
                    move |this, result, cx| {
                        this.working = false;
                        match result {
                            Ok(pin) => {
                                this.invitation = Some((
                                    pin,
                                    Instant::now() + Duration::from_secs(u64::from(minutes) * 60),
                                ));
                                this.schedule_sharing_tick(cx);
                                this.dismiss_dialog(cx);
                                this.notice = None;
                            }
                            Err(error) => this.notice = Some(error.to_string()),
                        }
                        cx.notify();
                    },
                );
                cx.notify();
            }
            Some(Dialog::Revoke(device)) => {
                let fingerprint = device.fingerprint.clone();
                self.server_action(cx, move || sharing::revoke(&fingerprint));
            }
            None => {
                if let Some(index) = self.selected_session
                    && matches!(self.sessions[index].state, State::Finished { code: 4, .. })
                {
                    self.selected_session = None;
                    cx.notify();
                } else if let Some(index) = self.selected_session
                    && matches!(self.sessions[index].state, State::NeedPin)
                {
                    self.submit_pin(index, cx);
                } else if let Some(machine) = self.machine().cloned() {
                    self.begin(machine, false, view_only, None, window, cx);
                } else {
                    self.add(window, cx);
                }
            }
        }
    }

    fn repair(&mut self, machine: Machine, window: &Window, cx: &mut Context<Self>) {
        let target = machine.target().to_owned();
        self.working = true;
        let operation = cx
            .background_executor()
            .spawn(async move { machines::forget(&target) });
        cx.spawn_in(window, async move |this, cx| {
            let result = operation.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |this, cx| {
                    this.working = false;
                    match result {
                        Ok(()) => {
                            this.saved
                                .retain(|saved| saved.fingerprint != machine.key());
                            this.close_dialog(window, cx);
                            this.update_rows();
                            this.begin(
                                Machine {
                                    saved: None,
                                    ..machine
                                },
                                false,
                                false,
                                None,
                                window,
                                cx,
                            );
                            this.refresh(cx);
                        }
                        Err(error) => this.notice = Some(error.to_string()),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
        cx.notify();
    }

    fn mutate(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce() -> std::io::Result<()> + Send + 'static,
    ) {
        self.working = true;
        self.notice = None;
        self.background(cx, work, |this, result, cx| {
            this.working = false;
            match result {
                Ok(()) => {
                    this.dismiss_dialog(cx);
                    this.refresh(cx);
                }
                Err(error) => this.notice = Some(error.to_string()),
            }
            cx.notify();
        });
        cx.notify();
    }
}
