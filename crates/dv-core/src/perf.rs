//! Performance indicator (0..=100).
//!
//! ATA drives get three parts: link transfer mode 0..=50, interface
//! CRC events in the last 31 days 0..=25 and seek performance 0..=25. A part whose input is unavailable scores full
//! marks. SCSI reports only the informational-exception state, NVMe has no indicator.
use crate::fmath::round_ties_even;
use crate::model::{Drive, SmartSource};

/// Platform-supplied inputs the SMART data alone does not hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PerfInputs {
    /// Current and maximum supported UDMA/SATA transfer mode index. `None` = unknown.
    pub transfer_mode: Option<(u8, u8)>,
    /// The link is native SATA (always scores full marks for the transfer part).
    pub native_sata: bool,
    /// Number of interface CRC error events recorded in the last 31 days. `None` = not tracked.
    pub crc_events_31d: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PerfReport {
    pub total: u8,
    pub transfer: u8,
    pub crc: u8,
    pub seek: u8,
}

/// Position of a normalized attribute value between its failure threshold and the value a new drive reports
/// (0.0 = at/below the threshold, 1.0 = as new). The "as new" value is assumed from the threshold: attributes with
/// high thresholds start at 200 or 253 on some firmware, everything else at 100.
pub fn normalized_ratio(threshold: u8, value: u8) -> f64 {
    let t = u32::from(threshold);
    let v = u32::from(value);
    let mut initial = match t {
        63 => 253,
        101..=200 => 200,
        201..=255 => 253,
        _ => 100,
    };
    if matches!(t, 157 | 180 | 187) {
        initial = 253;
    }
    if v < t || t >= initial {
        0.0
    } else if v > initial {
        1.0
    } else {
        1.0 - f64::from(initial - v) / f64::from(initial - t)
    }
}

fn transfer_score(inputs: &PerfInputs) -> u8 {
    if inputs.native_sata {
        return 50;
    }
    match inputs.transfer_mode {
        None | Some((0, 0)) => 50,
        Some((0, _)) => 0,
        Some((cur, max)) => {
            let (cur, max) = (u32::from(cur), u32::from(max.max(1)));
            ((50 * cur.min(max) + max / 2) / max).min(50) as u8
        }
    }
}

fn crc_score(inputs: &PerfInputs) -> u8 {
    25 - inputs.crc_events_31d.map_or(0, |n| n.min(25)) as u8
}

fn seek_score(drive: &Drive) -> u8 {
    let SmartSource::Ata(d) = &drive.smart else { return 25 };
    let Some(a) = d.get(8) else { return 25 };
    let thr = a.threshold.unwrap_or(0);
    if a.current == 0 && thr == 0 && drive.is_ssd() {
        return 25;
    }
    round_ties_even(normalized_ratio(thr, a.current) * 25.0) as u8
}

/// Performance indicator with its parts for ATA drives; `None` where the device class has no indicator.
pub fn performance(drive: &Drive, inputs: &PerfInputs) -> Option<PerfReport> {
    match &drive.smart {
        SmartSource::Ata(_) => {
            let (transfer, crc, seek) = (transfer_score(inputs), crc_score(inputs), seek_score(drive));
            Some(PerfReport { total: (transfer + crc + seek).min(100), transfer, crc, seek })
        }
        SmartSource::Scsi(s) => match s.ie_asc {
            Some(0x5D) => Some(PerfReport { total: 0, transfer: 0, crc: 0, seek: 0 }),
            Some(0x0B) => Some(PerfReport { total: 50, transfer: 50, crc: 0, seek: 0 }),
            _ => None,
        },
        SmartSource::Nvme(_) | SmartSource::None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{BusKind, MediaKind, ScsiHealth, testutil::*};

    #[test]
    fn ratio_matches_documented_example() {
        // threshold 36, value 84, initial 100 -> 0.75
        assert!((normalized_ratio(36, 84) - 0.75).abs() < 1e-12);
        assert_eq!(normalized_ratio(36, 36), 0.0);
        assert_eq!(normalized_ratio(36, 10), 0.0);
        assert_eq!(normalized_ratio(36, 120), 1.0);
        // t >= initial gives 0.
        assert_eq!(normalized_ratio(100, 100), 0.0);
        // High-threshold family starts at 253.
        assert!((normalized_ratio(187, 253) - 1.0).abs() < 1e-12);
        assert!((normalized_ratio(63, 158) - (1.0 - 95.0 / 190.0)).abs() < 1e-12);
    }

    #[test]
    fn documented_example_is_70() {
        // 25 (CRC) + 25 (seek) + 2/5 * 50 (transfer) = 70
        let d = hdd(&[(8, 100, 100, 0, 30)]);
        let r = performance(&d, &PerfInputs { transfer_mode: Some((2, 5)), native_sata: false, crc_events_31d: Some(0) }).unwrap();
        assert_eq!((r.transfer, r.crc, r.seek, r.total), (20, 25, 25, 70));
    }

    #[test]
    fn transfer_special_cases() {
        let d = hdd(&[]);
        let t = |tm: Option<(u8, u8)>, native: bool| performance(&d, &PerfInputs { transfer_mode: tm, native_sata: native, crc_events_31d: None }).unwrap().transfer;
        assert_eq!(t(None, false), 50);
        assert_eq!(t(Some((0, 0)), false), 50);
        assert_eq!(t(Some((0, 6)), false), 0);
        assert_eq!(t(Some((6, 6)), false), 50);
        assert_eq!(t(Some((9, 6)), false), 50);
        assert_eq!(t(Some((1, 6)), true), 50);
    }

    #[test]
    fn crc_events_reduce_score() {
        let d = hdd(&[]);
        let c = |n| performance(&d, &PerfInputs { crc_events_31d: n, ..Default::default() }).unwrap().crc;
        assert_eq!(c(None), 25);
        assert_eq!(c(Some(0)), 25);
        assert_eq!(c(Some(10)), 15);
        assert_eq!(c(Some(500)), 0);
    }

    #[test]
    fn seek_attribute_scales() {
        let d = hdd(&[(8, 84, 84, 0, 36)]);
        assert_eq!(performance(&d, &PerfInputs::default()).unwrap().seek, 19); // 0.75 * 25 = 18.75
        let d = hdd(&[(8, 30, 30, 0, 36)]);
        assert_eq!(performance(&d, &PerfInputs::default()).unwrap().seek, 0);
        // SSD with a zeroed attribute: not penalized.
        let d = ssd(&[(8, 0, 0, 0, 0)]);
        assert_eq!(performance(&d, &PerfInputs::default()).unwrap().seek, 25);
        // Total never exceeds 100.
        assert_eq!(performance(&hdd(&[]), &PerfInputs::default()).unwrap().total, 100);
    }

    #[test]
    fn other_device_classes() {
        let scsi = |asc| {
            Drive::new(
                identity(MediaKind::Unknown, BusKind::Sas),
                SmartSource::Scsi(ScsiHealth { ie_asc: asc, ..Default::default() }),
            )
        };
        assert_eq!(performance(&scsi(Some(0x5D)), &PerfInputs::default()).map(|r| r.total), Some(0));
        assert_eq!(performance(&scsi(Some(0x0B)), &PerfInputs::default()).map(|r| r.total), Some(50));
        assert_eq!(performance(&scsi(None), &PerfInputs::default()), None);
        assert_eq!(performance(&nvme(nvme_log()), &PerfInputs::default()), None);
    }
}
