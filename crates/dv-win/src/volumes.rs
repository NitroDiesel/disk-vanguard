//! Lettered volumes with their label, size, free space, file system, partition placement and the physical disks they
//! live on (for the partitions list). Read-only queries.

use std::ptr;

use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDiskFreeSpaceW, GetLogicalDrives, GetVolumeInformationW};

use crate::handle::{Access, DeviceHandle};

const IOCTL_DISK_GET_PARTITION_INFO_EX: u32 = 0x0007_0048;

/// One lettered volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeInfo {
    pub letter: char,
    pub label: String,
    pub total: u64,
    pub free: u64,
    /// Physical disk numbers (`\\.\PhysicalDriveN`) the volume spans.
    pub disks: Vec<u32>,
    /// File system name ("NTFS", "FAT32", "exFAT", "ReFS").
    pub fs: String,
    /// Volume serial number.
    pub serial: Option<u32>,
    /// Allocation unit (cluster) size in bytes; 0 when unknown.
    pub cluster_bytes: u64,
    pub partition: Option<PartitionInfo>,
}

/// Where a volume's partition sits on its disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PartitionInfo {
    /// "MBR", "GPT" or "RAW".
    pub style: &'static str,
    pub number: u32,
    pub start: u64,
    pub length: u64,
}

/// Partition placement of a volume (`\\.\C:`), from IOCTL_DISK_GET_PARTITION_INFO_EX (PARTITION_INFORMATION_EX:
/// style at 0, starting offset at 8, length at 16, number at 24).
pub fn partition_info(volume_path: &str) -> Option<PartitionInfo> {
    let h = DeviceHandle::open(volume_path, Access::Query).ok()?;
    let mut out = [0u8; 144];
    let n = h.ioctl(IOCTL_DISK_GET_PARTITION_INFO_EX, &[], &mut out).ok()?;
    if n < 28 {
        return None;
    }
    let u32_at = |o: usize| u32::from_le_bytes([out[o], out[o + 1], out[o + 2], out[o + 3]]);
    let u64_at = |o: usize| u64::from(u32_at(o)) | (u64::from(u32_at(o + 4)) << 32);
    let style = match u32_at(0) {
        0 => "MBR",
        1 => "GPT",
        _ => "RAW",
    };
    Some(PartitionInfo { style, number: u32_at(24), start: u64_at(8), length: u64_at(16) })
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// Every mounted, lettered volume whose size can be read (CD drives without media and network drives that do not
/// answer are skipped).
pub fn lettered() -> Vec<VolumeInfo> {
    // SAFETY: no arguments; returns a bit mask of present drive letters.
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = wide(&format!("{letter}:\\"));
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        // SAFETY: `root` is NUL-terminated; the three out-pointers are valid u64s.
        if unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut avail, &mut total, &mut free) } == 0 || total == 0 {
            continue;
        }
        let mut name = [0u16; 261];
        let mut fs_name = [0u16; 64];
        let mut serial = 0u32;
        // SAFETY: `root` NUL-terminated; `name` and `fs_name` are writable buffers whose lengths are passed; `serial`
        // is a valid u32; the two remaining outputs are optional and passed as null.
        let ok = unsafe {
            GetVolumeInformationW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32, &mut serial, ptr::null_mut(), ptr::null_mut(), fs_name.as_mut_ptr(), fs_name.len() as u32)
        };
        let text = |b: &[u16]| String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(0)]);
        let (label, fs, serial) = if ok != 0 { (text(&name), text(&fs_name), Some(serial)) } else { (String::new(), String::new(), None) };
        let (mut spc, mut bps, mut free_c, mut total_c) = (0u32, 0u32, 0u32, 0u32);
        // SAFETY: `root` NUL-terminated; the four out-pointers are valid u32s.
        let cluster_bytes = if unsafe { GetDiskFreeSpaceW(root.as_ptr(), &mut spc, &mut bps, &mut free_c, &mut total_c) } != 0 { u64::from(spc) * u64::from(bps) } else { 0 };
        let path = format!(r"\\.\{letter}:");
        let disks = crate::rawwrite::volume_disks(&path).unwrap_or_default();
        out.push(VolumeInfo { letter, label, total, free: avail, disks, fs, serial, cluster_bytes, partition: partition_info(&path) });
    }
    out
}
