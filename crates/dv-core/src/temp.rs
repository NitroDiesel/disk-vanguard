//! Temperature extraction and evaluation.
use dv_proto::ata::smart_data::{Attribute, SmartData};

use crate::model::{Drive, MediaKind, SmartSource};

/// Plausible drive temperature range for ATA raw values, in Celsius.
const PLAUSIBLE: core::ops::RangeInclusive<i16> = 1..=125;

/// Warning and critical limits in Celsius.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TempLimits {
    pub warning_c: i16,
    pub critical_c: i16,
}

/// Defaults when the drive does not report limits.
pub const DEFAULT_HDD: TempLimits = TempLimits { warning_c: 50, critical_c: 60 };
pub const DEFAULT_SSD: TempLimits = TempLimits { warning_c: 60, critical_c: 70 };
pub const DEFAULT_NVME: TempLimits = TempLimits { warning_c: 70, critical_c: 80 };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TempState {
    Unknown,
    Normal,
    Warning,
    Critical,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TempReport {
    pub current_c: Option<i16>,
    /// Highest temperature the drive itself recorded (ATA only), when plausible.
    pub recorded_max_c: Option<i16>,
    pub limits: TempLimits,
    pub state: TempState,
}

fn plausible(v: i16) -> Option<i16> {
    PLAUSIBLE.contains(&v).then_some(v)
}

/// Temperature from a SMART payload. ATA: attribute 194, else 231, else 190 (low raw byte). NVMe: composite
/// temperature (Kelvin to Celsius). SCSI: temperature log page.
pub fn current_temperature_c(s: &SmartSource) -> Option<i16> {
    match s {
        SmartSource::Ata(d) => ata_temperature_c(d),
        SmartSource::Nvme(h) => {
            // 0 K and values outside the plausible Celsius range mean "not reported".
            let c = i32::from(h.temperature_k) - 273;
            i16::try_from(c).ok().filter(|&c| (-40..=200).contains(&c) && h.temperature_k != 0)
        }
        SmartSource::Scsi(h) => h.temperature_c,
        SmartSource::None => None,
    }
}

fn ata_temperature_c(d: &SmartData) -> Option<i16> {
    for id in [194u8, 231, 190] {
        if let Some(a) = d.get(id)
            && let Some(t) = plausible(i16::from(a.raw[0])) {
                return Some(t);
            }
    }
    None
}

/// Maximum temperature a drive stored in the upper raw words of its temperature attribute (raw word 1 and 2),
/// when plausible and not below the current temperature.
pub fn ata_recorded_max_c(d: &SmartData) -> Option<i16> {
    let a: &Attribute = d.get(194).or_else(|| d.get(190)).or_else(|| d.get(231))?;
    let current = i16::from(a.raw[0]);
    let w1 = i16::from_le_bytes([a.raw[2], a.raw[3]]);
    let w2 = i16::from_le_bytes([a.raw[4], a.raw[5]]);
    [w1, w2].into_iter().filter_map(plausible).filter(|&v| v >= current).max()
}

/// Limits for a drive: NVMe WCTEMP/CCTEMP when reported, otherwise defaults by drive kind.
pub fn limits_for(drive: &Drive) -> TempLimits {
    let kelvin = |k: u16| (k != 0).then(|| i16::try_from(i32::from(k) - 273).ok()).flatten();
    let base = match drive.identity.media {
        MediaKind::Nvme => DEFAULT_NVME,
        MediaKind::Ssd => DEFAULT_SSD,
        MediaKind::Hdd | MediaKind::Unknown => DEFAULT_HDD,
    };
    if drive.identity.media == MediaKind::Nvme {
        return TempLimits {
            warning_c: kelvin(drive.nvme_wctemp_k).unwrap_or(base.warning_c),
            critical_c: kelvin(drive.nvme_cctemp_k).unwrap_or(base.critical_c),
        };
    }
    base
}

pub fn evaluate(drive: &Drive) -> TempReport {
    evaluate_with(drive, limits_for(drive))
}

/// [`evaluate`] against the given limits (for example the owner's own).
pub fn evaluate_with(drive: &Drive, limits: TempLimits) -> TempReport {
    let current_c = drive.temperature_c;
    let state = match current_c {
        None => TempState::Unknown,
        Some(t) if t >= limits.critical_c => TempState::Critical,
        Some(t) if t >= limits.warning_c => TempState::Warning,
        Some(_) => TempState::Normal,
    };
    let recorded_max_c = match &drive.smart {
        SmartSource::Ata(d) => ata_recorded_max_c(d),
        _ => None,
    };
    TempReport { current_c, recorded_max_c, limits, state }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::*;

    #[test]
    fn ata_source_priority() {
        // 194 wins over 231 and 190.
        let d = hdd(&[(190, 60, 50, 41, 0), (231, 60, 50, 42, 0), (194, 60, 50, 43, 0)]);
        assert_eq!(d.temperature_c, Some(43));
        // 231 beats 190.
        let d = hdd(&[(190, 60, 50, 41, 0), (231, 60, 50, 42, 0)]);
        assert_eq!(d.temperature_c, Some(42));
        // Implausible 194 falls through to the next source.
        let d = hdd(&[(194, 60, 50, 0, 0), (190, 60, 50, 41, 0)]);
        assert_eq!(d.temperature_c, Some(41));
        assert_eq!(hdd(&[(5, 100, 100, 0, 36)]).temperature_c, None);
    }

    #[test]
    fn recorded_max_uses_upper_words() {
        // raw: current 35, word1 = 20 (min), word2 = 55 (max)
        let raw = 35u64 | (20u64 << 16) | (55u64 << 32);
        let d = hdd(&[(194, 60, 50, raw, 0)]);
        let SmartSource::Ata(s) = &d.smart else { unreachable!() };
        assert_eq!(ata_recorded_max_c(s), Some(55));
        // Below-current values are ignored.
        let raw = 35u64 | (20u64 << 16) | (30u64 << 32);
        let d = hdd(&[(194, 60, 50, raw, 0)]);
        let SmartSource::Ata(s) = &d.smart else { unreachable!() };
        assert_eq!(ata_recorded_max_c(s), None);
    }

    #[test]
    fn states_by_drive_kind() {
        assert_eq!(evaluate(&hdd(&[(194, 60, 50, 49, 0)])).state, TempState::Normal);
        assert_eq!(evaluate(&hdd(&[(194, 60, 50, 50, 0)])).state, TempState::Warning);
        assert_eq!(evaluate(&hdd(&[(194, 60, 50, 60, 0)])).state, TempState::Critical);
        // The same 55 C is fine for an SSD.
        assert_eq!(evaluate(&ssd(&[(194, 60, 50, 55, 0)])).state, TempState::Normal);
        assert_eq!(evaluate(&hdd(&[(5, 100, 100, 0, 0)])).state, TempState::Unknown);
    }

    #[test]
    fn nvme_thresholds_from_identify() {
        let n = nvme(nvme_log());
        let r = evaluate(&n);
        assert_eq!(r.limits, TempLimits { warning_c: 70, critical_c: 85 });
        assert_eq!(r.state, TempState::Normal);
        let mut log = nvme_log();
        log.temperature_k = 273 + 72;
        assert_eq!(evaluate(&nvme(log)).state, TempState::Warning);
        log.temperature_k = 273 + 90;
        assert_eq!(evaluate(&nvme(log)).state, TempState::Critical);
        // No thresholds reported: defaults.
        let mut d = nvme(nvme_log());
        d.nvme_wctemp_k = 0;
        d.nvme_cctemp_k = 0;
        assert_eq!(limits_for(&d), DEFAULT_NVME);
        // 0 K is "not reported".
        let mut log = nvme_log();
        log.temperature_k = 0;
        assert_eq!(nvme(log).temperature_c, None);
    }
}
