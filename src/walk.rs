//! Measures a directory tree in parallel. Nothing here changes the disk.

use std::collections::{HashMap, HashSet};
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::glob::root_may_read;

/// Files below this size are added up in one entry, so that a whole disk fits in memory.
const SMALL: u64 = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Is {
    Dir,
    File,
    Link,
    /// Many small files, added up.
    Small,
    /// Another filesystem; not entered.
    Mount,
    /// Not readable, not even as root.
    Denied,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Node {
    pub name: String,
    pub is: Is,
    /// Bytes on disk, everything inside included.
    pub size: u64,
    pub files: u64,
    /// Newest change inside, in Unix seconds.
    pub changed: i64,
    /// Largest first.
    pub children: Vec<Node>,
}

impl Node {
    fn new(name: String, is: Is, meta: &Metadata) -> Self {
        let size = if is == Is::Mount { 0 } else { meta.blocks() * 512 };
        Self { name, is, size, files: u64::from(is != Is::Dir), changed: meta.mtime(), children: vec![] }
    }

    pub fn has_denied(&self) -> bool {
        self.is == Is::Denied || self.children.iter().any(Self::has_denied)
    }

    /// Leaves out what lies deeper than `depth`; its size stays in what is above.
    pub fn cut(&mut self, depth: usize) {
        if depth == 0 {
            self.children.clear();
        }
        self.children.iter_mut().for_each(|c| c.cut(depth - 1));
    }

    fn add(&mut self, child: Node) {
        self.count(&child);
        self.children.push(child);
    }

    fn count(&mut self, child: &Node) {
        self.size += child.size;
        self.files += child.files;
        self.changed = self.changed.max(child.changed);
    }

    /// The node at `path`, whose first component is a child of this one.
    pub fn at(&self, path: &Path) -> Option<&Node> {
        path.components().try_fold(self, |n, c| {
            let name = c.as_os_str().to_string_lossy();
            n.children.iter().find(|x| x.name == name)
        })
    }

    /// Takes out the node at `path` and its size from all above it.
    pub fn remove(&mut self, path: &Path) -> Option<Node> {
        let mut parts = path.components();
        let name = parts.next()?.as_os_str().to_string_lossy().into_owned();
        let i = self.children.iter().position(|x| x.name == name)?;
        let rest = parts.as_path();
        let gone = if rest.as_os_str().is_empty() { self.children.remove(i) } else { self.children[i].remove(rest)? };
        self.size = self.size.saturating_sub(gone.size);
        self.files = self.files.saturating_sub(gone.files);
        Some(gone)
    }

    /// Puts trees that root measured in place of the ones that could not be read.
    fn graft(&mut self, here: &Path, trees: &mut HashMap<PathBuf, Node>) {
        if trees.is_empty() {
            return;
        }
        if self.is == Is::Denied
            && let Some(mut tree) = trees.remove(here)
        {
            tree.name = std::mem::take(&mut self.name);
            *self = tree;
            return;
        }
        let mut changed = false;
        for c in &mut self.children {
            let path = here.join(&c.name);
            if c.is == Is::Denied || trees.keys().any(|k| k.starts_with(&path)) {
                let (size, files) = (c.size, c.files);
                c.graft(&path, trees);
                self.size = self.size + c.size - size;
                self.files = self.files + c.files - files;
                self.changed = self.changed.max(c.changed);
                changed = true;
            }
        }
        if changed {
            self.children.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
        }
    }
}

#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
}

/// Deep trees need more stack than a thread gets by default.
pub fn pool() {
    let _ = rayon::ThreadPoolBuilder::new().stack_size(64 << 20).build_global();
}

pub struct Walked {
    pub node: Node,
    /// Folders that hold a `.git`.
    pub repos: Vec<PathBuf>,
}

/// Measures `path`; `as_root` measures what this process may not read, and returns what it could.
pub fn walk(
    path: &Path,
    progress: &Progress,
    cancel: &AtomicBool,
    as_root: &dyn Fn(&[PathBuf]) -> HashMap<PathBuf, Node>,
) -> Option<Walked> {
    let name = path.to_string_lossy().into_owned();
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if root_may_read(&e) => {
            let node = as_root(&[path.into()]).remove(path)?;
            return Some(Walked { node: Node { name, ..node }, repos: vec![] });
        }
        Err(_) => return None,
    };
    let w = Walker {
        base: path,
        dev: meta.dev(),
        seen: std::array::from_fn(|_| Mutex::default()),
        repos: Mutex::default(),
        denied: Mutex::default(),
        progress,
        cancel,
    };
    let mut node = w.entry(path, name, &meta);
    let denied = w.denied.into_inner().unwrap();
    if !denied.is_empty() && !cancel.load(Relaxed) {
        node.graft(path, &mut as_root(&denied));
    }
    Some(Walked { node, repos: w.repos.into_inner().unwrap() })
}

/// The volume of macOS that holds all but the system. Its folders are seen a second time in `/`, where people look.
const DATA: &str = "/System/Volumes/Data";

struct Walker<'a> {
    base: &'a Path,
    dev: u64,
    /// Inodes counted already: hard links, and folders that are mounted a second time.
    seen: [Mutex<HashSet<u64>>; 64],
    repos: Mutex<Vec<PathBuf>>,
    denied: Mutex<Vec<PathBuf>>,
    progress: &'a Progress,
    cancel: &'a AtomicBool,
}

impl Walker<'_> {
    fn first(&self, meta: &Metadata) -> bool {
        self.seen[(meta.ino() % 64) as usize].lock().unwrap().insert(meta.ino())
    }

    fn entry(&self, path: &Path, name: String, meta: &Metadata) -> Node {
        if meta.is_dir() {
            return self.dir(path, name, meta);
        }
        let is = if meta.is_symlink() { Is::Link } else { Is::File };
        let mut node = Node::new(name, is, meta);
        if meta.nlink() > 1 && !self.first(meta) {
            node.size = 0;
        }
        self.progress.files.fetch_add(1, Relaxed);
        self.progress.bytes.fetch_add(node.size, Relaxed);
        node
    }

    fn dir(&self, path: &Path, name: String, meta: &Metadata) -> Node {
        if meta.dev() != self.dev || path == Path::new(DATA) && self.base != path || !self.first(meta) {
            return Node::new(name, Is::Mount, meta);
        }
        let mut node = Node::new(name, Is::Dir, meta);
        if self.cancel.load(Relaxed) {
            return node;
        }
        let entries = match fs::read_dir(path) {
            Ok(entries) => entries,
            Err(e) => {
                if root_may_read(&e) {
                    self.denied.lock().unwrap().push(path.into());
                }
                node.is = Is::Denied;
                return node;
            }
        };
        let mut dirs = vec![];
        let mut small: Option<Node> = None;
        for e in entries.flatten() {
            let Ok(m) = e.metadata() else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if name == ".git" {
                self.repos.lock().unwrap().push(path.into());
            }
            if m.is_dir() {
                dirs.push((e.path(), name, m));
                continue;
            }
            let file = self.entry(&e.path(), name, &m);
            if file.size >= SMALL {
                node.add(file);
            } else {
                node.count(&file);
                let s = small.get_or_insert_with(|| Node {
                    name: String::new(),
                    is: Is::Small,
                    size: 0,
                    files: 0,
                    changed: 0,
                    children: vec![],
                });
                s.count(&file);
            }
        }
        let inside: Vec<Node> = dirs.into_par_iter().map(|(p, n, m)| self.dir(&p, n, &m)).collect();
        for d in inside {
            node.add(d);
        }
        // Its files are counted in the folder above.
        node.children.extend(small);
        node.children.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.name.cmp(&b.name)));
        node
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &[PathBuf]) -> HashMap<PathBuf, Node> {
        HashMap::new()
    }

    fn tree() -> (tempfile::TempDir, Node) {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("d/e")).unwrap();
        fs::write(t.path().join("other"), vec![1; 4 << 20]).unwrap();
        fs::write(t.path().join("d/big"), vec![1; 2 << 20]).unwrap();
        fs::write(t.path().join("d/e/one"), "x").unwrap();
        fs::write(t.path().join("d/e/two"), "x").unwrap();
        fs::hard_link(t.path().join("d/big"), t.path().join("d/e/again")).unwrap();
        std::os::unix::fs::symlink(t.path().join("other"), t.path().join("d/link")).unwrap();
        let node = walk(&t.path().join("d"), &Progress::default(), &AtomicBool::new(false), &none).unwrap().node;
        (t, node)
    }

    #[test]
    fn a_hard_link_counts_once_and_a_symlink_is_not_followed() {
        let (_t, d) = tree();
        assert!((2 << 20..3 << 20).contains(&d.size), "{}", d.size);
        assert_eq!(d.files, 5);
        assert!(d.at(Path::new("other")).is_none());
    }

    #[test]
    fn removing_a_node_takes_its_size_from_those_above() {
        let (_t, mut d) = tree();
        let (size, files) = (d.size, d.files);
        let gone = d.remove(Path::new("e")).unwrap();
        assert_eq!((d.size, d.files), (size - gone.size, files - gone.files));
        assert!(d.at(Path::new("e")).is_none());
    }

    #[test]
    fn what_root_measured_replaces_the_unreadable_folder() {
        let (_t, mut d) = tree();
        let size = d.size;
        let e = d.children.iter_mut().find(|c| c.name == "e").unwrap();
        let old = e.size;
        e.is = Is::Denied;
        e.children.clear();
        let full = Node { name: "ignored".into(), is: Is::Dir, size: 9 << 20, files: 7, changed: 1, children: vec![] };
        d.graft(Path::new("/x"), &mut HashMap::from([("/x/e".into(), full)]));
        assert_eq!(d.size, size - old + (9 << 20));
        assert_eq!(d.at(Path::new("e")).unwrap().is, Is::Dir);
        assert_eq!(d.children[0].name, "e", "sorted again");
    }

    #[test]
    fn finds_repositories_inside() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("a/b/.git")).unwrap();
        let w = walk(t.path(), &Progress::default(), &AtomicBool::new(false), &none).unwrap();
        assert_eq!(w.repos, [t.path().join("a/b")]);
    }
}
