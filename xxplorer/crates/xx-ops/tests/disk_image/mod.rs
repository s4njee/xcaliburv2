//! Disk images that tests attach on a Mac.

use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// Detaches an image when it is dropped, and when the test is killed. A disk that stays behind
/// stays until the Mac restarts, and other programs' tests find it.
pub struct Detach(Child);

/// Waits for the end of its input, which comes when the test ends in any way. It finds the disk by
/// its image, so it never detaches another one, and tries again when the Mac is busy.
const SCRIPT: &str = r#"
cat > /dev/null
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
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}
