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
        241 | 242 | 246 | 233 | 234 | 249 | 177 | 173 => lifetime_bytes(model, ssd, id, raw).map(bytes),
        _ => None,
    }
}

/// Bytes counted by a lifetime host write or read attribute (241, 242, 246, 233, 234, 249, 177, 173), when the vendor
/// attribute name states its unit (LBAs, 32 MiB or GiB). `None` when the unit is unknown or the counter is zero.
pub fn lifetime_bytes(model: &str, ssd: bool, id: u8, raw: &[u8; 7]) -> Option<u128> {
    if !matches!(id, 241 | 242 | 246 | 233 | 234 | 249 | 177 | 173) {
        return None;
    }
    let lower = attribute_name_for(model, ssd, id).to_ascii_lowercase();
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
    (v > 0).then(|| u128::from(v) * unit_bytes)
}

/// Decodes a raw value given in one of the smartmontools drive-database formats (`-v ID,FORMAT`). `None` for the
/// plain integer formats, byte-order variants (`FORMAT:ORDER`) and formats that [`decode`] already covers
/// (temperatures).
///
/// A format may end in a byte order after a colon ("raw24/raw24:z54z10"), most significant byte first: `0`-`5` are
/// the raw bytes, `r` the reserved byte, `v` the current value, `w` the worst value and `z` a zero byte. A trailing
/// `+` or `-` (the database's "increasing" marker) is ignored.
pub fn decode_format(fmt: &str, raw: &[u8; 7], current: u8, worst: u8) -> Option<String> {
    let fmt = fmt.trim_end_matches(['+', '-']);
    let Some((base, order)) = fmt.split_once(':') else { return decode_base(fmt, raw) };
    if order.is_empty() || order.len() > 8 {
        return None;
    }
    let mut b = [0u8; 8];
    for (k, c) in order.bytes().rev().enumerate() {
        b[k] = match c {
            b'0'..=b'5' => raw[usize::from(c - b'0')],
            b'r' => raw[6],
            b'v' => current,
            b'w' => worst,
            b'z' => 0,
            _ => return None,
        };
    }
    let v = u64::from_le_bytes(b);
    Some(match base {
        "raw48" | "raw56" | "raw64" => grouped(v),
        "hex48" => format!("0x{:012x}", v & 0xFFFF_FFFF_FFFF),
        "hex56" => format!("0x{:014x}", v & 0xFF_FFFF_FFFF_FFFF),
        "hex64" => format!("0x{v:016x}"),
        _ => return decode_base(base, &[b[0], b[1], b[2], b[3], b[4], b[5], b[6]]),
    })
}

fn decode_base(fmt: &str, raw: &[u8; 7]) -> Option<String> {
    let v48 = raw48(raw);
    let v56 = v48 | (u64::from(raw[6]) << 48);
    let w = |i: usize| u16_at(raw, 2 * i);
    let hm = |minutes: u64| format!("{} h {} min", grouped(minutes / 60), minutes % 60);
    Some(match fmt {
        "raw8" => format!("{} {} {} {} {} {}", raw[5], raw[4], raw[3], raw[2], raw[1], raw[0]),
        "raw16" => format!("{} {} {}", w(2), w(1), w(0)),
        "hex48" => format!("0x{v48:012x}"),
        "hex56" => format!("0x{v56:014x}"),
        // The 64-bit forms include the reserved byte, the only byte past the 48-bit value that the attribute carries.
        "hex64" => format!("0x{v56:016x}"),
        "raw64" if raw[6] != 0 => grouped(v56),
        "raw24/raw24" => format!("{} / {}", grouped(v48 >> 24), grouped(v48 & 0xFF_FFFF)),
        "raw24/raw32" => format!("{} / {}", grouped(v56 >> 32), grouped(v56 & 0xFFFF_FFFF)),
        "raw16(raw16)" if w(1) != 0 || w(2) != 0 => format!("{} ({} {})", grouped(w(0)), w(2), w(1)),
        "raw16(avg16)" if w(1) != 0 => format!("{} (average {})", grouped(w(0)), grouped(w(1))),
        "raw24(raw8)" if raw[3] | raw[4] | raw[5] != 0 => format!("{} ({} {} {})", grouped(v48 & 0xFF_FFFF), raw[5], raw[4], raw[3]),
        "temp10x" | "10xCelsius" => format!("{}.{} °C", w(0) / 10, w(0) % 10),
        "sec2hour" => format!("{} {} s", hm(v48 / 60), v48 % 60),
        "min2hour" => hm(u32_low(raw)),
        "halfmin2hour" => hm(u32_low(raw) / 2),
        "msec24hour32" => {
            let ms = v56 >> 32;
            format!("{} h {} min {} s", grouped(u32_low(raw)), ms / 60_000, (ms / 1000) % 60)
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_format(fmt: &str, raw: &[u8; 7]) -> Option<String> {
        super::decode_format(fmt, raw, 100, 90)
    }

    #[test]
    fn drive_database_byte_orders() {
        let f = super::decode_format;
        // Two 16-bit counters in bytes 4-5 and 0-1, with zero bytes between.
        assert_eq!(f("raw24/raw24:z54z10", &[1, 0, 0xEE, 0xEE, 3, 0, 0], 100, 100).as_deref(), Some("3 / 1"));
        assert_eq!(f("hex64:w012345r", &[1, 2, 3, 4, 5, 6, 7], 100, 9).as_deref(), Some("0x0901020304050607"));
        assert_eq!(f("hex48:w01234", &[1, 2, 3, 4, 5, 0xFF, 0], 100, 9).as_deref(), Some("0x090102030405"));
        assert_eq!(f("raw24/raw32:zvzzzw", &[0; 7], 100, 90).as_deref(), Some("100 / 90"));
        assert_eq!(f("raw48:54321", &[0xFF, 1, 0, 0, 0, 0, 0], 100, 100).as_deref(), Some("1"));
        assert_eq!(f("raw24/raw32:04321", &[2, 0, 0, 0, 1, 0, 0], 100, 100).as_deref(), Some("2 / 16,777,216"));
        // The "increasing" marker does not change the reading; unknown order letters give up.
        assert_eq!(f("raw16+", &[1, 0, 2, 0, 3, 0, 0], 100, 100).as_deref(), Some("3 2 1"));
        assert_eq!(f("raw48:54q210", &[0; 7], 100, 100), None);
    }

    #[test]
    fn drive_database_formats() {
        let r = |b: [u8; 7]| b;
        assert_eq!(decode_format("raw24/raw32", &r([0x10, 0, 0, 0, 0x05, 0, 0])).as_deref(), Some("5 / 16"));
        assert_eq!(decode_format("raw24/raw24", &r([3, 0, 0, 2, 0, 0, 0])).as_deref(), Some("2 / 3"));
        assert_eq!(decode_format("raw16(raw16)", &r([7, 0, 1, 0, 2, 0, 0])).as_deref(), Some("7 (2 1)"));
        assert_eq!(decode_format("raw16(raw16)", &r([7, 0, 0, 0, 0, 0, 0])), None, "plain when the high words are 0");
        assert_eq!(decode_format("raw16(avg16)", &r([0xE8, 0x03, 0xD0, 0x07, 0, 0, 0])).as_deref(), Some("1,000 (average 2,000)"));
        assert_eq!(decode_format("raw24(raw8)", &r([1, 0, 0, 4, 5, 6, 0])).as_deref(), Some("1 (6 5 4)"));
        assert_eq!(decode_format("temp10x", &r([0x9B, 0x01, 0, 0, 0, 0, 0])).as_deref(), Some("41.1 °C"));
        assert_eq!(decode_format("min2hour", &r([125, 0, 0, 0, 0, 0, 0])).as_deref(), Some("2 h 5 min"));
        assert_eq!(decode_format("halfmin2hour", &r([250, 0, 0, 0, 0, 0, 0])).as_deref(), Some("2 h 5 min"));
        assert_eq!(decode_format("sec2hour", &r([0x11, 0x0E, 0, 0, 0, 0, 0])).as_deref(), Some("1 h 0 min 1 s"));
        // 10 hours, 90,500 ms in bytes 4-6.
        assert_eq!(decode_format("msec24hour32", &r([10, 0, 0, 0, 0x84, 0x61, 0x01])).as_deref(), Some("10 h 1 min 30 s"));
        assert_eq!(decode_format("hex48", &r([0xAB, 0, 0, 0, 0, 0x01, 0])).as_deref(), Some("0x0100000000ab"));
        assert_eq!(decode_format("raw8", &r([1, 2, 3, 4, 5, 6, 0])).as_deref(), Some("6 5 4 3 2 1"));
        assert_eq!(decode_format("hex64", &r([1, 0, 0, 0, 0, 0, 2])).as_deref(), Some("0x0002000000000001"));
        assert_eq!(decode_format("raw64", &r([1, 0, 0, 0, 0, 0, 1])).as_deref(), Some("281,474,976,710,657"));
        assert_eq!(decode_format("raw64", &r([1, 0, 0, 0, 0, 0, 0])), None);
        assert_eq!(decode_format("10xCelsius", &r([0x9B, 0x01, 0, 0, 0, 0, 0])).as_deref(), Some("41.1 °C"));
        for plain in ["raw48", "raw56", "tempminmax", "nonsense"] {
            assert_eq!(decode_format(plain, &r([1, 2, 3, 4, 5, 6, 7])), None, "{plain}");
        }
    }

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
