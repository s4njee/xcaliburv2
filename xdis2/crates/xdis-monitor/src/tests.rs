//! Recorded monitor state and deterministic terminal-size snapshots.

use std::{fs::File, io::BufReader, path::Path};

use ratatui::{Terminal, backend::TestBackend};
use x_term::{
    color::Depth,
    theme::{Palette, Theme},
};
use xdis_wire::XshPeer;

use super::{Screen, Selection, replay};

#[test]
fn recorded_events_render_at_supported_sizes() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/monitor");
    let input = File::open(fixtures.join("events.ndjson")).unwrap();
    let mut model = replay(&mut BufReader::new(input)).unwrap();
    assert_eq!(model.state.jobs[&17].view.frames, 120_000);
    assert_eq!(model.state.hosts["freya"].slots, 4);
    assert_eq!(model.history["freya"].len(), 2);
    assert!(model.log.back().unwrap().contains("staged sample.mkv"));
    model.state.hosts.get_mut("windows").unwrap().min_free_mib = 16_384;
    let selection = Selection::default();
    let theme = Theme::new(Depth::TrueColor, true, Palette::Dark);
    for (width, height) in [(80, 24), (125, 40), (200, 60)] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let screen = Screen {
            model: &model,
            selection: &selection,
            theme: &theme,
            gradient: false,
            kiosk: false,
            replay: true,
            status: "",
            overlay: None,
        };
        terminal.draw(|frame| screen.render(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let mut text = String::new();
        for y in 0..height {
            let line: String = (0..width).map(|x| buffer[(x, y)].symbol()).collect();
            text.push_str(line.trim_end());
            text.push('\n');
        }
        assert!(text.contains("QUEUES") && text.contains("ENCODES") && text.contains("FLEET"));
        assert_eq!(text.contains(" LOG "), height >= 28);
        assert!(text.contains("Vietnam War") && text.contains("freya"));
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
fn fleet_shows_xsh_reachability_next_to_agent_state() {
    let event_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/monitor/events.ndjson");
    let mut model = replay(&mut BufReader::new(File::open(event_path).unwrap())).unwrap();
    let host = model.state.hosts.get_mut("freya").unwrap();
    host.online = false;
    host.xsh = Some(XshPeer {
        reachable: Some(true),
        path: Some("direct".into()),
    });
    let selection = Selection::default();
    let theme = Theme::new(Depth::TrueColor, true, Palette::Dark);
    let screen = Screen {
        model: &model,
        selection: &selection,
        theme: &theme,
        gradient: false,
        kiosk: false,
        replay: false,
        status: "",
        overlay: None,
    };
    for (width, height, expected) in [(80, 24, "xsh up"), (125, 40, "xsh reachable via direct")] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|frame| screen.render(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let text: String = buffer.content.iter().map(|cell| cell.symbol()).collect();
        assert!(
            text.contains("agent offline") && text.contains(expected),
            "{text}"
        );
    }
}
