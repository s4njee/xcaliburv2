//! Pointing a link elsewhere, a broken one above all (V4), on Windows.
//!
//! A shortcut is a file, and changes in place as others do. A symbolic link or a junction is
//! replaced. The Recycle Bin takes neither, so the Undo journal says where it led.

use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Seek, Write};
use std::path::Path;

use anyhow::{Context, bail, ensure};
use serde::{Deserialize, Serialize};
use xx_winapi::directory::link_copy::LinkData;
use xx_winapi::shortcut;

use super::delete::ReadOnlyPolicy;
use super::rename::{decode, encode};
use super::transfer::look;
use super::trash::Trash;
use super::undo::{Inverse, UndoHistory, staged};
use super::{Dir, PinnedDir};
use crate::report::OperationKind;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Relinked {
    pub(super) parent: PinnedDir,
    pub(super) name: String,
    old: Link,
    new: Link,
}

/// A link as the file system keeps it.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Link {
    bytes: Vec<u8>,
    directory: bool,
}

impl From<&LinkData> for Link {
    fn from(data: &LinkData) -> Self {
        Self {
            bytes: data.bytes().to_owned(),
            directory: data.is_directory(),
        }
    }
}

impl Link {
    fn data(&self) -> anyhow::Result<LinkData> {
        LinkData::from_bytes(self.bytes.clone(), self.directory)
            .context("The Undo journal is damaged")
    }
}

impl UndoHistory {
    /// Point the link or shortcut `link` at `target` instead. Undo puts it back as it was.
    pub fn repoint_link(&self, _trash: &Trash, link: &Path, target: &Path) -> anyhow::Result<()> {
        ensure!(!target.as_os_str().is_empty(), "The link needs a target");
        let parent = link.parent().context("Missing parent folder")?;
        let name = link.file_name().context("Missing link name")?;
        let dir = Dir::open_to_change(parent)?;
        let live = look(&dir, name)?.context("The link is gone")?;
        let mut batch = self.begin_edit_as(OperationKind::Link)?;
        if live.reparse_tag.is_none() && xx_core::alias::is_shortcut(link) {
            batch.edit(link, false, |file| {
                let mut old = Vec::new();
                (Read::by_ref(file).take(shortcut::MAX_SHORTCUT as u64 + 1))
                    .read_to_end(&mut old)?;
                ensure!(old.len() <= shortcut::MAX_SHORTCUT, "It isn't a shortcut");
                let new = shortcut::repoint(&old, target)?;
                file.rewind()?;
                file.set_len(0)?;
                Ok(file.write_all(&new)?)
            })?;
            return Ok(());
        }
        ensure!(
            live.reparse_tag.is_some(),
            "Only a link can be pointed elsewhere"
        );
        let old = (dir.0.link_data(name, live)).context("This link can't be pointed elsewhere")?;
        // As it is written, a relative link leads on from its own folder.
        let there = fs::metadata(parent.join(target)).map(|there| there.is_dir());
        staged(&dir, |stage, item| {
            if old.is_junction() {
                ensure!(
                    matches!(there, Ok(true)),
                    "This link can only lead to a folder, and there is none at {}",
                    target.display()
                );
                // Nothing in a junction is worked out when it is followed, such as `..`.
                ensure!(target.is_absolute(), "This link needs a whole path");
                let to = std::path::absolute(xx_core::windows_path::ordinary(target.to_owned()))?;
                stage.0.make_link(item, &LinkData::junction(&to)?)?;
            } else {
                let directory = there.unwrap_or(old.is_directory());
                stage.0.make_symbolic(item, target, directory)?;
            }
            let new = (stage.0).link_data(item, stage.0.inspect_rename(item)?)?;
            if new.leads_as(&old) {
                return Ok(());
            }
            // What Undo needs reaches the disk before the old link goes.
            batch.add(Inverse::Relinked(Relinked {
                parent: dir.pin()?,
                name: encode(name)?,
                old: (&old).into(),
                new: (&new).into(),
            }))?;
            let result = replace(&dir, name, Some(&old), stage, item);
            if result.is_err() && is(&dir, name, &old).unwrap_or(false) {
                batch.take_out_last();
            }
            result
        })
    }
}

impl Relinked {
    /// Undo can do this: nobody has pointed it elsewhere since, or put something else there.
    pub(super) fn check(&self) -> anyhow::Result<()> {
        let name = decode(&self.name)?;
        ensure!(
            is(&self.parent.open()?, &name, &self.new.data()?)?,
            "“{}” was changed or moved since the Undo",
            name.display()
        );
        Ok(())
    }

    /// Returns what takes this back in turn.
    pub(super) fn undo(&self) -> anyhow::Result<Self> {
        let name = decode(&self.name)?;
        let dir = self.parent.open()?;
        let (old, new) = (self.old.data()?, self.new.data()?);
        let gone = look(&dir, &name)?.is_none();
        // Already back: the program died before the old link went, or after this put it back.
        if gone || !is(&dir, &name, &old)? {
            ensure!(
                gone || is(&dir, &name, &new)?,
                "“{}” changed since. It was left as it is",
                name.display()
            );
            staged(&dir, |stage, item| {
                stage.0.make_link(item, &old)?;
                replace(&dir, &name, (!gone).then_some(&new), stage, item)
            })?;
        }
        Ok(Self {
            parent: self.parent.clone(),
            name: self.name.clone(),
            old: self.new.clone(),
            new: self.old.clone(),
        })
    }
}

/// Whether `name` is a link that leads as `data` does.
fn is(dir: &Dir, name: &OsStr, data: &LinkData) -> anyhow::Result<bool> {
    let Some(live) = look(dir, name)?.filter(|live| live.reparse_tag.is_some()) else {
        return Ok(false);
    };
    Ok(dir.0.link_data(name, live)?.leads_as(data))
}

/// Give the link `item` of the stage the name of `old`, which goes.
fn replace(
    dir: &Dir,
    name: &OsStr,
    old: Option<&LinkData>,
    stage: &Dir,
    item: &OsStr,
) -> anyhow::Result<()> {
    if let Some(old) = old {
        let live = look(dir, name)?.context("The link is gone")?;
        let same = live.reparse_tag.is_some() && dir.0.link_data(name, live)?.leads_as(old);
        if !same {
            bail!("The link changed meanwhile. It was left as it is");
        }
        // It checks once more that this is the same one. What it leads to is never touched.
        (dir.0)
            .delete_confirmed(name, live.stamp, ReadOnlyPolicy::Keep, |_, _| Ok(()))
            .map_err(|error| anyhow::anyhow!("{error}"))?;
    }
    let ready = stage.0.inspect_rename(item)?;
    (dir.0.rename_item_from(&stage.0, item, ready, name, false))
        .context("The new link couldn't get its name. Undo brings the old one back")?;
    dir.flush_namespace()?;
    Ok(())
}
