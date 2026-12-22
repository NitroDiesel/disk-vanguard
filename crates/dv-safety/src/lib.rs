//! Command safety: every ATA, SCSI and NVMe command is classified before a transport may send it.
//!
//! Pass-through needs read/write device handles, so "read-only by default" cannot rely on how a handle was opened.
//! Instead, transports call [`authorize`] for each command. Unknown commands are denied. Commands that change device
//! state or destroy data need a [`Capability`] token, which only the interactive confirmation flow mints, through
//! [`Capability::confirmed`]. Its constructor takes a [`Confirmation`], which proves the user typed the drive's
//! serial number.
//!
//! Guards that live only in a UI are not guards: the classifier sits directly in front of the I/O.
#![no_std]

use dv_proto::ata::{self, AtaCommand};
use dv_proto::nvme::{self, AdminCommand};
use dv_proto::scsi::{self, Cdb};

/// Risk class of a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    /// Reads identity, health, logs or media without changing anything persistent.
    ReadOnly,
    /// Changes device state but not user data: power state, feature settings, starting a self-test.
    StateChanging,
    /// Can change or destroy user data or firmware: writes, erase, sanitize, format, microcode download.
    Destructive,
}

/// Why a command was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denial {
    /// The classifier does not know this command, so it is denied (default-deny).
    Unknown,
    /// The command needs a token of at least `needed`, but none was given or the token was weaker.
    NeedsCapability { needed: Class },
    /// The token is bound to a different device.
    WrongDevice,
}

/// Identifies the device a capability is bound to: a stable hash of model + serial computed by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DeviceId(pub u64);

/// Proof that a human confirmed an operation on a device by typing its serial number.
///
/// Constructed only by [`Confirmation::check`], which compares the typed text with the device serial.
#[derive(Debug)]
pub struct Confirmation {
    device: DeviceId,
    _private: (),
}

impl Confirmation {
    /// Returns a confirmation if `typed` equals `serial` (ASCII case-insensitive, surrounding spaces ignored) and
    /// the serial is non-empty.
    pub fn check(device: DeviceId, serial: &str, typed: &str) -> Option<Self> {
        let s = serial.trim();
        let t = typed.trim();
        (!s.is_empty() && s.eq_ignore_ascii_case(t)).then_some(Self { device, _private: () })
    }
}

/// Unforgeable permission to send commands up to `class` to one device.
///
/// The fields are private and the only constructors require a [`Confirmation`], so code that never ran the
/// confirmation flow cannot hold a capability.
#[derive(Debug)]
pub struct Capability {
    device: DeviceId,
    class: Class,
}

impl Capability {
    /// Mints a capability from a confirmation. `class` must be StateChanging or Destructive.
    pub fn confirmed(confirmation: Confirmation, class: Class) -> Self {
        Self { device: confirmation.device, class }
    }
    pub fn device(&self) -> DeviceId {
        self.device
    }
    pub fn class(&self) -> Class {
        self.class
    }
}

/// Decides whether a command of class `class` may be sent to `device` with `cap`.
pub fn check(class: Option<Class>, device: DeviceId, cap: Option<&Capability>) -> Result<Class, Denial> {
    let class = class.ok_or(Denial::Unknown)?;
    if class == Class::ReadOnly {
        return Ok(class);
    }
    match cap {
        None => Err(Denial::NeedsCapability { needed: class }),
        Some(c) if c.device != device => Err(Denial::WrongDevice),
        Some(c) if c.class < class => Err(Denial::NeedsCapability { needed: class }),
        Some(_) => Ok(class),
    }
}

/// A command any transport may be asked to send.
#[derive(Debug, Clone, Copy)]
pub enum Command<'a> {
    Ata(&'a AtaCommand),
    Scsi(&'a Cdb),
    Nvme(&'a AdminCommand),
}

/// Classifies and authorizes one command. Transports must call this before sending.
pub fn authorize(cmd: Command<'_>, device: DeviceId, cap: Option<&Capability>) -> Result<Class, Denial> {
    let class = match cmd {
        Command::Ata(c) => classify_ata(c),
        Command::Scsi(c) => classify_scsi(c),
        Command::Nvme(c) => classify_nvme(c),
    };
    check(class, device, cap)
}

/// ATA classification. `None` = unknown (denied).
pub fn classify_ata(c: &AtaCommand) -> Option<Class> {
    use ata::op::*;
    use Class::*;
    Some(match c.command {
        IDENTIFY_DEVICE | IDENTIFY_PACKET_DEVICE | CHECK_POWER_MODE | READ_LOG_EXT | READ_LOG_DMA_EXT => ReadOnly,
        READ_SECTORS | READ_SECTORS_EXT | READ_DMA_EXT | READ_VERIFY_SECTORS | READ_VERIFY_SECTORS_EXT => ReadOnly,
        ata::op::SMART => match c.feature as u8 {
            ata::smart::READ_DATA | ata::smart::READ_THRESHOLDS | ata::smart::READ_LOG | ata::smart::RETURN_STATUS => ReadOnly,
            ata::smart::EXECUTE_OFFLINE_IMMEDIATE | ata::smart::ENABLE_OPERATIONS | ata::smart::DISABLE_OPERATIONS | ata::smart::AUTOSAVE => StateChanging,
            ata::smart::WRITE_LOG => Destructive,
            _ => return None,
        },
        STANDBY_IMMEDIATE | IDLE_IMMEDIATE | SLEEP | FLUSH_CACHE | FLUSH_CACHE_EXT | SET_FEATURES => StateChanging,
        WRITE_SECTORS | WRITE_SECTORS_EXT | WRITE_DMA | WRITE_DMA_EXT | WRITE_LOG_EXT | WRITE_UNCORRECTABLE_EXT
        | DATA_SET_MANAGEMENT | SECURITY_ERASE_PREPARE | SECURITY_ERASE_UNIT | SECURITY_SET_PASSWORD | SANITIZE_DEVICE
        | DOWNLOAD_MICROCODE | DOWNLOAD_MICROCODE_DMA | SET_MAX_ADDRESS_EXT => Destructive,
        _ => return None,
    })
}

/// SCSI classification, including SAT pass-through (classified by the wrapped ATA command).
pub fn classify_scsi(c: &Cdb) -> Option<Class> {
    use scsi::op::*;
    use Class::*;
    let b = &c.bytes;
    Some(match c.opcode() {
        TEST_UNIT_READY | REQUEST_SENSE | INQUIRY | MODE_SENSE_6 | MODE_SENSE_10 | READ_CAPACITY_10 | READ_10 | READ_16
        | VERIFY_10 | LOG_SENSE | REPORT_LUNS | READ_BUFFER | SECURITY_PROTOCOL_IN => ReadOnly,
        SERVICE_ACTION_IN_16 if b[1] & 0x1F == 0x10 => ReadOnly, // READ CAPACITY (16)
        START_STOP_UNIT | SEND_DIAGNOSTIC | MODE_SELECT_6 | MODE_SELECT_10 | LOG_SELECT => StateChanging,
        WRITE_10 | WRITE_16 | WRITE_SAME_16 | FORMAT_UNIT | UNMAP | WRITE_BUFFER | SANITIZE | SECURITY_PROTOCOL_OUT => Destructive,
        ATA_PASS_THROUGH_16 => classify_ata(&sat16_inner(c))?,
        ATA_PASS_THROUGH_12 => classify_ata(&sat12_inner(c))?,
        _ => return None,
    })
}

/// NVMe admin classification.
pub fn classify_nvme(c: &AdminCommand) -> Option<Class> {
    use nvme::op::*;
    use Class::*;
    Some(match c.opcode {
        IDENTIFY | GET_LOG_PAGE | GET_FEATURES | SECURITY_RECEIVE => ReadOnly,
        DEVICE_SELF_TEST | SET_FEATURES | ABORT | ASYNC_EVENT_REQUEST => StateChanging,
        FORMAT_NVM | SANITIZE | FIRMWARE_IMAGE_DOWNLOAD | FIRMWARE_COMMIT | NAMESPACE_MANAGEMENT | NAMESPACE_ATTACHMENT
        | SECURITY_SEND => Destructive,
        _ => return None,
    })
}

fn sat16_inner(c: &Cdb) -> AtaCommand {
    let b = &c.bytes;
    AtaCommand {
        command: b[14],
        feature: u16::from_be_bytes([b[3], b[4]]),
        count: u16::from_be_bytes([b[5], b[6]]),
        lba: 0,
        device: b[13],
        ext: b[1] & 1 == 1,
        protocol: ata::Protocol::NonData,
        data: c.data,
    }
}

fn sat12_inner(c: &Cdb) -> AtaCommand {
    let b = &c.bytes;
    AtaCommand { command: b[9], feature: b[3] as u16, count: b[4] as u16, lba: 0, device: b[8], ext: false, protocol: ata::Protocol::NonData, data: c.data }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEV: DeviceId = DeviceId(42);

    fn token(class: Class) -> Capability {
        Capability::confirmed(Confirmation::check(DEV, "S4EVNX0T000000A", " s4evnx0t000000a ").unwrap(), class)
    }

    #[test]
    fn reads_need_no_token() {
        assert_eq!(authorize(Command::Ata(&AtaCommand::identify()), DEV, None), Ok(Class::ReadOnly));
        assert_eq!(authorize(Command::Ata(&AtaCommand::smart_read_data()), DEV, None), Ok(Class::ReadOnly));
        assert_eq!(authorize(Command::Nvme(&AdminCommand::smart_health_log()), DEV, None), Ok(Class::ReadOnly));
        assert_eq!(authorize(Command::Scsi(&Cdb::inquiry(96)), DEV, None), Ok(Class::ReadOnly));
        assert_eq!(authorize(Command::Scsi(&Cdb::sat16(&AtaCommand::identify())), DEV, None), Ok(Class::ReadOnly));
    }

    /// The monitor asks for the power mode of every hard disk. Commands that change it stay refused, bare and in SAT.
    #[test]
    fn asking_for_the_power_mode_is_a_read_and_changing_it_is_not() {
        let ask = AtaCommand::check_power_mode();
        assert_eq!(authorize(Command::Ata(&ask), DEV, None), Ok(Class::ReadOnly));
        assert_eq!(authorize(Command::Scsi(&Cdb::sat16(&ask)), DEV, None), Ok(Class::ReadOnly));
        // STANDBY IMMEDIATE, IDLE IMMEDIATE, STANDBY, IDLE, SLEEP and their neighbours.
        for command in (0xE0..=0xE8).filter(|c| *c != 0xE5) {
            let c = AtaCommand { command, ..ask };
            assert!(authorize(Command::Ata(&c), DEV, None).is_err(), "{command:#04x}");
            assert!(authorize(Command::Scsi(&Cdb::sat16(&c)), DEV, None).is_err(), "{command:#04x} in SAT");
        }
    }

    #[test]
    fn writes_and_erases_are_denied_without_token() {
        let mut w = AtaCommand::identify();
        w.command = ata::op::WRITE_SECTORS_EXT;
        assert_eq!(authorize(Command::Ata(&w), DEV, None), Err(Denial::NeedsCapability { needed: Class::Destructive }));
        // smuggled through SAT
        assert_eq!(authorize(Command::Scsi(&Cdb::sat16(&w)), DEV, None), Err(Denial::NeedsCapability { needed: Class::Destructive }));
        let mut f = AdminCommand::identify_controller();
        f.opcode = nvme::op::FORMAT_NVM;
        assert_eq!(authorize(Command::Nvme(&f), DEV, None), Err(Denial::NeedsCapability { needed: Class::Destructive }));
    }

    #[test]
    fn unknown_is_denied_even_with_token() {
        let mut u = AtaCommand::identify();
        u.command = 0xFF;
        assert_eq!(authorize(Command::Ata(&u), DEV, Some(&token(Class::Destructive))), Err(Denial::Unknown));
    }

    #[test]
    fn token_class_and_device_are_enforced() {
        let st = AtaCommand::smart_self_test(1);
        assert_eq!(authorize(Command::Ata(&st), DEV, Some(&token(Class::StateChanging))), Ok(Class::StateChanging));
        let mut w = AtaCommand::identify();
        w.command = ata::op::WRITE_DMA_EXT;
        assert_eq!(authorize(Command::Ata(&w), DEV, Some(&token(Class::StateChanging))), Err(Denial::NeedsCapability { needed: Class::Destructive }));
        assert_eq!(authorize(Command::Ata(&w), DeviceId(7), Some(&token(Class::Destructive))), Err(Denial::WrongDevice));
    }

    #[test]
    fn confirmation_requires_exact_serial() {
        assert!(Confirmation::check(DEV, "ABC", "abd").is_none());
        assert!(Confirmation::check(DEV, "  ", "  ").is_none());
    }
}
