//! `xdu`: what fills a disk, in the terminal (plan.md E5). It scans a folder in parallel, or reads
//! another machine's scan or an ncdu export, and browses the result by size. The scanner, the
//! treemap and the ncdu format are `xx-du`'s; trash and delete are `xx-ops`'.

mod actions;
mod app;
mod cli;
mod map;
mod remote;
mod status;
mod target;
mod ui;
mod view;

pub use cli::main;
