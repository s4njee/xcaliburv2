use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ProcessId {
    pub pid: u32,
    /// Clock ticks since boot from field 22 of /proc/PID/stat.
    pub start_time: u64,
}

#[derive(Clone, Debug)]
pub struct Process {
    pub id: ProcessId,
    pub name: OsString,
}

#[derive(Debug)]
pub struct Descriptor {
    pub fd: u32,
    pub target: PathBuf,
}

impl Descriptor {
    pub fn socket_inode(&self) -> Option<u32> {
        number(
            self.target
                .as_os_str()
                .as_encoded_bytes()
                .strip_prefix(b"socket:[")?
                .strip_suffix(b"]")?,
        )
    }
}

#[derive(Debug)]
pub struct Mapping {
    pub inode: u64,
    /// The path as reported in procfs, including its kernel escapes or deleted suffix.
    pub path: PathBuf,
}

#[derive(Debug)]
pub struct ProcessFiles {
    pub process: Process,
    pub descriptors: Vec<Descriptor>,
    pub mappings: Vec<Mapping>,
    pub cwd: Option<PathBuf>,
    pub root: Option<PathBuf>,
}

#[derive(Debug)]
pub struct ProcessSnapshot {
    pub processes: Vec<ProcessFiles>,
    pub unreadable_processes: usize,
}

#[derive(Debug, Default)]
pub struct SocketOwners {
    pub processes: BTreeMap<ProcessId, Process>,
    /// One sorted, unique entry per process holding the inode.
    pub by_inode: BTreeMap<u32, Vec<ProcessId>>,
    pub unreadable_processes: usize,
}

/// Read ownership without visiting maps, cwd or root. Suitable for periodic socket sampling.
pub fn socket_owners(proc_root: &Path) -> io::Result<SocketOwners> {
    let (entries, unreadable_processes) = scan(proc_root, |path, process, partial| {
        let mut inodes: Vec<_> = descriptors(path, partial)
            .iter()
            .filter_map(Descriptor::socket_inode)
            .collect();
        inodes.sort_unstable();
        inodes.dedup();
        (process, inodes)
    })?;
    let mut owners = SocketOwners {
        unreadable_processes,
        ..SocketOwners::default()
    };
    for (process, inodes) in entries {
        for inode in inodes {
            owners.by_inode.entry(inode).or_default().push(process.id);
        }
        owners.processes.insert(process.id, process);
    }
    for ids in owners.by_inode.values_mut() {
        ids.sort_unstable();
    }
    Ok(owners)
}

/// Read each visible process's fd links, file-backed maps, working directory and root.
pub fn process_files(proc_root: &Path) -> io::Result<ProcessSnapshot> {
    let (processes, unreadable_processes) = scan(proc_root, |path, process, partial| {
        let descriptors = descriptors(path, partial);
        let maps = record(fs::read(path.join("maps")), partial).unwrap_or_default();
        let mappings = maps
            .split(|byte| *byte == b'\n')
            .filter_map(parse_mapping)
            .collect();
        let cwd = record(fs::read_link(path.join("cwd")), partial);
        let root = record(fs::read_link(path.join("root")), partial);
        ProcessFiles {
            process,
            descriptors,
            mappings,
            cwd,
            root,
        }
    })?;
    Ok(ProcessSnapshot {
        processes,
        unreadable_processes,
    })
}

fn scan<T>(
    root: &Path,
    read: impl Fn(&Path, Process, &mut bool) -> T,
) -> io::Result<(Vec<T>, usize)> {
    let mut entries = Vec::new();
    let mut unreadable = 0;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let Some(pid) = number(entry.file_name().as_encoded_bytes()) else {
            continue;
        };
        let path = entry.path();
        let mut partial = false;
        let Some(process) = record(process_stat(&path, pid), &mut partial) else {
            unreadable += usize::from(partial);
            continue;
        };
        let id = process.id;
        let value = read(&path, process, &mut partial);
        // Drop a process that exited or whose PID was reused while reading its files.
        match process_stat(&path, pid) {
            Ok(current) if current.id == id => {
                entries.push(value);
                unreadable += usize::from(partial);
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => unreadable += 1,
        }
    }
    Ok((entries, unreadable))
}

fn record<T>(result: io::Result<T>, partial: &mut bool) -> Option<T> {
    result
        .map_err(|error| *partial |= error.kind() != io::ErrorKind::NotFound)
        .ok()
}

fn descriptors(path: &Path, partial: &mut bool) -> Vec<Descriptor> {
    let Some(dir) = record(fs::read_dir(path.join("fd")), partial) else {
        return Vec::new();
    };
    dir.filter_map(|entry| {
        let entry = record(entry, partial)?;
        let fd = number(entry.file_name().as_encoded_bytes())?;
        let target = record(fs::read_link(entry.path()), partial)?;
        Some(Descriptor { fd, target })
    })
    .collect()
}

fn process_stat(path: &Path, pid: u32) -> io::Result<Process> {
    let stat = fs::read(path.join("stat"))?;
    parse_stat(&stat, pid)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid process stat"))
}

fn parse_stat(stat: &[u8], pid: u32) -> Option<Process> {
    // comm can contain spaces, parentheses, newlines and non-UTF-8 bytes.
    let open = stat.iter().position(|byte| *byte == b'(')?;
    let close = stat.iter().rposition(|byte| *byte == b')')?;
    let name = OsString::from_vec(stat.get(open + 1..close)?.to_vec());
    let mut fields = stat[close + 1..]
        .split(u8::is_ascii_whitespace)
        .filter(|field| !field.is_empty());
    let start_time = number(fields.nth(19)?)?;
    Some(Process {
        id: ProcessId { pid, start_time },
        name,
    })
}

fn parse_mapping(line: &[u8]) -> Option<Mapping> {
    // Skip address range, permissions, offset and device. Leave spaces inside the path intact.
    let mut fields = line.splitn(6, |byte| *byte == b' ');
    let inode = number(fields.nth(4)?)?;
    let tail = fields.next()?.trim_ascii_start();
    (inode != 0 && !tail.is_empty()).then(|| Mapping {
        inode,
        path: PathBuf::from(OsString::from_vec(tail.to_vec())),
    })
}

fn number<T: std::str::FromStr>(bytes: &[u8]) -> Option<T> {
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn joins_descriptors_and_keeps_file_paths_and_process_identity() {
        let fixture = tempfile::tempdir().unwrap();
        let proc = fixture.path();
        let pid = proc.join("42");
        fs::create_dir_all(pid.join("fd")).unwrap();
        fs::write(
            pid.join("stat"),
            format!("42 (weird )\n name) S {}31337 0\n", "0 ".repeat(18)),
        )
        .unwrap();
        symlink("socket:[123]", pid.join("fd/1")).unwrap();
        symlink("socket:[123]", pid.join("fd/2")).unwrap();
        symlink("/dir with spaces/open", pid.join("fd/3")).unwrap();
        symlink("/dir with spaces", pid.join("cwd")).unwrap();
        symlink("/", pid.join("root")).unwrap();
        fs::write(
            pid.join("maps"),
            "4000-5000 r-xp 00000000 08:02 456    /dir with spaces/mapped\n",
        )
        .unwrap();
        fs::create_dir(proc.join("43")).unwrap(); // PID disappeared before its stat was read.
        fs::create_dir(proc.join("44")).unwrap();
        fs::write(proc.join("44/stat"), "unreadable identity").unwrap();

        let owners = socket_owners(proc).unwrap();
        let id = ProcessId {
            pid: 42,
            start_time: 31337,
        };
        assert_eq!(owners.by_inode[&123], [id]);
        assert_eq!(owners.processes[&id].name, "weird )\n name");
        assert_eq!(owners.unreadable_processes, 1);

        let files = process_files(proc).unwrap();
        assert_eq!(files.unreadable_processes, 1);
        assert_eq!(files.processes.len(), 1);
        let row = &files.processes[0];
        assert_eq!(row.descriptors.len(), 3);
        assert_eq!(row.mappings[0].inode, 456);
        assert_eq!(row.mappings[0].path, Path::new("/dir with spaces/mapped"));
        assert_eq!(row.cwd.as_deref(), Some(Path::new("/dir with spaces")));
        assert_eq!(row.root.as_deref(), Some(Path::new("/")));
    }
}
