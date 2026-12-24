mod busy;
mod client;
pub mod daemon;
pub mod deploy;
pub mod doctor;
pub mod handover;
mod heat;
mod host;
pub mod hosts_file;
pub mod playback;
pub mod publish;
pub mod queue;
pub mod replace;
mod schedule;
pub mod socket;
pub mod space;
pub mod tasks;
pub mod totals;

pub fn serve_xs() {
    xs_engine::main();
}
mod transfer;
