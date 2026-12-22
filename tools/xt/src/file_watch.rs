use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

use anyhow::{Context, Result};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use xx_watch::{Change, PathWatcher};

use crate::Runtime;
use crate::clock::TICK;
use crate::process::Running;

pub fn run(paths: &[PathBuf], runtime: &mut Runtime<'_>) -> Result<i32> {
    let roots = roots(paths)?;
    let (send, events) = mpsc::channel();
    let mut watcher = PathWatcher::new(watches(&roots), move |batch| {
        let _ = send.send(batch.map_err(anyhow::Error::from));
    })?;
    runtime.status.message("watching for file changes");

    let mut pending = BTreeSet::new();
    let mut job: Option<Running> = None;
    let mut count = 0;
    let mut last = 0;
    loop {
        runtime.poll_notifications();
        let now = runtime.clock.now()?;
        let signal = runtime.signals.received();
        if let Some(current) = &mut job {
            if let Some(signal) = signal {
                current.stop(signal, now, runtime.cli.grace, Some(20));
            }
            if let Some(outcome) = current.poll(now, runtime.cli.grace)? {
                last = outcome.code;
                runtime.completed(&outcome);
                job = None;
            }
        }
        if job.is_none() {
            if signal.is_some() {
                return Ok(20);
            }
            if runtime.cli.count == Some(count) {
                return Ok(last);
            }
            if !pending.is_empty() {
                let args = expand(runtime.cli.cmd(), std::mem::take(&mut pending));
                job = Some(runtime.spawn(&args, false, false)?);
                count += 1;
            }
        }
        if signal.is_some() || runtime.cli.count == Some(count) {
            std::thread::sleep(TICK);
            continue;
        }
        match events.recv_timeout(TICK) {
            Ok(batch) => {
                let mut ignores = Ignores::default();
                let mut changed = BTreeSet::new();
                for change in batch? {
                    match change {
                        Change::Path(path) => {
                            if roots.get(&path) == Some(&true) && path.is_dir() {
                                watcher.watch_tree(&path)?;
                            }
                            if in_scope(&roots, &path)
                                && (runtime.cli.all || !ignores.ignored(&path))
                            {
                                changed.insert(path);
                            }
                        }
                        Change::Rescan(path) => {
                            changed.extend(
                                roots
                                    .keys()
                                    .filter(|root| {
                                        root.starts_with(&path) || path.starts_with(root)
                                    })
                                    .cloned(),
                            );
                        }
                    }
                }
                if !changed.is_empty() {
                    pending.extend(changed);
                    if runtime.cli.restart
                        && let Some(current) = &mut job
                    {
                        current.stop(libc::SIGTERM, runtime.clock.now()?, runtime.cli.grace, None);
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => anyhow::bail!("file watcher stopped"),
        }
    }
}

fn roots(paths: &[PathBuf]) -> Result<BTreeMap<PathBuf, bool>> {
    paths
        .iter()
        .map(|path| {
            let path = path
                .canonicalize()
                .with_context(|| format!("watch {}", path.display()))?;
            let dir = path.is_dir();
            Ok((path, dir))
        })
        .collect()
}

fn watches(roots: &BTreeMap<PathBuf, bool>) -> BTreeMap<PathBuf, bool> {
    let mut watches = BTreeMap::new();
    for (path, dir) in roots {
        if *dir {
            watches.insert(path.clone(), true);
        }
        if let Some(parent) = path.parent() {
            watches.entry(parent.to_path_buf()).or_insert(false);
        }
    }
    watches.retain(|path, _| {
        !path
            .ancestors()
            .skip(1)
            .any(|ancestor| roots.get(ancestor) == Some(&true))
    });
    watches
}

fn in_scope(roots: &BTreeMap<PathBuf, bool>, path: &Path) -> bool {
    roots.contains_key(path)
        || path
            .ancestors()
            .skip(1)
            .any(|p| roots.get(p) == Some(&true))
}

fn expand(args: &[OsString], paths: BTreeSet<PathBuf>) -> Vec<OsString> {
    let mut expanded = Vec::new();
    for arg in args {
        if arg == "{}" {
            expanded.extend(paths.iter().map(|p| p.as_os_str().to_owned()));
        } else {
            expanded.push(arg.clone());
        }
    }
    expanded
}

#[derive(Default)]
struct Ignores {
    rules: HashMap<PathBuf, Gitignore>,
}

impl Ignores {
    fn ignored(&mut self, path: &Path) -> bool {
        if path
            .components()
            .any(|part| part.as_os_str() == OsStr::new(".git"))
        {
            return true;
        }
        let Some(parent) = path.parent() else {
            return false;
        };
        let dirs: Vec<_> = parent
            .ancestors()
            .take_while(|dir| !dir.join(".git").exists())
            .chain(parent.ancestors().find(|dir| dir.join(".git").exists()))
            .collect();
        let mut rules = Vec::new();
        // Reevaluate after each ancestor. A negation cannot re-include a file beneath an ignored directory.
        for (i, dir) in dirs.iter().rev().enumerate() {
            let rule = self.rules.entry((*dir).to_owned()).or_insert_with(|| {
                let mut builder = GitignoreBuilder::new(dir);
                let file = dir.join(".gitignore");
                if file.is_file() {
                    let _ = builder.add(file);
                }
                builder.build().unwrap_or_else(|_| Gitignore::empty())
            });
            rules.push(rule.clone());
            let child = dirs.iter().rev().nth(i + 1).copied().unwrap_or(path);
            let is_dir = child != path || child.is_dir();
            let vanished = !is_dir && !child.exists();
            let rule = rules.iter().rev().find_map(|rule| {
                let matched = rule.matched(child, is_dir);
                if matched.is_none() && vanished {
                    let matched = rule.matched(child, true);
                    (!matched.is_none()).then_some(matched)
                } else {
                    (!matched.is_none()).then_some(matched)
                }
            });
            if rule.is_some_and(|rule| rule.is_ignore()) {
                return true;
            }
        }
        false
    }
}
