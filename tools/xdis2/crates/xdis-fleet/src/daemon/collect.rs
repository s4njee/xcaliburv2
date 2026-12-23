//! Collection acknowledgements keep a task live until the selected mux host has checked
//! and durably linked its artifact.

use super::*;
use crate::transfer::PullFile;

pub(super) struct PendingImport {
    pub origin: usize,
    pub target: usize,
    pub file: PullFile,
    pub uploaded: bool,
    pub sent: Option<(u64, Instant)>,
}

impl Coordinator {
    pub(super) fn mux_index(&self, job: i64) -> Result<Option<usize>> {
        self.store
            .mux_host(job)?
            .map(|name| {
                self.hosts
                    .iter()
                    .position(|host| host.target.defaults.name == name)
                    .with_context(|| format!("job {job} is collected at unknown mux host {name}"))
            })
            .transpose()
    }

    pub(super) fn can_collect(&self, index: usize) -> bool {
        self.hosts[index]
            .facts
            .as_ref()
            .is_some_and(|facts| facts.remote_mux)
    }

    pub(super) fn send_collections(&mut self) -> Result<()> {
        let mut stale = Vec::new();
        for (&lease, item) in &self.imports {
            if self.current(item.origin, lease)?.is_none()
                || self.store.job(lease.job)?.state.is_final()
            {
                stale.push(lease);
            }
        }
        for lease in stale {
            self.imports.remove(&lease);
        }
        for item in self.imports.values_mut() {
            let host = &self.hosts[item.target];
            if !host.facts.as_ref().is_some_and(|facts| facts.remote_mux)
                || item.sent.is_some_and(|(generation, sent)| {
                    generation == host.generation && sent.elapsed() < LEASE_GRACE
                })
            {
                continue;
            }
            if host
                .send(AgentRequest::Collect {
                    input: item.file.input,
                    size: item.file.manifest.size,
                    xxh3: item.file.manifest.xxh3.clone(),
                    uploaded: item.uploaded,
                })
                .is_ok()
            {
                item.sent = Some((host.generation, Instant::now()));
            }
        }
        Ok(())
    }

    pub(super) fn collected(
        &mut self,
        host: usize,
        lease: Lease,
        error: Option<String>,
    ) -> Result<()> {
        if self
            .imports
            .get(&lease)
            .is_none_or(|item| item.target != host)
        {
            return Ok(());
        }
        let item = self.imports.remove(&lease).expect("known collection");
        let Some(task) = self.current(item.origin, lease)? else {
            return Ok(());
        };
        if let Some(error) = error {
            return self.retry_pull(
                item.origin,
                item.file,
                &task,
                true,
                anyhow::anyhow!("collection: {error}"),
            );
        }
        let target = &self.hosts[host];
        let Some(facts) = &target.facts else {
            return Ok(());
        };
        let layout = Layout {
            root: facts.scratch_root.clone(),
        };
        let path = layout
            .collected(task.job, task.id, task.epoch, task.kind)
            .context("invalid collected result")?;
        let artifact = Artifact {
            host: target.target.defaults.name.clone(),
            path,
            size: item.file.manifest.size,
            xxh3: item.file.manifest.xxh3,
        };
        self.store.event(
            "transfer",
            Some(task.job),
            &json!({
                "host":artifact.host, "task":task.id, "direction":"collect", "bytes":artifact.size,
                "mode": if item.uploaded { "upload" } else { "hardlink" },
            }),
        )?;
        self.verify_artifact(task, Some(artifact))?;
        Ok(())
    }

    pub(super) fn collection_busy(&mut self, host: usize, lease: Lease) {
        if let Some(item) = self.imports.get_mut(&lease)
            && item.target == host
        {
            item.sent = None;
        }
    }

    pub(super) fn collected_inputs(&self, host: usize, job: i64) -> Result<Vec<MuxInput>> {
        let facts = self.hosts[host]
            .facts
            .as_ref()
            .filter(|facts| facts.remote_mux)
            .context("mux host requires an agent with artifact collection support")?;
        let name = &self.hosts[host].target.defaults.name;
        let layout = Layout {
            root: facts.scratch_root.clone(),
        };
        self.store
            .tasks(job)?
            .into_iter()
            .filter(|task| {
                matches!(
                    task.kind,
                    TaskKind::Encode | TaskKind::Audio | TaskKind::Subs
                )
            })
            .map(|task| {
                let saved = self
                    .store
                    .artifact(task.id)?
                    .context("missing verified mux input")?;
                let expected = layout
                    .collected(job, task.id, task.epoch, task.kind)
                    .context("invalid mux input")?;
                ensure!(
                    task.state == TaskState::Verified
                        && saved.host == *name
                        && saved.path == expected,
                    "task {} is missing from the collection on {name}",
                    task.id
                );
                Ok(MuxInput {
                    lease: lease_of(&task),
                    kind: task.kind,
                    ordinal: task.ordinal,
                })
            })
            .collect()
    }
}
