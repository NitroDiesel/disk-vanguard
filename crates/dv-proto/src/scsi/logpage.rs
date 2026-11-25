//! LOG SENSE pages (SPC-5 §7.3, SBC-4 §6.5): a generic parameter iterator plus decoders for the pages a monitor
//! needs: Temperature (0Dh), Start-Stop Cycle Counter (0Eh), error counters (02h/03h/05h), Non-medium error (06h),
//! Self-test results (10h), Solid state media (11h) and Informational exceptions (2Fh).
use crate::bytes::{be16, need};
use crate::ParseError;

/// Page header: page code, subpage, parameters area.
#[derive(Debug, Clone, Copy)]
pub struct LogPage<'a> {
    pub page: u8,
    pub subpage: u8,
    params: &'a [u8],
}

/// One log parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Param<'a> {
    pub code: u16,
    pub control: u8,
    pub value: &'a [u8],
}

impl Param<'_> {
    /// Value as a big-endian unsigned integer (up to 8 bytes; longer values keep the low 8 bytes).
    pub fn as_u64(&self) -> u64 {
        let v = if self.value.len() > 8 { &self.value[self.value.len() - 8..] } else { self.value };
        v.iter().fold(0u64, |a, &x| (a << 8) | u64::from(x))
    }
}

impl<'a> LogPage<'a> {
    pub fn parse(b: &'a [u8]) -> Result<Self, ParseError> {
        need(b, 4)?;
        let len = usize::from(be16(b, 2));
        let end = (4 + len).min(b.len());
        Ok(Self { page: b[0] & 0x3F, subpage: b[1], params: &b[4..end] })
    }

    /// Iterates parameters; stops at the first truncated one.
    pub fn params(&self) -> impl Iterator<Item = Param<'a>> + 'a {
        let mut rest = self.params;
        core::iter::from_fn(move || {
            if rest.len() < 4 {
                return None;
            }
            let code = u16::from_be_bytes([rest[0], rest[1]]);
            let control = rest[2];
            let len = usize::from(rest[3]);
            if rest.len() < 4 + len {
                return None;
            }
            let value = &rest[4..4 + len];
            rest = &rest[4 + len..];
            Some(Param { code, control, value })
        })
    }

    pub fn param(&self, code: u16) -> Option<Param<'a>> {
        self.params().find(|p| p.code == code)
    }
}

/// Page codes.
pub mod page {
    pub const SUPPORTED: u8 = 0x00;
    pub const WRITE_ERRORS: u8 = 0x02;
    pub const READ_ERRORS: u8 = 0x03;
    pub const VERIFY_ERRORS: u8 = 0x05;
    pub const NON_MEDIUM_ERRORS: u8 = 0x06;
    pub const TEMPERATURE: u8 = 0x0D;
    pub const START_STOP: u8 = 0x0E;
    pub const SELF_TEST: u8 = 0x10;
    pub const SOLID_STATE_MEDIA: u8 = 0x11;
    pub const INFORMATIONAL_EXCEPTIONS: u8 = 0x2F;
}

/// Temperature page: current and reference temperature in °C (0xFF = not available).
pub fn temperature(p: &LogPage<'_>) -> (Option<u8>, Option<u8>) {
    let t = |code| p.param(code).and_then(|x| x.value.get(1).copied()).filter(|&v| v != 0xFF);
    (t(0x0000), t(0x0001))
}

/// Error counter pages (02h/03h/05h): total uncorrected errors (parameter 0006h).
pub fn uncorrected_errors(p: &LogPage<'_>) -> Option<u64> {
    p.param(0x0006).map(|x| x.as_u64())
}

/// Non-medium error page: count (parameter 0000h).
pub fn non_medium_errors(p: &LogPage<'_>) -> Option<u64> {
    p.param(0x0000).map(|x| x.as_u64())
}

/// Start-Stop Cycle Counter page: (accumulated start-stop cycles 0004h, accumulated load-unload cycles 0006h).
pub fn start_stop(p: &LogPage<'_>) -> (Option<u64>, Option<u64>) {
    (p.param(0x0004).map(|x| x.as_u64()), p.param(0x0006).map(|x| x.as_u64()))
}

/// Solid State Media page: percentage used endurance indicator (parameter 0001h, byte 3 of the value).
pub fn percentage_used(p: &LogPage<'_>) -> Option<u8> {
    p.param(0x0001).and_then(|x| x.value.get(3).copied())
}

/// Informational Exceptions page parameter 0000h: (ASC, ASCQ, most recent temperature °C).
pub fn informational_exception(p: &LogPage<'_>) -> Option<(u8, u8, Option<u8>)> {
    let v = p.param(0x0000)?.value;
    if v.len() < 2 {
        return None;
    }
    Some((v[0], v[1], v.get(2).copied().filter(|&t| t != 0xFF)))
}

/// One self-test result parameter (page 10h, codes 0001h..0014h).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfTestResult {
    pub code: u16,
    /// Self-test code (bits 7:5) and result (bits 3:0).
    pub test_code: u8,
    pub result: u8,
    pub number: u8,
    pub power_on_hours: u16,
    pub failing_lba: Option<u64>,
    pub sense_key: u8,
}

/// Iterates the self-test results page, skipping empty slots.
pub fn self_tests<'a>(p: &LogPage<'a>) -> impl Iterator<Item = SelfTestResult> + 'a {
    p.params().filter_map(|x| {
        let v = x.value;
        if !(1..=20).contains(&x.code) || v.len() < 16 || v.iter().all(|&b| b == 0) {
            return None;
        }
        let lba = u64::from_be_bytes([v[4], v[5], v[6], v[7], v[8], v[9], v[10], v[11]]);
        Some(SelfTestResult {
            code: x.code,
            test_code: v[0] >> 5,
            result: v[0] & 0x0F,
            number: v[1],
            power_on_hours: u16::from_be_bytes([v[2], v[3]]),
            failing_lba: (lba != u64::MAX && (v[0] & 0x0F) >= 3 && (v[0] & 0x0F) <= 7).then_some(lba),
            sense_key: v[12] & 0x0F,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(code: u8, params: &[(u16, &[u8])], out: &mut [u8]) -> usize {
        out[0] = code;
        let mut o = 4;
        for (c, v) in params {
            out[o..o + 2].copy_from_slice(&c.to_be_bytes());
            out[o + 2] = 0x03;
            out[o + 3] = v.len() as u8;
            out[o + 4..o + 4 + v.len()].copy_from_slice(v);
            o += 4 + v.len();
        }
        out[2..4].copy_from_slice(&((o - 4) as u16).to_be_bytes());
        o
    }

    #[test]
    fn temperature_page() {
        let mut b = [0u8; 64];
        let n = page(0x0D, &[(0, &[0, 38]), (1, &[0, 65])], &mut b);
        let p = LogPage::parse(&b[..n]).unwrap();
        assert_eq!(p.page, 0x0D);
        assert_eq!(temperature(&p), (Some(38), Some(65)));
    }

    #[test]
    fn counters_and_ssd() {
        let mut b = [0u8; 64];
        let n = page(0x03, &[(6, &[0, 0, 0, 7])], &mut b);
        assert_eq!(uncorrected_errors(&LogPage::parse(&b[..n]).unwrap()), Some(7));
        let n = page(0x11, &[(1, &[0, 0, 0, 12])], &mut b);
        assert_eq!(percentage_used(&LogPage::parse(&b[..n]).unwrap()), Some(12));
        let n = page(0x2F, &[(0, &[0x5D, 0x10, 40])], &mut b);
        assert_eq!(informational_exception(&LogPage::parse(&b[..n]).unwrap()), Some((0x5D, 0x10, Some(40))));
    }

    #[test]
    fn self_test_page() {
        let mut v = [0u8; 16];
        v[0] = (2 << 5) | 7; // extended test, read failure
        v[1] = 3;
        v[2..4].copy_from_slice(&1200u16.to_be_bytes());
        v[4..12].copy_from_slice(&123456u64.to_be_bytes());
        v[12] = 0x03;
        let mut b = [0u8; 64];
        let n = page(0x10, &[(1, &v)], &mut b);
        let p = LogPage::parse(&b[..n]).unwrap();
        let r: [SelfTestResult; 1] = [self_tests(&p).next().unwrap()];
        assert_eq!((r[0].test_code, r[0].result, r[0].power_on_hours), (2, 7, 1200));
        assert_eq!(r[0].failing_lba, Some(123456));
    }

    #[test]
    fn truncated_params_stop_iteration() {
        let mut b = [0u8; 16];
        b[0] = 0x0D;
        b[2..4].copy_from_slice(&200u16.to_be_bytes()); // claims more than present
        b[4..8].copy_from_slice(&[0, 0, 3, 9]); // param says 9 bytes, only 8 left
        let p = LogPage::parse(&b).unwrap();
        assert_eq!(p.params().count(), 0);
        assert!(LogPage::parse(&[0u8; 3]).is_err());
    }
}
