//! Keep only complete measurements, newest first.
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::Run;

fn file(home: &Path) -> PathBuf {
    home.join(".local/state/subline-disk/benchmarks.json")
}

pub fn load(home: &Path) -> Result<Vec<Run>> {
    let bytes = match fs::read(file(home)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        other => other?,
    };
    let runs: Vec<Run> = serde_json::from_slice(&bytes).context("Cannot read benchmark history")?;
    anyhow::ensure!(runs.iter().all(|r| r.settings.valid()), "Invalid settings in benchmark history");
    Ok(runs)
}

pub fn save(home: &Path, run: &Run) -> Result<()> {
    let dest = file(home);
    let dir = dest.parent().unwrap();
    fs::create_dir_all(dir)?;
    let lock = fs::File::open(dir)?;
    lock.lock()?;
    let mut runs = load(home)?;
    runs.insert(0, run.clone());
    runs.truncate(50);
    let next = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&next, &runs)?;
    next.persist(dest)?;
    Ok(())
}

impl Run {
    pub fn comparable(&self, other: &Self) -> bool {
        self.target == other.target
            && self.settings == other.settings
            && self.device.is_some()
            && self.device == other.device
            && self.fio_version == other.fio_version
    }

    pub fn advice(&self, previous: &Self) -> Vec<String> {
        if !self.comparable(previous) {
            return vec![];
        }
        let mut notes = vec![];
        let mut slower = false;
        for current in &self.results {
            let Some(old) = previous.results.iter().find(|m| m.job == current.job) else { continue };
            if old.bytes_per_sec <= 0.0 {
                continue;
            }
            let change = (current.bytes_per_sec / old.bytes_per_sec - 1.) * 100.;
            if current.bytes_per_sec <= old.bytes_per_sec * 0.8 {
                let op = if current.job.write { "write" } else { "read" };
                notes.push(format!("{} {op} throughput fell by {:.0}%.", current.job.label(), -change));
                slower = true;
            }
        }
        if let (Some(before), Some(peak)) = (previous.peak_temperature_c, self.peak_temperature_c)
            && peak.saturating_sub(before) >= 5
            && slower
        {
            notes.push(format!(
                "Peak temperature rose from {before}°C to {peak}°C. Let the drive cool and repeat the test when idle."
            ));
            return notes;
        }
        if slower {
            notes.push("Check background I/O and repeat the test when idle before drawing conclusions.".into());
        }
        notes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::benchmark::{Measurement, Settings};

    fn sample() -> Run {
        let settings = Settings::default();
        let results = settings
            .jobs()
            .into_iter()
            .map(|job| Measurement { job, bytes_per_sec: 100., iops: 10., latency_us: 1. })
            .collect();
        Run {
            target: "/data".into(),
            checked_at: 0,
            settings,
            results,
            peak_temperature_c: Some(40),
            device: Some("disk1".into()),
            fio_version: "fio-3.42".into(),
        }
    }

    #[test]
    fn only_compare_matching_runs_and_report_observed_changes() {
        let old = sample();
        let mut run = old.clone();
        run.results[0].bytes_per_sec = 80.;
        run.peak_temperature_c = Some(46);
        let notes = run.advice(&old).join(" ");
        assert!(notes.contains("write throughput fell by 20%") && notes.contains("40°C to 46°C"), "{notes}");
        run.results[0].bytes_per_sec = 81.;
        assert!(run.advice(&old).is_empty());
        run.results[0].bytes_per_sec = 50.;
        for change in 0..5 {
            let mut other = old.clone();
            match change {
                0 => other.target = "/other".into(),
                1 => other.settings.passes = 2,
                2 => other.fio_version = "fio-3.41".into(),
                3 => other.device = None,
                _ => other.device = Some("disk2".into()),
            }
            assert!(!run.comparable(&other));
            assert!(run.advice(&other).is_empty());
        }
    }

    #[test]
    fn saves_newest_first_and_never_replaces_unreadable_history() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path();
        let mut run = sample();
        for i in 0..51 {
            run.checked_at = i;
            save(path, &run).unwrap();
        }
        let records = load(path).unwrap();
        assert_eq!(records.len(), 50);
        assert_eq!(records[0].checked_at, 50);
        assert_eq!(records[49].checked_at, 1);
        fs::write(file(path), "invalid").unwrap();
        assert!(save(path, &run).is_err());
        assert_eq!(fs::read_to_string(file(path)).unwrap(), "invalid");
    }
}
