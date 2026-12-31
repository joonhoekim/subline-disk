//! Work that needs root: this program runs itself through sudo, with one request on stdin and replies on stdout.
//! Checks run again on that side. Closing its stdin stops it, also when the screen dies.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering::Relaxed};
use std::time::Duration;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::held::Held;
use crate::model::Item;
use crate::remove::{self, Allowed};
use crate::scan::{self, Measured};
use crate::walk::Node;
use crate::{git, glob, rules};

pub const ARG: &str = "__as-root";

#[derive(Serialize, Deserialize)]
enum Request {
    /// The flag asks for git warnings too.
    Measure(Vec<PathBuf>, bool),
    /// With the rules of the configuration.
    Builds(PathBuf, Vec<rules::Build>),
    Glob(PathBuf),
    Held,
    Remove {
        path: PathBuf,
        id: Option<(u64, u64)>,
        allowed: Allowed,
    },
}

#[derive(Serialize, Deserialize)]
enum Reply {
    Measured(PathBuf, Box<Measured>),
    Items(Vec<Item>),
    /// With the time of the last change.
    Paths(Vec<(PathBuf, i64)>),
    Held(Held),
    Freed(u64),
    Failed(String),
    Done,
}

/// 0: not asked yet, 1: sudo works without a password now, 2: it does not.
static READY: AtomicU8 = AtomicU8::new(0);

/// What went wrong where no caller could say so.
static TROUBLE: Mutex<Option<String>> = Mutex::new(None);

pub fn trouble() -> Option<String> {
    TROUBLE.lock().unwrap().take()
}

/// Agent commands run with the caller's access, even if sudo has cached credentials.
pub fn disable() {
    READY.store(2, Relaxed);
}

/// For requests of a scan: without a password they find nothing, which the screen says by itself.
fn ask(request: &Request, cancel: &AtomicBool, on: &mut dyn FnMut(Reply)) {
    if !ready() {
        return;
    }
    if let Err(e) = call(request, cancel, on)
        && !cancel.load(Relaxed)
    {
        *TROUBLE.lock().unwrap() = Some(format!("sudo: {e:#}"));
    }
}

/// Asks sudo once, and only when something needs it: a refused sudo is logged and may be mailed to the admin.
pub fn ready() -> bool {
    if READY.load(Relaxed) == 0 {
        let ok = !cfg!(test)
            && Command::new("sudo")
                .args(["-n", "true"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
        READY.store(if ok { 1 } else { 2 }, Relaxed);
    }
    READY.load(Relaxed) == 1
}

/// True when sudo already answered that it works, without asking it now.
pub fn open() -> bool {
    READY.load(Relaxed) == 1
}

/// True when sudo was found to need a password.
pub fn locked() -> bool {
    READY.load(Relaxed) == 2
}

/// Lets sudo ask for the password on the terminal, which the caller has given back.
pub fn authenticate() -> bool {
    Command::new("sudo").arg("-v").status().is_ok_and(|s| s.success())
}

pub fn unlock() -> bool {
    let ok = authenticate();
    READY.store(if ok { 1 } else { 2 }, Relaxed);
    ok
}

fn call(request: &Request, cancel: &AtomicBool, on: &mut dyn FnMut(Reply)) -> Result<()> {
    if !ready() {
        bail!("needs root; press S");
    }
    let mut child = Command::new("sudo")
        .arg("-n")
        .arg(std::env::current_exe()?)
        .arg(ARG)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().expect("piped");
    writeln!(stdin, "{}", serde_json::to_string(request)?)?;
    let out = BufReader::new(child.stdout.take().expect("piped"));
    let (over, mut result) = (AtomicBool::new(false), None);
    std::thread::scope(|s| {
        s.spawn(|| {
            // Dropping stdin tells the other side to stop.
            let _open = stdin;
            while !over.load(Relaxed) && !cancel.load(Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        for line in out.lines().map_while(Result::ok) {
            match serde_json::from_str(&line) {
                Ok(Reply::Done) => result = Some(Ok(())),
                Ok(Reply::Failed(why)) => result = Some(Err(anyhow::anyhow!(why))),
                Ok(reply) => on(reply),
                Err(e) => {
                    result = Some(Err(e.into()));
                    break;
                }
            }
        }
        over.store(true, Relaxed);
    });
    child.wait()?;
    result.unwrap_or_else(|| bail!("could not run through sudo"))
}

pub fn measure(paths: &[PathBuf], risks: bool, cancel: &AtomicBool) -> HashMap<PathBuf, Measured> {
    let mut found = HashMap::new();
    // A name that is no text cannot be sent, and must not stop the others.
    let paths: Vec<_> = paths.iter().filter(|p| p.to_str().is_some()).cloned().collect();
    ask(&Request::Measure(paths, risks), cancel, &mut |r| {
        if let Reply::Measured(path, m) = r {
            found.insert(path, *m);
        }
    });
    found
}

/// For `walk::walk`: the trees only.
pub fn trees(paths: &[PathBuf], cancel: &AtomicBool) -> HashMap<PathBuf, Node> {
    measure(paths, false, cancel).into_iter().map(|(p, m)| (p, m.node)).collect()
}

pub fn builds(dir: &Path, own: &[rules::Build]) -> Vec<Item> {
    let mut found = vec![];
    ask(&Request::Builds(dir.into(), own.to_vec()), &AtomicBool::new(false), &mut |r| {
        if let Reply::Items(items) = r {
            found = items;
        }
    });
    found
}

pub fn glob(pattern: &Path) -> Vec<(PathBuf, i64)> {
    let mut found = vec![];
    ask(&Request::Glob(pattern.into()), &AtomicBool::new(false), &mut |r| {
        if let Reply::Paths(paths) = r {
            found = paths;
        }
    });
    found
}

pub fn held() -> Held {
    let mut held = Held::default();
    ask(&Request::Held, &AtomicBool::new(false), &mut |r| {
        if let Reply::Held(h) = r {
            held = h;
        }
    });
    held
}

pub fn remove(item: &Item, allowed: &Allowed, freed: &dyn Fn(u64), cancel: &AtomicBool) -> Result<()> {
    let request = Request::Remove { path: item.path.clone(), id: item.id, allowed: allowed.clone() };
    call(&request, cancel, &mut |r| {
        if let Reply::Freed(n) = r {
            freed(n);
        }
    })
}

/// The other side: serves one request.
pub fn serve() -> Result<()> {
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    git::AS_ROOT.store(true, Relaxed);
    let text = |p: &Path| p.to_str().is_some();
    let request: Request = serde_json::from_str(&line)?;
    let cancel: &'static AtomicBool = Box::leak(Box::default());
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        cancel.store(true, Relaxed);
    });
    let say = |r: Reply| {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{}", serde_json::to_string(&r).unwrap_or_default());
    };
    let done = match request {
        Request::Measure(paths, risks) => {
            for path in paths {
                if let Some(mut m) = scan::measure(&path, risks, cancel, &|_| HashMap::new()) {
                    // The reader takes only so many levels.
                    m.node.cut(40);
                    say(Reply::Measured(path, Box::new(m)));
                }
            }
            Ok(())
        }
        Request::Builds(dir, own) => {
            let mut items = rules::builds(&dir, &own);
            items.retain(|i| text(&i.path));
            say(Reply::Items(items));
            Ok(())
        }
        Request::Glob(pattern) => {
            let paths = glob::glob(&pattern).into_iter().filter(|p| text(p));
            say(Reply::Paths(paths.filter_map(|p| scan::changed(&p).map(|t| (p, t))).collect()));
            Ok(())
        }
        Request::Held => {
            say(Reply::Held(Held::now().lossy()));
            Ok(())
        }
        Request::Remove { path, id, allowed } => {
            remove::remove(&path, id, &allowed, &Held::now(), &|n| say(Reply::Freed(n)), cancel)
        }
    };
    say(done.map_or_else(|e| Reply::Failed(format!("{e:#}")), |()| Reply::Done));
    Ok(())
}
