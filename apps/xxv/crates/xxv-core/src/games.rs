//! Launchable programs and their artwork from the paired xv server.

use std::io;
use std::path::PathBuf;

use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct Game {
    pub id: String,
    pub name: String,
    pub artwork_file: Option<PathBuf>,
}

pub struct Catalog {
    pub games: Vec<Game>,
    _covers: tempfile::TempDir,
}

pub fn catalog(host: &str) -> io::Result<Catalog> {
    let covers = tempfile::tempdir()?;
    let output = crate::xv_command()
        .args(["apps", "--json", "--paired-only", "--artwork-dir"])
        .arg(covers.path())
        .args(["--", host])
        .output()?;
    let mut games = crate::machines::lines::<Game>(&crate::machines::check(output)?)?;
    games.retain(|game| game.id != "desktop");
    for game in &mut games {
        game.artwork_file = game
            .artwork_file
            .take()
            .filter(|path| path.parent() == Some(covers.path()));
    }
    Ok(Catalog {
        games,
        _covers: covers,
    })
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ControllerEvent {
    Connected,
    Disconnected,
    Up,
    Down,
    Left,
    Right,
    Accept,
    Back,
    Menu,
}

pub fn controller() -> io::Result<crate::json_process::JsonProcess<ControllerEvent>> {
    crate::json_process::JsonProcess::start(&["controller-events", "--control-stdin"])
}
