//! Fuzzy matching for the command palette (M7): every query character must appear in order;
//! matches at word starts and in runs score higher, and shorter texts win ties.

/// The score of `text` for `query`, or `None` when it doesn't match. Case-insensitive.
pub fn score(query: &str, text: &str) -> Option<i32> {
    let query: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    if query.is_empty() {
        return Some(0);
    }
    let chars: Vec<char> = text.chars().collect();
    let lower: Vec<char> = chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let mut score = 0;
    let mut at = 0;
    let mut previous: Option<usize> = None;
    for q in query {
        let found = (at..lower.len()).find(|&i| lower[i] == q)?;
        let word_start = found == 0
            || !chars[found - 1].is_alphanumeric()
            || (chars[found].is_uppercase() && chars[found - 1].is_lowercase());
        score += 1;
        if word_start {
            score += 8;
        }
        if previous.is_some_and(|p| p + 1 == found) {
            score += 5;
        }
        if found == 0 {
            score += 4;
        }
        // Skipped characters cost a little.
        score -= (found - at).min(10) as i32 / 2;
        previous = Some(found);
        at = found + 1;
    }
    Some(score * 100 - chars.len() as i32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsequence_in_order() {
        assert!(score("nt", "New tab").is_some());
        assert!(score("tn", "New tab").is_none());
        assert!(score("xyz", "New tab").is_none());
        assert_eq!(score("", "anything"), Some(0));
        assert!(score("NEW", "new folder").is_some(), "case-insensitive");
    }

    #[test]
    fn word_starts_and_runs_rank_first() {
        fn rank<'a>(query: &str, texts: &[&'a str]) -> Vec<&'a str> {
            let mut scored: Vec<(i32, &str)> = texts
                .iter()
                .filter_map(|t| score(query, t).map(|s| (s, *t)))
                .collect();
            scored.sort_by_key(|s| std::cmp::Reverse(s.0));
            scored.into_iter().map(|(_, t)| t).collect()
        }
        assert_eq!(
            rank("nt", &["Open in terminal", "New tab", "Contents"]),
            ["New tab", "Open in terminal", "Contents"]
        );
        assert_eq!(
            rank("hid", &["Show hidden files", "Hide sidebar"]),
            ["Hide sidebar", "Show hidden files"]
        );
        assert_eq!(
            rank("dl", &["Downloads", "Disk usage of Downloads"])[0],
            "Downloads"
        );
    }
}
