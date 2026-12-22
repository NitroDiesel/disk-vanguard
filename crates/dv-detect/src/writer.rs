//! Opens a drive as a writable [`dv_tests::repair::SectorIo`] for the repair / refresh / overwrite engine.
//!
//! - **Windows:** `dv_win::rawwrite::RawWriter`. It refuses the system disk, and locks and dismounts every volume
//!   first.
//! - **Linux:** the block node is opened with `O_EXCL`. The kernel refuses that while any partition of the disk is
//!   mounted or in use, so a mounted or system disk cannot be opened.
//!
//! Check the capability before taking locks. Re-probe the selected disk, since a number can be reused while
//! the user is typing. The engine independently checks the capability again before writing.

use std::io;
use crate::Detected;

use dv_safety::DeviceId;
pub use dv_tests::repair::SectorIo;

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
const MAX_IO: usize = 8 << 20;

#[cfg(windows)]
mod imp {
    use super::*;
    use dv_win::rawwrite::RawWriter;
    use dv_win::AlignedBuf;

    #[derive(Debug)]
    pub struct Writer {
        w: RawWriter,
        buf: AlignedBuf,
        size: u64,
        sector: usize,
        id: DeviceId,
    }

    pub fn open(expected: &Detected) -> io::Result<Writer> {
        let index = expected.index;
        let info = dv_win::enumerate::drive_info(index).ok_or(io::ErrorKind::NotFound)?;
        let size = info.size_bytes.ok_or_else(|| io::Error::other("cannot determine disk length"))?;
        let descriptor = info.device.clone();
        let id = verify_target(expected, &crate::platform::detect_one(info), size)?;
        let h = dv_win::DeviceHandle::physical_drive(index, dv_win::Access::Query)?;
        let mut g = [0u8; 24];
        let n = h.ioctl(0x0007_0000, &[], &mut g)?;
        let sector = u32::from_le_bytes([g[20], g[21], g[22], g[23]]) as usize;
        check_geometry(size, if n == g.len() { sector } else { 0 })?;
        let buf = AlignedBuf::new(MAX_IO)?;
        Ok(Writer { w: RawWriter::open_physical(index, &descriptor, size)?, buf, size, sector, id })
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

    pub fn open(expected: &Detected) -> io::Result<Writer> {
        let index = expected.index;
        let devs = dv_linux::enumerate()?;
        let d = devs.get(index as usize).ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        // A controller serial alone cannot distinguish two namespaces.
        if devs.iter().filter(|other| other.command_node == d.command_node).count() != 1 {
            return Err(io::Error::other("ambiguous disk identity: multiple namespaces share a controller"));
        }
        if d.kind == dv_linux::DevKind::Nvme && d.nsid.is_none() {
            return Err(io::Error::other("cannot identify NVMe namespace"));
        }
        let sys = std::path::Path::new("/sys/block").join(&d.name);
        let seq = || {
            std::fs::read_to_string(sys.join("diskseq"))?.trim().parse::<std::num::NonZeroU64>()
                .map_err(|_| io::Error::other("invalid disk sequence number"))
        };
        let before = seq()?;
        let id = verify_target(expected, &crate::platform::detect_one(index as usize, d), d.size_bytes)?;
        let sector = std::fs::read_to_string(sys.join("queue/logical_block_size"))?.trim().parse().unwrap_or(0);
        check_geometry(d.size_bytes, sector)?;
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
        if !dv_linux::matches_block_device(&f, &sys)? || seq()? != before {
            return Err(io::Error::other("disk changed while opening for writing"));
        }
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
            self.f.sync_data()
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::*;
    #[derive(Debug)]
    pub struct Writer;
    pub fn open(_: &Detected) -> io::Result<Writer> {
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

#[cfg(any(windows, target_os = "linux", test))]
fn verify_target(expected: &Detected, fresh: &Detected, size: u64) -> io::Result<DeviceId> {
    if expected.index != fresh.index || expected.path != fresh.path || expected.drive.id != fresh.drive.id
        || expected.drive.identity.capacity_bytes != fresh.drive.identity.capacity_bytes
        || size == 0 || size != fresh.drive.identity.capacity_bytes
    {
        return Err(io::Error::other("disk identity or capacity changed or is uncertain; rescan before writing"));
    }
    Ok(fresh.drive.id)
}

#[cfg(any(windows, target_os = "linux", test))]
fn check_geometry(size: u64, sector: usize) -> io::Result<()> {
    if !matches!(sector, 512 | 1024 | 2048 | 4096) || !size.is_multiple_of(sector as u64) {
        return Err(io::Error::other("unknown or inconsistent logical sector size"));
    }
    Ok(())
}

/// Verify authorization before opening or dismounting anything.
pub fn open_writer(expected: &Detected, cap: &dv_safety::Capability) -> io::Result<Writer> {
    dv_tests::repair::authorize(expected.drive.id, cap)
        .map_err(|_| io::Error::new(io::ErrorKind::PermissionDenied, "missing destructive confirmation for this disk"))?;
    imp::open(expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_core::{BusKind, Drive, Identity, MediaKind, SmartSource};

    #[test]
    fn replacement_or_uncertain_geometry_is_refused() {
        let identity = Identity { model: "Example".into(), serial: "FAKE1".into(), firmware: String::new(),
            capacity_bytes: 4096, bus: BusKind::Usb, media: MediaKind::Unknown, rpm: None, trim: None };
        let d = Detected { index: 1, path: "test".into(), via: "test", drive: Drive::new(identity, SmartSource::None), notes: vec![], slot: 0 };
        assert_eq!(verify_target(&d, &d, 4096).unwrap(), d.drive.id);
        assert!(verify_target(&d, &d, 8192).is_err());
        let mut other = d.clone();
        other.path = "changed".into();
        assert!(verify_target(&d, &other, 4096).is_err());
        other.path = d.path.clone();
        other.drive.id = DeviceId(123);
        assert!(verify_target(&d, &other, 4096).is_err());
        assert!(check_geometry(4096, 0).is_err());
        assert!(check_geometry(4095, 512).is_err());
        assert!(check_geometry(4096, 4096).is_ok());
    }
}
