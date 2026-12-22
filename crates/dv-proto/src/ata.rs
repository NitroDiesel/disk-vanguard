//! ATA/ACS commands (taskfile form) and parsers for IDENTIFY DEVICE, SMART READ DATA / THRESHOLDS and logs.

use crate::DataDir;

/// ATA command opcodes used by this crate (ACS-4 numbering).
pub mod op {
    pub const IDENTIFY_DEVICE: u8 = 0xEC;
    pub const IDENTIFY_PACKET_DEVICE: u8 = 0xA1;
    pub const SMART: u8 = 0xB0;
    pub const READ_LOG_EXT: u8 = 0x2F;
    pub const READ_LOG_DMA_EXT: u8 = 0x47;
    pub const CHECK_POWER_MODE: u8 = 0xE5;
    pub const READ_SECTORS: u8 = 0x20;
    pub const READ_SECTORS_EXT: u8 = 0x24;
    pub const READ_VERIFY_SECTORS: u8 = 0x40;
    pub const READ_VERIFY_SECTORS_EXT: u8 = 0x42;
    pub const READ_DMA_EXT: u8 = 0x25;
    pub const WRITE_SECTORS: u8 = 0x30;
    pub const WRITE_SECTORS_EXT: u8 = 0x34;
    pub const WRITE_DMA: u8 = 0xCA;
    pub const WRITE_DMA_EXT: u8 = 0x35;
    pub const WRITE_LOG_EXT: u8 = 0x3F;
    pub const WRITE_UNCORRECTABLE_EXT: u8 = 0x45;
    pub const DATA_SET_MANAGEMENT: u8 = 0x06;
    pub const SECURITY_ERASE_PREPARE: u8 = 0xF3;
    pub const SECURITY_ERASE_UNIT: u8 = 0xF4;
    pub const SECURITY_SET_PASSWORD: u8 = 0xF1;
    pub const SANITIZE_DEVICE: u8 = 0xB4;
    pub const DOWNLOAD_MICROCODE: u8 = 0x92;
    pub const DOWNLOAD_MICROCODE_DMA: u8 = 0x93;
    pub const SET_FEATURES: u8 = 0xEF;
    pub const STANDBY_IMMEDIATE: u8 = 0xE0;
    pub const IDLE_IMMEDIATE: u8 = 0xE1;
    pub const SLEEP: u8 = 0xE6;
    pub const FLUSH_CACHE: u8 = 0xE7;
    pub const FLUSH_CACHE_EXT: u8 = 0xEA;
    pub const SET_MAX_ADDRESS_EXT: u8 = 0x37;
}

/// SMART sub-commands (FEATURE register of command 0xB0).
pub mod smart {
    pub const READ_DATA: u8 = 0xD0;
    pub const READ_THRESHOLDS: u8 = 0xD1;
    pub const AUTOSAVE: u8 = 0xD2;
    pub const EXECUTE_OFFLINE_IMMEDIATE: u8 = 0xD4;
    pub const READ_LOG: u8 = 0xD5;
    pub const WRITE_LOG: u8 = 0xD6;
    pub const ENABLE_OPERATIONS: u8 = 0xD8;
    pub const DISABLE_OPERATIONS: u8 = 0xD9;
    pub const RETURN_STATUS: u8 = 0xDA;
    /// LBA mid/high signature required by every SMART sub-command.
    pub const LBA_MID: u8 = 0x4F;
    pub const LBA_HIGH: u8 = 0xC2;
}

/// ATA protocol of the data phase, as needed by pass-through layers (SAT `PROTOCOL` field, ATA_PASS_THROUGH flags).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    NonData,
    PioIn,
    PioOut,
    DmaIn,
    DmaOut,
}

/// A complete ATA taskfile. `lba` uses 48 bits when `ext` is set, otherwise 28 bits with the top nibble in `device`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtaCommand {
    pub command: u8,
    pub feature: u16,
    pub count: u16,
    pub lba: u64,
    pub device: u8,
    pub ext: bool,
    pub protocol: Protocol,
    pub data: DataDir,
}

impl AtaCommand {
    /// IDENTIFY DEVICE (512 bytes in).
    pub const fn identify() -> Self {
        Self { command: op::IDENTIFY_DEVICE, feature: 0, count: 1, lba: 0, device: 0xA0, ext: false, protocol: Protocol::PioIn, data: DataDir::In(512) }
    }
    /// SMART READ DATA (512 bytes in).
    pub const fn smart_read_data() -> Self {
        Self::smart(smart::READ_DATA, 1, 0, Protocol::PioIn, DataDir::In(512))
    }
    /// SMART READ THRESHOLDS (512 bytes in, obsolete in ACS but widely supported).
    pub const fn smart_read_thresholds() -> Self {
        Self::smart(smart::READ_THRESHOLDS, 1, 0, Protocol::PioIn, DataDir::In(512))
    }
    /// SMART RETURN STATUS (non-data; result in LBA mid/high: 0x4F/0xC2 = OK, 0xF4/0x2C = threshold exceeded).
    pub const fn smart_return_status() -> Self {
        Self::smart(smart::RETURN_STATUS, 0, 0, Protocol::NonData, DataDir::None)
    }
    /// SMART READ LOG of `count` sectors from log `address`.
    pub const fn smart_read_log(address: u8, count: u8) -> Self {
        Self::smart(smart::READ_LOG, count as u16, address as u64, Protocol::PioIn, DataDir::In(count as u32 * 512))
    }
    /// SMART EXECUTE OFF-LINE IMMEDIATE (self-test). `subcommand`: 1 short, 2 extended, 3 conveyance, 0x7F abort.
    pub const fn smart_self_test(subcommand: u8) -> Self {
        Self::smart(smart::EXECUTE_OFFLINE_IMMEDIATE, 0, subcommand as u64, Protocol::NonData, DataDir::None)
    }
    /// READ LOG EXT (48-bit) of `count` sectors from log `address`, page `page`.
    pub const fn read_log_ext(address: u8, page: u16, count: u16) -> Self {
        Self {
            command: op::READ_LOG_EXT,
            feature: 0,
            count,
            lba: (address as u64) | ((page as u64) << 8),
            device: 0xA0,
            ext: true,
            protocol: Protocol::PioIn,
            data: DataDir::In(count as u32 * 512),
        }
    }
    /// CHECK POWER MODE (non-data). It does not spin the disk up. The answer is in [`AtaStatus::power_mode`].
    pub const fn check_power_mode() -> Self {
        Self { command: op::CHECK_POWER_MODE, feature: 0, count: 0, lba: 0, device: 0xA0, ext: false, protocol: Protocol::NonData, data: DataDir::None }
    }
    const fn smart(sub: u8, count: u16, lba_low: u64, protocol: Protocol, data: DataDir) -> Self {
        Self {
            command: op::SMART,
            feature: sub as u16,
            count,
            lba: lba_low | ((smart::LBA_MID as u64) << 8) | ((smart::LBA_HIGH as u64) << 16),
            device: 0xA0,
            ext: false,
            protocol,
            data,
        }
    }
}

/// What a drive answered to CHECK POWER MODE (ACS-4, table "COUNT field values").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerMode {
    /// Spun down: standby (00h), EPC standby_y (01h), or active with the platters stopped behind a flash cache (40h).
    SpunDown,
    /// Spinning: idle (80h to 83h), or spinning up behind a flash cache (41h).
    Idle,
    /// Active or idle (FFh); the drive does not say which.
    Active,
    /// A value the standard reserves.
    Reserved(u8),
}

/// Register values returned by the device after a command (needed for SMART RETURN STATUS, CHECK POWER MODE).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AtaStatus {
    pub status: u8,
    pub error: u8,
    pub count: u16,
    pub lba: u64,
    pub device: u8,
}

impl AtaStatus {
    /// Interprets the result of CHECK POWER MODE. `None` when these are not registers a ready drive returned: a bridge
    /// that drops them leaves zeros, which would otherwise read as "standby".
    pub fn power_mode(&self) -> Option<PowerMode> {
        const DRDY: u8 = 0x40;
        if self.status & DRDY == 0 {
            return None;
        }
        Some(match self.count as u8 {
            0x00 | 0x01 | 0x40 => PowerMode::SpunDown,
            0x41 | 0x80..=0x83 => PowerMode::Idle,
            0xFF => PowerMode::Active,
            v => PowerMode::Reserved(v),
        })
    }

    /// Interprets the result of SMART RETURN STATUS. `None` if the registers hold neither signature.
    pub fn smart_threshold_exceeded(&self) -> Option<bool> {
        let mid = ((self.lba >> 8) & 0xFF) as u8;
        let high = ((self.lba >> 16) & 0xFF) as u8;
        match (mid, high) {
            (0x4F, 0xC2) => Some(false),
            (0xF4, 0x2C) => Some(true),
            _ => None,
        }
    }
}

pub mod identify;
pub mod smart_data;
pub mod log;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_mode_values() {
        let answer = |count| AtaStatus { status: 0x50, count, ..Default::default() }.power_mode();
        for (count, mode) in [
            (0x00, PowerMode::SpunDown),
            (0x01, PowerMode::SpunDown),
            (0x40, PowerMode::SpunDown),
            (0x41, PowerMode::Idle),
            (0x80, PowerMode::Idle),
            (0x81, PowerMode::Idle),
            (0x82, PowerMode::Idle),
            (0x83, PowerMode::Idle),
            (0xFF, PowerMode::Active),
            (0x7E, PowerMode::Reserved(0x7E)),
        ] {
            assert_eq!(answer(count), Some(mode), "{count:#04x}");
        }
        // The upper byte belongs to 48-bit commands and may hold what was there before.
        assert_eq!(answer(0x01FF), Some(PowerMode::Active));
        assert_eq!(AtaStatus::default().power_mode(), None, "a bridge that returns no registers is not a sleeping disk");
        assert_eq!(AtaStatus { status: 0x80, ..Default::default() }.power_mode(), None, "busy");
    }
}
