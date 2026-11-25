//! `IOCTL_ATA_PASS_THROUGH` transport (buffered: `ATA_PASS_THROUGH_EX` header followed by the data in one buffer).
//! Works for drives behind the inbox AHCI/storahci and most SATA controllers; not for NVMe or USB bridges.

use std::mem::offset_of;

use dv_proto::ata::{AtaCommand, AtaStatus, Protocol};
use dv_safety::DeviceId;
use dv_transport::{AtaTransport, Error, Result, Target};
use windows_sys::Win32::Storage::IscsiDisc::{
    ATA_FLAGS_48BIT_COMMAND, ATA_FLAGS_DATA_IN, ATA_FLAGS_DATA_OUT, ATA_FLAGS_DRDY_REQUIRED, ATA_FLAGS_USE_DMA,
    ATA_PASS_THROUGH_EX, IOCTL_ATA_PASS_THROUGH,
};

use crate::handle::DeviceHandle;
use crate::wire::{align8, data_phase, get_u8, os_err, put_u16, put_u32, put_u8, put_usize, scratch, Dir};

const HDR: usize = size_of::<ATA_PASS_THROUGH_EX>();
const DATA_OFF: usize = align8(HDR);

/// ATA pass-through on an open `\\.\PhysicalDriveN` (read/write access required).
#[derive(Debug)]
pub struct AtaPassThrough {
    handle: DeviceHandle,
    id: DeviceId,
    buf: Vec<u8>,
    /// Command timeout in seconds.
    pub timeout_s: u32,
}

impl AtaPassThrough {
    pub fn new(handle: DeviceHandle, id: DeviceId) -> Self {
        Self { handle, id, buf: Vec::new(), timeout_s: 10 }
    }
    pub fn set_device_id(&mut self, id: DeviceId) {
        self.id = id;
    }
    pub fn handle(&self) -> &DeviceHandle {
        &self.handle
    }
}

impl Target for AtaPassThrough {
    fn device_id(&self) -> DeviceId {
        self.id
    }
}

/// Encodes the taskfile registers: [features, count, lba low, lba mid, lba high, device, command, reserved].
fn taskfiles(cmd: &AtaCommand) -> ([u8; 8], [u8; 8]) {
    let l = cmd.lba;
    let cur = [
        cmd.feature as u8,
        cmd.count as u8,
        l as u8,
        (l >> 8) as u8,
        (l >> 16) as u8,
        if cmd.ext { cmd.device | 0x40 } else { cmd.device | ((l >> 24) as u8 & 0x0F) },
        cmd.command,
        0,
    ];
    let prev = if cmd.ext {
        [(cmd.feature >> 8) as u8, (cmd.count >> 8) as u8, (l >> 24) as u8, (l >> 32) as u8, (l >> 40) as u8, 0, 0, 0]
    } else {
        [0; 8]
    };
    (prev, cur)
}

impl AtaTransport for AtaPassThrough {
    fn raw_ata(&mut self, cmd: &AtaCommand, out: &mut [u8]) -> Result<(AtaStatus, usize)> {
        let (dir, len) = data_phase(cmd.data, out.len())?;
        let total = DATA_OFF + len;
        let timeout = self.timeout_s;
        let b = scratch(&mut self.buf, total);
        let mut flags = ATA_FLAGS_DRDY_REQUIRED;
        flags |= match dir {
            Dir::In => ATA_FLAGS_DATA_IN,
            Dir::Out => ATA_FLAGS_DATA_OUT,
            Dir::None => 0,
        };
        if cmd.ext {
            flags |= ATA_FLAGS_48BIT_COMMAND;
        }
        if matches!(cmd.protocol, Protocol::DmaIn | Protocol::DmaOut) {
            flags |= ATA_FLAGS_USE_DMA;
        }
        put_u16(b, offset_of!(ATA_PASS_THROUGH_EX, Length), HDR as u16);
        put_u16(b, offset_of!(ATA_PASS_THROUGH_EX, AtaFlags), flags as u16);
        put_u32(b, offset_of!(ATA_PASS_THROUGH_EX, DataTransferLength), len as u32);
        put_u32(b, offset_of!(ATA_PASS_THROUGH_EX, TimeOutValue), timeout);
        put_usize(b, offset_of!(ATA_PASS_THROUGH_EX, DataBufferOffset), DATA_OFF);
        let (prev, cur) = taskfiles(cmd);
        let po = offset_of!(ATA_PASS_THROUGH_EX, PreviousTaskFile);
        let co = offset_of!(ATA_PASS_THROUGH_EX, CurrentTaskFile);
        b[po..po + 8].copy_from_slice(&prev);
        b[co..co + 8].copy_from_slice(&cur);
        if dir == Dir::Out {
            b[DATA_OFF..DATA_OFF + len].copy_from_slice(&out[..len]);
        }
        let in_len = if dir == Dir::Out { total } else { HDR };
        let got = self.handle.ioctl_in_place(IOCTL_ATA_PASS_THROUGH, b, in_len).map_err(os_err)?;
        if got < HDR {
            return Err(Error::BadResponse("ATA_PASS_THROUGH_EX response shorter than its header"));
        }
        let r = |i: usize| get_u8(b, co + i);
        let p = |i: usize| get_u8(b, po + i);
        let status = AtaStatus {
            error: r(0),
            count: u16::from(r(1)) | (u16::from(p(1)) << 8),
            lba: u64::from(r(2)) | (u64::from(r(3)) << 8) | (u64::from(r(4)) << 16) | (u64::from(p(2)) << 24)
                | (u64::from(p(3)) << 32) | (u64::from(p(4)) << 40),
            device: r(5),
            status: r(6),
        };
        // ERR (bit 0) or DF (bit 5) set: the device rejected the command.
        if status.status & 0x21 != 0 {
            return Err(Error::Device { a: status.status, b: status.error, c: 0 });
        }
        let moved = if dir == Dir::In {
            let n = got.saturating_sub(DATA_OFF).min(len);
            out[..n].copy_from_slice(&b[DATA_OFF..DATA_OFF + n]);
            n
        } else {
            len
        };
        put_u8(b, 0, 0);
        Ok((status, moved))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_layout_assumptions() {
        assert_eq!(HDR, 48, "x64 ATA_PASS_THROUGH_EX is 48 bytes");
        assert_eq!(DATA_OFF % 8, 0);
    }

    #[test]
    fn smart_taskfile() {
        let (prev, cur) = taskfiles(&AtaCommand::smart_read_data());
        assert_eq!(prev, [0; 8]);
        assert_eq!(cur, [0xD0, 1, 0, 0x4F, 0xC2, 0xA0, 0xB0, 0]);
    }

    #[test]
    fn lba48_taskfile() {
        let (prev, cur) = taskfiles(&AtaCommand::read_log_ext(0x04, 1, 1));
        assert_eq!(cur[6], 0x2F);
        assert_eq!(cur[2], 0x04); // log address in LBA low
        assert_eq!(cur[3], 0x01); // page in LBA mid
        assert_eq!(cur[5] & 0x40, 0x40);
        assert_eq!(prev[1], 0);
    }
}
