//! Owner adjustments to S.M.A.R.T. readings, applied before health is assessed.
//!
//! - **Offset:** a counter the owner has already accounted for (for example 8 sectors reallocated years ago and stable
//!   since) is reduced by the offset, so only new events lower the health.
//! - **Disabled:** an attribute the owner knows to be meaningless on this drive (firmware that reports nonsense) is
//!   left out of the assessment.
//!
//! The raw values shown to the user are never changed; only the copy passed to the health model is.

use crate::model::SmartSource;

/// The key of an adjustment: an ATA attribute id (0–255), or one of the NVMe keys below.
pub type Key = u16;

/// NVMe "media and data integrity errors".
pub const NVME_MEDIA_ERRORS: Key = 0x100;

/// The owner's own temperature limits, kept with the adjustments: the offset holds the limit in °C.
pub const TEMP_WARNING_C: Key = 0x200;
pub const TEMP_CRITICAL_C: Key = 0x201;

/// `base` with the owner's temperature limits from `adj` applied. A critical limit below the warning limit is raised
/// to it.
pub fn temp_limits(adj: &[Adjustment], base: crate::TempLimits) -> crate::TempLimits {
    let get = |k: Key| adj.iter().find(|a| a.key == k && a.enabled && a.offset > 0).and_then(|a| i16::try_from(a.offset).ok());
    let warning_c = get(TEMP_WARNING_C).unwrap_or(base.warning_c);
    let critical_c = get(TEMP_CRITICAL_C).unwrap_or(base.critical_c).max(warning_c);
    crate::TempLimits { warning_c, critical_c }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Adjustment {
    pub key: Key,
    /// Subtracted from the counter (saturating at zero).
    pub offset: u64,
    /// False leaves the attribute out of the health assessment.
    pub enabled: bool,
}

impl Adjustment {
    /// Whether this adjustment changes anything.
    pub fn is_active(&self) -> bool {
        self.offset != 0 || !self.enabled
    }
}

/// `smart` with `adj` applied. ATA offsets reduce the 32-bit counter part of the raw value (bytes 0–3); the vendor
/// bytes above it are kept.
pub fn apply(smart: &SmartSource, adj: &[Adjustment]) -> SmartSource {
    let find = |k: Key| adj.iter().find(|a| a.key == k && a.is_active());
    match smart {
        SmartSource::Ata(d) => {
            let mut d = *d;
            for slot in d.attributes.iter_mut() {
                let Some(a) = slot.as_mut() else { continue };
                let Some(x) = find(Key::from(a.id)) else { continue };
                if !x.enabled {
                    *slot = None;
                    continue;
                }
                let count = u32::from_le_bytes([a.raw[0], a.raw[1], a.raw[2], a.raw[3]]);
                let left = u64::from(count).saturating_sub(x.offset) as u32;
                a.raw[..4].copy_from_slice(&left.to_le_bytes());
            }
            SmartSource::Ata(d)
        }
        SmartSource::Nvme(h) => {
            let mut h = *h;
            if let Some(x) = find(NVME_MEDIA_ERRORS) {
                h.media_errors = if x.enabled { h.media_errors.saturating_sub(u128::from(x.offset)) } else { 0 };
            }
            SmartSource::Nvme(h)
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::{hdd, nvme, nvme_log};
    use crate::{assess, HealthParams};

    #[test]
    fn offset_hides_known_sectors_and_new_ones_still_count() {
        let d = hdd(&[(5, 100, 100, 8, 36)]);
        let before = assess(&d, &HealthParams::default()).health.unwrap();
        let adj = [Adjustment { key: 5, offset: 8, enabled: true }];
        let mut a = d.clone();
        a.smart = apply(&d.smart, &adj);
        assert_eq!(assess(&a, &HealthParams::default()).health, Some(100));
        assert!(before < 100);
        // Two more reallocations after the offset was set lower the health again.
        let d2 = hdd(&[(5, 100, 100, 10, 36)]);
        let mut a2 = d2.clone();
        a2.smart = apply(&d2.smart, &adj);
        assert!(assess(&a2, &HealthParams::default()).health.unwrap() < 100);
    }

    #[test]
    fn disabled_attribute_is_left_out_and_raw_vendor_bytes_kept() {
        let d = hdd(&[(9, 100, 100, 5000, 0), (197, 100, 100, 4, 0)]);
        let mut a = d.clone();
        a.smart = apply(&d.smart, &[Adjustment { key: 197, offset: 0, enabled: false }]);
        assert_eq!(assess(&a, &HealthParams::default()).health, Some(100));
        let SmartSource::Ata(s) = &a.smart else { panic!() };
        assert!(s.get(197).is_none());
        // Inactive adjustments change nothing.
        assert_eq!(apply(&d.smart, &[Adjustment { key: 197, offset: 0, enabled: true }]), d.smart);
    }

    #[test]
    fn owner_temperature_limits() {
        let base = crate::TempLimits { warning_c: 70, critical_c: 80 };
        assert_eq!(temp_limits(&[], base), base);
        let adj = [Adjustment { key: TEMP_WARNING_C, offset: 55, enabled: true }];
        assert_eq!(temp_limits(&adj, base), crate::TempLimits { warning_c: 55, critical_c: 80 });
        let adj = [Adjustment { key: TEMP_WARNING_C, offset: 85, enabled: true }];
        assert_eq!(temp_limits(&adj, base).critical_c, 85, "critical never below warning");
    }

    #[test]
    fn nvme_media_errors() {
        let mut log = nvme_log();
        log.media_errors = 3;
        let d = nvme(log);
        let mut a = d.clone();
        a.smart = apply(&d.smart, &[Adjustment { key: NVME_MEDIA_ERRORS, offset: 3, enabled: true }]);
        let SmartSource::Nvme(h) = &a.smart else { panic!() };
        assert_eq!(h.media_errors, 0);
    }
}
