use std::fs::{self, OpenOptions, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use crate::{command::Process, tools::Tool};
use anyhow::{Context, Result, bail, ensure};
use rustix::fs::{Access, access, statvfs};
use serde_json::Value;

use super::{Job, Measurement, Settings};

#[cfg(target_os = "linux")]
const ENGINE: &str = "libaio";
#[cfg(target_os = "macos")]
const ENGINE: &str = "posixaio";
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const ENGINE: &str = "";
const FILE: &str = "workload";
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const JOB_TIMEOUT: Duration = Duration::from_secs(600);

pub(super) fn preflight(target: &Path, settings: Settings, fio: Option<&Path>) -> Result<PathBuf> {
    check(target, settings, fio, &AtomicBool::new(false)).map(|(path, _)| path)
}

fn check(target: &Path, settings: Settings, fio: Option<&Path>, cancel: &AtomicBool) -> Result<(PathBuf, String)> {
    check_cancel(cancel)?;
    ensure!(!ENGINE.is_empty(), "Disk benchmarks require Linux or macOS.");
    ensure!(settings.valid(), "Invalid benchmark size or pass count.");
    ensure!(fs::metadata(target)?.is_dir(), "Choose a directory for the benchmark.");
    access(target, Access::WRITE_OK | Access::EXEC_OK).context("Cannot write to the selected directory")?;
    let stats = statvfs(target).context("Cannot check available disk space")?;
    let required = settings.size_mib + 256;
    ensure!(
        stats.f_bavail.saturating_mul(stats.f_frsize) >= required << 20,
        "The benchmark needs at least {required} MiB free."
    );

    // Resolve once, before changing the child's working directory.
    let path = fio.map(Path::to_owned).or_else(|| Tool::Fio.installed()).with_context(|| Tool::Fio.hint())?;
    let (status, out) = execute(Command::new(&path).arg("--version"), cancel, PROBE_TIMEOUT)?;
    let version = std::str::from_utf8(&out)?.trim();
    let major = version.strip_prefix("fio-").and_then(|s| s.split('.').next()?.parse::<u32>().ok());
    ensure!(
        status.success()
            && major.is_some_and(|n| n >= 3)
            && version.len() <= 80
            && version.bytes().all(|b| b.is_ascii_graphic()),
        "Expected fio (Flexible I/O Tester) 3 or later."
    );
    let (status, engines) = execute(Command::new(&path).arg("--enghelp"), cancel, PROBE_TIMEOUT)?;
    ensure!(
        status.success() && engines.split(u8::is_ascii_whitespace).any(|v| v == ENGINE.as_bytes()),
        "This fio build does not support the {ENGINE} engine."
    );
    Ok((path, version.to_owned()))
}

pub(super) fn run(
    fio: &Path,
    target: &Path,
    settings: Settings,
    cancel: &AtomicBool,
    progress: impl FnMut(Measurement),
) -> Result<String> {
    let (fio, version) = check(target, settings, Some(fio), cancel)?;
    check_cancel(cancel)?;
    let dir = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(target)
        .context("Cannot create a private benchmark directory")?;
    let result = measure(dir.path(), &fio, settings, cancel, progress);
    if let Err(e) = dir.close() {
        if let Err(problem) = result {
            bail!("{problem:#}. Could not remove the benchmark directory: {e}");
        }
        bail!("Could not remove the benchmark directory: {e}");
    }
    result?;
    Ok(version)
}

fn measure(
    dir: &Path,
    fio: &Path,
    settings: Settings,
    cancel: &AtomicBool,
    mut progress: impl FnMut(Measurement),
) -> Result<()> {
    let metadata = dir.symlink_metadata()?;
    ensure!(
        metadata.is_dir() && metadata.permissions().mode() & 0o077 == 0,
        "This filesystem does not support private benchmark directories."
    );
    // Start empty. Only the first measured sequential write populates the file.
    let path = dir.join(FILE);
    let file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
    let original = file.metadata()?;
    let jobs = settings.jobs();
    for _ in 0..settings.passes {
        for &job in &jobs {
            let current = path.symlink_metadata()?;
            ensure!(
                current.is_file()
                    && current.dev() == original.dev()
                    && current.ino() == original.ino()
                    && current.nlink() == 1,
                "The benchmark file was replaced."
            );
            let mut cmd = Command::new(fio);
            cmd.current_dir(dir);
            configure(&mut cmd, settings, job);
            let (status, out) = execute(&mut cmd, cancel, JOB_TIMEOUT)?;
            let result = parse(&out, job, settings.io_bytes(job), status.success())?;
            ensure!(file.metadata()?.len() == settings.size_mib << 20, "Unexpected benchmark file size.");
            check_cancel(cancel)?;
            progress(result);
        }
    }
    check_cancel(cancel)
}

fn configure(cmd: &mut Command, settings: Settings, job: Job) {
    let rw = match (job.random, job.write) {
        (false, true) => "write",
        (false, false) => "read",
        (true, true) => "randwrite",
        (true, false) => "randread",
    };
    cmd.args([
        "--eta=never",
        "--output-format=json",
        "--name=benchmark",
        "--thread=1",
        "--direct=1",
        // Darwin rejects disk_util even when it is explicitly disabled.
        #[cfg(target_os = "linux")]
        "--disk_util=0",
        "--allow_file_create=0",
        "--create_on_open=1",
        "--fallocate=none",
    ])
    .arg(format!("--filename={FILE}"))
    .arg(format!("--ioengine={ENGINE}"))
    .arg(format!("--rw={rw}"))
    .arg(if job.random { "--bs=4096" } else { "--bs=1048576" })
    .arg(format!("--iodepth={}", job.depth))
    .arg(format!("--size={}", settings.size_mib << 20))
    .arg(format!("--io_size={}", settings.io_bytes(job)));
}

fn parse(out: &[u8], job: Job, bytes: u64, success: bool) -> Result<Measurement> {
    // fio can prefix its JSON with diagnostics. Report the job errno without
    // exposing paths or terminal control characters from subprocess output.
    let start = out.iter().position(|&b| b == b'{').unwrap_or(0);
    let report = serde_json::from_slice::<Value>(&out[start..]);
    if let Ok(report) = &report
        && let Some(errno) = report["jobs"][0]["error"].as_i64()
        && errno != 0
    {
        bail!("fio {ENGINE} direct I/O failed: {}", io::Error::from_raw_os_error(errno as i32));
    }
    ensure!(success, "fio failed. Check direct I/O support and available space.");
    let report = report.context("Invalid fio JSON")?;
    let jobs = report["jobs"].as_array().context("Missing fio jobs")?;
    ensure!(jobs.len() == 1 && jobs[0]["error"].as_i64() == Some(0), "Expected one successful fio job.");
    let data = &jobs[0][if job.write { "write" } else { "read" }];
    ensure!(data["io_bytes"].as_u64() == Some(bytes), "fio did not complete the requested transfer.");
    if job.depth > 1 {
        ensure!(
            jobs[0]["iodepth_level"][job.depth.to_string()].as_f64().is_some_and(|n| n > 0.0),
            "fio did not reach queue depth {}.",
            job.depth
        );
    }
    let metric =
        |v: &Value| v.as_f64().filter(|n| n.is_finite() && *n > 0.0).context("Missing or invalid fio statistics");
    Ok(Measurement {
        job,
        bytes_per_sec: metric(&data["bw_bytes"])?,
        iops: metric(&data["iops"])?,
        latency_us: metric(&data["lat_ns"]["mean"])? / 1000.0,
    })
}

fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "Benchmark cancelled.");
    Ok(())
}

fn execute(cmd: &mut Command, cancel: &AtomicBool, timeout: Duration) -> Result<(ExitStatus, Vec<u8>)> {
    check_cancel(cancel)?;
    let mut process = Process::start(cmd, timeout).context("Cannot start fio")?;
    loop {
        check_cancel(cancel)?;
        if let Some(result) = process.poll()? {
            return Ok(result);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::benchmark::Profile;
    use serde_json::json;

    #[test]
    fn rejects_invalid_settings_and_non_directories_before_starting_fio() {
        let dir = tempfile::tempdir().unwrap();
        let custom = Settings { profile: Profile::Custom, ..Settings::default() };
        for settings in [
            Settings { size_mib: 65, ..custom },
            Settings { passes: 0, ..custom },
            Settings { passes: 6, ..custom },
            Settings { passes: 2, ..Settings::default() },
            Settings { profile: Profile::Standard, ..custom },
        ] {
            assert!(preflight(dir.path(), settings, None).unwrap_err().to_string().contains("Invalid benchmark"));
        }
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        let file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        assert!(preflight(file.path(), custom, None).unwrap_err().to_string().contains("directory"));
    }

    #[test]
    fn jobs_use_one_existing_file_and_separate_region_and_transfer_sizes() {
        let settings = Settings { profile: Profile::Standard, size_mib: 1024, passes: 3 };
        let jobs = settings.jobs();
        assert_eq!(jobs[0], Job { random: false, write: true, depth: 1 });
        for job in jobs {
            let mut cmd = Command::new("fio");
            configure(&mut cmd, settings, job);
            let args: Vec<_> = cmd.get_args().map(|arg| arg.to_str().unwrap()).collect();
            assert_eq!(args.contains(&"--disk_util=0"), cfg!(target_os = "linux"));
            for expected in [
                "--filename=workload",
                "--direct=1",
                "--allow_file_create=0",
                "--create_on_open=1",
                "--fallocate=none",
                "--size=1073741824",
                if job.random { "--io_size=16777216" } else { "--io_size=1073741824" },
                if job.random { "--bs=4096" } else { "--bs=1048576" },
                &format!("--ioengine={ENGINE}"),
                &format!("--iodepth={}", job.depth),
            ] {
                assert!(args.contains(&expected), "{expected}");
            }
        }
    }

    #[test]
    fn never_reuses_a_preexisting_file() {
        let dir = tempfile::Builder::new().permissions(Permissions::from_mode(0o700)).tempdir().unwrap();
        let path = dir.path().join(FILE);
        fs::write(&path, b"keep").unwrap();
        let result = measure(dir.path(), Path::new("missing"), Settings::default(), &false.into(), |_| panic!());
        assert_eq!(result.unwrap_err().downcast_ref::<io::Error>().unwrap().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(path).unwrap(), b"keep");
    }

    #[test]
    fn requires_a_complete_successful_report_for_the_requested_direction_and_depth() {
        let job = Job { random: true, write: false, depth: 32 };
        let report = json!({"jobs": [{"error": 0, "iodepth_level":{"32":95.5},
            "read":{"io_bytes":16777216,"bw_bytes":1234567,"iops":301.25,"lat_ns":{"mean":15420.5}}
        }]});
        let out = serde_json::to_vec(&report).unwrap();
        let result = parse(&out, job, 16 << 20, true).unwrap();
        assert_eq!(result.job, job);
        assert_eq!(result.bytes_per_sec, 1234567.);
        assert_eq!(result.iops, 301.25);
        assert_eq!(result.latency_us, 15.4205);
        assert!(parse(&out, job, 16 << 20, false).is_err());
        assert!(parse(&out, job, 64 << 20, true).is_err());
        assert!(parse(&out, Job { write: true, ..job }, 16 << 20, true).is_err());
        assert!(parse(&out, Job { depth: 8, ..job }, 16 << 20, true).is_err());
        assert!(parse(b"{}", job, 16 << 20, true).is_err());
        let mut invalid = report;
        invalid["jobs"][0]["read"]["iops"] = json!(0);
        assert!(parse(&serde_json::to_vec(&invalid).unwrap(), job, 16 << 20, true).is_err());
    }

    #[test]
    fn fio_errors_keep_the_os_reason_and_omit_private_output() {
        let job = Settings::default().jobs()[0];
        let out = br#"fio: private diagnostic
            {"jobs":[{"error":28}]}"#;
        for success in [false, true] {
            let message = parse(out, job, 64 << 20, success).unwrap_err().to_string();
            assert!(message.contains(&io::Error::from_raw_os_error(28).to_string()));
            assert!(!message.contains("private"));
        }
    }

    #[test]
    fn cancellation_and_timeouts_interrupt_running_commands() {
        let cancel = AtomicBool::new(false);
        let sleep = || {
            let mut cmd = Command::new("sleep");
            cmd.arg("10");
            cmd
        };
        let result = execute(&mut sleep(), &cancel, Duration::from_millis(40));
        assert!(result.unwrap_err().to_string().contains("timed out"));
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(40));
                cancel.store(true, Ordering::Relaxed);
            });
            let result = execute(&mut sleep(), &cancel, PROBE_TIMEOUT);
            assert!(result.unwrap_err().to_string().contains("cancelled"));
        });
        let result = execute(&mut Command::new("/missing/fio"), &cancel, PROBE_TIMEOUT);
        assert!(result.unwrap_err().to_string().contains("cancelled"));
    }
}
