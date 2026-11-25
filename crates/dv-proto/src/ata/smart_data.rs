//! SMART READ DATA / READ THRESHOLDS parsers (vendor-specific 512-byte layout, de facto standard; the non-attribute
//! fields are defined by ACS-4 §7.53 "SMART READ DATA").
use crate::bytes::{checksum_ok, le16, need};
use crate::ParseError;

/// One SMART attribute entry (12 bytes) merged with its threshold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attribute {
    pub id: u8,
    pub flags: u16,
    pub current: u8,
    pub worst: u8,
    /// Raw 6 bytes, little-endian, plus the reserved byte (some vendors use it): 7 bytes total.
    pub raw: [u8; 7],
    pub threshold: Option<u8>,
}

impl Attribute {
    /// The low 48 bits of the raw value.
    pub fn raw48(&self) -> u64 {
        let mut v = 0u64;
        for i in (0..6).rev() {
            v = (v << 8) | self.raw[i] as u64;
        }
        v
    }
    /// The low 16 bits of the raw value (used by some vendor health formulas).
    pub fn raw16(&self) -> u16 {
        u16::from_le_bytes([self.raw[0], self.raw[1]])
    }
    /// Pre-failure / advisory bit (flags bit 0).
    pub fn prefailure(&self) -> bool {
        self.flags & 1 == 1
    }
    /// The normalized value has crossed a meaningful threshold.
    pub fn failing_now(&self) -> bool {
        matches!(self.threshold, Some(t) if t != 0 && t != 0xFE && self.current <= t && self.current != 0)
    }
}

/// Up to 30 attributes, in table order. Unused slots are `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SmartData {
    pub revision: u16,
    pub attributes: [Option<Attribute>; 30],
    /// Off-line data collection status (byte 362).
    pub offline_status: u8,
    /// Self-test execution status (byte 363): high nibble status, low nibble remaining percent / 10.
    pub self_test_status: u8,
    /// Total time in seconds to complete off-line data collection (bytes 364-365).
    pub offline_time_s: u16,
    /// Off-line data collection capability (byte 367).
    pub offline_capability: u8,
    /// SMART capability word (bytes 368-369): bit 0 saves data before power mode, bit 1 attribute autosave.
    pub capability: u16,
    /// Error logging capability (byte 370): bit 0 = error logging supported.
    pub error_logging: u8,
    pub short_test_minutes: u8,
    /// Extended self-test polling time in minutes (word at 0x175 if byte 0x173 is 0xFF).
    pub extended_test_minutes: u16,
    pub conveyance_test_minutes: u8,
    pub checksum_ok: bool,
}

const ENTRIES: usize = 30;
const ENTRY_LEN: usize = 12;
const TABLE_START: usize = 2;

impl SmartData {
    pub const LEN: usize = 512;

    /// Parses SMART READ DATA and (optionally) READ THRESHOLDS sectors.
    pub fn parse(data: &[u8], thresholds: Option<&[u8]>) -> Result<Self, ParseError> {
        need(data, Self::LEN)?;
        if let Some(t) = thresholds {
            need(t, Self::LEN)?;
        }

        let mut attributes = [None; ENTRIES];
        for (i, slot) in attributes.iter_mut().enumerate() {
            let o = TABLE_START + i * ENTRY_LEN;
            let id = data[o];
            if id == 0 {
                continue;
            }
            let mut raw = [0u8; 7];
            raw.copy_from_slice(&data[o + 5..o + 12]);
            *slot = Some(Attribute {
                id,
                flags: le16(data, o + 1),
                current: data[o + 3],
                worst: data[o + 4],
                raw,
                threshold: thresholds.and_then(|t| threshold_for(t, id)),
            });
        }

        let ext_byte = data[373];
        Ok(Self {
            revision: le16(data, 0),
            attributes,
            offline_status: data[362],
            self_test_status: data[363],
            offline_time_s: le16(data, 364),
            offline_capability: data[367],
            capability: le16(data, 368),
            error_logging: data[370],
            short_test_minutes: data[372],
            extended_test_minutes: if ext_byte == 0xFF { le16(data, 375) } else { u16::from(ext_byte) },
            conveyance_test_minutes: data[374],
            checksum_ok: checksum_ok(&data[..Self::LEN]),
        })
    }
    pub fn get(&self, id: u8) -> Option<&Attribute> {
        self.attributes.iter().flatten().find(|a| a.id == id)
    }
    pub fn iter(&self) -> impl Iterator<Item = &Attribute> {
        self.attributes.iter().flatten()
    }

    /// A self-test is currently running (self-test execution status 0xF?).
    pub fn self_test_in_progress(&self) -> bool {
        self.self_test_status >> 4 == 0xF
    }
    /// Percent of the running self-test still to do (0 when none is running).
    pub fn self_test_remaining_percent(&self) -> u8 {
        if self.self_test_in_progress() { (self.self_test_status & 0xF) * 10 } else { 0 }
    }
}

/// Threshold table: revision word, then 30 x (id, threshold, 10 reserved bytes). `data` is at least 512 bytes.
fn threshold_for(t: &[u8], id: u8) -> Option<u8> {
    (0..ENTRIES).map(|i| TABLE_START + i * ENTRY_LEN).find(|&o| t[o] == id).map(|o| t[o + 1])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finish(b: &mut [u8; 512]) {
        b[511] = 0;
        let sum = b.iter().fold(0u8, |a, &x| a.wrapping_add(x));
        b[511] = 0u8.wrapping_sub(sum);
    }

    fn put_attr(b: &mut [u8], slot: usize, id: u8, flags: u16, cur: u8, worst: u8, raw: [u8; 6]) {
        let o = 2 + slot * 12;
        b[o] = id;
        b[o + 1..o + 3].copy_from_slice(&flags.to_le_bytes());
        b[o + 3] = cur;
        b[o + 4] = worst;
        b[o + 5..o + 11].copy_from_slice(&raw);
    }

    fn sample() -> ([u8; 512], [u8; 512]) {
        let mut d = [0u8; 512];
        let mut t = [0u8; 512];
        d[0] = 0x10;
        put_attr(&mut d, 0, 1, 0x000F, 100, 100, [0; 6]);
        put_attr(&mut d, 1, 5, 0x0033, 98, 98, [2, 0, 0, 0, 0, 0]);
        put_attr(&mut d, 2, 9, 0x0032, 90, 90, [0x34, 0x12, 0x01, 0, 0, 0]);
        put_attr(&mut d, 3, 194, 0x0022, 40, 30, [38, 0, 20, 0, 55, 0]);
        d[2 + 3 * 12 + 11] = 0x7F; // reserved byte kept
        for (i, (id, th)) in [(1u8, 51u8), (5, 36), (9, 0), (194, 0)].into_iter().enumerate() {
            t[2 + i * 12] = id;
            t[2 + i * 12 + 1] = th;
        }
        d[362] = 0x82;
        d[363] = 0xF3;
        d[364..366].copy_from_slice(&(1234u16).to_le_bytes());
        d[367] = 0x7B;
        d[368..370].copy_from_slice(&0x0003u16.to_le_bytes());
        d[370] = 1;
        d[372] = 2;
        d[373] = 0xFF;
        d[374] = 5;
        d[375..377].copy_from_slice(&(480u16).to_le_bytes());
        finish(&mut d);
        (d, t)
    }

    #[test]
    fn parses_attributes_and_thresholds() {
        let (d, t) = sample();
        let s = SmartData::parse(&d, Some(&t)).unwrap();
        assert_eq!(s.revision, 0x10);
        assert_eq!(s.iter().count(), 4);
        let a5 = s.get(5).unwrap();
        assert_eq!((a5.current, a5.worst, a5.flags), (98, 98, 0x33));
        assert_eq!(a5.threshold, Some(36));
        assert!(a5.prefailure());
        assert_eq!(a5.raw48(), 2);
        let a9 = s.get(9).unwrap();
        assert_eq!(a9.raw48(), 0x0001_1234);
        assert_eq!(a9.raw16(), 0x1234);
        assert!(!a9.prefailure());
        assert_eq!(a9.threshold, Some(0));
        let a194 = s.get(194).unwrap();
        assert_eq!(a194.raw[6], 0x7F);
    }

    #[test]
    fn raw48_layout() {
        let (d, _) = sample();
        let s = SmartData::parse(&d, None).unwrap();
        // raw bytes [38,0,20,0,55,0] little-endian
        assert_eq!(s.get(194).unwrap().raw48(), 38 | (20 << 16) | (55u64 << 32));
    }

    #[test]
    fn header_fields() {
        let (d, t) = sample();
        let s = SmartData::parse(&d, Some(&t)).unwrap();
        assert_eq!(s.offline_status, 0x82);
        assert_eq!(s.self_test_status, 0xF3);
        assert!(s.self_test_in_progress());
        assert_eq!(s.self_test_remaining_percent(), 30);
        assert_eq!(s.offline_time_s, 1234);
        assert_eq!(s.offline_capability, 0x7B);
        assert_eq!(s.capability, 3);
        assert_eq!(s.error_logging, 1);
        assert_eq!(s.short_test_minutes, 2);
        assert_eq!(s.extended_test_minutes, 480);
        assert_eq!(s.conveyance_test_minutes, 5);
        assert!(s.checksum_ok);
    }

    #[test]
    fn extended_minutes_byte_form() {
        let (mut d, _) = sample();
        d[373] = 120;
        finish(&mut d);
        let s = SmartData::parse(&d, None).unwrap();
        assert_eq!(s.extended_test_minutes, 120);
    }

    #[test]
    fn no_thresholds_gives_none() {
        let (d, _) = sample();
        let s = SmartData::parse(&d, None).unwrap();
        assert!(s.iter().all(|a| a.threshold.is_none()));
    }

    #[test]
    fn missing_threshold_id_is_none() {
        let (mut d, t) = sample();
        put_attr(&mut d, 4, 200, 0, 100, 100, [0; 6]);
        let s = SmartData::parse(&d, Some(&t)).unwrap();
        assert_eq!(s.get(200).unwrap().threshold, None);
    }

    #[test]
    fn bad_checksum_is_reported_not_fatal() {
        let (mut d, _) = sample();
        d[511] ^= 1;
        let s = SmartData::parse(&d, None).unwrap();
        assert!(!s.checksum_ok);
        assert_eq!(s.iter().count(), 4);
    }

    #[test]
    fn failing_now_rules() {
        let a = |cur, th| Attribute { id: 5, flags: 0, current: cur, worst: cur, raw: [0; 7], threshold: th };
        assert!(a(30, Some(36)).failing_now());
        assert!(a(36, Some(36)).failing_now());
        assert!(!a(37, Some(36)).failing_now());
        assert!(!a(0, Some(36)).failing_now());
        assert!(!a(1, Some(0)).failing_now());
        assert!(!a(1, Some(0xFE)).failing_now());
        assert!(!a(1, None).failing_now());
    }

    #[test]
    fn all_zero_buffer_is_empty_but_valid() {
        let d = [0u8; 512];
        let s = SmartData::parse(&d, None).unwrap();
        assert_eq!(s.iter().count(), 0);
        assert!(s.checksum_ok);
        assert!(!s.self_test_in_progress());
        assert_eq!(s.self_test_remaining_percent(), 0);
    }

    #[test]
    fn short_inputs_error() {
        let d = [0u8; 512];
        assert_eq!(SmartData::parse(&d[..511], None), Err(ParseError::Short { need: 512, have: 511 }));
        assert_eq!(SmartData::parse(&d, Some(&d[..100])), Err(ParseError::Short { need: 512, have: 100 }));
        assert!(SmartData::parse(&[], None).is_err());
    }

    #[test]
    fn garbage_does_not_panic() {
        let mut d = [0u8; 512];
        let mut x = 12345u32;
        for _ in 0..50 {
            for v in d.iter_mut() {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *v = (x >> 24) as u8;
            }
            let t = d;
            let s = SmartData::parse(&d, Some(&t)).unwrap();
            for a in s.iter() {
                let _ = (a.raw48(), a.failing_now());
            }
        }
    }
}
