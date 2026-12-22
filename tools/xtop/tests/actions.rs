#![cfg(target_os = "macos")]
use std::{
    os::unix::process::ExitStatusExt,
    process::{Child, Command},
    time::{Duration, Instant},
};
use xtop::{
    actions::{self, ActionRequest, ProcessAction},
    collectors::macos,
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
    let process = Command::new("/bin/sleep").arg("60").spawn().unwrap();
    let pid = process.id();
    // Use the identity actually shown by the collector, as the UI does.
    use xtop::collectors::{LiveSource, Source};
    let snapshot = LiveSource::new(xtop::config::Config::default())
        .sample()
        .unwrap();
    let id = snapshot
        .processes
        .iter()
        .find(|p| p.id.pid == pid)
        .unwrap()
        .id;
    assert_eq!(id.started, macos::process(pid).unwrap().started);
    (
        Disposable(process),
        ActionRequest {
            id,
            uid: actions::current_uid(),
            action: ProcessAction::Quit,
        },
    )
}
#[test]
fn owned_disposable_children_receive_exact_requested_signals() {
    for (action, signal) in [
        (ProcessAction::Quit, libc::SIGTERM),
        (ProcessAction::ForceQuit, libc::SIGKILL),
    ] {
        let (mut process, mut request) = child();
        request.action = action;
        actions::execute(request).unwrap();
        let began = Instant::now();
        loop {
            if let Some(status) = process.0.try_wait().unwrap() {
                assert_eq!(status.signal(), Some(signal));
                break;
            }
            assert!(began.elapsed() < Duration::from_secs(3));
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
#[test]
fn stale_identity_and_wrong_owner_never_signal_the_disposable_child() {
    let (mut process, request) = child();
    let mut stale = request;
    stale.id.started += 1;
    assert!(
        actions::execute(stale)
            .unwrap_err()
            .contains("identity changed")
    );
    let mut wrong = request;
    wrong.uid = Some(u32::MAX);
    assert!(actions::execute(wrong).unwrap_err().contains("owned"));
    assert!(process.0.try_wait().unwrap().is_none());
    process.0.kill().unwrap();
    process.0.wait().unwrap();
    assert!(actions::execute(request).is_err());
}
#[test]
fn protected_pids_and_unknown_ownership_are_rejected() {
    for pid in [0, 1, std::process::id(), u32::MAX] {
        assert!(
            actions::execute(ActionRequest {
                id: ProcessId { pid, started: 0 },
                uid: actions::current_uid(),
                action: ProcessAction::Quit
            })
            .is_err()
        );
    }
}

#[test]
fn native_process_metadata_and_rss_history_are_collected_for_our_own_process() {
    use xtop::collectors::{LiveSource, Source};
    let mut source = LiveSource::new(xtop::config::Config::default());
    let snapshot = source.sample().unwrap();
    let own = snapshot
        .processes
        .iter()
        .find(|p| p.id.pid == std::process::id())
        .unwrap();
    assert_eq!(own.uid, actions::current_uid());
    assert_eq!(own.parent, Some(unsafe { libc::getppid() } as u32));
    assert!(!own.status.is_empty());
    assert!(own.command.as_ref().is_some_and(|c| !c.is_empty()));
    assert_eq!(own.memory_history.last(), Some(&own.rss_mib));
    assert_eq!(own.id.started, macos::process(own.id.pid).unwrap().started);
}

#[test]
fn root_processes_keep_metadata_when_arguments_are_unreadable() {
    use xtop::collectors::{LiveSource, Source};
    let snapshot = LiveSource::new(xtop::config::Config::default())
        .sample()
        .unwrap();
    let root = snapshot.processes.iter().find(|p| p.id.pid == 1).unwrap();
    assert_eq!(root.uid, Some(0));
    assert_eq!(root.owner, "root");
    assert_eq!(root.parent, Some(0));
    assert!(!root.name.is_empty());
    assert!(root.cpu.is_none());
    if macos::process(1).is_none() {
        assert!(root.rss_mib.is_none());
    }
    let again = LiveSource::new(xtop::config::Config::default())
        .sample()
        .unwrap();
    assert_eq!(
        again.processes.iter().find(|p| p.id.pid == 1).unwrap().id,
        root.id
    );
    let unreadable: Vec<_> = snapshot
        .processes
        .iter()
        .filter(|p| p.id.pid > 0 && p.uid == Some(0) && p.command.is_none())
        .collect();
    if unsafe { libc::geteuid() } != 0 {
        assert!(
            !unreadable.is_empty(),
            "expected protected root process arguments"
        );
    }
    for process in &unreadable {
        assert!(!process.name.is_empty());
        assert_eq!(process.owner, "root");
        assert!(process.parent.is_some());
    }
    eprintln!(
        "root metadata: {} processes with unreadable arguments; launchd={} parent={:?}",
        unreadable.len(),
        root.name,
        root.parent
    );
}

#[test]
fn renice_revalidates_and_changes_only_the_owned_child() {
    let (_child, mut request) = child();
    let nice = (macos::bsd_info(request.id.pid).unwrap().nice.unwrap() + 1).min(19);
    request.action = ProcessAction::Renice(nice);
    actions::execute(request).unwrap();
    assert_eq!(macos::bsd_info(request.id.pid).unwrap().nice, Some(nice));
}
