//! NVMe Device Self-test log (log page 06h, NVMe Base Specification 2.0 §5.16.1.7): 4-byte header and 20 result
//! entries of 28 bytes, newest first.
use crate::bytes::{le32, le64, need};
use crate::ParseError;

/// Self-test code of an entry or of the running operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestCode {
    Short,
    Extended,
    VendorSpecific,
    Other(u8),
}

impl TestCode {
    fn from(c: u8) -> Self {
        match c {
            1 => TestCode::Short,
            2 => TestCode::Extended,
            0xE => TestCode::VendorSpecific,
            x => TestCode::Other(x),
        }
    }
}

/// Result of a completed self-test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestResult {
    Passed,
    AbortedByCommand,
    AbortedByReset,
    AbortedByNamespaceRemoval,
    AbortedByFormat,
    FatalError,
    UnknownSegmentFailed,
    SegmentFailed,
    AbortedUnknown,
    AbortedBySanitize,
    /// 0xF: unused entry.
    Unused,
    Other(u8),
}

impl TestResult {
    fn from(c: u8) -> Self {
        match c {
            0 => TestResult::Passed,
            1 => TestResult::AbortedByCommand,
            2 => TestResult::AbortedByReset,
            3 => TestResult::AbortedByNamespaceRemoval,
            4 => TestResult::AbortedByFormat,
            5 => TestResult::FatalError,
            6 => TestResult::UnknownSegmentFailed,
            7 => TestResult::SegmentFailed,
            8 => TestResult::AbortedUnknown,
            9 => TestResult::AbortedBySanitize,
            0xF => TestResult::Unused,
            x => TestResult::Other(x),
        }
    }
    /// The test ran and found a problem.
    pub fn is_failure(self) -> bool {
        matches!(self, TestResult::FatalError | TestResult::UnknownSegmentFailed | TestResult::SegmentFailed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub code: TestCode,
    pub result: TestResult,
    pub segment: u8,
    pub power_on_hours: u64,
    /// Failing LBA, when the entry reports a valid one.
    pub failing_lba: Option<u64>,
    pub nsid: Option<u32>,
}

/// Parsed log: the running operation (if any) and up to 20 results, newest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SelfTestLog {
    /// Operation in progress (None when idle).
    pub current: Option<TestCode>,
    /// Completion percentage of the running test.
    pub completion: u8,
    entries: [Option<Entry>; 20],
}

impl SelfTestLog {
    pub const LEN: usize = 564;

    pub fn parse(b: &[u8]) -> Result<Self, ParseError> {
        need(b, Self::LEN)?;
        let cur = b[0] & 0xF;
        let mut entries = [None; 20];
        for (i, slot) in entries.iter_mut().enumerate() {
            let o = 4 + i * 28;
            let status = b[o];
            let result = TestResult::from(status & 0xF);
            if result == TestResult::Unused {
                continue;
            }
            let valid = b[o + 2];
            *slot = Some(Entry {
                code: TestCode::from(status >> 4),
                result,
                segment: b[o + 1],
                power_on_hours: le64(b, o + 4),
                nsid: (valid & 0x01 != 0).then(|| le32(b, o + 12)),
                failing_lba: (valid & 0x02 != 0).then(|| le64(b, o + 16)),
            });
        }
        Ok(Self { current: (cur != 0).then(|| TestCode::from(cur)), completion: b[1] & 0x7F, entries })
    }

    /// Completed results, newest first.
    pub fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_running_and_results() {
        let mut b = [0u8; 564];
        b[0] = 0x2; // extended test running
        b[1] = 37;
        for i in 0..20 {
            b[4 + i * 28] = 0x0F; // unused
        }
        b[4] = 0x10; // short, passed
        b[4 + 4..4 + 12].copy_from_slice(&1200u64.to_le_bytes());
        b[32] = 0x27; // extended, segment failed
        b[32 + 2] = 0x03;
        b[32 + 12..32 + 16].copy_from_slice(&1u32.to_le_bytes());
        b[32 + 16..32 + 24].copy_from_slice(&0xDEADu64.to_le_bytes());
        let l = SelfTestLog::parse(&b).unwrap();
        assert_eq!(l.current, Some(TestCode::Extended));
        assert_eq!(l.completion, 37);
        let e: [&Entry; 2] = {
            let mut it = l.entries();
            [it.next().unwrap(), it.next().unwrap()]
        };
        assert_eq!((e[0].code, e[0].result, e[0].power_on_hours), (TestCode::Short, TestResult::Passed, 1200));
        assert!(e[1].result.is_failure());
        assert_eq!(e[1].failing_lba, Some(0xDEAD));
        assert_eq!(e[1].nsid, Some(1));
        assert_eq!(l.entries().count(), 2);
    }

    #[test]
    fn short_and_idle() {
        assert!(SelfTestLog::parse(&[0u8; 100]).is_err());
        let mut b = [0u8; 564];
        for i in 0..20 {
            b[4 + i * 28] = 0x0F;
        }
        let l = SelfTestLog::parse(&b).unwrap();
        assert_eq!(l.current, None);
        assert_eq!(l.entries().count(), 0);
    }
}
