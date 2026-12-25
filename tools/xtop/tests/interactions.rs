use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use unicode_width::UnicodeWidthStr;
use xtop::{
    app::{App, Focus, Overlay},
    config::{ColorMode, Command, Config},
    model::{safe_text, truncate},
};

fn app() -> App {
    App::fixture(Config {
        color: ColorMode::Rgb,
        ascii: false,
        mouse: false,
        ..Config::default()
    })
}

#[test]
fn gpu_focus_is_reachable_and_preserves_process_selection() {
    let mut app = app();
    let selected = app.selected;
    key(&mut app, KeyCode::Char('5'));
    assert_eq!(app.focus, Focus::Gpu);
    assert_eq!(app.selected, selected);
    key(&mut app, KeyCode::BackTab);
    assert_eq!(app.focus, Focus::Cpu);
    key(&mut app, KeyCode::Tab);
    assert_eq!(app.focus, Focus::Gpu);
    for _ in 0..6 {
        key(&mut app, KeyCode::Tab);
    }
    assert_eq!(app.focus, Focus::Gpu);
}
fn key(app: &mut App, code: KeyCode) {
    app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}

#[test]
fn metric_sort_preserves_selection_and_reverse_selects_top() {
    let mut app = app();
    key(&mut app, KeyCode::Down);
    let selected = app.selected;
    key(&mut app, KeyCode::Char('m'));
    assert_eq!(selected, app.selected);
    assert_eq!(
        app.snapshot.processes[app.visible[0]].name,
        "Safari Web Content"
    );
    key(&mut app, KeyCode::Char('d'));
    assert_eq!(app.snapshot.processes[app.visible[0]].name, "mds_stores");
    key(&mut app, KeyCode::Char('r'));
    assert!(!app.descending);
    assert!(
        app.snapshot.processes[*app.visible.last().unwrap()]
            .disk_mib
            .is_none()
    );
    assert_eq!(app.table.selected(), Some(0));
    assert_eq!(app.table.offset(), 0);
    assert_eq!(
        app.selected,
        Some(app.snapshot.processes[app.visible[0]].id)
    );
    key(&mut app, KeyCode::Char('r'));
    assert!(app.descending);
    assert_eq!(app.selected_process().unwrap().name, "mds_stores");
}

#[test]
fn search_consumes_shortcut_letters_and_has_an_empty_state() {
    let mut app = app();
    key(&mut app, KeyCode::Char('/'));
    key(&mut app, KeyCode::Char('q'));
    assert!(!app.quit);
    assert_eq!(app.query, "q");
    assert!(app.visible.is_empty());
    assert!(app.selected.is_none());
    key(&mut app, KeyCode::Backspace);
    for ch in "safari".chars() {
        key(&mut app, KeyCode::Char(ch));
    }
    assert_eq!(app.visible.len(), 2);
    key(&mut app, KeyCode::Enter);
    assert!(!app.searching);
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.overlay, Some(Overlay::Detail));
    key(&mut app, KeyCode::Esc);
    assert_eq!(app.overlay, None);
    key(&mut app, KeyCode::Esc);
    assert!(app.query.is_empty());
    assert_eq!(app.visible.len(), 28);
}

#[test]
fn release_events_do_not_move_selection_and_ctrl_c_always_quits() {
    let mut app = app();
    let selected = app.selected;
    let mut release = KeyEvent::new(KeyCode::Down, KeyModifiers::NONE);
    release.kind = KeyEventKind::Release;
    assert!(!app.handle(Event::Key(release)));
    assert_eq!(selected, app.selected);
    app.searching = true;
    app.handle(Event::Key(KeyEvent::new(
        KeyCode::Char('c'),
        KeyModifiers::CONTROL,
    )));
    assert!(app.quit);
}

#[test]
fn unicode_truncation_respects_graphemes_and_cell_width() {
    for input in [
        "解析サービス",
        "e\u{301} repeated name",
        "👨‍👩‍👧‍👦 family process",
        "normal process",
    ] {
        for width in 0..24 {
            let value = truncate(input, width, false);
            assert!(
                value.width() <= width,
                "{input:?} at width {width}: {value:?}"
            );
            assert!(!value.ends_with('\u{200d}'));
        }
    }
    assert_eq!(
        safe_text("\x1b[31mred\x1b[0m\nname\x1b]0;title\x07!"),
        "red name!"
    );
    assert_eq!(truncate("123456", 4, true), "123~");
}

#[test]
fn explicit_cli_modes_and_errors_are_unambiguous() {
    let Command::Run(config) =
        Config::parse(["--ascii", "--color", "never", "--no-mouse"].map(str::to_string)).unwrap()
    else {
        panic!("expected run")
    };
    assert!(config.ascii);
    assert!(!config.mouse);
    assert_eq!(config.color, ColorMode::Mono);
    assert!(Config::parse(["--color=invalid".to_string()]).is_err());
    assert!(Config::parse(["--color".to_string()]).is_err());
    assert!(Config::parse(["--unknown".to_string()]).is_err());
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height))
        .expect("test terminal");
    terminal
        .draw(|frame| xtop::ui::draw(frame, app))
        .expect("draw");
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn windowed_table_keeps_selection_visible_when_scrolling_long_lists() {
    let mut app = app();
    let mut snapshot = xtop::model::Snapshot::fixture();
    let template = snapshot.processes[0].clone();
    snapshot.processes = (0..500u32)
        .map(|i| {
            let mut p = template.clone();
            p.id.pid = 10_000 + i;
            p.name = format!("proc-{i:03}");
            p.cpu = Some(500.0 - i as f64);
            p
        })
        .collect();
    app.update_snapshot(snapshot);
    render(&mut app, 120, 40);
    key(&mut app, KeyCode::End);
    let screen = render(&mut app, 120, 40);
    assert!(screen.contains("proc-499"), "last row is drawn");
    assert!(!screen.contains("proc-000"), "first page scrolled away");
    let offset = app.table.offset();
    assert!(offset > 400, "offset tracks the window: {offset}");
    key(&mut app, KeyCode::Up);
    render(&mut app, 120, 40);
    assert_eq!(
        app.table.offset(),
        offset,
        "moving inside the window keeps it"
    );
    key(&mut app, KeyCode::Home);
    let screen = render(&mut app, 120, 40);
    assert!(screen.contains("proc-000"));
    assert_eq!(app.table.offset(), 0);
}

#[test]
fn g_cycles_between_multiple_gpus_and_survives_new_samples() {
    let mut app = app();
    let mut snapshot = xtop::model::Snapshot::fixture();
    let mut second = snapshot.gpu.clone();
    second.name = "Second GPU".into();
    second.utilization = Some(11);
    second.memory_used = Some(2 << 30);
    second.memory_total = Some(16 << 30);
    second.temperature_c = Some(58.0);
    second.power_w = Some(35.0);
    second.clock_mhz = Some(1429);
    snapshot.gpus = vec![snapshot.gpu.clone(), second];
    app.update_snapshot(snapshot.clone());
    assert_eq!(app.snapshot.gpu.name, "Apple GPU");
    key(&mut app, KeyCode::Char('g'));
    assert_eq!(app.snapshot.gpu.name, "Second GPU");
    app.update_snapshot(snapshot.clone());
    assert_eq!(app.snapshot.gpu.name, "Second GPU", "choice persists");
    let screen = render(&mut app, 120, 40);
    assert!(screen.contains("gpu 2/2"));
    assert!(screen.contains("58°C") && screen.contains("35W") && screen.contains("1429MHz"));
    assert!(screen.contains("vram 2.0/16.0 GiB"));
    key(&mut app, KeyCode::Char('g'));
    assert_eq!(app.snapshot.gpu.name, "Apple GPU");
    snapshot.gpus.truncate(1);
    app.update_snapshot(snapshot);
    key(&mut app, KeyCode::Char('g'));
    assert_eq!(app.snapshot.gpu.name, "Apple GPU", "single GPU ignores g");
}

#[test]
fn the_chosen_gpu_is_followed_when_others_come_and_go() {
    let mut app = app();
    let mut snapshot = xtop::model::Snapshot::fixture();
    let card = |name: &str| xtop::model::Gpu {
        device_key: name.into(),
        name: name.into(),
        ..Default::default()
    };
    snapshot.gpus = vec![card("internal"), card("external")];
    app.update_snapshot(snapshot.clone());
    key(&mut app, KeyCode::Char('g'));
    assert_eq!(app.snapshot.gpu.name, "external");
    for (cards, shown) in [
        (vec!["new", "internal", "external"], "external"),
        (vec!["new", "internal"], "new"),
        (vec!["external", "new", "internal"], "external"),
    ] {
        snapshot.gpus = cards.into_iter().map(card).collect();
        app.update_snapshot(snapshot.clone());
        assert_eq!(app.snapshot.gpu.name, shown);
    }
}
