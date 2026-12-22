//! Unbuffered (O_DIRECT) raw reads from a block device for surface scans and benchmarks. Read-only.

use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom};
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::path::Path;
use std::time::Duration;

/// 4096-byte aligned buffer for O_DIRECT.
pub struct AlignedBuf {
    ptr: *mut u8,
    layout: Layout,
}

// SAFETY: exclusively owned heap memory.
unsafe impl Send for AlignedBuf {}

impl AlignedBuf {
    pub fn new(len: usize) -> io::Result<Self> {
        let len = len.max(4096).next_multiple_of(4096);
        let layout = Layout::from_size_align(len, 4096).map_err(|_| io::Error::other("bad layout"))?;
        // SAFETY: layout has non-zero size.
        let ptr = unsafe { alloc_zeroed(layout) };
        if ptr.is_null() {
            return Err(io::Error::from(io::ErrorKind::OutOfMemory));
        }
        Ok(Self { ptr, layout })
    }
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `ptr` points to `layout.size()` initialised bytes owned exclusively by `self`.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.layout.size()) }
    }
    pub fn len(&self) -> usize {
        self.layout.size()
    }
    pub fn is_empty(&self) -> bool {
        self.layout.size() == 0
    }
}

impl Drop for AlignedBuf {
    fn drop(&mut self) {
        // SAFETY: allocated with this exact layout, freed once.
        unsafe { dealloc(self.ptr, self.layout) }
    }
}

impl std::fmt::Debug for AlignedBuf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlignedBuf").field("len", &self.len()).finish()
    }
}

/// Read-only O_DIRECT handle on a block device node (e.g. `/dev/sda`, `/dev/nvme0n1`).
#[derive(Debug)]
pub struct RawReader {
    file: File,
    size: u64,
}

impl RawReader {
    pub fn open(node: &Path, size_bytes: u64) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).custom_flags(libc::O_DIRECT).open(node)?;
        Ok(Self { file, size: size_bytes })
    }
    pub fn size_bytes(&self) -> u64 {
        self.size
    }
    pub fn read_at(&self, offset: u64, buf: &mut AlignedBuf, len: usize) -> io::Result<usize> {
        let len = len.min(buf.len());
        self.file.read_at(&mut buf.as_mut_slice()[..len], offset)
    }
    /// Whether the drive is still there. The kernel sets the size of a removed drive to 0, but a read can fail a moment
    /// before that.
    pub fn present(&self) -> bool {
        let has_size = || (&self.file).seek(SeekFrom::End(0)).is_ok_and(|size| size > 0);
        has_size() && {
            std::thread::sleep(Duration::from_millis(200));
            has_size()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file that shrinks to nothing looks like a removed drive.
    #[test]
    fn a_drive_without_a_size_is_gone() {
        let path = std::env::temp_dir().join(format!("dvg-raw-{}", std::process::id()));
        std::fs::write(&path, [1u8; 4096]).unwrap();
        // Not RawReader::open: tmpfs may refuse O_DIRECT.
        let reader = RawReader { file: File::open(&path).unwrap(), size: 4096 };
        let mut buf = AlignedBuf::new(4096).unwrap();
        assert!(reader.present());
        assert_eq!(reader.read_at(0, &mut buf, 4096).unwrap(), 4096);
        std::fs::write(&path, []).unwrap();
        assert!(!reader.present());
        assert_eq!(reader.read_at(0, &mut buf, 4096).unwrap(), 0);
        std::fs::remove_file(&path).unwrap();
    }
}
