//! Small system facts for display: the local time zone offset and whether the OS sends TRIM.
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

/// Whether Windows sends TRIM to SSDs on NTFS volumes (`fsutil behavior query DisableDeleteNotify`), from the
/// `DisableDeleteNotification` registry value: 0 or absent means on. `None` when the key cannot be read.
pub fn os_trim_enabled() -> Option<bool> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
    let key: Vec<u16> = "SYSTEM\\CurrentControlSet\\Control\\FileSystem\0".encode_utf16().collect();
    let name: Vec<u16> = "DisableDeleteNotification\0".encode_utf16().collect();
    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: both names are NUL-terminated UTF-16 buffers that outlive the call; `value` and `size` are valid,
    // exclusively borrowed locals, and `size` is the byte length of `value`, so the API writes at most 4 bytes.
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&raw mut value).cast(), &mut size) };
    match r {
        0 => Some(value == 0),
        2 => Some(true), // ERROR_FILE_NOT_FOUND: the value is absent, which is the default (TRIM on).
        _ => None,
    }
}
