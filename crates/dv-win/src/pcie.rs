//! PCI Express link of a disk's controller: the generation and lane count it runs at, and the most it supports.
//! Read-only Configuration Manager queries; nothing is sent to the device.

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_PropertyW, CM_Get_Device_Interface_ListW, CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_PropertyW, CM_Get_Parent,
    CM_Locate_DevNodeW, CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_LOCATE_DEVNODE_NORMAL, CR_SUCCESS,
};
use windows_sys::Win32::Devices::Properties::{DEVPKEY_Device_InstanceId, DEVPROPKEY, DEVPROPTYPE};

use crate::handle::{Access, DeviceHandle};

const GUID_DEVINTERFACE_DISK: GUID = GUID::from_u128(0x53f5_6307_b6bf_11d0_94f2_00a0_c91e_fb8b);
const IOCTL_STORAGE_GET_DEVICE_NUMBER: u32 = 0x002D_1080;
/// The PCI device property set (`DEVPKEY_PciDevice_*`).
const PCI_PROPS: GUID = GUID::from_u128(0x3ab2_2e31_8264_4b4e_9af5_a8d2_d8e3_3e62);
const CURRENT_LINK_SPEED: DEVPROPKEY = DEVPROPKEY { fmtid: PCI_PROPS, pid: 9 };
const CURRENT_LINK_WIDTH: DEVPROPKEY = DEVPROPKEY { fmtid: PCI_PROPS, pid: 10 };
const MAX_LINK_SPEED: DEVPROPKEY = DEVPROPKEY { fmtid: PCI_PROPS, pid: 11 };
const MAX_LINK_WIDTH: DEVPROPKEY = DEVPROPKEY { fmtid: PCI_PROPS, pid: 12 };

/// A PCI Express link: generation (1 = 2.5 GT/s … 5 = 32 GT/s, 6 = 64 GT/s) and lane count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub generation: u32,
    pub lanes: u32,
}

/// The link the controller of `\\.\PhysicalDrive<disk>` runs at, and the best it supports: (current, maximum).
/// `None` when the disk does not sit on a PCI Express device (SATA behind AHCI reports the AHCI controller, which is
/// left out on purpose; USB disks have none).
pub fn disk_link(disk: u32) -> Option<(Link, Link)> {
    let iface = disk_interfaces().into_iter().find(|p| device_number(p) == Some(disk))?;
    let mut node = devnode_of_interface(&iface)?;
    // The disk's own node, then its parents: the NVMe controller is usually one level up.
    for _ in 0..3 {
        let mut parent = 0u32;
        // SAFETY: `parent` is a valid out-pointer; `node` is a devnode handle from Configuration Manager.
        if unsafe { CM_Get_Parent(&mut parent, node, 0) } != CR_SUCCESS {
            return None;
        }
        node = parent;
        if let (Some(cs), Some(cw), Some(ms), Some(mw)) =
            (u32_prop(node, &CURRENT_LINK_SPEED), u32_prop(node, &CURRENT_LINK_WIDTH), u32_prop(node, &MAX_LINK_SPEED), u32_prop(node, &MAX_LINK_WIDTH))
        {
            return Some((Link { generation: cs, lanes: cw }, Link { generation: ms, lanes: mw }));
        }
        if instance_id(node).is_some_and(|id| id.to_ascii_uppercase().starts_with("PCI\\")) {
            // A PCI device without link properties (conventional PCI or a SATA/AHCI controller).
            return None;
        }
    }
    None
}

fn wide_lossy(b: &[u16]) -> String {
    String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())])
}

/// Paths of every present disk interface.
fn disk_interfaces() -> Vec<String> {
    let mut len = 0u32;
    // SAFETY: `len` is a valid out-pointer; a null device id lists every device of the class.
    if unsafe { CM_Get_Device_Interface_List_SizeW(&mut len, &GUID_DEVINTERFACE_DISK, std::ptr::null(), CM_GET_DEVICE_INTERFACE_LIST_PRESENT) } != CR_SUCCESS || len == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` holds `len` UTF-16 units, as the size query reported; the API writes a double-NUL-terminated list.
    if unsafe { CM_Get_Device_Interface_ListW(&GUID_DEVINTERFACE_DISK, std::ptr::null(), buf.as_mut_ptr(), len, CM_GET_DEVICE_INTERFACE_LIST_PRESENT) } != CR_SUCCESS {
        return Vec::new();
    }
    buf.split(|&c| c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
}

/// The disk number (`PhysicalDriveN`) behind an interface path.
fn device_number(path: &str) -> Option<u32> {
    let h = DeviceHandle::open(path, Access::Query).ok()?;
    let mut out = [0u8; 12];
    let n = h.ioctl(IOCTL_STORAGE_GET_DEVICE_NUMBER, &[], &mut out).ok()?;
    (n >= 8).then(|| u32::from_le_bytes([out[4], out[5], out[6], out[7]]))
}

fn devnode_of_interface(path: &str) -> Option<u32> {
    let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
    let mut id = [0u16; 512];
    let mut size = (id.len() * 2) as u32;
    let mut ty: DEVPROPTYPE = 0;
    // SAFETY: `wide` is NUL-terminated; `id` is a writable buffer of `size` bytes; `ty` and `size` are valid out-pointers.
    if unsafe { CM_Get_Device_Interface_PropertyW(wide.as_ptr(), &DEVPKEY_Device_InstanceId, &mut ty, id.as_mut_ptr().cast(), &mut size, 0) } != CR_SUCCESS {
        return None;
    }
    let mut node = 0u32;
    // SAFETY: `id` holds the NUL-terminated instance id just returned; `node` is a valid out-pointer.
    (unsafe { CM_Locate_DevNodeW(&mut node, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) } == CR_SUCCESS).then_some(node)
}

fn instance_id(node: u32) -> Option<String> {
    let mut id = [0u16; 512];
    let mut size = (id.len() * 2) as u32;
    let mut ty: DEVPROPTYPE = 0;
    // SAFETY: `id` is a writable buffer of `size` bytes; `ty` and `size` are valid out-pointers; `node` is a devnode.
    (unsafe { CM_Get_DevNode_PropertyW(node, &DEVPKEY_Device_InstanceId, &mut ty, id.as_mut_ptr().cast(), &mut size, 0) } == CR_SUCCESS).then(|| wide_lossy(&id))
}

fn u32_prop(node: u32, key: &DEVPROPKEY) -> Option<u32> {
    let mut v = 0u32;
    let mut size = 4u32;
    let mut ty: DEVPROPTYPE = 0;
    // SAFETY: `v` is a 4-byte writable buffer and `size` says so; `ty` is a valid out-pointer; `node` is a devnode.
    let r = unsafe { CM_Get_DevNode_PropertyW(node, key, &mut ty, (&mut v as *mut u32).cast(), &mut size, 0) };
    (r == CR_SUCCESS && size == 4).then_some(v)
}

/// "PCIe 3.0 x4"-style text for a link.
pub fn link_text(l: Link) -> String {
    let version = match l.generation {
        1 => "1.0",
        2 => "2.0",
        3 => "3.0",
        4 => "4.0",
        5 => "5.0",
        6 => "6.0",
        _ => "?",
    };
    format!("PCIe {version} x{}", l.lanes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_text_names_generation_and_lanes() {
        assert_eq!(link_text(Link { generation: 3, lanes: 4 }), "PCIe 3.0 x4");
        assert_eq!(link_text(Link { generation: 4, lanes: 2 }), "PCIe 4.0 x2");
    }

    /// Prints the links of the first few disks on this machine (no assertion: machines differ).
    #[test]
    fn reads_links_of_local_disks() {
        for n in 0..4 {
            if let Some((cur, max)) = disk_link(n) {
                eprintln!("disk {n}: {} (supports {})", link_text(cur), link_text(max));
            }
        }
    }
}
