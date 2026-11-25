//! Sense data (SPC-5 §4.4): fixed format (70h/71h) and descriptor format (72h/73h), including the ATA Status
//! Return descriptor (code 09h, SAT-4 §12.2.2.7) that carries ATA registers back for `CK_COND` pass-through.
use crate::ata::AtaStatus;

/// Sense key, ASC, ASCQ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SenseInfo {
    pub key: u8,
    pub asc: u8,
    pub ascq: u8,
}

impl SenseInfo {
    /// RECOVERED ERROR with ASC/ASCQ 00h/1Dh "ATA pass through information available".
    pub fn is_ata_passthrough_info(&self) -> bool {
        self.asc == 0x00 && self.ascq == 0x1D
    }
}

/// Parses sense key / ASC / ASCQ from either format. `None` if `b` is not sense data.
pub fn parse(b: &[u8]) -> Option<SenseInfo> {
    let code = *b.first()? & 0x7F;
    match code {
        0x70 | 0x71 if b.len() >= 14 => Some(SenseInfo { key: b[2] & 0x0F, asc: b[12], ascq: b[13] }),
        0x70 | 0x71 if b.len() >= 3 => Some(SenseInfo { key: b[2] & 0x0F, asc: 0, ascq: 0 }),
        0x72 | 0x73 if b.len() >= 4 => Some(SenseInfo { key: b[1] & 0x0F, asc: b[2], ascq: b[3] }),
        _ => None,
    }
}

/// Extracts ATA registers from an ATA Status Return sense descriptor (descriptor format only), if present.
pub fn ata_status_from_descriptor(b: &[u8]) -> Option<AtaStatus> {
    let code = *b.first()? & 0x7F;
    if code != 0x72 && code != 0x73 {
        return fixed_format_ata(b);
    }
    if b.len() < 8 {
        return None;
    }
    let additional = usize::from(b[7]);
    let end = (8 + additional).min(b.len());
    let mut o = 8;
    while o + 2 <= end {
        let typ = b[o];
        let len = usize::from(b[o + 1]);
        let next = o + 2 + len;
        if typ == 0x09 && len >= 12 && next <= end {
            let d = &b[o..next];
            let ext = d[2] & 1 != 0;
            let mut lba = u64::from(d[7]) | (u64::from(d[9]) << 8) | (u64::from(d[11]) << 16);
            let mut count = u16::from(d[5]);
            if ext {
                lba |= (u64::from(d[6]) << 24) | (u64::from(d[8]) << 32) | (u64::from(d[10]) << 40);
                count |= u16::from(d[4]) << 8;
            }
            return Some(AtaStatus { error: d[3], count, lba, device: d[12], status: d[13] });
        }
        o = next;
    }
    None
}

/// Some SAT layers return fixed-format sense with ASCQ 1Dh and the registers in the information fields
/// (SAT-4 §12.2.2.6): error=byte 3, status=byte 4, device=byte 5, count=byte 6, LBA low/mid/high = 9/10/11.
fn fixed_format_ata(b: &[u8]) -> Option<AtaStatus> {
    let s = parse(b)?;
    if !s.is_ata_passthrough_info() || b.len() < 18 {
        return None;
    }
    Some(AtaStatus {
        error: b[3],
        status: b[4],
        device: b[5],
        count: u16::from(b[6]),
        lba: u64::from(b[9]) | (u64::from(b[10]) << 8) | (u64::from(b[11]) << 16),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_format() {
        let mut b = [0u8; 18];
        b[0] = 0x70;
        b[2] = 0x05;
        b[7] = 10;
        b[12] = 0x24;
        b[13] = 0x00;
        assert_eq!(parse(&b), Some(SenseInfo { key: 5, asc: 0x24, ascq: 0 }));
        assert_eq!(ata_status_from_descriptor(&b), None);
    }

    #[test]
    fn descriptor_with_ata_status_return() {
        let mut b = [0u8; 32];
        b[0] = 0x72;
        b[1] = 0x01;
        b[2] = 0x00;
        b[3] = 0x1D;
        b[7] = 14;
        let d = &mut b[8..22];
        d[0] = 0x09;
        d[1] = 12;
        d[2] = 0;
        d[3] = 0x00; // error
        d[5] = 0x01; // count
        d[7] = 0x00;
        d[9] = 0x4F; // lba mid
        d[11] = 0xC2; // lba high
        d[12] = 0xA0;
        d[13] = 0x50; // status
        let s = ata_status_from_descriptor(&b).unwrap();
        assert_eq!(s.status, 0x50);
        assert_eq!(s.smart_threshold_exceeded(), Some(false));
        assert_eq!(parse(&b).unwrap().ascq, 0x1D);
    }

    #[test]
    fn garbage_never_panics() {
        assert_eq!(parse(&[]), None);
        assert_eq!(ata_status_from_descriptor(&[0x72]), None);
        let mut b = [0xFFu8; 32];
        b[0] = 0x72;
        b[7] = 255; // additional length beyond buffer
        let _ = ata_status_from_descriptor(&b);
        b[8] = 0x09;
        b[9] = 250;
        let _ = ata_status_from_descriptor(&b);
    }
}
