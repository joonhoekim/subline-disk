mod config;
mod git;
mod glob;
mod held;
mod model;
mod remove;
mod root;
mod rules;
mod scan;
mod state;
mod system;
mod ui;
mod walk;

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Context, Result, bail};

use crate::model::{Item, age, human};

fn main() -> Result<()> {
    // Any file name is allowed in an argument.
    let args: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    walk::pool();
    raise_file_limit();
    leave_the_cloud_alone();
    if args.first().is_some_and(|a| a == root::ARG) {
        return root::serve();
    }
    let home = PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?);
    let config = config::Config::load(&home, &home.join(".config/subline-disk/config.toml"))?;
    match args.first().map(String::as_str) {
        None => screen(config, None),
        Some("-l" | "--list") => list(config, args.get(1).is_some_and(|a| a == "--json")),
        Some("-h" | "--help") => {
            println!("{}", help());
            Ok(())
        }
        Some("-V" | "--version") => {
            println!("sld {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(path) if !path.starts_with('-') => {
            let path = PathBuf::from(path).canonicalize().with_context(|| path.to_owned())?;
            screen(config, Some(path))
        }
        Some(other) => bail!("{}: {other}\n\n{}", "unknown option", help()),
    }
}

/// Deleting holds one open folder for each level it goes down, and macOS allows 256 by default.
fn raise_file_limit() {
    use rustix::process::{Resource, getrlimit, setrlimit};
    let mut limit = getrlimit(Resource::Nofile);
    limit.current = Some(limit.maximum.unwrap_or(u64::MAX).min(10240));
    let _ = setrlimit(Resource::Nofile, limit);
}

/// Files that only iCloud holds take no space, and looking into their folder must not download them.
fn leave_the_cloud_alone() {
    #[cfg(target_os = "macos")]
    {
        // From sys/resource.h.
        const MATERIALIZE_DATALESS_FILES: i32 = 3;
        const PROCESS: i32 = 0;
        const OFF: i32 = 1;
        unsafe extern "C" {
            safe fn setiopolicy_np(kind: i32, scope: i32, policy: i32) -> i32;
        }
        setiopolicy_np(MATERIALIZE_DATALESS_FILES, PROCESS, OFF);
    }
}

fn help() -> &'static str {
    "sld                choose what to delete
sld PATH           look at what fills PATH
sld --list         print the candidates; deletes nothing
sld --list --json  the same as JSON

Configuration: ~/.config/subline-disk/config.toml
History:       ~/.local/state/subline-disk/"
}

fn screen(config: config::Config, look_at: Option<PathBuf>) -> Result<()> {
    let home = config.home.clone();
    let freed = ratatui::run(|terminal| ui::App::new(config, look_at).run(terminal))?;
    if freed > 0 {
        let free = human(ui::Disk::of(&home).free);
        println!("{} freed, {free} free now", human(freed));
    }
    Ok(())
}

fn list(config: config::Config, json: bool) -> Result<()> {
    use std::io::Write;
    let home = config.home.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let before = state::State::load(&home).earlier().map(|d| d.sizes.clone().into_iter().collect::<HashMap<_, _>>());
    scan::start(config, before.unwrap_or_default(), tx, Default::default());
    let mut items: Vec<Item> =
        rx.into_iter().filter_map(|m| if let scan::Msg::Measured(i) = m { Some(*i) } else { None }).collect();
    items.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));
    if let Some(why) = root::trouble() {
        eprintln!("{why}");
    }
    // A reader such as `head` may close the pipe early.
    let mut out = std::io::stdout().lock();
    if json {
        // A name that is no text would fail the whole output.
        for i in &mut items {
            i.path = i.path.to_string_lossy().into_owned().into();
        }
        let _ = writeln!(out, "{}", serde_json::to_string_pretty(&items)?);
        return Ok(());
    }
    for i in items {
        let state = match (i.in_use, i.safe) {
            (true, _) => "in use",
            (_, true) => "safe",
            _ => "review",
        };
        let age = if i.changed > 0 { age(i.changed) } else { "-".into() };
        let note = [vec![i.note], i.warnings].concat().join("; ");
        let path = model::short(&home, &i.path);
        if writeln!(out, "{:>6}\t{age}\t{state}\t{path}\t{note}", human(i.size.unwrap_or(0))).is_err() {
            break;
        }
    }
    Ok(())
}
