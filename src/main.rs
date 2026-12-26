mod cli;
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

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, bail};

use crate::model::{age, human};

fn main() -> Result<ExitCode> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let first = args.first().and_then(|a| a.to_str());
    let terminal = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    walk::pool();
    raise_file_limit();
    leave_the_cloud_alone();
    match first {
        Some(root::ARG) => root::serve()?,
        Some("-h" | "--help") => println!("{}", help()),
        Some("-V" | "--version") => println!("sld {}", env!("CARGO_PKG_VERSION")),
        Some("-l" | "--list") => {
            let json = args.get(1).is_some_and(|a| a == "--json");
            if args.len() != 1 + usize::from(json) {
                bail!("expected --list [--json]");
            }
            list(config()?, json)?;
        }
        Some("help" | "list" | "inspect" | "delete" | "history") => return Ok(cli::run(args)),
        _ if !terminal => return Ok(cli::run(args)),
        None if args.is_empty() => screen(config()?, None)?,
        _ if args.len() == 1 && !first.is_some_and(|s| s.starts_with('-')) => {
            let path = PathBuf::from(&args[0]);
            let path = path.canonicalize().with_context(|| path.display().to_string())?;
            screen(config()?, Some(path))?;
        }
        _ => bail!("invalid arguments\n\n{}", help()),
    }
    Ok(ExitCode::SUCCESS)
}

fn home() -> Result<PathBuf> {
    Ok(PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?))
}

fn config() -> Result<config::Config> {
    let home = home()?;
    config::Config::load(&home, &home.join(".config/subline-disk/config.toml"))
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
    "sld help           JSON command reference for agents (also the default without a TTY)
sld list           list cleanup candidates as JSON
sld inspect PATH   measure a path as JSON
sld delete PATH    preview deletion as JSON, use --apply TOKEN to commit
sld history        list past deletions as JSON

sld                choose what to delete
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
    let mut items = scan::collect(config, |_| true)?;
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
