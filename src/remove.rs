//! Deletes one path, after checks that do not depend on how the path was found.

use std::cell::Cell;
use std::ffi::{CStr, CString, OsStr};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Instant;
use std::{fs, io};

use anyhow::{Context, Result, bail};
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, Stat, chmodat, fchmod, fstat, openat, statat, unlinkat};
use rustix::io::Errno;
use rustix::process::geteuid;
use serde::{Deserialize, Serialize};

use crate::glob;
use crate::held::{self, Held};

/// Where deleting is allowed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Allowed {
    pub home: PathBuf,
    /// Project roots of the configuration: what is inside them may go, not they themselves.
    pub roots: Vec<PathBuf>,
    /// Never deleted, nor what is inside or around them.
    pub keep: Vec<PathBuf>,
}

impl Allowed {
    /// The same places without links in their paths.
    fn real(&self) -> Self {
        let home = self.home.canonicalize().unwrap_or_else(|_| self.home.clone());
        let real = |p: &PathBuf| match (p.canonicalize(), p.strip_prefix(&self.home)) {
            (Ok(real), _) => real,
            (_, Ok(rest)) => home.join(rest),
            _ => p.clone(),
        };
        let all = |v: &[PathBuf]| v.iter().map(real).collect();
        Self { roots: all(&self.roots), keep: all(&self.keep), home }
    }
}

/// Folders in home that programs expect to be there.
const OWN: &[&str] = &[".config", ".local/share", ".local/state", ".local/bin"];
const OWN_MAC: &[&str] = &[
    ".Trash",
    "Library/Application Support",
    "Library/Caches",
    "Library/Containers",
    "Library/Developer",
    "Library/Group Containers",
    "Library/Preferences",
];

/// Outside home, what lies this many names deep may go.
const DEEP: &[(&str, usize)] =
    &[("/var", 4), ("/opt", 3), ("/root", 3), ("/srv", 3), ("/tmp", 3), ("/mnt", 4), ("/media", 4)];
/// `/var` and `/tmp` are links into `/private`, and most of `/var` belongs to the system.
const DEEP_MAC: &[(&str, usize)] = &[
    ("/tmp", 3),
    ("/private/tmp", 4),
    ("/var/tmp", 4),
    ("/private/var/tmp", 5),
    ("/var/folders", 7),
    ("/private/var/folders", 8),
    ("/opt", 3),
    ("/Users/Shared", 4),
    ("/Volumes", 4),
];

/// Refuses paths whose loss would break the account or the system.
pub fn check(path: &Path, allowed: &Allowed) -> Result<()> {
    check_on(cfg!(target_os = "macos"), path, allowed)
}

fn check_on(mac: bool, path: &Path, allowed: &Allowed) -> Result<()> {
    let home = &allowed.home;
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        bail!("not an absolute path");
    }
    if path.starts_with("/nix") {
        bail!("the nix store is freed by its garbage collector only");
    }
    if mac && ["/opt/homebrew", "/opt/local"].iter().any(|d| path.starts_with(d)) {
        bail!("installed packages are removed by their package manager only");
    }
    let own: Vec<_> = OWN.iter().chain(if mac { OWN_MAC } else { &[] }).map(|d| home.join(d)).collect();
    if home.starts_with(path) || own.iter().chain(&allowed.roots).any(|d| d.starts_with(path)) {
        bail!("home and project roots themselves stay");
    }
    let keys: &[&str] = if mac { &[".ssh", ".gnupg", "Library/Keychains"] } else { &[".ssh", ".gnupg"] };
    if keys.iter().any(|d| path.starts_with(home.join(d))) {
        bail!("folders with keys stay");
    }
    if mac && ["Library/Mobile Documents", "Library/CloudStorage"].iter().any(|d| path.starts_with(home.join(d))) {
        bail!("it would go from the cloud and from all other devices too");
    }
    if allowed.keep.iter().any(|k| glob::covers(k, path) || glob::reaches_into(k, path)) {
        bail!("the configuration keeps it");
    }
    let deep = if mac { DEEP_MAC } else { DEEP };
    let inside = path.starts_with(home)
        || allowed.roots.iter().any(|r| path.starts_with(r))
        || deep.iter().any(|(top, parts)| path.starts_with(top) && path.components().count() >= *parts);
    if !inside {
        bail!("system paths stay");
    }
    Ok(())
}

/// Device and inode of what is at `path` now.
pub fn id(path: &Path) -> Option<(u64, u64)> {
    fs::symlink_metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

/// Deletes for good. `held` must be fresh: a build may have started since the scan.
/// `freed` gets the bytes as they come back, also when the end is not reached.
pub fn remove(
    path: &Path,
    expected: Option<(u64, u64)>,
    allowed: &Allowed,
    held: &Held,
    freed: &dyn Fn(u64),
    cancel: &AtomicBool,
) -> Result<()> {
    prepare(path, expected, allowed, held)?.remove(freed, cancel)
}

pub struct Target {
    dir: OwnedFd,
    name: CString,
    real: PathBuf,
    expected: (u64, u64),
}

impl Target {
    pub fn remove(self, freed: &dyn Fn(u64), cancel: &AtomicBool) -> Result<()> {
        let removal =
            Removal { dev: self.expected.0, freed, cancel, pending: Cell::new(0), told: Cell::new(Instant::now()) };
        let done = removal.entry(self.dir.as_fd(), &self.name, &self.real, Some(self.expected));
        removal.tell();
        done
    }
}

/// The preview and the actual removal must pass the same checks.
pub fn prepare(path: &Path, expected: Option<(u64, u64)>, allowed: &Allowed, held: &Held) -> Result<Target> {
    check(path, allowed)?;
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { bail!("{}", path.display()) };
    // The kernel names mounts and open files without links, and a link may lead to a place that is refused.
    let parent = parent.canonicalize().with_context(|| parent.display().to_string())?;
    let real = parent.join(name);
    check(&real, &allowed.real())?;
    if let Some(m) = held::mounts()?.iter().find(|m| m.starts_with(&real)) {
        bail!(format!("{} is mounted there", m.display()));
    }
    if held.touches(&real) || held.touches(path) {
        bail!("a running process uses it");
    }
    let Some(expected) = expected else {
        bail!("not looked at yet; try again");
    };
    let dir = open_path(&parent).with_context(|| parent.display().to_string())?;
    let name = CString::new(name.as_bytes())?;
    let found = statat(&dir, &name, AtFlags::SYMLINK_NOFOLLOW).map_err(io::Error::from)?;
    if expected != ids(&found) {
        bail!("changed since the scan; scan again");
    }
    Ok(Target { dir, name, real, expected })
}

#[allow(clippy::unnecessary_cast, reason = "the types differ between systems")]
fn ids(s: &Stat) -> (u64, u64) {
    (s.st_dev as u64, s.st_ino as u64)
}

const DIR: OFlags = OFlags::DIRECTORY.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

/// Opens a folder name by name without following a link, so that nobody can lead it elsewhere on the way.
fn open_path(path: &Path) -> io::Result<OwnedFd> {
    #[cfg(target_os = "linux")]
    let flags = DIR | OFlags::PATH;
    #[cfg(not(target_os = "linux"))]
    let flags = DIR;
    let mut dir = openat(CWD, "/", flags, Mode::empty())?;
    for part in path.components() {
        if let Component::Normal(name) = part {
            dir = openat(&dir, name, flags, Mode::empty())?;
        }
    }
    Ok(dir)
}

/// Opens the folder that `stat` tells of, and nothing that took its place since.
fn open_found(at: BorrowedFd, name: &CStr, stat: &Stat) -> rustix::io::Result<OwnedFd> {
    // Go and nix leave read-only folders behind.
    let closed = stat.st_mode & 0o700 != 0o700;
    let mut dir = openat(at, name, DIR, Mode::empty());
    if closed && matches!(dir, Err(Errno::ACCESS)) && !geteuid().is_root() {
        chmodat(at, name, Mode::RWXU, AtFlags::empty())?;
        dir = openat(at, name, DIR, Mode::empty());
    }
    let dir = dir?;
    if ids(&fstat(&dir)?) != ids(stat) {
        return Err(Errno::STALE);
    }
    if closed {
        let _ = fchmod(&dir, Mode::RWXU);
    }
    Ok(dir)
}

struct Removal<'a> {
    /// Another filesystem inside is not entered, however it got there.
    dev: u64,
    freed: &'a dyn Fn(u64),
    cancel: &'a AtomicBool,
    pending: Cell<u64>,
    told: Cell<Instant>,
}

impl Removal<'_> {
    /// Deletes `name` in the open folder `at`. `path` is for messages only: whoever may write to a folder on the
    /// way could put a link there meanwhile, so each step starts from a folder that is already open.
    fn entry(&self, at: BorrowedFd, name: &CStr, path: &Path, expected: Option<(u64, u64)>) -> Result<()> {
        if self.cancel.load(Relaxed) {
            bail!("stopped; part of it may be gone");
        }
        let fail = |e: Errno| {
            // Not a matter of the owner: privacy settings, a locked file or system protection, for root as well.
            let hint = if cfg!(target_os = "macos") && e == Errno::PERM {
                " (locked, or the terminal needs Full Disk Access)"
            } else {
                ""
            };
            anyhow::Error::from(io::Error::from(e)).context(format!("{}{hint}", path.display()))
        };
        let stat = statat(at, name, AtFlags::SYMLINK_NOFOLLOW).map_err(fail)?;
        if expected.is_some_and(|id| id != ids(&stat)) {
            bail!("changed since the scan; scan again");
        }
        if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
            unlinkat(at, name, AtFlags::empty()).map_err(fail)?;
            // The space of a hard link comes back with the last name.
            if stat.st_nlink == 1 {
                self.add(&stat);
            }
            return Ok(());
        }
        if ids(&stat).0 != self.dev {
            bail!(format!("{} is another filesystem", path.display()));
        }
        let dir = open_found(at, name, &stat).map_err(fail)?;
        let mut names = vec![];
        for e in Dir::read_from(&dir).map_err(fail)? {
            let e = e.map_err(fail)?;
            if ![c".", c".."].contains(&e.file_name()) {
                names.push(e.file_name().to_owned());
            }
        }
        for inside in names {
            self.entry(dir.as_fd(), &inside, &path.join(OsStr::from_bytes(inside.to_bytes())), None)?;
        }
        unlinkat(at, name, AtFlags::REMOVEDIR).map_err(fail)?;
        self.add(&stat);
        Ok(())
    }

    #[allow(clippy::unnecessary_cast, reason = "the types differ between systems")]
    fn add(&self, stat: &Stat) {
        self.pending.set(self.pending.get() + stat.st_blocks as u64 * 512);
        if self.told.get().elapsed().as_millis() > 50 {
            self.tell();
        }
    }

    fn tell(&self) {
        (self.freed)(self.pending.take());
        self.told.set(Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::AtomicU64;

    fn allowed(home: &Path) -> Allowed {
        Allowed {
            home: home.into(),
            roots: vec![home.into(), "/data/src".into()],
            keep: vec!["/home/u/.cache/a/gem".into(), "/home/u/k*".into()],
        }
    }

    fn run(path: &Path, id: Option<(u64, u64)>, home: &Path, held: &Held) -> Result<u64> {
        let freed = AtomicU64::new(0);
        let add = |n| {
            freed.fetch_add(n, Relaxed);
        };
        remove(path, id, &allowed(home), held, &add, &AtomicBool::new(false))?;
        Ok(freed.into_inner())
    }

    #[test]
    fn refuses_what_must_stay() {
        let a = allowed(Path::new("/home/u"));
        for p in [
            "/",
            "/home",
            "/home/u",
            "/home/u/.config",
            "/home/u/.local",
            "/home/u/.ssh/id",
            "/var/lib",
            "/root",
            "/nix/store/x",
            "/etc/nixos/src",
            "/usr/lib/x",
            "a/b",
            "/home/u/../v",
            "/data",
            "/data/src",
            "/home/v/x",
            "/home/u/kept",
            "/home/u/kept/x",
            "/home/u/.cache/a/gem/x",
        ] {
            assert!(check_on(false, Path::new(p), &a).is_err(), "{p}");
        }
        for p in ["/home/u/git/a/target", "/home/u/.cache/x", "/var/lib/other", "/root/.debug", "/data/src/a/target"] {
            assert!(check_on(false, Path::new(p), &a).is_ok(), "{p}");
        }
    }

    #[test]
    fn refuses_what_must_stay_on_a_mac() {
        let a = allowed(Path::new("/Users/u"));
        for p in [
            "/Users",
            "/Users/u",
            "/Users/v/x",
            "/Users/Shared",
            "/Users/u/Library",
            "/Users/u/Library/Caches",
            "/Users/u/Library/Application Support",
            "/Users/u/Library/Keychains/login.keychain-db",
            "/Users/u/Library/Mobile Documents/com~apple~CloudDocs/x",
            "/Users/u/Library/CloudStorage/Dropbox/x",
            "/Users/u/.Trash",
            "/Users/u/.ssh/id",
            "/Applications/Safari.app",
            "/Library/Caches/x",
            "/System/Volumes/Data/Users/u/x",
            "/Volumes/Backup",
            "/nix/store/x",
            "/opt/homebrew",
            "/opt/homebrew/Cellar/jq",
            "/private/tmp",
            "/private/var/db/dslocal",
            "/private/var/folders/ab/cd/T",
            "/private/var/tmp",
            "/usr/local/lib",
            "/var/db/dslocal/nodes",
            "/var/lib/other",
        ] {
            assert!(check_on(true, Path::new(p), &a).is_err(), "{p}");
        }
        for p in [
            "/Users/u/.Trash/x",
            "/Users/u/Library/Caches/pip",
            "/Users/u/Library/Developer/Xcode/DerivedData",
            "/Users/Shared/x",
            "/Volumes/Backup/x",
            "/opt/tool",
            "/private/tmp/x",
            "/private/var/folders/ab/cd/T/x",
            "/private/var/tmp/_bazel_u",
            "/tmp/x",
            "/var/tmp/_bazel_u",
        ] {
            assert!(check_on(true, Path::new(p), &a).is_ok(), "{p}");
        }
    }

    #[test]
    fn deletes_read_only_folders_and_leaves_link_targets() {
        let t = tempfile::tempdir().unwrap();
        let (home, dir) = (t.path(), t.path().join("odd"));
        fs::create_dir_all(dir.join("a/b/ro")).unwrap();
        fs::write(dir.join("a/b/ro/f"), vec![1; 1 << 20]).unwrap();
        fs::write(home.join("stays"), "x").unwrap();
        std::os::unix::fs::symlink(home.join("stays"), dir.join("link")).unwrap();
        for d in ["a/b/ro", "a"] {
            fs::set_permissions(dir.join(d), fs::Permissions::from_mode(0o555)).unwrap();
        }
        let freed = run(&dir, id(&dir), home, &Held::default()).unwrap();
        assert!(!dir.exists() && home.join("stays").exists());
        assert!(freed >= 1 << 20);
    }

    #[test]
    fn does_not_delete_another_folder_at_the_same_path() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("odd");
        fs::create_dir(&dir).unwrap();
        let found = id(&dir);
        fs::rename(&dir, t.path().join("moved")).unwrap();
        fs::create_dir(&dir).unwrap();
        assert!(run(&dir, found, t.path(), &Held::default()).is_err());
        assert!(run(&dir, None, t.path(), &Held::default()).is_err());
        assert!(dir.exists());
    }

    #[test]
    fn a_link_on_the_way_does_not_lead_to_a_refused_place() {
        let t = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("/usr", t.path().join("l")).unwrap();
        let path = t.path().join("l/lib");
        assert!(check(&path, &allowed(t.path())).is_ok(), "by its name it looks fine");
        assert!(run(&path, id(&path), t.path(), &Held::default()).is_err());
    }

    #[test]
    fn the_real_place_counts_when_a_link_is_on_the_way() {
        let t = tempfile::tempdir().unwrap();
        let t = t.path().canonicalize().unwrap();
        fs::create_dir_all(t.join("real/a/target")).unwrap();
        std::os::unix::fs::symlink(t.join("real"), t.join("home")).unwrap();
        let path = t.join("home/a/target");
        let held = Held::of(&t.join("real/a/target"));
        assert!(run(&path, id(&path), &t.join("home"), &held).is_err());
        // The other way round too: home is given by its link, the path is not.
        let ssh = t.join("real/.ssh/x");
        fs::create_dir_all(&ssh).unwrap();
        assert!(run(&ssh, id(&ssh), &t.join("home"), &Held::default()).is_err() && ssh.exists());
        assert!(run(&path, id(&path), &t.join("home"), &Held::default()).is_ok());
    }

    #[test]
    fn a_kept_path_keeps_what_holds_it() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("a/b/gem")).unwrap();
        let mut allowed = allowed(t.path());
        allowed.keep = vec![t.path().join("a/*/gem"), t.path().join("c/none")];
        assert!(check(&t.path().join("a"), &allowed).is_err() && check(&t.path().join("a/b"), &allowed).is_err());
        assert!(check(&t.path().join("a/x"), &allowed).is_ok() && check(&t.path().join("c"), &allowed).is_ok());
    }

    #[test]
    fn hard_links_count_once_and_only_when_the_last_goes() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("d/e")).unwrap();
        for f in ["d/one", "d/kept"] {
            fs::write(t.path().join(f), vec![1; 1 << 20]).unwrap();
        }
        fs::hard_link(t.path().join("d/one"), t.path().join("d/e/two")).unwrap();
        fs::hard_link(t.path().join("d/kept"), t.path().join("outside")).unwrap();
        let dir = t.path().join("d");
        let freed = run(&dir, id(&dir), t.path(), &Held::default()).unwrap();
        assert!((1 << 20..(1 << 20) + (1 << 16)).contains(&freed), "{freed}");
    }

    #[test]
    fn what_took_the_place_of_a_folder_is_not_opened() {
        let t = tempfile::tempdir().unwrap();
        let p = |s: &str| t.path().join(s);
        for d in ["d", "victim"] {
            fs::create_dir(p(d)).unwrap();
        }
        let at = open_path(&t.path().canonicalize().unwrap()).unwrap();
        let found = statat(&at, c"d", AtFlags::SYMLINK_NOFOLLOW).unwrap();
        assert!(open_found(at.as_fd(), c"d", &found).is_ok());
        fs::rename(p("d"), p("aside")).unwrap();
        std::os::unix::fs::symlink(p("victim"), p("d")).unwrap();
        assert!(open_found(at.as_fd(), c"d", &found).is_err(), "a link");
        // Nor when the link leads to the very folder.
        fs::remove_file(p("d")).unwrap();
        std::os::unix::fs::symlink(p("aside"), p("d")).unwrap();
        assert!(open_found(at.as_fd(), c"d", &found).is_err(), "a link to it");
        fs::remove_file(p("d")).unwrap();
        fs::create_dir(p("d")).unwrap();
        assert!(open_found(at.as_fd(), c"d", &found).is_err(), "another folder");
        // A link on the way to it.
        std::os::unix::fs::symlink(t.path(), p("link")).unwrap();
        assert!(open_path(&t.path().canonicalize().unwrap().join("link/victim")).is_err());
    }
}
