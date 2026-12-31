//! Read-only drive diagnostics. Only the health tab and the health command collect readings.
mod assessment;
mod history;
mod probe;
mod smart;
#[cfg(target_os = "linux")]
mod storage;
mod system;

use std::path::Path;

use serde::Serialize;

use crate::model::now;
pub use history::Sample;

#[derive(Debug, Serialize)]
pub struct Filesystem {
    pub mount: String,
    pub total_bytes: u64,
    pub used_bytes: u64,
    pub available_bytes: u64,
}

#[derive(Debug, Default, Serialize)]
pub struct Attribute {
    pub id: Option<u64>,
    pub name: String,
    pub value: Option<u64>,
    pub worst: Option<u64>,
    pub threshold: Option<u64>,
    pub raw: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Reading {
    pub device: String,
    pub model: Option<String>,
    pub protocol: Option<String>,
    pub firmware: Option<String>,
    pub interface: Option<String>,
    pub features: Vec<String>,
    pub read_bytes: Option<u64>,
    pub written_bytes: Option<u64>,
    pub attributes: Vec<Attribute>,
    pub capacity_bytes: Option<u64>,
    pub filesystems: Vec<Filesystem>,
    #[serde(skip)]
    pub serial: Option<String>,
    pub passed: Option<bool>,
    pub prefail_warning: bool,
    pub temperature_c: Option<i64>,
    pub temperature_alarm: Option<bool>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub endurance_used_percent: Option<u64>,
    pub spare_percent: Option<u64>,
    pub spare_threshold_percent: Option<u64>,
    pub critical_warning: Option<u64>,
    pub media_errors: Option<u64>,
    pub pending_sectors: Option<u64>,
    pub reallocated_sectors: Option<u64>,
    pub offline_uncorrectable: Option<u64>,
    pub problem: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Unavailable,
    Passed,
    Attention,
    Critical,
}

#[derive(Debug, Default, Serialize)]
pub struct Drive {
    #[serde(flatten)]
    pub reading: Reading,
    pub status: Status,
    pub advice: Vec<String>,
    pub previous: Option<Sample>,
    pub history: Vec<Sample>,
    pub history_problem: Option<String>,
    pub pcie_link: Option<String>,
    pub pcie_max: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub checked_at: i64,
    pub devices: Vec<Drive>,
    pub problem: Option<String>,
    pub io_stall_percent_60s: Option<f64>,
}

pub fn check(home: &Path, elevated: bool, temporary: Option<&Path>) -> Report {
    let (readings, problem) = match probe::collect(elevated, temporary) {
        Ok(items) => (items, None),
        Err(message) => (vec![], Some(message)),
    };
    let checked_at = now();
    #[cfg(target_os = "linux")]
    let mounts = storage::mounts();
    let devices = readings
        .into_iter()
        .map(|mut reading| {
            #[cfg(target_os = "linux")]
            storage::details(&mut reading, Path::new("/sys"), &mounts);
            let (pcie_link, pcie_max) = system::details(&mut reading);
            let mut drive = Drive { reading, pcie_link, pcie_max, ..Drive::default() };
            if let Err(e) = drive.record(home, checked_at) {
                drive.history_problem = Some(format!("Could not update drive history ({e})."));
            }
            drive.assess();
            drive
        })
        .collect();
    Report { checked_at, devices, problem, io_stall_percent_60s: system::io_stall() }
}
