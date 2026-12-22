//! Raw sector writes to `\\.\PhysicalDriveN`, for the repair / refresh / overwrite engine (`dv_tests::repair`).
//!
//! Opening a writer is guarded, and it is the only way to get a writable raw-disk handle in this crate:
//! - **System disks are refused.** Resolve the running Windows directory through the OS and exclude every
//!   disk backing its volume.
//! - **Every volume on the disk is locked and dismounted first** (`FSCTL_LOCK_VOLUME`, `FSCTL_DISMOUNT_VOLUME`), and
//!   the locks are held until the writer is dropped. If any lock fails, opening fails: there is no "continue
//!   unlocked".
//! - **No kernel driver is installed.**
//!
//! The capability check (Destructive, typed serial) happens in the engine before the first write.

use std::io;

use windows_sys::Win32::Foundation::{ERROR_NOT_READY, ERROR_NO_MEDIA_IN_DRIVE, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{FILE_DEVICE_CD_ROM, FILE_DEVICE_DISK, FILE_DEVICE_DVD};
use windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows_sys::Win32::Storage::FileSystem::{
    FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, ReadFile, WriteFile, FILE_FLAG_NO_BUFFERING, FILE_FLAG_WRITE_THROUGH,
};
use windows_sys::Win32::System::IO::OVERLAPPED;
use windows_sys::Win32::System::Ioctl::{
    DRIVE_LAYOUT_INFORMATION_EX, IOCTL_DISK_GET_DRIVE_LAYOUT_EX, PARTITION_INFORMATION_EX,
    PARTITION_STYLE_GPT, PARTITION_STYLE_MBR, PARTITION_STYLE_RAW, PARTITION_SYSTEM,
};

use crate::handle::{Access, DeviceHandle};
use crate::raw::AlignedBuf;

const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;
const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;

const HEADER: usize = std::mem::offset_of!(DRIVE_LAYOUT_INFORMATION_EX, PartitionEntry);
const ENTRY: usize = std::mem::size_of::<PARTITION_INFORMATION_EX>();
const TYPE: usize = std::mem::offset_of!(PARTITION_INFORMATION_EX, Anonymous);
// PARTITION_SYSTEM_GUID, in the Windows GUID memory layout.
const EFI: [u8; 16] = [0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b];

/// The EFI system partition may be on a different disk from the Windows directory.
fn check_layout(bytes: &[u8]) -> io::Result<()> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "cannot verify partition layout");
    if bytes.len() < HEADER {
        return Err(bad());
    }
    let style = i32::from_le_bytes(bytes[..4].try_into().map_err(|_| bad())?);
    let count = u32::from_le_bytes(bytes[4..8].try_into().map_err(|_| bad())?) as usize;
    if count > (bytes.len() - HEADER) / ENTRY || !(matches!(style, PARTITION_STYLE_GPT | PARTITION_STYLE_MBR)
        || (style == PARTITION_STYLE_RAW && count == 0)) {
        return Err(bad());
    }
    for part in &bytes[HEADER..].as_chunks::<ENTRY>().0[..count] {
        if part[..4] != style.to_le_bytes() {
            return Err(bad());
        }
        if (style == PARTITION_STYLE_GPT && part[TYPE..TYPE + EFI.len()] == EFI)
            || (style == PARTITION_STYLE_MBR && part[TYPE] == PARTITION_SYSTEM as u8)
        {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refusing to write to a disk with an EFI system partition"));
        }
    }
    Ok(())
}

/// Physical disk numbers a volume spans (`\\.\C:` or `\\?\Volume{…}` without the trailing backslash).
pub fn volume_disks(volume_path: &str) -> io::Result<Vec<u32>> {
    let h = DeviceHandle::open(volume_path, Access::Query)?;
    let mut out = vec![0u8; 8 + 24 * 16];
    loop {
        match h.ioctl(IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut out) {
            Ok(n) => return parse_extents(&out[..n]),
            Err(e) if e.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_MORE_DATA as i32)
                && out.len() < 8 + 24 * 4096 => out.resize(8 + 2 * (out.len() - 8), 0),
            Err(e) => return Err(e),
        }
    }
}

fn parse_extents(out: &[u8]) -> io::Result<Vec<u32>> {
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "missing or incomplete volume disk extents");
    if out.len() < 8 {
        return Err(invalid());
    }
    let count = u32::from_le_bytes([out[0], out[1], out[2], out[3]]) as usize;
    if count == 0 || count > (out.len() - 8) / 24 {
        return Err(invalid());
    }
    Ok((0..count)
        .map(|i| {
            let o = 8 + i * 24;
            u32::from_le_bytes([out[o], out[o + 1], out[o + 2], out[o + 3]])
        })
        .collect())
}

/// Disks behind a volume that reported no extents, from its device type and number. Only two answers are certain: a CD
/// or DVD is on no disk, and a card reader without a card (`no_media`) is the one disk it names. A volume that spans
/// disks has no device number, so it never gets here.
fn disks_without_extents(device_number: &[u8], no_media: bool) -> Option<Vec<u32>> {
    // STORAGE_DEVICE_NUMBER: device type, device number, partition number.
    let word = |i: usize| device_number.get(i * 4..i * 4 + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let (kind, number, _) = (word(0)?, word(1)?, word(2)?);
    match kind {
        FILE_DEVICE_CD_ROM | FILE_DEVICE_DVD => Some(Vec::new()),
        FILE_DEVICE_DISK if no_media && number != u32::MAX => Some(vec![number]),
        _ => None,
    }
}

/// Every physical disk a volume touches, for deciding whether it must be locked. Unlike [`volume_disks`] this also
/// answers for CD/DVD volumes and empty card readers. Anything that cannot be identified for certain is an error.
fn locked_disks(volume_path: &str) -> io::Result<Vec<u32>> {
    let e = match volume_disks(volume_path) {
        Ok(v) => return Ok(v),
        Err(e) => e,
    };
    let mut out = [0u8; 12];
    let known = DeviceHandle::open(volume_path, Access::Query)
        .and_then(|h| h.ioctl(IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut out))
        .ok()
        .and_then(|n| disks_without_extents(&out[..n.min(out.len())], matches!(e.raw_os_error().map(|c| c as u32), Some(ERROR_NOT_READY | ERROR_NO_MEDIA_IN_DRIVE))));
    known.ok_or_else(|| io::Error::new(e.kind(), format!("cannot identify disks for {volume_path}: {e}")))
}

/// Every volume (`\\?\Volume{GUID}`, no trailing backslash), lettered or not, including EFI and recovery partitions.
pub fn all_volumes() -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    let mut buf = [0u16; 64];
    // SAFETY: `buf` is a writable array whose length is passed; the API writes a NUL-terminated name into it.
    let find = unsafe { FindFirstVolumeW(buf.as_mut_ptr(), buf.len() as u32) };
    if find == INVALID_HANDLE_VALUE || find.is_null() {
        return Err(io::Error::last_os_error());
    }
    let result = loop {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let name = String::from_utf16_lossy(&buf[..len]);
        out.push(name.trim_end_matches('\\').to_string());
        // SAFETY: `find` is the live search handle from FindFirstVolumeW; `buf` as above.
        if unsafe { FindNextVolumeW(find, buf.as_mut_ptr(), buf.len() as u32) } == 0 {
            let err = io::Error::last_os_error();
            break if err.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) { Ok(out) } else { Err(err) };
        }
    };
    // SAFETY: closes the search handle opened above, exactly once.
    unsafe { FindVolumeClose(find) };
    result
}

/// Resolve the running Windows installation independently of the caller's environment.
pub fn system_disks() -> io::Result<Vec<u32>> {
    let mut dir = [0u16; 260];
    // SAFETY: the writable array holds exactly the supplied number of UTF-16 code units.
    let n = unsafe { GetSystemWindowsDirectoryW(dir.as_mut_ptr(), dir.len() as u32) } as usize;
    if n == 0 {
        return Err(io::Error::last_os_error());
    }
    if n >= dir.len() || n < 3 || dir[1] != b':' as u16 || dir[2] != b'\\' as u16 {
        return Err(io::Error::other("cannot identify the Windows system volume"));
    }
    volume_disks(&format!(r"\\.\{}", String::from_utf16_lossy(&dir[..2])))
}

/// A raw writable handle on one physical disk, holding locks on all of its volumes.
#[derive(Debug)]
pub struct RawWriter {
    raw: DeviceHandle,
    pub index: u32,
    /// Locked and dismounted volume handles; dropping them releases the locks.
    _locks: Vec<DeviceHandle>,
}

impl RawWriter {
    /// Opens `\\.\PhysicalDrive{index}` for raw writing, after refusing the system disk and locking and dismounting
    /// every volume on it. Needs Administrator rights.
    pub fn open_physical(index: u32, expected: &crate::DeviceDescriptor, size: u64) -> io::Result<Self> {
        if system_disks()?.contains(&index) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refusing to write to the system disk (it holds the running Windows installation)"));
        }
        // Finish discovery before locking anything, and acquire every lock before dismounting.
        let mut targets = Vec::new();
        for v in all_volumes()? {
            if !locked_disks(&v)?.contains(&index) {
                continue;
            }
            targets.push(v);
        }
        let path = format!(r"\\.\PhysicalDrive{index}");
        let raw = DeviceHandle::open_with_flags(&path, Access::ReadWrite, FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH)?;
        if crate::query_device_descriptor(&raw)? != *expected || crate::disk_length(&raw)? != size {
            return Err(io::Error::other("disk changed before opening for writing"));
        }
        // Bound memory use and fail closed on oversized or incomplete layouts.
        let mut layout = vec![0; HEADER + 4096 * ENTRY];
        let n = raw.ioctl(IOCTL_DISK_GET_DRIVE_LAYOUT_EX, &[], &mut layout)?;
        check_layout(&layout[..n])?;
        let mut locks = Vec::new();
        for v in targets {
            let h = DeviceHandle::open(&v, Access::ReadWrite)?;
            h.ioctl(FSCTL_LOCK_VOLUME, &[], &mut []).map_err(|e| io::Error::new(e.kind(), format!("cannot lock volume {v} for exclusive use ({e}); close programs using it and try again")))?;
            locks.push(h);
        }
        for h in &locks {
            h.ioctl(FSCTL_DISMOUNT_VOLUME, &[], &mut [])?;
        }
        Ok(Self { raw, index, _locks: locks })
    }

    fn check(offset: u64, len: usize, buf_len: usize) -> io::Result<u32> {
        if !offset.is_multiple_of(512) || !len.is_multiple_of(512) || len > buf_len {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "unaligned raw I/O"));
        }
        u32::try_from(len).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "transfer too large"))
    }

    fn overlapped(offset: u64) -> OVERLAPPED {
        // SAFETY: OVERLAPPED is plain data; zero is a valid initial state.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.Anonymous.Anonymous.Offset = offset as u32;
        ov.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
        ov
    }

    pub fn read_at(&self, offset: u64, buf: &mut AlignedBuf, len: usize) -> io::Result<usize> {
        let n = Self::check(offset, len, buf.len())?;
        let mut ov = Self::overlapped(offset);
        let mut got = 0u32;
        // SAFETY: synchronous handle (the OVERLAPPED only carries the offset); `buf` is page aligned, at least `len`
        // bytes long and exclusively borrowed for the call.
        let ok = unsafe { ReadFile(self.raw.as_raw(), buf.as_mut_slice().as_mut_ptr().cast(), n, &mut got, &mut ov) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(got as usize)
    }

    pub fn write_at(&self, offset: u64, buf: &AlignedBuf, len: usize) -> io::Result<usize> {
        let n = Self::check(offset, len, buf.len())?;
        let mut ov = Self::overlapped(offset);
        let mut put = 0u32;
        // SAFETY: as in `read_at`; the buffer is only read by WriteFile.
        let ok = unsafe { WriteFile(self.raw.as_raw(), buf.as_slice().as_ptr().cast(), n, &mut put, &mut ov) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(put as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn efi_on_another_disk_and_partial_layouts_are_refused() {
        for style in [PARTITION_STYLE_MBR, PARTITION_STYLE_GPT] {
            let mut layout = vec![0; HEADER + 2 * ENTRY];
            layout[..4].copy_from_slice(&style.to_le_bytes());
            layout[4..8].copy_from_slice(&2u32.to_le_bytes());
            for p in layout[HEADER..].as_chunks_mut::<ENTRY>().0 {
                p[..4].copy_from_slice(&style.to_le_bytes());
            }
            assert!(check_layout(&layout).is_ok());
            assert!(check_layout(&layout[..layout.len() - 1]).is_err());
            let offset = HEADER + ENTRY + TYPE;
            if style == PARTITION_STYLE_GPT {
                layout[offset..offset + 16].copy_from_slice(&EFI);
            } else {
                layout[offset] = 0xef;
            }
            assert_eq!(check_layout(&layout).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
        }
    }

    #[test]
    fn refuses_empty_and_truncated_extent_lists() {
        let mut buf = [0u8; 56];
        assert!(parse_extents(&buf).is_err());
        buf[0] = 2;
        buf[8] = 3;
        buf[32] = 9;
        for n in 0..buf.len() {
            assert!(parse_extents(&buf[..n]).is_err());
        }
        assert_eq!(parse_extents(&buf).unwrap(), [3, 9]);
        let mut wide = vec![0u8; 8 + 17 * 24];
        wide[0] = 17;
        wide[8 + 16 * 24] = 42;
        assert_eq!(parse_extents(&wide).unwrap().last(), Some(&42));
    }

    #[test]
    fn volumes_without_extents_are_skipped_only_when_identified() {
        let id = |kind: u32, number: u32| [kind, number, u32::MAX].map(u32::to_le_bytes).concat();
        // A disc is on no disk, whatever its number: CD-ROM 0 is not disk 0.
        for kind in [FILE_DEVICE_CD_ROM, FILE_DEVICE_DVD] {
            assert_eq!(disks_without_extents(&id(kind, 0), false), Some(vec![]));
        }
        // An empty card reader still counts as its own disk; a disk that failed to answer for another reason does not.
        assert_eq!(disks_without_extents(&id(FILE_DEVICE_DISK, 3), true), Some(vec![3]));
        assert_eq!(disks_without_extents(&id(FILE_DEVICE_DISK, 3), false), None);
        assert_eq!(disks_without_extents(&id(FILE_DEVICE_DISK, u32::MAX), true), None);
        assert_eq!(disks_without_extents(&id(0x14, 0), true), None, "a network volume");
        for n in 0..12 {
            assert_eq!(disks_without_extents(&id(FILE_DEVICE_CD_ROM, 0)[..n], false), None);
        }
    }

    /// The system disk is always refused, whatever else is true. Opening fails before any handle is written to.
    /// Run: `cargo test -p dv-win -- --ignored system_disk_is_refused` (needs Administrator; writes nothing).
    #[test]
    #[ignore = "queries real volumes"]
    fn system_disk_is_refused() {
        let sys = system_disks().unwrap();
        assert!(!sys.is_empty());
        let info = crate::enumerate::drive_info(sys[0]).unwrap();
        let e = RawWriter::open_physical(sys[0], &info.device, info.size_bytes.unwrap()).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
    }
}
