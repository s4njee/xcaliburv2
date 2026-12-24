#![cfg(windows)]
use std::ffi::OsStr;
use std::fs;
use std::sync::atomic::Ordering::SeqCst;
use xx_ops::{Trash, windows::Dir};
use xx_winapi::shell_recycle::probe;

#[test]
fn probe_read_only() {
    for (what, inside) in [("inside", true), ("itself", false)] {
        for flags in [0u32, 64, 128, 8] {
            for answer in [-1, 0, 0x270001, 0x270003, 0x270004, 0x270005] {
                if flags != 0 && answer > 1 && answer != 0x270001 {
                    continue;
                }
                let temp = tempfile::tempdir().unwrap();
                let folder = temp.path().join("Item");
                let file = if inside {
                    fs::create_dir(&folder).unwrap();
                    fs::write(folder.join("other"), b"other").unwrap();
                    folder.join("locked")
                } else {
                    folder.clone()
                };
                fs::write(&file, b"locked").unwrap();
                let mut p = fs::metadata(&file).unwrap().permissions();
                p.set_readonly(true);
                fs::set_permissions(&file, p).unwrap();
                probe::LOG.lock().unwrap().clear();
                probe::ANSWER.store(answer, SeqCst);
                probe::FLAGS.store(flags, SeqCst);
                let dir = Dir::open_absolute(temp.path()).unwrap();
                let result = Trash.recycle(dir.prepare_trash(OsStr::new("Item")).unwrap());
                probe::ANSWER.store(-1, SeqCst);
                let log = probe::LOG.lock().unwrap().clone();
                let end = match result {
                    Ok(mut entry) => {
                        let back = Trash.undo_recycle(&mut entry);
                        let same = fs::read(&file).ok();
                        let ro = fs::metadata(&file).map(|m| m.permissions().readonly()).ok();
                        let left = fs::read_dir(temp.path()).unwrap().count();
                        format!("RECYCLED back={back:?} same={same:?} ro={ro:?} left={left}")
                    }
                    Err(e) => format!("refused {e} still={}", file.exists()),
                };
                println!("PROBE {what} flags={flags} answer={answer:#x}: {end} log={log:?}");
            }
        }
    }
}
