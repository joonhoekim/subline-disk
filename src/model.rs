//! What the finders hand to the screen.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Build,
    Cache,
    Installed,
    System,
    Stray,
    Extra,
    /// Marked by hand in the disk view.
    Picked,
}

impl Kind {
    pub const ALL: [Kind; 7] =
        [Kind::Picked, Kind::Build, Kind::Cache, Kind::Installed, Kind::System, Kind::Stray, Kind::Extra];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Build => "Build outputs",
            Kind::Cache => "Caches",
            Kind::Installed => "Versions and models",
            Kind::System => "System",
            Kind::Stray => "Strays",
            Kind::Extra => "Configured",
            Kind::Picked => "Picked by hand",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Delete,
    /// A program that frees the space itself.
    Run {
        command: Vec<String>,
        root: bool,
    },
}

/// One thing that could go.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Item {
    pub path: PathBuf,
    pub kind: Kind,
    /// Deleting loses nothing that is missed: it can be made again, or it is an old log.
    pub safe: bool,
    pub note: String,
    /// How it comes back.
    pub restore: String,
    pub action: Action,
    /// Device and inode when it was found: another thing at the same path is not deleted.
    pub id: Option<(u64, u64)>,
    /// Only root can delete it.
    pub root: bool,
    /// Some process has a file or its working directory in there.
    pub in_use: bool,
    /// What a person should know first, such as commits that are nowhere else.
    pub warnings: Vec<String>,
    /// Bytes on disk; `None` until measured.
    pub size: Option<u64>,
    pub files: u64,
    pub changed: i64,
    /// Bytes that the program of `Action::Run` leaves in place.
    pub floor: u64,
    /// The largest things inside.
    pub top: Vec<(String, u64)>,
    /// Size at the last scan of an earlier day.
    pub before: Option<u64>,
}

impl Item {
    pub fn new(path: PathBuf, kind: Kind, safe: bool, note: impl Into<String>, restore: impl Into<String>) -> Self {
        Self {
            path,
            kind,
            safe,
            note: note.into(),
            restore: restore.into(),
            action: Action::Delete,
            id: None,
            root: false,
            in_use: false,
            warnings: vec![],
            size: None,
            files: 0,
            changed: 0,
            floor: 0,
            top: vec![],
            before: None,
        }
    }

    pub fn grown(&self) -> Option<i64> {
        Some(self.size? as i64 - self.before? as i64)
    }

    pub fn deletes(&self) -> bool {
        self.action == Action::Delete
    }
}

/// `~/x` for paths in home.
pub fn short(home: &Path, path: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

pub fn human(bytes: u64) -> String {
    let mut n = bytes as f64;
    for unit in ["B", "K", "M", "G"] {
        // 999.7 would print as 1000.
        if n < 999.5 {
            return if unit == "B" || n >= 99.95 { format!("{n:.0}{unit}") } else { format!("{n:.1}{unit}") };
        }
        n /= 1024.0;
    }
    format!("{n:.1}T")
}

pub fn now() -> i64 {
    std::time::SystemTime::UNIX_EPOCH.elapsed().map(|d| d.as_secs() as i64).unwrap_or(0)
}

pub fn days_since(time: i64) -> i64 {
    (now() - time).max(0) / 86400
}

pub fn age(time: i64) -> String {
    match days_since(time) {
        0 => "today".into(),
        d @ 1..60 => format!("{d}d"),
        d @ 60..730 => format!("{}mo", d / 30),
        d => format!("{}y", d / 365),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_stay_four_digits_wide() {
        for (n, s) in
            [(0, "0B"), (1023, "1.0K"), (1536, "1.5K"), (150 << 20, "150M"), (1023 << 20, "1.0G"), (2 << 40, "2.0T")]
        {
            assert_eq!(human(n), s);
        }
    }
}
