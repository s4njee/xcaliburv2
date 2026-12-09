//! Widths on screen, and cutting text to fit them. Colour codes (`ESC [ … m`) take no columns.

use unicode_width::UnicodeWidthChar;

/// Columns `c` takes: 0 for controls and combining marks, 2 for wide CJK and emoji.
pub fn char_width(c: char) -> usize {
    c.width().unwrap_or(0)
}

/// Splits `text` into colour codes and the text between them.
fn pieces(text: &str) -> impl Iterator<Item = (bool, &str)> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        if let Some(after) = rest.strip_prefix("\x1b[") {
            // A CSI sequence ends at its final byte, 0x40..=0x7e.
            let end = after
                .find(|c: char| ('\x40'..='\x7e').contains(&c))
                .map_or(rest.len(), |i| i + 3);
            let (code, tail) = rest.split_at(end);
            rest = tail;
            return Some((true, code));
        }
        let end = rest.find('\x1b').filter(|&i| i > 0).unwrap_or(rest.len());
        let end = if end == 0 {
            rest.chars().next().map_or(1, char::len_utf8)
        } else {
            end
        };
        let (plain, tail) = rest.split_at(end);
        rest = tail;
        Some((false, plain))
    })
}

/// Columns `text` takes on screen, colour codes left out.
pub fn width(text: &str) -> usize {
    pieces(text)
        .filter(|(code, _)| !code)
        .flat_map(|(_, plain)| plain.chars())
        .map(char_width)
        .sum()
}

/// `text` without its colour codes.
pub fn strip(text: &str) -> String {
    pieces(text)
        .filter(|(code, _)| !code)
        .map(|(_, plain)| plain)
        .collect()
}

/// The start of `text` that fits in `columns`, with no ellipsis. `text` has no colour codes.
pub fn clip(text: &str, columns: usize) -> String {
    let mut used = 0;
    let mut out = String::new();
    for c in text.chars() {
        let w = char_width(c);
        if used + w > columns {
            break;
        }
        used += w;
        out.push(c);
    }
    out
}

/// `text` cut to `columns`, ending in `ellipsis` when cut. Colour codes are kept, and a reset
/// follows the cut so the colour does not run on.
pub fn truncate(text: &str, columns: usize, ellipsis: &str) -> String {
    if width(text) <= columns {
        return text.to_owned();
    }
    let room = columns.saturating_sub(width(ellipsis));
    let mut used = 0;
    let mut out = String::new();
    let mut coloured = false;
    'outer: for (code, piece) in pieces(text) {
        if code {
            coloured = true;
            out.push_str(piece);
            continue;
        }
        for c in piece.chars() {
            let w = char_width(c);
            if used + w > room {
                break 'outer;
            }
            used += w;
            out.push(c);
        }
    }
    if coloured {
        out.push_str("\x1b[0m");
    }
    if columns >= width(ellipsis) {
        out.push_str(ellipsis);
    }
    out
}

/// The tail of `text` that fits in `columns`, after `ellipsis` when it is cut, so that a path
/// keeps its file name. `text` has no colour codes.
pub fn fit_left(text: &str, columns: usize, ellipsis: &str) -> String {
    if width(text) <= columns {
        return text.to_owned();
    }
    if columns == 0 {
        return String::new();
    }
    let room = columns.saturating_sub(width(ellipsis));
    let mut tail: Vec<char> = Vec::new();
    let mut used = 0;
    for c in text.chars().rev() {
        let w = char_width(c);
        if used + w > room {
            break;
        }
        used += w;
        tail.push(c);
    }
    let tail: String = tail.into_iter().rev().collect();
    format!("{ellipsis}{tail}")
}

/// `text` padded with spaces to `columns` (colour codes take none).
pub fn pad(text: &str, columns: usize) -> String {
    format!("{text}{}", " ".repeat(columns.saturating_sub(width(text))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widths_skip_colour_codes_and_count_wide_characters() {
        assert_eq!(width("abc"), 3);
        assert_eq!(width("\x1b[1;38;5;210mabc\x1b[0m"), 3);
        assert_eq!(width("漢字"), 4);
        assert_eq!(width("e\u{301}"), 1);
        assert_eq!(strip("\x1b[31ma\x1b[0mb"), "ab");
        assert_eq!(width("\x1b[?2026h"), 0);
    }

    #[test]
    fn long_text_is_cut_from_the_end_or_the_start() {
        assert_eq!(
            fit_left("project/data/server.log", 40, "…"),
            "project/data/server.log"
        );
        assert_eq!(fit_left("project/data/server.log", 12, "…"), "…/server.log");
        assert_eq!(width(&fit_left("漢字漢字漢字.txt", 7, "…")), 7);
        assert_eq!(fit_left("abcdef", 4, "~"), "~def");
        assert_eq!(truncate("abcdef", 4, "…"), "abc…");
        assert_eq!(truncate("abc", 4, "…"), "abc");
        assert_eq!(
            truncate("\x1b[31mabcdef\x1b[0m", 4, "…"),
            "\x1b[31mabc\x1b[0m…"
        );
        assert_eq!(clip("漢字漢", 5), "漢字");
        assert_eq!(pad("\x1b[31ma\x1b[0m", 3), "\x1b[31ma\x1b[0m  ");
    }
}
