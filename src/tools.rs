//! Optional utilities. Package manager commands are hints. Only a user-requested
//! Nix shell can supply a temporary executable, scoped to this session.
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use rustix::fs::{Access, access};

use crate::command::Process;

#[derive(Clone, Copy)]
pub enum Tool {
    Fio,
    Smartctl,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Platform {
    NixOS,
    Apt,
    Pacman,
    Dnf,
    Brew,
    Other,
}

impl Platform {
    fn current() -> Self {
        static PLATFORM: OnceLock<Platform> = OnceLock::new();
        *PLATFORM.get_or_init(|| {
            if cfg!(target_os = "macos") {
                Self::Brew
            } else {
                let os = fs::read_to_string("/etc/os-release").or_else(|_| fs::read_to_string("/usr/lib/os-release"));
                Self::linux(&os.unwrap_or_default())
            }
        })
    }

    fn linux(os: &str) -> Self {
        for key in ["ID=", "ID_LIKE="] {
            let Some(value) = os.lines().find_map(|l| l.strip_prefix(key)) else { continue };
            for id in value.trim().trim_matches(['"', '\'']).split_whitespace() {
                match id {
                    "nixos" => return Self::NixOS,
                    "ubuntu" | "debian" => return Self::Apt,
                    "arch" => return Self::Pacman,
                    "fedora" | "rhel" => return Self::Dnf,
                    _ => {}
                }
            }
        }
        Self::Other
    }
}

impl Tool {
    fn binary(self) -> &'static str {
        match self {
            Self::Fio => "fio",
            Self::Smartctl => "smartctl",
        }
    }

    fn package(self) -> &'static str {
        match self {
            Self::Fio => "fio",
            Self::Smartctl => "smartmontools",
        }
    }

    pub fn installed(self) -> Option<PathBuf> {
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .filter(|p| p.is_absolute())
            .map(|p| p.join(self.binary()))
            .find(|p| executable(p))
    }

    pub fn hint(self) -> String {
        self.guidance(Platform::current(), false)
    }

    fn guidance(self, platform: Platform, interactive: bool) -> String {
        let package = self.package();
        let name = self.binary();
        let command = match platform {
            Platform::NixOS if interactive => {
                return format!(
                    "{name} not found. Press n to use nix shell nixpkgs#{package} for this session. Nix may download packages."
                );
            }
            Platform::NixOS => "nix shell nixpkgs#",
            Platform::Apt => "sudo apt install ",
            Platform::Pacman => "sudo pacman -S ",
            Platform::Dnf => "sudo dnf install ",
            Platform::Brew => "brew install ",
            Platform::Other => return format!("{name} not found. Install {package} and make sure {name} is on PATH."),
        };
        format!("{name} not found. Run in a terminal: {command}{package}")
    }

    fn shell(self) -> Command {
        let mut cmd = Command::new("nix");
        cmd.args([
            "shell",
            &format!("nixpkgs#{}", self.package()),
            "-c",
            "/bin/sh",
            "-c",
            r#"command -v "$1""#,
            "sh",
            self.binary(),
        ]);
        cmd
    }

    fn store_path(self, output: &[u8]) -> Option<PathBuf> {
        // Never promote a PATH lookup outside the requested store output to sudo.
        let text = std::str::from_utf8(output).ok()?.trim_end_matches('\n');
        let rest = text.strip_prefix("/nix/store/")?;
        let (dir, bin) = rest.split_once('/')?;
        let (hash, version) = dir.split_once('-')?;
        if hash.len() != 32
            || !hash.bytes().all(|b| b.is_ascii_alphanumeric())
            || !version.starts_with(&format!("{}-", self.package()))
            || text.contains(char::is_control)
            || bin != format!("bin/{}", self.binary())
        {
            return None;
        }
        Some(text.into())
    }
}

fn executable(path: &Path) -> bool {
    path.is_file() && access(path, Access::EXEC_OK).is_ok()
}

#[derive(Default)]
pub enum Availability {
    #[default]
    System,
    Missing(Tool, String),
    Loading(Tool, Process),
    Temporary(PathBuf),
}

impl Availability {
    pub fn refresh(&mut self, tool: Tool) {
        if self.loading() || self.path().is_some_and(executable) {
            return;
        }
        *self = if tool.installed().is_some() {
            Self::System
        } else {
            Self::Missing(tool, tool.guidance(Platform::current(), true))
        };
    }

    pub fn path(&self) -> Option<&Path> {
        if let Self::Temporary(path) = self { Some(path) } else { None }
    }

    pub fn message(&self) -> Option<&str> {
        match self {
            Self::Missing(_, hint) => Some(hint),
            Self::Loading(..) => Some("Preparing a temporary Nix shell… Press Esc to cancel."),
            _ => None,
        }
    }

    pub fn loading(&self) -> bool {
        matches!(self, Self::Loading(..))
    }

    pub fn can_request(&self) -> bool {
        matches!(self, Self::Missing(..)) && Platform::current() == Platform::NixOS
    }

    pub fn request(&mut self) {
        if !self.can_request() {
            return;
        }
        let Self::Missing(tool, _) = *self else { return };
        *self = match Process::start(&mut tool.shell(), Duration::from_secs(120)) {
            Ok(child) => Self::Loading(tool, child),
            Err(e) => Self::failed(tool, &format!("Could not start nix ({e}).")),
        };
    }

    fn failed(tool: Tool, error: &str) -> Self {
        Self::Missing(tool, format!("{error} {}  Press n to retry.", tool.hint()))
    }

    pub fn cancel(&mut self) {
        if let Self::Loading(tool, _) = *self {
            *self = Self::Missing(tool, tool.guidance(Platform::current(), true));
        }
    }

    /// Returns true once when a temporary executable becomes available.
    pub fn poll(&mut self) -> bool {
        let Self::Loading(tool, child) = self else { return false };
        *self = match child.poll() {
            Ok(None) => return false,
            Ok(Some((status, out))) if status.success() => {
                match tool.store_path(&out).filter(|path| executable(path)) {
                    Some(path) => Self::Temporary(path),
                    None => Self::failed(*tool, "Nix did not return the expected executable."),
                }
            }
            Ok(Some(_)) => Self::failed(*tool, "Nix shell failed."),
            Err(e) => Self::failed(*tool, &format!("Nix shell failed ({e}).")),
        };
        matches!(self, Self::Temporary(_))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guidance_follows_the_os_and_the_requested_package() {
        for (os, command) in [
            ("ID=ubuntu", "sudo apt install "),
            ("ID=x\nID_LIKE=\"debian ubuntu\"", "sudo apt install "),
            ("ID='arch'\nID_LIKE=debian", "sudo pacman -S "),
            ("ID=fedora", "sudo dnf install "),
            ("ID=nixos", "nix shell nixpkgs#"),
        ] {
            for tool in [Tool::Smartctl, Tool::Fio] {
                let hint = tool.guidance(Platform::linux(os), false);
                assert!(hint.ends_with(&format!("{command}{}", tool.package())), "{hint}");
                assert!(!hint.contains("Press"));
            }
        }
        assert!(Tool::Fio.guidance(Platform::Brew, true).ends_with("brew install fio"));
        assert!(Tool::Smartctl.guidance(Platform::linux("ID=unknown"), true).contains("Install smartmontools"));
        assert!(Tool::Smartctl.guidance(Platform::NixOS, true).contains("Press n"));
    }

    #[test]
    fn temporary_commands_only_resolve_the_requested_binary() {
        for tool in [Tool::Fio, Tool::Smartctl] {
            let shell = tool.shell();
            assert_eq!(shell.get_program(), "nix");
            let args = shell.get_args().map(|a| a.to_str().unwrap()).collect::<Vec<_>>();
            assert_eq!(args[0], "shell");
            assert_eq!(args[1], format!("nixpkgs#{}", tool.package()));
            assert_eq!(&args[2..], ["-c", "/bin/sh", "-c", r#"command -v "$1""#, "sh", tool.binary()]);
        }
        let path = "/nix/store/01234567890123456789012345678901-smartmontools-7.5/bin/smartctl";
        assert_eq!(Tool::Smartctl.store_path(format!("{path}\n").as_bytes()).unwrap(), Path::new(path));
        assert!(Tool::Fio.store_path(path.as_bytes()).is_none());
        for bad in [
            "/tmp/smartctl",
            "smartctl",
            "/nix/store/../bin/smartctl",
            &format!("{path}\nbad"),
            &path.replace("/bin/", "/../bin/"),
            &path.replace("smartmontools", "something"),
        ] {
            assert!(Tool::Smartctl.store_path(bad.as_bytes()).is_none());
        }
    }

    #[test]
    fn failed_and_cancelled_shells_do_not_supply_a_tool() {
        let start = |script| {
            let child = Process::start(Command::new("sh").args(["-c", script]), Duration::from_secs(2)).unwrap();
            Availability::Loading(Tool::Fio, child)
        };
        let mut cancelled = start("sleep 10");
        cancelled.cancel();
        assert!(!cancelled.loading());
        assert!(cancelled.path().is_none());
        for script in ["exit 1", "echo /tmp/fio"] {
            let mut status = start(script);
            while status.loading() {
                assert!(!status.poll());
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(status.path().is_none());
            assert!(status.message().unwrap().contains("retry"));
        }
    }
}
