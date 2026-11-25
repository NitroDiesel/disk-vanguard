//! Legacy SMART IOCTL transport (`SMART_RCV_DRIVE_DATA` / `SMART_SEND_DRIVE_COMMAND` with `SENDCMDINPARAMS`).
//! It only carries IDENTIFY and SMART sub-commands, but works on old IDE/ATA drivers and some RAID drivers that
//! reject `IOCTL_ATA_PASS_THROUGH`.

use std::mem::offset_of;

use dv_proto::ata::{op, smart, AtaCommand, AtaStatus};
use dv_safety::DeviceId;
use dv_transport::{AtaTransport, Error, Result, Target};
use windows_sys::Win32::System::Ioctl::{IDEREGS, SENDCMDINPARAMS, SENDCMDOUTPARAMS, SMART_RCV_DRIVE_DATA, SMART_SEND_DRIVE_COMMAND};

use crate::handle::DeviceHandle;
use crate::wire::{data_phase, get_u8, os_err, put_u32, put_u8, scratch, Dir};

const IN_HDR: usize = offset_of!(SENDCMDINPARAMS, bBuffer);
const OUT_HDR: usize = offset_of!(SENDCMDOUTPARAMS, bBuffer);

/// SMART IOCTL on `\\.\PhysicalDriveN` for drive number `drive` (0 for most controllers).
#[derive(Debug)]
pub struct SmartIoctl {
    handle: DeviceHandle,
    id: DeviceId,
    drive: u8,
    buf: Vec<u8>,
}

impl SmartIoctl {
    pub fn new(handle: DeviceHandle, id: DeviceId, drive: u8) -> Self {
        Self { handle, id, drive, buf: Vec::new() }
    }
    pub fn set_device_id(&mut self, id: DeviceId) {
        self.id = id;
    }
}

impl Target for SmartIoctl {
    fn device_id(&self) -> DeviceId {
        self.id
    }
}

impl AtaTransport for SmartIoctl {
    fn raw_ata(&mut self, cmd: &AtaCommand, out: &mut [u8]) -> Result<(AtaStatus, usize)> {
        // Only IDENTIFY and SMART go through this interface; anything else (including writes) is unsupported here.
        let supported = cmd.command == op::IDENTIFY_DEVICE || cmd.command == op::SMART;
        if !supported || cmd.ext {
            return Err(Error::Unsupported);
        }
        let (dir, len) = data_phase(cmd.data, out.len())?;
        if dir == Dir::Out {
            return Err(Error::Unsupported);
        }
        let code = if dir == Dir::In || (cmd.command == op::SMART && cmd.feature as u8 == smart::RETURN_STATUS) {
            if dir == Dir::In { SMART_RCV_DRIVE_DATA } else { SMART_SEND_DRIVE_COMMAND }
        } else {
            SMART_SEND_DRIVE_COMMAND
        };
        let drive = self.drive;
        // Output carries SENDCMDOUTPARAMS + data; RETURN STATUS returns an IDEREGS in the buffer.
        let out_len = OUT_HDR + len.max(size_of::<IDEREGS>());
        let total = out_len.max(IN_HDR);
        let b = scratch(&mut self.buf, total);
        put_u32(b, offset_of!(SENDCMDINPARAMS, cBufferSize), len as u32);
        let r = offset_of!(SENDCMDINPARAMS, irDriveRegs);
        put_u8(b, r + offset_of!(IDEREGS, bFeaturesReg), cmd.feature as u8);
        put_u8(b, r + offset_of!(IDEREGS, bSectorCountReg), cmd.count as u8);
        put_u8(b, r + offset_of!(IDEREGS, bSectorNumberReg), cmd.lba as u8);
        put_u8(b, r + offset_of!(IDEREGS, bCylLowReg), (cmd.lba >> 8) as u8);
        put_u8(b, r + offset_of!(IDEREGS, bCylHighReg), (cmd.lba >> 16) as u8);
        put_u8(b, r + offset_of!(IDEREGS, bDriveHeadReg), 0xA0 | ((drive & 1) << 4));
        put_u8(b, r + offset_of!(IDEREGS, bCommandReg), cmd.command);
        put_u8(b, offset_of!(SENDCMDINPARAMS, bDriveNumber), drive);
        let got = self.handle.ioctl_in_place(code, b, IN_HDR).map_err(os_err)?;
        if got < OUT_HDR {
            return Err(Error::BadResponse("SENDCMDOUTPARAMS shorter than its header"));
        }
        let ds = offset_of!(SENDCMDOUTPARAMS, DriverStatus);
        let drv_err = get_u8(b, ds);
        let ide_err = get_u8(b, ds + 1);
        if drv_err != 0 {
            return Err(Error::Device { a: drv_err, b: ide_err, c: 0 });
        }
        let mut status = AtaStatus::default();
        if dir == Dir::In {
            let n = got.saturating_sub(OUT_HDR).min(len);
            out[..n].copy_from_slice(&b[OUT_HDR..OUT_HDR + n]);
            return Ok((status, n));
        }
        // RETURN STATUS: registers come back as IDEREGS in bBuffer.
        if got >= OUT_HDR + size_of::<IDEREGS>() {
            let o = OUT_HDR;
            status.error = get_u8(b, o + offset_of!(IDEREGS, bFeaturesReg));
            status.count = u16::from(get_u8(b, o + offset_of!(IDEREGS, bSectorCountReg)));
            status.lba = u64::from(get_u8(b, o + offset_of!(IDEREGS, bSectorNumberReg)))
                | (u64::from(get_u8(b, o + offset_of!(IDEREGS, bCylLowReg))) << 8)
                | (u64::from(get_u8(b, o + offset_of!(IDEREGS, bCylHighReg))) << 16);
            status.device = get_u8(b, o + offset_of!(IDEREGS, bDriveHeadReg));
            status.status = get_u8(b, o + offset_of!(IDEREGS, bCommandReg));
        }
        Ok((status, 0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packed_layout_assumptions() {
        assert_eq!(IN_HDR, 32, "SENDCMDINPARAMS header is 32 bytes (packed)");
        assert_eq!(OUT_HDR, 16, "SENDCMDOUTPARAMS header is 16 bytes (packed)");
        assert_eq!(size_of::<IDEREGS>(), 8);
    }
}
