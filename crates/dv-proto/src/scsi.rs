//! SCSI CDBs (SPC/SBC), SAT ATA PASS-THROUGH (12/16) encapsulation, sense data, INQUIRY and log pages.

use crate::ata::{AtaCommand, Protocol};
use crate::DataDir;

/// SCSI operation codes used here.
pub mod op {
    pub const TEST_UNIT_READY: u8 = 0x00;
    pub const REQUEST_SENSE: u8 = 0x03;
    pub const FORMAT_UNIT: u8 = 0x04;
    pub const INQUIRY: u8 = 0x12;
    pub const MODE_SELECT_6: u8 = 0x15;
    pub const MODE_SENSE_6: u8 = 0x1A;
    pub const START_STOP_UNIT: u8 = 0x1B;
    pub const SEND_DIAGNOSTIC: u8 = 0x1D;
    pub const READ_CAPACITY_10: u8 = 0x25;
    pub const READ_10: u8 = 0x28;
    pub const WRITE_10: u8 = 0x2A;
    pub const VERIFY_10: u8 = 0x2F;
    pub const WRITE_BUFFER: u8 = 0x3B;
    pub const READ_BUFFER: u8 = 0x3C;
    pub const UNMAP: u8 = 0x42;
    pub const LOG_SELECT: u8 = 0x4C;
    pub const LOG_SENSE: u8 = 0x4D;
    pub const MODE_SELECT_10: u8 = 0x55;
    pub const MODE_SENSE_10: u8 = 0x5A;
    pub const ATA_PASS_THROUGH_16: u8 = 0x85;
    pub const READ_16: u8 = 0x88;
    pub const WRITE_16: u8 = 0x8A;
    pub const WRITE_SAME_16: u8 = 0x93;
    pub const SERVICE_ACTION_IN_16: u8 = 0x9E;
    pub const REPORT_LUNS: u8 = 0xA0;
    pub const ATA_PASS_THROUGH_12: u8 = 0xA1;
    pub const SANITIZE: u8 = 0x48;
    pub const SECURITY_PROTOCOL_IN: u8 = 0xA2;
    pub const SECURITY_PROTOCOL_OUT: u8 = 0xB5;
}

/// A CDB of up to 16 bytes plus its data phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cdb {
    pub bytes: [u8; 16],
    pub len: u8,
    pub data: DataDir,
}

impl Cdb {
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len as usize]
    }
    pub fn opcode(&self) -> u8 {
        self.bytes[0]
    }
    fn new(len: u8, data: DataDir) -> Self {
        Self { bytes: [0; 16], len, data }
    }
    /// Standard INQUIRY, `alloc` bytes.
    pub fn inquiry(alloc: u8) -> Self {
        let mut c = Self::new(6, DataDir::In(alloc as u32));
        c.bytes[0] = op::INQUIRY;
        c.bytes[4] = alloc;
        c
    }
    /// INQUIRY of a VPD page.
    pub fn inquiry_vpd(page: u8, alloc: u16) -> Self {
        let mut c = Self::new(6, DataDir::In(alloc as u32));
        c.bytes[0] = op::INQUIRY;
        c.bytes[1] = 1;
        c.bytes[2] = page;
        c.bytes[3..5].copy_from_slice(&alloc.to_be_bytes());
        c
    }
    /// LOG SENSE of `page`/`subpage`, current cumulative values.
    pub fn log_sense(page: u8, subpage: u8, alloc: u16) -> Self {
        let mut c = Self::new(10, DataDir::In(alloc as u32));
        c.bytes[0] = op::LOG_SENSE;
        c.bytes[2] = 0x40 | (page & 0x3F);
        c.bytes[3] = subpage;
        c.bytes[7..9].copy_from_slice(&alloc.to_be_bytes());
        c
    }
    /// SEND DIAGNOSTIC with a self-test code (SPC-5 §6.42): 1 background short, 2 background extended, 4 abort.
    /// NVMe drivers that implement SCSI translation map this to the NVMe Device Self-test command.
    pub fn send_diagnostic_self_test(code: u8) -> Self {
        let mut c = Self::new(6, DataDir::None);
        c.bytes[0] = op::SEND_DIAGNOSTIC;
        c.bytes[1] = (code & 0x7) << 5;
        c
    }
    /// READ CAPACITY (10), 8 bytes.
    pub fn read_capacity_10() -> Self {
        let mut c = Self::new(10, DataDir::In(8));
        c.bytes[0] = op::READ_CAPACITY_10;
        c
    }
    /// SAT ATA PASS-THROUGH (16) wrapping `cmd` (SAT-4 §12.2.2). `CK_COND` is set so register results come back.
    pub fn sat16(cmd: &AtaCommand) -> Self {
        let mut c = Self::new(16, cmd.data);
        c.bytes[0] = op::ATA_PASS_THROUGH_16;
        c.bytes[1] = (sat_protocol(cmd.protocol) << 1) | (cmd.ext as u8);
        c.bytes[2] = sat_flags(cmd);
        c.bytes[3] = (cmd.feature >> 8) as u8;
        c.bytes[4] = cmd.feature as u8;
        c.bytes[5] = (cmd.count >> 8) as u8;
        c.bytes[6] = cmd.count as u8;
        c.bytes[7] = (cmd.lba >> 24) as u8;
        c.bytes[8] = cmd.lba as u8;
        c.bytes[9] = (cmd.lba >> 32) as u8;
        c.bytes[10] = (cmd.lba >> 8) as u8;
        c.bytes[11] = (cmd.lba >> 40) as u8;
        c.bytes[12] = (cmd.lba >> 16) as u8;
        c.bytes[13] = if cmd.ext { cmd.device } else { cmd.device | ((cmd.lba >> 24) as u8 & 0x0F) };
        c.bytes[14] = cmd.command;
        c
    }
    /// SAT ATA PASS-THROUGH (12) wrapping a 28-bit `cmd`. Fails for 48-bit commands.
    pub fn sat12(cmd: &AtaCommand) -> Option<Self> {
        if cmd.ext {
            return None;
        }
        let mut c = Self::new(12, cmd.data);
        c.bytes[0] = op::ATA_PASS_THROUGH_12;
        c.bytes[1] = sat_protocol(cmd.protocol) << 1;
        c.bytes[2] = sat_flags(cmd);
        c.bytes[3] = cmd.feature as u8;
        c.bytes[4] = cmd.count as u8;
        c.bytes[5] = cmd.lba as u8;
        c.bytes[6] = (cmd.lba >> 8) as u8;
        c.bytes[7] = (cmd.lba >> 16) as u8;
        c.bytes[8] = cmd.device | ((cmd.lba >> 24) as u8 & 0x0F);
        c.bytes[9] = cmd.command;
        Some(c)
    }
}

fn sat_protocol(p: Protocol) -> u8 {
    match p {
        Protocol::NonData => 3,
        Protocol::PioIn => 4,
        Protocol::PioOut => 5,
        Protocol::DmaIn | Protocol::DmaOut => 6,
    }
}

/// SAT byte 2: CK_COND, T_DIR, BYT_BLOK=1, T_LENGTH=2 (length in the COUNT field, in blocks).
///
/// CK_COND (return the ATA registers as sense data) is set only for non-data commands, which need the result
/// registers (SMART RETURN STATUS, CHECK POWER MODE). Data commands leave it clear, as smartctl does. With CK_COND
/// set on a data-in command, Linux libata answers with synthesized CHECK CONDITION sense (seen as ABORTED COMMAND on
/// kernel 6.18 under AHCI), and several USB bridges mishandle the combination too.
fn sat_flags(cmd: &AtaCommand) -> u8 {
    let no_data = matches!(cmd.data, DataDir::None);
    let ck_cond = if no_data { 0x20 } else { 0 };
    let t_dir = matches!(cmd.data, DataDir::In(_)) as u8;
    let t_length = if no_data { 0 } else { 2 };
    ck_cond | (t_dir << 3) | (1 << 2) | t_length
}

#[cfg(test)]
mod sat_flag_tests {
    use super::*;

    #[test]
    fn ck_cond_only_for_non_data_commands() {
        // IDENTIFY: PIO data-in, no CK_COND, T_DIR=1, BYT_BLOK=1, T_LENGTH=2.
        assert_eq!(Cdb::sat16(&AtaCommand::identify()).bytes[2], 0x0E);
        // SMART RETURN STATUS: non-data, CK_COND=1 so the LBA mid/high result registers come back.
        assert_eq!(Cdb::sat16(&AtaCommand::smart_return_status()).bytes[2], 0x24);
    }
}

pub mod inquiry;
pub mod sense;
pub mod logpage;
