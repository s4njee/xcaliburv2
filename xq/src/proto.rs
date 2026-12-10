//! What the client and the daemon say to each other: one JSON request line, one JSON response line,
//! over the daemon's Unix socket.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ledger::{Group, Job, NewJob};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Ping,
    Add {
        job: NewJob,
    },
    List,
    Get {
        id: i64,
    },
    /// No ids: stop starting jobs in `group`, or in every group. Ids: SIGSTOP those jobs.
    Pause {
        ids: Vec<i64>,
        group: Option<String>,
    },
    Resume {
        ids: Vec<i64>,
        group: Option<String>,
    },
    Kill {
        ids: Vec<i64>,
        all: bool,
    },
    Restart {
        ids: Vec<i64>,
    },
    Remove {
        ids: Vec<i64>,
    },
    /// Removes succeeded jobs, or with `all` every finished one.
    Clean {
        all: bool,
    },
    Parallel {
        group: String,
        slots: u32,
    },
    Shutdown {
        force: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Response {
    Pong {
        pid: u32,
        version: String,
    },
    Added {
        id: i64,
    },
    Queue {
        jobs: Vec<Job>,
        groups: Vec<Group>,
        hosts: Vec<HostLoad>,
        logs: PathBuf,
    },
    Job {
        job: Box<Job>,
        log: PathBuf,
    },
    /// Done; what happened, in a line each.
    Done {
        lines: Vec<String>,
    },
    Error {
        message: String,
        code: i32,
    },
}

/// A host from hosts.toml that xq may use, and how busy xq keeps it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostLoad {
    pub name: String,
    pub running: u32,
    pub slots: u32,
}

pub fn send(stream: &mut UnixStream, message: &impl Serialize) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(message).map_err(std::io::Error::other)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    stream.flush()
}

pub fn receive<T: for<'de> Deserialize<'de>>(stream: &mut UnixStream) -> std::io::Result<T> {
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    if line.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "the daemon closed the connection",
        ));
    }
    serde_json::from_str(&line).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}
