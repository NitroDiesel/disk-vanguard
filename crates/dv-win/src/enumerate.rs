//! Physical drive enumeration through `IOCTL_STORAGE_QUERY_PROPERTY` (device and adapter descriptors) and
//! `IOCTL_DISK_GET_LENGTH_INFO`. Descriptors need only a query handle, so enumeration works without elevation.

use std::io;
use std::mem::offset_of;

use windows_sys::Win32::System::Ioctl::{
    IOCTL_DISK_GET_LENGTH_INFO, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_ADAPTER_DESCRIPTOR,
    STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY, StorageAdapterProperty, StorageDeviceProperty,
};

use crate::handle::{Access, DeviceHandle};
use crate::wire::{get_u16, get_u32, get_u8, put_u32};

/// Highest `\\.\PhysicalDriveN` index [`enumerate`] tries. Numbers can have gaps after hot-unplug, so the scan
/// does not stop at the first missing index.
pub const MAX_PHYSICAL_DRIVES: u32 = 64;

/// Storage bus type (`STORAGE_BUS_TYPE`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusType {
    Unknown,
    Scsi,
    Atapi,
    Ata,
    Ieee1394,
    Ssa,
    Fibre,
    Usb,
    Raid,
    Iscsi,
    Sas,
    Sata,
    Sd,
    Mmc,
    Virtual,
    FileBackedVirtual,
    Spaces,
    Nvme,
    Scm,
    Ufs,
    Other(u32),
}

impl BusType {
    pub fn from_raw(v: u32) -> Self {
        use BusType::*;
        match v {
            0 => Unknown,
            1 => Scsi,
            2 => Atapi,
            3 => Ata,
            4 => Ieee1394,
            5 => Ssa,
            6 => Fibre,
            7 => Usb,
            8 => Raid,
            9 => Iscsi,
            10 => Sas,
            11 => Sata,
            12 => Sd,
            13 => Mmc,
            14 => Virtual,
            15 => FileBackedVirtual,
            16 => Spaces,
            17 => Nvme,
            18 => Scm,
            19 => Ufs,
            v => Other(v),
        }
    }
}

/// `STORAGE_DEVICE_DESCRIPTOR`, with its strings decoded. Strings are trimmed printable ASCII; absent ones are
/// empty. Some older drivers report the serial as hex-encoded bytes; this is passed through unchanged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceDescriptor {
    /// SCSI peripheral device type (0 = direct access block device).
    pub device_type: u8,
    pub removable: bool,
    pub command_queueing: bool,
    pub bus_type: BusType,
    pub vendor: String,
    pub product: String,
    pub revision: String,
    pub serial: String,
}

/// `STORAGE_ADAPTER_DESCRIPTOR`. Fields the driver did not return are `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdapterDescriptor {
    pub max_transfer_length: u32,
    pub max_physical_pages: u32,
    pub alignment_mask: u32,
    pub uses_pio: bool,
    pub command_queueing: bool,
    pub bus_type: BusType,
    pub bus_version: Option<(u16, u16)>,
    pub srb_type: Option<u8>,
    pub address_type: Option<u8>,
}

/// One physical drive found by [`enumerate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveInfo {
    pub index: u32,
    pub path: String,
    pub device: DeviceDescriptor,
    pub adapter: Option<AdapterDescriptor>,
    /// Size in bytes. `None` when the length query failed (it needs read access, so usually elevation).
    pub size_bytes: Option<u64>,
}

pub(crate) fn property_query(id: i32) -> [u8; size_of::<STORAGE_PROPERTY_QUERY>()] {
    let mut q = [0u8; size_of::<STORAGE_PROPERTY_QUERY>()];
    put_u32(&mut q, offset_of!(STORAGE_PROPERTY_QUERY, PropertyId), id as u32);
    put_u32(&mut q, offset_of!(STORAGE_PROPERTY_QUERY, QueryType), PropertyStandardQuery as u32);
    q
}

/// Reads the device descriptor (`StorageDeviceProperty`).
pub fn query_device_descriptor(h: &DeviceHandle) -> io::Result<DeviceDescriptor> {
    let mut out = [0u8; 1024];
    let n = h.ioctl(IOCTL_STORAGE_QUERY_PROPERTY, &property_query(StorageDeviceProperty), &mut out)?;
    parse_device_descriptor(&out[..n]).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "short STORAGE_DEVICE_DESCRIPTOR"))
}

/// Reads the adapter descriptor (`StorageAdapterProperty`).
pub fn query_adapter_descriptor(h: &DeviceHandle) -> io::Result<AdapterDescriptor> {
    let mut out = [0u8; 64];
    let n = h.ioctl(IOCTL_STORAGE_QUERY_PROPERTY, &property_query(StorageAdapterProperty), &mut out)?;
    parse_adapter_descriptor(&out[..n]).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "short STORAGE_ADAPTER_DESCRIPTOR"))
}

/// Disk size in bytes (`IOCTL_DISK_GET_LENGTH_INFO`). Needs a handle with at least [`Access::Read`].
pub fn disk_length(h: &DeviceHandle) -> io::Result<u64> {
    let mut out = [0u8; 8];
    let n = h.ioctl(IOCTL_DISK_GET_LENGTH_INFO, &[], &mut out)?;
    if n < 8 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short GET_LENGTH_INFORMATION"));
    }
    u64::try_from(i64::from_ne_bytes(out)).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "negative disk length"))
}

/// Finds every `\\.\PhysicalDriveN` (N < [`MAX_PHYSICAL_DRIVES`]) that answers the device descriptor query.
/// Drives that cannot be opened are skipped.
pub fn enumerate() -> Vec<DriveInfo> {
    (0..MAX_PHYSICAL_DRIVES).filter_map(drive_info).collect()
}

/// Descriptor, adapter and size of one physical drive, or `None` if it does not exist or does not answer.
pub fn drive_info(index: u32) -> Option<DriveInfo> {
    let h = DeviceHandle::physical_drive(index, Access::Query).ok()?;
    let device = query_device_descriptor(&h).ok()?;
    let adapter = query_adapter_descriptor(&h).ok();
    let size_bytes = h.reopen(Access::Read).and_then(|r| disk_length(&r)).ok();
    Some(DriveInfo { index, path: h.path().to_owned(), device, adapter, size_bytes })
}

/// Parses a `STORAGE_DEVICE_DESCRIPTOR` of `b.len()` returned bytes. String offsets outside the returned bytes
/// yield empty strings.
pub fn parse_device_descriptor(b: &[u8]) -> Option<DeviceDescriptor> {
    type D = STORAGE_DEVICE_DESCRIPTOR;
    if b.len() < offset_of!(D, RawPropertiesLength) {
        return None;
    }
    let size = (get_u32(b, offset_of!(D, Size)) as usize).min(b.len());
    let b = &b[..size.max(offset_of!(D, RawPropertiesLength))];
    let s = |field: usize| descriptor_string(b, get_u32(b, field) as usize);
    Some(DeviceDescriptor {
        device_type: get_u8(b, offset_of!(D, DeviceType)),
        removable: get_u8(b, offset_of!(D, RemovableMedia)) != 0,
        command_queueing: get_u8(b, offset_of!(D, CommandQueueing)) != 0,
        bus_type: BusType::from_raw(get_u32(b, offset_of!(D, BusType))),
        vendor: s(offset_of!(D, VendorIdOffset)),
        product: s(offset_of!(D, ProductIdOffset)),
        revision: s(offset_of!(D, ProductRevisionOffset)),
        serial: s(offset_of!(D, SerialNumberOffset)),
    })
}

/// Parses a `STORAGE_ADAPTER_DESCRIPTOR`. Needs at least the fields up to `BusType`.
pub fn parse_adapter_descriptor(b: &[u8]) -> Option<AdapterDescriptor> {
    type A = STORAGE_ADAPTER_DESCRIPTOR;
    let bus = offset_of!(A, BusType);
    if b.len() <= bus {
        return None;
    }
    let size = (get_u32(b, offset_of!(A, Size)) as usize).min(b.len());
    let has = |off: usize, len: usize| off + len <= size;
    Some(AdapterDescriptor {
        max_transfer_length: get_u32(b, offset_of!(A, MaximumTransferLength)),
        max_physical_pages: get_u32(b, offset_of!(A, MaximumPhysicalPages)),
        alignment_mask: get_u32(b, offset_of!(A, AlignmentMask)),
        uses_pio: get_u8(b, offset_of!(A, AdapterUsesPio)) != 0,
        command_queueing: get_u8(b, offset_of!(A, CommandQueueing)) != 0,
        bus_type: BusType::from_raw(get_u8(b, bus) as u32),
        bus_version: has(offset_of!(A, BusMinorVersion), 2)
            .then(|| (get_u16(b, offset_of!(A, BusMajorVersion)), get_u16(b, offset_of!(A, BusMinorVersion)))),
        srb_type: has(offset_of!(A, SrbType), 1).then(|| get_u8(b, offset_of!(A, SrbType))),
        address_type: has(offset_of!(A, AddressType), 1).then(|| get_u8(b, offset_of!(A, AddressType))),
    })
}

/// NUL-terminated ASCII string at `off` inside `b`. Offset 0 means "absent". Non-printable bytes are dropped and
/// the result is trimmed.
fn descriptor_string(b: &[u8], off: usize) -> String {
    if off == 0 || off >= b.len() {
        return String::new();
    }
    let raw = &b[off..];
    let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    let s: String = raw[..end].iter().filter(|c| c.is_ascii_graphic() || **c == b' ').map(|&c| c as char).collect();
    s.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor(bus: u32) -> Vec<u8> {
        type D = STORAGE_DEVICE_DESCRIPTOR;
        let mut b = vec![0u8; 128];
        put_u32(&mut b, offset_of!(D, Version), 0x28);
        put_u32(&mut b, offset_of!(D, Size), 100);
        b[offset_of!(D, RemovableMedia)] = 1;
        put_u32(&mut b, offset_of!(D, VendorIdOffset), 0);
        put_u32(&mut b, offset_of!(D, ProductIdOffset), 40);
        put_u32(&mut b, offset_of!(D, ProductRevisionOffset), 70);
        put_u32(&mut b, offset_of!(D, SerialNumberOffset), 80);
        put_u32(&mut b, offset_of!(D, BusType), bus);
        b[40..58].copy_from_slice(b"  WDC PC SN530 \x01\x02 ");
        b[70..79].copy_from_slice(b"21106000\0");
        b[80..99].copy_from_slice(b"E823_8FA6_BF53_0001"); // runs to the end of Size without a NUL
        b
    }

    #[test]
    fn layout_matches_the_sdk() {
        assert_eq!(size_of::<STORAGE_PROPERTY_QUERY>(), 12);
        assert_eq!(offset_of!(STORAGE_DEVICE_DESCRIPTOR, BusType), 28);
        assert_eq!(offset_of!(STORAGE_DEVICE_DESCRIPTOR, RawPropertiesLength), 32);
        assert_eq!(offset_of!(STORAGE_ADAPTER_DESCRIPTOR, BusType), 24);
        assert_eq!(offset_of!(STORAGE_ADAPTER_DESCRIPTOR, AddressType), 31);
    }

    #[test]
    fn parses_device_descriptor() {
        let d = parse_device_descriptor(&descriptor(17)).unwrap();
        assert_eq!(d.bus_type, BusType::Nvme);
        assert!(d.removable);
        assert_eq!(d.vendor, "");
        assert_eq!(d.product, "WDC PC SN530");
        assert_eq!(d.revision, "21106000");
        assert_eq!(d.serial, "E823_8FA6_BF53_0001");
    }

    #[test]
    fn device_descriptor_rejects_garbage_offsets_and_short_input() {
        let mut b = descriptor(11);
        put_u32(&mut b, offset_of!(STORAGE_DEVICE_DESCRIPTOR, ProductIdOffset), 0xFFFF_FFFF);
        put_u32(&mut b, offset_of!(STORAGE_DEVICE_DESCRIPTOR, SerialNumberOffset), 98); // last serial byte
        let d = parse_device_descriptor(&b).unwrap();
        assert_eq!(d.product, "");
        assert_eq!(d.serial, "1");
        for n in 0..32 {
            assert!(parse_device_descriptor(&b[..n]).is_none());
        }
        // Size larger than what was returned: strings are cut at the returned length.
        put_u32(&mut b, offset_of!(STORAGE_DEVICE_DESCRIPTOR, Size), 4096);
        put_u32(&mut b, offset_of!(STORAGE_DEVICE_DESCRIPTOR, SerialNumberOffset), 80);
        assert_eq!(parse_device_descriptor(&b[..84]).unwrap().serial, "E823");
    }

    #[test]
    fn parses_short_adapter_descriptor() {
        let mut b = [0u8; 32];
        put_u32(&mut b, 4, 26); // Version-1 style descriptor that ends after BusType
        put_u32(&mut b, 8, 0x20000);
        b[24] = 7;
        let a = parse_adapter_descriptor(&b).unwrap();
        assert_eq!(a.bus_type, BusType::Usb);
        assert_eq!(a.max_transfer_length, 0x20000);
        assert_eq!(a.bus_version, None);
        assert_eq!(a.srb_type, None);
        assert!(parse_adapter_descriptor(&b[..24]).is_none());
    }

    /// Lists drives. Works without elevation (sizes are then `None`).
    /// Run: `cargo test -p dv-win -- --ignored --nocapture enumerate_real_drives`
    #[test]
    #[ignore = "touches real hardware (read-only descriptor queries)"]
    fn enumerate_real_drives() {
        let drives = enumerate();
        for d in &drives {
            println!("{d:#?}");
        }
        assert!(!drives.is_empty(), "this machine has at least one physical drive");
    }
}
