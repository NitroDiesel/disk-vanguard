//! Detection: platform enumeration, transport probing, and reading identity + health into `dv_core::Drive`.
//!
//! [`detect_all`] is read-only end to end: it sends only commands `dv-safety` classifies as read-only and never holds
//! a capability.

pub mod block;
pub mod control;
pub mod read;
pub mod writer;

pub use block::{open_reader, BlockRead};
pub use control::{open_control, Control, SelfTest, SelfTestStatus};
pub use read::{read_ata, read_nvme, read_scsi, spun_down, ReadError};
pub use writer::{open_writer, SectorIo, Writer};
use dv_core::Drive;

/// Seconds east of UTC on this machine right now, for showing timestamps in local time. 0 when unknown.
pub fn utc_offset_seconds() -> i32 {
    #[cfg(windows)]
    return dv_win::clock::utc_offset_seconds();
    #[cfg(target_os = "linux")]
    return dv_linux::clock::utc_offset_seconds();
    #[cfg(not(any(windows, target_os = "linux")))]
    0
}

/// Whether the operating system sends TRIM to SSDs. On Windows, the NTFS delete-notification setting. On Linux, an
/// enabled fstrim timer or a file system mounted with `discard`; "off" is reported only under systemd, where the
/// timer is the usual mechanism, because other systems may trim from cron. `None` when unknown.
pub fn os_trim_enabled() -> Option<bool> {
    #[cfg(windows)]
    return dv_win::clock::os_trim_enabled();
    #[cfg(target_os = "linux")]
    return linux_trim(
        &std::fs::read_to_string("/proc/mounts").unwrap_or_default(),
        LINUX_FSTRIM_TIMER_LINKS.iter().any(|p| std::path::Path::new(p).exists()),
        std::path::Path::new("/run/systemd/system").exists(),
    );
    #[cfg(not(any(windows, target_os = "linux")))]
    None
}

/// Where `systemctl enable fstrim.timer` (or a distribution preset) leaves its link.
#[cfg(target_os = "linux")]
const LINUX_FSTRIM_TIMER_LINKS: [&str; 3] = [
    "/etc/systemd/system/timers.target.wants/fstrim.timer",
    "/usr/lib/systemd/system/timers.target.wants/fstrim.timer",
    "/lib/systemd/system/timers.target.wants/fstrim.timer",
];

/// Linux TRIM state from the mount table, whether the fstrim timer is enabled, and whether systemd is running.
#[cfg(any(test, target_os = "linux"))]
fn linux_trim(mounts: &str, timer_enabled: bool, systemd: bool) -> Option<bool> {
    let discard_mount = mounts.lines().any(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        f.len() >= 4 && f[0].starts_with("/dev/") && f[3].split(',').any(|o| o == "discard" || o.starts_with("discard="))
    });
    if timer_enabled || discard_mount {
        Some(true)
    } else if systemd {
        Some(false)
    } else {
        None
    }
}

/// One drive found on this machine.
#[derive(Debug, Clone)]
pub struct Detected {
    /// OS-level index (`PhysicalDriveN` on Windows, sorted position on Linux).
    pub index: u32,
    /// Device path used.
    pub path: String,
    /// Transport that produced the data ("nvme", "ata-pt", "smart-ioctl", "sat", "scsi", "descriptor").
    pub via: &'static str,
    pub drive: Drive,
    /// Problems met while reading (the drive is still listed with what was available).
    pub notes: Vec<String>,
    /// Names this place on this system together with the device in it, from what the system knows without asking the
    /// drive. A disk that is asleep has only this to be recognised by.
    pub slot: u64,
}

/// The note on a disk that was asleep and therefore not read.
pub const ASLEEP: &str = dv_compat::ASLEEP;

impl Detected {
    /// The disk was asleep and left alone: `drive` holds what the system knows, without health or temperature.
    pub fn asleep(&self) -> bool {
        self.notes.iter().any(|n| n == ASLEEP)
    }
}

/// [`Detected::slot`] for a path and what the system says about the device there.
fn slot(path: &str, device: &[&str]) -> u64 {
    dv_core::device_id(path, &device.join("\n")).0
}

/// Whether to leave a disk alone. `off`: the system itself has powered it down. `platters`: whether it has any, if
/// the system knows. Only a powered disk that may have platters is asked, with `ask`: is it spun down?
#[cfg(any(windows, target_os = "linux", test))]
fn leave_alone(off: bool, platters: Option<bool>, ask: impl FnOnce() -> Option<bool>) -> bool {
    platters != Some(false) && (off || ask() == Some(true))
}

#[cfg(windows)]
mod platform {
    use super::*;
    use dv_core::{BusKind, Identity, MediaKind, SmartSource};
    use dv_safety::DeviceId;
    use dv_win::power::Glance;
    use dv_win::{probe, Access, AtaPassThrough, BusType, DeviceDescriptor, DeviceHandle, DriveInfo, ScsiPassThrough};

    fn bus_kind(b: BusType) -> BusKind {
        match b {
            BusType::Nvme => BusKind::Nvme,
            BusType::Sata => BusKind::Sata,
            BusType::Ata | BusType::Atapi => BusKind::Ata,
            BusType::Usb => BusKind::Usb,
            BusType::Sas => BusKind::Sas,
            BusType::Scsi | BusType::Raid | BusType::Fibre | BusType::Iscsi => BusKind::Scsi,
            BusType::Sd | BusType::Mmc => BusKind::Mmc,
            _ => BusKind::Unknown,
        }
    }

    /// Identity from the storage descriptor alone, for drives no pass-through reaches.
    fn from_descriptor(d: &DeviceDescriptor, size_bytes: Option<u64>) -> Drive {
        let mut model = d.vendor.clone();
        if !model.is_empty() && !d.product.is_empty() {
            model.push(' ');
        }
        model.push_str(&d.product);
        let identity = Identity {
            model,
            serial: d.serial.trim_end_matches('.').to_string(),
            firmware: d.revision.clone(),
            capacity_bytes: size_bytes.unwrap_or(0),
            bus: bus_kind(d.bus_type),
            media: if d.bus_type == BusType::Nvme { MediaKind::Nvme } else { MediaKind::Unknown },
            rpm: None,
            trim: None,
        };
        Drive::new(identity, SmartSource::None)
    }

    fn slot_of(path: &str, d: &DeviceDescriptor) -> u64 {
        slot(path, &[&d.vendor, &d.product, &d.serial])
    }

    /// Whether to leave the disk alone. Nothing here wakes it: Windows answers the first two questions itself, and
    /// CHECK POWER MODE does not spin a disk up. No handle with read access is opened before.
    fn sleeping(index: u32, g: &Glance) -> bool {
        use BusType::*;
        if matches!(g.device.bus_type, Nvme | Sd | Mmc | Ufs | Scm | Virtual | FileBackedVirtual | Spaces | Iscsi) {
            return false;
        }
        let off = g.powered_down();
        leave_alone(off, g.seek_penalty(), || {
            let open = || DeviceHandle::physical_drive(index, Access::ReadWrite).ok();
            let tmp = DeviceId(0x5EED_0000_0000_0000 | u64::from(index));
            open().and_then(|h| spun_down(&mut AtaPassThrough::new(h, tmp)))
                .or_else(|| open().and_then(|h| spun_down(&mut dv_transport::SatOverScsi(ScsiPassThrough::new(h, tmp)))))
        })
    }

    pub fn detect(may_sleep: &dyn Fn(u64) -> bool) -> Vec<Detected> {
        let mut v: Vec<Detected> = (0..dv_win::enumerate::MAX_PHYSICAL_DRIVES).filter_map(|index| {
            let g = Glance::at(index)?;
            let slot = slot_of(g.path(), &g.device);
            if may_sleep(slot) && sleeping(index, &g) {
                return Some(Detected { index, path: g.path().to_owned(), via: "descriptor", drive: from_descriptor(&g.device, None), notes: vec![ASLEEP.into()], slot });
            }
            drop(g);
            dv_win::enumerate::drive_info(index).map(detect_one)
        }).collect();
        // SATA members of Intel RST / AMD RAID volumes, reachable only through CSMI. Drives already listed through
        // a per-disk path (same serial) are skipped; the rest join the RAID group (indices from 1500).
        for (k, mut c) in dv_win::csmi::enumerate().into_iter().enumerate() {
            let path = c.location();
            let slot = slot(&path, &[]);
            if may_sleep(slot) && spun_down(&mut c) == Some(true) {
                // Nothing names this disk, so only a monitor that saw it awake knows which one it is.
                let drive = Drive::new(Identity::default(), SmartSource::None);
                v.push(Detected { index: 1500 + k as u32, path, via: "csmi", drive, notes: vec![ASLEEP.into()], slot });
                continue;
            }
            let Ok(drive) = read_ata(&mut c, None) else { continue };
            let serial = drive.identity.serial.trim();
            if drive.identity.model.trim().is_empty() || (!serial.is_empty() && v.iter().any(|d| d.drive.identity.serial.trim() == serial)) {
                continue;
            }
            c.set_device_id(drive.id);
            v.push(Detected { index: 1500 + k as u32, path, via: "csmi", drive, notes: vec!["RAID member, reached through the RAID driver's CSMI interface".into()], slot });
        }
        // NVMe members of Intel RST / VROC volumes (indices from 1600).
        for (k, mut r) in dv_win::rstnvme::enumerate().into_iter().enumerate() {
            let path = r.location();
            let Ok(drive) = read_nvme(&mut r, None) else { continue };
            let serial = drive.identity.serial.trim();
            if drive.identity.model.trim().is_empty() || (!serial.is_empty() && v.iter().any(|d| d.drive.identity.serial.trim() == serial)) {
                continue;
            }
            r.set_device_id(drive.id);
            v.push(Detected { index: 1600 + k as u32, slot: slot(&path, &[]), path, via: "rst-nvme", drive, notes: vec!["NVMe RAID member, reached through the Intel RST pass-through".into()] });
        }
        v
    }

    pub(super) fn detect_one(info: DriveInfo) -> Detected {
        let mut notes = Vec::new();
        let mut set = probe(info.index, info.device.bus_type);
        let out = |via: &'static str, r: Result<Drive, ReadError>, notes: &mut Vec<String>| match r {
            Ok(mut d) => {
                if d.identity.capacity_bytes == 0 {
                    d.identity.capacity_bytes = info.size_bytes.unwrap_or(0);
                }
                if d.identity.bus == BusKind::Sata && info.device.bus_type == BusType::Usb {
                    d.identity.bus = BusKind::Usb;
                }
                Some((via, d))
            }
            Err(e) => {
                notes.push(format!("{via}: {e}"));
                None
            }
        };
        let identify = core::mem::take(&mut set.identify);
        let found = if let Some(t) = set.nvme.as_mut() {
            out("nvme", read_nvme(t, Some(&identify)), &mut notes)
        } else if let Some(t) = set.ata.as_mut() {
            out("ata-pt", read_ata(t, Some(&identify)), &mut notes)
        } else if let Some(t) = set.smart.as_mut() {
            out("smart-ioctl", read_ata(t, Some(&identify)), &mut notes)
        } else if let Some(t) = set.sat.as_mut() {
            out("sat", read_ata(t, Some(&identify)), &mut notes)
        } else if let Some(t) = set.usb_nvme.as_mut() {
            out("usb-nvme", read_nvme(t, Some(&identify)), &mut notes)
        } else if let Some(t) = set.usb_ata.as_mut() {
            let via = t.bridge.via();
            out(via, read_ata(t, Some(&identify)), &mut notes)
        } else if let Some(t) = set.scsi.as_mut() {
            out("scsi", read_scsi(t), &mut notes)
        } else {
            notes.push(if elevated() { "no pass-through transport answered".into() } else { "no pass-through transport answered (run as Administrator for SMART data)".into() });
            None
        };
        // Extended compatibility backend: only when the native engine got nothing and smartmontools is installed.
        let found = found.or_else(|| {
            let c = dv_compat::Compat::locate()?;
            match c.read(&dv_compat::Compat::device_for(info.index, None), None) {
                Ok(d) => Some(("compat", d)),
                Err(e) => {
                    notes.push(compat_note(e));
                    None
                }
            }
        });
        let (via, drive) = found.unwrap_or(("descriptor", from_descriptor(&info.device, info.size_bytes)));
        set.set_device_id(drive.id);
        Detected { index: info.index, slot: slot_of(&info.path, &info.device), path: info.path, via, drive, notes }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use dv_core::{Identity, MediaKind, SmartSource};
    use dv_linux::{enumerate, DevKind, NvmeDevice, SgDevice};
    use dv_safety::DeviceId;
    use dv_transport::SatOverScsi;

    fn slot_of(dev: &dv_linux::BlockDevice) -> u64 {
        slot(&dev.name, &[&dev.vendor, &dev.model, &dev.serial])
    }

    /// Whether to leave the disk alone. Nothing here wakes it: the kernel answers the first two questions from sysfs,
    /// and CHECK POWER MODE does not spin a disk up. A disk the kernel itself suspended is not opened at all, because
    /// any command would resume it.
    fn sleeping(i: usize, dev: &dv_linux::BlockDevice) -> bool {
        dev.kind == DevKind::Scsi && leave_alone(dev.suspended, dev.rotational, || {
            spun_down(&mut SatOverScsi(SgDevice::open(&dev.command_node, DeviceId(0x5EED_0000_0000_0000 | i as u64)).ok()?))
        })
    }

    pub fn detect(may_sleep: &dyn Fn(u64) -> bool) -> Vec<Detected> {
        let Ok(devs) = enumerate() else { return Vec::new() };
        devs.iter().enumerate().map(|(i, dev)| {
            let slot = slot_of(dev);
            if may_sleep(slot) && sleeping(i, dev) {
                let drive = Drive::new(identity(dev), SmartSource::None);
                return Detected { index: i as u32, path: format!("/dev/{}", dev.name), via: "sysfs", drive, notes: vec![ASLEEP.into()], slot };
            }
            detect_one(i, dev)
        }).collect()
    }

    /// Identity from sysfs alone.
    fn identity(dev: &dv_linux::BlockDevice) -> Identity {
        Identity {
            model: format!("{} {}", dev.vendor, dev.model).trim().to_string(),
            serial: dev.serial.clone(),
            firmware: String::new(),
            capacity_bytes: dev.size_bytes,
            bus: dv_core::BusKind::Unknown,
            media: match (dev.kind, dev.rotational) {
                (DevKind::Nvme, _) => MediaKind::Nvme,
                (_, Some(true)) => MediaKind::Hdd,
                (_, Some(false)) => MediaKind::Ssd,
                _ => MediaKind::Unknown,
            },
            rpm: None,
            trim: None,
        }
    }

    pub(super) fn detect_one(i: usize, dev: &dv_linux::BlockDevice) -> Detected {
        let tmp = DeviceId(0x5EED_0000_0000_0000 | i as u64);
        let mut notes = Vec::new();
        let res = match dev.kind {
            DevKind::Nvme => NvmeDevice::open(&dev.command_node, tmp)
                .map_err(|e| notes.push(format!("open: {e}")))
                .ok()
                .and_then(|mut t| read::read_nvme_namespace(&mut t, None, dev.nsid).map_err(|e| notes.push(e.to_string())).ok())
                .map(|d| ("nvme", d)),
            DevKind::Virtual => {
                notes.push("virtual disk: the hypervisor does not pass S.M.A.R.T. data through".into());
                None
            }
            DevKind::Scsi | DevKind::Mmc => SgDevice::open(&dev.command_node, tmp)
                .map_err(|e| notes.push(format!("open: {e}")))
                .ok()
                .and_then(|t| {
                    let mut sat = SatOverScsi(t);
                    match read_ata(&mut sat, None) {
                        Ok(d) => Some(("sat", d)),
                        Err(e) => {
                            notes.push(format!("sat: {e}"));
                            // NVMe SSD in a USB enclosure: try the bridge vendor commands (read-only).
                            let mut inner = sat.0;
                            for bridge in [dv_proto::usb::NvmeBridge::ASMedia, dv_proto::usb::NvmeBridge::Realtek, dv_proto::usb::NvmeBridge::JMicron] {
                                let mut b = dv_transport::NvmeOverUsb { inner, bridge };
                                if let Ok(d) = read_nvme(&mut b, None)
                                    && !d.identity.model.is_empty() {
                                        return Some(("usb-nvme", d));
                                }
                                inner = b.inner;
                            }
                            // Legacy USB-to-ATA bridges that predate SAT; only for USB-attached devices.
                            if dev.usb {
                                for bridge in dv_proto::usb::AtaBridge::ALL {
                                    let mut b = dv_transport::AtaOverUsb { inner, bridge };
                                    if let Ok(d) = read_ata(&mut b, None) {
                                        return Some((bridge.via(), d));
                                    }
                                    inner = b.inner;
                                }
                            }
                            read_scsi(&mut inner).map_err(|e| notes.push(e.to_string())).ok().map(|d| ("scsi", d))
                        }
                    }
                }),
        };
        let res = res.or_else(|| {
            if dev.kind == DevKind::Virtual {
                return None;
            }
            let c = dv_compat::Compat::locate()?;
            c.read(&dev.command_node.display().to_string(), None).map_err(|e| notes.push(compat_note(e))).ok().map(|d| ("compat", d))
        });
        let (via, drive) = res.unwrap_or_else(|| ("sysfs", Drive::new(identity(dev), SmartSource::None)));
        let mut drive = drive;
        if dev.kind == DevKind::Nvme {
            drive.set_namespace(dev.nsid, dev.size_bytes);
        }
        Detected { index: i as u32, path: format!("/dev/{}", dev.name), via, drive, notes, slot: slot_of(dev) }
    }
}

/// macOS, FreeBSD and other systems without a native backend: detection goes entirely through an installed
/// smartmontools (read-only options, validated device names). This is how GSmartControl works everywhere.
#[cfg(not(any(windows, target_os = "linux")))]
mod platform {
    use super::*;
    /// `may_sleep` makes no difference: the backend never wakes a disk.
    pub fn detect(_: &dyn Fn(u64) -> bool) -> Vec<Detected> {
        let Some(c) = dv_compat::Compat::locate() else { return Vec::new() };
        let Ok(devs) = c.scan() else { return Vec::new() };
        devs.iter()
            .enumerate()
            .filter_map(|(i, dev)| {
                let (drive, notes) = match c.read(&dev.name, Some(&dev.dev_type)) {
                    Ok(d) => (d, Vec::new()),
                    Err(e) if e == ASLEEP => (nameless(&dev.name), vec![e]),
                    Err(_) => return None,
                };
                Some(Detected { index: i as u32, slot: slot(&dev.name, &[]), path: dev.name.clone(), via: "compat", drive, notes })
            })
            .collect()
    }
}

/// How a failure of the extended compatibility backend is noted. "Asleep" stays recognisable.
#[cfg(any(windows, target_os = "linux"))]
fn compat_note(e: String) -> String {
    if e == ASLEEP { e } else { format!("compat: {e}") }
}

/// Whether this process has the rights raw drive access needs: Administrator on Windows, root on Linux. Always
/// `false` elsewhere (those systems go through smartctl, which has its own rules).
pub fn elevated() -> bool {
    #[cfg(windows)]
    {
        dv_win::elevation::is_elevated()
    }
    #[cfg(target_os = "linux")]
    {
        dv_linux::is_root()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        false
    }
}

/// The PCI Express link of a drive's controller, as text ("PCIe 3.0 x4"): (negotiated, highest supported). `None` for
/// drives not attached through PCI Express. Read-only: Configuration Manager on Windows, sysfs on Linux.
pub fn pcie_link(d: &Detected) -> Option<(String, String)> {
    #[cfg(windows)]
    {
        let (cur, max) = dv_win::pcie::disk_link(d.index)?;
        Some((dv_win::pcie::link_text(cur), dv_win::pcie::link_text(max)))
    }
    #[cfg(target_os = "linux")]
    {
        // Native namespace paths resolve to the PCI function via /sys/block/<name>/device/device.
        // Keep controller paths working for older snapshots as well.
        let name = std::path::Path::new(&d.path).file_name()?.to_str()?;
        let pci = if name.strip_prefix("nvme").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
            std::path::Path::new("/sys/class/nvme").join(name).join("device")
        } else {
            std::path::Path::new("/sys/block").join(name).join("device/device")
        };
        let read = |f: &str| std::fs::read_to_string(pci.join(f)).ok().map(|s| s.trim().to_string());
        let link = |speed: Option<String>, width: Option<String>| linux_link_text(&speed?, &width?);
        Some((link(read("current_link_speed"), read("current_link_width"))?, link(read("max_link_speed"), read("max_link_width"))?))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = d;
        None
    }
}

/// "8.0 GT/s PCIe" and "4" from sysfs as "PCIe 3.0 x4".
#[cfg(any(test, target_os = "linux"))]
fn linux_link_text(speed: &str, width: &str) -> Option<String> {
    let gts: f32 = speed.split_whitespace().next()?.parse().ok()?;
    let version = match gts {
        x if x < 3.0 => "1.0",
        x if x < 6.0 => "2.0",
        x if x < 12.0 => "3.0",
        x if x < 24.0 => "4.0",
        x if x < 48.0 => "5.0",
        _ => "6.0",
    };
    let lanes: u32 = width.trim().parse().ok().filter(|l| *l > 0)?;
    Some(format!("PCIe {version} x{lanes}"))
}

#[cfg(test)]
mod pcie_tests {
    #[test]
    fn linux_sysfs_link_text() {
        assert_eq!(super::linux_link_text("8.0 GT/s PCIe", "4").as_deref(), Some("PCIe 3.0 x4"));
        assert_eq!(super::linux_link_text("16.0 GT/s PCIe", "2").as_deref(), Some("PCIe 4.0 x2"));
        assert_eq!(super::linux_link_text("Unknown", "4"), None);
        assert_eq!(super::linux_link_text("8.0 GT/s PCIe", "0"), None);
    }
}

/// A mounted volume, for the partitions list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// `C:` on Windows.
    pub name: String,
    pub label: String,
    pub total: u64,
    pub free: u64,
    /// Drive indices (as in [`Detected::index`]) the volume lives on.
    pub disks: Vec<u32>,
    /// File system ("NTFS", "ext4"); empty when unknown.
    pub fs: String,
    /// Volume serial number (Windows).
    pub serial: Option<u32>,
    /// Allocation unit size in bytes; 0 when unknown.
    pub cluster_bytes: u64,
    /// Where the partition sits on its disk, when known.
    pub partition: Option<Partition>,
}

/// A volume's partition: table style ("GPT", "MBR"; empty when unknown), number, start and length in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    pub style: &'static str,
    pub number: Option<u32>,
    pub start: Option<u64>,
    pub length: u64,
}

/// Mounted volumes with size and free space: lettered volumes on Windows, mounted block-device filesystems on Linux.
pub fn volumes() -> Vec<Volume> {
    #[cfg(windows)]
    {
        dv_win::volumes::lettered()
            .into_iter()
            .map(|v| Volume {
                name: format!("{}:", v.letter),
                label: v.label,
                total: v.total,
                free: v.free,
                disks: v.disks,
                fs: v.fs,
                serial: v.serial,
                cluster_bytes: v.cluster_bytes,
                partition: v.partition.map(|p| Partition { style: p.style, number: Some(p.number), start: Some(p.start), length: p.length }),
            })
            .collect()
    }
    #[cfg(target_os = "linux")]
    {
        // Drive indices follow dv_linux::enumerate() order, as in detect_all.
        let disks: Vec<String> = dv_linux::enumerate().map(|v| v.into_iter().map(|d| d.name).collect()).unwrap_or_default();
        dv_linux::volumes::mounted()
            .into_iter()
            .map(|m| Volume {
                disks: m.disk.as_ref().and_then(|n| disks.iter().position(|d| d == n)).map(|i| vec![i as u32]).unwrap_or_default(),
                label: m.device,
                name: m.mount,
                total: m.total,
                free: m.free,
                fs: m.fs,
                serial: None,
                cluster_bytes: m.block_size,
                partition: m.length.map(|length| Partition { style: "", number: None, start: m.start, length }),
            })
            .collect()
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        Vec::new()
    }
}

/// What the user types to confirm a state-changing or destructive command on `d`: its serial number, or, for drives
/// that report none (virtual disks, some USB sticks and card readers), `DRIVE<index>-<MiB>MB`, which names this
/// drive number and size together.
pub fn confirmation_token(d: &Detected) -> String {
    confirmation_token_for(d.index, &d.drive)
}

/// [`confirmation_token`] for drive number `index`.
pub fn confirmation_token_for(index: u32, drive: &Drive) -> String {
    let s = drive.identity.serial.trim();
    if s.is_empty() { format!("DRIVE{index}-{}MB", drive.identity.capacity_bytes >> 20) } else { s.to_string() }
}

/// A drive of which only the device name is known.
fn nameless(name: &str) -> Drive {
    Drive::new(dv_core::Identity { model: name.into(), ..Default::default() }, dv_core::SmartSource::None)
}

/// Reads every disk of a NAS or Linux server over SSH (remote smartmontools, read-only; see `dv_compat::remote`).
/// Remote drives are numbered from 2000 + 100 × `host_pos`, so they never collide with local drives or RAID members
/// (1000+). A disk that cannot be read is still listed, with the reason in `notes` and no serial. The remote side leaves
/// sleeping disks alone; those have the note [`ASLEEP`].
pub fn detect_remote(target: &str, sudo: bool, host_pos: u32) -> Result<Vec<Detected>, String> {
    let r = dv_compat::remote::Remote::new(target, sudo)?;
    let devs = r.scan()?;
    if devs.is_empty() {
        return Err(format!("{} reported no disks (try sudo)", r.host()));
    }
    let mut v: Vec<Detected> = devs
        .iter()
        .enumerate()
        .map(|(i, dev)| {
            let index = 2000 + host_pos * 100 + i as u32;
            let path = format!("ssh://{}{}", r.host(), dev.name);
            let slot = slot(&path, &[]);
            match r.read(dev) {
                Ok(drive) => Detected { index, path, via: "ssh", drive, notes: Vec::new(), slot },
                Err(e) => Detected { index, path, via: "ssh", drive: nameless(&dev.name), notes: vec![e], slot },
            }
        })
        .collect();
    apply_drivedb(&mut v);
    Ok(v)
}

/// Adds per-model names, family, power-on unit and firmware warnings from an installed smartmontools drive database
/// to the ATA drives in `v`. The database is loaded only when there is an ATA drive, and dropped on return.
pub fn apply_drivedb(v: &mut [Detected]) {
    if !v.iter().any(|d| matches!(d.drive.smart, dv_core::SmartSource::Ata(_))) {
        return;
    }
    if let Some(db) = dv_compat::drivedb::DriveDb::load() {
        apply_drivedb_with(v, &db);
    }
}

/// [`apply_drivedb`] with a database already loaded.
pub fn apply_drivedb_with(v: &mut [Detected], db: &dv_compat::drivedb::DriveDb) {
    for d in v.iter_mut().filter(|d| matches!(d.drive.smart, dv_core::SmartSource::Ata(_)) && d.drive.db.is_none()) {
        if let Some(m) = db.lookup(&d.drive.identity.model, &d.drive.identity.firmware, d.drive.is_ssd()) {
            if !m.info.warning.is_empty() {
                d.notes.push(format!("Drive database warning: {}", m.info.warning));
            }
            d.drive.set_db(m.info, m.power_on);
        }
    }
}

/// Finds every drive and reads its identity and health (read-only). Hardware RAID members reported by an
/// installed vendor tool are appended with indices from 1000.
pub fn detect_all() -> Vec<Detected> {
    detect(&|_| false)
}

/// [`detect_all`], except that hard disks which are asleep are left alone where `may_sleep` allows it for their
/// [`Detected::slot`]. They are still listed, see [`Detected::asleep`]. Members of a hardware RAID are always read: the
/// vendor's tool gets their data from the controller.
pub fn detect(may_sleep: &dyn Fn(u64) -> bool) -> Vec<Detected> {
    let mut v = platform::detect(may_sleep);
    for (i, m) in dv_raid::scan().into_iter().enumerate() {
        v.push(Detected { index: 1000 + i as u32, slot: slot(&m.location, &[]), path: m.location.clone(), via: m.tool, drive: m.to_drive(), notes: vec![format!("RAID member, state {}", m.state)] });
    }
    apply_drivedb(&mut v);
    v
}

#[cfg(test)]
mod linux_trim_tests {
    use super::linux_trim;

    #[test]
    fn timer_or_discard_mount_means_trim_is_on() {
        let plain = "/dev/nvme0n1p2 / ext4 rw,relatime 0 0\nproc /proc proc rw 0 0\n";
        let discard = "/dev/sda1 /data ext4 rw,relatime,discard 0 0\n";
        let btrfs = "/dev/nvme0n1p3 /home btrfs rw,ssd,discard=async,space_cache=v2 0 0\n";
        assert_eq!(linux_trim(plain, true, true), Some(true));
        assert_eq!(linux_trim(discard, false, true), Some(true));
        assert_eq!(linux_trim(btrfs, false, false), Some(true));
        assert_eq!(linux_trim(plain, false, true), Some(false), "systemd without the timer");
        assert_eq!(linux_trim(plain, false, false), None, "no systemd: may trim from cron");
        assert_eq!(linux_trim("tmpfs /tmp tmpfs rw,discard 0 0\n", false, true), Some(false), "only real devices count");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_core::{BusKind, Identity, MediaKind, SmartSource};
    use dv_proto::ata::smart_data::SmartData;

    fn ata_drive(model: &str, fw: &str) -> Drive {
        // Attribute 9 (power-on) with raw 600 and attribute 240 with raw 5.
        let mut b = [0u8; 512];
        b[2] = 9;
        b[7..9].copy_from_slice(&600u16.to_le_bytes());
        b[14] = 240;
        b[19] = 5;
        let smart = SmartSource::Ata(SmartData::parse(&b, None).unwrap());
        let id = Identity { model: model.into(), serial: "FAKE1".into(), firmware: fw.into(), capacity_bytes: 1, bus: BusKind::Sata, media: MediaKind::Hdd, rpm: Some(7200), trim: Some(false) };
        Drive::new(id, smart)
    }

    #[test]
    fn drive_database_names_units_and_warnings_apply_to_ata_drives() {
        let db = dv_compat::drivedb::DriveDb::parse(
            r#"x[] = {
  { "Example Family", "EXAMPLE HD[0-9]+", "", "Firmware X1 can lose data.", "-v 9,minutes -v 240,raw48,Head_Flying_Hours,HDD" },
};"#,
        );
        let mut v = vec![
            Detected { index: 0, path: "a".into(), via: "ata-pt", drive: ata_drive("EXAMPLE HD500", "X1"), notes: Vec::new(), slot: 0 },
            Detected { index: 1, path: "b".into(), via: "ata-pt", drive: ata_drive("OTHER DISK", "X1"), notes: Vec::new(), slot: 0 },
        ];
        assert_eq!(v[0].drive.power_on_hours, Some(600));
        apply_drivedb_with(&mut v, &db);

        let d = &v[0];
        assert_eq!(d.drive.db.as_ref().unwrap().family, "Example Family");
        assert_eq!(d.drive.attribute_name(240), "Head Flying Hours");
        assert_eq!(d.drive.power_on_hours, Some(10), "600 minutes");
        assert!(d.notes.iter().any(|n| n.contains("can lose data")));
        assert!(v[1].drive.db.is_none());
        assert_eq!(v[1].drive.power_on_hours, Some(600));
    }
}

#[cfg(test)]
mod asleep_tests {
    use super::*;

    #[test]
    fn only_a_disk_with_platters_that_stopped_is_left_alone() {
        let never = || panic!("asked a disk that should not be asked");
        for platters in [None, Some(true)] {
            assert!(leave_alone(true, platters, never), "powered down by the system: a question would wake it");
            assert!(leave_alone(false, platters, || Some(true)));
            assert!(!leave_alone(false, platters, || Some(false)), "awake");
            assert!(!leave_alone(false, platters, || None), "does not report a power mode");
        }
        assert!(!leave_alone(false, Some(false), never), "an SSD");
        assert!(!leave_alone(true, Some(false), never), "an SSD the system powered down");
    }

    #[test]
    fn a_slot_names_the_place_and_the_device() {
        let a = slot("sda", &["ATA", "Example HD", "FAKE-1"]);
        assert_eq!(a, slot("sda", &["ATA", "Example HD", "FAKE-1"]));
        assert_ne!(a, slot("sdb", &["ATA", "Example HD", "FAKE-1"]), "another place");
        assert_ne!(a, slot("sda", &["ATA", "Example HD", "FAKE-2"]), "another device in the same place");
    }

    #[test]
    fn the_compatibility_backend_reports_sleeping_disks_as_asleep() {
        let d = |notes| Detected { index: 0, path: "a".into(), via: "ssh", drive: nameless("/dev/sda"), notes, slot: 1 };
        assert!(d(vec!["sat: error".into(), compat_note(dv_compat::ASLEEP.into())]).asleep());
        assert!(!d(vec![compat_note("timed out".into())]).asleep());
        assert!(!d(vec![]).asleep());
    }
}
