#![cfg(target_os = "linux")]
use std::{
    os::unix::process::ExitStatusExt,
    process::{Child, Command},
};
use xtop::{
    actions::{self, ActionRequest, ProcessAction},
    collectors::linux,
    model::ProcessId,
};
struct Disposable(Child);
impl Drop for Disposable {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn child() -> (Disposable, ActionRequest) {
    let child = Disposable(Command::new("/bin/sleep").arg("60").spawn().unwrap());
    let pid = child.0.id();
    let info = linux::process_identity(pid).unwrap();
    (
        child,
        ActionRequest {
            id: ProcessId {
                pid,
                started: info.started,
            },
            uid: Some(info.uid),
            action: ProcessAction::Quit,
        },
    )
}
#[test]
fn pidfd_signals_exact_children_and_rejects_stale_identities() {
    for (action, signal) in [
        (ProcessAction::Quit, libc::SIGTERM),
        (ProcessAction::ForceQuit, libc::SIGKILL),
    ] {
        let (mut child, mut request) = child();
        let mut stale = request;
        stale.id.started += 1;
        assert!(actions::execute(stale).is_err());
        let mut wrong = request;
        wrong.uid = Some(u32::MAX);
        assert!(actions::execute(wrong).is_err());
        assert!(child.0.try_wait().unwrap().is_none());
        request.action = action;
        actions::execute(request).unwrap();
        assert_eq!(child.0.wait().unwrap().signal(), Some(signal));
        assert!(actions::execute(request).is_err());
    }
}
#[test]
fn stop_continue_and_renice_only_touch_the_owned_child() {
    let (mut child, mut request) = child();
    request.action = ProcessAction::Signal(libc::SIGSTOP);
    actions::execute(request).unwrap();
    let mut status = 0;
    assert_eq!(
        unsafe { libc::waitpid(child.0.id() as i32, &mut status, libc::WUNTRACED) },
        child.0.id() as i32
    );
    assert!(libc::WIFSTOPPED(status));
    request.action = ProcessAction::Signal(libc::SIGCONT);
    actions::execute(request).unwrap();
    let nice = (linux::process_identity(child.0.id()).unwrap().nice + 1).min(19);
    request.action = ProcessAction::Renice(nice);
    actions::execute(request).unwrap();
    assert_eq!(linux::process_identity(child.0.id()).unwrap().nice, nice);
    assert!(child.0.try_wait().unwrap().is_none());
}
