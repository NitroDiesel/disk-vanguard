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

fn statvfs(path: &str) -> Option<(u64, u64)> {
    let c = CString::new(path).ok()?;
    // SAFETY: `c` is a valid NUL-terminated path; `st` is a properly sized, zero-initialised out-parameter.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: as above; statvfs only writes into `st`.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    let frag = st.f_frsize as u64;
    Some((st.f_blocks as u64 * frag, st.f_bavail as u64 * frag))
}

/// Parses mount table text into (device, mount point) pairs of `/dev/…` sources, first mount per device.
pub fn parse_mounts(text: &str) -> Vec<(String, String)> {
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let (dev, mnt) = (f.next()?, f.next()?);
            (dev.starts_with("/dev/") && !dev.starts_with("/dev/loop") && seen.insert(dev.to_string())).then(|| (dev.to_string(), unescape(mnt)))
        })
        .collect()
}

/// Every mounted filesystem on a local block device (loop devices excluded), one entry per device.
pub fn mounted() -> Vec<Mounted> {
    let Ok(text) = std::fs::read_to_string("/proc/self/mounts") else { return Vec::new() };
    parse_mounts(&text)
        .into_iter()
        .filter_map(|(device, mount)| {
            let (total, free) = statvfs(&mount)?;
            (total > 0).then(|| Mounted { disk: parent_disk(&device), device, mount, total, free })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_table_parsing() {
        let t = "/dev/nvme0n1p2 / ext4 rw 0 0\nproc /proc proc rw 0 0\n/dev/sda1 /mnt/My\\040Disk ntfs3 rw 0 0\n/dev/loop0 /snap/x squashfs ro 0 0\n/dev/nvme0n1p2 /var/bind ext4 rw 0 0\n";
        assert_eq!(parse_mounts(t), [("/dev/nvme0n1p2".to_string(), "/".to_string()), ("/dev/sda1".to_string(), "/mnt/My Disk".to_string())]);
    }
}
