//! Files dropped on the window go to the server's shared folder, one after another (BL-209).

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use streetlight_client_core::{FileJob, file_interrupted};

use crate::requests::{Reply, Request, ask, plain};
use crate::{Link, LinkState};

/// How long a transfer waits for the connection to come back. The server keeps it for two minutes.
const RECONNECT: Duration = Duration::from_secs(110);

#[derive(Default)]
pub(crate) struct Drops {
    queue: Option<mpsc::Sender<PathBuf>>,
}

impl Drops {
    pub fn send(&mut self, link: &Arc<Link>, path: PathBuf) {
        let queue = self.queue.get_or_insert_with(|| {
            let (queue, paths) = mpsc::channel::<PathBuf>();
            let link = link.clone();
            std::thread::spawn(move || {
                for path in paths {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let name = plain(&name);
                    match deliver(&link, &path, &name) {
                        Ok(place) => link.notify(format!("sent {name} to {}", plain(&place))),
                        Err(error) => link.notify(format!("{name} was not sent: {error:#}")),
                    }
                }
            });
            queue
        });
        let _ = queue.send(path);
    }
}

fn deliver(link: &Link, path: &Path, name: &str) -> Result<String> {
    let job = FileJob::send(path).with_context(|| format!("cannot read {}", path.display()))?;
    let client = link.client();
    if !client.permissions().is_some_and(|p| p.file_receive) {
        anyhow::bail!(
            "this server takes no files from here; on the server, run \
             `xv server allow DEVICE files`"
        );
    }
    let reply = ask(
        &client,
        client.session_epoch(),
        Request::Put {
            path: String::new(),
            name: job.name().into(),
            number: true,
        },
    )?;
    let Reply::Done(place) = reply else {
        anyhow::bail!("the server's answer made no sense");
    };
    let shown = Cell::new(None::<Instant>);
    let progress = |_: u8, done: u64, total: u64| {
        if shown
            .get()
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(1))
        {
            shown.set(Some(Instant::now()));
            let percent = done.saturating_mul(100).checked_div(total).unwrap_or(100);
            link.show_progress(format!("sending {name}: {percent}%"));
        }
        true
    };
    let mut client = client;
    loop {
        let generation = link.generation();
        match job.run(&client, client.session_epoch(), &progress) {
            Ok(()) => return Ok(place),
            Err(error) if file_interrupted(&error) => {
                drop(client);
                let deadline = Instant::now() + RECONNECT;
                while link.generation() == generation || link.state() != LinkState::Up {
                    if Instant::now() >= deadline || matches!(link.state(), LinkState::Down(_)) {
                        return Err(error);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                client = link.client();
            }
            Err(error) => return Err(error),
        }
    }
}
