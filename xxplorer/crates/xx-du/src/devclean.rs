//! Developer clean-up (`docs/research.md` Part 2, idea 6): build output and caches across every
//! project below a folder, found in a finished scan, so nothing is walked twice.
//!
//! A folder counts only when its project says what it is: `target/` next to `Cargo.toml` or
//! `pom.xml`, `node_modules/` and `.next/` next to `package.json`, `build/` and `.gradle/` next to
//! a Gradle build, `.tox/` next to a Python project, any `__pycache__/`, a folder holding
//! `pyvenv.cfg` (a virtualenv) or `CMakeCache.txt` (an out-of-source CMake build), plus the
//! shared Go, Maven, Gradle and Xcode caches at their usual places. A folder that holds sources
//! itself (`.git`, `Cargo.toml`, `CMakeLists.txt`, …) is never offered, whatever its name.
//!
//! "Touched" is the newest file time in the project outside its build output, `.git` and the
//! like, so a build doesn't make an abandoned project look fresh. Each item can say which of the
//! project's own clean commands would empty it ([`CleanCommand`]).
//!
//! On a Mac (MAC-D9) it also finds Xcode's device support files and simulator caches, the
//! simulators themselves, iOS device backups, Homebrew's download cache, other apps' caches in
//! `~/Library/Caches` (not Apple's own, which macOS protects), and disk images left in
//! Downloads for more than [`OLD_DOWNLOAD_DAYS`] days. Only [`What::rebuilt`] kinds come back
//! by themselves; the list says which don't.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use crate::tree::{NodeId, SizeMode, Tree};

/// What kind of build output or cache a folder is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum What {
    RustTarget,
    MavenTarget,
    NodeModules,
    NextBuild,
    PythonBytecode,
    PythonVenv,
    Tox,
    GradleBuild,
    GradleProjectCache,
    CMakeBuild,
    GoBuildCache,
    GoModCache,
    MavenRepository,
    GradleCaches,
    XcodeDerivedData,
    /// `~/Library/Developer/Xcode/iOS DeviceSupport` and its watchOS and tvOS siblings.
    XcodeDeviceSupport,
    /// `~/Library/Developer/CoreSimulator/Caches`.
    SimulatorCaches,
    /// `~/Library/Developer/CoreSimulator/Devices`: every simulator and the apps in it.
    SimulatorDevices,
    /// `~/Library/Application Support/MobileSync/Backup`.
    IosBackups,
    /// `~/Library/Caches/Homebrew`.
    HomebrewCache,
    /// The rest of `~/Library/Caches`, Apple's own left out.
    AppCaches,
    /// Disk images in Downloads, untouched for [`OLD_DOWNLOAD_DAYS`] days.
    OldDiskImages,
    #[cfg(windows)]
    DotNetBin,
    #[cfg(windows)]
    DotNetObj,
    #[cfg(windows)]
    NuGetPackages,
    #[cfg(windows)]
    NuGetHttpCache,
    #[cfg(windows)]
    PipCache,
}

/// Downloaded disk images older than this are offered (MAC-D9).
pub const OLD_DOWNLOAD_DAYS: u64 = 30;

impl What {
    /// What it is, for the list.
    pub fn label(self) -> &'static str {
        match self {
            What::RustTarget => "Rust build output",
            What::MavenTarget => "Maven build output",
            What::NodeModules => "Node packages",
            What::NextBuild => "Next.js build",
            What::PythonBytecode => "Python bytecode",
            What::PythonVenv => "Python virtualenv",
            What::Tox => "tox environments",
            What::GradleBuild => "Gradle build output",
            What::GradleProjectCache => "Gradle project cache",
            What::CMakeBuild => "CMake build",
            What::GoBuildCache => "Go build cache",
            What::GoModCache => "Go module cache",
            What::MavenRepository => "Maven repository",
            What::GradleCaches => "Gradle caches",
            What::XcodeDerivedData => "Xcode DerivedData",
            What::XcodeDeviceSupport => "Xcode device support",
            What::SimulatorCaches => "Simulator caches",
            What::SimulatorDevices => "Simulators",
            What::IosBackups => "iPhone and iPad backups",
            What::HomebrewCache => "Homebrew downloads",
            What::AppCaches => "App caches",
            What::OldDiskImages => "Old disk images in Downloads",
            #[cfg(windows)]
            What::DotNetBin => ".NET build output",
            #[cfg(windows)]
            What::DotNetObj => ".NET intermediate output",
            #[cfg(windows)]
            What::NuGetPackages => "NuGet packages",
            #[cfg(windows)]
            What::NuGetHttpCache => "NuGet HTTP cache",
            #[cfg(windows)]
            What::PipCache => "pip cache",
        }
    }

    /// Whether it comes back by itself when needed (a build, a download, the next device
    /// connection). Simulators lose the apps and data in them; backups and old downloads are
    /// gone for good.
    pub fn rebuilt(self) -> bool {
        !matches!(
            self,
            What::SimulatorDevices | What::IosBackups | What::OldDiskImages
        )
    }

    /// A cache every project shares, rather than one project's output.
    pub fn shared(self) -> bool {
        let shared = matches!(
            self,
            What::GoBuildCache
                | What::GoModCache
                | What::MavenRepository
                | What::GradleCaches
                | What::XcodeDerivedData
                | What::XcodeDeviceSupport
                | What::SimulatorCaches
                | What::SimulatorDevices
                | What::IosBackups
                | What::HomebrewCache
                | What::AppCaches
                | What::OldDiskImages
        );
        #[cfg(windows)]
        let shared = shared
            || matches!(
                self,
                What::NuGetPackages | What::NuGetHttpCache | What::PipCache
            );
        shared
    }
}

/// One thing to clean: a project's build output of one kind (several folders for
/// `__pycache__`), or a shared cache.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub what: What,
    /// The project folder; `None` for a shared cache.
    pub project: Option<NodeId>,
    pub folders: Vec<NodeId>,
    pub size: u64,
    /// Items in the folders, the folders included.
    pub items: u64,
    /// A project: its newest file outside build output. A shared cache: its newest entry.
    pub touched: Option<SystemTime>,
}

// What a folder holds, from its entries' names.
const CARGO: u16 = 1;
const POM: u16 = 1 << 1;
const PACKAGE_JSON: u16 = 1 << 2;
const GRADLE: u16 = 1 << 3;
const PYTHON: u16 = 1 << 4;
const PYVENV: u16 = 1 << 5;
const CMAKE_CACHE: u16 = 1 << 6;
const CMAKE_LISTS: u16 = 1 << 7;
const GIT: u16 = 1 << 8;
/// A folder with any of these holds sources: never offered for cleaning. `package.json` isn't
/// one, since `.next/` keeps its own.
const SOURCES: u16 = CARGO | POM | GRADLE | PYTHON | CMAKE_LISTS | GIT;

#[cfg(windows)]
const DOTNET: u16 = 1 << 9;

fn named(raw: &[u8], literal: &[u8]) -> bool {
    #[cfg(unix)]
    {
        raw == literal
    }
    #[cfg(windows)]
    {
        // Tool conventions are ASCII. Match case-insensitively in the UTF-16 arena
        // without converting or normalizing a single component of the actual path.
        raw.len() == literal.len() * 2
            && raw
                .as_chunks::<2>()
                .0
                .iter()
                .zip(literal)
                .all(|(unit, letter)| unit[1] == 0 && unit[0].eq_ignore_ascii_case(letter))
    }
}

const MARKERS: &[(&[u8], u16)] = &[
    (b"Cargo.toml", CARGO),
    (b"pom.xml", POM),
    (b"package.json", PACKAGE_JSON),
    (b"build.gradle", GRADLE),
    (b"build.gradle.kts", GRADLE),
    (b"settings.gradle", GRADLE),
    (b"settings.gradle.kts", GRADLE),
    (b"pyproject.toml", PYTHON),
    (b"setup.py", PYTHON),
    (b"setup.cfg", PYTHON),
    (b"requirements.txt", PYTHON),
    (b"Pipfile", PYTHON),
    (b"tox.ini", PYTHON),
    (b"pyvenv.cfg", PYVENV),
    (b"CMakeCache.txt", CMAKE_CACHE),
    (b"CMakeLists.txt", CMAKE_LISTS),
    (b".git", GIT),
];

fn marker(name: &[u8]) -> u16 {
    MARKERS
        .iter()
        .find_map(|&(literal, marker)| named(name, literal).then_some(marker))
        .unwrap_or(0)
}

fn markers(tree: &Tree, dir: NodeId) -> u16 {
    tree.children(dir).fold(0, |m, c| {
        let flag = marker(tree.name(c));
        #[cfg(windows)]
        {
            if tree.kind(c) == crate::Kind::File && !blocked(tree, c) {
                let dotnet = [b".csproj".as_slice(), b".fsproj", b".vbproj"]
                    .iter()
                    .any(|s| suffix(tree.name(c), s));
                m | flag | if dotnet { DOTNET } else { 0 }
            } else {
                // A .git worktree pointer can be either a file or a directory.
                // An opaque marker is not evidence that a project produces output.
                m | (flag & GIT)
            }
        }
        #[cfg(unix)]
        {
            m | flag
        }
    })
}

#[cfg(windows)]
fn suffix(name: &[u8], suffix: &[u8]) -> bool {
    name.len()
        .checked_sub(suffix.len() * 2)
        .is_some_and(|start| named(&name[start..], suffix))
}

#[cfg(windows)]
fn blocked(tree: &Tree, id: NodeId) -> bool {
    use crate::flags;
    tree.flags(id)
        & (flags::SKIPPED
            | flags::ONLINE_ONLY
            | flags::READ_ERROR
            | flags::CHANGED
            | flags::INCOMPLETE
            | flags::WINDOWS_INSTALLATION
            | flags::REMOVED)
        != 0
}

#[cfg(windows)]
fn dotnet_bin(tree: &Tree, dir: NodeId) -> bool {
    // A hand-written bin directory is common. Only accept the whole folder if
    // every direct child is a standard profile with a generated .NET receipt.
    let mut profiles = tree.children(dir).peekable();
    profiles.peek().is_some()
        && profiles.all(|p| {
            tree.is_dir(p)
                && (named(tree.name(p), b"Debug") || named(tree.name(p), b"Release"))
                && (dotnet_receipt(tree, p)
                    || tree
                        .children(p)
                        .filter(|&f| tree.is_dir(f))
                        .any(|f| dotnet_receipt(tree, f)))
        })
}

#[cfg(windows)]
fn dotnet_receipt(tree: &Tree, dir: NodeId) -> bool {
    tree.children(dir)
        .any(|c| tree.kind(c) == crate::Kind::File && suffix(tree.name(c), b".deps.json"))
}

/// A folder entered on the way down.
struct Open {
    id: NodeId,
    markers: u16,
    /// Newest file time below it so far (seconds), build output left out.
    newest: i64,
}

/// What `dir` is, from its name, its own entries and its parents'.
fn classify(
    tree: &Tree,
    dir: NodeId,
    own: u16,
    up: &[Open],
    mac: bool,
    #[cfg(windows)] local_app_data: Option<&Path>,
) -> Option<What> {
    if own & SOURCES != 0 {
        return None;
    }
    #[cfg(windows)]
    if own & DOTNET != 0 {
        return None;
    }
    if mac && let Some(what) = classify_mac(tree, dir, up) {
        return Some(what);
    }
    if own & PYVENV != 0 {
        return Some(What::PythonVenv);
    }
    if own & CMAKE_CACHE != 0 {
        return Some(What::CMakeBuild);
    }
    let parent = up.last()?;
    let name_at = |back: usize, expected: &[u8]| {
        up.len()
            .checked_sub(back + 1)
            .is_some_and(|i| named(tree.name(up[i].id), expected))
    };
    let is = |s: &[u8]| named(tree.name(dir), s);
    let has = |m: u16| parent.markers & m != 0;
    #[cfg(windows)]
    {
        use xx_winapi::directory::rename::NameCase;
        let at_local_app_data = |n: NodeId| {
            local_app_data.is_some_and(|root| {
                NameCase::Insensitive
                    .same_name(tree.path(n).as_os_str(), root.as_os_str())
                    .unwrap_or(false)
            })
        };
        if has(DOTNET) {
            if is(b"bin") && dotnet_bin(tree, dir) {
                return Some(What::DotNetBin);
            }
            if is(b"obj")
                && tree.children(dir).any(|c| {
                    tree.kind(c) == crate::Kind::File && named(tree.name(c), b"project.assets.json")
                })
            {
                return Some(What::DotNetObj);
            }
        }
        if is(b"packages") && name_at(0, b".nuget") {
            return Some(What::NuGetPackages);
        }
        if is(b"v3-cache")
            && name_at(0, b"NuGet")
            && tree.parent(parent.id).is_some_and(at_local_app_data)
        {
            return Some(What::NuGetHttpCache);
        }
        if is(b"Cache")
            && name_at(0, b"pip")
            && tree.parent(parent.id).is_some_and(at_local_app_data)
        {
            return Some(What::PipCache);
        }
        if is(b"go-build") && at_local_app_data(parent.id) {
            return Some(What::GoBuildCache);
        }
    }

    let what = if is(b"target") && has(CARGO) {
        What::RustTarget
    } else if is(b"target") && has(POM) {
        What::MavenTarget
    } else if is(b"node_modules") && has(PACKAGE_JSON) {
        What::NodeModules
    } else if is(b".next") && has(PACKAGE_JSON) {
        What::NextBuild
    } else if is(b"__pycache__") {
        What::PythonBytecode
    } else if is(b".tox") && has(PYTHON) {
        What::Tox
    } else if is(b"build") && has(GRADLE) {
        What::GradleBuild
    } else if is(b".gradle") && has(GRADLE) {
        What::GradleProjectCache
    } else if is(b"go-build") && name_at(0, b".cache") {
        What::GoBuildCache
    } else if is(b"mod") && name_at(0, b"pkg") && name_at(1, b"go") {
        What::GoModCache
    } else if is(b"repository") && name_at(0, b".m2") {
        What::MavenRepository
    } else if is(b"caches") && name_at(0, b".gradle") {
        What::GradleCaches
    } else if is(b"DerivedData") && name_at(0, b"Xcode") {
        What::XcodeDerivedData
    } else {
        return None;
    };
    Some(what)
}

/// The Mac's own places (MAC-D9), by the names of the folders above.
fn classify_mac(tree: &Tree, dir: NodeId, up: &[Open]) -> Option<What> {
    let name_at = |back: usize| {
        up.len()
            .checked_sub(back + 1)
            .map(|i| tree.name(up[i].id))
            .unwrap_or_default()
    };
    let name = tree.name(dir);
    Some(match (name_at(1), name_at(0), name) {
        (_, b"Xcode", n) if n.ends_with(b" DeviceSupport") => What::XcodeDeviceSupport,
        (b"Developer", b"CoreSimulator", b"Caches") => What::SimulatorCaches,
        (b"Developer", b"CoreSimulator", b"Devices") => What::SimulatorDevices,
        (b"Application Support", b"MobileSync", b"Backup") => What::IosBackups,
        (b"Library", b"Caches", b"Homebrew") => What::HomebrewCache,
        // Apple's caches are protected and remade at once; ours would empty itself mid-run.
        (b"Library", b"Caches", n)
            if !n.starts_with(b"com.apple.")
                && !n.starts_with(b".")
                && n != b"CloudKit"
                && n != b"FamilyCircle"
                && !n.starts_with(b"xxplorer")
                && !n.starts_with(b"io.xxplorer") =>
        {
            What::AppCaches
        }
        _ => return None,
    })
}

/// A disk image left in Downloads (MAC-D9): `.dmg`, `.iso` or `.pkg`, older than
/// [`OLD_DOWNLOAD_DAYS`] by its own time.
fn old_download(tree: &Tree, file: NodeId, up: &[Open], now: SystemTime) -> bool {
    let name = tree.name(file).to_ascii_lowercase();
    let image = [&b".dmg"[..], b".iso", b".pkg"]
        .iter()
        .any(|ext| name.ends_with(ext));
    image
        && up.last().is_some_and(|p| tree.name(p.id) == b"Downloads")
        && tree.mtime(file).is_some_and(|t| {
            now.duration_since(t)
                .is_ok_and(|age| age > Duration::from_secs(OLD_DOWNLOAD_DAYS * 86_400))
        })
}

/// Folders not looked into: nothing to clean there, and their times don't count as touching a
/// project (the Trash, installed Python packages, git's own store).
fn skipped(tree: &Tree, dir: NodeId, up: &[Open]) -> bool {
    let name = tree.name(dir);
    #[cfg(unix)]
    let trash = name.starts_with(b".Trash");
    #[cfg(windows)]
    let trash = named(name, b"$Recycle.Bin");
    trash
        || (named(name, b"Trash") && up.last().is_some_and(|p| named(tree.name(p.id), b"share")))
        || named(name, b"site-packages")
        || named(name, b"dist-packages")
        || named(name, b".git")
}

fn seconds(t: Option<SystemTime>) -> i64 {
    t.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

fn time(secs: i64) -> Option<SystemTime> {
    (secs > 0).then(|| SystemTime::UNIX_EPOCH + Duration::from_secs(secs as u64))
}

/// Build output and caches below `root` (not `root` itself), largest first. One pass over the
/// tree, handing a recognized subtree to the Windows shape check instead of
/// enumerating it again for classification.
pub fn find(tree: &Tree, root: NodeId, mode: SizeMode) -> Vec<Item> {
    #[cfg(windows)]
    let local_app_data = xx_winapi::known_folders::KnownFolder::LocalAppData
        .path()
        .ok()
        .and_then(|p| xx_core::windows_path::resolve_folder_argument(&p).ok());
    find_with(
        tree,
        root,
        mode,
        cfg!(target_os = "macos"),
        SystemTime::now(),
        #[cfg(windows)]
        local_app_data.as_deref(),
    )
}

/// [`find`], with the Mac's places (`mac`) and the time downloads are judged by.
pub fn find_with(
    tree: &Tree,
    root: NodeId,
    mode: SizeMode,
    mac: bool,
    now: SystemTime,
    #[cfg(windows)] local_app_data: Option<&Path>,
) -> Vec<Item> {
    #[cfg(windows)]
    if tree.info.cancelled
        || (!tree.info.complete && tree.info.duration.is_zero())
        || (tree.info.imported && tree.root_id.is_none())
    {
        return Vec::new();
    }
    enum Step {
        Enter(NodeId),
        Exit,
    }
    let mut steps = vec![Step::Enter(root)];
    let mut up: Vec<Open> = Vec::new();
    let mut found: Vec<(What, Option<NodeId>, NodeId)> = Vec::new();
    // Projects whose newest time is wanted, filled in as each is left.
    let mut touched: HashMap<NodeId, i64> = HashMap::new();
    while let Some(step) = steps.pop() {
        let id = match step {
            Step::Enter(id) => id,
            Step::Exit => {
                let done = up.pop().expect("an Exit for every Enter");
                if let Some(t) = touched.get_mut(&done.id) {
                    *t = done.newest;
                }
                if let Some(parent) = up.last_mut() {
                    parent.newest = parent.newest.max(done.newest);
                }
                continue;
            }
        };
        #[cfg(windows)]
        if blocked(tree, id) || !matches!(tree.kind(id), crate::Kind::File | crate::Kind::Dir) {
            continue;
        }
        if !tree.is_dir(id) {
            if mac && old_download(tree, id, &up, now) {
                found.push((What::OldDiskImages, None, id));
                continue;
            }
            if let Some(parent) = up.last_mut() {
                parent.newest = parent.newest.max(seconds(tree.mtime(id)));
            }
            continue;
        }
        let own = markers(tree, id);
        if id != root {
            if let Some(what) = classify(
                tree,
                id,
                own,
                &up,
                mac,
                #[cfg(windows)]
                local_app_data,
            ) {
                #[cfg(windows)]
                if crate::verify::check_displayed(tree, id).is_err() {
                    // This subtree isn't a safe cleanup target. Don't propose its
                    // descendants separately, or use its times to date the project.
                    continue;
                }
                let project = if what.shared() {
                    None
                } else if what == What::PythonBytecode {
                    // Bytecode is everywhere in a Python tree: one row for its project.
                    up.iter()
                        .rev()
                        .find(|o| o.markers & (PYTHON | GIT) != 0)
                        .or(up.last())
                        .map(|o| o.id)
                } else {
                    up.last().map(|o| o.id)
                };
                if let Some(p) = project {
                    touched.insert(p, 0);
                }
                found.push((what, project, id));
                continue;
            }
            if skipped(tree, id, &up) {
                continue;
            }
        }
        up.push(Open {
            id,
            markers: own,
            newest: 0,
        });
        steps.push(Step::Exit);
        steps.extend(tree.children(id).map(Step::Enter));
    }

    let mut groups: HashMap<(What, Option<NodeId>), Vec<NodeId>> = HashMap::new();
    for (what, project, folder) in found {
        groups.entry((what, project)).or_default().push(folder);
    }
    let mut items: Vec<Item> = groups
        .into_iter()
        .map(|((what, project), mut folders)| {
            folders.sort_unstable();
            let touched = match project {
                Some(p) => time(touched.get(&p).copied().unwrap_or(0)),
                None => folders.iter().filter_map(|&f| tree.newest(f)).max(),
            };
            Item {
                what,
                project,
                size: folders.iter().map(|&f| tree.size(f, mode)).sum(),
                items: folders.iter().map(|&f| tree.items(f) + 1).sum(),
                folders,
                touched,
            }
        })
        .filter(|i| i.size > 0)
        .collect();
    items.sort_by(|a, b| {
        b.size
            .cmp(&a.size)
            .then_with(|| a.folders.first().cmp(&b.folders.first()))
    });
    items
}

/// The top of the system's disk, where no project's settings apply.
fn top() -> PathBuf {
    #[cfg(windows)]
    if let Some(mut drive) = std::env::var_os("SystemDrive") {
        drive.push(r"\");
        return drive.into();
    }
    PathBuf::from("/")
}

/// A project's own way of emptying its build output, run without a shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanCommand {
    /// The program's name, found on `PATH` (or a usual install place) when run.
    pub program: &'static str,
    pub args: Vec<OsString>,
    pub env: Vec<(&'static str, OsString)>,
    pub cwd: PathBuf,
    /// How it reads in a menu: "cargo clean".
    pub label: &'static str,
}

impl CleanCommand {
    /// The command for `item`, if its kind has one. Every path is given in full, so a
    /// `CARGO_TARGET_DIR` or `GOCACHE` elsewhere can't point it at another folder.
    pub fn for_item(tree: &Tree, item: &Item) -> Option<Self> {
        let [folder] = item.folders.as_slice() else {
            return None;
        };
        // Not every tool takes `\\?\C:\`.
        let path = |id| tree.plain_path(id);
        let folder = path(*folder);
        let project = item.project.map(path);
        let os = |s: &str| OsString::from(s);
        Some(match item.what {
            // Run from the top: a `rust-toolchain.toml` in the project would otherwise have rustup
            // install a toolchain just to delete a folder.
            What::RustTarget => CleanCommand {
                program: "cargo",
                args: vec![
                    os("clean"),
                    os("--manifest-path"),
                    project?.join("Cargo.toml").into(),
                    os("--target-dir"),
                    folder.into(),
                ],
                env: Vec::new(),
                cwd: top(),
                label: "cargo clean",
            },
            What::MavenTarget => {
                let project = project?;
                CleanCommand {
                    program: "mvn",
                    args: vec![
                        os("--batch-mode"),
                        os("--quiet"),
                        os("--file"),
                        project.join("pom.xml").into(),
                        os("clean"),
                    ],
                    env: Vec::new(),
                    cwd: project,
                    label: "mvn clean",
                }
            }
            What::CMakeBuild => CleanCommand {
                program: "cmake",
                args: vec![
                    os("--build"),
                    folder.clone().into(),
                    os("--target"),
                    os("clean"),
                ],
                env: Vec::new(),
                cwd: folder,
                label: "cmake --target clean",
            },
            What::GoBuildCache => CleanCommand {
                program: "go",
                args: vec![os("clean"), os("-cache")],
                env: vec![("GOCACHE", folder.into())],
                cwd: top(),
                label: "go clean -cache",
            },
            // The module cache is read-only on disk, so Trash can't take it: Go's way can.
            What::GoModCache => CleanCommand {
                program: "go",
                args: vec![os("clean"), os("-modcache")],
                env: vec![("GOMODCACHE", folder.into())],
                cwd: top(),
                label: "go clean -modcache",
            },
            // Only the simulators of runtimes no longer installed: the "old" ones (MAC-D9).
            What::SimulatorDevices => CleanCommand {
                program: "xcrun",
                args: vec![os("simctl"), os("delete"), os("unavailable")],
                env: Vec::new(),
                cwd: top(),
                label: "xcrun simctl delete unavailable",
            },
            What::HomebrewCache => CleanCommand {
                program: "brew",
                args: vec![os("cleanup"), os("--prune=all")],
                env: vec![("HOMEBREW_CACHE", folder.into())],
                cwd: top(),
                label: "brew cleanup",
            },
            _ => return None,
        })
    }

    /// The program on `PATH`, else where rustup, Go and pip put them (a desktop session's
    /// `PATH` often lacks `~/.cargo/bin`).
    pub fn resolve(&self) -> Option<PathBuf> {
        let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        #[cfg(windows)]
        let home = xx_core::dirs::windows::profile().ok();
        #[cfg(unix)]
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if let Some(home) = home {
            dirs.extend([
                home.join(".cargo/bin"),
                home.join(".local/bin"),
                home.join("go/bin"),
            ]);
        }
        #[cfg(windows)]
        if let Some(programs) = std::env::var_os("ProgramFiles").map(PathBuf::from) {
            dirs.extend([programs.join(r"Go\bin"), programs.join(r"CMake\bin")]);
        }
        #[cfg(unix)]
        dirs.extend(
            [
                "/usr/local/go/bin",
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/usr/bin",
            ]
            .map(PathBuf::from),
        );
        self.resolve_in(&dirs)
    }

    /// The program in the first of `dirs` that has it as an executable file. On Windows that is an
    /// `.exe`: a `.cmd`, such as Maven's, would read some names in a path as commands.
    pub fn resolve_in(&self, dirs: &[PathBuf]) -> Option<PathBuf> {
        dirs.iter()
            .filter(|d| d.is_absolute())
            .map(|d| d.join(format!("{}{}", self.program, std::env::consts::EXE_SUFFIX)))
            .find(|p| {
                std::fs::metadata(p).is_ok_and(|m| {
                    #[cfg(unix)]
                    let runs = std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o111;
                    #[cfg(windows)]
                    let runs = 1;
                    m.is_file() && runs != 0
                })
            })
    }

    /// Run it with `program` (from [`resolve`](Self::resolve)) and wait. The error is the
    /// last line it wrote to stderr, or how it ended.
    pub fn run_with(&self, program: &Path) -> Result<(), String> {
        let mut command = Command::new(program);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let out = command
            .args(&self.args)
            .envs(self.env.iter().map(|(k, v)| (*k, v)))
            .current_dir(&self.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("{} couldn't start: {e}", self.program))?;
        if out.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&out.stderr);
        Err(stderr
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{} failed ({})", self.label, out.status)))
    }

    /// [`resolve`](Self::resolve), then [`run_with`](Self::run_with).
    pub fn run(&self) -> Result<(), String> {
        let program = self
            .resolve()
            .ok_or_else(|| format!("{} isn't installed (not on PATH)", self.program))?;
        self.run_with(&program)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ScanOptions, scan_path};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    fn write(root: &Path, rel: &str, bytes: usize) {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, vec![b'x'; bytes]).unwrap();
    }

    fn set_time(root: &Path, rel: &str, secs: u64) {
        std::fs::File::options()
            .write(true)
            .open(root.join(rel))
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    }

    fn scan(root: &Path) -> Tree {
        let opts = ScanOptions {
            one_filesystem: false,
            ..ScanOptions::default()
        };
        scan_path(root, &opts, &Arc::new(AtomicBool::new(false)), |_, _| {})
    }

    fn rel(tree: &Tree, id: NodeId) -> String {
        tree.path(id)
            .strip_prefix(&tree.info.root)
            .unwrap()
            .components()
            .map(|p| p.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// The Mac's places (MAC-D9): found only with `mac`, Apple's caches left alone, and only
    /// old images in Downloads.
    #[cfg(unix)]
    #[test]
    fn finds_the_macs_caches_and_old_downloads() {
        let d = tempfile::tempdir().unwrap();
        let r = &d.path().canonicalize().unwrap();
        let lib = "home/Library";
        write(
            r,
            &format!("{lib}/Developer/Xcode/DerivedData/App-x/Build/a"),
            900,
        );
        write(
            r,
            &format!("{lib}/Developer/Xcode/iOS DeviceSupport/18.0/x"),
            800,
        );
        write(
            r,
            &format!("{lib}/Developer/CoreSimulator/Caches/dyld/x"),
            700,
        );
        write(
            r,
            &format!("{lib}/Developer/CoreSimulator/Devices/ABC/data/x"),
            600,
        );
        write(
            r,
            &format!("{lib}/Application Support/MobileSync/Backup/00008/x"),
            500,
        );
        write(r, &format!("{lib}/Caches/Homebrew/downloads/x.tar.gz"), 400);
        write(r, &format!("{lib}/Caches/com.spotify.client/x"), 300);
        write(r, &format!("{lib}/Caches/org.mozilla.firefox/x"), 200);
        write(r, &format!("{lib}/Caches/com.apple.Safari/x"), 5_000);
        write(r, "home/Downloads/Old.dmg", 100);
        write(r, "home/Downloads/old.ISO", 90);
        write(r, "home/Downloads/New.dmg", 80);
        write(r, "home/Downloads/notes.txt", 70);
        write(r, "home/Documents/Kept.dmg", 60);
        // Times are kept from 2000 on: 2025-01-01 and days after it.
        let day = |n: u64| 1_735_689_600 + n * 86_400;
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(day(100));
        for old in [
            "home/Downloads/Old.dmg",
            "home/Downloads/old.ISO",
            "home/Documents/Kept.dmg",
        ] {
            set_time(r, old, day(10));
        }
        set_time(r, "home/Downloads/New.dmg", day(90));
        let tree = scan(r);
        let found = find_with(&tree, crate::ROOT, SizeMode::Apparent, true, now);
        let mut got: Vec<(What, Vec<String>)> = found
            .iter()
            .map(|i| {
                let mut folders: Vec<String> = i.folders.iter().map(|&f| rel(&tree, f)).collect();
                folders.sort();
                (i.what, folders)
            })
            .collect();
        got.sort();
        let lib = |p: &str| format!("home/Library/{p}");
        assert_eq!(
            got,
            vec![
                (
                    What::XcodeDerivedData,
                    vec![lib("Developer/Xcode/DerivedData")]
                ),
                (
                    What::XcodeDeviceSupport,
                    vec![lib("Developer/Xcode/iOS DeviceSupport")]
                ),
                (
                    What::SimulatorCaches,
                    vec![lib("Developer/CoreSimulator/Caches")]
                ),
                (
                    What::SimulatorDevices,
                    vec![lib("Developer/CoreSimulator/Devices")]
                ),
                (
                    What::IosBackups,
                    vec![lib("Application Support/MobileSync/Backup")]
                ),
                (What::HomebrewCache, vec![lib("Caches/Homebrew")]),
                (
                    What::AppCaches,
                    vec![
                        lib("Caches/com.spotify.client"),
                        lib("Caches/org.mozilla.firefox")
                    ]
                ),
                (
                    What::OldDiskImages,
                    vec![
                        "home/Downloads/Old.dmg".into(),
                        "home/Downloads/old.ISO".into()
                    ]
                ),
            ]
        );
        let images = found
            .iter()
            .find(|i| i.what == What::OldDiskImages)
            .unwrap();
        assert_eq!((images.size, images.items), (190, 2));
        assert!(!What::IosBackups.rebuilt() && What::HomebrewCache.rebuilt());
        let simulators = found
            .iter()
            .find(|i| i.what == What::SimulatorDevices)
            .unwrap();
        assert_eq!(
            CleanCommand::for_item(&tree, simulators).unwrap().label,
            "xcrun simctl delete unavailable"
        );

        // Elsewhere only the cross-platform rules apply.
        let linux = find_with(&tree, crate::ROOT, SizeMode::Apparent, false, now);
        assert_eq!(
            linux.iter().map(|i| i.what).collect::<Vec<_>>(),
            [What::XcodeDerivedData]
        );
    }

    /// Each kind is found where its project marks it, and only there.
    #[test]
    fn finds_build_output_by_project_markers() {
        let d = tempfile::tempdir().unwrap();
        let r = &d.path().canonicalize().unwrap();
        // Projects.
        write(r, "rust/Cargo.toml", 10);
        write(r, "rust/src/main.rs", 10);
        write(r, "rust/target/debug/app", 50_000);
        write(r, "maven/pom.xml", 10);
        write(r, "maven/target/app.jar", 4_000);
        write(r, "web/package.json", 10);
        write(r, "web/node_modules/a/package.json", 10);
        write(r, "web/node_modules/a/node_modules/b/index.js", 3_000);
        write(r, "web/.next/package.json", 10);
        write(r, "web/.next/cache/x", 2_000);
        write(r, "py/pyproject.toml", 10);
        write(r, "py/pkg/__pycache__/a.pyc", 100);
        write(r, "py/pkg/sub/__pycache__/b.pyc", 100);
        write(r, "py/.venv/pyvenv.cfg", 10);
        write(
            r,
            "py/.venv/lib/python3.13/site-packages/x/__pycache__/c.pyc",
            900,
        );
        write(r, "py/.tox/py313/x", 500);
        write(r, "gradle/settings.gradle.kts", 10);
        write(r, "gradle/build/libs/app.jar", 700);
        write(r, "gradle/.gradle/8.0/x", 300);
        write(r, "cmake/CMakeLists.txt", 10);
        write(r, "cmake/out/CMakeCache.txt", 10);
        write(r, "cmake/out/main.o", 800);
        // Shared caches.
        write(r, "home/.m2/repository/org/x.jar", 600);
        write(r, "home/.cache/go-build/00/x", 400);
        write(r, "home/go/pkg/mod/github.com/x/y.go", 200);
        write(r, "home/.gradle/caches/x", 150);
        // Not build output.
        write(r, "notrust/target/x", 1_000); // no Cargo.toml beside it
        write(r, "insrc/CMakeLists.txt", 10); // an in-source CMake build is the project itself
        write(r, "insrc/CMakeCache.txt", 10);
        write(r, "insrc/main.c", 1_000);
        write(r, "odd/Cargo.toml", 10);
        write(r, "odd/target/Cargo.toml", 10); // holds sources: never offered
        write(r, "odd/target/src/lib.rs", 1_000);
        write(r, "home/.local/share/Trash/files/old/Cargo.toml", 10);
        write(r, "home/.local/share/Trash/files/old/target/x", 1_000);
        write(r, "lib/python3/site-packages/y/__pycache__/d.pyc", 100);

        let tree = scan(r);
        let items = find(&tree, crate::ROOT, SizeMode::Apparent);
        let mut got: Vec<(What, Option<String>, Vec<String>)> = items
            .iter()
            .map(|i| {
                (
                    i.what,
                    i.project.map(|p| rel(&tree, p)),
                    i.folders.iter().map(|&f| rel(&tree, f)).collect(),
                )
            })
            .collect();
        got.sort();
        let p = |s: &str| Some(s.to_owned());
        let f = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut want = vec![
            (What::RustTarget, p("rust"), f(&["rust/target"])),
            (What::MavenTarget, p("maven"), f(&["maven/target"])),
            (What::NodeModules, p("web"), f(&["web/node_modules"])),
            (What::NextBuild, p("web"), f(&["web/.next"])),
            (
                What::PythonBytecode,
                p("py"),
                f(&["py/pkg/__pycache__", "py/pkg/sub/__pycache__"]),
            ),
            (What::PythonVenv, p("py"), f(&["py/.venv"])),
            (What::Tox, p("py"), f(&["py/.tox"])),
            (What::GradleBuild, p("gradle"), f(&["gradle/build"])),
            (
                What::GradleProjectCache,
                p("gradle"),
                f(&["gradle/.gradle"]),
            ),
            (What::CMakeBuild, p("cmake"), f(&["cmake/out"])),
            (What::GoBuildCache, None, f(&["home/.cache/go-build"])),
            (What::GoModCache, None, f(&["home/go/pkg/mod"])),
            (What::MavenRepository, None, f(&["home/.m2/repository"])),
            (What::GradleCaches, None, f(&["home/.gradle/caches"])),
        ];
        // Bytecode folders are listed in node order; compare as sets.
        for (_, _, v) in got.iter_mut().chain(want.iter_mut()) {
            v.sort();
        }
        want.sort();
        assert_eq!(got, want);
        // Largest first; sizes are the folders' totals.
        assert_eq!(items[0].what, What::RustTarget);
        assert!(items.windows(2).all(|w| w[0].size >= w[1].size));
        let pyc = items
            .iter()
            .find(|i| i.what == What::PythonBytecode)
            .unwrap();
        assert_eq!(pyc.size, tree.size(pyc.folders[0], SizeMode::Apparent) * 2);
        assert_eq!(pyc.items, 4, "two folders and a file in each");
        // Below a zoomed-in folder, only what's there.
        let web = tree.find(&r.join("web")).unwrap();
        let whats: Vec<_> = find(&tree, web, SizeMode::Apparent)
            .iter()
            .map(|i| i.what)
            .collect();
        assert_eq!(whats, [What::NodeModules, What::NextBuild]);
        // A found folder is never offered from within: zoomed into it, nothing.
        let target = tree.find(&r.join("rust/target")).unwrap();
        assert!(find(&tree, target, SizeMode::Apparent).is_empty());
    }

    /// A project's "touched" time ignores its build output, so a recent build doesn't hide that
    /// the sources are old; a shared cache's is when it was last written.
    #[test]
    fn touched_ignores_build_output() {
        let d = tempfile::tempdir().unwrap();
        let r = &d.path().canonicalize().unwrap();
        write(r, "old/Cargo.toml", 10);
        write(r, "old/src/main.rs", 10);
        write(r, "old/web/package.json", 10);
        write(r, "old/web/node_modules/x.js", 10);
        write(r, "old/target/debug/app", 1_000);
        write(r, "old/.git/HEAD", 10);
        write(r, "home/.m2/repository/a.jar", 100);
        set_time(r, "old/Cargo.toml", 1_600_000_000);
        set_time(r, "old/src/main.rs", 1_650_000_000);
        set_time(r, "old/web/package.json", 1_640_000_000);
        set_time(r, "home/.m2/repository/a.jar", 1_700_000_000);
        // `target/`, `node_modules/` and `.git` keep today's times.
        let tree = scan(r);
        let items = find(&tree, crate::ROOT, SizeMode::Apparent);
        let rust = items.iter().find(|i| i.what == What::RustTarget).unwrap();
        assert_eq!(rust.touched, time(1_650_000_000));
        let node = items.iter().find(|i| i.what == What::NodeModules).unwrap();
        assert_eq!(node.touched, time(1_640_000_000));
        let m2 = items
            .iter()
            .find(|i| i.what == What::MavenRepository)
            .unwrap();
        // Its folders count too: a cache is written by adding entries.
        assert!(m2.touched >= time(1_700_000_000));
    }

    #[cfg(windows)]
    #[test]
    fn windows_developer_tree_requires_real_markers_and_keeps_native_paths() {
        use std::os::windows::ffi::OsStringExt;
        let d = tempfile::tempdir().unwrap();
        let r = &d.path().canonicalize().unwrap();
        write(r, "mixed/CARGO.TOML", 30);
        write(r, "mixed/TaRgEt/debug/x.exe", 16_384);
        write(r, "net/App.CSPROJ", 10);
        write(r, "net/BIN/DeBuG/net8.0/app.deps.json", 100);
        write(r, "net/BIN/DeBuG/net8.0/app.dll", 16_384);
        write(r, "net/obj/project.assets.JSON", 8192);
        write(r, "scripts/App.csproj", 10);
        write(r, "scripts/bin/Debug/net8.0/app.deps.json", 100);
        write(r, "scripts/bin/run.cmd", 8192); // hand-written sibling: don't offer the bin
        write(r, "scripts/obj/sources.cs", 8192); // no generated assets
        write(r, "library/bin/Debug/net8.0/app.deps.json", 100); // no project marker
        write(r, "fake/Cargo.toml/readme", 10);
        write(r, "fake/target/important", 8192); // marker is a directory, not a manifest
        write(r, "nested/Cargo.toml", 10);
        write(r, "nested/target/Own.csproj", 10); // a project itself
        write(r, "nested/target/Program.cs", 8192);
        write(r, ".NuGeT/PACKAGES/dep/1.0/dep.nupkg", 8192);
        write(r, "redirected/nuget/v3-cache/index.dat", 8192);
        write(r, "redirected/go-build/cache.bin", 8192);
        write(r, "redirected/pip/Cache/cache.bin", 8192);
        write(r, "other/local/go-build/do-not-offer.bin", 8192);
        write(r, "$Recycle.Bin/P/pYprojecT.TOML", 10);
        write(r, "$Recycle.Bin/P/__pycache__/a.pyc", 100);
        let raw = std::ffi::OsString::from_wide(&[b'p' as u16, 0xd800, 46, 32]);
        let raw_root = r.join(raw);
        write(&raw_root, "pyproject.toml", 10);
        write(&raw_root, "a/__PYCACHE__/one.pyc", 8192);
        write(&raw_root, "b/__pycache__/two.pyc", 8192);

        let tree = scan(r);
        let items = find_with(
            &tree,
            crate::ROOT,
            SizeMode::Apparent,
            false,
            SystemTime::now(),
            Some(&r.join("redirected")),
        );
        let mut paths: Vec<_> = items
            .iter()
            .flat_map(|i| i.folders.iter().map(|&f| (i.what, tree.path(f))))
            .collect();
        paths.sort();
        let mut expected = vec![
            (What::RustTarget, r.join("mixed/TaRgEt")),
            (What::DotNetBin, r.join("net/BIN")),
            (What::DotNetObj, r.join("net/obj")),
            (What::NuGetPackages, r.join(".NuGeT/PACKAGES")),
            (What::NuGetHttpCache, r.join("redirected/nuget/v3-cache")),
            (What::GoBuildCache, r.join("redirected/go-build")),
            (What::PipCache, r.join("redirected/pip/Cache")),
            (What::PythonBytecode, raw_root.join("a/__PYCACHE__")),
            (What::PythonBytecode, raw_root.join("b/__pycache__")),
        ];
        expected.sort();
        assert_eq!(paths, expected);
        let py = items
            .iter()
            .find(|i| i.what == What::PythonBytecode)
            .unwrap();
        assert_eq!(tree.path(py.project.unwrap()), raw_root);
        assert_eq!((py.folders.len(), py.items, py.size), (2, 4, 16_384));
    }

    #[cfg(windows)]
    #[test]
    fn windows_cleanup_excludes_unsafe_contents_and_preflights_the_whole_group() {
        let d = tempfile::tempdir().unwrap();
        let r = &d.path().canonicalize().unwrap();
        write(r, "python/pyproject.toml", 10);
        write(r, "python/a/__pycache__/a.pyc", 8192);
        write(r, "python/b/__pycache__/b.pyc", 8192);
        write(r, "protected/Cargo.toml", 10);
        write(r, "protected/target/output.bin", 8192);
        write(r, "opaque/package.json", 10);
        write(r, "opaque/node_modules/cache.bin", 8192);
        write(r, "opaque/node_modules/offline.bin", 8192);
        let mut tree = scan(r);
        let protected = tree.find(&r.join("protected")).unwrap();
        let offline = tree
            .find(&r.join("opaque/node_modules/offline.bin"))
            .unwrap();
        tree.set_flags(protected, crate::flags::WINDOWS_INSTALLATION);
        tree.set_flags(offline, crate::flags::ONLINE_ONLY);
        let items = find(&tree, crate::ROOT, SizeMode::Apparent);
        let [row] = items.as_slice() else {
            panic!("{items:?}")
        };
        let folder = r.join("python/b/__pycache__");
        let new_time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_650_000_000);
        // Make the live folder differ from the snapshot.
        let ordinary = folder.join("new.pyc");
        std::fs::write(&ordinary, b"new").unwrap();
        let second = tree.find(&folder).unwrap();
        // Keep the simulated scan older independent of the filesystem timestamp resolution.
        tree.nodes.get_mut(second).mtime =
            (seconds(Some(new_time)) - crate::tree::EPOCH_2000) as u32;
        assert!(crate::verify::prepare_recycle(&tree, row.folders.iter().copied()).is_err());
        assert!(r.join("python/a/__pycache__/a.pyc").exists());
        assert!(r.join("python/b/__pycache__/b.pyc").exists());
        assert!(ordinary.exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_cleanup_uses_native_cached_scans_but_not_ncdu_reports() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        write(&root, "rust/Cargo.toml", 16);
        write(&root, "rust/target/app.exe", 8192);
        let live = scan(&root);
        let storage = tempfile::tempdir().unwrap();
        crate::cache::save(storage.path(), &live).unwrap();
        let (cached, _) = crate::cache::load(storage.path(), &root).unwrap();
        let rows = find(&cached, crate::ROOT, SizeMode::Apparent);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].what, What::RustTarget);
        let target = root.join("rust/target");
        assert_eq!(cached.path(rows[0].folders[0]), target);
        // Both spellings find it, and the plain one is shown.
        let plain = cached.plain_path(rows[0].folders[0]);
        assert_eq!(plain, xx_core::windows_path::ordinary(target.clone()));
        assert!(!plain.to_string_lossy().contains('?'));
        assert_eq!(cached.find(&plain), cached.find(&target));
        assert_eq!(cached.find(&plain), Some(rows[0].folders[0]));
        assert_eq!(cached.name_text(rows[0].folders[0]), "target");
        assert_eq!(rows[0].size, 8192);

        let mut report = Vec::new();
        crate::ncdu::export(&live, &mut report).unwrap();
        let imported = crate::ncdu::import(&report).unwrap();
        assert!(find(&imported, crate::ROOT, SizeMode::Apparent).is_empty());
    }

    /// With the cargo that runs this test, on a project with an awkward name.
    #[cfg(windows)]
    #[test]
    fn cargo_cleans_a_project_on_windows() {
        let d = tempfile::tempdir().unwrap();
        let r = &d.path().canonicalize().unwrap();
        let project = r.join("my & project %PATH%");
        write(&project, "src/main.rs", 0);
        std::fs::write(project.join("Cargo.toml"), "[package]\nname = \"p\"\n").unwrap();
        write(&project, "target/debug/p.exe", 8192);
        let tag = "Signature: 8a477f597d28d172789f06886806bc55\n";
        std::fs::write(project.join("target/CACHEDIR.TAG"), tag).unwrap();
        write(r, "m/pom.xml", 10);
        write(r, "m/target/x.jar", 8192);
        let tree = scan(r);
        let items = find(&tree, crate::ROOT, SizeMode::Apparent);
        let by = |w: What| items.iter().find(|i| i.what == w).unwrap();
        let cargo = CleanCommand::for_item(&tree, by(What::RustTarget)).unwrap();
        assert!(
            cargo
                .args
                .iter()
                .all(|a| !a.to_string_lossy().contains(r"\\?\"))
        );
        cargo.run().unwrap();
        assert!(!project.join("target").exists() && project.join("src/main.rs").exists());

        // A batch file isn't run.
        let bin = tempfile::tempdir().unwrap();
        std::fs::write(bin.path().join("mvn.cmd"), "").unwrap();
        std::fs::write(bin.path().join("mvn"), "").unwrap();
        let maven = CleanCommand::for_item(&tree, by(What::MavenTarget)).unwrap();
        assert_eq!(maven.resolve_in(&[bin.path().into()]), None);
    }

    #[cfg(unix)]
    fn fake_program(dir: &Path, name: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Commands name every path in full, resolve their program, and report how they failed.
    #[cfg(unix)]
    #[test]
    fn clean_commands() {
        let d = tempfile::tempdir().unwrap();
        let r = &d.path().canonicalize().unwrap();
        write(r, "p/Cargo.toml", 10);
        write(r, "p/target/x", 100);
        write(r, "p/pkg/__pycache__/a.pyc", 100);
        write(r, "p/pyproject.toml", 10);
        write(r, "h/go/pkg/mod/x", 100);
        let tree = scan(r);
        let items = find(&tree, crate::ROOT, SizeMode::Apparent);
        let by = |w: What| items.iter().find(|i| i.what == w).unwrap();

        let cargo = CleanCommand::for_item(&tree, by(What::RustTarget)).unwrap();
        assert_eq!(cargo.label, "cargo clean");
        assert_eq!(
            cargo.args,
            [
                OsString::from("clean"),
                "--manifest-path".into(),
                r.join("p/Cargo.toml").into(),
                "--target-dir".into(),
                r.join("p/target").into(),
            ]
        );
        assert_eq!(cargo.cwd, Path::new("/"));
        let go = CleanCommand::for_item(&tree, by(What::GoModCache)).unwrap();
        assert_eq!(
            go.env,
            [("GOMODCACHE", r.join("h/go/pkg/mod").into_os_string())]
        );
        assert!(CleanCommand::for_item(&tree, by(What::PythonBytecode)).is_none());

        // Resolving: the first directory with an executable of that name.
        let bin = tempfile::tempdir().unwrap();
        let empty = tempfile::tempdir().unwrap();
        std::fs::write(bin.path().join("go"), "not executable").unwrap();
        assert_eq!(
            go.resolve_in(&[empty.path().into(), bin.path().into()]),
            None
        );
        let log = r.join("args.txt");
        fake_program(
            bin.path(),
            "cargo",
            &format!("printf '%s\\n' \"$@\" > '{}'", log.display()),
        );
        let program = cargo
            .resolve_in(&[empty.path().into(), bin.path().into()])
            .unwrap();
        assert_eq!(program, bin.path().join("cargo"));
        cargo.run_with(&program).unwrap();
        let logged = std::fs::read_to_string(&log).unwrap();
        assert!(logged.starts_with("clean\n--manifest-path\n"), "{logged}");

        // A failure reports its last line on stderr, or its exit status.
        fake_program(
            bin.path(),
            "go",
            "echo 'warming up' >&2; echo 'go: permission denied' >&2; exit 1",
        );
        let err = go.run_with(&bin.path().join("go")).unwrap_err();
        assert_eq!(err, "go: permission denied");
        fake_program(bin.path(), "go", "exit 3");
        let err = go.run_with(&bin.path().join("go")).unwrap_err();
        assert!(err.contains("go clean -modcache failed"), "{err}");
        // The environment points Go at the listed folder only.
        fake_program(
            bin.path(),
            "go",
            &format!("echo \"$GOMODCACHE\" > '{}'", log.display()),
        );
        go.run_with(&bin.path().join("go")).unwrap();
        assert_eq!(
            std::fs::read_to_string(&log).unwrap().trim_end(),
            r.join("h/go/pkg/mod").display().to_string()
        );
    }
}
