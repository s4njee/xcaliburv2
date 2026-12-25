//! Jobs on other machines (XQ-7, first version): `--on HOST` runs the job there over ssh, with
//! x-hosts' private config and shared connection.
//!
//! - **Folder.** The job runs in the same folder on the host (a shared or mirrored tree). It does
//!   not copy inputs or outputs; that is xs-engine's part, still to come (plan.md XQ-7).
//! - **Environment.** The host's own login environment, plus the variables given with
//!   `xq add -e NAME=VALUE`. The client's whole environment is for this machine only.
//! - **Process.** The host's shell gets a script on its stdin ([`follow`]), so that no value is
//!   on a command line. The script starts the job in a session of its own, with its output in a
//!   file under `~/.local/state/xcalibur/xq/far/`, or finds it there, and sends what is new in that
//!   file as [`Frame`]s. A broken connection does not end the job (`daemon/far.rs`). `kill` and
//!   `pause` signal its process group through a second ssh. The host needs only a POSIX shell.
//! - **Slots.** A host's `slots` in hosts.toml, else `[host.xq] slots`, else 1. `--on any` picks
//!   the remote host with the most room.

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use x_hosts::Host;
use x_hosts::ssh::{Ssh, sh_quote};

use crate::ledger::Job;
use crate::spec::{Files, Limits};

/// The variables `xq add -e` set: kept in the job's environment under this prefix, so a remote job
/// knows which ones to pass.
pub const PASS: &str = "XQ_PASS_";

/// The hosts `on` may use: `any` for every remote host, otherwise an x-hosts selector
/// (`apollo`, `@gpu`, `all,-zeus`).
pub fn candidates<'a>(hosts: &'a [Host], on: &str) -> Result<Vec<&'a Host>, String> {
    if hosts.is_empty() {
        return Err(format!(
            "--on {on}: no hosts.toml (xdis hosts init writes one)"
        ));
    }
    let chosen: Vec<&Host> = if on == "any" {
        hosts.iter().filter(|h| !h.is_local()).collect()
    } else {
        let all = x_hosts::Hosts::from_hosts(hosts.to_vec()).map_err(|e| e.to_string())?;
        let names: Vec<String> = all
            .select(on)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|h| h.name.clone())
            .collect();
        hosts.iter().filter(|h| names.contains(&h.name)).collect()
    };
    if chosen.is_empty() {
        return Err(format!("--on {on}: hosts.toml names no host to run it on"));
    }
    Ok(chosen)
}

pub fn slots(host: &Host) -> u32 {
    host.slots
        .or_else(|| {
            host.tool("xq")?
                .get("slots")?
                .as_integer()
                .map(|n| n.max(0) as u32)
        })
        .unwrap_or(1)
}

/// How good a host is, among those with room.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Rank {
    /// Overloaded or hot: only when there is no other.
    pub busy: bool,
    pub load: f64,
}

/// The host to start a job on now: the one with the most free slots (then the lowest load, the
/// fewest running, and file order), or `None` when every one is full. This machine, when `on` names
/// only it, is never full here: the job's group limits it. `rank`: how good a host is for the job,
/// or `None` if it cannot have it.
pub fn pick(
    on: &str,
    hosts: &[Host],
    running: &HashMap<String, u32>,
    rank: impl Fn(&Host) -> Option<Rank>,
) -> Result<Option<Host>, String> {
    let chosen = candidates(hosts, on)?;
    if let [only] = chosen[..]
        && only.is_local()
    {
        return Ok(rank(only).map(|_| only.clone()));
    }
    let best = chosen
        .into_iter()
        .filter_map(|h| {
            // Jobs here are counted under no name.
            let name = if h.is_local() { "" } else { &h.name };
            let busy = running.get(name).copied().unwrap_or(0);
            let free = slots(h).saturating_sub(busy);
            (free > 0).then_some(())?;
            Some((h, rank(h)?, free, busy))
        })
        .min_by(|(_, a, a_free, a_busy), (_, b, b_free, b_busy)| {
            (a.busy, b_free)
                .cmp(&(b.busy, a_free))
                .then(a.load.total_cmp(&b.load))
                .then(a_busy.cmp(b_busy))
        });
    Ok(best.map(|(h, ..)| h.clone()))
}

/// The programs that start the command under its limits there. A host without one of them fails the
/// job, and the log says which. Cores are counted for the host, but not picked.
fn wrappers(limits: &Limits) -> String {
    let mut out = String::new();
    let scope: Vec<String> = [
        limits.mem_bytes().map(|n| format!("MemoryMax={n}")),
        limits.mem_bytes().map(|_| "MemorySwapMax=0".into()),
        limits.cpu_percent().map(|n| format!("CPUQuota={n}%")),
        limits.io_weight.map(|n| format!("IOWeight={n}")),
        limits.pids_max.map(|n| format!("TasksMax={n}")),
    ]
    .into_iter()
    .flatten()
    .collect();
    if !scope.is_empty() {
        out += "systemd-run --user --scope --quiet --collect ";
        for property in scope {
            out += &format!("-p {property} ");
        }
        out += "-- ";
    }
    if let Some(cpus) = &limits.cpus {
        out += &format!("taskset -c {} ", sh_quote(cpus));
    }
    if let Some(sched) = &limits.sched {
        out += &format!(
            "chrt --{} 0 ",
            if sched == "idle" { "idle" } else { "batch" }
        );
    }
    if let Some((class, level)) = limits.io_class() {
        out += &format!("ionice -c {class} ");
        if class == 2 {
            out += &format!("-n {level} ");
        }
    }
    if let Some(nice) = limits.nice {
        out += &format!("nice -n {nice} ");
    }
    out
}

/// The script that runs the job there. It outlives a SIGTERM to its group, to say how the job
/// ended.
pub fn script(job: &Job, limits: &Limits) -> String {
    // ssh carries the command as text: bytes that are not UTF-8 become U+FFFD.
    let word = |b: &[u8]| sh_quote(&String::from_utf8_lossy(b));
    let command = if job.shell {
        format!(
            "/bin/sh -c {}",
            word(job.argv.first().map_or(&[][..], |a| a))
        )
    } else {
        job.argv
            .iter()
            .map(|a| word(a))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut exports = String::new();
    for (k, v) in &job.env {
        let Some(name) = k.strip_prefix(PASS.as_bytes()) else {
            continue;
        };
        let name = String::from_utf8_lossy(name);
        if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            exports.push_str(&format!("export {name}={}\n", word(v)));
        }
    }
    let folder = if job.spec.files.is_empty() {
        word(&job.cwd)
    } else {
        "\"$d.files\"".into()
    };
    let wrappers = wrappers(limits);
    format!(
        r#"d=${{0%/run}}
trap : HUP INT QUIT TERM USR1 USR2
ps -o lstart= -p $$ > "$d/since" 2>/dev/null
echo $$ > "$d/pid.new" && mv "$d/pid.new" "$d/pid"
i=/dev/null; [ -e "$d/in" ] && i="$d/in"
( umask "$(cat "$d/umask")"; cd {folder} || exit 127
{exports}exec {wrappers}{command} ) < "$i" >> "$d/out" 2>&1
echo $? > "$d/exit.new" && mv "$d/exit.new" "$d/exit"
"#
    )
}

/// What an ssh session is to do.
pub struct Errand<'a> {
    /// The name of the job's folder there.
    pub key: &'a str,
    /// The bytes of its output that are here already.
    pub offset: u64,
    /// Starts the job with this [`script`], unless it is there already.
    pub run: Option<&'a str>,
    /// The size of the input that comes after the script.
    pub input: Option<u64>,
}

/// Where jobs from other machines are kept on a host.
const FAR: &str = r#""${XDG_STATE_HOME:-$HOME/.local/state}/xcalibur/xq/far""#;

/// The script that starts or finds a job and follows its output.
pub fn follow(errand: &Errand) -> String {
    let Errand {
        key, offset, run, ..
    } = errand;
    let create = match run {
        None => "echo gone; exit 0".to_string(),
        Some(run) => {
            // All of the input, or the job does not start.
            let input = errand.input.map_or(String::new(), |size| {
                format!(
                    "cat > \"$d.new/in\" && [ $(($(wc -c < \"$d.new/in\"))) -eq {size} ] || exit 1\n"
                )
            });
            format!(
                r#"rm -rf "$d.new"; u=$(umask); umask 077
mkdir -p "$d.new" || exit 1
echo "$u" > "$d.new/umask"
{input}printf %s {run} > "$d.new/run" && : > "$d.new/out" && mv "$d.new" "$d" || exit 1
for o in "$far"/*/exit; do [ -n "$(find "$o" -mtime +7 2>/dev/null)" ] && rm -rf "${{o%/exit}}" "${{o%/exit}}.files"; done
if setsid true 2>/dev/null; then setsid /bin/sh "$d/run" </dev/null >/dev/null 2>&1 &
else (set -m; /bin/sh "$d/run" </dev/null >/dev/null 2>&1 &); fi"#,
                run = sh_quote(run),
            )
        }
    };
    format!(
        r#"far={FAR}; d="$far/{key}"; n={offset}
if [ ! -d "$d" ]; then
{create}
fi
i=0; while [ ! -e "$d/pid" ]; do i=$((i+1)); [ $i -gt 100 ] && {{ echo gone; exit 0; }}; sleep 0.1; done
p=$(cat "$d/pid")
[ "$(cat "$d/since" 2>/dev/null)" = "$(ps -o lstart= -p "$p" 2>/dev/null)" ] || [ -e "$d/exit" ] || {{ sleep 1; [ -e "$d/exit" ] || {{ echo gone; exit 0; }}; }}
echo "xq-pid $p"
w=0.1
while :; do
  e=
  if [ -e "$d/exit" ]; then e=1; elif ! kill -0 "$p" 2>/dev/null; then e=2; [ -e "$d/exit" ] && e=1; fi
  s=$(($(wc -c < "$d/out")))
  if [ "$s" -gt "$n" ]; then
    echo "out $((s-n))" || exit 1
    tail -c +$((n+1)) "$d/out" | head -c $((s-n)) || exit 1
    n=$s; w=0.1
  elif [ "$e" = 1 ]; then echo "end $(cat "$d/exit")"; exit 0
  elif [ "$e" = 2 ]; then echo "end 137"; exit 0
  else sleep $w; w=0.4; fi
done
"#
    )
}

/// The script that removes what a job that ended, or never started, left there.
pub fn forget(key: &str) -> String {
    format!(
        "d={FAR}/{key}; if [ -e \"$d/exit\" ] || [ ! -d \"$d\" ]; then rm -rf \"$d\" \"$d.files\"; fi\n"
    )
}

/// The script that makes the job's own folder, empty but for `folders`, and says where it is.
pub fn make_folder(key: &str, folders: &[&Path]) -> String {
    let folders: String = folders
        .iter()
        .map(|path| format!(" {}", sh_quote(&format!("./{}", path.display()))))
        .collect();
    format!(
        "d={FAR}/{key}; umask 077; rm -rf \"$d.files\"; mkdir -p \"$d.files\" && cd \"$d.files\" \
         && mkdir -p .{folders} && printf '%s\\0' \"$(pwd -P)\"\n"
    )
}

/// The script that says where the job's folder is and which files to bring from it, each with a
/// NUL after it. Links are brought as links.
pub fn written(key: &str, files: &Files) -> String {
    let mut out =
        format!("d={FAR}/{key}; cd \"$d.files\" && printf '%s\\0' \"$(pwd -P)\" || exit 1\n");
    for path in &files.bring {
        let path = sh_quote(&format!("./{path}"));
        out += &format!(
            "[ -e {path} ] || [ -L {path} ] || {{ printf 'it did not write %s\\n' {path} >&2; exit 1; }}\n\
             find {path} \\( -type f -o -type l \\) -print0 || exit 1\n"
        );
    }
    if files.changes {
        // By the time of the last change to anything about it, which no program can set back.
        out += "find . \\( -type f -o -type l \\) -cnewer \"$d/run\" -print0 || exit 1\n";
    }
    out
}

/// One thing [`follow`]'s script says, on a line of its own.
#[derive(Debug, PartialEq)]
pub enum Frame {
    Pid(i64),
    /// This many bytes of the job's output come next.
    Out(u64),
    /// It ended with this code.
    End(i32),
    /// It is not there, or was cut off with its machine.
    Gone,
}

impl Frame {
    pub fn parse(line: &[u8]) -> Option<Frame> {
        let line = std::str::from_utf8(line.strip_suffix(b"\n")?).ok()?;
        match line.split_once(' ') {
            Some(("xq-pid", n)) => n.parse().ok().map(Frame::Pid),
            Some(("out", n)) => n.parse().ok().map(Frame::Out),
            Some(("end", n)) => n.parse().ok().map(Frame::End),
            None if line == "gone" => Some(Frame::Gone),
            _ => None,
        }
    }
}

/// Reads a script of a given size and runs it. `dd` reads no byte more than that, so that the rest
/// of stdin is the script's.
const SHELL: &str =
    r#"exec /bin/sh -c 'IFS= read -r n && s=$(dd bs=1 count="$n" 2>/dev/null) && eval "$s"'"#;

/// An ssh to `host` that runs the script it gets from [`send`].
pub fn shell(host: &Host, config_dir: &Path) -> Result<Command, String> {
    if host.transport == x_hosts::Transport::Xsh {
        return Err(format!(
            "{}: select this xsh queue with --queue-host",
            host.name
        ));
    }
    let ssh = Ssh::for_host(config_dir, host).map_err(|e| format!("{}: {e}", host.name))?;
    Ok(ssh.command(SHELL))
}

pub fn send(mut to: impl Write, script: &str, input: Option<File>) -> std::io::Result<()> {
    write!(to, "{}\n{script}", script.len())?;
    if let Some(mut input) = input {
        std::io::copy(&mut input, &mut to)?;
    }
    to.flush()
}

/// Sends `signal` to process group `pid` on `host` (its process alone when it has no group).
pub fn signal(host: &Host, pid: i64, signal: i32) {
    let Ok(paths) = crate::paths::Paths::new() else {
        return;
    };
    let Ok(ssh) = Ssh::for_host(&paths.ssh(), host) else {
        return;
    };
    let script = format!("kill -{signal} -- -{pid} 2>/dev/null || kill -{signal} {pid}");
    let _ = ssh
        .command(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// What `script` prints on `host`, or `None` when it does not answer.
pub fn output(host: &Host, config_dir: &Path, script: &str) -> Option<String> {
    let mut command = shell(host, config_dir).ok()?;
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = command.stderr(Stdio::null()).spawn().ok()?;
    let _ = send(child.stdin.take()?, script, None);
    let out = child.wait_with_output().ok()?;
    let ok = out.status.code() != Some(255);
    ok.then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Whether `host` can be reached now.
pub fn answers(host: &Host, config_dir: &Path) -> bool {
    if host.transport == x_hosts::Transport::Xsh {
        return crate::queue::Queue::Peer(host.name.clone())
            .connect()
            .is_ok();
    }
    let Ok(ssh) = Ssh::for_host(config_dir, host) else {
        return false;
    };
    ssh.command("true")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts() -> Vec<Host> {
        let mut a = Host::new("apollo", Some("apollo.lan".into()));
        a.slots = Some(2);
        a.groups = vec!["gpu".into()];
        let b = Host::new("zeus", Some("zeus".into()));
        vec![Host::new("here", None), a, b]
    }

    #[test]
    fn any_picks_the_host_with_the_most_room() {
        let hosts = hosts();
        let all = |_: &Host| Some(Rank::default());
        let mut running = HashMap::new();
        assert_eq!(
            pick("any", &hosts, &running, all).unwrap().unwrap().name,
            "apollo"
        );
        running.insert("apollo".to_string(), 1);
        // apollo 1 free, zeus 1 free: zeus is less busy.
        assert_eq!(
            pick("any", &hosts, &running, all).unwrap().unwrap().name,
            "zeus"
        );
        running.insert("zeus".to_string(), 1);
        assert_eq!(
            pick("any", &hosts, &running, all).unwrap().unwrap().name,
            "apollo"
        );
        running.insert("apollo".to_string(), 2);
        assert!(pick("any", &hosts, &running, all).unwrap().is_none());
        assert!(pick("zeus", &hosts, &running, all).unwrap().is_none());
        assert_eq!(
            pick("@gpu,here", &hosts, &running, all)
                .unwrap()
                .unwrap()
                .name,
            "here"
        );
        // This machine counts like the others when there is a choice.
        running.clear();
        let busy = |name: &'static str| {
            move |h: &Host| {
                let busy = h.name == name;
                Some(Rank { busy, load: 0.0 })
            }
        };
        let name = |on: &str, rank: &dyn Fn(&Host) -> Option<Rank>, running: &HashMap<_, _>| {
            pick(on, &hosts, running, rank).unwrap().map(|h| h.name)
        };
        assert_eq!(
            name("all", &busy("apollo"), &running).as_deref(),
            Some("here")
        );
        running.insert(String::new(), 1);
        assert_eq!(
            name("all", &busy("apollo"), &running).as_deref(),
            Some("zeus")
        );
        assert_eq!(name("here", &all, &running).as_deref(), Some("here"));
        let load = |h: &Host| {
            let load = if h.name == "zeus" { 0.1 } else { 0.5 };
            Some(Rank { busy: false, load })
        };
        running.insert("apollo".into(), 1);
        assert_eq!(name("any", &load, &running).as_deref(), Some("zeus"));
        assert!(pick("mars", &hosts, &running, all).is_err());
        assert!(pick("any", &[], &running, all).is_err());
    }

    #[test]
    fn the_remote_script_reports_its_pid_and_keeps_words_whole() {
        let job = Job {
            id: 1,
            group: "default".into(),
            label: None,
            shell: false,
            argv: vec![b"echo".to_vec(), b"it's here".to_vec()],
            cwd: b"/srv/a b".to_vec(),
            env: vec![
                (b"XQ_PASS_MODE".to_vec(), b"fast".to_vec()),
                (b"HOME".to_vec(), b"/home/me".to_vec()),
            ],
            on: Some("apollo".into()),
            ..Job::default()
        };
        let home = tempfile::tempdir().unwrap();
        // /srv/a b does not exist here: it says its pid, then fails to cd.
        let (frames, output) = follow_here(home.path(), &job, &Limits::default(), "a", 0);
        assert!(matches!(frames[0], Frame::Pid(pid) if pid > 0));
        assert_eq!(frames.last(), Some(&Frame::End(127)));
        assert!(output.contains("/srv/a b"), "{output}");
        assert!(!script(&job, &Limits::default()).contains("HOME="));

        let mut here = job.clone();
        here.cwd = b"/".to_vec();
        here.argv = [&b"/bin/sh"[..], b"-c", b"echo \"it's here $MODE\"; exit 3"]
            .map(<[u8]>::to_vec)
            .into();
        let nice = Limits {
            nice: Some(1),
            ..Limits::default()
        };
        let (frames, output) = follow_here(home.path(), &here, &nice, "b", 0);
        assert_eq!(output, "it's here fast\n");
        assert_eq!(frames.last(), Some(&Frame::End(3)));
        // Another session finds it, and takes up the output where it is told to.
        let (frames, output) = follow_here(home.path(), &here, &nice, "b", 10);
        assert_eq!(output, "fast\n");
        assert_eq!(frames.last(), Some(&Frame::End(3)));
        // Nothing there, and nothing to start.
        let errand = Errand {
            key: "c",
            offset: 0,
            run: None,
            input: None,
        };
        assert_eq!(run_here(home.path(), &follow(&errand)), b"gone\n");
        run_here(home.path(), &forget("b"));
        let left = std::fs::read_dir(home.path().join("xcalibur/xq/far")).unwrap();
        assert_eq!(left.count(), 1);
        assert_eq!(Frame::parse(b"ssh: no route\n"), None);
        assert_eq!(Frame::parse(b"out 1"), None);
    }

    /// As ssh would run it.
    fn run_here(home: &Path, script: &str) -> Vec<u8> {
        let mut shell = Command::new("/bin/sh")
            .args(["-c", SHELL])
            .env("XDG_STATE_HOME", home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        send(shell.stdin.take().unwrap(), script, None).unwrap();
        shell.wait_with_output().unwrap().stdout
    }

    fn follow_here(
        home: &Path,
        job: &Job,
        limits: &Limits,
        key: &str,
        offset: u64,
    ) -> (Vec<Frame>, String) {
        let run = script(job, limits);
        let out = run_here(
            home,
            &follow(&Errand {
                key,
                offset,
                run: Some(&run),
                input: None,
            }),
        );
        let (mut frames, mut output) = (Vec::new(), Vec::new());
        let mut rest = &out[..];
        while !rest.is_empty() {
            let end = rest.iter().position(|b| *b == b'\n').unwrap() + 1;
            let frame = Frame::parse(&rest[..end]).unwrap();
            rest = &rest[end..];
            if let Frame::Out(n) = frame {
                output.extend_from_slice(&rest[..n as usize]);
                rest = &rest[n as usize..];
            }
            frames.push(frame);
        }
        (frames, String::from_utf8(output).unwrap())
    }
}
