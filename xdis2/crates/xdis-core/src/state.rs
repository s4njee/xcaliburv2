//! Job and task states and the moves allowed between them (plan.md §4.3). The ledger refuses any
//! other move, so a bug shows up as an error, not as a job in an impossible state.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

macro_rules! names {
    ($ty:ident { $($variant:ident => $name:literal),+ $(,)? }) => {
        impl $ty {
            pub const ALL: &[$ty] = &[$($ty::$variant),+];
            pub fn as_str(self) -> &'static str {
                match self { $($ty::$variant => $name),+ }
            }
        }
        impl fmt::Display for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
        impl FromStr for $ty {
            type Err = String;
            fn from_str(s: &str) -> Result<Self, String> {
                match s { $($name => Ok($ty::$variant),)+ other => Err(format!("unknown {}: {other:?}", stringify!($ty))) }
            }
        }
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Added,
    Preparing,
    Ready,
    Open,
    Muxing,
    Published,
    Failed,
    Stopped,
    Withdrawn,
}

names!(JobState {
    Added => "added",
    Preparing => "preparing",
    Ready => "ready",
    Open => "open",
    Muxing => "muxing",
    Published => "published",
    Failed => "failed",
    Stopped => "stopped",
    Withdrawn => "withdrawn",
});

impl JobState {
    pub fn is_final(self) -> bool {
        matches!(self, JobState::Published | JobState::Withdrawn)
    }

    pub fn can_move_to(self, to: JobState) -> bool {
        use JobState::*;
        match (self, to) {
            (a, b) if a == b => false,
            (Published | Withdrawn, _) => false,
            // Preparing happens ahead of opening; a job may also open without it.
            (Added, Preparing | Ready | Open)
            | (Preparing, Ready | Open)
            | (Ready, Preparing | Open) => true,
            (Open, Muxing) | (Muxing, Published) => true,
            // A matching existing receipt or the recovery of an outstanding publish intent.
            (Added | Preparing | Ready | Open | Failed | Stopped, Published) => true,
            // Stopping, failing and withdrawing from anywhere live; a stopped or failed job opens again.
            (_, Failed | Stopped | Withdrawn) => true,
            (Failed | Stopped, Added | Open) => true,
            (Muxing, Open) => true,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Planned,
    Leased,
    Running,
    /// The result is on the coordinator, not yet checked.
    Returned,
    Verified,
    Failed,
}

names!(TaskState {
    Planned => "planned",
    Leased => "leased",
    Running => "running",
    Returned => "returned",
    Verified => "verified",
    Failed => "failed",
});

impl TaskState {
    pub fn can_move_to(self, to: TaskState) -> bool {
        use TaskState::*;
        matches!(
            (self, to),
            (Planned, Leased)
                | (Leased, Running)
                | (Running, Returned)
                | (Returned, Verified)
                // Lost, cancelled or failed with attempts left: back in the queue.
                | (Leased | Running | Returned, Planned)
                | (Leased | Running | Returned, Failed)
                // A failed job's tasks are tried again when the job is.
                | (Failed, Planned)
                // A verified result that vanished from scratch is made again.
                | (Verified, Planned)
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Index,
    Encode,
    Audio,
    Subs,
    Mux,
}

names!(TaskKind {
    Index => "index",
    Encode => "encode",
    Audio => "audio",
    Subs => "subs",
    Mux => "mux",
});

/// Why a task failed, which decides whether it is tried again (legacy plan.md E5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureClass {
    /// Might work next time: a full disk, a lost connection, a timeout.
    Transient,
    /// The input is the problem.
    Deterministic,
    /// This host lacks a tool.
    Capability,
}

names!(FailureClass {
    Transient => "transient",
    Deterministic => "deterministic",
    Capability => "capability",
});

impl FailureClass {
    /// How many attempts a task gets for failures of this class.
    pub fn attempts(self) -> u32 {
        match self {
            FailureClass::Transient => 5,
            FailureClass::Deterministic => 2,
            FailureClass::Capability => 3,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for s in JobState::ALL {
            assert_eq!(s.as_str().parse::<JobState>().unwrap(), *s);
        }
        for s in TaskState::ALL {
            assert_eq!(s.as_str().parse::<TaskState>().unwrap(), *s);
        }
        for k in TaskKind::ALL {
            assert_eq!(k.as_str().parse::<TaskKind>().unwrap(), *k);
        }
    }

    #[test]
    fn only_the_documented_moves() {
        use JobState::*;
        assert!(Added.can_move_to(Open));
        assert!(Open.can_move_to(Muxing));
        assert!(Muxing.can_move_to(Published));
        assert!(!Published.can_move_to(Open));
        assert!(!Added.can_move_to(Muxing));
        assert!(Stopped.can_move_to(Open));
        assert!(!Open.can_move_to(Open));
        use TaskState as T;
        assert!(T::Planned.can_move_to(T::Leased));
        assert!(!T::Planned.can_move_to(T::Verified));
        assert!(T::Running.can_move_to(T::Planned));
        assert!(!T::Verified.can_move_to(T::Failed));
    }
}
