//! What to look at. The defaults suit any machine; the file adds what one person or machine needs.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::glob;
use crate::rules::Build;

/// Folders a desktop creates in home, plus usual homes of source code.
const HOME_KEEP: &[&str] = &[
    "Applications",
    "Desktop",
    "Documents",
    "Downloads",
    "Library",
    "Movies",
    "Music",
    "Pictures",
    "Projects",
    "Public",
    "Templates",
    "Videos",
    "bin",
    "code",
    "dev",
    "git",
    "go",
    "projects",
    "repos",
    "snap",
    "src",
    "workspace",
];

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
struct File {
    system: Option<bool>,
    projects: Vec<String>,
    stray_in: Vec<String>,
    keep: Vec<String>,
    path: Vec<ExtraFile>,
    build: Vec<Build>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExtraFile {
    path: String,
    #[serde(default)]
    note: String,
    #[serde(default)]
    safe: bool,
    #[serde(default)]
    keep_newest: usize,
}

/// A path that is offered when it exists.
#[derive(Debug, Clone)]
pub struct Extra {
    pub pattern: PathBuf,
    pub note: String,
    pub safe: bool,
    /// Matches that stay, the last changed first.
    pub keep_newest: usize,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub home: PathBuf,
    /// Offers what package managers and services keep.
    pub system: bool,
    /// Searched for build outputs. Home is always one, without its hidden folders.
    pub projects: Vec<PathBuf>,
    /// Folders whose direct children do not belong there.
    pub stray_in: Vec<PathBuf>,
    /// Never offered, nor anything inside or around them.
    pub keep: Vec<PathBuf>,
    /// Not strays, though what is inside may be offered.
    pub usual: Vec<PathBuf>,
    pub extra: Vec<Extra>,
    /// Rules for build outputs, besides those that come along.
    pub builds: Vec<Build>,
}

impl Config {
    pub fn load(home: &Path, file: &Path) -> Result<Self> {
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).with_context(|| file.display().to_string()),
        };
        Self::parse(home, &text).with_context(|| file.display().to_string())
    }

    pub fn parse(home: &Path, text: &str) -> Result<Self> {
        let file: File = toml::from_str(text)?;
        file.build.iter().try_for_each(Build::check)?;
        let all = |v: &[String]| v.iter().map(|s| expand(home, s)).collect::<Vec<_>>();
        let mut projects = vec![home.to_path_buf()];
        projects.extend(all(&file.projects));
        let mut usual: Vec<_> = HOME_KEEP.iter().map(|n| home.join(n)).collect();
        // Desktop folders have translated names in some locales.
        if let Ok(dirs) = std::fs::read_to_string(home.join(".config/user-dirs.dirs")) {
            let names = dirs.lines().filter_map(|l| l.split_once("=\"$HOME/")?.1.strip_suffix('"'));
            usual.extend(names.map(|n| home.join(n)));
        }
        Ok(Self {
            system: file.system.unwrap_or(true),
            home: home.to_path_buf(),
            stray_in: all(&file.stray_in),
            keep: all(&file.keep),
            extra: file
                .path
                .into_iter()
                .map(|e| Extra {
                    pattern: expand(home, &e.path),
                    note: e.note,
                    safe: e.safe,
                    keep_newest: e.keep_newest,
                })
                .collect(),
            builds: file.build,
            projects,
            usual,
        })
    }

    pub fn allowed(&self) -> crate::remove::Allowed {
        crate::remove::Allowed { home: self.home.clone(), roots: self.projects.clone(), keep: self.keep.clone() }
    }

    /// True for what must stay, and for a folder that holds such a thing.
    pub fn keeps(&self, path: &Path) -> bool {
        self.keep.iter().any(|k| glob::covers(k, path) || glob::reaches_into(k, path))
    }
}

/// `~`, `~/x` and `x` are in home; `/x` stays.
pub fn expand(home: &Path, s: &str) -> PathBuf {
    match s.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None if s == "~" => home.into(),
        None => home.join(s),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_expand_under_home() {
        let c = Config::parse(
            Path::new("/h"),
            "stray_in = ['~', '~/work']\nkeep = ['temp']\n[[path]]\npath = '/var/x*'\nsafe = true\n",
        )
        .unwrap();
        assert_eq!(c.stray_in, [PathBuf::from("/h"), "/h/work".into()]);
        assert!(c.keeps(Path::new("/h/temp/a")) && !c.keeps(Path::new("/h/temporary")));
        assert_eq!(c.extra[0].pattern, PathBuf::from("/var/x*"));
        assert!(c.extra[0].safe);
    }

    #[test]
    fn an_unknown_key_is_an_error() {
        assert!(Config::parse(Path::new("/h"), "kep = ['temp']").is_err());
    }

    #[test]
    fn a_build_rule_without_a_proof_is_an_error() {
        let rule = |text: &str| Config::parse(Path::new("/h"), &format!("[[build]]\n{text}"));
        assert!(rule("dirs = ['dist']\nbeside = ['my.toml']").is_ok());
        assert!(rule("dirs = ['scratch-*']\nby_name = true").is_ok());
        for bad in [
            "dirs = ['dist']",
            "beside = ['my.toml']",
            "dirs = ['*']\nby_name = true",
            "dirs = ['*']\nbeside = ['my.toml']",
            "dirs = ['../dist']\nby_name = true",
        ] {
            assert!(rule(bad).is_err(), "{bad}");
        }
    }
}
