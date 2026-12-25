//! The pictures of the monitor in the pages: the screen of today with an invented fleet.

use std::{fs::File, io::BufReader, path::Path};

use ratatui::{Terminal, backend::TestBackend};
use x_term::color::Depth;
use x_term::theme::{Palette, Theme};

use super::{Screen, Selection, replay, svg};

#[test]
fn the_pictures_in_the_pages_are_the_screen_of_today() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let recording = here.join("tests/fixtures/monitor/demo.ndjson");
    let mut model = replay(&mut BufReader::new(File::open(recording).unwrap())).unwrap();
    model.order = ["main", "workstation1", "workstation2"]
        .map(String::from)
        .to_vec();
    let theme = Theme::new(Depth::TrueColor, true, Palette::Dark);
    for (width, height, label, name) in [
        (160, 46, "The xdis2 monitor", "monitor.svg"),
        (
            80,
            40,
            "The xdis2 monitor in a small terminal",
            "monitor-small.svg",
        ),
    ] {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        let screen = Screen {
            model: &model,
            selection: &Selection::default(),
            theme: &theme,
            gradient: false,
            kiosk: false,
            replay: false,
            status: "",
            overlay: None,
        };
        terminal.draw(|frame| screen.render(frame)).unwrap();
        svg::check(terminal.backend().buffer(), label, name);
    }
}
