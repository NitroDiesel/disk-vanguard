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

pub const MAGIC: &[u8; 8] = b"DVGHIST1";
pub const VERSION: u32 = 1;
pub const HEADER: usize = 32;
pub const RECORD: usize = 48;
/// Default capacity: one sample every 10 minutes for ~2 weeks, or hourly for ~6 months. 4096 × 48 B = 192 KiB.
pub const DEFAULT_CAPACITY: u32 = 4096;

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

/// An open history ring file.
#[derive(Debug)]
pub struct Ring {
    file: File,
    path: PathBuf,
    capacity: u32,
    next_seq: u64,
}

impl Ring {
    /// Opens or creates the ring at `path`. An existing file with a different capacity keeps its own capacity.
    pub fn open(path: &Path, capacity: u32) -> io::Result<Self> {
        let capacity = capacity.max(2);
        let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let len = file.metadata()?.len();
        let capacity = if len >= HEADER as u64 {
            let mut h = [0u8; HEADER];
            file.read_exact(&mut h)?;
            if &h[0..8] != MAGIC {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "not a Disk Vanguard history file"));
            }
            let rs = u32::from_le_bytes([h[12], h[13], h[14], h[15]]) as usize;
            if rs != RECORD {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "unsupported history record size"));
            }
            u32::from_le_bytes([h[16], h[17], h[18], h[19]]).max(2)
        } else {
            let mut h = [0u8; HEADER];
            h[0..8].copy_from_slice(MAGIC);
            h[8..12].copy_from_slice(&VERSION.to_le_bytes());
            h[12..16].copy_from_slice(&(RECORD as u32).to_le_bytes());
            h[16..20].copy_from_slice(&capacity.to_le_bytes());
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&h)?;
            file.set_len((HEADER + capacity as usize * RECORD) as u64)?;
            file.sync_all()?;
            capacity
        };
        let mut ring = Self { file, path: path.to_path_buf(), capacity, next_seq: 1 };
        ring.next_seq = ring.scan_max_seq()? + 1;
        Ok(ring)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn capacity(&self) -> u32 {
        self.capacity
    }

    fn slot_offset(&self, seq: u64) -> u64 {
        HEADER as u64 + ((seq - 1) % u64::from(self.capacity)) * RECORD as u64
    }

    fn read_slot(&mut self, slot: u64) -> io::Result<Option<Record>> {
        let mut b = [0u8; RECORD];
        self.file.seek(SeekFrom::Start(HEADER as u64 + slot * RECORD as u64))?;
        match self.file.read_exact(&mut b) {
            Ok(()) => Ok(Record::decode(&b)),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn scan_max_seq(&mut self) -> io::Result<u64> {
        let mut max = 0;
        for s in 0..u64::from(self.capacity) {
            if let Some(r) = self.read_slot(s)? {
                max = max.max(r.seq);
            }
        }
        Ok(max)
    }

    /// Appends a record (its `seq` is assigned here) with one positioned write. Returns the sequence number.
    pub fn append(&mut self, mut r: Record) -> io::Result<u64> {
        r.seq = self.next_seq;
        let off = self.slot_offset(r.seq);
        self.file.seek(SeekFrom::Start(off))?;
        self.file.write_all(&r.encode())?;
        self.next_seq += 1;
        Ok(r.seq)
    }

    /// Flushes to stable storage (call at most every few minutes; the OS cache absorbs the rest).
    pub fn sync(&self) -> io::Result<()> {
        self.file.sync_data()
    }

    /// All valid records, oldest first. Corrupt or torn slots are skipped.
    pub fn read_all(&mut self) -> io::Result<Vec<Record>> {
        let mut v = Vec::with_capacity(self.capacity as usize);
        for s in 0..u64::from(self.capacity) {
            if let Some(r) = self.read_slot(s)? {
                v.push(r);
            }
        }
        v.sort_by_key(|r| r.seq);
        Ok(v)
    }

    /// The newest valid record.
    pub fn last(&mut self) -> io::Result<Option<Record>> {
        if self.next_seq <= 1 {
            return Ok(None);
        }
        let seq = self.next_seq - 1;
        let slot = (seq - 1) % u64::from(self.capacity);
        Ok(self.read_slot(slot)?.filter(|r| r.seq == seq))
    }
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
}
