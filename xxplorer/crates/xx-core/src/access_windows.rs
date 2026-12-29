//! The permissions doctor on Windows (WIN-V06): it asks for the access and explains the answer.

use std::io;
use std::path::Path;

use xx_winapi::refusal::{self, Refusal, Want};

use super::{Diagnosis, Fix, Live, Need, Reason, System, WindowsReason};

pub(super) fn diagnose(target: &Path, need: Need) -> Diagnosis {
    let want = match need {
        Need::List => Want::List,
        Need::Read => Want::Read,
        Need::Write => Want::Write,
        Need::Create => Want::Add,
        Need::Remove => Want::Remove,
    };
    let done = |reason, fix| Diagnosis {
        target: target.to_owned(),
        need,
        reason,
        fix,
        // Windows doesn't check the folders on the way.
        steps: Vec::new(),
    };
    let Some(refusal) = refusal::of(target, want) else {
        // A drive that can't be written to lets an item be opened all the same.
        let mount = (!matches!(need, Need::List | Need::Read))
            .then(|| Live.mount(target))
            .flatten();
        return match mount {
            Some(mount) if mount.read_only => {
                let (path, why) = (target.to_owned(), WindowsReason::WriteProtected);
                done(Reason::Windows { path, why }, None)
            }
            _ => done(Reason::Allowed, None),
        };
    };
    let mut fix = None;
    let why = match refusal {
        Refusal::Missing => {
            let path = target.to_owned();
            return done(Reason::Missing { path }, None);
        }
        Refusal::InUse(programs) => WindowsReason::InUse(programs),
        Refusal::ReadOnly => {
            fix = Some(Fix::ClearReadOnly(target.to_owned()));
            WindowsReason::ReadOnly
        }
        Refusal::WriteProtected => WindowsReason::WriteProtected,
        Refusal::Rules { owner, yours } => {
            let system = (owner.as_ref()).is_some_and(|owner| owner.is_windows_itself());
            // Another computer has its own accounts.
            if !system && !xx_winapi::volumes::is_remote(target) {
                fix = grant(target).map(Fix::Command);
            }
            WindowsReason::Rules {
                owner: owner.map(|owner| owner.name()),
                yours,
                system,
            }
        }
        Refusal::ControlledFolder => WindowsReason::ControlledFolder,
        Refusal::Encrypted => WindowsReason::Encrypted,
        Refusal::LockedDrive => WindowsReason::LockedDrive,
        Refusal::Offline => WindowsReason::Offline,
        Refusal::CloudProviderStopped => WindowsReason::CloudProviderStopped,
        Refusal::Infected => WindowsReason::Infected,
        Refusal::Other(error) => WindowsReason::Unexplained(error.to_string()),
    };
    let path = target.to_owned();
    done(Reason::Windows { path, why }, fix)
}

/// The command that lets this account change the item. It means the same in the Command Prompt
/// and in PowerShell, or there is none.
fn grant(path: &Path) -> Option<String> {
    let text = path.to_str()?;
    if text.contains(['%', '$', '`', '"', '“', '”', '„']) || text.ends_with('\\') {
        return None;
    }
    let user = refusal::user().ok()?.text();
    // In a folder, what is in it too.
    let folder = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir());
    let inherited = if folder { "(OI)(CI)" } else { "" };
    Some(format!(
        r#"icacls "{text}" /remove:d "*{user}" /grant "*{user}:{inherited}(M)""#
    ))
}

/// Of the file itself, and only if that is still what is in the way.
pub(super) fn clear_read_only(path: &Path) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    const READ_ONLY: u32 = 0x1;
    const NORMAL: u32 = 0x80;
    let meta = std::fs::symlink_metadata(path)?;
    if meta.is_symlink() {
        return Err(io::Error::other("it is a link"));
    }
    match meta.file_attributes() & !READ_ONLY {
        0 => xx_winapi::names::set_attributes(path, NORMAL),
        rest => xx_winapi::names::set_attributes(path, rest),
    }
}

#[cfg(test)]
mod tests {
    use super::super::diagnose;
    use super::*;

    fn run(command: &str) {
        use std::os::windows::process::CommandExt;
        // As it is, like a person who pastes it.
        let done = std::process::Command::new("cmd.exe")
            .raw_arg(format!("/d /s /c \"{command}\""))
            .output()
            .unwrap();
        assert!(done.status.success(), "{command}: {done:?}");
    }

    fn rules(found: &Diagnosis) -> bool {
        matches!(
            found.reason,
            Reason::Windows {
                why: WindowsReason::Rules { yours: true, .. },
                ..
            }
        )
    }

    #[test]
    fn a_read_only_file_is_made_writable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        std::fs::write(&file, "x").unwrap();
        run(&format!("attrib +r \"{}\"", file.display()));
        let found = diagnose(&file, Need::Write);
        assert_eq!(found.fix, Some(Fix::ClearReadOnly(file.clone())));
        super::super::apply(&found.fix.unwrap()).unwrap();
        assert_eq!(diagnose(&file, Need::Write).reason, Reason::Allowed);
        std::fs::write(&file, "y").unwrap();
    }

    #[test]
    fn a_stopped_cloud_provider_is_explained_without_a_download() {
        let dir = tempfile::tempdir().unwrap();
        let mut cloud = xx_winapi::test_cloud::Cloud::new(dir.path()).unwrap();
        let online = cloud.file("online.txt", b"online").unwrap();
        let cached = cloud.file("cached.txt", b"cached").unwrap();
        let folder = cloud.unlisted_folder("Online album").unwrap();
        assert_eq!(std::fs::read(&cached).unwrap(), b"cached");
        assert_eq!(cloud.downloads(), 1);

        assert_eq!(diagnose(&online, Need::Read).reason, Reason::Allowed);
        assert_eq!(diagnose(&folder, Need::List).reason, Reason::Allowed);
        assert_eq!(
            cloud.downloads(),
            1,
            "diagnosing an online file does not recall it"
        );
        cloud.disconnect().unwrap();

        let error = std::fs::read(&online).unwrap_err();
        let found = super::super::diagnose_cloud_failure(&online, Need::Read, &error)
            .unwrap_or_else(|| panic!("unexpected read failure: {error}"));
        assert_eq!(
            found.reason,
            Reason::Windows {
                path: online.clone(),
                why: WindowsReason::CloudProviderStopped,
            }
        );
        assert_eq!(
            found.headline(),
            "The cloud provider for “online.txt” isn't running."
        );
        assert_eq!(
            found.details(),
            ["Open the app that syncs this folder, then try again."]
        );
        assert!(found.fix.is_none());
        assert_eq!(diagnose(&cached, Need::Read).reason, Reason::Allowed);
        assert_eq!((cloud.downloads(), cloud.listings()), (1, 0));
    }

    #[test]
    fn what_the_permissions_refuse_is_given_back_by_the_command() {
        refusal::without_backup_rights().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Our things & more");
        std::fs::create_dir(&folder).unwrap();
        let shown = folder.display();
        let user = refusal::user().unwrap().text();
        assert_eq!(diagnose(&folder, Need::Create).reason, Reason::Allowed);

        // A rule against this account, then no rule for it at all.
        for command in [
            format!("icacls \"{shown}\" /deny \"*{user}:(RX,W)\""),
            format!("icacls \"{shown}\" /inheritance:r"),
        ] {
            run(&command);
            for need in [Need::List, Need::Create] {
                let found = diagnose(&folder, need);
                assert!(rules(&found), "{command}: {found:?}");
            }
            assert!(std::fs::read_dir(&folder).is_err());
            let Some(Fix::Command(fix)) = diagnose(&folder, Need::List).fix else {
                panic!("no command");
            };
            run(&fix);
            assert_eq!(diagnose(&folder, Need::List).reason, Reason::Allowed);
            assert_eq!(diagnose(&folder, Need::Create).reason, Reason::Allowed);
            std::fs::write(folder.join("a"), "x").unwrap();
            // Only the rules that come from above, as at first.
            run(&format!("icacls \"{shown}\" /reset"));
        }
        assert_eq!(grant(Path::new(r"C:\100%")), None);
    }

    #[test]
    fn what_belongs_to_windows_is_left_to_it() {
        refusal::without_backup_rights().unwrap();
        let system = std::env::var("SystemRoot").unwrap();
        let program = Path::new(&system).join(r"System32\kernel32.dll");
        let found = diagnose(&program, Need::Write);
        assert_eq!(found.fix, None);
        let Reason::Windows {
            why: WindowsReason::Rules { system: true, .. },
            ..
        } = found.reason
        else {
            panic!("{found:?}");
        };
    }

    /// Causes that a test machine makes for this: `XXPLORER_TEST_REFUSED` has a `cause=path` for
    /// each, with `|` between them. What it says of each is printed.
    #[test]
    #[ignore = "needs disks and files made for it"]
    fn each_cause_is_named() {
        refusal::without_backup_rights().unwrap();
        let made = std::env::var("XXPLORER_TEST_REFUSED").expect("causes to look at");
        let mut wrong = Vec::new();
        for (cause, path) in made.split('|').map(|one| one.split_once('=').unwrap()) {
            let path = Path::new(path);
            let (needs, expected): (&[Need], _) = match cause {
                "protected" => (&[Need::Write, Need::Remove], WindowsReason::WriteProtected),
                "encrypted" => (&[Need::Read, Need::Write], WindowsReason::Encrypted),
                "locked" => (&[Need::List, Need::Create], WindowsReason::LockedDrive),
                "offline" => (&[Need::List, Need::Read], WindowsReason::Offline),
                "controlled" => (&[Need::Write], WindowsReason::ControlledFolder),
                other => panic!("{other}?"),
            };
            for &need in needs {
                let found = diagnose(path, need);
                println!(
                    "{cause}, {need:?}: {} {:?}",
                    found.headline(),
                    found.details()
                );
                let why = match &found.reason {
                    Reason::Windows { why, .. } => why,
                    other => {
                        wrong.push(format!("{cause}, {need:?}: {other:?}"));
                        continue;
                    }
                };
                if *why != expected || found.fix.is_some() {
                    wrong.push(format!("{cause}, {need:?}: {found:?}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}
