//! Drive model: identity, SMART payload and the values every engine needs (temperature, power-on time, cycles).
use alloc::string::String;
use dv_proto::ata::identify::Identify;
use dv_proto::ata::smart_data::SmartData;
use dv_proto::nvme::health::HealthLog;
use dv_proto::nvme::identify::{IdentifyController, IdentifyNamespace};
use dv_proto::scsi::inquiry::Inquiry;
use dv_safety::DeviceId;

use crate::power::{self, PowerOnUnit};
use crate::temp;

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Stable device identity: FNV-1a (64 bit) over the trimmed, ASCII-uppercased model, a `0x1F` separator and the
/// trimmed, ASCII-uppercased serial. The platform crates must call this function (not their own copy) so that
/// capabilities and persisted history keys agree across crates.
pub fn device_id(model: &str, serial: &str) -> DeviceId {
    let mut h = FNV_OFFSET;
    let mut feed = |b: u8| {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    };
    for b in model.trim().bytes() {
        feed(b.to_ascii_uppercase());
    }
    feed(0x1F);
    for b in serial.trim().bytes() {
        feed(b.to_ascii_uppercase());
    }
    DeviceId(h)
}

/// How the drive is attached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BusKind {
    Ata,
    Sata,
    Usb,
    Nvme,
    Scsi,
    Sas,
    Mmc,
    #[default]
    Unknown,
}

/// What the medium is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MediaKind {
    /// Spinning disk.
    Hdd,
    /// SATA/SAS/other non-rotating device.
    Ssd,
    Nvme,
    #[default]
    Unknown,
}

/// Static facts about a drive.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Identity {
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub capacity_bytes: u64,
    pub bus: BusKind,
    pub media: MediaKind,
    /// Nominal rotation speed for `MediaKind::Hdd`, when reported.
    pub rpm: Option<u16>,
    /// Whether the drive supports TRIM (ATA DATA SET MANAGEMENT, NVMe Dataset Management); `None` when unknown.
    pub trim: Option<bool>,
}

impl Identity {
    /// From ATA IDENTIFY DEVICE.
    pub fn from_ata(id: &Identify) -> Self {
        let (media, rpm) = match id.rotation_rate {
            Some(1) => (MediaKind::Ssd, None),
            Some(r) if r > 1 => (MediaKind::Hdd, Some(r)),
            _ => (MediaKind::Unknown, None),
        };
        Self {
            model: String::from(id.model.as_str()),
            serial: String::from(id.serial.as_str()),
            firmware: String::from(id.firmware.as_str()),
            capacity_bytes: id.sectors.saturating_mul(u64::from(id.logical_sector_size.max(1))),
            bus: if id.sata_gen.is_some() { BusKind::Sata } else { BusKind::Ata },
            media,
            rpm,
            trim: Some(id.trim),
        }
    }

    /// From NVMe Identify Controller (+ optional namespace 1 for the capacity when TNVMCAP is not reported).
    pub fn from_nvme(c: &IdentifyController, ns: Option<&IdentifyNamespace>) -> Self {
        let mut capacity = u64::try_from(c.tnvmcap).unwrap_or(u64::MAX);
        if capacity == 0
            && let Some(n) = ns {
                capacity = n.size_blocks.saturating_mul(u64::from(n.block_size));
            }
        Self {
            model: String::from(c.model.as_str()),
            serial: String::from(c.serial.as_str()),
            firmware: String::from(c.firmware.as_str()),
            capacity_bytes: capacity,
            bus: BusKind::Nvme,
            media: MediaKind::Nvme,
            rpm: None,
            trim: Some(c.dsm),
        }
    }

    /// From a SCSI INQUIRY. `serial` comes from VPD 80h and `capacity_bytes` from READ CAPACITY; pass empty/0 when
    /// unknown.
    pub fn from_scsi(inq: &Inquiry, serial: &str, capacity_bytes: u64) -> Self {
        let mut model = String::from(inq.vendor.as_str().trim());
        if !model.is_empty() {
            model.push(' ');
        }
        model.push_str(inq.product.as_str().trim());
        Self {
            model,
            serial: String::from(serial.trim()),
            firmware: String::from(inq.revision.as_str()),
            capacity_bytes,
            bus: BusKind::Scsi,
            media: MediaKind::Unknown,
            rpm: None,
            trim: None,
        }
    }

    pub fn id(&self) -> DeviceId {
        device_id(&self.model, &self.serial)
    }
}

/// SCSI/SAS health inputs, already extracted from LOG SENSE pages and sense data by the platform layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScsiHealth {
    /// Informational Exceptions ASC (`0x5D` = failure prediction threshold exceeded, `0x0B` = warning).
    pub ie_asc: Option<u8>,
    pub ie_ascq: Option<u8>,
    /// Total uncorrected errors from the read / write / verify error counter pages.
    pub uncorrected_read: Option<u64>,
    pub uncorrected_write: Option<u64>,
    pub uncorrected_verify: Option<u64>,
    /// Solid State Media page: percentage used endurance indicator.
    pub percent_used: Option<u8>,
    /// Temperature page, degrees Celsius.
    pub temperature_c: Option<i16>,
    pub reference_temperature_c: Option<i16>,
    pub power_on_hours: Option<u64>,
    pub start_stop_cycles: Option<u64>,
}

/// The SMART payload of a drive.
#[derive(Debug, Clone, PartialEq, Eq)]
// The ATA table is stored inline on purpose: one Drive per device, no per-poll heap allocation.
#[allow(clippy::large_enum_variant)]
pub enum SmartSource {
    Ata(SmartData),
    Nvme(HealthLog),
    Scsi(ScsiHealth),
    None,
}

/// Per-model knowledge from an external drive database (for example an installed smartmontools `drivedb.h`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DbInfo {
    /// Model family, e.g. "Seagate BarraCuda 3.5".
    pub family: alloc::string::String,
    /// Known firmware problems for this model, empty when none.
    pub warning: alloc::string::String,
    /// Attribute names specific to this model, readable form ("Head Flying Hours").
    pub names: alloc::vec::Vec<(u8, alloc::string::String)>,
    /// Raw-value formats specific to this model ("raw24/raw32"), decoded by [`crate::rawfmt::decode_format`].
    pub formats: alloc::vec::Vec<(u8, alloc::string::String)>,
}

/// A monitored drive and the values derived from its payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drive {
    pub id: DeviceId,
    pub identity: Identity,
    pub smart: SmartSource,
    /// Current temperature in Celsius.
    pub temperature_c: Option<i16>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    /// NVMe WCTEMP / CCTEMP from Identify Controller, in Kelvin (0 = not reported).
    pub nvme_wctemp_k: u16,
    pub nvme_cctemp_k: u16,
    power_on_unit: PowerOnUnit,
    /// Drive-database match, boxed so drives without one stay small.
    pub db: Option<alloc::boxed::Box<DbInfo>>,
    /// NVMe Identify data, for the information page; boxed for the same reason.
    pub nvme: Option<alloc::boxed::Box<NvmeIdentify>>,
    /// Native namespace reported by the OS, when available.
    pub nvme_nsid: Option<u32>,
}

/// The NVMe Identify Controller and selected namespace data a drive returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NvmeIdentify {
    pub controller: IdentifyController,
    pub namespace: Option<IdentifyNamespace>,
}

impl Drive {
    /// Name of ATA attribute `id` for this drive: the drive database's per-model name, then the vendor family
    /// (SSDs), then common meanings.
    pub fn attribute_name(&self, id: u8) -> &str {
        if let Some(n) = self.db.as_ref().and_then(|db| db.names.iter().find(|(i, _)| *i == id)) {
            return &n.1;
        }
        crate::attr::attribute_name_for(&self.identity.model, self.identity.media == MediaKind::Ssd, id)
    }

    /// The vendor attribute set used for this drive, if one matched.
    pub fn attribute_family(&self) -> Option<crate::attr::Family> {
        crate::attr::ssd_family(&self.identity.model, self.identity.media == MediaKind::Ssd)
    }

    /// Readable interpretation of an attribute's raw value for this drive (packed counters, min/max temperatures,
    /// lifetime writes in bytes), or `None` when the plain integer is already the right reading.
    pub fn attribute_raw_text(&self, a: &dv_proto::ata::smart_data::Attribute) -> Option<alloc::string::String> {
        crate::rawfmt::decode(&self.identity.model, self.identity.media == MediaKind::Ssd, a.id, &a.raw, self.power_on_unit).or_else(|| {
            let db = self.db.as_ref()?;
            let (_, f) = db.formats.iter().find(|(i, _)| *i == a.id)?;
            crate::rawfmt::decode_format(f, &a.raw, a.current, a.worst)
        })
    }

    pub fn new(identity: Identity, smart: SmartSource) -> Self {
        let power_on_unit = power::unit_for(power::BUILTIN, &identity.model);
        let mut d = Self {
            id: identity.id(),
            identity,
            smart,
            temperature_c: None,
            power_on_hours: None,
            power_cycles: None,
            nvme_wctemp_k: 0,
            nvme_cctemp_k: 0,
            power_on_unit,
            db: None,
            nvme: None,
            nvme_nsid: None,
        };
        d.refresh();
        d
    }

    /// Sets the NVMe temperature thresholds from Identify Controller.
    pub fn with_nvme_thresholds(mut self, wctemp_k: u16, cctemp_k: u16) -> Self {
        self.nvme_wctemp_k = wctemp_k;
        self.nvme_cctemp_k = cctemp_k;
        self
    }

    /// Keep the original key for the default namespace and distinguish others on the same controller.
    pub fn set_namespace(&mut self, nsid: Option<u32>, size_bytes: u64) {
        self.nvme_nsid = nsid;
        self.identity.capacity_bytes = size_bytes;
        self.id = self.identity.id();
        if let Some(n) = nsid.filter(|n| *n > 1) {
            for b in n.to_le_bytes() {
                self.id.0 = (self.id.0 ^ u64::from(b)).wrapping_mul(FNV_PRIME);
            }
        }
    }

    /// Overrides the unit of the ATA power-on-time attribute (see [`crate::power::PowerOnOverride`]).
    pub fn with_power_on_unit(mut self, unit: PowerOnUnit) -> Self {
        self.power_on_unit = unit;
        self.refresh();
        self
    }

    /// Attaches drive-database knowledge; `power_on` replaces the power-on-time unit when the database names one.
    pub fn set_db(&mut self, info: DbInfo, power_on: Option<PowerOnUnit>) {
        self.db = Some(alloc::boxed::Box::new(info));
        if let Some(u) = power_on {
            self.power_on_unit = u;
            self.refresh();
        }
    }

    pub fn power_on_unit(&self) -> PowerOnUnit {
        self.power_on_unit
    }

    /// Replaces the SMART payload (a new poll) and recomputes the derived values.
    pub fn update_smart(&mut self, smart: SmartSource) {
        self.smart = smart;
        self.refresh();
    }

    fn refresh(&mut self) {
        self.temperature_c = temp::current_temperature_c(&self.smart);
        self.power_on_hours = power::power_on_hours(&self.smart, self.power_on_unit);
        self.power_cycles = power_cycles(&self.smart);
    }

    pub fn is_ssd(&self) -> bool {
        matches!(self.identity.media, MediaKind::Ssd | MediaKind::Nvme)
    }
}

fn power_cycles(s: &SmartSource) -> Option<u64> {
    match s {
        SmartSource::Ata(d) => d.get(12).map(|a| a.raw48() & 0xFFFF_FFFF),
        SmartSource::Nvme(h) => Some(u64::try_from(h.power_cycles).unwrap_or(u64::MAX)),
        SmartSource::Scsi(s) => s.start_stop_cycles,
        SmartSource::None => None,
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    use super::*;
    use dv_proto::ata::smart_data::Attribute;

    /// (id, current, worst, raw, threshold)
    pub type Spec = (u8, u8, u8, u64, u8);

    pub fn smart(attrs: &[Spec]) -> SmartData {
        let mut slots = [None; 30];
        for (i, &(id, cur, worst, raw, thr)) in attrs.iter().enumerate() {
            let mut r = [0u8; 7];
            r[..6].copy_from_slice(&raw.to_le_bytes()[..6]);
            // Pre-failure bit set for the classic reliability attributes.
            let flags = if matches!(id, 1 | 3 | 5 | 10 | 177 | 231 | 233 | 232) { 0x0033 } else { 0x0032 };
            slots[i] = Some(Attribute { id, flags, current: cur, worst, raw: r, threshold: Some(thr) });
        }
        SmartData {
            revision: 16,
            attributes: slots,
            offline_status: 0,
            self_test_status: 0,
            offline_time_s: 0,
            offline_capability: 0,
            capability: 0,
            error_logging: 0,
            short_test_minutes: 2,
            extended_test_minutes: 100,
            conveyance_test_minutes: 0,
            checksum_ok: true,
        }
    }

    pub fn identity(media: MediaKind, bus: BusKind) -> Identity {
        Identity {
            model: String::from("TEST DRIVE 1TB"),
            serial: String::from("SN0001"),
            firmware: String::from("FW1"),
            capacity_bytes: 1_000_000_000_000,
            bus,
            media,
            rpm: if media == MediaKind::Hdd { Some(7200) } else { None },
            trim: None,
        }
    }

    pub fn hdd(attrs: &[Spec]) -> Drive {
        Drive::new(identity(MediaKind::Hdd, BusKind::Sata), SmartSource::Ata(smart(attrs)))
    }

    pub fn ssd(attrs: &[Spec]) -> Drive {
        Drive::new(identity(MediaKind::Ssd, BusKind::Sata), SmartSource::Ata(smart(attrs)))
    }

    pub fn nvme_log() -> HealthLog {
        HealthLog {
            critical_warning: 0,
            temperature_k: 273 + 38,
            available_spare: 100,
            available_spare_threshold: 10,
            percentage_used: 3,
            endurance_group_critical_warning: 0,
            data_units_read: 1000,
            data_units_written: 2000,
            host_read_commands: 10,
            host_write_commands: 10,
            controller_busy_minutes: 5,
            power_cycles: 120,
            power_on_hours: 4000,
            unsafe_shutdowns: 3,
            media_errors: 0,
            error_log_entries: 0,
            warning_temp_minutes: 0,
            critical_temp_minutes: 0,
            temp_sensors_k: [0; 8],
            thermal_transitions: [0; 2],
            thermal_time_s: [0; 2],
        }
    }

    pub fn nvme(log: HealthLog) -> Drive {
        Drive::new(identity(MediaKind::Nvme, BusKind::Nvme), SmartSource::Nvme(log)).with_nvme_thresholds(343, 358)
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::*;
    use super::*;
    use dv_proto::FixedStr;

    #[test]
    fn fnv1a_known_vector() {
        // FNV-1a 64 of the empty model/serial is the offset basis folded with the separator byte.
        let id = device_id("", "");
        assert_eq!(id.0, (FNV_OFFSET ^ 0x1F).wrapping_mul(FNV_PRIME));
        // Standard FNV-1a test vector: "a" -> 0xaf63dc4c8601ec8c (feed manually).
        let mut h = FNV_OFFSET;
        h ^= u64::from(b'a');
        h = h.wrapping_mul(FNV_PRIME);
        assert_eq!(h, 0xaf63_dc4c_8601_ec8c);
    }

    #[test]
    fn device_id_is_stable_and_normalized() {
        let a = device_id("Samsung SSD 970 EVO Plus 1TB", "S4EVNX0T000000A");
        let b = device_id("  SAMSUNG SSD 970 EVO PLUS 1TB ", "s4evnx0t000000a ");
        assert_eq!(a, b);
        assert_ne!(a, device_id("Samsung SSD 970 EVO Plus 1TB", "S4EVNX0T000000B"));
        // Model/serial boundary matters.
        assert_ne!(device_id("AB", "C"), device_id("A", "BC"));
    }

    #[test]
    fn identity_from_ata_identify() {
        let id = Identify {
            model: FixedStr::empty(),
            serial: FixedStr::empty(),
            firmware: FixedStr::empty(),
            sectors: 1000,
            logical_sector_size: 512,
            physical_sector_size: 4096,
            rotation_rate: Some(1),
            smart_supported: true,
            smart_enabled: true,
            lba48: true,
            trim: true,
            sata_gen: Some(3),
            form_factor: 0,
            major_version: 0,
            sct: true,
            gpl: true,
            wwn: 0,
        };
        let i = Identity::from_ata(&id);
        assert_eq!(i.media, MediaKind::Ssd);
        assert_eq!(i.trim, Some(true));
        assert_eq!(i.bus, BusKind::Sata);
        assert_eq!(i.capacity_bytes, 512_000);
        let mut id2 = id;
        id2.rotation_rate = Some(7200);
        id2.sata_gen = None;
        let i = Identity::from_ata(&id2);
        assert_eq!((i.media, i.rpm, i.bus), (MediaKind::Hdd, Some(7200), BusKind::Ata));
        id2.rotation_rate = None;
        assert_eq!(Identity::from_ata(&id2).media, MediaKind::Unknown);
    }

    #[test]
    fn derived_values_for_ata_and_nvme() {
        let d = hdd(&[(9, 90, 90, 1234, 0), (12, 99, 99, 77, 0), (194, 70, 60, 33, 0)]);
        assert_eq!(d.power_on_hours, Some(1234));
        assert_eq!(d.power_cycles, Some(77));
        assert_eq!(d.temperature_c, Some(33));
        assert_eq!(d.id, d.identity.id());

        let n = nvme(nvme_log());
        assert_eq!(n.power_on_hours, Some(4000));
        assert_eq!(n.power_cycles, Some(120));
        assert_eq!(n.temperature_c, Some(38));
    }

    #[test]
    fn update_smart_refreshes() {
        let mut d = hdd(&[(194, 70, 60, 33, 0)]);
        d.update_smart(SmartSource::Ata(smart(&[(194, 60, 60, 44, 0)])));
        assert_eq!(d.temperature_c, Some(44));
    }

    #[test]
    fn nvme_capacity_falls_back_to_namespace() {
        let c = IdentifyController {
            vid: 0,
            ssvid: 0,
            serial: FixedStr::empty(),
            model: FixedStr::empty(),
            firmware: FixedStr::empty(),
            ieee_oui: 0,
            version: 0x10400,
            oacs: 0,
            lpa: 0,
            wctemp_k: 0,
            cctemp_k: 0,
            tnvmcap: 0,
            number_of_namespaces: 1,
            self_test: false,
            dsm: false,
            details: None,
        };
        let ns = IdentifyNamespace { size_blocks: 100, capacity_blocks: 100, utilization_blocks: 0, block_size: 512, ..Default::default() };
        assert_eq!(Identity::from_nvme(&c, Some(&ns)).capacity_bytes, 51_200);
        assert_eq!(Identity::from_nvme(&c, None).capacity_bytes, 0);
    }
}
