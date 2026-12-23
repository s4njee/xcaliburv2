//! Frames and bytes of each queue, from the ledger's sizes and the live progress of open jobs.

use std::collections::BTreeMap;

use xdis_core::{TaskKind, TaskState};
use xdis_store::EncodedJob;
use xdis_wire::{MonitorJob, QueueTotals};

/// An unfinished job counts the share of its source that its encoded frames stand for.
pub fn by_queue(
    jobs: &[EncodedJob],
    live: &BTreeMap<i64, MonitorJob>,
) -> BTreeMap<String, QueueTotals> {
    let mut queues = BTreeMap::<String, QueueTotals>::new();
    for job in jobs {
        let totals = queues.entry(job.queue.clone()).or_default();
        totals.total_frames += job.total_frames;
        if let Some(size) = job.published_bytes {
            totals.frames += job.total_frames;
            totals.input_bytes += job.source_bytes;
            totals.output_bytes += size;
            totals.finished_ms = totals.finished_ms.max(job.ended_ms);
            continue;
        }
        let Some(live) = live.get(&job.id) else {
            continue;
        };
        let frames = live.view.frames.min(job.total_frames);
        let writing: u64 = live
            .tasks
            .iter()
            .filter(|task| task.kind == TaskKind::Encode && task.state == TaskState::Running)
            .filter_map(|task| task.progress.as_ref().map(|progress| progress.bytes))
            .sum();
        totals.frames += frames;
        totals.input_bytes += (u128::from(job.source_bytes) * u128::from(frames)
            / u128::from(job.total_frames.max(1))) as u64;
        totals.output_bytes += job.verified_bytes + writing;
        totals.estimated |= frames > 0;
    }
    queues
}

#[cfg(test)]
mod tests {
    use super::*;
    use xdis_core::JobState;
    use xdis_wire::{JobView, MonitorTask, Progress};

    #[test]
    fn unfinished_jobs_count_the_encoded_share_of_their_source() {
        let job = |id, published_bytes, verified_bytes| EncodedJob {
            id,
            queue: "tv".into(),
            total_frames: 100,
            source_bytes: 1000,
            published_bytes,
            verified_bytes,
            ended_ms: published_bytes.map(|_| id * 1000),
        };
        let open = MonitorJob {
            view: JobView {
                id: 2,
                title: "T".into(),
                queue: "tv".into(),
                state: JobState::Open,
                error: None,
                verified: 1,
                chunks: 4,
                frames: 40,
                total_frames: 100,
                fps: 5.0,
                oversize: None,
            },
            xq_id: None,
            xq_state: None,
            order: 0,
            episode: None,
            output: "/out.mkv".into(),
            eta_seconds: None,
            tasks: vec![MonitorTask {
                id: 1,
                ordinal: 1,
                kind: TaskKind::Encode,
                state: TaskState::Running,
                host: None,
                progress: Some(Progress {
                    frames: 15,
                    bytes: 30,
                    ..Progress::default()
                }),
            }],
            sources: BTreeMap::new(),
            transfers: Vec::new(),
        };
        let live = BTreeMap::from([(2, open)]);
        let published = job(1, Some(200), 0);
        assert_eq!(
            by_queue(std::slice::from_ref(&published), &live)["tv"],
            QueueTotals {
                frames: 100,
                total_frames: 100,
                input_bytes: 1000,
                output_bytes: 200,
                estimated: false,
                finished_ms: Some(1000),
            }
        );
        assert_eq!(
            by_queue(&[published, job(2, None, 70), job(3, None, 0)], &live)["tv"],
            QueueTotals {
                frames: 140,
                total_frames: 300,
                input_bytes: 1400,
                output_bytes: 300,
                estimated: true,
                finished_ms: Some(1000),
            }
        );
    }
}
