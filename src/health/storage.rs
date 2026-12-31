//! Linux block sizes and directly mounted filesystems, independent of SMART access.
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use rustix::fs::{Mode, OFlags, fstat, fstatvfs, major, minor, open};

use super::{Filesystem, Reading};

type Mounts = HashMap<String, Vec<String>>;

pub(super) fn mounts() -> Mounts {
    parse_mounts(&fs::read("/proc/self/mountinfo").unwrap_or_default())
}

fn parse_mounts(data: &[u8]) -> Mounts {
    let mut candidates = Vec::new();
    for line in data.split(|&b| b == b'\n') {
        let Ok(line) = std::str::from_utf8(line) else { continue };
        let mut fields = line.split(' ');
        let (Some(dev), Some(root), Some(mount)) = (fields.nth(2), fields.next(), fields.next()) else { continue };
        if dev.starts_with("0:") || !root.starts_with('/') || !mount.starts_with('/') {
            continue;
        }
        candidates.push((dev, root, mount));
    }
    // A mount namespace may expose only subtrees. Prefer the full filesystem,
    // then a shallow bind at its original path, then remapped directories.
    candidates.sort_by_key(|&(_, root, mount)| (root != "/", root != mount, mount.matches('/').count(), mount.len()));
    let mut mounts = Mounts::new();
    for (dev, _, mount) in candidates {
        let mount = mount.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\");
        mounts.entry(dev.into()).or_default().push(mount);
    }
    mounts
}

pub(super) fn details(r: &mut Reading, sys: &Path, mounts: &Mounts) {
    let Some(name) = r.device.strip_prefix("/dev/") else { return };
    if name.is_empty() || name.contains('/') || matches!(name, "." | "..") {
        return;
    }
    let disks = disks(sys, name);
    // The kernel's size attribute is in 512-byte sectors, even for 4K logical blocks.
    if r.capacity_bytes.is_none()
        && let [disk] = disks.as_slice()
    {
        r.capacity_bytes = fs::read_to_string(disk.join("size"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .filter(|&n| n > 0)
            .and_then(|n| n.checked_mul(512));
    }
    for disk in disks {
        r.filesystems.extend(filesystem(&disk, mounts));
        let Ok(entries) = fs::read_dir(disk) else { continue };
        for part in entries.flatten() {
            if part.path().join("partition").exists() {
                r.filesystems.extend(filesystem(&part.path(), mounts));
            }
        }
    }
    r.filesystems.sort_by(|a, b| a.mount.cmp(&b.mount));
}

fn disks(sys: &Path, name: &str) -> Vec<PathBuf> {
    let disk = sys.join("block").join(name);
    if disk.join("device").exists() {
        return vec![disk];
    }
    // smartctl scans controllers. Only consider namespaces under this controller.
    let Ok(entries) = fs::read_dir(sys.join("class/nvme").join(name)) else { return vec![] };
    let prefix = format!("{name}n");
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(|s| s.strip_prefix(&prefix))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .map(|entry| entry.path())
        .collect()
}

fn filesystem(block: &Path, mounts: &Mounts) -> Option<Filesystem> {
    let dev = fs::read_to_string(block.join("dev")).ok()?;
    let dev = dev.trim();
    mounts.get(dev)?.iter().find_map(|mount| {
        // Recheck the visible device and measure the same mount even if it is replaced.
        let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = open(mount, flags, Mode::empty()).ok()?;
        let id = fstat(&fd).ok()?.st_dev;
        if format!("{}:{}", major(id), minor(id)) != dev {
            return None;
        }
        let s = fstatvfs(fd).ok()?;
        Some(Filesystem {
            mount: mount.clone(),
            total_bytes: s.f_blocks.checked_mul(s.f_frsize)?,
            used_bytes: s.f_blocks.checked_sub(s.f_bfree)?.checked_mul(s.f_frsize)?,
            available_bytes: s.f_bavail.checked_mul(s.f_frsize)?,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mountinfo_prefers_whole_filesystems_then_shallow_matching_binds() {
        let mounts = parse_mounts(
            br"1 0 8:1 /home /bind rw - ext4 /dev/sda1 rw
2 0 8:1 / /data\040disk\134040 rw shared:2 - ext4 /dev/root rw
3 0 0:42 / /remote rw - nfs server:/share rw
4 0 253:0 / /secure rw - ext4 /dev/mapper/crypt rw
5 0 8:1 /nix/store /nix/store rw - ext4 /dev/sda1 rw
6 0 8:1 /var /var rw - ext4 /dev/sda1 rw
",
        );
        assert_eq!(mounts.len(), 2);
        assert_eq!(mounts["8:1"], [r"/data disk\040", "/var", "/nix/store", "/bind"]);
        assert_eq!(mounts["253:0"], ["/secure"]);
    }

    #[test]
    fn denied_controller_uses_only_its_own_namespace_and_partitions() {
        let sys = tempfile::tempdir().unwrap();
        let controller = sys.path().join("class/nvme/nvme0");
        let disk = controller.join("nvme0n1");
        let part = disk.join("nvme0n1p1");
        fs::create_dir_all(&part).unwrap();
        fs::write(disk.join("size"), "8192\n").unwrap();
        fs::create_dir_all(sys.path().join("class/nvme/nvme01/nvme01n1")).unwrap();
        fs::write(part.join("partition"), "1\n").unwrap();
        let id = rustix::fs::stat(sys.path()).unwrap().st_dev;
        let dev = format!("{}:{}", major(id), minor(id));
        fs::write(part.join("dev"), &dev).unwrap();
        let mount = sys.path().to_str().unwrap();
        // A bind of a file is not a directory. Try the next mount and report it only once.
        let file = part.join("dev").to_str().unwrap().to_owned();
        let mounts = Mounts::from([(dev, vec![file, mount.into(), mount.into()])]);
        let mut r =
            Reading { device: "/dev/nvme0".into(), problem: Some("permission denied".into()), ..Reading::default() };
        details(&mut r, sys.path(), &mounts);
        assert_eq!(r.capacity_bytes, Some(8192 * 512));
        assert_eq!(r.passed, None);
        assert_eq!(r.filesystems.len(), 1);
        let fs = &r.filesystems[0];
        let stats = rustix::fs::statvfs(mount).unwrap();
        assert_eq!(fs.mount, mount);
        assert_eq!(fs.total_bytes, stats.f_blocks * stats.f_frsize);
        assert!(fs.used_bytes + fs.available_bytes <= fs.total_bytes);

        fs::create_dir(controller.join("nvme0n2")).unwrap();
        let mut ambiguous = Reading { device: r.device, ..Reading::default() };
        details(&mut ambiguous, sys.path(), &mounts);
        assert_eq!(ambiguous.capacity_bytes, None);
        assert_eq!(ambiguous.filesystems.len(), 1);
    }

    #[test]
    fn simple_disk_keeps_smart_capacity_and_skips_overmounted_paths() {
        let sys = tempfile::tempdir().unwrap();
        let disk = sys.path().join("block/sda");
        fs::create_dir_all(disk.join("device")).unwrap();
        fs::write(disk.join("size"), "4096").unwrap();
        fs::write(disk.join("dev"), "8:0").unwrap();
        let mounts = parse_mounts(b"1 0 8:0 / /proc rw - ext4 /dev/sda rw\n");
        let mut r = Reading { device: "/dev/sda".into(), ..Reading::default() };
        details(&mut r, sys.path(), &mounts);
        assert_eq!(r.capacity_bytes, Some(4096 * 512));
        assert!(r.filesystems.is_empty());
        r.capacity_bytes = Some(1234);
        details(&mut r, sys.path(), &mounts);
        assert_eq!(r.capacity_bytes, Some(1234));
    }
}
