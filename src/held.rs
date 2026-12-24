//! Paths that running processes hold, and mount points.

use std::collections::HashSet;
use std::os::unix::ffi::OsStringExt;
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
        // The one of the system, whatever PATH says. In another locale it writes letters beyond ASCII as `\xed`.
        let lsof = if cfg!(target_os = "macos") { "/usr/sbin/lsof" } else { "lsof" };
        let out = Command::new(lsof)
            .args(["-n", "-P", "-w", "-Fpn"])
            .env("LC_ALL", "en_US.UTF-8")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        // It reports failure also when only some processes could not be read.
        Self::from_fields(&out.map(|o| o.stdout).unwrap_or_default(), &std::process::id().to_string())
    }

    /// Reads what `lsof -Fpn` prints, without the process `own`.
    fn from_fields(out: &[u8], own: &str) -> Self {
        let mut held = Self::default();
        let mut skip = false;
        for line in out.split(|b| *b == b'\n') {
            if let Some(pid) = line.strip_prefix(b"p") {
                skip = pid == own.as_bytes();
            } else if let Some(path) = line.strip_prefix(b"n").map(unescape_hex)
                && !skip
                && real(&path)
            {
                held.paths.insert(path);
            }
        }
        // Some process always holds something. Without an answer nothing can be said to be free.
        if held.paths.is_empty() {
            held.roots.insert("/".into());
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
    let mount = if cfg!(target_os = "macos") { "/sbin/mount" } else { "mount" };
    let out = Command::new(mount).output()?;
    if !out.status.success() {
        return Err(std::io::Error::other("mount failed"));
    }
    Ok(mounted(&String::from_utf8_lossy(&out.stdout)))
}

/// Reads lines such as `/dev/disk3s5 on /Volumes/x (apfs, local)`. Both names may hold ` on ` themselves, so every
/// reading that gives a path counts.
fn mounted(text: &str) -> Vec<PathBuf> {
    let places = text.lines().filter_map(|l| Some(l.rsplit_once(" (")?.0));
    places.flat_map(|l| l.match_indices(" on /").map(|(i, _)| PathBuf::from(&l[i + 4..]))).collect()
}

/// lsof writes what it cannot print as `\x` and two digits.
fn unescape_hex(s: &[u8]) -> PathBuf {
    let (mut out, mut at) = (vec![], 0);
    while at < s.len() {
        let code = s[at..].strip_prefix(b"\\x").and_then(|r| std::str::from_utf8(r.get(..2)?).ok());
        if let Some(byte) = code.and_then(|c| u8::from_str_radix(c, 16).ok()) {
            out.push(byte);
            at += 4;
        } else {
            out.push(s[at]);
            at += 1;
        }
    }
    std::ffi::OsString::from_vec(out).into()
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
    fn reads_lsof_and_mount() {
        let held = Held::from_fields(b"p1\nfcwd\nn/own\np2\nn/a/\\xed\\x95\\x9c\nn/a/\xea\xb8\x80\nn/dev/null\n", "1");
        assert!(held.touches(Path::new("/a/한")) && held.touches(Path::new("/a/글")));
        assert!(!held.touches(Path::new("/own")));
        assert!(Held::from_fields(b"", "1").touches(Path::new("/any")), "no answer");
        let text = "/dev/disk3s5 on /System/Volumes/Data (apfs, local)\n//u@h/a on b on /Volumes/c (d) (smbfs)\n";
        assert_eq!(mounted(text), [PathBuf::from("/System/Volumes/Data"), "/Volumes/c (d)".into()]);
    }

    #[test]
    fn sees_the_working_directory_of_another_process() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("한글 é 🦀");
        std::fs::create_dir(&dir).unwrap();
        let mut child = Command::new("sleep").arg("30").current_dir(&dir).spawn().unwrap();
        let touched = Held::now().touches(&dir.canonicalize().unwrap());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(touched);
        assert!(mounts().unwrap().contains(&"/".into()));
    }
}
