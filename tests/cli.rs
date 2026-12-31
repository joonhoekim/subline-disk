//! Run the actual binary with closed stdin, a private home and no system probes.
use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::Value;

fn home(config: &str) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join(".config/subline-disk");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("config.toml"), format!("system = false\n{config}")).unwrap();
    home
}

fn call(home: &Path, args: &[&str], status: i32) -> Value {
    let output =
        Command::new(env!("CARGO_BIN_EXE_sld")).args(args).env("HOME", home).current_dir(home).output().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert_eq!(output.status.code(), Some(status), "{args:?}: {stdout} {stderr}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(stdout.lines().count(), 1);
    let reply: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(reply["version"], 1);
    assert_eq!(reply["ok"], status == 0);
    reply[if status == 0 { "data" } else { "error" }].clone()
}

#[test]
fn help_and_errors_never_need_a_terminal() {
    let h = home("unknown = true");
    let dir = h.path();
    assert_eq!(call(dir, &[], 0), call(dir, &["help"], 0));
    assert_eq!(call(dir, &["benchmarks"], 0)["total"], 0);
    assert_eq!(call(dir, &["list"], 1)["code"], "runtime");
    assert_eq!(call(dir, &["inspect", "missing"], 1)["code"], "runtime");
    for args in [
        &["unknown"][..],
        &["inspect"],
        &["delete", "relative"],
        &["delete", "/tmp", "--apply"],
        &["list", "--limit", "0"],
        &["list", "--kind", "unknown"],
        &["list", "--safe", "--safe"],
        &["history", "--offset", "-1"],
        &["history", "--safe"],
        &["health", "--apply"],
        &["benchmarks", "--apply"],
        &["--benchmark"],
        &["inspect", ".", "--limit"],
    ] {
        assert_eq!(call(dir, args, 2)["code"], "usage");
    }
}

#[test]
fn filters_and_pages_are_applied_to_sorted_results() {
    let h = home("");
    let dir = h.path();
    for name in ["code/a", "code/b", "other"] {
        let repo = dir.join(name);
        fs::create_dir_all(repo.join("target")).unwrap();
        fs::write(repo.join("Cargo.toml"), "").unwrap();
    }
    fs::create_dir_all(dir.join(".cache/unknown-cache")).unwrap();
    // Exercise the same aliasing as /var and /private/var on macOS, on Linux too.
    std::os::unix::fs::symlink("code", dir.join(".alias")).unwrap();
    let page = call(dir, &["list", "--kind", "build", "--under", "code", "--limit", "1"], 0);
    assert_eq!(page, call(dir, &["list", "--kind", "build", "--under", ".alias", "--limit", "1"], 0));
    assert_eq!(page["total"], 2);
    assert_eq!(page["next_offset"], 1);
    assert_eq!(page["items"][0]["path"], dir.join("code/a/target").to_str().unwrap());
    let next = call(dir, &["list", "--safe", "--offset", "1"], 0);
    assert_eq!(next["total"], 3);
    assert!(next["next_offset"].is_null());
    assert_eq!(next["items"][0]["path"], dir.join("code/b/target").to_str().unwrap());
    let tree = call(dir, &["inspect", "code", "--limit", "1"], 0);
    assert_eq!(tree["total"], 2);
    assert_eq!(tree["files"], 2);
    assert_eq!(tree["items"][0]["files"], 1);
    assert!(tree["items"][0].get("children").is_none());

    let legacy = Command::new(env!("CARGO_BIN_EXE_sld")).args(["--list", "--json"]).env("HOME", dir).output().unwrap();
    assert!(legacy.status.success());
    assert_eq!(serde_json::from_slice::<Vec<Value>>(&legacy.stdout).unwrap().len(), 4);
}

#[test]
fn preview_and_apply_revalidate_and_record_only_the_selected_path() {
    let h = home("");
    let dir = h.path();
    let path = dir.join("a project/target");
    let name = path.to_str().unwrap();
    fs::create_dir_all(&path).unwrap();
    fs::write(dir.join("a project/Cargo.toml"), "").unwrap();
    fs::write(path.join("file"), "contents").unwrap();
    let preview = call(dir, &["delete", name], 0);
    assert_eq!(preview["dry_run"], true);
    let token = preview["token"].as_str().unwrap();
    assert!(path.join("file").exists());
    assert_eq!(call(dir, &["history"], 0)["total"], 0);

    let old = dir.join("old");
    fs::rename(&path, &old).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("file"), "contents").unwrap();
    assert_eq!(call(dir, &["delete", name, "--apply", token], 3)["code"], "stale");
    assert!(path.exists());
    let fresh = call(dir, &["delete", name], 0);
    let result = call(dir, &["delete", name, "--apply", fresh["token"].as_str().unwrap()], 0);
    assert_eq!(result["dry_run"], false);
    assert!(!path.exists());
    assert!(old.join("file").exists());
    let log = call(dir, &["history"], 0);
    assert_eq!(log["total"], 1);
    assert_eq!(log["items"][0]["path"], name);
    assert_eq!(log["items"][0]["size"], result["freed_bytes"]);
}

#[test]
fn no_token_for_review_kept_protected_or_arbitrary_paths() {
    let h = home("keep = ['kept']\n[[path]]\npath = '.ssh/cache'\nsafe = true\n[[path]]\npath = 'kept'\nsafe = true");
    let dir = h.path();
    for (relative, code) in [
        (".cache/unknown", "review"),
        ("kept", "not_candidate"),
        (".ssh/cache", "protected"),
        ("random", "not_candidate"),
    ] {
        let path = dir.join(relative);
        fs::create_dir_all(&path).unwrap();
        assert_eq!(call(dir, &["delete", path.to_str().unwrap()], 3)["code"], code);
        assert!(path.exists());
    }
}

#[test]
fn changes_to_keep_and_open_files_block_apply() {
    let h = home("");
    let dir = h.path();
    let path = dir.join("repo/target");
    fs::create_dir_all(&path).unwrap();
    fs::write(dir.join("repo/Cargo.toml"), "").unwrap();
    fs::write(path.join("data"), "data").unwrap();
    let name = path.to_str().unwrap();
    let preview = call(dir, &["delete", name], 0);
    let args = ["delete", name, "--apply", preview["token"].as_str().unwrap()];
    let file = fs::File::open(path.join("data")).unwrap();
    assert_eq!(call(dir, &args, 3)["code"], "in_use");
    drop(file);
    fs::write(dir.join(".config/subline-disk/config.toml"), "system=false\nkeep=['repo/target/data']").unwrap();
    assert_eq!(call(dir, &args, 3)["code"], "not_candidate");
    assert!(path.join("data").exists());
}
