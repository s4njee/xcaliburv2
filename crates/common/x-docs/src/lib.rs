//! The suite's man pages and shell completions (plan.md CONTRACT-2), generated from the options
//! each tool's parser reads, so that they cannot drift from it.
//!
//! The generated files are checked in at the workspace's root: `man/<tool>.1` (and
//! `man/<tool>-<command>.1` for each subcommand) and `completions/{bash,zsh,fish}/`. Each tool's
//! tests call [`check`], which fails when a file differs from what the tool's options give now;
//! `XCAL_BLESS=1` writes them instead (`scripts/gen-docs.sh` does that for every tool).
//!
//! A clap tool passes its `Cli::command()`. A tool with its own parser describes its options as
//! [`Opt`]s, and tests that its parser accepts each one; [`command`] makes them a clap command for
//! the renderers.

use std::path::{Path, PathBuf};

use clap::{Arg, ArgAction, Command};
use clap_complete::Shell;

/// One option of a tool with its own parser.
#[derive(Clone, Copy, Debug)]
pub struct Opt {
    pub short: Option<char>,
    pub long: Option<&'static str>,
    /// The value's name (`N`, `PATH`), when the option takes one.
    pub value: Option<&'static str>,
    /// The value may be left out (`--checkpoint[=N]`).
    pub optional: bool,
    pub help: &'static str,
    /// Other long names for it.
    pub aliases: &'static [&'static str],
}

impl Opt {
    /// A flag: `--long` (and `-s`), no value.
    pub const fn flag(short: Option<char>, long: &'static str, help: &'static str) -> Opt {
        Opt {
            short,
            long: Some(long),
            value: None,
            optional: false,
            help,
            aliases: &[],
        }
    }

    /// An option with a value: `--long=VALUE`.
    pub const fn value(
        short: Option<char>,
        long: &'static str,
        value: &'static str,
        help: &'static str,
    ) -> Opt {
        Opt {
            short,
            long: Some(long),
            value: Some(value),
            optional: false,
            help,
            aliases: &[],
        }
    }

    /// The spellings a parser test should accept: `--long` and `-s`, each with a value if it
    /// takes one.
    pub fn spellings(&self, sample: &'static str) -> Vec<Vec<String>> {
        let with = |name: String| match (self.value, self.optional) {
            (Some(_), false) if name.starts_with("--") => vec![format!("{name}={sample}")],
            (Some(_), false) => vec![name, sample.to_owned()],
            _ => vec![name],
        };
        self.long
            .map(|l| with(format!("--{l}")))
            .into_iter()
            .chain(self.short.map(|s| with(format!("-{s}"))))
            .collect()
    }
}

/// A clap command for a tool with its own parser: its `name`, what it is (`about`), its usage
/// line, and its options; `operands` names the arguments after them (`SRC... DEST`), if any.
pub fn command(
    name: &'static str,
    about: &'static str,
    usage: &'static str,
    opts: &[Opt],
    operands: Option<&'static str>,
) -> Command {
    let mut cmd = Command::new(name)
        .about(about)
        .override_usage(usage)
        .disable_help_flag(true)
        .disable_version_flag(true);
    for (i, opt) in opts.iter().enumerate() {
        let mut arg = Arg::new(format!("opt{i}")).help(opt.help);
        if let Some(long) = opt.long {
            arg = arg.long(long);
        }
        if let Some(short) = opt.short {
            arg = arg.short(short);
        }
        arg = arg.visible_aliases(opt.aliases.iter().copied());
        arg = match opt.value {
            Some(value) if opt.optional => arg
                .value_name(value)
                .num_args(0..=1)
                .require_equals(true)
                .action(ArgAction::Append),
            Some(value) => arg.value_name(value).action(ArgAction::Append),
            None => arg.action(ArgAction::SetTrue),
        };
        cmd = cmd.arg(arg);
    }
    if let Some(operands) = operands {
        cmd = cmd.arg(
            Arg::new("operands")
                .value_name(operands)
                .num_args(0..)
                .value_hint(clap::ValueHint::AnyPath)
                .action(ArgAction::Append),
        );
    }
    cmd
}

/// The man pages and completions for `cmd`, as paths under the workspace's root and their
/// contents. `extra` is roff for the main page after its options: the tool's own sections
/// (`.SH ENVIRONMENT`, `.SH EXIT STATUS`, `.SH EXAMPLES`…).
pub fn files(cmd: Command, extra: &str) -> Vec<(PathBuf, Vec<u8>)> {
    let mut cmd = cmd;
    cmd.build();
    let name = cmd.get_name().to_owned();
    let mut out = vec![(
        PathBuf::from(format!("man/{name}.1")),
        page(&cmd, &name, extra),
    )];
    for sub in cmd
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
    {
        let full = format!("{name}-{}", sub.get_name());
        let see_also = format!(".SH \"SEE ALSO\"\n.BR {name} (1)\n");
        out.push((
            PathBuf::from(format!("man/{full}.1")),
            page(&sub.clone().name(full.clone()), &full, &see_also),
        ));
    }
    for (shell, path) in [
        (Shell::Bash, format!("completions/bash/{name}")),
        (Shell::Zsh, format!("completions/zsh/_{name}")),
        (Shell::Fish, format!("completions/fish/{name}.fish")),
    ] {
        let mut buf = Vec::new();
        clap_complete::generate(shell, &mut cmd, name.clone(), &mut buf);
        out.push((PathBuf::from(path), buf));
    }
    out
}

/// One man page: title, name, synopsis, description, options and subcommands from clap, then
/// `extra`. A `.SH DESCRIPTION` in `extra` takes the place of clap's. No version or date, so that
/// a page changes only when the tool's options or sections do.
fn page(cmd: &Command, name: &str, extra: &str) -> Vec<u8> {
    let (description, extra) = split_description(extra);
    let man = clap_mangen::Man::new(cmd.clone())
        .title(name.to_uppercase())
        .section("1")
        .date("")
        .source("xcalibur")
        .manual("User Commands");
    let mut out = Vec::new();
    let _ = man.render_title(&mut out);
    let _ = man.render_name_section(&mut out);
    let _ = man.render_synopsis_section(&mut out);
    match description {
        Some(description) => out.extend_from_slice(description.as_bytes()),
        None => {
            let _ = man.render_description_section(&mut out);
        }
    }
    if cmd.get_arguments().any(|arg| !arg.is_hide_set()) {
        let _ = man.render_options_section(&mut out);
    }
    if cmd.get_subcommands().any(|sub| !sub.is_hide_set()) {
        let _ = man.render_subcommands_section(&mut out);
    }
    if !extra.is_empty() {
        out.extend_from_slice(extra.as_bytes());
        if !extra.ends_with('\n') {
            out.push(b'\n');
        }
    }
    ascii(&String::from_utf8_lossy(&out))
}

/// `text` with each character beyond ASCII as groff's `\[uXXXX]`, so that `groff -Tutf8` reads
/// the page without `preconv`.
fn ascii(text: &str) -> Vec<u8> {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            out.push_str(&format!("\\[u{:04X}]", u32::from(c)));
        }
    }
    out.into_bytes()
}

/// `extra`'s `.SH DESCRIPTION` section, and the rest.
fn split_description(extra: &str) -> (Option<String>, String) {
    let Some(start) = extra.find(".SH DESCRIPTION\n") else {
        return (None, extra.to_owned());
    };
    let body = start + ".SH DESCRIPTION\n".len();
    let end = extra[body..]
        .find("\n.SH ")
        .map_or(extra.len(), |at| body + at + 1);
    let rest = format!("{}{}", &extra[..start], &extra[end..]);
    (Some(extra[start..end].to_owned()), rest)
}

/// The workspace's root, where `man/` and `completions/` are.
pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .expect("the workspace's root")
}

/// Checks the checked-in man pages and completions for `cmd` against what it gives now; with
/// `XCAL_BLESS=1`, writes them.
pub fn check(cmd: Command, extra: &str) {
    check_with(cmd, extra, |_, script| script);
}

/// [`check`], with each completion script passed through `amend` (the shell's name, then the
/// script), for what a tool completes beyond its options.
pub fn check_with(cmd: Command, extra: &str, amend: impl Fn(&str, String) -> String) {
    let root = root();
    let bless = std::env::var_os("XCAL_BLESS").is_some_and(|v| !v.is_empty() && v != "0");
    let mut stale = Vec::new();
    for (path, mut content) in files(cmd, extra) {
        if let Ok(rest) = path.strip_prefix("completions") {
            let shell = rest
                .iter()
                .next()
                .and_then(|shell| shell.to_str())
                .expect("a shell");
            let script = String::from_utf8(content).expect("a script is text");
            content = amend(shell, script).into_bytes();
        }
        let full = root.join(&path);
        if std::fs::read(&full).ok().as_deref() == Some(&content[..]) {
            continue;
        }
        if bless {
            std::fs::create_dir_all(full.parent().expect("a folder")).expect("make the folder");
            std::fs::write(&full, &content).expect("write the file");
        } else {
            stale.push(path.display().to_string());
        }
    }
    assert!(
        stale.is_empty(),
        "these differ from what the options give now: {}\nrun scripts/gen-docs.sh (or this test with XCAL_BLESS=1) and commit them",
        stale.join(", ")
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPTS: &[Opt] = &[
        Opt::flag(Some('a'), "archive", "archive mode"),
        Opt::value(Some('j'), "jobs", "N", "worker threads"),
        Opt {
            short: None,
            long: Some("checkpoint"),
            value: Some("N"),
            optional: true,
            help: "a checkpoint every N records",
            aliases: &[],
        },
    ];

    #[test]
    fn a_table_makes_a_page_and_three_completions() {
        let files = files(
            command(
                "demo",
                "a demo",
                "demo [OPTIONS] SRC... DEST",
                OPTS,
                Some("SRC... DEST"),
            ),
            ".SH EXAMPLES\ndemo -a a b\n",
        );
        let names: Vec<String> = files.iter().map(|(p, _)| p.display().to_string()).collect();
        assert_eq!(
            names,
            [
                "man/demo.1",
                "completions/bash/demo",
                "completions/zsh/_demo",
                "completions/fish/demo.fish"
            ]
        );
        let man = String::from_utf8(files[0].1.clone()).unwrap();
        assert!(
            man.starts_with(".ie \\n(.g .ds Aq \\(aq\n") || man.contains(".TH DEMO 1"),
            "{man}"
        );
        assert!(
            man.contains("\\-\\-jobs") && man.contains("worker threads"),
            "{man}"
        );
        assert!(man.contains("\\-\\-checkpoint"), "{man}");
        assert!(man.ends_with(".SH EXAMPLES\ndemo -a a b\n"), "{man}");
        assert!(!man.contains("0.1.0"), "no version in the page");
        assert!(
            man.contains("[\\fB\\-a\\fR|\\fB\\-\\-archive\\fR]")
                && !man.contains("archive\\fR]..."),
            "a flag, once: {man}"
        );
        assert_eq!(ascii("a — b"), b"a \\[u2014] b");
        let fish = String::from_utf8(files[3].1.clone()).unwrap();
        assert!(fish.contains("-l jobs"), "{fish}");
    }

    #[test]
    fn a_description_of_the_tools_own_goes_before_the_options() {
        let extra = ".SH DESCRIPTION\nIt demonstrates.\n.SH EXAMPLES\ndemo -a\n";
        let files = files(command("demo", "a demo", "demo", OPTS, None), extra);
        let man = String::from_utf8(files[0].1.clone()).unwrap();
        let (description, options, examples) = (
            man.find("It demonstrates").unwrap(),
            man.find(".SH OPTIONS").unwrap(),
            man.find(".SH EXAMPLES").unwrap(),
        );
        assert!(description < options && options < examples, "{man}");
        assert_eq!(man.matches(".SH DESCRIPTION").count(), 1, "{man}");
    }

    #[test]
    fn spellings_carry_a_value_where_one_is_needed() {
        assert_eq!(
            OPTS[0].spellings("x"),
            [vec!["--archive".to_owned()], vec!["-a".to_owned()]]
        );
        assert_eq!(
            OPTS[1].spellings("4"),
            [
                vec!["--jobs=4".to_owned()],
                vec!["-j".to_owned(), "4".to_owned()]
            ]
        );
        assert_eq!(OPTS[2].spellings("4"), [vec!["--checkpoint".to_owned()]]);
    }
}
