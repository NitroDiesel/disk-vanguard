//! Drive control: device self-tests. Starting a test is a state-changing command, so it needs a
//! `dv_safety::Capability` that only the typed-serial confirmation flow can mint. Reading the status is read-only.

use dv_core::{Drive, SmartSource};
use dv_proto::ata::log::SmartSelfTestLog;
use dv_proto::ata::smart_data::SmartData;
use dv_proto::ata::AtaCommand;
use dv_proto::nvme::selftest::SelfTestLog;
use dv_proto::nvme::{log_id, AdminCommand};
use dv_safety::Capability;
use dv_transport::{AtaTransport, NvmeTransport};

/// Which self-test to run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelfTest {
    Short,
    Extended,
    Abort,
}

impl SelfTest {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "short" => SelfTest::Short,
            "extended" | "long" => SelfTest::Extended,
            "abort" | "stop" => SelfTest::Abort,
            _ => return None,
        })
    }
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    fn ata_subcommand(self) -> u8 {
        match self {
            SelfTest::Short => 1,
            SelfTest::Extended => 2,
            SelfTest::Abort => 0x7F,
        }
    }
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
    fn nvme_stc(self) -> u8 {
        match self {
            SelfTest::Short => 1,
            SelfTest::Extended => 2,
            SelfTest::Abort => 0xF,
        }
    }
    #[cfg_attr(not(windows), allow(dead_code))]
    fn scsi_code(self) -> u8 {
        match self {
            SelfTest::Short => 1,
            SelfTest::Extended => 2,
            SelfTest::Abort => 4,
        }
    }
}

/// Self-test state as reported by the drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelfTestStatus {
    /// A test is running; completion percent (NVMe) or remaining percent inverted (ATA).
    pub running: Option<u8>,
    /// Latest finished test: (kind, outcome, power-on hours, failing LBA).
    pub last: Option<(String, String, u64, Option<u64>)>,
}

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn ata_status<T: AtaTransport>(t: &mut T) -> Result<SelfTestStatus, String> {
    let mut data = [0u8; 512];
    t.send_ata(&AtaCommand::smart_read_data(), &mut data, None).map_err(|e| format!("{e:?}"))?;
    let sd = SmartData::parse(&data, None).map_err(|e| format!("{e:?}"))?;
    let running = sd.self_test_in_progress().then(|| 100 - sd.self_test_remaining_percent());
    let mut log = [0u8; 512];
    let last = t.send_ata(&AtaCommand::smart_read_log(0x06, 1), &mut log, None).ok().and_then(|_| SmartSelfTestLog::parse_smart(&log).ok()).and_then(|l| {
        l.latest().map(|e| (format!("{:?}", e.kind()), format!("{:?}", e.result()), u64::from(e.hours), e.failing_lba))
    });
    Ok(SelfTestStatus { running, last })
}

#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
fn nvme_status<T: NvmeTransport>(t: &mut T) -> Result<SelfTestStatus, String> {
    let mut b = [0u8; 564];
    t.send_nvme(&AdminCommand::get_log_page(log_id::DEVICE_SELF_TEST, 0xFFFF_FFFF, 564), &mut b, None).map_err(|e| format!("{e:?}"))?;
    let l = SelfTestLog::parse(&b).map_err(|e| format!("{e:?}"))?;
    let last = l.entries().next().map(|e| (format!("{:?}", e.code), format!("{:?}", e.result), e.power_on_hours, e.failing_lba));
    Ok(SelfTestStatus { running: l.current.map(|_| l.completion), last })
}

#[cfg(windows)]
mod imp {
    use super::*;
    use dv_win::{probe, Access, BusType, DeviceHandle, DriveHandleSet, ScsiPassThrough};
    use dv_proto::scsi::Cdb;
    use dv_transport::ScsiTransport;

    /// Open control of one drive: its transports bound to the drive's real identity.
    #[derive(Debug)]
    pub struct Control {
        set: DriveHandleSet,
        index: u32,
        pub drive: Drive,
    }

    pub fn open(index: u32) -> Result<Control, String> {
        let info = dv_win::enumerate().into_iter().find(|d| d.index == index).ok_or("no such drive")?;
        let mut set = probe(index, info.device.bus_type);
        let identify = core::mem::take(&mut set.identify);
        let drive = if let Some(t) = set.nvme.as_mut() {
            crate::read_nvme(t, Some(&identify)).map_err(|e| e.to_string())?
        } else if let Some(t) = set.ata.as_mut() {
            crate::read_ata(t, Some(&identify)).map_err(|e| e.to_string())?
        } else if let Some(t) = set.smart.as_mut() {
            crate::read_ata(t, Some(&identify)).map_err(|e| e.to_string())?
        } else if let Some(t) = set.sat.as_mut() {
            crate::read_ata(t, Some(&identify)).map_err(|e| e.to_string())?
        } else {
            return Err("no pass-through transport answered (run as Administrator)".into());
        };
        set.set_device_id(drive.id);
        let _ = info.device.bus_type == BusType::Nvme;
        Ok(Control { set, index, drive })
    }

    impl Control {
        pub fn status(&mut self) -> Result<SelfTestStatus, String> {
            if let Some(t) = self.set.nvme.as_mut() {
                return nvme_status(t);
            }
            if let Some(t) = self.set.ata.as_mut() {
                return ata_status(t);
            }
            if let Some(t) = self.set.smart.as_mut() {
                return ata_status(t);
            }
            if let Some(t) = self.set.sat.as_mut() {
                return ata_status(t);
            }
            Err("self-test status is not available on this transport".into())
        }

        pub fn start(&mut self, test: SelfTest, cap: &Capability) -> Result<(), String> {
            if let Some(t) = self.set.ata.as_mut() {
                return t.send_ata(&AtaCommand::smart_self_test(test.ata_subcommand()), &mut [], Some(cap)).map(|_| ()).map_err(|e| format!("{e:?}"));
            }
            if let Some(t) = self.set.smart.as_mut() {
                return t.send_ata(&AtaCommand::smart_self_test(test.ata_subcommand()), &mut [], Some(cap)).map(|_| ()).map_err(|e| format!("{e:?}"));
            }
            if let Some(t) = self.set.sat.as_mut() {
                return t.send_ata(&AtaCommand::smart_self_test(test.ata_subcommand()), &mut [], Some(cap)).map(|_| ()).map_err(|e| format!("{e:?}"));
            }
            if self.set.nvme.is_some() {
                // The inbox NVMe driver does not take Device Self-test through the protocol query; its SCSI
                // translation maps SEND DIAGNOSTIC to it.
                if let Some(t) = self.set.nvme.as_mut()
                    && t.send_nvme(&AdminCommand::device_self_test(0xFFFF_FFFF, test.nvme_stc()), &mut [], Some(cap)).is_ok() {
                        return Ok(());
                    }
                let h = DeviceHandle::physical_drive(self.index, Access::ReadWrite).map_err(|e| e.to_string())?;
                let mut s = ScsiPassThrough::new(h, self.drive.id);
                let mut sense = [0u8; 32];
                return s.send_scsi(&Cdb::send_diagnostic_self_test(test.scsi_code()), &mut [], &mut sense, Some(cap)).map(|_| ()).map_err(|e| format!("{e:?} (the NVMe driver may not support self-tests)"));
            }
            Err("no transport for self-tests".into())
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use dv_linux::{enumerate, DevKind, NvmeDevice, SgDevice};
    use dv_safety::DeviceId;
    use dv_transport::SatOverScsi;

    #[derive(Debug)]
    pub enum Path {
        Nvme(NvmeDevice),
        Sat(SatOverScsi<SgDevice>),
    }

    #[derive(Debug)]
    pub struct Control {
        path: Path,
        pub drive: Drive,
    }

    pub fn open(index: u32) -> Result<Control, String> {
        let devs = enumerate().map_err(|e| e.to_string())?;
        let d = devs.get(index as usize).ok_or("no such drive")?;
        let tmp = DeviceId(0x5EED_0000_0000_0000 | u64::from(index));
        match d.kind {
            DevKind::Nvme => {
                let mut t = NvmeDevice::open(&d.command_node, tmp).map_err(|e| e.to_string())?;
                let drive = crate::read_nvme(&mut t, None).map_err(|e| e.to_string())?;
                let t = NvmeDevice::open(&d.command_node, drive.id).map_err(|e| e.to_string())?;
                Ok(Control { path: Path::Nvme(t), drive })
            }
            _ => {
                let mut t = SatOverScsi(SgDevice::open(&d.command_node, tmp).map_err(|e| e.to_string())?);
                let drive = crate::read_ata(&mut t, None).map_err(|e| e.to_string())?;
                let t = SatOverScsi(SgDevice::open(&d.command_node, drive.id).map_err(|e| e.to_string())?);
                Ok(Control { path: Path::Sat(t), drive })
            }
        }
    }

    impl Control {
        pub fn status(&mut self) -> Result<SelfTestStatus, String> {
            match &mut self.path {
                Path::Nvme(t) => nvme_status(t),
                Path::Sat(t) => ata_status(t),
            }
        }
        pub fn start(&mut self, test: SelfTest, cap: &Capability) -> Result<(), String> {
            match &mut self.path {
                Path::Nvme(t) => t.send_nvme(&AdminCommand::device_self_test(0xFFFF_FFFF, test.nvme_stc()), &mut [], Some(cap)).map(|_| ()).map_err(|e| format!("{e:?}")),
                Path::Sat(t) => t.send_ata(&AtaCommand::smart_self_test(test.ata_subcommand()), &mut [], Some(cap)).map(|_| ()).map_err(|e| format!("{e:?}")),
            }
        }
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::*;
    #[derive(Debug)]
    pub struct Control {
        pub drive: Drive,
    }
    pub fn open(_: u32) -> Result<Control, String> {
        Err("unsupported platform".into())
    }
    impl Control {
        pub fn status(&mut self) -> Result<SelfTestStatus, String> {
            Err("unsupported".into())
        }
        pub fn start(&mut self, _: SelfTest, _: &Capability) -> Result<(), String> {
            Err("unsupported".into())
        }
    }
}

pub use imp::Control;

/// Opens drive `index` for control operations (needs Administrator / root).
pub fn open_control(index: u32) -> Result<Control, String> {
    imp::open(index)
}

#[allow(dead_code)]
fn _uses(_: &SmartSource) {}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_proto::ata::AtaStatus;
    use dv_safety::{Class, Confirmation, DeviceId, Denial};
    use dv_transport::fixture::{Fixture, Reply};

    #[test]
    fn starting_a_self_test_needs_a_token() {
        let replies = [Reply::Ata { command: 0xB0, feature: 0xD4, data: &[], status: AtaStatus::default() }];
        let mut f = Fixture::new(DeviceId(9), &replies);
        let r = f.send_ata(&AtaCommand::smart_self_test(SelfTest::Short.ata_subcommand()), &mut [], None);
        assert!(matches!(r, Err(dv_transport::Error::Denied(Denial::NeedsCapability { needed: Class::StateChanging }))));
        assert_eq!(f.sent, 0);
        let cap = Capability::confirmed(Confirmation::check(DeviceId(9), "SN1", "sn1").unwrap(), Class::StateChanging);
        assert!(f.send_ata(&AtaCommand::smart_self_test(SelfTest::Short.ata_subcommand()), &mut [], Some(&cap)).is_ok());
        assert_eq!(f.sent, 1);
    }

    #[test]
    fn nvme_status_from_fixture() {
        let mut log = vec![0u8; 564];
        for i in 0..20 {
            log[4 + i * 28] = 0x0F;
        }
        log[4] = 0x10;
        let replies = [Reply::Nvme { opcode: 0x02, cdw10_low: 0x06, data: &log }];
        let mut f = Fixture::new(DeviceId(1), &replies);
        let s = nvme_status(&mut f).unwrap();
        assert_eq!(s.running, None);
        assert_eq!(s.last.unwrap().1, "Passed");
    }

    #[test]
    fn parse_names() {
        assert_eq!(SelfTest::parse("long"), Some(SelfTest::Extended));
        assert_eq!(SelfTest::parse("x"), None);
        let _ = SmartSource::None;
    }
}
