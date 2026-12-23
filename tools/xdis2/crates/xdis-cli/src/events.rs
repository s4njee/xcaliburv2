//! Follow the coordinator's event stream, optionally resuming from an earlier sequence.

use std::io::{self, Write};

use anyhow::{Result, bail};
use xdis_wire::{FleetReply, MonitorChange, MonitorRecord};

use crate::{cli::Env, fleet};

#[derive(Debug, clap::Args)]
pub(crate) struct Args {
    /// Write one JSON object per event, starting with a snapshot
    #[arg(long)]
    pub json: bool,
    /// Replay retained events after this sequence
    #[arg(long, value_name = "SEQ")]
    pub since: Option<i64>,
}

pub(crate) fn run(env: &Env, args: Args) -> Result<i32> {
    let (first, mut input) = fleet::subscribe(&env.socket(), args.since)?;
    let mut output = io::stdout().lock();
    let mut reply = Some(first);
    while let Some(event) = reply {
        let result = match event {
            FleetReply::StreamSnapshot { snapshot } => report(
                &MonitorRecord::Snapshot { snapshot },
                &mut output,
                args.json,
            ),
            FleetReply::StreamUpdates { updates } => updates.into_iter().try_for_each(|update| {
                report(
                    &MonitorRecord::Update {
                        update: Box::new(update),
                    },
                    &mut output,
                    args.json,
                )
            }),
            FleetReply::Error { message, .. } => bail!("{message}"),
            _ => bail!("unexpected reply during event subscription"),
        };
        if result
            .as_ref()
            .is_err_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
        {
            break;
        }
        result?;
        reply = xdis_wire::read(&mut input)?;
    }
    Ok(x_term::exit::OK)
}

fn report(record: &MonitorRecord, output: &mut impl Write, json: bool) -> io::Result<()> {
    if json {
        return xdis_wire::write(output, record);
    }
    match record {
        MonitorRecord::Snapshot { snapshot } => writeln!(
            output,
            "{} snapshot  {} queues  {} jobs  {} hosts",
            snapshot.seq,
            snapshot.state.queues.len(),
            snapshot.state.jobs.len(),
            snapshot.state.hosts.len(),
        )?,
        MonitorRecord::Update { update } => match &update.change {
            MonitorChange::Notice {
                category,
                job,
                body,
            } => {
                let job = job.map(|id| format!(" job {id}")).unwrap_or_default();
                writeln!(output, "{} {category}{job}  {body}", update.seq)?;
            }
            MonitorChange::Queue { queue } => writeln!(
                output,
                "{} queue {}  {} open  {} waiting",
                update.seq, queue.name, queue.open, queue.waiting
            )?,
            MonitorChange::Job { job } => writeln!(
                output,
                "{} job {}  {}  {}/{} frames",
                update.seq, job.view.id, job.view.state, job.view.frames, job.view.total_frames
            )?,
            MonitorChange::Host { host } => writeln!(
                output,
                "{} host {}  {}/{} slots",
                update.seq, host.name, host.running, host.slots
            )?,
            _ => {}
        },
    }
    output.flush()
}
