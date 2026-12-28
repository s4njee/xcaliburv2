//! The `xcalibur` multicall binary (plan.md CONTRACT-3, `docs/portable.md`): the suite's
//! command-line tools in one file, which runs the tool its name says.
//!
//! This library is the part that needs none of the tools: which tool a command line asks for
//! ([`plan`]), and the links that give the binary the tools' names ([`install_links`]). The
//! binary, `src/bin/xcalibur.rs`, is built with the `multicall` feature.

use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

/// The tools in the binary, by the names they are run as. GUI apps are never in it. `xs-rs` is
/// `xs` under its name before MONO-7, which older clients and xdis still run on a remote host.
pub const TOOLS: &[&str] = &[
    "xc", "xct", "xd", "xdis", "xdu", "xon", "xq", "xrecv", "xs", "xs-rs", "xsend", "xsum", "xt",
    "xtop",
];

/// Set to the tool being run, and inherited by what it starts: a program that runs this binary
/// again under its own name (`xs`'s local peer, `xdis`'s local worker) gets the same tool.
pub const TOOL_VAR: &str = "XCALIBUR_TOOL";

/// What a command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Run this tool with the command line as it is.
    Tool(&'static str),
    /// `xcalibur TOOL ARGS…`: run the tool with `ARGS` (as if it were called `TOOL`).
    Named(&'static str, Vec<OsString>),
    /// `xcalibur --install-links DIR [--force]`.
    InstallLinks { dir: PathBuf, force: bool },
    /// `xcalibur`, `--help` or `--list`.
    Help,
    /// `--help-llm`: how to use it, written for a language model.
    HelpLlm,
    /// `--version`.
    Version,
    /// A mistake, with what to say.
    Usage(String),
}

/// The tool `name` is, if it is one: `xc`, or a copy named `xdis-0.1.0-1a2b3c` (how xdis deploys
/// itself to its workers).
pub fn tool_for(name: &str) -> Option<&'static str> {
    TOOLS.iter().copied().find(|tool| {
        name == *tool
            || name
                .strip_prefix(tool)
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
    })
}

/// What to run, from the program's name (`argv[0]`), its arguments and [`TOOL_VAR`].
pub fn plan(argv0: &OsStr, args: &[OsString], inherited: Option<&str>) -> Plan {
    let name = Path::new(argv0)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(tool) = tool_for(&name) {
        return Plan::Tool(tool);
    }
    let first = args.first().map(|a| a.to_string_lossy().into_owned());
    match first.as_deref() {
        None | Some("-h" | "--help" | "--list") => return Plan::Help,
        Some("--help-llm") => return Plan::HelpLlm,
        Some("-V" | "--version") => return Plan::Version,
        Some("--install-links") => {
            let mut dir = None;
            let mut force = false;
            for arg in &args[1..] {
                match arg.to_str() {
                    Some("--force") => force = true,
                    _ if dir.is_none() => dir = Some(PathBuf::from(arg)),
                    _ => {
                        return Plan::Usage(format!(
                            "--install-links: unexpected {}",
                            arg.to_string_lossy()
                        ));
                    }
                }
            }
            return match dir {
                Some(dir) => Plan::InstallLinks { dir, force },
                None => Plan::Usage(
                    "--install-links needs a folder: xcalibur --install-links ~/.local/bin".into(),
                ),
            };
        }
        Some(word) => {
            if let Some(tool) = TOOLS.iter().copied().find(|tool| *tool == word) {
                return Plan::Named(tool, args[1..].to_vec());
            }
        }
    }
    // This binary run again under its own name by a tool, for that tool.
    if let Some(tool) = inherited.and_then(tool_for) {
        return Plan::Tool(tool);
    }
    Plan::Usage(format!(
        "{} is not one of the tools ({}); run `xcalibur --help`",
        first.unwrap_or_default(),
        TOOLS.join(", ")
    ))
}

/// What one link became.
#[derive(Debug, PartialEq, Eq)]
pub enum Link {
    Made,
    /// It was already a link to this binary.
    Kept,
    /// Something else had the name: replaced with `force`, else left alone.
    Replaced,
    Skipped(String),
}

/// Makes `dir/TOOL` a symbolic link to `exe` for each tool. A name that is already a link to
/// `exe` is kept; one that is something else is replaced only with `force`, and never when it is
/// a folder.
pub fn install_links(dir: &Path, exe: &Path, force: bool) -> io::Result<Vec<(&'static str, Link)>> {
    std::fs::create_dir_all(dir)?;
    let mut out = Vec::new();
    for tool in TOOLS {
        let link = dir.join(tool);
        let result = match std::fs::symlink_metadata(&link) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                std::os::unix::fs::symlink(exe, &link)?;
                Link::Made
            }
            Err(e) => return Err(e),
            Ok(meta) if meta.file_type().is_symlink() && std::fs::read_link(&link)? == exe => {
                Link::Kept
            }
            Ok(meta) if meta.is_dir() => Link::Skipped(format!("{} is a folder", link.display())),
            Ok(_) if !force => {
                Link::Skipped(format!("{} exists (--force replaces it)", link.display()))
            }
            Ok(_) => {
                // Make the new link beside it, then rename it over: never a moment without one.
                let tmp = dir.join(format!(".{tool}.xcalibur-link"));
                let _ = std::fs::remove_file(&tmp);
                std::os::unix::fs::symlink(exe, &tmp)?;
                std::fs::rename(&tmp, &link)?;
                Link::Replaced
            }
        };
        out.push((*tool, result));
    }
    Ok(out)
}

/// `xcalibur --help`.
pub fn help() -> String {
    format!(
        "xcalibur {}: the xcalibur suite's command-line tools in one binary (docs/portable.md)

Usage: TOOL [ARGS...]               run as a link named after the tool (xc, xs...)
       xcalibur TOOL [ARGS...]      run a tool without a link
       xcalibur --install-links DIR [--force]
                                    make DIR/TOOL links to this binary for every tool
       xcalibur --version | --help | --help-llm

Tools: {}
",
        env!("CARGO_PKG_VERSION"),
        TOOLS.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn the_name_picks_the_tool() {
        assert_eq!(
            plan(
                OsStr::new("/usr/local/bin/xc"),
                &os(&["create", "a.tar", "b"]),
                None
            ),
            Plan::Tool("xc")
        );
        assert_eq!(
            plan(OsStr::new("xs"), &os(&["--server"]), None),
            Plan::Tool("xs")
        );
        assert_eq!(
            plan(OsStr::new("xs-rs"), &os(&["--server"]), None),
            Plan::Tool("xs-rs")
        );
        assert_eq!(plan(OsStr::new("xd"), &[], None), Plan::Tool("xd"));
        // xdis's deployed worker copy.
        assert_eq!(
            plan(
                OsStr::new("/scratch/bin/xdis-0.1.0-1a2b3c4d5e6f"),
                &os(&["worker"]),
                None
            ),
            Plan::Tool("xdis")
        );
        // xct is not an xc copy, nor xdis an xd one.
        assert_eq!(tool_for("xct"), Some("xct"));
        assert_eq!(tool_for("xdis"), Some("xdis"));
        assert_eq!(tool_for("xc-cli"), None);
        assert_eq!(tool_for("xcalibur"), None);
    }

    #[test]
    fn under_its_own_name_the_first_word_picks_the_tool() {
        assert_eq!(
            plan(OsStr::new("xcalibur"), &os(&["xc", "list", "a.tar"]), None),
            Plan::Named("xc", os(&["list", "a.tar"]))
        );
        assert_eq!(plan(OsStr::new("./xcalibur-x86_64"), &[], None), Plan::Help);
        assert_eq!(
            plan(OsStr::new("xcalibur"), &os(&["--version"]), None),
            Plan::Version
        );
        assert_eq!(
            plan(
                OsStr::new("xcalibur"),
                &os(&["--install-links", "/opt/bin", "--force"]),
                None
            ),
            Plan::InstallLinks {
                dir: "/opt/bin".into(),
                force: true
            }
        );
        assert!(matches!(
            plan(OsStr::new("xcalibur"), &os(&["--install-links"]), None),
            Plan::Usage(_)
        ));
        assert!(matches!(
            plan(OsStr::new("xcalibur"), &os(&["xxplorer"]), None),
            Plan::Usage(_)
        ));
    }

    #[test]
    fn a_tool_running_this_binary_again_gets_itself() {
        // xs's local peer: `current_exe --server …`, where current_exe is xcalibur.
        assert_eq!(
            plan(
                OsStr::new("/opt/xcalibur"),
                &os(&["--server", "--local-peer"]),
                Some("xs")
            ),
            Plan::Tool("xs")
        );
        // A tool name first still wins.
        assert_eq!(
            plan(
                OsStr::new("xcalibur"),
                &os(&["xc", "--version"]),
                Some("xdis")
            ),
            Plan::Named("xc", os(&["--version"]))
        );
        assert!(matches!(
            plan(OsStr::new("xcalibur"), &os(&["--server"]), Some("nonsense")),
            Plan::Usage(_)
        ));
    }

    #[test]
    fn links_are_made_kept_and_replaced_only_with_force() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("xcalibur");
        std::fs::write(&exe, b"").unwrap();
        let bin = dir.path().join("bin");
        let made = install_links(&bin, &exe, false).unwrap();
        assert!(made.iter().all(|(_, link)| *link == Link::Made), "{made:?}");
        assert_eq!(std::fs::read_link(bin.join("xs")).unwrap(), exe);
        assert_eq!(std::fs::read_link(bin.join("xs-rs")).unwrap(), exe);

        std::fs::remove_file(bin.join("xc")).unwrap();
        std::fs::write(bin.join("xc"), b"an older xc").unwrap();
        std::fs::create_dir(bin.join("xtop.d")).unwrap();
        let again = install_links(&bin, &exe, false).unwrap();
        assert!(matches!(
            again.iter().find(|(t, _)| *t == "xc").unwrap().1,
            Link::Skipped(_)
        ));
        assert!(
            again
                .iter()
                .filter(|(t, _)| *t != "xc")
                .all(|(_, link)| *link == Link::Kept),
            "{again:?}"
        );
        assert_eq!(std::fs::read(bin.join("xc")).unwrap(), b"an older xc");

        let forced = install_links(&bin, &exe, true).unwrap();
        assert_eq!(
            forced.iter().find(|(t, _)| *t == "xc").unwrap().1,
            Link::Replaced
        );
        assert_eq!(std::fs::read_link(bin.join("xc")).unwrap(), exe);
        assert!(!bin.join(".xc.xcalibur-link").exists());
    }
}
