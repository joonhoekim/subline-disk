//! An explicit, file-backed benchmark. Opening the tab never starts a test.
mod device;
mod engine;
mod history;
mod session;

pub use history::{load, save};
pub use session::{Plan, Running};

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Profile {
    Quick,
    Standard,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub profile: Profile,
    pub size_mib: u64,
    pub passes: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { profile: Profile::Quick, size_mib: 64, passes: 1 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub random: bool,
    pub depth: u32,
    pub write: bool,
}

impl Job {
    pub fn label(self) -> String {
        let kind = if self.random { "RND 4K" } else { "SEQ 1M" };
        format!("{kind} Q{}", self.depth)
    }
}

impl Settings {
    fn valid(self) -> bool {
        match self.profile {
            Profile::Quick => (self.size_mib, self.passes) == (64, 1),
            Profile::Standard => (self.size_mib, self.passes) == (1024, 3),
            Profile::Custom => matches!(self.size_mib, 64 | 256 | 1024 | 4096) && (1..=5).contains(&self.passes),
        }
    }

    pub fn jobs(self) -> Vec<Job> {
        let mut jobs = vec![];
        for (random, depth) in [(false, 1), (false, 8), (true, 1), (true, 32)] {
            if self.profile != Profile::Quick || depth == 1 {
                for write in [true, false] {
                    jobs.push(Job { random, depth, write });
                }
            }
        }
        jobs
    }

    pub fn io_bytes(self, job: Job) -> u64 {
        let mib = if job.random { self.size_mib.min(16) } else { self.size_mib };
        mib << 20
    }

    pub fn write_bytes(self) -> u64 {
        self.jobs().into_iter().filter(|j| j.write).map(|j| self.io_bytes(j)).sum::<u64>() * u64::from(self.passes)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Measurement {
    pub job: Job,
    pub bytes_per_sec: f64,
    pub iops: f64,
    pub latency_us: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub target: PathBuf,
    pub checked_at: i64,
    pub settings: Settings,
    pub fio_version: String,
    pub results: Vec<Measurement>,
    pub peak_temperature_c: Option<i64>,
    pub device: Option<String>,
}

#[test]
fn write_estimate_matches_scheduled_payloads() {
    let quick = Settings::default();
    assert_eq!(quick.write_bytes(), 80 << 20);
    assert_eq!(quick.jobs().len(), 4);
    assert!(quick.jobs().iter().all(|j| j.depth == 1));
    let standard = Settings { profile: Profile::Standard, size_mib: 1024, passes: 3 };
    assert_eq!(standard.write_bytes(), 6240 << 20);
    assert_eq!(standard.jobs().len(), 8);
    let largest = Settings { profile: Profile::Custom, size_mib: 4096, passes: 5 };
    assert_eq!(largest.write_bytes(), 41120 << 20);
}
