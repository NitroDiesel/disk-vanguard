//! NVMe admin commands and parsers for Identify Controller/Namespace, SMART / Health Information log, Error log
//! and Device Self-test log.

use crate::DataDir;

/// Admin opcodes (NVMe Base Specification 2.0).
pub mod op {
    pub const DELETE_IO_SQ: u8 = 0x00;
    pub const CREATE_IO_SQ: u8 = 0x01;
    pub const GET_LOG_PAGE: u8 = 0x02;
    pub const DELETE_IO_CQ: u8 = 0x04;
    pub const CREATE_IO_CQ: u8 = 0x05;
    pub const IDENTIFY: u8 = 0x06;
    pub const ABORT: u8 = 0x08;
    pub const SET_FEATURES: u8 = 0x09;
    pub const GET_FEATURES: u8 = 0x0A;
    pub const ASYNC_EVENT_REQUEST: u8 = 0x0C;
    pub const NAMESPACE_MANAGEMENT: u8 = 0x0D;
    pub const FIRMWARE_COMMIT: u8 = 0x10;
    pub const FIRMWARE_IMAGE_DOWNLOAD: u8 = 0x11;
    pub const DEVICE_SELF_TEST: u8 = 0x14;
    pub const NAMESPACE_ATTACHMENT: u8 = 0x15;
    pub const FORMAT_NVM: u8 = 0x80;
    pub const SECURITY_SEND: u8 = 0x81;
    pub const SECURITY_RECEIVE: u8 = 0x82;
    pub const SANITIZE: u8 = 0x84;
}

/// Log page identifiers.
pub mod log_id {
    pub const ERROR_INFORMATION: u8 = 0x01;
    pub const SMART_HEALTH: u8 = 0x02;
    pub const FIRMWARE_SLOT: u8 = 0x03;
    pub const COMMANDS_SUPPORTED: u8 = 0x05;
    pub const DEVICE_SELF_TEST: u8 = 0x06;
    pub const SELF_TEST_LOG_LEN: u32 = 564;
    pub const TELEMETRY_HOST: u8 = 0x07;
}

/// An NVMe admin command as a transport-neutral value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminCommand {
    pub opcode: u8,
    pub nsid: u32,
    pub cdw10: u32,
    pub cdw11: u32,
    pub cdw12: u32,
    pub cdw13: u32,
    pub cdw14: u32,
    pub cdw15: u32,
    pub data: DataDir,
}

impl AdminCommand {
    const fn new(opcode: u8, nsid: u32, cdw10: u32, data: DataDir) -> Self {
        Self { opcode, nsid, cdw10, cdw11: 0, cdw12: 0, cdw13: 0, cdw14: 0, cdw15: 0, data }
    }
    /// Identify Controller (CNS 01h), 4096 bytes.
    pub const fn identify_controller() -> Self {
        Self::new(op::IDENTIFY, 0, 0x01, DataDir::In(4096))
    }
    /// Identify Namespace (CNS 00h), 4096 bytes.
    pub const fn identify_namespace(nsid: u32) -> Self {
        Self::new(op::IDENTIFY, nsid, 0x00, DataDir::In(4096))
    }
    /// Get Log Page of `len` bytes (multiple of 4) for `nsid` (0xFFFFFFFF = controller-wide).
    pub const fn get_log_page(log: u8, nsid: u32, len: u32) -> Self {
        let numd = (len / 4).saturating_sub(1);
        let mut c = Self::new(op::GET_LOG_PAGE, nsid, (log as u32) | ((numd & 0xFFFF) << 16), DataDir::In(len));
        c.cdw11 = numd >> 16;
        c
    }
    /// SMART / Health Information log (512 bytes), controller-wide.
    pub const fn smart_health_log() -> Self {
        Self::get_log_page(log_id::SMART_HEALTH, 0xFFFF_FFFF, 512)
    }
    /// Device Self-test (STC: 1 short, 2 extended, 0xF abort) for `nsid`.
    pub const fn device_self_test(nsid: u32, stc: u8) -> Self {
        Self::new(op::DEVICE_SELF_TEST, nsid, stc as u32 & 0xF, DataDir::None)
    }
}

/// Completion queue entry fields a transport can report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Completion {
    /// Command specific DW0.
    pub dw0: u32,
    /// Status field (SCT << 8 | SC), 0 = success.
    pub status: u16,
}

pub mod identify;
pub mod health;
pub mod selftest;
