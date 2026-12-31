//! Bounded output and deadlines for the optional disk utilities.
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rustix::fs::{OFlags, fcntl_setfl};
use rustix::process::{Pid, Signal, kill_process_group};

pub struct Process {
    child: Option<Child>,
    deadline: Instant,
    output: Vec<u8>,
}

impl Process {
    pub fn start(cmd: &mut Command, timeout: Duration) -> io::Result<Self> {
        let child = cmd
            .process_group(0)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let process = Self { child: Some(child), deadline: Instant::now() + timeout, output: Vec::new() };
        fcntl_setfl(process.child.as_ref().unwrap().stdout.as_ref().unwrap(), OFlags::NONBLOCK)?;
        Ok(process)
    }

    pub fn poll(&mut self) -> io::Result<Option<(ExitStatus, Vec<u8>)>> {
        const LIMIT: usize = 1024 * 1024;
        if Instant::now() >= self.deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "timed out"));
        }
        let child = self.child.as_mut().unwrap();
        let mut pipe = child.stdout.as_mut().unwrap().take((LIMIT + 1 - self.output.len()) as u64);
        match pipe.read_to_end(&mut self.output) {
            Err(e) if e.kind() != io::ErrorKind::WouldBlock => return Err(e),
            _ if self.output.len() > LIMIT => return Err(io::Error::other("output too large")),
            Err(_) => return Ok(None),
            Ok(_) => {}
        }
        let Some(status) = child.try_wait()? else { return Ok(None) };
        self.child = None;
        Ok(Some((status, std::mem::take(&mut self.output))))
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            // Until try_wait succeeds the child still owns this process group ID.
            let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
            // A blocked disk request can delay even SIGKILL.
            thread::spawn(move || child.wait());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_output_stops_the_process() {
        let mut child = Process::start(Command::new("sh").args(["-c", "yes x"]), Duration::from_secs(5)).unwrap();
        loop {
            match child.poll() {
                Ok(None) => thread::sleep(Duration::from_millis(1)),
                Err(e) => {
                    assert!(e.to_string().contains("too large"));
                    break;
                }
                _ => panic!("unbounded output was accepted"),
            }
        }
    }
}
