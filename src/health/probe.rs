use std::io;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use crate::{command::Process, tools::Tool};
use serde_json::Value;

use super::{Reading, smart};

pub(super) fn collect(elevated: bool, temporary: Option<&Path>) -> Result<Vec<Reading>, String> {
    collect_with(elevated, temporary.unwrap_or(Path::new("smartctl")), |cmd| run(cmd, Duration::from_secs(10)))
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
        let Some(device) = entry["name"].as_str().filter(|name| name.starts_with("/dev/")) else {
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
