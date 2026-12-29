//! Pointing a link elsewhere, a broken one above all (V4), on Windows.
//!
//! A shortcut is a file, and changes in place as others do. A symbolic link or a junction is
//! replaced. The Recycle Bin takes neither, so the Undo journal says where it led.

use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Seek, Write};
use std::path::Path;

use anyhow::{Context, ensure};
use serde::{Deserialize, Serialize};
use xx_winapi::directory::link_copy::LinkData;
use xx_winapi::shortcut;

use super::delete::ReadOnlyPolicy;
use super::edit::Past;
use super::rename::{Proof, RenameStamp, decode, encode};
use super::transfer::look;
use super::trash::Trash;
use super::undo::{Inverse, UndoHistory, staged};
use super::{Dir, PinnedDir};
use crate::report::OperationKind;

const PARKED_LINK: &str = "previous";

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Relinked {
    pub(super) parent: PinnedDir,
    pub(super) name: String,
    old: Link,
    new: Link,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    old_item: Option<Proof>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    new_item: Option<Proof>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restoring: Option<Proof>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restored: Option<Proof>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parked: Option<PinnedDir>,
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
            let staged = stage.0.inspect_rename(item)?;
            let new = stage.0.link_data(item, staged)?;
            if new.leads_as(&old) {
                return Ok(());
            }
            // What Undo needs reaches the disk before the old link goes.
            batch.add(Inverse::Relinked(Relinked {
                parent: dir.pin()?,
                name: encode(name)?,
                old: (&old).into(),
                new: (&new).into(),
                old_item: Some(Proof::capture(live)?),
                new_item: Some(Proof::capture(staged)?),
                restoring: None,
                restored: None,
                parked: Some(stage.pin()?),
            }))?;
            let result = replace(&dir, name, Some(live), stage, item, staged);
            if result.is_err() && look(&dir, name).is_ok_and(|seen| seen == Some(live)) {
                batch.take_out_last();
            }
            result
        })
    }
}

impl Relinked {
    pub(super) fn put_back(&self) -> Option<(Proof, Proof)> {
        self.old_item
            .zip(self.restored)
            .filter(|(before, after)| !before.same_item(*after))
    }

    /// Undo can do this: nobody has pointed it elsewhere since, or put something else there.
    pub(super) fn check(&self) -> anyhow::Result<()> {
        let name = decode(&self.name)?;
        ensure!(
            self.matching(&self.parent.open()?, &name, false, &Past::default())?
                .is_some(),
            "“{}” was changed or moved since the Undo",
            name.display()
        );
        Ok(())
    }

    /// Returns what takes this back in turn.
    pub(super) fn undo(
        &mut self,
        past: &Past,
        mut checkpoint: impl FnMut(&Self) -> anyhow::Result<()>,
    ) -> anyhow::Result<Self> {
        let name = decode(&self.name)?;
        let dir = self.parent.open()?;
        let old = self.old.data()?;
        if look(&dir, &name)?.is_none() {
            self.recover_parked(&dir, &name)?;
        }
        let live = look(&dir, &name)?;
        // Already back: the program died before the old link went, or after this put it back.
        if self.matching(&dir, &name, true, past)?.is_none() {
            let current = self.matching(&dir, &name, false, past)?;
            ensure!(
                live.is_none() || current.is_some(),
                "“{}” changed since. It was left as it is",
                name.display()
            );
            staged(&dir, |stage, item| {
                stage.0.make_link(item, &old)?;
                let ready = stage.0.inspect_rename(item)?;
                self.restoring = Some(Proof::capture(ready)?);
                self.parked = Some(stage.pin()?);
                checkpoint(self)?;
                replace(&dir, &name, current, stage, item, ready)
            })?;
        }
        let restored = self
            .matching(&dir, &name, true, past)?
            .context("The restored link changed before it could be recorded")?;
        let restored = Proof::capture(restored)?;
        self.restored = Some(restored);
        Ok(Self {
            parent: self.parent.clone(),
            name: self.name.clone(),
            old: self.new.clone(),
            new: self.old.clone(),
            old_item: self.new_item,
            new_item: Some(restored),
            restoring: None,
            restored: None,
            parked: None,
        })
    }

    fn recover_parked(&self, dir: &Dir, name: &OsStr) -> anyhow::Result<()> {
        let Some(stage) = self.parked.as_ref() else {
            return Ok(());
        };
        if !stage.path.try_exists()? {
            return Ok(());
        }
        let stage = stage.open()?;
        let previous = OsStr::new(PARKED_LINK);
        let Some(live) = look(&stage, previous)? else {
            return Ok(());
        };
        let (expected, link) = if self.restoring.is_some() {
            (self.new_item, &self.new)
        } else {
            (self.old_item, &self.old)
        };
        let actual = Proof::capture(live)?;
        ensure!(
            expected.is_some_and(|expected| expected.same_after_move(actual))
                && stage.0.link_data(previous, live)?.leads_as(&link.data()?),
            "The link in the recovery stage changed"
        );
        dir.0
            .rename_item_from(&stage.0, previous, live, name, false)?;
        dir.flush_namespace()?;
        Ok(())
    }

    fn matching(
        &self,
        dir: &Dir,
        name: &OsStr,
        old: bool,
        past: &Past,
    ) -> anyhow::Result<Option<RenameStamp>> {
        let Some(live) = look(dir, name)?.filter(|live| live.reparse_tag.is_some()) else {
            return Ok(None);
        };
        let actual = Proof::capture(live)?;
        let matches = |expected| {
            let expected = past.resolve_item(expected);
            if expected.in_place {
                expected.same_after_move(actual)
            } else {
                expected.same_item(actual)
            }
        };
        let tracked = if old {
            self.old_item.is_none_or(matches) || self.restoring.is_some_and(matches)
        } else {
            self.new_item.is_none_or(matches)
        };
        let data = if old { &self.old } else { &self.new };
        Ok((tracked && dir.0.link_data(name, live)?.leads_as(&data.data()?)).then_some(live))
    }
}

/// Give the staged link its name without overwriting another item.
fn replace(
    dir: &Dir,
    name: &OsStr,
    old: Option<RenameStamp>,
    stage: &Dir,
    item: &OsStr,
    ready: RenameStamp,
) -> anyhow::Result<()> {
    let install = || dir.0.rename_item_from(&stage.0, item, ready, name, false);
    let Some(old) = old else {
        install()?;
        dir.flush_namespace()?;
        return Ok(());
    };
    ensure!(!old.stamp.is_read_only_file(), "The link is read-only");
    let parked_name = OsStr::new(PARKED_LINK);
    let parked_path = stage.0.locator()?.join(parked_name);
    // This moves the link itself and checks its observed identity on the rename handle.
    stage
        .0
        .rename_item_from(&dir.0, name, old, parked_name, false)?;
    let parked = stage.0.inspect_rename(parked_name)?;
    let old_proof = Proof::capture(old)?;
    let parked_proof = Proof::capture(parked)?;
    ensure!(
        old_proof.same_after_move(parked_proof),
        "The parked link changed. It remains at {}",
        parked_path.display()
    );
    if let Err(error) = stage.flush_namespace().and_then(|_| install()) {
        if let Err(restore) = dir
            .0
            .rename_item_from(&stage.0, parked_name, parked, name, false)
        {
            return Err(error).context(format!(
                "The original link remains at {}. Its name could not be restored: {restore}",
                parked_path.display()
            ));
        }
        return Err(error).context("The original link was restored");
    }
    dir.flush_namespace()?;
    stage
        .0
        .delete_confirmed(parked_name, parked.stamp, ReadOnlyPolicy::Keep, |_, _| {
            Ok(())
        })
        .map_err(|error| anyhow::anyhow!("{error}"))
        .with_context(|| {
            format!(
                "The new link is installed. The original remains at {}",
                parked_path.display()
            )
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_recovers_the_same_parked_junction_after_an_interruption() -> anyhow::Result<()> {
        let fixture = tempfile::tempdir()?;
        let root = xx_core::paths::canonicalize(fixture.path())?;
        let dir = Dir::open_to_change(&root)?;
        let targets = ["old", "new"].map(|leaf| root.join(leaf));
        for target in &targets {
            fs::create_dir(target)?;
            fs::write(target.join("keep"), b"target contents")?;
        }
        let name = OsStr::new("junction");
        let old = LinkData::junction(&targets[0])?;
        dir.0.make_link(name, &old)?;
        let seen = dir.0.inspect_rename(name)?;
        let original = Proof::capture(seen)?;
        let stage = dir.create_stage(".xxpart-link-test")?;
        let item = OsStr::new("item");
        let new = LinkData::junction(&targets[1])?;
        stage.0.make_link(item, &new)?;
        let record = Relinked {
            parent: dir.pin()?,
            name: encode(name)?,
            old: (&old).into(),
            new: (&new).into(),
            old_item: Some(original),
            new_item: Some(Proof::capture(stage.0.inspect_rename(item)?)?),
            restoring: None,
            restored: None,
            parked: Some(stage.pin()?),
        };
        let encoded = serde_json::to_vec(&record)?;
        stage
            .0
            .rename_item_from(&dir.0, name, seen, OsStr::new(PARKED_LINK), false)?;
        assert!(look(&dir, name)?.is_none());
        drop((stage, dir, record));

        let mut recovered: Relinked = serde_json::from_slice(&encoded)?;
        recovered.undo(&Past::default(), |_| Ok(()))?;
        let dir = recovered.parent.open()?;
        assert!(original.same_item(Proof::capture(dir.0.inspect_rename(name)?)?));
        assert_eq!(fs::read_link(root.join(name))?, targets[0]);
        for target in targets {
            assert_eq!(fs::read(target.join("keep"))?, b"target contents");
        }
        Ok(())
    }
}
