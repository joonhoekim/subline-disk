//! Exercise the command, including its local history, without opening a device.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

fn check(home: &Path) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_sld"))
        .arg("health")
        .env("HOME", home)
        .env("PATH", home)
        .current_dir(home)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(out.stderr.is_empty());
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 1);
    assert!(!text.contains("private-id"));
    let reply: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(reply["command"], "health");
    assert_eq!(reply["ok"], true);
    reply["data"].clone()
}

fn install(home: &Path) {
    let tool = home.join("smartctl");
    fs::write(
        &tool,
        r#"#!/bin/sh
case "$1" in
    --scan) read -r line < scan ;;
    *) read -r line < report ;;
esac
printf '%s\n' "$line"
"#,
    )
    .unwrap();
    fs::set_permissions(tool, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(home.join("scan"), r#"{"devices":[{"name":"/dev/test-a"}]}"#).unwrap();
}

#[test]
fn history_follows_the_drive_and_skips_inaccessible_readings() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    install(home);
    let sample = |id: &str, errors| {
        let data = json!({
            "model_name":"Example", "serial_number":id, "smart_status":{"passed":true},
            "user_capacity":{"bytes":2000398934016_u64},
            "firmware_version":"X2", "nvme_version":{"string":"1.4"},
            "nvme_smart_health_information_log":{
                "critical_warning":0, "media_errors":errors, "percentage_used":14,
                "temperature":38, "data_units_read":5, "data_units_written":2,
                "description":"private-id"
            }
        });
        fs::write(home.join("report"), data.to_string()).unwrap();
        check(home)["devices"][0].clone()
    };
    let first = sample("private-id", 0);
    assert_eq!(first["status"], "passed");
    assert_eq!(first["capacity_bytes"], 2000398934016_u64);
    assert_eq!(first["filesystems"], json!([]));
    assert_eq!(first["previous"], Value::Null);
    assert_eq!(first["firmware"], "X2");
    assert_eq!(first["interface"], "NVMe 1.4");
    assert_eq!(first["history"].as_array().unwrap().len(), 1);
    assert_eq!(first["history"][0]["temperature_c"], 38);
    assert_eq!(first["history"][0]["read_bytes"], 2_560_000);
    assert_eq!(first["history"][0]["written_bytes"], 1_024_000);
    assert_eq!(first["advice"], json!([]));
    let path = home.join(".local/state/subline-disk/health");
    let entry = fs::read_dir(path).unwrap().next().unwrap().unwrap();
    assert!(!entry.file_name().to_string_lossy().contains("private-id"));
    assert!(!fs::read_to_string(entry.path()).unwrap().contains("private-id"));

    fs::write(home.join("report"), r#"{"smartctl":{"exit_status":2,"messages":[{"string":"Permission denied"}]}}"#)
        .unwrap();
    let denied = check(home);
    assert_eq!(denied["devices"][0]["status"], "unavailable");
    assert_eq!(denied["devices"][0]["problem"], "permission denied");
    assert_eq!(denied["devices"][0]["capacity_bytes"], Value::Null);
    assert_eq!(denied["devices"][0]["filesystems"], json!([]));
    assert_eq!(denied["devices"][0]["history"], json!([]));

    fs::write(home.join("scan"), r#"{"devices":[{"name":"/dev/test-b"}]}"#).unwrap();
    let changed = sample("private-id", 3);
    assert_eq!(changed["device"], "/dev/test-b");
    assert_eq!(changed["previous"]["media_errors"], 0);
    assert_eq!(changed["history"][0], first["history"][0]);
    assert_eq!(changed["history"][1]["media_errors"], 3);
    assert_eq!(changed["status"], "attention");
    assert!(changed["advice"][0].as_str().unwrap().contains("increased from 0 to 3"));
    let unchanged = sample("private-id", 3);
    assert_eq!(unchanged["history"].as_array().unwrap().len(), 3);
    assert_eq!(unchanged["history"][1], unchanged["previous"]);
    assert_eq!(unchanged["history"], serde_json::from_slice::<Value>(&fs::read(entry.path()).unwrap()).unwrap());
    assert!(!unchanged["advice"][0].as_str().unwrap().contains("increased"));
    let replacement = sample("private-id-2", 2);
    assert_eq!(replacement["previous"], Value::Null);
    assert_eq!(replacement["history"].as_array().unwrap().len(), 1);
}

#[test]
fn migrates_one_sample_and_preserves_it_across_incomplete_checks() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    install(home);
    let mut data = json!({
        "model_name":"Example", "serial_number":"private-id", "smart_status":{"passed":true},
        "ata_smart_attributes":{"table":[
            {"id":197, "name":"Current_Pending_Sector", "raw":{"value":4}}
        ]}
    });
    let report = home.join("report");
    fs::write(&report, data.to_string()).unwrap();
    check(home);
    let path = fs::read_dir(home.join(".local/state/subline-disk/health")).unwrap().next().unwrap().unwrap().path();
    let legacy = json!({"time":123, "pending_sectors":1}).to_string();
    fs::write(&path, &legacy).unwrap();

    data["smartctl"] = json!({"exit_status":4});
    fs::write(&report, data.to_string()).unwrap();
    assert_eq!(check(home)["devices"][0]["history"], json!([]));
    assert_eq!(fs::read_to_string(&path).unwrap(), legacy);

    // A failing drive still supplied a complete reading.
    data["smartctl"] = json!({"exit_status":8});
    fs::write(&report, data.to_string()).unwrap();
    let drive = &check(home)["devices"][0];
    assert_eq!(drive["status"], "critical");
    assert!(drive["advice"].to_string().contains("Pending sectors increased from 1 to 4"));
    assert_eq!(drive["history"][0], drive["previous"]);
    assert_eq!(drive["previous"]["time"], 123);
    assert_eq!(drive["previous"]["temperature_c"], Value::Null);
    assert_eq!(drive["history"][1]["pending_sectors"], 4);
    assert_eq!(drive["history"], serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap());

    fs::write(&path, "corrupted private-id").unwrap();
    let damaged = &check(home)["devices"][0];
    assert!(damaged["history_problem"].is_string());
    assert_eq!(damaged["status"], "critical");
    assert_eq!(fs::read_to_string(&path).unwrap(), "corrupted private-id");
}

#[test]
fn missing_tool_and_bad_reports_are_never_a_pass() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    for name in ["nix", "sudo", "brew", "apt", "pacman", "dnf"] {
        let path = home.join(name);
        fs::write(&path, "#!/bin/sh\necho invoked > unexpected\nexit 1\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let missing = check(home);
    assert!(!home.join("unexpected").exists());
    assert!(!missing["problem"].as_str().unwrap().contains("Press"));
    assert!(missing["problem"].as_str().unwrap().contains("smartmontools"));
    assert_eq!(missing["devices"], json!([]));
    install(home);
    fs::write(home.join("report"), "bad data").unwrap();
    let bad = check(home);
    assert_eq!(bad["devices"][0]["status"], "unavailable");
    assert!(!home.join(".local/state").exists());
}

#[test]
fn critical_warning_takes_priority_over_passed_and_history_failure() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    install(home);
    fs::write(home.join(".local"), "occupied").unwrap();
    fs::write(
        home.join("report"),
        json!({
            "model_name":"Example", "serial_number":"private-id", "smart_status":{"passed":true},
            "nvme_smart_health_information_log":{"critical_warning":10, "percentage_used":104}
        })
        .to_string(),
    )
    .unwrap();
    let report = check(home);
    let drive = &report["devices"][0];
    assert_eq!(drive["status"], "critical");
    assert!(drive["history_problem"].is_string());
    let advice = drive["advice"].to_string();
    for expected in ["Back up", "Temperature", "read-only", "write endurance"] {
        assert!(advice.contains(expected));
    }
}
