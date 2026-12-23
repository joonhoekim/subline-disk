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

use crate::config::Config;
use crate::glob::{blocked, children, fits, glob, reaches_into};
use crate::held::Held;
use crate::model::{Item, Kind, days_since};
use crate::walk::{self, Is, Node, Progress};
use crate::{git, remove, root, rules, system};

/// A folder of ~/.cache with these names holds large downloads, not what a program computes again.
const MODELS: &[&str] = &["huggingface", "torch", "whisper", "lm-studio", "modelscope"];

/// Folders of ~/.cache and ~/Library/Caches that only hold what their program gets or computes again.
/// Others may hold more: rclone keeps files it has not uploaded yet, JetBrains the local history of the sources.
const REFILLED: &[&str] = &[
    "BraveSoftware",
    "CocoaPods",
    "Cypress",
    "Firefox",
    "Google",
    "Homebrew",
    "Microsoft Edge",
    "Mozilla",
    "Yarn",
    "bazel",
    "bazelisk",
    "ccache",
    "chromium",
    "clangd",
    "composer",
    "deno",
    "electron",
    "electron-builder",
    "fontconfig",
    "go-build",
    "golangci-lint",
    "google-chrome",
    "gopls",
    "gstreamer-1.0",
    "helm",
    "matplotlib",
    "mesa_shader_cache",
    "mesa_shader_cache_db",
    "microsoft-edge",
    "mozilla",
    "ms-playwright",
    "nix",
    "node",
    "node-gyp",
    "nvidia",
    "org.swift.swiftpm",
    "pip",
    "pnpm",
    "pre-commit",
    "puppeteer",
    "pypoetry",
    "qtshadercache-aarch64-little_endian-lp64",
    "qtshadercache-x86_64-little_endian-lp64",
    "radv_builtin_shaders",
    "ruff",
    "sccache",
    "spotify",
    "staticcheck",
    "starship",
    "thumbnails",
    "trivy",
    "typescript",
    "uv",
    "vivaldi",
    "yarn",
    "zig",
];

struct Cache {
    pattern: &'static str,
    note: &'static str,
    restore: &'static str,
    safe: bool,
    keep_newest: usize,
}

const fn cache(pattern: &'static str, note: &'static str, restore: &'static str) -> Cache {
    Cache { pattern, note, restore, safe: true, keep_newest: 0 }
}

const CACHES: &[Cache] = &[
    cache("~/.cache/*", "program cache", ""),
    cache("~/Library/Caches/*", "program cache", ""),
    Cache { safe: false, ..cache("~/.var/app/*/cache", "Flatpak app cache", "") },
    cache("~/.config/*/Cache", "web cache of an app", ""),
    cache("~/.config/*/Code Cache", "web cache of an app", ""),
    cache("~/.config/Code/CachedData", "VS Code cache", ""),
    cache("~/.config/Code/CachedExtensionVSIXs", "VS Code extension packages", ""),
    cache("~/.cargo/registry/src", "unpacked crate sources", "cargo build"),
    cache("~/.cargo/registry/cache", "downloaded crates", "cargo build"),
    cache("~/.cargo/git/checkouts", "git dependencies", "cargo build"),
    cache("~/.npm/_cacache", "npm cache", "npm install"),
    cache("~/.bun/install/cache", "bun cache", "bun install"),
    cache("~/.local/share/pnpm/store", "pnpm store", "pnpm install"),
    cache("~/Library/pnpm/store", "pnpm store", "pnpm install"),
    cache("~/go/pkg/mod", "Go modules", "go mod download"),
    cache("~/.gradle/caches", "Gradle caches", "gradle build"),
    Cache {
        safe: false,
        ..cache("~/.m2/repository", "Maven repository; what you installed yourself is only here", "mvn package")
    },
    cache("~/.nuget/packages", "NuGet packages", "dotnet restore"),
    cache("~/.pub-cache/hosted", "Dart packages", "dart pub get"),
    cache("~/Library/Developer/Xcode/DerivedData", "Xcode builds", "xcodebuild"),
    Cache { pattern: "~/.local/share/Trash", note: "trash", restore: "", safe: false, keep_newest: 0 },
    Cache {
        pattern: "~/.local/share/claude/versions/*",
        note: "earlier version, left by its updater",
        restore: "",
        safe: false,
        keep_newest: 1,
    },
    Cache {
        pattern: "~/.ollama/models",
        note: "downloaded models; slow to get again",
        restore: "ollama pull",
        safe: false,
        keep_newest: 0,
    },
];

pub enum Msg {
    Found(Box<Item>),
    Measured(Box<Item>),
    /// Not to be offered after all.
    Dropped(PathBuf),
    Done,
}

/// Runs a scan in the background; `Done` comes last unless it was cancelled.
pub fn start(config: Config, before: HashMap<PathBuf, u64>, tx: Sender<Msg>, cancel: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let held = Held::now();
        let seen = std::sync::Mutex::new(HashSet::new());
        let sources: [fn(&Config) -> Vec<Item>; 5] = [configured, builds, caches, strays, system];
        rayon::scope(|scope| {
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
                        if taken || !seen.lock().unwrap().insert(item.path.clone()) {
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
fn real(path: &Path) -> PathBuf {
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
    if blocked(pattern) {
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
        .flat_map(|d| if blocked(&d.join("*")) { root::builds(&d) } else { rules::builds(&d) })
        .collect()
}

fn caches(c: &Config) -> Vec<Item> {
    let mut v = vec![];
    for k in CACHES {
        for path in older(expand_glob(&crate::config::expand(&c.home, k.pattern)), k.keep_newest) {
            let named = |names: &[&str]| path.file_name().is_some_and(|n| names.iter().any(|m| n == *m));
            let model = named(MODELS);
            let any_program = ["~/.cache/*", "~/Library/Caches/*"].contains(&k.pattern);
            let note = if model { "downloaded models; slow to get again" } else { k.note };
            let safe = k.safe && !model && (!any_program || named(REFILLED));
            v.push(Item::new(path, Kind::Cache, safe, note, k.restore));
        }
    }
    v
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
                (".cache/torch".into(), Kind::Cache, false),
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
}
