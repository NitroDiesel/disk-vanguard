//! Opens a drive as a read-only [`dv_tests::BlockRead`] for surface scans and benchmarks.

use std::io;

pub use dv_tests::BlockRead;

/// Largest single read the adapters allocate for.
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
const MAX_IO: usize = 8 << 20;

#[cfg(windows)]
mod imp {
    use super::*;
    use dv_win::{disk_length, AlignedBuf, RawReader};

    pub struct Reader {
        raw: RawReader,
        buf: AlignedBuf,
        size: u64,
    }

    pub fn open(index: u32) -> io::Result<Reader> {
        let h = dv_win::DeviceHandle::physical_drive(index, dv_win::Access::Read)?;
        let size = disk_length(&h)?;
        if size == 0 {
            return Err(io::Error::other("unknown or empty disk size"));
        }
        Ok(Reader { raw: RawReader::open_physical(index)?, buf: AlignedBuf::new(MAX_IO)?, size })
    }

    impl BlockRead for Reader {
        fn size_bytes(&self) -> u64 {
            self.size
        }
        fn read(&mut self, offset: u64, len: usize) -> io::Result<usize> {
            self.raw.read_at(offset, &mut self.buf, len.min(MAX_IO))
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use dv_linux::raw::{AlignedBuf, RawReader};

    pub struct Reader {
        raw: RawReader,
        buf: AlignedBuf,
    }

    /// `index` is the position in `dv_linux::enumerate()`; reads go to the block node (not the NVMe controller).
    pub fn open(index: u32) -> io::Result<Reader> {
        let devs = dv_linux::enumerate()?;
        let d = devs.get(index as usize).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        if d.size_bytes == 0 {
            return Err(io::Error::other("unknown or empty disk size"));
        }
        let node = std::path::Path::new("/dev").join(&d.name);
        Ok(Reader { raw: RawReader::open(&node, d.size_bytes)?, buf: AlignedBuf::new(MAX_IO)? })
    }

    impl BlockRead for Reader {
        fn size_bytes(&self) -> u64 {
            self.raw.size_bytes()
        }
        fn read(&mut self, offset: u64, len: usize) -> io::Result<usize> {
            self.raw.read_at(offset, &mut self.buf, len.min(MAX_IO))
        }
        fn present(&self) -> bool {
            self.raw.present()
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::*;
    pub struct Reader;
    pub fn open(_: u32) -> io::Result<Reader> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
    impl BlockRead for Reader {
        fn size_bytes(&self) -> u64 {
            0
        }
        fn read(&mut self, _: u64, _: usize) -> io::Result<usize> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }
    }
}

/// Opens drive `index` read-only for raw block reads.
pub fn open_reader(index: u32) -> io::Result<impl BlockRead> {
    imp::open(index)
}
