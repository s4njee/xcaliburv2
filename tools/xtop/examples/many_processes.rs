//! xtop's screen with a made-up machine of many processes, 5,000 unless given, to measure how
//! long a key takes to show (`scripts/bench.py`).
use xtop::{
    config::{Command, Config},
    model::Snapshot,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let count = std::env::args().nth(1).map_or(Ok(5000), |n| n.parse())?;
    let mut snapshot = Snapshot::fixture();
    let some = snapshot.processes.clone();
    snapshot.processes = (0..count)
        .map(|i: usize| {
            let mut process = some[i % some.len()].clone();
            process.id.pid = 10_000 + i as u32;
            process.id.started += i as u64;
            process.parent = (i > 0).then(|| 10_000 + (i / 4) as u32);
            process.cpu = Some((i * 7919 % 1000) as f64 / 10.0);
            process.command = Some(format!("{} --worker {i}", process.name));
            process
        })
        .collect();
    let Command::Run(config) = Config::parse(std::env::args().skip(2))? else {
        return Err("only options of the screen".into());
    };
    Ok(xtop::run::show(config, Some(snapshot))?)
}
