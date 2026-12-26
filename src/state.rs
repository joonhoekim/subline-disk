//! What earlier runs left in ~/.local/state/subline-disk: deletions, and sizes by day to tell what grew.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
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

#[derive(Debug, Clone, Serialize)]
pub struct Removed {
    pub time: i64,
    pub size: u64,
    pub path: PathBuf,
}

/// The pane with details of one tab.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Pane {
    /// In columns; none when nobody dragged it.
    pub width: Option<u16>,
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Panes {
    pub clean: Pane,
    pub disk: Pane,
}

#[derive(Debug, Clone)]
pub struct State {
    dir: PathBuf,
    /// Oldest first, one for each day with a scan.
    pub days: Vec<Day>,
    pub panes: Panes,
}

/// What cannot be read counts as nothing.
fn read<T: Default + DeserializeOwned>(file: &Path) -> T {
    fs::read(file).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

impl State {
    pub fn load(home: &Path) -> Self {
        let dir = home.join(".local/state/subline-disk");
        let days = read(&dir.join("sizes.json"));
        let panes = read(&dir.join("panes.json"));
        Self { dir, days, panes }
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
        self.write("sizes.json", &self.days);
    }

    pub fn save_panes(&self) {
        self.write("panes.json", &self.panes);
    }

    fn write(&self, name: &str, what: &impl Serialize) {
        let _ = fs::create_dir_all(&self.dir);
        // A half-written file would lose everything in it.
        let new = self.dir.join(format!("{name}.new"));
        if let Ok(text) = serde_json::to_vec(what)
            && fs::write(&new, text).is_ok()
        {
            let _ = fs::rename(new, self.dir.join(name));
        }
    }

    pub fn record(&self, path: &Path, size: u64) -> std::io::Result<()> {
        let _ = fs::create_dir_all(&self.dir);
        let mut file = fs::OpenOptions::new().create(true).append(true).open(self.dir.join("removed.tsv"))?;
        writeln!(file, "{}\t{size}\t{}", now(), path.display())
    }

    /// Newest first.
    pub fn removed(&self) -> std::io::Result<Vec<Removed>> {
        let text = match fs::read_to_string(self.dir.join("removed.tsv")) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e),
        };
        let parse = |l: &str| {
            let mut f = l.splitn(3, '\t');
            Some(Removed { time: f.next()?.parse().ok()?, size: f.next()?.parse().ok()?, path: f.next()?.into() })
        };
        Ok(text.lines().rev().filter_map(parse).collect())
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
        s.record(Path::new("/a\tb"), 3).unwrap();
        let s = State::load(t.path());
        assert_eq!(s.days.iter().map(|d| d.used).collect::<Vec<_>>(), [5, 8]);
        assert_eq!(s.earlier().unwrap().sizes[Path::new("/a")], 5);
        assert_eq!(s.removed().unwrap()[0].path, PathBuf::from("/a\tb"));
    }
}
