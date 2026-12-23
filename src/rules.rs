//! What sld knows about build outputs, caches and installed versions; the facts are in `rules/*.toml`.
//! A name alone is no proof: a rule for a build output asks for a file that shows what made the folder.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::glob;
use crate::model::{Item, Kind};

/// A folder that a tool makes inside a project. `rules/README.md` explains the fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Build {
    dirs: Vec<String>,
    beside: Vec<String>,
    inside: Vec<String>,
    by_name: bool,
    sources: Vec<String>,
    listed: Vec<String>,
    unlisted: String,
    holds: Vec<String>,
    holding: String,
    review: String,
    note: String,
    restore: String,
}

/// Paths in fixed places.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Place {
    pub paths: Vec<String>,
    pub review: String,
    pub keep_newest: usize,
    pub note: String,
    pub restore: String,
}

/// The content of one file, and of all of them together.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Rules {
    pub known_caches: Vec<String>,
    build: Vec<Build>,
    pub cache: Vec<Place>,
    pub installed: Vec<Place>,
}

/// Where two rules fit one folder, the first says what it is.
const FILES: &[(&str, &str)] = &[
    ("c-cpp.toml", include_str!("../rules/c-cpp.toml")),
    ("rust.toml", include_str!("../rules/rust.toml")),
    ("python.toml", include_str!("../rules/python.toml")),
    ("zig.toml", include_str!("../rules/zig.toml")),
    ("build-systems.toml", include_str!("../rules/build-systems.toml")),
    ("web.toml", include_str!("../rules/web.toml")),
    ("jvm.toml", include_str!("../rules/jvm.toml")),
    ("android.toml", include_str!("../rules/android.toml")),
    ("apple.toml", include_str!("../rules/apple.toml")),
    ("dart.toml", include_str!("../rules/dart.toml")),
    ("go.toml", include_str!("../rules/go.toml")),
    ("dotnet.toml", include_str!("../rules/dotnet.toml")),
    ("php.toml", include_str!("../rules/php.toml")),
    ("ruby.toml", include_str!("../rules/ruby.toml")),
    ("haskell.toml", include_str!("../rules/haskell.toml")),
    ("ocaml.toml", include_str!("../rules/ocaml.toml")),
    ("beam.toml", include_str!("../rules/beam.toml")),
    ("functional-web.toml", include_str!("../rules/functional-web.toml")),
    ("games.toml", include_str!("../rules/games.toml")),
    ("embedded.toml", include_str!("../rules/embedded.toml")),
    ("infrastructure.toml", include_str!("../rules/infrastructure.toml")),
    ("contracts.toml", include_str!("../rules/contracts.toml")),
    ("documents.toml", include_str!("../rules/documents.toml")),
    ("science.toml", include_str!("../rules/science.toml")),
    ("models.toml", include_str!("../rules/models.toml")),
    ("version-managers.toml", include_str!("../rules/version-managers.toml")),
    ("desktop.toml", include_str!("../rules/desktop.toml")),
    ("editors.toml", include_str!("../rules/editors.toml")),
];

pub static RULES: LazyLock<Rules> = LazyLock::new(|| {
    let mut all = Rules::default();
    for (name, text) in FILES {
        let one: Rules = toml::from_str(text).unwrap_or_else(|e| panic!("rules/{name}: {e}"));
        all.known_caches.extend(one.known_caches);
        all.build.extend(one.build);
        all.cache.extend(one.cache);
        all.installed.extend(one.installed);
    }
    all
});

impl Build {
    /// A rule that would offer folders without any proof is a mistake.
    pub fn check(&self) -> Result<()> {
        let about = if self.note.is_empty() { self.dirs.join(", ") } else { self.note.clone() };
        ensure!(!self.dirs.is_empty(), "build rule \"{about}\": `dirs` is missing");
        let names = || self.dirs.iter().flat_map(|d| d.split('/'));
        ensure!(
            names().all(|n| !["", ".", ".."].contains(&n)),
            "build rule \"{about}\": `dirs` takes names, not paths"
        );
        ensure!(
            self.by_name || !self.beside.is_empty() || !self.inside.is_empty(),
            "build rule \"{about}\": needs `beside`, `inside` or `by_name = true`"
        );
        let any_name = self.dirs.iter().any(|d| d.rsplit('/').next().is_some_and(|n| n.chars().all(|c| c == '*')));
        ensure!(
            !any_name || (!self.by_name && self.beside.is_empty()),
            "build rule \"{about}\": a folder of any name needs `inside` as its only proof"
        );
        Ok(())
    }

    /// The folder that holds the first part of the name, when the name fits.
    fn project<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        self.dirs.iter().find_map(|d| {
            let mut at = path;
            for part in d.rsplit('/') {
                if !glob::matches(part, &at.file_name()?.to_string_lossy()) {
                    return None;
                }
                at = at.parent()?;
            }
            Some(at)
        })
    }

    fn proves<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        let project = self.project(path)?;
        (self.by_name || any(path, &self.inside) || any(project, &self.beside)).then_some(project)
    }

    /// Why this one may not come back as it was.
    fn doubts(&self, project: &Path, path: &Path) -> Vec<String> {
        // The members of a workspace share the file of the folder above them.
        let listed = || project.ancestors().take(5).any(|a| any(a, &self.listed));
        let found = [
            (!self.review.is_empty(), &self.review),
            (!self.listed.is_empty() && !listed(), &self.unlisted),
            (any(path, &self.holds), &self.holding),
        ];
        found.into_iter().filter(|(applies, _)| *applies).map(|(_, why)| why.clone()).collect()
    }
}

/// Finds build outputs below `root`, by the rules in `own` first. Neither symlinks nor other filesystems are followed,
/// and nothing is searched inside a match.
pub fn builds(root: &Path, own: &[Build]) -> Vec<Item> {
    let mut found = vec![];
    if let Ok(meta) = fs::metadata(root) {
        search(root, own, meta.dev(), 0, &mut found);
    }
    found
}

fn search(dir: &Path, own: &[Build], dev: u64, depth: usize, found: &mut Vec<Item>) {
    if depth > 12 {
        return;
    }
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let (path, name) = (e.path(), e.file_name());
        match output(&path, own) {
            Some(item) => found.push(item),
            // Packages without a project beside them belong to an installed program, as does an Electron app.
            None if name == ".git" || name == "node_modules" => {}
            None if name == "app" && dir.ends_with("resources") => {}
            // A conda installation or environment: all that is in there is installed.
            None if path.join("conda-meta").is_dir() => {}
            None if e.metadata().is_ok_and(|m| m.dev() == dev) => search(&path, own, dev, depth + 1, found),
            None => {}
        }
    }
}

/// True when `at` has one of `names`, in which `*` matches within the last part.
fn any(at: &Path, names: &[String]) -> bool {
    names.iter().any(|n| {
        let path = at.join(n);
        if !n.contains('*') {
            return path.exists();
        }
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else { return false };
        let name = name.to_string_lossy();
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| glob::matches(&name, &e.file_name().to_string_lossy()))
    })
}

fn output(path: &Path, own: &[Build]) -> Option<Item> {
    // A repository of its own is somebody's work, also when a build ran right in it.
    if [".git", ".hg", ".svn", ".jj"].iter().any(|n| path.join(n).exists()) {
        return None;
    }
    let mut hits = own.iter().chain(&RULES.build).filter_map(|r| r.proves(path).map(|project| (r, project)));
    let (rule, project) = hits.next()?;
    // An in-source build has its files beside the sources: that folder is no output, whatever else fits.
    if any(path, &rule.sources) || hits.any(|(r, _)| any(path, &r.sources)) {
        return None;
    }
    let mut item = Item::new(path.into(), Kind::Build, true, rule.note.clone(), rule.restore.clone());
    item.warnings = rule.doubts(project, path);
    item.safe = item.warnings.is_empty();
    Some(item)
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
        let mut found: Vec<_> = builds(t.path(), &[])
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
        let found = builds(t.path(), &[]);
        assert_eq!(found.len(), 3);
        assert!(found.iter().all(|i| !i.safe && i.warnings.len() == 1));
    }

    #[test]
    fn every_rule_file_is_used() {
        let mut there: Vec<_> = fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/rules"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.ends_with(".toml"))
            .collect();
        let mut used: Vec<_> = FILES.iter().map(|(name, _)| *name).collect();
        there.sort();
        used.sort();
        assert_eq!(there, used, "add the file to FILES in src/rules.rs");
    }

    #[test]
    fn the_rules_that_come_along_are_sound() {
        let r = &*RULES;
        for b in &r.build {
            b.check().unwrap();
            assert!(!b.note.is_empty(), "{b:?}");
            assert_eq!(b.listed.is_empty(), b.unlisted.is_empty(), "{b:?}");
            assert_eq!(b.holds.is_empty(), b.holding.is_empty(), "{b:?}");
            // Without a way back there must be a warning.
            assert!(!b.restore.is_empty() || !b.review.is_empty(), "{b:?}");
        }
        let places: Vec<_> = r.cache.iter().chain(&r.installed).collect();
        assert!(places.iter().all(|p| !p.paths.is_empty() && !p.note.is_empty()));
        assert!(places.iter().flat_map(|p| &p.paths).all(|p| p.starts_with("~/") || p.starts_with("/var/")));
        assert!(r.installed.iter().all(|p| p.review.is_empty()));
    }

    /// Each project as its tool leaves it, with what is found, and `?` for what a person has to look at.
    #[test]
    fn projects_of_many_kinds() {
        for (files, expected) in [
            // One folder name, many tools.
            ("mix.exs mix.lock _build/dev/x deps/phoenix/mix.exs", "_build deps"),
            ("docs/conf.py docs/_build/html/index.html", "docs/_build"),
            ("dune-project _build/log", "_build"),
            ("plain/_build/x plain/out/x plain/site/x plain/public/x plain/vendor/x plain/bin/x plain/Library/x", ""),
            // Go keeps its dependencies in `vendor` as sources.
            ("go.mod vendor/modules.txt", ""),
            ("composer.json composer.lock vendor/autoload.php", "vendor"),
            ("composer.json vendor/autoload.php", "vendor?"),
            ("Gemfile Gemfile.lock vendor/bundle/ruby/x vendor/assets/logo.png", "vendor/bundle"),
            ("app/App.csproj app/bin/Debug/App.dll app/obj/project.assets.json", "app/bin? app/obj"),
            ("scripts/bin/tool", ""),
            // Games: what a person saved or made stays.
            ("ProjectSettings/ProjectVersion.txt Library/x Temp/x Assets/x UserSettings/x", "Library Temp"),
            ("G.uproject Intermediate/x DerivedDataCache/x Saved/x Content/x", "DerivedDataCache Intermediate"),
            ("project.godot .godot/imported/x", ".godot"),
            // Web.
            ("astro.config.mjs .astro/x public/logo.svg src/x", ".astro"),
            ("gatsby-config.js .cache/x public/index.html", ".cache public"),
            ("hugo.toml public/index.html static/x resources/_gen/x", "public resources/_gen"),
            ("package.json .turbo/config.json", ".turbo?"),
            ("package.json yarn.lock .yarn/cache/x.zip .yarn/releases/yarn.cjs", ".yarn/cache"),
            // Phones.
            ("Package.swift .build/x", ".build"),
            ("settings.gradle.kts app/build.gradle.kts app/build/x app/.cxx/x .gradle/x", ".gradle app/.cxx app/build"),
            // Infrastructure: state is not a cache.
            ("main.tf .terraform/providers/x terraform.tfstate.d/dev/x", ".terraform"),
            ("terragrunt.hcl .terragrunt-cache/x", ".terragrunt-cache?"),
            // Hardware and images.
            ("platformio.ini .pio/build/x", ".pio"),
            ("a.xpr a.cache/x a.runs/x a.srcs/x", "a.cache a.runs?"),
            (
                "build/conf/bblayers.conf build/tmp/x build/sstate-cache/x build/cache/x",
                "build/sstate-cache build/tmp?",
            ),
            // Science.
            ("main.nf work/ab/x", "work?"),
            ("pixi.toml pixi.lock .pixi/envs/x .pixi/config.toml", ".pixi/envs"),
            ("miniconda3/conda-meta/history miniconda3/lib/__pycache__/x", ""),
            ("train.py wandb/latest-run/x", "wandb?"),
            // Any name.
            ("my-env/pyvenv.cfg requirements-dev.txt", "my-env"),
            ("rust-out/.rustc_info.json", "rust-out"),
        ] {
            let t = tempfile::tempdir().unwrap();
            for f in files.split(' ') {
                let p = t.path().join(f);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, "x").unwrap();
            }
            let name = |i: &Item| i.path.strip_prefix(t.path()).unwrap().display().to_string();
            let mark = |i: &Item| name(i) + if i.safe { "" } else { "?" };
            let mut found: Vec<_> = builds(t.path(), &[]).iter().map(mark).collect();
            found.sort();
            assert_eq!(found.join(" "), expected, "{files}");
        }
    }
}
