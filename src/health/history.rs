use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::{Drive, Reading};

const LIMIT: usize = 90;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Sample {
    pub time: i64,
    pub temperature_c: Option<i64>,
    pub read_bytes: Option<u64>,
    pub written_bytes: Option<u64>,
    pub media_errors: Option<u64>,
    pub pending_sectors: Option<u64>,
    pub reallocated_sectors: Option<u64>,
    pub offline_uncorrectable: Option<u64>,
    pub endurance_used_percent: Option<u64>,
}

impl Sample {
    fn from_reading(time: i64, r: &Reading) -> Option<Self> {
        if r.problem.is_some() || (r.passed.is_none() && r.critical_warning.is_none()) {
            return None;
        }
        if r.temperature_c.is_none()
            && [
                r.read_bytes,
                r.written_bytes,
                r.media_errors,
                r.pending_sectors,
                r.reallocated_sectors,
                r.offline_uncorrectable,
                r.endurance_used_percent,
            ]
            .iter()
            .all(Option::is_none)
        {
            return None;
        }
        Some(Self {
            time,
            temperature_c: r.temperature_c,
            read_bytes: r.read_bytes,
            written_bytes: r.written_bytes,
            media_errors: r.media_errors,
            pending_sectors: r.pending_sectors,
            reallocated_sectors: r.reallocated_sectors,
            offline_uncorrectable: r.offline_uncorrectable,
            endurance_used_percent: r.endurance_used_percent,
        })
    }
}

// Keep the original key so a drive retains its history if its device path changes.
fn identity(r: &Reading) -> Option<u64> {
    let model = r.model.as_deref()?.trim();
    let serial = r.serial.as_deref()?.trim();
    for text in [model, serial] {
        if text.trim_matches(['0', ' ', '-']).is_empty()
            || matches!(text.to_ascii_lowercase().as_str(), "unknown" | "n/a" | "none" | "not available")
        {
            return None;
        }
    }
    let mut key = DefaultHasher::new();
    (model, serial).hash(&mut key);
    Some(key.finish())
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Stored {
    History(Vec<Sample>),
    Legacy(Sample),
}

fn load(path: &Path) -> io::Result<Vec<Sample>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e),
    };
    Ok(match serde_json::from_slice(&bytes)? {
        Stored::History(samples) => samples,
        Stored::Legacy(sample) => vec![sample],
    })
}

impl Drive {
    pub(super) fn record(&mut self, home: &Path, time: i64) -> io::Result<()> {
        self.previous = None;
        self.history.clear();
        let Some(id) = identity(&self.reading) else { return Ok(()) };
        let Some(current) = Sample::from_reading(time, &self.reading) else { return Ok(()) };
        self.history.push(current);
        let dir = home.join(".local/state/subline-disk/health");
        fs::create_dir_all(&dir)?;
        // Serialize CLI and UI updates across the rename without a persistent lock file.
        let lock = File::open(&dir)?;
        lock.lock()?;
        let path = dir.join(format!("{id:016x}.json"));
        let mut samples = load(&path)?;
        if samples.last().is_some_and(|s| s.time > time) {
            return Ok(());
        }
        self.previous = samples.last().cloned();
        samples.append(&mut self.history);
        samples.drain(..samples.len().saturating_sub(LIMIT));
        self.history = samples;

        let file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&file, &self.history)?;
        file.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive() -> Drive {
        Drive {
            reading: Reading {
                model: Some("Example".into()),
                serial: Some("private-id".into()),
                passed: Some(true),
                temperature_c: Some(40),
                ..Reading::default()
            },
            ..Drive::default()
        }
    }

    #[test]
    fn newest_ninety_in_time_order_even_after_clock_rollback() {
        let home = tempfile::tempdir().unwrap();
        for time in 1..=91 {
            drive().record(home.path(), time).unwrap();
        }
        let mut early = drive();
        early.record(home.path(), 80).unwrap();
        assert!(early.previous.is_none());
        let mut last = drive();
        last.record(home.path(), 92).unwrap();
        assert_eq!(last.previous.unwrap().time, 91);
        assert!(last.history.iter().map(|s| s.time).eq(3..=92));
    }

    #[test]
    fn no_file_for_missing_identity_or_measurements() {
        let home = tempfile::tempdir().unwrap();
        for serial in [None, Some(""), Some(" 000 "), Some("Unknown"), Some("N/A")] {
            let mut d = drive();
            d.reading.serial = serial.map(str::to_owned);
            d.record(home.path(), 1).unwrap();
            assert!(d.history.is_empty());
        }
        let mut missing = drive();
        missing.reading.model = None;
        missing.record(home.path(), 2).unwrap();
        let mut empty = drive();
        empty.reading.temperature_c = None;
        empty.record(home.path(), 3).unwrap();
        assert!(!home.path().join(".local").exists());
    }

    #[test]
    fn simultaneous_checks_in_the_same_second_are_retained() {
        let home = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| drive().record(home.path(), 42).unwrap());
            }
        });
        let mut last = drive();
        last.record(home.path(), 43).unwrap();
        assert_eq!(last.history.len(), 9);
        assert_eq!(last.previous.unwrap().time, 42);
    }
}
