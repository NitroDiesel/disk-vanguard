//! IDENTIFY DEVICE (ACS-4 §7.13.7) parser. Word numbers below are the ACS-4 word indices into the 256-word
//! response; strings are stored as byte-swapped 16-bit words.
use crate::bytes::{ata_fixed, le16, le32, le64, need, FixedStr};
use crate::ParseError;

/// Fields of IDENTIFY DEVICE data that monitoring needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identify {
    pub model: FixedStr<40>,
    pub serial: FixedStr<20>,
    pub firmware: FixedStr<8>,
    /// User-addressable logical sectors (words 100..103 if 48-bit, else 60..61).
    pub sectors: u64,
    pub logical_sector_size: u32,
    pub physical_sector_size: u32,
    /// Word 217: None = not reported, Some(1) = non-rotating (SSD), else RPM.
    pub rotation_rate: Option<u16>,
    pub smart_supported: bool,
    pub smart_enabled: bool,
    pub lba48: bool,
    pub trim: bool,
    /// Highest SATA generation supported (1..3), from word 76.
    pub sata_gen: Option<u8>,
    /// Word 168 nominal form factor.
    pub form_factor: u8,
    /// Word 80 major version bits (ATA/ACS revision support).
    pub major_version: u16,
    /// SCT Command Transport supported (word 206 bit 0).
    pub sct: bool,
    /// General Purpose Logging feature set supported (word 84 bit 5).
    pub gpl: bool,
    /// World wide name (words 108..111), 0 if absent.
    pub wwn: u64,
}

/// A feature-set word is meaningful when bit 15 is clear and bit 14 is set.
const fn word_valid(w: u16) -> bool {
    w & 0xC000 == 0x4000
}

/// 0x0000 and 0xFFFF mean "not reported" for most capability words.
const fn word_reported(w: u16) -> bool {
    w != 0 && w != 0xFFFF
}

impl Identify {
    /// Size of the IDENTIFY DEVICE response.
    pub const LEN: usize = 512;

    /// Parses 512 bytes of IDENTIFY DEVICE data.
    pub fn parse(b: &[u8]) -> Result<Self, ParseError> {
        need(b, Self::LEN)?;
        let w = |i: usize| le16(b, i * 2);

        let w83 = w(83);
        let lba48 = word_valid(w83) && w83 & (1 << 10) != 0;
        let sectors28 = u64::from(le32(b, 60 * 2));
        let sectors48 = le64(b, 100 * 2) & 0x0000_FFFF_FFFF_FFFF;
        let sectors = if lba48 && sectors48 != 0 { sectors48 } else { sectors28 };

        // Word 106: bit 14 set / bit 15 clear = valid; bit 13 = several logical sectors per physical sector
        // (bits 3:0 = log2 of that ratio); bit 12 = logical sector longer than 256 words (size in words 117-118).
        let w106 = w(106);
        let mut logical = 512u32;
        let mut physical = 512u32;
        if word_valid(w106) {
            if w106 & (1 << 12) != 0 {
                let words = le32(b, 117 * 2);
                let bytes = words.saturating_mul(2);
                if bytes >= 512 {
                    logical = bytes;
                }
            }
            physical = logical;
            if w106 & (1 << 13) != 0 {
                let shift = u32::from(w106 & 0xF).min(15);
                physical = logical.saturating_mul(1 << shift);
            }
        }

        let rotation = w(217);
        let rotation_rate = match rotation {
            1 => Some(1),
            0x0401..=0xFFFE => Some(rotation),
            _ => None,
        };

        let w76 = w(76);
        let sata_gen = if word_reported(w76) {
            // Bits 1..3 = Gen1..Gen3 supported.
            [(3u16, 3u8), (2, 2), (1, 1)].into_iter().find(|&(bit, _)| w76 & (1 << bit) != 0).map(|(_, g)| g)
        } else {
            None
        };

        let w82 = w(82);
        let w85 = w(85);
        let w84 = w(84);
        let w169 = w(169);
        let w206 = w(206);

        let w87 = w(87);
        let wwn_flag = (word_valid(w87) && w87 & (1 << 8) != 0) || (word_valid(w84) && w84 & (1 << 8) != 0);
        let wwn = if wwn_flag {
            (u64::from(w(108)) << 48) | (u64::from(w(109)) << 32) | (u64::from(w(110)) << 16) | u64::from(w(111))
        } else {
            0
        };

        let w80 = w(80);

        Ok(Self {
            model: ata_fixed(b, 27, 20),
            serial: ata_fixed(b, 10, 10),
            firmware: ata_fixed(b, 23, 4),
            sectors,
            logical_sector_size: logical,
            physical_sector_size: physical,
            rotation_rate,
            smart_supported: word_reported(w82) && w82 & 1 != 0,
            smart_enabled: word_reported(w85) && w85 & 1 != 0,
            lba48,
            trim: word_valid(w169) && w169 & 1 != 0,
            sata_gen,
            form_factor: (w(168) & 0xF) as u8,
            major_version: if word_reported(w80) { w80 } else { 0 },
            sct: word_valid(w206) && w206 & 1 != 0,
            gpl: word_valid(w84) && w84 & (1 << 5) != 0,
            wwn,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Writes an ATA string (byte-swapped words, space padded) at word `w`, `words` words long.
    pub(crate) fn put_str(b: &mut [u8], w: usize, words: usize, s: &str) {
        let mut padded = [b' '; 40];
        padded[..s.len()].copy_from_slice(s.as_bytes());
        for i in 0..words {
            b[(w + i) * 2] = padded[i * 2 + 1];
            b[(w + i) * 2 + 1] = padded[i * 2];
        }
    }
    pub(crate) fn put_w(b: &mut [u8], w: usize, v: u16) {
        b[w * 2..w * 2 + 2].copy_from_slice(&v.to_le_bytes());
    }

    /// A plausible 4 TB 7200 rpm SATA HDD with 4Kn-emulated (512e) sectors.
    pub(crate) fn hdd_buffer() -> [u8; 512] {
        let mut b = [0u8; 512];
        put_str(&mut b, 27, 20, "WDC WD40EFRX-68N32N0");
        put_str(&mut b, 10, 10, "WD-WCC7K1234567");
        put_str(&mut b, 23, 4, "82.00A82");
        put_w(&mut b, 60, 0xFFFF);
        put_w(&mut b, 61, 0x0FFF);
        put_w(&mut b, 76, 0x000E); // Gen1+Gen2+Gen3
        put_w(&mut b, 80, 0x01F0);
        put_w(&mut b, 82, 0x7469); // SMART supported
        put_w(&mut b, 83, 0x7503); // bit 14 valid, bit 10 LBA48
        put_w(&mut b, 84, 0x4163); // bit 5 GPL, bit 14 valid
        put_w(&mut b, 85, 0x7469); // SMART enabled
        put_w(&mut b, 87, 0x4163);
        // 4 TB / 512 B = 7814037168 sectors
        let sectors: u64 = 7_814_037_168;
        b[200..208].copy_from_slice(&sectors.to_le_bytes());
        put_w(&mut b, 106, 0x6003); // valid, multiple logical per physical, 2^3 = 8
        put_w(&mut b, 108, 0x5000);
        put_w(&mut b, 109, 0xCCA2);
        put_w(&mut b, 110, 0x4D5D);
        put_w(&mut b, 111, 0x1234);
        put_w(&mut b, 168, 0x0003); // 3.5 inch
        put_w(&mut b, 206, 0x403D); // SCT supported
        put_w(&mut b, 217, 7200);
        b
    }

    #[test]
    fn parses_hdd() {
        let id = Identify::parse(&hdd_buffer()).unwrap();
        assert_eq!(id.model.as_str(), "WDC WD40EFRX-68N32N0");
        assert_eq!(id.serial.as_str(), "WD-WCC7K1234567");
        assert_eq!(id.firmware.as_str(), "82.00A82");
        assert_eq!(id.sectors, 7_814_037_168);
        assert!(id.lba48);
        assert_eq!(id.logical_sector_size, 512);
        assert_eq!(id.physical_sector_size, 4096);
        assert_eq!(id.rotation_rate, Some(7200));
        assert!(id.smart_supported && id.smart_enabled);
        assert_eq!(id.sata_gen, Some(3));
        assert_eq!(id.form_factor, 3);
        assert_eq!(id.major_version, 0x01F0);
        assert!(id.sct && id.gpl);
        assert!(!id.trim);
        assert_eq!(id.wwn, 0x5000_CCA2_4D5D_1234);
    }

    #[test]
    fn ssd_trim_and_non_rotating() {
        let mut b = hdd_buffer();
        put_w(&mut b, 217, 1);
        put_w(&mut b, 169, 0x4001);
        put_w(&mut b, 106, 0x4000);
        let id = Identify::parse(&b).unwrap();
        assert_eq!(id.rotation_rate, Some(1));
        assert!(id.trim);
        assert_eq!(id.physical_sector_size, 512);
    }

    #[test]
    fn rotation_not_reported_or_reserved() {
        let mut b = hdd_buffer();
        for v in [0u16, 0xFFFF, 2, 0x0400] {
            put_w(&mut b, 217, v);
            assert_eq!(Identify::parse(&b).unwrap().rotation_rate, None, "{v:#x}");
        }
    }

    #[test]
    fn lba28_fallback() {
        let mut b = hdd_buffer();
        put_w(&mut b, 83, 0x4000); // no 48-bit
        let id = Identify::parse(&b).unwrap();
        assert!(!id.lba48);
        assert_eq!(id.sectors, 0x0FFF_FFFF);
    }

    #[test]
    fn lba48_with_zero_count_falls_back() {
        let mut b = hdd_buffer();
        b[200..208].fill(0);
        assert_eq!(Identify::parse(&b).unwrap().sectors, 0x0FFF_FFFF);
    }

    #[test]
    fn large_logical_sectors_from_words_117_118() {
        let mut b = hdd_buffer();
        put_w(&mut b, 106, 0x7000); // valid, multi-logical flag, long logical sectors, ratio 2^0
        put_w(&mut b, 117, 2048); // 2048 words = 4096 bytes
        put_w(&mut b, 118, 0);
        let id = Identify::parse(&b).unwrap();
        assert_eq!(id.logical_sector_size, 4096);
        assert_eq!(id.physical_sector_size, 4096);
    }

    #[test]
    fn nonsense_logical_size_is_ignored() {
        let mut b = hdd_buffer();
        put_w(&mut b, 106, 0x5000);
        put_w(&mut b, 117, 3); // 6 bytes
        let id = Identify::parse(&b).unwrap();
        assert_eq!(id.logical_sector_size, 512);
        put_w(&mut b, 106, 0x600F); // ratio 2^15
        let id = Identify::parse(&b).unwrap();
        assert_eq!(id.physical_sector_size, 512 << 15);
    }

    #[test]
    fn sata_generation_levels() {
        let mut b = hdd_buffer();
        for (v, g) in [(0x0002u16, Some(1u8)), (0x0004, Some(2)), (0x0006, Some(2)), (0x0008, Some(3)), (0, None), (0xFFFF, None), (1, None)] {
            put_w(&mut b, 76, v);
            assert_eq!(Identify::parse(&b).unwrap().sata_gen, g, "{v:#x}");
        }
    }

    #[test]
    fn wwn_absent_is_zero() {
        let mut b = hdd_buffer();
        put_w(&mut b, 84, 0x4020);
        put_w(&mut b, 87, 0x4000);
        assert_eq!(Identify::parse(&b).unwrap().wwn, 0);
    }

    #[test]
    fn invalid_validity_bits_disable_features() {
        let mut b = hdd_buffer();
        put_w(&mut b, 83, 0x8400); // bit 15 set: not valid
        put_w(&mut b, 84, 0xFFFF);
        put_w(&mut b, 82, 0xFFFF);
        put_w(&mut b, 85, 0);
        let id = Identify::parse(&b).unwrap();
        assert!(!id.lba48 && !id.gpl && !id.smart_supported && !id.smart_enabled);
    }

    #[test]
    fn short_buffers_error() {
        for n in [0usize, 1, 100, 511] {
            let b = [0u8; 512];
            assert_eq!(Identify::parse(&b[..n]), Err(ParseError::Short { need: 512, have: n }));
        }
    }

    #[test]
    fn garbage_does_not_panic() {
        let mut b = [0u8; 512];
        for seed in 0..64u32 {
            let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
            for v in b.iter_mut() {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *v = (x >> 24) as u8;
            }
            let id = Identify::parse(&b).unwrap();
            assert!(id.model.as_str().len() <= 40);
        }
        for fill in [0u8, 0xFF] {
            let b = [fill; 512];
            let _ = Identify::parse(&b).unwrap();
        }
    }

    #[test]
    fn strings_replace_control_bytes() {
        let mut b = hdd_buffer();
        b[27 * 2] = 0x01;
        let id = Identify::parse(&b).unwrap();
        assert!(id.model.as_str().is_ascii());
    }
}
