//! `xdis2`: queues of distributed video encodes, the rebuild of xdis (tools/xdis2/plan.md). Phase 1:
//! plan a title, add its files as jobs, and run one job on this host, published through a commit
//! intent.

// A reader that stops early, as in `| head`, causes no panic.
#[macro_use(print, println)]
extern crate x_term;

mod agent;
mod bench;
mod cli;
mod compare;
mod coordinator;
mod doctor;
mod doubts;
mod events;
mod fleet;
mod ledger;
mod legacy;
mod machines;
mod migrate;
mod monitor;
mod names;
#[cfg(test)]
mod pages;
mod piece;
mod queue;
mod readers;
mod redo;
mod report;
mod run;
mod runtime;
mod service;
mod setup;
mod show;
mod space;
mod title;
mod tune;
mod verify;
mod watch;

fn main() {
    // An installed agent can also serve an xs-engine transfer under the same SSH account.
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--server")
    {
        xdis_fleet::serve_xs();
        return;
    }
    if x_term::llm::asked() {
        std::process::exit(x_term::llm::print(include_str!(
            "../../../../../docs/llm/xdis2.md"
        )));
    }
    let code = match cli::main() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("xdis2: {e:#}");
            x_term::exit::PARTIAL
        }
    };
    std::process::exit(code);
}
