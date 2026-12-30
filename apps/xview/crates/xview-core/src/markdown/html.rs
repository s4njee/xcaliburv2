//! The little HTML that Markdown files use for layout. Tags are read, never run.

#[derive(Debug, PartialEq)]
pub(super) enum Piece {
    Text(String),
    Open(String, Vec<(String, String)>),
    Close(String),
}

pub(super) fn attribute<'a>(attributes: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attributes
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

pub(super) fn pieces(source: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut rest = source;
    while !rest.is_empty() {
        let at = rest.find('<').unwrap_or(rest.len());
        if at > 0 {
            out.push(Piece::Text(decode(&rest[..at])));
            rest = &rest[at..];
            continue;
        }
        if let Some(comment) = rest.strip_prefix("<!--") {
            rest = comment.find("-->").map_or("", |end| &comment[end + 3..]);
        } else if let Some((piece, length)) = tag(rest) {
            rest = &rest[length..];
            if let Piece::Open(name, _) = &piece
                && (name == "script" || name == "style")
            {
                let close = format!("</{name}");
                let end = rest.to_ascii_lowercase().find(&close);
                rest = end.map_or("", |end| &rest[end..]);
            }
            out.push(piece);
        } else if rest.starts_with("<!") || rest.starts_with("<?") {
            rest = rest.find('>').map_or("", |end| &rest[end + 1..]);
        } else {
            out.push(Piece::Text("<".into()));
            rest = &rest[1..];
        }
    }
    out
}

/// The tag at the start of `source` and its length.
fn tag(source: &str) -> Option<(Piece, usize)> {
    let is_close = source.starts_with("</");
    let mut at = 1 + usize::from(is_close);
    let word = |at: usize, stop: &[char]| {
        let end = source[at..].find(|c: char| c.is_whitespace() || stop.contains(&c));
        end.map_or(source.len(), |end| at + end)
    };
    if !source[at..].starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let end = word(at, &['>', '/']);
    let name = source[at..end].to_ascii_lowercase();
    at = end;
    let mut attributes = Vec::new();
    loop {
        let rest = &source[at..];
        let next = rest.trim_start_matches(|c: char| c.is_whitespace() || c == '/');
        at += rest.len() - next.len();
        if next.is_empty() {
            return None;
        }
        if next.starts_with('>') {
            let piece = if is_close {
                Piece::Close(name)
            } else {
                Piece::Open(name, attributes)
            };
            return Some((piece, at + 1));
        }
        // At least one character, so that a stray `=` doesn't stop the scan.
        let first = next.chars().next().map_or(1, char::len_utf8);
        let end = word(at + first, &['>', '/', '=']);
        let key = source[at..end].to_ascii_lowercase();
        at = end;
        let after = source[at..].trim_start();
        let mut value = String::new();
        if let Some(after) = after.strip_prefix('=') {
            let after = after.trim_start();
            at = source.len() - after.len();
            if let Some(quote) = after.chars().next().filter(|c| matches!(c, '"' | '\'')) {
                let end = after[1..].find(quote)?;
                value = decode(&after[1..=end]);
                at += end + 2;
            } else {
                let end = word(at, &['>']);
                value = decode(&source[at..end]);
                at = end;
            }
        }
        attributes.push((key, value));
    }
}

/// The character references that are common in Markdown files. Others stay as they are.
fn decode(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let known = rest[1..]
            .split_once(';')
            .filter(|(name, _)| name.len() <= 8)
            .and_then(|(name, after)| Some((reference(name)?, after)));
        if let Some((character, after)) = known {
            out.push(character);
            rest = after;
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn reference(name: &str) -> Option<char> {
    if let Some(number) = name.strip_prefix('#') {
        let code = match number.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => number.parse().ok()?,
        };
        return char::from_u32(code).filter(|c| !c.is_control());
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "copy" => '©',
        "reg" => '®',
        "trade" => '™',
        "middot" => '·',
        "bull" => '•',
        "hellip" => '…',
        "mdash" => '—',
        "ndash" => '–',
        "larr" => '←',
        "rarr" => '→',
        "times" => '×',
        _ => return None,
    })
}
