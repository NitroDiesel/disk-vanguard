//! Raw sector writes to `\\.\PhysicalDriveN`, for the repair / refresh / overwrite engine (`dv_tests::repair`).
//!
//! Opening a writer is guarded, and it is the only way to get a writable raw-disk handle in this crate:
//! - **The system disk is refused.** That's the disk holding `%SystemDrive%`, whose volumes cannot be locked while
//!   Windows runs.
//! - **Every volume on the disk is locked and dismounted first** (`FSCTL_LOCK_VOLUME`, `FSCTL_DISMOUNT_VOLUME`), and
//!   the locks are held until the writer is dropped. If any lock fails, opening fails: there is no "continue
//!   unlocked".
//! - **No kernel driver is installed.**
//!
//! The capability check (Destructive, typed serial) happens in the engine before the first write.

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, ReadFile, WriteFile, FILE_FLAG_NO_BUFFERING, FILE_FLAG_WRITE_THROUGH,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::OVERLAPPED;

use crate::handle::{Access, DeviceHandle};
use crate::raw::AlignedBuf;

const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;
const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;

/// Physical disk numbers a volume spans (`\\.\C:` or `\\?\Volume{…}` without the trailing backslash).
pub fn volume_disks(volume_path: &str) -> io::Result<Vec<u32>> {
    let h = DeviceHandle::open(volume_path, Access::Query)?;
    let mut out = [0u8; 8 + 24 * 16];
    let n = h.ioctl(IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut out)?;
    if n < 8 {
        return Ok(Vec::new());
    }
    let count = u32::from_le_bytes([out[0], out[1], out[2], out[3]]) as usize;
    Ok((0..count.min(16))
        .filter(|i| 8 + i * 24 + 4 <= n)
        .map(|i| {
            let o = 8 + i * 24;
            u32::from_le_bytes([out[o], out[o + 1], out[o + 2], out[o + 3]])
        })
        .collect())
}

/// Every volume (`\\?\Volume{GUID}`, no trailing backslash), lettered or not, including EFI and recovery partitions.
pub fn all_volumes() -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = [0u16; 64];
    // SAFETY: `buf` is a writable array whose length is passed; the API writes a NUL-terminated name into it.
    let find = unsafe { FindFirstVolumeW(buf.as_mut_ptr(), buf.len() as u32) };
    if find == INVALID_HANDLE_VALUE || find.is_null() {
        return out;
    }
    loop {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let name = String::from_utf16_lossy(&buf[..len]);
        out.push(name.trim_end_matches('\\').to_string());
        // SAFETY: `find` is the live search handle from FindFirstVolumeW; `buf` as above.
        if unsafe { FindNextVolumeW(find, buf.as_mut_ptr(), buf.len() as u32) } == 0 {
            break;
        }
    }
    // SAFETY: closes the search handle opened above, exactly once.
    unsafe { FindVolumeClose(find) };
    out
}

/// The physical disk numbers holding `%SystemDrive%`.
pub fn system_disks() -> Vec<u32> {
    let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
    volume_disks(&format!(r"\\.\{}", sys.trim_end_matches('\\'))).unwrap_or_default()
}

/// A raw writable handle on one physical disk, holding locks on all of its volumes.
#[derive(Debug)]
pub struct RawWriter {
    raw: HANDLE,
    pub index: u32,
    /// Locked and dismounted volume handles; dropping them releases the locks.
    _locks: Vec<DeviceHandle>,
}

// SAFETY: the handle is exclusively owned and has no thread affinity (see DeviceHandle).
unsafe impl Send for RawWriter {}

impl RawWriter {
    /// Opens `\\.\PhysicalDrive{index}` for raw writing, after refusing the system disk and locking and dismounting
    /// every volume on it. Needs Administrator rights.
    pub fn open_physical(index: u32) -> io::Result<Self> {
        if system_disks().contains(&index) {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied, "refusing to write to the system disk (it holds the running Windows installation)"));
        }
        let mut locks = Vec::new();
        for v in all_volumes() {
            if !volume_disks(&v).unwrap_or_default().contains(&index) {
                continue;
            }
            let h = DeviceHandle::open(&v, Access::ReadWrite)?;
            h.ioctl(FSCTL_LOCK_VOLUME, &[], &mut []).map_err(|e| io::Error::new(e.kind(), format!("cannot lock volume {v} for exclusive use ({e}); close programs using it and try again")))?;
            h.ioctl(FSCTL_DISMOUNT_VOLUME, &[], &mut [])?;
            locks.push(h);
        }
        let path = format!(r"\\.\PhysicalDrive{index}");
        let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        // SAFETY: NUL-terminated path; null security attributes and template are accepted by CreateFileW.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH,
                ptr::null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE || raw.is_null() {
            return Err(io::Error::last_os_error());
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
        let ok = unsafe { ReadFile(self.raw, buf.as_mut_slice().as_mut_ptr().cast(), n, &mut got, &mut ov) };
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
        let ok = unsafe { WriteFile(self.raw, buf.as_slice().as_ptr().cast(), n, &mut put, &mut ov) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(put as usize)
    }
}

impl Drop for RawWriter {
    fn drop(&mut self) {
        // SAFETY: valid handle owned by this value, closed once. The volume locks drop afterwards with `_locks`.
        unsafe {
            CloseHandle(self.raw);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The system disk is always refused, whatever else is true. Opening fails before any handle is written to.
    /// Run: `cargo test -p dv-win -- --ignored system_disk_is_refused` (needs Administrator; writes nothing).
    #[test]
    #[ignore = "queries real volumes"]
    fn system_disk_is_refused() {
        let sys = system_disks();
        assert!(!sys.is_empty());
        let e = RawWriter::open_physical(sys[0]).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
    }
}
