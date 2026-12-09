//! The suite's look at 80, 100 and 160 columns (plan.md, XC-TERM), against
//! `tests/snapshots/look.txt`. `XCAL_BLESS=1 cargo test -p x-term` rewrites it after a deliberate
//! change. Colour escapes are shown as `␛`.

use std::time::Duration;

use x_term::line::fields;
use x_term::{Depth, Ink, Line, Live, Palette, Role, Theme, fmt, text};

const WIDTHS: [usize; 3] = [80, 100, 160];

/// A file row: the path's end, a bar, percent, sizes, rate and time left.
fn file_row(theme: &Theme, columns: usize) -> Line {
    let mut tail = Line::new();
    tail.plain(" ")
        .bar(theme, 0.42, (columns / 6).clamp(16, 30));
    tail.plain(" ").push(Role::Percent, " 42%");
    tail.plain("  ")
        .push(Role::Size, fmt::size_of(44_040_192, Some(104_857_600)));
    tail.plain("  ")
        .push(Role::Rate, fmt::rate(Some(26_214_400.0), false));
    tail.plain("  ")
        .push(Role::Time, fmt::clock(Duration::from_secs(2)));
    let name = "photos/2026/holiday/漢字-and-a-very-long-file-name.avif";
    let mut row = Line::new();
    row.plain("  ");
    row.plain(text::pad(
        &theme.fit_left(name, columns.saturating_sub(2 + tail.width())),
        columns.saturating_sub(2 + tail.width()),
    ));
    row.extend(tail);
    row
}

/// The total row: a spinner, a bar, then fields that drop from the end when the row is narrow.
fn total_row(theme: &Theme, columns: usize) -> Line {
    let mut row = Line::new();
    row.plain(" ")
        .push(Role::Accent, theme.spinner(3))
        .plain(" ");
    row.bar(theme, 0.3, 40).plain(" ");
    let items = [
        (Ink::Role(Role::Percent), "30%".to_owned()),
        (
            Ink::Plain,
            format!("{}/{} files", fmt::count(1_204), fmt::count(4_096)),
        ),
        (
            Ink::Role(Role::Size),
            fmt::size_of(3_221_225_472, Some(10_737_418_240)),
        ),
        (Ink::Role(Role::Rate), fmt::rate(Some(115_343_360.0), false)),
        (
            Ink::Role(Role::Rate),
            format!("{} files/s", fmt::count_rate(1_234.0)),
        ),
        (
            Ink::Role(Role::Time),
            format!("ETA {}", fmt::clock(Duration::from_secs(65))),
        ),
    ];
    let (rest, _) = fields(&items, "  ", columns.saturating_sub(row.width()));
    row.extend(rest);
    row
}

fn summary(theme: &Theme) -> Line {
    let mut row = Line::new();
    row.plain(" ")
        .push(Ink::Bold(Role::Done), theme.check())
        .plain(" ");
    row.plain(format!("{} · ", fmt::counted(4_096, "file", "files")));
    row.push(Role::Size, fmt::size(10_737_418_240))
        .plain(" in ");
    row.push(Role::Time, fmt::elapsed(Duration::from_millis(93_400)));
    row
}

fn look() -> String {
    let mut out = String::new();
    for (name, theme) in [
        ("plain", Theme::plain(true)),
        ("ascii", Theme::plain(false)),
        ("256 dark", Theme::new(Depth::Ansi256, true, Palette::Dark)),
        (
            "truecolor light",
            Theme::new(Depth::TrueColor, true, Palette::Light),
        ),
        ("basic", Theme::new(Depth::Basic, true, Palette::Dark)),
    ] {
        for columns in WIDTHS {
            out.push_str(&format!("--- {name} {columns}\n"));
            let mut live = Live::new(Vec::new(), theme, Some((columns, 24)));
            live.draw(&[
                file_row(&theme, columns - 1),
                total_row(&theme, columns - 1),
            ])
            .unwrap();
            live.finish(&summary(&theme).render(&theme, columns - 1).0)
                .unwrap();
            let written = String::from_utf8(live.get_ref().clone()).unwrap();
            for row in written.split(['\n', '\r']) {
                assert!(text::width(row) < columns, "{name} {columns}: {row}");
            }
            out.push_str(&written.replace('\x1b', "␛"));
        }
        out.push_str(&format!("--- {name} error\n"));
        let error = theme.error(
            "io",
            &[
                "copying photos/a.avif".into(),
                "writing to /mnt/backup".into(),
                "No space left on device".into(),
            ],
            Some("Free some space, or pass --partial to keep what was copied."),
        );
        out.push_str(&error.replace('\x1b', "␛"));
        out.push_str(&format!(
            "{}\n",
            theme
                .warning("skipped 2 special files")
                .replace('\x1b', "␛")
        ));
    }
    out
}

#[test]
fn the_look_matches_its_snapshot() {
    let actual = look();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/snapshots/look.txt");
    if std::env::var_os("XCAL_BLESS").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &actual).unwrap();
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        actual == expected,
        "the look changed; XCAL_BLESS=1 rewrites {}:\n{actual}",
        path.display()
    );
}
