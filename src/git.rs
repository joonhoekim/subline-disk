//! What git knows about a folder that is about to go.

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// Set in the part that runs as root. A repository's configuration can name programs that git then runs,
/// and a repository that root has to look at may belong to anyone.
pub static AS_ROOT: AtomicBool = AtomicBool::new(false);

/// Runs git without the programs that the repository's own configuration names.
fn run(repo: &Path, args: &[&str], unset: &[String]) -> Option<Vec<u8>> {
    let mut git = Command::new("git");
    git.args(["--no-optional-locks", "-c", "core.fsmonitor=false", "-c", "log.showSignature=false", "-C"])
        .arg(repo)
        .args(args)
        .envs([("GIT_NO_LAZY_FETCH", "1"), ("GIT_TERMINAL_PROMPT", "0")])
        .env("GIT_CONFIG_COUNT", unset.len().to_string());
    // Through the environment, as a name may hold any character.
    for (i, key) in unset.iter().enumerate() {
        git.env(format!("GIT_CONFIG_KEY_{i}"), key).env(format!("GIT_CONFIG_VALUE_{i}"), "");
    }
    let out = git.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then_some(out.stdout)
}

/// The filter programs that the repository itself defines; those of the user's own configuration stay.
fn own_filters(repo: &Path) -> Vec<String> {
    let args = [
        "config",
        "-z",
        "--show-scope",
        "--name-only",
        "--get-regexp",
        r"^filter\..*\.(clean|smudge|process|required)$",
    ];
    let out = run(repo, &args, &[]).unwrap_or_default();
    let fields: Vec<_> = out.split(|b| *b == 0).map(String::from_utf8_lossy).collect();
    let own = fields.as_chunks::<2>().0.iter().filter(|[scope, _]| scope == "local" || scope == "worktree");
    own.map(|[_, key]| key.to_string()).collect()
}

/// Files in `path` that a surrounding repository tracks: deleting them changes the sources.
/// `None` when a repository is there but does not tell. Reads the index itself, so that nothing is run.
pub fn tracked(path: &Path) -> Option<usize> {
    let Some(parent) = path.parent() else { return Some(0) };
    let parent = parent.canonicalize().unwrap_or_else(|_| parent.into());
    let has = |dir: &Path, name: &str| fs::symlink_metadata(dir.join(name)).is_ok();
    let Some(repo) = parent.ancestors().find(|a| [".git", ".hg", ".svn", ".jj"].iter().any(|n| has(a, n))) else {
        return Some(0);
    };
    let mut dir = repo.join(".git");
    let meta = fs::metadata(&dir).ok()?;
    if meta.is_file() {
        // A worktree or a submodule names its folder.
        let text = (meta.len() < 1 << 16).then(|| fs::read_to_string(&dir).ok()).flatten()?;
        dir = repo.join(text.strip_prefix("gitdir: ")?.trim_end());
        fs::metadata(&dir).ok()?;
    }
    let index = match fs::metadata(dir.join("index")) {
        Ok(m) if m.is_file() => fs::read(dir.join("index")).ok()?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(0),
        _ => return None,
    };
    let inside = parent.strip_prefix(repo).ok()?.join(path.file_name()?);
    // Repositories with SHA-256 are rare, and their index does not say so.
    [20, 32].into_iter().find_map(|hash| count(&index, hash, inside.as_os_str().as_bytes()))
}

/// Entries of a git index at or below `path`. `None` when it is not understood.
fn count(index: &[u8], hash: usize, path: &[u8]) -> Option<usize> {
    let number = |at: usize| Some(u32::from_be_bytes(index.get(at..at + 4)?.try_into().ok()?) as usize);
    let version = number(4)?;
    if !index.starts_with(b"DIRC") || !(2..=4).contains(&version) {
        return None;
    }
    let below = |a: &[u8], b: &[u8]| a.strip_prefix(b).is_some_and(|rest| rest.is_empty() || rest[0] == b'/');
    let (mut at, mut found, mut name) = (12, 0, Vec::new());
    for _ in 0..number(8)? {
        let start = at;
        at += 40 + hash;
        let more = version > 2 && index.get(at)? & 0x40 != 0;
        at += if more { 4 } else { 2 };
        if version == 4 {
            // The name follows from the one before: how much to cut off, then what to add.
            let mut byte = *index.get(at)?;
            let mut cut = usize::from(byte & 127);
            while byte & 128 != 0 {
                at += 1;
                byte = *index.get(at)?;
                cut = (cut.checked_add(1)?.checked_mul(128)?) + usize::from(byte & 127);
            }
            at += 1;
            name.truncate(name.len().checked_sub(cut)?);
        } else {
            name.clear();
        }
        let len = index.get(at..)?.iter().position(|b| *b == 0)?;
        name.extend_from_slice(&index[at..at + len]);
        at += len;
        at = if version == 4 { at + 1 } else { start + (at - start + 8) / 8 * 8 };
        // A sparse index has one entry, ending in a slash, for a whole folder.
        let folder = name.strip_suffix(b"/").is_some_and(|dir| below(path, dir));
        found += usize::from(below(&name, path) || folder);
    }
    // What follows must be extensions up to the checksum, or the count was wrong.
    let end = index.len().checked_sub(hash)?;
    while at < end {
        // `link` says that more entries are in another file.
        if !index.get(at)?.is_ascii_alphabetic() || index.get(at..at + 4)? == b"link" {
            return None;
        }
        at = at.checked_add(8)?.checked_add(number(at + 4)?)?;
    }
    (at == end).then_some(found)
}

/// What would be lost with the repositories inside a folder, one line each, the ones at risk only.
pub fn at_risk(repos: &[PathBuf], base: &Path) -> Vec<String> {
    const MANY: usize = 40;
    let lines = |out: Option<Vec<u8>>| out.map(|o| o.iter().filter(|b| **b == b'\n').count());
    let mut warnings: Vec<String> = repos
        .iter()
        .take(MANY)
        .filter_map(|repo| {
            let name = repo.strip_prefix(base).ok().filter(|p| !p.as_os_str().is_empty());
            let name = name.map_or(String::new(), |p| format!(" {}", p.display()));
            if AS_ROOT.load(Relaxed) {
                return Some(format!("git{name}: a repository to check yourself"));
            }
            let unset = own_filters(repo);
            let git = |args: &[&str]| lines(run(repo, args, &unset));
            // Submodules are repositories of their own here.
            let changed = git(&["status", "--porcelain", "--ignore-submodules=dirty"]);
            let unpushed = git(&["rev-list", "--branches", "HEAD", "--not", "--remotes"])
                .or_else(|| git(&["rev-list", "--branches", "--not", "--remotes"]));
            let stashed = git(&["stash", "list"]);
            match (changed, unpushed, stashed) {
                (Some(0), Some(0), Some(0)) => None,
                (Some(c), Some(u), Some(s)) => {
                    let parts = [(c, "uncommitted files"), (u, "unpushed commits"), (s, "stash")];
                    let parts: Vec<_> =
                        parts.iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{what} {n}")).collect();
                    Some(format!("git{name}: {}", parts.join(" · ")))
                }
                _ => Some(format!("git{name}: state not readable")),
            }
        })
        .collect();
    if repos.len() > MANY {
        warnings.push(format!("{} more git repositories, not checked", repos.len() - MANY));
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-C"])
            .arg(dir)
            .args(args)
            .stdout(Stdio::null())
            .status();
        assert!(ok.unwrap().success());
    }

    #[test]
    fn tells_tracked_files_and_unpushed_work() {
        let t = tempfile::tempdir().unwrap();
        let repo = t.path().join("r");
        fs::create_dir_all(repo.join("build")).unwrap();
        fs::write(repo.join("build/kept.txt"), "x").unwrap();
        fs::create_dir(repo.join("target")).unwrap();
        fs::write(repo.join("target/out"), "x").unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["add", "build"]);
        git(&repo, &["commit", "-qm", "one"]);
        assert_eq!(tracked(&repo.join("build")), Some(1));
        assert_eq!(tracked(&repo.join("target")), Some(0));
        assert_eq!(at_risk(&[repo], t.path()), ["git r: uncommitted files 1 · unpushed commits 1"]);
    }

    #[test]
    fn reads_every_version_of_the_index_and_says_when_it_cannot() {
        let t = tempfile::tempdir().unwrap();
        let repo = t.path();
        for f in ["a/one", "a/two", "a/sub/three", "ab/x", "zoo"] {
            fs::create_dir_all(repo.join(f).parent().unwrap()).unwrap();
            fs::write(repo.join(f), "x").unwrap();
        }
        git(repo, &["init", "-q"]);
        for version in ["2", "3", "4"] {
            git(repo, &["add", "."]);
            git(repo, &["update-index", "--index-version", version]);
            assert_eq!(tracked(&repo.join("a")), Some(3), "{version}");
            assert_eq!(tracked(&repo.join("b")), Some(0), "{version}");
        }
        let index = fs::read(repo.join(".git/index")).unwrap();
        fs::write(repo.join(".git/index"), &index[..index.len() / 2]).unwrap();
        assert_eq!(tracked(&repo.join("a")), None);
        fs::rename(repo.join(".git"), repo.join(".hg")).unwrap();
        assert_eq!(tracked(&repo.join("a")), None);
    }

    #[test]
    fn a_repository_cannot_make_the_check_run_a_program() {
        let t = tempfile::tempdir().unwrap();
        let (repo, proof) = (t.path().join("r"), t.path().join("proof"));
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        fs::write(repo.join(".gitattributes"), "* filter=a=b\n").unwrap();
        fs::write(repo.join("f"), "one").unwrap();
        git(&repo, &["add", "."]);
        let program = format!("touch '{}'; cat", proof.display());
        for key in ["filter.a=b.clean", "core.fsmonitor", "gpg.program"] {
            git(&repo, &["config", key, &program]);
        }
        git(&repo, &["config", "log.showSignature", "true"]);
        // Same size and a new time: git has to read the file.
        fs::write(repo.join("f"), "two").unwrap();
        fs::File::open(repo.join("f")).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        assert!(!at_risk(std::slice::from_ref(&repo), t.path()).is_empty());
        assert!(!proof.exists());
        // The trap itself works.
        git(&repo, &["status"]);
        assert!(proof.exists());
    }
}
