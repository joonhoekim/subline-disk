//! Build outputs by ecosystem. A name alone is no proof: every rule asks for a file that shows what made the folder.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use crate::model::{Item, Kind};

struct Rule {
    dir: &'static str,
    /// Any one of these beside the folder…
    beside: &'static [&'static str],
    /// …or inside it. With both lists empty the name is enough.
    inside: &'static [&'static str],
    what: &'static str,
    restore: &'static str,
}

const fn rule(
    dir: &'static str,
    beside: &'static [&'static str],
    inside: &'static [&'static str],
    what: &'static str,
    restore: &'static str,
) -> Rule {
    Rule { dir, beside, inside, what, restore }
}

const NPM: &[&str] = &["package.json"];
const GRADLE: &[&str] = &["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"];

const RULES: &[Rule] = &[
    rule("target", &["Cargo.toml"], &[".rustc_info.json"], "Rust build", "cargo build"),
    rule("target", &["pom.xml"], &[], "Maven build", "mvn package"),
    rule("target", &["build.sbt"], &[], "sbt build", "sbt compile"),
    rule("node_modules", &["package.json"], &[], "Node dependencies", "npm · pnpm · yarn install"),
    rule(".next", NPM, &[], "Next.js build", "next build"),
    rule(".nuxt", NPM, &[], "Nuxt build", "nuxt build"),
    rule(".svelte-kit", NPM, &[], "SvelteKit build", "vite build"),
    rule(".angular", NPM, &[], "Angular cache", "ng build"),
    rule(".turbo", NPM, &[], "Turborepo cache", "turbo run build"),
    rule(".parcel-cache", NPM, &[], "Parcel cache", "parcel build"),
    rule(".venv", &[], &["pyvenv.cfg"], "Python virtual environment", "uv sync · pip install"),
    rule("venv", &[], &["pyvenv.cfg"], "Python virtual environment", "uv sync · pip install"),
    rule("__pycache__", &[], &[], "Python bytecode", "python"),
    rule(".pytest_cache", &[], &["CACHEDIR.TAG"], "pytest cache", "pytest"),
    rule(".mypy_cache", &[], &["CACHEDIR.TAG"], "mypy cache", "mypy"),
    rule(".ruff_cache", &[], &["CACHEDIR.TAG"], "ruff cache", "ruff check"),
    rule(".tox", &["tox.ini", "pyproject.toml", "setup.cfg"], &[], "tox environments", "tox"),
    rule("build", &[], &["CMakeCache.txt"], "CMake build", "cmake --build"),
    rule("build", GRADLE, &[], "Gradle build", "gradle build"),
    rule("build", &["pubspec.yaml"], &[], "Flutter build", "flutter build"),
    rule(".gradle", GRADLE, &[], "Gradle cache", "gradle build"),
    rule(".dart_tool", &["pubspec.yaml"], &[], "Dart cache", "dart pub get"),
    rule("Pods", &["Podfile"], &[], "CocoaPods dependencies", "pod install"),
    rule("zig-cache", &["build.zig"], &[], "Zig cache", "zig build"),
    rule(".zig-cache", &["build.zig"], &[], "Zig cache", "zig build"),
    rule("zig-out", &["build.zig"], &[], "Zig build", "zig build"),
    rule("dist-newstyle", &["cabal.project"], &["cache"], "Cabal build", "cabal build"),
    rule(".stack-work", &["stack.yaml"], &[], "Stack build", "stack build"),
    rule("_build", &["mix.exs"], &[], "Mix build", "mix compile"),
    rule("deps", &["mix.exs"], &[], "Mix dependencies", "mix deps.get"),
    rule("obj", &[], &["project.assets.json"], ".NET build", "dotnet build"),
    rule(".terraform", &[], &["providers"], "Terraform providers", "terraform init"),
];

const LOCKS: &[&str] =
    &["package-lock.json", "npm-shrinkwrap.json", "yarn.lock", "pnpm-lock.yaml", "bun.lock", "bun.lockb", "deno.lock"];
const PYTHON: &[&str] =
    &["pyproject.toml", "requirements.txt", "uv.lock", "Pipfile", "setup.py", "setup.cfg", "environment.yml"];

/// Finds build outputs below `root`. Neither symlinks nor other filesystems are followed, and nothing is searched
/// inside a match.
pub fn builds(root: &Path) -> Vec<Item> {
    let mut found = vec![];
    if let Ok(meta) = fs::metadata(root) {
        search(root, meta.dev(), 0, &mut found);
    }
    found
}

fn search(dir: &Path, dev: u64, depth: usize, found: &mut Vec<Item>) {
    if depth > 12 {
        return;
    }
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let (path, name) = (e.path(), e.file_name());
        match output(dir, &path, &name.to_string_lossy()) {
            Some(item) => found.push(item),
            // Packages without a project beside them belong to an installed program, as does an Electron app.
            None if name == ".git" || name == "node_modules" => {}
            None if name == "app" && dir.ends_with("resources") => {}
            None if e.metadata().is_ok_and(|m| m.dev() == dev) => search(&path, dev, depth + 1, found),
            None => {}
        }
    }
}

fn any(at: &Path, names: &[&str]) -> bool {
    names.iter().any(|n| at.join(n).exists())
}

fn output(dir: &Path, path: &Path, name: &str) -> Option<Item> {
    // A repository of its own is somebody's work, also when a build ran right in it.
    if any(path, &[".git", ".hg", ".svn", ".jj"]) {
        return None;
    }
    // Meson and CMake build folders have any name.
    if path.join("meson-info/meson-info.json").exists() {
        return Some(Item::new(path.into(), Kind::Build, true, "Meson build", "meson setup · ninja"));
    }
    let r = RULES.iter().find(|r| {
        r.dir == name && ((r.beside.is_empty() && r.inside.is_empty()) || any(dir, r.beside) || any(path, r.inside))
    });
    // An in-source CMake build has its cache beside the sources: that folder is no output.
    if path.join("CMakeCache.txt").exists() {
        return (!path.join("CMakeLists.txt").exists())
            .then(|| Item::new(path.into(), Kind::Build, true, "CMake build", "cmake --build"));
    }
    let r = r?;
    let mut item = Item::new(path.into(), Kind::Build, true, r.what, r.restore);
    if let Some(why) = doubt(dir, path, r.dir) {
        item.safe = false;
        item.warnings.push(why.into());
    }
    Some(item)
}

/// Why this one may not come back as it was.
fn doubt(dir: &Path, path: &Path, rule: &str) -> Option<&'static str> {
    // The members of a workspace share the file of the folder above them.
    let listed = |names| dir.ancestors().take(5).any(|a| any(a, names));
    match rule {
        "node_modules" if !listed(LOCKS) => Some("no lockfile: other versions may come back"),
        ".venv" | "venv" if !listed(PYTHON) => Some("no list of the installed packages beside it"),
        // Without it, the next `apply` would go to the default workspace.
        ".terraform" if path.join("environment").exists() => Some("holds the selected Terraform workspace"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_without_its_evidence_is_not_an_output() {
        let t = tempfile::tempdir().unwrap();
        let make = |files: &[&str]| {
            for f in files {
                let p = t.path().join(f);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, "x").unwrap();
            }
        };
        make(&["rust/Cargo.toml", "rust/target/debug/x", "rust/src/target/mod.rs"]);
        make(&[
            "web/package.json",
            "web/yarn.lock",
            "web/node_modules/a/package.json",
            "web/node_modules/a/node_modules/b/i.js",
        ]);
        make(&[
            "docs/build/chapter.md",
            "c/build/CMakeCache.txt",
            "insource/CMakeCache.txt",
            "insource/CMakeLists.txt",
        ]);
        make(&["mesa/build-dbg/meson-info/meson-info.json", "mesa/build-support/conftest.py"]);
        make(&["py/.venv/pyvenv.cfg", "py/pyproject.toml", "repo/.git/HEAD", "repo/CMakeCache.txt"]);
        make(&["source/build/CMakeCache.txt", "source/build/CMakeLists.txt"]);
        make(&["code/resources/app/package.json", "code/resources/app/node_modules/a/x"]);
        make(&["node/lib/node_modules/npm/package.json", "node/lib/node_modules/npm/node_modules/a/x"]);
        let mut found: Vec<_> = builds(t.path())
            .into_iter()
            .map(|i| i.path.strip_prefix(t.path()).unwrap().display().to_string())
            .collect();
        found.sort();
        assert_eq!(found, ["c/build", "mesa/build-dbg", "py/.venv", "rust/target", "web/node_modules"]);
    }

    #[test]
    fn what_may_not_come_back_the_same_is_for_review() {
        let t = tempfile::tempdir().unwrap();
        for f in [
            "a/package.json",
            "a/node_modules/x",
            "b/venv/pyvenv.cfg",
            "c/.terraform/providers",
            "c/.terraform/environment",
        ] {
            let p = t.path().join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, "x").unwrap();
        }
        let found = builds(t.path());
        assert_eq!(found.len(), 3);
        assert!(found.iter().all(|i| !i.safe && i.warnings.len() == 1));
    }
}
