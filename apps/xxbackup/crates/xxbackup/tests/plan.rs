//! `xxbackup plan` (DMN-7), against a daemon that only remembers plans.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::BufReader;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::thread;
use tempfile::TempDir;
use xb_proto::{
    Call, Line, Message, Plan, PlanStatus, Plans, Reply, VERSION, Welcome, read_line, write_line,
};

const HOME: &str =
    "sources = ['/home']\nschedule = { every = '1h' }\n\n[[destination]]\nrepository = 'nas'\n";

struct Place {
    dir: TempDir,
}

fn serve(stream: UnixStream, plans: &mut BTreeMap<String, Plan>) {
    let mut input = BufReader::new(stream.try_clone().unwrap());
    let mut output = stream;
    while let Ok(Some(message)) = read_line::<Message>(&mut input) {
        let Message { id, call } = message.unwrap();
        let result = match call {
            Call::Hello { .. } => serde_json::to_value(Welcome {
                version: VERSION,
                server: "test".into(),
                system: false,
            }),
            Call::Plans => serde_json::to_value(Plans {
                plans: plans
                    .values()
                    .map(|plan| PlanStatus {
                        plan: plan.clone(),
                        ..PlanStatus::default()
                    })
                    .collect(),
                broken: Vec::new(),
            }),
            Call::PutPlan(plan) => {
                plans.insert(plan.name.clone(), *plan);
                Ok(Value::Null)
            }
            Call::PlanText(plan) => Ok(json!(format!("# {}\n{HOME}", plan.name))),
            other => panic!("{other:?}"),
        };
        let reply = Reply {
            id,
            error: None,
            result: result.unwrap(),
        };
        write_line(&mut output, &Line::Reply(reply)).unwrap();
    }
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let listener = UnixListener::bind(dir.path().join("s")).unwrap();
        thread::spawn(move || {
            let mut plans = BTreeMap::new();
            for stream in listener.incoming() {
                serve(stream.unwrap(), &mut plans);
            }
        });
        Self { dir }
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.dir.path().join(name);
        fs::write(&path, text).unwrap();
        path
    }

    fn run(&self, args: &[&str], code: i32) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_xxbackup"))
            .arg("plan")
            .args(args)
            .current_dir(self.dir.path())
            .env("XXB_DAEMON_SOCKET", self.dir.path().join("s"))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        out
    }

    fn text(&self, args: &[&str], code: i32) -> String {
        String::from_utf8(self.run(args, code).stdout).unwrap()
    }
}

#[test]
fn plan_files_are_checked_without_a_daemon() {
    let place = Place::new();
    fs::remove_file(place.dir.path().join("s")).unwrap();
    place.file("home.toml", HOME);
    place.file("bad.toml", &HOME.replace("'1h'", "'soon'"));
    let shown = place.text(&["validate", "home.toml"], 0);
    assert!(
        shown.starts_with("home.toml: good, runs next at "),
        "{shown}"
    );
    let out = place.run(&["validate", "home.toml", "bad.toml"], 1);
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(error.starts_with("bad.toml:2:22: "), "{error}");
    let list = place.text(&["validate", "bad.toml", "--json"], 1);
    let list: Value = serde_json::from_str(&list).unwrap();
    assert_eq!(
        (&list[0]["line"], &list[0]["column"]),
        (&json!(2), &json!(22))
    );
}

#[test]
fn plans_go_into_the_daemon_and_out_again() {
    let place = Place::new();
    place.file("home.toml", HOME);
    let shown = place.text(&["diff", "home.toml"], 3);
    assert!(shown.starts_with("home (new)\n"), "{shown}");
    // One bad file, and nothing is imported.
    place.file("bad.toml", "sources = 3");
    place.run(&["import", "home.toml", "bad.toml"], 1);
    place.run(&["diff", "home.toml"], 3);
    place.run(&["import", "home.toml"], 0);
    assert_eq!(place.text(&["diff", "home.toml"], 0), "");

    place.file("home.toml", &HOME.replace("1h", "2h"));
    assert_eq!(
        place.text(&["diff", "home.toml"], 3),
        "home\n- schedule.every = \"1h\"\n+ schedule.every = \"2h\"\n"
    );
    place.file("srv.toml", HOME);
    place.run(&["import", "srv.toml"], 0);

    place.run(&["export"], 1);
    place.run(&["export", "nothing"], 1);
    let text = format!("# home\n{HOME}");
    assert_eq!(place.text(&["export", "home"], 0), text);
    place.run(&["export", "--to", "out"], 0);
    let out: &Path = &place.dir.path().join("out");
    assert_eq!(fs::read_to_string(out.join("home.toml")).unwrap(), text);
    assert!(out.join("srv.toml").exists());
    // Nothing is replaced.
    place.run(&["export", "home", "--to", "out"], 1);
}
