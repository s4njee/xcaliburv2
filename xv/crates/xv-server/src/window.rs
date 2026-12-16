use anyhow::{Result, bail, ensure};

/// Prefer an exact identifier or title to a unique partial title.
pub(crate) fn select<'a, T>(
    windows: impl IntoIterator<Item = (&'a str, &'a str, T)>,
    requested: &str,
) -> Result<T> {
    let query = requested.trim().to_lowercase();
    ensure!(!query.is_empty(), "enter a window title or ID");
    let mut matched = Vec::new();
    for (id, title, window) in windows {
        if id.eq_ignore_ascii_case(&query) {
            return Ok(window);
        }
        let title = title.to_lowercase();
        if title.contains(&query) {
            matched.push((title == query, window));
        }
    }
    if matched.iter().any(|(exact, _)| *exact) {
        matched.retain(|(exact, _)| *exact);
    }
    match matched.len() {
        1 => Ok(matched.pop().unwrap().1),
        0 => bail!("no shareable application window matches {requested:?}"),
        _ => bail!("more than one application window matches {requested:?}; use its ID"),
    }
}

#[cfg(test)]
mod tests {
    use super::select;

    #[test]
    fn exact_ids_and_titles_win_and_ambiguous_titles_are_rejected() {
        let windows = [
            ("1", "Editor", 10),
            ("2", "Editor Notes", 20),
            ("3", "Terminal", 30),
        ];
        assert_eq!(select(windows, "2").unwrap(), 20);
        assert_eq!(select(windows, "editor").unwrap(), 10);
        assert_eq!(select(windows, "Notes").unwrap(), 20);
        assert!(select(windows, "edit").is_err());
        assert!(select(windows, " ").is_err());
    }
}
