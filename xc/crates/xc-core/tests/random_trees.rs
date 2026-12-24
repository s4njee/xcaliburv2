//! Random folders through the engine (SEC-2): created, indexed, read, extracted whole and in part,
//! edited and converted, in every format that this build writes. What has to come back is what the
//! capabilities promise. `PROPTEST_CASES=1000` runs more of them.

use proptest::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read as _;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};
use xc_core::archive::Format;
use xc_core::browse::{ArchiveIndex, EntryKind};
use xc_core::capabilities::{self, Attribute};
use xc_core::job::{
    Convert, CreateMapped, Edit, Engine, Extract, ExtractSelected, MemberSelector, Renaming,
    Request, SourceMapping, Status,
};

#[derive(Clone, PartialEq)]
enum Node {
    Folder {
        mode: u32,
        time: u64,
    },
    File {
        mode: u32,
        time: u64,
        data: Vec<u8>,
    },
    /// Where it points, which may be nowhere.
    Symlink(String),
    /// The file that it is another name of.
    Hardlink(PathBuf),
}

impl std::fmt::Debug for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Folder { mode, time } => write!(f, "Folder {mode:o} {time}"),
            Self::File { mode, time, data } => {
                write!(f, "File {mode:o} {time} of {} bytes", data.len())
            }
            Self::Symlink(to) => write!(f, "Symlink {to:?}"),
            Self::Hardlink(to) => write!(f, "Hardlink {to:?}"),
        }
    }
}

/// By path. A folder comes before what is in it.
type Tree = BTreeMap<PathBuf, Node>;

/// Names that have caused trouble somewhere: spaces, globs, dashes, other scripts, and more than the
/// 100 bytes of a tar header. All differ also for a file system that ignores case.
fn name() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => "[a-z][a-z0-9_.]{0,8}[a-z0-9]",
        1 => "[a-z]{100,140}",
        2 => prop::sample::select(vec![
            "two words", "-dash", "--", ".hidden", "a*b?", "[x]", "back\\slash", "quote'\"",
            "new\nline", "tab\t", "日本語", "ελλάς", "😀", "%41", "#1", "~", "$HOME", "con", "a:b",
        ]).prop_map(str::to_owned),
    ]
}

fn data() -> impl Strategy<Value = Vec<u8>> {
    // Around a tar block, and past the buffers of the codecs.
    let size = prop_oneof![
        3 => 0usize..40,
        2 => prop::sample::select(vec![511usize, 512, 513, 10_240, 65_536, 65_537]),
        1 => 0usize..200_000,
    ];
    (size, any::<u64>(), any::<bool>()).prop_map(|(size, seed, is_random)| {
        if !is_random {
            return vec![seed as u8; size];
        }
        let mut state = seed | 1;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        };
        (0..size).map(|_| next()).collect()
    })
}

/// What a DOS time can hold, from 1980 on, but odd seconds too.
fn time() -> impl Strategy<Value = u64> {
    400_000_000u64..2_000_000_000
}

// The umask takes write access from others, so that no mode here has it.
fn tree() -> impl Strategy<Value = Tree> {
    let modes = prop::sample::select(vec![0o644u32, 0o600, 0o755, 0o444, 0o400]);
    let file =
        (modes, time(), data()).prop_map(|(mode, time, data)| Node::File { mode, time, data });
    let folder = (prop::sample::select(vec![0o755u32, 0o700]), time())
        .prop_map(|(mode, time)| Node::Folder { mode, time });
    let node = prop_oneof![
        5 => file,
        3 => folder,
        1 => name().prop_map(Node::Symlink),
        // Which file it is of follows from the tree.
        1 => Just(Node::Hardlink(PathBuf::new())),
    ];
    prop::collection::vec((any::<prop::sample::Index>(), name(), node), 1..14).prop_map(|items| {
        let mut tree = Tree::new();
        let mut folders = vec![PathBuf::new()];
        let mut files = Vec::new();
        for (parent, name, mut node) in items {
            let path = parent.get(&folders).join(name);
            if tree.contains_key(&path) {
                continue;
            }
            match &mut node {
                Node::Folder { .. } => folders.push(path.clone()),
                Node::File { .. } => files.push(path.clone()),
                Node::Symlink(_) => {}
                Node::Hardlink(_) if files.is_empty() => continue,
                Node::Hardlink(to) => *to = parent.get(&files).clone(),
            }
            tree.insert(path, node);
        }
        tree
    })
}

fn stamp(path: &Path, mode: u32, time: u64) {
    let time = UNIX_EPOCH + Duration::from_secs(time);
    fs::File::open(path).unwrap().set_modified(time).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn write(root: &Path, tree: &Tree) {
    fs::create_dir(root).unwrap();
    for (path, node) in tree {
        let path = root.join(path);
        match node {
            Node::Folder { .. } => fs::create_dir(path).unwrap(),
            Node::File { mode, time, data } => {
                fs::write(&path, data).unwrap();
                stamp(&path, *mode, *time);
            }
            Node::Symlink(to) => symlink(to, path).unwrap(),
            Node::Hardlink(_) => {}
        }
    }
    for (path, node) in tree {
        if let Node::Hardlink(to) = node {
            fs::hard_link(root.join(to), root.join(path)).unwrap();
        }
    }
    // The deepest first, because writing in a folder changes its time.
    for (path, node) in tree.iter().rev() {
        if let Node::Folder { mode, time } = node {
            stamp(&root.join(path), *mode, *time);
        }
    }
}

/// Check that `root` holds `tree`, as far as `kept` goes.
fn check(root: &Path, tree: &Tree, kept: &[Attribute]) -> Result<(), TestCaseError> {
    let mut found = BTreeSet::new();
    let mut folders = vec![root.to_owned()];
    while let Some(folder) = folders.pop() {
        for item in fs::read_dir(folder).unwrap() {
            let path = item.unwrap().path();
            if path.symlink_metadata().unwrap().is_dir() {
                folders.push(path.clone());
            }
            found.insert(path.strip_prefix(root).unwrap().to_owned());
        }
    }
    let expected: BTreeSet<_> = tree.keys().cloned().collect();
    prop_assert_eq!(found, expected);
    for (name, node) in tree {
        let path = root.join(name);
        let metadata = path.symlink_metadata().unwrap();
        let (mode, time) = match node {
            Node::Folder { mode, time } => {
                prop_assert!(metadata.is_dir(), "{name:?}");
                (*mode, *time)
            }
            Node::File { mode, time, data } => {
                prop_assert!(metadata.is_file(), "{name:?}");
                prop_assert!(fs::read(&path).unwrap() == *data, "contents of {name:?}");
                (*mode, *time)
            }
            Node::Symlink(to) => {
                prop_assert_eq!(fs::read_link(&path).unwrap(), PathBuf::from(to));
                continue;
            }
            Node::Hardlink(to) => {
                let to = root.join(to);
                prop_assert!(
                    fs::read(&path).unwrap() == fs::read(&to).unwrap(),
                    "{name:?}"
                );
                if kept.contains(&Attribute::Hardlinks) {
                    let same = metadata.ino() == to.symlink_metadata().unwrap().ino();
                    prop_assert!(same, "{name:?} is no link");
                }
                continue;
            }
        };
        if kept.contains(&Attribute::Mode) {
            prop_assert_eq!(metadata.mode() & 0o777, mode, "mode of {:?}", name);
        }
        if kept.contains(&Attribute::ModifiedTime) {
            prop_assert_eq!(metadata.mtime(), time as i64, "time of {:?}", name);
        }
    }
    Ok(())
}

fn run(request: Request) -> Result<(), TestCaseError> {
    let result = Engine::new().run(request);
    prop_assert!(result.status == Status::Succeeded, "{:?}", result.error);
    Ok(())
}

/// What `format` keeps, from writing it to extracting it.
fn kept(format: Format) -> Vec<Attribute> {
    let support = format.support();
    let mut kept = support.write_metadata;
    kept.retain(|attribute| support.read_metadata.contains(attribute));
    kept
}

/// The formats that this build writes by itself.
fn formats() -> Vec<Format> {
    let formats: Vec<_> = (capabilities::formats().into_iter())
        .filter(|format| {
            let support = format.support();
            support.create.is_available() && support.helper.is_none()
        })
        .collect();
    assert!(formats.len() >= 5, "{formats:?}");
    formats
}

fn extract(archive: &Path, to: &Path, selection: Vec<MemberSelector>) -> Request {
    let extract = Extract {
        archive: archive.into(),
        destination: to.into(),
        conflicts: Default::default(),
        strip_components: 0,
        members: vec![],
        keep_going: false,
        limits: Default::default(),
    };
    if selection.is_empty() {
        return Request::Extract(extract);
    }
    Request::ExtractSelected(ExtractSelected {
        extract,
        selection,
        re_root: false,
        flatten: false,
        special_permissions: Default::default(),
        matching: Default::default(),
    })
}

/// `tree` below the folder `t`, as the archive has it.
fn below(tree: &Tree) -> Tree {
    let top = Path::new("t");
    (tree.iter())
        .map(|(path, node)| {
            let node = match node {
                Node::Hardlink(to) => Node::Hardlink(top.join(to)),
                node => node.clone(),
            };
            (top.join(path), node)
        })
        .collect()
}

/// `tree` without `gone` and what is below it. A link whose file is gone is the file now.
fn without(tree: &Tree, gone: &Path) -> Tree {
    let mut left: Tree = (tree.iter())
        .filter(|(path, _)| !path.starts_with(gone))
        .map(|(path, node)| (path.clone(), node.clone()))
        .collect();
    let mut heirs = BTreeMap::new();
    for (path, node) in &mut left {
        let Node::Hardlink(to) = node else { continue };
        if !to.starts_with(gone) {
            continue;
        }
        match heirs.get(to) {
            Some(heir) => *to = PathBuf::clone(heir),
            None => {
                heirs.insert(to.clone(), path.clone());
                *node = tree[to].clone();
            }
        }
    }
    left
}

fn round_trip(
    format: Format,
    other: Format,
    tree: &Tree,
    pick: &prop::sample::Index,
) -> Result<(), TestCaseError> {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = root.join("source");
    write(&source, tree);
    stamp(&source, 0o755, 1_500_000_000);
    let archive = root.join("archive");
    let mut create = CreateMapped {
        archive: archive.clone(),
        sources: vec![SourceMapping {
            source: source.clone(),
            member: "t".into(),
        }],
        excludes: vec![],
        follow_symlinks: false,
        one_file_system: false,
        encoding: Default::default(),
        overwrite: Default::default(),
    };
    create.encoding.format = Some(format);
    run(Request::CreateMapped(create))?;
    let mut all = below(tree);
    let top = Node::Folder {
        mode: 0o755,
        time: 1_500_000_000,
    };
    all.insert("t".into(), top);

    // The index lists the same, and gives the contents.
    let index = ArchiveIndex::open(&archive).unwrap();
    let mut listed = BTreeSet::new();
    for entry in index.entries() {
        let path: PathBuf = Path::new(&entry.name).components().collect();
        let data = match &all[&path] {
            Node::Folder { .. } => {
                prop_assert_eq!(entry.kind, EntryKind::Directory);
                None
            }
            Node::Symlink(to) => {
                prop_assert_eq!(entry.link_target.as_ref(), Some(to));
                None
            }
            Node::File { data, .. } => Some(data),
            Node::Hardlink(to) => match &all[to] {
                Node::File { data, .. } => Some(data),
                node => panic!("a link to {node:?}"),
            },
        };
        if let Some(data) = data {
            let mut read = Vec::new();
            index
                .read(entry.id)
                .unwrap()
                .read_to_end(&mut read)
                .unwrap();
            prop_assert!(read == *data, "contents of {path:?} in the index");
        }
        listed.insert(path);
    }
    prop_assert_eq!(&listed, &all.keys().cloned().collect());
    drop(index);

    run(extract(&archive, &root.join("whole"), vec![]))?;
    check(&root.join("whole"), &all, &kept(format))?;

    // One member, with what is below it and the folders above.
    let inner: Vec<_> = all.keys().filter(|path| *path != Path::new("t")).collect();
    prop_assume!(!inner.is_empty());
    let one = (*pick.get(&inner)).clone();
    let chosen = vec![MemberSelector::Tree(one.clone())];
    run(extract(&archive, &root.join("part"), chosen))?;
    let mut part = Tree::new();
    for (path, node) in &all {
        if path.starts_with(&one) {
            let node = match node {
                // Its file was not chosen.
                Node::Hardlink(to) if !to.starts_with(&one) => all[to].clone(),
                node => node.clone(),
            };
            part.insert(path.clone(), node);
        }
    }
    let part_root = root.join("part");
    for path in part.keys() {
        let there = part_root.join(path).symlink_metadata().is_ok();
        prop_assert!(there, "{path:?} was not extracted");
    }
    for path in all.keys().filter(|path| !path.starts_with(&one)) {
        let there = part_root.join(path).symlink_metadata().is_ok();
        prop_assert!(
            !there || one.starts_with(path),
            "{path:?} was extracted too"
        );
    }

    // Take it away, add a file, and rename the top folder.
    if format.support().edit.is_available() {
        let added = root.join("added");
        fs::write(&added, "added").unwrap();
        stamp(&added, 0o640, 1_600_000_000);
        run(Request::Edit(Edit {
            verify: false,
            archive: archive.clone(),
            add: vec![],
            add_as: vec![SourceMapping {
                source: added,
                member: "new/added".into(),
            }],
            remove: vec![one.clone()],
            rename: vec![Renaming {
                from: "t".into(),
                to: "moved".into(),
            }],
            comment: None,
        }))?;
        let moved = |path: &Path| Path::new("moved").join(path.strip_prefix("t").unwrap());
        all = (without(&all, &one).into_iter())
            .map(|(path, node)| {
                let node = match node {
                    Node::Hardlink(to) => Node::Hardlink(moved(&to)),
                    node => node,
                };
                (moved(&path).components().collect(), node)
            })
            .collect();
        let edited = root.join("edited");
        run(extract(&archive, &edited, vec![]))?;
        prop_assert_eq!(fs::read(edited.join("new/added")).unwrap(), b"added");
        fs::remove_dir_all(edited.join("new")).unwrap();
        check(&edited, &all, &kept(format))?;
        run(Request::Edit(Edit {
            verify: false,
            archive: archive.clone(),
            add: vec![],
            add_as: vec![],
            remove: vec!["new".into()],
            rename: vec![],
            comment: None,
        }))?;
    }

    let converted = root.join("converted");
    run(Request::Convert(Convert {
        rar: None,
        archive,
        output: converted.clone(),
        format: Some(other),
        level: None,
        overwrite: false,
    }))?;
    run(extract(&converted, &root.join("last"), vec![]))?;
    let mut both = kept(format);
    both.retain(|attribute| kept(other).contains(attribute));
    check(&root.join("last"), &all, &both)
}

/// Every pair of formats has its turn, `count` times in all.
fn round_trips(count: u32) {
    let formats = formats();
    let config = ProptestConfig {
        cases: std::env::var("PROPTEST_CASES")
            .map_or(count, |cases| cases.parse().expect("a number")),
        failure_persistence: None,
        ..ProptestConfig::default()
    };
    let threads: Vec<_> = (formats.iter().copied())
        .map(|format| {
            let (formats, config) = (formats.clone(), config.clone());
            std::thread::spawn(move || {
                let cases = (
                    tree(),
                    prop::sample::select(formats),
                    any::<prop::sample::Index>(),
                );
                let mut runner = proptest::test_runner::TestRunner::new(config);
                (runner.run(&cases, |(tree, other, pick)| {
                    round_trip(format, other, &tree, &pick)
                }))
                .map_err(|error| format!("{format:?}: {error}"))
            })
        })
        .collect();
    let failed: Vec<_> = (threads.into_iter())
        .filter_map(|thread| thread.join().unwrap().err())
        .collect();
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}

#[test]
fn random_folders_come_back_from_every_format() {
    round_trips(32);
}
