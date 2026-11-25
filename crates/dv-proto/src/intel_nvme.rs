//! Intel RST NVMe pass-through: NVMe drives that are members of an Intel RST / VROC volume are hidden from the
//! standard NVMe query, but the RST miniport accepts admin commands through `IOCTL_SCSI_MINIPORT` on `\\.\ScsiN:`
//! with the `IntelNvm` signature, addressed by the drive's SCSI path id.
//!
//! - Layout follows CrystalDiskInfo `AtaSmart.h` `INTEL_NVME_PASS_THROUGH` (MIT, © hiyohiyo).
//! - Only Identify (controller / namespace) and the SMART / Health log are encoded, using the same read-only allow-list
//!   as the USB bridges ([`crate::usb::supported`]). Anything else, including every data-out command, is refused.

use crate::nvme::AdminCommand;
use crate::DataDir;

/// `CTL_CODE(0xF000, 0xA02, METHOD_BUFFERED, FILE_ANY_ACCESS)`: the miniport control code in the SRB header.
pub const CONTROL_CODE: u32 = 0xF000_2808;
pub const IOCTL_SCSI_MINIPORT: u32 = 0x0004_D008;
const SIGNATURE: &[u8; 8] = b"IntelNvm";
const HEADER_LEN: usize = 28;
const PAYLOAD_OFF: usize = HEADER_LEN;
/// Payload size (Version..reserved) in bytes.
const PAYLOAD_LEN: usize = 0x88;
const CMD_OFF: usize = 0x20;
const CPL_OFF: usize = 0x60;
/// Offset of the 4 KiB data buffer.
pub const DATA_OFF: usize = HEADER_LEN + PAYLOAD_LEN;
pub const DATA_LEN: usize = 0x1000;
pub const BUF_LEN: usize = DATA_OFF + DATA_LEN;

/// Builds a request for `cmd` to the drive at `path_id`. Returns `None` for commands outside the read-only set.
pub fn request(buf: &mut [u8; BUF_LEN], path_id: u8, cmd: &AdminCommand) -> Option<()> {
    if !crate::usb::supported(cmd) || !matches!(cmd.data, DataDir::In(n) if n as usize <= DATA_LEN) {
        return None;
    }
    buf.fill(0);
    buf[0..4].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
    buf[4..12].copy_from_slice(SIGNATURE);
    buf[12..16].copy_from_slice(&10u32.to_le_bytes()); // timeout, seconds
    buf[16..20].copy_from_slice(&CONTROL_CODE.to_le_bytes());
    buf[24..28].copy_from_slice(&((BUF_LEN - HEADER_LEN) as u32).to_le_bytes());
    let p = PAYLOAD_OFF;
    buf[p] = 1; // version
    buf[p + 1] = path_id;
    let c = CMD_OFF;
    buf[c..c + 4].copy_from_slice(&u32::from(cmd.opcode).to_le_bytes());
    buf[c + 4..c + 8].copy_from_slice(&cmd.nsid.to_le_bytes());
    for (i, dw) in [cmd.cdw10, cmd.cdw11, cmd.cdw12, cmd.cdw13, cmd.cdw14, cmd.cdw15].iter().enumerate() {
        let o = c + 40 + i * 4;
        buf[o..o + 4].copy_from_slice(&dw.to_le_bytes());
    }
    buf[0x74..0x78].copy_from_slice(&((HEADER_LEN + PAYLOAD_LEN) as u32).to_le_bytes()); // ParamBufLen
    buf[0x78..0x7C].copy_from_slice(&(DATA_LEN as u32).to_le_bytes()); // ReturnBufferLen
    Some(())
}

/// SRB `ReturnCode` (0 = success).
pub fn return_code(buf: &[u8; BUF_LEN]) -> u32 {
    u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]])
}

/// NVMe completion status (SCT << 8 | SC) from completion-queue DW3 bits 17..31.
pub fn completion_status(buf: &[u8; BUF_LEN]) -> u16 {
    let dw3 = u32::from_le_bytes([buf[CPL_OFF + 12], buf[CPL_OFF + 13], buf[CPL_OFF + 14], buf[CPL_OFF + 15]]);
    ((dw3 >> 17) & 0x7FF) as u16
}

pub fn data(buf: &[u8; BUF_LEN]) -> &[u8] {
    &buf[DATA_OFF..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nvme::log_id;

    #[test]
    fn layout_matches_reference_offsets() {
        assert_eq!(DATA_OFF, 0xA4);
        assert_eq!(BUF_LEN, 0xA4 + 0x1000);
        let mut b = [0u8; BUF_LEN];
        request(&mut b, 3, &AdminCommand::identify_controller()).unwrap();
        assert_eq!(&b[4..12], b"IntelNvm");
        assert_eq!(u32::from_le_bytes([b[16], b[17], b[18], b[19]]), 0xF000_2808);
        assert_eq!((b[0x1C], b[0x1D]), (1, 3)); // version, path id
        assert_eq!(b[0x20], 0x06); // Identify opcode at 0x20
        assert_eq!(u32::from_le_bytes([b[0x48], b[0x49], b[0x4A], b[0x4B]]), 1); // CNS 1 in CDW10 at 0x48
        assert_eq!(u32::from_le_bytes([b[0x74], b[0x75], b[0x76], b[0x77]]), 0xA4); // ParamBufLen
        assert_eq!(u32::from_le_bytes([b[0x78], b[0x79], b[0x7A], b[0x7B]]), 0x1000); // ReturnBufferLen
    }

    #[test]
    fn smart_log_and_refusals() {
        let mut b = [0u8; BUF_LEN];
        request(&mut b, 0, &AdminCommand::smart_health_log()).unwrap();
        assert_eq!(b[0x20], 0x02);
        assert_eq!(u32::from_le_bytes([b[0x24], b[0x25], b[0x26], b[0x27]]), 0xFFFF_FFFF);
        // Self-test, other logs: never encoded.
        assert!(request(&mut b, 0, &AdminCommand::device_self_test(1, 1)).is_none());
        assert!(request(&mut b, 0, &AdminCommand::get_log_page(log_id::ERROR_INFORMATION, 0xFFFF_FFFF, 512)).is_none());
    }

    #[test]
    fn completion_status_bits() {
        let mut b = [0u8; BUF_LEN];
        let dw3: u32 = (0x0002 << 17) | 1; // SC 2, phase bit set
        b[CPL_OFF + 12..CPL_OFF + 16].copy_from_slice(&dw3.to_le_bytes());
        assert_eq!(completion_status(&b), 2);
    }
}
