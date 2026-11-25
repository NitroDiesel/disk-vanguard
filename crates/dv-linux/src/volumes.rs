//! Mounted block-device filesystems with size, free space and the whole disk they live on (for the partitions list).
//! Read-only: parses `/proc/self/mounts` and calls `statvfs`.

use std::ffi::CString;
use std::path::Path;

/// One mounted filesystem on a local block device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mounted {
    /// Mount point, e.g. `/` or `/home`.
    pub mount: String,
    /// Source device, e.g. `/dev/nvme0n1p2`.
    pub device: String,
    /// Whole-disk name in `/sys/block` (`nvme0n1`, `sda`), when it could be resolved.
    pub disk: Option<String>,
    pub total: u64,
    pub free: u64,
    /// File system type from the mount table ("ext4", "btrfs", "vfat").
    pub fs: String,
    /// Fundamental block size in bytes.
    pub block_size: u64,
    /// Partition start and length in bytes, from sysfs, when the device is a partition.
    pub start: Option<u64>,
    pub length: Option<u64>,
}

/// Start and length in bytes of a partition device, from `/sys/class/block/<name>/{start,size}` (512-byte units).
fn partition_extent(dev: &str) -> (Option<u64>, Option<u64>) {
    let Some(name) = Path::new(dev).file_name().and_then(|n| n.to_str()) else { return (None, None) };
    let sys = Path::new("/sys/class/block").join(name);
    let read = |f: &str| std::fs::read_to_string(sys.join(f)).ok().and_then(|s| s.trim().parse::<u64>().ok()).map(|v| v * 512);
    (if sys.join("partition").exists() { read("start") } else { None }, read("size"))
}

/// Whole disk for a partition name: `/sys/class/block/<part>/..` resolves to the parent disk.
fn parent_disk(dev: &str) -> Option<String> {
    let name = Path::new(dev).file_name()?.to_str()?;
    let sys = Path::new("/sys/class/block").join(name);
    if sys.join("partition").exists() {
        let parent = std::fs::canonicalize(&sys).ok()?.parent()?.file_name()?.to_str()?.to_string();
        Some(parent)
    } else if sys.exists() {
        Some(name.to_string())
    } else {
        None
    }
}

/// `/proc/mounts` escapes spaces and tabs as octal (`\040`).
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            let v = (b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0');
            out.push(v as char);
            i += 4;
        } else {
            out.push(b[i] as char);
            i += 1;
        }
    }
    out
}

fn statvfs(path: &str) -> Option<(u64, u64, u64)> {
    let c = CString::new(path).ok()?;
    // SAFETY: `c` is a valid NUL-terminated path; `st` is a properly sized, zero-initialised out-parameter.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: as above; statvfs only writes into `st`.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let frag = st.f_frsize as u64;
    Some((st.f_blocks as u64 * frag, st.f_bavail as u64 * frag, st.f_bsize as u64))
}

/// Parses mount table text into (device, mount point, file system type) of `/dev/…` sources, first mount per device.
pub fn parse_mounts(text: &str) -> Vec<(String, String, String)> {
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let (dev, mnt, fs) = (f.next()?, f.next()?, f.next().unwrap_or(""));
            (dev.starts_with("/dev/") && !dev.starts_with("/dev/loop") && seen.insert(dev.to_string())).then(|| (dev.to_string(), unescape(mnt), fs.to_string()))
        })
        .collect()
}

/// Every mounted filesystem on a local block device (loop devices excluded), one entry per device.
pub fn mounted() -> Vec<Mounted> {
    let Ok(text) = std::fs::read_to_string("/proc/self/mounts") else { return Vec::new() };
    parse_mounts(&text)
        .into_iter()
        .filter_map(|(device, mount, fs)| {
            let (total, free, block_size) = statvfs(&mount)?;
            let (start, length) = partition_extent(&device);
            (total > 0).then(|| Mounted { disk: parent_disk(&device), device, mount, total, free, fs, block_size, start, length })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_table_parsing() {
        let t = "/dev/nvme0n1p2 / ext4 rw 0 0\nproc /proc proc rw 0 0\n/dev/sda1 /mnt/My\\040Disk ntfs3 rw 0 0\n/dev/loop0 /snap/x squashfs ro 0 0\n/dev/nvme0n1p2 /var/bind ext4 rw 0 0\n";
        let s = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
        assert_eq!(parse_mounts(t), [s("/dev/nvme0n1p2", "/", "ext4"), s("/dev/sda1", "/mnt/My Disk", "ntfs3")]);
    }
}
