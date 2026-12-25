//! What xtop knows of each drive and of who uses it.
use crate::model::ProcessId;
use serde::{Deserialize, Serialize};
use std::fmt;

/// One drive, in the list of drives.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Drive {
    /// The name that stays the same after a restart.
    pub id: String,
    /// The kernel's name, such as `sda`.
    pub name: String,
    pub model: String,
    pub bus: String,
    pub rotates: Option<bool>,
    pub size: Option<u64>,
    /// The pool or array it is in, with other drives.
    pub pool: Option<String>,
    /// What is on it: pools and where file systems are mounted.
    pub holds: Vec<String>,
    /// Percent of the time with a request under way.
    pub busy: Option<f64>,
    /// Bytes a second.
    pub read: Option<f64>,
    pub write: Option<f64>,
    /// Requests a second.
    pub requests: Option<f64>,
    /// Milliseconds a request took on average, waiting included.
    pub wait_ms: Option<f64>,
    /// Requests under way on average.
    pub queue: Option<f64>,
    pub temperature_c: Option<f64>,
    /// The last minute: percent busy, or KiB a second where the system doesn't say how busy.
    pub history: Vec<Option<u64>>,
}

impl Drive {
    /// Busier drives come first. Where the system doesn't say, throughput decides.
    pub fn load(&self) -> f64 {
        let bytes = self.read.unwrap_or(0.0) + self.write.unwrap_or(0.0);
        self.busy.unwrap_or(0.0) + bytes / 1e15
    }

    /// `tank`, `/ and 2 more`, or the drive's own name if nothing is known to be on it.
    pub fn title(&self) -> String {
        match self.pool.as_ref().or(self.holds.first()) {
            Some(first) if self.pool.is_none() && self.holds.len() > 1 => {
                format!("{first} and {} more", self.holds.len() - 1)
            }
            Some(first) => first.clone(),
            None => self.name.clone(),
        }
    }
}

/// Which drive to look into, and which process's files on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Order {
    /// A [`Drive::id`], or `pool:` and a pool's name.
    pub target: String,
    pub process: Option<ProcessId>,
}

impl fmt::Display for Order {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ProcessId { pid, started } = self.process.unwrap_or_default();
        write!(f, "{pid} {started} {}", self.target)
    }
}

impl std::str::FromStr for Order {
    type Err = ();
    fn from_str(text: &str) -> Result<Self, ()> {
        let mut parts = text.splitn(3, ' ');
        let mut part = || parts.next().ok_or(());
        let pid = part()?.parse().map_err(|_| ())?;
        let started = part()?.parse().map_err(|_| ())?;
        let target = part()?;
        if target.is_empty() || target.len() > 1024 || target.contains(char::is_control) {
            return Err(());
        }
        Ok(Self {
            target: target.into(),
            process: (pid != 0).then_some(ProcessId { pid, started }),
        })
    }
}

/// Who uses a drive.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Users {
    /// The [`Order::target`] this answers.
    pub target: String,
    pub groups: Vec<Group>,
    /// What cannot be seen here.
    pub notes: Vec<String>,
    /// The files of the process that was asked for.
    pub process: Option<ProcessId>,
    pub files: Vec<OpenFile>,
}

/// A service or an app.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Group {
    pub name: String,
    /// Its rate on this drive, counted by the kernel. Without one, its processes only have files
    /// open there and read or write somewhere.
    pub read: Option<f64>,
    pub write: Option<f64>,
    pub processes: Vec<User>,
}

impl Group {
    pub fn measured(&self) -> bool {
        self.read.is_some()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    pub id: ProcessId,
    pub name: String,
    /// How many files it has open on the drive.
    pub files: u32,
    /// Bytes a second it reads and writes, on all drives together.
    pub io: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenFile {
    pub path: String,
    pub position: u64,
    /// How fast the position moves, in bytes a second. None at the first look, and when it went
    /// back.
    pub speed: Option<f64>,
}

/// A made-up machine with a pool, for `--fixture`.
pub fn fixture() -> (Vec<Drive>, Option<Users>) {
    let mib = 1048576.0;
    let mut drives = vec![Drive {
        id: "nvme-Example_SSD_2TB_A1".into(),
        name: "nvme0n1".into(),
        model: "Example SSD 2TB".into(),
        bus: "NVMe".into(),
        rotates: Some(false),
        size: Some(2_000_398_934_016),
        holds: vec!["/".into(), "/boot".into(), "swap".into()],
        busy: Some(12.0),
        read: Some(18.4 * mib),
        write: Some(6.1 * mib),
        requests: Some(812.0),
        wait_ms: Some(0.2),
        queue: Some(0.2),
        temperature_c: Some(44.0),
        ..Drive::default()
    }];
    for (n, busy) in [(0, 97.0), (1, 41.0), (2, 38.0)] {
        drives.push(Drive {
            id: format!("ata-Example_HDD_18TB_B{n}"),
            name: format!("sd{}", ["a", "b", "c"][n]),
            model: "Example HDD 18TB".into(),
            bus: "SATA".into(),
            rotates: Some(true),
            size: Some(18_000_207_937_536),
            pool: Some("tank".into()),
            holds: vec!["tank".into()],
            busy: Some(busy),
            read: Some(2.1 * mib),
            write: Some(7.8 * mib),
            requests: Some(140.0),
            wait_ms: Some(busy / 2.0),
            queue: Some(busy / 40.0),
            temperature_c: Some(38.0 + n as f64),
            ..Drive::default()
        });
    }
    for (seed, drive) in drives.iter_mut().enumerate() {
        let busy = drive.busy.unwrap_or(0.0) as u64;
        let mut history = crate::model::series(60, seed as u64 * 5, busy.max(10));
        history[59] = busy;
        drive.history = history.into_iter().map(Some).collect();
    }
    let user = |pid, i: u64, name: &str, files, io| User {
        id: ProcessId {
            pid,
            started: 1_700_000_000 + i,
        },
        name: name.into(),
        files,
        io,
    };
    let users = Users {
        target: "pool:tank".into(),
        groups: vec![
            Group {
                name: "app-terminal.scope".into(),
                read: Some(0.0),
                write: Some(23.4 * mib),
                processes: vec![user(4281, 0, "cargo", 2, 4.7 * mib)],
            },
            Group {
                name: "photolibraryd.service".into(),
                processes: vec![user(1138, 10, "photolibraryd", 14, 0.7 * mib)],
                ..Group::default()
            },
        ],
        notes: vec!["3 processes of other users cannot be looked into".into()],
        process: Some(ProcessId {
            pid: 4281,
            started: 1_700_000_000,
        }),
        files: vec![
            OpenFile {
                path: "/tank/build/target/debug/deps/libexample.rlib".into(),
                position: 48 << 20,
                speed: Some(4.6 * mib),
            },
            OpenFile {
                path: "/tank/build/target/.cargo-lock".into(),
                position: 0,
                speed: Some(0.0),
            },
        ],
    };
    (drives, Some(users))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_order_survives_the_way_to_another_machine() {
        for order in [
            Order {
                target: "ata-WDC WD180 x".into(),
                process: None,
            },
            Order {
                target: "pool:tank".into(),
                process: Some(ProcessId {
                    pid: 7,
                    started: 12,
                }),
            },
        ] {
            assert_eq!(order.to_string().parse(), Ok(order));
        }
        for bad in ["", "1 2", "1 2 ", "x 2 sda", "1 2 a\x1bb"] {
            assert_eq!(bad.parse::<Order>(), Err(()), "{bad:?}");
        }
    }
}
