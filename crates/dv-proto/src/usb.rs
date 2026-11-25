//! USB-to-NVMe bridge pass-through encodings. Layouts follow CrystalDiskInfo `AtaSmart.cpp` (MIT, © hiyohiyo):
//! `DoIdentifyDeviceNVMeJMicron` / `GetSmartAttributeNVMeJMicron` (JMS583), `...ASMedia` (ASM2362/2364) and
//! `...Realtek` (RTL9210/9220). These bridges only support reads of Identify and the SMART / Health log here;
//! anything else is refused by [`supported`].

use crate::nvme::{log_id, op, AdminCommand};
use crate::scsi::Cdb;
use crate::DataDir;

/// USB-to-NVMe bridge family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NvmeBridge {
    /// JMicron JMS583 / JMS581: two-phase vendor CDB A1h with an "NVME" command block.
    JMicron,
    /// ASMedia ASM2362 / ASM2364: vendor CDB E6h.
    ASMedia,
    /// Realtek RTL9210 / RTL9220: vendor CDB E4h.
    Realtek,
}

/// Whether `cmd` can be carried by a bridge: Identify Controller / Namespace and the SMART / Health log only.
pub fn supported(cmd: &AdminCommand) -> bool {
    match cmd.opcode {
        op::IDENTIFY => matches!(cmd.cdw10 & 0xFF, 0x00 | 0x01),
        op::GET_LOG_PAGE => cmd.cdw10 & 0xFF == u32::from(log_id::SMART_HEALTH),
        _ => false,
    }
}

fn data_len(cmd: &AdminCommand) -> u32 {
    match cmd.data {
        DataDir::In(n) | DataDir::Out(n) => n,
        DataDir::None => 0,
    }
}

/// JMicron, phase 1: DATA-OUT of a 512-byte block holding "NVME" and the submission queue entry at offset 8.
pub fn jmicron_command(cmd: &AdminCommand) -> (Cdb, [u8; 512]) {
    let mut c = Cdb { bytes: [0; 16], len: 12, data: DataDir::Out(512) };
    c.bytes[0] = 0xA1;
    c.bytes[1] = 0x80; // admin
    c.bytes[4] = 0x02; // 512 bytes / 256
    let mut b = [0u8; 512];
    b[0..4].copy_from_slice(b"NVME");
    let sqe = 8;
    b[sqe] = cmd.opcode;
    b[sqe + 4..sqe + 8].copy_from_slice(&cmd.nsid.to_le_bytes());
    for (i, dw) in [cmd.cdw10, cmd.cdw11, cmd.cdw12, cmd.cdw13, cmd.cdw14, cmd.cdw15].iter().enumerate() {
        let o = sqe + 40 + i * 4;
        b[o..o + 4].copy_from_slice(&dw.to_le_bytes());
    }
    (c, b)
}

/// JMicron, phase 2: DATA-IN of the result (length in 256-byte units in byte 4).
pub fn jmicron_read(cmd: &AdminCommand) -> Cdb {
    let len = data_len(cmd);
    let mut c = Cdb { bytes: [0; 16], len: 12, data: DataDir::In(len) };
    c.bytes[0] = 0xA1;
    c.bytes[1] = 0x82; // admin + DMA-in
    c.bytes[4] = (len / 256).min(255) as u8;
    c
}

/// ASMedia: one DATA-IN CDB carrying opcode and the low byte of CDW10.
pub fn asmedia(cmd: &AdminCommand) -> Cdb {
    let mut c = Cdb { bytes: [0; 16], len: 16, data: DataDir::In(data_len(cmd)) };
    c.bytes[0] = 0xE6;
    c.bytes[1] = cmd.opcode;
    c.bytes[3] = cmd.cdw10 as u8;
    if cmd.opcode == op::GET_LOG_PAGE {
        c.bytes[7] = 0x7F; // NUMDL: 512 bytes
    }
    c
}

/// Realtek: one DATA-IN CDB with the transfer length (LE16), opcode and CNS.
pub fn realtek(cmd: &AdminCommand) -> Cdb {
    let len = data_len(cmd);
    let mut c = Cdb { bytes: [0; 16], len: 16, data: DataDir::In(len) };
    c.bytes[0] = 0xE4;
    c.bytes[1] = len as u8;
    c.bytes[2] = (len >> 8) as u8;
    c.bytes[3] = cmd.opcode;
    if cmd.opcode == op::IDENTIFY {
        c.bytes[4] = cmd.cdw10 as u8;
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_identify_and_smart_log() {
        assert!(supported(&AdminCommand::identify_controller()));
        assert!(supported(&AdminCommand::smart_health_log()));
        assert!(!supported(&AdminCommand::device_self_test(1, 1)));
        assert!(!supported(&AdminCommand::get_log_page(log_id::ERROR_INFORMATION, 0xFFFF_FFFF, 512)));
    }

    #[test]
    fn jmicron_layout_matches_reference() {
        let (cdb, b) = jmicron_command(&AdminCommand::identify_controller());
        assert_eq!(&cdb.as_slice()[..5], &[0xA1, 0x80, 0, 0, 0x02]);
        assert_eq!(&b[0..4], b"NVME");
        assert_eq!(b[8], 0x06);
        assert_eq!(b[0x30], 0x01);
        let r = jmicron_read(&AdminCommand::identify_controller());
        assert_eq!((r.bytes[1], r.bytes[4], r.data), (0x82, 0x10, DataDir::In(4096)));
        let (_, s) = jmicron_command(&AdminCommand::smart_health_log());
        assert_eq!((s[8], s[0x30]), (0x02, 0x02));
        assert_eq!(&s[12..16], &[0xFF; 4]);
    }

    #[test]
    fn asmedia_and_realtek_layouts() {
        let a = asmedia(&AdminCommand::smart_health_log());
        assert_eq!((a.bytes[0], a.bytes[1], a.bytes[3], a.bytes[7]), (0xE6, 0x02, 0x02, 0x7F));
        let r = realtek(&AdminCommand::identify_controller());
        assert_eq!(&r.bytes[..5], &[0xE4, 0x00, 0x10, 0x06, 0x01]);
        let r = realtek(&AdminCommand::smart_health_log());
        assert_eq!(&r.bytes[..4], &[0xE4, 0x00, 0x02, 0x02]);
    }
}
