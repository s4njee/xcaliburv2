use std::fs;
use std::path::Path;
use std::process::{Command, Output};
const XC: &str = env!("CARGO_BIN_EXE_xc");
fn run(root: &Path, args: &[&str]) -> Output {
    let result = Command::new(XC)
        .current_dir(root)
        .env("XDG_CACHE_HOME", root.join("cache"))
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{args:?}: {result:?}");
    result
}
#[test]
fn every_member_is_in_exactly_one_independent_seekable_shard() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("set")).unwrap();
    for n in 0..65 {
        fs::write(
            root.join(format!("set/{n:03}.txt")),
            format!("sample {n}\n"),
        )
        .unwrap();
    }
    let out = run(
        root,
        &[
            "create",
            "data",
            "set",
            "--split-size",
            "12K",
            "--progress=always",
            "--verify",
            "--checksum",
        ],
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("independent shards"));
    let mut names: Vec<_> = fs::read_dir(root)
        .unwrap()
        .filter_map(|item| {
            let name = item.unwrap().file_name().into_string().unwrap();
            (name.starts_with("data-") && name.ends_with(".tar.zst")).then_some(name)
        })
        .collect();
    names.sort();
    assert!(names.len() > 1);
    assert_eq!(names[0], "data-000.tar.zst");
    let mut argv = vec!["list", "--json"];
    argv.extend(names.iter().map(String::as_str));
    let json: serde_json::Value = serde_json::from_slice(&run(root, &argv).stdout).unwrap();
    assert_eq!(json.as_array().unwrap().len(), names.len());
    let mut seen = std::collections::HashSet::new();
    for (i, shard) in json.as_array().unwrap().iter().enumerate() {
        assert!(fs::metadata(root.join(&names[i])).unwrap().len() <= 12 * 1024);
        assert!(root.join(format!("{}.sha256", names[i])).exists());
        let info: serde_json::Value =
            serde_json::from_slice(&run(root, &["info", "--json", &names[i]]).stdout).unwrap();
        assert!(info["frames"].as_u64().unwrap() > 0);
        for entry in shard["entries"].as_array().unwrap() {
            assert!(seen.insert(entry["name"].as_str().unwrap()));
        }
    }
    assert_eq!(seen.len(), 66);
    let shard = json
        .as_array()
        .unwrap()
        .iter()
        .find(|r| {
            r["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["name"] == "set/031.txt")
        })
        .unwrap()["archive"]
        .as_str()
        .unwrap();
    assert_eq!(
        run(root, &["cat", shard, "set/031.txt"]).stdout,
        b"sample 31\n"
    );
}
