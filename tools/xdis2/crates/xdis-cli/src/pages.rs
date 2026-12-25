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

/// DOC9.3: every setting is in the reference.
#[test]
fn the_reference_has_every_setting() {
    use xdis_core::keys::keys;
    let page =
        |name: &str| std::fs::read_to_string(root().join("docs/reference").join(name)).expect(name);
    let mut missing = Vec::new();
    // The part of a page under one heading.
    let mut check = |name: &str, heading: &str, keys: Vec<&str>| {
        assert!(!keys.is_empty(), "{name} {heading}");
        let text = page(name);
        let (_, part) = text
            .split_once(&format!("\n{heading}\n"))
            .unwrap_or_else(|| panic!("{name} has no {heading}"));
        let level = heading.split(' ').next().unwrap();
        let part = part.split(&format!("\n{level} ")).next().unwrap();
        for key in keys {
            if !part.contains(&format!("`{key}`")) && !part.contains(&format!("`[{key}]`")) {
                missing.push(format!("{name}, {heading}: {key}"));
            }
        }
    };
    let settings = "xdis2-toml.md";
    check(settings, "## `[fleet]`", keys::<xdis_core::config::Fleet>());
    check(
        settings,
        "## `[queue.NAME]`",
        keys::<xdis_core::QueuePolicy>(),
    );
    check(settings, "### `video`", keys::<xdis_core::Video>());
    check(settings, "### `audio`", keys::<xdis_core::Audio>());
    check(settings, "### `subtitles`", keys::<xdis_core::Subtitles>());
    check(
        settings,
        "## `[profile.NAME]`",
        keys::<xdis_core::Settings>(),
    );
    check(settings, "## `[tools]`", keys::<xdis_core::Tools>());
    check(
        settings,
        "## `[[watch]]`",
        keys::<xdis_core::config::Watch>(),
    );
    check(
        settings,
        "## `[[sensor]]`",
        keys::<xdis_core::config::Sensor>(),
    );
    let [machine, schedule, busy] = xdis_fleet::hosts_file::keys();
    let machine: Vec<_> = machine
        .into_iter()
        .filter(|key| !matches!(*key, "schedule" | "busy" | "xs_rs_path"))
        .collect();
    check("hosts-toml.md", "## `[host.xdis]`", machine);
    check("hosts-toml.md", "## `[[host.xdis.schedule]]`", schedule);
    check("hosts-toml.md", "## `[host.xdis.busy]`", busy);
    let recipe = [
        "name",
        "input",
        "output",
        "profile",
        "output_names",
        "names",
        "tools",
    ];
    check("recipes.md", "## Keys", recipe.to_vec());
    check("recipes.md", "## Keys", keys::<xdis_core::Settings>());
    let fields: Vec<_> = xdis_core::naming::FIELDS
        .iter()
        .map(|field| format!("{{{field}}}"))
        .collect();
    check(
        "recipes.md",
        "## Name patterns",
        fields.iter().map(String::as_str).collect(),
    );
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

/// Every kind of event, and every exit code that the program names.
#[test]
fn the_reference_has_every_event_and_exit_code() {
    let read = |page: &str| std::fs::read_to_string(root().join(page)).unwrap();
    let unknown = serde_json::json!({"kind": "?"});
    let error = serde_json::from_value::<xdis_wire::MonitorChange>(unknown).unwrap_err();
    // "unknown variant `?`, expected one of `queue`, …"
    let error = error.to_string();
    let kinds: Vec<_> = error.split('`').skip(3).step_by(2).collect();
    assert!(kinds.len() > 5, "{error}");
    let events = read("docs/reference/events.md");
    for kind in kinds {
        assert!(events.contains(&format!("| `{kind}` |")), "event {kind}");
        assert!(
            events.contains(&format!("\"kind\":\"{kind}\"")),
            "no record of {kind}"
        );
    }

    let codes = read("../../crates/common/x-term/src/exit.rs");
    let files = read("docs/reference/files.md");
    let mut found = 0;
    for part in ["crates/xdis-cli/src", "crates/xdis-fleet/src"] {
        for file in walkdir(&root().join(part)) {
            let text = std::fs::read_to_string(file).unwrap();
            for rest in text.split("exit::").skip(1) {
                let name: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_uppercase() || *c == '_')
                    .collect();
                let line = format!("pub const {name}: i32 = ");
                let Some((_, value)) = codes.split_once(&line).filter(|_| !name.is_empty()) else {
                    continue;
                };
                let value = value.split(';').next().unwrap();
                assert!(files.contains(&format!("| {value} |")), "exit code {name}");
                found += 1;
            }
        }
    }
    assert!(found > 50);
}

fn walkdir(folder: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(walkdir(&path));
        } else if path.extension().is_some_and(|end| end == "rs") {
            files.push(path);
        }
    }
    files
}

/// The names that recipes.md promises.
#[test]
fn name_patterns_give_the_names_of_the_page() {
    use xdis_core::naming::{SceneName, Template};
    let text = std::fs::read_to_string(root().join("docs/reference/recipes.md")).unwrap();
    let source = "My.Show.S01E04.The.Fourth.1080p.BluRay";
    assert!(text.contains(&format!("With the source `{source}.mkv`")));
    let scene = SceneName::parse(source);
    let values = [
        ("title", scene.title.unwrap()),
        ("season", scene.season.unwrap().to_string()),
        ("episode", scene.episode.unwrap().to_string()),
        ("episode_name", scene.episode_name.unwrap()),
        ("height", "1080".into()),
        ("channels", "5.1".into()),
        ("stem", source.into()),
    ]
    .into();
    let mut found = 0;
    for line in text.lines().filter(|line| line.starts_with("| `{title}.")) {
        let cells: Vec<_> = line.split('`').collect();
        let name = Template::parse(cells[1]).unwrap().fill(&values).unwrap();
        assert_eq!(name, cells[3]);
        found += 1;
    }
    assert_eq!(found, 2);
}

/// The guide of a command, which its part of the reference links to.
const GUIDES: &[(&str, &str)] = &[
    ("xdis2 setup", "[Machines](../guides/machines.md)"),
    ("xdis2 plan", "[Titles and names](../guides/titles.md)"),
    ("xdis2 names", "[Titles and names](../guides/titles.md)"),
    ("xdis2 add", "[Titles and names](../guides/titles.md)"),
    (
        "xdis2 compare",
        "[Quality, size and picture](../guides/quality.md)",
    ),
    (
        "xdis2 watch",
        "[Queues and watch folders](../guides/queues.md)",
    ),
    (
        "xdis2 queue",
        "[Queues and watch folders](../guides/queues.md)",
    ),
    (
        "xdis2 job",
        "[Queues and watch folders](../guides/queues.md)",
    ),
    ("xdis2 job doubts", "[Subtitles](../guides/subtitles.md)"),
    ("xdis2 job correct", "[Subtitles](../guides/subtitles.md)"),
    ("xdis2 monitor", "[The monitor](../guides/monitor.md)"),
    ("xdis2 events", "[Events for scripts](events.md)"),
    (
        "xdis2 runtime",
        "[Install](../install.md#2-install-the-runtime)",
    ),
    (
        "xdis2 fleet",
        "[Use a machine while it encodes](../guides/limits.md)",
    ),
    (
        "xdis2 fleet slots",
        "[Use a machine while it encodes](../guides/limits.md)",
    ),
    (
        "xdis2 fleet set",
        "[Use a machine while it encodes](../guides/limits.md)",
    ),
    (
        "xdis2 fleet pause",
        "[Use a machine while it encodes](../guides/limits.md)",
    ),
    (
        "xdis2 fleet drain",
        "[Use a machine while it encodes](../guides/limits.md)",
    ),
    (
        "xdis2 fleet resume",
        "[Use a machine while it encodes](../guides/limits.md)",
    ),
    (
        "xdis2 fleet tune",
        "[Use a machine while it encodes](../guides/limits.md)",
    ),
    (
        "xdis2 fleet reset",
        "[Use a machine while it encodes](../guides/limits.md)",
    ),
    ("xdis2 fleet reload", "[Machines](../guides/machines.md)"),
    ("xdis2 fleet add", "[Machines](../guides/machines.md)"),
    ("xdis2 fleet upgrade", "[Machines](../guides/machines.md)"),
    ("xdis2 fleet remove", "[Machines](../guides/machines.md)"),
    (
        "xdis2 doctor",
        "[When something is wrong](../troubleshooting.md#doctor-says-failed)",
    ),
    ("xdis2 verify", "[Finished files](../guides/library.md)"),
    ("xdis2 redo", "[Subtitles](../guides/subtitles.md)"),
    ("xdis2 report", "[Finished files](../guides/library.md)"),
    (
        "xdis2 ledger",
        "[The coordinator](../guides/coordinator.md)",
    ),
    (
        "xdis2 coordinator",
        "[The coordinator](../guides/coordinator.md)",
    ),
    (
        "xdis2 service",
        "[The coordinator](../guides/coordinator.md)",
    ),
];

fn escaped(text: &str) -> String {
    text.trim()
        .replace('|', "\\|")
        .replace('<', "&lt;")
        .replace('\n', " ")
}

fn describe(command: &clap::Command, name: &str, page: &mut String) {
    use std::fmt::Write;
    let mut command = command.clone().bin_name(name);
    let about = command.get_long_about().or(command.get_about());
    let about = about.map(ToString::to_string).unwrap_or_default();
    let level = "#".repeat(name.split(' ').count().min(4));
    let _ = writeln!(page, "\n{level} {name}\n");
    // Lines that are set out by hand, such as a list of settings, stay as they are.
    let (mut prose, mut listed) = (String::new(), String::new());
    for line in about.trim().lines() {
        if line.starts_with("  ") || !listed.is_empty() {
            let _ = writeln!(listed, "{line}");
        } else {
            let _ = writeln!(prose, "{}", line.trim_end().replace('<', "&lt;"));
        }
    }
    let _ = writeln!(page, "{}", prose.trim());
    if !listed.is_empty() {
        let _ = writeln!(page, "\n```text\n{}\n```", listed.trim_end());
    }
    if let Some((_, guide)) = GUIDES.iter().find(|(of, _)| *of == name) {
        let _ = writeln!(page, "\nGuide: {guide}");
    }
    let usage = command.render_usage().to_string();
    let usage = usage.trim_start_matches("Usage: ").trim();
    let _ = writeln!(page, "\n```text\n{usage}\n```");
    let args: Vec<_> = command
        .get_arguments()
        .filter(|arg| !arg.is_hide_set() && !matches!(arg.get_id().as_str(), "help" | "version"))
        .filter(|arg| {
            name == "xdis2" || !matches!(arg.get_id().as_str(), "config" | "db" | "socket")
        })
        .collect();
    if !args.is_empty() {
        let _ = writeln!(page, "\n| | |\n|---|---|");
        for arg in args {
            let mut names = Vec::new();
            let values: String = arg
                .get_value_names()
                .filter(|_| arg.get_action().takes_values())
                .map(|names| names.join(" "))
                .unwrap_or_default();
            names.extend(arg.get_short().map(|short| format!("-{short}")));
            names.extend(arg.get_long().map(|long| format!("--{long}")));
            let mut shown = names.join(", ");
            if !values.is_empty() {
                shown = format!("{shown} {values}").trim().to_owned();
            }
            let help = arg.get_long_help().or(arg.get_help());
            let mut help = escaped(&help.map(ToString::to_string).unwrap_or_default());
            let choices: Vec<_> = arg
                .get_possible_values()
                .iter()
                .filter(|_| arg.get_action().takes_values())
                .map(|value| format!("`{}`", value.get_name()))
                .collect();
            if !choices.is_empty() {
                let _ = write!(help, " One of {}.", choices.join(", "));
            }
            let usual: Vec<_> = arg
                .get_default_values()
                .iter()
                .map(|value| value.to_string_lossy())
                .collect();
            if !usual.is_empty() && arg.get_action().takes_values() && !help.contains("[default") {
                let _ = write!(help, " [default: {}]", usual.join(" "));
            }
            let _ = writeln!(
                page,
                "| `{}` | {} |",
                shown.replace('|', "\\|"),
                help.trim()
            );
        }
    }
    for sub in command.get_subcommands() {
        if !sub.is_hide_set() && sub.get_name() != "help" {
            describe(sub, &format!("{name} {}", sub.get_name()), page);
        }
    }
}

/// DOC5.1: `XCAL_BLESS=1` writes the page, as `scripts/gen-docs.sh` does.
#[test]
fn docs_tests_command_reference() {
    let mut page = String::from(
        "<!-- Made from the program by scripts/gen-docs.sh. Do not edit it by hand. -->\n\n\
         # Commands\n\n\
         Every command and option, as `xdis2 help COMMAND` prints them. The options of `xdis2` \
         itself go before the command.\n",
    );
    let mut root_command = Cli::command();
    root_command.build();
    describe(&root_command, "xdis2", &mut page);
    let page = page.replacen("\n# xdis2\n", "\n## xdis2\n", 1);
    let page = page + "\n---\n\n[All pages](../README.md)\n";
    let path = root().join("docs/reference/commands.md");
    if std::env::var_os("XCAL_BLESS").is_some_and(|value| !value.is_empty() && value != "0") {
        std::fs::write(&path, &page).unwrap();
    }
    assert!(
        std::fs::read_to_string(&path).is_ok_and(|now| now == page),
        "docs/reference/commands.md is out of date: run scripts/gen-docs.sh"
    );
}

/// Whether a file of these pages is `text`. `XCAL_BLESS=1` writes it.
pub(crate) fn assert_file(name: &str, text: &str) {
    let path = root().join(name);
    if std::env::var_os("XCAL_BLESS").is_some_and(|value| !value.is_empty() && value != "0") {
        std::fs::write(path, text).unwrap();
    } else {
        assert!(
            std::fs::read_to_string(path).unwrap_or_default() == text,
            "{name} is not what the program shows today; XCAL_BLESS=1 writes it again"
        );
    }
}

/// Whether `page` has `output` in the block after the line `<!-- made by a test: NAME -->`.
/// `XCAL_BLESS=1` writes it.
pub(crate) fn assert_shown(page: &str, name: &str, output: &str) {
    let text = std::fs::read_to_string(root().join(page)).unwrap();
    let mark = format!("<!-- made by a test: {name} -->\n```text\n");
    let (before, rest) = text.split_once(&mark).expect(&mark);
    let (_, after) = rest.split_once("```\n").unwrap();
    assert_file(page, &format!("{before}{mark}{output}```\n{after}"));
}
