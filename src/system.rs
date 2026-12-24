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
const UNNEEDED: &str = "apt:unneeded-packages";
const BREW: &str = "brew:earlier-versions";
const SIMULATORS: &str = "xcode:unavailable-simulators";
const SNAPS: &str = "/var/lib/snapd/snaps";
const PROFILES: &str = "/nix/var/nix/profiles";

pub fn installed(program: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(program).is_file()))
}

fn output(program: &str, args: &[&str]) -> Option<String> {
    let out =
        Command::new(program).args(args).env("LC_ALL", "C").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn command(path: &str, root: bool, args: &[&str], safe: bool, note: &str) -> Item {
    let mut item = Item::new(path.into(), Kind::System, safe, note, "");
    // Root needs no sudo, which small systems do not have.
    let root = root && !rustix::process::geteuid().is_root();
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
    if installed("apt-get") && installed("dpkg-query") {
        let packages = unneeded();
        if !packages.is_empty() {
            let note = "packages installed only for others that are gone, such as old kernels";
            let mut item = command(UNNEEDED, true, &["apt-get", "autoremove", "-y"], false, note);
            item.size = Some(packages.iter().map(|p| p.1).sum());
            item.top = packages.into_iter().take(12).collect();
            found.push(item);
        }
    }
    if installed("snap") {
        for (name, revision) in output("snap", &["list", "--all"]).map(|t| disabled_snaps(&t)).unwrap_or_default() {
            let path = format!("{SNAPS}/{name}_{revision}.snap");
            let args = ["snap", "remove", &name, &format!("--revision={revision}")];
            found.push(command(&path, true, &args, false, "earlier revision of a snap; no way back to it"));
        }
    }
    if installed("brew") {
        let size = brew_frees();
        if size > 0 {
            let note = "earlier versions of Homebrew packages, and old downloads; no way back to them";
            let mut item = command(BREW, false, &["brew", "cleanup"], false, note);
            item.size = Some(size);
            found.push(item);
        }
    }
    let simulators = unavailable_simulators(home);
    if !simulators.is_empty() {
        let note = "simulators for a runtime that is gone, with the data of their apps";
        let mut item = command(SIMULATORS, false, &["xcrun", "simctl", "delete", "unavailable"], false, note);
        item.size = Some(simulators.iter().map(|s| s.1).sum());
        item.top = simulators.into_iter().take(12).collect();
        found.push(item);
    }
    // Where docker is another name of podman, both would show the same.
    let podman = |p: &str| output(p, &["--version"]).is_some_and(|v| v.contains("podman"));
    if installed("docker") && !podman("docker") {
        found.extend(containers("docker"));
    }
    if installed("podman") {
        found.extend(containers("podman"));
    }
    if installed("nix-store") {
        nix(home, &mut found);
    }
    found
}

fn brew_frees() -> u64 {
    output("brew", &["cleanup", "--dry-run"]).and_then(|t| brew_size(&t)).unwrap_or(0)
}

/// From `==> This operation would free approximately 1.2GB of disk space.`
fn brew_size(plan: &str) -> Option<u64> {
    parse_size(plan.lines().find_map(|l| l.split_once("would free approximately "))?.1)
}

/// Simulators that Xcode can no longer start and their bytes, the largest first.
fn unavailable_simulators(home: &Path) -> Vec<(String, u64)> {
    // Without Xcode, xcrun would open a window that offers to install it.
    if !home.join("Library/Developer/CoreSimulator/Devices").is_dir() {
        return vec![];
    }
    let list = output("xcrun", &["simctl", "list", "devices", "unavailable", "--json"]).unwrap_or_default();
    let cancel = AtomicBool::new(false);
    let size = |(name, path): (String, PathBuf)| {
        let w = walk::walk(&path, &Progress::default(), &cancel, &|_| Default::default())?;
        Some((name, w.node.size))
    };
    let mut v: Vec<_> = simulators(&list).into_iter().filter_map(size).collect();
    v.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
    v
}

/// Name and folder of each.
fn simulators(list: &str) -> Vec<(String, PathBuf)> {
    let list: serde_json::Value = serde_json::from_str(list).unwrap_or_default();
    let devices = list["devices"].as_object().into_iter().flat_map(|o| o.values()).filter_map(|v| v.as_array());
    let device = |d: &serde_json::Value| {
        let gone = d["isAvailable"] == false;
        gone.then(|| Some((d["name"].as_str()?.to_owned(), d["dataPath"].as_str()?.into()))).flatten()
    };
    devices.flatten().filter_map(device).collect()
}

/// What a container engine can free, as `docker system df` names it.
const ENGINE: &[(&str, &str, &[&str], bool, &str)] = &[
    ("Build Cache", "build-cache", &["builder", "prune", "-af"], true, "build cache"),
    (
        "Images",
        "images",
        &["image", "prune", "-af"],
        false,
        "images that no container uses; pulled ones can be pulled again, your own only be built again",
    ),
    (
        "Containers",
        "containers",
        &["container", "prune", "-f"],
        false,
        "stopped containers, with the files that were changed in them",
    ),
];

fn containers(program: &str) -> Vec<Item> {
    let sizes = reclaimable(program);
    let found = ENGINE.iter().filter_map(|(what, id, args, safe, note)| {
        let size = sizes.iter().find(|(w, s)| w == what && *s > 0)?.1;
        let args = [&[program], *args].concat();
        let mut item = command(&format!("{program}:{id}"), false, &args, *safe, note);
        item.size = Some(size);
        Some(item)
    });
    found.collect()
}

fn reclaimable(program: &str) -> Vec<(String, u64)> {
    let text = output(program, &["system", "df", "--format", "{{.Type}}\t{{.Reclaimable}}"]).unwrap_or_default();
    text.lines().filter_map(|l| l.split_once('\t')).filter_map(|(w, s)| Some((w.to_owned(), parse_size(s)?))).collect()
}

/// Packages that `apt-get autoremove` would remove and their installed bytes, the largest first.
fn unneeded() -> Vec<(String, u64)> {
    let plan = output("apt-get", &["-s", "autoremove"]).unwrap_or_default();
    let names: Vec<&str> = removals(&plan);
    if names.is_empty() {
        return vec![];
    }
    let args = [&["-W", "-f", "${Package} ${Installed-Size}\n"], &names[..]].concat();
    let sizes = output("dpkg-query", &args).unwrap_or_default();
    let line = |l: &str| l.split_once(' ').and_then(|(n, kib)| Some((n.to_owned(), kib.parse::<u64>().ok()? << 10)));
    let mut v: Vec<_> = sizes.lines().filter_map(line).collect();
    v.sort_by_key(|(_, size)| std::cmp::Reverse(*size));
    v
}

fn removals(plan: &str) -> Vec<&str> {
    plan.lines().filter_map(|l| l.strip_prefix("Remv ")?.split(' ').next()).collect()
}

/// Name and revision of the snaps that stay only to go back to them.
fn disabled_snaps(list: &str) -> Vec<(String, String)> {
    let row = |l: &str| {
        let c: Vec<&str> = l.split_whitespace().collect();
        let off = c.last()?.split(',').any(|n| n == "disabled");
        (off && c.len() >= 5).then(|| (c[0].to_owned(), c[2].to_owned()))
    };
    list.lines().skip(1).filter_map(row).collect()
}

/// Bytes that the target of a command takes now. `None` when its space comes back only later.
pub fn usage(item: &Item) -> Option<u64> {
    let engine = item.path.to_str().and_then(|p| p.split_once(':')).filter(|(p, _)| ["docker", "podman"].contains(p));
    if let Some((program, id)) = engine {
        let what = ENGINE.iter().find(|e| e.1 == id)?.0;
        reclaimable(program).into_iter().find(|(w, _)| w == what).map(|(_, size)| size)
    } else if item.path == Path::new(UNNEEDED) {
        Some(unneeded().iter().map(|p| p.1).sum())
    } else if item.path == Path::new(BREW) {
        Some(brew_frees())
    } else if item.path == Path::new(SIMULATORS) {
        Some(unavailable_simulators(&PathBuf::from(std::env::var_os("HOME")?)).iter().map(|s| s.1).sum())
    } else if item.path.starts_with(SNAPS) && !item.path.exists() {
        Some(0)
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
    // On macOS these are links into `/private`, which nix follows.
    let temporary = ["/tmp", "/var/tmp", "/private/tmp", "/private/var/tmp"];
    if !link.starts_with(home) && !temporary.iter().any(|t| link.starts_with(t)) {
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
    fn answers_of_package_managers() {
        let plan =
            "The following packages will be REMOVED:\n  jq libjq1\nRemv jq [1.7.1-6+deb13u4]\nRemv libjq1 [1.7.1] []\n";
        assert_eq!(removals(plan), ["jq", "libjq1"]);
        let snaps = "\
Name     Version    Rev    Tracking         Publisher    Notes
core22   20240111   1122   latest/stable    canonical**  base,disabled
core22   20240408   1380   latest/stable    canonical**  base
firefox  124.0      4033   latest/stable/…  mozilla**    disabled
hello    2.10       42     latest/stable    canonical**  -
";
        let old = [("core22", "1122"), ("firefox", "4033")];
        assert_eq!(disabled_snaps(snaps), old.map(|(n, r)| (n.to_owned(), r.to_owned())));
    }

    #[test]
    fn answers_of_brew_and_simctl() {
        let plan = "Would remove: /opt/homebrew/Cellar/jq/1.7 (19 files, 1.3MB)\n\
            ==> This operation would free approximately 1.2GB of disk space.\n";
        assert_eq!(brew_size(plan), Some(1_200_000_000));
        assert_eq!(brew_size(""), None);
        let list = r#"{"devices": {"com.apple.CoreSimulator.SimRuntime.iOS-18-0": [
            {"name": "iPhone 16", "udid": "A", "isAvailable": false, "dataPath": "/d/A/data"},
            {"name": "iPhone 17", "udid": "B", "isAvailable": true, "dataPath": "/d/B/data"}
        ], "com.apple.CoreSimulator.SimRuntime.iOS-26-0": []}}"#;
        assert_eq!(simulators(list), [("iPhone 16".into(), "/d/A/data".into())]);
        assert!(simulators("").is_empty());
    }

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
