//! Path patterns: `*` matches within one name.

use std::fs;
use std::io::{Error, ErrorKind};
use std::path::{Component, Path, PathBuf};

/// Existing paths that match, sorted.
pub fn glob(pattern: &Path) -> Vec<PathBuf> {
    let mut bases = vec![PathBuf::from("/")];
    for part in pattern.components().skip(1) {
        let part = part.as_os_str().to_string_lossy();
        bases = if part.contains('*') {
            bases.iter().flat_map(|b| children(b)).filter(|p| matches(&part, &name(p))).collect()
        } else {
            bases.into_iter().map(|b| b.join(&*part)).collect()
        };
    }
    bases.retain(|p| fs::symlink_metadata(p).is_ok());
    bases.sort();
    bases
}

/// True when a folder on the way cannot be read.
pub fn blocked(path: &Path) -> bool {
    refusal(path).is_some()
}

/// True when a folder on the way cannot be read, but root could.
pub fn needs_root(path: &Path) -> bool {
    refusal(path).is_some_and(|e| root_may_read(&e))
}

/// macOS answers `EPERM` where its privacy settings refuse a program, and refuses root just the same.
pub fn root_may_read(e: &Error) -> bool {
    let private = cfg!(target_os = "macos") && e.raw_os_error() == Some(rustix::io::Errno::PERM.raw_os_error());
    e.kind() == ErrorKind::PermissionDenied && !private
}

fn refusal(path: &Path) -> Option<Error> {
    let fixed: PathBuf = path.components().take_while(|c| !c.as_os_str().as_encoded_bytes().contains(&b'*')).collect();
    let error = if fixed == path { fs::symlink_metadata(&fixed).err() } else { fs::read_dir(&fixed).err() };
    error.filter(|e| e.kind() == ErrorKind::PermissionDenied)
}

/// The same test without looking at the disk. On a Mac `Code` and `code` name one folder, so a path to keep may be
/// written either way.
pub fn fits(pattern: &Path, path: &Path) -> bool {
    let text = |c: Component| {
        let text = c.as_os_str().to_string_lossy().into_owned();
        if cfg!(target_os = "macos") { text.to_lowercase() } else { text }
    };
    pattern.components().count() == path.components().count()
        && pattern.components().zip(path.components()).all(|(a, b)| matches(&text(a), &text(b)))
}

/// True when `path` is what the pattern names, or is inside it.
pub fn covers(pattern: &Path, path: &Path) -> bool {
    path.ancestors().any(|a| fits(pattern, a))
}

/// True when something the pattern names exists inside `path`, or when that cannot be seen.
pub fn reaches_into(pattern: &Path, path: &Path) -> bool {
    let depth = path.components().count();
    let head: PathBuf = pattern.components().take(depth).collect();
    if pattern.components().count() <= depth || !fits(&head, path) {
        return false;
    }
    let rest: PathBuf = path.components().chain(pattern.components().skip(depth)).collect();
    blocked(&rest) || !glob(&rest).is_empty()
}

pub fn children(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<_> = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    v.sort();
    v
}

fn name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

pub fn matches(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((head, rest)) => name.strip_prefix(head).is_some_and(|tail| {
            (0..=tail.len()).filter(|i| tail.is_char_boundary(*i)).any(|i| matches(rest, &tail[i..]))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn star_stays_within_a_name() {
        let t = tempfile::tempdir().unwrap();
        for d in ["rel-1/out", "rel-2/out", "rel-3", "other/out"] {
            fs::create_dir_all(t.path().join(d)).unwrap();
        }
        assert_eq!(glob(&t.path().join("rel*/out")), [t.path().join("rel-1/out"), t.path().join("rel-2/out")]);
        assert!(fits(Path::new("/a/rel*/out"), Path::new("/a/rel-1/out")));
        assert!(!fits(Path::new("/a/rel*"), Path::new("/a/rel-1/out")));
        assert_eq!(fits(Path::new("/a/Rel*"), Path::new("/a/rel-1")), cfg!(target_os = "macos"));
        assert!(matches("*-cam", "ubuntu-cam") && !matches("hrel*x", "hrel-0.4"));
    }
}
