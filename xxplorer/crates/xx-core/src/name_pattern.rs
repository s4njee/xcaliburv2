//! What Select Matching… takes (PLAN-PATTERN): names or wildcards, with commas between them.

use std::ffi::OsStr;

use crate::names::matching;

/// Whole names with `*`, `?` and `[abc]`, or any part of a name without them. Case and the way
/// an accent is written don't count.
#[derive(Clone, Debug, Default)]
pub struct NamePattern(Vec<glob::Pattern>);

impl NamePattern {
    /// `*.jpg, *.png` is either. The error is the part that can't be read.
    pub fn parse(text: &str) -> Result<Self, String> {
        (text.split(',').map(str::trim))
            .filter(|part| !part.is_empty())
            .map(|part| {
                let part_matching = matching(part);
                let whole = if part_matching.contains(['*', '?', '[']) {
                    part_matching
                } else {
                    format!("*{}*", glob::Pattern::escape(&part_matching))
                };
                glob::Pattern::new(&whole).map_err(|_| part.to_owned())
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    /// Nothing was typed, which matches nothing.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn matches(&self, name: &OsStr) -> bool {
        !self.0.is_empty() && {
            let name = matching(&name.to_string_lossy());
            self.0.iter().any(|pattern| pattern.matches(&name))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcards_match_whole_names_and_words_any_part() {
        let matches = |pattern: &str, name: &str| {
            NamePattern::parse(pattern)
                .unwrap()
                .matches(OsStr::new(name))
        };
        assert!(matches("*.jpg, *.png", "IMG_1.JPG"));
        assert!(matches("*.jpg,*.png", "a.png"));
        assert!(!matches("*.jpg", "a.jpg.txt"));
        assert!(matches("img_?.*", "IMG_1.jpg"));
        assert!(!matches("img_?.*", "IMG_10.jpg"));
        assert!(matches("[ab]*", "Beta") && !matches("[ab]*", "Gamma"));
        assert!(matches("report", "Final Report 2.pdf"));
        assert!(matches("*", ".hidden"));
        // é in one character and in two.
        assert!(matches("caf\u{e9}", "Cafe\u{301} menu"));
        assert!(!matches("", "a") && !matches(" , ", "a"));
        assert_eq!(NamePattern::parse("*.txt, [a").unwrap_err(), "[a");
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_text_can_match() {
        use std::os::unix::ffi::OsStrExt;
        let name = OsStr::from_bytes(b"\xff.jpg");
        assert!(NamePattern::parse("*.jpg").unwrap().matches(name));
    }
}
