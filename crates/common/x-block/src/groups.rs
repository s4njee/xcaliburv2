//! Bytes per service or app and drive, from the control groups' `io.stat`.
use crate::{Number, number};
use std::{collections::HashMap, fs, path::Path};

/// A control group: a service, an app, a container.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Group {
    /// Its path, such as `/system.slice/smb.service`.
    pub path: String,
    /// Bytes read and written on each device since it began, without the groups inside it.
    pub devices: HashMap<Number, (u64, u64)>,
}

/// Every group that the kernel counts. None if it counts for no group: the `io` controller is off,
/// or the machine has only the old control groups.
pub fn groups(root: &Path) -> Option<Vec<Group>> {
    let top = root.join("sys/fs/cgroup");
    let mut found = Vec::new();
    let mut counted = false;
    walk(&top, String::new(), &mut found, &mut counted);
    counted.then_some(found)
}

/// Adds the groups from this one down, and returns this one's numbers.
fn walk(
    folder: &Path,
    path: String,
    found: &mut Vec<Group>,
    counted: &mut bool,
) -> HashMap<Number, (u64, u64)> {
    let text = fs::read_to_string(folder.join("io.stat"));
    if text.is_err() && !path.is_empty() {
        // Not counted here, so not further down either.
        return HashMap::new();
    }
    *counted |= text.is_ok() && !path.is_empty();
    let all = parse(&text.unwrap_or_default());
    let mut own = all.clone();
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let name = entry.file_name();
        let inside = walk(
            &entry.path(),
            format!("{path}/{}", name.to_string_lossy()),
            found,
            counted,
        );
        for (device, (read, written)) in inside {
            if let Some(own) = own.get_mut(&device) {
                own.0 = own.0.saturating_sub(read);
                own.1 = own.1.saturating_sub(written);
            }
        }
    }
    if !path.is_empty() {
        found.push(Group { path, devices: own });
    }
    all
}

fn parse(text: &str) -> HashMap<Number, (u64, u64)> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let device = number(fields.next()?)?;
            let (mut read, mut written) = (0, 0);
            for field in fields {
                match field.split_once('=') {
                    Some(("rbytes", value)) => read = value.parse().ok()?,
                    Some(("wbytes", value)) => written = value.parse().ok()?,
                    _ => {}
                }
            }
            Some((device, (read, written)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, group: &str, text: &str) {
        let folder = root.join("sys/fs/cgroup").join(group);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("io.stat"), text).unwrap();
    }

    #[test]
    fn a_group_counts_only_what_its_inner_groups_do_not() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "", "8:0 rbytes=900 wbytes=900 rios=1 wios=1\n");
        write(
            dir.path(),
            "user.slice",
            "8:0 rbytes=100 wbytes=50 rios=1 wios=1 dbytes=0 dios=0\n",
        );
        write(
            dir.path(),
            "user.slice/app",
            "8:0 rbytes=70 wbytes=50 rios=1 wios=1\n8:16 \n",
        );
        fs::create_dir_all(dir.path().join("sys/fs/cgroup/user.slice/app/deep/er")).unwrap();
        let mut all = groups(dir.path()).unwrap();
        all.sort_by(|a, b| a.path.cmp(&b.path));
        let paths: Vec<_> = all.iter().map(|group| group.path.as_str()).collect();
        assert_eq!(paths, ["/user.slice", "/user.slice/app"]);
        assert_eq!(all[0].devices[&(8, 0)], (30, 0));
        assert_eq!(all[1].devices[&(8, 0)], (70, 50));
        assert_eq!(all[1].devices[&(8, 16)], (0, 0));
    }

    #[test]
    fn a_machine_that_does_not_count_says_so() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(groups(dir.path()), None);
        write(dir.path(), "", "8:0 rbytes=900 wbytes=900\n");
        fs::create_dir_all(dir.path().join("sys/fs/cgroup/user.slice")).unwrap();
        assert_eq!(groups(dir.path()), None, "only for the whole machine");
    }
}
