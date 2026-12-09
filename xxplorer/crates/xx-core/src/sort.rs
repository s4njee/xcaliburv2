//! Natural ("file2" < "file10"), case-insensitive name ordering (plan §4.3).
//!
//! Locale-aware collation (ICU) replaces the case folding here in M1; the digit-run logic stays.

use std::cmp::Ordering;

/// Compare two names naturally: runs of ASCII digits compare by numeric value, everything else
/// by case-folded characters, with the raw strings as the final tie-break so the order is total.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    name_cmp(a, b, true, false)
}

/// Compare names under the sorting rules (settings backlog S3): `natural` compares digit runs
/// by value ("file2" < "file10"); `case_sensitive` orders capitals before small letters ("B"
/// < "a") instead of folding case. The raw strings break ties, so the order is total.
pub fn name_cmp(a: &str, b: &str, natural: bool, case_sensitive: bool) -> Ordering {
    let (mut ai, mut bi) = (a.char_indices().peekable(), b.char_indices().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some((sa, ca)), Some((sb, cb))) => {
                if natural && ca.is_ascii_digit() && cb.is_ascii_digit() {
                    let ea = digit_run_end(a, sa);
                    let eb = digit_run_end(b, sb);
                    let (na, nb) = (&a[sa..ea], &b[sb..eb]);
                    let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
                    let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                    while ai.peek().is_some_and(|&(i, _)| i < ea) {
                        ai.next();
                    }
                    while bi.peek().is_some_and(|&(i, _)| i < eb) {
                        bi.next();
                    }
                } else {
                    let ord = if case_sensitive {
                        ca.cmp(&cb)
                    } else {
                        ca.to_lowercase().cmp(cb.to_lowercase())
                    };
                    if ord != Ordering::Equal {
                        return ord;
                    }
                    ai.next();
                    bi.next();
                }
            }
        }
    }
}

fn digit_run_end(s: &str, start: usize) -> usize {
    s[start..]
        .find(|c: char| !c.is_ascii_digit())
        .map_or(s.len(), |n| start + n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(mut v: Vec<&str>) -> Vec<&str> {
        v.sort_by(|a, b| natural_cmp(a, b));
        v
    }

    #[test]
    fn numbers_compare_by_value() {
        assert_eq!(
            sorted(vec!["file10", "file2", "file1", "File3"]),
            vec!["file1", "file2", "File3", "file10"]
        );
    }

    #[test]
    fn leading_zeros_and_ties_are_total() {
        assert_eq!(natural_cmp("a01", "a1"), "a01".cmp("a1"));
        assert_eq!(natural_cmp("a", "a"), Ordering::Equal);
        assert_eq!(natural_cmp("README", "readme"), "README".cmp("readme"));
    }

    #[test]
    fn huge_digit_runs_do_not_overflow() {
        let big = "x99999999999999999999999999";
        assert_eq!(natural_cmp(big, "x1"), Ordering::Greater);
    }

    #[test]
    fn unicode_is_fine() {
        assert_eq!(
            sorted(vec!["Überweisung", "apfel", "Zebra"]),
            vec!["apfel", "Zebra", "Überweisung"]
        );
    }

    #[test]
    fn rules_switch_natural_and_case() {
        let by = |natural, case_sensitive| {
            let mut v = vec!["file10", "File2", "file2", "a", "B"];
            v.sort_by(|a, b| name_cmp(a, b, natural, case_sensitive));
            v
        };
        // Equal but for case: the raw strings decide, capitals first.
        assert_eq!(by(true, false), ["a", "B", "File2", "file2", "file10"]);
        assert_eq!(by(false, false), ["a", "B", "file10", "File2", "file2"]);
        assert_eq!(by(true, true), ["B", "File2", "a", "file2", "file10"]);
        assert_eq!(by(false, true), ["B", "File2", "a", "file10", "file2"]);
    }
}
