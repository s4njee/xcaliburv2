//! rsync's order for a file list: a directory's files by name, then its subdirectories, each
//! followed by what is in it. Names compare as bytes, a directory's with a `/` after it.

use std::cmp::Ordering;

/// Compare two paths relative to the transfer's root; `""` is the root itself.
pub fn compare(a: &[u8], a_dir: bool, b: &[u8], b_dir: bool) -> Ordering {
    match (a.is_empty(), b.is_empty()) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Less,
        (false, true) => return Ordering::Greater,
        _ => {}
    }
    let (mut left, mut right) = (a.split(|&byte| byte == b'/').peekable(), b.split(|&byte| byte == b'/').peekable());
    loop {
        let (x, y) = match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => (x, y),
        };
        if x == y {
            continue;
        }
        let x_dir = left.peek().is_some() || a_dir;
        let y_dir = right.peek().is_some() || b_dir;
        return match (x_dir, y_dir) {
            (false, true) => Ordering::Less,
            (true, false) => Ordering::Greater,
            (false, false) => x.cmp(y),
            (true, true) => x.iter().chain(b"/").cmp(y.iter().chain(b"/")),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_come_before_directories_at_every_level() {
        let mut paths = vec![
            (&b"foo/k"[..], false),
            (b"foo", true),
            (b"foo-dir", true),
            (b"foo-bar", false),
            (b"z", false),
            (b"d1/e/g", false),
            (b"d1/e", true),
            (b"d1/f", false),
            (b"d1", true),
            (b"", true),
        ];
        paths.sort_by(|a, b| compare(a.0, a.1, b.0, b.1));
        let names: Vec<_> = paths.iter().map(|(path, _)| std::str::from_utf8(path).unwrap()).collect();
        assert_eq!(names, ["", "foo-bar", "z", "d1", "d1/f", "d1/e", "d1/e/g", "foo-dir", "foo", "foo/k"]);
    }
}
