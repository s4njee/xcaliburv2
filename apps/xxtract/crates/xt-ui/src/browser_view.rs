//! The six Blackbird browser regions. Business logic and I/O live outside render.

use crate::{
    bb::{self, Button, Progress, ProgressStyle, Tone},
    browser::*,
    chrome::{self, panels},
    scale::{self, px},
    theme::{Palette, box_shadow},
    widgets,
    window::{TitleParts, header, sidebar_bar, titlebar},
};
use gpui::{
    AccessibleAction, AnyElement, App, Bounds, ClickEvent, ContentMask, Context, CursorStyle, Div,
    DragMoveEvent, ExternalPaths, FontWeight, InteractiveElement, IntoElement, KeyDownEvent,
    Modifiers, MouseButton, ObjectFit, Orientation, ParentElement, Render, Role, SharedString,
    Stateful, StatefulInteractiveElement, Styled, StyledImage, TextAlign, TextStyle, TruncateFrom,
    Window, accesskit::ActionData, canvas, div, img, point, prelude::*, size, uniform_list,
};
use xt_core::{
    browse::{Column, EntryRow, Folder, NodeId, Query},
    engine::browse::ArchiveInfo as EngineInfo,
    fmt::{self, UNKNOWN},
    state::ViewMode,
};

#[derive(Clone, Copy)]
struct DragTab(u64);

const RESIZE_STEP: f32 = 16.;

#[derive(Clone, Copy)]
enum Pane {
    Folders,
    Details,
}

impl Pane {
    fn limits(self) -> (f32, f32) {
        match self {
            Self::Folders => (180., 360.),
            Self::Details => (240., 420.),
        }
    }

    fn resize(
        self,
        browser: &mut Browser,
        new_width: impl FnOnce(f32) -> f32,
        cx: &mut Context<Browser>,
    ) {
        let width = match self {
            Self::Folders => &mut browser.folder_width,
            Self::Details => &mut browser.details_width,
        };
        let (min, max) = self.limits();
        let value = new_width(*width).clamp(min, max);
        if *width != value {
            *width = value;
            browser.queue_state_save(cx);
            cx.notify();
        }
    }
}

#[derive(Clone, Copy)]
struct ResizeColumn(usize);

struct DragPreview(Option<String>);
impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.global::<Palette>();
        div().when_some(self.0.clone(), |d, name| {
            d.bg(p.bg_elevated)
                .text_color(p.text_body)
                .px(px(10.))
                .py(px(4.))
                .child(name)
        })
    }
}

/// The archive browser and its dialogs are sibling views so a progress tick
/// can redraw the dialog without laying out the unchanged browser again.
pub(crate) struct BrowserFrame {
    pub(crate) browser: gpui::Entity<Browser>,
    overlay: gpui::Entity<BrowserOverlay>,
}

impl BrowserFrame {
    pub(crate) fn new(browser: gpui::Entity<Browser>, cx: &App) -> Self {
        let overlay = browser.read(cx).overlay.clone();
        Self { browser, overlay }
    }

    pub(crate) fn element(&self) -> Div {
        div()
            .relative()
            .size_full()
            .on_drag_move::<ExternalPaths>(|event, window, cx| {
                if window.last_input_was_keyboard() {
                    // GPUI 0.3.5 translates external file drags to mouse events
                    // after its modality update, but on_drop needs mouse hover.
                    let mouse_move = event.event.clone();
                    window.defer(cx, move |window, cx| {
                        if window.last_input_was_keyboard() && cx.has_active_drag() {
                            window.dispatch_event(gpui::PlatformInput::MouseMove(mouse_move), cx);
                        }
                    });
                }
            })
            .child(
                self.browser
                    .clone()
                    .cached(gpui::StyleRefinement::default().size_full()),
            )
            .child(self.overlay.clone())
    }

    pub(crate) fn standalone(&self) -> Div {
        div().relative().size_full().child(self.overlay.clone())
    }
}

pub(crate) struct BrowserOverlay(pub(crate) gpui::WeakEntity<Browser>);

impl Render for BrowserOverlay {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.global::<Palette>();
        self.0
            .update(cx, |browser, cx| {
                #[cfg(windows)]
                if let Some(setup) = browser.render_explorer_setup(p, cx) {
                    return Some(setup);
                }
                #[cfg(windows)]
                if let Some(checksums) = browser.render_checksums(p, cx) {
                    return Some(checksums);
                }
                browser
                    .render_create(p, cx)
                    .or_else(|| browser.render_edit(p, cx))
                    .or_else(|| browser.render_convert(p, cx))
                    .or_else(|| browser.render_info(p, cx))
                    .or_else(|| browser.render_extract(p, cx))
                    .or_else(|| browser.render_extract_preparation(p, cx))
                    .or_else(|| browser.render_job(p, cx))
                    .or_else(|| browser.render_settings(p, cx))
                    .or_else(|| browser.render_desktop_flow(p, cx))
            })
            .ok()
            .flatten()
            .unwrap_or_else(|| gpui::Empty.into_any_element())
    }
}

impl Render for Browser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *cx.global::<Palette>();
        let width = f32::from(window.viewport_size().width) / scale::get();
        let panels = panels(p);
        let sidebar = self.show_folders && width >= 840.;
        let pane_width = width
            - if panels { chrome::PANEL_EDGES } else { 0. }
            - if sidebar { self.folder_width + 1. } else { 0. }
            - if self.show_details && width >= 1000. {
                self.details_width + 1.
            } else {
                0.
            };
        if let Some(tab) = self.tab_mut().filter(|tab| tab.session().is_some()) {
            tab.set_columns(grid_columns(tab.mode, pane_width));
        }
        if std::mem::take(&mut self.reveal_unlaid_tab) {
            let browser = cx.weak_entity();
            // ScrollHandle does not use the configured overflow direction
            // until the tab strip has been laid out once.
            window.defer(cx, move |_, cx| {
                let _ = browser.update(cx, |this, cx| {
                    if let Some(index) =
                        this.tabs.iter().position(|tab| Some(tab.id) == this.active)
                    {
                        this.tab_scroll.scroll_to_item(index);
                        cx.notify();
                    }
                });
            });
        }
        if let Some(dropdown) = self.dropdown.as_mut()
            && std::mem::take(&mut dropdown.focus_pending)
        {
            let target = dropdown.view.clone();
            let browser = cx.weak_entity();
            // mkit allocates its focus handle on its first render. Focus after
            // that render, once the handle is in the dropdown's dispatch tree.
            window.defer(cx, move |window, cx| {
                let _ = browser.update(cx, |this, cx| {
                    if this
                        .dropdown
                        .as_ref()
                        .is_some_and(|menu| menu.view == target)
                    {
                        cx.focus_view(&target, window);
                    }
                });
            });
        }
        div()
            .id("archive-browser")
            .role(Role::Application)
            .aria_label("Archive browser")
            .size_full()
            .flex()
            .flex_col()
            .track_focus(&self.focus)
            .tab_group()
            .key_context("ArchiveBrowser")
            .when(cfg!(all(windows, not(test))), |browser| {
                #[cfg(all(windows, not(test)))]
                {
                    browser.on_drag_move(cx.listener(Self::promote_member_drag))
                }
                #[cfg(any(not(windows), test))]
                browser
            })
            .on_drop(cx.listener(|this, paths: &ExternalPaths, w, cx| {
                this.receive_source_drop(paths.paths(), w, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenArchive, _, cx| this.choose_archive(cx)))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if let Some(id) = this.active {
                    this.focus.focus(window, cx);
                    this.close(id, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &NextTab, _, cx| this.cycle(true, cx)))
            .on_action(cx.listener(|this, _: &PreviousTab, _, cx| this.cycle(false, cx)))
            .on_action(cx.listener(|this, _: &Back, _, cx| this.history(false, cx)))
            .on_action(cx.listener(|this, _: &Forward, _, cx| this.history(true, cx)))
            .on_action(cx.listener(|this, _: &ParentFolder, _, cx| this.up(cx)))
            .on_action(cx.listener(|this, _: &Find, w, cx| this.find(w, cx)))
            .on_action(cx.listener(|this, _: &FindAll, _, cx| {
                let query = this.search.read(cx).text().to_owned();
                this.search_query(query, true, cx);
            }))
            .on_action(cx.listener(|this, _: &ClearFind, w, cx| {
                this.search.update(cx, |f, cx| f.set_value("", cx));
                this.search_query(String::new(), false, cx);
                this.list_focus.focus(w, cx);
            }))
            .on_action(cx.listener(|this, _: &Refresh, _, cx| this.refresh(cx)))
            .on_action(cx.listener(|this, _: &CopyPath, _, cx| this.copy_path(cx)))
            .when(cfg!(windows), |d| {
                #[cfg(windows)]
                let d = d.on_action(cx.listener(|this, _: &CopyArchiveMembers, window, cx| {
                    this.copy_archive_members(window, cx);
                }));
                d
            })
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &SelectNone, _, cx| this.clear_selection(cx)))
            .on_action(cx.listener(|this, _: &InvertSelection, _, cx| this.invert_selection(cx)))
            .on_action(cx.listener(|this, _: &ToggleFolderPane, _, cx| {
                this.show_folders = !this.show_folders;
                this.write_state();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleDetails, _, cx| {
                this.show_details = !this.show_details;
                this.write_state();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ArchiveInfo, w, cx| {
                this.dismiss_menu(w, cx);
                this.open_info(w, cx);
            }))
            .on_action(cx.listener(|this, _: &TestArchive, w, cx| {
                this.dismiss_menu(w, cx);
                this.test_archive(w, cx);
            }))
            .on_action(cx.listener(|this, _: &AddArchive, w, cx| {
                this.dismiss_menu(w, cx);
                this.choose_add_sources(w, cx);
            }))
            .on_action(cx.listener(|this, _: &ExtractTo, w, cx| {
                this.dismiss_menu(w, cx);
                this.open_extract_dialog(false, w, cx);
            }))
            .on_action(cx.listener(|this, _: &ExtractSelected, w, cx| {
                this.dismiss_menu(w, cx);
                this.open_extract_dialog(true, w, cx);
            }))
            .on_action(cx.listener(|this, _: &ExtractHere, w, cx| {
                this.dismiss_menu(w, cx);
                this.submit_extraction(true, w, cx);
            }))
            .on_action(cx.listener(|this, _: &Details, w, cx| {
                this.set_view_mode(ViewMode::Details, w, cx);
            }))
            .on_action(cx.listener(|this, _: &ListMode, w, cx| {
                this.set_view_mode(ViewMode::List, w, cx);
            }))
            .on_action(cx.listener(|this, _: &ThumbnailMode, w, cx| {
                this.set_view_mode(ViewMode::Thumbnails, w, cx);
            }))
            .on_action(cx.listener(|this, _: &ActivateRow, _, cx| this.activate_row(cx)))
            .on_action(cx.listener(|this, _: &ViewMember, w, cx| {
                this.dismiss_menu(w, cx);
                this.open_current_member(cx);
            }))
            .on_action(cx.listener(|this, _: &MenuFile, w, cx| this.toggle_menu(Menu::File, w, cx)))
            .on_action(cx.listener(|this, _: &MenuEdit, w, cx| this.toggle_menu(Menu::Edit, w, cx)))
            .on_action(cx.listener(|this, _: &MenuView, w, cx| this.toggle_menu(Menu::View, w, cx)))
            .on_action(
                cx.listener(|this, _: &MenuCommands, w, cx| {
                    this.toggle_menu(Menu::Commands, w, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &MenuFavorites, w, cx| {
                this.toggle_menu(Menu::Favorites, w, cx)
            }))
            .on_action(
                cx.listener(|this, _: &MenuTools, w, cx| this.toggle_menu(Menu::Tools, w, cx)),
            )
            .on_action(cx.listener(|this, _: &MenuHelp, w, cx| this.toggle_menu(Menu::Help, w, cx)))
            .on_action(cx.listener(|this, _: &MenuSettings, w, cx| {
                this.dismiss_menu(w, cx);
                this.show_settings(w, cx);
            }))
            .on_action(cx.listener(|this, _: &KeyboardShortcuts, w, cx| {
                this.toggle_menu(Menu::Shortcuts, w, cx)
            }))
            .on_action(cx.listener(|this, _: &Quit, w, cx| {
                if this.can_close(w, cx) {
                    w.remove_window();
                }
            }))
            .map(|root| {
                let title = self.title(window, p, cx);
                if !panels {
                    return root
                        .child(titlebar(window, Some(title), p))
                        .child(self.menubar(p, cx))
                        .child(self.tabbar(p, cx))
                        .child(self.toolbar(p, cx))
                        .child(self.body(width, p, window, cx))
                        .child(self.status(p, cx));
                }
                root.flex_row()
                    .when(sidebar, |d| {
                        d.child(
                            div()
                                .flex()
                                .flex_none()
                                .flex_col()
                                .h_full()
                                .child(sidebar_bar(p))
                                .child(self.folder_pane(p, cx)),
                        )
                        .child(self.splitter(Pane::Folders, p, cx))
                    })
                    .child(
                        chrome::content_panel(p)
                            .child(header(window, title, sidebar, p))
                            .child(self.tabbar(p, cx))
                            .child(self.menubar(p, cx))
                            .child(self.toolbar(p, cx))
                            .child(self.body(width, p, window, cx))
                            .child(self.status(p, cx)),
                    )
            })
            .children(self.dropdown.as_ref().map(|dropdown| dropdown.view.clone()))
    }
}

impl Browser {
    /// Everything between the toolbar and the status bar.
    fn body(&self, width: f32, p: Palette, window: &Window, cx: &Context<Self>) -> AnyElement {
        let tab = self.tab();
        // Dark's sidebar lists the recent archives already.
        let recents = !(panels(p) && self.show_folders && width >= 840.);
        match tab.map(|t| &t.state) {
            Some(TabState::Ready(_)) => self.panes(width, p, window, cx).into_any_element(),
            Some(TabState::Stream(stream)) => self.stream_pane(stream, p, cx).into_any_element(),
            Some(TabState::Loading) => self
                .placeholder("Reading archive…", tab.map(Tab::name), None, recents, p, cx)
                .into_any_element(),
            Some(TabState::Locked(locked)) => {
                let id = tab.expect("locked archive has a tab").id;
                div()
                    .id("locked-archive")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(20.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(12.))
                            .max_w(px(560.))
                            .child(widgets::empty_state(locked.message.title, p))
                            .child(
                                div()
                                    .id("archive-password-status")
                                    .role(Role::Alert)
                                    .aria_label(format!(
                                        "{}. {}",
                                        locked.message.title, locked.message.body
                                    ))
                                    .text_center()
                                    .text_color(p.text_secondary)
                                    .child(locked.message.body.clone()),
                            )
                            .child(div().w(px(320.)).child(locked.field.clone()))
                            .when(
                                cfg!(windows)
                                    && self.use_keyring
                                    && tab.is_some_and(|tab| tab.nested.is_none()),
                                |d| {
                                    d.child(crate::extract_view::checkbox(
                                        "unlock-remember",
                                        "Save this password in Windows Credential Manager",
                                        locked.remember,
                                        None,
                                        p,
                                        cx,
                                        move |this, _, cx| {
                                            if let Some(tab) = this.tab_mut()
                                                && tab.id == id
                                                && let TabState::Locked(locked) = &mut tab.state
                                            {
                                                locked.remember = !locked.remember;
                                                cx.notify();
                                            }
                                        },
                                    ))
                                },
                            )
                            .child(crate::extract_view::button(
                                "unlock-archive",
                                "Unlock",
                                Button::Primary,
                                true,
                                p,
                                cx,
                                move |this, _, cx| this.unlock_archive(id, cx),
                            ))
                            .when_some(tab.filter(|tab| tab.nested.is_none()), |d, _| {
                                #[cfg(windows)]
                                let d = d.child(crate::extract_view::button(
                                    "unlock-forget-password",
                                    "Forget saved password",
                                    Button::Ghost,
                                    true,
                                    p,
                                    cx,
                                    move |this, _, cx| this.forget_windows_password(id, cx),
                                ));
                                d
                            }),
                    )
                    .into_any_element()
            }
            Some(TabState::Failed(error)) => self
                .placeholder(
                    error.title,
                    Some(error.body.clone()),
                    Some(error.action.clone()),
                    recents,
                    p,
                    cx,
                )
                .into_any_element(),
            None => self
                .placeholder("No archive open", None, None, recents, p, cx)
                .into_any_element(),
        }
    }

    fn title(&self, window: &Window, p: Palette, cx: &Context<Self>) -> TitleParts {
        let tab = self.tab();
        let session = tab.and_then(Tab::session);
        let nav = |which, icon, label, can| {
            let el = chrome::header_button(which, icon, can, p);
            if can {
                widgets::tip(
                    label,
                    widgets::focusable_button(
                        el,
                        label,
                        p,
                        button_action(cx, move |this, _, cx| match which {
                            "back" => this.history(false, cx),
                            "forward" => this.history(true, cx),
                            _ => this.up(cx),
                        }),
                    ),
                )
                .into_any_element()
            } else {
                widgets::unavailable(el, label, "No folder in that direction").into_any_element()
            }
        };
        let navigation = div()
            .flex()
            .flex_none()
            .when(!panels(p), |d| d.ml(px(p.space_8)))
            .gap(px(p.space_4))
            .child(nav(
                "back",
                "chevron-left",
                "Back",
                tab.is_some_and(|t| t.has_history(false)),
            ))
            .child(nav(
                "forward",
                "chevron-right",
                "Forward",
                tab.is_some_and(|t| t.has_history(true)),
            ))
            .child(nav(
                "up",
                "arrow-up",
                "Up one level",
                tab.is_some_and(|t| t.session().is_some_and(|s| t.dir != s.root())),
            ));
        let browser = cx.weak_entity();
        let previous_width = self.location_width;
        let panels = panels(p);
        let mut breadcrumb = div()
            .id("location")
            .role(Role::Navigation)
            .aria_label("Location in archive")
            .debug_selector(|| "browse-location".into())
            .min_w_0()
            .relative()
            .flex_1()
            .flex()
            .items_center()
            .overflow_hidden()
            .font_family(p.font)
            .text_size(px(13.))
            .map(|d| {
                if panels {
                    // xxplorer's: plain crumbs on the header itself.
                    return d
                        .h(px(28.))
                        .pl(px(p.space_6))
                        .child(widgets::icon("archive", 14., p.text_dim));
                }
                d.gap(px(p.space_6))
                    .px(px(p.space_10))
                    .h(px(30.))
                    .rounded(px(p.radius_native))
                    .border_1()
                    .border_color(p.border_control)
                    .bg(p.bg_panel)
                    .child(widgets::icon("archive", 13., p.accent))
            })
            .child(
                gpui::canvas(
                    move |bounds, window, cx| {
                        if bounds.size.width != previous_width {
                            window.defer(cx, move |_, cx| {
                                let _ = browser.update(cx, |this, cx| {
                                    if this.location_width != bounds.size.width {
                                        this.location_width = bounds.size.width;
                                        cx.notify();
                                    }
                                });
                            });
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .left_0()
                .top_0()
                .size_full(),
            );
        if let Some(tab) = tab {
            let path = &tab.view.crumbs;
            if path.is_empty() {
                breadcrumb = breadcrumb.child(text(tab.name()));
            }
            let root = tab.name();
            let width = |index: usize| {
                let label = if index == 0 {
                    &root
                } else {
                    &path[index].label
                };
                let active = index + 1 == path.len();
                let mut font = gpui::font(p.font);
                if active {
                    font.weight = current_crumb_weight(p);
                }
                window
                    .text_system()
                    .shape_line(
                        label.clone().into(),
                        px(13.),
                        &[gpui::TextRun {
                            len: label.len(),
                            font,
                            color: p.text_secondary.into(),
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        }],
                        None,
                    )
                    .width()
                    + px(if panels { 2. * CRUMB_PADDING } else { 0. })
            };
            let (used, separator) = if panels {
                // The icon and the padding before it, then a slash between crumbs.
                (14. + p.space_6, 14.)
            } else {
                // 13 px icon, its gap, and the location field's padding and border.
                (13. + p.space_6 + 20. + 2., 13. + 2. * p.space_6)
            };
            let available = self.location_width - px(used);
            let first_visible = visible_crumb_suffix(path.len(), available, px(separator), width);
            for (index, node) in path.iter().enumerate() {
                if index == 1 && first_visible > 1 {
                    breadcrumb = breadcrumb.child(self.crumb_overflow(first_visible, p, cx));
                }
                if index > 0 && index < first_visible {
                    continue;
                }
                let label = if index == 0 {
                    root.clone()
                } else {
                    node.label.clone()
                };
                breadcrumb = breadcrumb.child(self.crumb(
                    node.id,
                    label,
                    index + 1 == path.len(),
                    p,
                    cx,
                    index > 0,
                ));
            }
        } else {
            breadcrumb = breadcrumb.child(
                div()
                    .when(panels, |d| d.px(px(CRUMB_PADDING)))
                    .text_color(p.text_dim)
                    .child("No archive open"),
            );
        }
        let search_box = div()
            .id("archive-search")
            .key_context("ArchiveSearch")
            .w(px(220.))
            .min_w(px(105.))
            .on_mouse_down(MouseButton::Left, widgets::stop)
            .child(if session.is_some() {
                div()
                    .relative()
                    .child(self.search.clone())
                    .child(
                        div()
                            .absolute()
                            .left(px(9.))
                            .top(px(7.))
                            .child(widgets::icon("find", 13., p.text_dim)),
                    )
                    .into_any_element()
            } else {
                div()
                    .id("disabled-search")
                    .role(Role::TextInput)
                    .aria_label("Find in archive")
                    .aria_description("No archive is open")
                    .h(px(if panels { 28. } else { 26. }))
                    .px(px(p.space_10))
                    .border_1()
                    .border_color(p.border_control)
                    .rounded(px(p.radius_control))
                    .bg(p.bg_panel)
                    .flex()
                    .items_center()
                    .gap(px(p.space_8))
                    .text_color(p.text_dim)
                    .child(widgets::icon("find", 12., p.text_dim))
                    .child("Find in archive")
                    .into_any_element()
            });
        TitleParts {
            navigation: navigation.into_any_element(),
            breadcrumb: breadcrumb.into_any_element(),
            search: search_box.into_any_element(),
            browser: cx.weak_entity(),
        }
    }

    fn crumb_overflow(&self, end: usize, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_none()
            .items_center()
            .when(!panels(p), |d| d.gap(px(p.space_6)))
            .child(chrome::separator(p))
            .child(widgets::tip(
                "Show hidden archive folders",
                div()
                    .id("crumb-overflow")
                    .debug_selector(|| "crumb-overflow".into())
                    .role(Role::Button)
                    .aria_label("Show hidden archive folders")
                    .aria_expanded(self.menu == Some(Menu::Ancestors(end)))
                    .focusable()
                    .tab_index(0)
                    .cursor_pointer()
                    .focus_visible(move |s| s.border_2().border_color(p.accent))
                    .text_color(p.text_secondary)
                    .on_mouse_down(MouseButton::Left, widgets::stop)
                    .on_click(cx.listener(move |this, event: &ClickEvent, w, cx| {
                        let mut point = event.position();
                        point.y += px(6.);
                        this.open_menu(Menu::Ancestors(end), Some(point), w, cx);
                    }))
                    .child("…"),
            ))
    }

    fn crumb(
        &self,
        id: NodeId,
        label: String,
        active: bool,
        p: Palette,
        cx: &Context<Self>,
        separator: bool,
    ) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .when(!panels(p), |d| d.gap(px(p.space_6)))
            .min_w(px(16.))
            .when(separator, |d| d.child(chrome::separator(p)))
            .child(
                div()
                    .id(("crumb", id.0 as usize))
                    .debug_selector(move || format!("archive-crumb-{}", id.0))
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .aria_selected(active)
                    .focusable()
                    .tab_index(0)
                    .focus_visible(move |style| style.border_2().border_color(p.accent))
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(if active { p.text_primary } else { p.text_muted })
                    .when(active, |d| d.font_weight(current_crumb_weight(p)))
                    .when(panels(p), |d| {
                        d.h(px(28.))
                            .line_height(px(28.))
                            .px(px(CRUMB_PADDING))
                            .rounded(px(p.radius_control))
                            .hover(move |s| s.bg(chrome::hover(p)))
                    })
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, widgets::stop)
                    .on_click(cx.listener(move |this, _, _, cx| this.navigate(id, cx)))
                    .child(label),
            )
    }

    fn tabbar(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let panels = panels(p);
        div()
            .id("archive-tabs")
            .role(Role::TabList)
            .aria_label("Open archives")
            .debug_selector(|| "archive-tabs".into())
            .h(px(if panels { TAB_STRIP } else { p.h_row }) + gpui::px(1.))
            .when(panels, |d| d.gap(px(2.)))
            .flex_none()
            .flex()
            .items_center()
            .px(px(p.space_8))
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll)
            .when(!panels, |d| d.bg(p.bg_sidebar))
            .border_b_1()
            .border_color(p.border_default)
            .children(self.tabs.iter().map(|tab| {
                let label = tab.name();
                let drag_name = label.clone();
                let id = tab.id;
                let active = Some(id) == self.active;
                let close = widgets::focusable_button(
                    div()
                        .id(("tab-close", id as usize))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(20.))
                        .rounded(px(p.radius_control))
                        .hover(move |s| s.bg(p.bg_control_active))
                        .child(widgets::icon("close", 12., p.text_dim)),
                    "Close tab",
                    p,
                    button_action(cx, move |this, window, cx| {
                        this.focus.focus(window, cx);
                        this.close(id, cx);
                        cx.stop_propagation();
                    }),
                );
                div()
                    .id(("archive-tab", id as usize))
                    .debug_selector(move || format!("archive-tab-{id}"))
                    .role(Role::Tab)
                    .aria_label(label.clone())
                    .aria_selected(active)
                    .flex()
                    .items_center()
                    .flex_none()
                    .map(|d| {
                        if panels {
                            d.w(px(176.))
                                .h(px(28.))
                                .pl(px(p.space_10))
                                .pr(px(p.space_4))
                                .rounded(px(p.radius_control))
                        } else {
                            d.w(px(210.)).h_full().px(px(p.space_14))
                        }
                    })
                    .gap(px(8.))
                    .cursor_pointer()
                    .focusable()
                    .tab_index(0)
                    .focus_visible(move |s| s.border_2().border_color(p.accent))
                    .when(active, |d| {
                        d.text_color(p.text_primary).map(|d| {
                            if panels {
                                d.bg(chrome::selected(p))
                            } else {
                                d.bg(p.bg_app).shadow(vec![widgets::top_bar(p.accent)])
                            }
                        })
                    })
                    .when(!active, |d| {
                        d.text_color(p.text_dim)
                            .hover(move |s| s.bg(chrome::hover(p)))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.set_active(id, cx)))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            this.focus.focus(window, cx);
                            this.close(id, cx);
                        }),
                    )
                    .on_drag(DragTab(id), move |_, _, _, cx| {
                        cx.new(|_| DragPreview(Some(drag_name.clone())))
                    })
                    .on_drop(cx.listener(move |this, dragged: &DragTab, _, cx| {
                        this.move_tab(dragged.0, id, cx)
                    }))
                    .child(text(label))
                    .child(close)
            }))
            .child(widgets::tip(
                "Open archive · Ctrl+O",
                widgets::focusable_button(
                    div()
                        .id("add-tab")
                        .map(|d| {
                            if panels {
                                d.size(px(28.))
                                    .justify_center()
                                    .rounded(px(p.radius_control))
                                    .hover(move |s| s.bg(chrome::hover(p)))
                            } else {
                                d.px(px(p.space_12)).h_full()
                            }
                        })
                        .flex_none()
                        .flex()
                        .items_center()
                        .child(widgets::icon("plus", 13., p.text_dim)),
                    "Open archive",
                    p,
                    button_action(cx, |this, _, cx| this.choose_archive(cx)),
                ),
            ))
    }

    fn stream_pane(
        &self,
        stream: &xt_core::stream::CompressedStream,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        use crate::extract_ui::display_path;
        let output_name = display_path(&stream.output_in(std::path::Path::new("")));
        div()
            .id("compressed-stream")
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(p.space_14))
                    .max_w(px(560.))
                    .child(widgets::empty_state("Compressed file", p))
                    .child(div().text_center().text_color(p.text_secondary).child(format!(
                        "Decompress to “{output_name}”. This stream contains one file, with no archive folders.",
                    )))
                    .child(widgets::focusable_button(
                        bb::button("stream-extract", "Decompress…", Button::Primary, true, p),
                        "Decompress…",
                        p,
                        button_action(cx, |this, window, cx| this.open_extract_dialog(false, window, cx)),
                    )),
            )
    }

    fn placeholder(
        &self,
        title: &'static str,
        message: Option<String>,
        action: Option<String>,
        // Whether to list them here: not beside a sidebar that does.
        recents: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("browser-placeholder")
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(20.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(p.space_14))
                    .max_w(px(560.))
                    .child(widgets::empty_state(title, p))
                    .when_some(message, |d, value| {
                        d.child(
                            div()
                                .id("archive-open-status")
                                .text_center()
                                .text_color(p.text_secondary)
                                .when_some(action.as_ref(), |message, action| {
                                    message
                                        .role(Role::Alert)
                                        .aria_label(format!("{title}. {value} {action}"))
                                })
                                .child(value),
                        )
                    })
                    .when_some(action, |d, value| {
                        d.child(div().text_center().text_color(p.text_dim).child(value))
                    })
                    .child(widgets::focusable_button(
                        bb::button("open-archive", "Open archive…", Button::Primary, true, p),
                        "Open archive",
                        p,
                        button_action(cx, |this, _, cx| this.choose_archive(cx)),
                    ))
                    .when(recents && !self.recent.archives.is_empty(), |d| {
                        d.child(
                            div()
                                .min_w(px(230.))
                                .mt(px(8.))
                                .child(chrome::section_label("Recent archives", p))
                                .children(
                                    self.recent
                                        .archives
                                        .iter()
                                        .take(5)
                                        .enumerate()
                                        .map(|(i, item)| self.recent_row(i, item, p, cx)),
                                ),
                        )
                    }),
            )
    }

    fn panes(
        &self,
        width: f32,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("archive-body")
            .debug_selector(|| "archive-body".into())
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .when(!panels(p) && self.show_folders && width >= 840., |d| {
                d.child(self.folder_pane(p, cx))
                    .child(self.splitter(Pane::Folders, p, cx))
            })
            .child(self.file_list(p, window, cx))
            .when(self.show_details && width >= 1000., |d| {
                d.child(self.splitter(Pane::Details, p, cx))
                    .child(self.details(p, cx))
            })
    }

    fn splitter(&self, pane: Pane, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let (id, label, width, direction) = match pane {
            Pane::Folders => (
                "folder-splitter",
                "Folder pane width",
                self.folder_width,
                1.,
            ),
            Pane::Details => (
                "details-splitter",
                "Details pane width",
                self.details_width,
                -1.,
            ),
        };
        let (min, max) = pane.limits();
        let panels = panels(p);
        let increase = cx.listener(move |this, _: &(), _, cx| {
            pane.resize(this, |width| width + RESIZE_STEP, cx);
        });
        let decrease = cx.listener(move |this, _: &(), _, cx| {
            pane.resize(this, |width| width - RESIZE_STEP, cx);
        });
        let set_width = cx.listener(move |this, width: &f64, _, cx| {
            pane.resize(this, |_| *width as f32, cx);
        });
        div()
            .id(id)
            .debug_selector(move || id.into())
            .role(Role::Splitter)
            .aria_label(label)
            .aria_description("Use Left or Right to move the divider, or Home or End for minimum or maximum width.")
            .aria_orientation(Orientation::Vertical)
            .aria_numeric_value(f64::from(width))
            .aria_min_numeric_value(f64::from(min))
            .aria_max_numeric_value(f64::from(max))
            .aria_numeric_value_step(f64::from(RESIZE_STEP))
            .focusable()
            .tab_index(0)
            .w(px(5.))
            .ml(px(-2.))
            .mr(px(-2.))
            .flex_none()
            .h_full()
            .cursor(CursorStyle::ResizeLeftRight)
            .hover(move |s| s.bg(if panels { chrome::hover(p) } else { p.accent_tint.into() }))
            .focus_visible(move |s| s.border_2().border_color(p.accent))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.modifiers != Modifiers::default() {
                    return;
                }
                let step = RESIZE_STEP * direction;
                match event.keystroke.key.as_str() {
                    "left" => pane.resize(this, |width| width - step, cx),
                    "right" => pane.resize(this, |width| width + step, cx),
                    "home" => pane.resize(this, |_| min, cx),
                    "end" => pane.resize(this, |_| max, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .on_a11y_action(AccessibleAction::Increment, move |_, window, app| {
                increase(&(), window, app);
            })
            .on_a11y_action(AccessibleAction::Decrement, move |_, window, app| {
                decrease(&(), window, app);
            })
            .on_a11y_action(AccessibleAction::SetValue, move |data, window, app| {
                if let Some(ActionData::NumericValue(value)) = data
                    && value.is_finite()
                {
                    set_width(value, window, app);
                }
            })
            .on_drag(pane, |_, _, _, cx| cx.new(|_| DragPreview(None)))
            .on_drag_move::<Pane>(cx.listener(
                move |this, event: &DragMoveEvent<Pane>, window, cx| {
                    let x = f32::from(event.event.position.x) / scale::get();
                    let target = *event.drag(cx);
                    let (left, right) = chrome::window_insets(window);
                    let panel = if panels { chrome::PANEL_EDGES / 2. } else { 0. };
                    let width = match target {
                        Pane::Folders => x - left,
                        Pane::Details => {
                            f32::from(window.viewport_size().width) / scale::get() - x - right - panel
                        }
                    };
                    target.resize(this, |_| width, cx);
                },
            ))
    }

    fn folder_pane(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let panels = panels(p);
        // Dark's sidebar stays while no archive is open or one is being read.
        let open = self.tab().and_then(|tab| Some((tab, tab.session()?)));
        let mut rows = Vec::new();
        if let Some((tab, session)) = open {
            let root = Folder {
                id: session.root(),
                label: tab.name(),
                entries: session.info.entries,
                has_children: true,
            };
            rows.push((0, root));
            rows.extend(
                tab.tree_rows()
                    .into_iter()
                    .map(|(depth, folder)| (depth, folder.clone())),
            );
        }
        let tree_height = (rows.len().min(13) as f32) * p.h_row_compact;
        let tree = uniform_list(
            "tree-rows",
            rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let tab = this.tab().expect("tree has a tab");
                range
                    .map(|i| {
                        let (depth, folder) = &rows[i];
                        this.tree_row(tab, *depth, folder, p, cx).into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .w_full()
        .h(px(tree_height))
        .when_some(open, |tree, (tab, _)| tree.track_scroll(&tab.tree_scroll));
        div()
            .id("folders-pane")
            .debug_selector(|| "folders-pane".into())
            .role(Role::Navigation)
            .aria_label("Archive folders")
            .w(px(self.folder_width))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .map(|d| {
                if panels {
                    d.flex_1()
                        .min_h_0()
                        .pl(px(11.))
                        .pr(px(3.))
                        .pb(px(p.space_12))
                } else {
                    d.flex_none()
                        .h_full()
                        .px(px(p.space_8))
                        .pt(px(p.space_12))
                        .pb(px(p.space_16))
                        .bg(p.bg_sidebar)
                        .border_r_1()
                        .border_color(p.border_default)
                }
            })
            .when(open.is_some(), |d| {
                d.child(chrome::section_label("In this archive", p))
            })
            .children(open.map(|_| {
                div()
                    .id("archive-tree")
                    .track_focus(&self.tree_focus)
                    .key_context("ArchiveTree")
                    .role(Role::Tree)
                    .aria_label("In this archive")
                    .on_action(cx.listener(|this, _: &TreeUp, _, cx| this.move_tree(-1, cx)))
                    .on_action(cx.listener(|this, _: &TreeDown, _, cx| this.move_tree(1, cx)))
                    .on_action(
                        cx.listener(|this, _: &TreeFirst, _, cx| this.move_tree(isize::MIN, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &TreeLast, _, cx| this.move_tree(isize::MAX, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &TreeLeft, _, cx| this.tree_horizontal(false, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &TreeRight, _, cx| this.tree_horizontal(true, cx)),
                    )
                    .on_action(cx.listener(|this, _: &ActivateTree, _, cx| this.activate_tree(cx)))
                    .child(tree)
            }))
            .child(
                div()
                    .mt(px(14.))
                    .child(chrome::section_label("Recent archives", p))
                    .children(
                        self.recent
                            .archives
                            .iter()
                            .enumerate()
                            .map(|(i, item)| self.recent_row(i, item, p, cx)),
                    ),
            )
            .child(
                div()
                    .mt(px(10.))
                    .child(chrome::section_label("Favorites", p))
                    .children(
                        self.favorites
                            .folders
                            .iter()
                            .enumerate()
                            .map(|(i, item)| self.favorite_row(i, item, p, cx)),
                    ),
            )
            .children(open.map(|_| {
                div().mt_auto().pt(px(16.)).mx(px(8.)).child(widgets::tip(
                    "Adding to an existing archive needs xc (CRT-4)",
                    div()
                        .id("add-drop-hint")
                        .role(Role::Label)
                        .aria_label("Adding to an archive is not available")
                        .p(px(10.))
                        .rounded(px(p.radius_card))
                        .border_1()
                        .border_dashed()
                        .border_color(if panels {
                            p.border_default
                        } else {
                            p.border_strong
                        })
                        .text_color(if panels { p.text_faint } else { p.text_dim })
                        .text_size(px(11.))
                        .line_height(px(16.))
                        .text_center()
                        .child("Drop files here to add them to this archive"),
                ))
            }))
    }

    fn recent_row(
        &self,
        i: usize,
        item: &xt_core::state::RecentArchive,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let path = item.path.clone();
        let remove = path.clone();
        let label = path_label(&path);
        div()
            .id(("recent", i))
            .flex()
            .items_center()
            .h(px(p.h_row_compact))
            .px(px(8.))
            .gap(px(5.))
            .map(|d| sidebar_text(d, p))
            .child(widgets::tip(
                fmt::label(&path.to_string_lossy()),
                div()
                    .id("recent-label")
                    .role(Role::Button)
                    .aria_label(label.clone())
                    .flex_1()
                    .min_w_0()
                    .when(item.missing, |d| {
                        d.text_color(p.text_faint)
                            .aria_description("Missing archive")
                    })
                    .when(!item.missing, |d| {
                        d.text_color(sidebar_name(p))
                            .cursor_pointer()
                            .focusable()
                            .tab_index(0)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                this.dismiss_menu(w, cx);
                                this.open(path.clone(), cx);
                            }))
                    })
                    .child(text(label)),
            ))
            .when(!item.missing, |d| {
                d.child(
                    div()
                        .flex_none()
                        .text_color(quiet(p))
                        .text_size(px(11.))
                        .child(fmt::size(item.size)),
                )
            })
            .when(item.missing, |d| {
                d.child(widgets::tip(
                    "Remove missing archive",
                    widgets::focusable_button(
                        div()
                            .id("remove-recent")
                            .flex_none()
                            .size(px(17.))
                            .child(widgets::icon("close", 12., p.text_dim)),
                        "Remove missing archive",
                        p,
                        button_action(cx, move |this, _, cx| {
                            this.recent.remove(&remove);
                            this.write_state();
                            cx.notify();
                        }),
                    ),
                ))
            })
    }

    fn favorite_row(
        &self,
        i: usize,
        item: &xt_core::state::Favorite,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let path = item.path.clone();
        let remove = path.clone();
        let swatch = [p.accent, p.rate_up, p.label_apps][usize::from(item.swatch) % 3];
        div()
            .id(("favorite", i))
            .flex()
            .items_center()
            .h(px(p.h_row_compact))
            .px(px(8.))
            .gap(px(8.))
            .map(|d| sidebar_text(d, p))
            .child(
                div()
                    .size(px(7.))
                    .flex_none()
                    .rounded(px(p.radius_chip))
                    .bg(swatch),
            )
            .child(widgets::tip(
                fmt::label(&path.to_string_lossy()),
                div()
                    .id("favorite-label")
                    .role(Role::Button)
                    .aria_label(path_label(&path))
                    .flex_1()
                    .min_w_0()
                    .text_color(sidebar_name(p))
                    .focusable()
                    .tab_index(0)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.choose_archive_at(Some(path.clone()), cx)
                    }))
                    .child(text(path_label(&item.path))),
            ))
            .when(self.managing_favorites, |d| {
                d.child(widgets::focusable_button(
                    div()
                        .id("remove-favorite")
                        .flex_none()
                        .size(px(17.))
                        .child(widgets::icon("close", 12., p.text_dim)),
                    "Remove favorite",
                    p,
                    button_action(cx, move |this, _, cx| {
                        this.favorites.remove(&remove);
                        this.write_state();
                        cx.notify();
                    }),
                ))
            })
    }

    fn tree_row(
        &self,
        tab: &Tab,
        depth: usize,
        folder: &Folder,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let id = folder.id;
        let active = tab.dir == id;
        let expanded = tab.expanded.contains(&id);
        let focused = tab.tree_cursor == Some(id);
        div()
            .id(("tree-node", id.0 as usize))
            .role(Role::TreeItem)
            .aria_label(folder.label.clone())
            .aria_selected(active)
            .w_full()
            .h(px(p.h_row_compact))
            .flex()
            .items_center()
            .gap(px(p.space_6))
            .pl(px(8. + 16. * depth.min(10) as f32))
            .pr(px(8.))
            .overflow_hidden()
            .map(|d| sidebar_text(d, p))
            .cursor_pointer()
            .when(active, |d| chrome::current_row(d, p))
            .when(!active, |d| {
                d.text_color(sidebar_name(p))
                    .hover(move |s| s.bg(chrome::hover(p)))
            })
            .when(focused && !active, |d| d.bg(chrome::hover(p)))
            .on_click(cx.listener(move |this, _, w, cx| {
                this.tree_focus.focus(w, cx);
                this.navigate(id, cx);
            }))
            .child(
                div()
                    .id("expand")
                    .role(Role::Button)
                    .aria_label(if expanded {
                        "Collapse folder"
                    } else {
                        "Expand folder"
                    })
                    .size(px(13.))
                    .flex_none()
                    .when(folder.has_children, |d| {
                        d.on_click(cx.listener(move |this, _, w, cx| {
                            this.tree_focus.focus(w, cx);
                            this.set_tree_cursor(id, cx);
                            this.toggle_tree(id, cx);
                            cx.stop_propagation();
                        }))
                        .child(widgets::icon(
                            if expanded {
                                "chevron-down"
                            } else {
                                "chevron-right"
                            },
                            13.,
                            p.text_dim,
                        ))
                    }),
            )
            .child(widgets::icon(
                if depth == 0 { "archive" } else { "folder" },
                if panels(p) { 16. } else { 13. },
                match (panels(p), active) {
                    (true, true) => p.text_primary,
                    (false, true) => p.accent_text,
                    (_, false) => p.text_muted,
                },
            ))
            .child(text(folder.label.clone()))
            .child(
                div()
                    .flex_none()
                    .text_size(px(11.))
                    .text_color(quiet(p))
                    .child(fmt::count(folder.entries)),
            )
    }

    fn file_list(&self, p: Palette, window: &Window, cx: &Context<Self>) -> impl IntoElement {
        let tab = self.tab().expect("an open archive");
        let details = tab.mode == ViewMode::Details;
        div()
            .id("files-pane")
            .debug_selector(|| "files-pane".into())
            .track_focus(&self.list_focus)
            .key_context("ArchiveRows")
            .on_action(cx.listener(|this, _: &ShowEntryActions, window, cx| {
                this.show_entry_actions(window, cx);
            }))
            .on_action(cx.listener(|this, _: &RenameArchiveMember, window, cx| {
                this.rename_archive_member(window, cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteArchiveMembers, window, cx| {
                this.delete_archive_members(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                let stroke = &event.keystroke;
                let mods = stroke.modifiers;
                if !mods.control
                    && !mods.platform
                    && !mods.alt
                    && let Some(ch) = stroke
                        .key_char
                        .as_deref()
                        .filter(|s| s.chars().any(|c| !c.is_whitespace()))
                {
                    this.type_ahead(ch, cx);
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.add_to_open_archive(paths.paths().to_vec(), window, cx);
                cx.stop_propagation();
            }))
            .flex_1()
            .min_w_0()
            .h_full()
            .when(details, |d| {
                d.overflow_x_scroll().track_scroll(&self.column_scroll)
            })
            .on_action(cx.listener(|this, _: &RowUp, w, cx| {
                let step = this.tab().map_or(1, |tab| tab.visual_columns) as isize;
                this.move_cursor(-step, w.modifiers(), cx);
            }))
            .on_action(cx.listener(|this, _: &RowDown, w, cx| {
                let step = this.tab().map_or(1, |tab| tab.visual_columns) as isize;
                this.move_cursor(step, w.modifiers(), cx);
            }))
            .when(!details, |d| {
                d.on_action(
                    cx.listener(|this, _: &RowLeft, w, cx| this.move_cursor(-1, w.modifiers(), cx)),
                )
                .on_action(
                    cx.listener(|this, _: &RowRight, w, cx| this.move_cursor(1, w.modifiers(), cx)),
                )
            })
            .on_action(cx.listener(|this, _: &RowFirst, w, cx| {
                this.move_cursor(isize::MIN, w.modifiers(), cx)
            }))
            .on_action(cx.listener(|this, _: &RowLast, w, cx| {
                this.move_cursor(isize::MAX, w.modifiers(), cx)
            }))
            .on_action(cx.listener(|this, _: &RowPageUp, w, cx| {
                this.move_cursor(-this.tab().map_or(20, Tab::cursor_page), w.modifiers(), cx);
            }))
            .on_action(cx.listener(|this, _: &RowPageDown, w, cx| {
                this.move_cursor(this.tab().map_or(20, Tab::cursor_page), w.modifiers(), cx);
            }))
            .child(if details {
                self.archive_table(tab, p, window, cx).into_any_element()
            } else {
                self.archive_grid(tab, p, cx).into_any_element()
            })
    }

    fn archive_table(
        &self,
        tab: &Tab,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        div()
            .id("archive-table")
            .role(Role::Table)
            .aria_label("Archive entries")
            .when(window.is_a11y_active(), |d| {
                d.aria_row_count(tab.view.rows.len() + 1)
                    .aria_column_count(self.col_hidden.iter().filter(|&&hidden| !hidden).count())
            })
            .w_full()
            .min_w(self.table_width())
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(self.header(tab, p, window, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(if tab.view.rows.is_empty() {
                        empty_members(tab, p).into_any_element()
                    } else {
                        uniform_list(
                            "archive-rows",
                            tab.view.rows.len(),
                            cx.processor(move |this, range: std::ops::Range<usize>, window, cx| {
                                range
                                    .map(|i| this.row(i, p, window, cx))
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&tab.scroll)
                        .size_full()
                        .when(panels(p), |list| {
                            list.px(px(LIST_MARGIN)).pt(px(3.)).pb(px(LIST_MARGIN))
                        })
                        .into_any_element()
                    }),
            )
    }

    fn archive_grid(&self, tab: &Tab, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let thumbs = tab.mode == ViewMode::Thumbnails;
        let id = if thumbs {
            "archive-thumbnails"
        } else {
            "archive-compact-list"
        };
        let content = if tab.view.rows.is_empty() {
            empty_members(tab, p).into_any_element()
        } else {
            let mut grid = uniform_list(
                id,
                tab.view.rows.len().div_ceil(tab.visual_columns),
                cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                    range.map(|line| this.grid_row(line, p, cx)).collect()
                }),
            )
            .track_scroll(&tab.scroll)
            .size_full()
            .when(panels(p), |grid| grid.pt(px(6.)).pb(px(6.)));
            if thumbs {
                grid = grid.with_decoration(crate::thumbnail::VisibleThumbnails::new(
                    cx.weak_entity(),
                    tab,
                ));
            }
            grid.into_any_element()
        };
        div()
            .id(id)
            .debug_selector(move || id.into())
            .role(Role::Grid)
            .aria_label(if thumbs {
                "Archive thumbnails"
            } else {
                "Archive list"
            })
            .size_full()
            .child(content)
    }

    fn grid_row(&self, line: usize, p: Palette, cx: &Context<Self>) -> Stateful<Div> {
        let tab = self.tab().expect("grid for a live tab");
        let thumbs = tab.mode == ViewMode::Thumbnails;
        let columns = tab.visual_columns;
        div()
            .id(line)
            .role(Role::Row)
            .w_full()
            .h(px(if thumbs { 126. } else { 29. }))
            .px(px(GRID_PADDING))
            .py(px(if thumbs { 4. } else { 2. }))
            .flex()
            .gap(px(GRID_GAP))
            .children((line * columns..(line + 1) * columns).map(|index| {
                let Some(row) = tab.view.rows.get(index) else {
                    return div().flex_1().min_w_0().into_any_element();
                };
                self.grid_cell(tab, row, thumbs, p, cx).into_any_element()
            }))
    }

    fn grid_cell(
        &self,
        tab: &Tab,
        row: &EntryRow,
        thumbs: bool,
        p: Palette,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let name = text(if matches!(tab.query, Query::Archive(_)) {
            row.path.clone()
        } else {
            row.name.clone()
        })
        .text_color(
            if row.unsafe_name.is_some() || member_damage(tab, row).is_some() {
                p.error_text
            } else {
                entry_name(tab.selection.contains(row.id), p)
            },
        );
        let icon = |large| {
            if row.folder {
                widgets::icon("folder", if large { 35. } else { 16. }, folder_color(p))
                    .into_any_element()
            } else {
                entry_badge(row, large, p).into_any_element()
            }
        };
        let cell = self
            .member_item(tab, row, Role::GridCell, p, cx)
            .flex_1()
            .min_w_0()
            .h_full()
            .items_center()
            .rounded(px(p.radius_card))
            .px(px(8.))
            .gap(px(7.));
        if thumbs {
            let image =
                crate::thumbnail::Key::for_row(tab, row).and_then(|key| self.thumbnails.image(key));
            cell.flex_col()
                .justify_center()
                .child(
                    div()
                        .w_full()
                        .h(px(82.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(p.radius_card))
                        .bg(if panels(p) { p.bg_control } else { p.bg_chrome })
                        .child(match image {
                            Some(image) => img(image)
                                .size_full()
                                .object_fit(ObjectFit::Contain)
                                .into_any_element(),
                            None => icon(true),
                        }),
                )
                .child(name.w_full().text_center())
        } else {
            cell.child(icon(false)).child(name)
        }
    }

    fn header(
        &self,
        tab: &Tab,
        p: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let focused = self.column_focus.is_focused(window);
        let cursor = self.focused_column();
        div()
            .id("file-list-header")
            .role(Role::Row)
            .aria_label("Archive column headers")
            .aria_row_index(0)
            .aria_description("Use Left or Right to select a column, Enter to sort, Shift+Left or Shift+Right to resize, and Shift+F10 to show or hide columns.")
            .track_focus(&self.column_focus)
            .key_context("ArchiveColumnHeader")
            .on_action(cx.listener(|this, _: &PreviousColumn, _, cx| this.step_column(false, cx)))
            .on_action(cx.listener(|this, _: &NextColumn, _, cx| this.step_column(true, cx)))
            .on_action(cx.listener(|this, _: &SortColumn, _, cx| {
                this.set_sort(Column::ALL[this.focused_column()], cx);
            }))
            .on_action(cx.listener(|this, _: &NarrowColumn, _, cx| this.adjust_focused_column(-RESIZE_STEP, cx)))
            .on_action(cx.listener(|this, _: &WidenColumn, _, cx| this.adjust_focused_column(RESIZE_STEP, cx)))
            .on_action(cx.listener(move |this, _: &ShowColumns, window, cx| {
                let viewport = this.column_scroll.bounds();
                let (left, _) = this.column_span(this.focused_column());
                let x = (viewport.left() + left + this.column_scroll.offset().x)
                    .clamp(viewport.left(), viewport.right());
                this.show_column_menu(point(x, viewport.top() + px(p.h_header)), window, cx);
            }))
            .debug_selector(|| "file-list-header".into())
            .flex_none()
            .h(px(p.h_header) + gpui::px(1.))
            .map(|d| {
                if panels(p) {
                    d.mx(px(LIST_MARGIN))
                        .px(px(ROW_PADDING - LIST_MARGIN))
                        .text_size(px(12.))
                } else {
                    d.w_full().px(px(ROW_PADDING)).bg(p.bg_chrome).text_size(px(10.5))
                }
            })
            .flex()
            .items_center()
            .gap(px(10.))
            .border_b_1()
            .border_color(p.border_default)
            .children(
                Column::ALL
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| !self.col_hidden[*i])
                    .enumerate()
                    .map(|(visible_index, (index, column))| {
                        let chosen = tab.sort.column == column;
                        let label = if chosen {
                            format!(
                                "{} {}",
                                column.label(),
                                if tab.sort.descending { "▼" } else { "▲" }
                            )
                        } else {
                            column.label().to_owned()
                        };
                        let width = self.col_widths[index];
                        let descending = tab.sort.descending;
                        let cell = div()
                            .id(("column", index))
                            .debug_selector(move || format!("archive-column-{index}"))
                            .role(Role::ColumnHeader)
                            .aria_label(column.label())
                            .aria_column_index(visible_index)
                            .when(chosen, |d| d.a11y_synthetic_children(move |builder| {
                                use gpui::accesskit::SortDirection;
                                builder.parent_node().set_sort_direction(if descending {
                                    SortDirection::Descending
                                } else {
                                    SortDirection::Ascending
                                });
                            }))
                            .when(focused && index == cursor, |d| {
                                d.aria_active_descendant().when(window.last_input_was_keyboard(), |d| {
                                    d.child(div().absolute().inset_0().border_2().border_color(p.accent))
                                })
                            })
                            .relative()
                            .flex()
                            .items_center()
                            .h_full()
                            .text_color(if panels(p) {
                                p.text_faint
                            } else if column == Column::Name {
                                p.text_secondary
                            } else {
                                p.text_dim
                            })
                            .when(
                                matches!(column, Column::Size | Column::Packed | Column::Ratio),
                                |d| d.justify_end(),
                            )
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.column_cursor = index;
                                this.set_sort(column, cx);
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event: &gpui::MouseDownEvent, w, cx| {
                                    this.column_cursor = index;
                                    this.show_column_menu(event.position, w, cx);
                                }),
                            )
                            .child(if column == Column::Encrypted {
                                widgets::icon("lock", 13., quiet(p)).into_any_element()
                            } else {
                                if matches!(column, Column::Size | Column::Packed | Column::Ratio) {
                                    div().child(chrome::caption(&label, p)).into_any_element()
                                } else {
                                    text(chrome::caption(&label, p)).into_any_element()
                                }
                            })
                            .child(
                                div()
                                    .id("resize-column")
                                    .absolute()
                                    .right_0()
                                    .top_0()
                                    .bottom_0()
                                    .w(px(5.))
                                    .cursor(CursorStyle::ResizeLeftRight)
                                    .hover(move |s| s.bg(p.accent_tint))
                                    .on_drag(ResizeColumn(index), |_, _, _, cx| {
                                        cx.new(|_| DragPreview(None))
                                    })
                                    .on_drag_move::<ResizeColumn>(cx.listener(
                                        move |this, event: &DragMoveEvent<ResizeColumn>, _, cx| {
                                            let ResizeColumn(source) = event.drag(cx);
                                            if *source == index {
                                                let left = event.bounds.origin.x
                                                    - px(this.col_widths[index] - 5.);
                                                let width = f32::from(event.event.position.x - left) / scale::get();
                                                this.resize_column(index, width, cx);
                                            }
                                        },
                                    )),
                            );
                        sized(cell, column, width)
                    }),
            )
    }

    fn row(&self, i: usize, p: Palette, window: &Window, cx: &Context<Self>) -> AnyElement {
        let Some(tab) = self.tab() else {
            return div().into_any_element();
        };
        let Some(row) = tab.view.rows.get(i) else {
            return div().into_any_element();
        };
        let damage = member_damage(tab, row);
        let selected = tab.selection.contains(row.id);
        let global = matches!(tab.query, Query::Archive(_));
        let columns = Column::ALL
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !self.col_hidden[*i]);
        self.member_item(tab, row, Role::Row, p, cx)
            .when(window.is_a11y_active(), |d| {
                let cells = columns
                    .clone()
                    .map(|(_, column)| {
                        let label = match column {
                            Column::Name if global => row.path.clone(),
                            _ => value(row, column),
                        };
                        (column, label)
                    })
                    .collect::<Vec<_>>();
                d.aria_row_index(i + 1)
                    .a11y_synthetic_children(move |builder| {
                        // Details cells painted on canvases have no accessibility nodes.
                        for (index, (column, label)) in cells.into_iter().enumerate() {
                            let mut node = gpui::accesskit::Node::new(Role::Cell);
                            node.set_column_index(index);
                            node.set_label(label);
                            node.set_description(column.label());
                            builder.push_child(builder.synthetic_node_id(column), node);
                        }
                    })
            })
            .items_center()
            .flex_none()
            .w_full()
            .h(px(p.h_row_compact))
            .gap(px(10.))
            .map(|d| {
                if panels(p) {
                    return d.px(px(ROW_PADDING - LIST_MARGIN));
                }
                d.px(px(ROW_PADDING))
                    .border_b_1()
                    .border_color(p.border_row)
                    .when(i % 2 == 1 && !selected, |d| d.bg(p.bg_row_alt))
            })
            .children(
                columns
                    .clone()
                    .filter(|(_, column)| matches!(column, Column::Encrypted | Column::Name))
                    .map(|(index, column)| {
                        if column == Column::Name
                            && !row.folder
                            && damage.is_none()
                            && row.version_count <= 1
                        {
                            return sized(
                                table_name(row, global, selected, p),
                                column,
                                self.col_widths[index],
                            )
                            .into_any_element();
                        }
                        let cell = if column == Column::Encrypted {
                            div()
                                .flex()
                                .items_center()
                                .overflow_hidden()
                                .when(row.encrypted == Some(true), |d| {
                                    d.child(widgets::icon("lock", 13., p.accent_text))
                                })
                        } else {
                            div()
                                .flex()
                                .items_center()
                                .overflow_hidden()
                                .gap(px(8.))
                                .child(if row.folder {
                                    widgets::icon("folder", 16., folder_color(p)).into_any_element()
                                } else {
                                    entry_badge(row, false, p).into_any_element()
                                })
                                .child(
                                    text(if global {
                                        row.path.clone()
                                    } else {
                                        row.name.clone()
                                    })
                                    .text_color(
                                        if damage.is_some() || row.unsafe_name.is_some() {
                                            p.error_text
                                        } else {
                                            entry_name(selected, p)
                                        },
                                    ),
                                )
                                .when_some(damage, |d, damage| {
                                    d.child(bb::chip(
                                        "member-integrity",
                                        damage.label(),
                                        Tone::Error,
                                        false,
                                        p,
                                    ))
                                })
                                .when(row.version_count > 1, |d| {
                                    d.child(
                                        div()
                                            .text_color(p.text_dim)
                                            .text_size(px(10.))
                                            .child(format!("×{}", row.version_count)),
                                    )
                                })
                        };
                        sized(cell, column, self.col_widths[index]).into_any_element()
                    }),
            )
            .children(table_metadata(
                row,
                columns
                    .filter(|(_, column)| !matches!(column, Column::Encrypted | Column::Name))
                    .map(|(index, column)| (column, self.col_widths[index])),
                p,
                window,
            ))
            .into_any_element()
    }

    fn member_item(
        &self,
        tab: &Tab,
        row: &EntryRow,
        role: Role,
        p: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let id = row.id;
        let selected = tab.selection.contains(id);
        div()
            .id(("member", id.0 as usize))
            .role(role)
            .aria_label(if matches!(tab.query, Query::Archive(_)) {
                row.path.clone()
            } else {
                row.name.clone()
            })
            .aria_selected(selected)
            .when_some(member_damage(tab, row), |d, damage| {
                d.aria_description(damage.label())
            })
            .debug_selector(move || format!("member-{}", id.0))
            .flex()
            .map(|d| match (panels(p), role) {
                (true, Role::Row) => d
                    .relative()
                    .group(ROW_GROUP)
                    .child(chrome::row_fill(selected, ROW_GROUP, p)),
                (true, _) if selected => d.bg(chrome::selected(p)),
                (true, _) => d.hover(move |s| s.bg(chrome::hover(p))),
                (false, _) if selected => d
                    .bg(p.accent.opacity(0.13))
                    .shadow(vec![widgets::inset_bar(p.accent)]),
                (false, _) => d.hover(move |s| s.bg(p.bg_chrome)),
            })
            .when(selected, |d| d.text_color(p.text_primary))
            .on_click(cx.listener(move |this, event: &ClickEvent, w, cx| {
                this.list_focus.focus(w, cx);
                this.select_row(id, event.modifiers(), cx);
                if event.click_count() == 2 {
                    this.activate_row(cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, w, cx| {
                    this.list_focus.focus(w, cx);
                    this.select_row(id, gpui::Modifiers::default(), cx);
                    this.open_menu(Menu::Entry, Some(event.position), w, cx);
                }),
            )
            .map(|d| self.hook_member_drag(d, id, cx))
    }

    fn details(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let tab = self.tab().expect("an open archive");
        let session = tab.session().expect("indexed");
        let selected = tab.selection.count;
        div()
            .id("details-pane")
            .debug_selector(|| "details-pane".into())
            .role(Role::Complementary)
            .aria_label("Details")
            .w(px(self.details_width))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .gap(px(p.space_14))
            .p(px(p.space_16))
            .when(!panels(p), |d| d.bg(p.bg_panel))
            .border_l_1()
            .border_color(p.border_default)
            .when(selected > 1, |d| {
                d.child(
                    div()
                        .text_color(p.text_primary)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!(
                            "{} items · {}",
                            fmt::count(selected as u64),
                            fmt::size(tab.selection.size)
                        )),
                )
            })
            .when(selected <= 1, |d| {
                d.child(match tab.current() {
                    Some(row) => self.entry_details(row, p, cx).into_any_element(),
                    None => div()
                        .text_color(p.text_dim)
                        .child("Select an entry to see details")
                        .into_any_element(),
                })
            })
            .child(
                div()
                    .id("archive-properties-card")
                    .debug_selector(|| "archive-properties-card".into())
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .mt(px(6.))
                    .p(px(12.))
                    .rounded(px(p.radius_card))
                    .map(|d| {
                        if panels(p) {
                            d.bg(p.bg_control)
                        } else {
                            d.bg(p.bg_chrome).border_1().border_color(p.border_default)
                        }
                    })
                    .child(
                        div()
                            .map(|d| {
                                if panels(p) {
                                    d.text_color(p.text_primary)
                                } else {
                                    d.text_color(p.text_dim).text_size(px(10.))
                                }
                            })
                            .font_weight(FontWeight::MEDIUM)
                            .pb(px(2.))
                            .child(chrome::caption("Archive", p)),
                    )
                    .child(property(
                        "Format",
                        if session.info.solid == Some(true) {
                            format!("{} · solid", session.info.format_name)
                        } else {
                            session.info.format_name.clone()
                        },
                        p,
                    ))
                    .child(property(
                        "Volumes",
                        if session.info.volumes > 1 {
                            fmt::count(session.info.volumes)
                        } else if session.info.multi_volume {
                            "Incomplete set".into()
                        } else {
                            UNKNOWN.into()
                        },
                        p,
                    ))
                    .child(property("Dictionary", UNKNOWN.into(), p))
                    .child(property("Recovery", UNKNOWN.into(), p))
                    .child(property(
                        "Comment",
                        session
                            .info
                            .comment
                            .as_deref()
                            .map(fmt::label)
                            .unwrap_or_else(|| UNKNOWN.into()),
                        p,
                    )),
            )
    }

    fn entry_details(&self, row: &EntryRow, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let damage = row
            .entry
            .and_then(|entry| self.tab()?.test_report.as_ref()?.damage(entry));
        div()
            .flex()
            .flex_col()
            .gap(px(p.space_14))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(entry_badge(row, true, p))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .child(row.name.clone())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(13.5))
                                    .text_color(p.text_primary),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(p.text_dim)
                                    .child(row.kind_label()),
                            ),
                    ),
            )
            .when_some(damage, |d, damage| {
                d.child(
                    div()
                        .id("detail-integrity")
                        .debug_selector(|| "detail-integrity".into())
                        .child(bb::chip(
                            "detail-integrity-chip",
                            damage.label(),
                            Tone::Error,
                            false,
                            p,
                        )),
                )
            })
            .when(row.encrypted == Some(true), |d| {
                d.child(div().flex().child(bb::chip(
                    "detail-encryption",
                    "Encrypted",
                    Tone::Accent,
                    false,
                    p,
                )))
            })
            .when(row.unsafe_name.is_some(), |d| {
                d.child(div().flex().child(bb::chip(
                    "unsafe",
                    "Unsafe member name",
                    Tone::Warn,
                    false,
                    p,
                )))
            })
            .when_some(row.fraction(), |d, ratio| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .justify_between()
                                .text_size(px(11.))
                                .text_color(p.text_dim)
                                .child("Compression")
                                .child(
                                    div()
                                        .text_color(p.text_secondary)
                                        .child(format!("{} of original", fmt::ratio(ratio))),
                                ),
                        )
                        .child(bb::progress(
                            "compression",
                            "Packed fraction",
                            ratio as f32,
                            Progress::Stopped,
                            ProgressStyle {
                                thin: true,
                                show_text: false,
                            },
                            p,
                        )),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .children(
                        [
                            ("Size", Column::Size),
                            ("Packed", Column::Packed),
                            ("Modified", Column::Modified),
                            ("CRC32", Column::Crc),
                            ("Method", Column::Method),
                        ]
                        .map(|(title, col)| property(title, value(row, col), p)),
                    )
                    .child(property("Path", row.path.clone(), p)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(if let Some(reason) = self.cannot_extract() {
                        widgets::tip(
                            reason.clone(),
                            bb::button("detail-extract", "Extract…", Button::Disabled, false, p)
                                .aria_description(reason)
                                .a11y_synthetic_children(|b| b.parent_node().set_disabled()),
                        )
                        .into_any_element()
                    } else {
                        widgets::focusable_button(
                            bb::button("detail-extract", "Extract…", Button::Primary, false, p),
                            "Extract…",
                            p,
                            button_action(cx, |this, window, cx| {
                                this.open_extract_dialog(true, window, cx)
                            }),
                        )
                        .into_any_element()
                    })
                    .child(if let Some(reason) = self.member_unavailable(true) {
                        widgets::unavailable(
                            bb::button("detail-open", "Open", Button::Disabled, false, p),
                            "Open",
                            reason,
                        )
                        .into_any_element()
                    } else {
                        widgets::focusable_button(
                            bb::button("detail-open", "Open", Button::Default, false, p),
                            "Open",
                            p,
                            button_action(cx, |this, _, cx| this.activate_row(cx)),
                        )
                        .into_any_element()
                    })
                    .child(widgets::focusable_button(
                        bb::button("detail-copy", "Copy path", Button::Ghost, false, p),
                        "Copy path",
                        p,
                        button_action(cx, |this, _, cx| this.copy_path(cx)),
                    )),
            )
    }

    fn status(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let tab = self.tab().filter(|t| t.session().is_some());
        let info = tab.and_then(Tab::session).map(|s| &s.info);
        let label = self.notice.clone().unwrap_or_else(|| {
            if let Some(stream) = self.tab().and_then(Tab::stream) {
                return format!(
                    "{} stream · {} compressed",
                    stream.filter.name(),
                    fmt::size(stream.packed_size)
                );
            }
            tab.map_or("No archive open".into(), |tab| {
                if tab.selection.count > 0 {
                    format!(
                        "{} of {} selected · {}",
                        fmt::count(tab.selection.count as u64),
                        fmt::count(tab.view.rows.len() as u64),
                        fmt::size(tab.selection.size)
                    )
                } else if matches!(tab.query, Query::Archive(_)) {
                    format!(
                        "{} matches in archive",
                        fmt::count(tab.view.rows.len() as u64)
                    )
                } else {
                    format!(
                        "{} of {} items",
                        fmt::count(tab.view.rows.len() as u64),
                        fmt::count(tab.view.within as u64)
                    )
                }
            })
        });
        div()
            .id("status")
            .role(Role::Status)
            .aria_label(label.clone())
            .debug_selector(|| "archive-status".into())
            .flex_none()
            .flex()
            .items_center()
            .gap(px(p.space_14))
            .min_h(px(p.h_header))
            .px(px(14.))
            .border_t_1()
            .border_color(p.border_default)
            .map(|d| {
                if panels(p) {
                    d.py(px(3.)).text_size(px(12.)).text_color(p.text_faint)
                } else {
                    d.py(px(4.))
                        .bg(p.bg_toolbar)
                        .text_size(px(11.5))
                        .text_color(p.text_dim)
                }
            })
            .child(text(label))
            .children(self.member_status(p, cx))
            .children(self.jobs_status(p, cx))
            .when_some(info, |d, info| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .flex_none()
                        .child(
                            div()
                                .flex_none()
                                .rounded(px(p.radius_chip))
                                .px(px(6.))
                                .bg(p.bg_track)
                                .text_color(p.text_muted)
                                .child(info.format_name.clone()),
                        )
                        .when(info.solid == Some(true), |d| {
                            d.child(bb::chip("solid", "Solid", Tone::Default, false, p))
                        })
                        .when(info.encrypted_entries > 0 || info.encrypted_headers, |d| {
                            d.child(bb::chip("encrypted", "Encrypted", Tone::Accent, false, p))
                        })
                        .when(info.is_split(), |d| {
                            d.child(bb::chip("volumes", "Multi-volume", Tone::Cyan, false, p))
                        }),
                )
                .child(div().flex_none().ml_auto().child(totals(info)))
            })
    }
}

// After the always-visible archive label, keep the longest suffix that fits.
// Stop measuring once either sequence exceeds the budget, even for deep paths.
fn visible_crumb_suffix(
    len: usize,
    available: gpui::Pixels,
    separator: gpui::Pixels,
    width: impl Fn(usize) -> gpui::Pixels,
) -> usize {
    if len <= 2 {
        return 1;
    }
    let root = width(0);
    let mut total = root;
    for index in 1..len {
        total += width(index) + separator;
        if total > available {
            // Leave one or more ancestors behind the ellipsis. Very narrow
            // fields can still ellipsize both the archive and current labels.
            let mut start = len - 1;
            let mut used = root + width(start) + separator * 2. + px(13.);
            for index in (2..start).rev() {
                used += width(index) + separator;
                if used > available {
                    break;
                }
                start = index;
            }
            return start;
        }
    }
    1
}

#[cfg(test)]
#[test]
fn breadcrumb_fit_uses_width_even_for_deep_paths() {
    let fit = |len, available| {
        visible_crumb_suffix(len, gpui::px(available), gpui::px(25.), |_| gpui::px(36.))
    };
    assert_eq!(fit(6, 350.), 1);
    assert_eq!(fit(6, 250.), 4);
    assert_eq!(fit(6, 100.), 5);
    assert_eq!(fit(1000, 100.), 999);
}

fn sized<T: Styled>(cell: T, column: Column, width: f32) -> T {
    if column == Column::Name {
        cell.min_w(px(width)).flex_1()
    } else {
        cell.w(px(width)).flex_none()
    }
}

/// Room at each end of a breadcrumb, a row and the rounded list, and the tab strip's height.
const CRUMB_PADDING: f32 = 8.;
const ROW_PADDING: f32 = 14.;
const LIST_MARGIN: f32 = 8.;
const TAB_STRIP: f32 = 40.;
const ROW_GROUP: &str = "member-row";
/// How many of the toolbar's first commands show their names in Dark: Add to View.
const LABELLED_COMMANDS: usize = 5;

fn current_crumb_weight(p: Palette) -> FontWeight {
    if panels(p) {
        FontWeight::MEDIUM
    } else {
        FontWeight::SEMIBOLD
    }
}

/// Dark's names are quiet until selected.
fn entry_name(selected: bool, p: Palette) -> gpui::Rgba {
    if panels(p) && !selected {
        p.text_muted
    } else {
        p.text_primary
    }
}

fn folder_color(p: Palette) -> gpui::Rgba {
    if panels(p) {
        p.text_muted
    } else {
        p.accent_text
    }
}

/// Counts and icons beside a name.
fn quiet(p: Palette) -> gpui::Rgba {
    if panels(p) { p.text_faint } else { p.text_dim }
}

fn sidebar_name(p: Palette) -> gpui::Rgba {
    if panels(p) {
        p.text_muted
    } else {
        p.text_secondary
    }
}

/// A sidebar row's text size and corners.
fn sidebar_text(row: Stateful<Div>, p: Palette) -> Stateful<Div> {
    if panels(p) {
        row.text_size(px(13.))
            .rounded(px(p.radius_control))
            .flex_none()
    } else {
        row.text_size(px(12.5))
    }
}

const GRID_PADDING: f32 = 10.;
const GRID_GAP: f32 = 7.;

fn grid_columns(mode: ViewMode, width: f32) -> usize {
    let cell = match mode {
        ViewMode::Details => return 1,
        ViewMode::List => 184.,
        ViewMode::Thumbnails => 132.,
    };
    (((width - 2. * GRID_PADDING + GRID_GAP) / (cell + GRID_GAP)).floor() as usize).max(1)
}

fn empty_members(tab: &Tab, p: Palette) -> Div {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_color(p.text_dim)
        .child(if matches!(tab.query, Query::All) {
            "This folder is empty"
        } else {
            "No matches"
        })
}

fn member_damage(tab: &Tab, row: &EntryRow) -> Option<xt_core::integrity::Damage> {
    row.entry
        .and_then(|entry| tab.test_report.as_ref()?.damage(entry))
}

fn text(value: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .flex_1()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .child(value.into())
}

fn property(title: &'static str, value: String, p: Palette) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(10.))
        .child(
            div()
                .w(px(84.))
                .flex_none()
                .text_color(p.text_dim)
                .child(title),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .text_color(p.text_body)
                .when(matches!(title, "CRC32" | "Path"), |d| {
                    d.font_family(p.mono).text_size(px(11.5))
                })
                .child(value),
        )
}

fn badge_text(row: &EntryRow) -> String {
    if row.folder {
        "DIR".into()
    } else {
        row.name
            .rsplit_once('.')
            .filter(|(stem, x)| !stem.is_empty() && !x.is_empty())
            .map_or("FILE".into(), |(_, ext)| {
                ext.chars().take(5).collect::<String>().to_uppercase()
            })
    }
}

fn entry_badge(row: &EntryRow, large: bool, p: Palette) -> Div {
    div()
        .flex_none()
        .w(px(if large { 48. } else { 30. }))
        .h(px(if large { 56. } else { 15. }))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(p.radius_chip))
        .bg(p.bg_track)
        .font_family(p.mono)
        .text_size(px(if large { 10. } else { 8.5 }))
        .text_color(p.text_dim)
        .when(large, |d| {
            d.items_end()
                .pb(px(8.))
                .rounded(px(p.radius_card))
                .border_1()
                .border_color(p.border_strong)
                .bg(p.bg_chrome)
                .text_color(if panels(p) { p.text_dim } else { p.accent_text })
        })
        .child(if row.folder && !large {
            widgets::icon("folder", 16., folder_color(p)).into_any_element()
        } else {
            text(badge_text(row)).text_center().into_any_element()
        })
}

fn value(row: &EntryRow, column: Column) -> String {
    let text = match column {
        Column::Size => Some(fmt::size(row.size)),
        Column::Packed => row.packed.map(fmt::size),
        Column::Ratio => row.fraction().map(fmt::ratio),
        Column::Modified => row.modified.and_then(fmt::date),
        Column::Attr => Some(fmt::attributes(row.kind, row.mode).into()),
        Column::Crc => row.crc.map(|value| format!("{value:08X}")),
        Column::Method => row.method.clone(),
        Column::Encrypted => row.encrypted.map(|v| if v { "Yes" } else { "No" }.into()),
        Column::Name => Some(row.name.clone()),
    };
    text.unwrap_or_else(|| UNKNOWN.into())
}

fn table_name(
    row: &EntryRow,
    global: bool,
    selected: bool,
    palette: Palette,
) -> impl IntoElement + Styled {
    let name = SharedString::from(if global { &row.path } else { &row.name }.clone());
    let name_color = if row.unsafe_name.is_some() {
        palette.error_text
    } else {
        entry_name(selected, palette)
    };
    let badge = SharedString::from(badge_text(row));
    canvas(
        move |bounds, window, cx| {
            let badge_size = size(window.pixel_snap(px(30.)), window.pixel_snap(px(15.)));
            let badge_bounds = Bounds::new(
                point(
                    bounds.left(),
                    window.pixel_snap(bounds.top() + (bounds.size.height - badge_size.height) / 2.),
                ),
                badge_size,
            );
            let name_bounds = Bounds::from_corners(
                point(
                    (badge_bounds.right() + window.pixel_snap(px(8.))).min(bounds.right()),
                    bounds.top(),
                ),
                bounds.bottom_right(),
            );
            let mut style = window.text_style();
            style.color = name_color.into();
            let label = TableText::layout(name, name_bounds, &style, TextAlign::Left, window, cx);
            style.color = palette.text_dim.into();
            style.font_family = palette.mono.into();
            style.font_size = px(8.5).into();
            let badge =
                TableText::layout(badge, badge_bounds, &style, TextAlign::Center, window, cx);
            (badge_bounds, badge, label)
        },
        move |bounds, (badge_bounds, badge, name), window, cx| {
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                window.paint_quad(
                    gpui::fill(badge_bounds, palette.bg_track)
                        .corner_radii(px(palette.radius_chip)),
                );
                window.paint_layer(bounds, |window| {
                    badge.paint(window, cx);
                    name.paint(window, cx);
                });
            });
        },
    )
    .h_full()
}

struct TableText {
    line: std::sync::Arc<gpui::LineLayout>,
    bounds: Bounds<gpui::Pixels>,
    origin: gpui::Point<gpui::Pixels>,
    baseline: gpui::Pixels,
    color: gpui::Hsla,
}

impl TableText {
    fn layout(
        text: SharedString,
        bounds: Bounds<gpui::Pixels>,
        style: &TextStyle,
        align: TextAlign,
        window: &Window,
        cx: &App,
    ) -> Self {
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.pixel_snap(
            style
                .line_height
                .to_pixels(font_size.into(), window.rem_size()),
        );
        let runs = [style.to_run(text.len())];
        let mut line = window
            .text_system()
            .layout_line(&text, font_size, &runs, None);
        if align != TextAlign::Right && line.width > bounds.size.width {
            let (short, runs) = cx
                .text_system()
                .line_wrapper(style.font(), font_size)
                .truncate_line(text, bounds.size.width, "…", &runs, TruncateFrom::End);
            line = window
                .text_system()
                .layout_line(&short, font_size, &runs, None);
        }
        let x = match align {
            TextAlign::Left => bounds.left(),
            TextAlign::Center => (bounds.left() + bounds.right() - line.width) / 2.,
            TextAlign::Right => bounds.right() - line.width.ceil(),
        };
        let y = window.pixel_snap(bounds.top() + (bounds.size.height - line_height) / 2.);
        let baseline = (line_height - line.ascent - line.descent) / 2. + line.ascent;
        Self {
            line,
            bounds,
            origin: point(x, y),
            baseline,
            color: style.color,
        }
    }

    fn paint(&self, window: &mut Window, cx: &App) {
        window.with_content_mask(
            Some(ContentMask {
                bounds: self.bounds,
            }),
            |window| {
                let visible = window.content_mask().bounds;
                if visible.is_empty() {
                    return;
                }
                for run in &self.line.runs {
                    let extent = cx
                        .text_system()
                        .bounding_box(run.font_id, self.line.font_size)
                        .size;
                    for glyph in &run.glyphs {
                        let x = self.origin.x + glyph.position.x;
                        if !Bounds::new(point(x, self.origin.y), extent).intersects(&visible) {
                            continue;
                        }
                        let position = point(x, self.origin.y + self.baseline + glyph.position.y);
                        if glyph.is_emoji {
                            let _ = window.paint_emoji(
                                position,
                                run.font_id,
                                glyph.id,
                                self.line.font_size,
                            );
                        } else {
                            let _ = window.paint_glyph(
                                position,
                                run.font_id,
                                glyph.id,
                                self.line.font_size,
                                self.color,
                            );
                        }
                    }
                }
            },
        );
    }
}

// The metadata columns have fixed widths and no interactions of their own.
// Paint them together so each visible row needs a single layout node for them.
fn table_metadata(
    row: &EntryRow,
    columns: impl Iterator<Item = (Column, f32)>,
    palette: Palette,
    window: &Window,
) -> Option<impl IntoElement> {
    let gap = window.pixel_snap(px(10.));
    let mut offset = gpui::px(0.);
    let cells: Vec<_> = columns
        .map(|(column, width)| {
            let width = window.pixel_snap(px(width));
            let left = offset;
            offset += width + gap;
            (column, left, width, SharedString::from(value(row, column)))
        })
        .collect();
    if cells.is_empty() {
        return None;
    }
    let (color, figures, figure_size) = if panels(palette) {
        // xxplorer sets Dark's figures in its UI font, quieter than the names.
        (palette.text_faint, palette.font, 12.)
    } else {
        (palette.text_secondary, palette.mono, 11.)
    };
    let color = gpui::Hsla::from(color);
    Some(
        canvas(
            move |bounds, window, cx| {
                let mut text_style = window.text_style();
                text_style.color = color;
                let mut figure_style = text_style.clone();
                figure_style.font_family = figures.into();
                figure_style.font_size = px(figure_size).into();
                cells
                    .into_iter()
                    .map(|(column, offset, width, text)| {
                        let align =
                            if matches!(column, Column::Size | Column::Packed | Column::Ratio) {
                                TextAlign::Right
                            } else {
                                TextAlign::Left
                            };
                        let style = if matches!(column, Column::Attr | Column::Crc) {
                            &figure_style
                        } else {
                            &text_style
                        };
                        let left = bounds.left() + offset;
                        let clip = Bounds::from_corners(
                            point(left, bounds.top()),
                            point(left + width, bounds.bottom()),
                        );
                        TableText::layout(text, clip, style, align, window, cx)
                    })
                    .collect::<Vec<_>>()
            },
            move |bounds, cells, window, cx| {
                // The clipped cells cannot overlap. Give their glyphs one
                // paint order so GPUI records one layer for the row.
                window.paint_layer(bounds, |window| {
                    for cell in cells {
                        cell.paint(window, cx);
                    }
                });
            },
        )
        .w(offset - gap)
        .h_full()
        .flex_none(),
    )
}

fn totals(info: &EngineInfo) -> String {
    let packed = info.packed_size.unwrap_or(info.archive_size);
    let ratio = fmt::packed_fraction(info.unpacked_size, Some(packed))
        .map(|r| format!(" ({})", fmt::ratio(r)))
        .unwrap_or_default();
    format!(
        "{} items · {} → {}{}",
        fmt::count(info.entries),
        fmt::size(info.unpacked_size),
        fmt::size(packed),
        ratio
    )
}

#[derive(Clone, Copy)]
enum Command {
    Open,
    Close,
    Quit,
    SelectAll,
    Clear,
    Invert,
    Copy,
    #[cfg(windows)]
    CopyFiles,
    Find,
    FolderPane,
    DetailsPane,
    Refresh,
    Info,
    TestArchive,
    AddArchive,
    RenameMember,
    DeleteMembers,
    ConvertArchive,
    Details,
    ListMode,
    ThumbnailMode,
    Activate,
    View,
    ExtractTo,
    ExtractHere,
    AddFavorite,
    ManageFavorites,
    OpenRecent(usize),
    OpenFavorite(usize),
    RemoveFavorite(usize),
    Settings,
    Sort(Column),
    GoTo(NodeId),
    OpenMenu(Menu),
    Disabled,
}

impl Command {
    fn bound_action(self) -> Option<Box<dyn gpui::Action>> {
        Some(match self {
            Self::Open => Box::new(OpenArchive),
            Self::Close => Box::new(CloseTab),
            Self::Quit => Box::new(Quit),
            Self::SelectAll => Box::new(SelectAll),
            Self::Clear => Box::new(SelectNone),
            Self::Invert => Box::new(InvertSelection),
            Self::Copy => Box::new(CopyPath),
            #[cfg(windows)]
            Self::CopyFiles => Box::new(CopyArchiveMembers),
            Self::Find => Box::new(Find),
            Self::FolderPane => Box::new(ToggleFolderPane),
            Self::DetailsPane => Box::new(ToggleDetails),
            Self::Refresh => Box::new(Refresh),
            Self::Info => Box::new(ArchiveInfo),
            Self::TestArchive => Box::new(TestArchive),
            Self::AddArchive => Box::new(AddArchive),
            Self::Details => Box::new(Details),
            Self::ListMode => Box::new(ListMode),
            Self::ThumbnailMode => Box::new(ThumbnailMode),
            Self::Activate => Box::new(ActivateRow),
            Self::View => Box::new(ViewMember),
            Self::ExtractTo => Box::new(ExtractTo),
            Self::ExtractHere => Box::new(ExtractHere),
            Self::Settings => Box::new(MenuSettings),
            _ => return None,
        })
    }
}

fn key_hint(shortcut: &'static str) -> AnyElement {
    use mkit::key_hint::{KeyChord, KeyHint};
    match KeyChord::parse(shortcut) {
        Some(chord) => KeyHint::new(chord).inline().into_any_element(),
        None => div().child(shortcut).into_any_element(),
    }
}

struct MenuEntry {
    label: SharedString,
    shortcut: &'static str,
    action: Command,
    reason: Option<String>,
}

impl MenuEntry {
    fn item(label: impl Into<SharedString>, shortcut: &'static str, action: Command) -> Self {
        Self {
            label: label.into(),
            shortcut,
            action,
            reason: None,
        }
    }

    fn unavailable(
        label: impl Into<SharedString>,
        shortcut: &'static str,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            label: label.into(),
            shortcut,
            action: Command::Disabled,
            reason: Some(reason.into()),
        }
    }

    fn if_available(mut self, state: bool, reason: &'static str) -> Self {
        if !state {
            self.reason = Some(reason.into());
        }
        self
    }
}

const MENU_HEADERS: [(Menu, &str); 7] = [
    (Menu::File, "File"),
    (Menu::Edit, "Edit"),
    (Menu::View, "View"),
    (Menu::Commands, "Commands"),
    (Menu::Favorites, "Favorites"),
    (Menu::Tools, "Tools"),
    (Menu::Help, "Help"),
];

fn menu_parent(menu: Menu) -> Option<Menu> {
    match menu {
        Menu::Recent => Some(Menu::File),
        Menu::Sort => Some(Menu::View),
        Menu::Shortcuts | Menu::About => Some(Menu::Help),
        _ => None,
    }
}

impl Browser {
    pub(crate) fn focused_column(&self) -> usize {
        if self.col_hidden[self.column_cursor] {
            Column::ALL
                .iter()
                .position(|col| *col == Column::Name)
                .unwrap()
        } else {
            self.column_cursor
        }
    }

    fn table_width(&self) -> gpui::Pixels {
        let columns: f32 = self
            .col_widths
            .iter()
            .zip(self.col_hidden)
            .filter(|(_, hidden)| !hidden)
            .map(|(width, _)| width + 10.)
            .sum();
        px(columns + 18.)
    }

    fn column_span(&self, index: usize) -> (gpui::Pixels, gpui::Pixels) {
        // The Name column fills the room left over after every column's minimum width.
        let extra_name_width =
            (self.column_scroll.bounds().size.width - self.table_width()).max(gpui::px(0.));
        let mut left = px(14.);
        for (i, column) in Column::ALL.into_iter().enumerate() {
            if self.col_hidden[i] {
                continue;
            }
            let mut width = px(self.col_widths[i]);
            if column == Column::Name {
                width += extra_name_width;
            }
            let right = left + width;
            if i == index {
                return (left, right);
            }
            left = right + px(10.);
        }
        (left, left)
    }

    pub(crate) fn reveal_column(&self, index: usize) {
        let viewport = self.column_scroll.bounds().size.width;
        let (left, right) = self.column_span(index);
        let mut offset = self.column_scroll.offset();
        if left + offset.x < gpui::px(0.) || right - left > viewport {
            offset.x = -left;
        } else if right + offset.x > viewport {
            offset.x = viewport - right;
        }
        self.column_scroll.set_offset(offset);
    }

    fn step_column(&mut self, forward: bool, cx: &mut Context<Self>) {
        let index = self.focused_column();
        let next = if forward {
            (index + 1..Column::ALL.len()).find(|&i| !self.col_hidden[i])
        } else {
            (0..index).rev().find(|&i| !self.col_hidden[i])
        };
        if let Some(next) = next {
            self.column_cursor = next;
            self.reveal_column(next);
            cx.notify();
        }
    }

    fn resize_column(&mut self, index: usize, width: f32, cx: &mut Context<Self>) {
        let width = width.clamp(18., 400.);
        if self.col_widths[index] != width {
            self.col_widths[index] = width;
            self.queue_state_save(cx);
            cx.notify();
        }
    }

    fn adjust_focused_column(&mut self, delta: f32, cx: &mut Context<Self>) {
        let index = self.focused_column();
        self.resize_column(index, self.col_widths[index] + delta, cx);
        self.reveal_column(index);
        cx.notify();
    }

    fn show_column_menu(
        &mut self,
        point: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use mkit::dropdown_menu::{CheckedChanged, DropdownMenu, MenuItem, OpenChanged};
        self.dismiss_menu(window, cx);
        let items = Column::ALL
            .into_iter()
            .enumerate()
            .map(|(index, column)| {
                let mut item = MenuItem::new(index.to_string(), column.label())
                    .checked(!self.col_hidden[index]);
                if column == Column::Name {
                    item = item.disabled(true).shortcut("Always visible");
                }
                item
            })
            .collect();
        let return_focus = window
            .focused(cx)
            .unwrap_or_else(|| self.list_focus.clone());
        let dropdown = cx.new(|cx| {
            let mut dropdown = DropdownMenu::new(items)
                .anchor_at(point)
                .return_focus_to(&return_focus);
            dropdown.set_open(true, cx);
            dropdown
        });
        let changed = cx.subscribe(&dropdown, |this, _, event: &CheckedChanged, cx| {
            if let Ok(index) = event.0.parse::<usize>()
                && Column::ALL
                    .get(index)
                    .is_some_and(|column| *column != Column::Name)
            {
                this.col_hidden[index] = !event.1;
                this.write_state();
                cx.notify();
            }
        });
        let dismissed = cx.subscribe_in(
            &dropdown,
            window,
            move |this, _, event: &OpenChanged, window, cx| {
                if !event.0 {
                    return_focus.focus(window, cx);
                    this.dropdown = None;
                    cx.notify();
                }
            },
        );
        self.dropdown = Some(ColumnMenu {
            view: dropdown,
            focus_pending: true,
            _subscriptions: [changed, dismissed],
        });
        cx.notify();
    }

    fn shortcut_guide(&self, p: Palette) -> impl Iterator<Item = Div> {
        [
            ("Open archive", "Ctrl+O"),
            ("Close tab", "Ctrl+W"),
            ("Next archive tab", "Ctrl+Tab"),
            ("Previous archive tab", "Ctrl+Shift+Tab"),
            ("Back / forward", "Alt+Left / Alt+Right"),
            ("Go to parent folder", "Alt+Up"),
            ("Find in current folder", "Ctrl+F"),
            ("Find in entire archive", "Enter in search"),
            ("Select all entries", "Ctrl+A"),
            ("Open entry actions", "Shift+F10 on the list"),
            ("Copy entry path", "Ctrl+Shift+C"),
            ("Toggle folder pane", "F9"),
            ("Toggle details panel", "F11"),
            ("Move across focused column headers", "Left / Right"),
            ("Resize focused column", "Shift+Left / Shift+Right"),
            ("Show or hide Details columns", "Shift+F10 on a header"),
        ]
        .into_iter()
        .map(move |(label, shortcut)| {
            div()
                .flex()
                .items_center()
                .gap(px(20.))
                .h(px(p.h_row_compact))
                .px(px(p.space_8))
                .child(div().flex_1().child(label))
                .child(div().text_color(p.text_dim).child(key_hint(shortcut)))
        })
    }

    fn show_entry_actions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let details_left = self.column_scroll.bounds().left();
        let Some(tab) = self.tab_mut() else {
            return;
        };
        let Some(pitch) = tab.measured_line_height() else {
            return;
        };
        let scroll = tab.scroll.0.borrow();
        let viewport = scroll.base_handle.bounds();
        let offset = scroll.base_handle.offset().y;
        let columns = tab.visual_columns;
        let index = tab
            .selection
            .cursor
            .and_then(|id| tab.view.positions.get(&id).copied())
            .unwrap_or_else(|| ((-offset / pitch) as usize).saturating_mul(columns));
        let Some(entry) = tab.view.rows.get(index) else {
            return;
        };
        let id = entry.id;
        let below_entry = offset + pitch * ((index / columns) + 1);
        let last_pixel = (viewport.size.height - gpui::px(1.)).max(gpui::px(0.));
        let y = viewport.top() + below_entry.clamp(gpui::px(0.), last_pixel);
        let x = if tab.mode == ViewMode::Details {
            details_left + px(14.)
        } else {
            let step = (viewport.size.width - px(2. * GRID_PADDING - GRID_GAP)) / columns as f32;
            viewport.left() + px(GRID_PADDING) + step * (index % columns)
        };
        drop(scroll);
        if tab.selection.contains(id) {
            tab.selection.cursor = Some(id);
        } else {
            self.select_row(id, Modifiers::default(), cx);
        }
        self.open_menu(Menu::Entry, Some(point(x, y)), window, cx);
    }

    fn open_menu(
        &mut self,
        menu: Menu,
        point: Option<gpui::Point<gpui::Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.menu.is_none() {
            self.menu_return = window.focused(cx).map(|handle| handle.downgrade());
        }
        self.dropdown = None;
        self.menu = Some(menu);
        self.menu_point = point;
        self.menu_scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        self.menu_row = self
            .menu_entries(menu)
            .iter()
            .position(|item| item.reason.is_none());
        self.menu_focus.focus(window, cx);
        cx.notify();
    }

    fn dismiss_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            self.menu_point = None;
            self.menu_row = None;
            self.menu_return
                .take()
                .and_then(|handle| handle.upgrade())
                .unwrap_or_else(|| self.focus.clone())
                .focus(window, cx);
            cx.notify();
        }
    }

    fn toggle_menu(&mut self, menu: Menu, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu == Some(menu) {
            self.dismiss_menu(window, cx);
        } else {
            self.open_menu(menu, None, window, cx);
        }
    }

    fn move_menu_row(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(menu) = self.menu else { return };
        let enabled: Vec<_> = self
            .menu_entries(menu)
            .iter()
            .enumerate()
            .filter_map(|(i, row)| row.reason.is_none().then_some(i))
            .collect();
        let Some(first) = enabled.first().copied() else {
            return;
        };
        let at = self
            .menu_row
            .and_then(|row| enabled.iter().position(|i| *i == row));
        self.menu_row = Some(match (delta, at) {
            (isize::MIN, _) | (1, None) => first,
            (isize::MAX, _) | (-1, None) => enabled[enabled.len() - 1],
            (_, Some(at)) => {
                enabled[(at as isize + delta).rem_euclid(enabled.len() as isize) as usize]
            }
            (_, None) => first,
        });
        if let Some(row) = self.menu_row {
            self.menu_scroll.scroll_to_item(row);
        }
        cx.notify();
    }

    fn active_menu_command(&self) -> Option<Command> {
        let row = self
            .menu_entries(self.menu?)
            .into_iter()
            .nth(self.menu_row?)?;
        row.reason.is_none().then_some(row.action)
    }

    fn move_menu_horizontal(&mut self, next: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu else { return };
        if next && let Some(Command::OpenMenu(child)) = self.active_menu_command() {
            self.open_menu(child, None, window, cx);
        } else if !next && let Some(parent) = menu_parent(menu) {
            self.open_menu(parent, None, window, cx);
            self.menu_row = self
                .menu_entries(parent)
                .iter()
                .position(|row| matches!(row.action, Command::OpenMenu(child) if child == menu));
        } else if let Some(index) = MENU_HEADERS.iter().position(|(which, _)| *which == menu) {
            let offset = if next { 1 } else { MENU_HEADERS.len() - 1 };
            let header = MENU_HEADERS[(index + offset) % MENU_HEADERS.len()].0;
            self.open_menu(header, None, window, cx);
        }
        cx.notify();
    }

    fn menu_entries(&self, menu: Menu) -> Vec<MenuEntry> {
        use Command::*;
        use MenuEntry as E;
        let open = self.tab().and_then(Tab::session).is_some();
        let any = self.active.is_some();
        let selected = self.tab().and_then(Tab::current).is_some();
        match menu {
            Menu::File => vec![
                E::item("Open archive…", "Ctrl+O", Open),
                E::item("Open recent ›", "", OpenMenu(Menu::Recent))
                    .if_available(!self.recent.archives.is_empty(), "No saved recent archives"),
                E::item("Close tab", "Ctrl+W", Close).if_available(any, "No archive tab is open"),
                E::item("New archive…", "Ctrl+N", AddArchive),
                E::item("Properties / Info", "Alt+Enter", Info)
                    .if_available(open, "No archive is open"),
                E::item("Quit", "Ctrl+Q", Quit),
            ],
            Menu::Edit => vec![
                E::item("Select all", "Ctrl+A", SelectAll).if_available(open, "No archive is open"),
                E::item("Select none", "Esc", Clear).if_available(selected, "No selection"),
                E::item("Invert selection", "", Invert).if_available(open, "No archive is open"),
                E::item("Copy path", "Ctrl+Shift+C", Copy)
                    .if_available(selected, "Select an entry to copy its path"),
                E::item("Find in archive", "Ctrl+F", Find).if_available(open, "No archive is open"),
            ],
            Menu::View => vec![
                E::item("Details", "Ctrl+1", Details).if_available(open, "No archive is open"),
                E::item("List", "Ctrl+2", ListMode).if_available(open, "No archive is open"),
                E::item("Thumbnails", "Ctrl+3", ThumbnailMode)
                    .if_available(open, "No archive is open"),
                E::item(
                    if self.show_folders {
                        "✓ Folder pane"
                    } else {
                        "Folder pane"
                    },
                    "F9",
                    FolderPane,
                ),
                E::item(
                    if self.show_details {
                        "✓ Details panel"
                    } else {
                        "Details panel"
                    },
                    "F11",
                    DetailsPane,
                ),
                E::item("Sort by ›", "", OpenMenu(crate::browser::Menu::Sort))
                    .if_available(open, "No archive is open"),
                E::item("Refresh", "F5", Refresh).if_available(any, "No archive tab is open"),
            ],
            Menu::Commands => {
                let mut list = self
                    .command_items()
                    .into_iter()
                    .map(|(_, item)| item)
                    .collect::<Vec<_>>();
                list.insert(5, self.member_command(true));
                list
            }
            Menu::Favorites => vec![
                E::item("Add favorite folder…", "", AddFavorite),
                E::item(
                    if self.managing_favorites {
                        "Done managing favorites"
                    } else {
                        "Manage favorites…"
                    },
                    "",
                    ManageFavorites,
                ),
            ]
            .into_iter()
            .chain(self.favorites.folders.iter().enumerate().map(|(i, item)| {
                let name = path_label(&item.path);
                if self.managing_favorites {
                    E::item(format!("Remove {name}"), "", RemoveFavorite(i))
                } else {
                    E::item(name, "", OpenFavorite(i))
                }
            }))
            .collect(),
            Menu::Tools => vec![
                E::unavailable("Benchmark", "", "Not available in this build"),
                E::item("Settings…", "Ctrl+,", Settings),
            ],
            Menu::Recent => self
                .recent
                .archives
                .iter()
                .enumerate()
                .map(|(i, item)| {
                    E::item(path_label(&item.path), "", OpenRecent(i))
                        .if_available(!item.missing, "This archive file no longer exists")
                })
                .collect(),
            Menu::Help => vec![
                E::item("Keyboard shortcuts", "F1", OpenMenu(Menu::Shortcuts)),
                E::item("About xxtract", "", OpenMenu(Menu::About)),
            ],
            Menu::Shortcuts | Menu::About => Vec::new(),
            Menu::Ancestors(end) => self
                .tab()
                .into_iter()
                .flat_map(|tab| tab.view.crumbs.iter().take(end).skip(1))
                .map(|folder| E::item(folder.label.clone(), "", GoTo(folder.id)))
                .collect(),
            Menu::Sort => Column::ALL
                .into_iter()
                .map(|c| E::item(c.label(), "", Sort(c)))
                .collect(),
            Menu::Entry => {
                vec![
                    self.member_command(true),
                    self.member_command(false),
                    self.command_item("Extract To", "Alt+E"),
                    self.command_item("Extract Here", "Alt+W"),
                    self.command_item("Test", "Alt+T"),
                    self.command_item("Rename…", "F2"),
                    self.command_item("Delete", "Del"),
                    #[cfg(windows)]
                    E::item("Copy files", "Ctrl+C", CopyFiles)
                        .if_available(selected, "Select an archive member first"),
                    E::item("Copy path", "Ctrl+Shift+C", Copy)
                        .if_available(selected, "Select an entry"),
                    E::item("Properties", "Alt+Enter", Info)
                        .if_available(open, "No archive is open"),
                ]
            }
        }
    }

    fn use_command(&mut self, action: Command, window: &mut Window, cx: &mut Context<Self>) {
        if let Command::OpenMenu(menu) = action {
            self.open_menu(menu, None, window, cx);
            return;
        }
        if let Some(action) = action.bound_action() {
            self.dismiss_menu(window, cx);
            window.defer(cx, move |window, cx| window.dispatch_action(action, cx));
            return;
        }
        if !matches!(
            action,
            Command::ManageFavorites | Command::RemoveFavorite(_)
        ) {
            self.dismiss_menu(window, cx);
        }
        match action {
            Command::ConvertArchive => self.show_convert(window, cx),
            Command::RenameMember => self.rename_archive_member(window, cx),
            Command::DeleteMembers => self.delete_archive_members(window, cx),
            Command::AddFavorite => self.add_favorite(cx),
            Command::ManageFavorites => {
                self.managing_favorites = !self.managing_favorites;
            }
            Command::OpenRecent(i) => {
                if let Some(item) = self.recent.archives.get(i).filter(|item| !item.missing) {
                    self.open(item.path.clone(), cx);
                }
            }
            Command::OpenFavorite(i) => {
                if let Some(item) = self.favorites.folders.get(i) {
                    self.choose_archive_at(Some(item.path.clone()), cx);
                }
            }
            Command::RemoveFavorite(i) => {
                if let Some(item) = self.favorites.folders.get(i) {
                    let path = item.path.clone();
                    self.favorites.remove(&path);
                    if self
                        .menu_row
                        .is_some_and(|row| row >= self.menu_entries(Menu::Favorites).len())
                    {
                        self.move_menu_row(isize::MAX, cx);
                    }
                }
            }
            Command::Sort(col) => self.set_sort(col, cx),
            Command::GoTo(id) => {
                self.navigate(id, cx);
                self.list_focus.focus(window, cx);
            }
            _ => {}
        }
        if matches!(action, Command::RemoveFavorite(_)) {
            self.write_state();
        }
        cx.notify();
    }

    fn menubar(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        // The pinned mkit MenuBar stacks the mnemonic above its label and inserts
        // the open menu in the layout flow. This dense Blackbird wrapper keeps
        // chrome at 29 px and can attach a reason to each disabled menu row.
        let menu_header = self.menu.map(|menu| menu_parent(menu).unwrap_or(menu));
        let popup_root = self.menu.filter(|_| {
            !MENU_HEADERS
                .iter()
                .any(|(menu, _)| Some(*menu) == menu_header)
        });
        div()
            .id("menu-bar")
            .role(Role::MenuBar)
            .aria_label("Menu")
            .debug_selector(|| "archive-menu".into())
            .track_focus(&self.menu_focus)
            .key_context("ArchiveMenu")
            .on_action(cx.listener(|this, _: &DismissMenu, w, cx| this.dismiss_menu(w, cx)))
            .on_action(cx.listener(|this, _: &MenuPrevious, _, cx| this.move_menu_row(-1, cx)))
            .on_action(cx.listener(|this, _: &MenuNext, _, cx| this.move_menu_row(1, cx)))
            .on_action(cx.listener(|this, _: &MenuFirst, _, cx| this.move_menu_row(isize::MIN, cx)))
            .on_action(cx.listener(|this, _: &MenuLast, _, cx| this.move_menu_row(isize::MAX, cx)))
            .on_action(
                cx.listener(|this, _: &MenuLeft, w, cx| this.move_menu_horizontal(false, w, cx)),
            )
            .on_action(
                cx.listener(|this, _: &MenuRight, w, cx| this.move_menu_horizontal(true, w, cx)),
            )
            .on_action(cx.listener(|this, _: &MenuActivate, w, cx| {
                if let Some(action) = this.active_menu_command() {
                    this.use_command(action, w, cx);
                }
            }))
            .relative()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .py(px(2.))
            .px(px(8.))
            .when(!panels(p), |d| {
                d.bg(p.bg_toolbar)
                    .border_b_1()
                    .border_color(p.border_default)
            })
            .children(MENU_HEADERS.map(|(which, label)| {
                let open = menu_header == Some(which);
                div()
                    .relative()
                    .child(
                        widgets::focusable_button(
                            div()
                                .id(label)
                                .h(px(p.h_control))
                                .px(px(9.))
                                .flex()
                                .items_center()
                                .rounded(px(p.radius_control))
                                .text_color(sidebar_name(p))
                                .hover(move |s| s.bg(chrome::hover(p)))
                                .when(open, |d| {
                                    d.bg(if panels(p) {
                                        chrome::selected(p)
                                    } else {
                                        p.bg_control.into()
                                    })
                                })
                                .child(label),
                            label,
                            p,
                            button_action(cx, move |this, w, cx| {
                                if open {
                                    this.dismiss_menu(w, cx);
                                } else {
                                    this.open_menu(which, None, w, cx);
                                }
                            }),
                        )
                        .role(Role::MenuItem)
                        .aria_expanded(open)
                        .on_a11y_action(AccessibleAction::Expand, {
                            let show = button_action(cx, move |this, w, cx| {
                                this.open_menu(which, None, w, cx);
                            });
                            move |_, window, app| show(window, app)
                        })
                        .on_a11y_action(AccessibleAction::Collapse, {
                            let hide = button_action(cx, |this, w, cx| {
                                this.dismiss_menu(w, cx);
                            });
                            move |_, window, app| hide(window, app)
                        }),
                    )
                    .when_some(self.menu.filter(|_| open), |d, menu| {
                        d.child(self.menu_popup(menu, p, cx))
                    })
            }))
            .when_some(popup_root, |d, menu| d.child(self.menu_popup(menu, p, cx)))
    }

    fn menu_popup(&self, menu: Menu, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let popup = div()
            .id("menu-popup")
            .role(Role::Menu)
            .aria_label(if menu == Menu::Entry {
                "Archive entry actions"
            } else {
                "Menu commands"
            })
            .min_w(px(225.))
            .when(matches!(menu, Menu::Ancestors(_)), |d| {
                d.max_w(px(400.))
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .track_scroll(&self.menu_scroll)
            })
            .on_mouse_down_out(cx.listener(|this, _, w, cx| this.dismiss_menu(w, cx)))
            .p(px(4.))
            .flex()
            .flex_col()
            .rounded(px(p.radius_card))
            .border_1()
            .border_color(p.border_strong)
            .bg(p.bg_elevated)
            .shadow(vec![box_shadow(p.shadow_menu)])
            .children(
                self.menu_entries(menu)
                    .into_iter()
                    .enumerate()
                    .map(|(i, entry)| {
                        let el = div()
                            .id(("menu-entry", i))
                            .debug_selector(move || format!("archive-menu-row-{i}"))
                            .role(Role::MenuItem)
                            .flex()
                            .items_center()
                            .flex_none()
                            .h(px(p.h_row_compact))
                            .px(px(p.space_8))
                            .gap(px(p.space_8))
                            .rounded(px(p.radius_control))
                            .child(text(entry.label.clone()).flex_1())
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(p.text_dim)
                                    .child(key_hint(entry.shortcut)),
                            );
                        if let Some(reason) = entry.reason {
                            widgets::tip(
                                reason.clone(),
                                el.aria_label(entry.label)
                                    .aria_description(reason)
                                    .a11y_synthetic_children(|b| b.parent_node().set_disabled())
                                    .text_color(p.text_dim),
                            )
                            .into_any_element()
                        } else {
                            el.aria_label(entry.label)
                                .when(self.menu_row == Some(i), |d| {
                                    d.bg(chrome::selected(p)).aria_active_descendant()
                                })
                                .cursor_pointer()
                                .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                    if this.menu_row != Some(i) {
                                        this.menu_row = Some(i);
                                        cx.notify();
                                    }
                                }))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.use_command(entry.action, w, cx)
                                }))
                                .into_any_element()
                        }
                    }),
            )
            .when(menu == Menu::Shortcuts, |d| {
                d.children(self.shortcut_guide(p))
            })
            .when(menu == Menu::About, |d| {
                d.child(
                    div()
                        .p(px(8.))
                        .child(concat!("xxtract ", env!("CARGO_PKG_VERSION"))),
                )
            });
        let popup = match self.menu_point {
            Some(point) => gpui::anchored()
                .position(point)
                .snap_to_window_with_margin(px(8.))
                .child(popup)
                .into_any_element(),
            None => div()
                .absolute()
                .top_full()
                .left_0()
                .child(popup)
                .into_any_element(),
        };
        gpui::deferred(popup).with_priority(2)
    }

    fn command_items(&self) -> [(&'static str, MenuEntry); 13] {
        [
            ("add", "Add", "Alt+A"),
            ("extract-to", "Extract To", "Alt+E"),
            ("extract-here", "Extract Here", "Alt+W"),
            ("test", "Test", "Alt+T"),
            ("view", "View", "F3"),
            ("delete", "Delete", "Del"),
            ("find", "Find", "Ctrl+F"),
            ("info", "Info", "Alt+Enter"),
            ("comment", "Comment", ""),
            ("protect", "Protect", ""),
            ("repair", "Repair", ""),
            ("convert", "Convert", ""),
            ("sfx", "SFX", ""),
        ]
        .map(|(icon, label, key)| (icon, self.command_item(label, key)))
    }

    fn command_item(&self, label: &'static str, key: &'static str) -> MenuEntry {
        use MenuEntry as E;
        use xt_core::caps::unavailable_reason;
        let session = self.tab().and_then(Tab::session);
        match label {
            "Extract To" | "Extract Here" => {
                if let Some(reason) = self.cannot_extract() {
                    E::unavailable(label, key, reason)
                } else {
                    E::item(
                        label,
                        key,
                        if label == "Extract To" {
                            Command::ExtractTo
                        } else {
                            Command::ExtractHere
                        },
                    )
                }
            }
            "Find" => E::item(label, key, Command::Find)
                .if_available(session.is_some(), "No archive is open"),
            "Info" => E::item(label, key, Command::Info)
                .if_available(session.is_some(), "No archive is open"),
            "SFX" => E::unavailable(
                label,
                key,
                "Creating self-extracting archives is not supported by xc",
            ),
            "Repair" => E::unavailable(label, key, "Archive repair is not supported by xc"),
            "Protect" => E::unavailable(label, key, "Recovery records are not supported by xc"),
            "Comment" => E::unavailable(
                label,
                key,
                "Writing archive comments is not supported by xc",
            ),
            "Delete" | "Rename…" => match self.edit_unavailable() {
                Some(reason) => E::unavailable(label, key, reason),
                None => E::item(
                    label,
                    key,
                    if label == "Delete" {
                        Command::DeleteMembers
                    } else {
                        Command::RenameMember
                    },
                )
                .if_available(
                    self.tab().and_then(Tab::current).is_some(),
                    "Select an archive member first",
                ),
            },
            "Add" => E::item(label, key, Command::AddArchive),
            "Convert" => match self.cannot_convert() {
                Some(reason) => E::unavailable(label, key, reason),
                None => E::item(label, key, Command::ConvertArchive),
            },
            "View" => self.member_command(false),
            "Test" => match self
                .tab()
                .map_or_else(|| Some("Open an archive first.".into()), Tab::cannot_test)
            {
                Some(reason) => E::unavailable(label, key, reason),
                None => E::item(label, key, Command::TestArchive),
            },
            _ => E::unavailable(
                label,
                key,
                session
                    .and_then(|s| unavailable_reason(&s.support.extract))
                    .unwrap_or_else(|| "Available in the Extract milestone (XE-1)".into()),
            ),
        }
    }

    fn member_command(&self, allow_folder: bool) -> MenuEntry {
        let (label, key, command) = if allow_folder {
            ("Open", "Enter", Command::Activate)
        } else {
            ("View", "F3", Command::View)
        };
        if let Some(reason) = self.member_unavailable(allow_folder) {
            MenuEntry::unavailable(label, key, reason)
        } else {
            MenuEntry::item(label, key, command)
        }
    }

    fn toolbar(&self, p: Palette, cx: &Context<Self>) -> impl IntoElement {
        let panels = panels(p);
        let divider = || {
            div()
                .w(gpui::px(1.))
                .h(px(if panels { 16. } else { 34. }))
                .mx(px(6.))
                .bg(p.border_default)
        };
        let mut toolbar = div()
            .id("commands")
            .role(Role::Toolbar)
            .aria_label("Commands")
            .debug_selector(|| "archive-toolbar".into())
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(2.))
            .px(px(10.))
            .py(px(6.))
            .when(!panels, |d| d.bg(p.bg_app))
            .border_b_1()
            .border_color(p.border_default);
        for (index, (icon, item)) in self.command_items().into_iter().enumerate() {
            if index == 6 || index == 9 {
                toolbar = toolbar.child(divider());
            }
            let el = div()
                .id(item.label.clone())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(p.radius_card))
                .map(|d| {
                    if !panels {
                        // At least the design's 64: a wider font (Geist, in the mkit themes)
                        // widens a long label rather than wrapping it.
                        return d
                            .min_w(px(64.))
                            .px(px(2.))
                            .h(px(50.))
                            .flex_col()
                            .gap(px(4.))
                            .text_size(px(11.))
                            .text_color(p.text_secondary)
                            .child(widgets::icon(icon, 20., p.text_muted))
                            .child(div().whitespace_nowrap().child(item.label.clone()));
                    }
                    // xxplorer's 28 px buttons. The everyday commands say their names; the
                    // others are icons, named by their tooltips.
                    let color = if item.reason.is_some() {
                        p.state_disabled
                    } else {
                        p.text_primary
                    };
                    let d = d.h(px(28.)).child(widgets::icon(icon, 16., color));
                    if index < LABELLED_COMMANDS {
                        d.px(px(p.space_8))
                            .gap(px(p.space_6))
                            .child(div().whitespace_nowrap().child(item.label.clone()))
                    } else {
                        d.w(px(28.))
                    }
                });
            toolbar = if let Some(reason) = item.reason {
                toolbar.child(widgets::command_tip(
                    item.label.clone(),
                    item.shortcut,
                    Some(reason.clone()),
                    el.role(Role::Button)
                        .aria_label(item.label)
                        .aria_description(reason)
                        .a11y_synthetic_children(|b| b.parent_node().set_disabled())
                        .text_color(if panels { p.state_disabled } else { p.text_dim }),
                ))
            } else {
                toolbar.child(widgets::command_tip(
                    item.label.clone(),
                    item.shortcut,
                    None,
                    widgets::focusable_button(
                        el.hover(move |s| s.bg(chrome::hover(p))),
                        item.label,
                        p,
                        button_action(cx, move |this, w, cx| this.use_command(item.action, w, cx)),
                    ),
                ))
            };
        }
        toolbar.child(div().flex_1()).child(
            div()
                .id("view-modes")
                .role(Role::Group)
                .aria_label("View mode")
                .flex_none()
                .flex()
                .p(px(2.))
                .gap(px(2.))
                .bg(p.bg_control)
                .map(|d| {
                    if panels {
                        d.rounded(px(p.radius_control))
                    } else {
                        d.rounded(px(p.radius_native))
                            .border_1()
                            .border_color(p.bg_control_selected)
                    }
                })
                .children(
                    [
                        (
                            "Details",
                            "list",
                            "Ctrl+1",
                            ViewMode::Details,
                            Command::Details,
                        ),
                        (
                            "List",
                            "columns",
                            "Ctrl+2",
                            ViewMode::List,
                            Command::ListMode,
                        ),
                        (
                            "Thumbnails",
                            "grid",
                            "Ctrl+3",
                            ViewMode::Thumbnails,
                            Command::ThumbnailMode,
                        ),
                    ]
                    .map(|(label, icon, shortcut, mode, command)| {
                        let tab = self.tab().filter(|tab| tab.session().is_some());
                        let active = tab.is_some_and(|tab| tab.mode == mode);
                        let el = div()
                            .id(label)
                            .role(Role::Button)
                            .aria_label(label)
                            .aria_selected(active)
                            .h(px(p.h_control))
                            .flex()
                            .items_center()
                            .justify_center()
                            .map(|d| {
                                let color = if active { p.text_primary } else { p.text_muted };
                                if panels {
                                    return d
                                        .w(px(32.))
                                        .rounded(px(p.radius_chip))
                                        .when(active, |d| d.bg(p.bg_app).shadow_sm())
                                        .child(widgets::icon(icon, 16., color));
                                }
                                d.px(px(12.))
                                    .rounded(px(5.))
                                    .text_color(color)
                                    .when(active, |d| d.bg(p.bg_control_selected))
                                    .child(label)
                            });
                        let reason = if tab.is_some() {
                            return widgets::command_tip(
                                label.into(),
                                shortcut,
                                None,
                                widgets::focusable_button(
                                    el,
                                    label,
                                    p,
                                    button_action(cx, move |this, window, cx| {
                                        this.use_command(command, window, cx)
                                    }),
                                ),
                            );
                        } else {
                            "No archive is open"
                        };
                        widgets::command_tip(
                            label.into(),
                            shortcut,
                            Some(reason.into()),
                            el.aria_description(reason)
                                .a11y_synthetic_children(|b| b.parent_node().set_disabled()),
                        )
                    }),
                ),
        )
    }
}

fn button_action<F>(cx: &Context<Browser>, f: F) -> impl Fn(&mut Window, &mut App) + 'static
where
    F: Fn(&mut Browser, &mut Window, &mut Context<Browser>) + 'static,
{
    let view = cx.entity().downgrade();
    move |window, app| {
        let _ = view.update(app, |this, cx| f(this, window, cx));
    }
}

fn path_label(path: &std::path::Path) -> String {
    fmt::label(
        &path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy(),
    )
}
