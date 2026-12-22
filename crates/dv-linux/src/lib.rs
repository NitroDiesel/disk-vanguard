//! Linux backend: block-device enumeration from sysfs, SCSI/SAT transport over `SG_IO`, and NVMe admin commands
//! over `NVME_IOCTL_ADMIN_CMD`. This is the only crate besides `dv-win` that contains `unsafe`, and every block
//! carries a SAFETY comment.
#![cfg(target_os = "linux")]

pub mod clock;
pub mod queued;
pub mod raw;
pub mod volumes;

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use dv_proto::nvme::{AdminCommand, Completion};
use dv_proto::scsi::Cdb;
use dv_proto::DataDir;
use dv_safety::DeviceId;
use dv_transport::{Error, NvmeTransport, Result, ScsiTransport, Target};

/// Kind of block device, from its sysfs name and attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevKind {
    /// `sdX`: SCSI disk (SATA via libata, USB mass storage, SAS, RAID volumes).
    Scsi,
    /// `nvmeXnY`: an NVMe namespace (admin commands go to the controller `/dev/nvmeX`).
    Nvme,
    /// `mmcblkX`: eMMC / SD.
    Mmc,
    /// `vdX` (virtio) or `xvdX` (Xen): a disk the hypervisor provides. It has no S.M.A.R.T. data of its own.
    Virtual,
}

/// One whole-disk block device found in `/sys/block`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockDevice {
    pub name: String,
    pub kind: DevKind,
    /// Node to open for commands: `/dev/sdX` (SG_IO works on sd nodes) or the NVMe controller `/dev/nvmeX`.
    pub command_node: PathBuf,
    /// The kernel device name can use an instance number different from the protocol NSID.
    pub nsid: Option<u32>,
    pub size_bytes: u64,
    pub removable: bool,
    pub rotational: Option<bool>,
    pub model: String,
    pub vendor: String,
    pub serial: String,
    /// Attached through USB (the sysfs device path runs through a USB host). Legacy bridge commands are only tried
    /// on these.
    pub usb: bool,
    /// The kernel has suspended the disk (runtime power management). Any command resumes it, which spins it up.
    pub suspended: bool,
}

fn read_trim(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

/// Enumerates whole disks under `sysfs_block` (normally `/sys/block`), skipping loop, ram, zram, dm and md devices
/// (those are reported by the topology layer, not probed for SMART).
pub fn enumerate_in(sysfs_block: &Path, dev: &Path) -> io::Result<Vec<BlockDevice>> {
    let mut out = Vec::new();
    for e in fs::read_dir(sysfs_block)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        let kind = if name.starts_with("sd") {
            DevKind::Scsi
        } else if name.starts_with("nvme") {
            DevKind::Nvme
        } else if name.starts_with("mmcblk") && !name.contains("boot") && !name.contains("rpmb") {
            DevKind::Mmc
        } else if name.starts_with("vd") || name.starts_with("xvd") {
            DevKind::Virtual
        } else {
            continue;
        };
        let base = e.path();
        // A path of a multipath NVMe drive (nvme0c0n1) has no node in /dev; the drive itself is listed as nvme0n1.
        if read_trim(&base.join("hidden")).as_deref() == Some("1") {
            continue;
        }
        let sectors: u64 = read_trim(&base.join("size")).and_then(|s| s.parse().ok()).unwrap_or(0);
        let command_node = match kind {
            // nvme0n1 -> /dev/nvme0
            DevKind::Nvme => dev.join(name.split('n').take(2).collect::<Vec<_>>().join("n").trim_end_matches('n')),
            _ => dev.join(&name),
        };
        let devdir = base.join("device");
        let suspended = read_trim(&devdir.join("power/runtime_status")).as_deref() == Some("suspended");
        let virtual_disk = kind == DevKind::Virtual;
        let model = read_trim(&devdir.join("model")).filter(|m| !m.is_empty()).unwrap_or_else(|| match (virtual_disk, name.starts_with("xvd")) {
            (true, true) => "Xen virtual disk".into(),
            (true, false) => "Virtio disk".into(),
            _ => String::new(),
        });
        // A virtio disk's `device/vendor` is the PCI vendor id ("0x1af4"), not a name.
        let vendor = read_trim(&devdir.join("vendor")).filter(|v| !v.starts_with("0x")).unwrap_or_default();
        // virtio-blk puts the serial next to the disk, not under `device`.
        let serial = read_trim(&devdir.join("serial"))
            .or_else(|| read_trim(&base.join("serial")))
            .or_else(|| read_trim(&base.join("device/wwid")))
            .filter(|s| !s.is_empty())
            .unwrap_or_default();
        out.push(BlockDevice {
            command_node,
            nsid: if kind == DevKind::Nvme {
                read_trim(&base.join("nsid")).and_then(|s| s.parse().ok()).filter(|n| (1..u32::MAX).contains(n))
            } else { None },
            kind,
            size_bytes: sectors.saturating_mul(512),
            suspended,
            removable: read_trim(&base.join("removable")).as_deref() == Some("1"),
            // Hypervisors report their disks as rotational whatever is behind them, so the flag means nothing there.
            rotational: if virtual_disk { None } else { read_trim(&base.join("queue/rotational")).map(|s| s == "1") },
            model,
            vendor,
            serial,
            usb: fs::canonicalize(&base).is_ok_and(|p| p.components().any(|c| c.as_os_str().to_str().is_some_and(|s| s.starts_with("usb")))),
            name,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// `true` when this process runs as root (effective uid 0).
pub fn is_root() -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

/// Enumerates whole disks from `/sys/block`.
pub fn enumerate() -> io::Result<Vec<BlockDevice>> {
    enumerate_in(Path::new("/sys/block"), Path::new("/dev"))
}

/// Opens a drive to send it commands. Read-only on purpose: for root, SG_IO and the NVMe admin ioctl do not depend on
/// the open mode, while closing a node that was open for writing makes udev probe the drive again, which can wake a
/// sleeping disk on every monitor check. What may be sent is decided by dv-safety. O_NONBLOCK so opening a removable
/// drive without media does not block.
fn open_node(p: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(p)
}

/// Check the actual open device against the selected sysfs node, including major and minor.
pub fn matches_block_device(file: &File, sys: &Path) -> io::Result<bool> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let meta = file.metadata()?;
    let id = meta.rdev();
    Ok(meta.file_type().is_block_device()
        && fs::read_to_string(sys.join("dev"))?.trim() == format!("{}:{}", libc::major(id), libc::minor(id)))
}

// ---------------------------------------------------------------------------------------------------------------
// SG_IO

const SG_IO: libc::c_ulong = 0x2285;
const SG_DXFER_NONE: libc::c_int = -1;
const SG_DXFER_TO_DEV: libc::c_int = -2;
const SG_DXFER_FROM_DEV: libc::c_int = -3;
const SG_INFO_OK_MASK: u32 = 0x1;
/// Largest data phase we pass in one SG_IO call (buffered, as recommended for untrusted drivers).
pub const MAX_TRANSFER: usize = 64 * 1024;

#[repr(C)]
struct SgIoHdr {
    interface_id: libc::c_int,
    dxfer_direction: libc::c_int,
    cmd_len: libc::c_uchar,
    mx_sb_len: libc::c_uchar,
    iovec_count: libc::c_ushort,
    dxfer_len: libc::c_uint,
    dxferp: *mut libc::c_void,
    cmdp: *const libc::c_uchar,
    sbp: *mut libc::c_uchar,
    timeout: libc::c_uint,
    flags: libc::c_uint,
    pack_id: libc::c_int,
    usr_ptr: *mut libc::c_void,
    status: libc::c_uchar,
    masked_status: libc::c_uchar,
    msg_status: libc::c_uchar,
    sb_len_wr: libc::c_uchar,
    host_status: libc::c_ushort,
    driver_status: libc::c_ushort,
    resid: libc::c_int,
    duration: libc::c_uint,
    info: libc::c_uint,
}

/// SCSI transport over SG_IO on `/dev/sdX` (or `/dev/sgN`). SAT for SATA/USB drives: wrap in
/// [`dv_transport::SatOverScsi`].
#[derive(Debug)]
pub struct SgDevice {
    file: File,
    id: DeviceId,
    /// Command timeout in milliseconds.
    pub timeout_ms: u32,
}

impl SgDevice {
    pub fn set_device_id(&mut self, id: DeviceId) {
        self.id = id;
    }

    pub fn open(node: &Path, id: DeviceId) -> io::Result<Self> {
        Ok(Self { file: open_node(node)?, id, timeout_ms: 20_000 })
    }
}

impl Target for SgDevice {
    fn device_id(&self) -> DeviceId {
        self.id
    }
}

impl ScsiTransport for SgDevice {
    fn raw_scsi(&mut self, cdb: &Cdb, buf: &mut [u8], sense: &mut [u8; 32]) -> Result<usize> {
        let (dir, len) = match cdb.data {
            DataDir::None => (SG_DXFER_NONE, 0usize),
            DataDir::In(n) => (SG_DXFER_FROM_DEV, n as usize),
            DataDir::Out(n) => (SG_DXFER_TO_DEV, n as usize),
        };
        if len > buf.len() || len > MAX_TRANSFER {
            return Err(Error::BadResponse("data phase larger than buffer or transfer limit"));
        }
        let cmd = cdb.as_slice();
        let mut hdr = SgIoHdr {
            interface_id: b'S' as libc::c_int,
            dxfer_direction: dir,
            cmd_len: cmd.len() as u8,
            mx_sb_len: sense.len() as u8,
            iovec_count: 0,
            dxfer_len: len as u32,
            dxferp: if len == 0 { std::ptr::null_mut() } else { buf.as_mut_ptr().cast() },
            cmdp: cmd.as_ptr(),
            sbp: sense.as_mut_ptr(),
            timeout: self.timeout_ms,
            flags: 0,
            pack_id: 0,
            usr_ptr: std::ptr::null_mut(),
            status: 0,
            masked_status: 0,
            msg_status: 0,
            sb_len_wr: 0,
            host_status: 0,
            driver_status: 0,
            resid: 0,
            duration: 0,
            info: 0,
        };
        // SAFETY: `hdr` is a correctly laid-out sg_io_hdr (repr(C), field order and types from <scsi/sg.h>). All
        // pointers it holds (cmd, buf, sense) refer to live buffers that outlive this synchronous ioctl, and their
        // lengths are the ones recorded in the header (`len <= buf.len()` checked above, sense is 32 bytes).
        let r = unsafe { libc::ioctl(self.file.as_raw_fd(), SG_IO as _, &mut hdr as *mut SgIoHdr) };
        if r < 0 {
            return Err(Error::Os(io::Error::last_os_error().raw_os_error().unwrap_or(-1)));
        }
        let moved = len.saturating_sub(hdr.resid.max(0) as usize).min(len);
        if hdr.info & SG_INFO_OK_MASK != 0 {
            // CHECK CONDITION with sense: SAT returns ATA registers in sense data with CK_COND set, so a check
            // condition carrying an ATA status descriptor is not a failure.
            let si = dv_proto::scsi::sense::parse(&sense[..(hdr.sb_len_wr as usize).min(32)]);
            if dv_proto::scsi::sense::ata_status_from_descriptor(sense).is_some() {
                return Ok(moved);
            }
            if hdr.host_status != 0 || hdr.driver_status & 0x0F != 0 && si.is_none() {
                return Err(Error::Os(-(hdr.host_status as i32)));
            }
            let s = si.unwrap_or_default();
            return Err(Error::Device { a: s.key, b: s.asc, c: s.ascq as u16 });
        }
        Ok(moved)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// NVMe admin

/// `_IOWR('N', 0x41, struct nvme_admin_cmd)`, sizeof = 72.
const NVME_IOCTL_ADMIN_CMD: libc::c_ulong = 0xC048_4E41;

#[repr(C)]
#[derive(Default)]
struct NvmeAdminCmd {
    opcode: u8,
    flags: u8,
    rsvd1: u16,
    nsid: u32,
    cdw2: u32,
    cdw3: u32,
    metadata: u64,
    addr: u64,
    metadata_len: u32,
    data_len: u32,
    cdw10: u32,
    cdw11: u32,
    cdw12: u32,
    cdw13: u32,
    cdw14: u32,
    cdw15: u32,
    timeout_ms: u32,
    result: u32,
}

const _: () = assert!(core::mem::size_of::<NvmeAdminCmd>() == 72);

/// NVMe admin transport on the controller character device `/dev/nvmeX`.
#[derive(Debug)]
pub struct NvmeDevice {
    file: File,
    id: DeviceId,
    pub timeout_ms: u32,
}

impl NvmeDevice {
    pub fn set_device_id(&mut self, id: DeviceId) {
        self.id = id;
    }

    pub fn open(controller: &Path, id: DeviceId) -> io::Result<Self> {
        Ok(Self { file: open_node(controller)?, id, timeout_ms: 20_000 })
    }
}

impl Target for NvmeDevice {
    fn device_id(&self) -> DeviceId {
        self.id
    }
}

impl NvmeTransport for NvmeDevice {
    fn raw_nvme(&mut self, cmd: &AdminCommand, buf: &mut [u8]) -> Result<(Completion, usize)> {
        let len = match cmd.data {
            DataDir::None => 0usize,
            DataDir::In(n) | DataDir::Out(n) => n as usize,
        };
        if len > buf.len() || len > MAX_TRANSFER {
            return Err(Error::BadResponse("data phase larger than buffer or transfer limit"));
        }
        let mut c = NvmeAdminCmd {
            opcode: cmd.opcode,
            nsid: cmd.nsid,
            addr: if len == 0 { 0 } else { buf.as_mut_ptr() as u64 },
            data_len: len as u32,
            cdw10: cmd.cdw10,
            cdw11: cmd.cdw11,
            cdw12: cmd.cdw12,
            cdw13: cmd.cdw13,
            cdw14: cmd.cdw14,
            cdw15: cmd.cdw15,
            timeout_ms: self.timeout_ms,
            ..Default::default()
        };
        // SAFETY: `c` matches struct nvme_admin_cmd from <linux/nvme_ioctl.h> (size asserted above). `addr` points to
        // `buf`, which is at least `data_len` bytes and stays alive and exclusively borrowed for this synchronous call.
        let r = unsafe { libc::ioctl(self.file.as_raw_fd(), NVME_IOCTL_ADMIN_CMD as _, &mut c as *mut NvmeAdminCmd) };
        if r < 0 {
            return Err(Error::Os(io::Error::last_os_error().raw_os_error().unwrap_or(-1)));
        }
        // A positive return value is the NVMe status field.
        let status = r as u16;
        if status != 0 {
            return Err(Error::Device { a: (status >> 8) as u8 & 0x7, b: status as u8, c: status });
        }
        Ok((Completion { dw0: c.result, status: 0 }, len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_fake_sysfs() {
        let root = std::env::temp_dir().join(format!("dvg-sysfs-{}", std::process::id()));
        let blk = root.join("block");
        let mk = |name: &str, size: &str, rot: &str, model: &str| {
            let d = blk.join(name);
            fs::create_dir_all(d.join("device")).unwrap();
            fs::create_dir_all(d.join("queue")).unwrap();
            fs::write(d.join("size"), size).unwrap();
            fs::write(d.join("removable"), "0").unwrap();
            fs::write(d.join("queue/rotational"), rot).unwrap();
            fs::write(d.join("device/model"), model).unwrap();
        };
        mk("sda", "1953525168\n", "1\n", "WDC WD10EZEX\n");
        assert!(!enumerate_in(&blk, Path::new("/dev")).unwrap()[0].suspended, "without power management");
        fs::create_dir_all(blk.join("sda/device/power")).unwrap();
        for (state, suspended) in [("active", false), ("suspended", true)] {
            fs::write(blk.join("sda/device/power/runtime_status"), format!("{state}\n")).unwrap();
            assert_eq!(enumerate_in(&blk, Path::new("/dev")).unwrap()[0].suspended, suspended, "{state}");
        }
        mk("nvme0n1", "1000215216\n", "0\n", "Samsung SSD 970 EVO Plus 500GB\n");
        fs::create_dir_all(blk.join("loop0")).unwrap();
        fs::write(blk.join("nvme0n1/nsid"), "7\n").unwrap();
        // A virtio disk: no model file, the PCI vendor id as vendor, the serial beside the disk, rotational 1.
        mk("vda", "2097152
", "1
", "");
        fs::remove_file(blk.join("vda/device/model")).unwrap();
        fs::write(blk.join("vda/device/vendor"), "0x1af4
").unwrap();
        fs::write(blk.join("vda/serial"), "FAKE-VIRTIO-01
").unwrap();
        mk("xvdb", "4194304
", "1
", "");
        // A multipath path device is hidden; ordinary disks carry the same attribute with 0.
        mk("nvme0c0n1", "1000215216\n", "0\n", "Samsung SSD 970 EVO Plus 500GB\n");
        fs::write(blk.join("nvme0c0n1/hidden"), "1\n").unwrap();
        fs::write(blk.join("nvme0n1/hidden"), "0\n").unwrap();
        let devs = enumerate_in(&blk, Path::new("/dev")).unwrap();
        assert_eq!(devs.len(), 4);
        let vda = devs.iter().find(|d| d.name == "vda").unwrap();
        assert_eq!((vda.kind, vda.model.as_str(), vda.vendor.as_str(), vda.serial.as_str()), (DevKind::Virtual, "Virtio disk", "", "FAKE-VIRTIO-01"));
        assert_eq!((vda.rotational, vda.size_bytes, vda.command_node.clone()), (None, 2097152 * 512, PathBuf::from("/dev/vda")));
        let xvdb = devs.iter().find(|d| d.name == "xvdb").unwrap();
        assert_eq!((xvdb.kind, xvdb.model.as_str()), (DevKind::Virtual, "Xen virtual disk"));
        let devs: Vec<_> = devs.into_iter().filter(|d| d.kind != DevKind::Virtual).collect();
        assert_eq!(devs[0].name, "nvme0n1");
        assert_eq!(devs[0].nsid, Some(7));
        assert_eq!(devs[0].command_node, PathBuf::from("/dev/nvme0"));
        assert_eq!(devs[1].size_bytes, 1953525168 * 512);
        assert_eq!(devs[1].rotational, Some(true));
        fs::remove_dir_all(root).ok();
    }
}
