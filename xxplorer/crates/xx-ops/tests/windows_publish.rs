//! WIN-O02 no-clobber checks. All writes are inside disposable fixtures.

#![cfg(windows)]

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Barrier;
use std::time::{Duration, Instant};
use xx_ops::windows::Dir;

fn publish(target: &Dir, from: &Dir, src: &str, dst: &OsStr) -> io::Result<()> {
    let src = OsStr::new(src);
    target.publish_from(from, src, from.open_entry(src)?.stamp()?, dst)
}

#[test]
fn collision_preserves_both_files_and_a_free_name_publishes_the_original() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path();
    let target = Dir::open_absolute(path)?;
    let stage = target.create_stage(".xxpart-files")?;
    let staged = path.join(".xxpart-files/complete");
    fs::write(&staged, b"finished content")?;
    fs::write(path.join("taken"), b"leave this alone")?;
    let stamp = stage.open_entry(OsStr::new("complete"))?.stamp()?;

    assert_eq!(
        publish(&target, &stage, "complete", OsStr::new("TAKEN"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(path.join("taken"))?, b"leave this alone");
    assert_eq!(fs::read(&staged)?, b"finished content");

    let literal = OsString::from_wide(&[0x66, 0xd800]);
    publish(&target, &stage, "complete", &literal)?;
    assert_eq!(target.open_entry(&literal)?.stamp()?.file_id, stamp.file_id);
    assert_eq!(fs::read(path.join(&literal))?, b"finished content");
    assert!(!staged.exists());
    Ok(())
}

#[test]
fn folders_publish_intact_and_never_replace_an_existing_folder_or_file() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path();
    let target = Dir::open_absolute(path)?;
    let stage = target.create_stage(".xxpart-folder")?;
    let original = path.join(".xxpart-folder/tree");
    fs::create_dir_all(original.join("nested"))?;
    fs::write(original.join("nested/content"), b"ready tree")?;
    fs::create_dir(path.join("occupied-folder"))?;
    fs::write(path.join("occupied-folder/keep"), b"occupied")?;
    fs::write(path.join("occupied-file"), b"file at destination")?;

    for occupied in ["occupied-folder", "occupied-file"] {
        assert!(publish(&target, &stage, "tree", OsStr::new(occupied)).is_err());
        assert_eq!(fs::read(original.join("nested/content"))?, b"ready tree");
    }
    assert_eq!(fs::read(path.join("occupied-folder/keep"))?, b"occupied");
    assert_eq!(
        fs::read(path.join("occupied-file"))?,
        b"file at destination"
    );
    let id = stage.open_entry(OsStr::new("tree"))?.stamp()?.file_id;
    publish(&target, &stage, "tree", OsStr::new("published"))?;
    assert_eq!(
        target.open_dir(OsStr::new("published"))?.stamp()?.file_id,
        id
    );
    assert_eq!(
        fs::read(path.join("published/nested/content"))?,
        b"ready tree"
    );
    assert!(!original.exists());
    Ok(())
}

#[test]
fn replacement_source_is_refused_and_target_parent_is_the_retained_object() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = Dir::open_absolute(temp.path())?;
    let target = root.claim_folder(OsStr::new("destination"))?;
    fs::write(temp.path().join("source"), b"original")?;
    let source_name = OsStr::new("source");
    let expected = root.open_entry(source_name)?.stamp()?;
    fs::rename(temp.path().join("source"), temp.path().join("saved"))?;
    fs::write(temp.path().join("source"), b"replacement")?;
    let destination_name = OsStr::new("result");
    assert!(
        target
            .publish_from(&root, source_name, expected, destination_name)
            .is_err()
    );
    assert_eq!(fs::read(temp.path().join("source"))?, b"replacement");
    assert!(!temp.path().join("destination/result").exists());

    fs::rename(temp.path().join("destination"), temp.path().join("held"))?;
    fs::create_dir(temp.path().join("destination"))?;
    fs::write(temp.path().join("destination/result"), b"don't touch")?;
    publish(&target, &root, "saved", destination_name)?;
    assert_eq!(fs::read(temp.path().join("held/result"))?, b"original");
    assert_eq!(
        fs::read(temp.path().join("destination/result"))?,
        b"don't touch"
    );
    Ok(())
}

#[test]
fn concurrent_publishers_have_one_winner_and_the_loser_keeps_its_source() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = Dir::open_absolute(temp.path())?;
    let stage = root.create_stage(".xxpart-compete")?;
    fs::write(temp.path().join(".xxpart-compete/a"), b"aaaa")?;
    fs::write(temp.path().join(".xxpart-compete/b"), b"bbbb")?;
    let gate = Barrier::new(2);
    let contend = |src| {
        gate.wait();
        publish(&root, &stage, src, OsStr::new("winner"))
    };
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| contend("a"));
        let b = contend("b");
        (a.join().expect("publisher"), b)
    });
    let (winner, loser, error) = match (a, b) {
        (Ok(()), Err(error)) => ("a", "b", error),
        (Err(error), Ok(())) => ("b", "a", error),
        pair => panic!("expected one winner: {pair:?}"),
    };
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(
        fs::read(temp.path().join("winner"))?,
        winner.as_bytes().repeat(4)
    );
    assert_eq!(
        fs::read(temp.path().join(".xxpart-compete").join(loser))?,
        loser.as_bytes().repeat(4)
    );
    assert!(!temp.path().join(".xxpart-compete").join(winner).exists());
    Ok(())
}

#[test]
fn claims_are_exclusive_and_can_be_used_without_replacing_the_claim() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = Dir::open_absolute(temp.path())?;
    let gate = Barrier::new(2);
    let claim = || {
        gate.wait();
        root.claim_folder(OsStr::new("claim"))
    };
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(claim);
        (claim(), a.join().expect("claim worker"))
    });
    let claim = match (a, b) {
        (Ok(claim), Err(error)) | (Err(error), Ok(claim)) => {
            assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
            claim
        }
        pair => panic!("expected exclusive folder creation: {pair:?}"),
    };
    let id = claim.stamp()?.file_id;
    assert!(root.claim_folder(OsStr::new("CLAIM")).is_err());
    fs::write(temp.path().join("source"), b"published into claim")?;
    publish(&claim, &root, "source", OsStr::new("result"))?;
    assert_eq!(root.open_dir(OsStr::new("claim"))?.stamp()?.file_id, id);
    assert_eq!(
        fs::read(temp.path().join("claim/result"))?,
        b"published into claim"
    );
    Ok(())
}

#[test]
fn termination_around_publication_leaves_a_complete_object() -> io::Result<()> {
    const CHECKPOINT: &str = "XXPLORER_TEST_PUBLICATION_CHECKPOINT";
    const ROOT: &str = "XXPLORER_TEST_PUBLICATION_ROOT";

    if let Ok(checkpoint) = std::env::var(CHECKPOINT) {
        let path = std::env::var_os(ROOT).expect("child fixture root");
        let path = Path::new(&path);
        let root = Dir::open_absolute(path)?;
        let stage = root.open_dir(OsStr::new("stage"))?;
        let source = OsStr::new("source");
        let expected = stage.open_entry(source)?.stamp()?;
        match checkpoint.as_str() {
            "before" => (),
            "after" => root.publish_from(&stage, source, expected, OsStr::new("destination"))?,
            "collision" => assert_eq!(
                root.publish_from(&stage, source, expected, OsStr::new("destination"))
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::AlreadyExists
            ),
            unexpected => panic!("unknown child checkpoint: {unexpected}"),
        }
        fs::write(path.join("checkpoint"), [])?;
        loop {
            std::thread::park();
        }
    }

    struct Reap(Child);
    impl Drop for Reap {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    for checkpoint in ["before", "after", "collision"] {
        let temp = tempfile::tempdir()?;
        let path = temp.path();
        let staged = path.join("stage/source");
        let destination = path.join("destination");
        fs::create_dir(path.join("stage"))?;
        fs::write(&staged, b"new complete contents")?;
        if checkpoint == "collision" {
            fs::write(&destination, b"old complete contents")?;
        }
        let mut child = Reap(
            Command::new(std::env::current_exe()?)
                .args([
                    "--exact",
                    "termination_around_publication_leaves_a_complete_object",
                ])
                .env(CHECKPOINT, checkpoint)
                .env(ROOT, path)
                .stdout(Stdio::null())
                .spawn()?,
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        while !path.join("checkpoint").try_exists()? {
            if let Some(status) = child.0.try_wait()? {
                panic!("child exited before {checkpoint}: {status}");
            }
            assert!(
                Instant::now() < deadline,
                "child did not reach {checkpoint}"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        child.0.kill()?;
        assert!(!child.0.wait()?.success());
        match checkpoint {
            "before" => {
                assert_eq!(fs::read(&staged)?, b"new complete contents");
                assert!(!destination.try_exists()?);
            }
            "after" => {
                assert!(!staged.try_exists()?);
                assert_eq!(fs::read(&destination)?, b"new complete contents");
            }
            _ => {
                assert_eq!(fs::read(&staged)?, b"new complete contents");
                assert_eq!(fs::read(&destination)?, b"old complete contents");
            }
        }
    }
    Ok(())
}

fn refused_fixture(root_var: &str, reason: &str) -> io::Result<()> {
    let root = std::env::var_os(root_var).expect("set an explicit disposable filesystem root");
    let local = tempfile::tempdir()?;
    let external = tempfile::tempdir_in(Path::new(&root))?;
    fs::write(local.path().join("source"), b"source untouched")?;
    fs::write(external.path().join("keep"), b"destination untouched")?;
    let from = Dir::open_absolute(local.path())?;
    let target = Dir::open_absolute(external.path())?;
    let err = publish(&target, &from, "source", OsStr::new("result")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Unsupported);
    assert!(err.to_string().contains(reason), "{err}");
    let err = target.claim_folder(OsStr::new("new-folder")).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::Unsupported);
    assert!(err.to_string().contains(reason), "{err}");
    assert_eq!(fs::read(local.path().join("source"))?, b"source untouched");
    assert_eq!(
        fs::read(external.path().join("keep"))?,
        b"destination untouched"
    );
    assert_eq!(fs::read_dir(external.path())?.count(), 1);
    Ok(())
}

#[test]
#[ignore = "requires an explicit disposable FAT/exFAT filesystem"]
fn fat_is_detected_without_creating_a_destination() -> io::Result<()> {
    refused_fixture("XXPLORER_TEST_FAT_ROOT", "FAT and exFAT")
}

#[test]
#[ignore = "requires an explicit disposable SMB share"]
fn smb_is_detected_without_creating_a_destination() -> io::Result<()> {
    refused_fixture("XXPLORER_TEST_SMB_ROOT", "remote filesystems")
}
