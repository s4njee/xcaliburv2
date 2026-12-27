//! What follows a transfer that empties a folder: a merged folder's, or an archive's contents
//! going into a folder that already has files (EXT-MERGE, plan-extract §5.3).

use std::collections::HashSet;

use super::*;

/// What Extract To… does about a file that is already there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Existing {
    /// The conflict dialog asks, as for any transfer.
    #[default]
    Ask,
    Skip,
    KeepBoth,
    /// The one that is there goes to the Trash.
    Replace,
}

impl Existing {
    pub const ALL: [(Self, &str, &str); 4] = [
        (Self::Ask, "ask", "Ask what to do"),
        (Self::Skip, "skip", "Keep them, and skip the new ones"),
        (Self::KeepBoth, "both", "Keep both"),
        (
            Self::Replace,
            "replace",
            crate::words::on_windows(
                "Replace them (to the Recycle Bin)",
                "Replace them (to the Trash)",
            ),
        ),
    ];

    pub fn token(self) -> &'static str {
        Self::ALL.iter().find(|(e, ..)| *e == self).unwrap().1
    }

    pub fn from_token(token: &str) -> Option<Self> {
        (Self::ALL.iter().find(|(_, t, _)| *t == token)).map(|(e, ..)| *e)
    }

    /// The answer to one conflict; `None` leaves it to the user. Folders always go together:
    /// their files are what is asked about.
    fn answer(self, error: &JobError) -> Option<ConflictChoice> {
        let taking = compare::taking(error);
        if matches!(taking, Some(ConflictChoice::Merge(_))) && self != Self::Ask {
            return taking;
        }
        match self {
            Self::Ask => None,
            Self::Skip => Some(ConflictChoice::Skip(error.index)),
            Self::KeepBoth => Some(ConflictChoice::KeepBoth(error.index)),
            // Never lost for good, unlike with the dialog's Overwrite, which says so.
            Self::Replace => {
                taking.map(|_| ConflictChoice::ReplacePackage(error.destination.clone()))
            }
        }
    }
}

/// Where an extraction's contents go when they get no folder of their own.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Into {
    pub existing: Existing,
}

/// The folder an extraction uses on its way into a folder with other files. It shows if the job
/// is interrupted, so it says what it is.
pub(crate) fn way_name(folder: &OsStr) -> OsString {
    let mut name = folder.to_owned();
    name.push(" (extracted)");
    name
}

/// What a transfer does once it has finished.
#[derive(Clone, Debug, Default)]
pub(super) struct After {
    /// Folders it may leave empty, the innermost first. Each goes if it is empty; the last of
    /// several jobs to finish finds them so.
    pub emptied: Vec<PathBuf>,
    /// The items were just extracted: how to answer conflicts. What is skipped goes to the
    /// Trash instead of staying behind, as the archive still has it.
    pub extracted: Option<Existing>,
}

impl After {
    pub fn finish(&self, skipped: &[PathBuf], jobs: &Path) {
        if self.extracted.is_some() && !skipped.is_empty() {
            let trash = trash(jobs);
            for path in skipped {
                // Not an Undo step: there may be no folder left to put it back into.
                if let Err(error) = trash.put(path) {
                    tracing::warn!("A skipped item stays where it was extracted: {error:#}");
                }
            }
        }
        for folder in &self.emptied {
            // Never one with anything in it.
            let _ = std::fs::remove_dir(folder);
        }
    }
}

/// The system's Trash. A test's own is beside its jobs.
fn trash(jobs: &Path) -> xx_ops::Trash {
    if cfg!(test) {
        xx_ops::Trash::new(&jobs.join("data"))
    } else {
        xx_ops::Trash::system(&xx_desktop::xdg::data_home())
    }
}

/// Carries out the answers to `job`'s conflicts. The folders to merge go into `merges`, and what
/// was skipped into `skipped`.
pub(super) fn resolve(
    job: &mut Job,
    jobs: &Path,
    mut choices: Vec<ConflictChoice>,
    merges: &mut Vec<MergeRequest>,
    skipped: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    // Merging takes a folder out of this job, so nothing after it may fail and lose it.
    choices.sort_by_key(|choice| matches!(choice, ConflictChoice::Merge(_)));
    for choice in choices {
        match choice {
            ConflictChoice::KeepBoth(index) => {
                job.keep_both(index)?;
            }
            ConflictChoice::Skip(index) => {
                job.skip(index)?;
                skipped.extend(job.item_source(index));
            }
            ConflictChoice::Overwrite(permit) => job.overwrite(permit)?,
            ConflictChoice::Unlock(permit) => job.unlock(permit)?,
            ConflictChoice::Merge(index) => merges.push(job.merge(index)?),
            ConflictChoice::ReplacePackage(old) => {
                let (_, errors) = xx_ops::UndoHistory::new(jobs).trash(&trash(jobs), &[old]);
                if let Some(error) = errors.into_iter().next() {
                    return Err(
                        error.context(crate::words::bin("The old one can't go to the Trash"))
                    );
                }
            }
        }
    }
    Ok(())
}

/// Runs `job`, answering its conflicts as `after` says, each once.
pub(super) fn run_answering(
    job: &mut Job,
    jobs: &Path,
    after: &After,
    merges: &mut Vec<MergeRequest>,
    skipped: &mut Vec<PathBuf>,
    mut report: impl FnMut(JobProgress) -> std::io::Result<()>,
) -> anyhow::Result<JobOutcome> {
    let mut answered = HashSet::new();
    loop {
        let outcome = job.run(&mut report)?;
        let choices: Vec<_> = (outcome.errors.iter())
            .filter(|error| error.conflict && !answered.contains(&error.index))
            .filter_map(|error| Some((error.index, after.extracted?.answer(error)?)))
            .collect();
        if choices.is_empty() {
            return Ok(outcome);
        }
        answered.extend(choices.iter().map(|(index, _)| *index));
        let choices = choices.into_iter().map(|(_, choice)| choice).collect();
        resolve(job, jobs, choices, merges, skipped)?;
    }
}

/// The transfer that takes an extraction's output into the folder it is in, and which has its
/// own Undo. `name` is what a single file is called, as gzip's is.
pub(super) fn into_place(job: &mut ArchiveJob, name: &OsStr) -> anyhow::Result<MergeRequest> {
    let mut output = job.output_path();
    let folder = output
        .parent()
        .ok_or_else(|| anyhow::anyhow!("No folder to extract into"))?
        .to_owned();
    if !std::fs::symlink_metadata(&output)?.is_dir() {
        let mut way = output.clone().into_os_string();
        way.push(" 1");
        std::fs::create_dir(&way)?;
        std::fs::rename(&output, Path::new(&way).join(name))?;
        output = way.into();
    }
    let sources = std::fs::read_dir(&output)?
        .map(|entry| Ok(entry?.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    job.hand_over()?;
    Ok(MergeRequest {
        operation: Transfer::Move,
        sources,
        destination: folder,
        emptied_source: Some(output),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn write(root: &Path, files: &[(&str, &str)]) {
        for (name, text) in files {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
    }

    fn read(root: &Path) -> Vec<String> {
        fn walk(root: &Path, folder: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else {
                    let name = path.strip_prefix(root).unwrap().display();
                    out.push(format!(
                        "{name}={}",
                        std::fs::read_to_string(&path).unwrap()
                    ));
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out.sort();
        out
    }

    struct Place {
        root: tempfile::TempDir,
        into: PathBuf,
        jobs: PathBuf,
    }

    /// An archive of a/one, a/deep/two and top, and a folder that has some of them.
    fn place() -> Place {
        let root = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let (from, into) = (root.path().join("from"), root.path().join("into"));
        write(
            &from,
            &[
                ("a/one", "new"),
                ("a/deep/two", "new"),
                ("top", "new"),
                ("only", "new"),
            ],
        );
        write(
            &into,
            &[
                ("a/one", "old"),
                ("a/deep/two", "old"),
                ("top", "old"),
                ("mine", "old"),
            ],
        );
        let sources = ["a", "top", "only"].map(|name| from.join(name));
        let zip = root.path().join("a.zip");
        let control = JobControl::default();
        archive::compress(&sources, &zip, archive::Format::Zip, &control, |_| Ok(())).unwrap();
        let jobs = root.path().join("jobs");
        Place { root, into, jobs }
    }

    /// Runs `work`, and then each job it leads to, as the cards do. The conflicts nobody answered.
    fn all(work: Work, jobs: &Path) -> usize {
        let mut waiting = VecDeque::from([work]);
        let mut asked = 0;
        while let Some(work) = waiting.pop_front() {
            let (tx, rx) = async_channel::unbounded();
            let outcome = run(work, jobs, true, &JobControl::default(), &tx).unwrap();
            asked += outcome.unwrap().errors.len();
            while let Ok(message) = rx.try_recv() {
                if let Message::Merge(request, mut after) = message {
                    after.emptied.insert(0, request.emptied_source.unwrap());
                    waiting.push_back(Work::New {
                        paths: request.sources,
                        destination: request.destination,
                        operation: request.operation,
                        duplicate: false,
                        cleanup: after,
                    });
                }
            }
        }
        asked
    }

    fn extract(place: &Place, archive: &str, existing: Existing) -> usize {
        let source = place.root.path().join(archive);
        let output = place.into.join(archive::folder_name(&source));
        let action = ArchiveAction::Extract {
            source,
            placement: archive::Placement::Unique,
            only: Vec::new(),
        };
        let work = Work::Archive {
            action,
            output,
            into: Some(Into { existing }),
            options: archive::ReadOptions::default(),
            trash_after: false,
            events: None,
            log: None,
        };
        all(work, &place.jobs)
    }

    #[test]
    fn contents_go_in_with_the_files_there() {
        for (existing, expected) in [
            (
                Existing::Skip,
                &[
                    "a/deep/two=old",
                    "a/one=old",
                    "mine=old",
                    "only=new",
                    "top=old",
                ][..],
            ),
            (
                Existing::Replace,
                &[
                    "a/deep/two=new",
                    "a/one=new",
                    "mine=old",
                    "only=new",
                    "top=new",
                ],
            ),
            (
                Existing::KeepBoth,
                &[
                    "a/deep/two (2)=new",
                    "a/deep/two=old",
                    "a/one (2)=new",
                    "a/one=old",
                    "mine=old",
                    "only=new",
                    "top (2)=new",
                    "top=old",
                ],
            ),
        ] {
            let place = place();
            assert_eq!(extract(&place, "a.zip", existing), 0, "{existing:?}");
            assert_eq!(read(&place.into), expected, "{existing:?}");
            let left: Vec<_> = std::fs::read_dir(&place.into).unwrap().flatten().collect();
            assert!(
                left.iter()
                    .all(|e| !e.file_name().to_string_lossy().contains("extracted")),
                "{existing:?}: {left:?}"
            );
        }
    }

    #[test]
    fn asking_leaves_everything_until_there_is_an_answer() {
        let place = place();
        // The folder "a" and the file "top".
        assert_eq!(extract(&place, "a.zip", Existing::Ask), 2);
        assert_eq!(
            read(&place.into),
            [
                "a (extracted)/a/deep/two=new",
                "a (extracted)/a/one=new",
                "a (extracted)/top=new",
                "a/deep/two=old",
                "a/one=old",
                "mine=old",
                "only=new",
                "top=old",
            ]
        );
    }

    /// Everything an extraction replaced comes back, and nothing extracted is lost.
    #[test]
    fn replacing_is_undone_step_by_step() {
        let place = place();
        extract(&place, "a.zip", Existing::Replace);
        let history = xx_ops::UndoHistory::new(place.jobs.clone());
        let trash = trash(&place.jobs);
        while history.undo(&trash).unwrap().is_some() {}
        assert_eq!(
            read(&place.into),
            [
                "a (extracted)/a/deep/two=new",
                "a (extracted)/a/one=new",
                "a (extracted)/only=new",
                "a (extracted)/top=new",
                "a/deep/two=old",
                "a/one=old",
                "mine=old",
                "top=old",
            ]
        );
    }

    /// gzip and the like hold one file and no folder.
    #[test]
    fn a_single_compressed_file_keeps_its_name() {
        const GZ: &[u8] = b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x00\x03\x01\x03\x00\xfc\xff\
            new\x45\x44\xe3\x6b\x03\x00\x00\x00";
        let place = place();
        std::fs::write(place.root.path().join("top.gz"), GZ).unwrap();
        assert_eq!(extract(&place, "top.gz", Existing::KeepBoth), 0);
        let now = read(&place.into);
        assert!(
            now.contains(&"top=old".into()) && now.contains(&"top (2)=new".into()),
            "{now:?}"
        );
        assert_eq!(now.len(), 5);
        assert!(std::fs::read_dir(&place.into).unwrap().count() == 4);
    }
}
