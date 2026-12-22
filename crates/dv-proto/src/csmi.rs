//! CSMI (Common Storage Management Interface, SNIA) buffers. They reach SATA drives behind Intel RST and AMD RAID
//! drivers, which hide member disks from the normal pass-through paths.
//!
//! - Requests go to `\\.\ScsiN:` with `IOCTL_SCSI_MINIPORT`. Each buffer starts with an `SRB_IO_CONTROL` header.
//! - `GET_PHY_INFO` lists the controller's phys and what is attached to each.
//! - `STP_PASSTHRU` sends an ATA command to one attached device as a host-to-device register FIS.
//!
//! Layouts follow the CSMI specification as used by CrystalDiskInfo (`AtaSmart.h`, MIT, © hiyohiyo). All fields
//! are 1-, 4- or 8-byte aligned, so the byte offsets below are exact.

use crate::ata::{AtaCommand, AtaStatus, Protocol};
use crate::DataDir;

pub const IOCTL_SCSI_MINIPORT: u32 = 0x0004_D008;
pub const CC_GET_PHY_INFO: u32 = 20;
pub const CC_STP_PASSTHRU: u32 = 25;
const SIGNATURE: &[u8; 8] = b"CSMISAS\0";
const TIMEOUT_S: u32 = 60;

/// `SRB_IO_CONTROL`: HeaderLength, Signature[8], Timeout, ControlCode, ReturnCode, Length.
pub const HEADER_LEN: usize = 28;
const PHY_ENTITY_LEN: usize = 64;
const MAX_PHYS: usize = 32;
/// Header + `CSMI_SAS_PHY_INFO` (count, 3 reserved, 32 phy entities).
pub const PHY_INFO_BUF_LEN: usize = HEADER_LEN + 4 + PHY_ENTITY_LEN * MAX_PHYS;
const PARAMS_OFF: usize = HEADER_LEN;
const STATUS_OFF: usize = PARAMS_OFF + 44;
/// Offset of the data area in an STP pass-through buffer (header 28 + parameters 44 + status 92).
pub const STP_DATA_OFF: usize = STATUS_OFF + 92;

const STP_READ: u32 = 0x01;
const STP_UNSPECIFIED: u32 = 0x04;
const STP_PIO: u32 = 0x10;
/// `bTargetPortProtocol` bits for SATA and STP targets.
const PROTOCOL_SATA: u8 = 0x01;
const PROTOCOL_STP: u8 = 0x04;

fn header(buf: &mut [u8], code: u32) {
    let len = (buf.len() - HEADER_LEN) as u32;
    buf[0..4].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
    buf[4..12].copy_from_slice(SIGNATURE);
    buf[12..16].copy_from_slice(&TIMEOUT_S.to_le_bytes());
    buf[16..20].copy_from_slice(&code.to_le_bytes());
    buf[20..24].copy_from_slice(&0u32.to_le_bytes());
    buf[24..28].copy_from_slice(&len.to_le_bytes());
}

/// `ReturnCode` from a completed request (0 = success).
pub fn return_code(buf: &[u8]) -> Option<u32> {
    buf.get(20..24).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Fills `buf` (exactly [`PHY_INFO_BUF_LEN`] bytes) with a `GET_PHY_INFO` request.
pub fn phy_info_request(buf: &mut [u8; PHY_INFO_BUF_LEN]) {
    buf.fill(0);
    header(buf, CC_GET_PHY_INFO);
}

/// An attached device found on one phy: what STP pass-through needs to address it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Phy {
    pub port_id: u8,
    pub attached_phy_id: u8,
    pub attached_sas_address: [u8; 8],
}

/// Parses a `GET_PHY_INFO` response: up to 32 phys with an attached SATA/STP device, in order.
pub fn parse_phy_info(buf: &[u8]) -> ([Option<Phy>; MAX_PHYS], usize) {
    let mut out = [None; MAX_PHYS];
    let mut n = 0;
    if buf.len() < PHY_INFO_BUF_LEN || return_code(buf) != Some(0) {
        return (out, 0);
    }
    let count = usize::from(buf[HEADER_LEN]).min(MAX_PHYS);
    for i in 0..count {
        let e = HEADER_LEN + 4 + i * PHY_ENTITY_LEN;
        // Entity: Identify (28), bPortIdentifier at +28, then 7 bytes, then Attached identify at +36.
        let port_id = buf[e + 28];
        let att = e + 36;
        let device_type = buf[att];
        let target_protocol = buf[att + 3];
        let mut sas = [0u8; 8];
        sas.copy_from_slice(&buf[att + 12..att + 20]);
        let attached_phy_id = buf[att + 20];
        if device_type != 0 && target_protocol & (PROTOCOL_SATA | PROTOCOL_STP) != 0 {
            out[n] = Some(Phy { port_id, attached_phy_id, attached_sas_address: sas });
            n += 1;
        }
    }
    (out, n)
}

/// Host-to-device register FIS (20 bytes) for `cmd`: type 27h, C bit set, then command, features, LBA, device and
/// count in FIS order. 48-bit fields carry the upper bytes for EXT commands.
pub fn h2d_fis(cmd: &AtaCommand) -> [u8; 20] {
    let mut f = [0u8; 20];
    let lba = cmd.lba.to_le_bytes();
    let (feat, count) = (cmd.feature.to_le_bytes(), cmd.count.to_le_bytes());
    f[0] = 0x27;
    f[1] = 0x80;
    f[2] = cmd.command;
    f[3] = feat[0];
    f[4] = lba[0];
    f[5] = lba[1];
    f[6] = lba[2];
    f[7] = if cmd.ext { 0x40 | (cmd.device & 0xB0) } else { cmd.device };
    if cmd.ext {
        f[8] = lba[3];
        f[9] = lba[4];
        f[10] = lba[5];
        f[11] = feat[1];
        f[13] = count[1];
    }
    f[12] = count[0];
    f
}

/// Total buffer length for an STP pass-through moving `data_len` bytes.
pub fn stp_buffer_len(data_len: usize) -> usize {
    (STP_DATA_OFF + data_len).max(STP_DATA_OFF + 4)
}

/// Builds an STP pass-through request for `cmd` to `phy` in `buf` (length [`stp_buffer_len`]). Only PIO data-in and
/// non-data commands are carried: data-out is refused (`None`), so this path can never write sectors.
pub fn stp_request(buf: &mut [u8], phy: &Phy, cmd: &AtaCommand) -> Option<usize> {
    let data_len = match (cmd.protocol, cmd.data) {
        (Protocol::PioIn, DataDir::In(n)) => n as usize,
        (Protocol::NonData, DataDir::None) => 0,
        _ => return None,
    };
    if buf.len() != stp_buffer_len(data_len) {
        return None;
    }
    buf.fill(0);
    header(buf, CC_STP_PASSTHRU);
    let p = PARAMS_OFF;
    buf[p] = phy.attached_phy_id;
    buf[p + 1] = phy.port_id;
    buf[p + 2] = 0; // negotiated link rate
    buf[p + 4..p + 12].copy_from_slice(&phy.attached_sas_address);
    buf[p + 16..p + 36].copy_from_slice(&h2d_fis(cmd));
    let flags = if data_len > 0 { STP_PIO | STP_READ } else { STP_UNSPECIFIED };
    buf[p + 36..p + 40].copy_from_slice(&flags.to_le_bytes());
    buf[p + 40..p + 44].copy_from_slice(&(data_len as u32).to_le_bytes());
    Some(data_len)
}

/// Status FIS (device-to-host register FIS) from a completed pass-through: (status, error) registers.
pub fn stp_status(buf: &[u8]) -> Option<(u8, u8)> {
    let s = STATUS_OFF + 4;
    // D2H register FIS: type 34h, flags, status, error.
    buf.get(s..s + 4).map(|f| (f[2], f[3]))
}

/// All registers of the status FIS. `None` when the driver did not store a device-to-host register FIS there, so that
/// zeros are not mistaken for an answer (CHECK POWER MODE answers 0 for "standby").
pub fn stp_registers(buf: &[u8]) -> Option<AtaStatus> {
    let s = STATUS_OFF + 4;
    let f = buf.get(s..s + 14).filter(|f| f[0] == 0x34)?;
    let lba = [f[4], f[5], f[6], f[8], f[9], f[10], 0, 0];
    Some(AtaStatus { status: f[2], error: f[3], count: u16::from_le_bytes([f[12], f[13]]), lba: u64::from_le_bytes(lba), device: f[7] })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_and_sizes() {
        let mut b = [0u8; PHY_INFO_BUF_LEN];
        phy_info_request(&mut b);
        assert_eq!(PHY_INFO_BUF_LEN, 2080);
        assert_eq!(&b[4..11], b"CSMISAS");
        assert_eq!(u32::from_le_bytes([b[16], b[17], b[18], b[19]]), 20);
        assert_eq!(u32::from_le_bytes([b[24], b[25], b[26], b[27]]), 2052);
        assert_eq!(STP_DATA_OFF, 164);
    }

    #[test]
    fn phy_parsing_keeps_attached_sata_only() {
        let mut b = [0u8; PHY_INFO_BUF_LEN];
        phy_info_request(&mut b);
        b[HEADER_LEN] = 3;
        // Phy 0: SATA disk on port 0, attached phy id 0, address 50:01:...
        let e0 = HEADER_LEN + 4;
        b[e0 + 28] = 0;
        b[e0 + 36] = 1; // end device
        b[e0 + 36 + 3] = PROTOCOL_SATA;
        b[e0 + 36 + 12..e0 + 36 + 20].copy_from_slice(&[0x50, 0x01, 2, 3, 4, 5, 6, 7]);
        // Phy 1: nothing attached.
        // Phy 2: SSP (SAS) target, skipped.
        let e2 = e0 + 2 * PHY_ENTITY_LEN;
        b[e2 + 36] = 1;
        b[e2 + 36 + 3] = 0x08;
        let (phys, n) = parse_phy_info(&b);
        assert_eq!(n, 1);
        assert_eq!(phys[0], Some(Phy { port_id: 0, attached_phy_id: 0, attached_sas_address: [0x50, 0x01, 2, 3, 4, 5, 6, 7] }));
        // A failed request yields nothing.
        b[20] = 1;
        assert_eq!(parse_phy_info(&b).1, 0);
    }

    #[test]
    fn stp_identify_matches_reference_layout() {
        let phy = Phy { port_id: 2, attached_phy_id: 2, attached_sas_address: [0x50, 0, 0, 0, 0, 0, 2, 0] };
        let mut b = [0u8; 164 + 512];
        assert_eq!(stp_request(&mut b, &phy, &AtaCommand::identify()), Some(512));
        let p = HEADER_LEN;
        assert_eq!((b[p], b[p + 1]), (2, 2));
        assert_eq!(&b[p + 16..p + 24], &[0x27, 0x80, 0xEC, 0x00, 0x00, 0x00, 0x00, 0xA0]);
        assert_eq!(u32::from_le_bytes([b[p + 36], b[p + 37], b[p + 38], b[p + 39]]), STP_PIO | STP_READ);
        assert_eq!(u32::from_le_bytes([b[p + 40], b[p + 41], b[p + 42], b[p + 43]]), 512);
        // SMART READ DATA: B0h / D0h with 4Fh/C2h in LBA mid/high, as in the reference.
        let mut s = [0u8; 164 + 512];
        stp_request(&mut s, &phy, &AtaCommand::smart_read_data()).unwrap();
        assert_eq!(&s[p + 16..p + 24], &[0x27, 0x80, 0xB0, 0xD0, 0x00, 0x4F, 0xC2, 0xA0]);
    }

    #[test]
    fn registers_come_only_from_a_register_fis() {
        let phy = Phy { port_id: 0, attached_phy_id: 0, attached_sas_address: [0; 8] };
        let mut b = [0u8; STP_DATA_OFF + 4];
        assert_eq!(stp_request(&mut b, &phy, &AtaCommand::check_power_mode()), Some(0));
        assert_eq!(b[PARAMS_OFF + 16 + 2], 0xE5);
        assert_eq!(stp_registers(&b), None, "a driver that stores no status FIS");
        let s = STATUS_OFF + 4;
        b[s..s + 14].copy_from_slice(&[0x34, 0x40, 0x50, 0, 1, 2, 3, 0xA0, 4, 5, 6, 0, 0xFF, 0]);
        let r = stp_registers(&b).unwrap();
        assert_eq!((r.status, r.error, r.count, r.lba, r.device), (0x50, 0, 0xFF, 0x0605_0403_0201, 0xA0));
        assert_eq!(r.power_mode(), Some(crate::ata::PowerMode::Active));
        assert_eq!(stp_registers(&b[..s + 10]), None);
    }

    #[test]
    fn data_out_is_never_built() {
        let phy = Phy { port_id: 0, attached_phy_id: 0, attached_sas_address: [0; 8] };
        let mut w = AtaCommand::identify();
        w.protocol = Protocol::PioOut;
        w.data = DataDir::Out(512);
        let mut b = [0u8; 164 + 512];
        assert_eq!(stp_request(&mut b, &phy, &w), None);
        // Wrong buffer size is refused too.
        let mut small = [0u8; 100];
        assert_eq!(stp_request(&mut small, &phy, &AtaCommand::identify()), None);
    }
}
