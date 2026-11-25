//! A fixture transport that answers from canned byte buffers, so every parser and probe can be tested without
//! hardware. Captures from real devices become fixtures.

use crate::{AtaTransport, Error, NvmeTransport, Result, ScsiTransport, Target};
use dv_proto::ata::{AtaCommand, AtaStatus};
use dv_proto::nvme::{AdminCommand, Completion};
use dv_proto::scsi::Cdb;
use dv_safety::DeviceId;

/// One canned response: a matcher on the command and the bytes to return.
#[derive(Debug, Clone, Copy)]
pub enum Reply<'a> {
    /// ATA command with this opcode and feature returns `data` and `status`.
    Ata { command: u8, feature: u16, data: &'a [u8], status: AtaStatus },
    /// SCSI CDB with this opcode returns `data`.
    Scsi { opcode: u8, page: Option<u8>, data: &'a [u8] },
    /// NVMe admin command with this opcode and CDW10 low byte (CNS or log id) returns `data`.
    Nvme { opcode: u8, cdw10_low: u8, data: &'a [u8] },
}

/// Fixture device. Unknown commands fail with [`Error::Unsupported`]. Records how many commands were sent.
#[derive(Debug)]
pub struct Fixture<'a> {
    pub id: DeviceId,
    pub replies: &'a [Reply<'a>],
    pub sent: usize,
}

impl<'a> Fixture<'a> {
    pub fn new(id: DeviceId, replies: &'a [Reply<'a>]) -> Self {
        Self { id, replies, sent: 0 }
    }
}

fn copy(dst: &mut [u8], src: &[u8]) -> usize {
    let n = dst.len().min(src.len());
    dst[..n].copy_from_slice(&src[..n]);
    n
}

impl Target for Fixture<'_> {
    fn device_id(&self) -> DeviceId {
        self.id
    }
}

impl AtaTransport for Fixture<'_> {
    fn raw_ata(&mut self, cmd: &AtaCommand, buf: &mut [u8]) -> Result<(AtaStatus, usize)> {
        self.sent += 1;
        for r in self.replies {
            if let Reply::Ata { command, feature, data, status } = *r
                && command == cmd.command && (feature == cmd.feature || command != dv_proto::ata::op::SMART) {
                    return Ok((status, copy(buf, data)));
                }
        }
        Err(Error::Unsupported)
    }
}

impl ScsiTransport for Fixture<'_> {
    fn raw_scsi(&mut self, cdb: &Cdb, buf: &mut [u8], _sense: &mut [u8; 32]) -> Result<usize> {
        self.sent += 1;
        for r in self.replies {
            if let Reply::Scsi { opcode, page, data } = *r {
                let p = match cdb.opcode() {
                    dv_proto::scsi::op::LOG_SENSE => Some(cdb.bytes[2] & 0x3F),
                    dv_proto::scsi::op::INQUIRY if cdb.bytes[1] & 1 == 1 => Some(cdb.bytes[2]),
                    _ => None,
                };
                if opcode == cdb.opcode() && page == p {
                    return Ok(copy(buf, data));
                }
            }
        }
        Err(Error::Unsupported)
    }
}

impl NvmeTransport for Fixture<'_> {
    fn raw_nvme(&mut self, cmd: &AdminCommand, buf: &mut [u8]) -> Result<(Completion, usize)> {
        self.sent += 1;
        for r in self.replies {
            if let Reply::Nvme { opcode, cdw10_low, data } = *r
                && opcode == cmd.opcode && cdw10_low == cmd.cdw10 as u8 {
                    return Ok((Completion::default(), copy(buf, data)));
                }
        }
        Err(Error::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_safety::Denial;

    #[test]
    fn denied_commands_never_reach_the_device() {
        let mut f = Fixture::new(DeviceId(1), &[]);
        let mut w = AtaCommand::identify();
        w.command = dv_proto::ata::op::WRITE_SECTORS;
        let mut buf = [0u8; 512];
        let r = f.send_ata(&w, &mut buf, None);
        assert!(matches!(r, Err(Error::Denied(Denial::NeedsCapability { .. }))));
        assert_eq!(f.sent, 0, "a denied command must not be sent");
    }

    #[test]
    fn reads_reach_the_fixture() {
        let id = [7u8; 512];
        let replies = [Reply::Ata { command: 0xEC, feature: 0, data: &id, status: AtaStatus::default() }];
        let mut f = Fixture::new(DeviceId(1), &replies);
        let mut buf = [0u8; 512];
        let (_, n) = f.send_ata(&AtaCommand::identify(), &mut buf, None).unwrap();
        assert_eq!(n, 512);
        assert_eq!(buf[0], 7);
    }
}
