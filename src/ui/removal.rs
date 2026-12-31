use super::*;

impl App {
    pub(super) fn receive_removed(&mut self) {
        let Mode::Removing(r) = &mut self.mode else { return };
        let mut end = false;
        while let Ok(step) = r.rx.try_recv() {
            match step {
                Step::Start(path) => (r.path, r.at) = (path, r.at + 1),
                Step::Freed(n) => r.done += n,
                Step::Removed(path, size) => {
                    self.freed += size;
                    let _ = self.state.record(&path, size);
                    self.explore.removed(&path);
                    if self.list.get(&path).is_some_and(Item::deletes) {
                        self.list.removed(&path, size);
                    } else {
                        self.list.items.retain(|i| i.path != path);
                        self.list.marks.remove(&path);
                    }
                }
                Step::Failed(path, why, size) => {
                    if size > 0 {
                        self.freed += size;
                        let _ = self.state.record(&path, size);
                        for i in self.list.items.iter_mut().filter(|i| i.path == path) {
                            i.size = i.size.map(|s| s.saturating_sub(size));
                        }
                    }
                    self.errors.push(format!("{}: {why}", short(&self.config.home, &path)));
                }
                Step::End => end = true,
            }
        }
        if end {
            self.mode = Mode::Normal;
            self.history = self.state.removed().unwrap_or_default();
            self.disk = Disk::of(&self.config.home);
            if std::mem::take(&mut self.rescan_after) {
                let errors = std::mem::take(&mut self.errors);
                self.rescan();
                self.errors = errors;
            }
        }
    }

    pub(super) fn ask(&mut self) {
        self.errors.clear();
        let had_marks = !self.list.marks.is_empty();
        // With nothing marked, the row under the cursor is meant.
        if self.list.marks.is_empty() {
            match self.tab {
                Tab::Clean => {
                    if let Some(i) = self.list.current_item(&self.config.home).filter(|i| !i.in_use) {
                        let path = i.path.clone();
                        self.list.marks.insert(path);
                    }
                }
                Tab::Disk => self.pick(),
                Tab::History | Tab::Health | Tab::Benchmark => {}
            }
        }
        if !had_marks {
            self.asked = self.list.marks.iter().next().cloned();
        }
        if !self.list.marked().is_empty() {
            self.mode = Mode::Confirm { scroll: 0 };
        }
    }

    pub(super) fn remove_marked(&mut self) {
        let mut items: Vec<Item> = self.list.marked().into_iter().cloned().collect();
        if items.iter().any(|i| i.root) && !root::ready() {
            self.unlock = Some(Unlock::Remove);
            return;
        }
        // Commands last: the nix garbage collector then frees what deleted links held.
        items.sort_by_key(|i| (!i.deletes(), i.path == std::path::Path::new("/nix/store")));
        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.mode = Mode::Removing(Removing {
            rx,
            cancel: cancel.clone(),
            total: items.iter().filter_map(|i| i.size).sum(),
            done: 0,
            count: items.len(),
            at: 0,
            path: PathBuf::new(),
        });
        let allowed = self.config.allowed();
        std::thread::spawn(move || {
            for item in items {
                if cancel.load(Relaxed) {
                    break;
                }
                let _ = tx.send(Step::Start(item.path.clone()));
                let _ = tx.send(match remove_one(&item, &allowed, &tx, &cancel) {
                    (Ok(()), size) => Step::Removed(item.path, size),
                    (Err(e), size) => Step::Failed(item.path, format!("{e:#}"), size),
                });
            }
            let _ = tx.send(Step::End);
        });
    }
}
/// Frees one item. The bytes count also when it fails halfway.
fn remove_one(item: &Item, allowed: &Allowed, tx: &Sender<Step>, cancel: &AtomicBool) -> (Result<()>, u64) {
    let sum = std::sync::atomic::AtomicU64::new(0);
    let freed = |n: u64| {
        sum.fetch_add(n, Relaxed);
        let _ = tx.send(Step::Freed(n));
    };
    let done = free(item, allowed, &freed, cancel);
    (done, sum.into_inner())
}

fn free(item: &Item, allowed: &Allowed, freed: &dyn Fn(u64), cancel: &AtomicBool) -> Result<()> {
    if let Action::Run { command, root } = &item.action {
        let before = system::usage(item);
        run(command, *root)?;
        // Some programs decide by themselves to do nothing, and say it worked.
        if let (Some(before), Some(after)) = (before, system::usage(item)) {
            if after >= before && item.size.is_some_and(|s| s > 0) {
                anyhow::bail!(format!("{} freed nothing", command.join(" ")));
            }
            freed(before.saturating_sub(after));
        }
        return Ok(());
    }
    if item.root {
        return root::remove(item, allowed, freed, cancel);
    }
    let mut held = Held::now();
    if root::open() {
        held.join(root::held());
    }
    let done = remove::remove(&item.path, item.id, allowed, &held, freed, cancel);
    // Files of root in an own folder, such as those a container wrote.
    let denied = done.as_ref().is_err_and(|e| {
        let kinds = e.chain().filter_map(|c| c.downcast_ref::<std::io::Error>()).map(std::io::Error::kind);
        kinds.into_iter().any(|k| k == std::io::ErrorKind::PermissionDenied)
    });
    if denied && root::ready() { root::remove(item, allowed, freed, cancel) } else { done }
}

fn run(command: &[String], root: bool) -> Result<()> {
    let sudo = ["sudo".to_owned(), "-n".to_owned()];
    let all: Vec<&String> = if root { sudo.iter().chain(command).collect() } else { command.iter().collect() };
    let out = std::process::Command::new(all[0])
        .args(&all[1..])
        .env("LC_ALL", "C")
        .stdin(std::process::Stdio::null())
        .output()?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let last = text.lines().last().unwrap_or_default().to_owned();
        anyhow::bail!(format!("{} failed: {last}", command.join(" ")));
    }
    Ok(())
}
