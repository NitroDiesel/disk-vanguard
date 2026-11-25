//! ATA logs: SMART self-test log (06h), extended self-test log (07h), summary/comprehensive error log
//! (01h/02h) count, Device Statistics (04h) and the SCT status response (E0h). All parsers are allocation-free;
//! larger logs hand back borrowing views.
use crate::bytes::{checksum_ok, le16, le32, le64, need};
use crate::ParseError;

const SECTOR: usize = 512;

// ---------------------------------------------------------------------------------------------------------------
// Self-test logs
// ---------------------------------------------------------------------------------------------------------------

/// Result of one self-test run, from the high nibble of the descriptor status byte (ACS-4 §7.53.7 table).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelfTestResult {
    Completed,
    AbortedByHost,
    InterruptedByReset,
    FatalError,
    UnknownFailure,
    ElectricalFailure,
    ServoFailure,
    ReadFailure,
    HandlingDamage,
    InProgress,
    /// Reserved or vendor-specific nibble.
    Other(u8),
}

impl SelfTestResult {
    pub fn from_nibble(n: u8) -> Self {
        match n & 0xF {
            0 => Self::Completed,
            1 => Self::AbortedByHost,
            2 => Self::InterruptedByReset,
            3 => Self::FatalError,
            4 => Self::UnknownFailure,
            5 => Self::ElectricalFailure,
            6 => Self::ServoFailure,
            7 => Self::ReadFailure,
            8 => Self::HandlingDamage,
            0xF => Self::InProgress,
            x => Self::Other(x),
        }
    }
    /// The test ran to the end and the device reported a failure (not an abort, not in progress).
    pub fn is_failure(self) -> bool {
        matches!(
            self,
            Self::FatalError | Self::UnknownFailure | Self::ElectricalFailure | Self::ServoFailure | Self::ReadFailure | Self::HandlingDamage
        )
    }
}

/// Self-test type, from the LBA low (subcommand) value that started the test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelfTestKind {
    Offline,
    Short,
    Extended,
    Conveyance,
    Selective,
    Other(u8),
}

impl SelfTestKind {
    pub fn from_subcommand(s: u8) -> Self {
        match s & 0x7F {
            0 => Self::Offline,
            1 => Self::Short,
            2 => Self::Extended,
            3 => Self::Conveyance,
            4 => Self::Selective,
            _ => Self::Other(s),
        }
    }
}

/// One self-test log descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfTestEntry {
    /// Raw LBA low subcommand (bit 7 = captive mode).
    pub subcommand: u8,
    /// Raw status byte: high nibble result, low nibble remaining percent / 10.
    pub status: u8,
    /// Power-on hours at the time the test finished (lifetime timestamp, hours).
    pub hours: u16,
    pub checkpoint: u8,
    /// LBA of the first failure, only when the device reported a failing test with a valid address.
    pub failing_lba: Option<u64>,
}

impl SelfTestEntry {
    const EMPTY: Self = Self { subcommand: 0, status: 0, hours: 0, checkpoint: 0, failing_lba: None };

    pub fn kind(&self) -> SelfTestKind {
        SelfTestKind::from_subcommand(self.subcommand)
    }
    pub fn captive(&self) -> bool {
        self.subcommand & 0x80 != 0
    }
    pub fn result(&self) -> SelfTestResult {
        SelfTestResult::from_nibble(self.status >> 4)
    }
    /// Percent of the test left to run (only meaningful for [`SelfTestResult::InProgress`]).
    pub fn remaining_percent(&self) -> u8 {
        (self.status & 0xF) * 10
    }

    /// `lba_bytes` holds the descriptor's failing LBA (4 or 6 bytes, little-endian).
    fn from_raw(sub: u8, status: u8, hours: u16, checkpoint: u8, lba_bytes: &[u8]) -> Self {
        let lba = lba_bytes.iter().rev().fold(0u64, |a, &x| (a << 8) | u64::from(x));
        let all_ones = lba_bytes.iter().all(|&x| x == 0xFF);
        let has_failure = (3..=8).contains(&(status >> 4));
        Self { subcommand: sub, status, hours, checkpoint, failing_lba: (has_failure && !all_ones).then_some(lba) }
    }
}

/// A self-test log with up to `N` entries, newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfTestLog<const N: usize> {
    pub revision: u16,
    len: u8,
    entries: [SelfTestEntry; N],
    /// Checksum of the first sector summed to zero.
    pub checksum_ok: bool,
}

impl<const N: usize> SelfTestLog<N> {
    /// Entries, most recent first.
    pub fn entries(&self) -> &[SelfTestEntry] {
        &self.entries[..self.len as usize]
    }
    pub fn latest(&self) -> Option<&SelfTestEntry> {
        self.entries().first()
    }
}

/// SMART self-test log (SMART READ LOG address 06h): 21 descriptors.
pub type SmartSelfTestLog = SelfTestLog<21>;
/// Extended self-test log (GPL address 07h): up to 3 sectors x 19 descriptors.
pub type ExtSelfTestLog = SelfTestLog<57>;

const EXT_PER_SECTOR: usize = 19;
const EXT_MAX_SECTORS: usize = 3;

impl SelfTestLog<21> {
    /// Parses SMART log 06h (one sector).
    pub fn parse_smart(b: &[u8]) -> Result<Self, ParseError> {
        need(b, SECTOR)?;
        let index = usize::from(b[508]);
        if index > 21 {
            return Err(ParseError::Invalid("self-test log index out of range"));
        }
        let mut log = Self { revision: le16(b, 0), len: 0, entries: [SelfTestEntry::EMPTY; 21], checksum_ok: checksum_ok(&b[..SECTOR]) };
        if index == 0 {
            return Ok(log);
        }
        // `index` is the 1-based slot of the newest entry; walk backwards around the ring.
        for step in 0..21 {
            let slot = (index - 1 + 21 - step) % 21;
            let o = 2 + slot * 24;
            let d = &b[o..o + 24];
            if d[..9].iter().all(|&x| x == 0) {
                continue;
            }
            log.push(SelfTestEntry::from_raw(d[0], d[1], le16(d, 2), d[4], &d[5..9]));
        }
        Ok(log)
    }
}

impl SelfTestLog<57> {
    /// Parses GPL log 07h; `b` holds one to three sectors (extra sectors beyond three are ignored).
    pub fn parse_ext(b: &[u8]) -> Result<Self, ParseError> {
        need(b, SECTOR)?;
        let sectors = (b.len() / SECTOR).min(EXT_MAX_SECTORS);
        let total = sectors * EXT_PER_SECTOR;
        let index = usize::from(le16(b, 2));
        if index > total {
            return Err(ParseError::Invalid("extended self-test log index out of range"));
        }
        let mut log = Self { revision: u16::from(b[0]), len: 0, entries: [SelfTestEntry::EMPTY; 57], checksum_ok: checksum_ok(&b[..SECTOR]) };
        if index == 0 {
            return Ok(log);
        }
        for step in 0..total {
            let slot = (index - 1 + total - step) % total;
            let o = (slot / EXT_PER_SECTOR) * SECTOR + 4 + (slot % EXT_PER_SECTOR) * 26;
            let d = &b[o..o + 26];
            if d[..11].iter().all(|&x| x == 0) {
                continue;
            }
            log.push(SelfTestEntry::from_raw(d[0], d[1], le16(d, 2), d[4], &d[5..11]));
        }
        Ok(log)
    }
}

impl<const N: usize> SelfTestLog<N> {
    fn push(&mut self, e: SelfTestEntry) {
        if (self.len as usize) < N {
            self.entries[self.len as usize] = e;
            self.len += 1;
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Summary error log
// ---------------------------------------------------------------------------------------------------------------

/// The most recent error recorded in the SMART summary (01h) or comprehensive (02h) error log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ErrorRecord {
    /// Error register at the time of the error.
    pub error: u8,
    pub count: u8,
    /// 28-bit LBA from LBA low/mid/high plus the low nibble of the device register.
    pub lba: u32,
    pub device: u8,
    pub status: u8,
    /// Device state (low nibble) when the error occurred.
    pub state: u8,
    /// Power-on hours at the time of the error.
    pub hours: u16,
    /// Opcode of the command that caused the error.
    pub command: u8,
}

/// SMART summary error log (log 01h) header information.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmartErrorLog {
    pub revision: u8,
    /// Total number of errors logged by the device over its life (bytes 452-453).
    pub error_count: u16,
    pub last_error: Option<ErrorRecord>,
    pub checksum_ok: bool,
}

impl SmartErrorLog {
    /// Parses the summary (01h) or comprehensive (02h) SMART error log first sector.
    pub fn parse(b: &[u8]) -> Result<Self, ParseError> {
        need(b, SECTOR)?;
        let index = usize::from(b[1]);
        if index > 5 {
            return Err(ParseError::Invalid("error log index out of range"));
        }
        let last_error = (index != 0).then(|| {
            // Five 90-byte records: 5 x 12-byte command structures (oldest first), then a 30-byte error structure.
            let rec = &b[2 + (index - 1) * 90..2 + index * 90];
            let err = &rec[60..90];
            let last_cmd = &rec[48..60];
            ErrorRecord {
                error: err[1],
                count: err[2],
                lba: u32::from(err[3]) | (u32::from(err[4]) << 8) | (u32::from(err[5]) << 16) | (u32::from(err[6] & 0x0F) << 24),
                device: err[6],
                status: err[7],
                state: err[27] & 0x0F,
                hours: le16(err, 28),
                command: last_cmd[7],
            }
        });
        Ok(Self { revision: b[0], error_count: le16(b, 452), last_error, checksum_ok: checksum_ok(&b[..SECTOR]) })
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Device Statistics (GPL log 04h)
// ---------------------------------------------------------------------------------------------------------------

/// Byte offsets of well-known statistics inside their pages (ACS-4 §9.5).
pub mod devstat {
    /// Page 01h, General Statistics.
    pub mod general {
        pub const PAGE: u8 = 0x01;
        pub const POWER_CYCLES: usize = 0x08;
        pub const POWER_ON_HOURS: usize = 0x10;
        pub const LOGICAL_SECTORS_WRITTEN: usize = 0x18;
        pub const WRITE_COMMANDS: usize = 0x20;
        pub const LOGICAL_SECTORS_READ: usize = 0x28;
        pub const READ_COMMANDS: usize = 0x30;
        pub const PENDING_ERRORS: usize = 0x40;
    }
    /// Page 03h, Rotating Media Statistics.
    pub mod rotating {
        pub const PAGE: u8 = 0x03;
        pub const SPINDLE_HOURS: usize = 0x08;
        pub const HEAD_FLYING_HOURS: usize = 0x10;
        pub const HEAD_LOAD_EVENTS: usize = 0x18;
        pub const REALLOCATED_SECTORS: usize = 0x20;
        pub const READ_RECOVERY_ATTEMPTS: usize = 0x28;
        pub const MECHANICAL_START_FAILURES: usize = 0x30;
        pub const REALLOCATION_CANDIDATES: usize = 0x38;
    }
    /// Page 04h, General Errors Statistics.
    pub mod errors {
        pub const PAGE: u8 = 0x04;
        pub const UNCORRECTABLE: usize = 0x08;
        pub const RESETS_DURING_COMMAND: usize = 0x10;
    }
    /// Page 05h, Temperature Statistics (signed degrees Celsius, see [`super::super::DevStat::as_i8`]).
    pub mod temperature {
        pub const PAGE: u8 = 0x05;
        pub const CURRENT: usize = 0x08;
        pub const AVERAGE_SHORT: usize = 0x10;
        pub const AVERAGE_LONG: usize = 0x18;
        pub const HIGHEST: usize = 0x20;
        pub const LOWEST: usize = 0x28;
        pub const TIME_OVER_TEMP: usize = 0x50;
        pub const MAX_OPERATING: usize = 0x58;
        pub const TIME_UNDER_TEMP: usize = 0x60;
        pub const MIN_OPERATING: usize = 0x68;
    }
    /// Page 06h, Transport Statistics.
    pub mod transport {
        pub const PAGE: u8 = 0x06;
        pub const HARDWARE_RESETS: usize = 0x08;
        pub const INTERFACE_CRC_ERRORS: usize = 0x18;
    }
    /// Page 07h, Solid State Device Statistics.
    pub mod ssd {
        pub const PAGE: u8 = 0x07;
        pub const PERCENT_USED: usize = 0x08;
    }
}

/// One 8-byte device statistic: 56-bit value plus status flags in the top byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DevStat {
    /// The 56-bit value (low 7 bytes).
    pub value: u64,
    /// The device supports and reports this statistic (bit 63).
    pub supported: bool,
    /// `value` is valid (bit 62).
    pub valid: bool,
    /// `value` is a normalized 0..100 figure rather than a raw count (bit 61).
    pub normalized: bool,
}

impl DevStat {
    /// Interprets the low byte as a signed value (temperatures).
    pub fn as_i8(&self) -> i8 {
        self.value as u8 as i8
    }
    /// `Some(value)` only if the device flags it as supported and valid.
    pub fn get(&self) -> Option<u64> {
        (self.supported && self.valid).then_some(self.value)
    }
}

/// A borrowed view of one 512-byte Device Statistics log page.
#[derive(Debug, Clone, Copy)]
pub struct DevStatsPage<'a> {
    b: &'a [u8],
}

impl<'a> DevStatsPage<'a> {
    pub fn parse(b: &'a [u8]) -> Result<Self, ParseError> {
        need(b, SECTOR)?;
        Ok(Self { b: &b[..SECTOR] })
    }
    /// Page number from the page header (byte 2).
    pub fn page_number(&self) -> u8 {
        self.b[2]
    }
    /// Log page revision (bytes 0-1).
    pub fn revision(&self) -> u16 {
        le16(self.b, 0)
    }
    /// For page 00h: the page numbers the device supports.
    pub fn supported_pages(&self) -> &'a [u8] {
        let n = usize::from(self.b[8]).min(SECTOR - 9);
        &self.b[9..9 + n]
    }
    /// The statistic at byte `offset` (a multiple of 8 from 8 to 504).
    pub fn stat(&self, offset: usize) -> Option<DevStat> {
        if offset < 8 || offset & 7 != 0 || offset > SECTOR - 8 {
            return None;
        }
        let raw = le64(self.b, offset);
        let flag = |bit: u32| (raw >> bit) & 1 == 1;
        Some(DevStat { value: raw & 0x00FF_FFFF_FFFF_FFFF, supported: flag(63), valid: flag(62), normalized: flag(61) })
    }
    /// `stat(offset)` as a usable value (supported and valid).
    pub fn value(&self, offset: usize) -> Option<u64> {
        self.stat(offset).and_then(|s| s.get())
    }
    /// Iterates all statistics on the page that are supported and valid, as `(offset, value)`.
    pub fn iter(&self) -> impl Iterator<Item = (usize, DevStat)> + '_ {
        (1..SECTOR / 8).filter_map(|i| self.stat(i * 8).filter(|s| s.supported && s.valid).map(|s| (i * 8, s)))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// SCT status (log E0h, after SCT STATUS command; also readable via SMART READ LOG)
// ---------------------------------------------------------------------------------------------------------------

/// SCT Status response (ACS-4 §8.2.? "SCT status").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SctStatus {
    pub format_version: u16,
    pub sct_version: u16,
    pub sct_spec: u16,
    /// Bit 0: segment initialized.
    pub status_flags: u32,
    /// 0 active, 1 standby, 2 sleep, 3 DST in progress, 4 SMART data read in progress, 5 SCT command in progress.
    pub device_state: u8,
    /// Extended status of the last SCT command (0xFFFF while still executing).
    pub ext_status_code: u16,
    pub action_code: u16,
    pub function_code: u16,
    /// Current / this power cycle min / max / lifetime min / max temperature in degrees Celsius.
    pub temperature: Option<i8>,
    pub min_temperature: Option<i8>,
    pub max_temperature: Option<i8>,
    pub life_min_temperature: Option<i8>,
    pub life_max_temperature: Option<i8>,
    pub over_limit_count: u32,
    pub under_limit_count: u32,
}

impl SctStatus {
    pub fn parse(b: &[u8]) -> Result<Self, ParseError> {
        need(b, SECTOR)?;
        let format_version = le16(b, 0);
        if !(1..=3).contains(&format_version) {
            return Err(ParseError::Invalid("unknown SCT status format version"));
        }
        // 0x80 marks "no data" in each temperature byte.
        let t = |o: usize| (b[o] != 0x80).then_some(b[o] as i8);
        Ok(Self {
            format_version,
            sct_version: le16(b, 2),
            sct_spec: le16(b, 4),
            status_flags: le32(b, 6),
            device_state: b[10],
            ext_status_code: le16(b, 12),
            action_code: le16(b, 14),
            function_code: le16(b, 16),
            temperature: t(200),
            min_temperature: t(201),
            max_temperature: t(202),
            life_min_temperature: t(203),
            life_max_temperature: t(204),
            over_limit_count: le32(b, 206),
            under_limit_count: le32(b, 210),
        })
    }
    pub fn segment_initialized(&self) -> bool {
        self.status_flags & 1 != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seal(b: &mut [u8]) {
        b[511] = 0;
        let sum = b[..512].iter().fold(0u8, |a, &x| a.wrapping_add(x));
        b[511] = 0u8.wrapping_sub(sum);
    }

    // ----- self-test log 06h -----

    fn put_smart_entry(b: &mut [u8; 512], slot: usize, sub: u8, status: u8, hours: u16, cp: u8, lba: u32) {
        let o = 2 + slot * 24;
        b[o] = sub;
        b[o + 1] = status;
        b[o + 2..o + 4].copy_from_slice(&hours.to_le_bytes());
        b[o + 4] = cp;
        b[o + 5..o + 9].copy_from_slice(&lba.to_le_bytes());
    }

    #[test]
    fn smart_self_test_log_orders_newest_first() {
        let mut b = [0u8; 512];
        b[0] = 1;
        put_smart_entry(&mut b, 0, 1, 0x00, 1000, 0, 0xFFFF_FFFF);
        put_smart_entry(&mut b, 1, 2, 0x70, 1500, 0x61, 123_456);
        put_smart_entry(&mut b, 2, 0x81, 0x10, 1600, 0, 0xFFFF_FFFF);
        b[508] = 3;
        seal(&mut b);
        let log = SmartSelfTestLog::parse_smart(&b).unwrap();
        assert!(log.checksum_ok);
        assert_eq!(log.revision, 1);
        let e = log.entries();
        assert_eq!(e.len(), 3);
        assert_eq!(e[0].hours, 1600);
        assert!(e[0].captive());
        assert_eq!(e[0].kind(), SelfTestKind::Short);
        assert_eq!(e[0].result(), SelfTestResult::AbortedByHost);
        assert_eq!(e[1].kind(), SelfTestKind::Extended);
        assert_eq!(e[1].result(), SelfTestResult::ReadFailure);
        assert!(e[1].result().is_failure());
        assert_eq!(e[1].failing_lba, Some(123_456));
        assert_eq!(e[1].checkpoint, 0x61);
        assert_eq!(e[2].result(), SelfTestResult::Completed);
        assert_eq!(e[2].failing_lba, None);
        assert_eq!(log.latest().unwrap().hours, 1600);
    }

    #[test]
    fn smart_self_test_log_wraps_ring() {
        let mut b = [0u8; 512];
        for slot in 0..21 {
            put_smart_entry(&mut b, slot, 1, 0, 100 + slot as u16, 0, 0xFFFF_FFFF);
        }
        b[508] = 2; // newest is slot 1, then slot 0, then wraps to slot 20
        let log = SmartSelfTestLog::parse_smart(&b).unwrap();
        let hours: [u16; 4] = core::array::from_fn(|i| log.entries()[i].hours);
        assert_eq!(hours, [101, 100, 120, 119]);
        assert_eq!(log.entries().len(), 21);
    }

    #[test]
    fn smart_self_test_log_in_progress_and_empty() {
        let mut b = [0u8; 512];
        put_smart_entry(&mut b, 0, 2, 0xF4, 10, 0, 0);
        b[508] = 1;
        let log = SmartSelfTestLog::parse_smart(&b).unwrap();
        let e = log.latest().unwrap();
        assert_eq!(e.result(), SelfTestResult::InProgress);
        assert_eq!(e.remaining_percent(), 40);
        assert_eq!(e.failing_lba, None);
        let empty = SmartSelfTestLog::parse_smart(&[0u8; 512]).unwrap();
        assert!(empty.entries().is_empty());
        assert!(empty.latest().is_none());
    }

    #[test]
    fn smart_self_test_log_rejects_bad_index_and_short() {
        let mut b = [0u8; 512];
        b[508] = 22;
        assert!(matches!(SmartSelfTestLog::parse_smart(&b), Err(ParseError::Invalid(_))));
        assert_eq!(SmartSelfTestLog::parse_smart(&b[..100]), Err(ParseError::Short { need: 512, have: 100 }));
    }

    #[test]
    fn result_nibbles() {
        assert_eq!(SelfTestResult::from_nibble(9), SelfTestResult::Other(9));
        assert_eq!(SelfTestResult::from_nibble(0xF), SelfTestResult::InProgress);
        assert!(!SelfTestResult::AbortedByHost.is_failure());
        assert!(!SelfTestResult::InProgress.is_failure());
        assert_eq!(SelfTestKind::from_subcommand(0x84), SelfTestKind::Selective);
        assert_eq!(SelfTestKind::from_subcommand(9), SelfTestKind::Other(9));
    }

    // ----- extended self-test log 07h -----

    fn put_ext_entry(b: &mut [u8], slot: usize, sub: u8, status: u8, hours: u16, lba: u64) {
        let o = (slot / 19) * 512 + 4 + (slot % 19) * 26;
        b[o] = sub;
        b[o + 1] = status;
        b[o + 2..o + 4].copy_from_slice(&hours.to_le_bytes());
        b[o + 5..o + 11].copy_from_slice(&lba.to_le_bytes()[..6]);
    }

    #[test]
    fn ext_self_test_log_single_sector() {
        let mut b = [0u8; 512];
        b[0] = 1;
        put_ext_entry(&mut b, 0, 1, 0x00, 5000, 0xFFFF_FFFF_FFFF);
        put_ext_entry(&mut b, 1, 2, 0x70, 5100, 0x1_2345_6789);
        b[2..4].copy_from_slice(&2u16.to_le_bytes());
        seal(&mut b);
        let log = ExtSelfTestLog::parse_ext(&b).unwrap();
        assert!(log.checksum_ok);
        assert_eq!(log.revision, 1);
        assert_eq!(log.entries().len(), 2);
        assert_eq!(log.entries()[0].hours, 5100);
        assert_eq!(log.entries()[0].failing_lba, Some(0x1_2345_6789));
        assert_eq!(log.entries()[1].failing_lba, None);
    }

    #[test]
    fn ext_self_test_log_multi_sector_and_wrap() {
        let mut b = [0u8; 1024];
        put_ext_entry(&mut b, 0, 1, 0, 10, 0xFFFF_FFFF_FFFF);
        put_ext_entry(&mut b, 19, 1, 0, 20, 0xFFFF_FFFF_FFFF);
        put_ext_entry(&mut b, 37, 1, 0, 30, 0xFFFF_FFFF_FFFF);
        b[2..4].copy_from_slice(&20u16.to_le_bytes()); // newest = slot 19 (second sector)
        let log = ExtSelfTestLog::parse_ext(&b).unwrap();
        let h: [u16; 3] = core::array::from_fn(|i| log.entries()[i].hours);
        // newest slot 19, then slot 18..0 (slot 0 has hours 10), then wraps to slot 37
        assert_eq!(h, [20, 10, 30]);
    }

    #[test]
    fn ext_self_test_log_bad_index() {
        let mut b = [0u8; 512];
        b[2..4].copy_from_slice(&20u16.to_le_bytes()); // only 19 slots in one sector
        assert!(matches!(ExtSelfTestLog::parse_ext(&b), Err(ParseError::Invalid(_))));
        assert!(ExtSelfTestLog::parse_ext(&b[..10]).is_err());
        let big = [0xFFu8; 4096]; // more sectors than we keep; index 0xFFFF is invalid
        assert!(ExtSelfTestLog::parse_ext(&big).is_err());
    }

    #[test]
    fn ext_self_test_log_ignores_sectors_beyond_three() {
        let mut b = [0u8; 4096];
        b[2..4].copy_from_slice(&57u16.to_le_bytes());
        put_ext_entry(&mut b, 56, 1, 0, 77, 0xFFFF_FFFF_FFFF);
        let log = ExtSelfTestLog::parse_ext(&b).unwrap();
        assert_eq!(log.latest().unwrap().hours, 77);
    }

    // ----- error log -----

    #[test]
    fn error_log_count_and_last_record() {
        let mut b = [0u8; 512];
        b[0] = 1;
        b[1] = 2; // newest record = second
        let rec = 2 + 90;
        b[rec + 48 + 7] = 0x25; // command that caused the error (5th command struct, command register)
        let err = rec + 60;
        b[err + 1] = 0x40; // UNC
        b[err + 2] = 8;
        b[err + 3] = 0x78;
        b[err + 4] = 0x56;
        b[err + 5] = 0x34;
        b[err + 6] = 0xE2; // device, LBA 27:24 = 2
        b[err + 7] = 0x51;
        b[err + 27] = 0x04;
        b[err + 28..err + 30].copy_from_slice(&777u16.to_le_bytes());
        b[452..454].copy_from_slice(&1234u16.to_le_bytes());
        seal(&mut b);
        let log = SmartErrorLog::parse(&b).unwrap();
        assert_eq!(log.error_count, 1234);
        assert!(log.checksum_ok);
        let e = log.last_error.unwrap();
        assert_eq!((e.error, e.count, e.status, e.state, e.hours, e.command), (0x40, 8, 0x51, 4, 777, 0x25));
        assert_eq!(e.lba, 0x0234_5678);
        assert_eq!(e.device, 0xE2);
    }

    #[test]
    fn error_log_empty_and_invalid() {
        let log = SmartErrorLog::parse(&[0u8; 512]).unwrap();
        assert_eq!(log.error_count, 0);
        assert!(log.last_error.is_none());
        let mut b = [0u8; 512];
        b[1] = 6;
        assert!(matches!(SmartErrorLog::parse(&b), Err(ParseError::Invalid(_))));
        assert!(SmartErrorLog::parse(&b[..511]).is_err());
    }

    // ----- device statistics -----

    fn put_stat(b: &mut [u8], offset: usize, value: u64, flags: u8) {
        let raw = (value & 0x00FF_FFFF_FFFF_FFFF) | (u64::from(flags) << 56);
        b[offset..offset + 8].copy_from_slice(&raw.to_le_bytes());
    }

    #[test]
    fn dev_stats_page_values() {
        let mut b = [0u8; 512];
        b[2] = 1;
        b[0] = 1;
        put_stat(&mut b, devstat::general::POWER_ON_HOURS, 12_345, 0xC0);
        put_stat(&mut b, devstat::general::POWER_CYCLES, 99, 0x80); // supported but not valid
        put_stat(&mut b, 0x18, 7, 0x40); // valid but not supported
        put_stat(&mut b, 0x20, 55, 0xE0);
        let p = DevStatsPage::parse(&b).unwrap();
        assert_eq!(p.page_number(), 1);
        assert_eq!(p.revision(), 1);
        assert_eq!(p.value(devstat::general::POWER_ON_HOURS), Some(12_345));
        assert_eq!(p.value(devstat::general::POWER_CYCLES), None);
        assert_eq!(p.stat(devstat::general::POWER_CYCLES).unwrap().value, 99);
        assert_eq!(p.value(0x18), None);
        assert!(p.stat(0x20).unwrap().normalized);
        let all: [(usize, u64); 2] = {
            let mut it = p.iter().map(|(o, s)| (o, s.value));
            [it.next().unwrap(), it.next().unwrap()]
        };
        assert_eq!(all, [(0x10, 12_345), (0x20, 55)]);
    }

    #[test]
    fn dev_stats_bad_offsets_and_signed_temperature() {
        let mut b = [0u8; 512];
        put_stat(&mut b, devstat::temperature::CURRENT, 0xE2, 0xC0); // -30 C
        let p = DevStatsPage::parse(&b).unwrap();
        assert_eq!(p.stat(devstat::temperature::CURRENT).unwrap().as_i8(), -30);
        for off in [0usize, 4, 9, 512, 504 + 8, usize::MAX - 3] {
            assert!(p.stat(off).is_none(), "{off}");
        }
        assert!(p.stat(504).is_some());
    }

    #[test]
    fn dev_stats_supported_page_list() {
        let mut b = [0u8; 512];
        b[8] = 3;
        b[9..12].copy_from_slice(&[1, 3, 5]);
        let p = DevStatsPage::parse(&b).unwrap();
        assert_eq!(p.page_number(), 0);
        assert_eq!(p.supported_pages(), &[1, 3, 5]);
        b[8] = 255;
        let p = DevStatsPage::parse(&b).unwrap();
        assert_eq!(p.supported_pages().len(), 255);
        assert!(DevStatsPage::parse(&b[..511]).is_err());
    }

    // ----- SCT status -----

    #[test]
    fn sct_status_fields() {
        let mut b = [0u8; 512];
        b[0..2].copy_from_slice(&3u16.to_le_bytes());
        b[2..4].copy_from_slice(&0x0102u16.to_le_bytes());
        b[4..6].copy_from_slice(&1u16.to_le_bytes());
        b[6] = 1;
        b[10] = 3;
        b[12..14].copy_from_slice(&0xFFFFu16.to_le_bytes());
        b[14..16].copy_from_slice(&5u16.to_le_bytes());
        b[16..18].copy_from_slice(&2u16.to_le_bytes());
        b[200] = 38;
        b[201] = 30;
        b[202] = 45;
        b[203] = 0x80;
        b[204] = 0xF6; // -10 C
        b[206..210].copy_from_slice(&5u32.to_le_bytes());
        b[210..214].copy_from_slice(&9u32.to_le_bytes());
        let s = SctStatus::parse(&b).unwrap();
        assert_eq!((s.format_version, s.sct_version, s.sct_spec), (3, 0x0102, 1));
        assert!(s.segment_initialized());
        assert_eq!(s.device_state, 3);
        assert_eq!((s.ext_status_code, s.action_code, s.function_code), (0xFFFF, 5, 2));
        assert_eq!(s.temperature, Some(38));
        assert_eq!(s.min_temperature, Some(30));
        assert_eq!(s.max_temperature, Some(45));
        assert_eq!(s.life_min_temperature, None);
        assert_eq!(s.life_max_temperature, Some(-10));
        assert_eq!((s.over_limit_count, s.under_limit_count), (5, 9));
    }

    #[test]
    fn sct_status_rejects_garbage() {
        assert!(matches!(SctStatus::parse(&[0u8; 512]), Err(ParseError::Invalid(_))));
        assert!(matches!(SctStatus::parse(&[0xFFu8; 512]), Err(ParseError::Invalid(_))));
        assert!(matches!(SctStatus::parse(&[2u8; 100]), Err(ParseError::Short { .. })));
    }

    #[test]
    fn logs_survive_pseudo_random_input() {
        let mut b = [0u8; 1536];
        let mut x = 99u32;
        for _ in 0..200 {
            for v in b.iter_mut() {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *v = (x >> 24) as u8;
            }
            let _ = SmartSelfTestLog::parse_smart(&b);
            let _ = ExtSelfTestLog::parse_ext(&b);
            let _ = SmartErrorLog::parse(&b);
            let _ = SctStatus::parse(&b);
            if let Ok(p) = DevStatsPage::parse(&b) {
                let _ = p.supported_pages();
                assert!(p.iter().count() <= 63);
            }
        }
    }
}
