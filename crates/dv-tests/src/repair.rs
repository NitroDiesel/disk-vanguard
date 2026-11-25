//! Surface repair, refresh and overwrite: the write-capable counterpart of the read-only surface scan.
//!
//! | Mode | Writes | Data |
//! |---|---|---|
//! | [`Mode::Repair`] | only sectors that are already unreadable after retries | kept, except the unreadable sectors themselves, whose data is already lost |
//! | [`Mode::Refresh`] | every sector: reads it, writes the same data back, reads again and compares | kept, unless power fails between a block's write and its verify |
//! | [`Mode::Overwrite`] | every sector, with a pattern, then verifies | **destroyed** |
//!
//! Writing a sector the drive cannot read makes the firmware either recover it or move it to a spare (reallocation).
//! The pending-sector count falls and the surface reads clean again. This is how classic disk-repair and refresh tools work.
//!
//! Safety is owned here, not by the caller's UI:
//! - [`run`] needs a [`Capability`] of class [`Class::Destructive`] for this exact device. Capabilities are only minted
//!   from the drive's typed serial number (`dv_safety::Confirmation`).
//! - Every write goes through one function and is counted in the report.
//! - Repair stops when a dying disk fails more sectors than it fixes.
//! - Opening the device for writing, and refusing the system disk or disks whose volumes cannot be locked, is the
//!   platform layer's job (`dv-detect::open_writer`).

use std::io;
use std::ops::Range;

use dv_safety::{Capability, Class, Denial, DeviceId};

/// Sector read/write on a whole device. Offsets and lengths are multiples of [`SectorIo::sector_bytes`].
pub trait SectorIo {
    fn device_id(&self) -> DeviceId;
    fn size_bytes(&self) -> u64;
    /// Logical sector size (512 or 4096).
    fn sector_bytes(&self) -> usize;
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()>;
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<()>;
    /// Whether `e` means "this sector's media is bad" (worth a repair write), as opposed to a lost device.
    fn is_media_error(&self, e: &io::Error) -> bool {
        media_error(e)
    }
}

/// OS error codes that mean a media problem: Windows CRC (23), sector not found (27), semaphore timeout (121),
/// device hardware error (483), I/O device error (1117); Linux EIO (5), ENODATA (61), EILSEQ (84).
pub fn media_error(e: &io::Error) -> bool {
    match e.raw_os_error() {
        Some(c) if cfg!(windows) => matches!(c, 23 | 27 | 121 | 483 | 1117),
        Some(c) => matches!(c, 5 | 61 | 84),
        None => false,
    }
}

/// Fill used by [`Mode::Overwrite`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    Zero,
    /// 0xAA / 0x55 alternating per sector.
    Alternating,
    /// Deterministic pseudo-random bytes (incompressible), seeded per sector.
    Random,
    /// Each sector starts with `Disk Vanguard LBA <n>`, the rest zero, so any sector can be identified later.
    SectorNumber,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Repair,
    Refresh,
    Overwrite(Pattern),
}

#[derive(Debug, Clone)]
pub struct Options {
    pub mode: Mode,
    /// Bytes per read/write request (rounded to whole sectors, at least one).
    pub block_bytes: usize,
    /// Extra read attempts for a failing sector before it counts as unreadable.
    pub retries: u32,
    /// Stop repairing when this many sectors could not be fixed and fixes are not keeping up.
    pub max_unrepairable: usize,
    /// Byte range to process; `None` is the whole device.
    pub range: Option<Range<u64>>,
}

impl Options {
    pub fn new(mode: Mode) -> Self {
        Self { mode, block_bytes: 1 << 20, retries: 2, max_unrepairable: 1000, range: None }
    }
}

/// What happened, sector by sector (LBAs in logical sectors).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub bytes_done: u64,
    /// Sectors written, all modes.
    pub sectors_written: u64,
    /// Unreadable sectors that read back correctly after the repair write.
    pub repaired: Vec<u64>,
    /// Unreadable sectors that stayed unreadable, or could not be written.
    pub unrepairable: Vec<u64>,
    /// Sectors whose read-back differed from what was written.
    pub verify_mismatch: Vec<u64>,
    pub cancelled: bool,
    /// Why the run stopped early, if it did.
    pub aborted: Option<String>,
}

/// Checks the capability: Destructive, for this device.
pub fn authorize(device: DeviceId, cap: &Capability) -> Result<(), Denial> {
    dv_safety::check(Some(Class::Destructive), device, Some(cap)).map(|_| ())
}

fn fill(pattern: Pattern, lba: u64, sector: &mut [u8]) {
    match pattern {
        Pattern::Zero => sector.fill(0),
        Pattern::Alternating => sector.fill(if lba.is_multiple_of(2) { 0xAA } else { 0x55 }),
        Pattern::Random => {
            let mut x = lba.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            for c in sector.chunks_mut(8) {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                c.copy_from_slice(&x.to_le_bytes()[..c.len()]);
            }
        }
        Pattern::SectorNumber => {
            sector.fill(0);
            let tag = format!("Disk Vanguard LBA {lba}");
            let n = tag.len().min(sector.len());
            sector[..n].copy_from_slice(&tag.as_bytes()[..n]);
        }
    }
}

struct Engine<'a, D: SectorIo> {
    d: &'a mut D,
    ss: usize,
    opt: &'a Options,
    rep: Report,
}

impl<D: SectorIo> Engine<'_, D> {
    fn write(&mut self, off: u64, buf: &[u8]) -> io::Result<()> {
        let r = self.d.write_at(off, buf);
        if r.is_ok() {
            self.rep.sectors_written += (buf.len() / self.ss) as u64;
        }
        r
    }

    /// Reads one sector with retries. `Ok(true)` = readable, `Ok(false)` = media error, `Err` = device problem.
    fn read_sector(&mut self, off: u64, buf: &mut [u8]) -> io::Result<bool> {
        let mut last = None;
        for _ in 0..=self.opt.retries {
            match self.d.read_at(off, buf) {
                Ok(()) => return Ok(true),
                Err(e) if self.d.is_media_error(&e) => last = Some(e),
                Err(e) => return Err(e),
            }
        }
        drop(last);
        Ok(false)
    }

    /// Five-pass overwrite of one unreadable sector (0xAA, 0x55, 0xAA, 0x55, then a tagged zero sector), then a
    /// read-back. Its contents were already lost; the writes prompt the drive to recover or reallocate it.
    fn repair_sector(&mut self, lba: u64) -> io::Result<()> {
        let off = lba * self.ss as u64;
        let mut s = vec![0u8; self.ss];
        for b in [0xAA, 0x55, 0xAA, 0x55] {
            s.fill(b);
            if let Err(e) = self.write(off, &s) {
                if self.d.is_media_error(&e) {
                    self.rep.unrepairable.push(lba);
                    return Ok(());
                }
                return Err(e);
            }
        }
        fill(Pattern::SectorNumber, lba, &mut s);
        if let Err(e) = self.write(off, &s) {
            if self.d.is_media_error(&e) {
                self.rep.unrepairable.push(lba);
                return Ok(());
            }
            return Err(e);
        }
        let mut back = vec![0u8; self.ss];
        if self.read_sector(off, &mut back)? && back == s {
            self.rep.repaired.push(lba);
        } else {
            self.rep.unrepairable.push(lba);
        }
        Ok(())
    }

    /// A block that failed as a whole: handle it sector by sector. Readable sectors are left alone in Repair mode,
    /// rewritten with their own data in Refresh mode.
    fn per_sector(&mut self, off: u64, len: usize) -> io::Result<()> {
        let mut s = vec![0u8; self.ss];
        for i in 0..len / self.ss {
            let so = off + (i * self.ss) as u64;
            let lba = so / self.ss as u64;
            if self.read_sector(so, &mut s)? {
                if self.opt.mode == Mode::Refresh {
                    self.rewrite_verify(so, &s.clone())?;
                }
            } else {
                self.repair_sector(lba)?;
            }
        }
        Ok(())
    }

    /// Writes `data` at `off`, reads it back and records differing sectors.
    fn rewrite_verify(&mut self, off: u64, data: &[u8]) -> io::Result<()> {
        if let Err(e) = self.write(off, data) {
            if !self.d.is_media_error(&e) {
                return Err(e);
            }
            // Isolate the failing sectors.
            for i in 0..data.len() / self.ss {
                let so = off + (i * self.ss) as u64;
                if self.write(so, &data[i * self.ss..(i + 1) * self.ss]).is_err() {
                    self.rep.unrepairable.push(so / self.ss as u64);
                }
            }
        }
        let mut back = vec![0u8; data.len()];
        match self.d.read_at(off, &mut back) {
            Ok(()) => {
                for i in 0..data.len() / self.ss {
                    let r = i * self.ss..(i + 1) * self.ss;
                    if back[r.clone()] != data[r] {
                        self.rep.verify_mismatch.push((off + (i * self.ss) as u64) / self.ss as u64);
                    }
                }
            }
            Err(e) if self.d.is_media_error(&e) => {
                for i in 0..data.len() / self.ss {
                    let so = off + (i * self.ss) as u64;
                    let mut s = vec![0u8; self.ss];
                    if !self.read_sector(so, &mut s)? {
                        self.rep.unrepairable.push(so / self.ss as u64);
                    } else if s[..] != data[i * self.ss..(i + 1) * self.ss] {
                        self.rep.verify_mismatch.push(so / self.ss as u64);
                    }
                }
            }
            Err(e) => return Err(e),
        }
        Ok(())
    }

    fn block(&mut self, off: u64, len: usize) -> io::Result<()> {
        let mut buf = vec![0u8; len];
        match self.opt.mode {
            Mode::Repair | Mode::Refresh => match self.d.read_at(off, &mut buf) {
                Ok(()) if self.opt.mode == Mode::Repair => Ok(()),
                Ok(()) => self.rewrite_verify(off, &buf),
                Err(e) if self.d.is_media_error(&e) => self.per_sector(off, len),
                Err(e) => Err(e),
            },
            Mode::Overwrite(p) => {
                for (i, s) in buf.chunks_mut(self.ss).enumerate() {
                    fill(p, off / self.ss as u64 + i as u64, s);
                }
                self.rewrite_verify(off, &buf)
            }
        }
    }
}

/// Runs `opt.mode` over the device. `progress(done_bytes, total_bytes)` may return false to cancel; the block in
/// flight completes first, so no sector is left half-processed.
pub fn run<D: SectorIo>(d: &mut D, cap: &Capability, opt: &Options, mut progress: impl FnMut(u64, u64) -> bool) -> Result<Report, RunError> {
    authorize(d.device_id(), cap).map_err(RunError::Denied)?;
    let ss = d.sector_bytes();
    if ss == 0 || !ss.is_power_of_two() {
        return Err(RunError::Io(io::Error::new(io::ErrorKind::InvalidInput, "bad sector size")));
    }
    let size = d.size_bytes() / ss as u64 * ss as u64;
    let range = opt.range.clone().unwrap_or(0..size);
    let start = range.start / ss as u64 * ss as u64;
    let end = range.end.min(size) / ss as u64 * ss as u64;
    if start >= end {
        return Ok(Report::default());
    }
    let block = (opt.block_bytes / ss).max(1) * ss;
    let mut e = Engine { d, ss, opt, rep: Report::default() };
    let total = end - start;
    let mut off = start;
    while off < end {
        let len = ((end - off) as usize).min(block);
        if let Err(err) = e.block(off, len) {
            e.rep.aborted = Some(format!("device error at byte {off}: {err}"));
            break;
        }
        off += len as u64;
        e.rep.bytes_done = off - start;
        let (fixed, failed) = (e.rep.repaired.len(), e.rep.unrepairable.len());
        if failed >= opt.max_unrepairable && fixed < failed {
            e.rep.aborted = Some(format!("{failed} sectors could not be repaired (only {fixed} were); the drive is failing, stopping"));
            break;
        }
        if !progress(e.rep.bytes_done, total) {
            e.rep.cancelled = true;
            break;
        }
    }
    Ok(e.rep)
}

#[derive(Debug)]
pub enum RunError {
    Denied(Denial),
    Io(io::Error),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Denied(d) => write!(f, "refused by the safety gate: {d:?}"),
            RunError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for RunError {}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_safety::Confirmation;
    use std::collections::{BTreeSet, HashSet};

    const SS: usize = 512;
    const MEDIA: i32 = 99_999;

    /// In-memory disk: `bad` sectors fail reads until written; `dead` sectors also fail writes. Every write is logged.
    struct Fake {
        id: DeviceId,
        data: Vec<u8>,
        bad: HashSet<u64>,
        dead: HashSet<u64>,
        written: BTreeSet<u64>,
        lose_device_at: Option<u64>,
    }

    impl Fake {
        fn new(sectors: usize) -> Self {
            let mut data = vec![0u8; sectors * SS];
            for (i, b) in data.iter_mut().enumerate() {
                *b = (i * 7 % 251) as u8;
            }
            Self { id: DeviceId(42), data, bad: HashSet::new(), dead: HashSet::new(), written: BTreeSet::new(), lose_device_at: None }
        }
        fn media() -> io::Error {
            io::Error::from_raw_os_error(MEDIA)
        }
    }

    impl SectorIo for Fake {
        fn device_id(&self) -> DeviceId {
            self.id
        }
        fn size_bytes(&self) -> u64 {
            self.data.len() as u64
        }
        fn sector_bytes(&self) -> usize {
            SS
        }
        fn read_at(&mut self, off: u64, buf: &mut [u8]) -> io::Result<()> {
            let (a, n) = (off / SS as u64, (buf.len() / SS) as u64);
            if self.lose_device_at.is_some_and(|l| (a..a + n).contains(&l)) {
                return Err(io::Error::new(io::ErrorKind::NotFound, "device gone"));
            }
            if (a..a + n).any(|l| self.bad.contains(&l) || self.dead.contains(&l)) {
                return Err(Self::media());
            }
            buf.copy_from_slice(&self.data[off as usize..off as usize + buf.len()]);
            Ok(())
        }
        fn write_at(&mut self, off: u64, buf: &[u8]) -> io::Result<()> {
            let (a, n) = (off / SS as u64, (buf.len() / SS) as u64);
            if (a..a + n).any(|l| self.dead.contains(&l)) {
                return Err(Self::media());
            }
            for l in a..a + n {
                self.bad.remove(&l); // a write lets the drive reallocate the sector
                self.written.insert(l);
            }
            self.data[off as usize..off as usize + buf.len()].copy_from_slice(buf);
            Ok(())
        }
        fn is_media_error(&self, e: &io::Error) -> bool {
            e.raw_os_error() == Some(MEDIA)
        }
    }

    fn cap(d: &Fake, class: Class) -> Capability {
        Capability::confirmed(Confirmation::check(d.id, "SN1", "sn1").unwrap(), class)
    }

    fn opts(mode: Mode) -> Options {
        Options { block_bytes: 8 * SS, ..Options::new(mode) }
    }

    #[test]
    fn needs_a_destructive_capability_for_this_device() {
        let mut d = Fake::new(64);
        let state = cap(&d, Class::StateChanging);
        assert!(matches!(run(&mut d, &state, &opts(Mode::Repair), |_, _| true), Err(RunError::Denied(_))));
        let other = Capability::confirmed(Confirmation::check(DeviceId(7), "X", "X").unwrap(), Class::Destructive);
        assert!(matches!(run(&mut d, &other, &opts(Mode::Repair), |_, _| true), Err(RunError::Denied(_))));
        assert!(d.written.is_empty());
    }

    #[test]
    fn repair_writes_only_unreadable_sectors() {
        let mut d = Fake::new(256);
        d.bad.extend([10, 11, 100]);
        d.dead.insert(200);
        let before = d.data.clone();
        let c = cap(&d, Class::Destructive);
        let r = run(&mut d, &c, &opts(Mode::Repair), |_, _| true).unwrap();
        assert_eq!(r.repaired, [10, 11, 100]);
        assert_eq!(r.unrepairable, [200]);
        assert_eq!(d.written, BTreeSet::from([10, 11, 100]), "healthy sectors are never written");
        for l in (0..256u64).filter(|l| ![10, 11, 100, 200].contains(l)) {
            let s = l as usize * SS..(l as usize + 1) * SS;
            assert_eq!(d.data[s.clone()], before[s], "sector {l} unchanged");
        }
        assert!(d.data[10 * SS..].starts_with(b"Disk Vanguard LBA 10"));
        assert_eq!(r.bytes_done, 256 * SS as u64);
    }

    #[test]
    fn refresh_keeps_data_and_fixes_bad_sectors() {
        let mut d = Fake::new(128);
        d.bad.insert(33);
        let before = d.data.clone();
        let c = cap(&d, Class::Destructive);
        let r = run(&mut d, &c, &opts(Mode::Refresh), |_, _| true).unwrap();
        assert_eq!(r.repaired, [33]);
        assert!(r.verify_mismatch.is_empty());
        for l in (0..128u64).filter(|l| *l != 33) {
            let s = l as usize * SS..(l as usize + 1) * SS;
            assert_eq!(d.data[s.clone()], before[s]);
        }
        assert_eq!(d.written.len(), 128);
    }

    #[test]
    fn overwrite_writes_pattern_and_verifies() {
        let mut d = Fake::new(64);
        let c = cap(&d, Class::Destructive);
        let r = run(&mut d, &c, &opts(Mode::Overwrite(Pattern::SectorNumber)), |_, _| true).unwrap();
        assert_eq!(r.sectors_written, 64);
        assert!(d.data[5 * SS..].starts_with(b"Disk Vanguard LBA 5"));
        // A range limits the work.
        let mut d2 = Fake::new(64);
        let o = Options { range: Some(8 * SS as u64..16 * SS as u64), ..opts(Mode::Overwrite(Pattern::Zero)) };
        let c2 = c_for(&d2);
        run(&mut d2, &c2, &o, |_, _| true).unwrap();
        assert_eq!(d2.written, (8..16).collect());
    }

    fn c_for(d: &Fake) -> Capability {
        cap(d, Class::Destructive)
    }

    #[test]
    fn stops_on_a_dying_disk_and_on_device_loss() {
        let mut d = Fake::new(512);
        d.dead.extend(0..300);
        let o = Options { max_unrepairable: 50, ..opts(Mode::Repair) };
        let c = c_for(&d);
        let r = run(&mut d, &c, &o, |_, _| true).unwrap();
        assert!(r.aborted.as_deref().unwrap().contains("could not be repaired"));
        assert!(r.unrepairable.len() >= 50 && r.unrepairable.len() < 300);

        let mut g = Fake::new(64);
        g.lose_device_at = Some(20);
        let cg = c_for(&g);
        let r = run(&mut g, &cg, &opts(Mode::Refresh), |_, _| true).unwrap();
        assert!(r.aborted.as_deref().unwrap().contains("device error"));
        assert!(r.bytes_done < 64 * SS as u64);
    }

    #[test]
    fn cancel_finishes_the_current_block() {
        let mut d = Fake::new(64);
        let c = c_for(&d);
        let r = run(&mut d, &c, &opts(Mode::Overwrite(Pattern::Zero)), |done, _| done < 16 * SS as u64).unwrap();
        assert!(r.cancelled);
        assert_eq!(r.bytes_done, 16 * SS as u64);
        assert_eq!(d.written, (0..16).collect());
    }
}
