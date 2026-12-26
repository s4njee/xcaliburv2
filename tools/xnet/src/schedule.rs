//! The scheduling class a measuring process is running under.
//!
//! Link tests are only meaningful at normal priority; an idle-class shell or a positive nice
//! value can halve the measured throughput (see `xsh/tuning-notes.md`). Linux exposes both
//! values in `/proc/PID/stat`; elsewhere the reading is simply missing.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleInfo {
    /// The nice value (field 19 of `/proc/PID/stat`).
    pub nice: i32,
    /// The Linux scheduling policy number (field 41): 0 is the normal time-sharing class.
    pub policy: i32,
    pub policy_name: String,
    /// True when this is not the normal class or has been niced below normal.
    pub lower_priority: bool,
}

impl ScheduleInfo {
    pub fn is_normal(&self) -> bool {
        !self.lower_priority
    }

    /// A warning for a test report when the process is not at normal priority.
    pub fn warning(&self, who: &str) -> Option<String> {
        self.lower_priority.then(|| {
            let detail = if self.policy != 0 {
                format!(
                    "scheduling policy {} ({})",
                    self.policy_name, self.policy
                )
            } else {
                format!("nice {}", self.nice)
            };
            format!(
                "{who} is running at {detail}, below normal priority; throughput may be lower than the link allows. Run the test from a normal terminal (nice 0, policy OTHER) or via systemd-run --user --pipe --wait."
            )
        })
    }
}

pub fn policy_name(policy: i32) -> String {
    match policy {
        0 => "OTHER".into(),
        1 => "FIFO".into(),
        2 => "RR".into(),
        3 => "BATCH".into(),
        5 => "IDLE".into(),
        6 => "DEADLINE".into(),
        other => format!("POLICY_{other}"),
    }
}

/// Parse nice and policy from a Linux `/proc/PID/stat` line. The command name can contain
/// spaces and parentheses, so fields are counted after the final `)`.
pub fn parse_proc_stat_schedule(stat: &str) -> Option<ScheduleInfo> {
    let close = stat.rfind(')')?;
    let fields: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    let nice: i32 = fields.get(16)?.parse().ok()?;
    let policy: i32 = fields.get(38)?.parse().ok()?;
    let lower_priority = policy == 5 || policy == 3 || policy == 6 || (policy == 0 && nice > 0);
    Some(ScheduleInfo {
        nice,
        policy,
        policy_name: policy_name(policy),
        lower_priority,
    })
}

#[cfg(target_os = "linux")]
pub fn current() -> Option<ScheduleInfo> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    parse_proc_stat_schedule(&stat)
}

#[cfg(not(target_os = "linux"))]
pub fn current() -> Option<ScheduleInfo> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stat_with(nice: &str, policy: &str) -> String {
        // Fields after comm: state(3) ... starttime(22, index 19) ... nice(19, index 16),
        // policy(41, index 38). Build 39 fields after the name.
        let mut fields = vec!["S"; 39];
        fields[16] = nice;
        fields[38] = policy;
        format!("123 (a ) weird name) {}", fields.join(" "))
    }

    #[test]
    fn normal_and_lower_classes() {
        let normal = parse_proc_stat_schedule(&stat_with("0", "0")).unwrap();
        assert!(normal.is_normal());
        assert_eq!(normal.policy_name, "OTHER");
        assert!(normal.warning("xnet").is_none());

        let niced = parse_proc_stat_schedule(&stat_with("16", "0")).unwrap();
        assert!(niced.lower_priority);
        assert!(niced.warning("local end").unwrap().contains("nice 16"));

        let idle = parse_proc_stat_schedule(&stat_with("0", "5")).unwrap();
        assert!(idle.lower_priority);
        assert!(idle.warning("peer").unwrap().contains("IDLE"));

        assert!(parse_proc_stat_schedule("bad").is_none());
    }
}
