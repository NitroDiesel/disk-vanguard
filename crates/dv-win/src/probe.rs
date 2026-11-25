//! Read-only probe: opens a physical drive and finds which transports answer IDENTIFY. Only IDENTIFY DEVICE,
//! SCSI INQUIRY and NVMe Identify Controller are sent, all classified read-only by `dv-safety`.

use dv_proto::ata::AtaCommand;
use dv_proto::nvme::AdminCommand;
use dv_proto::scsi::Cdb;
use dv_safety::DeviceId;
use dv_transport::{AtaTransport, NvmeTransport, SatOverScsi, ScsiTransport};

use crate::enumerate::BusType;
use crate::handle::{Access, DeviceHandle};
use crate::{AtaPassThrough, NvmeProtocolSpecific, ScsiPassThrough, SmartIoctl};

/// Transports that answered for one drive, best first. Each owns its own handle.
#[derive(Debug, Default)]
pub struct DriveHandleSet {
    pub nvme: Option<NvmeProtocolSpecific>,
    pub ata: Option<AtaPassThrough>,
    pub smart: Option<SmartIoctl>,
    pub sat: Option<SatOverScsi<ScsiPassThrough>>,
    pub scsi: Option<ScsiPassThrough>,
    /// NVMe drive behind a USB bridge (JMicron / ASMedia / Realtek).
    pub usb_nvme: Option<crate::UsbNvme>,
    /// ATA drive behind a legacy USB bridge that predates SAT (JMicron JM203xx, Cypress, Sunplus, ...).
    pub usb_ata: Option<dv_transport::AtaOverUsb<ScsiPassThrough>>,
    /// IDENTIFY DEVICE (ATA) or Identify Controller (NVMe) bytes from the probe, so callers need not resend.
    pub identify: Vec<u8>,
}

/// Which transports worked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Available {
    pub nvme: bool,
    pub ata: bool,
    pub smart: bool,
    pub sat: bool,
    pub scsi: bool,
    pub usb_nvme: bool,
    pub usb_ata: bool,
}

impl DriveHandleSet {
    pub fn available(&self) -> Available {
        Available {
            nvme: self.nvme.is_some(),
            ata: self.ata.is_some(),
            smart: self.smart.is_some(),
            sat: self.sat.is_some(),
            scsi: self.scsi.is_some(),
            usb_nvme: self.usb_nvme.is_some(),
            usb_ata: self.usb_ata.is_some(),
        }
    }
    /// Rebinds every transport to the drive's real identity once model/serial are known.
    pub fn set_device_id(&mut self, id: DeviceId) {
        if let Some(t) = &mut self.nvme {
            t.set_device_id(id);
        }
        if let Some(t) = &mut self.ata {
            t.set_device_id(id);
        }
        if let Some(t) = &mut self.smart {
            t.set_device_id(id);
        }
        if let Some(t) = &mut self.sat {
            t.0.set_device_id(id);
        }
        if let Some(t) = &mut self.scsi {
            t.set_device_id(id);
        }
        if let Some(t) = &mut self.usb_nvme {
            t.set_device_id(id);
        }
        if let Some(t) = &mut self.usb_ata {
            t.inner.set_device_id(id);
        }
    }
}

/// Probes `\\.\PhysicalDrive{index}` in the order that suits `bus`. Needs Administrator rights for any
/// pass-through; without them the returned set is empty.
pub fn probe(index: u32, bus: BusType) -> DriveHandleSet {
    // Until IDENTIFY tells us model/serial, bind to a per-index placeholder id (read-only commands only).
    let tmp = DeviceId(0x5EED_0000_0000_0000 | u64::from(index));
    let mut set = DriveHandleSet::default();
    let open = || DeviceHandle::physical_drive(index, Access::ReadWrite).ok();
    let mut buf = vec![0u8; 4096];

    if bus == BusType::Nvme
        && let Some(h) = open() {
            let mut t = NvmeProtocolSpecific::new(h, tmp);
            if t.send_nvme(&AdminCommand::identify_controller(), &mut buf, None).is_ok_and(|(_, n)| n >= 520) {
                set.identify = buf.clone();
                set.nvme = Some(t);
                return set;
            }
        }

    let id512 = &mut buf[..512];
    if let Some(h) = open() {
        let mut t = AtaPassThrough::new(h, tmp);
        if t.send_ata(&AtaCommand::identify(), id512, None).is_ok_and(|(_, n)| n == 512) {
            set.identify = id512.to_vec();
            set.ata = Some(t);
        }
    }
    if let Some(h) = open() {
        let mut t = SmartIoctl::new(h, tmp, 0);
        if t.send_ata(&AtaCommand::identify(), id512, None).is_ok_and(|(_, n)| n == 512) {
            if set.identify.is_empty() {
                set.identify = id512.to_vec();
            }
            set.smart = Some(t);
        }
    }
    if set.ata.is_none() && set.smart.is_none()
        && let Some(h) = open() {
            let mut t = SatOverScsi(ScsiPassThrough::new(h, tmp));
            if t.send_ata(&AtaCommand::identify(), id512, None).is_ok_and(|(_, n)| n == 512) && id512.iter().any(|&b| b != 0) {
                set.identify = id512.to_vec();
                set.sat = Some(t);
            }
        }
    if let Some(h) = open() {
        let mut t = ScsiPassThrough::new(h, tmp);
        let mut sense = [0u8; 32];
        if t.send_scsi(&Cdb::inquiry(96), &mut buf[..96], &mut sense, None).is_ok() {
            set.scsi = Some(t);
        }
    }
    // USB enclosures with an NVMe SSD: SAT does not reach them; try the bridge vendor commands (read-only Identify).
    if set.identify.is_empty() && bus == BusType::Usb {
        for bridge in [dv_proto::usb::NvmeBridge::ASMedia, dv_proto::usb::NvmeBridge::Realtek, dv_proto::usb::NvmeBridge::JMicron] {
            let Some(h) = open() else { break };
            let mut t = crate::UsbNvme::new(ScsiPassThrough::new(h, tmp), bridge);
            let mut id = vec![0u8; 4096];
            let ok = t.send_nvme(&AdminCommand::identify_controller(), &mut id, None).is_ok_and(|(_, n)| n >= 520) && id[0..2] != [0, 0] && id[24] != 0;
            if ok {
                set.identify = id;
                set.usb_nvme = Some(t);
                break;
            }
        }
    }
    // Legacy USB-to-ATA bridges (before SAT): vendor CDBs, IDENTIFY only, answer checked for plausibility.
    if set.identify.is_empty() && bus == BusType::Usb {
        for bridge in dv_proto::usb::AtaBridge::ALL {
            let Some(h) = open() else { break };
            let mut t = dv_transport::AtaOverUsb { inner: ScsiPassThrough::new(h, tmp), bridge };
            if t.send_ata(&AtaCommand::identify(), &mut buf[..512], None).is_ok_and(|(_, n)| n == 512) {
                set.identify = buf[..512].to_vec();
                set.usb_ata = Some(t);
                break;
            }
        }
    }
    // A drive the bus type did not mark as NVMe can still be one behind some drivers.
    if set.identify.is_empty() && bus != BusType::Nvme
        && let Some(h) = open() {
            let mut t = NvmeProtocolSpecific::new(h, tmp);
            if t.send_nvme(&AdminCommand::identify_controller(), &mut buf, None).is_ok_and(|(_, n)| n >= 520) {
                set.identify = buf.clone();
                set.nvme = Some(t);
            }
        }
    set
}
