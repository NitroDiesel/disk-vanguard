//! Lettered volumes with their label, size, free space and the physical disks they live on (for the partitions list).
//! Read-only queries.

use std::ptr;

use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetLogicalDrives, GetVolumeInformationW};

/// One lettered volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeInfo {
    pub letter: char,
    pub label: String,
    pub total: u64,
    pub free: u64,
    /// Physical disk numbers (`\\.\PhysicalDriveN`) the volume spans.
    pub disks: Vec<u32>,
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
        // SAFETY: `root` NUL-terminated; `name` is a writable buffer whose length is passed; the other outputs are
        // optional and passed as null.
        let ok = unsafe { GetVolumeInformationW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32, ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), ptr::null_mut(), 0) };
        let label = if ok != 0 { String::from_utf16_lossy(&name[..name.iter().position(|&c| c == 0).unwrap_or(0)]) } else { String::new() };
        let disks = crate::rawwrite::volume_disks(&format!(r"\\.\{letter}:")).unwrap_or_default();
        out.push(VolumeInfo { letter, label, total, free: avail, disks });
    }
    out
}
