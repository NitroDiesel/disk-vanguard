//! Unbuffered raw reads from a physical drive (`FILE_FLAG_NO_BUFFERING`), for surface scans and read benchmarks.
//! Only reads are implemented. Writing to a raw disk is deliberately absent from this module; a future write path
//! must take an `dv_safety::Capability` and refuse mounted volumes.

use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, FILE_FLAG_NO_BUFFERING, FILE_FLAG_WRITE_THROUGH, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Memory::{VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE};
use windows_sys::Win32::System::IO::OVERLAPPED;

/// Page-aligned buffer suitable for unbuffered I/O (alignment 4096 covers every sector size in use).
pub struct AlignedBuf {
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the buffer is exclusively owned heap memory with no thread affinity.
unsafe impl Send for AlignedBuf {}

impl AlignedBuf {
    pub fn new(len: usize) -> io::Result<Self> {
        let len = len.max(4096).next_multiple_of(4096);
        // SAFETY: requesting a fresh committed read/write region; no existing memory is touched.
        let p = unsafe { VirtualAlloc(ptr::null(), len, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) };
        if p.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { ptr: p.cast(), len })
    }
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `ptr` points to `len` committed, zero-initialised bytes owned by `self`.
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: as above, and `&mut self` guarantees exclusive access.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Drop for AlignedBuf {
    fn drop(&mut self) {
        // SAFETY: `ptr` was returned by VirtualAlloc and is released exactly once.
        unsafe {
            VirtualFree(self.ptr.cast(), 0, MEM_RELEASE);
        }
    }
}

impl std::fmt::Debug for AlignedBuf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlignedBuf").field("len", &self.len).finish()
    }
}

/// Read-only, unbuffered handle on `\\.\PhysicalDriveN`.
#[derive(Debug)]
pub struct RawReader {
    raw: HANDLE,
    path: String,
}

// SAFETY: see DeviceHandle; the handle is exclusively owned and has no thread affinity.
unsafe impl Send for RawReader {}

impl RawReader {
    pub fn open_physical(index: u32) -> io::Result<Self> {
        let path = format!(r"\\.\PhysicalDrive{index}");
        let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        // SAFETY: NUL-terminated path; GENERIC_READ only, so no write access is ever obtained here.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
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
        Ok(Self { raw, path })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    /// Reads `buf.len()` bytes (a multiple of the sector size) at byte `offset` (sector aligned). Returns bytes read.
    pub fn read_at(&self, offset: u64, buf: &mut AlignedBuf, len: usize) -> io::Result<usize> {
        let len = len.min(buf.len());
        if !offset.is_multiple_of(512) || !len.is_multiple_of(512) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "unaligned raw read"));
        }
        // SAFETY: OVERLAPPED is plain data; zero is a valid initial state.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.Anonymous.Anonymous.Offset = offset as u32;
        ov.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
        let mut got = 0u32;
        // SAFETY: the handle is synchronous (no FILE_FLAG_OVERLAPPED), so the OVERLAPPED only carries the offset and
        // the call completes before returning. `buf` is page aligned, at least `len` bytes and exclusively borrowed.
        let ok = unsafe { ReadFile(self.raw, buf.as_mut_slice().as_mut_ptr().cast(), len as u32, &mut got, &mut ov) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok((got as usize).min(len))
    }
}

impl Drop for RawReader {
    fn drop(&mut self) {
        // SAFETY: valid handle owned by this value, closed once.
        unsafe {
            CloseHandle(self.raw);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligned_buffer_is_page_aligned_and_zeroed() {
        let b = AlignedBuf::new(10_000).unwrap();
        assert_eq!(b.as_slice().as_ptr() as usize % 4096, 0);
        assert_eq!(b.len(), 12_288);
        assert!(b.as_slice().iter().all(|&x| x == 0));
    }

    /// Run: `cargo test -p dv-win -- --ignored raw_read_first_sectors` (needs Administrator).
    #[test]
    #[ignore = "reads a real drive (read-only)"]
    fn raw_read_first_sectors() {
        let r = RawReader::open_physical(0).unwrap();
        let mut b = AlignedBuf::new(65536).unwrap();
        assert_eq!(r.read_at(0, &mut b, 65536).unwrap(), 65536);
    }
}
