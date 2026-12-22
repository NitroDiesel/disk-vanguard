//! What Windows knows about a disk before any command is sent to it: its descriptor, whether it is powered down, and
//! whether it has platters. None of this reaches the disk, so none of it can wake one.

use std::mem::offset_of;

use windows_sys::Win32::System::Ioctl::{DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY, StorageDeviceSeekPenaltyProperty};
use windows_sys::Win32::System::Power::GetDevicePowerState;

use crate::enumerate::{property_query, query_device_descriptor, DeviceDescriptor};
use crate::handle::{Access, DeviceHandle};
use crate::wire::get_u8;

/// A physical drive opened for queries only.
#[derive(Debug)]
pub struct Glance {
    handle: DeviceHandle,
    pub device: DeviceDescriptor,
}

impl Glance {
    /// `None` if there is no such drive or it does not describe itself. Windows answers from the copy it made when the
    /// drive was attached.
    pub fn at(index: u32) -> Option<Self> {
        let handle = DeviceHandle::physical_drive(index, Access::Query).ok()?;
        let device = query_device_descriptor(&handle).ok()?;
        Some(Self { handle, device })
    }

    pub fn path(&self) -> &str {
        self.handle.path()
    }

    /// Windows has turned the disk off (the "turn off hard disk after" setting). Any command sent to it now, even one
    /// that does not need the platters, would first power it up again. `false` when Windows does not say.
    pub fn powered_down(&self) -> bool {
        let mut on = 1;
        // SAFETY: the handle is open for the lifetime of `self`, and `on` is a live BOOL the call writes to.
        let ok = unsafe { GetDevicePowerState(self.handle.as_raw(), &mut on) };
        ok != 0 && on == 0
    }

    /// Whether the disk has to move heads. `None` when it does not say, as many USB bridges.
    pub fn seek_penalty(&self) -> Option<bool> {
        const LEN: usize = size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>();
        let mut out = [0u8; LEN];
        let n = self.handle.ioctl(IOCTL_STORAGE_QUERY_PROPERTY, &property_query(StorageDeviceSeekPenaltyProperty), &mut out).ok()?;
        let at = offset_of!(DEVICE_SEEK_PENALTY_DESCRIPTOR, IncursSeekPenalty);
        (n > at).then(|| get_u8(&out, at) != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run: `cargo test -p dv-win -- --ignored --nocapture glance_at_real_drives`
    #[test]
    #[ignore = "touches real hardware (queries Windows, sends no command to a drive)"]
    fn glance_at_real_drives() {
        for g in (0..crate::enumerate::MAX_PHYSICAL_DRIVES).filter_map(Glance::at) {
            println!("{}: {:?} powered down {}, seek penalty {:?}", g.path(), g.device.bus_type, g.powered_down(), g.seek_penalty());
        }
    }
}
