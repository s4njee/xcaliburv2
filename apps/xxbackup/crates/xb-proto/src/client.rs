use crate::{
    Call, Failure, FailureKind, Line, Message, Push, Reply, VERSION, Welcome, read_line, write_line,
};
use serde::de::DeserializeOwned;
use std::collections::VecDeque;
use std::io::{self, BufReader};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

/// Names the socket in place of the usual ones.
const VARIABLE: &str = "XXB_DAEMON_SOCKET";

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    /// There is no daemon, or it is gone.
    Io(io::Error),
    Refused(Failure),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => write!(f, "{error}"),
            Self::Refused(failure) => f.write_str(&failure.message),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Where the daemon of the computer or of this user listens.
pub fn socket(system: bool) -> Option<PathBuf> {
    let set = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(path) = set(VARIABLE) {
        return Some(path.into());
    }
    if system {
        return Some("/run/xxbackup/daemon.sock".into());
    }
    let base = match set("XDG_RUNTIME_DIR") {
        Some(directory) => PathBuf::from(directory),
        // macOS has no such directory, and that of the home is as private.
        None => Path::new(&set("HOME")?).join(".cache"),
    };
    Some(base.join("xxbackup/daemon.sock"))
}

/// A connection that waits for each answer.
pub struct Client {
    input: BufReader<UnixStream>,
    output: UnixStream,
    next: u64,
    /// What came while an answer was awaited.
    pushed: VecDeque<Push>,
    pub welcome: Welcome,
}

impl Client {
    /// `name` tells the daemon's log who this is.
    pub fn connect(path: &Path, name: &str) -> Result<Self> {
        let output = UnixStream::connect(path)?;
        let mut client = Self {
            input: BufReader::new(output.try_clone()?),
            output,
            next: 1,
            pushed: VecDeque::new(),
            welcome: Welcome {
                version: 0,
                server: String::new(),
                system: false,
            },
        };
        client.welcome = client.call(Call::Hello {
            version: VERSION,
            client: name.into(),
        })?;
        Ok(client)
    }

    fn line(&mut self) -> Result<Line> {
        match read_line(&mut self.input)? {
            Some(line) => Ok(line.map_err(io::Error::from)?),
            None => Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
        }
    }

    pub fn call<T: DeserializeOwned>(&mut self, call: Call) -> Result<T> {
        let id = self.next;
        self.next += 1;
        write_line(&mut self.output, &Message { id, call })?;
        loop {
            match self.line()? {
                Line::Push(push) => self.pushed.push_back(push),
                // Zero is about a line that made no sense, and this was the only one.
                Line::Reply(Reply {
                    id: of,
                    error,
                    result,
                }) if of == id || of == 0 => {
                    return match error {
                        Some(failure) => Err(Error::Refused(failure)),
                        None => serde_json::from_value(result).map_err(|error| {
                            Error::Refused(Failure {
                                kind: FailureKind::Version,
                                message: format!(
                                    "the answer of the daemon makes no sense: {error}"
                                ),
                            })
                        }),
                    };
                }
                Line::Reply(_) => {}
            }
        }
    }

    /// Wait for the next event, after [`Call::Subscribe`].
    pub fn push(&mut self) -> Result<Push> {
        loop {
            if let Some(push) = self.pushed.pop_front() {
                return Ok(push);
            }
            if let Line::Push(push) = self.line()? {
                return Ok(push);
            }
        }
    }

    /// Closes the connection from another thread, which ends a wait in `push`.
    pub fn closer(&self) -> io::Result<impl Fn() + Send + 'static> {
        let output = self.output.try_clone()?;
        Ok(move || drop(output.shutdown(std::net::Shutdown::Both)))
    }
}
