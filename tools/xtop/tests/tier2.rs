use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::{Terminal, backend::TestBackend, layout::Rect};
use xtop::{
    app::{App, ClickAction, Focus, Overlay, Scope, Sort},
    config::{Config, FilterMode, GraphSymbol},
    model::Snapshot,
};
fn key(app: &mut App, code: KeyCode) {
    app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}
fn screen(app: &mut App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| xtop::ui::draw(f, app)).unwrap();
    term.backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect()
}
fn fixture() -> App {
    App::fixture(Config::default())
}
#[test]
fn filtering_handles_regex_errors_fuzzy_names_and_scoped_tree_context() {
    let mut app = fixture();
    app.config.view.filter = FilterMode::Fuzzy;
    app.query = "sfwbc".into();
    app.rebuild();
    assert_eq!(app.visible.len(), 1);
    app.config.view.filter = FilterMode::Regex;
    app.query = "^Safari$".into();
    app.rebuild();
    assert_eq!(app.visible.len(), 1);
    app.query = "[".into();
    app.rebuild();
    assert!(app.filter_error.is_some());
    assert!(app.visible.is_empty());
    app.query = "^Safari Web Content$".into();
    app.tree = true;
    app.rebuild();
    let names: Vec<_> = app
        .visible
        .iter()
        .map(|&i| app.snapshot.processes[i].name.as_str())
        .collect();
    assert_eq!(names, vec!["launchd", "Safari", "Safari Web Content"]);
    app.scope = Scope::Mine;
    app.rebuild();
    assert!(
        app.visible
            .iter()
            .all(|&i| app.snapshot.processes[i].uid == Some(501))
    );
}
#[test]
fn collapsed_subtrees_aggregate_without_losing_the_selected_identity() {
    let mut app = fixture();
    app.tree = true;
    let safari = app
        .snapshot
        .processes
        .iter()
        .find(|p| p.name == "Safari")
        .unwrap()
        .id;
    app.selected = Some(safari);
    app.rebuild();
    key(&mut app, KeyCode::Char(' '));
    let index = app
        .visible
        .iter()
        .copied()
        .find(|&i| app.snapshot.processes[i].id == safari)
        .unwrap();
    let (cpu, rss) = app.aggregates[&index];
    assert!((cpu.unwrap() - 25.6).abs() < 0.001);
    assert_eq!(rss, Some(1642));
    assert_eq!(app.selected, Some(safari));
    key(&mut app, KeyCode::Char('A'));
    assert!(app.visible.len() < app.snapshot.processes.len());
    key(&mut app, KeyCode::Char('E'));
    assert_eq!(app.visible.len(), app.snapshot.processes.len());
}
#[test]
fn process_units_sorts_and_click_targets_are_consistent() {
    let mut app = fixture();
    key(&mut app, KeyCode::Char('%'));
    assert!(screen(&mut app, 120, 40).contains("22.3"));
    let selected = app.selected;
    for sort in Sort::ALL {
        app.sort = sort;
        app.rebuild();
        screen(&mut app, 120, 40);
        assert_eq!(app.selected, selected);
        let i = app.table.selected().unwrap();
        assert!(i >= app.table.offset() && i < app.table.offset() + app.table_rows.height as usize);
    }
    let target = app
        .hit_regions
        .iter()
        .find_map(|(r, a)| matches!(a, ClickAction::Sort(Sort::Pid)).then_some(*r))
        .unwrap();
    app.handle(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: target.x,
        row: target.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert_eq!(app.sort, Sort::Pid);
}
#[test]
fn layout_masks_and_graph_choices_fit_every_breakpoint() {
    for mask in 0..32 {
        let mut app = fixture();
        for (i, shown) in app.config.view.boxes.iter_mut().enumerate() {
            *shown = (mask & (1 << i)) != 0;
        }
        app.config.view.cores = true;
        app.config.view.all_gpus = true;
        app.snapshot.gpus = vec![app.snapshot.gpu.clone(); 3];
        for (w, h) in [
            (0, 0),
            (30, 8),
            (40, 12),
            (79, 23),
            (80, 24),
            (120, 40),
            (160, 50),
        ] {
            screen(&mut app, w, h);
            assert!(
                Rect::new(0, 0, w, h).contains(app.table_rows.as_position())
                    || app.table_rows.width == 0
                    || app.table_rows.height == 0
            );
        }
    }
    let mut app = fixture();
    app.config.view.graphs = [GraphSymbol::Tty; 5];
    let text = screen(&mut app, 120, 40);
    assert!(!text.chars().any(|c| ('\u{2800}'..='\u{28ff}').contains(&c)));
    assert!(!text.contains('·'));
}
#[test]
fn resource_cycles_and_live_interval_keys_preserve_process_selection() {
    let mut app = fixture();
    let id = app.selected;
    let mut snapshot = Snapshot::fixture();
    let mut next = snapshot.network_stats.clone();
    next.label = "eth1".into();
    next.read = Some(1024.0);
    snapshot.interfaces.push(next);
    app.update_snapshot(snapshot.clone());
    key(&mut app, KeyCode::Char('n'));
    assert_eq!(app.snapshot.network_stats.label, "eth1");
    app.update_snapshot(snapshot);
    assert_eq!(app.snapshot.network_stats.label, "eth1");
    key(&mut app, KeyCode::Char('b'));
    assert_eq!(app.snapshot.network_stats.label, "en0");
    key(&mut app, KeyCode::Char('D'));
    assert_eq!(app.snapshot.disk_stats.label, "disk0");
    key(&mut app, KeyCode::Char('D'));
    assert_eq!(app.snapshot.disk_stats.label, "all physical disks");
    for _ in 0..10 {
        key(&mut app, KeyCode::Char('+'));
    }
    assert_eq!(app.config.interval.as_secs(), 5);
    for _ in 0..10 {
        key(&mut app, KeyCode::Char('-'));
    }
    assert_eq!(app.config.interval.as_millis(), 500);
    assert_eq!(app.selected, id);
}
#[test]
fn options_scroll_and_named_layouts_round_trip() {
    let mut app = fixture();
    app.focus = Focus::Memory;
    key(&mut app, KeyCode::Char('2'));
    assert!(!app.config.view.boxes[2]);
    key(&mut app, KeyCode::Char('s'));
    key(&mut app, KeyCode::Char('P'));
    assert_eq!(app.overlay, Some(Overlay::Preset));
    for c in "work".chars() {
        key(&mut app, KeyCode::Char(c));
    }
    key(&mut app, KeyCode::Enter);
    assert!(app.save_requested);
    assert!(!app.config.presets["work"].boxes[2]);
    key(&mut app, KeyCode::Char('2'));
    key(&mut app, KeyCode::Char('L'));
    assert!(!app.config.view.boxes[2]);
    key(&mut app, KeyCode::Char('s'));
    for _ in 0..28 {
        key(&mut app, KeyCode::Down);
    }
    assert!(screen(&mut app, 80, 24).contains("Named layout"));
}
#[test]
fn btop_themes_are_data_and_invalid_colors_fail_before_terminal_setup() {
    let mut config = Config::default();
    config.color = xtop::config::ColorMode::Rgb;
    config.themes=config.themes.with_btop("# theme\ntheme[cpu_box]=\"#112233\"\ntheme[main_bg]=\"#22\"\n$(touch /tmp/should-never-exist)\n").unwrap();
    let theme = xtop::theme::Theme::new(&config);
    assert_eq!(theme.cpu, ratatui::style::Color::Rgb(17, 34, 51));
    assert_eq!(theme.background, ratatui::style::Color::Rgb(34, 34, 34));
    assert!(config.themes.with_btop("theme[cpu_box]=\"wat\"").is_err());
}
#[test]
fn signal_and_priority_dialogs_require_review_and_keep_the_target() {
    let mut app = fixture();
    let id = app.selected;
    key(&mut app, KeyCode::Char('x'));
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Down);
    assert_eq!(app.action_kind, xtop::actions::ProcessAction::Signal(1));
    assert_eq!(app.action_target.as_ref().unwrap().id, id.unwrap());
    key(&mut app, KeyCode::Char('y'));
    assert!(app.pending_action.is_none());
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Char('y'));
    assert!(app.pending_action.is_none());
    key(&mut app, KeyCode::Char('N'));
    key(&mut app, KeyCode::Right);
    assert_eq!(app.action_kind, xtop::actions::ProcessAction::Renice(1));
}

#[test]
fn new_preferences_and_imported_theme_survive_a_saved_launch() {
    use xtop::config::{Command, GraphSymbol};
    let root = std::env::temp_dir().join(format!("xtop-tier2-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let config = root.join("config.yaml");
    let theme = root.join("test.theme");
    std::fs::write(&theme, "theme[cpu_box]=\"#123456\"\n").unwrap();
    std::fs::write(&config,"btop_theme: test.theme\nview: {cores: true, graphs: [tty, block, braille, block, tty]}\npresets: {desk: {layout: compact, boxes: [true, false, true, true, true]}}\n").unwrap();
    let parse = || {
        let Command::Run(c) =
            Config::parse(["--config".into(), config.to_str().unwrap().into()]).unwrap()
        else {
            panic!()
        };
        c
    };
    let mut first = parse();
    first.view.sparklines = true;
    first.columns.gpu = true;
    first.save_preferences().unwrap();
    let second = parse();
    assert_eq!(second.themes.name(), "btop-import");
    assert!(second.view.cores && second.view.sparklines && second.columns.gpu);
    assert_eq!(second.view.graphs[0], GraphSymbol::Tty);
    assert!(!second.presets["desk"].boxes[1]);
    std::fs::remove_dir_all(root).unwrap();
}
#[test]
fn all_gpus_and_header_buttons_are_visible_and_actionable() {
    let mut app = fixture();
    let mut second = app.snapshot.gpu.clone();
    second.name = "Second GPU".into();
    app.snapshot.gpus = vec![app.snapshot.gpu.clone(), second];
    app.config.view.all_gpus = true;
    let text = screen(&mut app, 160, 50);
    assert!(text.contains("Second GPU") && text.contains("Apple GPU"));
    let target = app
        .hit_regions
        .iter()
        .find_map(|(r, a)| matches!(a, ClickAction::Box(2)).then_some(*r))
        .unwrap();
    app.handle(Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: target.x,
        row: target.y,
        modifiers: KeyModifiers::NONE,
    }));
    assert!(!app.config.view.boxes[2]);
    key(&mut app, KeyCode::Char('s'));
    key(&mut app, KeyCode::Char('P'));
    let theme = app.config.themes.name().to_string();
    for c in "test".chars() {
        key(&mut app, KeyCode::Char(c));
    }
    assert_eq!(app.preset_name, "test");
    assert_eq!(app.config.themes.name(), theme);
}
#[test]
fn live_resource_splits_and_directional_histories_warm_up_together() {
    use xtop::collectors::{LiveSource, Source};
    let mut source = LiveSource::new(Config::default());
    let initial = source.sample().unwrap();
    assert!(initial.cpu_user.is_none());
    std::thread::sleep(std::time::Duration::from_millis(250));
    let next = source.sample().unwrap();
    assert!(next.cpu_user.is_some());
    assert!(next.cpu_system.is_some());
    assert_eq!(next.core_histories.len(), next.cores.len());
    assert!(
        next.core_histories
            .iter()
            .all(|h| h.iter().any(Option::is_some))
    );
    assert!(next.memory_stats.swap_total.is_some());
    assert!(!next.system.hostname.is_empty());
    for interface in &next.interfaces {
        assert_eq!(interface.read_history.len(), 60);
        assert!(interface.received.is_some());
    }
    #[cfg(target_os = "linux")]
    {
        assert!(next.cpu_iowait.is_some());
        assert!(next.memory_stats.cached.is_some());
        assert!(next.memory_stats.available.is_some());
    }
    #[cfg(target_os = "macos")]
    {
        assert!(next.cpu_iowait.is_none());
        assert!(next.memory_stats.wired.is_some());
        assert!(next.memory_stats.compressed.is_some());
        assert!(next.memory_stats.app.is_some());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn realtime_signal_picker_skips_libc_reserved_signals() {
    use xtop::actions::{ProcessAction, adjacent_signal, signal_max};
    assert_eq!(adjacent_signal(31, false), libc::SIGRTMIN());
    assert_eq!(adjacent_signal(libc::SIGRTMIN(), true), 31);
    assert_eq!(
        ProcessAction::Signal(signal_max()).signal().unwrap(),
        libc::SIGRTMAX()
    );
    assert!(ProcessAction::Signal(32).signal().is_err());
}
