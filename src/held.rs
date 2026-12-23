//! Paths that running processes hold, and mount points.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct Held {
    /// Open files, working directories and programs.
    paths: HashSet<PathBuf>,
    /// Roots of containers: all inside is in use.
    roots: HashSet<PathBuf>,
}

impl Held {
    /// What this user can see; root sees all processes.
    pub fn now() -> Self {
        if cfg!(target_os = "linux") { Self::from_proc() } else { Self::from_lsof() }
    }

    fn from_proc() -> Self {
        let mut held = Self::default();
        let own = std::process::id().to_string();
        for p in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let name = p.file_name();
            if !name.as_encoded_bytes()[0].is_ascii_digit() {
                continue;
            }
            let link = |what: &str| std::fs::read_link(p.path().join(what)).ok().filter(|t| real(t));
            held.roots.extend(link("root"));
            held.paths.extend(link("exe"));
            // The scan opens folders itself; that must not count. Its own program does.
            if name.to_string_lossy() == own {
                continue;
            }
            held.paths.extend(link("cwd"));
            let fds = std::fs::read_dir(p.path().join("fd")).into_iter().flatten().flatten();
            held.paths.extend(fds.filter_map(|f| std::fs::read_link(f.path()).ok()).filter(|t| real(t)));
        }
        held
    }

    fn from_lsof() -> Self {
        let own = std::process::id().to_string();
        let out = Command::new("lsof").args(["-n", "-P", "-w", "-Fpn"]).stderr(Stdio::null()).output();
        let mut held = Self::default();
        let mut skip = false;
        for line in String::from_utf8_lossy(&out.map(|o| o.stdout).unwrap_or_default()).lines() {
            if let Some(pid) = line.strip_prefix('p') {
                skip = pid == own;
            } else if let Some(path) = line.strip_prefix('n').map(PathBuf::from)
                && !skip
                && real(&path)
            {
                held.paths.insert(path);
            }
        }
        held.paths.extend(std::env::current_exe());
        held
    }

    pub fn join(&mut self, other: Self) {
        self.paths.extend(other.paths);
        self.roots.extend(other.roots);
    }

    /// The paths as text, which is all that the reply of the root helper can hold.
    pub fn lossy(self) -> Self {
        let text = |v: HashSet<PathBuf>| v.iter().map(|p| p.to_string_lossy().into_owned().into()).collect();
        Self { paths: text(self.paths), roots: text(self.roots) }
    }

    #[cfg(test)]
    pub fn of(path: &Path) -> Self {
        Self { paths: [path.into()].into(), ..Self::default() }
    }

    pub fn touches(&self, path: &Path) -> bool {
        let text = path.to_string_lossy();
        self.touch(path) || (*text != *path.as_os_str() && self.touch(Path::new(&*text)))
    }

    fn touch(&self, path: &Path) -> bool {
        self.paths.iter().any(|h| h.starts_with(path))
            || self.roots.iter().any(|r| r.starts_with(path) || path.starts_with(r))
    }
}

/// A path on disk, not a socket, a device or `/` itself.
fn real(path: &Path) -> bool {
    path.is_absolute() && path != Path::new("/") && !path.starts_with("/dev") && !path.starts_with("/proc")
}

/// Mount points of this machine.
pub fn mounts() -> std::io::Result<Vec<PathBuf>> {
    if cfg!(target_os = "linux") {
        let text = std::fs::read_to_string("/proc/self/mountinfo")?;
        return Ok(text.lines().filter_map(|l| l.split(' ').nth(4)).map(unescape).collect());
    }
    let out = Command::new("mount").output()?;
    if !out.status.success() {
        return Err(std::io::Error::other("mount failed"));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(text.lines().filter_map(|l| Some(l.split_once(" on ")?.1.rsplit_once(" (")?.0.into())).collect())
}

/// The kernel writes blanks, tabs, newlines and backslashes as octal.
fn unescape(s: &str) -> PathBuf {
    let s = s.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\");
    PathBuf::from(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_above_a_held_path_and_all_in_a_container_are_in_use() {
        let held = Held { paths: ["/a/b/c".into()].into(), roots: ["/m/box".into()].into() };
        assert!(held.touches(Path::new("/a/b")));
        assert!(!held.touches(Path::new("/a/bc")));
        assert!(held.touches(Path::new("/m/box/swapfile")));
    }

    #[test]
    fn sees_the_working_directory_of_another_process() {
        let t = tempfile::tempdir().unwrap();
        let mut child = Command::new("sleep").arg("30").current_dir(t.path()).spawn().unwrap();
        let touched = Held::now().touches(&t.path().canonicalize().unwrap());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(touched);
        assert!(mounts().unwrap().contains(&"/".into()));
    }
}
