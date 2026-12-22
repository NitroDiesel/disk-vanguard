//! Windows storage backend: device handles, drive enumeration and the `DeviceIoControl` transports that implement
//! the `dv-transport` traits.
//!
//! | Transport | IOCTL | Carries |
//! |---|---|---|
//! | [`AtaPassThrough`] | `IOCTL_ATA_PASS_THROUGH` (buffered) | any ATA taskfile, registers returned |
//! | [`SmartIoctl`] | `SMART_RCV_DRIVE_DATA` / `SMART_SEND_DRIVE_COMMAND` | IDENTIFY, SMART sub-commands |
//! | [`ScsiPassThrough`] | `IOCTL_SCSI_PASS_THROUGH` (buffered, ≤ 64 KiB, sense) | CDBs; SAT via [`dv_transport::SatOverScsi`] |
//! | [`NvmeProtocolSpecific`] | `IOCTL_STORAGE_QUERY_PROPERTY` protocol-specific | Identify, Get Log Page, Get Features |
//!
//! Every transport only implements the `raw_*` methods. Callers send through the authorizing `send_*` helpers of
//! `dv-transport`, so every command is classified by `dv_safety::authorize` first.
//!
//! The structure layouts come from `windows-sys`. Requests are encoded into byte buffers at `offset_of!` positions,
//! so the only `unsafe` code is the Win32 calls in [`handle`].
//!
//! Transport layouts follow CrystalDiskInfo `AtaSmart.cpp` (MIT, © hiyohiyo): `SendAtaCommandPd`,
//! `DoIdentifyDeviceNVMeStorageQuery` and `GetSmartAttributeNVMeStorageQuery`. The code is a fresh implementation
//! from the Windows SDK documentation, not a copy.
#![cfg(windows)]

mod wire;

pub mod ata;
pub mod clock;
pub mod elevation;
pub mod enumerate;
pub mod handle;
pub mod id;
pub mod nvme;
pub mod pcie;
pub mod power;
pub mod present;
pub mod probe;
pub mod csmi;
pub mod queued;
pub mod raw;
pub mod rawwrite;
pub mod volumes;
pub mod rstnvme;
pub mod usbnvme;
pub mod scsi;
pub mod smart;
pub mod snapshot;
pub mod tray;
pub mod trust;

pub use ata::AtaPassThrough;
pub use enumerate::{
    disk_length, enumerate, query_adapter_descriptor, query_device_descriptor, AdapterDescriptor, BusType,
    DeviceDescriptor, DriveInfo,
};
pub use handle::{Access, DeviceHandle};
pub use id::device_id;
pub use nvme::NvmeProtocolSpecific;
pub use probe::{probe, Available, DriveHandleSet};
pub use raw::{AlignedBuf, RawReader};
pub use usbnvme::UsbNvme;
pub use scsi::ScsiPassThrough;
pub use smart::SmartIoctl;

/// Largest data phase any transport here accepts, in bytes.
pub const MAX_TRANSFER: usize = 64 * 1024;

/// Resolve privileged system tools without consulting PATH or caller-provided environment variables.
pub fn system_directory() -> std::io::Result<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let mut buf = [0u16; 260];
    // SAFETY: the API receives a writable array and its exact size in UTF-16 code units.
    let n = unsafe { windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return Err(std::io::Error::other("cannot determine Windows system directory"));
    }
    Ok(std::ffi::OsString::from_wide(&buf[..n]).into())
}
