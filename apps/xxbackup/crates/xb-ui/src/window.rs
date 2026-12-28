// Ported from xxtract crates/xt-ui/src/window.rs @ 2a7f19a07d; keep in step.

use crate::{
    APP_ID,
    assets::Icon,
    bb,
    editor::Editor,
    gallery,
    guide::{Guide, Wish},
    jobs::Shown,
    link::{Connection, Model, Scope, Started},
    overview::Range,
    protect,
    restore::{self, Restorer},
    say,
    search::{self, Search},
    settings::SettingsPage,
    snapshots::{Browser, Wanted},
    storage::{Storage, Task},
    storage_dialog::{self, StorageDialog},
    theme::{self, Palette},
};
use blackbird::{csd, scale::px, widgets};
use gpui::{
    App, Bounds, Context, Div, Entity, FocusHandle, Focusable, FontWeight, MouseButton, Render,
    Role, Subscription, TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, div, prelude::*, size, svg,
};
use jiff::Timestamp;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Shell,
    Gallery,
}

gpui::actions!(
    xxbackup,
    [
        FocusNext,
        FocusPrevious,
        CloseWindow,
        CloseDialog,
        StartSearch,
        BackUp,
        ShowKeys
    ]
);

/// The sections that a key opens: Ctrl and the number of its place.
const SECTIONS: [&str; 7] = [
    "Overview",
    "Plans",
    "Snapshots",
    "Restore",
    "Repositories",
    "Jobs",
    "Settings",
];

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = xxbackup, no_json)]
struct Open(usize);

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys(mkit::text_field::default_key_bindings());
    cx.bind_keys(mkit::text_area::default_key_bindings());
    cx.bind_keys(mkit::switch::default_key_bindings());
    cx.bind_keys([
        gpui::KeyBinding::new("tab", FocusNext, Some("Xxbackup")),
        gpui::KeyBinding::new("shift-tab", FocusPrevious, Some("Xxbackup")),
        gpui::KeyBinding::new("escape", CloseDialog, Some("Xxbackup")),
        gpui::KeyBinding::new("ctrl-f", StartSearch, Some("Xxbackup")),
        gpui::KeyBinding::new("ctrl-b", BackUp, Some("Xxbackup")),
        gpui::KeyBinding::new("f1", ShowKeys, Some("Xxbackup")),
        gpui::KeyBinding::new("ctrl-w", CloseWindow, Some("Xxbackup")),
    ]);
    cx.bind_keys(
        (0..SECTIONS.len()).map(|at| {
            gpui::KeyBinding::new(&format!("ctrl-{}", at + 1), Open(at), Some("Xxbackup"))
        }),
    );
}

fn options(mode: Mode, cx: &App) -> WindowOptions {
    let title = match mode {
        Mode::Shell => "xxbackup",
        Mode::Gallery => "xxbackup — Component gallery",
    };
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1440.), px(900.)),
            cx,
        ))),
        window_min_size: Some(size(px(960.), px(600.))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_decorations: Some(WindowDecorations::Client),
        window_background: WindowBackgroundAppearance::Transparent,
        app_id: Some(APP_ID.into()),
        ..Default::default()
    }
}

pub fn open_window(mode: Mode, scope: Scope, cx: &mut App) -> gpui::Result<()> {
    let model = match mode {
        Mode::Shell => Model::connect(scope, cx),
        Mode::Gallery => cx.new(|_| Model::empty()),
    };
    let _window = cx.open_window(options(mode, cx), |window, cx| {
        cx.new(|cx| MainWindow::new(mode, model, window, cx))
    })?;
    #[cfg(feature = "shots")]
    crate::shots::follow(_window, cx);
    Ok(())
}

pub(crate) struct MainWindow {
    focus: FocusHandle,
    mode: Mode,
    pub(crate) section: &'static str,
    pub(crate) last_button: Option<&'static str>,
    pub(crate) model: Entity<Model>,
    pub(crate) range: Range,
    /// The job whose view is open.
    pub(crate) shown: Option<Shown>,
    pub(crate) editor: Option<(Entity<Editor>, Subscription)>,
    pub(crate) search: Entity<Search>,
    /// The section from which somebody began to search.
    before: &'static str,
    /// Of snapshots, once somebody has looked at them.
    pub(crate) browser: Option<(Entity<Browser>, Subscription)>,
    pub(crate) restorer: Option<(Entity<Restorer>, Subscription)>,
    /// Of repositories, once somebody has looked at them.
    pub(crate) storage: Option<(Entity<Storage>, Subscription)>,
    pub(crate) storage_dialog: Option<(Entity<StorageDialog>, [Subscription; 2])>,
    pub(crate) settings: Option<Entity<SettingsPage>>,
    pub(crate) guide: Option<(Entity<Guide>, Subscription)>,
    /// The guide opens by itself only once.
    offered: bool,
    /// The shortcuts are open.
    pub(crate) sheet: bool,
    /// Of the dialog that is open.
    pub(crate) dialog: FocusHandle,
    /// A dialog opened or closed, and the keyboard has to follow.
    pub(crate) refocus: bool,
    _subscriptions: [Subscription; 3],
}

impl MainWindow {
    pub(crate) fn new(
        mode: Mode,
        model: Entity<Model>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let search = {
            let model = model.clone();
            cx.new(|cx| Search::new(model, cx))
        };
        let _subscriptions = [
            cx.subscribe(&search, |this, _, wish: &search::Wish, cx| match wish {
                search::Wish::Show(true) => this.go("Search", cx),
                search::Wish::Show(false) => {
                    if this.section == "Search" {
                        this.go(this.before, cx);
                    }
                }
                search::Wish::Open {
                    repository,
                    snapshot,
                    found,
                } => {
                    this.go("Snapshots", cx);
                    if let Some((browser, _)) = &this.browser {
                        browser.update(cx, |browser, cx| {
                            browser.reveal(repository, snapshot, &found.entry, cx);
                        });
                    }
                }
                search::Wish::Restore(wanted) => this.restore(wanted, cx),
            }),
            cx.observe(&model, |this, model, cx| {
                let model = model.read(cx);
                let none = model.plans.plans.is_empty()
                    && model.plans.broken.is_empty()
                    && model.repositories.is_empty();
                if model.known && !this.offered {
                    this.offered = true;
                    if none && this.section == "Overview" && !this.is_open() {
                        this.go("Set up", cx);
                    }
                }
                cx.notify();
            }),
            cx.subscribe(&model, |this, _, started: &Started, cx| {
                this.show_job(started.0, cx);
            }),
        ];
        Self {
            focus,
            mode,
            section: "Overview",
            last_button: None,
            model,
            range: Range::Day,
            shown: None,
            editor: None,
            search,
            before: "Overview",
            browser: None,
            restorer: None,
            storage: None,
            storage_dialog: None,
            settings: None,
            guide: None,
            offered: false,
            sheet: false,
            dialog: cx.focus_handle(),
            refocus: false,
            _subscriptions,
        }
    }

    pub(crate) fn go(&mut self, section: &'static str, cx: &mut Context<Self>) {
        if section == "Search" && self.section != section {
            self.before = self.section;
        }
        self.section = section;
        if section == "Snapshots" && self.browser.is_none() {
            let model = self.model.clone();
            let browser = cx.new(|cx| Browser::new(model, cx));
            let wanted = cx.subscribe(&browser, |this, _, wanted: &Wanted, cx| {
                this.restore(wanted, cx);
            });
            self.browser = Some((browser, wanted));
        }
        if section == "Set up" && self.guide.is_none() {
            let model = self.model.clone();
            let guide = cx.new(|cx| Guide::new(model, cx));
            let wish = cx.subscribe(&guide, |this, _, wish: &Wish, cx| match wish {
                Wish::Dialog(task, begin) => {
                    this.manage(task.clone(), cx);
                    if let (Some((dialog, _)), Some((name, url))) = (&this.storage_dialog, begin) {
                        dialog.update(cx, |it, cx| it.begin(name, url, cx));
                    }
                }
                Wish::Leave => {
                    this.guide = None;
                    this.go("Overview", cx);
                }
            });
            self.guide = Some((guide, wish));
        }
        if section == "Settings" {
            match &self.settings {
                Some(settings) => settings.update(cx, |it, cx| it.load(cx)),
                None => {
                    let model = self.model.clone();
                    self.settings = Some(cx.new(|cx| SettingsPage::new(model, cx)));
                }
            }
        }
        if section == "Repositories" && self.storage.is_none() {
            let model = self.model.clone();
            let storage = cx.new(|cx| Storage::new(model, cx));
            let task = cx.subscribe(&storage, |this, _, task: &Task, cx| {
                this.manage(task.clone(), cx);
            });
            self.storage = Some((storage, task));
        }
        cx.notify();
    }

    /// Open the dialog for something that can be done with a repository.
    pub(crate) fn manage(&mut self, task: Task, cx: &mut Context<Self>) {
        if self.is_open() {
            return;
        }
        let model = self.model.clone();
        let dialog = cx.new(|cx| StorageDialog::new(model, task, cx));
        let closed = cx.subscribe(&dialog, |this, _, closed: &storage_dialog::Closed, cx| {
            this.storage_dialog = None;
            this.refocus = true;
            if let Some((guide, _)) = &this.guide
                && this.section == "Set up"
            {
                let made = closed.0.clone();
                guide.update(cx, |guide, cx| guide.changed(made, cx));
            }
            if let Some((storage, _)) = &this.storage {
                let made = closed.0.clone();
                storage.update(cx, |storage, cx| storage.changed(made, cx));
            }
            cx.notify();
        });
        let moved = cx.subscribe(&dialog, |this, _, _: &storage_dialog::Moved, cx| {
            this.refocus = true;
            cx.notify();
        });
        self.storage_dialog = Some((dialog, [closed, moved]));
        self.refocus = true;
        cx.notify();
    }

    fn restore(&mut self, wanted: &Wanted, cx: &mut Context<Self>) {
        if self.is_open() {
            return;
        }
        let (model, wanted) = (self.model.clone(), wanted.clone());
        let restorer = cx.new(|cx| Restorer::new(model, wanted, cx));
        let closed = cx.subscribe(&restorer, |this, _, _: &restore::Closed, cx| {
            this.restorer = None;
            this.refocus = true;
            cx.notify();
        });
        self.restorer = Some((restorer, closed));
        self.refocus = true;
        cx.notify();
    }

    /// From anywhere: what is chosen in the snapshots, once they are there.
    fn start_restore(&mut self, cx: &mut Context<Self>) {
        match &self.browser {
            Some((browser, _)) if self.section == "Snapshots" => {
                browser.update(cx, |browser, cx| browser.restore(false, cx));
            }
            _ => self.go("Snapshots", cx),
        }
    }

    /// Whether there is a dialog.
    fn is_open(&self) -> bool {
        self.sheet
            || self.shown.is_some()
            || self.editor.is_some()
            || self.restorer.is_some()
            || self.storage_dialog.is_some()
    }

    /// To the next control. What is behind a dialog is not among them.
    fn step(&self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.is_open();
        let editor = self.editor.as_ref().map(|(editor, _)| editor.clone());
        if let Some(editor) = &editor {
            editor.update(cx, |editor, cx| editor.swap_focus(true, window, cx));
        }
        // There are fewer controls than this, so it ends in any case.
        for _ in 0..500 {
            if forward {
                window.focus_next(cx);
            } else {
                window.focus_prev(cx);
            }
            if !open || self.dialog.contains_focused(window, cx) {
                break;
            }
        }
        if let Some(editor) = &editor {
            editor.update(cx, |editor, cx| editor.swap_focus(false, window, cx));
        }
    }

    /// What a control does with this window.
    pub(crate) fn act(
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let view = cx.weak_entity();
        move |window, cx| {
            let _ = view.update(cx, |this, cx| action(this, window, cx));
        }
    }

    fn sidebar(&self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let running = model.running().count();
        let waiting = model.active().count() - running;
        let some = |number: usize| (number > 0).then(|| say::count(number as u64));
        let counts = [
            ("Plans", some(model.plans.plans.len())),
            ("Repositories", some(model.repositories.len())),
            (
                "Jobs",
                match (running, waiting) {
                    (0, 0) => None,
                    (0, _) => Some(format!("{waiting} waiting")),
                    _ => Some(format!("{running} running")),
                },
            ),
        ];
        let rules = protect::worst(&model.plans.plans, &model.repositories, &model.history);
        let (score, worst) = match &rules {
            Some(rules) => (
                protect::score(rules),
                rules
                    .iter()
                    .rev()
                    .max_by_key(|rule| rule.grade)
                    .map(|rule| match rule.grade {
                        protect::Grade::Met => (p.text_dim, "All rules are met".into()),
                        _ => (
                            p.status_warn,
                            format!("{} {}", rule.number, rule.title.to_lowercase()),
                        ),
                    }),
            ),
            None => (0, None),
        };
        let assessed = rules.is_some();
        let (tint, why) = worst.unwrap_or((p.text_dim, "Protection not assessed".into()));
        let mut nav = div()
            .id("sidebar")
            .debug_selector(|| "sidebar".into())
            .role(Role::Navigation)
            .aria_label("Sections")
            .flex()
            .flex_col()
            .flex_none()
            .w(px(220.))
            .h_full()
            .px(px(8.))
            .gap(px(2.))
            .bg(p.bg_sidebar)
            .child(
                row()
                    .h(px(60.))
                    .flex_none()
                    .px(px(8.))
                    .gap(px(10.))
                    .on_mouse_down(MouseButton::Left, drag)
                    .child(
                        div()
                            .size(px(15.))
                            .border_2()
                            .border_color(p.accent)
                            .rounded(px(4.)),
                    )
                    .child(
                        div()
                            .text_color(p.text_primary)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("xxbackup"),
                    ),
            );
        for (group, label, icon) in [
            (Some("Protect"), "Overview", Icon::Overview),
            (None, "Plans", Icon::Plans),
            (None, "Snapshots", Icon::Snapshots),
            (None, "Restore", Icon::Restore),
            (Some("Storage"), "Repositories", Icon::Repositories),
            (None, "Jobs", Icon::Jobs),
            (Some("Fleet"), "Hosts", Icon::Hosts),
            (None, "Reports", Icon::Reports),
            (None, "Settings", Icon::Settings),
        ] {
            if let Some(group) = group {
                nav = nav.child(
                    div()
                        .flex_none()
                        .px(px(8.))
                        .pb(px(4.))
                        .when(group != "Protect", |d| d.mt(px(14.)))
                        .text_color(p.text_muted)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(group),
                );
            }
            let selected = self.section == label;
            let fg = if selected {
                p.text_primary
            } else {
                p.text_muted
            };
            let item = row()
                .id(label)
                .debug_selector(|| label.into())
                .role(Role::Button)
                .aria_label(label)
                .aria_selected(selected)
                .flex_none()
                .h(px(p.h_row))
                .px(px(8.))
                .gap(px(9.))
                .rounded(px(p.radius_control))
                .text_color(fg)
                .font_weight(FontWeight::MEDIUM)
                .when(selected, |d| d.bg(theme::selected()))
                .when(!selected, |d| d.hover(|s| s.bg(theme::hover())))
                .child(svg().path(icon.path()).size(px(16.)).text_color(fg))
                .child(label)
                .children(
                    counts
                        .iter()
                        .filter(|(of, _)| *of == label)
                        .filter_map(|(_, count)| count.clone())
                        .map(|count| {
                            row()
                                .ml_auto()
                                .gap(px(6.))
                                .text_size(px(11.))
                                .text_color(p.text_dim)
                                .when(label == "Jobs" && running > 0, |d| {
                                    let dot = bb::Dot::Downloading;
                                    d.child(bb::status_dot("jobs-dot", "Running", dot, p))
                                })
                                .child(count)
                        }),
                );
            let go = Self::act(cx, move |this, _, cx| this.go(label, cx));
            nav = nav.child(bb::activate(item, p, go));
        }
        nav.child(div().flex_1()).child(
            div()
                .mx(px(4.))
                .mb(px(14.))
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .border_1()
                .border_color(p.border_default)
                .rounded(px(p.radius_card))
                .child(
                    row()
                        .justify_between()
                        .text_color(p.text_secondary)
                        .child("3-2-1-1-0")
                        .child(div().text_color(p.text_dim).child(if assessed {
                            format!("{score} / 5")
                        } else {
                            "— / 5".into()
                        })),
                )
                .child(bb::progress(
                    "score",
                    "Rules that are met",
                    score as f32 / 5.,
                    if score == 5 {
                        bb::Progress::Complete
                    } else {
                        bb::Progress::Active
                    },
                    bb::ProgressStyle {
                        thin: true,
                        show_text: false,
                    },
                    p,
                ))
                .child(div().text_size(px(11.)).text_color(tint).child(why)),
        )
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.refocus) {
            let open = self.is_open();
            window.focus(if open { &self.dialog } else { &self.focus }, cx);
        }
        let p = theme::palette(cx);
        let shell = self.mode == Mode::Shell;
        let panel = div()
            .id("panel")
            .debug_selector(|| "panel".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .my(px(8.))
            .mr(px(8.))
            .when(!shell, |d| d.ml(px(8.)))
            .border_1()
            .border_color(p.border_default)
            .rounded(px(p.radius_panel))
            .overflow_hidden()
            .bg(p.bg_panel)
            .child(self.titlebar(window, p, cx))
            .when(shell, |d| {
                d.children(self.problem(p, cx))
                    .child(self.content(p, cx))
                    .child(self.status(p, cx))
            })
            .when(!shell, |d| {
                d.child(gallery::gallery(self.last_button, p, cx))
            });
        let content = div()
            .id("main-window")
            .size_full()
            .flex()
            .bg(p.bg_canvas)
            .font_family(p.font)
            .text_size(px(theme::BODY_SIZE))
            .line_height(px(theme::BODY_LINE_HEIGHT))
            .text_color(p.text_body)
            .track_focus(&self.focus)
            .tab_group()
            .tab_stop(false)
            .key_context("Xxbackup")
            .on_action(cx.listener(|this, _: &FocusNext, w, cx| this.step(true, w, cx)))
            .on_action(cx.listener(|this, _: &FocusPrevious, w, cx| this.step(false, w, cx)))
            .on_action(cx.listener(|this, _: &StartSearch, w, cx| {
                if !this.is_open() {
                    let field = this.search.read(cx).field.clone();
                    w.focus(&field.focus_handle(cx), cx);
                }
            }))
            .on_action(cx.listener(|this, open: &Open, _, cx| {
                if !this.is_open() {
                    this.go(SECTIONS[open.0], cx);
                }
            }))
            .on_action(cx.listener(|this, _: &BackUp, _, cx| {
                if !this.is_open() {
                    this.back_up(cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ShowKeys, _, cx| this.show_keys(cx)))
            .on_action(|_: &CloseWindow, w, _| w.remove_window())
            .on_action(cx.listener(|this, _: &CloseDialog, _, cx| {
                if let Some((dialog, _)) = &this.storage_dialog {
                    dialog.update(cx, |dialog, cx| dialog.leave(cx));
                    return;
                }
                match (&this.editor, &this.restorer) {
                    (Some((editor, _)), _) => editor.update(cx, |editor, cx| editor.leave(cx)),
                    (_, Some((restorer, _))) => restorer.update(cx, |it, cx| it.leave(cx)),
                    _ => {
                        this.sheet = false;
                        this.shown = None;
                        this.refocus = true;
                    }
                }
                cx.notify();
            }))
            .when(shell, |d| d.child(self.sidebar(p, cx)))
            .child(panel)
            .children(self.job_dialog(p, cx))
            .children(self.plan_dialog())
            .children(self.restore_dialog())
            .children(self.storage_dialog())
            .children(self.sheet_dialog(p, cx));
        csd::decorate(content.into_any_element(), csd::Frame::of(&p), window, cx)
    }
}

pub(crate) fn row() -> Div {
    div().flex().items_center()
}

fn drag(event: &gpui::MouseDownEvent, window: &mut Window, _: &mut App) {
    match event.click_count {
        1 => window.start_window_move(),
        2 => window.zoom_window(),
        _ => {}
    }
}

impl MainWindow {
    fn titlebar(&self, window: &Window, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let (mode, section) = (self.mode, self.section);
        let model = self.model.read(cx);
        let (dot, words, short) = match &model.connection {
            Connection::Online(welcome) => (
                bb::Dot::Seeding,
                if welcome.system {
                    "xxbackupd · this computer"
                } else {
                    "xxbackupd · this user"
                },
                "Online",
            ),
            Connection::Connecting => (bb::Dot::Checking, "xxbackupd · connecting", "Connecting"),
            Connection::Offline(_) => (bb::Dot::Stopped, "xxbackupd · offline", "Offline"),
        };
        let compact = window.viewport_size().width < px(1120.);
        let (maximize, glyph) = if window.is_maximized() {
            ("Restore window", "restore-window")
        } else {
            ("Maximize window", "maximize")
        };
        row()
            .id("titlebar")
            .debug_selector(|| "titlebar".into())
            .h(px(p.h_native_toolbar))
            .flex_none()
            .gap(px(10.))
            .px(px(12.))
            .border_b_1()
            .border_color(p.border_default)
            .bg(p.bg_toolbar)
            .on_mouse_down(MouseButton::Left, drag)
            .when(mode == Mode::Gallery, |d| {
                d.child(div().font_weight(FontWeight::SEMIBOLD).child("xxbackup"))
                    .child(div().text_color(p.text_dim).child("/"))
                    .child("Component gallery")
                    .child(div().flex_1())
            })
            .when(mode == Mode::Shell, |d| {
                d.child(
                    div()
                        .flex_none()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(section),
                )
                .child(
                    row()
                        .flex_none()
                        .gap(px(6.))
                        .px(px(10.))
                        .h(px(26.))
                        .rounded(px(p.radius_native))
                        .bg(p.bg_control)
                        .border_1()
                        .border_color(p.border_control)
                        .text_color(p.text_muted)
                        .child(bb::status_dot("daemon-dot", short, dot, p))
                        .child(if compact { short } else { words }),
                )
                .child(
                    div()
                        .id("search")
                        .debug_selector(|| "search".into())
                        .role(Role::Search)
                        .on_mouse_down(MouseButton::Left, widgets::stop)
                        .on_click(cx.listener(|this, _, _, cx| {
                            // Back to what was found before.
                            if !this.search.read(cx).field.read(cx).text().is_empty() {
                                this.go("Search", cx);
                            }
                        }))
                        .relative()
                        .flex_1()
                        .flex_basis(px(300.))
                        .min_w(px(80.))
                        .max_w(px(560.))
                        .child(self.search.read(cx).field.clone())
                        .child(
                            svg()
                                .path(Icon::Search.path())
                                .absolute()
                                .left(px(8.))
                                .top(px(6.))
                                .size(px(14.))
                                .text_color(p.text_muted),
                        ),
                )
                .child(div().min_w(px(8.)).flex_grow_1())
                .child(self.back_up_button(p, cx))
                .child(bb::activate(
                    bb::button("restore", "Restore…", bb::Button::Default, true, p),
                    p,
                    Self::act(cx, |this, _, cx| this.start_restore(cx)),
                ))
            })
            .child(
                row()
                    .gap(px(4.))
                    .flex_none()
                    .child(widgets::window_control(
                        "minimize",
                        "Minimize window",
                        "minimize",
                        p,
                        |w, _| w.minimize_window(),
                    ))
                    .child(widgets::window_control(
                        "maximize",
                        maximize,
                        glyph,
                        p,
                        |w, _| w.zoom_window(),
                    ))
                    .child(widgets::window_control(
                        "close",
                        "Close window",
                        "close",
                        p,
                        |w, _| w.remove_window(),
                    )),
            )
    }

    fn show_keys(&mut self, cx: &mut Context<Self>) {
        if !self.is_open() {
            self.sheet = true;
            self.refocus = true;
            cx.notify();
        }
    }

    /// Runs the only plan, or shows all of them.
    fn back_up(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        if !model.is_online() {
            return;
        }
        if let [only] = model.plans.plans.as_slice() {
            let name = only.plan.name.clone();
            self.model.update(cx, |model, cx| model.run_plan(name, cx));
        } else {
            self.go("Plans", cx);
        }
    }

    fn back_up_button(&self, p: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let model = self.model.read(cx);
        if !model.is_online() || model.plans.plans.is_empty() {
            let why = if model.is_online() {
                "There is no plan yet"
            } else {
                "The backup service is not running"
            };
            let button = bb::button("backup", "Back up now", bb::Button::Disabled, true, p);
            return widgets::unavailable(button.text_color(p.text_dim), "Back up now", why)
                .into_any_element();
        }
        let button = bb::button("backup", "Back up now", bb::Button::Default, true, p);
        let act = Self::act(cx, |this, _, cx| this.back_up(cx));
        bb::activate(button, p, act).into_any_element()
    }

    /// Why the last request failed.
    fn problem(&self, p: Palette, cx: &Context<Self>) -> Option<impl IntoElement> {
        let problem = self.model.read(cx).problem.clone()?;
        let close = Self::act(cx, |this, _, cx| {
            this.model.update(cx, |model, cx| {
                model.problem = None;
                cx.notify();
            });
        });
        Some(
            row()
                .id("problem")
                .debug_selector(|| "problem".into())
                .role(Role::Alert)
                .aria_label(problem.clone())
                .flex_none()
                .gap(px(10.))
                .px(px(14.))
                .py(px(6.))
                .bg(p.error_tint)
                .text_color(p.error_text)
                .child(div().flex_1().min_w_0().child(problem))
                .child(bb::activate(
                    bb::button("dismiss", "Dismiss", bb::Button::Ghost, false, p),
                    p,
                    close,
                )),
        )
    }

    fn content(&self, p: Palette, cx: &Context<Self>) -> gpui::AnyElement {
        let model = self.model.read(cx);
        match &model.connection {
            // What was known stays readable only while it is right.
            Connection::Offline(why) => return self.offline(why, p, cx).into_any_element(),
            Connection::Connecting => {
                let text = "Looking for the backup service";
                return empty(Icon::Repositories, text, None, p).into_any_element();
            }
            Connection::Online(_) => {}
        }
        let later = |icon, text: &str| {
            let title = format!("{} comes later", self.section);
            empty(icon, title, Some(text.into()), p).into_any_element()
        };
        match self.section {
            "Overview" => self.overview(p, cx).into_any_element(),
            "Plans" => self.plans(p, cx).into_any_element(),
            "Jobs" => self.jobs(p, cx).into_any_element(),
            "Snapshots" => match &self.browser {
                Some((browser, _)) => browser.clone().into_any_element(),
                None => div().into_any_element(),
            },
            "Search" => self.search.clone().into_any_element(),
            "Restore" => {
                let text = "Choose files or a folder in a snapshot. Before anything is written \
                            you see what a restore would do.";
                let title = "Bring files back";
                let button = bb::button(
                    "open-snapshots",
                    "Choose a snapshot",
                    bb::Button::Primary,
                    true,
                    p,
                );
                let act = Self::act(cx, |this, _, cx| this.go("Snapshots", cx));
                empty(Icon::Restore, title, Some(text.into()), p)
                    .child(row().mt(px(10.)).child(bb::activate(button, p, act)))
                    .into_any_element()
            }
            "Repositories" => match &self.storage {
                Some((storage, _)) => storage.clone().into_any_element(),
                None => div().into_any_element(),
            },
            "Set up" => match &self.guide {
                Some((guide, _)) => guide.clone().into_any_element(),
                None => div().into_any_element(),
            },
            "Settings" => match &self.settings {
                Some(settings) => settings.clone().into_any_element(),
                None => div().into_any_element(),
            },
            _ => later(Icon::Hosts, "It belongs to the console for many computers."),
        }
    }

    fn offline(&self, why: &str, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let buttons = self.model.read(cx).starts().into_iter().enumerate();
        let buttons = buttons.map(|(index, (system, label))| {
            let variant = if index == 0 {
                bb::Button::Primary
            } else {
                bb::Button::Default
            };
            let act = Self::act(cx, move |this, _, cx| {
                this.model
                    .update(cx, |model, cx| model.start_service(system, cx));
            });
            bb::activate(bb::button(label, label, variant, true, p), p, act)
        });
        let title = "The backup service is not running";
        empty(Icon::Repositories, title, Some(why.to_owned()), p)
            .child(row().mt(px(10.)).gap(px(8.)).children(buttons))
    }

    fn status(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let model = self.model.read(cx);
        let now = Timestamp::now();
        let server = match &model.connection {
            Connection::Online(welcome) => welcome.server.clone(),
            Connection::Connecting => "Looking for the backup service".into(),
            Connection::Offline(_) => "The backup service is not running".into(),
        };
        let next = model.plans.plans.iter().filter_map(|status| {
            let next = say::parse(status.next.as_deref()?)?;
            Some((next.max(now), &status.plan.name))
        });
        let next = next.min().filter(|_| model.is_online()).map_or_else(
            || "Next run  —".into(),
            |(time, plan)| format!("Next: {plan} at {}", say::moment(time, now)),
        );
        let upload = model.upload().map_or_else(
            || "↑  —".into(),
            |rate| format!("↑  {}/s", say::size(rate as u64)),
        );
        row()
            .id("statusbar")
            .debug_selector(|| "statusbar".into())
            .role(Role::Status)
            .aria_label(server.clone())
            .h(px(28.))
            .flex_none()
            .px(px(14.))
            .gap(px(14.))
            .border_t_1()
            .border_color(p.accent)
            .text_size(px(11.5))
            .text_color(p.text_dim)
            .child(server)
            .child(next)
            .child(div().flex_1())
            .child(bb::activate(
                div()
                    .id("show-keys")
                    .debug_selector(|| "show-keys".into())
                    .role(Role::Button)
                    .aria_label("Keyboard shortcuts")
                    .rounded(px(2.))
                    .hover(|s| s.text_color(p.text_secondary))
                    .child("Shortcuts  F1"),
                p,
                Self::act(cx, |this, _, cx| this.show_keys(cx)),
            ))
            .child(div().text_color(p.rate_up).child(upload))
    }
}

pub(crate) fn empty(
    icon: Icon,
    title: impl Into<gpui::SharedString>,
    text: Option<String>,
    p: Palette,
) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(8.))
        .px(px(24.))
        .text_color(p.text_muted)
        .child(
            svg()
                .path(icon.path())
                .size(px(36.))
                .mb(px(6.))
                .text_color(p.text_faint),
        )
        .child(
            div()
                .text_size(px(17.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.text_primary)
                .child(title.into()),
        )
        .children(text)
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use crate::link::{
        Event,
        tests::{job, online},
    };
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    fn measure(
        cx: &mut VisualTestContext,
        selector: &'static str,
        width: Option<f32>,
        height: f32,
    ) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing {selector}"));
        let near = |actual: gpui::Pixels, expected: f32| {
            assert!(
                (f32::from(actual) - expected).abs() <= 1.,
                "{selector}: {actual:?} vs {expected}"
            );
        };
        near(bounds.size.height, height);
        if let Some(width) = width {
            near(bounds.size.width, width);
        }
    }

    fn shell(event: Event, window: &mut Window, cx: &mut Context<MainWindow>) -> MainWindow {
        let model = cx.new(|_| {
            let mut model = Model::empty();
            model.apply(event);
            model
        });
        MainWindow::new(Mode::Shell, model, window, cx)
    }

    #[gpui::test]
    fn shell_frame_and_navigation(cx: &mut TestAppContext) {
        cx.update(|app| {
            crate::init(app).unwrap();
            let options = options(Mode::Shell, app);
            assert_eq!(options.app_id.as_deref(), Some(APP_ID));
            assert!(matches!(
                options.window_decorations,
                Some(WindowDecorations::Client)
            ));
            assert_eq!(
                options.window_bounds.unwrap().get_bounds().size,
                size(px(1440.), px(900.))
            );
            assert_eq!(options.window_min_size, Some(size(px(960.), px(600.))));
        });
        let (view, cx) = cx.add_window_view(|w, cx| shell(online(Vec::new()), w, cx));
        for (width, height) in [(1440., 900.), (960., 600.)] {
            cx.simulate_resize(size(px(width), px(height)));
            measure(cx, "titlebar", None, 52.);
            measure(cx, "statusbar", None, 28.);
            measure(cx, "Overview", Some(204.), 28.);
            for selector in ["minimize", "maximize", "close"] {
                measure(cx, selector, Some(28.), 26.);
            }
            let panel = cx.debug_bounds("panel").unwrap();
            let search = cx.debug_bounds("search").unwrap();
            let close = cx.debug_bounds("close").unwrap();
            assert!(search.size.width >= px(80.));
            assert!(close.right() < panel.right());
            assert!(cx.debug_bounds("Settings").unwrap().bottom() < panel.bottom());
        }
        let plans = cx.debug_bounds("Plans").unwrap();
        cx.simulate_click(plans.center(), Modifiers::default());
        assert_eq!(view.read_with(cx, |view, _| view.section), "Plans");
    }

    fn click(cx: &mut VisualTestContext, id: &'static str) {
        cx.run_until_parked();
        let bounds = cx.debug_bounds(id).unwrap_or_else(|| panic!("no {id}"));
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn without_a_service_it_can_be_started(cx: &mut TestAppContext) {
        cx.update(|app| crate::init(app).unwrap());
        let (view, cx) = cx.add_window_view(|w, cx| shell(online(Vec::new()), w, cx));
        cx.simulate_resize(size(px(1440.), px(900.)));
        assert!(cx.debug_bounds("overview").is_some());
        let model = view.read_with(cx, |view, _| view.model.clone());
        // The service goes away under the window, and comes back.
        for (event, there) in [
            (Event::Offline("connection refused".into()), false),
            (online(Vec::new()), true),
        ] {
            model.update(cx, |model, cx| {
                model.apply(event);
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(cx.debug_bounds("overview").is_some(), there);
            let start = model.read_with(cx, |model, _| model.starts()[0].1);
            assert_eq!(cx.debug_bounds(start).is_some(), !there);
        }
    }

    #[gpui::test]
    fn a_job_opens_and_its_cancel_shows_at_once(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(|app| crate::init(app).unwrap());
        // A service that takes its time to answer.
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        let _silent = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let mut event = online(vec![job(7, xb_proto::State::Running)]);
        if let Event::Online(path, ..) = &mut event {
            *path = socket;
        }
        let (view, cx) = cx.add_window_view(|w, cx| shell(event, w, cx));
        cx.simulate_resize(size(px(1440.), px(900.)));
        let model = view.read_with(cx, |view, _| view.model.clone());
        click(cx, "Jobs");
        click(cx, "active-7");
        let bounds = cx.debug_bounds("job").unwrap();
        assert_eq!(bounds.size, size(px(820.), px(640.)));
        // The page behind it gets no clicks.
        let place = bounds.origin + gpui::point(px(300.), px(10.));
        cx.simulate_click(place, Modifiers::default());
        assert!(view.read_with(cx, |view, _| view.shown.is_some()));
        // It shows before the service answers.
        let cancel = cx.debug_bounds("cancel-job").unwrap();
        cx.simulate_click(cancel.center(), Modifiers::default());
        assert!(model.read_with(cx, |model, _| model.cancelling.contains(&7)));
        cx.simulate_keystrokes("escape");
        assert!(view.read_with(cx, |view, _| view.shown.is_none()));
        assert!(cx.debug_bounds("job").is_none());
    }

    /// Let the service answer, which is not in the time of the test.
    #[track_caller]
    fn until(cx: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
        // Long, for a computer that has much else to do.
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(60) {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(250));
            cx.run_until_parked();
            if done(cx) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("it took too long");
    }

    #[gpui::test]
    fn snapshots_are_browsed(cx: &mut TestAppContext) {
        use serde_json::json;
        use xb_proto::Call;

        cx.executor().allow_parking();
        cx.update(|app| crate::init(app).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        let snapshot = |id: &str, time: &str, previous: Option<&str>| {
            json!({"id": id, "time": time, "host": "here", "paths": ["/home"],
                   "tags": ["plan:home"], "previous": previous})
        };
        let all = json!([
            snapshot("new", "2026-12-25T10:00:00Z", Some("old")),
            snapshot("old", "2026-12-24T10:00:00Z", None),
        ]);
        let file = |name: &str, size: u64| json!({"name": name, "kind": "file", "size": size});
        crate::link::tests::service(&socket, move |call| match call {
            Call::Repositories => json!([{"name": "nas", "url": "/nas"}]),
            Call::Snapshots { .. } => all.clone(),
            Call::Folder { path, after, .. } => match (&*path.text(), after) {
                ("/home", None) => {
                    json!({"entries": [{"name": "docs", "kind": "dir"}], "more": true})
                }
                ("/home", Some(last)) => {
                    assert_eq!(last.text(), "docs");
                    json!({"entries": [file("a", 5)], "more": false})
                }
                ("/home/docs", _) => json!({"entries": [file("b", 7)], "more": false}),
                (path, _) => panic!("{path}"),
            },
            Call::Changes { deep: true, .. } => {
                json!({"entries": [
                    {"name": "/home/gone", "kind": "file", "size": 1, "change": "removed"},
                ], "more": false})
            }
            Call::Changes { .. } => {
                json!({"entries": [
                    {"name": "gone", "kind": "file", "size": 1, "change": "removed"},
                ], "more": false})
            }
            Call::Versions { snapshot, path, .. } => {
                assert_eq!((&*snapshot, &*path.text()), ("new", "/home/a"));
                json!({"versions": [
                    {"snapshot": "new", "since": "2026-12-24T10:00:00Z",
                     "until": "2026-12-25T10:00:00Z", "count": 2, "entry": file("a", 5)},
                ], "snapshots": 2, "unread": 0})
            }
            Call::Plans => json!({"plans": [], "broken": []}),
            _ => json!([]),
        });
        let mut event = online(Vec::new());
        if let Event::Online(path, ..) = &mut event {
            *path = socket;
        }
        let (view, cx) = cx.add_window_view(|w, cx| shell(event, w, cx));
        cx.simulate_resize(size(px(1440.), px(900.)));
        let model = view.read_with(cx, |view, _| view.model.clone());
        model.update(cx, |model, cx| model.refresh(cx));
        click(cx, "Snapshots");
        // The folder comes in two pages, and what is gone after them.
        until(cx, |cx| cx.debug_bounds("file-2").is_some());
        click(cx, "file-1");
        until(cx, |cx| cx.debug_bounds("version-new").is_some());
        assert_eq!(cx.debug_bounds("details").unwrap().size.width, px(310.));
        click(cx, "check-0");
        let browser = view.read_with(cx, |view, _| view.browser.as_ref().unwrap().0.clone());
        let wanted = browser.read_with(cx, |it, _| it.wanted().unwrap());
        assert_eq!(wanted.snapshot.id, "new");
        assert_eq!(wanted.folder.text(), "/home");
        assert_eq!(wanted.items, ["docs".into()]);
        // The check box did not open the folder. The rest of the row does.
        click(cx, "file-0");
        until(cx, |cx| cx.debug_bounds("crumb-2").is_some());
        let wanted = browser.read_with(cx, |it, _| it.wanted().unwrap());
        assert_eq!(
            (&*wanted.folder.text(), wanted.items.len()),
            ("/home/docs", 0)
        );
        click(cx, "crumb-1");
        until(cx, |cx| cx.debug_bounds("file-2").is_some());
        click(cx, "diff");
        until(cx, |cx| {
            cx.debug_bounds("file-0").is_some() && cx.debug_bounds("file-1").is_none()
        });
        click(cx, "diff");
        until(cx, |cx| cx.debug_bounds("file-2").is_some());

        // A key on what is beside the list is not for the list.
        for _ in 0..40 {
            let at = browser.read_with(cx, |it, _| (it.cursor.at, it.moments.at));
            cx.simulate_keystrokes("end tab");
            let lists = browser.read_with(cx, |it, _| {
                [&it.cursor, &it.moments].map(|it| it.focus.clone())
            });
            let on = cx.update(|window, _| lists.iter().any(|it| it.is_focused(window)));
            assert!(browser.read_with(cx, |it, _| (it.cursor.at, it.moments.at)) == at || on);
            if on {
                break;
            }
        }

        // The same without the mouse.
        let folder = |cx: &mut VisualTestContext| {
            browser.read_with(cx, |it, _| it.wanted().unwrap().folder.text().into_owned())
        };
        tab_to(cx, |cx| {
            browser.read_with(cx, |it, _| it.cursor.focus.clone())
        });
        cx.simulate_keystrokes("home space");
        let wanted = browser.read_with(cx, |it, _| it.wanted().unwrap());
        assert_eq!(wanted.items, ["docs".into()]);
        cx.simulate_keystrokes("enter");
        until(cx, |cx| cx.debug_bounds("crumb-2").is_some());
        assert_eq!(folder(cx), "/home/docs");
        cx.simulate_keystrokes("backspace");
        until(cx, |cx| cx.debug_bounds("file-2").is_some());
        assert_eq!(folder(cx), "/home");
        // On the folder from which it came back.
        assert_eq!(browser.read_with(cx, |it, _| it.cursor.at), 0);
        cx.simulate_keystrokes("down enter");
        until(cx, |cx| cx.debug_bounds("version-new").is_some());
        tab_to(cx, |cx| {
            browser.read_with(cx, |it, _| it.moments.focus.clone())
        });
        cx.simulate_keystrokes("end enter");
        let wanted = browser.read_with(cx, |it, _| it.wanted().unwrap());
        assert_eq!(wanted.snapshot.id, "old");
    }

    /// Press Tab until something has the keyboard.
    fn tab_to(
        cx: &mut VisualTestContext,
        wanted: impl Fn(&mut VisualTestContext) -> gpui::FocusHandle,
    ) {
        for _ in 0..100 {
            let wanted = wanted(cx);
            if cx.update(|window, _| wanted.is_focused(window)) {
                return;
            }
            cx.simulate_keystrokes("tab");
            cx.run_until_parked();
        }
        panic!("the Tab key does not get there");
    }

    #[gpui::test]
    fn keys_open_sections_and_the_sheet(cx: &mut TestAppContext) {
        // The pages ask a service that is not there.
        cx.executor().allow_parking();
        cx.update(|app| crate::init(app).unwrap());
        let (view, cx) = cx.add_window_view(|w, cx| shell(online(Vec::new()), w, cx));
        cx.simulate_resize(size(px(1440.), px(900.)));
        for (at, section) in SECTIONS.iter().enumerate() {
            cx.simulate_keystrokes(&format!("ctrl-{}", at + 1));
            cx.run_until_parked();
            assert_eq!(view.read_with(cx, |view, _| view.section), *section);
        }
        cx.simulate_keystrokes("f1");
        cx.run_until_parked();
        assert!(cx.debug_bounds("sheet").is_some());
        // What is behind it waits.
        cx.simulate_keystrokes("ctrl-1 tab enter");
        // A control is pressed once the key is up again.
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("sheet").is_none());
        assert_eq!(view.read_with(cx, |view, _| view.section), "Settings");
        cx.simulate_keystrokes("f1 escape");
        cx.run_until_parked();
        assert!(cx.debug_bounds("sheet").is_none());
    }

    #[gpui::test]
    fn a_page_follows_the_keyboard(cx: &mut TestAppContext) {
        cx.update(|app| crate::init(app).unwrap());
        struct Long(gpui::FocusHandle);
        impl Render for Long {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let p = theme::palette(cx);
                let page = div()
                    .id("page")
                    .debug_selector(|| "page".into())
                    .size_full();
                let button = |at: usize| {
                    let button = bb::button(format!("b{at}"), "B", bb::Button::Default, false, p);
                    let button = button.debug_selector(move || format!("b-{at}"));
                    div().h(px(90.)).child(bb::activate(button, p, |_, _| {}))
                };
                div()
                    .size_full()
                    .key_context("Xxbackup")
                    .track_focus(&self.0)
                    .on_action(|_: &FocusNext, w, cx| w.focus_next(cx))
                    .on_action(|_: &FocusPrevious, w, cx| w.focus_prev(cx))
                    .child(crate::keys::scroll(page).children((0..20).map(button)))
            }
        }
        let (view, cx) = cx.add_window_view(|_, cx| Long(cx.focus_handle()));
        cx.simulate_resize(size(px(400.), px(300.)));
        cx.update(|window, cx| window.focus(&view.read(cx).0.clone(), cx));
        cx.run_until_parked();
        let is_seen = |cx: &mut VisualTestContext, id: &'static str| {
            let page = cx.debug_bounds("page").unwrap();
            let it = cx.debug_bounds(id).unwrap();
            it.top() >= page.top() && it.bottom() <= page.bottom()
        };
        assert!(is_seen(cx, "b-0") && !is_seen(cx, "b-9"));
        cx.simulate_keystrokes("tab ".repeat(10).trim_end());
        cx.run_until_parked();
        assert!(is_seen(cx, "b-9") && !is_seen(cx, "b-0"));
        cx.simulate_keystrokes("pagedown");
        cx.run_until_parked();
        assert!(!is_seen(cx, "b-9"));
        cx.simulate_keystrokes("shift-tab");
        cx.run_until_parked();
        assert!(is_seen(cx, "b-8"));
    }

    #[gpui::test]
    fn all_repositories_are_searched(cx: &mut TestAppContext) {
        use serde_json::json;
        use std::sync::atomic::{AtomicU64, Ordering};
        use xb_proto::Call;

        cx.executor().allow_parking();
        cx.update(|app| crate::init(app).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        let snapshot = json!({"id": "x-new", "time": "2026-12-25T10:00:00Z", "host": "here",
                              "paths": ["/home"]});
        let unread = AtomicU64::new(2);
        crate::link::tests::service(&socket, move |call| match call {
            Call::Repositories => json!([
                {"name": "far", "url": "/far"}, {"name": "nas", "url": "/nas"},
            ]),
            Call::Search { repository, text } => {
                // Only what was typed at last.
                assert_eq!(text, "rep");
                if repository == "far" {
                    return json!({"snapshots": 1});
                }
                let left = unread.load(Ordering::Relaxed);
                unread.store(left.saturating_sub(1), Ordering::Relaxed);
                json!({"matches": [
                    {"entry": {"name": "/home/docs/report", "kind": "file", "size": 5},
                     "snapshot": "x-new", "versions": 2, "snapshots": 3},
                ], "within": [snapshot], "snapshots": 3, "unread": left})
            }
            Call::Snapshots { .. } => json!([snapshot]),
            Call::Folder { path, .. } if path.text() == "/home/docs" => {
                json!({"entries": [{"name": "report", "kind": "file", "size": 5}]})
            }
            Call::Folder { .. } => json!({"entries": []}),
            Call::Changes { .. } => json!({"entries": []}),
            Call::Versions { path, .. } => {
                assert_eq!(path.text(), "/home/docs/report");
                json!({"versions": [], "snapshots": 3})
            }
            Call::Plans => json!({"plans": [], "broken": []}),
            _ => json!([]),
        });
        let mut event = online(Vec::new());
        if let Event::Online(path, ..) = &mut event {
            *path = socket;
        }
        let (view, cx) = cx.add_window_view(|w, cx| shell(event, w, cx));
        cx.simulate_resize(size(px(1440.), px(900.)));
        let model = view.read_with(cx, |view, _| view.model.clone());
        model.update(cx, |model, cx| model.refresh(cx));
        until(cx, |cx| {
            model.read_with(cx, |it, _| it.repositories.len() == 2)
        });
        click(cx, "Jobs");
        cx.simulate_keystrokes("ctrl-f");
        cx.simulate_input("r");
        cx.simulate_input("ep");
        until(cx, |cx| cx.debug_bounds("match-nas-0").is_some());
        assert!(cx.debug_bounds("match-far-0").is_none());
        // It goes on by itself until all snapshots were read.
        let search = view.read_with(cx, |view, _| view.search.clone());
        until(cx, |cx| {
            search.read_with(cx, |it, _| it.state() == "1 match in 4 snapshots")
        });
        click(cx, "restore-match-nas-0");
        let restorer = view.read_with(cx, |view, _| view.restorer.is_some());
        assert!(restorer && view.read_with(cx, |view, _| view.section == "Search"));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        click(cx, "match-nas-0");
        until(cx, |cx| {
            cx.debug_bounds("file-0").is_some() && cx.debug_bounds("details").is_some()
        });
        let browser = view.read_with(cx, |view, _| view.browser.as_ref().unwrap().0.clone());
        let wanted = browser.read_with(cx, |it, _| it.wanted().unwrap());
        assert_eq!(
            (&*wanted.repository, &*wanted.folder.text()),
            ("nas", "/home/docs")
        );
        // From the field to the list, past its heading, without the mouse.
        cx.simulate_keystrokes("ctrl-f");
        click(cx, "search");
        cx.simulate_keystrokes("tab");
        tab_to(cx, |cx| {
            search.read_with(cx, |it, _| it.cursor.focus.clone())
        });
        cx.simulate_keystrokes("r");
        cx.run_until_parked();
        assert!(view.read_with(cx, |view, _| view.restorer.is_some()));
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
        // What was found is still there. Without words it goes back.
        click(cx, "search");
        assert!(cx.debug_bounds("match-nas-0").is_some());
        cx.simulate_keystrokes("ctrl-a backspace");
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.section), "Snapshots");
    }

    #[gpui::test]
    fn the_guide_leads_to_a_plan(cx: &mut TestAppContext) {
        use serde_json::json;
        use std::sync::{Arc, Mutex};
        use xb_proto::{Call, Plan, Push, Role, State};

        cx.executor().allow_parking();
        cx.update(|app| crate::init(app).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        // The plan, and what was asked for.
        let kept = Arc::new(Mutex::new((None::<Plan>, Vec::new(), Vec::new())));
        let all = kept.clone();
        crate::link::tests::service(&socket, move |call| {
            let mut all = all.lock().unwrap();
            let run = |kind: &str, first: u64| {
                json!([
                    {"id": first, "kind": kind, "repository": "near", "plan": "home",
                     "state": "running", "started": "2026-12-25T00:00:00Z"},
                    {"id": first + 1, "kind": kind, "repository": "far", "plan": "home",
                     "state": "running", "started": "2026-12-25T00:00:00Z"},
                ])
            };
            match call {
                Call::Suggest => json!({"disks": ["/mnt/Disk"], "sources": [
                    {"path": "/home/me", "usual": true}, {"path": "/etc"},
                    {"app": {"kind": "postgres"}},
                ]}),
                Call::Repositories => json!(all.1),
                Call::ProbeRepository(_) => json!(false),
                Call::CreateRepository { repository, .. } => {
                    all.1.push(repository);
                    json!(null)
                }
                Call::AboutRepository { repository } => match &*repository {
                    "far" => json!({"encrypted": true, "immutable":
                        {"mode": "governance", "days": 30}}),
                    _ => json!({"encrypted": false}),
                },
                Call::PutPlan(plan) => {
                    all.0 = Some(*plan);
                    json!(null)
                }
                Call::Plans => {
                    let time = "2026-12-25T00:00:00Z";
                    let plans = all.0.iter().map(
                        |plan| json!({"plan": plan, "last_success": {"near": time, "far": time}}),
                    );
                    json!({"plans": plans.collect::<Vec<_>>()})
                }
                Call::RunPlan { .. } => {
                    all.2.push("backup");
                    run("backup", 1)
                }
                Call::DrillPlan { .. } => {
                    all.2.push("drill");
                    run("drill", 3)
                }
                Call::Sizes => json!({}),
                _ => json!([]),
            }
        });
        let mut event = online(Vec::new());
        if let Event::Online(path, ..) = &mut event {
            *path = socket;
        }
        let (view, cx) = cx.add_window_view(|w, cx| shell(event, w, cx));
        cx.simulate_resize(size(px(1440.), px(1200.)));
        let model = view.read_with(cx, |view, _| view.model.clone());
        model.update(cx, |model, cx| model.refresh(cx));
        // It opens by itself, since there is nothing yet.
        until(cx, |cx| cx.debug_bounds("source-2").is_some());
        let guide = view.read_with(cx, |it, _| it.guide.as_ref().unwrap().0.clone());

        // Without anything to protect it does not go on.
        click(cx, "source-0");
        click(cx, "guide-next");
        assert!(cx.debug_bounds("source-0").is_some());
        click(cx, "source-0");
        guide.update(cx, |guide, cx| guide.type_folder("/srv", cx));
        cx.run_until_parked();
        click(cx, "add-folder");
        click(cx, "guide-next");

        // The disk that is there gives the address.
        let make = |cx: &mut VisualTestContext, names: Option<(&str, &str)>, encrypted: bool| {
            let dialog = view.read_with(cx, |it, _| it.storage_dialog.as_ref().unwrap().0.clone());
            if let Some((name, url)) = names {
                dialog.update(cx, |dialog, cx| {
                    dialog.fill(0, name, cx);
                    dialog.fill(1, url, cx);
                });
                cx.run_until_parked();
            }
            if encrypted {
                for index in [3, 4] {
                    dialog.update(cx, |dialog, cx| dialog.fill(index, "secret", cx));
                }
                cx.run_until_parked();
            } else {
                click(cx, "Encryption-Not encrypted");
            }
            click(cx, "test-place");
            until(cx, |cx| dialog.read_with(cx, |it, _| it.is_tested()));
            click(cx, "storage-go");
        };
        click(cx, "disk-/mnt/Disk");
        let dialog = view.read_with(cx, |it, _| it.storage_dialog.as_ref().unwrap().0.clone());
        dialog.update(cx, |dialog, cx| dialog.fill(0, "near", cx));
        make(cx, None, false);
        until(cx, |cx| cx.debug_bounds("storage-dialog").is_none());
        assert_eq!(kept.lock().unwrap().1[0].url, "/mnt/Disk/xxbackup");
        until(cx, |cx| cx.debug_bounds("Place-near").is_some());
        // The button does nothing until the service has said more of the place.
        until(cx, |cx| {
            click(cx, "guide-next");
            guide.read_with(cx, |it, _| it.step()) == 2
        });
        click(cx, "add-place");
        make(cx, Some(("far", "/net/far")), true);
        // The kit is the next step of the guide too.
        until(cx, |cx| cx.debug_bounds("test-place").is_none());
        click(cx, "storage-back");
        until(cx, |cx| cx.debug_bounds("Place-far").is_some());
        until(cx, |cx| {
            click(cx, "guide-next");
            cx.debug_bounds("kept-far").is_some()
        });
        assert!(cx.debug_bounds("kept-near").is_none(), "it has no key");
        click(cx, "guide-next");
        assert!(cx.debug_bounds("guide-start").is_none());
        click(cx, "kept-far");
        click(cx, "guide-next");
        click(cx, "guide-start");
        until(cx, |_| kept.lock().unwrap().2 == ["backup"]);
        let plan = kept.lock().unwrap().0.clone().unwrap();
        assert_eq!(plan.sources, ["/home/me", "/srv"]);
        assert!(plan.apps.is_empty());
        let roles: Vec<_> = plan.destinations.iter().map(|it| it.role).collect();
        assert_eq!(roles, [Role::Primary, Role::Immutable]);

        // The drill waits for all backups.
        let ended = |cx: &mut VisualTestContext, id, kind: &str, repository: &str| {
            let job = xb_proto::Job {
                kind: kind.into(),
                repository: repository.into(),
                ..crate::link::tests::job(id, State::Succeeded)
            };
            model.update(cx, |model, cx| {
                model.apply(Event::Push(Push::Job(Box::new(job))));
                cx.notify();
            });
            cx.run_until_parked();
        };
        ended(cx, 1, "backup", "near");
        assert_eq!(kept.lock().unwrap().2, ["backup"]);
        ended(cx, 2, "backup", "far");
        until(cx, |_| kept.lock().unwrap().2 == ["backup", "drill"]);
        ended(cx, 3, "drill", "near");
        ended(cx, 4, "drill", "far");
        until(cx, |cx| guide.read_with(cx, |it, _| it.is_done()));
        until(cx, |cx| cx.debug_bounds("guide-score").is_some());
        click(cx, "guide-done");
        assert_eq!(view.read_with(cx, |it, _| it.section), "Overview");
    }

    #[gpui::test]
    fn settings_are_saved(cx: &mut TestAppContext) {
        use serde_json::json;
        use std::sync::{Arc, Mutex};
        use xb_proto::{Call, Channel, On, Service, Settings};

        cx.executor().allow_parking();
        cx.update(|app| crate::init(app).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        let made = Arc::new(Mutex::new(Vec::new()));
        let calls = made.clone();
        let service = |settings| {
            json!(Service {
                settings,
                ..Service::default()
            })
        };
        let channels = Mutex::new(Vec::<Channel>::new());
        crate::link::tests::service(&socket, move |call| match &call {
            Call::Repositories => json!([{"name": "nas", "url": "/nas"}]),
            Call::Settings => service(Settings::default()),
            Call::Channels => json!({"channel": *channels.lock().unwrap()}),
            Call::Plans => json!({"plans": [], "broken": []}),
            Call::Sizes => json!({}),
            Call::PutSettings(settings) => {
                let answer = service(settings.clone());
                calls.lock().unwrap().push(call);
                answer
            }
            Call::PutChannel(channel) => {
                channels.lock().unwrap().push(*channel.clone());
                calls.lock().unwrap().push(call);
                json!(null)
            }
            Call::PutRepository(_) | Call::RemoveChannel { .. } => {
                calls.lock().unwrap().push(call);
                json!(null)
            }
            _ => json!([]),
        });
        let mut event = online(Vec::new());
        if let Event::Online(path, ..) = &mut event {
            *path = socket;
        }
        let (view, cx) = cx.add_window_view(|w, cx| shell(event, w, cx));
        cx.simulate_resize(size(px(1440.), px(1400.)));
        let model = view.read_with(cx, |view, _| view.model.clone());
        model.update(cx, |model, cx| model.refresh(cx));
        until(cx, |cx| {
            model.read_with(cx, |it, _| !it.repositories.is_empty())
        });
        click(cx, "Settings");
        until(cx, |cx| cx.debug_bounds("save-settings").is_some());
        let page = view.read_with(cx, |it, _| it.settings.clone().unwrap());
        let fill = |cx: &mut VisualTestContext, key: &str, text: &str| {
            page.update(cx, |page, cx| page.fill(key, text, cx));
            cx.run_until_parked();
        };
        let next = |cx: &mut VisualTestContext| {
            until(cx, |_| !made.lock().unwrap().is_empty());
            // The page takes no other request before the answer is there.
            until(cx, |cx| page.read_with(cx, |it, _| !it.is_busy()));
            made.lock().unwrap().remove(0)
        };

        // Nothing changed, so there is nothing to save. A wrong number stays here.
        click(cx, "save-settings");
        fill(cx, "days", "many");
        click(cx, "save-settings");
        until(cx, |cx| cx.debug_bounds("settings-said").is_some());
        assert!(made.lock().unwrap().is_empty());
        fill(cx, "days", "30");
        click(cx, "Jobs-4");
        click(cx, "save-settings");
        let Call::PutSettings(settings) = next(cx) else {
            panic!("no settings");
        };
        assert_eq!((settings.history_days, settings.concurrent_jobs), (30, 4));

        // A limit that is being typed stays while a channel is made.
        fill(cx, "up nas", "2.5");
        click(cx, "add-channel");
        click(cx, "Channel-ntfy");
        fill(cx, "channel name", "phone");
        fill(cx, "channel url", "https://ntfy.example/secret");
        click(cx, "event-Succeeded");
        click(cx, "save-channel");
        let Call::PutChannel(channel) = next(cx) else {
            panic!("no channel");
        };
        assert_eq!(channel.name, "phone");
        assert!(channel.on.contains(&On::Success) && channel.on.contains(&On::Failure));
        until(cx, |cx| cx.debug_bounds("remove-phone").is_some());
        click(cx, "save-limit-nas");
        let Call::PutRepository(repository) = next(cx) else {
            panic!("no repository");
        };
        assert_eq!(repository.limit_upload, Some(2_500_000));
        assert_eq!(repository.limit_download, None);

        // Removing asks again.
        click(cx, "remove-phone");
        assert!(made.lock().unwrap().is_empty());
        click(cx, "remove-phone");
        assert!(matches!(next(cx), Call::RemoveChannel { name } if name == "phone"));
    }

    #[gpui::test]
    fn a_repository_is_made_and_its_kit_saved(cx: &mut TestAppContext) {
        use serde_json::json;
        use std::sync::{Arc, Mutex};
        use xb_proto::Call;

        cx.executor().allow_parking();
        cx.update(|app| crate::init(app).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        let made = Arc::new(Mutex::new(Vec::new()));
        let calls = made.clone();
        crate::link::tests::service(&socket, move |call| match call {
            Call::Repositories => json!([
                {"name": "nas", "url": "/nas"}, {"name": "far", "url": "s3://b"},
            ]),
            Call::AboutRepository { .. } => json!({"encrypted": true, "keys": [
                {"id": "0123456789", "kind": "a passphrase"},
                {"id": "abcdefghij", "kind": "1 X25519 key"},
            ]}),
            Call::ProbeRepository(it) => json!(it.url == "s3://old"),
            Call::RecoveryKit { .. } => json!("the page"),
            Call::Plans => json!({"plans": [], "broken": []}),
            Call::CreateRepository { .. } | Call::RemoveKey { .. } => {
                calls.lock().unwrap().push(call);
                json!(null)
            }
            Call::Sizes => json!({}),
            _ => json!([]),
        });
        let mut event = online(Vec::new());
        if let Event::Online(path, ..) = &mut event {
            *path = socket;
        }
        let (view, cx) = cx.add_window_view(|w, cx| shell(event, w, cx));
        cx.simulate_resize(size(px(1440.), px(900.)));
        let model = view.read_with(cx, |view, _| view.model.clone());
        model.update(cx, |model, cx| model.refresh(cx));
        click(cx, "Repositories");
        until(cx, |cx| cx.debug_bounds("remove-key-1").is_some());

        click(cx, "remove-key-1");
        assert!(made.lock().unwrap().is_empty());
        click(cx, "storage-go");
        until(cx, |cx| cx.debug_bounds("storage-dialog").is_none());
        let call = made.lock().unwrap().pop();
        assert!(matches!(call, Some(Call::RemoveKey { key, .. }) if key == "abcdefghij"));

        click(cx, "add-repository");
        let dialog = view.read_with(cx, |it, _| it.storage_dialog.as_ref().unwrap().0.clone());
        let fill = |cx: &mut VisualTestContext, index, text: &str| {
            dialog.update(cx, |dialog, cx| dialog.fill(index, text, cx));
        };
        click(cx, "Kind-S3");
        fill(cx, 0, "new");
        fill(cx, 1, "s3://new");
        fill(cx, 3, "correct horse");
        fill(cx, 4, "correct hearse");
        // Nothing happens before the service has reached the place, or with
        // two passwords.
        click(cx, "storage-go");
        click(cx, "test-place");
        until(cx, |cx| dialog.read_with(cx, |it, _| it.is_tested()));
        click(cx, "storage-go");
        fill(cx, 4, "correct horse");
        // Nobody can take back this lock, so it asks again.
        click(cx, "Lock-Compliance");
        click(cx, "storage-go");
        assert!(made.lock().unwrap().is_empty());
        click(cx, "storage-go");
        until(cx, |_| !made.lock().unwrap().is_empty());
        let Some(Call::CreateRepository {
            repository,
            password,
            immutable,
            existing,
        }) = made.lock().unwrap().pop()
        else {
            panic!("not made");
        };
        assert_eq!((&*repository.url, existing), ("s3://new", false));
        assert_eq!(password.unwrap().expose(), "correct horse");
        assert_eq!(immutable.unwrap().days, 30);
        // The recovery kit comes next.
        let kit = dir.path().join("kit");
        until(cx, |cx| {
            cx.debug_bounds("storage-go").is_some() && cx.debug_bounds("test-place").is_none()
        });
        fill(cx, 0, kit.to_str().unwrap());
        click(cx, "storage-go");
        until(cx, |_| kit.exists());
        cx.run_until_parked();
        cx.simulate_keystrokes("escape");
        until(cx, |cx| cx.debug_bounds("storage-dialog").is_none());
    }

    #[gpui::test]
    fn nothing_is_replaced_without_a_second_question(cx: &mut TestAppContext) {
        use serde_json::json;
        use std::sync::{Arc, Mutex};
        use xb_proto::{Call, Snapshot};

        cx.executor().allow_parking();
        cx.update(|app| crate::init(app).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        let started = Arc::new(Mutex::new(Vec::new()));
        let jobs = started.clone();
        crate::link::tests::service(&socket, move |call| match call {
            Call::PreviewRestore { request } if request["op"] == "dump" => {
                json!({"create": 214})
            }
            Call::PreviewRestore { request } if request["target"] == "/home/thesis" => {
                json!({"create": 12, "replace": 214, "keep": 3, "delete": 1})
            }
            Call::PreviewRestore { .. } => json!({"create": 229}),
            Call::Start { request } => {
                jobs.lock().unwrap().push(request);
                serde_json::to_value(job(5, xb_proto::State::Running)).unwrap()
            }
            Call::Plans => json!({"plans": [], "broken": []}),
            _ => json!([]),
        });
        let mut event = online(Vec::new());
        if let Event::Online(path, ..) = &mut event {
            *path = socket;
        }
        let (view, cx) = cx.add_window_view(|w, cx| shell(event, w, cx));
        cx.simulate_resize(size(px(1440.), px(900.)));
        let wanted = Wanted {
            repository: "nas".into(),
            snapshot: Snapshot {
                id: "an-id".into(),
                time: "2026-12-25T10:00:00Z".into(),
                paths: vec!["/home".into()],
                ..Snapshot::default()
            },
            folder: "/home/thesis".into(),
            items: vec!["a".into(), "b".into()],
            plain: false,
            archive: false,
        };
        let open = |cx: &mut VisualTestContext| {
            view.update(cx, |view, cx| view.restore(&wanted, cx));
            cx.run_until_parked();
        };
        let ready = |cx: &mut VisualTestContext| {
            until(cx, |cx| {
                let it = view.read_with(cx, |view, _| view.restorer.as_ref().unwrap().0.clone());
                it.read_with(cx, |it, _| it.is_ready())
            });
        };
        let state = |cx: &mut VisualTestContext| {
            let it = view.read_with(cx, |view, _| view.restorer.as_ref().unwrap().0.clone());
            it.read_with(cx, |it, _| it.is_asking())
        };
        open(cx);
        let bounds = cx.debug_bounds("restorer").unwrap();
        assert_eq!(bounds.size, size(px(880.), px(680.)));
        click(cx, "to-original");
        // Before the service has answered the button does nothing.
        click(cx, "restore-go");
        assert!(started.lock().unwrap().is_empty());
        ready(cx);
        click(cx, "restore-go");
        assert!(state(cx) && started.lock().unwrap().is_empty());
        // Escape goes back, and only then closes. Any change needs a new answer.
        cx.simulate_keystrokes("escape");
        assert!(!state(cx));
        click(cx, "restore-go");
        click(cx, "delete");
        assert!(!state(cx));
        ready(cx);
        click(cx, "restore-go");
        click(cx, "restore-go");
        until(cx, |_| !started.lock().unwrap().is_empty());
        let request = started.lock().unwrap().pop().unwrap();
        assert_eq!(
            request,
            json!({
                "op": "restore", "repo": "nas", "snapshot": "an-id", "target": "/home/thesis",
                "options": {
                    "path": "/home/thesis", "only": ["/home/thesis/a", "/home/thesis/b"],
                    "overwrite": "if-changed", "delete": true, "verify": true,
                },
            })
        );
        assert!(view.read_with(cx, |view, _| view.restorer.is_none()));

        // An archive replaces nothing, so there is no question.
        view.update(cx, |view, _| view.shown = None);
        open(cx);
        click(cx, "to-archive");
        click(cx, "Format-.tar");
        ready(cx);
        click(cx, "restore-go");
        until(cx, |_| !started.lock().unwrap().is_empty());
        let request = started.lock().unwrap().pop().unwrap();
        assert_eq!(
            (&request["op"], &request["archive"]),
            (&json!("dump"), &json!("tar"))
        );
        assert!(request["target"].as_str().unwrap().ends_with(".tar"));
    }

    #[gpui::test]
    fn a_plan_is_changed_and_saved(cx: &mut TestAppContext) {
        use std::sync::{Arc, Mutex};
        use xb_proto::{Call, Keep, Plan, PlanStatus, Plans};

        cx.executor().allow_parking();
        cx.update(|app| crate::init(app).unwrap());
        let old = crate::form::tests::full();
        let there = Arc::new(Mutex::new(old.clone()));
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        let service = there.clone();
        crate::link::tests::service(&socket, move |call| match call {
            Call::Plans => serde_json::to_value(Plans {
                plans: vec![PlanStatus {
                    plan: service.lock().unwrap().clone(),
                    ..PlanStatus::default()
                }],
                broken: Vec::new(),
            })
            .unwrap(),
            Call::PlanText(_) => "text".into(),
            Call::PreviewPlan(_) => serde_json::json!({"next": []}),
            Call::PreviewSources(_) | Call::PreviewRetention { .. } => serde_json::json!({}),
            Call::PutPlan(plan) => {
                *service.lock().unwrap() = *plan;
                serde_json::Value::Null
            }
            _ => serde_json::json!([]),
        });
        let mut event = online(Vec::new());
        if let Event::Online(path, ..) = &mut event {
            *path = socket;
        }
        let (view, cx) = cx.add_window_view(|w, cx| shell(event, w, cx));
        cx.simulate_resize(size(px(1440.), px(900.)));
        let model = view.read_with(cx, |view, _| view.model.clone());
        model.update(cx, |model, cx| model.refresh(cx));
        until(cx, |cx| {
            model.read_with(cx, |it, _| !it.plans.plans.is_empty())
        });

        // The folders come after the button to close and the six tabs.
        view.update(cx, |view, cx| view.edit_plan("home", cx));
        cx.run_until_parked();
        for _ in 0..9 {
            cx.simulate_keystrokes("tab");
        }
        cx.simulate_input("x");
        cx.simulate_keystrokes("shift-tab");
        cx.simulate_input("y");
        let typed = view.read_with(cx, |view, cx| {
            view.editor.as_ref().unwrap().0.read(cx).plan.clone()
        });
        assert_eq!(typed.sources.concat().matches('y').count(), 1, "{typed:?}");
        assert_eq!(typed.exclude.patterns.concat().matches('x').count(), 1);
        cx.simulate_keystrokes("escape");
        click(cx, "discard");

        let save = |cx: &mut VisualTestContext, id: &'static str, text: &str| {
            view.update(cx, |view, cx| view.edit_plan("home", cx));
            cx.run_until_parked();
            let bounds = cx.debug_bounds("editor").unwrap();
            assert_eq!(bounds.size, size(px(1100.), px(800.)));
            // The keyboard stays in the dialog.
            for keys in ["tab", "shift-tab"] {
                for _ in 0..60 {
                    cx.simulate_keystrokes(keys);
                    let inside = view.update_in(cx, |view, window, cx| {
                        view.dialog.contains_focused(window, cx)
                    });
                    assert!(inside);
                }
            }
            click(cx, "tab-Retention");
            let field = cx.debug_bounds(id).unwrap();
            let place = gpui::point(field.right() - px(20.), field.bottom() - px(14.));
            cx.simulate_click(place, Modifiers::default());
            cx.simulate_keystrokes("end");
            cx.simulate_input(text);
            // Escape asks, because there is a change.
            cx.simulate_keystrokes("escape");
            click(cx, "keep-editing");
            until(cx, |cx| {
                let editor = view.read_with(cx, |view, _| view.editor.as_ref().unwrap().0.clone());
                editor.read_with(cx, |editor, _| editor.is_good())
            });
            click(cx, "save-plan");
        };
        save(cx, "retention.daily", "5");
        until(cx, |cx| view.read_with(cx, |view, _| view.editor.is_none()));
        let mut new = old;
        new.retention.as_mut().unwrap().daily = Some(Keep::Count(35));
        assert_eq!(*there.lock().unwrap(), new);

        // Somebody else saves while the editor is open.
        until(cx, |cx| {
            model.read_with(cx, |it, _| it.plans.plans[0].plan == new)
        });
        let theirs = Plan {
            description: "theirs".into(),
            ..new
        };
        *there.lock().unwrap() = theirs.clone();
        save(cx, "retention.weekly", "1");
        until(cx, |cx| {
            let editor = view.read_with(cx, |view, _| view.editor.as_ref().unwrap().0.clone());
            editor.read_with(cx, |editor, _| editor.problem.is_some())
        });
        assert_eq!(*there.lock().unwrap(), theirs);
        cx.simulate_keystrokes("escape");
        click(cx, "discard");
        assert!(cx.debug_bounds("editor").is_none());
    }

    #[gpui::test]
    fn gallery_matches_artboard_metrics(cx: &mut TestAppContext) {
        cx.update(|app| crate::init(app).unwrap());
        let (_, cx) = cx.add_window_view(|w, cx| {
            MainWindow::new(Mode::Gallery, cx.new(|_| Model::empty()), w, cx)
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        for scale in [1., 1.5] {
            cx.simulate_scale_factor_change(scale);
            for (id, width, height) in [
                ("default-button", None, 24.),
                ("large-button", None, 28.),
                ("chip-default", None, 16.),
                ("chip-pill", None, 18.),
                ("dot-idle", Some(7.), 7.),
                ("stat-protected", None, 100.2),
                ("bar-active", Some(160.), 12.),
                ("bar-thin", Some(160.), 4.),
                ("spark-up", Some(264.), 70.),
                ("spark-both", Some(176.), 32.),
            ] {
                measure(cx, id, width, height);
            }
            assert!(cx.debug_bounds("stat-protected").unwrap().size.width >= px(160.));
            assert!(cx.debug_bounds("sidebar").is_none());
        }
    }

    #[gpui::test]
    fn sample_buttons_support_mouse_and_keyboard(cx: &mut TestAppContext) {
        cx.update(|app| crate::init(app).unwrap());
        let (view, cx) = cx.add_window_view(|w, cx| {
            MainWindow::new(Mode::Gallery, cx.new(|_| Model::empty()), w, cx)
        });
        cx.simulate_resize(size(px(1440.), px(900.)));
        let last = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.last_button);
        let click = |cx: &mut VisualTestContext, id| {
            let bounds = cx.debug_bounds(id).unwrap();
            cx.simulate_click(bounds.center(), Modifiers::default());
        };
        // GPUI activates on key release. simulate_keystrokes alone sends key-downs.
        let press = |cx: &mut VisualTestContext, key: &str| {
            cx.simulate_keystrokes(key);
            cx.simulate_event(gpui::KeyUpEvent {
                keystroke: gpui::Keystroke::parse(key).unwrap(),
            });
        };
        // Window controls precede the gallery in the focus order.
        cx.simulate_keystrokes("tab tab tab tab");
        press(cx, "enter");
        assert_eq!(last(cx), Some("Default"));
        cx.simulate_keystrokes("tab");
        press(cx, "space");
        assert_eq!(last(cx), Some("Primary"));
        cx.simulate_keystrokes("shift-tab");
        press(cx, "enter");
        assert_eq!(last(cx), Some("Default"));
        click(cx, "large-button");
        assert_eq!(last(cx), Some("Large"));
        click(cx, "disabled-button");
        assert_eq!(last(cx), Some("Large"));
    }
}
