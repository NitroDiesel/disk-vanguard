//! NVMe Identify Controller / Namespace parsers (NVMe Base Specification 2.0, Figures "Identify Controller Data
//! Structure" and "Identify Namespace Data Structure"). Strings are plain left-aligned ASCII, not byte-swapped.
use crate::bytes::{ascii_fixed, le16, le32, le64, le_n, need, FixedStr};
use crate::ParseError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentifyController {
    pub vid: u16,
    pub ssvid: u16,
    pub serial: FixedStr<20>,
    pub model: FixedStr<40>,
    pub firmware: FixedStr<8>,
    pub ieee_oui: u32,
    /// Version (VER) field, e.g. 0x00010400 = 1.4.
    pub version: u32,
    /// Optional Admin Command Support (OACS).
    pub oacs: u16,
    /// Log Page Attributes (LPA).
    pub lpa: u8,
    /// Warning / critical composite temperature thresholds in Kelvin (0 = not reported).
    pub wctemp_k: u16,
    pub cctemp_k: u16,
    /// Total NVM capacity in bytes (0 if not reported).
    pub tnvmcap: u128,
    pub number_of_namespaces: u32,
    /// Device self-test supported (OACS bit 4).
    pub self_test: bool,
    /// Dataset Management (deallocate, the NVMe form of TRIM) supported: ONCS bit 2. False when the buffer ends before ONCS.
    pub dsm: bool,
}

impl IdentifyController {
    /// Bytes needed to read every field this parser uses (NN ends at offset 520).
    pub const MIN_LEN: usize = 520;

    pub fn parse(b: &[u8]) -> Result<Self, ParseError> {
        need(b, Self::MIN_LEN)?;
        let oacs = le16(b, 256);
        Ok(Self {
            vid: le16(b, 0),
            ssvid: le16(b, 2),
            serial: ascii_fixed(&b[4..24]),
            model: ascii_fixed(&b[24..64]),
            firmware: ascii_fixed(&b[64..72]),
            // Bytes 75:73, least significant byte first.
            ieee_oui: le_n(b, 73, 3) as u32,
            version: le32(b, 80),
            oacs,
            lpa: b[261],
            wctemp_k: le16(b, 266),
            cctemp_k: le16(b, 268),
            tnvmcap: le_n(b, 280, 16),
            number_of_namespaces: le32(b, 516),
            self_test: oacs & (1 << 4) != 0,
            dsm: b.len() >= 522 && le16(b, 520) & (1 << 2) != 0,
        })
    }

    /// Version as `(major, minor, tertiary)`.
    pub fn version_triple(&self) -> (u16, u8, u8) {
        ((self.version >> 16) as u16, (self.version >> 8) as u8, self.version as u8)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentifyNamespace {
    /// Namespace size in logical blocks (NSZE).
    pub size_blocks: u64,
    pub capacity_blocks: u64,
    pub utilization_blocks: u64,
    /// Logical block size in bytes of the formatted LBA format.
    pub block_size: u32,
}

impl IdentifyNamespace {
    pub fn parse(b: &[u8]) -> Result<Self, ParseError> {
        need(b, 132)?;
        // FLBAS bits 3:0 select the LBA format; bits 6:5 extend the index when more than 16 formats exist.
        let flbas = b[26];
        let index = usize::from(flbas & 0xF) | (usize::from((flbas >> 5) & 0x3) << 4);
        let nlbaf = usize::from(b[25]);
        if index > nlbaf {
            return Err(ParseError::Invalid("FLBAS selects a format beyond NLBAF"));
        }
        let o = 128 + index * 4;
        need(b, o + 4)?;
        let lbads = b[o + 2];
        // LBADS is log2 of the data size; 9 (512 B) is the smallest the specification allows.
        if !(9..=31).contains(&lbads) {
            return Err(ParseError::Invalid("LBA data size out of range"));
        }
        Ok(Self { size_blocks: le64(b, 0), capacity_blocks: le64(b, 8), utilization_blocks: le64(b, 16), block_size: 1u32 << lbads })
    }

    /// Namespace size in bytes.
    pub fn size_bytes(&self) -> u128 {
        u128::from(self.size_blocks) * u128::from(self.block_size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(b: &mut [u8], o: usize, s: &str, len: usize) {
        b[o..o + len].fill(b' ');
        b[o..o + s.len()].copy_from_slice(s.as_bytes());
    }

    fn controller() -> [u8; 4096] {
        let mut b = [0u8; 4096];
        b[0..2].copy_from_slice(&0x144Du16.to_le_bytes());
        b[2..4].copy_from_slice(&0x144Du16.to_le_bytes());
        put(&mut b, 4, "S4EWNX0M123456A", 20);
        put(&mut b, 24, "Samsung SSD 970 EVO Plus 500GB", 40);
        put(&mut b, 64, "2B2QEXM7", 8);
        b[73..76].copy_from_slice(&[0x38, 0x25, 0x00]);
        b[80..84].copy_from_slice(&0x0001_0300u32.to_le_bytes());
        b[256..258].copy_from_slice(&0x0017u16.to_le_bytes());
        b[261] = 0x0F;
        b[266..268].copy_from_slice(&358u16.to_le_bytes());
        b[268..270].copy_from_slice(&358u16.to_le_bytes());
        let cap: u128 = 500_107_862_016;
        b[280..296].copy_from_slice(&cap.to_le_bytes());
        b[516..520].copy_from_slice(&1u32.to_le_bytes());
        b
    }

    #[test]
    fn parses_controller() {
        let c = IdentifyController::parse(&controller()).unwrap();
        assert_eq!((c.vid, c.ssvid), (0x144D, 0x144D));
        assert_eq!(c.serial.as_str(), "S4EWNX0M123456A");
        assert_eq!(c.model.as_str(), "Samsung SSD 970 EVO Plus 500GB");
        assert_eq!(c.firmware.as_str(), "2B2QEXM7");
        assert_eq!(c.ieee_oui, 0x0000_2538);
        assert_eq!(c.version, 0x0001_0300);
        assert_eq!(c.version_triple(), (1, 3, 0));
        assert_eq!(c.oacs, 0x17);
        assert!(c.self_test);
        assert_eq!(c.lpa, 0x0F);
        assert_eq!((c.wctemp_k, c.cctemp_k), (358, 358));
        assert_eq!(c.tnvmcap, 500_107_862_016);
        assert_eq!(c.number_of_namespaces, 1);
    }

    #[test]
    fn self_test_flag_follows_oacs_bit4() {
        let mut b = controller();
        b[256..258].copy_from_slice(&0x0007u16.to_le_bytes());
        assert!(!IdentifyController::parse(&b).unwrap().self_test);
    }

    #[test]
    fn dsm_follows_oncs_bit2_and_needs_the_field() {
        let mut b = controller();
        b[520..522].copy_from_slice(&0x0004u16.to_le_bytes());
        assert!(IdentifyController::parse(&b).unwrap().dsm);
        b[520..522].copy_from_slice(&0x0003u16.to_le_bytes());
        assert!(!IdentifyController::parse(&b).unwrap().dsm);
        // A buffer that ends before ONCS reports no support rather than reading past the end.
        assert!(!IdentifyController::parse(&b[..520]).unwrap().dsm);
    }

    #[test]
    fn full_width_tnvmcap() {
        let mut b = controller();
        b[280..296].fill(0xFF);
        assert_eq!(IdentifyController::parse(&b).unwrap().tnvmcap, u128::MAX);
    }

    #[test]
    fn controller_short_and_blank() {
        let b = controller();
        assert_eq!(IdentifyController::parse(&b[..519]), Err(ParseError::Short { need: 520, have: 519 }));
        assert!(IdentifyController::parse(&[]).is_err());
        let blank = IdentifyController::parse(&[0u8; 520]).unwrap();
        assert_eq!(blank.model.as_str(), "");
    }

    #[test]
    fn controller_non_printable_strings_become_spaces() {
        let mut b = controller();
        b[24] = 0x01;
        b[25] = 0xFF;
        let c = IdentifyController::parse(&b).unwrap();
        assert!(c.model.as_str().is_ascii());
        assert!(c.model.as_str().starts_with("msung"));
    }

    fn namespace() -> [u8; 4096] {
        let mut b = [0u8; 4096];
        b[0..8].copy_from_slice(&976_773_168u64.to_le_bytes());
        b[8..16].copy_from_slice(&976_773_168u64.to_le_bytes());
        b[16..24].copy_from_slice(&500_000_000u64.to_le_bytes());
        b[25] = 1; // two formats
        b[26] = 0x01; // format 1 in use
        b[128 + 2] = 9;
        b[132 + 2] = 12;
        b
    }

    #[test]
    fn parses_namespace_with_selected_format() {
        let n = IdentifyNamespace::parse(&namespace()).unwrap();
        assert_eq!(n.size_blocks, 976_773_168);
        assert_eq!(n.capacity_blocks, 976_773_168);
        assert_eq!(n.utilization_blocks, 500_000_000);
        assert_eq!(n.block_size, 4096);
        assert_eq!(n.size_bytes(), 976_773_168u128 * 4096);
        let mut b = namespace();
        b[26] = 0;
        assert_eq!(IdentifyNamespace::parse(&b).unwrap().block_size, 512);
    }

    #[test]
    fn namespace_extended_format_index() {
        let mut b = namespace();
        b[25] = 40;
        b[26] = 0x20 | 0x02; // upper bits = 1 -> index 18
        b[128 + 18 * 4 + 2] = 13;
        assert_eq!(IdentifyNamespace::parse(&b).unwrap().block_size, 8192);
    }

    #[test]
    fn namespace_rejects_bad_input() {
        let mut b = namespace();
        b[26] = 5; // beyond NLBAF
        assert!(matches!(IdentifyNamespace::parse(&b), Err(ParseError::Invalid(_))));
        let mut b = namespace();
        b[128 + 2] = 0;
        b[26] = 0;
        assert!(matches!(IdentifyNamespace::parse(&b), Err(ParseError::Invalid(_))));
        b[128 + 2] = 40;
        assert!(matches!(IdentifyNamespace::parse(&b), Err(ParseError::Invalid(_))));
        assert!(matches!(IdentifyNamespace::parse(&namespace()[..131]), Err(ParseError::Short { .. })));
        // Format table cut off by the buffer end.
        let mut b = [0u8; 140];
        b[25] = 15;
        b[26] = 0x0F;
        assert!(matches!(IdentifyNamespace::parse(&b), Err(ParseError::Short { .. })));
    }

    #[test]
    fn garbage_does_not_panic() {
        let mut b = [0u8; 4096];
        let mut x = 5u32;
        for _ in 0..100 {
            for v in b.iter_mut() {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *v = (x >> 24) as u8;
            }
            let _ = IdentifyNamespace::parse(&b);
            let _ = IdentifyController::parse(&b);
            let _ = IdentifyNamespace::parse(&b[..200]);
        }
    }
}
