//! Finds candidates, then measures them. Nothing here changes the disk.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::Sender;

use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::config::{Config, expand};
use crate::glob::{self, children, fits, glob, reaches_into};
use crate::held::Held;
use crate::model::{Item, Kind, days_since};
use crate::rules::{self, Place, RULES};
use crate::walk::{self, Is, Node, Progress};
use crate::{git, remove, root, state, system};

pub enum Msg {
    Found(Box<Item>),
    Measured(Box<Item>),
    /// Not to be offered after all.
    Dropped(PathBuf),
    Done,
}

/// Runs a scan in the background; `Done` comes last unless it was cancelled.
pub fn start(config: Config, before: HashMap<PathBuf, u64>, tx: Sender<Msg>, cancel: Arc<AtomicBool>) {
    start_filtered(config, before, tx, cancel, |_| true);
}

/// A non-interactive scan. Filter before measuring, which may mean walking a very large tree.
pub fn collect(config: Config, select: impl Fn(&Item) -> bool + Sync + Send + 'static) -> anyhow::Result<Vec<Item>> {
    let state = state::State::load(&config.home);
    let before = state.earlier().map(|d| d.sizes.clone().into_iter().collect()).unwrap_or_default();
    let (tx, rx) = std::sync::mpsc::channel();
    start_filtered(config, before, tx, Arc::default(), select);
    let mut items = vec![];
    for msg in rx {
        match msg {
            Msg::Measured(i) => items.push(*i),
            Msg::Done => {
                items.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
                return Ok(items);
            }
            _ => {}
        }
    }
    anyhow::bail!("scan stopped before completion")
}

fn start_filtered(
    config: Config,
    before: HashMap<PathBuf, u64>,
    tx: Sender<Msg>,
    cancel: Arc<AtomicBool>,
    select: impl Fn(&Item) -> bool + Sync + Send + 'static,
) {
    std::thread::spawn(move || {
        let held = Held::now();
        let seen = std::sync::Mutex::new(HashSet::new());
        let sources: [fn(&Config) -> Vec<Item>; 6] = [configured, builds, caches, installed, strays, system];
        rayon::scope(|scope| {
            let select = &select;
            for source in sources {
                let (tx, held, seen, config, before, cancel) = (tx.clone(), &held, &seen, &config, &before, &cancel);
                scope.spawn(move |_| {
                    source(config).into_par_iter().for_each(|mut item| {
                        if cancel.load(Relaxed) || (item.deletes() && config.keeps(&item.path)) {
                            return;
                        }
                        // A configured path has a note of its own: the generic rules leave it alone.
                        let taken =
                            item.kind != Kind::Extra && config.extra.iter().any(|e| fits(&e.pattern, &item.path));
                        if taken || !seen.lock().unwrap().insert(item.path.clone()) || !select(&item) {
                            return;
                        }
                        // Marking all that is safe must not take along what the configuration leaves to a person.
                        let path = item.path.clone();
                        let own = item.kind == Kind::Extra || !item.deletes();
                        let ask = config.extra.iter().filter(|e| !e.safe && !own);
                        for e in ask.filter(|e| reaches_into(&e.pattern, &path)) {
                            item.safe = false;
                            item.warnings.push(format!("holds a configured path: {}", e.pattern.display()));
                        }
                        item.before = before.get(&item.path).copied();
                        item.in_use = item.deletes() && (held.touches(&item.path) || held.touches(&real(&item.path)));
                        if item.deletes() {
                            item.id = remove::id(&item.path);
                            item.root = needs_root(&item.path);
                        }
                        let _ = tx.send(Msg::Found(Box::new(item.clone())));
                        let path = item.path.clone();
                        let _ = tx.send(match fill(item, cancel) {
                            Some(item) => Msg::Measured(Box::new(item)),
                            None => Msg::Dropped(path),
                        });
                    });
                });
            }
        });
        let _ = tx.send(Msg::Done);
    });
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Measured {
    pub node: Node,
    pub id: Option<(u64, u64)>,
    /// `None` when a repository is around it but does not tell.
    pub tracked: Option<usize>,
    pub warnings: Vec<String>,
}

/// Measures `path`, and with `risks` asks git what would be lost with it.
pub fn measure(
    path: &Path,
    risks: bool,
    cancel: &AtomicBool,
    as_root: &dyn Fn(&[PathBuf]) -> HashMap<PathBuf, Node>,
) -> Option<Measured> {
    let w = walk::walk(path, &Progress::default(), cancel, as_root)?;
    Some(Measured {
        node: w.node,
        id: remove::id(path),
        tracked: if risks { git::tracked(path) } else { Some(0) },
        warnings: if risks { git::at_risk(&w.repos, path) } else { vec![] },
    })
}

/// `None` when the item must not be offered.
fn fill(mut item: Item, cancel: &AtomicBool) -> Option<Item> {
    if item.size.is_some() {
        return Some(item);
    }
    let here = measure(&item.path, item.deletes(), cancel, &|denied| root::trees(denied, cancel));
    // `walk` answers for a folder it could not reach, but git and the inode need root there as well.
    let m = match here {
        Some(m) if m.id.is_some() => m,
        _ => root::measure(std::slice::from_ref(&item.path), item.deletes(), cancel).remove(&item.path)?,
    };
    // Tracked files are sources, whatever the folder is called.
    if item.kind == Kind::Build && m.tracked.is_some_and(|n| n > 0) {
        return None;
    }
    // Checkouts in the cache of a known program are copies; elsewhere they are work.
    let copies = item.kind == Kind::Cache && item.safe;
    let warnings: Vec<_> =
        tracked_note(m.tracked).into_iter().chain(m.warnings.into_iter().filter(|_| !copies)).collect();
    if item.deletes() && m.node.has_denied() {
        item.warnings.push("could not read the whole tree".into());
        item.safe = false;
    }
    item.safe &= warnings.is_empty();
    item.warnings.extend(warnings);
    if item.deletes() {
        item.id = m.id;
    }
    (item.files, item.changed) = (m.node.files, m.node.changed);
    item.size = Some(m.node.size.saturating_sub(item.floor));
    let label = |n: &Node| if n.is == Is::Small { small(n.files) } else { n.name.clone() };
    item.top = m.node.children.iter().take(12).map(|c| (label(c), c.size)).collect();
    Some(item)
}

fn tracked_note(tracked: Option<usize>) -> Option<String> {
    match tracked {
        Some(0) => None,
        Some(n) => Some(format!("{} files tracked by git", n)),
        None => Some("the repository around it does not say what it tracks".into()),
    }
}

/// The path without links on the way, as the kernel names it.
pub fn real(path: &Path) -> PathBuf {
    let parent = path.parent().and_then(|p| p.canonicalize().ok());
    parent.zip(path.file_name()).map_or_else(|| path.into(), |(p, n)| p.join(n))
}

pub fn small(files: u64) -> String {
    format!("{} small files", files)
}

/// An item for a path that a person picked in the disk view.
pub fn pick(path: PathBuf, size: u64, files: u64, changed: i64) -> Item {
    let mut item = Item::new(path, Kind::Picked, false, "", "");
    (item.size, item.files, item.changed) = (Some(size), files, changed);
    item.id = remove::id(&item.path);
    item.root = needs_root(&item.path);
    item
}

/// Git warnings and the inode for a picked path; reads the disk.
pub fn risks(path: &Path) -> (Vec<String>, Option<(u64, u64)>) {
    let cancel = AtomicBool::new(false);
    let here = measure(path, true, &cancel, &|_| HashMap::new()).filter(|m| m.id.is_some());
    let m = here.or_else(|| root::measure(&[path.into()], true, &cancel).remove(path));
    let Some(m) = m else { return (vec![], None) };
    (tracked_note(m.tracked).into_iter().chain(m.warnings).collect(), m.id)
}

/// Deleting asks for a writable parent, and for own contents when it is a folder.
fn needs_root(path: &Path) -> bool {
    let uid = rustix::process::geteuid();
    if uid.is_root() {
        return false;
    }
    let open = path
        .parent()
        .is_some_and(|p| rustix::fs::access(p, rustix::fs::Access::WRITE_OK | rustix::fs::Access::EXEC_OK).is_ok());
    let own = fs::symlink_metadata(path).is_ok_and(|m| m.uid() == uid.as_raw());
    !(open && own)
}

/// Matches with the time of their last change.
fn expand_glob(pattern: &Path) -> Vec<(PathBuf, i64)> {
    if glob::needs_root(pattern) {
        return root::glob(pattern);
    }
    glob(pattern).into_iter().filter_map(|p| changed(&p).map(|t| (p, t))).collect()
}

pub fn changed(path: &Path) -> Option<i64> {
    fs::symlink_metadata(path).ok().map(|m| m.mtime())
}

/// All matches but the `keep` that changed last.
fn older(mut paths: Vec<(PathBuf, i64)>, keep: usize) -> Vec<PathBuf> {
    paths.sort_by_key(|(_, changed)| std::cmp::Reverse(*changed));
    paths.into_iter().skip(keep).map(|(p, _)| p).collect()
}

fn system(c: &Config) -> Vec<Item> {
    // A test must never reach the packages and logs of the machine it runs on.
    if c.system && !cfg!(test) { system::find(&c.home) } else { vec![] }
}

fn configured(c: &Config) -> Vec<Item> {
    let mut v = vec![];
    for e in &c.extra {
        for path in older(expand_glob(&e.pattern), e.keep_newest) {
            v.push(Item::new(path, Kind::Extra, e.safe, e.note.clone(), ""));
        }
    }
    v
}

fn builds(c: &Config) -> Vec<Item> {
    let mut dirs = vec![];
    for root in &c.projects {
        if *root == c.home {
            // Hidden folders and those of the system hold programs, not projects.
            let skip = |p: &PathBuf| {
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                name.starts_with('.') || ["Library", "Applications", "snap"].contains(&&*name)
            };
            dirs.extend(children(root).into_iter().filter(|p| !skip(p)));
        } else {
            dirs.push(root.clone());
        }
    }
    let keep = |d: &PathBuf| fs::symlink_metadata(d).map_or(true, |m| m.is_dir()) && !c.keeps(d);
    dirs.retain(keep);
    dirs.into_par_iter()
        .flat_map(|d| {
            if glob::needs_root(&d.join("*")) { root::builds(&d, &c.builds) } else { rules::builds(&d, &c.builds) }
        })
        .collect()
}

/// What exists of the paths in `places`, each with its place.
fn places<'a>(c: &Config, places: &'a [Place]) -> Vec<(PathBuf, &'a Place)> {
    // A test must never reach the machine it runs on.
    let ours = |p: &PathBuf| p.starts_with(&c.home) || (c.system && !cfg!(test));
    let mut v = vec![];
    for place in places {
        for pattern in place.paths.iter().map(|p| expand(&c.home, p)).filter(ours) {
            v.extend(older(expand_glob(&pattern), place.keep_newest).into_iter().map(|p| (p, place)));
        }
    }
    v
}

fn caches(c: &Config) -> Vec<Item> {
    let mut v = vec![];
    for (path, place) in places(c, &RULES.cache) {
        let mut item = Item::new(path, Kind::Cache, place.review.is_empty(), place.note.clone(), place.restore.clone());
        item.warnings.extend((!item.safe).then(|| place.review.clone()));
        v.push(item);
    }
    // The other tables know better what is in some of these folders.
    let patterns = || RULES.cache.iter().chain(&RULES.installed).flat_map(|p| &p.paths).map(|p| expand(&c.home, p));
    for path in ["~/.cache", "~/Library/Caches"].iter().flat_map(|d| children(&expand(&c.home, d))) {
        if patterns().any(|p| fits(&p, &path) || reaches_into(&p, &path)) {
            continue;
        }
        let safe = path.file_name().is_some_and(|n| RULES.known_caches.iter().any(|k| n == k.as_str()));
        // The services of macOS have dozens there, look after them, and let nobody read many of them.
        let of_macos = |p: &Path| p.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(b"com.apple."));
        if !safe && of_macos(&path) {
            continue;
        }
        v.push(Item::new(path, Kind::Cache, safe, "program cache", ""));
    }
    v
}

fn installed(c: &Config) -> Vec<Item> {
    let mut v = places(c, &RULES.installed);
    // Version managers name some versions twice, by a link such as `latest`, and keep records in hidden files.
    let hidden = |p: &Path| p.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(b"."));
    v.retain(|(path, _)| !path.is_symlink() && !hidden(path));
    v.into_iter().map(|(p, k)| Item::new(p, Kind::Installed, false, k.note.clone(), k.restore.clone())).collect()
}

fn strays(c: &Config) -> Vec<Item> {
    let mut v = vec![];
    let is_log = |p: &Path| p.extension().is_some_and(|e| e == "log") && p.is_file();
    for path in children(&c.home).into_iter().filter(|p| is_log(p)) {
        // A recent one may be the only record of something still going on.
        let old = changed(&path).is_some_and(|t| days_since(t) >= 30);
        v.push(Item::new(path, Kind::Stray, old, "log left in home", ""));
    }
    for path in children(&c.home.join("Downloads")) {
        let old = |m: fs::Metadata| m.is_file() && m.len() >= 50 << 20 && days_since(m.mtime()) >= 30;
        if fs::symlink_metadata(&path).is_ok_and(old) {
            let note = "large download, untouched for a month";
            v.push(Item::new(path, Kind::Stray, false, note, ""));
        }
    }
    for dir in &c.stray_in {
        for path in children(dir) {
            let hidden = path.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(b"."));
            // A folder that is searched itself is not offered whole.
            let searched = c.stray_in.iter().any(|s| s.starts_with(&path));
            if hidden || searched || c.usual.contains(&path) || is_log(&path) {
                continue;
            }
            let note = match fs::read_link(&path) {
                Ok(to) => format!("link → {}", to.display()),
                Err(_) => "does not belong here".into(),
            };
            v.push(Item::new(path, Kind::Stray, false, note, ""));
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(home: &Path, config: &str) -> Vec<Item> {
        let (tx, rx) = std::sync::mpsc::channel();
        start(Config::parse(home, config).unwrap(), HashMap::new(), tx, Arc::default());
        let mut v: Vec<Item> =
            rx.into_iter().filter_map(|m| if let Msg::Measured(i) = m { Some(*i) } else { None }).collect();
        v.sort_by(|a, b| a.path.cmp(&b.path));
        v
    }

    fn names(home: &Path, items: &[Item]) -> Vec<(String, Kind, bool)> {
        items.iter().map(|i| (i.path.strip_prefix(home).unwrap().display().to_string(), i.kind, i.safe)).collect()
    }

    fn home(files: &[&str]) -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        for f in files {
            let p = t.path().join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "x").unwrap();
        }
        t
    }

    #[test]
    fn without_a_configuration_folders_in_home_are_not_strays() {
        let t = home(&[
            "work/a/Cargo.toml",
            "work/a/target/x",
            ".cache/pip/x",
            ".cache/torch/x",
            ".cache/unknown/x",
            "one.log",
            ".hid/target/x",
        ]);
        filetime(&t.path().join("one.log"), 1000);
        fs::write(t.path().join("new.log"), "x").unwrap();
        assert_eq!(
            names(t.path(), &all(t.path(), "")),
            [
                (".cache/pip".into(), Kind::Cache, true),
                (".cache/torch".into(), Kind::Installed, false),
                (".cache/unknown".into(), Kind::Cache, false),
                ("new.log".into(), Kind::Stray, false),
                ("one.log".into(), Kind::Stray, true),
                ("work/a/target".into(), Kind::Build, true),
            ]
        );
    }

    #[test]
    fn strays_are_offered_where_the_configuration_says_so() {
        let t = home(&["odd/x", "temp/x", "Music/x", "work/c/x"]);
        let items = all(t.path(), "keep = ['temp']\nstray_in = ['~', '~/work']");
        assert_eq!(
            names(t.path(), &items),
            [("odd".into(), Kind::Stray, false), ("work/c".into(), Kind::Stray, false)]
        );
    }

    #[test]
    fn a_configured_path_wins_and_the_newest_stay() {
        let t = home(&["work/a/Cargo.toml", "work/a/target/x", "rel-1/x", "rel-2/x"]);
        filetime(&t.path().join("rel-1"), 1000);
        let config = "[[path]]\npath = '~/work/*/target'\nnote = 'mine'\n[[path]]\npath = '~/rel-*'\nkeep_newest = 1";
        let items = all(t.path(), config);
        assert_eq!(
            names(t.path(), &items),
            [("rel-1".into(), Kind::Extra, false), ("work/a/target".into(), Kind::Extra, false)]
        );
        assert_eq!(items[1].note, "mine");
    }

    fn filetime(path: &Path, secs: u64) {
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
        fs::File::open(path).unwrap().set_modified(time).unwrap();
    }

    #[test]
    fn a_build_folder_with_tracked_files_is_not_offered() {
        let t = home(&["work/r/Cargo.toml", "work/r/target/kept.rs"]);
        let git = |args: &[&str]| {
            let s = std::process::Command::new("git").arg("-C").arg(t.path().join("work/r")).args(args).status();
            assert!(s.unwrap().success());
        };
        git(&["init", "-q"]);
        assert_eq!(all(t.path(), "").len(), 1);
        git(&["add", "-f", "target"]);
        assert_eq!(all(t.path(), "").len(), 0);
    }

    #[test]
    fn what_holds_a_kept_or_a_configured_path_is_not_safe() {
        let t = home(&[".cache/pip/gem/x", ".cache/uv/results/x", ".cache/yarn/x"]);
        let config = "keep = ['~/.cache/pip/g*']\n[[path]]\npath = '~/.cache/uv/results'";
        assert_eq!(
            names(t.path(), &all(t.path(), config)),
            [
                (".cache/uv".into(), Kind::Cache, false),
                (".cache/uv/results".into(), Kind::Extra, false),
                (".cache/yarn".into(), Kind::Cache, true),
            ]
        );
    }

    #[test]
    fn a_build_folder_with_unpushed_work_inside_is_for_review() {
        let t = home(&["work/a/Cargo.toml", "work/a/target/dep/f"]);
        let dep = t.path().join("work/a/target/dep");
        assert!(std::process::Command::new("git").arg("-C").arg(&dep).args(["init", "-q"]).status().unwrap().success());
        let items = all(t.path(), "");
        assert!(!items[0].safe && items[0].warnings.len() == 1, "{items:?}");
    }

    #[test]
    fn versions_and_models_are_listed_one_by_one_and_left_to_a_person() {
        let t = home(&[
            ".cache/huggingface/hub/models--a--b/blobs/x",
            ".cache/huggingface/token",
            ".cache/torch/hub/x",
            ".cache/Google/AndroidStudio2026.1/LocalHistory/x",
            ".cache/uv/x",
            ".local/share/mise/installs/node/24.1.0/bin/node",
            ".local/share/mise/installs/node/.mise.backend.toml",
            ".nvm/versions/node/v22.0.0/bin/node",
            ".vscode-server/cli/servers/lru.json",
            ".vscode-server/cli/servers/Stable-only/x",
        ]);
        std::os::unix::fs::symlink("24.1.0", t.path().join(".local/share/mise/installs/node/24")).unwrap();
        let expected = [
            (".cache/Google", Kind::Cache, false),
            (".cache/huggingface/hub/models--a--b", Kind::Installed, false),
            (".cache/torch", Kind::Installed, false),
            (".cache/uv", Kind::Cache, true),
            (".local/share/mise/installs/node/24.1.0", Kind::Installed, false),
            (".nvm/versions/node/v22.0.0", Kind::Installed, false),
        ];
        assert_eq!(names(t.path(), &all(t.path(), "")), expected.map(|(p, k, s)| (p.to_owned(), k, s)));
    }

    #[test]
    fn what_programs_leave_on_a_mac() {
        let t = home(&[
            ".Trash/old/x",
            "Library/Android/sdk/ndk/27.0.1/x",
            "Library/Application Support/Code/Cache/x",
            "Library/Application Support/Code/User/settings.json",
            "Library/Application Support/MobileSync/Backup/0001/Manifest.db",
            "Library/Caches/JetBrains/x",
            "Library/Caches/com.apple.Music/x",
            "Library/Caches/com.apple.dt.Xcode/x",
            "Library/Caches/com.microsoft.VSCode.ShipIt/x",
            "Library/Caches/pip/x",
            "Library/Developer/Xcode/Archives/2026-01-01/App.xcarchive/x",
            "Library/Developer/Xcode/DerivedData/x",
            "Library/Developer/Xcode/iOS DeviceSupport/26.1/x",
            "Library/Other/target/x",
        ]);
        let expected = [
            (".Trash/old", Kind::Cache, false),
            ("Library/Android/sdk/ndk/27.0.1", Kind::Installed, false),
            ("Library/Application Support/Code/Cache", Kind::Cache, true),
            ("Library/Application Support/MobileSync/Backup/0001", Kind::Installed, false),
            ("Library/Caches/JetBrains", Kind::Cache, false),
            ("Library/Caches/com.apple.dt.Xcode", Kind::Cache, true),
            ("Library/Caches/com.microsoft.VSCode.ShipIt", Kind::Cache, true),
            ("Library/Caches/pip", Kind::Cache, true),
            ("Library/Developer/Xcode/Archives/2026-01-01/App.xcarchive", Kind::Installed, false),
            ("Library/Developer/Xcode/DerivedData", Kind::Cache, true),
            ("Library/Developer/Xcode/iOS DeviceSupport/26.1", Kind::Installed, false),
        ];
        assert_eq!(names(t.path(), &all(t.path(), "")), expected.map(|(p, k, s)| (p.to_owned(), k, s)));
    }

    #[test]
    fn a_rule_of_the_configuration_comes_first() {
        let t = home(&["a/my.toml", "a/dist/x", "b/dist/x", "c/Cargo.toml", "c/target/x"]);
        let config = "[[build]]\ndirs = ['dist']\nbeside = ['my.toml']\nnote = 'mine'
            [[build]]\ndirs = ['target']\nbeside = ['Cargo.toml']\nreview = 'slow'";
        let items = all(t.path(), config);
        assert_eq!(
            names(t.path(), &items),
            [("a/dist".into(), Kind::Build, true), ("c/target".into(), Kind::Build, false)]
        );
        assert_eq!((items[0].note.as_str(), items[1].warnings.as_slice()), ("mine", &["slow".to_owned()][..]));
    }
}
