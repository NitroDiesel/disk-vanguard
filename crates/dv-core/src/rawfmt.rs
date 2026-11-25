//! Human-readable interpretation of ATA attribute raw values. Vendors pack several numbers into the 48-bit raw field,
//! so printing it as one integer is often misleading. Examples:
//! - Seagate error rates hold an error count in the top 16 bits over an operation count in the low 32.
//! - Temperatures carry the lifetime min/max in bytes 2 and 4.
//! - Lifetime-write counters are in LBAs, GiB or 32 MiB units, depending on the controller.
//!
//! The rules below follow publicly documented vendor formats. Anything unknown falls back to the plain integer.
//! Callers display the decoded text next to the raw value, never instead of it.

use alloc::format;
use alloc::string::{String, ToString};

use crate::attr::{attribute_name_for, contains_ignore_case};
use crate::power::PowerOnUnit;

fn starts_ignore_case(h: &str, n: &str) -> bool {
    h.len() >= n.len() && h.as_bytes()[..n.len()].eq_ignore_ascii_case(n.as_bytes())
}

/// Seagate hard disks: `ST…` model numbers (not `STT…` SSDs) or the vendor name.
pub fn is_seagate_hdd(model: &str, ssd: bool) -> bool {
    let m = model.trim();
    !ssd && ((starts_ignore_case(m, "ST") && !starts_ignore_case(m, "STT")) || contains_ignore_case(m, "SEAGATE"))
}

fn u16_at(raw: &[u8; 7], i: usize) -> u64 {
    u64::from(raw[i]) | (u64::from(raw[i + 1]) << 8)
}

fn u32_low(raw: &[u8; 7]) -> u64 {
    u64::from(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn raw48(raw: &[u8; 7]) -> u64 {
    raw[..6].iter().rev().fold(0u64, |v, b| (v << 8) | u64::from(*b))
}

/// `1234567` → `1,234,567`.
pub fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut o = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            o.push(',');
        }
        o.push(c);
    }
    o
}

/// Decimal byte size: `12.79 TB`, `512.0 GB`, `840 MB`.
pub fn bytes(b: u128) -> String {
    let f = b as f64;
    if f >= 1e15 {
        format!("{:.2} PB", f / 1e15)
    } else if f >= 1e12 {
        format!("{:.2} TB", f / 1e12)
    } else if f >= 1e9 {
        format!("{:.1} GB", f / 1e9)
    } else {
        format!("{:.0} MB", f / 1e6)
    }
}

/// Interpretation of attribute `id`'s raw bytes for this drive, when one is known. `None` means the plain integer is
/// already the right reading.
pub fn decode(model: &str, ssd: bool, id: u8, raw: &[u8; 7], unit: PowerOnUnit) -> Option<String> {
    let seagate = is_seagate_hdd(model, ssd);
    match id {
        // Temperature and airflow temperature: current in byte 0; many drives keep lifetime min and max in bytes 2/4.
        190 | 194 => {
            let cur = raw[0];
            if cur == 0 || cur > 125 {
                return None;
            }
            let (a, b) = (raw[2], raw[4]);
            let (lo, hi) = (a.min(b), a.max(b));
            if lo > 0 && hi < 126 && lo <= cur && cur <= hi && hi > lo {
                Some(format!("{cur} °C (min {lo}, max {hi})"))
            } else {
                Some(format!("{cur} °C"))
            }
        }
        // Power-on time. Only the low 32 bits count; Seagate keeps milliseconds in the upper bytes.
        9 => {
            let v = u32_low(raw);
            Some(match unit {
                PowerOnUnit::Hours => format!("{} h", grouped(v)),
                PowerOnUnit::Minutes => format!("{} h {} min", grouped(v / 60), v % 60),
                PowerOnUnit::HalfMinutes => format!("{} h {} min", grouped(v / 120), (v % 120) / 2),
                PowerOnUnit::Seconds => format!("{} h {} min", grouped(v / 3600), (v % 3600) / 60),
            })
        }
        // Seagate error rates: errors in bytes 4-5 over the operation count in the low 32 bits.
        1 | 7 | 195 if seagate => {
            let (errors, ops) = (u16_at(raw, 4), u32_low(raw));
            Some(format!("{} errors / {} operations", grouped(errors), grouped(ops)))
        }
        // Seagate command timeouts: three 16-bit counters (all, > 5 s, > 7.5 s).
        188 if seagate => Some(format!("{} total · {} > 5 s · {} > 7.5 s", u16_at(raw, 0), u16_at(raw, 2), u16_at(raw, 4))),
        // Seagate head flying hours share the power-on-hours packing.
        240 if seagate => Some(format!("{} h", grouped(u32_low(raw)))),
        // Spin-up time: milliseconds in the low 16 bits (the upper bytes hold an average or vendor data).
        3 if !ssd => {
            let ms = u16_at(raw, 0);
            (ms > 0).then(|| format!("{} ms", grouped(ms)))
        }
        // Lifetime host writes/reads. The unit depends on the controller, and the vendor attribute name states it.
        241 | 242 | 246 | 233 | 234 | 249 | 177 | 173 => {
            let name = attribute_name_for(model, ssd, id);
            let lower = name.to_ascii_lowercase();
            let unit_bytes: u128 = if lower.contains("32mib") || lower.contains("32 mib") {
                32 << 20
            } else if lower.contains("gib") || lower.contains("(gb)") || lower.contains(" gb") {
                1 << 30
            } else if lower.contains("lba") && (lower.contains("written") || lower.contains("read")) {
                512
            } else {
                return None;
            };
            let v = raw48(raw);
            (v > 0).then(|| bytes(u128::from(v) * unit_bytes))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(b: [u8; 6]) -> [u8; 7] {
        [b[0], b[1], b[2], b[3], b[4], b[5], 0]
    }

    #[test]
    fn temperature_min_max() {
        assert_eq!(decode("WDC WD40EFRX", false, 194, &raw([38, 0, 18, 0, 52, 0]), PowerOnUnit::Hours).as_deref(), Some("38 °C (min 18, max 52)"));
        assert_eq!(decode("X", false, 194, &raw([38, 0, 0, 0, 0, 0]), PowerOnUnit::Hours).as_deref(), Some("38 °C"));
        // Bytes that are not a plausible min/max are ignored.
        assert_eq!(decode("X", false, 194, &raw([38, 0, 200, 0, 7, 0]), PowerOnUnit::Hours).as_deref(), Some("38 °C"));
        assert_eq!(decode("X", false, 194, &raw([0, 0, 0, 0, 0, 0]), PowerOnUnit::Hours), None);
    }

    #[test]
    fn seagate_packed_error_rates() {
        // 3 errors in 0x0102_0304 operations.
        let r = raw([0x04, 0x03, 0x02, 0x01, 0x03, 0x00]);
        assert_eq!(decode("ST4000DM004-2CV104", false, 7, &r, PowerOnUnit::Hours).as_deref(), Some("3 errors / 16,909,060 operations"));
        // Other vendors and Seagate SSDs: plain integer.
        assert_eq!(decode("WDC WD40EFRX", false, 7, &r, PowerOnUnit::Hours), None);
        assert_eq!(decode("STT Seagate SSD", true, 7, &r, PowerOnUnit::Hours), None);
        assert_eq!(decode("ST4000DM004", false, 188, &raw([1, 0, 2, 0, 3, 0]), PowerOnUnit::Hours).as_deref(), Some("1 total · 2 > 5 s · 3 > 7.5 s"));
    }

    #[test]
    fn power_on_units() {
        // Seagate: milliseconds in the upper bytes are ignored.
        let r = raw([0x10, 0x27, 0, 0, 0xAA, 0xBB]);
        assert_eq!(decode("ST2000", false, 9, &r, PowerOnUnit::Hours).as_deref(), Some("10,000 h"));
        assert_eq!(decode("MAXTOR 6L250", false, 9, &raw([0x9C, 0x00, 0, 0, 0, 0]), PowerOnUnit::Minutes).as_deref(), Some("2 h 36 min"));
    }

    #[test]
    fn lifetime_writes_use_vendor_units() {
        // Samsung 241 counts LBAs.
        let v = 25_000_000_000u64.to_le_bytes();
        let r = raw([v[0], v[1], v[2], v[3], v[4], v[5]]);
        assert_eq!(decode("Samsung SSD 870 EVO 1TB", true, 241, &r, PowerOnUnit::Hours).as_deref(), Some("12.80 TB"));
        // An unknown attribute meaning stays undecoded.
        assert_eq!(decode("Generic HDD", false, 233, &r, PowerOnUnit::Hours), None);
    }

    #[test]
    fn grouping() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(1234567), "1,234,567");
        assert_eq!(bytes(12_790_000_000_000), "12.79 TB");
    }
}
