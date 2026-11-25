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

/// Legacy USB-to-ATA bridges that predate SAT and tunnel ATA registers in a vendor CDB. Byte maps follow
/// CrystalDiskInfo `DoIdentifyDeviceSat` / `GetSmartAttributeSat` (MIT, © hiyohiyo).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtaBridge {
    /// JMicron JM20329 / JM20336 / JM20337 (vendor CDB DFh).
    JMicron,
    /// Cypress CY7C68300 "AT2LP" ATACB (vendor CDB 24h/24h).
    Cypress,
    /// Sunplus SPIF215 / SPIF225 (vendor CDB F8h).
    Sunplus,
    /// I-O DATA enclosures (vendor CDB E3h).
    IoData,
    /// Logitec enclosures (vendor CDB E0h).
    Logitec,
    /// Prolific PL2507 / PL3507 (vendor CDB D8h).
    Prolific,
}

impl AtaBridge {
    /// Probe order: most common first.
    pub const ALL: [AtaBridge; 6] = [Self::JMicron, Self::Cypress, Self::Sunplus, Self::IoData, Self::Logitec, Self::Prolific];

    pub const fn name(self) -> &'static str {
        match self {
            Self::JMicron => "JMicron",
            Self::Cypress => "Cypress",
            Self::Sunplus => "Sunplus",
            Self::IoData => "I-O DATA",
            Self::Logitec => "Logitec",
            Self::Prolific => "Prolific",
        }
    }

    /// Transport label for reports ("usb-jmicron", ...).
    pub const fn via(self) -> &'static str {
        match self {
            Self::JMicron => "usb-jmicron",
            Self::Cypress => "usb-cypress",
            Self::Sunplus => "usb-sunplus",
            Self::IoData => "usb-iodata",
            Self::Logitec => "usb-logitec",
            Self::Prolific => "usb-prolific",
        }
    }
}

/// Whether a legacy bridge may carry `cmd`: IDENTIFY DEVICE and SMART READ DATA / READ THRESHOLDS / READ LOG of one
/// 512-byte sector. These bridges cannot return result registers, so non-data commands are refused too.
pub fn ata_supported(cmd: &crate::ata::AtaCommand) -> bool {
    use crate::ata::{op, smart};
    if cmd.ext || cmd.data != DataDir::In(512) {
        return false;
    }
    match cmd.command {
        op::IDENTIFY_DEVICE => true,
        op::SMART => matches!(cmd.feature as u8, smart::READ_DATA | smart::READ_THRESHOLDS | smart::READ_LOG),
        _ => false,
    }
}

/// The vendor CDB carrying `cmd` (512 bytes in) through `bridge`. Call only when [`ata_supported`] is true.
pub fn ata_cdb(bridge: AtaBridge, cmd: &crate::ata::AtaCommand) -> Cdb {
    let feat = cmd.feature as u8;
    let count = cmd.count as u8;
    let [low, mid, high, ..] = cmd.lba.to_le_bytes();
    let (dev, op) = (cmd.device, cmd.command);
    let mut c = Cdb { bytes: [0; 16], len: 12, data: DataDir::In(512) };
    let b = &mut c.bytes;
    match bridge {
        AtaBridge::JMicron => {
            // DF 10 | length BE16 = 0200h | feat count low mid high dev cmd
            b[..12].copy_from_slice(&[0xDF, 0x10, 0x00, 0x02, 0x00, feat, count, low, mid, high, dev, op]);
        }
        AtaBridge::Cypress => {
            // 24 24 | 00 | register select BEh | 1 block | 00 | feat count low mid high dev cmd
            c.len = 16;
            b[..13].copy_from_slice(&[0x24, 0x24, 0x00, 0xBE, 0x01, 0x00, feat, count, low, mid, high, dev, op]);
        }
        AtaBridge::Sunplus => {
            // F8 00 22 10 | 1 block | feat count low mid high dev cmd
            b[..12].copy_from_slice(&[0xF8, 0x00, 0x22, 0x10, 0x01, feat, count, low, mid, high, dev, op]);
        }
        AtaBridge::IoData => {
            // E3 00 | feat count low mid high dev cmd
            b[..9].copy_from_slice(&[0xE3, 0x00, feat, count, low, mid, high, dev, op]);
        }
        AtaBridge::Logitec => {
            // E0 00 | feat count low mid high dev cmd | 4C
            c.len = 10;
            b[..10].copy_from_slice(&[0xE0, 0x00, feat, count, low, mid, high, dev, op, 0x4C]);
        }
        AtaBridge::Prolific => {
            // D8 15 00 feat 06 7B 00 00 02 00 01 00 mid high dev cmd (count and LBA low are fixed by the bridge)
            c.len = 16;
            b.copy_from_slice(&[0xD8, 0x15, 0x00, feat, 0x06, 0x7B, 0x00, 0x00, 0x02, 0x00, 0x01, 0x00, mid, high, dev, op]);
        }
    }
    c
}

/// Checks that a 512-byte IDENTIFY DEVICE answer from a bridge is plausible: not all zero, the integrity word
/// (A5h signature) correct when present, and a printable model string. A bridge that does not understand a vendor CDB
/// may still return data, so this is what tells a real answer from noise.
pub fn plausible_identify(b: &[u8]) -> bool {
    if b.len() < 512 || b.iter().all(|&x| x == 0) {
        return false;
    }
    if b[510] == 0xA5 && b[..512].iter().fold(0u8, |a, &x| a.wrapping_add(x)) != 0 {
        return false;
    }
    let model = &b[54..94];
    model.iter().all(|&c| c == 0 || (0x20..0x7F).contains(&c)) && model.iter().any(|&c| c.is_ascii_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ata::AtaCommand;

    #[test]
    fn legacy_bridge_cdbs_match_reference() {
        let id = AtaCommand::identify();
        let sm = AtaCommand::smart_read_data();
        // Fixed bytes and register positions as in CrystalDiskInfo; register values come from the ATA command (drives
        // ignore the count / LBA low of IDENTIFY and SMART READ DATA, where CrystalDiskInfo's values vary by bridge).
        let jm = ata_cdb(AtaBridge::JMicron, &sm);
        assert_eq!(jm.as_slice(), &[0xDF, 0x10, 0x00, 0x02, 0x00, 0xD0, 0x01, 0x00, 0x4F, 0xC2, 0xA0, 0xB0]);
        let cy = ata_cdb(AtaBridge::Cypress, &id);
        assert_eq!(cy.as_slice(), &[0x24, 0x24, 0x00, 0xBE, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xA0, 0xEC, 0, 0, 0]);
        let cy = ata_cdb(AtaBridge::Cypress, &sm);
        assert_eq!(&cy.as_slice()[6..13], &[0xD0, 0x01, 0x00, 0x4F, 0xC2, 0xA0, 0xB0]);
        let sp = ata_cdb(AtaBridge::Sunplus, &sm);
        assert_eq!(sp.as_slice(), &[0xF8, 0x00, 0x22, 0x10, 0x01, 0xD0, 0x01, 0x00, 0x4F, 0xC2, 0xA0, 0xB0]);
        let io = ata_cdb(AtaBridge::IoData, &sm);
        assert_eq!(io.as_slice(), &[0xE3, 0x00, 0xD0, 0x01, 0x00, 0x4F, 0xC2, 0xA0, 0xB0, 0, 0, 0]);
        let lg = ata_cdb(AtaBridge::Logitec, &id);
        assert_eq!(lg.as_slice(), &[0xE0, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0xA0, 0xEC, 0x4C]);
        let pl = ata_cdb(AtaBridge::Prolific, &sm);
        assert_eq!(pl.as_slice(), &[0xD8, 0x15, 0x00, 0xD0, 0x06, 0x7B, 0x00, 0x00, 0x02, 0x00, 0x01, 0x00, 0x4F, 0xC2, 0xA0, 0xB0]);
        for b in AtaBridge::ALL {
            assert_eq!(ata_cdb(b, &id).data, DataDir::In(512));
        }
    }

    #[test]
    fn legacy_bridges_carry_only_single_sector_reads() {
        assert!(ata_supported(&AtaCommand::identify()));
        assert!(ata_supported(&AtaCommand::smart_read_data()));
        assert!(ata_supported(&AtaCommand::smart_read_thresholds()));
        assert!(ata_supported(&AtaCommand::smart_read_log(6, 1)));
        assert!(!ata_supported(&AtaCommand::smart_read_log(6, 2)));
        assert!(!ata_supported(&AtaCommand::smart_self_test(1)));
        assert!(!ata_supported(&AtaCommand::smart_return_status()));
        assert!(!ata_supported(&AtaCommand::check_power_mode()));
        assert!(!ata_supported(&AtaCommand::read_log_ext(0x04, 0, 1)));
    }

    #[test]
    fn identify_plausibility() {
        let mut b = [0u8; 512];
        assert!(!plausible_identify(&b));
        b[54..62].copy_from_slice(b"TSOHSIHT"); // byte-swapped "THISHOST"-like model text
        assert!(plausible_identify(&b));
        b[510] = 0xA5; // signature without a matching checksum
        assert!(!plausible_identify(&b));
        let sum = b.iter().fold(0u8, |a, &x| a.wrapping_add(x));
        b[511] = 0u8.wrapping_sub(sum);
        assert!(plausible_identify(&b));
        b[60] = 0x07; // control character in the model
        b[511] = 0;
        b[510] = 0;
        assert!(!plausible_identify(&b));
    }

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
