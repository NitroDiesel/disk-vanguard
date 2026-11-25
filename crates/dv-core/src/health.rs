//! Explainable default health model.
//!
//! Health starts at 100. Every indicator that is not perfect adds a [`Reason`] with a penalty in points; the
//! health is `100 - sum(penalties)`, clamped to 0..=100. Because the penalties are listed, a UI can show exactly
//! why a drive is not at 100. The curves are public parameters ([`HealthParams`]) so they can be tuned or tested.
use alloc::vec::Vec;
use dv_proto::ata::smart_data::{Attribute, SmartData};
use dv_proto::nvme::health::HealthLog;

use crate::attr::{Role, role};
use crate::model::{Drive, MediaKind, ScsiHealth, SmartSource};

/// What triggered a [`Reason`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Indicator {
    /// A pre-failure attribute (id) is at or below its failure threshold.
    ThresholdExceeded(u8),
    ReallocatedSectors,
    PendingSectors,
    OfflineUncorrectable,
    ReportedUncorrect,
    UdmaCrc,
    SpinRetry,
    /// SSD wear-out attribute (id): the normalized value is the remaining life.
    SsdWear(u8),
    /// SSD spare/reserved space attribute (id) below 100.
    SsdSpare(u8),
    NvmeSpareBelowThreshold,
    NvmeSpareLow,
    /// Critical warning bit number (0..=5).
    NvmeCriticalWarning(u8),
    NvmePercentageUsed,
    NvmeMediaErrors,
    NvmeThermalHistory,
    ScsiFailurePrediction,
    ScsiWarning,
    ScsiUncorrected,
    ScsiSsdWear,
}

impl Indicator {
    pub fn describe(&self) -> &'static str {
        match self {
            Self::ThresholdExceeded(_) => "A pre-failure attribute is at or below its failure threshold",
            Self::ReallocatedSectors => "Sectors have been reallocated",
            Self::PendingSectors => "Sectors are waiting to be reallocated (unstable)",
            Self::OfflineUncorrectable => "Sectors could not be corrected during offline scans",
            Self::ReportedUncorrect => "Uncorrectable errors were reported to the host",
            Self::UdmaCrc => "Data transfer (interface CRC) errors",
            Self::SpinRetry => "The motor needed retries to spin up",
            Self::SsdWear(_) => "The SSD has used part of its rated life",
            Self::SsdSpare(_) => "Spare area of the SSD is partly used",
            Self::NvmeSpareBelowThreshold => "Available spare capacity fell below its threshold",
            Self::NvmeSpareLow => "Available spare capacity is below 100%",
            Self::NvmeCriticalWarning(0) => "NVMe critical warning: available spare below threshold",
            Self::NvmeCriticalWarning(1) => "NVMe critical warning: temperature outside operating range",
            Self::NvmeCriticalWarning(2) => "NVMe critical warning: reliability degraded",
            Self::NvmeCriticalWarning(3) => "NVMe critical warning: media is read-only",
            Self::NvmeCriticalWarning(4) => "NVMe critical warning: volatile memory backup failed",
            Self::NvmeCriticalWarning(_) => "NVMe critical warning: persistent memory region is read-only",
            Self::NvmePercentageUsed => "NVMe endurance used",
            Self::NvmeMediaErrors => "NVMe media and data integrity errors",
            Self::NvmeThermalHistory => "The drive spent time above its warning or critical temperature",
            Self::ScsiFailurePrediction => "The drive predicts imminent failure (informational exception 5Dh)",
            Self::ScsiWarning => "The drive reports a warning (informational exception 0Bh)",
            Self::ScsiUncorrected => "Uncorrected read, write or verify errors",
            Self::ScsiSsdWear => "The SSD has used part of its rated life",
        }
    }
}

/// One explained deduction from 100.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reason {
    pub indicator: Indicator,
    /// The observed value behind the reason (raw counter, percentage, bit number or similar).
    pub value: u64,
    /// Points deducted from 100.
    pub penalty: u8,
}

/// Which formula produced a report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Default,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Good,
    Warning,
    Critical,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthReport {
    /// 0..=100, or `None` when the drive exposes nothing to judge.
    pub health: Option<u8>,
    pub reasons: Vec<Reason>,
    pub method: Method,
}

impl HealthReport {
    /// Health 75 and above is good, 40 and above a warning, anything lower critical.
    pub fn status(&self) -> Option<Status> {
        self.health.map(|h| if h >= 75 { Status::Good } else if h >= 40 { Status::Warning } else { Status::Critical })
    }

    pub fn total_penalty(&self) -> u32 {
        self.reasons.iter().map(|r| u32::from(r.penalty)).sum()
    }

    pub(crate) fn unknown(method: Method) -> Self {
        Self { health: None, reasons: Vec::new(), method }
    }

    /// Builds a report from a list of reasons: health is 100 minus the clamped sum, reasons sorted by penalty.
    pub(crate) fn from_reasons(mut reasons: Vec<Reason>, method: Method) -> Self {
        reasons.sort_by_key(|r| core::cmp::Reverse(r.penalty));
        let total: u32 = reasons.iter().map(|r| u32::from(r.penalty)).sum();
        let health = 100u32.saturating_sub(total.min(100)) as u8;
        Self { health: Some(health), reasons, method }
    }
}

/// Penalty growing by `per_doubling` points each time the count doubles: `base + per_doubling * floor(log2(n))`,
/// capped. Zero counts cost nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Curve {
    pub base: u8,
    pub per_doubling: u8,
    pub cap: u8,
}

impl Curve {
    pub fn penalty(&self, count: u64) -> u8 {
        if count == 0 {
            return 0;
        }
        let doublings = 63 - count.leading_zeros();
        (u32::from(self.base) + u32::from(self.per_doubling) * doublings).min(u32::from(self.cap)) as u8
    }
}

/// Tunable parameters of the default model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthParams {
    pub reallocated: Curve,
    pub pending: Curve,
    pub offline_uncorrectable: Curve,
    pub reported_uncorrect: Curve,
    pub crc: Curve,
    pub spin_retry: Curve,
    pub nvme_media_errors: Curve,
    pub scsi_uncorrected: Curve,
    /// Penalty for a pre-failure attribute at or below its threshold.
    pub threshold_exceeded: u8,
    /// Cap for the "spare/reserved space partly used" penalties.
    pub spare_cap: u8,
    pub thermal_warning: u8,
    pub thermal_critical: u8,
    /// Penalty per NVMe critical warning bit 0..=5.
    pub nvme_warning_bits: [u8; 6],
}

impl Default for HealthParams {
    fn default() -> Self {
        Self {
            reallocated: Curve { base: 4, per_doubling: 3, cap: 60 },
            pending: Curve { base: 10, per_doubling: 4, cap: 60 },
            offline_uncorrectable: Curve { base: 10, per_doubling: 4, cap: 60 },
            reported_uncorrect: Curve { base: 8, per_doubling: 4, cap: 50 },
            crc: Curve { base: 2, per_doubling: 2, cap: 15 },
            spin_retry: Curve { base: 8, per_doubling: 4, cap: 40 },
            nvme_media_errors: Curve { base: 10, per_doubling: 5, cap: 55 },
            scsi_uncorrected: Curve { base: 5, per_doubling: 4, cap: 50 },
            threshold_exceeded: 90,
            spare_cap: 50,
            thermal_warning: 3,
            thermal_critical: 10,
            nvme_warning_bits: [100, 10, 65, 90, 30, 20],
        }
    }
}

/// Assesses a drive with the default explainable model.
pub fn assess(drive: &Drive, p: &HealthParams) -> HealthReport {
    match &drive.smart {
        SmartSource::Ata(d) => assess_ata(d, drive.identity.media, p),
        SmartSource::Nvme(h) => assess_nvme(h, p),
        SmartSource::Scsi(s) => assess_scsi(s, p),
        SmartSource::None => HealthReport::unknown(Method::Default),
    }
}

fn push(reasons: &mut Vec<Reason>, indicator: Indicator, value: u64, penalty: u8) {
    if penalty > 0 {
        reasons.push(Reason { indicator, value, penalty });
    }
}

/// The counter part of a raw value: the low 32 bits (upper bytes hold vendor flags on some firmware).
fn count(a: &Attribute) -> u64 {
    a.raw48() & 0xFFFF_FFFF
}

/// Remaining life percentage of an SSD from the wear-out attributes (lowest wins), with the attribute id.
/// Attribute 231 only counts when a separate temperature attribute 194 exists (otherwise 231 is the temperature).
pub fn ssd_life_remaining(d: &SmartData) -> Option<(u8, u8)> {
    d.iter()
        .filter(|a| role(a.id) == Role::SsdLifeRemaining)
        .filter(|a| a.id != 231 || d.get(194).is_some())
        .filter(|a| (1..=100).contains(&a.current))
        .map(|a| (a.id, a.current))
        .min_by_key(|&(_, v)| v)
}

fn assess_ata(d: &SmartData, media: MediaKind, p: &HealthParams) -> HealthReport {
    if d.iter().next().is_none() {
        return HealthReport::unknown(Method::Default);
    }
    let mut r = Vec::new();
    for a in d.iter() {
        if a.prefailure() && a.failing_now() {
            push(&mut r, Indicator::ThresholdExceeded(a.id), u64::from(a.current), p.threshold_exceeded);
        }
        let (indicator, curve) = match role(a.id) {
            Role::ReallocatedSectors => (Indicator::ReallocatedSectors, p.reallocated),
            Role::PendingSectors => (Indicator::PendingSectors, p.pending),
            Role::OfflineUncorrectable => (Indicator::OfflineUncorrectable, p.offline_uncorrectable),
            Role::ReportedUncorrect => (Indicator::ReportedUncorrect, p.reported_uncorrect),
            Role::UdmaCrc => (Indicator::UdmaCrc, p.crc),
            Role::SpinRetry if media != MediaKind::Ssd => (Indicator::SpinRetry, p.spin_retry),
            Role::SsdSpareRemaining if media == MediaKind::Ssd => {
                if (1..100).contains(&a.current) {
                    let pen = ((100 - u32::from(a.current)) / 2).min(u32::from(p.spare_cap)) as u8;
                    push(&mut r, Indicator::SsdSpare(a.id), u64::from(a.current), pen);
                }
                continue;
            }
            _ => continue,
        };
        let n = count(a);
        push(&mut r, indicator, n, curve.penalty(n));
    }
    if media == MediaKind::Ssd
        && let Some((id, remaining)) = ssd_life_remaining(d) {
            push(&mut r, Indicator::SsdWear(id), u64::from(remaining), 100 - remaining);
        }
    HealthReport::from_reasons(r, Method::Default)
}

fn assess_nvme(h: &HealthLog, p: &HealthParams) -> HealthReport {
    let mut r = Vec::new();
    for bit in 0..6u8 {
        if h.critical_warning & (1 << bit) != 0 {
            push(&mut r, Indicator::NvmeCriticalWarning(bit), u64::from(bit), p.nvme_warning_bits[usize::from(bit)]);
        }
    }
    if h.available_spare < h.available_spare_threshold {
        push(&mut r, Indicator::NvmeSpareBelowThreshold, u64::from(h.available_spare), 100);
    } else if (1..100).contains(&h.available_spare) {
        let pen = ((100 - u32::from(h.available_spare)) / 2).min(u32::from(p.spare_cap)) as u8;
        push(&mut r, Indicator::NvmeSpareLow, u64::from(h.available_spare), pen);
    }
    push(&mut r, Indicator::NvmePercentageUsed, u64::from(h.percentage_used), h.percentage_used.min(100));
    let media = u64::try_from(h.media_errors).unwrap_or(u64::MAX);
    push(&mut r, Indicator::NvmeMediaErrors, media, p.nvme_media_errors.penalty(media));
    if h.critical_temp_minutes > 0 {
        push(&mut r, Indicator::NvmeThermalHistory, u64::from(h.critical_temp_minutes), p.thermal_critical);
    } else if h.warning_temp_minutes > 0 {
        push(&mut r, Indicator::NvmeThermalHistory, u64::from(h.warning_temp_minutes), p.thermal_warning);
    }
    HealthReport::from_reasons(r, Method::Default)
}

fn assess_scsi(s: &ScsiHealth, p: &HealthParams) -> HealthReport {
    let uncorrected = [s.uncorrected_read, s.uncorrected_write, s.uncorrected_verify];
    if s.ie_asc.is_none() && s.percent_used.is_none() && uncorrected.iter().all(Option::is_none) {
        return HealthReport::unknown(Method::Default);
    }
    let mut r = Vec::new();
    match s.ie_asc {
        Some(0x5D) => push(&mut r, Indicator::ScsiFailurePrediction, 0x5D, 100),
        Some(0x0B) => push(&mut r, Indicator::ScsiWarning, 0x0B, 50),
        _ => {}
    }
    let total = uncorrected.iter().flatten().fold(0u64, |a, &b| a.saturating_add(b));
    push(&mut r, Indicator::ScsiUncorrected, total, p.scsi_uncorrected.penalty(total));
    if let Some(u) = s.percent_used {
        push(&mut r, Indicator::ScsiSsdWear, u64::from(u), u.min(100));
    }
    HealthReport::from_reasons(r, Method::Default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::testutil::*;

    fn h(d: &Drive) -> u8 {
        assess(d, &HealthParams::default()).health.unwrap()
    }

    #[test]
    fn curve_math() {
        let c = Curve { base: 4, per_doubling: 3, cap: 60 };
        assert_eq!(c.penalty(0), 0);
        assert_eq!(c.penalty(1), 4);
        assert_eq!(c.penalty(2), 7);
        assert_eq!(c.penalty(3), 7);
        assert_eq!(c.penalty(4), 10);
        assert_eq!(c.penalty(u64::MAX), 60);
    }

    #[test]
    fn clean_hdd_is_perfect() {
        let d = hdd(&[(1, 100, 100, 0, 6), (5, 100, 100, 0, 36), (9, 99, 99, 500, 0), (197, 100, 100, 0, 0), (198, 100, 100, 0, 0), (199, 200, 200, 0, 0)]);
        let r = assess(&d, &HealthParams::default());
        assert_eq!(r.health, Some(100));
        assert!(r.reasons.is_empty());
        assert_eq!(r.status(), Some(Status::Good));
    }

    #[test]
    fn each_ata_indicator_contributes_a_reason() {
        let d = hdd(&[
            (5, 100, 100, 8, 36),    // 4 + 3*3 = 13
            (10, 100, 100, 1, 97),   // 8
            (187, 100, 100, 2, 0),   // 8 + 4 = 12
            (197, 100, 100, 1, 0),   // 10
            (198, 100, 100, 1, 0),   // 10
            (199, 200, 200, 4, 0),   // 2 + 2*2 = 6
        ]);
        let r = assess(&d, &HealthParams::default());
        let pen = |i: Indicator| r.reasons.iter().find(|x| x.indicator == i).map(|x| x.penalty);
        assert_eq!(pen(Indicator::ReallocatedSectors), Some(13));
        assert_eq!(pen(Indicator::SpinRetry), Some(8));
        assert_eq!(pen(Indicator::ReportedUncorrect), Some(12));
        assert_eq!(pen(Indicator::PendingSectors), Some(10));
        assert_eq!(pen(Indicator::OfflineUncorrectable), Some(10));
        assert_eq!(pen(Indicator::UdmaCrc), Some(6));
        assert_eq!(r.total_penalty(), 59);
        assert_eq!(r.health, Some(41));
        assert_eq!(r.status(), Some(Status::Warning));
        // Sorted by penalty, largest first.
        assert!(r.reasons.windows(2).all(|w| w[0].penalty >= w[1].penalty));
    }

    #[test]
    fn threshold_exceeded_dominates() {
        // Pre-failure attribute 5 at its threshold.
        let d = hdd(&[(5, 36, 36, 0, 36)]);
        let r = assess(&d, &HealthParams::default());
        assert_eq!(r.reasons[0].indicator, Indicator::ThresholdExceeded(5));
        assert_eq!(r.health, Some(10));
        assert_eq!(r.status(), Some(Status::Critical));
        // Non pre-failure attribute below threshold does not trigger it.
        let d = hdd(&[(199, 10, 10, 0, 50)]);
        assert_eq!(h(&d), 100);
    }

    #[test]
    fn health_is_clamped_at_zero() {
        let d = hdd(&[(5, 1, 1, 60_000, 36), (197, 100, 100, 5000, 0), (198, 100, 100, 5000, 0)]);
        assert_eq!(h(&d), 0);
    }

    #[test]
    fn spin_retry_ignored_on_ssd_wear_counts_on_ssd() {
        let d = ssd(&[(10, 100, 100, 5, 0), (177, 80, 80, 300, 0)]);
        let r = assess(&d, &HealthParams::default());
        assert!(r.reasons.iter().all(|x| x.indicator != Indicator::SpinRetry));
        assert_eq!(r.reasons[0].indicator, Indicator::SsdWear(177));
        assert_eq!(r.health, Some(80));
        // The same attribute on an HDD is not a wear indicator.
        let d = hdd(&[(177, 80, 80, 300, 0)]);
        assert_eq!(h(&d), 100);
    }

    #[test]
    fn lowest_wear_attribute_wins_and_231_needs_a_194() {
        let d = ssd(&[(177, 90, 90, 0, 0), (233, 70, 70, 0, 0), (194, 60, 60, 33, 0)]);
        assert_eq!(ssd_life_remaining(match &d.smart { SmartSource::Ata(s) => s, _ => unreachable!() }), Some((233, 70)));
        // 231 without 194 is the temperature attribute.
        let d = ssd(&[(231, 40, 40, 40, 0)]);
        assert_eq!(h(&d), 100);
        let d = ssd(&[(231, 40, 40, 0, 0), (194, 60, 60, 33, 0)]);
        assert_eq!(h(&d), 40);
        // Out-of-range normalized values (e.g. 253) are ignored.
        let d = ssd(&[(233, 253, 253, 0, 0)]);
        assert_eq!(h(&d), 100);
    }

    #[test]
    fn ssd_spare_space() {
        let d = ssd(&[(232, 80, 80, 0, 10)]);
        let r = assess(&d, &HealthParams::default());
        assert_eq!(r.reasons[0], Reason { indicator: Indicator::SsdSpare(232), value: 80, penalty: 10 });
        assert_eq!(r.health, Some(90));
    }

    #[test]
    fn upper_raw_bytes_do_not_inflate_counters() {
        // Vendor flags in the upper 16 raw bits must not turn 3 reallocated sectors into a huge number.
        let d = hdd(&[(5, 100, 100, 3 | (0xFFFFu64 << 32), 36)]);
        assert_eq!(h(&d), 100 - 7);
    }

    #[test]
    fn empty_or_missing_payload_is_unknown() {
        assert_eq!(assess(&hdd(&[]), &HealthParams::default()).health, None);
        let d = Drive::new(identity(MediaKind::Hdd, crate::model::BusKind::Usb), SmartSource::None);
        assert_eq!(assess(&d, &HealthParams::default()).health, None);
    }

    #[test]
    fn nvme_healthy_and_worn() {
        assert_eq!(h(&nvme(nvme_log())), 97);
        let mut l = nvme_log();
        l.percentage_used = 100;
        assert_eq!(h(&nvme(l)), 0);
        l.percentage_used = 250; // spec allows > 100
        assert_eq!(h(&nvme(l)), 0);
    }

    #[test]
    fn nvme_spare_and_warning_bits() {
        let mut l = nvme_log();
        l.percentage_used = 0;
        l.available_spare = 90;
        assert_eq!(h(&nvme(l)), 95);
        l.available_spare = 9; // below threshold 10
        l.critical_warning = 1;
        let r = assess(&nvme(l), &HealthParams::default());
        assert_eq!(r.health, Some(0));
        assert!(r.reasons.iter().any(|x| x.indicator == Indicator::NvmeSpareBelowThreshold));
        assert!(r.reasons.iter().any(|x| x.indicator == Indicator::NvmeCriticalWarning(0)));

        let mut l = nvme_log();
        l.percentage_used = 0;
        l.critical_warning = 1 << 2; // reliability degraded
        assert_eq!(h(&nvme(l)), 35);
        l.critical_warning = 1 << 1; // temperature
        assert_eq!(h(&nvme(l)), 90);
    }

    #[test]
    fn nvme_media_errors_and_thermal_history() {
        let mut l = nvme_log();
        l.percentage_used = 0;
        l.media_errors = 1;
        assert_eq!(h(&nvme(l)), 90);
        l.media_errors = 1 << 40;
        assert_eq!(h(&nvme(l)), 45);
        l.media_errors = 0;
        l.warning_temp_minutes = 4;
        assert_eq!(h(&nvme(l)), 97);
        l.critical_temp_minutes = 1;
        assert_eq!(h(&nvme(l)), 90);
    }

    #[test]
    fn scsi_rules() {
        let mk = |s: ScsiHealth| Drive::new(identity(MediaKind::Unknown, crate::model::BusKind::Sas), SmartSource::Scsi(s));
        assert_eq!(assess(&mk(ScsiHealth::default()), &HealthParams::default()).health, None);
        assert_eq!(h(&mk(ScsiHealth { ie_asc: Some(0), ..Default::default() })), 100);
        assert_eq!(h(&mk(ScsiHealth { ie_asc: Some(0x5D), ..Default::default() })), 0);
        assert_eq!(h(&mk(ScsiHealth { ie_asc: Some(0x0B), ..Default::default() })), 50);
        assert_eq!(h(&mk(ScsiHealth { uncorrected_read: Some(1), uncorrected_write: Some(0), ..Default::default() })), 95);
        assert_eq!(h(&mk(ScsiHealth { percent_used: Some(30), ..Default::default() })), 70);
        let r = assess(&mk(ScsiHealth { uncorrected_read: Some(u64::MAX), uncorrected_verify: Some(5), ..Default::default() }), &HealthParams::default());
        assert_eq!(r.health, Some(50));
    }

    #[test]
    fn every_reason_is_described() {
        let all = [Indicator::ReallocatedSectors, Indicator::NvmeCriticalWarning(3), Indicator::SsdWear(177)];
        assert!(all.iter().all(|i| !i.describe().is_empty()));
    }
}
