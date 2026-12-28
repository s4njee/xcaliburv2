//! Terminal presentation for xnet: the live traffic table, link-test report and path report.
//!
//! The dark palette follows xxplorer's Blackbird dark theme (the dense table look in
//! `xxplorer/crates/xx-ui/src/theme.rs` and `xxplorer/design/ds/blackbird/tokens.json`):
//! app background `#101214`, alternating row `#121417`, chrome/header `#15181b`, panels
//! `#0e1012`, amber accent `#f59e0b`, primary text `#e8eaed`, muted `#9aa0a7`, cyan rates
//! `#22d3ee`, green completion `#3fb950`, warning `#c9a86a` and error `#e0705a`. Listings use
//! uppercase column headers and striped rows; headers and status bars fill the terminal width
//! like xxplorer's chrome bars. Colours are only emitted when the terminal supports them and
//! honour `--color`, `NO_COLOR`, `CLICOLOR` and `TERM` through `x_term::color::Depth`.

use x_term::color::{ColorChoice, Depth, ProcessEnv, Rgb, nearest_256};
use x_term::text::{truncate, width as display_width};

use crate::linktest::{Direction, TestReport};
use crate::path::PathReport;
use crate::rate;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::traffic::TrafficReport;

// Blackbird dark / xxplorer dark tokens.
pub const BG_APP: Rgb = Rgb(0x10, 0x12, 0x14);
pub const BG_ROW_ALT: Rgb = Rgb(0x12, 0x14, 0x17);
pub const BG_PANEL: Rgb = Rgb(0x0e, 0x10, 0x12);
pub const BG_CHROME: Rgb = Rgb(0x15, 0x18, 0x1b);
pub const BG_CONTROL: Rgb = Rgb(0x1b, 0x1f, 0x23);
pub const BORDER: Rgb = Rgb(0x26, 0x29, 0x2e);
pub const ACCENT: Rgb = Rgb(0xf5, 0x9e, 0x0b);
pub const ACCENT_TEXT: Rgb = Rgb(0xf8, 0xc7, 0x77);
pub const TEXT: Rgb = Rgb(0xe8, 0xea, 0xed);
pub const TEXT_BODY: Rgb = Rgb(0xd6, 0xd9, 0xdd);
pub const MUTED: Rgb = Rgb(0x9a, 0xa0, 0xa7);
pub const DIM: Rgb = Rgb(0x8b, 0x91, 0x99);
pub const RATE_UP: Rgb = Rgb(0x22, 0xd3, 0xee);
pub const RATE_DOWN: Rgb = Rgb(0x5e, 0xcb, 0x77);
pub const OK: Rgb = Rgb(0x3f, 0xb9, 0x50);
pub const WARN: Rgb = Rgb(0xc9, 0xa8, 0x6a);
pub const ERROR: Rgb = Rgb(0xe0, 0x70, 0x5a);

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub depth: Depth,
    pub unicode: bool,
}

impl Palette {
    pub fn detect(tty: bool, choice: ColorChoice) -> Palette {
        let depth = Depth::detect(tty, choice, &ProcessEnv);
        let unicode = x_term::theme::utf8_locale(&ProcessEnv);
        Palette { depth, unicode }
    }

    pub fn plain(unicode: bool) -> Palette {
        Palette {
            depth: Depth::None,
            unicode,
        }
    }

    pub fn colored(&self) -> bool {
        self.depth != Depth::None
    }

    fn fg_code(&self, rgb: Rgb) -> Option<String> {
        self.depth.foreground(rgb)
    }

    fn bg_code(&self, rgb: Rgb) -> Option<String> {
        match self.depth {
            Depth::None => None,
            Depth::TrueColor => Some(format!("48;2;{};{};{}", rgb.0, rgb.1, rgb.2)),
            Depth::Ansi256 => Some(format!("48;5;{}", nearest_256(rgb))),
            // On a 16-colour terminal backgrounds are skipped; foreground still carries roles.
            Depth::Basic => None,
        }
    }

    pub fn paint(&self, fg: Rgb, text: &str) -> String {
        self.style(fg, None, false, text)
    }

    pub fn style(&self, fg: Rgb, bg: Option<Rgb>, bold: bool, text: &str) -> String {
        if text.is_empty() || !self.colored() {
            return text.to_string();
        }
        let mut codes = Vec::new();
        if bold {
            codes.push("1".to_string());
        }
        if let Some(fg) = self.fg_code(fg) {
            codes.push(fg);
        }
        if let Some(bg) = bg.and_then(|bg| self.bg_code(bg)) {
            codes.push(bg);
        }
        if codes.is_empty() {
            return text.to_string();
        }
        format!("\x1b[{}m{text}\x1b[0m", codes.join(";"))
    }

    pub fn bar(
        &self,
        width: usize,
        left: &[(String, Rgb, bool)],
        right: &[(String, Rgb, bool)],
    ) -> String {
        let width = width.max(1);
        let right_width: usize = right.iter().map(|(t, _, _)| display_width(t)).sum();
        let right_room = if right_width + 2 < width {
            right_width
        } else {
            width / 3
        };
        let left_room = width.saturating_sub(right_room + usize::from(right_room > 0));
        let mut left_out = clip_runs(left, left_room);
        let left_width = runs_width(&left_out);
        let mut right_out = clip_runs(right, right_room);
        let right_plain_width = runs_width(&right_out);
        let mut padded = Vec::new();
        padded.append(&mut left_out);
        let gap = width.saturating_sub(left_width + right_plain_width);
        if gap > 0 {
            padded.push((" ".repeat(gap), MUTED, false));
        }
        padded.append(&mut right_out);
        let mut out = String::new();
        let mut used = 0usize;
        for (text, fg, bold) in padded {
            if used >= width {
                break;
            }
            let room = width - used;
            let clipped = if display_width(&text) > room {
                truncate(&text, room, "")
            } else {
                text
            };
            if clipped.is_empty() {
                continue;
            }
            used += display_width(&clipped);
            out.push_str(&self.style(fg, Some(BG_CHROME), bold, &clipped));
        }
        if used < width {
            out.push_str(&self.style(MUTED, Some(BG_CHROME), false, &" ".repeat(width - used)));
        }
        out
    }
}

fn runs_width(runs: &[(String, Rgb, bool)]) -> usize {
    runs.iter().map(|(t, _, _)| display_width(t)).sum()
}

fn clip_runs(runs: &[(String, Rgb, bool)], columns: usize) -> Vec<(String, Rgb, bool)> {
    let mut out = Vec::new();
    let mut left = columns;
    for (text, fg, bold) in runs {
        if left == 0 {
            break;
        }
        let clipped = if display_width(text) > left {
            truncate(text, left, "…")
        } else {
            text.clone()
        };
        left = left.saturating_sub(display_width(&clipped));
        out.push((clipped, *fg, *bold));
    }
    out
}

/// Make arbitrary text safe for terminal display: control characters (including ESC, CR, LF,
/// C1 controls) become visible escapes, so a process name or a remote hostname cannot inject
/// terminal sequences or clear the table.
pub fn safe_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            for escaped in c.escape_default() {
                out.push(escaped);
            }
        } else if matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200f}') {
            out.push('?');
        } else {
            out.push(c);
        }
    }
    out
}

fn escape_truncate(text: &str, columns: usize) -> String {
    let safe = safe_text(text);
    if display_width(&safe) <= columns {
        safe
    } else {
        truncate(&safe, columns, if columns >= 1 { "…" } else { "" })
    }
}

fn pad_left(text: &str, columns: usize) -> String {
    let w = display_width(text);
    if w >= columns {
        text.to_string()
    } else {
        format!("{text}{}", " ".repeat(columns - w))
    }
}

fn pad_right(text: &str, columns: usize) -> String {
    let w = display_width(text);
    if w >= columns {
        text.to_string()
    } else {
        format!("{}{text}", " ".repeat(columns - w))
    }
}

#[derive(Clone, Copy)]
struct CellStyle {
    fg: Rgb,
    bold: bool,
}

fn render_table_row(
    cells: &[(String, CellStyle)],
    widths: &[usize],
    aligns: &[bool], // true = right aligned
    row_bg: Rgb,
    palette: &Palette,
) -> String {
    let mut out = String::new();
    for (i, ((text, style), &columns)) in cells.iter().zip(widths).enumerate() {
        if i > 0 {
            out.push_str(&palette.style(style.fg, Some(row_bg), style.bold, " "));
        }
        let clipped = escape_truncate(text, columns);
        let padded = if aligns.get(i).copied().unwrap_or(false) {
            pad_right(&clipped, columns)
        } else {
            pad_left(&clipped, columns)
        };
        out.push_str(&palette.style(style.fg, Some(row_bg), style.bold, &padded));
    }
    out
}

fn fill_row(
    content: String,
    plain_width: usize,
    total_width: usize,
    bg: Rgb,
    palette: &Palette,
) -> String {
    if !palette.colored() {
        return content;
    }
    if plain_width >= total_width {
        return content;
    }
    format!(
        "{content}{}",
        palette.style(
            MUTED,
            Some(bg),
            false,
            &" ".repeat(total_width - plain_width)
        )
    )
}

fn plain_row(cells: &[(String, CellStyle)], widths: &[usize], aligns: &[bool]) -> String {
    let mut out = String::new();
    for (i, ((text, _), &columns)) in cells.iter().zip(widths).enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let clipped = escape_truncate(text, columns);
        out.push_str(&if aligns.get(i).copied().unwrap_or(false) {
            pad_right(&clipped, columns)
        } else {
            pad_left(&clipped, columns)
        });
    }
    out
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn traffic_widths(total: usize) -> (usize, Vec<usize>, Vec<bool>, Vec<&'static str>) {
    // PROCESS PID DOWNLOAD UPLOAD CONNS PEERS
    let pid = 7usize;
    let rate_col = 11usize;
    let conns = 5usize;
    let separators = 5usize; // six columns
    let min_process = 12usize;
    let min_peers = 14usize;
    let available = total.saturating_sub(pid + rate_col * 2 + conns + separators);
    let (process, peers) = if available >= min_process + min_peers {
        let process = (available * 43 / 100).clamp(min_process, 34);
        (process, available - process)
    } else {
        let process = min_process.min(available.saturating_sub(4));
        (process, available.saturating_sub(process))
    };
    let widths = vec![process, pid, rate_col, rate_col, conns, peers];
    (
        widths.iter().sum::<usize>() + separators,
        widths,
        vec![false, true, true, true, true, false],
        vec!["PROCESS", "PID", "DOWNLOAD", "UPLOAD", "CONNS", "PEERS"],
    )
}

/// Render one frame of the process traffic table. `max_rows` limits process rows for a live
/// terminal; `None` prints every process. Rows alternate between xxplorer's app and row-alt
/// fills, with the link total and status in chrome-coloured bars.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn render_traffic_frame(
    report: &TrafficReport,
    subtitle: &str,
    width: usize,
    max_rows: Option<usize>,
    palette: &Palette,
    live: bool,
) -> Vec<String> {
    let width = width.max(50);
    let total_label = format!(
        "link total ↓ {}  ↑ {}",
        rate::format_bytes_rate(report.interface_total.download_bytes_per_second),
        rate::format_bytes_rate(report.interface_total.upload_bytes_per_second)
    );
    let header = palette.bar(
        width,
        &[
            (" xnet".to_string(), ACCENT, true),
            ("  network traffic".to_string(), TEXT, true),
            (format!("  {subtitle}"), MUTED, false),
        ],
        &[(format!("{total_label} "), TEXT_BODY, false)],
    );
    let mut lines = vec![header];

    let (_table_width, widths, aligns, headings) = traffic_widths(width);
    let heading_cells: Vec<(String, CellStyle)> = headings
        .iter()
        .map(|h| {
            (
                (*h).to_string(),
                CellStyle {
                    fg: MUTED,
                    bold: true,
                },
            )
        })
        .collect();
    let heading_plain = plain_row(&heading_cells, &widths, &aligns);
    let heading_styled = render_table_row(&heading_cells, &widths, &aligns, BG_CHROME, palette);
    lines.push(fill_row(
        heading_styled,
        display_width(&heading_plain),
        width,
        BG_CHROME,
        palette,
    ));

    let fixed_rows = 6usize; // header, heading, remainder, notes (2), footer
    let process_room = max_rows.map(|rows| rows.saturating_sub(fixed_rows).max(1));
    let mut shown = 0usize;
    for (index, process) in report.processes.iter().enumerate() {
        if let Some(room) = process_room
            && index >= room.saturating_sub(1)
            && report.processes.len() > room
        {
            break;
        }
        let name = if process.partial {
            format!("{} *", process.process)
        } else {
            process.process.clone()
        };
        let peers: Vec<String> = process
            .peers
            .iter()
            .map(|peer| match &peer.name {
                Some(name) => format!("{name} ({})", peer.address),
                None => peer.address.to_string(),
            })
            .collect();
        let cells = vec![
            (
                name,
                CellStyle {
                    fg: TEXT,
                    bold: true,
                },
            ),
            (
                process.pid.to_string(),
                CellStyle {
                    fg: DIM,
                    bold: false,
                },
            ),
            (
                rate::format_bytes_rate(process.rates.download_bytes_per_second),
                CellStyle {
                    fg: if process.rates.download_bytes_per_second.is_some() {
                        RATE_DOWN
                    } else {
                        WARN
                    },
                    bold: false,
                },
            ),
            (
                rate::format_bytes_rate(process.rates.upload_bytes_per_second),
                CellStyle {
                    fg: if process.rates.upload_bytes_per_second.is_some() {
                        RATE_UP
                    } else {
                        WARN
                    },
                    bold: false,
                },
            ),
            (
                process.connections.to_string(),
                CellStyle {
                    fg: TEXT_BODY,
                    bold: false,
                },
            ),
            (
                if peers.is_empty() {
                    "—".into()
                } else {
                    peers.join(", ")
                },
                CellStyle {
                    fg: TEXT_BODY,
                    bold: false,
                },
            ),
        ];
        let bg = if shown.is_multiple_of(2) {
            BG_APP
        } else {
            BG_ROW_ALT
        };
        let plain = plain_row(&cells, &widths, &aligns);
        let styled = render_table_row(&cells, &widths, &aligns, bg, palette);
        lines.push(fill_row(styled, display_width(&plain), width, bg, palette));
        shown += 1;
    }
    if report.processes.is_empty() {
        let cells = vec![
            (
                "no attributable TCP connections in this sample".to_string(),
                CellStyle {
                    fg: MUTED,
                    bold: false,
                },
            ),
            (
                "".into(),
                CellStyle {
                    fg: DIM,
                    bold: false,
                },
            ),
            (
                "—".into(),
                CellStyle {
                    fg: WARN,
                    bold: false,
                },
            ),
            (
                "—".into(),
                CellStyle {
                    fg: WARN,
                    bold: false,
                },
            ),
            (
                "0".into(),
                CellStyle {
                    fg: DIM,
                    bold: false,
                },
            ),
            (
                "brief connections still appear in the link total".into(),
                CellStyle {
                    fg: DIM,
                    bold: false,
                },
            ),
        ];
        let plain = plain_row(&cells, &widths, &aligns);
        let styled = render_table_row(&cells, &widths, &aligns, BG_APP, palette);
        lines.push(fill_row(
            styled,
            display_width(&plain),
            width,
            BG_APP,
            palette,
        ));
    }
    let omitted = report.processes.len().saturating_sub(shown);
    if omitted > 0 {
        let cells = vec![
            (
                format!(
                    "… {omitted} more process{} (sorted by activity)",
                    if omitted == 1 { "" } else { "es" }
                ),
                CellStyle {
                    fg: DIM,
                    bold: false,
                },
            ),
            (
                "".into(),
                CellStyle {
                    fg: DIM,
                    bold: false,
                },
            ),
            (
                "".into(),
                CellStyle {
                    fg: DIM,
                    bold: false,
                },
            ),
            (
                "".into(),
                CellStyle {
                    fg: DIM,
                    bold: false,
                },
            ),
            (
                "".into(),
                CellStyle {
                    fg: DIM,
                    bold: false,
                },
            ),
            (
                "".into(),
                CellStyle {
                    fg: DIM,
                    bold: false,
                },
            ),
        ];
        let plain = plain_row(&cells, &widths, &aligns);
        let styled = render_table_row(&cells, &widths, &aligns, BG_PANEL, palette);
        lines.push(fill_row(
            styled,
            display_width(&plain),
            width,
            BG_PANEL,
            palette,
        ));
    }

    let remainder_cells = vec![
        (
            "other users and UDP".to_string(),
            CellStyle {
                fg: ACCENT_TEXT,
                bold: true,
            },
        ),
        (
            "—".into(),
            CellStyle {
                fg: DIM,
                bold: false,
            },
        ),
        (
            rate::format_bytes_rate(report.unattributed.download_bytes_per_second),
            CellStyle {
                fg: TEXT,
                bold: false,
            },
        ),
        (
            rate::format_bytes_rate(report.unattributed.upload_bytes_per_second),
            CellStyle {
                fg: TEXT,
                bold: false,
            },
        ),
        (
            "—".into(),
            CellStyle {
                fg: DIM,
                bold: false,
            },
        ),
        (
            "incl. QUIC; brief connections; unreadable processes".into(),
            CellStyle {
                fg: MUTED,
                bold: false,
            },
        ),
    ];
    let remainder_plain = plain_row(&remainder_cells, &widths, &aligns);
    let remainder_styled = render_table_row(&remainder_cells, &widths, &aligns, BG_PANEL, palette);
    lines.push(fill_row(
        remainder_styled,
        display_width(&remainder_plain),
        width,
        BG_PANEL,
        palette,
    ));

    let source_note = if cfg!(target_os = "linux") {
        "Linux sock_diag TCP counters"
    } else {
        "macOS netstat TCP counters"
    };
    let notes = [
        format!(
            "Interface total includes connections that open and close between polls; process rows use {source_note}."
        ),
        "Remainder = interface total − attributed TCP. It includes other users' processes, UDP and QUIC (browsers, xsh).".to_string(),
    ];
    for note in &notes {
        let text = escape_truncate(&format!(" {note}"), width);
        let plain_width = display_width(&text);
        let styled = palette.style(DIM, Some(BG_APP), false, &text);
        lines.push(fill_row(styled, plain_width, width, BG_APP, palette));
    }

    let unreadable = report.unreadable_processes;
    let status_left = if unreadable == 0 {
        format!(
            " {} unreadable process{}",
            unreadable,
            if unreadable == 1 { "" } else { "es" }
        )
    } else {
        format!(
            " {unreadable} process{} unreadable (owned by other users; run as root to include them)",
            if unreadable == 1 { "" } else { "es" }
        )
    };
    let status_fg = if unreadable == 0 { OK } else { WARN };
    let hint = if live {
        "Ctrl-C quit "
    } else {
        "xnet --interval N for live "
    };
    let footer = palette.bar(
        width,
        &[
            (status_left, status_fg, false),
            (
                if report.processes.iter().any(|p| p.partial) {
                    "  * missing baseline on a connection".into()
                } else {
                    String::new()
                },
                WARN,
                false,
            ),
        ],
        &[(hint.to_string(), MUTED, false)],
    );
    lines.push(footer);
    lines
}

/// Render the link-test result in the same dark chrome/table style.
pub fn render_test_report(report: &TestReport, width: usize, palette: &Palette) -> Vec<String> {
    let width = width.max(60);
    let mut lines = Vec::new();
    let header = palette.bar(
        width,
        &[
            (" xnet test".to_string(), ACCENT, true),
            (format!("  {}", safe_text(&report.host)), TEXT, true),
            (format!("  via {}", safe_text(&report.route)), MUTED, false),
        ],
        &[(
            format!("{:.1} s  ", report.preflight.duration_seconds),
            TEXT_BODY,
            false,
        )],
    );
    lines.push(header);
    let preflight_line = format!(
        " Preflight: {} phase(s), {:.2} s each, streams {} · {}",
        report.preflight.total_phases,
        report.preflight.phase_seconds,
        report
            .preflight
            .stream_counts
            .iter()
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(" and "),
        safe_text(&report.preflight.estimate_note)
    );
    let preflight_line = escape_truncate(&preflight_line, width);
    lines.push(palette.style(TEXT_BODY, Some(BG_APP), false, &preflight_line));

    // Results table
    let col_widths = [10usize, 8, 14, 14, 10, 10, 22];
    let total = col_widths.iter().sum::<usize>() + col_widths.len() - 1;
    let heading_cells: Vec<(String, CellStyle)> = [
        "DIRECTION",
        "STREAMS",
        "THROUGHPUT",
        "BYTES/S",
        "CPU CLI",
        "CPU PEER",
        "RESPONSE (MED/P95)",
    ]
    .iter()
    .map(|h| {
        (
            (*h).to_string(),
            CellStyle {
                fg: MUTED,
                bold: true,
            },
        )
    })
    .collect();
    let aligns = vec![false, true, true, true, true, true, true];
    let heading_plain = plain_row(&heading_cells, &col_widths, &aligns);
    lines.push(fill_row(
        render_table_row(&heading_cells, &col_widths, &aligns, BG_CHROME, palette),
        display_width(&heading_plain),
        width.max(total),
        BG_CHROME,
        palette,
    ));
    for (index, phase) in report.phases.iter().enumerate() {
        let response = phase.response_times.as_ref().map_or_else(
            || "unavailable".to_string(),
            |rt| format!("{:.2} / {:.2} ms", rt.median_ms, rt.p95_ms),
        );
        let cells = vec![
            (
                match phase.direction {
                    Direction::Download => "down ↓".to_string(),
                    Direction::Upload => "up ↑".to_string(),
                },
                CellStyle {
                    fg: match phase.direction {
                        Direction::Download => RATE_DOWN,
                        Direction::Upload => RATE_UP,
                    },
                    bold: true,
                },
            ),
            (
                phase.streams.to_string(),
                CellStyle {
                    fg: TEXT_BODY,
                    bold: false,
                },
            ),
            (
                rate::format_bits(phase.bytes_per_second),
                CellStyle {
                    fg: TEXT,
                    bold: true,
                },
            ),
            (
                rate::format_bytes_rate(Some(phase.bytes_per_second)),
                CellStyle {
                    fg: MUTED,
                    bold: false,
                },
            ),
            (
                phase
                    .cpu_client_percent
                    .map_or_else(|| "unknown".into(), |v| format!("{v:.0}%")),
                CellStyle {
                    fg: TEXT_BODY,
                    bold: false,
                },
            ),
            (
                phase
                    .cpu_peer_percent
                    .map_or_else(|| "unknown".into(), |v| format!("{v:.0}%")),
                CellStyle {
                    fg: TEXT_BODY,
                    bold: false,
                },
            ),
            (
                response,
                CellStyle {
                    fg: MUTED,
                    bold: false,
                },
            ),
        ];
        let plain = plain_row(&cells, &col_widths, &aligns);
        let bg = if index % 2 == 0 { BG_APP } else { BG_ROW_ALT };
        lines.push(fill_row(
            render_table_row(&cells, &col_widths, &aligns, bg, palette),
            display_width(&plain),
            width.max(total),
            bg,
            palette,
        ));
    }

    // Scheduling
    let schedule_text = |who: &str, info: &Option<crate::schedule::ScheduleInfo>| -> String {
        match info {
            Some(info) => format!(
                "{who}: nice {} policy {} ({}){}",
                info.nice,
                info.policy_name,
                info.policy,
                if info.lower_priority {
                    " — lower priority"
                } else {
                    " — normal"
                }
            ),
            None => format!("{who}: scheduling class unavailable"),
        }
    };
    let schedule_line = escape_truncate(
        &format!(
            " {} · {}",
            schedule_text("local", &report.schedule.client),
            schedule_text("peer", &report.schedule.peer)
        ),
        width,
    );
    lines.push(palette.style(TEXT_BODY, Some(BG_PANEL), false, &schedule_line));

    // Warnings
    if !report.warnings.is_empty() {
        for warning in &report.warnings {
            let text = escape_truncate(&format!(" warning: {warning}"), width);
            lines.push(palette.style(WARN, Some(BG_APP), false, &text));
        }
    }

    // Diagnostics findings
    lines.push(palette.bar(width, &[(" diagnostics".to_string(), ACCENT, true)], &[]));
    for finding in &report.diagnostics.findings {
        let (mark, fg) = match finding.status.as_str() {
            "warning" => ("!", WARN),
            "ok" => ("✓", OK),
            _ => ("·", TEXT_BODY),
        };
        let text = escape_truncate(
            &format!(" {mark} {}: {}", finding.check, finding.detail),
            width,
        );
        lines.push(palette.style(fg, Some(BG_APP), false, &text));
    }
    if let Some(mtu) = report.diagnostics.path_mtu_bytes {
        let text = format!(" · path MTU: {mtu} bytes (smaller of both ends)");
        lines.push(palette.style(TEXT_BODY, Some(BG_APP), false, &text));
    }
    if !report.diagnostics.unavailable.is_empty() {
        lines.push(palette.bar(
            width,
            &[(" unavailable checks".to_string(), WARN, true)],
            &[],
        ));
        for check in &report.diagnostics.unavailable {
            let text = escape_truncate(&format!(" - {check}"), width);
            lines.push(palette.style(WARN, Some(BG_APP), false, &text));
        }
    }
    lines
}

pub fn render_path_report(report: &PathReport, width: usize, palette: &Palette) -> Vec<String> {
    let width = width.max(60);
    let mut lines = Vec::new();
    lines.push(palette.bar(
        width,
        &[
            (" xnet path".to_string(), ACCENT, true),
            (
                format!("  {} ({})", safe_text(&report.host), report.address),
                TEXT,
                true,
            ),
        ],
        &[(
            format!("{} probes/hop  ", report.probes_per_hop),
            MUTED,
            false,
        )],
    ));
    let widths = [4usize, 24, 7, 6, 10, 10, 10, 10];
    let aligns = vec![true, false, true, true, true, true, true, true];
    let headings = [
        "HOP", "ADDRESS", "LOSS", "RECV", "BEST", "AVG", "WORST", "LAST",
    ];
    let heading_cells: Vec<(String, CellStyle)> = headings
        .iter()
        .map(|h| {
            (
                (*h).to_string(),
                CellStyle {
                    fg: MUTED,
                    bold: true,
                },
            )
        })
        .collect();
    let heading_plain = plain_row(&heading_cells, &widths, &aligns);
    lines.push(fill_row(
        render_table_row(&heading_cells, &widths, &aligns, BG_CHROME, palette),
        display_width(&heading_plain),
        width,
        BG_CHROME,
        palette,
    ));
    let fmt_ms =
        |value: Option<f64>| value.map_or_else(|| "—".to_string(), |v| format!("{v:.2} ms"));
    for (index, hop) in report.hops.iter().enumerate() {
        let fg = if hop.reached_destination { OK } else { TEXT };
        let cells = vec![
            (
                hop.ttl.to_string(),
                CellStyle {
                    fg: MUTED,
                    bold: true,
                },
            ),
            (
                hop.address
                    .map_or_else(|| "*".into(), |addr| addr.to_string()),
                CellStyle {
                    fg,
                    bold: hop.reached_destination,
                },
            ),
            (
                format!("{:.0}%", hop.loss_percent),
                CellStyle {
                    fg: if hop.loss_percent > 0.0 {
                        WARN
                    } else {
                        TEXT_BODY
                    },
                    bold: false,
                },
            ),
            (
                format!("{}/{}", hop.received, hop.sent),
                CellStyle {
                    fg: TEXT_BODY,
                    bold: false,
                },
            ),
            (
                fmt_ms(hop.best_ms),
                CellStyle {
                    fg: RATE_UP,
                    bold: false,
                },
            ),
            (
                fmt_ms(hop.avg_ms),
                CellStyle {
                    fg: RATE_UP,
                    bold: false,
                },
            ),
            (
                fmt_ms(hop.worst_ms),
                CellStyle {
                    fg: RATE_UP,
                    bold: false,
                },
            ),
            (
                fmt_ms(hop.last_ms),
                CellStyle {
                    fg: RATE_UP,
                    bold: false,
                },
            ),
        ];
        let plain = plain_row(&cells, &widths, &aligns);
        let bg = if index % 2 == 0 { BG_APP } else { BG_ROW_ALT };
        lines.push(fill_row(
            render_table_row(&cells, &widths, &aligns, bg, palette),
            display_width(&plain),
            width,
            bg,
            palette,
        ));
    }
    let summary = match (report.reached, report.destination_loss_percent) {
        (true, Some(loss)) => format!(
            " reached {} in {} hop{}; destination reply loss {:.0}%",
            report.address,
            report.hops.len(),
            if report.hops.len() == 1 { "" } else { "s" },
            loss
        ),
        _ => format!(
            " destination {} did not answer within {} hop{}",
            report.address,
            report.max_hops,
            if report.max_hops == 1 { "" } else { "s" }
        ),
    };
    lines.push(palette.bar(
        width,
        &[(summary, if report.reached { OK } else { WARN }, false)],
        &[],
    ));
    for note in &report.explanation {
        for line in wrap_text(&format!(" note: {note}"), width) {
            lines.push(palette.style(TEXT_BODY, Some(BG_APP), false, &line));
        }
    }
    lines
}

/// Per-interface byte-rate table (`--interfaces`), in the same dark theme.
pub fn render_interfaces(
    rows: &[(String, Option<f64>, Option<f64>)],
    width: usize,
    palette: &Palette,
) -> Vec<String> {
    let width = width.max(50);
    let interface_width = width.saturating_sub(2 * 14 + 2).clamp(12, 32);
    let widths = [interface_width, 14, 14];
    let aligns = vec![false, true, true];
    let heading_cells: Vec<(String, CellStyle)> = ["INTERFACE", "RECEIVE", "SEND"]
        .iter()
        .map(|h| {
            (
                (*h).to_string(),
                CellStyle {
                    fg: MUTED,
                    bold: true,
                },
            )
        })
        .collect();
    let heading_plain = plain_row(&heading_cells, &widths, &aligns);
    let mut lines = vec![palette.bar(
        width,
        &[
            (" xnet".to_string(), ACCENT, true),
            ("  interface rates".to_string(), TEXT, true),
        ],
        &[],
    )];
    lines.push(fill_row(
        render_table_row(&heading_cells, &widths, &aligns, BG_CHROME, palette),
        display_width(&heading_plain),
        width,
        BG_CHROME,
        palette,
    ));
    for (index, (interface, receive, send)) in rows.iter().enumerate() {
        let bg = if index % 2 == 0 { BG_APP } else { BG_ROW_ALT };
        let cells = vec![
            (
                interface.clone(),
                CellStyle {
                    fg: TEXT,
                    bold: true,
                },
            ),
            (
                rate::format_bytes_rate(*receive),
                CellStyle {
                    fg: if receive.is_some() { RATE_DOWN } else { WARN },
                    bold: false,
                },
            ),
            (
                rate::format_bytes_rate(*send),
                CellStyle {
                    fg: if send.is_some() { RATE_UP } else { WARN },
                    bold: false,
                },
            ),
        ];
        let plain = plain_row(&cells, &widths, &aligns);
        lines.push(fill_row(
            render_table_row(&cells, &widths, &aligns, bg, palette),
            display_width(&plain),
            width,
            bg,
            palette,
        ));
    }
    if rows.is_empty() {
        lines.push(palette.style(MUTED, Some(BG_APP), false, " no interfaces in net/dev"));
    }
    lines.push(palette.bar(
        width,
        &[(
            format!(
                " {} interface{}",
                rows.len(),
                if rows.len() == 1 { "" } else { "s" }
            ),
            MUTED,
            false,
        )],
        &[],
    ));
    lines
}

pub struct PairSummary<'a> {
    pub a: &'a str,
    pub b: &'a str,
    pub client_is_a: bool,
    pub result: Result<&'a TestReport, &'a str>,
}

/// Summary table for `xnet test --hosts`: one row per pair, both directions for the
/// single-stream and multi-stream phases, plus the median response time under load.
pub fn render_pair_summary(
    rows: &[PairSummary<'_>],
    width: usize,
    palette: &Palette,
) -> Vec<String> {
    let width = width.max(80);
    let mut lines = vec![palette.bar(
        width,
        &[
            (" xnet test".to_string(), ACCENT, true),
            (format!("  {} pair(s)", rows.len()), TEXT, true),
            (
                "  sequential hosts.toml selection".to_string(),
                MUTED,
                false,
            ),
        ],
        &[],
    )];
    let widths = [24usize, 13, 13, 13, 13, 12, 12];
    let aligns = vec![false, true, true, true, true, true, false];
    let headings = [
        "PAIR",
        "A→B 1-STR",
        "B→A 1-STR",
        "A→B MULTI",
        "B→A MULTI",
        "RESPONSE",
        "STATUS",
    ];
    let heading_cells: Vec<(String, CellStyle)> = headings
        .iter()
        .map(|h| {
            (
                (*h).to_string(),
                CellStyle {
                    fg: MUTED,
                    bold: true,
                },
            )
        })
        .collect();
    let heading_plain = plain_row(&heading_cells, &widths, &aligns);
    lines.push(fill_row(
        render_table_row(&heading_cells, &widths, &aligns, BG_CHROME, palette),
        display_width(&heading_plain),
        width,
        BG_CHROME,
        palette,
    ));
    for (index, row) in rows.iter().enumerate() {
        let pair = format!("{} ↔ {}", safe_text(row.a), safe_text(row.b));
        let bg = if index % 2 == 0 { BG_APP } else { BG_ROW_ALT };
        let cells = match row.result {
            Err(error) => vec![
                (
                    pair,
                    CellStyle {
                        fg: TEXT,
                        bold: true,
                    },
                ),
                (
                    "—".into(),
                    CellStyle {
                        fg: DIM,
                        bold: false,
                    },
                ),
                (
                    "—".into(),
                    CellStyle {
                        fg: DIM,
                        bold: false,
                    },
                ),
                (
                    "—".into(),
                    CellStyle {
                        fg: DIM,
                        bold: false,
                    },
                ),
                (
                    "—".into(),
                    CellStyle {
                        fg: DIM,
                        bold: false,
                    },
                ),
                (
                    "—".into(),
                    CellStyle {
                        fg: DIM,
                        bold: false,
                    },
                ),
                (
                    format!("failed: {error}"),
                    CellStyle {
                        fg: ERROR,
                        bold: false,
                    },
                ),
            ],
            Ok(report) => {
                let multi = report.phases.iter().map(|p| p.streams).max().unwrap_or(1);
                let find = |direction: Direction, streams: usize| {
                    report
                        .phases
                        .iter()
                        .find(|p| p.direction == direction && p.streams == streams)
                };
                // A→B is upload from A's client, B→A is download into A's client.
                let (a_to_b_dir, b_to_a_dir) = if row.client_is_a {
                    (Direction::Upload, Direction::Download)
                } else {
                    (Direction::Download, Direction::Upload)
                };
                let single_a = find(a_to_b_dir, 1);
                let single_b = find(b_to_a_dir, 1);
                let multi_a = (multi > 1).then(|| find(a_to_b_dir, multi)).flatten();
                let multi_b = (multi > 1).then(|| find(b_to_a_dir, multi)).flatten();
                let fmt = |phase: Option<&crate::linktest::PhaseResult>| {
                    phase.map_or_else(|| "—".into(), |p| rate::format_bits(p.bytes_per_second))
                };
                let median = report
                    .phases
                    .iter()
                    .filter_map(|p| p.response_times.as_ref())
                    .map(|rt| rt.median_ms)
                    .fold(None::<f64>, |acc, v| Some(acc.map_or(v, |a| a.max(v))));
                let status = if report.warnings.is_empty() {
                    "ok".to_string()
                } else {
                    format!("{} warning(s)", report.warnings.len())
                };
                vec![
                    (
                        pair,
                        CellStyle {
                            fg: TEXT,
                            bold: true,
                        },
                    ),
                    (
                        fmt(single_a),
                        CellStyle {
                            fg: RATE_UP,
                            bold: false,
                        },
                    ),
                    (
                        fmt(single_b),
                        CellStyle {
                            fg: RATE_DOWN,
                            bold: false,
                        },
                    ),
                    (
                        fmt(multi_a),
                        CellStyle {
                            fg: RATE_UP,
                            bold: false,
                        },
                    ),
                    (
                        fmt(multi_b),
                        CellStyle {
                            fg: RATE_DOWN,
                            bold: false,
                        },
                    ),
                    (
                        median.map_or_else(|| "—".into(), |v| format!("{v:.2} ms")),
                        CellStyle {
                            fg: TEXT_BODY,
                            bold: false,
                        },
                    ),
                    (
                        status,
                        CellStyle {
                            fg: if report.warnings.is_empty() { OK } else { WARN },
                            bold: false,
                        },
                    ),
                ]
            }
        };
        let plain = plain_row(&cells, &widths, &aligns);
        lines.push(fill_row(
            render_table_row(&cells, &widths, &aligns, bg, palette),
            display_width(&plain),
            width,
            bg,
            palette,
        ));
    }
    let mut warnings: Vec<String> = Vec::new();
    for row in rows {
        if let Ok(report) = row.result {
            for warning in &report.warnings {
                warnings.push(format!(
                    "{} ↔ {}: {warning}",
                    safe_text(row.a),
                    safe_text(row.b)
                ));
            }
        }
    }
    for warning in warnings {
        for line in wrap_text(&format!(" warning: {warning}"), width) {
            lines.push(palette.style(WARN, Some(BG_APP), false, &line));
        }
    }
    lines
}

fn wrap_text(text: &str, width: usize) -> Vec<String> {
    let width = width.max(20);
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let word_width = display_width(word);
        if display_width(&current) + usize::from(!current.is_empty()) + word_width > width
            && !current.is_empty()
        {
            lines.push(current);
            current = String::new();
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod traffic_tests {
    use super::*;
    use crate::traffic::{Peer, ProcessTraffic, TrafficRates};

    fn sample_report() -> TrafficReport {
        TrafficReport {
            processes: vec![
                ProcessTraffic {
                    pid: 4242,
                    start_time: 123,
                    process: "firefox".into(),
                    rates: TrafficRates {
                        download_bytes_per_second: Some(2.0 * 1024.0 * 1024.0),
                        upload_bytes_per_second: Some(40.0 * 1024.0),
                    },
                    partial: false,
                    connections: 6,
                    peers: vec![Peer {
                        address: "203.0.113.5".parse().unwrap(),
                        name: None,
                    }],
                },
                ProcessTraffic {
                    pid: 77,
                    start_time: 99,
                    process: "xsh".into(),
                    rates: TrafficRates {
                        download_bytes_per_second: Some(25.0 * 1024.0),
                        upload_bytes_per_second: Some(10.0 * 1024.0),
                    },
                    partial: false,
                    connections: 2,
                    peers: vec![Peer {
                        address: "2001:db8::2".parse().unwrap(),
                        name: Some("peer.example".into()),
                    }],
                },
            ],
            interface_total: TrafficRates {
                download_bytes_per_second: Some(3.0 * 1024.0 * 1024.0),
                upload_bytes_per_second: Some(100.0 * 1024.0),
            },
            unattributed: TrafficRates {
                download_bytes_per_second: Some(1.0 * 1024.0 * 1024.0),
                upload_bytes_per_second: Some(60.0 * 1024.0),
            },
            unreadable_processes: 12,
        }
    }

    #[test]
    fn traffic_table_shows_processes_remainder_and_warnings() {
        let report = sample_report();
        let lines = render_traffic_frame(
            &report,
            "sample 1 · every 1.0 s",
            100,
            Some(24),
            &Palette::plain(false),
            true,
        );
        let text = lines.join("\n");
        assert!(text.contains("PROCESS"), "{text}");
        assert!(text.contains("firefox"));
        assert!(text.contains("4242"));
        assert!(text.contains("2.0 MiB/s"));
        assert!(text.contains("other users and UDP"));
        assert!(text.contains("QUIC"));
        assert!(text.contains("12 processes unreadable"));
        assert!(text.contains("link total"));
        // Every line fits the requested width (plain output).
        for line in &lines {
            assert!(display_width(line) <= 100, "{line:?}");
        }
    }

    #[test]
    fn missing_and_partial_rates_are_not_zero_and_control_text_is_escaped() {
        let report = TrafficReport {
            processes: vec![ProcessTraffic {
                pid: 1,
                start_time: 0,
                process: "bad\x1b[2Jname".into(),
                rates: TrafficRates {
                    download_bytes_per_second: None,
                    upload_bytes_per_second: Some(0.0),
                },
                partial: true,
                connections: 1,
                peers: vec![],
            }],
            interface_total: TrafficRates::default(),
            unattributed: TrafficRates::default(),
            unreadable_processes: 0,
        };
        let lines = render_traffic_frame(
            &report,
            "sample 1",
            90,
            Some(24),
            &Palette::plain(false),
            false,
        );
        let text = lines.join("\n");
        assert!(text.contains("unknown"), "{text}");
        assert!(!text.contains('\x1b'));
        assert!(text.contains("bad\\u{1b}[2Jname"));
        assert!(text.contains("missing baseline"));
        assert!(text.contains("0 B/s"));
    }

    #[test]
    fn dark_theme_renders_xxplorer_chrome_colours() {
        let report = sample_report();
        let palette = Palette {
            depth: Depth::TrueColor,
            unicode: true,
        };
        let lines = render_traffic_frame(&report, "sample 1", 80, Some(24), &palette, true);
        let joined = lines.join("\n");
        // Chrome bar fill (bg-chrome #15181b -> 48;2;21;24;27) and amber accent text.
        assert!(joined.contains("48;2;21;24;27"), "{joined}");
        assert!(joined.contains("38;2;245;158;11"), "{joined}");
        assert!(joined.contains("48;2;16;18;20"), "{joined}");
        assert!(joined.contains("48;2;18;20;23"), "{joined}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_text_escapes_terminal_controls() {
        assert_eq!(safe_text("ok"), "ok");
        assert_eq!(safe_text("a\x1b[31mb\n"), "a\\u{1b}[31mb\\n");
        assert_eq!(safe_text("x\u{202e}y"), "x?y");
    }
}
