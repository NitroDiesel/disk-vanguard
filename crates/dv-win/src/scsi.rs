//! `IOCTL_SCSI_PASS_THROUGH` transport (buffered, `SCSI_PASS_THROUGH` header + sense + data in one buffer,
//! at most [`crate::MAX_TRANSFER`] bytes). Carries SAT ATA PASS-THROUGH for USB bridges and SAS HBAs via
//! [`dv_transport::SatOverScsi`].

use std::mem::offset_of;

use dv_proto::scsi::Cdb;
use dv_safety::DeviceId;
use dv_transport::{Error, Result, ScsiTransport, Target};
use windows_sys::Win32::Storage::IscsiDisc::{
    IOCTL_SCSI_PASS_THROUGH, SCSI_IOCTL_DATA_IN, SCSI_IOCTL_DATA_OUT, SCSI_IOCTL_DATA_UNSPECIFIED, SCSI_PASS_THROUGH,
};

use crate::handle::DeviceHandle;
use crate::wire::{align8, data_phase, get_u8, os_err, put_u16, put_u32, put_u8, put_usize, scratch, Dir};

const HDR: usize = size_of::<SCSI_PASS_THROUGH>();
const SENSE_LEN: usize = 32;
const SENSE_OFF: usize = align8(HDR);
const DATA_OFF: usize = align8(SENSE_OFF + SENSE_LEN);

/// SCSI pass-through on an open `\\.\PhysicalDriveN` (read/write access required).
#[derive(Debug)]
pub struct ScsiPassThrough {
    handle: DeviceHandle,
    id: DeviceId,
    buf: Vec<u8>,
    pub timeout_s: u32,
}

impl ScsiPassThrough {
    pub fn new(handle: DeviceHandle, id: DeviceId) -> Self {
        Self { handle, id, buf: Vec::new(), timeout_s: 15 }
    }
    pub fn set_device_id(&mut self, id: DeviceId) {
        self.id = id;
    }
}

impl Target for ScsiPassThrough {
    fn device_id(&self) -> DeviceId {
        self.id
    }
}

impl ScsiTransport for ScsiPassThrough {
    fn raw_scsi(&mut self, cdb: &Cdb, out: &mut [u8], sense: &mut [u8; 32]) -> Result<usize> {
        let (dir, len) = data_phase(cdb.data, out.len())?;
        let total = DATA_OFF + len;
        let timeout = self.timeout_s;
        let b = scratch(&mut self.buf, total);
        put_u16(b, offset_of!(SCSI_PASS_THROUGH, Length), HDR as u16);
        put_u8(b, offset_of!(SCSI_PASS_THROUGH, CdbLength), cdb.len);
        put_u8(b, offset_of!(SCSI_PASS_THROUGH, SenseInfoLength), SENSE_LEN as u8);
        put_u8(
            b,
            offset_of!(SCSI_PASS_THROUGH, DataIn),
            match dir {
                Dir::In => SCSI_IOCTL_DATA_IN,
                Dir::Out => SCSI_IOCTL_DATA_OUT,
                Dir::None => SCSI_IOCTL_DATA_UNSPECIFIED,
            } as u8,
        );
        put_u32(b, offset_of!(SCSI_PASS_THROUGH, DataTransferLength), len as u32);
        put_u32(b, offset_of!(SCSI_PASS_THROUGH, TimeOutValue), timeout);
        put_usize(b, offset_of!(SCSI_PASS_THROUGH, DataBufferOffset), DATA_OFF);
        put_u32(b, offset_of!(SCSI_PASS_THROUGH, SenseInfoOffset), SENSE_OFF as u32);
        let co = offset_of!(SCSI_PASS_THROUGH, Cdb);
        b[co..co + cdb.len as usize].copy_from_slice(cdb.as_slice());
        if dir == Dir::Out {
            b[DATA_OFF..DATA_OFF + len].copy_from_slice(&out[..len]);
        }
        let got = self.handle.ioctl_in_place(IOCTL_SCSI_PASS_THROUGH, b, if dir == Dir::Out { total } else { DATA_OFF }).map_err(os_err)?;
        if got < HDR {
            return Err(Error::BadResponse("SCSI_PASS_THROUGH response shorter than its header"));
        }
        sense.copy_from_slice(&b[SENSE_OFF..SENSE_OFF + SENSE_LEN]);
        let scsi_status = get_u8(b, offset_of!(SCSI_PASS_THROUGH, ScsiStatus));
        // Driver-reported transfer length is untrusted: clamp to what we asked for.
        let xfer = (crate::wire::get_u32(b, offset_of!(SCSI_PASS_THROUGH, DataTransferLength)) as usize).min(len);
        if scsi_status == 0x02 {
            // CHECK CONDITION. With SAT CK_COND the ATA registers come back this way, which is success.
            if dv_proto::scsi::sense::ata_status_from_descriptor(sense).is_some() {
                return Ok(copy_in(dir, &b[..got], out, xfer));
            }
            let s = dv_proto::scsi::sense::parse(sense).unwrap_or_default();
            return Err(Error::Device { a: s.key, b: s.asc, c: u16::from(s.ascq) });
        }
        if scsi_status != 0 {
            return Err(Error::Device { a: 0, b: scsi_status, c: 0 });
        }
        Ok(copy_in(dir, &b[..got], out, xfer))
    }
}

fn copy_in(dir: Dir, b: &[u8], out: &mut [u8], xfer: usize) -> usize {
    if dir != Dir::In {
        return xfer;
    }
    let n = xfer.min(b.len().saturating_sub(DATA_OFF));
    out[..n].copy_from_slice(&b[DATA_OFF..DATA_OFF + n]);
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_assumptions() {
        assert_eq!(HDR, 56, "x64 SCSI_PASS_THROUGH is 56 bytes");
        const { assert!(DATA_OFF >= SENSE_OFF + SENSE_LEN) };
        assert_eq!(DATA_OFF % 8, 0);
    }
}
