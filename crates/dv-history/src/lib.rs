//! Per-drive history in a fixed-size ring file.
//!
//! Design goals:
//! * **Bounded.** A file never grows past `HEADER + capacity × RECORD` bytes; memory use is one record at a time.
//! * **Crash-safe.** Every record carries a sequence number and a CRC-32. A torn or corrupt record is skipped on
//!   read, never trusted. The header is rewritten only on creation.
//! * **Cheap to write.** One 48-byte positioned write per sample, so recording history never needs to read the file.
//!
//! File layout (little-endian):
//! ```text
//! header (32 B): magic "DVGHIST1", version u32, record size u32, capacity u32, reserved[12]
//! record (48 B): seq u64 (0 = empty), time_s u64, health u8 (255 = unknown), status u8, temp_c i16 (i16::MIN =
//!                unknown), power_on_hours u32, read_mb u64, written_mb u64, problems u32, crc32 u32 (over bytes 0..44)
//! ```
//! Slot of record `seq` is `(seq - 1) % capacity`.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const MAGIC: &[u8; 8] = b"DVGHIST1";
pub const VERSION: u32 = 1;
pub const HEADER: usize = 32;
pub const RECORD: usize = 48;
/// Default capacity: one sample every 10 minutes for ~2 weeks, or hourly for ~6 months. 4096 × 48 B = 192 KiB.
pub const DEFAULT_CAPACITY: u32 = 4096;
const MAX_CAPACITY: u32 = 1 << 20;

/// One history sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Record {
    pub seq: u64,
    pub time_s: u64,
    pub health: Option<u8>,
    /// Caller-defined status code (e.g. 0 good, 1 warning, 2 critical).
    pub status: u8,
    pub temp_c: Option<i16>,
    pub power_on_hours: u32,
    pub read_mb: u64,
    pub written_mb: u64,
    /// Count of problem indicators (reallocated + pending + ... or NVMe media errors), capped at u32::MAX.
    pub problems: u32,
}

impl Record {
    fn encode(&self) -> [u8; RECORD] {
        let mut b = [0u8; RECORD];
        b[0..8].copy_from_slice(&self.seq.to_le_bytes());
        b[8..16].copy_from_slice(&self.time_s.to_le_bytes());
        b[16] = self.health.unwrap_or(255);
        b[17] = self.status;
        b[18..20].copy_from_slice(&self.temp_c.unwrap_or(i16::MIN).to_le_bytes());
        b[20..24].copy_from_slice(&self.power_on_hours.to_le_bytes());
        b[24..32].copy_from_slice(&self.read_mb.to_le_bytes());
        b[32..40].copy_from_slice(&self.written_mb.to_le_bytes());
        b[40..44].copy_from_slice(&self.problems.to_le_bytes());
        let c = crc32(&b[..44]);
        b[44..48].copy_from_slice(&c.to_le_bytes());
        b
    }

    fn decode(b: &[u8; RECORD]) -> Option<Self> {
        let crc = u32::from_le_bytes([b[44], b[45], b[46], b[47]]);
        let seq = u64::from_le_bytes(b[0..8].try_into().ok()?);
        if seq == 0 || crc32(&b[..44]) != crc {
            return None;
        }
        let u64_at = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap_or([0; 8]));
        let t = i16::from_le_bytes([b[18], b[19]]);
        Some(Self {
            seq,
            time_s: u64_at(8),
            health: (b[16] != 255).then_some(b[16].min(100)),
            status: b[17],
            temp_c: (t != i16::MIN).then_some(t),
            power_on_hours: u32::from_le_bytes([b[20], b[21], b[22], b[23]]),
            read_mb: u64_at(24),
            written_mb: u64_at(32),
            problems: u32::from_le_bytes([b[40], b[41], b[42], b[43]]),
        })
    }
}

/// CRC-32 (IEEE 802.3, reflected, poly 0xEDB88320), bitwise: tiny and fast enough for 44-byte records.
pub fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xEDB8_8320 } else { c >> 1 };
        }
    }
    !c
}

/// How one kind of record is stored in a ring file: its magic, its size, and its encoding.
pub trait Codec {
    const MAGIC: &'static [u8; 8];
    const RECORD: usize;
    type Item: Clone;
    fn seq(item: &Self::Item) -> u64;
    fn set_seq(item: &mut Self::Item, seq: u64);
    /// Writes the record into `out` (`RECORD` bytes), including its CRC.
    fn encode(item: &Self::Item, out: &mut [u8]);
    /// `None` for an empty, torn or corrupt slot.
    fn decode(b: &[u8]) -> Option<Self::Item>;
}

/// The summary history: one [`Record`] per sample.
#[derive(Debug)]
pub struct Summary;

impl Codec for Summary {
    const MAGIC: &'static [u8; 8] = MAGIC;
    const RECORD: usize = RECORD;
    type Item = Record;
    fn seq(r: &Record) -> u64 {
        r.seq
    }
    fn set_seq(r: &mut Record, seq: u64) {
        r.seq = seq;
    }
    fn encode(r: &Record, out: &mut [u8]) {
        out.copy_from_slice(&r.encode());
    }
    fn decode(b: &[u8]) -> Option<Record> {
        Record::decode(b.try_into().ok()?)
    }
}

/// How long opening waits for another program that has the same file open.
const LOCK_WAIT: Duration = Duration::from_millis(500);

/// Takes the exclusive lock. The app, `dvg` and the monitor open the same files, each for the few milliseconds one read
/// or append takes, so a short wait is enough; it is bounded so that nobody can hold up a monitor cycle.
fn lock(file: &File) -> io::Result<()> {
    let start = Instant::now();
    loop {
        match fs4::FileExt::try_lock(file) {
            Err(fs4::TryLockError::WouldBlock) if start.elapsed() < LOCK_WAIT => std::thread::sleep(Duration::from_millis(10)),
            r => return r.map_err(io::Error::from),
        }
    }
}

/// Whether the file holds nothing but zeros. Leaves the position at the start.
fn only_zeros(file: &mut File) -> io::Result<bool> {
    let mut buf = [0u8; 4096];
    let zeros = loop {
        match file.read(&mut buf)? {
            0 => break true,
            n if buf[..n].iter().any(|&b| b != 0) => break false,
            _ => {}
        }
    };
    file.seek(SeekFrom::Start(0))?;
    Ok(zeros)
}

/// The summary history ring of a drive.
pub type Ring = RingFile<Summary>;

/// An open ring file of `C` records.
#[derive(Debug)]
pub struct RingFile<C: Codec> {
    file: File,
    path: PathBuf,
    capacity: u32,
    next_seq: u64,
    buf: Vec<u8>,
    _codec: std::marker::PhantomData<C>,
}

impl<C: Codec> RingFile<C> {
    /// Opens or creates the ring at `path`. An existing file with a different capacity keeps its own capacity.
    pub fn open(path: &Path, capacity: u32) -> io::Result<Self> {
        let capacity = capacity.max(2);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(path)?;
        // Keep the sequence scan and all subsequent appends under the same lock.
        lock(&file)?;
        let file_len = |n| HEADER as u64 + u64::from(n) * C::RECORD as u64;
        let mut len = file.metadata()?.len();
        // Power was lost while the file was created: the size is there, the contents never arrived.
        if len != 0 && len <= file_len(capacity) && only_zeros(&mut file)? {
            len = 0;
        }
        let capacity = if len != 0 {
            let mut h = [0u8; HEADER];
            file.read_exact(&mut h)?;
            if &h[0..8] != C::MAGIC {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "not a Disk Vanguard history file of this kind"));
            }
            let rs = u32::from_le_bytes([h[12], h[13], h[14], h[15]]) as usize;
            if rs != C::RECORD {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported history record size"));
            }
            let cap = u32::from_le_bytes([h[16], h[17], h[18], h[19]]);
            if h[8..12] != VERSION.to_le_bytes() || !(2..=MAX_CAPACITY).contains(&cap) || !(len == file_len(cap) || (len < file_len(cap) && cap == capacity)) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid history version, capacity or file size"));
            }
            if len < file_len(cap) {
                // Creation stopped after the header. The slots that are missing were never written.
                file.set_len(file_len(cap))?;
            }
            cap
        } else {
            if capacity > MAX_CAPACITY {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "history capacity too large"));
            }
            let mut h = [0u8; HEADER];
            h[0..8].copy_from_slice(C::MAGIC);
            h[8..12].copy_from_slice(&VERSION.to_le_bytes());
            h[12..16].copy_from_slice(&(C::RECORD as u32).to_le_bytes());
            h[16..20].copy_from_slice(&capacity.to_le_bytes());
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&h)?;
            file.set_len(file_len(capacity))?;
            file.sync_all()?;
            capacity
        };
        let mut ring = Self { file, path: path.to_path_buf(), capacity, next_seq: 1, buf: vec![0; C::RECORD], _codec: std::marker::PhantomData };
        if len != 0 {
            let mut max = 0;
            ring.scan(|r| max = max.max(C::seq(&r)))?;
            ring.next_seq = max.checked_add(1).ok_or_else(|| io::Error::other("history sequence exhausted"))?;
        }
        Ok(ring)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    fn slot_offset(&self, seq: u64) -> u64 {
        HEADER as u64 + ((seq - 1) % u64::from(self.capacity)) * C::RECORD as u64
    }

    fn read_slot(&mut self, slot: u64) -> io::Result<Option<C::Item>> {
        self.file.seek(SeekFrom::Start(HEADER as u64 + slot * C::RECORD as u64))?;
        match self.file.read_exact(&mut self.buf) {
            Ok(()) => Ok(C::decode(&self.buf)),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn scan(&mut self, mut visit: impl FnMut(C::Item)) -> io::Result<()> {
        self.file.seek(SeekFrom::Start(HEADER as u64))?;
        let mut input = io::BufReader::with_capacity(64 * 1024, &self.file);
        for slot in 0..u64::from(self.capacity) {
            input.read_exact(&mut self.buf)?;
            if let Some(r) = C::decode(&self.buf)
                && C::seq(&r) > 0 && (C::seq(&r) - 1) % u64::from(self.capacity) == slot {
                visit(r);
            }
        }
        Ok(())
    }

    /// Appends a record (its sequence number is assigned here) with one positioned write. Returns the number.
    pub fn append(&mut self, mut r: C::Item) -> io::Result<u64> {
        let seq = self.next_seq;
        let next = seq.checked_add(1).ok_or_else(|| io::Error::other("history sequence exhausted"))?;
        C::set_seq(&mut r, seq);
        let off = self.slot_offset(seq);
        C::encode(&r, &mut self.buf);
        self.file.seek(SeekFrom::Start(off))?;
        self.file.write_all(&self.buf)?;
        self.next_seq = next;
        Ok(seq)
    }

    /// Flushes to stable storage (call at most every few minutes; the OS cache absorbs the rest).
    pub fn sync(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    /// All valid records, oldest first. Corrupt or torn slots are skipped.
    pub fn read_all(&mut self) -> io::Result<Vec<C::Item>> {
        let mut v = Vec::new();
        self.scan(|r| v.push(r))?;
        v.sort_by_key(|r| C::seq(r));
        Ok(v)
    }

    /// The newest valid record.
    pub fn last(&mut self) -> io::Result<Option<C::Item>> {
        if self.next_seq <= 1 {
            return Ok(None);
        }
        let seq = self.next_seq - 1;
        let slot = (seq - 1) % u64::from(self.capacity);
        Ok(self.read_slot(slot)?.filter(|r| C::seq(r) == seq))
    }
}

// ------------------------------------------------------------------------------------------------ attribute history

/// Attribute values kept per snapshot.
pub const ATTR_SLOTS: usize = 30;
/// Snapshot record size: seq u64, time_s u64, kind u8, count u8, reserved [2], 30 × (id u8, current u8, raw u64),
/// crc32 u32 over the bytes before it.
pub const ATTR_RECORD: usize = 20 + ATTR_SLOTS * 10 + 4;
/// Default capacity of an attribute history: 2048 × 324 B ≈ 648 KiB.
pub const ATTR_CAPACITY: u32 = 2048;

/// What the ids in a snapshot refer to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AttrKind {
    /// ATA S.M.A.R.T. attribute ids.
    #[default]
    Ata,
    /// NVMe health-log fields, numbered by the caller.
    Nvme,
}

/// One attribute value in a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AttrValue {
    pub id: u8,
    /// Normalized value (ATA); 0 for NVMe.
    pub current: u8,
    pub raw: u64,
}

/// Every attribute of a drive at one moment.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AttrSnapshot {
    pub seq: u64,
    pub time_s: u64,
    pub kind: AttrKind,
    pub values: Vec<AttrValue>,
}

/// The attribute history: one [`AttrSnapshot`] per sample.
#[derive(Debug)]
pub struct Attributes;

impl Codec for Attributes {
    const MAGIC: &'static [u8; 8] = b"DVGATTR1";
    const RECORD: usize = ATTR_RECORD;
    type Item = AttrSnapshot;
    fn seq(s: &AttrSnapshot) -> u64 {
        s.seq
    }
    fn set_seq(s: &mut AttrSnapshot, seq: u64) {
        s.seq = seq;
    }
    fn encode(s: &AttrSnapshot, b: &mut [u8]) {
        b.fill(0);
        b[0..8].copy_from_slice(&s.seq.to_le_bytes());
        b[8..16].copy_from_slice(&s.time_s.to_le_bytes());
        b[16] = match s.kind {
            AttrKind::Ata => 0,
            AttrKind::Nvme => 1,
        };
        let n = s.values.len().min(ATTR_SLOTS);
        b[17] = n as u8;
        for (i, v) in s.values.iter().take(n).enumerate() {
            let o = 20 + i * 10;
            b[o] = v.id;
            b[o + 1] = v.current;
            b[o + 2..o + 10].copy_from_slice(&v.raw.to_le_bytes());
        }
        let end = ATTR_RECORD - 4;
        let c = crc32(&b[..end]);
        b[end..].copy_from_slice(&c.to_le_bytes());
    }
    fn decode(b: &[u8]) -> Option<AttrSnapshot> {
        let end = ATTR_RECORD - 4;
        if b.len() != ATTR_RECORD {
            return None;
        }
        let seq = u64::from_le_bytes(b[0..8].try_into().ok()?);
        if seq == 0 || crc32(&b[..end]) != u32::from_le_bytes(b[end..].try_into().ok()?) {
            return None;
        }
        let kind = match b[16] {
            0 => AttrKind::Ata,
            1 => AttrKind::Nvme,
            _ => return None,
        };
        let n = usize::from(b[17]).min(ATTR_SLOTS);
        let values = (0..n)
            .map(|i| {
                let o = 20 + i * 10;
                AttrValue { id: b[o], current: b[o + 1], raw: u64::from_le_bytes(b[o + 2..o + 10].try_into().unwrap_or([0; 8])) }
            })
            .collect();
        Some(AttrSnapshot { seq, time_s: u64::from_le_bytes(b[8..16].try_into().ok()?), kind, values })
    }
}

/// The attribute history ring of a drive.
pub type AttrRing = RingFile<Attributes>;

/// File name for a drive's attribute history: `<model>_<serial>.dva`.
pub fn attr_file_name(model: &str, serial: &str) -> String {
    let f = file_name(model, serial);
    format!("{}.dva", f.strip_suffix(".dvh").unwrap_or(&f))
}

/// File name for a drive's history: `<model>_<serial>.dvh` with unsafe characters replaced.
pub fn file_name(model: &str, serial: &str) -> String {
    let clean = |s: &str| s.trim().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect::<String>();
    format!("{}_{}.dvh", clean(model), clean(serial))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("dvg-hist-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    fn rec(t: u64, h: u8) -> Record {
        Record { time_s: t, health: Some(h), temp_c: Some(40), power_on_hours: t as u32, ..Default::default() }
    }

    #[test]
    fn crc_reference() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn append_read_and_wrap() {
        let p = tmp("wrap");
        let mut r = Ring::open(&p, 4).unwrap();
        for i in 1..=6 {
            r.append(rec(i, 100 - i as u8)).unwrap();
        }
        let all = r.read_all().unwrap();
        assert_eq!(all.iter().map(|x| x.seq).collect::<Vec<_>>(), vec![3, 4, 5, 6]);
        assert_eq!(r.last().unwrap().unwrap().health, Some(94));
        assert_eq!(std::fs::metadata(&p).unwrap().len(), (HEADER + 4 * RECORD) as u64, "file never grows");
        drop(r);
        // Reopen continues the sequence.
        let mut r = Ring::open(&p, 999).unwrap();
        assert_eq!(r.capacity(), 4, "existing capacity is kept");
        assert_eq!(r.append(rec(7, 90)).unwrap(), 7);
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn rejects_overlapping_writers_and_damaged_headers() {
        let p = tmp("bounds");
        let first = Ring::open(&p, 4).unwrap();
        assert!(Ring::open(&p, 4).is_err());
        drop(first);
        let mut data = std::fs::read(&p).unwrap();
        data[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        std::fs::write(&p, &data).unwrap();
        assert!(Ring::open(&p, 4).is_err());
        std::fs::write(&p, b"short").unwrap();
        assert!(Ring::open(&p, 4).is_err());
        assert_eq!(std::fs::read(&p).unwrap(), b"short");
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn waits_for_another_program_to_finish() {
        let p = tmp("wait");
        let mut first = Ring::open(&p, 4).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let path = p.clone();
        let reader = std::thread::spawn(move || {
            tx.send(()).unwrap();
            Ring::open(&path, 4).and_then(|mut r| r.read_all())
        });
        rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        first.append(rec(1, 90)).unwrap();
        drop(first);
        assert_eq!(reader.join().unwrap().unwrap().len(), 1);
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn a_file_whose_creation_was_interrupted_is_used_again() {
        let p = tmp("interrupted");
        drop(Ring::open(&p, 4).unwrap());
        let whole = std::fs::read(&p).unwrap();
        // The header without its slots, the header and one record (0.4.0 went on appending to such a file), and the full
        // size or part of it without any contents.
        let mut one = whole[..HEADER].to_vec();
        one.extend(Record { seq: 1, ..rec(1, 90) }.encode());
        for (left, kept) in [(whole[..HEADER].to_vec(), 0), (one, 1), (vec![0; whole.len()], 0), (vec![0; 7], 0)] {
            std::fs::write(&p, &left).unwrap();
            let mut r = Ring::open(&p, 4).unwrap();
            assert_eq!(r.read_all().unwrap().len(), kept);
            assert_eq!(r.append(rec(2, 90)).unwrap(), kept as u64 + 1);
            drop(r);
            assert_eq!(std::fs::metadata(&p).unwrap().len(), whole.len() as u64);
        }
        // A file with other contents, or of another size than its header says, is left alone.
        let mut data = whole.clone();
        data.push(1);
        std::fs::write(&p, &data).unwrap();
        assert!(Ring::open(&p, 4).is_err());
        std::fs::write(&p, &whole[..HEADER + 1]).unwrap();
        assert!(Ring::open(&p, 5).is_err());
        assert_eq!(std::fs::read(&p).unwrap().len(), HEADER + 1);
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn corrupt_records_are_skipped() {
        let p = tmp("corrupt");
        let mut r = Ring::open(&p, 8).unwrap();
        for i in 1..=3 {
            r.append(rec(i, 99)).unwrap();
        }
        drop(r);
        let mut bytes = std::fs::read(&p).unwrap();
        bytes[HEADER + RECORD + 10] ^= 0xFF; // damage record 2
        std::fs::write(&p, &bytes).unwrap();
        let mut r = Ring::open(&p, 8).unwrap();
        assert_eq!(r.read_all().unwrap().iter().map(|x| x.seq).collect::<Vec<_>>(), vec![1, 3]);
        std::fs::remove_file(&p).ok();
    }

    #[test]
    fn rejects_foreign_files_and_unknowns_roundtrip() {
        let p = tmp("foreign");
        std::fs::write(&p, b"definitely not a history file at all......").unwrap();
        assert!(Ring::open(&p, 8).is_err());
        std::fs::remove_file(&p).ok();
        let r = Record { seq: 5, time_s: 1, health: None, temp_c: None, ..Default::default() };
        assert_eq!(Record::decode(&r.encode()), Some(r));
        assert_eq!(file_name(" WDC PC SN530 ", "2102AB000000"), "WDC_PC_SN530_2102AB000000.dvh");
    }

    #[test]
    fn attribute_snapshots_round_trip_and_wrap() {
        let p = tmp("attrs");
        let mut r = AttrRing::open(&p, 3).unwrap();
        for i in 1..=4u64 {
            let values = vec![AttrValue { id: 5, current: 100, raw: i }, AttrValue { id: 194, current: 60, raw: 40 + i }];
            r.append(AttrSnapshot { time_s: i * 60, kind: AttrKind::Ata, values, ..Default::default() }).unwrap();
        }
        let all = r.read_all().unwrap();
        assert_eq!(all.iter().map(|s| s.seq).collect::<Vec<_>>(), vec![2, 3, 4]);
        assert_eq!(all[2].values[1], AttrValue { id: 194, current: 60, raw: 44 });
        assert_eq!(std::fs::metadata(&p).unwrap().len(), (HEADER + 3 * ATTR_RECORD) as u64);
        drop(r);
        // A summary ring cannot open an attribute file, and the reverse.
        assert!(Ring::open(&p, 3).is_err());
        let q = tmp("attrs-summary");
        Ring::open(&q, 3).unwrap();
        assert!(AttrRing::open(&q, 3).is_err());
        std::fs::remove_file(&p).ok();
        std::fs::remove_file(&q).ok();
        assert_eq!(attr_file_name("WDC X", "SN1"), "WDC_X_SN1.dva");
    }
}
