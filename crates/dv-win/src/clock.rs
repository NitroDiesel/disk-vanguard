//! Local time zone offset, for showing timestamps in the user's own time.
use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};

/// Seconds east of UTC right now, including daylight saving time when it is in effect. 0 when unknown.
pub fn utc_offset_seconds() -> i32 {
    // SAFETY: TIME_ZONE_INFORMATION is plain data (integers and fixed arrays), so all-zero is a valid value, and
    // GetTimeZoneInformation only writes into the struct we pass by exclusive reference.
    let (r, tz) = unsafe {
        let mut tz: TIME_ZONE_INFORMATION = std::mem::zeroed();
        (GetTimeZoneInformation(&mut tz), tz)
    };
    // 1 = standard time in effect, 2 = daylight time in effect, 0 = no DST rules; 0xFFFFFFFF = failure.
    let bias = match r {
        0 => tz.Bias,
        1 => tz.Bias + tz.StandardBias,
        2 => tz.Bias + tz.DaylightBias,
        _ => return 0,
    };
    -bias * 60
}
