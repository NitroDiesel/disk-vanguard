//! NVMe SMART / Health Information log page (02h) parser (NVMe Base Specification 2.0, Figure "SMART / Health
//! Information Log Page"). Counters are 128-bit little-endian.
use crate::bytes::{le16, le32, le_n, need};
use crate::ParseError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthLog {
    pub critical_warning: u8,
    /// Composite temperature in Kelvin.
    pub temperature_k: u16,
    pub available_spare: u8,
    pub available_spare_threshold: u8,
    pub percentage_used: u8,
    pub endurance_group_critical_warning: u8,
    /// In units of 1000 x 512 bytes.
    pub data_units_read: u128,
    pub data_units_written: u128,
    pub host_read_commands: u128,
    pub host_write_commands: u128,
    pub controller_busy_minutes: u128,
    pub power_cycles: u128,
    pub power_on_hours: u128,
    pub unsafe_shutdowns: u128,
    pub media_errors: u128,
    pub error_log_entries: u128,
    pub warning_temp_minutes: u32,
    pub critical_temp_minutes: u32,
    /// Temperature sensors 1..8 in Kelvin, 0 = not implemented.
    pub temp_sensors_k: [u16; 8],
    pub thermal_transitions: [u32; 2],
    pub thermal_time_s: [u32; 2],
}

impl HealthLog {
    /// Bytes needed to read every field (the log is 512 bytes; the last defined field ends at 232).
    pub const MIN_LEN: usize = 232;

    pub fn parse(b: &[u8]) -> Result<Self, ParseError> {
        need(b, Self::MIN_LEN)?;
        let c = |o: usize| le_n(b, o, 16);
        Ok(Self {
            critical_warning: b[0],
            temperature_k: le16(b, 1),
            available_spare: b[3],
            available_spare_threshold: b[4],
            percentage_used: b[5],
            endurance_group_critical_warning: b[6],
            data_units_read: c(32),
            data_units_written: c(48),
            host_read_commands: c(64),
            host_write_commands: c(80),
            controller_busy_minutes: c(96),
            power_cycles: c(112),
            power_on_hours: c(128),
            unsafe_shutdowns: c(144),
            media_errors: c(160),
            error_log_entries: c(176),
            warning_temp_minutes: le32(b, 192),
            critical_temp_minutes: le32(b, 196),
            temp_sensors_k: core::array::from_fn(|i| le16(b, 200 + i * 2)),
            thermal_transitions: [le32(b, 216), le32(b, 220)],
            thermal_time_s: [le32(b, 224), le32(b, 228)],
        })
    }

    /// Composite temperature in degrees Celsius (0 K means not reported).
    pub fn temperature_c(&self) -> Option<i32> {
        (self.temperature_k != 0).then(|| i32::from(self.temperature_k) - 273)
    }
    /// Critical warning bit 0: available spare below threshold.
    pub fn spare_low(&self) -> bool {
        self.critical_warning & 0x01 != 0
    }
    /// Critical warning bit 1: temperature over/under threshold.
    pub fn temperature_warning(&self) -> bool {
        self.critical_warning & 0x02 != 0
    }
    /// Critical warning bit 2: NVM subsystem reliability degraded.
    pub fn reliability_degraded(&self) -> bool {
        self.critical_warning & 0x04 != 0
    }
    /// Critical warning bit 3: media placed in read-only mode.
    pub fn read_only(&self) -> bool {
        self.critical_warning & 0x08 != 0
    }
    /// Critical warning bit 4: volatile memory backup device failed.
    pub fn backup_failed(&self) -> bool {
        self.critical_warning & 0x10 != 0
    }
    /// Bytes read by the host, from data units of 512,000 bytes (saturating).
    pub fn bytes_read(&self) -> u128 {
        self.data_units_read.saturating_mul(512_000)
    }
    /// Bytes written by the host, from data units of 512,000 bytes (saturating).
    pub fn bytes_written(&self) -> u128 {
        self.data_units_written.saturating_mul(512_000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put128(b: &mut [u8], o: usize, v: u128) {
        b[o..o + 16].copy_from_slice(&v.to_le_bytes());
    }

    fn sample() -> [u8; 512] {
        let mut b = [0u8; 512];
        b[1..3].copy_from_slice(&316u16.to_le_bytes());
        b[3] = 100;
        b[4] = 10;
        b[5] = 3;
        put128(&mut b, 32, 12_345_678);
        put128(&mut b, 48, (1u128 << 100) + 5);
        put128(&mut b, 64, 111);
        put128(&mut b, 80, 222);
        put128(&mut b, 96, 333);
        put128(&mut b, 112, 444);
        put128(&mut b, 128, 5555);
        put128(&mut b, 144, 66);
        put128(&mut b, 160, 7);
        put128(&mut b, 176, 8);
        b[192..196].copy_from_slice(&12u32.to_le_bytes());
        b[196..200].copy_from_slice(&34u32.to_le_bytes());
        for (i, k) in [316u16, 320, 0, 0, 0, 0, 0, 301].into_iter().enumerate() {
            b[200 + i * 2..202 + i * 2].copy_from_slice(&k.to_le_bytes());
        }
        b[216..220].copy_from_slice(&1u32.to_le_bytes());
        b[220..224].copy_from_slice(&2u32.to_le_bytes());
        b[224..228].copy_from_slice(&300u32.to_le_bytes());
        b[228..232].copy_from_slice(&400u32.to_le_bytes());
        b
    }

    #[test]
    fn parses_all_fields() {
        let h = HealthLog::parse(&sample()).unwrap();
        assert_eq!(h.critical_warning, 0);
        assert_eq!(h.temperature_k, 316);
        assert_eq!(h.temperature_c(), Some(43));
        assert_eq!((h.available_spare, h.available_spare_threshold, h.percentage_used), (100, 10, 3));
        assert_eq!(h.endurance_group_critical_warning, 0);
        assert_eq!(h.data_units_read, 12_345_678);
        assert_eq!(h.data_units_written, (1u128 << 100) + 5);
        assert_eq!((h.host_read_commands, h.host_write_commands), (111, 222));
        assert_eq!((h.controller_busy_minutes, h.power_cycles, h.power_on_hours), (333, 444, 5555));
        assert_eq!((h.unsafe_shutdowns, h.media_errors, h.error_log_entries), (66, 7, 8));
        assert_eq!((h.warning_temp_minutes, h.critical_temp_minutes), (12, 34));
        assert_eq!(h.temp_sensors_k, [316, 320, 0, 0, 0, 0, 0, 301]);
        assert_eq!(h.thermal_transitions, [1, 2]);
        assert_eq!(h.thermal_time_s, [300, 400]);
        assert_eq!(h.bytes_read(), 12_345_678 * 512_000);
    }

    #[test]
    fn warning_bits() {
        let mut b = sample();
        b[0] = 0x1F;
        let h = HealthLog::parse(&b).unwrap();
        assert!(h.spare_low() && h.temperature_warning() && h.reliability_degraded() && h.read_only() && h.backup_failed());
        b[0] = 0x04;
        let h = HealthLog::parse(&b).unwrap();
        assert!(h.reliability_degraded() && !h.spare_low() && !h.read_only());
    }

    #[test]
    fn counters_use_full_128_bits_and_saturate() {
        let mut b = sample();
        put128(&mut b, 48, u128::MAX);
        let h = HealthLog::parse(&b).unwrap();
        assert_eq!(h.data_units_written, u128::MAX);
        assert_eq!(h.bytes_written(), u128::MAX);
    }

    #[test]
    fn zero_temperature_is_not_reported() {
        let mut b = sample();
        b[1..3].fill(0);
        assert_eq!(HealthLog::parse(&b).unwrap().temperature_c(), None);
        b[1..3].fill(0xFF);
        assert_eq!(HealthLog::parse(&b).unwrap().temperature_c(), Some(65535 - 273));
    }

    #[test]
    fn short_buffers() {
        assert_eq!(HealthLog::parse(&[0u8; 231]), Err(ParseError::Short { need: 232, have: 231 }));
        assert!(HealthLog::parse(&[]).is_err());
        assert!(HealthLog::parse(&[0u8; 232]).is_ok());
    }

    #[test]
    fn garbage_does_not_panic() {
        let mut b = [0u8; 512];
        let mut x = 77u32;
        for _ in 0..100 {
            for v in b.iter_mut() {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *v = (x >> 24) as u8;
            }
            let h = HealthLog::parse(&b).unwrap();
            let _ = (h.temperature_c(), h.bytes_read(), h.bytes_written());
        }
    }
}
