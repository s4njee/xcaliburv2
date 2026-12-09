//! Spike 6 (plan §9 M0): do mkit's components at the pinned rev render the design's chrome?
//! Builds the header bar, sidebar, list and context menu of `design/Main.dc.html` /
//! `design/ContextMenu.dc.html` from mkit components only, for a side-by-side screenshot
//! against `docs/screens/m0-shell-list-shadcn-dark.png` (hand-built from the design).

use gpui::{
    App, AppContext, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, div,
    point, px,
};
use mkit::breadcrumbs::{Breadcrumbs, Crumb};
use mkit::context_menu::{ContextMenu, MenuItem};
use mkit::data_table::{Column, DataRow, DataTable};
use mkit::search_field::SearchField;
use mkit::segmented_control::{Item as SegItem, SegmentedControl};
use mkit::sidebar::{Item as SideItem, Sidebar};
use xx_ui::assets::Assets;
use xx_ui::theme::palette;
use xx_ui::widgets::icon;

struct Gallery {
    sidebar: Entity<Sidebar>,
    views: Entity<SegmentedControl>,
    search: Entity<SearchField>,
    table: Entity<DataTable>,
    menu: Entity<ContextMenu>,
}

impl Gallery {
    fn new(cx: &mut Context<Self>) -> Self {
        let places = [
            "Recent",
            "Home",
            "Desktop",
            "Documents",
            "Downloads",
            "Pictures",
            "Videos",
            "Projects",
            "Trash",
        ];
        let sidebar = cx.new(|_| {
            Sidebar::new(
                "Places",
                places.iter().map(|p| SideItem::new(*p, *p)).collect(),
                Some("Projects".into()),
            )
        });
        let views = cx.new(|_| {
            SegmentedControl::new(
                "View",
                vec![
                    SegItem::new("list", "List").tooltip("List (Ctrl+1)"),
                    SegItem::new("icons", "Icons").tooltip("Icons (Ctrl+2)"),
                    SegItem::new("columns", "Columns").tooltip("Columns (Ctrl+3)"),
                ],
                Some("list".into()),
            )
        });
        let search = cx.new(|_| SearchField::new("Search Projects").placeholder("Search Projects"));
        let rows = [
            ("hearth", "Nov 20, 2026, 21:14", "—", "Folder"),
            ("xsync", "Nov 12, 2026, 09:02", "—", "Folder"),
            ("mkit", "Oct 1, 2026, 17:40", "—", "Folder"),
            (
                "Cargo.toml",
                "Nov 21, 2026, 08:12",
                "1.2 KB",
                "TOML document",
            ),
            (
                "README.md",
                "Nov 21, 2026, 08:15",
                "4.8 KB",
                "Markdown document",
            ),
            (
                "hearth-demo.mp4",
                "Nov 18, 2026, 22:47",
                "182.4 MB",
                "MPEG-4 video",
            ),
        ];
        let table = cx.new(|_| {
            DataTable::new(
                "Projects",
                vec![
                    Column::new("name", "Name").width(360),
                    Column::new("modified", "Date modified").width(190),
                    Column::new("size", "Size").width(96),
                    Column::new("kind", "Kind").width(150),
                ],
                rows.iter()
                    .map(|(n, m, s, k)| {
                        DataRow::new(
                            *n,
                            vec![n.to_string(), m.to_string(), s.to_string(), k.to_string()],
                        )
                    })
                    .collect(),
            )
            .row_height(32.)
            .header_height(32.)
            .multi_select()
        });
        let menu = cx.new(|_| {
            ContextMenu::controlled(
                vec![
                    MenuItem::new("open", "Open").shortcut("Enter"),
                    MenuItem::new("open-with", "Open with").submenu(vec![
                        MenuItem::new("kate", "Kate"),
                        MenuItem::new("code", "VS Code"),
                    ]),
                    MenuItem::new("terminal", "Open in terminal"),
                    MenuItem::new("cut", "Cut").shortcut("Ctrl+X"),
                    MenuItem::new("copy", "Copy").shortcut("Ctrl+C"),
                    MenuItem::new("copy-path", "Copy path").shortcut("Shift+Ctrl+C"),
                    MenuItem::new("rename", "Rename…").shortcut("F2"),
                    MenuItem::new("compress", "Compress…"),
                    MenuItem::new("properties", "Properties").shortcut("Alt+Enter"),
                    MenuItem::new("trash", "Move to trash").shortcut("Delete"),
                ],
                true,
            )
            .anchor_at(point(px(560.), px(200.)))
        });
        Self {
            sidebar,
            views,
            search,
            table,
            menu,
        }
    }
}

impl Render for Gallery {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette(cx);
        div()
            .size_full()
            .flex()
            .bg(p.background)
            .text_color(p.text)
            .font_family(xx_ui::assets::SANS)
            .text_size(px(14.))
            .child(
                div()
                    .w(px(220.))
                    .h_full()
                    .bg(p.surface)
                    .border_r_1()
                    .border_color(p.border)
                    .p(px(8.))
                    .child(self.sidebar.clone()),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .h(px(48.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(12.))
                            .border_b_1()
                            .border_color(p.border)
                            .child(icon("chevron-left", 16., p.text))
                            .child(div().flex_1().child(Breadcrumbs::new(
                                "Location",
                                vec![Crumb::new("Home").target("/home"), Crumb::new("Projects")],
                            )))
                            .child(self.views.clone())
                            .child(div().w(px(220.)).child(self.search.clone())),
                    )
                    .child(div().p(px(8.)).child(self.table.clone()))
                    .child(self.menu.clone()),
            )
    }
}

fn main() {
    gpui_platform::application()
        .with_assets(Assets)
        .run(|cx: &mut App| {
            xx_ui::init(cx);
            cx.bind_keys(mkit::sidebar::default_key_bindings());
            cx.bind_keys(mkit::segmented_control::default_key_bindings());
            cx.bind_keys(mkit::data_table::default_key_bindings());
            let mut opts = xx_ui::window_options(cx);
            opts.window_decorations = None;
            opts.titlebar = Some(gpui::TitlebarOptions {
                title: Some("spike-mkit-components".into()),
                ..Default::default()
            });
            cx.open_window(opts, |window, cx| {
                xx_ui::theme::apply(
                    xx_ui::theme::ThemeChoice::ShadcnDark,
                    window.appearance(),
                    cx,
                );
                cx.new(Gallery::new)
            })
            .expect("window");
            cx.activate(true);
        });
}
