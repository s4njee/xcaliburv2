use std::fs::OpenOptions;
use std::io::{self, BufRead, IsTerminal, Write};
use std::os::fd::AsRawFd;
use std::time::Duration;

use anyhow::{Context, Result};
use x_time::{
    When, format_short,
    jiff::{Timestamp, Zoned},
};

use crate::Runtime;
use crate::cli::{Notify, Progress};
use crate::clock::{FRAME, TICK, WallTimer, remaining, suspend_offset};
use crate::process::{self, Running};
use crate::ui::OutputWatch;

pub fn once(
    when: Option<When>,
    now: &Zoned,
    runtime: &mut Runtime<'_>,
    multicall: bool,
) -> Result<i32> {
    let countdown = runtime.cli.cmd().is_empty();
    if let Some(When::After(delay)) = when
        && delay > Duration::from_hours(24)
        && !runtime.cli.yes
        && let Some(code) = refuse_long_wait(runtime)?
    {
        return Ok(code);
    }
    let target = match when {
        Some(When::At(ref target)) => {
            let delta = now.timestamp().duration_until(target.timestamp());
            let distance = if delta.is_negative() {
                format!("{} ago", format_short(delta.unsigned_abs()))
            } else {
                format!("in {}", format_short(delta.unsigned_abs()))
            };
            runtime
                .status
                .message(&format!("fires {distance} ({target})"));
            if !delta.is_negative()
                && delta.unsigned_abs() > Duration::from_hours(24)
                && !runtime.cli.yes
                && let Some(code) = refuse_long_wait(runtime)?
            {
                return Ok(code);
            }
            if delta.is_negative() && runtime.cli.skip_missed {
                runtime.status.message("skipped a missed timer");
                return Ok(0);
            }
            Some(target.timestamp())
        }
        Some(When::After(delay)) if runtime.cli.detach => Some(now.timestamp().checked_add(delay)?),
        _ => None,
    };
    if runtime.cli.detach {
        return crate::detached::install(
            target.context("detached timer has no start time")?,
            runtime,
            multicall,
        );
    }
    let mut live = runtime.status.live();
    let mut frame = Duration::ZERO;
    if let Some(target) = target {
        let entered_wait = Timestamp::now();
        let mut left = entered_wait
            .duration_until(target)
            .try_into()
            .unwrap_or(Duration::ZERO);
        let timer = (!left.is_zero())
            .then(|| WallTimer::new(target))
            .transpose()?;
        let mut suspended = suspend_offset()?;
        let mut late = target < entered_wait;
        while let Some(timer) = &timer
            && !left.is_zero()
            && runtime.signals.received().is_none()
        {
            let current = runtime.clock.now()?;
            if current >= frame {
                runtime.status.remaining(left, &mut live)?;
                frame = current.saturating_add(FRAME);
            }
            let stepped = timer.tick(target, FRAME)?;
            let offset = suspend_offset()?;
            left = remaining(target);
            late = left.is_zero()
                && (stepped || offset > suspended.saturating_add(Duration::from_millis(5)));
            suspended = offset;
        }
        if late && runtime.signals.received().is_none() {
            drop(live.take());
            if runtime.cli.skip_missed {
                runtime.status.message("skipped a missed timer");
                return Ok(0);
            }
            let late_by = target.duration_until(Timestamp::now()).unsigned_abs();
            runtime
                .status
                .warning(&format!("timer is {} late", format_short(late_by)));
        }
    } else if let Some(When::After(delay)) = when {
        let deadline = runtime.clock.now()?.saturating_add(delay);
        loop {
            let current = runtime.clock.now()?;
            let left = deadline.saturating_sub(current);
            if left.is_zero() || runtime.signals.received().is_some() {
                break;
            }
            if current >= frame {
                runtime.status.remaining(left, &mut live)?;
                frame = current.saturating_add(FRAME);
            }
            std::thread::sleep(left.min(FRAME));
        }
    }
    drop(live);
    if runtime.signals.received().is_some() {
        return Ok(20);
    }
    if countdown {
        if io::stderr().is_terminal() && runtime.cli.progress != Progress::Json {
            let mut out = io::stderr().lock();
            out.write_all(b"\x07")?;
            out.flush()?;
        }
        runtime.notify(
            &runtime.cli.notification().unwrap_or(Notify::Desktop),
            "xt countdown",
            "Time is up",
        );
        return Ok(0);
    }
    let job = runtime.spawn(runtime.cli.cmd(), true, false)?;
    let outcome = process::wait(job, runtime.clock, runtime.cli.grace, runtime.signals)?;
    runtime.completed(&outcome);
    Ok(outcome.code)
}

/// Asks about a wait of more than a day. The exit code, unless the answer is yes.
fn refuse_long_wait(runtime: &mut Runtime<'_>) -> Result<Option<i32>> {
    Ok(match confirm(runtime)? {
        Some(true) => None,
        Some(false) => Some(3),
        None => Some(20),
    })
}

fn confirm(runtime: &mut Runtime<'_>) -> Result<Option<bool>> {
    const MESSAGE: &str = "timer is more than 24 hours away; continue?";
    runtime.status.question(MESSAGE);
    if !io::stdin().is_terminal() {
        runtime
            .status
            .warning(&format!("{MESSAGE} Pass --yes to confirm."));
        return Ok(Some(false));
    }
    let tty = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .context("open terminal to confirm timer; use --yes")?;
    let mut stream = io::BufReader::new(tty);
    write!(stream.get_mut(), "xt: {MESSAGE} [y/N] ")?;
    stream.get_mut().flush()?;
    loop {
        if runtime.signals.received().is_some() {
            return Ok(None);
        }
        let mut fd = libc::pollfd {
            fd: stream.get_ref().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: fd references one initialized, writable descriptor entry.
        match unsafe { libc::poll(&mut fd, 1, 100) } {
            -1 if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted => {
                return Err(io::Error::last_os_error().into());
            }
            n if n > 0 => {
                let mut answer = String::new();
                stream.read_line(&mut answer)?;
                return Ok(Some(matches!(
                    answer.trim().to_ascii_lowercase().as_str(),
                    "y" | "yes"
                )));
            }
            _ => {}
        }
    }
}

pub fn repeat(interval: Duration, runtime: &mut Runtime<'_>) -> Result<i32> {
    let until = runtime.cli.until.as_ref().map(Zoned::timestamp);
    let mut watch = runtime
        .cli
        .watch_output()
        .then(|| OutputWatch::new(runtime.cli))
        .transpose()?;
    let label = watch
        .as_ref()
        .map(|_| crate::describe(runtime.cli.cmd()))
        .unwrap_or_default();
    let mut jobs: Vec<Running> = Vec::new();
    let mut next = runtime.clock.now()?;
    let mut launched = 0;
    let mut last = 0;
    let mut closed = false;
    loop {
        runtime.poll_notifications();
        let now = runtime.clock.now()?;
        let signal = runtime.signals.received();
        let mut i = 0;
        while i < jobs.len() {
            if let Some(signal) = signal {
                jobs[i].stop(signal, now, runtime.cli.grace, Some(20));
            }
            if let Some(mut outcome) = jobs[i].poll(now, runtime.cli.grace)? {
                jobs.remove(i);
                last = outcome.code;
                runtime.completed(&outcome);
                if let Some(watch) = &mut watch {
                    let changed = watch.show(&mut outcome, &label, runtime.cli.diff)?;
                    closed |= (changed && runtime.cli.exit_on_change)
                        || (outcome.code == 0 && runtime.cli.exit_on_success);
                }
            } else {
                i += 1;
            }
        }
        closed |= signal.is_some()
            || runtime.cli.count == Some(launched)
            || until.is_some_and(|until| until <= Timestamp::now());
        if closed && jobs.is_empty() {
            return Ok(if signal.is_some() { 20 } else { last });
        }
        if !closed && now >= next {
            if jobs.is_empty() || runtime.cli.overlap {
                let job = runtime.spawn(runtime.cli.cmd(), false, watch.is_some())?;
                next = job.started().saturating_add(interval);
                jobs.push(job);
                launched += 1;
            } else {
                next = next_tick(next, now, interval);
                runtime.status.trace("skipped an overlapping run");
            }
        }
        let sleep = if closed {
            TICK
        } else {
            next.saturating_sub(runtime.clock.now()?).min(TICK)
        };
        std::thread::sleep(sleep);
    }
}

fn next_tick(next: Duration, now: Duration, period: Duration) -> Duration {
    let phase = now.saturating_sub(next).as_nanos() % period.as_nanos();
    let elapsed = Duration::new(
        (phase / 1_000_000_000) as u64,
        (phase % 1_000_000_000) as u32,
    );
    now.saturating_add(period - elapsed)
}
