//! Confirm a specific directory and settings before starting the worker.
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};

use super::{Measurement, Run, Settings, device::Device, engine};

pub struct Plan {
    pub target: PathBuf,
    pub settings: Settings,
    device: Device,
    inode: u64,
    fio: PathBuf,
}

impl Plan {
    pub fn prepare(path: &Path, settings: Settings, fio: Option<&Path>) -> Result<Self> {
        let target = path.canonicalize().context("Cannot open the target directory")?;
        ensure!(target.is_dir(), "Choose a directory for the temporary test file.");
        ensure!(
            target.to_str().is_some_and(|s| !s.contains(char::is_control)),
            "Choose a UTF-8 path without control characters."
        );
        let device = Device::at(&target)?;
        let inode = fs::metadata(&target)?.ino();
        let fio = engine::preflight(&target, settings, fio)?;
        Ok(Self { target, settings, device, inode, fio })
    }

    pub fn start(self) -> Result<Running> {
        let Self { target, settings, device, inode, fio } = self;
        ensure!(
            target.canonicalize()? == target
                && Device::at(&target)?.id == device.id
                && fs::metadata(&target)?.ino() == inode,
            "Target changed. Review it again."
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let cancelled = cancel.clone();
        let (tx, rx) = mpsc::channel();
        let path = target.clone();
        let peak = device.temperature();
        let worker = thread::Builder::new().name("benchmark".into()).spawn(move || {
            engine::run(&fio, &path, settings, &cancelled, |result| {
                let _ = tx.send(result);
            })
        })?;
        Ok(Running {
            target,
            settings,
            device,
            worker: Some(worker),
            cancel,
            rx,
            samples: vec![],
            peak,
            last_check: Instant::now(),
        })
    }
}

pub struct Running {
    target: PathBuf,
    pub settings: Settings,
    device: Device,
    worker: Option<JoinHandle<Result<String>>>,
    cancel: Arc<AtomicBool>,
    rx: Receiver<Measurement>,
    pub samples: Vec<Measurement>,
    pub peak: Option<i64>,
    last_check: Instant,
}

impl Running {
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }

    pub fn stopping(&self) -> bool {
        self.cancel.load(Relaxed)
    }

    pub fn poll(&mut self) -> Option<Result<Run>> {
        let done = self.worker.as_ref()?.is_finished();
        self.samples.extend(self.rx.try_iter());
        if done || self.last_check.elapsed() >= Duration::from_secs(1) {
            self.last_check = Instant::now();
            self.peak = self.peak.max(self.device.temperature());
        }
        done.then(|| self.finish())
    }

    fn finish(&mut self) -> Result<Run> {
        let outcome = self.worker.take().unwrap().join().map_err(|_| anyhow::anyhow!("Benchmark worker stopped"))?;
        if self.stopping() {
            bail!("Benchmark cancelled. No result saved.");
        }
        let fio_version = outcome?;
        let jobs = self.settings.jobs();
        let n = self.settings.passes as usize;
        ensure!(self.samples.len() == jobs.len() * n && n > 0, "Incomplete benchmark");
        let mut results = vec![];
        for job in jobs {
            let measured: Vec<_> = self.samples.iter().filter(|s| s.job == job).collect();
            ensure!(measured.len() == n, "Incomplete measurement for {}", job.label());
            let mean = |read: fn(&Measurement) -> f64| measured.iter().map(|m| read(m)).sum::<f64>() / n as f64;
            results.push(Measurement {
                job,
                bytes_per_sec: mean(|m| m.bytes_per_sec),
                iops: mean(|m| m.iops),
                latency_us: mean(|m| m.latency_us),
            });
        }
        Ok(Run {
            target: self.target.clone(),
            checked_at: crate::model::now(),
            settings: self.settings,
            fio_version,
            results,
            peak_temperature_c: self.peak,
            device: Some(self.device.id.clone()),
        })
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.cancel();
            let _ = worker.join();
        }
    }
}
