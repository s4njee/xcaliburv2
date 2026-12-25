use ratatui::{
    Terminal,
    backend::TestBackend,
    buffer::Buffer,
    layout::Rect,
    style::{Color, Modifier},
};
use unicode_width::UnicodeWidthStr;
use xtop::{
    app::{App, Focus, Overlay},
    config::{ColorMode, Config, GraphSymbol},
    ui::{self, layout::Areas},
};

fn app() -> App {
    App::fixture(Config {
        color: ColorMode::Rgb,
        ascii: false,
        mouse: false,
        ..Config::default()
    })
}

fn render(app: &mut App, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    terminal.draw(|frame| ui::draw(frame, app)).unwrap();
    terminal.backend().buffer().clone()
}

fn text(buffer: &Buffer) -> String {
    let mut output = String::new();
    for y in buffer.area.y..buffer.area.bottom() {
        let mut row = String::new();
        let mut x = buffer.area.x;
        while x < buffer.area.right() {
            let symbol = buffer[(x, y)].symbol();
            row.push_str(symbol);
            x += symbol.width().max(1) as u16;
        }
        assert!(row.width() <= buffer.area.width as usize);
        output.push_str(row.trim_end());
        output.push('\n');
    }
    output
}

fn style_fingerprint(buffer: &Buffer) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for cell in &buffer.content {
        for byte in format!("{:?}/{:?}/{:?};", cell.fg, cell.bg, cell.modifier).bytes() {
            hash = (hash ^ byte as u64).wrapping_mul(0x100000001b3);
        }
    }
    hash
}

fn snapshot(name: &str, buffer: &Buffer) {
    let actual = format!(
        "# cell styles: {:016x}\n{}",
        style_fingerprint(buffer),
        text(buffer)
    );
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/snapshots")
        .join(format!("{name}.txt"));
    if std::env::var_os("UPDATE_SNAPSHOTS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &actual).unwrap();
    }
    assert_eq!(std::fs::read_to_string(&path).unwrap_or_else(|_| panic!("Missing {}. Generate initial candidates with UPDATE_SNAPSHOTS=1 cargo test --test rendering",path.display())), actual, "snapshot {} changed; inspect before updating", path.display());
}

#[test]
fn fixture_snapshots_cover_layouts_and_color_styles() {
    for (width, height) in [
        (160, 50),
        (120, 40),
        (100, 30),
        (80, 24),
        (60, 18),
        (40, 12),
        (30, 8),
    ] {
        snapshot(
            &format!("{width}x{height}"),
            &render(&mut app(), width, height),
        );
    }
    let mut ascii = App::fixture(Config {
        color: ColorMode::Mono,
        ascii: true,
        mouse: false,
        ..Config::default()
    });
    snapshot("ascii-mono-80x24", &render(&mut ascii, 80, 24));
    let mut indexed = App::fixture(Config {
        color: ColorMode::Indexed,
        ascii: false,
        mouse: false,
        ..Config::default()
    });
    snapshot("indexed-120x40", &render(&mut indexed, 120, 40));
}

#[test]
fn full_layout_has_twenty_rows_and_semantic_palette() {
    let mut app = app();
    let buffer = render(&mut app, 120, 40);
    assert!(app.table_rows.height >= 20);
    let areas = Areas::new(Rect::new(0, 0, 120, 40));
    assert_eq!(buffer[(areas.cpu.x, areas.cpu.y)].fg, app.theme.cpu);
    assert_eq!(buffer[(areas.gpu.x, areas.gpu.y)].fg, app.theme.gpu);
    assert_eq!(areas.cpu.y, areas.gpu.y);
    assert_eq!(areas.cpu.height, areas.gpu.height);
    assert!(areas.cpu.width.abs_diff(areas.gpu.width) <= 1);
    assert_eq!(
        buffer[(areas.memory.x, areas.memory.y)].fg,
        app.theme.memory
    );
    assert_eq!(buffer[(areas.disk.x, areas.disk.y)].fg, app.theme.disk);
    assert_eq!(
        buffer[(areas.network.x, areas.network.y)].fg,
        app.theme.network
    );
    assert_eq!(
        buffer[(app.table_rows.x, app.table_rows.y)].bg,
        app.theme.selected
    );
    assert!(text(&buffer).contains("178.3"));
    assert!(text(&buffer).contains("解析サービス"));
    assert!(text(&buffer).contains("FIXTURE DATA"));
}

#[test]
fn dashboard_scales_readings_and_history_from_green_to_red() {
    fn assert_color(buffer: &Buffer, area: Rect, reading: &str, expected: Color) {
        assert!(
            (area.y..area.bottom()).any(|y| (area.x..area.right()).any(|x| {
                x as usize + reading.chars().count() <= area.right() as usize
                    && reading.chars().zip(x..).all(|(ch, x)| {
                        let cell = &buffer[(x, y)];
                        cell.symbol().starts_with(ch) && cell.fg == expected
                    })
            })),
            "{reading:?} was not rendered in {expected:?} in {area:?}"
        );
    }

    for (mode, green, yellow, red) in [
        (
            ColorMode::Rgb,
            Color::Rgb(89, 216, 117),
            Color::Rgb(238, 211, 73),
            Color::Rgb(255, 82, 91),
        ),
        (
            ColorMode::Indexed,
            Color::Indexed(77),
            Color::Indexed(221),
            Color::Indexed(196),
        ),
    ] {
        let mut app = App::fixture(Config {
            color: mode,
            ascii: false,
            ..Config::default()
        });
        app.snapshot.cpu_total = Some(95.0);
        app.snapshot.cpu = vec![Some(5), Some(50), None, Some(95)];
        app.snapshot.system.temperature_c = Some(85.0);
        app.snapshot.gpu.utilization = Some(50);
        app.snapshot.gpu.temperature_c = Some(40.0);
        app.snapshot.memory_stats.used = Some(30 << 30);
        app.snapshot.disk_stats.read = Some((39 << 20) as f64);
        app.snapshot.network_stats.read = Some(1024.0);

        for symbol in [GraphSymbol::Braille, GraphSymbol::Block, GraphSymbol::Tty] {
            app.config.view.graphs[0] = symbol;
            let buffer = render(&mut app, 120, 40);
            let areas = Areas::new(buffer.area);
            assert_color(&buffer, areas.cpu, "95.0%", red);
            assert_color(&buffer, areas.cpu, "85C", red);
            assert_color(&buffer, areas.gpu, "50%", yellow);
            assert_color(&buffer, areas.gpu, "40°C", green);
            assert_color(&buffer, areas.memory, "30.0/32 GiB", red);
            assert_color(&buffer, areas.memory, "━━", red);
            assert_color(&buffer, areas.disk, "39.0 MiB/s", red);
            assert_color(&buffer, areas.network, "1.0 KiB/s", green);
            let selected = Rect::new(app.table_rows.x, app.table_rows.y, app.table_rows.width, 1);
            assert_color(&buffer, selected, "178.3", red);

            let graph_cells = buffer
                .content
                .iter()
                .enumerate()
                .filter_map(|(index, cell)| {
                    let x = index as u16 % buffer.area.width;
                    let y = index as u16 / buffer.area.width;
                    let glyph = cell.symbol().chars().next()?;
                    (x < areas.cpu.right()
                        && y < areas.cpu.bottom()
                        && match symbol {
                            GraphSymbol::Braille => ('\u{2801}'..='\u{28ff}').contains(&glyph),
                            GraphSymbol::Block => ('▁'..='█').contains(&glyph),
                            GraphSymbol::Tty => glyph == '*',
                        })
                    .then_some(cell.fg)
                })
                .collect::<Vec<_>>();
            for color in [green, yellow, red] {
                assert!(
                    graph_cells.contains(&color),
                    "{symbol:?} is missing {color:?}"
                );
            }
        }

        let compact = render(&mut app, 60, 18);
        assert_color(&compact, compact.area, "95.0%", red);
        assert_color(&compact, compact.area, "30.0/32 GiB", red);

        app.snapshot.gpu.utilization = None;
        let buffer = render(&mut app, 120, 40);
        assert_color(
            &buffer,
            Areas::new(buffer.area).gpu,
            "unavailable",
            app.theme.muted,
        );
    }
}

#[test]
fn partial_terminal_sizes_and_overlays_never_overflow() {
    let mut app = app();
    app.detail_id = app.selected;
    app.action_target = app.selected_process().cloned();
    for width in [0, 1, 10, 39, 40, 60, 79, 80, 100, 119, 120, 160] {
        for height in [0, 1, 4, 11, 12, 18, 23, 24, 30, 39, 40, 50] {
            for overlay in [
                None,
                Some(Overlay::Help),
                Some(Overlay::Detail),
                Some(Overlay::Settings),
                Some(Overlay::Action),
            ] {
                app.overlay = overlay;
                let buffer = render(&mut app, width, height);
                text(&buffer);
            }
        }
    }
    app.overlay = None;
    for focus in [
        Focus::Cpu,
        Focus::Gpu,
        Focus::Memory,
        Focus::Disk,
        Focus::Network,
    ] {
        app.focus = focus;
        text(&render(&mut app, 40, 12));
    }
}

#[test]
fn workflow_snapshots_cover_tree_detail_settings_and_exact_target_confirmation() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    for (name, width, height, keys) in [
        ("tree-120x40", 120, 40, vec![KeyCode::Char('v')]),
        ("detail-120x40", 120, 40, vec![KeyCode::Enter]),
        ("settings-80x24", 80, 24, vec![KeyCode::Char('s')]),
        (
            "force-confirm-40x12",
            40,
            12,
            vec![KeyCode::Char('x'), KeyCode::Down, KeyCode::Enter],
        ),
        ("paused-120x40", 120, 40, vec![KeyCode::Char('p')]),
    ] {
        let mut app = app();
        for key in keys {
            app.handle(Event::Key(KeyEvent::new(key, KeyModifiers::NONE)));
        }
        snapshot(name, &render(&mut app, width, height));
    }
}

#[test]
fn gpu_stays_visible_with_cpu_and_unavailable_is_not_zero() {
    let mut app = app();
    for (width, height) in [(120, 40), (80, 24), (60, 18), (40, 12)] {
        let buffer = render(&mut app, width, height);
        let lines = text(&buffer);
        assert!(lines.contains("67%"));
        assert!(lines.contains("42.6%"));
        app.snapshot.gpu.utilization = None;
        let buffer = render(&mut app, width, height);
        let lines = text(&buffer);
        assert!(lines.contains("unavailable"));
        assert!(!lines.contains("67%"));
        app.snapshot.gpu.utilization = Some(67);
    }
    app.snapshot.gpu.utilization = None;
    app.focus = Focus::Gpu;
    app.expanded = true;
    let buffer = render(&mut app, 60, 18);
    assert!(text(&buffer).contains("No GPU measurement"));
}

#[test]
fn live_startup_stale_and_error_states_never_display_fixture_values() {
    let mut app = App::new(Config::default());
    let buffer = render(&mut app, 120, 40);
    let lines = text(&buffer);
    assert!(lines.contains("STARTING"));
    assert!(!lines.contains("42.6%"));
    assert!(!lines.contains("67%"));
    assert!(!lines.contains("NORMAL"));
    assert!(!lines.contains("FIXTURE"));
    assert!(lines.contains("unavailable"));
    app.snapshot.captured = Some(std::time::SystemTime::now() - std::time::Duration::from_secs(10));
    assert!(text(&render(&mut app, 80, 24)).contains("STALE"));
    app.snapshot.status = "sampler error: test failure".into();
    assert!(text(&render(&mut app, 120, 40)).contains("ERROR"));
    assert!(text(&render(&mut app, 120, 40)).contains("test failure"));
}

#[test]
fn ascii_and_monochrome_do_not_depend_on_graph_glyphs_or_color() {
    let mut app = App::fixture(Config {
        color: ColorMode::Mono,
        ascii: true,
        mouse: false,
        ..Config::default()
    });
    let buffer = render(&mut app, 120, 40);
    let lines = text(&buffer);
    assert!(!lines.contains('╭'));
    assert!(!lines.contains('━'));
    assert!(
        !lines
            .chars()
            .any(|c| ('\u{2800}'..='\u{28ff}').contains(&c))
    );
    assert!(
        buffer
            .content
            .iter()
            .all(|cell| cell.fg == Color::Reset && cell.bg == Color::Reset)
    );
    assert!(
        buffer[(app.table_rows.x, app.table_rows.y)]
            .modifier
            .contains(Modifier::REVERSED)
    );
}

#[test]
fn resizing_keeps_selected_process_visible_and_unavailable_distinct() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let mut app = app();
    app.handle(Event::Key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE)));
    let selected = app.selected;
    for (width, height) in [(120, 40), (80, 24), (60, 18), (160, 50)] {
        let buffer = render(&mut app, width, height);
        assert_eq!(selected, app.selected);
        assert!(app.table.selected().unwrap() >= app.table.offset());
        assert!(text(&buffer).contains("unavailable-service"));
        assert!(text(&buffer).contains('—'));
    }
}

#[test]
fn reversing_a_scrolled_list_shows_first_row_in_both_directions() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let mut app = app();
    app.handle(Event::Key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE)));
    render(&mut app, 80, 24);
    assert!(app.table.offset() > 0);
    app.focus = Focus::Gpu;
    for descending in [false, true] {
        app.handle(Event::Key(KeyEvent::new(
            KeyCode::Char('r'),
            KeyModifiers::NONE,
        )));
        assert_eq!(app.descending, descending);
        assert_eq!(app.focus, Focus::Processes);
        assert_eq!(app.table.offset(), 0);
        assert_eq!(app.table.selected(), Some(0));
        let first_name = app.selected_process().unwrap().name.clone();
        let buffer = render(&mut app, 80, 24);
        assert!(text(&buffer).contains(&first_name));
        assert!(text(&buffer).contains("[r order/top]"));
    }
    app.query = "safari".into();
    app.rebuild();
    app.handle(Event::Key(KeyEvent::new(
        KeyCode::Char('r'),
        KeyModifiers::NONE,
    )));
    assert_eq!(app.query, "safari");
    assert_eq!(app.visible.len(), 2);
    assert_eq!(app.table.selected(), Some(0));
    app.query = "no matches".into();
    app.rebuild();
    app.handle(Event::Key(KeyEvent::new(
        KeyCode::Char('r'),
        KeyModifiers::NONE,
    )));
    assert_eq!(app.selected, None);
    assert_eq!(app.table.offset(), 0);
}

#[test]
fn gpu_memory_without_a_capacity_is_visible_as_bytes() {
    let mut app = app();
    app.snapshot.gpu.memory_used = Some(1073741824);
    app.snapshot.gpu.memory_total = None;
    let lines = text(&render(&mut app, 120, 40));
    assert!(lines.contains("mem 1.0 GiB"));
    assert!(!lines.contains("vram"));
}

#[test]
fn drives_have_a_list_then_users_then_files() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let press = |app: &mut App, code| {
        app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
    };
    for (width, height) in [(120, 40), (80, 24), (40, 12)] {
        let mut app = app();
        app.focus = Focus::Disk;
        press(&mut app, KeyCode::Char('z'));
        let list = render(&mut app, width, height);
        press(&mut app, KeyCode::Enter);
        let users = render(&mut app, width, height);
        press(&mut app, KeyCode::Enter);
        let files = render(&mut app, width, height);
        if width >= 80 {
            snapshot(&format!("drives-{width}x{height}"), &list);
            snapshot(&format!("drive-users-{width}x{height}"), &users);
            snapshot(&format!("drive-files-{width}x{height}"), &files);
        }
        assert!(text(&list).contains("tank"));
        assert!(text(&users).contains("measured"));
        assert!(text(&files).contains("libexample.rlib"));
        // Back to the overview, one step at a time.
        for _ in 0..2 {
            press(&mut app, KeyCode::Esc);
            assert!(app.expanded);
        }
        press(&mut app, KeyCode::Esc);
        assert!(!app.expanded);
        assert!(app.drives.order().is_none());
    }
}

#[test]
fn drives_without_busy_times_or_answers_say_so() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
    let mut app = app();
    app.focus = Focus::Disk;
    app.expanded = true;
    for drive in &mut app.snapshot.drives {
        *drive = xtop::drives::Drive {
            id: drive.id.clone(),
            name: drive.name.clone(),
            read: drive.read,
            write: drive.write,
            ..Default::default()
        };
    }
    app.snapshot.drive_users = None;
    let list = text(&render(&mut app, 100, 30));
    assert!(list.contains("read") && !list.contains("busy  "), "{list}");
    app.handle(Event::Key(KeyEvent::new(
        KeyCode::Enter,
        KeyModifiers::NONE,
    )));
    assert!(text(&render(&mut app, 100, 30)).contains("Looking for who uses it"));
}
