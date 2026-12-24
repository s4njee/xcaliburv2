//! What is known of the other machines (plan.md QG-4): whether they answer, how busy and how hot
//! they are, and which of the wanted programs they have. A machine is asked over ssh, when a job
//! may use one of several, and again when the answer is a minute old.

use std::collections::BTreeSet;

use super::*;
use crate::proto::HostLoad;
use crate::remote::Rank;

/// How long an answer is good for.
const FRESH: Duration = Duration::from_secs(60);
/// How long a job waits for a first answer before the machine counts as one that does not.
const PATIENCE: Duration = Duration::from_secs(12);
/// From here on a machine is only used when there is no other.
const HOT: f64 = 90.0;

#[derive(Debug, Default)]
pub(super) struct Hosts {
    seen: HashMap<String, Seen>,
    /// The machines that get no new jobs (`xq hosts drain`).
    drained: BTreeSet<String>,
}

#[derive(Debug, Default)]
struct Seen {
    asked: Option<Instant>,
    asking: bool,
    answered: Option<Instant>,
    answer: Answer,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct Answer {
    up: bool,
    /// The load over a minute, for each CPU.
    load: Option<f64>,
    /// The hottest sensor, in degrees Celsius.
    temp: Option<f64>,
    programs: HashMap<String, bool>,
}

/// What the scheduler may do with a machine for one job.
pub(super) enum Use {
    Yes(Rank),
    No,
    /// Not known yet: ask, and wait for the answer.
    Ask,
    /// It has not got the program.
    Lacks,
}

/// The program a job runs, when it is looked up by name on the machine.
pub(super) fn program(job: &Job) -> Option<&str> {
    let word = job.argv.first().filter(|_| !job.shell)?;
    let word = std::str::from_utf8(word).ok()?;
    (!word.is_empty() && !word.contains('/')).then_some(word)
}

impl Hosts {
    pub(super) fn load(ledger: &Ledger) -> Result<Hosts, String> {
        let drained = ledger.setting("drained")?.unwrap_or_default();
        Ok(Hosts {
            drained: serde_json::from_str(&drained).unwrap_or_default(),
            ..Hosts::default()
        })
    }

    pub(super) fn is_drained(&self, name: &str) -> bool {
        self.drained.contains(name)
    }

    pub(super) fn drain(
        &mut self,
        ledger: &mut Ledger,
        name: &str,
        drain: bool,
    ) -> Result<bool, String> {
        let changed = if drain {
            self.drained.insert(name.into())
        } else {
            self.drained.remove(name)
        };
        let text = serde_json::to_string(&self.drained).map_err(|e| e.to_string())?;
        ledger.set_setting("drained", &text)?;
        Ok(changed)
    }

    /// Whether to ask `host` again, for `program` too.
    fn stale(&self, host: &str, program: Option<&str>) -> bool {
        let Some(seen) = self.seen.get(host) else {
            return true;
        };
        let known = program.is_none_or(|p| seen.answer.programs.contains_key(p));
        !seen.asking
            && (seen.asked.is_none_or(|at| at.elapsed() > FRESH) || (seen.answer.up && !known))
    }

    pub(super) fn judge(&self, host: &x_hosts::Host, program: Option<&str>) -> Use {
        if host.is_local() || host.transport == x_hosts::Transport::Xsh {
            return Use::Yes(Rank::default());
        }
        let Some(seen) = self.seen.get(&host.name) else {
            return Use::Ask;
        };
        let lately = seen.asked.is_some_and(|at| at.elapsed() < PATIENCE);
        if seen.answered.is_none() {
            return if lately { Use::Ask } else { Use::No };
        }
        let answer = &seen.answer;
        if !answer.up {
            return Use::No;
        }
        match program.map(|p| answer.programs.get(p)) {
            Some(Some(false)) => return Use::Lacks,
            Some(None) if lately || !seen.asking => return Use::Ask,
            Some(None) => return Use::No,
            _ => {}
        }
        let load = answer.load.unwrap_or(0.0);
        Use::Yes(Rank {
            busy: load > 1.0 || answer.temp.is_some_and(|t| t >= HOT),
            load,
        })
    }

    pub(super) fn describe(&self, load: &mut HostLoad) {
        load.drained = self.is_drained(&load.name);
        if let Some(seen) = self.seen.get(&load.name) {
            load.asking = seen.asking;
            if seen.answered.is_some() {
                load.up = Some(seen.answer.up);
                load.load = seen.answer.load;
                load.temp = seen.answer.temp;
            }
        }
    }
}

/// Asks `host` unless its answer is fresh. When it comes, the scheduler looks again.
pub(super) fn ask(
    shared: &Arc<Shared>,
    inner: &mut Inner,
    host: &x_hosts::Host,
    program: Option<&str>,
) {
    let apart = host.is_local() || host.transport == x_hosts::Transport::Xsh;
    if apart || !inner.known.stale(&host.name, program) {
        return;
    }
    let seen = inner.known.seen.entry(host.name.clone()).or_default();
    seen.asked = Some(Instant::now());
    seen.asking = true;
    let mut programs: Vec<String> = seen.answer.programs.keys().cloned().collect();
    programs.extend(program.map(String::from));
    programs.sort();
    programs.dedup();
    let (shared, host) = (shared.clone(), host.clone());
    let _ = std::thread::Builder::new()
        .name(format!("ask-{}", host.name))
        .spawn(move || {
            let text = remote::output(&host, &shared.paths.ssh(), &question(&programs));
            let answer = text.map(|text| read(&text)).unwrap_or_default();
            let mut inner = shared.lock();
            if let Some(seen) = inner.known.seen.get_mut(&host.name) {
                seen.asking = false;
                seen.answered = Some(Instant::now());
                seen.answer = answer;
            }
            drop(inner);
            shared.wake.notify_all();
        });
}

fn question(programs: &[String]) -> String {
    let mut out = String::from(
        "echo up; echo \"load $(cat /proc/loadavg 2>/dev/null || sysctl -n vm.loadavg)\"\n\
         echo \"cpus $(getconf _NPROCESSORS_ONLN)\"\n\
         for f in /sys/class/hwmon/hwmon*/temp*_input /sys/class/thermal/thermal_zone*/temp; do\n\
         [ -r \"$f\" ] && echo \"temp $(cat \"$f\" 2>/dev/null)\"; done\n",
    );
    for program in programs {
        let program = x_hosts::ssh::sh_quote(program);
        out += &format!(
            "command -v {program} >/dev/null 2>&1 && echo has {program} || echo lacks {program}\n"
        );
    }
    out
}

fn read(text: &str) -> Answer {
    let mut answer = Answer::default();
    let mut cpus = 1.0;
    let mut load = None;
    for line in text.lines() {
        match line.split_once(' ') {
            None if line == "up" => answer.up = true,
            // `{ 1.20 1.10 1.00 }` on macOS.
            Some(("load", rest)) => {
                load = rest.split([' ', '{']).find_map(|n| n.parse::<f64>().ok());
            }
            Some(("cpus", n)) => cpus = n.trim().parse::<f64>().unwrap_or(1.0).max(1.0),
            Some(("temp", n)) => {
                let degrees = n.trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
                // Some sensors read nonsense.
                if (1.0..150.0).contains(&degrees) {
                    answer.temp = Some(answer.temp.map_or(degrees, |t| t.max(degrees)));
                }
            }
            Some(("has", name)) => {
                answer.programs.insert(name.into(), true);
            }
            Some(("lacks", name)) => {
                answer.programs.insert(name.into(), false);
            }
            _ => {}
        }
    }
    answer.load = load.map(|load| load / cpus);
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_read_from_linux_and_macos() {
        let linux = read(
            "up\nload 6.00 1.0 1.0 2/300 5\ncpus 4\ntemp 40000\ntemp 71500\ntemp 65261850\nhas sh\nlacks it's\n",
        );
        assert_eq!((linux.load, linux.temp), (Some(1.5), Some(71.5)));
        assert_eq!(linux.programs.get("sh"), Some(&true));
        assert_eq!(linux.programs.get("it's"), Some(&false));
        let mac = read("up\nload { 2.00 1.10 1.00 }\ncpus 8\n");
        assert_eq!((mac.up, mac.load, mac.temp), (true, Some(0.25), None));
        assert!(!read("").up);
        // As a shell answers here.
        let out = Command::new("/bin/sh")
            .args(["-c", &question(&["sh".into(), "no such thing".into()])])
            .output()
            .unwrap();
        let here = read(&String::from_utf8_lossy(&out.stdout));
        assert!(here.up && here.load.is_some(), "{here:?}");
        assert_eq!(here.programs.get("sh"), Some(&true));
        assert_eq!(here.programs.get("no such thing"), Some(&false));
    }
}
