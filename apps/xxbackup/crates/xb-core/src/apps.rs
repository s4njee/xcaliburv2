//! Databases and container volumes (BAK-10). The programs that belong to an
//! application write what it has to a pipe, which goes into the snapshot next
//! to the files. A recipe that fails prevents the snapshot, because a backup
//! without the database looks like one with it.

use crate::backup::{Feeding, Piece};
use crate::job::{Error, JobPath, Result, is_default};
use crate::process::{self, Ending};
use rusqlite::{Connection, OpenFlags, backup};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

/// Where all of it is in a snapshot.
pub const ROOT: &str = "xxbackup-apps";
/// For commands that only ask. A dump may take as long as it wants.
const TIMEOUT: Duration = Duration::from_secs(120);
/// Pages that SQLite copies between two looks at whether to go on.
const PAGES: i32 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// `pg_dumpall --globals-only` and `pg_dump -Fc` for each database.
    Postgres,
    /// `mariadb-dump` or `mysqldump` for each database.
    Mysql,
    /// A copy of the file as SQLite's own `.backup` makes it.
    Sqlite,
    /// The volumes of a container, which stands still for as long.
    Container,
}

impl std::str::FromStr for Kind {
    type Err = String;
    fn from_str(text: &str) -> std::result::Result<Self, String> {
        match text {
            "postgres" | "postgresql" => Ok(Self::Postgres),
            "mysql" | "mariadb" => Ok(Self::Mysql),
            "sqlite" => Ok(Self::Sqlite),
            "container" => Ok(Self::Container),
            _ => Err(format!(
                "`{text}` is not postgres, mysql, sqlite or container"
            )),
        }
    }
}

/// An application to back up.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    pub kind: Kind,
    /// Its directory in the snapshot. Unless given the container's name, or
    /// the kind.
    #[serde(default, skip_serializing_if = "is_default")]
    pub name: Option<String>,
    /// All that the server has unless given.
    #[serde(default, skip_serializing_if = "is_default")]
    pub databases: Vec<String>,
    /// The database files of SQLite.
    #[serde(default, skip_serializing_if = "is_default")]
    pub files: Vec<JobPath>,
    /// The container with the volumes, or the one to run the server's own
    /// programs in.
    #[serde(default, skip_serializing_if = "is_default")]
    pub container: Option<String>,
    /// `docker` unless given, or `podman`.
    #[serde(default, skip_serializing_if = "is_default")]
    pub engine: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub user: Option<String>,
    /// The option file of MySQL with the password. PostgreSQL has `~/.pgpass`.
    #[serde(default, skip_serializing_if = "is_default")]
    pub config: Option<String>,
}

impl App {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            name: None,
            databases: Vec::new(),
            files: Vec::new(),
            container: None,
            engine: None,
            host: None,
            port: None,
            user: None,
            config: None,
        }
    }

    pub fn name(&self) -> &str {
        let name = self.name.as_deref().or(self.container.as_deref());
        name.unwrap_or(match self.kind {
            Kind::Postgres => "postgres",
            Kind::Mysql => "mysql",
            Kind::Sqlite => "sqlite",
            Kind::Container => "container",
        })
    }

    /// Its place in the snapshot.
    fn tree(&self) -> PathBuf {
        Path::new(ROOT).join(self.name())
    }

    /// Find what does not fit together. Gives the setting and what is wrong.
    pub fn check(&self) -> std::result::Result<(), (&'static str, String)> {
        use Kind::*;
        let server = matches!(self.kind, Postgres | Mysql);
        let given = [
            ("databases", !self.databases.is_empty(), server),
            ("files", !self.files.is_empty(), self.kind == Sqlite),
            ("container", self.container.is_some(), self.kind != Sqlite),
            ("engine", self.engine.is_some(), self.container.is_some()),
            ("host", self.host.is_some(), server),
            ("port", self.port.is_some(), server),
            ("user", self.user.is_some(), server),
            ("config", self.config.is_some(), self.kind == Mysql),
        ];
        for (setting, there, fits) in given {
            if there && !fits {
                return Err((setting, format!("{setting} has no meaning here")));
            }
        }
        if self.kind == Sqlite && self.files.is_empty() {
            return Err(("files", "sqlite needs the files of the databases".into()));
        }
        if let Some(file) = self.files.iter().find(|file| !plain(&file.0)) {
            let message = format!("{} is not a path from the root", file.0.display());
            return Err(("files", message));
        }
        if self.kind == Container && self.container.is_none() {
            return Err(("container", "which container?".into()));
        }
        let engines = ["docker", "podman"];
        if self
            .engine
            .as_deref()
            .is_some_and(|it| !engines.contains(&it))
        {
            return Err(("engine", "it is docker or podman".into()));
        }
        // It would be read as an option.
        if self
            .container
            .as_deref()
            .is_some_and(|it| it.is_empty() || it.starts_with('-') || it.contains(':'))
        {
            return Err(("container", "this cannot be the name of a container".into()));
        }
        let name = self.name();
        if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
            return Err(("name", "this cannot be the name of a directory".into()));
        }
        Ok(())
    }

    /// A program of the server, run where the server is.
    fn tool(&self, program: &str) -> Command {
        let Some(container) = &self.container else {
            return Command::new(program);
        };
        // The images have the user and the password in variables, and they stay
        // in the container: not in arguments, which everybody can see.
        let script = match self.kind {
            Kind::Postgres => r#"export PGUSER="${PGUSER:-${POSTGRES_USER:-postgres}}"; exec "$@""#,
            _ => {
                r#"p="${MYSQL_PWD:-${MARIADB_ROOT_PASSWORD:-$MYSQL_ROOT_PASSWORD}}"; [ -z "$p" ] || export MYSQL_PWD="$p"; exec "$@""#
            }
        };
        let mut command = Command::new(self.engine());
        command.args(["exec", container, "sh", "-c", script, "sh", program]);
        command
    }

    fn engine(&self) -> &str {
        self.engine.as_deref().unwrap_or("docker")
    }

    fn connection(&self, command: &mut Command) {
        let port = self.port.map(|port| port.to_string());
        let host = (self.kind == Kind::Mysql).then_some("root");
        let user = self
            .user
            .as_deref()
            .or(host.filter(|_| self.container.is_some() && self.config.is_none()));
        let user_option = match self.kind {
            Kind::Postgres => "--username",
            _ => "--user",
        };
        for (option, value) in [
            ("--host", self.host.as_deref()),
            ("--port", port.as_deref()),
            (user_option, user),
        ] {
            if let Some(value) = value {
                command.arg(format!("{option}={value}"));
            }
        }
    }

    fn postgres(&self, program: &str) -> Command {
        let mut command = self.tool(program);
        // Nobody is there to type a password.
        command.arg("--no-password");
        self.connection(&mut command);
        command
    }

    fn mysql(&self, program: &str) -> Command {
        let mut command = self.tool(program);
        // This has to be the first.
        if let Some(config) = &self.config {
            command.arg(format!("--defaults-extra-file={config}"));
        }
        self.connection(&mut command);
        command.arg("--default-character-set=utf8mb4");
        command
    }

    /// What there is to store. This asks the servers and changes nothing.
    fn pieces(&self, notes: &Notes, cancelled: Check) -> Result<Vec<Piece>> {
        let tree = self.tree();
        match self.kind {
            Kind::Postgres => {
                let mut names = self.databases.clone();
                if names.is_empty() {
                    let mut ask = self.postgres("psql");
                    ask.args(["-XAtq", "--record-separator-zero", "--dbname=postgres"]);
                    ask.arg(
                        "--command=SELECT datname FROM pg_database \
                         WHERE datallowconn AND NOT datistemplate ORDER BY 1",
                    );
                    let found = process::output(&mut ask, "psql", TIMEOUT, cancelled)?;
                    let found = found.split(['\0']).map(|it| it.trim_end_matches('\n'));
                    names.extend(found.filter(|it| !it.is_empty()).map(str::to_owned));
                }
                let mut roles = self.postgres("pg_dumpall");
                roles.arg("--globals-only");
                let mut pieces = vec![dump(tree.join("globals.sql"), roles, "pg_dumpall")];
                for name in names {
                    let mut command = self.postgres("pg_dump");
                    // Compressed, no two dumps would have anything in common.
                    command.args(["--format=custom", "--compress=0"]);
                    let quoted = name.replace('\\', r"\\").replace('\'', r"\'");
                    command.arg(format!("--dbname=dbname='{quoted}'"));
                    let file = tree.join(file_name(&name, "dump"));
                    pieces.push(dump(file, command, &format!("pg_dump of {name}")));
                }
                Ok(pieces)
            }
            Kind::Mysql => {
                // The images of MariaDB no longer have the old names, and those
                // of MySQL never had the new ones.
                let mut version = self.tool("mariadb-dump");
                version.arg("--version");
                let new = process::output(&mut version, "mariadb-dump", TIMEOUT, cancelled);
                cancelled()?;
                let (client, dumper) = match new {
                    Ok(_) => ("mariadb", "mariadb-dump"),
                    Err(_) => ("mysql", "mysqldump"),
                };
                let mut names = self.databases.clone();
                if names.is_empty() {
                    let mut ask = self.mysql(client);
                    ask.args(["--batch", "--skip-column-names"]);
                    ask.arg(
                        "--execute=SELECT HEX(schema_name) FROM information_schema.schemata \
                         WHERE schema_name NOT IN \
                         ('information_schema', 'performance_schema', 'sys') ORDER BY 1",
                    );
                    let found = process::output(&mut ask, client, TIMEOUT, cancelled)?;
                    for line in found.lines() {
                        let name = hex::decode(line.trim()).ok();
                        let name = name.and_then(|name| String::from_utf8(name).ok());
                        names.push(name.ok_or_else(|| {
                            Error::invalid_request(format!(
                                "{client} gave a name that cannot be read"
                            ))
                        })?);
                    }
                }
                let mut pieces = Vec::new();
                for name in names {
                    let mut command = self.mysql(dumper);
                    command.args([
                        "--single-transaction",
                        "--quick",
                        "--routines",
                        "--events",
                        "--triggers",
                        "--hex-blob",
                        "--skip-dump-date",
                        "--databases",
                        "--",
                        &name,
                    ]);
                    let file = tree.join(file_name(&name, "sql"));
                    pieces.push(dump(file, command, &format!("{dumper} of {name}")));
                }
                Ok(pieces)
            }
            Kind::Sqlite => Ok(self
                .files
                .iter()
                .map(|file| {
                    let file = file.0.clone();
                    let inside = file.strip_prefix("/").unwrap_or(&file).to_owned();
                    Piece::file(
                        tree.join(inside),
                        Box::new(move |cancelled| sqlite(&file, cancelled)),
                    )
                })
                .collect()),
            Kind::Container => self.volumes(&tree, notes, cancelled),
        }
    }

    fn volumes(&self, tree: &Path, notes: &Notes, cancelled: Check) -> Result<Vec<Piece>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Mount {
            #[serde(rename = "Type")]
            kind: String,
            destination: PathBuf,
        }
        let engine = self.engine().to_owned();
        let container = self.container.clone().unwrap_or_default();
        let ask = |format: &str| {
            let mut ask = Command::new(&engine);
            ask.args(["inspect", "--type", "container", "--format", format]);
            process::output(ask.arg(&container), &engine, TIMEOUT, cancelled)
        };
        let mounts: Vec<Mount> = serde_json::from_str(&ask("{{json .Mounts}}")?)
            .map_err(|error| Error::invalid_request(format!("{engine} inspect: {error}")))?;
        let mut volumes: Vec<_> = mounts
            .into_iter()
            .filter(|mount| mount.kind == "volume" && plain(&mount.destination))
            .map(|mount| mount.destination)
            .collect();
        volumes.sort();
        if volumes.is_empty() {
            return Err(Error::invalid_request(format!(
                "the container {container} has no volumes"
            )));
        }
        let state = ask("{{.State.Running}} {{.State.Paused}}")?;
        let paused = Rc::new(RefCell::new(None));
        let runs = state.trim() == "true false";
        let mut pieces = Vec::new();
        for (index, volume) in volumes.iter().enumerate() {
            // One volume can be mounted inside another. It is not in the copy
            // of the outer one, or it is there twice, and the last one counts.
            let (engine, container) = (engine.clone(), container.clone());
            let (paused, notes) = (Rc::clone(&paused), Rc::clone(notes));
            let from = volume.clone();
            let last = index + 1 == volumes.len();
            let inside = volume.strip_prefix("/").unwrap_or(volume);
            pieces.push(Piece::tar(
                tree.join(inside),
                Box::new(move |cancelled| {
                    if runs && paused.borrow().is_none() {
                        let mut pause = Command::new(&engine);
                        pause.args(["pause", &container]);
                        // Also if the answer does not come any more.
                        *paused.borrow_mut() = Some(Paused {
                            engine: engine.clone(),
                            container: container.clone(),
                            notes,
                        });
                        process::output(
                            &mut pause,
                            &format!("{engine} pause"),
                            TIMEOUT,
                            cancelled,
                        )?;
                    }
                    let mut copy = Command::new(&engine);
                    let mut source = OsString::from(format!("{container}:"));
                    source.push(&from);
                    copy.arg("cp").arg(source).arg("-");
                    let (input, end) = process::pipe(&mut copy, &format!("{engine} cp"))?;
                    let end: Box<Ending> = Box::new(move |cancelled| {
                        end(cancelled)?;
                        if last {
                            paused.borrow_mut().take();
                        }
                        Ok(())
                    });
                    Ok((Box::new(input) as _, end))
                }),
            ));
        }
        Ok(pieces)
    }
}

type Check<'a> = &'a dyn Fn() -> Result<()>;
/// What went wrong with things that a backup cannot do anything about.
type Notes = Rc<RefCell<Vec<String>>>;

/// A container that goes on when this is dropped.
struct Paused {
    engine: String,
    container: String,
    notes: Notes,
}

impl Drop for Paused {
    fn drop(&mut self) {
        let run = |arguments: &[&str]| {
            let mut command = Command::new(&self.engine);
            command.args(arguments).arg(&self.container);
            // Also after the job was cancelled.
            process::output(&mut command, &self.engine, TIMEOUT, &|| Ok(()))
        };
        let Err(error) = run(&["unpause"]) else {
            return;
        };
        // It may never have been paused.
        let state = [
            "inspect",
            "--type",
            "container",
            "--format",
            "{{.State.Paused}}",
        ];
        if run(&state).is_ok_and(|state| state.trim() == "false") {
            return;
        }
        self.notes.borrow_mut().push(format!(
            "the container {} may still be paused: {error}",
            self.container
        ));
    }
}

fn plain(path: &Path) -> bool {
    let mut parts = path.components();
    parts.next() == Some(Component::RootDir)
        && path.file_name().is_some()
        && parts.all(|part| matches!(part, Component::Normal(_)))
}

/// A database can be called anything.
fn file_name(database: &str, extension: &str) -> String {
    let mut name = String::new();
    for (index, char) in database.chars().enumerate() {
        match char {
            '/' | '%' => name.push_str(&format!("%{:02X}", char as u32)),
            '.' if index == 0 => name.push_str("%2E"),
            char if char.is_control() => name.push_str(&format!("%{:02X}", char as u32)),
            char => name.push(char),
        }
    }
    format!("{name}.{extension}")
}

fn dump(tree: PathBuf, mut command: Command, name: &str) -> Piece {
    let name = name.to_owned();
    Piece::file(
        tree,
        Box::new(move |_| {
            let (input, end) = process::pipe(&mut command, &name)?;
            Ok((Box::new(input) as _, end))
        }),
    )
}

/// Copy a database that others may be writing to.
fn sqlite(file: &Path, cancelled: Check) -> Result<Feeding> {
    let failed = |error: rusqlite::Error| {
        Error::invalid_request(format!("the database {}: {error}", file.display()))
    };
    // Otherwise an empty database takes the place of one that is gone.
    let size = file
        .metadata()
        .map_err(|error| Error::io(error, "read", file))?;
    if !size.is_file() {
        return Err(Error::invalid_request(format!(
            "{} is not a file",
            file.display()
        )));
    }
    let scratch = tempfile::tempdir()?;
    let copy = scratch.path().join("copy");
    let from = Connection::open_with_flags(
        file,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(failed)?;
    from.busy_timeout(Duration::from_secs(30)).map_err(failed)?;
    // All of it from one moment. Without this a writer makes the copy begin
    // again, each time.
    from.execute_batch("BEGIN; SELECT count(*) FROM sqlite_master;")
        .map_err(failed)?;
    let mut to = Connection::open(&copy).map_err(failed)?;
    {
        let work = backup::Backup::new(&from, &mut to).map_err(failed)?;
        loop {
            use backup::StepResult;
            match work.step(PAGES).map_err(failed)? {
                StepResult::Done => break,
                StepResult::More => {}
                _ => std::thread::sleep(Duration::from_millis(50)),
            }
            cancelled()?;
        }
    }
    to.close().map_err(|(_, error)| failed(error))?;
    let input = File::open(&copy)?;
    // Gone when it was read, whatever happens.
    drop(scratch);
    Ok((Box::new(input), Box::new(|_| Ok(()))))
}

/// All that a backup needs of its applications.
pub(crate) struct Plan {
    /// Their directories in the snapshot.
    pub trees: Vec<PathBuf>,
    pub pieces: Vec<Piece>,
    pub notes: Notes,
}

pub(crate) fn check(apps: &[App], sources: &[&Path]) -> Result<Vec<PathBuf>> {
    let mut trees = BTreeSet::new();
    for app in apps {
        app.check()
            .map_err(|(_, message)| Error::invalid_request(message))?;
        if !trees.insert(app.tree()) {
            return Err(Error::invalid_request(format!(
                "two applications are called {}. Give one of them another name",
                app.name()
            )));
        }
    }
    let root = Path::new("/").join(ROOT);
    let taken = |source: &&Path| source.starts_with(&root) || root.starts_with(source);
    if !apps.is_empty() && sources.iter().any(taken) && root.symlink_metadata().is_ok() {
        return Err(Error::invalid_request(format!(
            "{} is where the applications go in the snapshot, and there are files of this name",
            root.display()
        )));
    }
    Ok(trees.into_iter().collect())
}

pub(crate) fn plan(apps: &[App], trees: Vec<PathBuf>, cancelled: Check) -> Result<Plan> {
    let notes = Notes::default();
    let mut pieces = Vec::new();
    for app in apps {
        pieces.extend(app.pieces(&notes, cancelled)?);
    }
    let mut seen = BTreeSet::new();
    if let Some(twice) = pieces.iter().find(|piece| !seen.insert(piece.tree())) {
        return Err(Error::invalid_request(format!(
            "{} is there twice",
            twice.tree().display()
        )));
    }
    Ok(Plan {
        trees,
        pieces,
        notes,
    })
}

/// `postgres,container=db,db=shop,db=wiki`, as `--app` takes it.
impl App {
    pub fn parse(text: &OsStr) -> std::result::Result<Self, String> {
        use std::os::unix::ffi::OsStrExt;
        let mut parts = text.as_bytes().split(|&byte| byte == b',');
        let kind = String::from_utf8_lossy(parts.next().unwrap_or_default());
        let mut app = Self::new(kind.parse()?);
        for part in parts {
            let at = part.iter().position(|&byte| byte == b'=');
            let shown = String::from_utf8_lossy(part);
            let at = at.ok_or_else(|| format!("`{shown}` is not NAME=VALUE"))?;
            let value = &part[at + 1..];
            let text =
                || String::from_utf8(value.to_vec()).map_err(|_| format!("`{shown}` is not text"));
            match &part[..at] {
                b"name" => app.name = Some(text()?),
                b"db" => app.databases.push(text()?),
                b"file" => app
                    .files
                    .push(PathBuf::from(OsStr::from_bytes(value)).into()),
                b"container" => app.container = Some(text()?),
                b"engine" => app.engine = Some(text()?),
                b"host" => app.host = Some(text()?),
                b"port" => {
                    let port = text()?.parse();
                    app.port = Some(port.map_err(|_| format!("`{shown}` is not a port"))?);
                }
                b"user" => app.user = Some(text()?),
                b"config" => app.config = Some(text()?),
                _ => {
                    return Err(format!(
                        "`{shown}` is not one of name, db, file, container, engine, host, port, user and config"
                    ));
                }
            }
        }
        app.check().map_err(|(_, message)| message)?;
        Ok(app)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> std::result::Result<App, String> {
        App::parse(OsStr::new(text))
    }

    #[test]
    fn options_become_an_application() {
        let app = parse("mariadb,container=db,db=shop,db=a=b,user=me,config=/x").unwrap();
        assert_eq!(app.kind, Kind::Mysql);
        assert_eq!(app.databases, ["shop", "a=b"]);
        assert_eq!(app.tree(), Path::new("xxbackup-apps/db"));
        for wrong in [
            "oracle",
            "sqlite",
            "sqlite,file=relative.db",
            "sqlite,file=/a/../b",
            "container",
            "container,container=-v",
            "container,container=a:b",
            "postgres,file=/x",
            "postgres,name=a/b",
            "postgres,name=..",
            "postgres,port=x",
            "postgres,password=x",
            "postgres,engine=podman",
            "container,container=a,engine=sh",
        ] {
            assert!(parse(wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn two_applications_need_two_names() {
        let same = [parse("postgres").unwrap(), parse("postgres").unwrap()];
        assert!(check(&same, &[]).is_err());
        let two = [same[0].clone(), parse("postgres,name=other").unwrap()];
        assert_eq!(check(&two, &[]).unwrap().len(), 2);
    }

    #[test]
    fn databases_have_names_that_files_can_have() {
        assert_eq!(file_name("shop", "sql"), "shop.sql");
        assert_eq!(file_name("../a%b\n", "sql"), "%2E.%2Fa%25b%0A.sql");
    }
}
