//! Surface repair, refresh and overwrite: the write-capable counterpart of the read-only surface scan.
//!
//! | Mode | Writes | Data |
//! |---|---|---|
//! | [`Mode::Repair`] | only sectors that remain unreadable after retries and a successful nearby read | rewriting can destroy recoverable data |
//! | [`Mode::Refresh`] | each readable sector: writes the same data back and verifies; skips unreadable sectors | kept, unless power fails between a block's write and its verify |
//! | [`Mode::Overwrite`] | every sector, with a pattern, then verifies | **destroyed** |
//!
//! A write may prompt firmware to reallocate a sector. It can also destroy recoverable data or fail outright.
//! Successful read-back verifies the replacement bytes only.
//!
//! Safety is owned here, not by the caller's UI:
//! - [`run`] needs a [`Capability`] of class [`Class::Destructive`] for this exact device. Capabilities are only minted
//!   from the drive's typed serial number (`dv_safety::Confirmation`).
//! - Every write goes through one function and is counted in the report.
//! - Repair stops when a dying disk fails more sectors than it fixes.
//! - Opening the device for writing, and refusing the system disk or disks whose volumes cannot be locked, is the
//!   platform layer's job (`dv-detect::open_writer`).

use std::collections::BTreeMap;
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
    /// Allow a transient controller or link problem to clear before the final independent read.
    fn settle(&self) {
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    /// Whether `e` means "this sector's media is bad" (worth a repair write), as opposed to a lost device.
    fn is_media_error(&self, e: &io::Error) -> bool {
        media_error(e)
    }
}

/// Ambiguous I/O failures (including Linux EIO and Windows timeouts) must never trigger pattern writes.
pub fn media_error(e: &io::Error) -> bool {
    match e.raw_os_error() {
        Some(c) if cfg!(windows) => matches!(c, 23 | 27),
        Some(c) => matches!(c, 61 | 84),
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
    /// Repair: unreadable sectors that read back correctly after the repair write. Refresh: sectors whose first
    /// rewrite failed and that hold their own data again after another try.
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

/// Why a sector does not hold what was written to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// The write or the read-back failed.
    Failed,
    /// It reads back as something else.
    Mismatch,
}

struct Engine<'a, D: SectorIo> {
    d: &'a mut D,
    ss: usize,
    opt: &'a Options,
    rep: Report,
    range: Range<u64>,
    verify: Vec<u8>,
    /// Sectors (first and last) being written right now and not read back yet.
    writing: Option<(u64, u64)>,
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
        for _ in 0..=self.opt.retries {
            match self.d.read_at(off, buf) {
                Ok(()) => return Ok(true),
                Err(e) if self.d.is_media_error(&e) => {},
                Err(e) => return Err(e),
            }
        }
        Ok(false)
    }

    /// `more`: sectors of the current block that failed and are not in the report yet.
    fn stop_if_failing(&mut self, more: usize) -> bool {
        let (fixed, failed) = (self.rep.repaired.len(), self.rep.unrepairable.len() + more);
        if failed >= self.opt.max_unrepairable && fixed < failed {
            self.rep.aborted = Some(format!("{failed} sectors could not be repaired (only {fixed} were); the drive is failing, stopping"));
            return true;
        }
        false
    }

    /// Five-pass overwrite of one unreadable sector (0xAA, 0x55, 0xAA, 0x55, then a tagged zero sector), then a
    /// read-back. This can prompt reallocation at the cost of any data still recoverable from that sector.
    fn repair_sector(&mut self, lba: u64) -> io::Result<()> {
        let off = lba * self.ss as u64;
        let mut s = vec![0u8; self.ss];
        self.d.settle();
        if self.read_sector(off, &mut s)? {
            return Ok(());
        }
        // A second unreadable location may mean the whole link failed. Never use a
        // destructive write to diagnose that. Stay inside the user's selected range.
        let next = off + self.ss as u64;
        let have_control = (next < self.range.end && self.read_sector(next, &mut s)?)
            || (off > self.range.start && self.read_sector(off - self.ss as u64, &mut s)?);
        if !have_control {
            self.rep.unrepairable.push(lba);
            return Ok(());
        }
        if self.read_sector(off, &mut s)? {
            return Ok(());
        }
        self.writing = Some((lba, lba));
        let r = self.write_patterns(lba, &mut s);
        if r.is_ok() {
            self.writing = None;
        }
        r
    }

    fn write_patterns(&mut self, lba: u64, s: &mut [u8]) -> io::Result<()> {
        let off = lba * self.ss as u64;
        for b in [0xAA, 0x55, 0xAA, 0x55] {
            s.fill(b);
            if let Err(e) = self.write(off, s) {
                if self.d.is_media_error(&e) {
                    self.rep.unrepairable.push(lba);
                    return Ok(());
                }
                return Err(e);
            }
        }
        fill(Pattern::SectorNumber, lba, s);
        if let Err(e) = self.write(off, s) {
            if self.d.is_media_error(&e) {
                self.rep.unrepairable.push(lba);
                return Ok(());
            }
            return Err(e);
        }
        let mut back = vec![0u8; self.ss];
        if self.read_sector(off, &mut back)? && back[..] == *s {
            self.rep.repaired.push(lba);
        } else {
            self.rep.unrepairable.push(lba);
        }
        Ok(())
    }

    /// A block that failed as a whole: handle it sector by sector. Readable sectors are left alone in Repair mode,
    /// rewritten with their own data in Refresh mode.
    fn per_sector(&mut self, off: u64, len: usize, progress: &mut impl FnMut(u64, u64) -> bool) -> io::Result<()> {
        let mut s = vec![0u8; self.ss];
        for i in 0..len / self.ss {
            let so = off + (i * self.ss) as u64;
            let lba = so / self.ss as u64;
            if self.read_sector(so, &mut s)? {
                if self.opt.mode == Mode::Refresh {
                    self.rewrite_verify(so, &s)?;
                }
            } else if self.opt.mode == Mode::Repair {
                self.repair_sector(lba)?;
            } else {
                self.rep.unrepairable.push(lba);
            }
            self.rep.bytes_done = so + self.ss as u64 - self.range.start;
            if self.stop_if_failing(0) {
                break;
            }
            if i + 1 < len / self.ss && !progress(self.rep.bytes_done, self.range.end - self.range.start) {
                self.rep.cancelled = true;
                break;
            }
        }
        Ok(())
    }

    /// Writes `data` at `off`, reads it back and reports the sectors that did not take it. In Refresh mode `data` is the
    /// only good copy left once the write has started, so the whole block is finished whatever happens: every sector is
    /// written, and those that failed are written again.
    fn rewrite_verify(&mut self, off: u64, data: &[u8]) -> io::Result<()> {
        let first = off / self.ss as u64;
        self.writing = Some((first, first + (data.len() / self.ss) as u64 - 1));
        let mut faults = BTreeMap::new();
        let mut result = self.write_and_check(off, data, &mut faults);
        if result.is_ok() && self.opt.mode == Mode::Refresh {
            result = self.restore(first, data, &mut faults);
        }
        // Also when the device was lost in between: these sectors are known to be bad.
        for (lba, fault) in faults {
            match fault {
                Fault::Failed => self.rep.unrepairable.push(lba),
                Fault::Mismatch => self.rep.verify_mismatch.push(lba),
            }
        }
        result?;
        self.writing = None;
        Ok(())
    }

    /// Writes the faulty sectors of `data` (which starts at sector `first`) again until they read back as written. Those
    /// that do are taken out of `faults`.
    fn restore(&mut self, first: u64, data: &[u8], faults: &mut BTreeMap<u64, Fault>) -> io::Result<()> {
        let mut back = vec![0u8; self.ss];
        for lba in faults.keys().copied().collect::<Vec<_>>() {
            let at = (lba - first) as usize * self.ss;
            let want = &data[at..at + self.ss];
            let off = lba * self.ss as u64;
            for _ in 0..self.opt.retries {
                match self.patiently(|e| e.write(off, want).and_then(|()| e.d.read_at(off, &mut back))) {
                    Ok(()) if back == want => {
                        faults.remove(&lba);
                        self.rep.repaired.push(lba);
                        break;
                    }
                    Err(e) if !self.d.is_media_error(&e) => return Err(e),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// Does `op`. In Refresh mode a controller or link error gets another try before the run stops, because the disk may
    /// hold half a block by then.
    fn patiently<R>(&mut self, mut op: impl FnMut(&mut Self) -> io::Result<R>) -> io::Result<R> {
        let mut tries = if self.opt.mode == Mode::Refresh { self.opt.retries } else { 0 };
        loop {
            match op(self) {
                Err(e) if tries > 0 && !self.d.is_media_error(&e) => {
                    tries -= 1;
                    self.d.settle();
                }
                r => return r,
            }
        }
    }

    /// Writes a block and reads it back, sector by sector where the disk refuses it as a whole. The sectors that are not
    /// right go to `faults`.
    fn write_and_check(&mut self, off: u64, data: &[u8], faults: &mut BTreeMap<u64, Fault>) -> io::Result<()> {
        // Only an overwrite may stop half way through a block: there is no data left to lose.
        let may_stop = self.opt.mode != Mode::Refresh;
        let first = off / self.ss as u64;
        if let Err(e) = self.patiently(|e| e.write(off, data)) {
            if !self.d.is_media_error(&e) {
                return Err(e);
            }
            // Isolate the failing sectors.
            for (lba, sector) in (first..).zip(data.chunks(self.ss)) {
                if let Err(err) = self.patiently(|e| e.write(lba * e.ss as u64, sector)) {
                    if !self.d.is_media_error(&err) {
                        return Err(err);
                    }
                    faults.insert(lba, Fault::Failed);
                    if may_stop && self.stop_if_failing(faults.len()) {
                        return Ok(());
                    }
                }
            }
        }
        let mut back = std::mem::take(&mut self.verify);
        back.resize(data.len(), 0);
        let read = self.patiently(|e| e.d.read_at(off, &mut back));
        self.verify = back;
        match read {
            Ok(()) => {
                for (lba, (got, want)) in (first..).zip(self.verify.chunks(self.ss).zip(data.chunks(self.ss))) {
                    if got != want {
                        faults.entry(lba).or_insert(Fault::Mismatch);
                    }
                }
            }
            Err(e) if self.d.is_media_error(&e) => {
                let mut s = vec![0u8; self.ss];
                for (lba, want) in (first..).zip(data.chunks(self.ss)) {
                    if faults.contains_key(&lba) {
                        continue;
                    }
                    if !self.patiently(|e| e.read_sector(lba * e.ss as u64, &mut s))? {
                        faults.insert(lba, Fault::Failed);
                        if may_stop && self.stop_if_failing(faults.values().filter(|f| **f == Fault::Failed).count()) {
                            break;
                        }
                    } else if s != want {
                        faults.insert(lba, Fault::Mismatch);
                    }
                }
            }
            Err(e) => return Err(e),
        }
        Ok(())
    }

    fn block(&mut self, off: u64, buf: &mut [u8], progress: &mut impl FnMut(u64, u64) -> bool) -> io::Result<()> {
        match self.opt.mode {
            Mode::Repair | Mode::Refresh => match self.d.read_at(off, buf) {
                Ok(()) if self.opt.mode == Mode::Repair => Ok(()),
                Ok(()) => self.rewrite_verify(off, buf),
                Err(e) if self.d.is_media_error(&e) => self.per_sector(off, buf.len(), progress),
                Err(e) => Err(e),
            },
            Mode::Overwrite(p) => {
                for (i, s) in buf.chunks_mut(self.ss).enumerate() {
                    fill(p, off / self.ss as u64 + i as u64, s);
                }
                self.rewrite_verify(off, buf)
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
    let size = d.size_bytes();
    let range = opt.range.clone().unwrap_or(0..size);
    let (start, end) = (range.start, range.end);
    if start >= end || end > size || !start.is_multiple_of(ss as u64) || !end.is_multiple_of(ss as u64) {
        return Err(RunError::Io(io::Error::new(io::ErrorKind::InvalidInput, "empty, unaligned or out-of-bounds disk range")));
    }
    let block = (opt.block_bytes / ss).max(1) * ss;
    let mut e = Engine { d, ss, opt, rep: Report::default(), range, verify: Vec::new(), writing: None };
    let total = end - start;
    let mut buf = vec![0u8; total.min(block as u64) as usize];
    let mut off = start;
    while off < end {
        let len = (end - off).min(block as u64) as usize;
        if let Err(err) = e.block(off, &mut buf[..len], &mut progress) {
            let mut why = format!("device error at byte {off}: {err}");
            if let Some((a, b)) = e.writing {
                let which = if a == b { format!("sector {a} was") } else { format!("sectors {a} to {b} were") };
                why.push_str(&format!("; {which} being written and may not hold valid data"));
            }
            e.rep.aborted = Some(why);
            break;
        }
        if e.rep.cancelled || e.rep.aborted.is_some() || e.stop_if_failing(0) {
            break;
        }
        off += len as u64;
        e.rep.bytes_done = off - start;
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
        transient_reads: u32,
        /// The next writes covering this sector fail with this error code; code 0 stores wrong bytes instead.
        flaky_write: Option<(u64, u32, i32)>,
        /// Given the first sector and the number of sectors of a write, the error it fails with. What was there is lost.
        write_fault: Option<WriteFault>,
    }

    type WriteFault = Box<dyn FnMut(u64, u64) -> Option<i32>>;

    impl Fake {
        fn new(sectors: usize) -> Self {
            let mut data = vec![0u8; sectors * SS];
            for (i, b) in data.iter_mut().enumerate() {
                *b = (i * 7 % 251) as u8;
            }
            Self { id: DeviceId(42), data, bad: HashSet::new(), dead: HashSet::new(), written: BTreeSet::new(), lose_device_at: None, transient_reads: 0, flaky_write: None, write_fault: None }
        }
        fn media() -> io::Error {
            io::Error::from_raw_os_error(MEDIA)
        }
    }

    impl SectorIo for Fake {
        fn settle(&self) {}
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
            if self.transient_reads > 0 {
                self.transient_reads -= 1;
                return Err(Self::media());
            }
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
            if let Some(code) = self.write_fault.as_mut().and_then(|f| f(a, n)) {
                self.data[off as usize..off as usize + buf.len()].fill(0xEE);
                return Err(io::Error::from_raw_os_error(code));
            }
            let mut garble = false;
            if let Some((l, left, code)) = &mut self.flaky_write
                && *left > 0
                && (a..a + n).contains(l)
            {
                *left -= 1;
                // A write that fails half way leaves neither the old nor the new bytes.
                let s = *l as usize * SS;
                self.data[s..s + SS].fill(0xEE);
                if *code != 0 {
                    return Err(io::Error::from_raw_os_error(*code));
                }
                garble = true;
            }
            for l in a..a + n {
                self.bad.remove(&l); // a write lets the drive reallocate the sector
                self.written.insert(l);
            }
            self.data[off as usize..off as usize + buf.len()].copy_from_slice(buf);
            if garble {
                self.data[off as usize] ^= 0xFF;
            }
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
    fn reads_recovering_after_the_initial_retries_keep_the_original_bytes() {
        for mode in [Mode::Repair, Mode::Refresh] {
            let mut d = Fake::new(16);
            d.transient_reads = 4;
            let before = d.data.clone();
            let c = c_for(&d);
            let r = run(&mut d, &c, &opts(mode), |_, _| true).unwrap();
            assert!(r.repaired.is_empty());
            assert!(!d.written.contains(&0));
            assert_eq!(d.data, before);
        }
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
    fn refresh_never_replaces_unreadable_data_with_patterns() {
        let mut d = Fake::new(128);
        d.bad.insert(33);
        let before = d.data.clone();
        let c = cap(&d, Class::Destructive);
        let r = run(&mut d, &c, &opts(Mode::Refresh), |_, _| true).unwrap();
        assert_eq!(r.unrepairable, [33]);
        assert!(r.repaired.is_empty());
        assert!(!d.written.contains(&33));
        assert!(r.verify_mismatch.is_empty());
        for l in (0..128u64).filter(|l| *l != 33) {
            let s = l as usize * SS..(l as usize + 1) * SS;
            assert_eq!(d.data[s.clone()], before[s]);
        }
        assert_eq!(d.written.len(), 127);
    }

    #[test]
    fn refresh_writes_the_data_again_when_a_write_goes_wrong() {
        // A media error, a link error, and a write that reports success but stores something else (in sector 8, the
        // start of a block).
        for (failures, code) in [(2, MEDIA), (2, 5), (1, 0)] {
            let mut d = Fake::new(32);
            d.flaky_write = Some((8, failures, code));
            let before = d.data.clone();
            let c = c_for(&d);
            let r = run(&mut d, &c, &opts(Mode::Refresh), |_, _| true).unwrap();
            assert!(d.data == before, "code {code}: the data changed");
            assert!(r.aborted.is_none() && r.unrepairable.is_empty() && r.verify_mismatch.is_empty(), "code {code}: {r:?}");
        }
        // Overwrite reports a mismatch instead of hiding it.
        let mut d = Fake::new(32);
        d.flaky_write = Some((8, 1, 0));
        let c = c_for(&d);
        assert_eq!(run(&mut d, &c, &opts(Mode::Overwrite(Pattern::Zero)), |_, _| true).unwrap().verify_mismatch, [8]);
    }

    /// The disk already failed almost as often as is tolerated. Then the write of a block fails and its first sector
    /// fails once more: the stop has to wait until the rest of the block holds its data again.
    #[test]
    fn a_failing_disk_is_not_given_up_in_the_middle_of_a_block() {
        let mut d = Fake::new(64);
        d.bad.extend(0..7);
        let mut left = 2;
        d.write_fault = Some(Box::new(move |first, _| (first == 8 && left > 0).then(|| { left -= 1; MEDIA })));
        let before = d.data.clone();
        let c = c_for(&d);
        let o = Options { max_unrepairable: 8, ..opts(Mode::Refresh) };
        let r = run(&mut d, &c, &o, |_, _| true).unwrap();
        assert!(d.data == before, "the disk holds something else than before");
        assert_eq!((r.unrepairable.len(), r.repaired.as_slice(), r.aborted), (7, &[8][..], None));

        // The same when sector 8 stays bad. The run stops, but only after sectors 9 to 15 were restored.
        d.write_fault = Some(Box::new(|first, n| (first..first + n).contains(&8).then_some(MEDIA)));
        d.bad.extend(0..7);
        let r = run(&mut d, &c, &o, |_, _| true).unwrap();
        assert!(r.aborted.unwrap().contains("could not be repaired"));
        assert_eq!(r.unrepairable, [0, 1, 2, 3, 4, 5, 6, 8]);
        let wrong: Vec<usize> = (0..64).filter(|i| d.data[i * SS..(i + 1) * SS] != before[i * SS..(i + 1) * SS]).collect();
        assert_eq!(wrong, [8], "every sector that takes data has its own");
    }

    #[test]
    fn a_sector_with_two_problems_is_counted_once() {
        // The write fails in the block and alone, which also leaves wrong bytes for the read-back to find.
        let mut d = Fake::new(32);
        d.flaky_write = Some((8, 2, MEDIA));
        let before = d.data.clone();
        let c = c_for(&d);
        let r = run(&mut d, &c, &opts(Mode::Refresh), |_, _| true).unwrap();
        assert_eq!((r.repaired.as_slice(), r.unrepairable.len(), r.verify_mismatch.len()), (&[8][..], 0, 0));
        assert!(d.data == before);
        // An overwrite does not try again; it reports the sector, once.
        d.flaky_write = Some((8, 2, MEDIA));
        let r = run(&mut d, &c, &opts(Mode::Overwrite(Pattern::Zero)), |_, _| true).unwrap();
        assert_eq!((r.unrepairable.as_slice(), r.verify_mismatch.len()), (&[8][..], 0));
    }

    #[test]
    fn a_link_error_while_restoring_is_retried_and_loses_no_bad_sector_from_the_report() {
        // Sectors 8 to 10 fail in the block and alone. When they are written again, the link fails `link` times first.
        let run_with = |link: u32| {
            let mut d = Fake::new(32);
            let (mut alone, mut link) = (0, link);
            d.write_fault = Some(Box::new(move |first, n| {
                if n > 1 {
                    return (first == 8).then_some(MEDIA);
                }
                if !(8..11).contains(&first) {
                    return None;
                }
                alone += 1;
                if alone <= 3 {
                    return Some(MEDIA);
                }
                link = link.checked_sub(1)?;
                Some(5)
            }));
            let before = d.data.clone();
            let c = c_for(&d);
            let r = run(&mut d, &c, &opts(Mode::Refresh), |_, _| true).unwrap();
            (r, d.data == before)
        };
        let (r, intact) = run_with(2);
        assert!(intact && r.aborted.is_none() && r.unrepairable.is_empty(), "{r:?}");
        assert_eq!(r.repaired, [8, 9, 10]);
        let (r, _) = run_with(99);
        assert!(r.aborted.unwrap().contains("sectors 8 to 15 were being written"));
        assert_eq!(r.unrepairable, [8, 9, 10], "known to be bad when the link was lost");
    }

    #[test]
    fn an_abort_names_the_sectors_that_were_being_written() {
        for (mode, sectors) in [(Mode::Refresh, "sectors 8 to 15 were"), (Mode::Repair, "sector 10 was")] {
            let mut d = Fake::new(32);
            if mode == Mode::Repair {
                d.bad.insert(10);
            }
            d.flaky_write = Some((10, 99, 5));
            let c = c_for(&d);
            let why = run(&mut d, &c, &opts(mode), |_, _| true).unwrap().aborted.unwrap();
            assert!(why.contains(sectors), "{why}");
        }
        // Nothing was being written when a read failed.
        let mut d = Fake::new(32);
        d.lose_device_at = Some(3);
        let c = c_for(&d);
        assert!(!run(&mut d, &c, &opts(Mode::Refresh), |_, _| true).unwrap().aborted.unwrap().contains("written"));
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
        assert_eq!(r.unrepairable.len(), 50);

        let mut g = Fake::new(64);
        g.lose_device_at = Some(20);
        let cg = c_for(&g);
        let r = run(&mut g, &cg, &opts(Mode::Refresh), |_, _| true).unwrap();
        assert!(r.aborted.as_deref().unwrap().contains("device error"));
        assert!(r.bytes_done < 64 * SS as u64);
    }

    #[test]
    fn uncertain_failures_and_invalid_ranges_never_authorize_repairs() {
        for code in [5, 121, 483, 1117] {
            assert!(!media_error(&io::Error::from_raw_os_error(code)));
        }
        let mut d = Fake::new(32);
        let cap = c_for(&d);
        for range in [1..512, 0..0, 0..513, 0..65536] {
            let o = Options { range: Some(range), ..opts(Mode::Overwrite(Pattern::Zero)) };
            assert!(run(&mut d, &cap, &o, |_, _| true).is_err());
        }
        d.bad.extend(0..32);
        let r = run(&mut d, &cap, &opts(Mode::Repair), |_, _| false).unwrap();
        assert!(r.cancelled);
        assert_eq!(r.bytes_done, SS as u64);
        assert!(d.written.is_empty());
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
