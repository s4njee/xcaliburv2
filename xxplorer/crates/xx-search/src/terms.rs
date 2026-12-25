//! A query as its terms, for showing each as a chip, and completions for the one being typed
//! (V12). The text stays what is run and saved: these only take it apart and put it together.

use jiff::Zoned;

use crate::query::{Query, is_key, requote, tokens};

/// One term of a query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Part {
    /// The filter's usual name, `kind` for `type:`. `None` for words, which any name can hold.
    pub key: Option<&'static str>,
    /// Without quotes.
    pub value: String,
    pub negated: bool,
    /// Why a filter can't be used as it is.
    pub wrong: Option<String>,
}

/// What finishes the term being typed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub key: &'static str,
    /// Empty if only the key is offered.
    pub value: String,
    /// The whole query with it.
    pub text: String,
}

const KINDS: &[&str] = &[
    "folder",
    "document",
    "image",
    "video",
    "audio",
    "archive",
    "code",
    "diskimage",
    "program",
    "database",
    "file",
    "link",
];
const DATES: &[&str] = &[
    "today",
    "yesterday",
    "this-week",
    "last-week",
    "this-month",
    "last-month",
    "this-year",
    "last-year",
];
const SIZES: &[&str] = &[
    "empty", "tiny", "small", "medium", "large", "huge", "gigantic",
];
const YES_NO: &[&str] = &["yes", "no"];

/// Offered as keys: those that can be answered here.
const KEYS: &[&str] = &[
    "kind",
    "modified",
    "size",
    "tag",
    "in",
    "ext",
    "content",
    "path",
    "hidden",
    "comment",
    #[cfg(target_os = "macos")]
    "author",
    #[cfg(target_os = "macos")]
    "camera",
];

fn values(key: &str) -> &'static [&'static str] {
    match key {
        "kind" => KINDS,
        "modified" => DATES,
        "size" => SIZES,
        "hidden" => YES_NO,
        _ => &[],
    }
}

fn usual(key: &str) -> &'static str {
    match key.to_lowercase().as_str() {
        "type" => "kind",
        "date" => "modified",
        "contains" => "content",
        "name" => "name",
        "author" => "author",
        "camera" => "camera",
        key => KEYS.iter().find(|one| **one == key).unwrap_or(&"name"),
    }
}

/// The tokens, with a quote that is still open closed.
fn split(text: &str) -> Vec<String> {
    tokens(text)
        .or_else(|_| tokens(&format!("{text}\"")))
        .unwrap_or_default()
}

fn join(tokens: &[String]) -> String {
    let tokens: Vec<_> = tokens.iter().map(|token| requote(token)).collect();
    tokens.join(" ")
}

/// `-` and the rest.
fn sign(token: &str) -> (bool, &str) {
    match token.strip_prefix('-') {
        Some(rest) if !rest.is_empty() => (true, rest),
        _ => (false, token),
    }
}

/// The terms of `text`, in order.
pub fn parts(text: &str, now: &Zoned) -> Vec<Part> {
    split(text)
        .iter()
        .map(|token| {
            let (negated, body) = sign(token);
            let (key, value) = match body.split_once(':') {
                // `type:pdf` is an extension.
                Some((key, value))
                    if key.eq_ignore_ascii_case("type")
                        && Query::parse(&requote(&format!("kind:{value}")), now).is_err() =>
                {
                    (Some("ext"), value.trim())
                }
                Some((key, value)) if is_key(key) => (Some(usual(key)), value.trim()),
                _ => (None, body),
            };
            Part {
                key,
                value: value.to_owned(),
                negated,
                wrong: Query::parse(&requote(token), now)
                    .err()
                    .map(|error| format!("{error:#}")),
            }
        })
        .collect()
}

/// `text` without its term number `index`.
pub fn without(text: &str, index: usize) -> String {
    let mut tokens = split(text);
    if index < tokens.len() {
        tokens.remove(index);
    }
    join(&tokens)
}

/// What the last term of `text` could become, best first: values of the filter it names, or
/// filters for a word. `tags` are the ones in use. Nothing once a space ends the term.
pub fn completions(text: &str, tags: &[String], most: usize) -> Vec<Completion> {
    // A value may hold spaces only inside quotes, which are then still open.
    let open = tokens(text).is_err();
    if !open && text.ends_with(char::is_whitespace) {
        return Vec::new();
    }
    let mut before = split(text);
    let Some(last) = before.pop() else {
        return Vec::new();
    };
    let (negated, body) = sign(&last);
    let mut found: Vec<(&'static str, String)> = Vec::new();
    let of_key = |key: &'static str, start: &str| -> Vec<(&'static str, String)> {
        let start = start.trim_start().to_lowercase();
        let begins = |value: &str| {
            let value = value.to_lowercase();
            value != start && value.starts_with(&start)
        };
        let fixed = values(key).iter().map(|value| (*value).to_owned());
        let tags = (key == "tag").then_some(tags).into_iter().flatten();
        fixed
            .chain(tags.cloned())
            .filter(|value| begins(value))
            .map(|value| (key, value))
            .collect()
    };
    match body.split_once(':') {
        Some((key, value)) if is_key(key) => found = of_key(usual(key), value),
        // Too little to go by, or a pattern.
        _ if body.chars().count() < 3 && !is_key(body) || body.contains([':', '*', '?', '[']) => {}
        _ => {
            let start = body.to_lowercase();
            let keys = KEYS.iter().filter(|key| key.starts_with(&start));
            found.extend(keys.map(|key| (*key, String::new())));
            for key in ["kind", "modified", "size", "tag"] {
                // Also the filter for the very word.
                let whole = values(key).iter().filter(|value| **value == start);
                found.extend(whole.map(|value| (key, (*value).to_owned())));
                found.extend(of_key(key, body));
            }
        }
    }
    found.truncate(most);
    found
        .into_iter()
        .map(|(key, value)| {
            let term = format!("{}{key}:{value}", if negated { "-" } else { "" });
            let mut all = before.clone();
            all.push(term);
            Completion {
                key,
                value,
                text: join(&all),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> Zoned {
        "2026-12-02T10:00:00+00:00[UTC]".parse().unwrap()
    }

    #[test]
    fn a_query_in_terms() {
        let terms = parts(
            "report -type:image tag:\"to do\" size:>1GB a:b kind:x",
            &now(),
        );
        let seen: Vec<_> = terms
            .iter()
            .map(|part| (part.key, &*part.value, part.negated, part.wrong.is_some()))
            .collect();
        assert_eq!(
            seen,
            [
                (None, "report", false, false),
                (Some("kind"), "image", true, false),
                (Some("tag"), "to do", false, false),
                (Some("size"), ">1GB", false, false),
                (None, "a:b", false, false),
                (Some("kind"), "x", false, true),
            ]
        );
        let pdf = &parts("type:pdf", &now())[0];
        assert_eq!((pdf.key, &*pdf.value), (Some("ext"), "pdf"));
        // One still being typed.
        let open = parts("tag:\"to d", &now());
        assert_eq!((open[0].key, &*open[0].value), (Some("tag"), "to d"));
        assert!(parts("tag:", &now())[0].wrong.is_some());
        assert!(parts("  ", &now()).is_empty());
    }

    #[test]
    fn a_term_taken_out() {
        let text = "a \"b c\" -tag:\"to do\" kind:image";
        assert_eq!(without(text, 0), "\"b c\" -tag:\"to do\" kind:image");
        assert_eq!(without(text, 2), "a \"b c\" kind:image");
        assert_eq!(without(text, 9), text);
        assert_eq!(without("kind:image", 0), "");
    }

    fn offered(text: &str) -> Vec<String> {
        let tags = ["Important", "to do", "Tomorrow"].map(str::to_owned);
        completions(text, &tags, 6)
            .into_iter()
            .map(|completion| completion.text)
            .collect()
    }

    #[test]
    fn what_a_term_could_become() {
        assert_eq!(offered("kind:i"), ["kind:image"]);
        assert_eq!(offered("x -type:vi"), ["x -kind:video"]);
        assert_eq!(offered("ima"), ["kind:image"]);
        assert_eq!(offered("image"), ["kind:image"]);
        assert_eq!(offered("mod"), ["modified:"]);
        assert_eq!(
            offered("tag:"),
            ["tag:Important", "tag:\"to do\"", "tag:Tomorrow"]
        );
        assert_eq!(offered("a tag:\"to "), ["a tag:\"to do\""]);
        assert_eq!(offered("tom"), ["tag:Tomorrow"]);
        assert_eq!(offered("kind:").len(), 6);
        assert_eq!(offered("in"), ["in:"]);
        for none in [
            "",
            "im",
            "kind:image",
            "kind:image ",
            "*.jpg",
            "a:b",
            "zzz",
            "\"a b\" ",
        ] {
            assert!(offered(none).is_empty(), "{none}: {:?}", offered(none));
        }
    }

    /// Whatever is offered can be run, once it has a value.
    #[test]
    fn everything_offered_is_understood() {
        for key in KEYS {
            assert!(is_key(key));
            for value in values(key) {
                Query::parse(&format!("{key}:{value}"), &now()).unwrap();
            }
        }
    }
}
