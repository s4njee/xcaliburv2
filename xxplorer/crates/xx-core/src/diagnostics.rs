//! The diagnostics report (S41): what a bug report needs, saved as a text file that the user can
//! read before giving it to anyone. It says what the app runs on, the settings and the recent
//! warnings, but not where the user keeps things: folders, servers, patterns and account names
//! are left out.

use std::fmt::Write;
use std::path::Path;

use toml_edit::{DocumentMut, Item, Value};

/// The most warnings a report has, the newest ones.
const WARNINGS: usize = 200;
/// Settings that name folders, files or programs of the user's.
const PRIVATE: &[(&str, &str)] = &[
    ("general", "startup"),
    ("search", "exclude"),
    ("files", "hide_patterns"),
    ("diskusage", "exclude"),
    ("downloads", "folder"),
    ("menu", "servicemenus_disabled"),
];
const LEFT_OUT: &str = "(left out)";

/// `about` is a line for each thing to say about the app, `config` the text of config.toml, and
/// `log` that of the log files, oldest first.
pub fn report(about: &[(&str, String)], config: &str, log: &str, home: &Path) -> String {
    let mut out = String::from("xxplorer diagnostics report\n\n");
    for (name, value) in about {
        let _ = writeln!(out, "{name}: {value}");
    }
    let _ = write!(
        out,
        "\nSettings changed in config.toml\n\n{}",
        settings(config)
    );
    let warnings: Vec<&str> = (log.lines())
        .filter(|line| {
            [" WARN ", " ERROR "]
                .iter()
                .any(|level| line.contains(level))
        })
        .collect();
    let from = warnings.len().saturating_sub(WARNINGS);
    out.push_str("\nRecent warnings, without paths, addresses and what follows them\n\n");
    if warnings.is_empty() {
        out.push_str("none\n");
    }
    let home = home.to_string_lossy();
    for line in &warnings[from..] {
        out.push_str(without_places(line, &home).trim_end());
        out.push('\n');
    }
    out
}

/// The settings as `table.key = value`. Only values that are one of the app's own words, or a
/// number or a switch, are shown.
fn settings(config: &str) -> String {
    let Ok(doc) = config.parse::<DocumentMut>() else {
        return "config.toml can't be read as TOML\n".into();
    };
    let mut out = String::new();
    for (table, item) in doc.iter() {
        let Some(keys) = item.as_table_like() else {
            continue;
        };
        let mut others = 0;
        for (key, item) in keys.iter() {
            let known = crate::config::SECTION_KEYS
                .iter()
                .any(|(_, keys)| keys.contains(&(table, key)));
            if known {
                let value = shown(item).filter(|_| !PRIVATE.contains(&(table, key)));
                let value = value.unwrap_or_else(|| LEFT_OUT.into());
                let _ = writeln!(out, "{table}.{key} = {value}");
            } else {
                others += 1;
            }
        }
        if others > 0 && keys_are_ours(table) {
            let _ = writeln!(out, "{table}: {others} more");
        }
    }
    if out.is_empty() {
        out.push_str("none\n");
    }
    out
}

fn keys_are_ours(table: &str) -> bool {
    (crate::config::SECTION_KEYS.iter())
        .any(|(_, keys)| keys.iter().any(|(ours, _)| *ours == table))
}

fn shown(item: &Item) -> Option<String> {
    fn value(value: &Value) -> Option<String> {
        match value {
            Value::Boolean(on) => Some(on.value().to_string()),
            Value::Integer(number) => Some(number.value().to_string()),
            Value::Float(number) => Some(number.value().to_string()),
            Value::String(word) => {
                let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_#".contains(&b);
                let word = word.value();
                (word.len() <= 32 && word.bytes().all(plain)).then(|| format!("{word:?}"))
            }
            Value::Array(values) => {
                let values: Option<Vec<String>> = values.iter().map(self::shown_value).collect();
                Some(format!("[{}]", values?.join(", ")))
            }
            _ => None,
        }
    }
    item.as_value().and_then(value)
}

fn shown_value(value: &Value) -> Option<String> {
    shown(&Item::Value(value.clone()))
}

/// `line` with its paths cut to `~` or their first folder, and addresses to their scheme. Where
/// an unquoted path ends cannot be known (names may have spaces and colons), so all of the line
/// goes with it but for what follows the last colon, which is where errors say what went wrong.
fn without_places(line: &str, home: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some((at, label)) = place(rest, home) {
        out.push_str(&rest[..at]);
        out.push_str(&label);
        let quote = rest[..at].chars().next_back();
        let after = &rest[at..];
        let end = match quote {
            Some('"') => {
                let mut escaped = false;
                after.find(|c| {
                    let end = c == '"' && !escaped;
                    escaped = c == '\\' && !escaped;
                    end
                })
            }
            Some('“') => after.rfind('”'),
            Some(quote @ ('\'' | '`')) => after.rfind(quote),
            _ => None,
        };
        match end.or_else(|| after.rfind(": ")) {
            Some(end) => rest = &after[end..],
            None => return out,
        }
    }
    out + rest
}

/// Where the first path or address of `text` starts, and what to say instead of it.
fn place(text: &str, home: &str) -> Option<(usize, String)> {
    let starts = |at: usize| {
        (text[..at].chars().next_back())
            .is_none_or(|before| before.is_whitespace() || "\"“'`(=[{<,:".contains(before))
    };
    let mut found: Option<(usize, String)> = None;
    let mut add = |at: usize, label: String| {
        if found.as_ref().is_none_or(|(have, _)| at < *have) {
            found = Some((at, label));
        }
    };
    if let Some(at) = text.find("://") {
        let scheme = text[..at]
            .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '+')
            .map_or(0, |before| {
                before + text[before..].chars().next().map_or(1, char::len_utf8)
            });
        add(scheme, format!("{}://…", &text[scheme..at]));
    }
    // An account on a server, or a mail address.
    if let Some(at) = text.find('@') {
        let start = text[..at]
            .rfind(|c: char| c.is_whitespace() || "\"“'`(=[{<,".contains(c))
            .map_or(0, |before| {
                before + text[before..].chars().next().map_or(1, char::len_utf8)
            });
        add(start, "…@…".into());
    }
    let paths = text.match_indices('/').find_map(|(at, _)| {
        let path = &text[at..];
        let named = path[1..].starts_with(|c: char| !c.is_whitespace() && c != '/');
        if !starts(at) || !named {
            return None;
        }
        let below = (!home.is_empty())
            .then(|| path.strip_prefix(home))
            .flatten();
        if below.is_some_and(|below| !below.starts_with(|c: char| c.is_alphanumeric())) {
            return Some((at, "~".into()));
        }
        // A folder of `/` is the system's; what follows it can be the user's.
        let top = path[1..]
            .find(|c: char| !c.is_ascii_alphanumeric())
            .map_or(path, |end| &path[..end + 1]);
        Some((at, format!("{top}/…")))
    });
    if let Some((at, label)) = paths {
        add(at, label);
    }
    if let Some((at, _)) = text.match_indices("~/").find(|(at, _)| starts(*at)) {
        add(at, "~".into());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = "/home/ana";

    #[test]
    fn a_report_has_no_places_of_the_users() {
        let config = r##"
            # my secret comment
            [appearance]
            theme = "dark"
            accent = "#e5484d"
            [general]
            startup = "/home/ana/Secret"
            tab_bar = "always"
            [toolbar]
            buttons = ["search", "view"]
            [search]
            exclude = ["secret"]
            [files]
            show_hidden = true
            secret_key = "secret"
            [secret]
            a = 1
        "##;
        let log = "\
2026-12-23T10:00:00Z  INFO xx_ui: opened /home/ana/secret
2026-12-23T10:00:01Z  WARN xx_ui::shell: can't read /home/ana/My secret: No such file (os error 2)
2026-12-23T10:00:02Z ERROR xx_ops: moving \"/home/ana/a \\\"secret\" to \"/media/ana/secret\" failed
2026-12-23T10:00:03Z  WARN xx_ui: sftp://ana@secret.example/x: refused
2026-12-23T10:00:04Z  WARN xx_ui: path=/srv/secret/a b
2026-12-23T10:00:05Z  WARN xx_ui: “~/secret” is gone
2026-12-23T10:00:06Z  WARN xx_ui: signing in ana@secret: denied
2026-12-23T10:00:07Z  WARN xx_ui: 3 / 4 threads and/or none
";
        let about = [("Version", "1.0 (abc)".to_owned())];
        let report = report(&about, config, log, Path::new(HOME));
        for private in ["secret", "Secret", "ana", "INFO"] {
            assert!(!report.contains(private), "{private}: {report}");
        }
        for kept in [
            "Version: 1.0 (abc)\n",
            "appearance.theme = \"dark\"\n",
            "appearance.accent = \"#e5484d\"\n",
            "general.startup = (left out)\n",
            "toolbar.buttons = [\"search\", \"view\"]\n",
            "search.exclude = (left out)\n",
            "files.show_hidden = true\n",
            "files: 1 more\n",
            "can't read ~: No such file (os error 2)\n",
            "moving \"~\" to \"/media/…\" failed\n",
            "sftp://…: refused\n",
            "path=/srv/…\n",
            "“~” is gone\n",
            "signing in …@…: denied\n",
            "3 / 4 threads and/or none\n",
        ] {
            assert!(report.contains(kept), "{kept}: {report}");
        }
    }

    #[test]
    fn a_new_install_has_little_to_report() {
        let empty = report(&[], "", "", Path::new(HOME));
        assert_eq!(empty.matches("none\n").count(), 2, "{empty}");
        let broken = report(&[], "[a", "", Path::new(HOME));
        assert!(broken.contains("can't be read"));
        let log = " WARN x\n".repeat(WARNINGS + 9);
        let many = report(&[], "", &log, Path::new(HOME));
        assert_eq!(many.matches(" WARN x").count(), WARNINGS);
    }
}
