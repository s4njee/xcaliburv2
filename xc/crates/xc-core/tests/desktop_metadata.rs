//! What an extraction never restores, one case each, and how its result says so (backlog EXT-7).

use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use tar::{Builder, EntryType, Header};
use xc_core::capabilities::Attribute;
use xc_core::job::{
    Engine, Extract, ExtractSelected, JobResult, Limitation, MemberSelector, Request,
    SpecialPermissions, Status,
};
use xc_core::progress::Event;
use xc_core::questions::{Action, Answer, OnConflict, QuestionKind};

type Archive = Builder<File>;

fn header(kind: EntryType, mode: u32, size: u64) -> Header {
    let mut header = Header::new_gnu();
    header.set_entry_type(kind);
    header.set_mode(mode);
    header.set_size(size);
    header.set_mtime(1_600_000_000);
    // SAFETY: geteuid has no preconditions.
    header.set_uid(u64::from(unsafe { libc::geteuid() }));
    header
}

fn file(archive: &mut Archive, path: &str, mode: u32) {
    let mut header = header(EntryType::Regular, mode, 4);
    archive
        .append_data(&mut header, path, &b"data"[..])
        .unwrap();
}

fn special(archive: &mut Archive, path: &str, kind: EntryType) {
    let mut header = header(kind, 0o644, 0);
    header.set_device_major(1).unwrap();
    header.set_device_minor(3).unwrap();
    archive.append_data(&mut header, path, io::empty()).unwrap();
}

fn link(archive: &mut Archive, kind: EntryType, path: &str, target: &str) {
    archive
        .append_link(&mut header(kind, 0o777, 0), path, target)
        .unwrap();
}

/// Extract what `fill` writes as a plain job and as a selection of everything.
fn each(fill: impl Fn(&mut Archive), check: impl Fn(&JobResult, &Path)) {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("a.tar");
    let mut builder = Builder::new(File::create(&archive).unwrap());
    fill(&mut builder);
    builder.finish().unwrap();
    for selected in [false, true] {
        let out = dir.path().join(format!("out-{selected}"));
        let extract = Extract {
            archive: archive.clone(),
            destination: out.clone(),
            conflicts: OnConflict::Fail,
            strip_components: 0,
            members: Vec::new(),
            keep_going: false,
            limits: Default::default(),
        };
        let request = if selected {
            Request::ExtractSelected(ExtractSelected {
                extract,
                selection: vec![MemberSelector::Glob("**".into())],
                re_root: false,
                flatten: false,
                special_permissions: Default::default(),
                matching: Default::default(),
            })
        } else {
            Request::Extract(extract)
        };
        check(&Engine::new().run(request), &out);
    }
}

fn left_out(result: &JobResult, expected: &[(Attribute, u64)]) {
    assert_eq!(result.status, Status::Succeeded, "{result:?}");
    let expected: Vec<_> = expected
        .iter()
        .map(|&(attribute, entries)| Limitation::NotRestored { attribute, entries })
        .collect();
    assert_eq!(result.limitations, expected);
    let json = serde_json::to_string(result).unwrap();
    let back: JobResult = serde_json::from_str(&json).unwrap();
    assert_eq!(back.limitations, expected);
}

#[test]
fn an_ordinary_archive_loses_nothing() {
    each(
        |archive| file(archive, "plain", 0o644),
        |result, out| {
            left_out(result, &[]);
            assert_eq!(
                fs::metadata(out.join("plain")).unwrap().mtime(),
                1_600_000_000
            );
        },
    );
}

#[test]
fn setuid_setgid_and_sticky_bits_are_cleared() {
    each(
        |archive| {
            file(archive, "plain", 0o755);
            file(archive, "setuid", 0o4755);
            file(archive, "setgid", 0o2755);
            let mut folder = header(EntryType::Directory, 0o1777, 0);
            archive
                .append_data(&mut folder, "sticky", io::empty())
                .unwrap();
        },
        |result, out| {
            left_out(result, &[(Attribute::SpecialPermissions, 3)]);
            for name in ["setuid", "setgid", "sticky"] {
                let mode = fs::metadata(out.join(name)).unwrap().mode();
                assert_eq!(mode & 0o7000, 0, "{name}: {mode:o}");
                assert_eq!(mode & 0o700, 0o700, "{name}: {mode:o}");
            }
        },
    );
}

#[test]
fn files_belong_to_whoever_extracts_them() {
    each(
        |archive| {
            file(archive, "mine", 0o644);
            let mut header = header(EntryType::Regular, 0o644, 4);
            header.set_uid(54_321);
            header.set_gid(54_321);
            archive
                .append_data(&mut header, "theirs", &b"data"[..])
                .unwrap();
        },
        |result, out| {
            left_out(result, &[(Attribute::Owner, 1)]);
            let owner = |name| fs::metadata(out.join(name)).unwrap().uid();
            assert_eq!(owner("theirs"), owner("mine"));
        },
    );
}

#[test]
fn attributes_that_are_not_a_persons_are_left_out() {
    each(
        |archive| {
            for (path, key) in [
                ("attribute", "SCHILY.xattr.user.note"),
                ("capability", "SCHILY.xattr.security.capability"),
                ("acl", "SCHILY.acl.access"),
                ("label", "RHT.security.selinux"),
            ] {
                archive
                    .append_pax_extensions([(key, &b"value"[..])])
                    .unwrap();
                file(archive, path, 0o644);
            }
        },
        |result, out| {
            // Where the file system takes none, all four are left out.
            let kept = xattr::get(out.join("attribute"), "user.note").unwrap();
            assert!(matches!(kept.as_deref(), None | Some(b"value")), "{kept:?}");
            let missing = 3 + u64::from(kept.is_none());
            left_out(result, &[(Attribute::ExtendedAttributes, missing)]);
            for name in ["capability", "acl", "label"] {
                let kept: Vec<_> = xattr::list(out.join(name))
                    .unwrap()
                    // The system adds its own.
                    .filter(|name| {
                        let name = name.to_string_lossy();
                        !name.starts_with("com.apple.") && name != "security.selinux"
                    })
                    .collect();
                assert!(kept.is_empty(), "{name}: {kept:?}");
            }
        },
    );
}

#[test]
fn devices_and_pipes_are_refused() {
    for kind in [EntryType::Char, EntryType::Block, EntryType::Fifo] {
        each(
            |archive| {
                file(archive, "before", 0o644);
                special(archive, "special", kind);
            },
            |result, out| {
                assert_eq!(result.status, Status::Failed, "{result:?}");
                assert!(
                    result.limitations.is_empty(),
                    "nothing is there to lose any"
                );
                assert!(fs::symlink_metadata(out.join("special")).is_err());
            },
        );
    }
}

#[test]
fn links_to_places_outside_are_refused() {
    for (kind, target) in [
        (EntryType::Symlink, "/etc/passwd"),
        (EntryType::Symlink, "../../outside"),
        (EntryType::Link, "../outside"),
    ] {
        each(
            |archive| {
                file(archive, "before", 0o4755);
                link(archive, kind, "link", target);
            },
            |result, out| {
                assert_eq!(result.status, Status::Failed, "{target}: {result:?}");
                assert!(result.limitations.is_empty(), "{result:?}");
                assert!(fs::symlink_metadata(out.join("link")).is_err());
            },
        );
    }
}

#[test]
fn a_hard_link_is_not_counted_with_its_file() {
    each(
        |archive| {
            file(archive, "setuid", 0o4755);
            let mut header = header(EntryType::Link, 0o4755, 0);
            archive.append_link(&mut header, "again", "setuid").unwrap();
        },
        |result, _| left_out(result, &[(Attribute::SpecialPermissions, 1)]),
    );
}

/// Extract an archive with a program that runs with its owner's rights, and answer `yes`.
fn ask_about_setuid(yes: bool) -> (JobResult, u32, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("a.tar");
    let mut builder = Builder::new(File::create(&archive).unwrap());
    file(&mut builder, "plain", 0o1755);
    file(&mut builder, "tool", 0o6755);
    builder.finish().unwrap();
    let out = dir.path().join("out");
    let request = |special_permissions| {
        Request::ExtractSelected(ExtractSelected {
            extract: Extract {
                archive: archive.clone(),
                destination: out.clone(),
                conflicts: OnConflict::Fail,
                strip_components: 0,
                members: Vec::new(),
                keep_going: false,
                limits: Default::default(),
            },
            selection: vec![MemberSelector::Glob("**".into())],
            re_root: false,
            flatten: false,
            special_permissions,
            matching: Default::default(),
        })
    };
    // Without anyone to ask, it doesn't start.
    let refused = Engine::new().run(request(SpecialPermissions::Ask));
    assert_eq!(refused.status, Status::Failed);
    assert!(!out.exists());

    let mut asked = Vec::new();
    let job = Engine::new()
        .start(request(SpecialPermissions::Ask))
        .unwrap();
    while let Some(event) = job.events().recv() {
        if let Event::Question(question) = event {
            let QuestionKind::Confirmation {
                action: Action::KeepSpecialPermissions,
                path,
                message,
            } = &question.kind
            else {
                panic!("{question:?}");
            };
            assert_eq!(path, Path::new("tool"));
            asked.push(message.clone());
            job.answer(question.id, Answer::Confirm { yes }).unwrap();
        }
    }
    let mode = fs::metadata(out.join("tool")).unwrap().mode();
    (job.wait(), mode & 0o7777, asked)
}

#[test]
fn a_setuid_program_stays_one_only_after_a_yes() {
    let (result, mode, asked) = ask_about_setuid(true);
    assert_eq!(mode & 0o7700, 0o6700, "{mode:o}");
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains("setuid and setgid bits of tool"));
    left_out(&result, &[(Attribute::SpecialPermissions, 1)]);

    let (result, mode, _) = ask_about_setuid(false);
    assert_eq!(mode & 0o7700, 0o700, "{mode:o}");
    left_out(&result, &[(Attribute::SpecialPermissions, 2)]);
}
