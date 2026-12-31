//! Linux exposes the negotiated PCIe link and controller temperature separately from SMART.
use std::fs;
use std::path::Path;

use super::Reading;

pub fn details(r: &mut Reading) -> (Option<String>, Option<String>) {
    if !cfg!(target_os = "linux") {
        return (None, None);
    }
    nvme(r, Path::new("/sys/class/nvme"))
}

fn nvme(r: &mut Reading, root: &Path) -> (Option<String>, Option<String>) {
    let Some(id) = r.device.strip_prefix("/dev/nvme") else { return (None, None) };
    let number = id.split('n').next().unwrap_or_default();
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return (None, None);
    }
    let dir = root.join(format!("nvme{number}"));
    let read =
        |name: &str| fs::read_to_string(dir.join(name)).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    if let Some(model) = read("model") {
        r.model.get_or_insert(model);
        r.protocol.get_or_insert_with(|| "NVMe".into());
    }
    if r.firmware.is_none() {
        r.firmware = read("firmware_rev");
    }
    if let Ok(entries) = fs::read_dir(&dir) {
        for file in entries.flatten() {
            if file.file_name().as_encoded_bytes().starts_with(b"hwmon") {
                r.temperature_alarm =
                    fs::read_to_string(file.path().join("temp1_alarm")).ok().and_then(|s| match s.trim() {
                        "1" => Some(true),
                        "0" => Some(false),
                        _ => None,
                    });
                if r.temperature_c.is_none() {
                    r.temperature_c = fs::read_to_string(file.path().join("temp1_input"))
                        .ok()
                        .and_then(|s| s.trim().parse::<i64>().ok())
                        .map(|t| (t as f64 / 1000.0).round() as i64);
                }
                break;
            }
        }
    }
    let link = |kind| {
        let speed = read(&format!("device/{kind}_link_speed"))?;
        speed.split_whitespace().next()?.parse::<f64>().ok()?;
        let width = read(&format!("device/{kind}_link_width"))?.parse::<u32>().ok()?;
        Some(format!("{} ×{width}", speed.trim_end_matches(" PCIe")))
    };
    (link("current"), link("max"))
}

/// Time during which at least one task waited for I/O, across the whole system.
pub fn io_stall() -> Option<f64> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    pressure(&fs::read_to_string("/proc/pressure/io").ok()?)
}

fn pressure(text: &str) -> Option<f64> {
    let some = text.lines().find_map(|s| s.strip_prefix("some "))?;
    some.split_whitespace().find_map(|s| s.strip_prefix("avg60="))?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressure_uses_some_and_the_one_minute_average() {
        assert_eq!(pressure("full avg60=1.0\nsome avg10=0 avg60=2.51 total=20"), Some(2.51));
        assert_eq!(pressure("full avg60=1.0"), None);
    }

    #[test]
    fn details_do_not_imply_smart_passed() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("nvme1");
        fs::create_dir_all(dir.join("hwmon2")).unwrap();
        fs::write(dir.join("hwmon2/temp1_input"), "42850\n").unwrap();
        fs::write(dir.join("model"), "Example   \n").unwrap();
        fs::write(dir.join("firmware_rev"), "F123\n").unwrap();
        let mut r = Reading { device: "/dev/nvme1".into(), ..Reading::default() };
        assert_eq!(nvme(&mut r, root.path()), (None, None));
        assert_eq!(r.temperature_c, Some(43));
        assert_eq!(r.model.as_deref(), Some("Example"));
        assert_eq!(r.firmware.as_deref(), Some("F123"));
        assert_eq!(r.passed, None);
    }
}
