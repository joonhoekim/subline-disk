use std::io;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use crate::{command::Process, tools::Tool};
use serde_json::Value;

use super::{Reading, smart};

pub(super) fn collect(elevated: bool, temporary: Option<&Path>) -> Result<Vec<Reading>, String> {
    let readings =
        collect_with(elevated, temporary.unwrap_or(Path::new("smartctl")), |cmd| run(cmd, Duration::from_secs(10)))?;
    #[cfg(target_os = "macos")]
    let readings = macos_nvme(readings);
    Ok(readings)
}

// Apple NVMe controllers can omit capacity from SMART. Query the system
// inventory once, without elevation, and keep SMART usable if it fails.
#[cfg(target_os = "macos")]
fn macos_nvme(mut readings: Vec<Reading>) -> Vec<Reading> {
    if readings.iter().any(|r| {
        r.serial.is_some()
            && (r.device.starts_with("IOService:/")
                || (r.protocol.as_deref() == Some("NVMe") && r.capacity_bytes.is_none()))
    }) && let Ok(inventory) =
        run(Command::new("/usr/sbin/system_profiler").args(["SPNVMeDataType", "-json"]), Duration::from_secs(5))
    {
        for reading in &mut readings {
            apply_nvme_inventory(reading, &inventory);
        }
    }
    readings
}

#[cfg(any(target_os = "macos", test))]
fn apply_nvme_inventory(reading: &mut Reading, inventory: &Value) {
    let Some(serial) = reading.serial.as_deref().filter(|s| !s.is_empty()) else { return };
    let mut matches = inventory["SPNVMeDataType"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|group| group["_items"].as_array().into_iter().flatten())
        .filter(|disk| disk["device_serial"].as_str().map(str::trim) == Some(serial));
    let Some(disk) = matches.next() else { return };
    if matches.next().is_some() {
        return;
    }
    let Some(name) = disk["bsd_name"]
        .as_str()
        .filter(|s| s.strip_prefix("disk").is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit())))
    else {
        return;
    };
    let device = format!("/dev/{name}");
    if reading.device.starts_with("IOService:/") {
        reading.device = device;
    } else if reading.device != device {
        return;
    }
    if reading.capacity_bytes.is_none() {
        reading.capacity_bytes = disk["size_in_bytes"].as_u64().filter(|&size| size > 0);
    }
}

fn collect_with(
    elevated: bool,
    program: &Path,
    mut run: impl FnMut(&mut Command) -> Result<Value, String>,
) -> Result<Vec<Reading>, String> {
    // Both the device names and their types must come from the same privilege level as the reads.
    let smartctl = || {
        let mut cmd = if elevated { Command::new("sudo") } else { Command::new(program) };
        if elevated {
            cmd.arg("-n").arg(program);
        }
        cmd
    };
    let scan = run(smartctl().args(["--scan", "-j"]))?;
    let mut readings = Vec::new();
    for entry in scan["devices"].as_array().into_iter().flatten() {
        // smartctl on Apple silicon can return an I/O Registry path instead of a BSD device node.
        let Some(device) = entry["name"].as_str().filter(|name| {
            (name.starts_with("/dev/") || name.starts_with("IOService:/")) && !name.contains(char::is_control)
        }) else {
            continue;
        };
        let mut cmd = smartctl();
        cmd.args(["-j", "-i", "-c", "-A", "-H", "-n", "standby"]);
        if let Some(kind) = entry["type"].as_str().filter(|kind| !kind.is_empty()) {
            cmd.args(["-d", kind]);
        }
        readings.push(match run(cmd.arg(device)) {
            Ok(json) => smart::parse(device, &json),
            Err(problem) => Reading { device: device.into(), problem: Some(problem), ..Reading::default() },
        });
    }
    if readings.is_empty() {
        return Err(if scan["smartctl"]["exit_status"].as_u64().unwrap_or(0) != 0 {
            "smartctl could not scan for drives"
        } else {
            "smartctl found no drives"
        }
        .into());
    }
    Ok(readings)
}

fn run(cmd: &mut Command, timeout: Duration) -> Result<Value, String> {
    let mut child = Process::start(cmd, timeout).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound && cmd.get_program() == "smartctl" {
            Tool::Smartctl.hint()
        } else {
            format!("Could not run {}: {e}", cmd.get_program().to_string_lossy())
        }
    })?;
    let stdout = loop {
        match child.poll() {
            Ok(Some((_, output))) => break output,
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("smartctl: {e}")),
        }
    };
    // The exit status is a bit mask that includes failing health and past disk errors.
    serde_json::from_slice::<Value>(&stdout).ok().filter(Value::is_object).ok_or_else(|| {
        if cmd.get_program() == "sudo" {
            "No SMART report. Check sudo access and the availability of smartctl for root.".into()
        } else {
            "Invalid smartctl JSON. Check the installed version of smartmontools.".into()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn apple_nvme_paths_are_passed_intact_and_matched_to_one_physical_disk() {
        let path = "IOService:/AppleARMPE/RTBuddy(ANS2)/Controller/NS_01@1";
        let mut readings = collect_with(false, Path::new("smartctl"), |cmd| {
            if cmd.get_args().next().unwrap() == "--scan" {
                return Ok(json!({"devices":[{"name":path,"type":"nvme"},{"name":"IOService:bad"}]}));
            }
            assert_eq!(cmd.get_args().last().unwrap(), path);
            Ok(json!({"serial_number":"test-id", "smart_status":{"passed":true}}))
        })
        .unwrap();
        assert_eq!(readings.len(), 1);
        let r = &mut readings[0];
        assert_eq!(r.passed, Some(true));
        let disk = json!({"device_serial":"test-id","bsd_name":"disk2","size_in_bytes":251000193024_u64});
        let inventory = |items: Value| json!({"SPNVMeDataType":[{"_items":items}]});
        apply_nvme_inventory(r, &inventory(json!([disk, disk])));
        assert_eq!(r.device, path);
        assert_eq!(r.capacity_bytes, None);
        let report = inventory(json!([{"device_serial":"different","bsd_name":"disk1"},disk]));
        apply_nvme_inventory(r, &report);
        assert_eq!(r.device, "/dev/disk2");
        assert_eq!(r.capacity_bytes, Some(251000193024));
        r.capacity_bytes = Some(123);
        apply_nvme_inventory(r, &report);
        assert_eq!(r.capacity_bytes, Some(123));
        assert!(!serde_json::to_string(r).unwrap().contains("test-id"));
    }

    #[test]
    fn scan_and_reads_use_the_same_privileges() {
        for elevated in [false, true] {
            let mut calls = 0;
            let readings = collect_with(elevated, Path::new("smartctl"), |cmd| {
                let mut args = cmd.get_args();
                if elevated {
                    assert_eq!(cmd.get_program(), "sudo");
                    assert_eq!(args.by_ref().take(2).collect::<Vec<_>>(), ["-n", "smartctl"]);
                } else {
                    assert_eq!(cmd.get_program(), "smartctl");
                }
                let args = args.collect::<Vec<_>>();
                calls += 1;
                match calls {
                    1 => {
                        assert_eq!(args, ["--scan", "-j"]);
                        Ok(json!({"devices": [{"name":"/dev/sda","type":"sat"}, {"name":"--set"}, {"name":"/dev/sdb"}]}))
                    }
                    2 => {
                        assert_eq!(args, ["-j", "-i", "-c", "-A", "-H", "-n", "standby", "-d", "sat", "/dev/sda"]);
                        Err("timed out".into())
                    }
                    3 => {
                        assert_eq!(args, ["-j", "-i", "-c", "-A", "-H", "-n", "standby", "/dev/sdb"]);
                        Ok(json!({"smart_status":{"passed":false}}))
                    }
                    _ => panic!("unexpected command"),
                }
            }).unwrap();
            assert_eq!(readings.len(), 2);
            assert_eq!(readings[0].device, "/dev/sda");
            assert_eq!(readings[0].problem.as_deref(), Some("timed out"));
            assert_eq!(readings[1].passed, Some(false));
        }
    }

    #[test]
    fn elevated_session_uses_the_resolved_binary_for_both_commands() {
        let path = Path::new("/nix/store/example/bin/smartctl");
        let mut calls = 0;
        collect_with(true, path, |cmd| {
            calls += 1;
            assert_eq!(cmd.get_program(), "sudo");
            assert_eq!(cmd.get_args().nth(1), Some(path.as_os_str()));
            Ok(json!({"devices":[{"name":"/dev/test"}]}))
        })
        .unwrap();
        assert_eq!(calls, 2);
    }

    #[test]
    fn scan_failures_do_not_start_device_reads() {
        assert_eq!(
            collect_with(true, Path::new("smartctl"), |_| Err("permission denied".into())).unwrap_err(),
            "permission denied"
        );
        assert!(
            collect_with(false, Path::new("smartctl"), |_| Ok(json!({"devices":[]})))
                .unwrap_err()
                .contains("no drives")
        );
    }

    #[test]
    fn nonzero_exit_preserves_smart_data() {
        let cmd = &mut Command::new("sh");
        cmd.args(["-c", r#"echo '{"smart_status":{"passed":false}}'; exit 8"#]);
        let report = run(cmd, Duration::from_secs(2)).unwrap();
        assert_eq!(report["smart_status"]["passed"], false);
    }

    #[test]
    fn reports_missing_tool_invalid_output_and_timeout() {
        let timeout = Duration::from_secs(2);
        let mut missing = Command::new("/no-such-directory/smartctl");
        assert!(run(&mut missing, timeout).unwrap_err().contains("smartctl"));
        let mut invalid = Command::new("sh");
        invalid.args(["-c", "echo bad; echo denied >&2; exit 1"]);
        assert!(run(&mut invalid, timeout).unwrap_err().contains("Invalid smartctl JSON"));
        assert!(run(Command::new("sleep").arg("5"), Duration::from_millis(50)).unwrap_err().contains("timed out"));
    }
}
