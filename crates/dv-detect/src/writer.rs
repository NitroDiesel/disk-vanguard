//! Opens a drive as a writable [`dv_tests::repair::SectorIo`] for the repair / refresh / overwrite engine.
//!
//! - **Windows:** `dv_win::rawwrite::RawWriter`. It refuses the system disk, and locks and dismounts every volume
//!   first.
//! - **Linux:** the block node is opened with `O_EXCL`. The kernel refuses that while any partition of the disk is
//!   mounted or in use, so a mounted or system disk cannot be opened.
//!
//! The capability check happens in the engine. `id` must be the `DeviceId` of the drive at `index`, as detected now,
//! so a capability confirmed for another drive is refused.

use std::io;

use dv_safety::DeviceId;
pub use dv_tests::repair::SectorIo;

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
const MAX_IO: usize = 8 << 20;

#[cfg(windows)]
mod imp {
    use super::*;
    use dv_win::rawwrite::RawWriter;
    use dv_win::{disk_length, AlignedBuf};

    #[derive(Debug)]
    pub struct Writer {
        w: RawWriter,
        buf: AlignedBuf,
        size: u64,
        sector: usize,
        id: DeviceId,
    }

    /// Logical sector size from `IOCTL_DISK_GET_DRIVE_GEOMETRY` (BytesPerSector at offset 20), 512 if unknown.
    fn sector_size(index: u32) -> usize {
        let Ok(h) = dv_win::DeviceHandle::physical_drive(index, dv_win::Access::Query) else { return 512 };
        let mut g = [0u8; 24];
        match h.ioctl(0x0007_0000, &[], &mut g) {
            Ok(24) => match u32::from_le_bytes([g[20], g[21], g[22], g[23]]) {
                s @ (512 | 1024 | 2048 | 4096) => s as usize,
                _ => 512,
            },
            _ => 512,
        }
    }

    pub fn open(index: u32, id: DeviceId) -> io::Result<Writer> {
        let size = disk_length(&dv_win::DeviceHandle::physical_drive(index, dv_win::Access::Read)?)?;
        Ok(Writer { w: RawWriter::open_physical(index)?, buf: AlignedBuf::new(MAX_IO)?, size, sector: sector_size(index), id })
    }

    impl SectorIo for Writer {
        fn device_id(&self) -> DeviceId {
            self.id
        }
        fn size_bytes(&self) -> u64 {
            self.size
        }
        fn sector_bytes(&self) -> usize {
            self.sector
        }
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
            for (i, c) in buf.chunks_mut(MAX_IO).enumerate() {
                let n = self.w.read_at(offset + (i * MAX_IO) as u64, &mut self.buf, c.len())?;
                if n != c.len() {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short read"));
                }
                c.copy_from_slice(&self.buf.as_slice()[..n]);
            }
            Ok(())
        }
        fn write_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<()> {
            for (i, c) in buf.chunks(MAX_IO).enumerate() {
                self.buf.as_mut_slice()[..c.len()].copy_from_slice(c);
                let n = self.w.write_at(offset + (i * MAX_IO) as u64, &self.buf, c.len())?;
                if n != c.len() {
                    return Err(io::Error::new(io::ErrorKind::WriteZero, "short write"));
                }
            }
            Ok(())
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::os::unix::fs::{FileExt, OpenOptionsExt};

    /// 4 KiB-aligned window into an owned buffer, in safe code (O_DIRECT needs aligned memory).
    #[derive(Debug)]
    struct Aligned {
        v: Vec<u8>,
        off: usize,
    }
    impl Aligned {
        fn new(len: usize) -> Self {
            let v = vec![0u8; len + 4096];
            let off = (4096 - v.as_ptr() as usize % 4096) % 4096;
            Self { v, off }
        }
        fn get(&mut self, len: usize) -> &mut [u8] {
            &mut self.v[self.off..self.off + len]
        }
    }

    #[derive(Debug)]
    pub struct Writer {
        f: File,
        buf: Aligned,
        size: u64,
        sector: usize,
        id: DeviceId,
    }

    pub fn open(index: u32, id: DeviceId) -> io::Result<Writer> {
        let devs = dv_linux::enumerate()?;
        let d = devs.get(index as usize).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        let node = std::path::Path::new("/dev").join(&d.name);
        const O_DIRECT: i32 = if cfg!(any(target_arch = "aarch64", target_arch = "arm")) { 0o200000 } else { 0o40000 };
        const O_EXCL: i32 = 0o200;
        let f = OpenOptions::new().read(true).write(true).custom_flags(O_DIRECT | O_EXCL).open(&node).map_err(|e| {
            if e.raw_os_error() == Some(16) {
                io::Error::new(io::ErrorKind::PermissionDenied, format!("{} is in use (mounted or part of the running system); unmount it first", node.display()))
            } else {
                e
            }
        })?;
        let sector = std::fs::read_to_string(format!("/sys/block/{}/queue/logical_block_size", d.name)).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(512);
        Ok(Writer { f, buf: Aligned::new(MAX_IO), size: d.size_bytes, sector, id })
    }

    impl SectorIo for Writer {
        fn device_id(&self) -> DeviceId {
            self.id
        }
        fn size_bytes(&self) -> u64 {
            self.size
        }
        fn sector_bytes(&self) -> usize {
            self.sector
        }
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
            for (i, c) in buf.chunks_mut(MAX_IO).enumerate() {
                let a = self.buf.get(c.len());
                self.f.read_exact_at(a, offset + (i * MAX_IO) as u64)?;
                c.copy_from_slice(a);
            }
            Ok(())
        }
        fn write_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<()> {
            for (i, c) in buf.chunks(MAX_IO).enumerate() {
                let a = self.buf.get(c.len());
                a.copy_from_slice(c);
                self.f.write_all_at(a, offset + (i * MAX_IO) as u64)?;
            }
            Ok(())
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::*;
    #[derive(Debug)]
    pub struct Writer;
    pub fn open(_: u32, _: DeviceId) -> io::Result<Writer> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }
    impl SectorIo for Writer {
        fn device_id(&self) -> DeviceId {
            DeviceId(0)
        }
        fn size_bytes(&self) -> u64 {
            0
        }
        fn sector_bytes(&self) -> usize {
            512
        }
        fn read_at(&mut self, _: u64, _: &mut [u8]) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }
        fn write_at(&mut self, _: u64, _: &[u8]) -> io::Result<()> {
            Err(io::Error::from(io::ErrorKind::Unsupported))
        }
    }
}

pub use imp::Writer;

/// Opens drive `index` for the repair engine. `id` is the detected `DeviceId` of that drive.
pub fn open_writer(index: u32, id: DeviceId) -> io::Result<Writer> {
    imp::open(index, id)
}
