//! Spawn a group of tools and reap its direct children in spawn order.

use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

pub struct ProcessGroup(Pid);

#[derive(Clone, Copy)]
pub enum Control {
    Run,
    Pause,
    Cancel,
}

pub enum Outcome {
    Exited(Vec<ExitStatus>),
    Cancelled,
}

impl ProcessGroup {
    pub fn spawn(command: &mut Command) -> io::Result<(Self, Child)> {
        let child = command.process_group(0).spawn()?;
        Ok((Self(Pid::from_raw(child.id() as i32)), child))
    }

    pub fn spawn_member(&self, command: &mut Command) -> io::Result<Child> {
        command.process_group(self.0.as_raw()).spawn()
    }

    /// Aborts setup while a direct child still owns the group ID.
    pub fn abort(&self) {
        let _ = killpg(self.0, Signal::SIGKILL);
    }

    /// Checks controls every `poll`. A zero `grace` kills the group without waiting for SIGTERM.
    pub fn wait(
        self,
        children: &mut [Child],
        poll: Duration,
        grace: Duration,
        mut control: impl FnMut() -> Control,
    ) -> io::Result<Outcome> {
        let mut statuses = vec![None; children.len()];
        let mut terminating: Option<Instant> = None;
        let mut stopped = false;
        loop {
            for (child, status) in children.iter_mut().zip(&mut statuses) {
                if status.is_none() {
                    *status = child.try_wait()?;
                }
            }
            // Avoid signalling a group once its child IDs can be reused.
            if statuses.iter().all(Option::is_some) {
                return Ok(if terminating.is_some() {
                    Outcome::Cancelled
                } else {
                    Outcome::Exited(statuses.into_iter().flatten().collect())
                });
            }
            if let Some(at) = terminating {
                if at.elapsed() >= grace {
                    self.abort();
                }
            } else {
                match control() {
                    Control::Cancel => {
                        if grace.is_zero() {
                            self.abort();
                        } else {
                            if stopped {
                                let _ = killpg(self.0, Signal::SIGCONT);
                            }
                            let _ = killpg(self.0, Signal::SIGTERM);
                        }
                        terminating = Some(Instant::now());
                    }
                    Control::Pause if !stopped => {
                        let _ = killpg(self.0, Signal::SIGSTOP);
                        stopped = true;
                    }
                    Control::Run if stopped => {
                        let _ = killpg(self.0, Signal::SIGCONT);
                        stopped = false;
                    }
                    _ => {}
                }
            }
            std::thread::sleep(poll);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::ExitStatusExt;
    use std::process::Stdio;

    #[test]
    fn cancels_a_paused_group_even_when_the_tool_ignores_term() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "trap '' TERM; echo ready; exec sleep 30"])
            .stdout(Stdio::piped());
        let (group, mut child) = ProcessGroup::spawn(&mut cmd).unwrap();
        let mut ready = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready, "ready\n");
        let mut controls = [Control::Pause, Control::Cancel].into_iter();
        let outcome = group
            .wait(
                std::slice::from_mut(&mut child),
                Duration::from_millis(10),
                Duration::from_millis(40),
                || controls.next().unwrap_or(Control::Cancel),
            )
            .unwrap();
        assert!(matches!(outcome, Outcome::Cancelled));
        assert_eq!(
            child.try_wait().unwrap().unwrap().signal(),
            Some(Signal::SIGKILL as i32)
        );
    }
}
