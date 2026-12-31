//! One JSON reply per invocation, including on failure. No terminal, prompts or sudo.
use std::collections::hash_map::DefaultHasher;
use std::ffi::OsString;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use anyhow::Context;
use serde_json::{Value, json};

use crate::held::Held;
use crate::model::{Item, Kind};
use crate::remove::{self, Allowed};
use crate::{config, home, root, scan, state, walk};

const LIMIT: usize = 50;

struct Error {
    exit: u8,
    code: &'static str,
    message: String,
    freed: Option<u64>,
}

impl Error {
    fn usage(message: impl Into<String>) -> Self {
        Self { exit: 2, code: "usage", message: message.into(), freed: None }
    }

    fn refused(code: &'static str, message: impl Into<String>) -> Self {
        Self { exit: 3, code, message: message.into(), freed: None }
    }
}

impl From<anyhow::Error> for Error {
    fn from(e: anyhow::Error) -> Self {
        Self { exit: 1, code: "runtime", message: format!("{e:#}"), freed: None }
    }
}

type Result<T> = std::result::Result<T, Error>;

pub fn run(args: Vec<OsString>) -> ExitCode {
    root::disable();
    let args = args.iter().map(|s| s.to_str()).collect::<Option<Vec<_>>>();
    let (command, result) = match args.as_deref() {
        None => ("", Err(Error::usage("arguments must be UTF-8"))),
        Some([]) => ("help", Ok(help())),
        Some([name, rest @ ..]) => (*name, dispatch(name, rest)),
    };
    let (exit, reply) = match result {
        Ok(data) => (0, json!({"version":1, "command":command, "ok":true, "data":data})),
        Err(e) => {
            let mut error = json!({"code":e.code, "message":e.message});
            if let Some(bytes) = e.freed {
                error["freed_bytes"] = json!(bytes);
            }
            (e.exit, json!({"version":1, "command":command, "ok":false, "error":error}))
        }
    };
    if let Err(e) = writeln!(io::stdout().lock(), "{reply}")
        && e.kind() != io::ErrorKind::BrokenPipe
    {
        return ExitCode::FAILURE;
    }
    ExitCode::from(exit)
}

fn help() -> Value {
    json!({
        "sld":env!("CARGO_PKG_VERSION"),
        "commands":[
            "list [--under PATH] [--kind KIND] [--safe] [--system] [--limit N] [--offset N]",
            "inspect PATH [--limit N] [--offset N]",
            "history [--limit N] [--offset N]",
            "health",
            "benchmarks [--limit N] [--offset N]",
            "delete PATH",
            "delete PATH --apply TOKEN"
        ],
        "kinds":["build","cache","installed","stray","extra","system"],
        "list":"Largest first. --system includes system probes if configured. --safe selects unblocked candidates.",
        "inspect":"One level with recursive sizes. Small files are grouped.",
        "history":"Newest deletions first.",
        "health":"Read SMART without sudo and save comparable counters. Check data.problem and each device's status and problem.",
        "benchmarks":"Saved measurements, newest first. Reading history never runs a benchmark.",
        "delete":"Preview one safe candidate using its absolute path. Only --apply with the preview token deletes permanently.",
        "pagination":"Read data.items and pass data.next_offset to --offset until null. Each call scans again.",
        "default_limit":LIMIT,
        "units":{"size":"bytes","time":"unix_seconds","changed":"unix_seconds"},
        "exit":{"0":"success","1":"runtime","2":"usage","3":"refused"}
    })
}

fn dispatch(command: &str, args: &[&str]) -> Result<Value> {
    match (command, args) {
        ("help", []) => Ok(help()),
        ("health", []) => Ok(json!(crate::health::check(&home()?, false, None))),
        ("benchmarks", args) => {
            let options = Options::parse(args, false)?;
            let runs = crate::benchmark::load(&home()?)?;
            Ok(options.page(&runs, |run| json!(run)))
        }
        ("list", args) => list(Options::parse(args, true)?),
        ("history", args) => {
            let options = Options::parse(args, false)?;
            let removed = state::State::load(&home()?).removed().context("cannot read history")?;
            Ok(options.page(&removed, |r| json!(r)))
        }
        ("inspect", [path, rest @ ..]) if !path.starts_with('-') => {
            inspect(Path::new(path), Options::parse(rest, false)?)
        }
        ("delete", [path]) => delete(Path::new(path), None),
        ("delete", [path, "--apply", token]) if !token.is_empty() => delete(Path::new(path), Some(token)),
        _ => Err(Error::usage("invalid command or arguments, see sld help")),
    }
}

#[derive(Default)]
struct Options {
    limit: Option<usize>,
    offset: Option<usize>,
    under: Option<PathBuf>,
    kind: Option<Kind>,
    safe: bool,
    system: bool,
}

impl Options {
    fn parse(mut args: &[&str], list: bool) -> Result<Self> {
        let mut o = Self::default();
        while let Some((&flag, rest)) = args.split_first() {
            args = rest;
            let mut value = || {
                let Some((&v, rest)) = args.split_first() else {
                    return Err(Error::usage(format!("missing value for {flag}")));
                };
                args = rest;
                Ok(v)
            };
            match flag {
                "--limit" if o.limit.is_none() => {
                    o.limit = Some(
                        value()?
                            .parse()
                            .ok()
                            .filter(|&n| n > 0)
                            .ok_or_else(|| Error::usage("--limit requires a positive integer"))?,
                    );
                }
                "--offset" if o.offset.is_none() => {
                    o.offset =
                        Some(value()?.parse().map_err(|_| Error::usage("--offset requires a nonnegative integer"))?);
                }
                "--safe" if list && !o.safe => o.safe = true,
                "--system" if list && !o.system => o.system = true,
                "--kind" if list && o.kind.is_none() => {
                    o.kind = Some(
                        serde_json::from_value::<Kind>(json!(value()?))
                            .ok()
                            .filter(|k| *k != Kind::Picked)
                            .ok_or_else(|| Error::usage("unknown kind, see sld help"))?,
                    );
                }
                "--under" if list && o.under.is_none() => {
                    let path = value()?;
                    if path.is_empty() || path.starts_with('-') {
                        return Err(Error::usage("--under requires a path"));
                    }
                    o.under =
                        Some(Path::new(path).canonicalize().with_context(|| format!("cannot resolve --under {path}"))?);
                }
                _ => return Err(Error::usage(format!("unexpected or repeated option: {flag}"))),
            }
        }
        Ok(o)
    }

    fn page<T>(&self, rows: &[T], render: impl Fn(&T) -> Value) -> Value {
        let start = self.offset.unwrap_or(0).min(rows.len());
        let end = start.saturating_add(self.limit.unwrap_or(LIMIT)).min(rows.len());
        let items: Vec<_> = rows[start..end].iter().map(render).collect();
        json!({"total":rows.len(), "next_offset":(end < rows.len()).then_some(end), "items":items})
    }
}

fn inspect(path: &Path, options: Options) -> Result<Value> {
    let path = std::path::absolute(path).context("cannot resolve path")?;
    let node = walk::walk(&path, &Default::default(), &AtomicBool::new(false), &|_| Default::default())
        .with_context(|| format!("cannot measure {}", path.display()))?
        .node;
    let denied = node.has_denied();
    let mut page = options.page(&node.children, |child| {
        json!({
            "name":child.name, "type":child.is, "size":child.size, "files":child.files, "changed":child.changed
        })
    });
    page["path"] = json!(node.name);
    page["type"] = json!(node.is);
    page["size"] = json!(node.size);
    page["files"] = json!(node.files);
    page["changed"] = json!(node.changed);
    page["has_denied"] = json!(denied);
    Ok(page)
}

fn blocked(item: &Item, allowed: &Allowed) -> Option<&'static str> {
    if !item.deletes() {
        Some("system_command")
    } else if matches!(item.kind, Kind::Cache | Kind::Installed) && !item.path.starts_with(&allowed.home) {
        Some("system_path")
    } else if item.root {
        Some("needs_root")
    } else if item.in_use {
        Some("in_use")
    } else if !item.safe {
        Some("review")
    } else if item.path.to_str().is_none_or(|p| p.contains(['\r', '\n'])) {
        Some("unsupported_path")
    } else if item.id.is_none() || remove::check(&item.path, allowed).is_err() {
        Some("protected")
    } else {
        None
    }
}

fn summary(item: &Item, blocked: Option<&str>) -> Value {
    json!({
        "path":item.path.to_string_lossy(), "kind":item.kind, "size":item.size, "files":item.files,
        "changed":item.changed, "safe":item.safe, "blocked":blocked, "note":item.note,
        "warnings":item.warnings, "restore":item.restore
    })
}

fn list(mut options: Options) -> Result<Value> {
    let mut config = config()?;
    config.system &= options.system || options.kind == Some(Kind::System);
    let allowed = config.allowed();
    let under = options.under.take();
    let kind = options.kind;
    let items = scan::collect(config, move |item| {
        kind.is_none_or(|k| item.kind == k)
            && under.as_ref().is_none_or(|base| scan::real(&item.path).starts_with(base))
    })?;
    let rows: Vec<_> = items
        .iter()
        .map(|i| (i, blocked(i, &allowed)))
        .filter(|(_, reason)| !options.safe || reason.is_none())
        .collect();
    Ok(options.page(&rows, |(item, reason)| summary(item, *reason)))
}

fn delete(path: &Path, apply: Option<&str>) -> Result<Value> {
    if !path.is_absolute() {
        return Err(Error::usage("delete requires an absolute path from list"));
    }
    let mut config = config()?;
    config.system = false;
    let allowed = config.allowed();
    let requested = path.to_owned();
    let item = scan::collect(config, move |item| item.path == requested)?
        .pop()
        .ok_or_else(|| Error::refused("not_candidate", "no matching cleanup candidate"))?;
    if let Some(reason) = blocked(&item, &allowed) {
        return Err(Error::refused(reason, "candidate is blocked, see sld list"));
    }

    // A change detector across invocations, not an authorization credential.
    let mut hasher = DefaultHasher::new();
    (&item.path, item.id, item.kind, item.changed, item.files, item.size).hash(&mut hasher);
    let token = format!("{:016x}", hasher.finish());
    if apply.is_some_and(|expected| token != expected) {
        return Err(Error::refused("stale", "candidate changed or token invalid, preview again"));
    }
    let target = remove::prepare(path, item.id, &allowed, &Held::now())
        .map_err(|e| Error::refused("protected", e.to_string()))?;
    if apply.is_none() {
        return Ok(json!({"dry_run":true, "item":summary(&item, None), "token":token}));
    }

    let freed = std::cell::Cell::new(0);
    let add = |n| freed.set(freed.get() + n);
    let done = target.remove(&add, &AtomicBool::new(false));
    let bytes = freed.get();
    let recorded = (done.is_ok() || bytes > 0) && state::State::load(&allowed.home).record(path, bytes).is_ok();
    done.map_err(|e| Error { exit: 1, code: "delete_failed", message: format!("{e:#}"), freed: Some(bytes) })?;
    Ok(json!({"dry_run":false, "path":path, "freed_bytes":bytes, "recorded":recorded}))
}
