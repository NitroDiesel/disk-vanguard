//! Transport traits: how a command reaches a device. Implementations live in the platform crates (`dv-win`,
//! `dv-linux`, later `dv-uefi`). The traits are `no_std` and use a crate-local [`Error`] (no `std::io`).
//!
//! Contract for every implementation:
//! 1. Call [`dv_safety::authorize`] with the command, the device id and the caller's capability before any I/O,
//!    and return [`Error::Denied`] if it refuses. The provided `send_*` helpers do this; implement the `raw_*`
//!    methods.
//! 2. Treat everything the driver or device returns as untrusted: report the real transferred length and never
//!    hand back more bytes than were written.
#![no_std]

use dv_proto::ata::{AtaCommand, AtaStatus};
use dv_proto::nvme::{AdminCommand, Completion};
use dv_proto::scsi::Cdb;
use dv_safety::{authorize, Capability, Command, Denial, DeviceId};

pub mod fixture;

/// Transport failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The safety layer refused the command.
    Denied(Denial),
    /// The OS rejected the request (Windows error code / errno).
    Os(i32),
    /// This path cannot carry this kind of command (e.g. NVMe admin over a SATA port).
    Unsupported,
    /// The device completed with an error. For SCSI: sense key/ASC/ASCQ; for ATA: status/error registers;
    /// for NVMe: status field.
    Device { a: u8, b: u8, c: u16 },
    /// The command did not finish in time.
    Timeout,
    /// The response was malformed or shorter than the protocol requires.
    BadResponse(&'static str),
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Denied(d) => write!(f, "refused by the safety layer ({d:?})"),
            Error::Os(code) => write!(f, "the system refused the request (error {code})"),
            Error::Unsupported => f.write_str("not supported on this connection"),
            // The meaning of the codes depends on the protocol, so they are shown as numbers.
            Error::Device { a, b, c } => write!(f, "the device rejected the command (codes {a:#04X} {b:#04X} {c:#06X})"),
            Error::Timeout => f.write_str("the command timed out"),
            Error::BadResponse(what) => write!(f, "malformed response ({what})"),
        }
    }
}

impl From<Denial> for Error {
    fn from(d: Denial) -> Self {
        Error::Denied(d)
    }
}

pub type Result<T> = core::result::Result<T, Error>;

/// Something identifying the target of a transport, used for authorization.
pub trait Target {
    fn device_id(&self) -> DeviceId;
}

/// Sends ATA commands (native pass-through, SMART IOCTL, or SAT via a SCSI transport).
pub trait AtaTransport: Target {
    /// Performs the command without authorization. Only `send_ata` may call this.
    fn raw_ata(&mut self, cmd: &AtaCommand, buf: &mut [u8]) -> Result<(AtaStatus, usize)>;

    /// Authorizes then sends. `buf` must be at least the command's data length. Returns registers and bytes moved.
    fn send_ata(&mut self, cmd: &AtaCommand, buf: &mut [u8], cap: Option<&Capability>) -> Result<(AtaStatus, usize)> {
        authorize(Command::Ata(cmd), self.device_id(), cap)?;
        let (status, n) = self.raw_ata(cmd, buf)?;
        // A SAT bridge can return a valid status descriptor for a rejected command.
        if status.status & 0x21 != 0 {
            return Err(Error::Device { a: status.status, b: status.error, c: 0 });
        }
        if let dv_proto::DataDir::In(len) = cmd.data
            && (n != len as usize || n > buf.len()) {
            return Err(Error::BadResponse("incomplete ATA data"));
        }
        if (*cmd == AtaCommand::smart_read_data() || *cmd == AtaCommand::smart_read_thresholds())
            && (buf[..n].iter().all(|&b| b == 0) || buf[..n].iter().copied().fold(0u8, u8::wrapping_add) != 0) {
            return Err(Error::BadResponse("invalid SMART sector or checksum"));
        }
        Ok((status, n))
    }
}

/// Sends SCSI CDBs.
pub trait ScsiTransport: Target {
    fn raw_scsi(&mut self, cdb: &Cdb, buf: &mut [u8], sense: &mut [u8; 32]) -> Result<usize>;

    fn send_scsi(&mut self, cdb: &Cdb, buf: &mut [u8], sense: &mut [u8; 32], cap: Option<&Capability>) -> Result<usize> {
        authorize(Command::Scsi(cdb), self.device_id(), cap)?;
        self.raw_scsi(cdb, buf, sense)
    }
}

/// Sends NVMe admin commands.
pub trait NvmeTransport: Target {
    fn raw_nvme(&mut self, cmd: &AdminCommand, buf: &mut [u8]) -> Result<(Completion, usize)>;

    fn send_nvme(&mut self, cmd: &AdminCommand, buf: &mut [u8], cap: Option<&Capability>) -> Result<(Completion, usize)> {
        authorize(Command::Nvme(cmd), self.device_id(), cap)?;
        let (completion, n) = self.raw_nvme(cmd, buf)?;
        if completion.status != 0 {
            return Err(Error::Device { a: 0, b: 0, c: completion.status });
        }
        if let dv_proto::DataDir::In(len) = cmd.data {
            if n != len as usize || n > buf.len() {
                return Err(Error::BadResponse("incomplete NVMe data"));
            }
            if *cmd == AdminCommand::smart_health_log() && buf[..n].iter().all(|&b| b == 0) {
                return Err(Error::BadResponse("empty NVMe health log"));
            }
        }
        Ok((completion, n))
    }
}

/// Any ATA command carried over SCSI using SAT ATA PASS-THROUGH (16), as used for USB bridges and SAS HBAs.
#[derive(Debug)]
pub struct SatOverScsi<T>(pub T);

impl<T: Target> Target for SatOverScsi<T> {
    fn device_id(&self) -> DeviceId {
        self.0.device_id()
    }
}

impl<T: ScsiTransport> AtaTransport for SatOverScsi<T> {
    fn raw_ata(&mut self, cmd: &AtaCommand, buf: &mut [u8]) -> Result<(AtaStatus, usize)> {
        let cdb = Cdb::sat16(cmd);
        let mut sense = [0u8; 32];
        // The ATA command was authorized by send_ata; the wrapping CDB classifies identically, so re-checking via
        // send_scsi with the same (absent) capability would be redundant. Call raw directly.
        let n = self.0.raw_scsi(&cdb, buf, &mut sense)?;
        Ok((dv_proto::scsi::sense::ata_status_from_descriptor(&sense).unwrap_or_default(), n))
    }
}

/// IDENTIFY and SMART reads through a legacy USB-to-ATA bridge (JMicron JM203xx, Cypress, Sunplus, I-O DATA, Logitec,
/// Prolific), carried in the bridge's vendor SCSI CDB. As with [`NvmeOverUsb`], the ATA command is authorized by
/// `send_ata`; the vendor CDB is only built here, and only for the single-sector reads in
/// [`dv_proto::usb::ata_supported`].
#[derive(Debug)]
pub struct AtaOverUsb<T> {
    pub inner: T,
    pub bridge: dv_proto::usb::AtaBridge,
}

impl<T: Target> Target for AtaOverUsb<T> {
    fn device_id(&self) -> DeviceId {
        self.inner.device_id()
    }
}

impl<T: ScsiTransport> AtaTransport for AtaOverUsb<T> {
    fn raw_ata(&mut self, cmd: &AtaCommand, buf: &mut [u8]) -> Result<(AtaStatus, usize)> {
        use dv_proto::usb;
        if !usb::ata_supported(cmd) || buf.len() < 512 {
            return Err(Error::Unsupported);
        }
        let mut sense = [0u8; 32];
        let n = self.inner.raw_scsi(&usb::ata_cdb(self.bridge, cmd), &mut buf[..512], &mut sense)?;
        if n < 512 || (cmd.command == dv_proto::ata::op::IDENTIFY_DEVICE && !usb::plausible_identify(buf)) {
            return Err(Error::BadResponse("bridge did not return ATA data"));
        }
        Ok((AtaStatus::default(), n))
    }
}

/// NVMe Identify and SMART / Health reads through a USB-to-NVMe bridge (JMicron, ASMedia, Realtek), carried in the
/// bridge's vendor SCSI CDBs. The NVMe command is authorized by `send_nvme` first; the vendor CDBs themselves are
/// unknown to the SCSI classifier, so they are only ever built here, from an already authorized read.
#[derive(Debug)]
pub struct NvmeOverUsb<T> {
    pub inner: T,
    pub bridge: dv_proto::usb::NvmeBridge,
}

impl<T: Target> Target for NvmeOverUsb<T> {
    fn device_id(&self) -> DeviceId {
        self.inner.device_id()
    }
}

impl<T: ScsiTransport> NvmeTransport for NvmeOverUsb<T> {
    fn raw_nvme(&mut self, cmd: &AdminCommand, buf: &mut [u8]) -> Result<(Completion, usize)> {
        use dv_proto::usb::{self, NvmeBridge};
        if !usb::supported(cmd) {
            return Err(Error::Unsupported);
        }
        let mut sense = [0u8; 32];
        let n = match self.bridge {
            NvmeBridge::ASMedia => self.inner.raw_scsi(&usb::asmedia(cmd), buf, &mut sense)?,
            NvmeBridge::Realtek => self.inner.raw_scsi(&usb::realtek(cmd), buf, &mut sense)?,
            NvmeBridge::JMicron => {
                let (cdb, mut block) = usb::jmicron_command(cmd);
                self.inner.raw_scsi(&cdb, &mut block, &mut sense)?;
                self.inner.raw_scsi(&usb::jmicron_read(cmd), buf, &mut sense)?
            }
        };
        Ok((Completion::default(), n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_proto::usb::AtaBridge;
    use fixture::{Fixture, Reply};

    fn identify_bytes() -> [u8; 512] {
        let mut b = [0u8; 512];
        b[54..70].copy_from_slice(b"AMPLE SKIDSIRVE "); // byte-swapped model text
        b
    }

    #[test]
    fn rejects_corrupt_smart_sectors_before_health_scoring() {
        let mut data = [0u8; 512];
        data[0] = 1;
        let cmd = AtaCommand::smart_read_data();
        let replies = [Reply::Ata { command: cmd.command, feature: cmd.feature, data: &data, status: AtaStatus::default() }];
        let mut t = Fixture::new(DeviceId(7), &replies);
        assert!(matches!(t.send_ata(&cmd, &mut [0; 512], None), Err(Error::BadResponse(_))));
    }

    #[test]
    fn device_failures_override_successful_transport() {
        let id = identify_bytes();
        for status in [0x51, 0x70] {
            let reply = [Reply::Ata { command: 0xec, feature: 0, data: &id, status: AtaStatus { status, ..Default::default() } }];
            let mut t = Fixture::new(DeviceId(1), &reply);
            assert!(matches!(t.send_ata(&AtaCommand::identify(), &mut [0; 512], None), Err(Error::Device { .. })));
        }
        struct Failed;
        impl Target for Failed {
            fn device_id(&self) -> DeviceId { DeviceId(1) }
        }
        impl NvmeTransport for Failed {
            fn raw_nvme(&mut self, _: &AdminCommand, b: &mut [u8]) -> Result<(Completion, usize)> {
                Ok((Completion { status: 1, dw0: 0 }, b.len()))
            }
        }
        assert!(matches!(Failed.send_nvme(&AdminCommand::identify_controller(), &mut [0; 4096], None), Err(Error::Device { .. })));
    }

    #[test]
    fn legacy_bridge_identify_and_refusals() {
        let id = identify_bytes();
        let zeros = [0u8; 512];
        let replies = [Reply::Scsi { opcode: 0xDF, page: None, data: &id }, Reply::Scsi { opcode: 0xF8, page: None, data: &zeros }];
        let dev = DeviceId(7);
        let mut buf = [0u8; 512];

        // JMicron answers IDENTIFY through its vendor CDB.
        let mut t = AtaOverUsb { inner: Fixture::new(dev, &replies), bridge: AtaBridge::JMicron };
        assert_eq!(t.send_ata(&AtaCommand::identify(), &mut buf, None).map(|(_, n)| n), Ok(512));
        assert_eq!(&buf[54..60], b"AMPLE ");

        // A bridge that does not know the CDB fails; one that returns zeros is rejected as noise.
        let mut t = AtaOverUsb { inner: Fixture::new(dev, &replies), bridge: AtaBridge::Cypress };
        assert_eq!(t.send_ata(&AtaCommand::identify(), &mut buf, None), Err(Error::Unsupported));
        let mut t = AtaOverUsb { inner: Fixture::new(dev, &replies), bridge: AtaBridge::Sunplus };
        assert!(matches!(t.send_ata(&AtaCommand::identify(), &mut buf, None), Err(Error::BadResponse(_))));

        // State-changing commands never reach the bridge: the safety gate refuses them, and the bridge layer
        // refuses everything except single-sector reads even if called directly.
        let mut t = AtaOverUsb { inner: Fixture::new(dev, &replies), bridge: AtaBridge::JMicron };
        assert!(matches!(t.send_ata(&AtaCommand::smart_self_test(1), &mut buf, None), Err(Error::Denied(_))));
        assert_eq!(t.raw_ata(&AtaCommand::smart_self_test(1), &mut buf), Err(Error::Unsupported));
        assert_eq!(t.inner.sent, 0);
    }
}
