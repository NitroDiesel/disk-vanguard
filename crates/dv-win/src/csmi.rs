//! CSMI transport: ATA commands to SATA drives behind Intel RST / AMD RAID drivers, through `\\.\ScsiN:` and
//! `IOCTL_SCSI_MINIPORT` (buffers in `dv_proto::csmi`). Member disks of a RAID volume are invisible to the
//! per-disk pass-through paths, and CSMI is how monitoring tools reach them.
//!
//! - Only PIO data-in and non-data commands are encoded, so this path cannot write sectors.
//! - Each command is authorized by `send_ata` like every other transport.
//! - This module contains no `unsafe`: the IOCTL goes through the checked `DeviceHandle` wrapper.

use dv_proto::ata::{AtaCommand, AtaStatus};
use dv_proto::csmi::{self, Phy};
use dv_safety::DeviceId;
use dv_transport::{AtaTransport, Error, Result, Target};

use crate::handle::{Access, DeviceHandle};
use crate::wire::os_err;

/// One SATA device attached to a CSMI phy.
#[derive(Debug)]
pub struct CsmiDrive {
    handle: DeviceHandle,
    pub port: u32,
    pub phy: Phy,
    id: DeviceId,
}

impl CsmiDrive {
    pub fn set_device_id(&mut self, id: DeviceId) {
        self.id = id;
    }
    /// `\\.\ScsiN:` port and phy, for display.
    pub fn location(&self) -> String {
        format!(r"\\.\Scsi{}: port {} phy {}", self.port, self.phy.port_id, self.phy.attached_phy_id)
    }
}

impl Target for CsmiDrive {
    fn device_id(&self) -> DeviceId {
        self.id
    }
}

impl AtaTransport for CsmiDrive {
    fn raw_ata(&mut self, cmd: &AtaCommand, out: &mut [u8]) -> Result<(AtaStatus, usize)> {
        let want = match cmd.data {
            dv_proto::DataDir::In(n) => n as usize,
            dv_proto::DataDir::None => 0,
            dv_proto::DataDir::Out(_) => return Err(Error::Unsupported),
        };
        if want > crate::MAX_TRANSFER || out.len() < want {
            return Err(Error::Unsupported);
        }
        let mut buf = vec![0u8; csmi::stp_buffer_len(want)];
        csmi::stp_request(&mut buf, &self.phy, cmd).ok_or(Error::Unsupported)?;
        let in_len = buf.len();
        self.handle.ioctl_in_place(csmi::IOCTL_SCSI_MINIPORT, &mut buf, in_len).map_err(os_err)?;
        match csmi::return_code(&buf) {
            Some(0) => {}
            Some(rc) => return Err(Error::Device { a: 0, b: 0, c: rc as u16 }),
            None => return Err(Error::BadResponse("short CSMI reply")),
        }
        let (status, error) = csmi::stp_status(&buf).ok_or(Error::BadResponse("no status FIS"))?;
        if status & 0x01 != 0 {
            return Err(Error::Device { a: status, b: error, c: 0 });
        }
        out[..want].copy_from_slice(&buf[csmi::STP_DATA_OFF..csmi::STP_DATA_OFF + want]);
        // Only a register FIS answers a command without data; for the others, status and error are enough.
        match csmi::stp_registers(&buf) {
            Some(registers) => Ok((registers, want)),
            None if want == 0 => Err(Error::BadResponse("no status FIS")),
            None => Ok((AtaStatus { status, error, ..Default::default() }, want)),
        }
    }
}

/// Every SATA device on every CSMI-capable SCSI port (`\\.\Scsi0:` … `\\.\Scsi15:`). Ports without a CSMI driver
/// fail the PHY_INFO request and are skipped. Needs Administrator rights; without them this returns nothing.
pub fn enumerate() -> Vec<CsmiDrive> {
    let mut out = Vec::new();
    for port in 0..16u32 {
        let Ok(h) = DeviceHandle::scsi_port(port, Access::ReadWrite) else { continue };
        let mut req = [0u8; csmi::PHY_INFO_BUF_LEN];
        csmi::phy_info_request(&mut req);
        if h.ioctl_in_place(csmi::IOCTL_SCSI_MINIPORT, &mut req, csmi::PHY_INFO_BUF_LEN).is_err() {
            continue;
        }
        let (phys, n) = csmi::parse_phy_info(&req);
        for phy in phys.into_iter().take(n).flatten() {
            let Ok(handle) = h.reopen(Access::ReadWrite) else { continue };
            out.push(CsmiDrive { handle, port, phy, id: DeviceId(0x5EED_C500_0000_0000 | u64::from(port) << 8 | u64::from(phy.attached_phy_id)) });
        }
    }
    out
}
