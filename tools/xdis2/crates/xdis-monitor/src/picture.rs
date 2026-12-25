//! `assets/monitor.svg`, the picture in the README: the screen of today with an invented fleet.
//! `XCAL_BLESS=1` writes it again.

use std::fmt::Write;
use std::{fs::File, io::BufReader, path::Path};

use ratatui::style::{Color, Modifier};
use ratatui::{Terminal, backend::TestBackend, buffer::Buffer};
use x_term::color::Depth;
use x_term::theme::{Palette, Theme};

use super::{Screen, Selection, replay};

const WIDTH: f32 = 8.4;
const HEIGHT: f32 = 17.0;
const MARGIN: f32 = 12.0;

fn svg(buffer: &Buffer, label: &str) -> String {
    let (columns, rows) = (buffer.area.width, buffer.area.height);
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {:.0} {:.0}\" \
         font-family=\"ui-monospace,SFMono-Regular,Menlo,Consolas,'DejaVu Sans Mono',monospace\" \
         font-size=\"14\" role=\"img\" aria-label=\"{label}\">\
         <rect width=\"100%\" height=\"100%\" rx=\"8\" fill=\"#14171c\"/>\n",
        f32::from(columns) * WIDTH + 2.0 * MARGIN,
        f32::from(rows) * HEIGHT + 2.0 * MARGIN,
    );
    for y in 0..rows {
        let mut x = 0;
        while x < columns {
            let first = &buffer[(x, y)];
            let start = x;
            let mut text = String::new();
            while x < columns && buffer[(x, y)].style() == first.style() {
                text.push_str(buffer[(x, y)].symbol());
                x += 1;
            }
            // Words apart keep their columns in every font.
            let mut at = 0;
            for word in text.split_inclusive("  ") {
                let shown = word.trim();
                let count = word.chars().count();
                let before = word.chars().take_while(|c| *c == ' ').count();
                if !shown.is_empty() {
                    let color = match first.fg {
                        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
                        _ => "#d0d0d0".into(),
                    };
                    let bold = if first.modifier.contains(Modifier::BOLD) {
                        " font-weight=\"700\""
                    } else {
                        ""
                    };
                    let shown = shown.replace('&', "&amp;").replace('<', "&lt;");
                    writeln!(
                        out,
                        "<text x=\"{:.1}\" y=\"{:.1}\" textLength=\"{:.1}\" \
                         lengthAdjust=\"spacingAndGlyphs\" fill=\"{color}\"{bold} \
                         xml:space=\"preserve\">{shown}</text>",
                        MARGIN + (f32::from(start) + (at + before) as f32) * WIDTH,
                        MARGIN + f32::from(y) * HEIGHT + 13.0,
                        word.trim().chars().count() as f32 * WIDTH,
                    )
                    .unwrap();
                }
                at += count;
            }
        }
    }
    out.push_str("</svg>\n");
    out
}

#[test]
fn the_picture_in_the_readme_is_the_screen_of_today() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let recording = here.join("tests/fixtures/monitor/demo.ndjson");
    let mut model = replay(&mut BufReader::new(File::open(recording).unwrap())).unwrap();
    model.order = ["main", "workstation1", "workstation2"]
        .map(String::from)
        .to_vec();
    let theme = Theme::new(Depth::TrueColor, true, Palette::Dark);
    let mut terminal = Terminal::new(TestBackend::new(160, 46)).unwrap();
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
    let picture = svg(terminal.backend().buffer(), "The xdis2 monitor");
    let file = here.join("../../assets/monitor.svg");
    if std::env::var_os("XCAL_BLESS").is_some_and(|value| !value.is_empty() && value != "0") {
        std::fs::write(file, picture).unwrap();
    } else {
        assert!(
            picture == std::fs::read_to_string(file).unwrap(),
            "the monitor looks different from assets/monitor.svg; XCAL_BLESS=1 writes it again"
        );
    }
}
