//! Git status of the items in a folder (polish backlog B24), as Dolphin's git plugin shows it:
//! changed, new, unknown and conflicting items get a badge, and a folder gets one for what
//! changed inside it. Asked of the `git` command, off the UI thread, and only in folders inside
//! a work tree: outside one no process runs.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::SystemTime;

/// How an item stands with Git. Unchanged and ignored items have none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GitStatus {
    /// Not tracked, and not ignored.
    Untracked,
    /// New in the index.
    Added,
    /// Changed, staged or not, or (for a folder) holding a change.
    Modified,
    /// A merge left it in conflict.
    Conflicted,
}

impl GitStatus {
    /// For a badge's accessible name.
    pub fn label(self) -> &'static str {
        match self {
            Self::Untracked => "Not in Git",
            Self::Added => "Added to Git",
            Self::Modified => "Changed since the last commit",
            Self::Conflicted => "In conflict",
        }
    }
}

/// The status of a folder's items, by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Folder {
    pub items: HashMap<OsString, GitStatus>,
    /// The folder itself isn't tracked, so nothing in it is.
    pub untracked: bool,
}

/// A folder inside a work tree: where its repository keeps its index and HEAD, and the folder's
/// path from the top of the work tree (`src/ui/`, empty at the top).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo {
    git_dir: PathBuf,
    prefix: Vec<u8>,
}

/// The `git` to run. On a Mac, `/usr/bin/git` is a stand-in that offers to install the developer
/// tools when they are missing, so only a real one counts.
fn git() -> Option<&'static Path> {
    static GIT: OnceLock<Option<PathBuf>> = OnceLock::new();
    GIT.get_or_init(|| {
        if cfg!(target_os = "macos") {
            let developer = Command::new("/usr/bin/xcode-select")
                .arg("-p")
                .stderr(Stdio::null())
                .output()
                .ok()
                .filter(|out| out.status.success())
                .map(|out| PathBuf::from(crate::os_string(out.stdout.trim_ascii_end().to_vec())));
            ["/opt/homebrew/bin/git", "/usr/local/bin/git"]
                .into_iter()
                .map(PathBuf::from)
                .chain(developer.map(|dir| dir.join("usr/bin/git")))
                .find(|git| git.is_file())
        } else {
            let path = std::env::var_os("PATH")?;
            std::env::split_paths(&path)
                .map(|dir| dir.join("git"))
                .find(|git| git.is_file())
        }
    })
    .as_deref()
}

fn run(dir: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new(git()?)
        .arg("-C")
        .arg(dir)
        // Without it, `status` takes the index lock to save what it learnt, and a `git commit`
        // in a terminal at that moment fails.
        .arg("--no-optional-locks")
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

/// Whether `dir` or a folder above it holds `.git`: a cheap look before running anything.
fn below_a_git_folder(dir: &Path) -> bool {
    dir.ancestors().any(|dir| dir.join(".git").exists())
}

impl Repo {
    /// The repository `dir` is in the work tree of, if any. Runs `git` only below a `.git`.
    pub fn of(dir: &Path) -> Option<Self> {
        if !below_a_git_folder(dir) {
            return None;
        }
        let out = run(
            dir,
            &[
                "rev-parse",
                "--is-inside-work-tree",
                "--absolute-git-dir",
                "--show-prefix",
            ],
        )?;
        let mut lines = out.split(|&b| b == b'\n');
        (lines.next()? == b"true").then_some(())?;
        let git_dir = PathBuf::from(crate::os_string(lines.next()?.to_vec()));
        let prefix = lines.next().unwrap_or_default().to_vec();
        Some(Self { git_dir, prefix })
    }

    /// When the index and HEAD last changed: a commit, `git add` or checkout in a terminal
    /// changes what the badges should say without touching the folder.
    pub fn stamp(&self) -> [Option<SystemTime>; 2] {
        ["index", "HEAD"].map(|name| {
            std::fs::metadata(self.git_dir.join(name))
                .and_then(|meta| meta.modified())
                .ok()
        })
    }

    /// The status of the items of `dir`, the folder this was made for. None: Git failed.
    pub fn status(&self, dir: &Path) -> Option<Folder> {
        let out = run(
            dir,
            &[
                "status",
                "--porcelain=v1",
                "-z",
                "--no-renames",
                "--untracked-files=normal",
                "--",
                ".",
            ],
        )?;
        Some(parse(&out, &self.prefix))
    }
}

/// `git status --porcelain=v1 -z --no-renames` output, for the folder at `prefix` from the top
/// of the work tree: each changed path is `XY path`, from the top, NUL-ended.
pub fn parse(porcelain: &[u8], prefix: &[u8]) -> Folder {
    let mut folder = Folder::default();
    for record in porcelain.split(|&b| b == 0) {
        let (Some(code), Some(path)) = (record.get(..2), record.get(3..)) else {
            continue;
        };
        let Some(status) = status_of(code) else {
            continue;
        };
        let Some(rest) = path.strip_prefix(prefix) else {
            continue;
        };
        if rest.is_empty() {
            // `?? src/new/` from inside src/new: the folder itself is untracked.
            folder.untracked |= status == GitStatus::Untracked;
            continue;
        }
        let (name, inside) = match rest.iter().position(|&b| b == b'/') {
            Some(slash) => (&rest[..slash], slash + 1 < rest.len()),
            None => (rest, false),
        };
        let status = if !inside {
            status
        } else {
            // A change deeper down marks the folder holding it; something unknown in a
            // tracked folder doesn't, as in Dolphin.
            match status {
                GitStatus::Untracked => continue,
                GitStatus::Added | GitStatus::Modified => GitStatus::Modified,
                GitStatus::Conflicted => GitStatus::Conflicted,
            }
        };
        let item = folder
            .items
            .entry(crate::os_string(name.to_vec()))
            .or_insert(status);
        *item = (*item).max(status);
    }
    folder
}

/// A porcelain `XY` code's status; None for ignored (`!!`).
fn status_of(code: &[u8]) -> Option<GitStatus> {
    let (x, y) = (code[0], code[1]);
    Some(match (x, y) {
        (b'?', b'?') => GitStatus::Untracked,
        (b'!', b'!') => return None,
        (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => GitStatus::Conflicted,
        (b'A', _) => GitStatus::Added,
        _ => GitStatus::Modified,
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    fn items(folder: &Folder) -> Vec<(&str, GitStatus)> {
        let mut items: Vec<_> = (folder.items.iter())
            .map(|(name, &status)| (name.to_str().unwrap(), status))
            .collect();
        items.sort();
        items
    }

    #[test]
    fn porcelain_is_read_for_one_folder_and_folders_take_what_changed_inside() {
        let out = b" M src/main.rs\0A  src/new.rs\0AM src/half.rs\0?? src/notes.txt\0\
?? src/scratch/\0UU src/merge.rs\0 M src/ui/view.rs\0?? src/ui/todo.txt\0A  src/db/a.rs\0\
D  src/gone.rs\0 M README.md\0!! src/target/\0";
        let folder = parse(out, b"src/");
        assert_eq!(
            items(&folder),
            [
                ("db", GitStatus::Modified),
                ("gone.rs", GitStatus::Modified),
                ("half.rs", GitStatus::Added),
                ("main.rs", GitStatus::Modified),
                ("merge.rs", GitStatus::Conflicted),
                ("new.rs", GitStatus::Added),
                ("notes.txt", GitStatus::Untracked),
                ("scratch", GitStatus::Untracked),
                ("ui", GitStatus::Modified),
            ]
        );
        assert!(!folder.untracked);
        // The top of the work tree, and a folder that isn't tracked.
        assert_eq!(
            parse(out, b"").items[OsStr::new("src")],
            GitStatus::Conflicted
        );
        assert!(parse(b"?? src/scratch/\0", b"src/scratch/").untracked);
    }

    #[test]
    fn names_are_bytes() {
        let folder = parse(b" M caf\xe9.txt\0", b"");
        assert_eq!(
            folder.items[OsStr::from_bytes(b"caf\xe9.txt")],
            GitStatus::Modified
        );
    }

    #[test]
    fn a_real_repository_is_asked_and_other_folders_are_not() {
        if git().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path().join("repo");
        std::fs::create_dir_all(top.join("src/deep")).unwrap();
        assert_eq!(Repo::of(&top), None, "no .git yet");
        let git = |args: &[&str]| {
            let ok = Command::new(super::git().unwrap())
                .arg("-C")
                .arg(&top)
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(top.join("src/kept.rs"), "1").unwrap();
        std::fs::write(top.join("src/deep/a.rs"), "1").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "one"]);
        let before = Repo::of(&top).unwrap().stamp();
        std::fs::write(top.join("src/kept.rs"), "2").unwrap();
        std::fs::write(top.join("src/deep/a.rs"), "2").unwrap();
        std::fs::write(top.join("src/fresh.rs"), "1").unwrap();
        std::fs::write(top.join("src/staged.rs"), "1").unwrap();
        git(&["add", "src/staged.rs"]);

        let src = top.join("src");
        let repo = Repo::of(&src).unwrap();
        assert_ne!(repo.stamp(), before, "git add changed the index");
        assert_eq!(
            items(&repo.status(&src).unwrap()),
            [
                ("deep", GitStatus::Modified),
                ("fresh.rs", GitStatus::Untracked),
                ("kept.rs", GitStatus::Modified),
                ("staged.rs", GitStatus::Added),
            ]
        );
        // Inside .git there is no work tree.
        assert_eq!(Repo::of(&top.join(".git")), None);
    }
}
