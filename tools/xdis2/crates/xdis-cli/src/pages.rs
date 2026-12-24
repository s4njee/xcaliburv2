//! Checks of xdis2's documentation (backlog-docs.md DOC9): its links lead somewhere, and its
//! examples are read by the program's own parsers. Nothing is run.
//!
//! A block that is no example of xdis2's own files or commands has `<!-- not checked: why -->` on
//! the line before it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use clap::{CommandFactory, Parser};

use crate::cli::Cli;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// Every page and its text.
fn pages() -> Vec<(PathBuf, String)> {
    fn walk(folder: &Path, pages: &mut Vec<(PathBuf, String)>) {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(&path, pages);
            } else if path.extension().is_some_and(|end| end == "md") {
                let text = std::fs::read_to_string(&path).unwrap();
                pages.push((path, text));
            }
        }
    }
    let mut pages = Vec::new();
    for entry in std::fs::read_dir(root()).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|end| end == "md") {
            let text = std::fs::read_to_string(&path).unwrap();
            pages.push((path, text));
        }
    }
    walk(&root().join("docs"), &mut pages);
    pages.sort();
    pages
}

/// The pages for readers. The plan and the backlogs show commands that do not exist yet.
fn guides() -> Vec<(PathBuf, String)> {
    let mut pages = pages();
    pages.retain(|(path, _)| {
        let name = path.file_name().unwrap().to_string_lossy();
        name != "plan.md" && !name.starts_with("backlog")
    });
    pages
}

struct Block {
    line: usize,
    language: String,
    text: String,
}

/// The fenced blocks of a page that are to be checked, and its text without any block.
fn parts(text: &str) -> (Vec<Block>, String) {
    let (mut blocks, mut rest) = (Vec::new(), String::new());
    let mut open: Option<(Block, usize, bool)> = None;
    let mut before = "";
    for (number, line) in text.lines().enumerate() {
        let bare = line.trim_start();
        if let Some((block, indent, _)) = &mut open {
            if bare.starts_with("```") {
                let (block, _, checked) = open.take().unwrap();
                if checked {
                    blocks.push(block);
                }
            } else {
                block.text.push_str(line.get(*indent..).unwrap_or(bare));
                block.text.push('\n');
            }
        } else if let Some(language) = bare.strip_prefix("```") {
            let block = Block {
                line: number + 1,
                language: language.trim().to_owned(),
                text: String::new(),
            };
            let checked = !before.contains("<!-- not checked");
            open = Some((block, line.len() - bare.len(), checked));
        } else {
            rest.push_str(line);
            rest.push('\n');
        }
        before = line;
    }
    assert!(open.is_none(), "a block is not closed");
    (blocks, rest)
}

/// GitHub's address of a heading.
fn anchor(heading: &str) -> String {
    let mut shown = String::new();
    let mut rest = heading;
    // A link shows only its text.
    while let Some((before, after)) = rest.split_once("](") {
        shown.push_str(&before.replacen('[', "", 1));
        rest = after.split_once(')').map_or("", |(_, rest)| rest);
    }
    shown.push_str(rest);
    shown
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

fn anchors(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for line in parts(text).1.lines() {
        let level = line.chars().take_while(|c| *c == '#').count();
        if level == 0 || !line[level..].starts_with(' ') {
            continue;
        }
        let first = anchor(&line[level..]);
        let mut name = first.clone();
        for again in 1.. {
            if found.insert(name) {
                break;
            }
            name = format!("{first}-{again}");
        }
    }
    found
}

#[test]
fn links_lead_somewhere() {
    let mut broken = Vec::new();
    for (page, text) in pages() {
        let prose = parts(&text).1;
        let markdown = prose.split("](").skip(1).filter_map(|rest| {
            let link = rest.split_once(')')?.0;
            link.split_whitespace().next()
        });
        let html = ["src=\"", "href=\"", "srcset=\""]
            .into_iter()
            .flat_map(|tag| prose.split(tag).skip(1))
            .filter_map(|rest| Some(rest.split_once('"')?.0));
        for link in markdown.chain(html) {
            if link.contains("://") || link.starts_with("mailto:") {
                continue;
            }
            let (file, heading) = link.split_once('#').unwrap_or((link, ""));
            let target = if file.is_empty() {
                page.clone()
            } else {
                page.parent().unwrap().join(file)
            };
            let missing = !target.exists()
                || !heading.is_empty()
                    && target.extension().is_some_and(|end| end == "md")
                    && !anchors(&std::fs::read_to_string(&target).unwrap()).contains(heading);
            if missing {
                broken.push(format!("{}: {link}", page.display()));
            }
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}

/// Reads an example as the file it is a part of.
fn read_settings(text: &str) -> Result<(), String> {
    let table: toml_edit::DocumentMut = text.parse().map_err(|e| format!("{e}"))?;
    let has = |key: &str| table.contains_key(key);
    if has("input") {
        return xdis_core::Recipe::parse(text, "recipe", Path::new("/"))
            .map(drop)
            .map_err(|e| e.to_string());
    }
    if has("host") {
        // `[host.xdis]` alone stands for a machine's table.
        let whole = if table["host"].is_array_of_tables() {
            text.to_owned()
        } else {
            format!("[[host]]\nname = \"workstation1\"\nssh = \"workstation1\"\n{text}")
        };
        return xdis_fleet::hosts_file::check(&whole).map_err(|e| format!("{e:#}"));
    }
    let settings = ["video", "audio", "subtitles", "track_names", "output_name"];
    let whole = if settings.into_iter().any(has) {
        format!("[profile.example]\n{text}")
    } else {
        text.to_owned()
    };
    let named = other_profiles(&whole);
    xdis_core::Config::parse(&(whole + &named), "xdis2.toml")
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Tables for the profiles that an example names but does not show.
fn other_profiles(text: &str) -> String {
    let named: BTreeSet<_> = text
        .lines()
        .filter_map(|line| line.trim().strip_prefix("profile = \"")?.split('"').next())
        .filter(|name| !text.contains(&format!("[profile.{name}]")))
        .collect();
    named
        .into_iter()
        .map(|name| format!("\n[profile.{name}]\n"))
        .collect()
}

/// A command line's words, as a shell without variables reads them. A comment ends it.
fn words(line: &str) -> Vec<String> {
    let (mut words, mut word, mut quote) = (Vec::new(), None::<String>, None);
    for c in line.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => word.get_or_insert_default().push(c),
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_default();
            }
            (None, '#') if word.is_none() => break,
            (None, '>' | '|') => break,
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (None, c) => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word);
    words
}

#[test]
fn examples_are_read_by_the_program() {
    let mut wrong = Vec::new();
    for (page, text) in guides() {
        for block in parts(&text).0 {
            let at = format!("{}:{}", page.display(), block.line);
            match block.language.as_str() {
                "toml" => {
                    if let Err(error) = read_settings(&block.text) {
                        wrong.push(format!("{at}: {error}"));
                    }
                }
                "bash" | "sh" => {
                    for line in block.text.lines() {
                        let line = line.trim_start();
                        if !line.starts_with("xdis2 ") {
                            continue;
                        }
                        if let Err(error) = Cli::try_parse_from(words(line))
                            && error.use_stderr()
                        {
                            wrong.push(format!("{at}: {line}\n{error}"));
                        }
                    }
                }
                _ => {}
            }
        }
        // In running text a command can be cut short, but its name has to exist.
        for code in parts(&text).1.split('`').skip(1).step_by(2) {
            let mut command = Cli::command();
            let line = words(code);
            if line.first().is_none_or(|word| word != "xdis2") {
                continue;
            }
            for word in &line[1..] {
                if !command.has_subcommands()
                    || !word.starts_with(|c: char| c.is_ascii_lowercase())
                    || word == "help"
                {
                    break;
                }
                match command.find_subcommand(word) {
                    Some(found) => command = found.clone(),
                    None => {
                        wrong.push(format!("{}: `{code}`", page.display()));
                        break;
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// DOC1.3: `fleet set` and `queue set` name every setting that they take.
#[test]
fn help_names_every_setting() {
    let help = |command: &str| {
        let mut root = Cli::command();
        let command = root.find_subcommand_mut(command).unwrap();
        let set = command.find_subcommand_mut("set").unwrap();
        set.render_long_help().to_string()
    };
    let fleet = help("fleet");
    for key in crate::fleet::SETTINGS {
        assert!(fleet.contains(&format!("{key}=")), "{key}: {fleet}");
    }
    let queue = help("queue");
    for key in crate::queue::POLICY_KEYS {
        assert!(queue.contains(&format!("{key}=")), "{key}: {queue}");
    }
}
