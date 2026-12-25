//! `TOOL --help-llm`: the tool's page from `docs/llm`, built into the tool, so that it describes
//! the version that is installed (backlog-LLM.md, LLM-D2).

use std::io::{self, Write};

use crate::exit;

/// Where the pages are on the web, for the ones that are not in this tool.
const PAGES: &str = "https://raw.githubusercontent.com/s4njee/xcaliburv2/main/docs/llm/";

/// The option, in tools that answer it before they read their command line. There it stands alone.
pub const OPTION: &str = "--help-llm";

/// Whether this program was started with [`OPTION`] and nothing else.
pub fn asked() -> bool {
    std::env::args_os().skip(1).eq([OPTION])
}

/// The page as `--help-llm` prints it: links to other pages lead to the web, and the last line
/// names the index.
pub fn page(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 512);
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("](") {
        out.push_str(before);
        out.push_str("](");
        let target = after.split(')').next().unwrap_or_default();
        if target
            .split('#')
            .next()
            .unwrap_or_default()
            .ends_with(".md")
            && !target.contains("://")
        {
            out.push_str(PAGES);
        }
        rest = after;
    }
    out.push_str(rest);
    out.truncate(out.trim_end().len());
    out.push_str(&format!("\n\nThe other tools: {PAGES}index.md\n"));
    out
}

/// Prints [`page`] and returns the exit code. A reader that stops early (`| head`) is no failure.
pub fn print(text: &str) -> i32 {
    let mut out = io::stdout().lock();
    match out
        .write_all(page(text).as_bytes())
        .and_then(|()| out.flush())
    {
        Err(e) if e.kind() != io::ErrorKind::BrokenPipe => exit::IO_ERR,
        _ => exit::OK,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_lead_to_the_web_and_the_last_line_names_the_index() {
        assert_eq!(
            page("# x\nSee [a](safety.md#b), [c](https://d.e/f.md) and `x[1](2)`.\n\n"),
            format!(
                "# x\nSee [a]({PAGES}safety.md#b), [c](https://d.e/f.md) and `x[1](2)`.\n\n\
                 The other tools: {PAGES}index.md\n"
            )
        );
    }
}
