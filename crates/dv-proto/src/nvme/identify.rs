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
    /// The remaining descriptive fields, when the buffer holds them (it does for a full 4096-byte Identify).
    pub details: Option<ControllerDetails>,
}

/// Further Identify Controller fields, shown as drive information. Raw field values; the helpers decode them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ControllerDetails {
    /// Recommended Arbitration Burst (RAB), as a power of two.
    pub rab: u8,
    /// Controller Multi-Path I/O and Namespace Sharing Capabilities (CMIC).
    pub cmic: u8,
    /// Maximum Data Transfer Size (MDTS): 2^n units of the minimum memory page size; 0 means no limit.
    pub mdts: u8,
    pub controller_id: u16,
    /// Abort Command Limit and Asynchronous Event Request Limit, both zero-based.
    pub acl: u8,
    pub aerl: u8,
    /// Firmware Updates (FRMW): bit 0 first slot read-only, bits 3:1 number of slots, bit 4 activation without reset.
    pub frmw: u8,
    /// Error Log Page Entries (ELPE) and Number of Power States Support (NPSS), both zero-based.
    pub elpe: u8,
    pub npss: u8,
    /// Admin Vendor Specific Command Configuration (AVSCC) and Autonomous Power State Transition Attributes (APSTA).
    pub avscc: u8,
    pub apsta: u8,
    /// Extended device self-test time in minutes (EDSTT) and Device Self-test Options (DSTO).
    pub edstt_minutes: u16,
    pub dsto: u8,
    /// Host Controlled Thermal Management Attributes (HCTMA), and its minimum / maximum temperatures in Kelvin.
    pub hctma: u16,
    pub mntmt_k: u16,
    pub mxtmt_k: u16,
    /// Sanitize Capabilities (SANICAP).
    pub sanicap: u32,
    /// Submission / completion queue entry sizes (SQES / CQES): required in bits 3:0, maximum in bits 7:4, as powers of two.
    pub sqes: u8,
    pub cqes: u8,
    /// Optional NVM Command Support (ONCS), Fused Operation Support (FUSES), Format NVM Attributes (FNA), Volatile
    /// Write Cache (VWC) and SGL Support (SGLS).
    pub oncs: u16,
    pub fuses: u16,
    pub fna: u8,
    pub vwc: u8,
    pub sgls: u32,
    /// Maximum power of power state 0, in milliwatts.
    pub max_power_mw: u32,
}

impl ControllerDetails {
    /// Bytes needed: the structure up to the end of power state descriptor 0.
    pub const MIN_LEN: usize = 2080;

    fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < Self::MIN_LEN {
            return None;
        }
        // Power state descriptor 0: MP in bytes 1:0, MPS (bit 0 of byte 3) selects 0.0001 W instead of 0.01 W units.
        let mp = u32::from(le16(b, 2048));
        let max_power_mw = if b[2051] & 1 != 0 { mp / 10 } else { mp * 10 };
        Some(Self {
            rab: b[72],
            cmic: b[76],
            mdts: b[77],
            controller_id: le16(b, 78),
            acl: b[258],
            aerl: b[259],
            frmw: b[260],
            elpe: b[262],
            npss: b[263],
            avscc: b[264],
            apsta: b[265],
            edstt_minutes: le16(b, 316),
            dsto: b[318],
            hctma: le16(b, 322),
            mntmt_k: le16(b, 324),
            mxtmt_k: le16(b, 326),
            sanicap: le32(b, 328),
            sqes: b[512],
            cqes: b[513],
            oncs: le16(b, 520),
            fuses: le16(b, 522),
            fna: b[524],
            vwc: b[525],
            sgls: le32(b, 536),
            max_power_mw,
        })
    }

    /// Number of firmware slots.
    pub fn firmware_slots(&self) -> u8 {
        (self.frmw >> 1) & 0x7
    }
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
            details: ControllerDetails::parse(b),
        })
    }

    /// Version as `(major, minor, tertiary)`.
    pub fn version_triple(&self) -> (u16, u8, u8) {
        ((self.version >> 16) as u16, (self.version >> 8) as u8, self.version as u8)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IdentifyNamespace {
    /// Namespace size in logical blocks (NSZE).
    pub size_blocks: u64,
    pub capacity_blocks: u64,
    pub utilization_blocks: u64,
    /// Logical block size in bytes of the formatted LBA format.
    pub block_size: u32,
    /// Index of the LBA format in use.
    pub format_index: u8,
    /// Supported LBA formats (the first `format_count`, up to 16).
    pub formats: [LbaFormat; 16],
    pub format_count: u8,
}

/// One supported LBA format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LbaFormat {
    /// Data size in bytes, and metadata bytes per block.
    pub data_size: u32,
    pub metadata: u16,
    /// Relative performance: 0 best, 1 better, 2 good, 3 degraded.
    pub relative_performance: u8,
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
        let mut formats = [LbaFormat::default(); 16];
        let mut format_count = 0u8;
        for (i, f) in formats.iter_mut().enumerate().take((nlbaf + 1).min(16)) {
            let o = 128 + i * 4;
            let d = b[o + 2];
            if !(9..=31).contains(&d) {
                break;
            }
            *f = LbaFormat { data_size: 1u32 << d, metadata: le16(b, o), relative_performance: b[o + 3] & 0x3 };
            format_count += 1;
        }
        Ok(Self {
            size_blocks: le64(b, 0),
            capacity_blocks: le64(b, 8),
            utilization_blocks: le64(b, 16),
            block_size: 1u32 << lbads,
            format_index: index as u8,
            formats,
            format_count,
        })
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
    fn controller_details_need_power_state_zero() {
        let mut b = controller();
        b[72] = 2;
        b[77] = 9;
        b[260] = 0x16; // 3 slots, activation without reset
        b[262] = 63;
        b[263] = 4;
        b[316..318].copy_from_slice(&35u16.to_le_bytes());
        b[512] = 0x66;
        b[513] = 0x44;
        b[2048..2050].copy_from_slice(&780u16.to_le_bytes()); // 7.80 W in 0.01 W units
        let d = IdentifyController::parse(&b).unwrap().details.unwrap();
        assert_eq!((d.rab, d.mdts, d.firmware_slots(), d.elpe, d.npss), (2, 9, 3, 63, 4));
        assert_eq!((d.edstt_minutes, d.sqes, d.cqes), (35, 0x66, 0x44));
        assert_eq!(d.max_power_mw, 7800);
        b[2051] = 1; // 0.0001 W units
        assert_eq!(IdentifyController::parse(&b).unwrap().details.unwrap().max_power_mw, 78);
        assert_eq!(IdentifyController::parse(&b[..2079]).unwrap().details, None);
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

    #[test]
    fn namespace_lists_lba_formats() {
        let mut b = [0u8; 4096];
        b[0..8].copy_from_slice(&976_773_168u64.to_le_bytes());
        b[25] = 1; // two formats
        b[26] = 1; // second in use
        b[128 + 2] = 9;
        b[128 + 3] = 2;
        b[132 + 2] = 12;
        let ns = IdentifyNamespace::parse(&b).unwrap();
        assert_eq!((ns.block_size, ns.format_index, ns.format_count), (4096, 1, 2));
        assert_eq!(ns.formats[0], LbaFormat { data_size: 512, metadata: 0, relative_performance: 2 });
        assert_eq!(ns.formats[1].data_size, 4096);
    }
}
