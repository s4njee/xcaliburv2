//! Traces for OpenTelemetry (DMN-6): a span for each job that ended, with one
//! in it for each of its phases, as OTLP in JSON.

use crate::notify::{Notifier, curl};
use jiff::Timestamp;
use serde_json::{Value, json};
use xb_core::engine::host_name;
use xb_proto::{Job, State};

/// When each phase of a job began.
pub type Phases = Vec<(String, Timestamp)>;

pub fn send(notifier: &Notifier, url: &str, job: &Job, phases: &Phases) {
    let body = body(job, phases, &mut random).to_string();
    let url = url.to_owned();
    notifier.post("the collector of traces".into(), move || {
        let headers = ["Content-Type: application/json".to_owned()];
        curl(&url, &headers, Some(&body), &[])
    });
}

fn random(bytes: usize) -> String {
    let mut id = vec![0; bytes];
    // Traces with the same ID are no harm to a backup.
    let _ = getrandom::fill(&mut id);
    id.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn text(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

fn number(key: &str, value: u64) -> Value {
    // 64-bit numbers are text in this format.
    json!({"key": key, "value": {"intValue": value.to_string()}})
}

fn body(job: &Job, phases: &Phases, id: &mut dyn FnMut(usize) -> String) -> Value {
    let nanos = |time: Timestamp| time.as_nanosecond().to_string();
    let parse = |time: &str| time.parse::<Timestamp>().ok();
    let end = job.finished.as_deref().and_then(parse);
    let end = end.unwrap_or_else(Timestamp::now);
    let start = parse(&job.started).unwrap_or(end);
    let (trace, root) = (id(16), id(8));
    let progress = &job.progress;
    let mut attributes = vec![
        number("xxbackup.job", job.id),
        text("xxbackup.repository", &job.repository),
        number("xxbackup.entries", progress.entries),
        number("xxbackup.read_bytes", progress.read),
        number("xxbackup.written_bytes", progress.written),
        number("xxbackup.deduplicated_bytes", progress.saved),
        number("xxbackup.failed_entries", job.failed),
        number("xxbackup.warnings", job.warnings),
    ];
    for (key, value) in [
        ("xxbackup.plan", &job.plan),
        ("xxbackup.snapshot", &job.snapshot),
    ] {
        attributes.extend(value.as_ref().map(|value| text(key, value)));
    }
    let status = match job.state {
        State::Succeeded | State::Partial => json!({"code": 1}),
        State::Cancelled => json!({"code": 0}),
        _ => json!({"code": 2, "message": job.error.as_deref().unwrap_or_default()}),
    };
    let mut spans = vec![json!({
        "traceId": trace,
        "spanId": root,
        "name": job.kind,
        "kind": 1,
        "startTimeUnixNano": nanos(start),
        "endTimeUnixNano": nanos(end),
        "attributes": attributes,
        "status": status,
    })];
    for (index, (name, begin)) in phases.iter().enumerate() {
        let until = phases.get(index + 1).map_or(end, |(_, next)| *next);
        spans.push(json!({
            "traceId": trace,
            "spanId": id(8),
            "parentSpanId": root,
            "name": name,
            "kind": 1,
            "startTimeUnixNano": nanos(*begin),
            "endTimeUnixNano": nanos(until),
        }));
    }
    json!({"resourceSpans": [{
        "resource": {"attributes": [
            text("service.name", "xxbackupd"),
            text("service.version", env!("CARGO_PKG_VERSION")),
            text("host.name", &host_name()),
        ]},
        "scopeSpans": [{"scope": {"name": "xxbackupd"}, "spans": spans}],
    }]})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::tests::job;

    #[test]
    fn a_job_and_its_phases() {
        let time = |text: &str| text.parse::<Timestamp>().unwrap();
        let phases = vec![
            ("scanning".to_owned(), time("2026-12-25T10:00:01Z")),
            ("storing".to_owned(), time("2026-12-25T10:00:03Z")),
        ];
        let mut count = 0;
        let mut id = |bytes: usize| {
            count += 1;
            format!("{count:0width$x}", width = bytes * 2)
        };
        let mut failed = job("backup", State::Failed);
        failed.error = Some("the disk is full".into());
        let body = body(&failed, &phases, &mut id);
        let spans = body["resourceSpans"][0]["scopeSpans"][0]["spans"]
            .as_array()
            .unwrap();
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0]["traceId"], "00000000000000000000000000000001");
        assert_eq!(spans[0]["status"]["message"], "the disk is full");
        assert_eq!(spans[0]["endTimeUnixNano"], "1798192890000000000");
        assert_eq!(spans[1]["parentSpanId"], spans[0]["spanId"]);
        assert_eq!(spans[1]["endTimeUnixNano"], spans[2]["startTimeUnixNano"]);
        assert_eq!(spans[2]["endTimeUnixNano"], spans[0]["endTimeUnixNano"]);
        assert_eq!(random(16).len(), 32);
    }
}
