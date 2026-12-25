use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::{Terminal, backend::TestBackend, layout::Rect};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use xtop::{
    actions::ProcessAction,
    app::{App, Focus, Overlay, Scope, Sort},
    collectors::{Sampler, Source},
    config::{Command, Config, LayoutPreset},
    model::{Process, ProcessId, Snapshot},
    ui::{
        self,
        layout::{Areas, Mode},
    },
};
fn fixture() -> App {
    App::fixture(Config {
        ascii: false,
        ..Config::default()
    })
}
fn key(app: &mut App, code: KeyCode) {
    app.handle(Event::Key(KeyEvent::new(code, KeyModifiers::NONE)));
}
fn ch(app: &mut App, c: char) {
    key(app, KeyCode::Char(c));
}
fn screen(app: &mut App, w: u16, h: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| ui::draw(f, app)).unwrap();
    terminal
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect()
}
#[test]
fn pause_freezes_process_metrics_and_history_while_system_updates_then_resumes_latest() {
    let mut app = fixture();
    let id = app.selected.unwrap();
    let cpu = app.selected_process().unwrap().cpu;
    let memory = app.histories().rss(id);
    ch(&mut app, 'p');
    let mut next = Snapshot::fixture();
    next.cpu_total = Some(91.0);
    next.gpu.utilization = Some(99);
    next.processes.iter_mut().find(|p| p.id == id).unwrap().cpu = Some(0.0);
    next.processes
        .iter_mut()
        .find(|p| p.id == id)
        .unwrap()
        .rss_mib = Some(123);
    app.update_snapshot(next.clone());
    assert_eq!(app.snapshot.cpu_total, Some(91.0));
    assert_eq!(app.snapshot.gpu.utilization, Some(99));
    assert_eq!(app.selected_process().unwrap().cpu, cpu);
    assert_eq!(app.histories().rss(id), memory);
    assert!(screen(&mut app, 120, 40).contains("PAUSED"));
    next.processes.iter_mut().find(|p| p.id == id).unwrap().cpu = Some(5.0);
    app.update_snapshot(next);
    ch(&mut app, 'p');
    assert!(!app.paused);
    assert_eq!(app.selected, Some(id));
    assert_eq!(app.selected_process().unwrap().cpu, Some(5.0));
    assert_eq!(app.histories().rss(id), vec![Some(123); 60]);
}
#[test]
fn scopes_use_numeric_uid_and_search_remains_text_in_every_workflow() {
    let mut app = fixture();
    app.current_uid = Some(501);
    for p in &mut app.snapshot.processes {
        p.uid = if p.owner == "sanjee" { Some(501) } else { None };
    }
    ch(&mut app, 'o');
    assert_eq!(app.scope, Scope::Mine);
    assert!(!app.visible.is_empty());
    assert!(
        app.visible
            .iter()
            .all(|&i| app.snapshot.processes[i].uid == Some(501))
    );
    app.query = "root".into();
    app.rebuild();
    assert!(app.visible.is_empty());
    ch(&mut app, 'o');
    assert_eq!(app.scope, Scope::All);
    assert!(!app.visible.is_empty());
    app.query.clear();
    app.rebuild();
    ch(&mut app, '/');
    for c in "povsx".chars() {
        ch(&mut app, c);
    }
    assert_eq!(app.query, "povsx");
    assert!(!app.paused);
    assert!(!app.tree);
    assert!(app.overlay.is_none());
    assert!(app.pending_action.is_none());
}
#[test]
fn numeric_search_matches_only_the_exact_pid() {
    let mut app = fixture();
    let target = app
        .snapshot
        .processes
        .iter()
        .find(|p| p.id.pid == 7680)
        .unwrap()
        .id;
    let other = app
        .snapshot
        .processes
        .iter_mut()
        .find(|p| p.id != target)
        .unwrap();
    other.name = "worker-7680".into();
    other.path = Some("/tmp/7680/worker".into());
    app.query = "7680".into();
    app.rebuild();
    assert_eq!(app.visible.len(), 1);
    assert_eq!(app.selected, Some(target));
    app.query = "768".into();
    app.rebuild();
    assert!(app.visible.is_empty());
    app.query = "99999999999999999999".into();
    app.rebuild();
    assert!(app.visible.is_empty());
}
#[test]
fn tree_keeps_siblings_sorted_collapses_branches_and_handles_missing_parents_and_cycles() {
    let mut app = fixture();
    ch(&mut app, 'v');
    let parent = app
        .snapshot
        .processes
        .iter()
        .position(|p| p.id.pid == 7680)
        .unwrap();
    let child = app
        .snapshot
        .processes
        .iter()
        .position(|p| p.id.pid == 7712)
        .unwrap();
    assert_eq!(app.depths[&child], app.depths[&parent] + 1);
    assert!(
        app.visible.iter().position(|i| *i == parent).unwrap()
            < app.visible.iter().position(|i| *i == child).unwrap()
    );
    app.selected = Some(app.snapshot.processes[parent].id);
    app.rebuild();
    ch(&mut app, ' ');
    assert!(!app.visible.contains(&child));
    assert_eq!(app.selected, Some(app.snapshot.processes[parent].id));
    ch(&mut app, ' ');
    assert!(app.visible.contains(&child));
    app.snapshot.processes[parent].parent = Some(7712); // parent cycle
    app.snapshot.processes[0].parent = Some(u32::MAX); // missing parent
    app.rebuild();
    let mut unique = app.visible.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), app.snapshot.processes.len());
    assert_eq!(unique.len(), app.visible.len());
    let id = app.selected;
    ch(&mut app, 'v');
    assert_eq!(id, app.selected);
}
#[test]
fn detail_pins_identity_and_does_not_retarget_after_process_exit_or_pid_reuse() {
    let mut app = fixture();
    key(&mut app, KeyCode::Enter);
    let id = app.detail_id.unwrap();
    let mut next = Snapshot::fixture();
    let p = next.processes.iter_mut().find(|p| p.id == id).unwrap();
    p.id.started += 1;
    app.update_snapshot(next);
    assert!(app.detail_process().is_none());
    assert_ne!(app.selected, Some(id));
    assert!(screen(&mut app, 80, 24).contains("exited"));
    ch(&mut app, 'x');
    assert!(app.action_target.is_none());
    assert!(app.pending_action.is_none());
}
#[test]
fn actions_require_separate_review_and_confirmation_and_keep_the_exact_original_target() {
    let mut app = fixture();
    app.snapshot.fixture = false;
    ch(&mut app, 'x');
    let target = app.action_target.clone().unwrap();
    assert_eq!(app.overlay, Some(Overlay::Action));
    ch(&mut app, 'y');
    assert!(app.pending_action.is_none());
    key(&mut app, KeyCode::Down);
    assert_eq!(app.action_kind, ProcessAction::ForceQuit);
    key(&mut app, KeyCode::Enter);
    assert!(app.action_confirming);
    let mut next = Snapshot::fixture();
    next.fixture = false;
    next.processes.retain(|p| p.id != target.id);
    app.update_snapshot(next);
    ch(&mut app, 'y');
    let request = app.pending_action.take().unwrap();
    assert_eq!(request.id, target.id);
    assert_eq!(request.action, ProcessAction::ForceQuit);
    assert!(app.overlay.is_none());
    let mut fixtures = fixture();
    ch(&mut fixtures, 'x');
    key(&mut fixtures, KeyCode::Enter);
    ch(&mut fixtures, 'y');
    assert!(fixtures.pending_action.is_none());
    assert!(fixtures.notice.as_deref().unwrap().contains("Fixture"));
    ch(&mut fixtures, 'x');
    key(&mut fixtures, KeyCode::Enter);
    fixtures.viewport = Rect::new(0, 0, 30, 8);
    ch(&mut fixtures, 'y');
    assert!(fixtures.pending_action.is_none());
    assert!(!fixtures.action_confirming);
}
#[test]
fn settings_apply_without_disturbing_workflow_and_render_at_every_breakpoint() {
    let mut app = fixture();
    let id = app.selected;
    app.sort = Sort::Disk;
    app.focus = Focus::Gpu;
    ch(&mut app, 's');
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Right);
    assert_eq!(app.config.interval, Duration::from_secs(2));
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Right);
    assert_eq!(app.config.layout, LayoutPreset::Compact);
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Right);
    assert!(!app.config.columns.pid);
    ch(&mut app, 'w');
    assert!(app.save_requested);
    assert_eq!(app.selected, id);
    assert_eq!(app.sort, Sort::Disk);
    assert_eq!(app.focus, Focus::Gpu);
    for (w, h) in [(0, 0), (30, 8), (40, 12), (60, 18), (80, 24), (120, 40)] {
        for overlay in [
            Overlay::Settings,
            Overlay::Help,
            Overlay::Detail,
            Overlay::Action,
        ] {
            app.overlay = Some(overlay);
            screen(&mut app, w, h);
        }
    }
    for preset in [
        LayoutPreset::Auto,
        LayoutPreset::Compact,
        LayoutPreset::Processes,
    ] {
        app.config.layout = preset;
        app.overlay = None;
        let areas = Areas::with_preset(Rect::new(0, 0, 120, 40), preset);
        if preset == LayoutPreset::Processes {
            assert_eq!(areas.mode, Mode::Process);
        } else {
            assert!(areas.cpu.height == areas.gpu.height);
        }
        let display = screen(&mut app, 120, 40);
        assert!(display.contains("CPU") || display.contains("cpu"));
        assert!(display.contains("GPU") || display.contains("gpu"));
    }
}
#[test]
fn saved_preferences_reload_with_cli_precedence_and_preserve_custom_theme_source() {
    let path = std::env::temp_dir().join(format!("xtop-m3-settings-{}.yaml", std::process::id()));
    let saved = path.with_extension("preferences.yaml");
    let original = "# user comment\ntheme: personal\ninterval: 5\nlayout: compact\ncolumns: {pid: false}\nthemes:\n  personal:\n    extends: md7-dracula\n";
    std::fs::write(&path, original).unwrap();
    let parse = |extra: &[&str]| {
        let Command::Run(config) = Config::parse(
            ["--config".into(), path.to_str().unwrap().into()]
                .into_iter()
                .chain(extra.iter().map(|s| s.to_string())),
        )
        .unwrap() else {
            panic!()
        };
        config
    };
    let mut config = parse(&[]);
    assert_eq!(config.themes.name(), "personal");
    assert_eq!(config.interval, Duration::from_secs(5));
    assert!(!config.columns.pid);
    config.themes.select("glass").unwrap();
    config.interval = Duration::from_millis(500);
    config.layout = LayoutPreset::Processes;
    config.columns.io = true;
    config.save_preferences().unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    let reloaded = parse(&[]);
    assert_eq!(reloaded.themes.name(), "glass");
    assert_eq!(reloaded.interval, Duration::from_millis(500));
    assert_eq!(reloaded.layout, LayoutPreset::Processes);
    assert!(reloaded.columns.io);
    let cli = parse(&["--interval=2", "--theme=xtop", "--layout=auto"]);
    assert_eq!(cli.themes.name(), "xtop");
    assert_eq!(cli.interval, Duration::from_secs(2));
    assert_eq!(cli.layout, LayoutPreset::Auto);
    std::fs::remove_file(path).unwrap();
    std::fs::remove_file(saved).unwrap();
    for text in [
        "interval: 3",
        "layout: wrong",
        "columns: {pid: nope}",
        "columns: {bogus: true}",
    ] {
        assert!(
            xtop::theme::ThemeCatalog::default()
                .with_yaml(text)
                .is_err()
        );
    }
}
#[test]
fn sampler_updates_interval_in_place_without_restarting_source() {
    struct Probe {
        creates: Arc<AtomicUsize>,
        interval: Arc<AtomicUsize>,
    }
    impl Source for Probe {
        fn sample(&mut self) -> Result<Snapshot, String> {
            Ok(Snapshot::default())
        }
        fn set_interval(&mut self, value: Duration) {
            self.interval
                .store(value.as_millis() as usize, Ordering::SeqCst);
        }
    }
    impl Drop for Probe {
        fn drop(&mut self) {
            self.creates.fetch_add(1, Ordering::SeqCst);
        }
    }
    let creates = Arc::new(AtomicUsize::new(0));
    let interval = Arc::new(AtomicUsize::new(0));
    let sampler = Sampler::spawn(Duration::from_secs(5), {
        let creates = creates.clone();
        let interval = interval.clone();
        move || Probe { creates, interval }
    })
    .unwrap();
    sampler.set_interval(Duration::from_millis(500)).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while interval.load(Ordering::SeqCst) != 500 {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(creates.load(Ordering::SeqCst), 0);
    drop(sampler);
    assert_eq!(creates.load(Ordering::SeqCst), 1);
}

fn press(app: &mut App, keys: &str) {
    for key in keys.chars() {
        app.handle(Event::Key(KeyEvent::new(
            KeyCode::Char(key),
            KeyModifiers::NONE,
        )));
    }
}

#[test]
fn the_next_start_opens_as_the_last_one_was_saved() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("x.yaml");
    std::fs::write(&file, "theme: xtop\n").unwrap();
    let open = || {
        let args = ["--config", file.to_str().unwrap()].map(String::from);
        let Ok(xtop::config::Command::Run(config)) = Config::parse(args) else {
            panic!("not the monitor");
        };
        App::fixture(config)
    };
    // Settings from before there was a workspace.
    std::fs::write(dir.path().join("x.preferences.yaml"), "layout: compact\n").unwrap();
    let mut first = open();
    assert!(first.sort == Sort::Cpu && first.descending && !first.tree);
    press(&mut first, "mrvaSn");
    first.sort = Sort::MemoryPercent;
    first.descending = false;
    first.save_preferences().unwrap();
    let mut second = open();
    assert!(second.sort == Sort::MemoryPercent && !second.descending && second.tree);
    assert!(second.config.view.average_cpu);
    assert_eq!(second.config.view.network_scale.name(), "shared");
    assert_eq!(second.network_name.as_deref(), Some("en0"));
    // The interface is gone for a while: another stands in, and it is not forgotten.
    let mut snapshot = xtop::model::Snapshot::fixture();
    let mut vpn = snapshot.interfaces[0].clone();
    vpn.label = "utun3".into();
    snapshot.network_stats = vpn.clone();
    snapshot.interfaces = vec![vpn.clone()];
    second.update_snapshot(snapshot.clone());
    assert_eq!(second.snapshot.network_stats.label, "utun3");
    let mut back = vpn.clone();
    back.label = "en0".into();
    snapshot.interfaces.push(back);
    second.update_snapshot(snapshot);
    assert_eq!(second.snapshot.network_stats.label, "en0");
}

#[test]
fn network_totals_start_again_and_a_new_interface_shows_all_of_its_own() {
    let mut app = App::fixture(Config::default());
    let before = app.network_totals();
    assert!(before.0 > Some(0));
    press(&mut app, "R");
    assert_eq!(app.network_totals(), (Some(0), Some(0)));
    let mut snapshot = xtop::model::Snapshot::fixture();
    snapshot.network_stats.received = before.0.map(|v| v + 500);
    app.update_snapshot(snapshot.clone());
    assert_eq!(app.network_totals(), (Some(500), Some(0)));
    snapshot.network_stats.received = Some(7);
    app.update_snapshot(snapshot);
    assert_eq!(app.network_totals().0, Some(7), "it was replaced");
}

#[test]
fn a_short_spike_does_not_move_rows_when_sorting_by_the_average() {
    let mut config = Config::default();
    config.view.average_cpu = true;
    let mut app = App::new(config);
    let process = |pid, cpu| Process {
        id: ProcessId { pid, started: 1 },
        name: format!("p{pid}"),
        cpu: Some(cpu),
        ..Process::default()
    };
    for second in 0..8 {
        let spike = if second == 7 { 100.0 } else { 0.0 };
        app.update_snapshot(xtop::model::Snapshot {
            at: std::time::Duration::from_secs(second),
            cpu_total: Some(5.0),
            processes: vec![process(1, spike), process(2, 50.0)],
            ..Default::default()
        });
    }
    let first = |app: &App| app.snapshot.processes[app.visible[0]].id.pid;
    assert_eq!(first(&app), 2);
    press(&mut app, "a");
    assert_eq!(first(&app), 1, "and by the present value it does");
}

#[test]
fn a_nearly_full_file_system_is_named_in_the_overview() {
    let mut app = App::fixture(Config::default());
    let mount = |name: &str, free, read_only| xtop::model::Mount {
        name: name.into(),
        total: 100,
        free,
        read_only,
        ..Default::default()
    };
    app.snapshot.mounts = vec![mount("/", 40, false), mount("/data", 20, false)];
    assert_eq!(app.telling_mount().unwrap().name, "/");
    app.snapshot.mounts.push(mount("/image", 0, true));
    app.snapshot.mounts.push(mount("/backup", 9, false));
    assert_eq!(app.telling_mount().unwrap().name, "/backup");
}
