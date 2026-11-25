//! Standard INQUIRY (SPC-5 §6.7.2) and the unit-serial-number VPD page (80h).
use crate::bytes::{ascii_fixed, need, FixedStr};
use crate::ParseError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inquiry {
    pub peripheral_device_type: u8,
    pub removable: bool,
    pub version: u8,
    pub vendor: FixedStr<8>,
    pub product: FixedStr<16>,
    pub revision: FixedStr<4>,
}

impl Inquiry {
    /// Bytes needed: vendor/product/revision end at byte 36.
    pub const MIN_LEN: usize = 36;

    pub fn parse(b: &[u8]) -> Result<Self, ParseError> {
        need(b, Self::MIN_LEN)?;
        // Peripheral qualifier 3 = no device can be attached at this LUN.
        if b[0] >> 5 == 3 {
            return Err(ParseError::Invalid("no device at this logical unit"));
        }
        Ok(Self {
            peripheral_device_type: b[0] & 0x1F,
            removable: b[1] & 0x80 != 0,
            version: b[2],
            vendor: ascii_fixed(&b[8..16]),
            product: ascii_fixed(&b[16..32]),
            revision: ascii_fixed(&b[32..36]),
        })
    }

    /// Direct-access block device (disk).
    pub fn is_disk(&self) -> bool {
        self.peripheral_device_type == 0x00 || self.peripheral_device_type == 0x0E
    }
}

/// Unit serial number from VPD page 80h.
pub fn unit_serial(b: &[u8]) -> Result<FixedStr<40>, ParseError> {
    need(b, 4)?;
    if b[1] != 0x80 {
        return Err(ParseError::Invalid("not VPD page 80h"));
    }
    let len = usize::from(u16::from_be_bytes([b[2], b[3]]));
    let end = (4 + len).min(b.len());
    Ok(ascii_fixed(&b[4..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> [u8; 36] {
        let mut b = [b' '; 36];
        b[0] = 0x00;
        b[1] = 0x80;
        b[2] = 0x06;
        b[3] = 0x02;
        b[4] = 31;
        b[5..8].fill(0);
        b[8..12].copy_from_slice(b"ATA ");
        b[16..32].copy_from_slice(b"WDC WD40EFRX-68N");
        b[32..36].copy_from_slice(b"0A82");
        b
    }

    #[test]
    fn parses_standard_inquiry() {
        let i = Inquiry::parse(&sample()).unwrap();
        assert_eq!(i.vendor.as_str(), "ATA");
        assert_eq!(i.product.as_str(), "WDC WD40EFRX-68N");
        assert_eq!(i.revision.as_str(), "0A82");
        assert!(i.removable && i.is_disk());
        assert_eq!(i.version, 6);
    }

    #[test]
    fn rejects_short_and_absent_lun() {
        assert!(Inquiry::parse(&sample()[..35]).is_err());
        let mut b = sample();
        b[0] = 0x7F;
        assert!(Inquiry::parse(&b).is_err());
    }

    #[test]
    fn serial_vpd() {
        let mut b = [0u8; 24];
        b[1] = 0x80;
        b[3] = 12;
        b[4..16].copy_from_slice(b"  ZA1B2C3D  ");
        assert_eq!(unit_serial(&b).unwrap().as_str(), "ZA1B2C3D");
        b[3] = 200; // length beyond the buffer is clamped, not trusted
        assert!(unit_serial(&b).is_ok());
        b[1] = 0x83;
        assert!(unit_serial(&b).is_err());
    }
}
