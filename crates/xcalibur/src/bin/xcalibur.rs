//! `xcalibur`: the suite's command-line tools in one binary (`docs/portable.md`).

use std::ffi::OsString;
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode};

use xcalibur::{Link, Plan, TOOL_VAR};

fn main() -> ExitCode {
    let mut args = std::env::args_os();
    let argv0 = args.next().unwrap_or_default();
    let args: Vec<OsString> = args.collect();
    let inherited = std::env::var(TOOL_VAR).ok();
    match xcalibur::plan(&argv0, &args, inherited.as_deref()) {
        Plan::Tool(tool) => run(tool),
        Plan::Named(tool, args) => {
            // Run again with the tool's name as argv[0], so that it reads its command line as
            // its own binary would.
            let exe = std::env::current_exe().unwrap_or_else(|_| "/proc/self/exe".into());
            let error = Command::new(exe)
                .arg0(tool)
                .args(args)
                .env(TOOL_VAR, tool)
                .exec();
            eprintln!("xcalibur: run {tool}: {error}");
            ExitCode::from(126)
        }
        Plan::InstallLinks { dir, force } => install(&dir, force),
        Plan::Help => {
            print!("{}", xcalibur::help());
            ExitCode::SUCCESS
        }
        Plan::HelpLlm => {
            let page = include_str!("../../../../docs/llm/xcalibur.md");
            ExitCode::from(x_term::llm::print(page) as u8)
        }
        Plan::Version => {
            println!(
                "xcalibur {} ({})",
                env!("CARGO_PKG_VERSION"),
                xcalibur::TOOLS.join(", ")
            );
            ExitCode::SUCCESS
        }
        Plan::Usage(message) => {
            eprintln!("xcalibur: {message}");
            ExitCode::from(2)
        }
    }
}

fn run(tool: &str) -> ExitCode {
    // SAFETY: nothing else runs yet: no thread has started, so none reads the environment.
    unsafe { std::env::set_var(TOOL_VAR, tool) };
    match tool {
        "xc" => {
            xc_cli::main();
            ExitCode::SUCCESS
        }
        "xct" => xc_cli::xct_main(),
        "xd" => xdis::xd::main(),
        "xdis" => xdis::cli::main(),
        "xs" | "xs-rs" => {
            xs_engine::main();
            ExitCode::SUCCESS
        }
        "xdu" => xdu::main(),
        "xon" => xon::main(),
        "xq" => xq::main(),
        "xsend" | "xrecv" => xsend::main(tool, std::env::args_os()),
        "xsum" => xsum::main(),
        "xt" => xt::multicall_main(),
        "xtop" => xtop::run::main(),
        _ => unreachable!("xcalibur::TOOLS lists {tool}"),
    }
}

fn install(dir: &std::path::Path, force: bool) -> ExitCode {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(e) => {
            eprintln!("xcalibur: where is this binary? {e}");
            return ExitCode::from(1);
        }
    };
    match xcalibur::install_links(dir, &exe, force) {
        Ok(links) => {
            let mut skipped = false;
            for (tool, link) in links {
                match link {
                    Link::Made => println!("{tool}: linked"),
                    Link::Kept => println!("{tool}: already linked"),
                    Link::Replaced => println!("{tool}: replaced"),
                    Link::Skipped(why) => {
                        skipped = true;
                        eprintln!("xcalibur: {tool}: skipped: {why}");
                    }
                }
            }
            if skipped {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(e) => {
            eprintln!("xcalibur: {}: {e}", dir.display());
            ExitCode::from(1)
        }
    }
}
