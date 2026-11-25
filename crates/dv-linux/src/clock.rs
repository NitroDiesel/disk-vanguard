//! Local time zone offset, for showing timestamps in the user's own time.

/// Seconds east of UTC right now (from the C library's view of `TZ` and `/etc/localtime`). 0 when unknown.
pub fn utc_offset_seconds() -> i32 {
    // SAFETY: `time(NULL)` has no preconditions. `localtime_r` reads `now` and writes only into `tm`, a plain-data
    // struct we own for which all-zero is valid; it is the thread-safe variant.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return 0;
        }
        tm
    };
    i32::try_from(tm.tm_gmtoff).unwrap_or(0)
}
