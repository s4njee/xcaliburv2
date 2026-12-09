//! CSV and TSV as a table (RFC 4180: quoted fields may hold the delimiter, quotes doubled, and
//! line breaks). The delimiter is the one the first line uses most, among `,` `;` tab and `|`,
//! unless the type says TSV.

/// Rows read; past this the table says it's cut short.
pub const MAX_ROWS: usize = 50_000;
/// Columns kept per row.
pub const MAX_COLUMNS: usize = 200;
/// Characters kept per cell.
const CELL_CHARS: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    /// The first row is the header.
    pub rows: Vec<Vec<String>>,
    /// The widest row's column count.
    pub columns: usize,
    pub delimiter: u8,
    /// More rows or columns than were kept.
    pub truncated: bool,
}

/// The delimiter `text`'s first line uses most (outside quotes); `,` if none.
pub fn sniff(text: &str) -> u8 {
    let mut counts = [(b',', 0usize), (b';', 0), (b'\t', 0), (b'|', 0)];
    let mut quoted = false;
    for b in text.bytes() {
        match b {
            b'"' => quoted = !quoted,
            b'\n' if !quoted => break,
            _ if !quoted => {
                if let Some(c) = counts.iter_mut().find(|c| c.0 == b) {
                    c.1 += 1;
                }
            }
            _ => {}
        }
    }
    counts
        .iter()
        .filter(|c| c.1 > 0)
        .max_by_key(|c| c.1)
        .map_or(b',', |c| c.0)
}

/// Parse `text` with `delimiter` (`None`: sniffed).
pub fn parse(text: &str, delimiter: Option<u8>) -> Table {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let delim = delimiter.unwrap_or_else(|| sniff(text)) as char;
    let mut t = Table {
        delimiter: delim as u8,
        ..Table::default()
    };
    let mut row: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    // A row is only pushed once it has something: a trailing newline adds no empty row.
    let mut started = false;
    let finish_field = |row: &mut Vec<String>, field: &mut String, t: &mut Table| {
        if row.len() < MAX_COLUMNS {
            let mut f: String = field.chars().take(CELL_CHARS).collect();
            if field.chars().nth(CELL_CHARS).is_some() {
                f.push('…');
            }
            row.push(f);
        } else {
            t.truncated = true;
        }
        field.clear();
    };
    while let Some(c) = chars.next() {
        if quoted {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => quoted = false,
                '\r' | '\n' => field.push(' '),
                c => field.push(c),
            }
            continue;
        }
        match c {
            '"' if field.is_empty() => {
                quoted = true;
                started = true;
            }
            c if c == delim => {
                finish_field(&mut row, &mut field, &mut t);
                started = true;
            }
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' | '\r' => {
                if started || !field.is_empty() {
                    finish_field(&mut row, &mut field, &mut t);
                    t.columns = t.columns.max(row.len());
                    t.rows.push(std::mem::take(&mut row));
                    if t.rows.len() == MAX_ROWS {
                        t.truncated = chars.peek().is_some();
                        return t;
                    }
                }
                started = false;
            }
            c => {
                field.push(c);
                started = true;
            }
        }
    }
    if started || !field.is_empty() {
        finish_field(&mut row, &mut field, &mut t);
        t.columns = t.columns.max(row.len());
        t.rows.push(row);
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_newlines_and_delimiters() {
        let t = parse(
            "\u{feff}name,note,n\r\n\"Smith, J\",\"says \"\"hi\"\"\",1\n\"two\nlines\",,2\n",
            None,
        );
        assert_eq!(t.delimiter, b',');
        assert_eq!(
            t.rows,
            [
                vec!["name", "note", "n"],
                vec!["Smith, J", "says \"hi\"", "1"],
                vec!["two lines", "", "2"],
            ]
        );
        assert_eq!(t.columns, 3);
        assert!(!t.truncated);
    }

    #[test]
    fn sniffs_and_handles_ragged_rows() {
        assert_eq!(sniff("a;b;c\n1,5;2;3"), b';');
        assert_eq!(sniff("a\tb\n"), b'\t');
        assert_eq!(sniff("\"x,y\"|z|w"), b'|');
        assert_eq!(sniff("single"), b',');
        let t = parse("a\tb\n1\n1\t2\t3", Some(b'\t'));
        assert_eq!(t.rows, [vec!["a", "b"], vec!["1"], vec!["1", "2", "3"]]);
        assert_eq!(t.columns, 3);
        // A trailing delimiter is an empty last field; blank lines are skipped.
        let t = parse("a,\n\n\nb,c", None);
        assert_eq!(t.rows, [vec!["a", ""], vec!["b", "c"]]);
    }

    #[test]
    fn limits() {
        let many = "x\n".repeat(MAX_ROWS + 5);
        let t = parse(&many, None);
        assert_eq!(t.rows.len(), MAX_ROWS);
        assert!(t.truncated);
        let wide = vec!["c"; MAX_COLUMNS + 3].join(",");
        let t = parse(&wide, None);
        assert_eq!(t.columns, MAX_COLUMNS);
        assert!(t.truncated);
        let long = "y".repeat(1000);
        assert_eq!(
            parse(&long, None).rows[0][0].chars().count(),
            CELL_CHARS + 1
        );
    }
}
