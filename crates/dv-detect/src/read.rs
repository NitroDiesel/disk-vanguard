//! Platform-neutral readers: given a working transport, read identity and health into `dv_core` types. Only
//! read-only commands are sent, so no capability is ever passed.

use dv_core::{Drive, Identity, ScsiHealth, SmartSource};
use dv_proto::ata::identify::Identify;
use dv_proto::ata::smart_data::SmartData;
use dv_proto::ata::AtaCommand;
use dv_proto::nvme::health::HealthLog;
use dv_proto::nvme::identify::{IdentifyController, IdentifyNamespace};
use dv_proto::nvme::AdminCommand;
use dv_proto::scsi::inquiry::{unit_serial, Inquiry};
use dv_proto::scsi::logpage::{self, page, LogPage};
use dv_proto::scsi::Cdb;
use dv_transport::{AtaTransport, Error, NvmeTransport, ScsiTransport};

/// Why reading a drive failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    Transport(Error),
    Parse(&'static str),
}

impl From<Error> for ReadError {
    fn from(e: Error) -> Self {
        ReadError::Transport(e)
    }
}

impl core::fmt::Display for ReadError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ReadError::Transport(e) => write!(f, "{e}"),
            ReadError::Parse(s) => write!(f, "parse: {s}"),
        }
    }
}

/// Reads an NVMe drive: Identify Controller, Identify Namespace 1 (capacity fallback), SMART/Health log.
/// `identify` may hold Identify Controller bytes the probe already read.
pub fn read_nvme<T: NvmeTransport>(t: &mut T, identify: Option<&[u8]>) -> Result<Drive, ReadError> {
    read_nvme_namespace(t, identify, Some(1))
}

pub(crate) fn read_nvme_namespace<T: NvmeTransport>(t: &mut T, identify: Option<&[u8]>, nsid: Option<u32>) -> Result<Drive, ReadError> {
    let mut buf = [0u8; 4096];
    let ctrl_bytes: &[u8] = match identify {
        Some(b) if b.len() >= 4096 => b,
        _ => {
            t.send_nvme(&AdminCommand::identify_controller(), &mut buf, None)?;
            &buf
        }
    };
    let ctrl = IdentifyController::parse(ctrl_bytes).map_err(|_| ReadError::Parse("identify controller"))?;
    let mut nsbuf = [0u8; 4096];
    let ns = nsid.and_then(|n| t.send_nvme(&AdminCommand::identify_namespace(n), &mut nsbuf, None).ok())
        .and_then(|_| IdentifyNamespace::parse(&nsbuf).ok());
    let identity = Identity::from_nvme(&ctrl, ns.as_ref());
    let mut log = [0u8; 512];
    let smart = match t.send_nvme(&AdminCommand::smart_health_log(), &mut log, None) {
        Ok(_) => SmartSource::Nvme(HealthLog::parse(&log).map_err(|_| ReadError::Parse("health log"))?),
        Err(_) => SmartSource::None,
    };
    let mut drive = Drive::new(identity, smart).with_nvme_thresholds(ctrl.wctemp_k, ctrl.cctemp_k);
    drive.nvme = Some(Box::new(dv_core::NvmeIdentify { controller: ctrl, namespace: ns }));
    Ok(drive)
}

/// Reads an ATA drive: IDENTIFY DEVICE, then SMART READ DATA + READ THRESHOLDS when SMART is enabled.
pub fn read_ata<T: AtaTransport>(t: &mut T, identify: Option<&[u8]>) -> Result<Drive, ReadError> {
    let mut buf = [0u8; 512];
    let id_bytes: &[u8] = match identify {
        Some(b) if b.len() >= 512 => b,
        _ => {
            t.send_ata(&AtaCommand::identify(), &mut buf, None)?;
            &buf
        }
    };
    let id = Identify::parse(id_bytes).map_err(|_| ReadError::Parse("identify device"))?;
    let identity = Identity::from_ata(&id);
    let smart = if id.smart_supported {
        let mut data = [0u8; 512];
        let mut thr = [0u8; 512];
        match t.send_ata(&AtaCommand::smart_read_data(), &mut data, None) {
            Ok(_) => {
                let have_thr = t.send_ata(&AtaCommand::smart_read_thresholds(), &mut thr, None).is_ok();
                SmartSource::Ata(
                    SmartData::parse(&data, have_thr.then_some(&thr[..])).map_err(|_| ReadError::Parse("smart data"))?,
                )
            }
            Err(_) => SmartSource::None,
        }
    } else {
        SmartSource::None
    };
    Ok(Drive::new(identity, smart))
}

/// Reads a SCSI/SAS drive: INQUIRY, VPD 80h serial, READ CAPACITY(10), and the health log pages.
pub fn read_scsi<T: ScsiTransport>(t: &mut T) -> Result<Drive, ReadError> {
    let mut sense = [0u8; 32];
    let mut buf = [0u8; 255];
    t.send_scsi(&Cdb::inquiry(96), &mut buf[..96], &mut sense, None)?;
    let inq = Inquiry::parse(&buf[..96]).map_err(|_| ReadError::Parse("inquiry"))?;
    let mut serial = alloc_string();
    if t.send_scsi(&Cdb::inquiry_vpd(0x80, 255), &mut buf, &mut sense, None).is_ok()
        && let Ok(s) = unit_serial(&buf) {
            serial.push_str(s.as_str());
        }
    let mut cap = [0u8; 8];
    let capacity = match t.send_scsi(&Cdb::read_capacity_10(), &mut cap, &mut sense, None) {
        Ok(8) => {
            let last = u64::from(u32::from_be_bytes([cap[0], cap[1], cap[2], cap[3]]));
            let bs = u64::from(u32::from_be_bytes([cap[4], cap[5], cap[6], cap[7]]));
            (last + 1).saturating_mul(bs)
        }
        _ => 0,
    };
    let identity = Identity::from_scsi(&inq, &serial, capacity);
    let mut h = ScsiHealth::default();
    let mut lp = [0u8; 1024];
    let mut read_page = |t: &mut T, code: u8, f: &mut dyn FnMut(&LogPage<'_>)| {
        let mut s = [0u8; 32];
        if let Ok(n) = t.send_scsi(&Cdb::log_sense(code, 0, lp.len() as u16), &mut lp, &mut s, None)
            && let Ok(p) = LogPage::parse(&lp[..n]) {
                f(&p);
            }
    };
    read_page(t, page::TEMPERATURE, &mut |p| {
        let (cur, refr) = logpage::temperature(p);
        h.temperature_c = cur.map(i16::from);
        h.reference_temperature_c = refr.map(i16::from);
    });
    read_page(t, page::READ_ERRORS, &mut |p| h.uncorrected_read = logpage::uncorrected_errors(p));
    read_page(t, page::WRITE_ERRORS, &mut |p| h.uncorrected_write = logpage::uncorrected_errors(p));
    read_page(t, page::VERIFY_ERRORS, &mut |p| h.uncorrected_verify = logpage::uncorrected_errors(p));
    read_page(t, page::START_STOP, &mut |p| h.start_stop_cycles = logpage::start_stop(p).0);
    read_page(t, page::SOLID_STATE_MEDIA, &mut |p| h.percent_used = logpage::percentage_used(p));
    read_page(t, page::INFORMATIONAL_EXCEPTIONS, &mut |p| {
        if let Some((asc, ascq, _)) = logpage::informational_exception(p) {
            h.ie_asc = Some(asc);
            h.ie_ascq = Some(ascq);
        }
    });
    Ok(Drive::new(identity, SmartSource::Scsi(h)))
}

fn alloc_string() -> String {
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_proto::ata::AtaStatus;
    use dv_safety::DeviceId;
    use dv_transport::fixture::{Fixture, Reply};

    fn nvme_identify() -> Vec<u8> {
        let mut b = vec![0u8; 4096];
        b[4..24].copy_from_slice(b"S4EVNX0T000000A     ");
        b[24..64].copy_from_slice(b"Samsung SSD 970 EVO Plus 500GB          ");
        b[64..72].copy_from_slice(b"2B2QEXM7");
        b[266..268].copy_from_slice(&358u16.to_le_bytes());
        b[268..270].copy_from_slice(&361u16.to_le_bytes());
        b[280..296].copy_from_slice(&500_107_862_016u128.to_le_bytes());
        b
    }

    fn nvme_health() -> Vec<u8> {
        let mut b = vec![0u8; 512];
        b[1..3].copy_from_slice(&310u16.to_le_bytes());
        b[3] = 100;
        b[4] = 10;
        b[5] = 2;
        b[128..144].copy_from_slice(&1234u128.to_le_bytes());
        b
    }

    #[test]
    fn incomplete_or_empty_nvme_health_is_unknown() {
        let id = nvme_identify();
        let good = nvme_health();
        for data in [&good[..0], &good[..100], &good[..511], &[0u8; 512][..]] {
            let replies = [Reply::Nvme { opcode: 0x02, cdw10_low: 0x02, data }];
            let mut f = Fixture::new(DeviceId(1), &replies);
            let drive = read_nvme(&mut f, Some(&id)).unwrap();
            assert_eq!(drive.smart, SmartSource::None);
        }
    }

    #[test]
    fn reads_nvme_from_fixture() {
        let id = nvme_identify();
        let log = nvme_health();
        let replies = [
            Reply::Nvme { opcode: 0x06, cdw10_low: 0x01, data: &id },
            Reply::Nvme { opcode: 0x02, cdw10_low: 0x02, data: &log },
        ];
        let mut f = Fixture::new(DeviceId(1), &replies);
        let d = read_nvme(&mut f, None).unwrap();
        assert_eq!(d.identity.model, "Samsung SSD 970 EVO Plus 500GB");
        assert_eq!(d.identity.serial, "S4EVNX0T000000A");
        assert_eq!(d.temperature_c, Some(37));
        assert_eq!(d.power_on_hours, Some(1234));
        assert_eq!(d.nvme_wctemp_k, 358);
    }

    #[test]
    fn ata_without_smart_support_still_reports_identity() {
        let mut id = vec![0u8; 512];
        // model "AB" at word 27 (byte-swapped)
        id[54] = b'B';
        id[55] = b'A';
        let replies = [Reply::Ata { command: 0xEC, feature: 0, data: &id, status: AtaStatus::default() }];
        let mut f = Fixture::new(DeviceId(1), &replies);
        let d = read_ata(&mut f, None).unwrap();
        assert_eq!(d.identity.model, "AB");
        assert_eq!(d.smart, SmartSource::None);
    }
}
