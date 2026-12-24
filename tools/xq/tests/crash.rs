//! `kill -9` of the daemon at random moments in a busy queue (plan.md QI-1): the next one accounts
//! for every job, nothing runs twice at the same time, and nothing is left running unseen.

mod common;

use std::time::Duration;

use common::{Queue, process_state};

/// Says when it starts and ends, and whether it finds itself still running.
const JOB: &str = r#"
if [ -e "pid.$1" ] && kill -0 "$(cat "pid.$1")" 2>/dev/null; then echo "$1" >> twice; fi
echo $$ > "pid.$1"
echo "$1" >> started
sleep 0.0$(($$ % 9))
echo "$1" >> ended
"#;

#[test]
fn a_killed_daemon_loses_no_job_and_runs_none_twice() {
    let q = Queue::new();
    q.ok(&["-j", "4"]);
    let (mut again, mut once, mut after) = (vec![], vec![], vec![]);
    let seed = std::process::id() as u64;
    // It gets the id it will have: ids only go up.
    let mut last = 0;
    let mut add = |args: &[&str]| {
        last += 1;
        let name = last.to_string();
        let job = [args, &["--", "sh", "-c", JOB, "sh", &name]].concat();
        assert_eq!(q.add(&job), last);
        last
    };
    for round in 0..8u64 {
        for n in 0..6 {
            if n % 2 == 0 {
                again.push(add(&["--retry-interrupted"]));
            } else {
                once.push(add(&[]));
            }
        }
        let dep = once.last().unwrap().to_string();
        after.push(add(&["--after", &dep]));
        std::thread::sleep(Duration::from_millis((seed * 31 + round * 47) % 150));
        let daemon = q.daemon_pid().unwrap();
        // SAFETY: the pid the daemon gave a moment ago.
        unsafe { libc::kill(daemon as i32, libc::SIGKILL) };
        q.until("its end", || process_state(&daemon.to_string()).is_empty());
    }
    let _ = q.run(&["wait"]);

    let read = |name: &str| std::fs::read_to_string(q.path("work").join(name)).unwrap_or_default();
    assert_eq!(read("twice"), "", "these ran twice at the same time");
    let (started, ended) = (read("started"), read("ended"));
    let count = |text: &str, id: i64| text.lines().filter(|l| *l == id.to_string()).count();
    for id in &again {
        assert_eq!(q.state(*id), "succeeded", "job {id}");
        assert!(count(&ended, *id) >= 1, "job {id}");
    }
    for id in once.iter().chain(&after) {
        assert!(count(&started, *id) <= 1, "job {id} started again");
        match q.state(*id).as_str() {
            "succeeded" => assert_eq!(count(&ended, *id), 1, "job {id}"),
            "interrupted" => {}
            "blocked" => assert_eq!(count(&started, *id), 0, "job {id}"),
            state => panic!("job {id} is {state}"),
        }
    }
    for (dep, id) in once.iter().skip(2).step_by(3).zip(&after) {
        let (dep, id) = (q.state(*dep), q.state(*id));
        assert_eq!(dep != "succeeded", id == "blocked", "{dep}, then {id}");
    }
    // Every process of every job is gone.
    for name in std::fs::read_dir(q.path("work")).unwrap() {
        let path = name.unwrap().path();
        if path.to_string_lossy().contains("/pid.") {
            let pid = std::fs::read_to_string(&path).unwrap();
            let line = std::process::Command::new("ps")
                .args(["-o", "command=", "-p", pid.trim()])
                .output()
                .unwrap();
            let line = String::from_utf8_lossy(&line.stdout).into_owned();
            assert!(!line.contains("pid.$1"), "{pid}: {line}");
        }
    }
}
