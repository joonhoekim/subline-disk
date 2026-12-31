//! Attribute temperature only when the target filesystem resolves to a single controller.
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub struct Device {
    pub id: String,
    sensor: Option<PathBuf>,
}

impl Device {
    pub fn at(target: &Path) -> std::io::Result<Self> {
        let dev = fs::metadata(target)?.dev();
        #[cfg(target_os = "linux")]
        if let Some(disk) = linux_device(dev) {
            return Ok(disk);
        }
        Ok(Self { id: format!("{}:{dev}", std::env::consts::OS), sensor: None })
    }

    pub fn temperature(&self) -> Option<i64> {
        let milli = fs::read_to_string(self.sensor.as_ref()?).ok()?.trim().parse::<i64>().ok()?;
        Some((milli as f64 / 1000.).round() as i64)
    }
}

#[cfg(target_os = "linux")]
fn linux_device(dev: u64) -> Option<Device> {
    use rustix::fs::{major, minor};
    let path = fs::canonicalize(format!("/sys/dev/block/{}:{}", major(dev), minor(dev))).ok()?;
    let disk = if path.join("partition").exists() { path.parent()? } else { &path };
    let controller = fs::canonicalize(disk.join("device")).ok()?;
    let sensor = fs::read_dir(&controller)
        .ok()?
        .flatten()
        .filter(|f| f.file_name().as_encoded_bytes().starts_with(b"hwmon"))
        .map(|f| f.path().join("temp1_input"))
        .find(|p| p.is_file());
    // Do not persist a drive's world-wide identifier in the report.
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut key = DefaultHasher::new();
    let id = fs::read_to_string(disk.join("wwid")).or_else(|_| fs::read_to_string(disk.join("diskseq"))).ok()?;
    id.hash(&mut key);
    Some(Device { id: format!("linux:{dev}:{:016x}", key.finish()), sensor })
}
