//! A worker copies a source from another worker that has it, so that the coordinator sends it once
//! (backlog.md G25.3). Only from machines whose hosts.toml entry has `peer`.

use super::*;
use xdis_wire::PeerCopy;

/// How long the coordinator copies itself after a worker could not copy from another one.
pub(super) const AGAIN: Duration = Duration::from_secs(600);

#[derive(Clone)]
pub(super) struct Peer {
    pub host: String,
    pub copy: PeerCopy,
}

pub(super) enum Source {
    Peer(Peer),
    /// A machine that can give it is getting it now.
    Soon,
}

impl Coordinator {
    /// Where the sources that are ready to be copied come from, if not from the coordinator.
    pub(super) fn peer_sources(&mut self) -> Result<BTreeMap<(usize, String), Source>> {
        let now = Instant::now();
        self.no_peer.retain(|_, until| now < *until);
        let mut found = BTreeMap::new();
        if self.hosts.iter().all(|host| host.target.peer.is_none()) {
            return Ok(found);
        }
        let ready = |stage: &Stage| matches!(stage.progress, Staging::Ready);
        let waiting: Vec<_> = self
            .staging
            .iter()
            .flat_map(|(&index, stages)| stages.iter().map(move |(key, stage)| (index, key, stage)))
            .filter(|(_, _, stage)| ready(stage))
            .map(|(index, key, _)| (index, key.clone()))
            .collect();
        if waiting.is_empty() {
            return Ok(found);
        }
        let saved = self.store.sources()?;
        for (index, key) in waiting {
            let to = &self.hosts[index];
            let (Some(remote), Some(facts)) = (to.target.remote(), &to.facts) else {
                continue;
            };
            if !facts.peer_copies {
                continue;
            }
            let mut soon = false;
            for (from, host) in self.hosts.iter().enumerate() {
                let name = &host.target.defaults.name;
                let (Some(address), Some(Remote::Ssh { xs, pace, .. })) =
                    (&host.target.peer, host.target.remote())
                else {
                    continue;
                };
                let pair = (self.name(index).to_owned(), name.clone());
                if from == index || host.facts.is_none() || self.no_peer.contains_key(&pair) {
                    continue;
                }
                let row = saved
                    .iter()
                    .find(|row| row.host == *name && row.key == key && !row.evicting);
                if let Some(row) = row {
                    let peer = Peer {
                        host: name.clone(),
                        copy: PeerCopy {
                            address: address.clone(),
                            program: crate::host::shell_program(&xs),
                            path: row.path.clone(),
                            limit: pace.lowest(remote.pace()),
                        },
                    };
                    found.insert((index, key.clone()), Source::Peer(peer));
                    soon = false;
                    break;
                }
                // Of machines that wait for each other, the first in the list goes ahead.
                soon |= self
                    .staging
                    .get(&from)
                    .and_then(|stages| stages.get(&key))
                    .is_some_and(|stage| match stage.progress {
                        Staging::Preparing => false,
                        Staging::Ready => from < index,
                        Staging::Copying { .. } | Staging::Checking(_) => true,
                    });
            }
            if soon {
                found.insert((index, key), Source::Soon);
            }
        }
        Ok(found)
    }
}
