//! Disk images that tests attach on a Mac.

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// Detaches an image when it is dropped, and when the test is killed. A disk that stays behind
/// stays until the Mac restarts, and other programs' tests find it.
pub struct Detach(Child);

/// Waits for a line, or for the end of its input, which comes when the test is killed. It finds the
/// disk by its image, so it never detaches another one, and tries again when the Mac is busy.
///
/// macOS can't make a pipe that new programs don't inherit in one step, so one that another thread
/// starts at that moment keeps it open. Two of these scripts could wait for each other for ever that
/// way: hence the line, and hence closing what this one inherited.
const SCRIPT: &str = r#"
for file in /dev/fd/*; do
    file=${file##*/}
    [ "$file" -gt 2 ] && eval "exec $file>&-"
done
read -r line
for wait in 1 1 2 3 5 5; do
    disk=$(/usr/bin/hdiutil info | image=$0 /usr/bin/awk '
        /^image-path/ { ours = index($0, ENVIRON["image"]) }
        ours && /^\/dev\// { print $1; exit }')
    [ -n "$disk" ] || exit 0
    /usr/bin/hdiutil detach -quiet -force "$disk" && continue
    sleep "$wait"
done
"#;

impl Detach {
    /// To be made before `image` is attached. It may be attached more than once.
    pub fn at_the_end(image: &Path) -> Self {
        let child = Command::new("/bin/sh")
            .args(["-c", SCRIPT])
            .arg(image)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            // What stops the test may stop its whole group.
            .process_group(0)
            .spawn();
        Self(child.unwrap())
    }
}

impl Drop for Detach {
    fn drop(&mut self) {
        if let Some(mut input) = self.0.stdin.take() {
            let _ = input.write_all(b"\n");
        }
        let _ = self.0.wait();
    }
}

#[test]
fn an_image_is_detached_while_another_program_holds_the_pipe() {
    use std::os::fd::AsFd;

    let detach = Detach::at_the_end(Path::new("/nonexistent/xx-ops test.dmg"));
    let input = detach.0.stdin.as_ref().unwrap();
    let held = input.as_fd().try_clone_to_owned().unwrap();
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(detach);
        let _ = done.send(());
    });
    let ended = ended.recv_timeout(std::time::Duration::from_secs(60));
    drop(held);
    ended.expect("the script ends without the end of its input");
}
