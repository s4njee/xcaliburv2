//! Recorded monitor state and deterministic terminal-size snapshots.

use std::{collections::BTreeMap, fs::File, io::BufReader, path::Path};

use ratatui::{Terminal, backend::TestBackend, buffer::Buffer, style::Color};
use x_term::{
    color::{Depth, Rgb},
    theme::{Palette, Role, Theme},
};
use xdis_core::JobState;
use xdis_wire::{AgentStats, QueueTotals, SensorReading, XshPeer};

use super::{Local, Model, Pane, Screen, Selection, jobs, replay};

fn recorded() -> Model {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/monitor/events.ndjson");
    replay(&mut BufReader::new(File::open(path).unwrap())).unwrap()
}

fn draw_with(model: &Model, theme: &Theme, width: u16, height: u16) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
    let screen = Screen {
        model,
        selection: &Selection::default(),
        theme,
        gradient: false,
        kiosk: false,
        replay: true,
        status: "",
        overlay: None,
    };
    terminal.draw(|frame| screen.render(frame)).unwrap();
    terminal.backend().buffer().clone()
}

fn draw(model: &Model, width: u16, height: u16) -> Vec<String> {
    let theme = Theme::new(Depth::TrueColor, true, Palette::Dark);
    let buffer = draw_with(model, &theme, width, height);
    (0..height)
        .map(|y| (0..width).map(|x| buffer[(x, y)].symbol()).collect())
        .collect()
}

#[test]
fn recorded_events_render_at_supported_sizes() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/monitor");
    let mut model = recorded();
    assert_eq!(model.state.jobs[&17].view.frames, 120_000);
    assert_eq!(model.state.hosts["main"].slots, 4);
    assert_eq!(model.history["main"].len(), 2);
    assert!(model.log.back().unwrap().contains("staged sample.mkv"));
    model
        .state
        .hosts
        .get_mut("workstation1")
        .unwrap()
        .min_free_mib = 16_384;
    for (width, height) in [(80, 24), (125, 40), (200, 60)] {
        let mut text = String::new();
        for line in draw(&model, width, height) {
            text.push_str(line.trim_end());
            text.push('\n');
        }
        assert!(text.contains("QUEUES") && text.contains("ENCODES") && text.contains("FLEET"));
        assert_eq!(text.contains(" LOG "), width >= 96 || height >= 28);
        assert!(text.contains("Documentary") && text.contains("main"));
        assert!(text.contains("15.0 GiB / 16.0 GiB floor (low)"));
        let output = fixtures.join(format!("{width}x{height}.txt"));
        if std::env::var_os("XCAL_BLESS").is_some_and(|value| !value.is_empty() && value != "0") {
            std::fs::write(output, text).unwrap();
        } else {
            assert_eq!(
                text,
                std::fs::read_to_string(&output).unwrap(),
                "{}",
                output.display()
            );
        }
    }
}

#[test]
fn only_running_encodes_are_listed() {
    let mut model = recorded();
    let open = model.state.jobs[&17].clone();
    for (id, state, xq) in [
        (30, JobState::Added, Some("queued")),
        (31, JobState::Preparing, Some("queued")),
        (32, JobState::Ready, None),
        (33, JobState::Failed, Some("failed")),
        (34, JobState::Stopped, Some("killed")),
        (35, JobState::Published, Some("succeeded")),
        // Waiting again after a restart, although its chunks are kept.
        (36, JobState::Open, Some("queued")),
        (37, JobState::Muxing, Some("running")),
        (38, JobState::Open, Some("paused")),
        (39, JobState::Open, None),
    ] {
        let mut job = open.clone();
        job.view.id = id;
        job.view.state = state;
        job.xq_state = xq.map(Into::into);
        model.state.jobs.insert(id, job);
    }
    let shown: Vec<_> = jobs(&model).iter().map(|job| job.view.id).collect();
    assert_eq!(shown, [17, 37, 38, 39]);
    let text = draw(&model, 160, 60).join("\n");
    assert!(!text.contains("#33") && text.contains("1 failed"), "{text}");
    assert!(text.contains("muxing") && text.contains("paused"));

    let mut selection = Selection {
        pane: Pane::Encodes,
        ..Selection::default()
    };
    selection.shift(50, &model);
    assert_eq!(selection.job, 3);

    model
        .state
        .jobs
        .retain(|_, job| job.view.state == JobState::Failed);
    let text = draw(&model, 160, 60).join("\n");
    assert!(text.contains("No active encodes"), "{text}");
}

/// G27.3: a chunk's piece on its way says which chunk and which machine.
#[test]
fn a_piece_on_its_way_names_its_chunk_and_machine() {
    let mut model = recorded();
    model.state.jobs.get_mut(&17).unwrap().transfers = vec![xdis_wire::MonitorTransfer {
        host: "laptop".into(),
        direction: xdis_wire::TransferDirection::Piece,
        batch: false,
        bytes: 62,
        total_bytes: 100,
        chunk: Some(14),
    }];
    let text = draw(&model, 200, 60).join("\n");
    assert!(text.contains("piece 14 → laptop 62%"), "{text}");
}

#[test]
fn each_encode_says_which_episode_it_is() {
    let mut model = recorded();
    for (output, source, expected) in [
        (
            "/tv/Breaking.Bad.2008.S01E02.Cat's.in.the.Bag.1080p.BluRay.AV1.Opus.5.1-XDiS.mkv",
            None,
            "#17  S01E02  Documentary",
        ),
        (
            "/tv/Show.S03E13.crf14.mkv",
            Some("S03E99"),
            "#17  S03E13  Documentary",
        ),
        ("/tv/episode-5.mkv", Some("S01E05"), "#17  S01E05  "),
        ("/films/Film.2001.1080p.mkv", None, "#17  Documentary"),
    ] {
        let job = model.state.jobs.get_mut(&17).unwrap();
        job.output = output.into();
        job.episode = source.map(Into::into);
        job.view.title = "Documentary".into();
        let text = draw(&model, 200, 60).join("\n");
        assert!(text.contains(expected), "{expected}: {text}");
    }
}

#[test]
fn an_episode_much_larger_than_the_others_is_marked() {
    let mut model = recorded();
    let job = model.state.jobs.get_mut(&17).unwrap();
    job.view.oversize = Some(2.3);
    let screen = draw(&model, 160, 40).join("\n");
    assert!(screen.contains("LARGE 2.3x"), "{screen}");
}

#[test]
fn the_log_takes_the_right_half_beside_the_encodes() {
    let model = recorded();
    for (width, height) in [(96, 30), (125, 40), (200, 60), (201, 24)] {
        let lines = draw(&model, width, height);
        let title: Vec<char> = lines
            .iter()
            .find(|line| line.contains(" ENCODES "))
            .unwrap()
            .chars()
            .collect();
        let corners: Vec<_> = (0..title.len()).filter(|&x| title[x] == '┌').collect();
        assert_eq!(corners.len(), 2, "{lines:#?}");
        assert!(corners[1].abs_diff(usize::from(width) / 2) <= 1);
        assert!(
            title[corners[1]..]
                .iter()
                .collect::<String>()
                .contains(" LOG ")
        );
    }
    let lines = draw(&model, 95, 40);
    let row = |name| lines.iter().position(|line| line.contains(name)).unwrap();
    assert!(row(" ENCODES ") < row(" LOG ") && row(" LOG ") < row(" FLEET "));
}

#[test]
fn every_cpu_is_drawn_until_there_is_no_room_for_one_cell_each() {
    let mut model = recorded();
    for host in model.state.hosts.values_mut() {
        let stats = host.stats.host.as_mut().unwrap();
        stats.cpus = (0..32).map(|id| id * 3).collect();
        stats.allowed.clear();
    }
    let count = |lines: &[String], symbols: &[char]| {
        let fleet = lines
            .iter()
            .position(|line| line.contains(" FLEET "))
            .unwrap();
        lines[fleet..]
            .iter()
            .filter(|line| {
                !line.contains("gpu ") && !line.contains("cpu ") && !line.contains("mem ")
            })
            .flat_map(|line| line.chars())
            .filter(|c| symbols.contains(c))
            .count()
    };
    // Numbered meters of three cells.
    for size in [(125, 46), (165, 48), (200, 60), (80, 60)] {
        let lines = draw(&model, size.0, size.1);
        let text = lines.join("\n");
        assert_eq!(
            text.matches("31 ━━━  93%").count() + text.matches("31 ━━╸  93%").count(),
            3,
            "{text}"
        );
        assert_eq!(count(&lines, &['━', '╸', '╺']), 3 * 32 * 3, "{text}");
    }
    // Meters without numbers, then one cell each.
    let lines = draw(&model, 104, 32);
    assert!(!lines.join("").contains("31 ━"));
    assert_eq!(count(&lines, &['━', '╸', '╺']), 3 * 32 * 3, "{lines:#?}");
    let lines = draw(&model, 80, 24);
    assert_eq!(count(&lines, &['╸']), 3 * 32, "{lines:#?}");
    // Nothing is left but the average.
    let lines = draw(&model, 60, 14);
    assert_eq!(count(&lines, &['━', '╸']), 0, "{lines:#?}");
    assert!(lines.join("").contains("CPU 46%"), "{lines:#?}");
}

#[test]
fn power_and_gpu_readings_leave_a_gap_where_a_machine_has_none() {
    let mut model = recorded();
    let stats = model.state.hosts.get_mut("main").unwrap();
    stats.stats.sensors.clear();
    stats.stats.host.as_mut().unwrap().cpu_watts = None;
    let mut built_in = stats.stats.gpus[0].clone();
    built_in.memory_total = Some(1 << 29);
    built_in.load_percent = Some(3);
    stats.stats.gpus.insert(0, built_in);
    let laptop = model.state.hosts.get_mut("laptop").unwrap();
    laptop.online = false;
    laptop.stats = AgentStats::default();
    model
        .state
        .hosts
        .get_mut("workstation1")
        .unwrap()
        .stats
        .host
        .as_mut()
        .unwrap()
        .cpu_watts = None;
    let text = draw(&model, 200, 60).join("\n");
    assert!(text.contains("62%  66°C  4.0 / 12.0 GiB"), "{text}");
    assert_eq!(text.matches("gpu   —").count(), 1);
    assert_eq!(text.matches("power —").count(), 2);
    assert!(text.contains("laptop  3/3 offline") && text.contains("disconnected"));

    // The same machine's own readings fill the gaps in an older agent's.
    let mut gpus = model.state.hosts["main"].stats.gpus.clone();
    gpus[1].watts = Some(31.4);
    model.local = Some(Local {
        host: "main".into(),
        machine: "tower".into(),
        gpus,
        sensors: vec![SensorReading {
            label: "wall".into(),
            value: 522.4,
            unit: "W".into(),
        }],
        totals: BTreeMap::new(),
    });
    for size in [(200, 60), (80, 24)] {
        let text = draw(&model, size.0, size.1).join("\n");
        assert!(text.contains("66°C  31 W"), "{text}");
        assert!(text.contains("wall 522 W") && text.contains("main (tower)"));
    }
}

#[test]
fn a_finished_queue_goes_after_eight_hours() {
    let mut model = recorded();
    let total = model.queues().len();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let ended = |hours: f64| QueueTotals {
        finished_ms: Some(now - (hours * 3_600_000.0) as i64),
        ..QueueTotals::default()
    };
    let shown = |model: &Model| model.queues().iter().any(|queue| queue.name == "docs");
    // It still has encodes to do.
    let docs = model.state.queues.get_mut("docs").unwrap();
    docs.totals = Some(ended(9.0));
    assert!(shown(&model));

    let jobs = std::mem::take(&mut model.state.jobs);
    let docs = model.state.queues.get_mut("docs").unwrap();
    (docs.open, docs.waiting) = (0, 0);
    assert!(!shown(&model) && model.queues().len() == total - 1);
    assert!(!draw(&model, 160, 60).join("\n").contains("docs  "));

    // A failed encode is not finished.
    let mut failed = jobs[&17].clone();
    failed.view.queue = "docs".into();
    failed.view.state = JobState::Failed;
    model.state.jobs.insert(17, failed);
    assert!(shown(&model));
    model.state.jobs.clear();

    model.state.queues.get_mut("docs").unwrap().totals = Some(ended(7.9));
    assert!(shown(&model));
    // An older coordinator does not say when, so this machine's ledger does.
    model.state.queues.get_mut("docs").unwrap().totals = Some(QueueTotals::default());
    assert!(shown(&model));
    model.local = Some(Local {
        totals: BTreeMap::from([("docs".into(), ended(9.0))]),
        ..Local::default()
    });
    assert!(!shown(&model));
}

#[test]
fn a_second_line_under_each_queue_shows_its_frames_and_bytes() {
    let mut model = recorded();
    let totals = QueueTotals {
        frames: 68_242,
        total_frames: 2_840_566,
        input_bytes: 8 << 30,
        output_bytes: 900 << 20,
        estimated: true,
        finished_ms: None,
    };
    model.state.queues.get_mut("docs").unwrap().totals = Some(totals);
    for size in [(80, 24), (165, 48)] {
        let lines = draw(&model, size.0, size.1);
        let docs = lines
            .iter()
            .position(|line| line.contains("docs  running"))
            .unwrap();
        assert!(
            lines[docs + 1]
                .contains("2.4%  68,242/2,840,566 frames  ·  ≈8.0 GiB in → 900.0 MiB out"),
            "{lines:#?}"
        );
        assert!(lines[docs + 2].contains("tv  running"), "{lines:#?}");
        // An older coordinator sends none.
        assert!(lines[docs + 3].contains('—'), "{lines:#?}");
    }
}

#[test]
fn bars_are_thin_lines_with_and_without_colour() {
    let model = recorded();
    for size in [(80, 24), (125, 40), (200, 60)] {
        let text = draw(&model, size.0, size.1).join("");
        assert!(!text.contains(['▮', '▯', '█', '▇', '▁']), "{text}");
    }
    let theme = Theme::new(Depth::TrueColor, true, Palette::Dark);
    let buffer = draw_with(&model, &theme, 165, 48);
    let color = |role| {
        let Rgb(r, g, b) = theme.color(role);
        Color::Rgb(r, g, b)
    };
    let row = (0..48)
        .find(|&y| {
            (0..80)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<String>()
                .contains("38.4%")
        })
        .unwrap();
    let bar = |y| -> Vec<_> {
        (5..80)
            .map(|x| &buffer[(x, y)])
            .take_while(|cell| cell.symbol() != " ")
            .map(|cell| (cell.symbol().to_owned(), cell.fg))
            .collect()
    };
    let progress = bar(row);
    assert_eq!(progress.len(), 32);
    assert_eq!(progress[0], ("━".to_owned(), color(Role::Bar)));
    assert_eq!(progress[31], ("━".to_owned(), color(Role::Track)));
    // The chunks: 11 checked, 9 encoding, 4 waiting.
    let colors: Vec<_> = bar(row + 1).into_iter().map(|(_, fg)| fg).collect();
    assert_eq!(colors.len(), 24);
    assert!(colors[..11].iter().all(|fg| *fg == color(Role::Done)));
    assert!(colors[11..20].iter().all(|fg| *fg == color(Role::Bar)));
    assert!(colors[20..].iter().all(|fg| *fg == color(Role::Track)));

    let plain = draw_with(&model, &Theme::plain(true), 165, 48);
    let chunks: String = (5..29).map(|x| plain[(x, row + 1)].symbol()).collect();
    assert_eq!(
        chunks,
        format!("{}{}{}", "━".repeat(11), ">".repeat(9), "─".repeat(4))
    );
}

#[test]
fn small_screens_render_without_panicking() {
    let mut model = recorded();
    for _ in 0..2 {
        for width in (1..140).step_by(7) {
            for height in 1..45 {
                draw(&model, width, height);
            }
        }
        model = Model::default();
    }
}

#[test]
fn fleet_shows_xsh_reachability_next_to_agent_state() {
    let mut model = recorded();
    let host = model.state.hosts.get_mut("main").unwrap();
    host.online = false;
    host.xsh = Some(XshPeer {
        reachable: Some(true),
        path: Some("direct".into()),
    });
    for (width, height, expected) in [(80, 24, "xsh up"), (125, 40, "xsh reachable via direct")] {
        let text = draw(&model, width, height).join("");
        assert!(
            text.contains("agent offline") && text.contains(expected),
            "{text}"
        );
    }
}

#[test]
fn machines_follow_the_order_of_the_hosts_file() {
    let mut model = recorded();
    let names = |model: &Model| -> Vec<String> {
        model.hosts().iter().map(|host| host.name.clone()).collect()
    };
    assert_eq!(names(&model), ["laptop", "main", "workstation1"]);
    model.order = ["main", "elsewhere", "workstation1"]
        .map(String::from)
        .into();
    assert_eq!(names(&model), ["main", "workstation1", "laptop"]);
    model.order = ["main", "laptop", "workstation1"].map(String::from).into();
    let text = draw(&model, 200, 60).join("\n");
    let fleet = text.find("FLEET").unwrap();
    let panels = &text[fleet..];
    let at_panel = |name: &str| panels.find(name).unwrap();
    assert!(at_panel("main") < at_panel("laptop") && at_panel("laptop") < at_panel("workstation1"));
}

#[test]
fn a_machine_says_why_it_rests_and_for_how_long() {
    let mut model = recorded();
    let now = model.at_ms;
    let main = model.state.hosts.get_mut("main").unwrap();
    main.idle = vec!["waiting for the source".into()];
    main.settling_seconds = Some(300);
    let windows = model.state.hosts.get_mut("workstation1").unwrap();
    windows.online = true;
    windows.paused = Some(xdis_wire::PauseView {
        since_ms: now,
        chunks: 1,
        held_mib: 1600,
        give_back_ms: None,
    });
    windows.timers = BTreeMap::from([("paused".into(), now + 3_600_000)]);
    let text = draw(&model, 200, 60).join("\n");
    assert!(text.contains(" waiting for the source"), "{text}");
    assert!(text.contains(" in 5m"), "{text}");
    assert!(text.contains(" paused for 1h"), "{text}");
}
