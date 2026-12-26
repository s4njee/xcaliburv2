//! Argument spellings and arities for the GNU tar 1.35 baseline.
use super::usage;
use anyhow::Result;
use std::sync::OnceLock;

const TABLE: &str = include_str!("../../../docs/xct-options.tsv");
/// xct's own options, beyond GNU tar's, in the same columns (`docs/xct-options.tsv` is GNU's alone).
pub(super) const EXTENSIONS: &str = "progress\tprogress\t-\trequired\tpreview\tCONTRACT-1\tread and write\t\
     xct_progress_json_writes_the_suites_events\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Arity {
    None,
    Required,
    Optional,
}

#[derive(Debug)]
pub(super) struct Spec {
    pub key: &'static str,
    pub short: Option<char>,
    pub arity: Arity,
    pub pending: bool,
    pub owner: &'static str,
    names: &'static str,
}

fn rows() -> &'static [Spec] {
    static ROWS: OnceLock<Vec<Spec>> = OnceLock::new();
    ROWS.get_or_init(|| {
        TABLE
            .lines()
            .skip(1)
            .chain(EXTENSIONS.lines())
            .map(|line| {
                let mut fields = line.split('\t');
                let key = fields.next().expect("option key");
                let names = fields.next().expect("long aliases");
                let short = fields
                    .next()
                    .filter(|code| *code != "-")
                    .and_then(|code| code.chars().next());
                let arity = match fields.next() {
                    Some("none") => Arity::None,
                    Some("required") => Arity::Required,
                    Some("optional") => Arity::Optional,
                    _ => panic!("invalid option arity"),
                };
                let pending = match fields.next() {
                    Some("pending") => true,
                    Some("fixture" | "preview") => false,
                    _ => panic!("invalid compatibility status"),
                };
                let owner = fields.next().expect("owner story");
                Spec {
                    key,
                    short,
                    arity,
                    pending,
                    owner,
                    names,
                }
            })
            .collect()
    })
}

pub(super) fn short(key: char) -> Result<&'static Spec> {
    if let Some(row) = rows().iter().find(|row| row.short == Some(key)) {
        Ok(row)
    } else {
        Err(usage(64, format!("invalid option -- '{key}'")))
    }
}

pub(super) fn long(key: &str) -> Result<&'static Spec> {
    long_for(key, |_| true)
}

pub(super) fn long_for(key: &str, available: impl Fn(&Spec) -> bool) -> Result<&'static Spec> {
    let mut exact = None;
    let mut prefixes = Vec::new();
    for row in rows().iter().filter(|row| available(row)) {
        if row.names == "-" {
            continue;
        }
        for name in row.names.split(',') {
            if name == key {
                exact = Some(row);
                break;
            } else if name.starts_with(key) {
                prefixes.push((row, name));
            }
        }
        if exact.is_some() {
            break;
        }
    }
    if let Some(row) = exact {
        return Ok(row);
    }
    let Some((first, _)) = prefixes.first().copied() else {
        return Err(usage(64, format!("unrecognized option '--{key}'")));
    };
    // Two matching aliases of one option are not ambiguous.
    if prefixes.iter().all(|(row, _)| row.key == first.key) {
        return Ok(first);
    }
    let choices = prefixes
        .into_iter()
        .map(|(_, name)| format!("'--{name}'"))
        .collect::<Vec<_>>()
        .join(", ");
    Err(usage(
        64,
        format!("option '--{key}' is ambiguous; possibilities: {choices}"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    /// The man page and completions (plan.md CONTRACT-2), from this catalog: the options the
    /// parser reads, described by `--help` where it describes them.
    #[test]
    fn man_page_and_completions_follow_the_catalog() {
        let mut described: HashMap<&'static str, &'static str> = HashMap::new();
        for line in super::super::HELP
            .lines()
            .filter(|l| l.starts_with("  -") || l.starts_with("      --"))
        {
            let line = line.trim_start();
            let Some(at) = line.find("  ").or_else(|| line.find(" ")) else {
                continue;
            };
            let (spec, help) = (&line[..at], line[at..].trim());
            for name in spec
                .split([',', ' '])
                .filter_map(|word| word.strip_prefix("--"))
            {
                described.insert(name.split(['=', '[']).next().unwrap(), help);
            }
        }
        let opts: Vec<x_docs::Opt> = rows()
            .iter()
            .map(|row| {
                let mut names = row.names.split(',').filter(|name| *name != "-");
                let long = names.next();
                let aliases: Vec<&'static str> = names.collect();
                x_docs::Opt {
                    short: row.short,
                    long,
                    value: match row.arity {
                        Arity::None => None,
                        _ => Some("VALUE"),
                    },
                    optional: row.arity == Arity::Optional,
                    help: long
                        .and_then(|l| described.get(l).copied())
                        .unwrap_or("As in GNU tar 1.35; see tar(1)."),
                    aliases: Box::leak(aliases.into_boxed_slice()),
                }
            })
            // Not GNU tar's: `xct_main` answers it before the command line is read.
            .chain([x_docs::Opt::flag(
                None,
                "help-llm",
                "Print how to use xct, written for a language model",
            )])
            .collect();
        let cmd = x_docs::command(
            "xct",
            "GNU tar 1.35's command line on xc's engine",
            "xct [OPTION...] [FILE]...",
            &opts,
            Some("FILE"),
        );
        x_docs::check(cmd, include_str!("../../../man/xct.roff"));
    }

    #[test]
    fn unique_catalog_spellings_and_valid_aliases() {
        let mut names = HashSet::new();
        let mut shorts = HashSet::new();
        for row in rows() {
            if row.names != "-" {
                assert_eq!(row.names.split(',').next(), Some(row.key));
                for name in row.names.split(',') {
                    assert!(names.insert(name), "{name}");
                    assert_eq!(long(name).unwrap().key, row.key);
                }
            }
            if let Some(short_name) = row.short {
                assert!(shorts.insert(short_name), "{short_name}");
                assert_eq!(short(short_name).unwrap().key, row.key);
            }
            assert!(
                row.owner.starts_with("XCT-") || row.owner == "CONTRACT-1",
                "{}",
                row.key
            );
        }
        assert_eq!(long("progress").unwrap().arity, Arity::Required);
        assert_eq!(long("cat").unwrap().key, "catenate");
        assert_eq!(long("ac").unwrap().key, "acls");
        assert_eq!(long("restr").unwrap().key, "restrict");
        assert_eq!(short('0').unwrap().arity, Arity::None);
        assert_eq!(short('9').unwrap().key, "@9");
        assert!(
            long("ex").is_err(),
            "must consider all --exclude-* spellings"
        );
    }
}
