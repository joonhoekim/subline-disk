//! Space that a package manager or a service keeps, freed by its own command. Only what is installed is asked.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;

use crate::model::{Action, Item, Kind};
use crate::walk::{self, Progress};
use crate::{remove, root};

const JOURNAL_KEEP: u64 = 200 << 20;
const DOCKER: &str = "docker:build-cache";
const PROFILES: &str = "/nix/var/nix/profiles";

pub fn installed(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
}

fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn command(path: &str, root: bool, args: &[&str], safe: bool, note: &str) -> Item {
    let mut item = Item::new(path.into(), Kind::System, safe, note, "");
    item.action = Action::Run { command: args.iter().map(|a| a.to_string()).collect(), root };
    item.root = root;
    item
}

pub fn find(home: &Path) -> Vec<Item> {
    let mut found = vec![];
    let refill = "package files, downloaded again when needed";
    let managers = [
        ("apt-get", "/var/cache/apt/archives", &["apt-get", "clean"][..]),
        ("pacman", "/var/cache/pacman/pkg", &["pacman", "-Sc", "--noconfirm"]),
        ("dnf", "/var/cache/libdnf5", &["dnf", "clean", "packages"]),
        ("dnf", "/var/cache/dnf", &["dnf", "clean", "packages"]),
        ("zypper", "/var/cache/zypp/packages", &["zypper", "clean"]),
    ];
    for (program, path, args) in managers {
        if installed(program) && Path::new(path).is_dir() {
            // `-Scc` answers its own question with no when nobody is there to ask.
            let installed_stay = "downloaded packages; those of installed versions stay";
            found.push(command(path, true, args, true, if program == "pacman" { installed_stay } else { refill }));
        }
    }
    if installed("journalctl") && Path::new("/var/log/journal").is_dir() {
        let note = "systemd logs; all but the last 200M are lost";
        let mut item = command("/var/log/journal", true, &["journalctl", "--vacuum-size=200M"], false, note);
        item.floor = JOURNAL_KEEP;
        found.push(item);
    }
    if installed("docker")
        && let Some(size) = docker_cache().filter(|s| *s > 0)
    {
        let note = "docker build cache";
        let mut item = command(DOCKER, false, &["docker", "builder", "prune", "-af"], true, note);
        item.size = Some(size);
        found.push(item);
    }
    if installed("nix-store") {
        nix(home, &mut found);
    }
    found
}

fn docker_cache() -> Option<u64> {
    let text = output("docker", &["system", "df", "--format", "{{.Type}}\t{{.Reclaimable}}"])?;
    text.lines().find_map(|l| l.strip_prefix("Build Cache\t").and_then(parse_size))
}

/// Bytes that the target of a command takes now. `None` when its space comes back only later.
pub fn usage(item: &Item) -> Option<u64> {
    if item.path == Path::new(DOCKER) {
        docker_cache()
    } else if item.path == Path::new("/nix/store") {
        let s = rustix::fs::statvfs(&item.path).ok()?;
        Some((s.f_blocks - s.f_bfree) * s.f_frsize)
    } else if item.path == Path::new(PROFILES) {
        None
    } else {
        let cancel = AtomicBool::new(false);
        walk::walk(&item.path, &Progress::default(), &cancel, &|p| root::trees(p, &cancel)).map(|w| w.node.size)
    }
}

/// `1.2GB (50%)`, in the decimal units docker prints.
fn parse_size(s: &str) -> Option<u64> {
    let s = s.split_whitespace().next()?;
    let at = s.find(|c: char| c.is_ascii_alphabetic())?;
    let unit = match &s[at..] {
        "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    Some((s[..at].parse::<f64>().ok()? * unit) as u64)
}

type Paths = HashSet<String>;

fn closure<'a>(targets: impl IntoIterator<Item = &'a String>) -> Paths {
    let mut args = vec!["-qR"];
    args.extend(targets.into_iter().map(String::as_str));
    if args.len() == 1 {
        return Paths::new();
    }
    output("nix-store", &args).unwrap_or_default().lines().map(str::to_owned).collect()
}

fn store_size<'a>(paths: impl Iterator<Item = &'a String>) -> u64 {
    let paths: Vec<&str> = paths.map(String::as_str).collect();
    // A command line holds a limited number of paths.
    paths
        .chunks(1000)
        .filter_map(|c| output("nix-store", &[&["-q", "--size"], c].concat()))
        .flat_map(|t| t.lines().filter_map(|l| l.parse::<u64>().ok()).collect::<Vec<_>>())
        .sum()
}

fn nix(home: &Path, found: &mut Vec<Item>) {
    if let Some(dead) = output("nix-store", &["--gc", "--print-dead"]) {
        let dead: Vec<_> = dead.lines().filter(|l| l.starts_with('/')).map(str::to_owned).collect();
        let note = "store paths that nothing refers to";
        let mut item = command("/nix/store", false, &["nix-store", "--gc"], true, note);
        item.size = Some(store_size(dead.iter()));
        found.push(item);
    }

    let roots = output("nix-store", &["--gc", "--print-roots"]).unwrap_or_default();
    let mut ours: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    let (mut old, mut others) = (vec![], vec![]);
    let current = fs::read_link("/nix/var/nix/profiles/system").ok();
    for (link, target) in roots.lines().filter_map(|l| l.split_once(" -> ")) {
        let link = PathBuf::from(link.trim_matches('"'));
        let target = target.trim().to_owned();
        let name = link.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let system = link.starts_with("/nix/var/nix/profiles") && name.starts_with("system-");
        if system && current.as_deref().and_then(Path::file_name) != link.file_name() {
            old.push(target);
        } else if let Some(key) = development_root(&link, &name, home) {
            ours.entry(key).or_default().push(target);
        } else {
            others.push(target);
        }
    }

    // What one root holds alone: its closure without the closures of all others.
    let closures: Vec<(PathBuf, Paths)> = ours.iter().map(|(k, t)| (k.clone(), closure(t))).collect();
    let (rest, generations) = (closure(&others), closure(&old));
    for (i, (path, paths)) in closures.iter().enumerate() {
        let elsewhere = |p: &String| {
            rest.contains(p)
                || generations.contains(p)
                || closures.iter().enumerate().any(|(j, (_, c))| j != i && c.contains(p))
        };
        let direnv = path.ends_with(".direnv");
        let note = "keeps nix store paths; the space comes back at the next garbage collection";
        let mut item =
            Item::new(path.clone(), Kind::System, true, note, if direnv { "direnv reload" } else { "nix build" });
        item.size = Some(store_size(paths.iter().filter(|p| !elsewhere(p))));
        found.push(item);
    }
    if !old.is_empty() {
        let note = "all system generations but the current; no rollback, and the space comes back at the next garbage collection";
        let args = ["nix-env", "-p", "/nix/var/nix/profiles/system", "--delete-generations", "old"];
        let mut item = command(PROFILES, true, &args, false, note);
        let held = |p: &String| rest.contains(p) || closures.iter().any(|(_, c)| c.contains(p));
        item.size = Some(store_size(generations.iter().filter(|p| !held(p))));
        found.push(item);
    }
}

/// The path to delete for a root that a build or direnv left: a `result` link, or the `.direnv` folder.
fn development_root(link: &Path, name: &str, home: &Path) -> Option<PathBuf> {
    if !link.starts_with(home) && !link.starts_with("/tmp") && !link.starts_with("/var/tmp") {
        return None;
    }
    let direnv = link.ancestors().find(|a| a.ends_with(".direnv")).map(Path::to_path_buf);
    let path = direnv.or_else(|| (name == "result" || name.starts_with("result-")).then(|| link.into()))?;
    remove::id(&path).map(|_| path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn docker_sizes() {
        assert_eq!(parse_size("1.5GB (50%)"), Some(1_500_000_000));
        assert_eq!(parse_size("0B"), Some(0));
        assert_eq!(parse_size("?"), None);
    }

    #[test]
    fn only_links_of_builds_and_direnv_are_development_roots() {
        let t = tempfile::tempdir().unwrap();
        let h = t.path();
        fs::create_dir_all(h.join("a/.direnv/inputs")).unwrap();
        for l in ["a/result", "a/results", "a/.direnv/inputs/x"] {
            std::os::unix::fs::symlink("/", h.join(l)).unwrap();
        }
        let root = |l: &str| {
            let link = h.join(l);
            development_root(&link, &link.file_name().unwrap().to_string_lossy(), h)
        };
        assert_eq!(root("a/result"), Some(h.join("a/result")));
        assert_eq!(root("a/.direnv/inputs/x"), Some(h.join("a/.direnv")));
        assert_eq!(root("a/results"), None);
    }
}
