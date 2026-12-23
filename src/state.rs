//! What earlier runs left in ~/.local/state/subline-disk: deletions, and sizes by day to tell what grew.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::now;

const DAYS: usize = 90;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Day {
    /// Days since 1970.
    pub day: i64,
    /// Bytes used on the filesystem of home.
    pub used: u64,
    pub sizes: BTreeMap<PathBuf, u64>,
}

#[derive(Debug, Clone)]
pub struct Removed {
    pub time: i64,
    pub size: u64,
    pub path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct State {
    dir: PathBuf,
    /// Oldest first, one for each day with a scan.
    pub days: Vec<Day>,
}

impl State {
    pub fn load(home: &Path) -> Self {
        let dir = home.join(".local/state/subline-disk");
        let days = fs::read(dir.join("sizes.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
        Self { dir, days: days.unwrap_or_default() }
    }

    /// The last scan of an earlier day.
    pub fn earlier(&self) -> Option<&Day> {
        self.days.iter().rev().find(|d| d.day < now() / 86400)
    }

    pub fn save_day(&mut self, used: u64, sizes: BTreeMap<PathBuf, u64>) {
        let day = now() / 86400;
        self.days.retain(|d| d.day != day);
        self.days.push(Day { day, used, sizes });
        let extra = self.days.len().saturating_sub(DAYS);
        self.days.drain(..extra);
        let _ = fs::create_dir_all(&self.dir);
        // A half-written file would lose all days.
        let (new, file) = (self.dir.join("sizes.json.new"), self.dir.join("sizes.json"));
        if let Ok(text) = serde_json::to_vec(&self.days)
            && fs::write(&new, text).is_ok()
        {
            let _ = fs::rename(new, file);
        }
    }

    pub fn record(&self, path: &Path, size: u64) {
        let _ = fs::create_dir_all(&self.dir);
        let file = fs::OpenOptions::new().create(true).append(true).open(self.dir.join("removed.tsv"));
        if let Ok(mut f) = file {
            let _ = writeln!(f, "{}\t{size}\t{}", now(), path.display());
        }
    }

    /// Newest first.
    pub fn removed(&self) -> Vec<Removed> {
        let text = fs::read_to_string(self.dir.join("removed.tsv")).unwrap_or_default();
        let parse = |l: &str| {
            let mut f = l.splitn(3, '\t');
            Some(Removed { time: f.next()?.parse().ok()?, size: f.next()?.parse().ok()?, path: f.next()?.into() })
        };
        text.lines().rev().filter_map(parse).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_day_is_kept_once_and_compared_with_an_earlier_one() {
        let t = tempfile::tempdir().unwrap();
        let mut s = State::load(t.path());
        s.days.push(Day { day: 1, used: 5, sizes: [("/a".into(), 5)].into() });
        s.save_day(7, [("/a".into(), 7)].into());
        s.save_day(8, [("/a".into(), 8)].into());
        s.record(Path::new("/a\tb"), 3);
        let s = State::load(t.path());
        assert_eq!(s.days.iter().map(|d| d.used).collect::<Vec<_>>(), [5, 8]);
        assert_eq!(s.earlier().unwrap().sizes[Path::new("/a")], 5);
        assert_eq!(s.removed()[0].path, PathBuf::from("/a\tb"));
    }
}
