//! The disk view: a measured tree to walk through.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, channel};

use crate::root;
use crate::walk::{self, Is, Node, Progress};

struct Job {
    rx: Receiver<Option<Node>>,
    progress: Arc<Progress>,
    cancel: Arc<AtomicBool>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Relaxed);
    }
}

#[derive(Default)]
pub struct Explore {
    /// The folder that was measured.
    pub base: PathBuf,
    pub tree: Option<Node>,
    /// Where the view is, from `base`.
    pub at: PathBuf,
    cursors: HashMap<PathBuf, usize>,
    job: Option<Job>,
    /// Going up from `base` returns to the list.
    pub from_list: bool,
    pub by_age: bool,
}

pub enum Move {
    Stay,
    /// Up from the base: the list, when the view was opened from there.
    Leave,
}

impl Explore {
    pub fn open(&mut self, base: PathBuf, from_list: bool) {
        let (tx, rx) = channel();
        let (progress, cancel) = (Arc::new(Progress::default()), Arc::new(AtomicBool::new(false)));
        let (path, p, c) = (base.clone(), progress.clone(), cancel.clone());
        std::thread::spawn(move || {
            let walked = walk::walk(&path, &p, &c, &|denied| root::trees(denied, &c));
            let _ = tx.send(walked.map(|w| w.node));
        });
        *self =
            Self { base, from_list, by_age: self.by_age, job: Some(Job { rx, progress, cancel }), ..Self::default() };
    }

    /// Goes to `path` in the tree at hand, or measures it alone.
    pub fn show(&mut self, path: &Path) {
        let inside = path.strip_prefix(&self.base).ok().map(Path::to_path_buf);
        match inside.filter(|p| self.tree.as_ref().is_some_and(|t| t.at(p).is_some_and(|n| n.is == Is::Dir))) {
            Some(at) => (self.at, self.from_list) = (at, true),
            None => self.open(path.into(), true),
        }
    }

    pub fn receive(&mut self) {
        if let Some(Ok(node)) = self.job.as_ref().map(|j| j.rx.try_recv()) {
            (self.tree, self.job) = (node, None);
        }
    }

    /// Files and bytes so far, while measuring.
    pub fn progress(&self) -> Option<(u64, u64)> {
        let p = &self.job.as_ref()?.progress;
        Some((p.files.load(Relaxed), p.bytes.load(Relaxed)))
    }

    pub fn stop(&mut self) {
        self.job = None;
    }

    pub fn here(&self) -> Option<&Node> {
        self.tree.as_ref()?.at(&self.at)
    }

    /// The folder on screen.
    pub fn folder(&self) -> PathBuf {
        self.base.components().chain(self.at.components()).collect()
    }

    pub fn children(&self) -> Vec<&Node> {
        let mut v: Vec<&Node> = self.here().map(|n| n.children.iter().collect()).unwrap_or_default();
        if self.by_age {
            v.sort_by_key(|n| n.changed);
        }
        v
    }

    pub fn cursor(&self) -> usize {
        let last = self.here().map_or(0, |n| n.children.len()).saturating_sub(1);
        self.cursors.get(&self.at).copied().unwrap_or(0).min(last)
    }

    pub fn move_by(&mut self, by: isize) {
        let last = self.here().map_or(0, |n| n.children.len()).saturating_sub(1) as isize;
        let to = (self.cursor() as isize).saturating_add(by).clamp(0, last) as usize;
        self.cursors.insert(self.at.clone(), to);
    }

    pub fn select(&mut self, n: usize) {
        self.cursors.insert(self.at.clone(), n);
    }

    /// Goes to a folder above, measuring it when it is outside of the tree.
    pub fn go(&mut self, folder: &Path) {
        match folder.strip_prefix(&self.base) {
            Ok(at) => self.at = at.into(),
            Err(_) => self.open(folder.into(), false),
        }
    }

    pub fn current(&self) -> Option<&Node> {
        self.children().get(self.cursor()).copied()
    }

    /// The path under the cursor, unless it stands for many small files.
    pub fn current_path(&self) -> Option<PathBuf> {
        let node = self.current().filter(|n| n.is != Is::Small)?;
        Some(self.folder().join(&node.name))
    }

    pub fn enter(&mut self) {
        let Some((is, name)) = self.current().map(|n| (n.is, n.name.clone())) else { return };
        match is {
            Is::Dir => self.at.push(name),
            Is::Mount => self.open(self.folder().join(name), false),
            _ => {}
        }
    }

    pub fn up(&mut self) -> Move {
        if self.at.pop() {
            return Move::Stay;
        }
        if self.from_list {
            return Move::Leave;
        }
        if let Some(parent) = self.base.parent().map(Path::to_path_buf) {
            self.open(parent, false);
        }
        Move::Stay
    }

    pub fn removed(&mut self, path: &Path) {
        if let (Ok(rel), Some(tree)) = (path.strip_prefix(&self.base), self.tree.as_mut()) {
            if rel.as_os_str().is_empty() {
                self.tree = None;
                return;
            }
            tree.remove(rel);
            while !self.at.as_os_str().is_empty() && self.here().is_none() {
                self.at.pop();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn opened(path: &Path) -> Explore {
        let mut e = Explore::default();
        e.open(path.into(), false);
        while e.progress().is_some() {
            e.receive();
        }
        e
    }

    #[test]
    fn walks_in_and_out_and_drops_what_was_deleted() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("a/b")).unwrap();
        fs::write(t.path().join("a/b/f"), vec![1; 2 << 20]).unwrap();
        let mut e = opened(t.path());
        e.enter();
        e.enter();
        assert_eq!(e.folder(), t.path().join("a/b"));
        assert_eq!(e.current_path(), Some(t.path().join("a/b/f")));
        e.removed(&t.path().join("a/b"));
        assert_eq!(e.folder(), t.path().join("a"));
        assert!(e.tree.as_ref().unwrap().size < 1 << 20);
        e.show(&t.path().join("a"));
        assert!(matches!(e.up(), Move::Stay) && matches!(e.up(), Move::Leave));
    }
}
