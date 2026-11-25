//! Power-on time normalization. ATA attribute 9 is counted in vendor-specific units, so the caller may pass a
//! data-driven [`PowerOnOverride`] list; the default is hours.
use crate::attr::contains_ignore_case;
use crate::model::SmartSource;

/// Unit of the raw ATA power-on-time counter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerOnUnit {
    Hours,
    Minutes,
    HalfMinutes,
    Seconds,
}

impl PowerOnUnit {
    /// Converts a raw counter value to seconds (saturating).
    pub fn to_seconds(self, raw: u64) -> u64 {
        match self {
            Self::Hours => raw.saturating_mul(3600),
            Self::Minutes => raw.saturating_mul(60),
            Self::HalfMinutes => raw.saturating_mul(30),
            Self::Seconds => raw,
        }
    }
}

/// Vendor rule: when the model contains `model_contains` (ASCII case-insensitive), attribute 9 uses `unit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PowerOnOverride<'a> {
    pub model_contains: &'a str,
    pub unit: PowerOnUnit,
}

/// Built-in rules for drive families whose attribute 9 is not in hours (publicly documented vendor behaviour).
pub const BUILTIN: &[PowerOnOverride<'static>] = &[
    PowerOnOverride { model_contains: "MAXTOR", unit: PowerOnUnit::Minutes },
    PowerOnOverride { model_contains: "FUJITSU MH", unit: PowerOnUnit::Seconds },
    PowerOnOverride { model_contains: "SAMSUNG SV", unit: PowerOnUnit::HalfMinutes },
    PowerOnOverride { model_contains: "SAMSUNG SP", unit: PowerOnUnit::HalfMinutes },
];

/// First matching override for `model`, or [`PowerOnUnit::Hours`].
pub fn unit_for(overrides: &[PowerOnOverride<'_>], model: &str) -> PowerOnUnit {
    overrides.iter().find(|o| contains_ignore_case(model, o.model_contains)).map_or(PowerOnUnit::Hours, |o| o.unit)
}

/// Power-on time in seconds for a SMART payload. Only the low 32 bits of the ATA raw value are the counter: some
/// firmware stores milliseconds or flags in the upper word.
pub fn power_on_seconds(s: &SmartSource, unit: PowerOnUnit) -> Option<u64> {
    match s {
        SmartSource::Ata(d) => d.get(9).map(|a| unit.to_seconds(a.raw48() & 0xFFFF_FFFF)),
        SmartSource::Nvme(h) => Some(u64::try_from(h.power_on_hours).unwrap_or(u64::MAX).saturating_mul(3600)),
        SmartSource::Scsi(h) => h.power_on_hours.map(|v| v.saturating_mul(3600)),
        SmartSource::None => None,
    }
}

/// Power-on time in whole hours.
pub fn power_on_hours(s: &SmartSource, unit: PowerOnUnit) -> Option<u64> {
    power_on_seconds(s, unit).map(|s| s / 3600)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::*;

    #[test]
    fn unit_conversion() {
        assert_eq!(PowerOnUnit::Hours.to_seconds(2), 7200);
        assert_eq!(PowerOnUnit::Minutes.to_seconds(90), 5400);
        assert_eq!(PowerOnUnit::HalfMinutes.to_seconds(120), 3600);
        assert_eq!(PowerOnUnit::Seconds.to_seconds(7), 7);
        assert_eq!(PowerOnUnit::Hours.to_seconds(u64::MAX), u64::MAX);
    }

    #[test]
    fn override_lookup() {
        let o = [PowerOnOverride { model_contains: "ACME", unit: PowerOnUnit::Minutes }];
        assert_eq!(unit_for(&o, "acme disk"), PowerOnUnit::Minutes);
        assert_eq!(unit_for(&o, "other"), PowerOnUnit::Hours);
        assert_eq!(unit_for(&[], "other"), PowerOnUnit::Hours);
    }

    #[test]
    fn ata_uses_low_32_bits_and_unit() {
        // Upper word holds junk (e.g. milliseconds).
        let raw = 6000u64 | (0x1234u64 << 32);
        let d = hdd(&[(9, 90, 90, raw, 0)]);
        assert_eq!(d.power_on_hours, Some(6000));
        let d = d.with_power_on_unit(PowerOnUnit::Minutes);
        assert_eq!(d.power_on_hours, Some(100));
        assert_eq!(power_on_seconds(&d.smart, PowerOnUnit::Minutes), Some(360_000));
    }

    #[test]
    fn missing_attribute_is_none() {
        assert_eq!(hdd(&[(5, 100, 100, 0, 0)]).power_on_hours, None);
        assert_eq!(power_on_hours(&SmartSource::None, PowerOnUnit::Hours), None);
    }
}
