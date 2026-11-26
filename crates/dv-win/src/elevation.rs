//! Whether this process runs elevated (as Administrator), so messages only suggest elevation when it would help.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

/// `true` when the process token is elevated. `false` when it is not, or when the token cannot be read.
pub fn is_elevated() -> bool {
    let mut token: HANDLE = std::ptr::null_mut();
    // SAFETY: the pseudo-handle from GetCurrentProcess needs no closing; `token` is a valid out-pointer.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return false;
    }
    let mut info = TOKEN_ELEVATION { TokenIsElevated: 0 };
    let mut len = 0u32;
    let size = std::mem::size_of::<TOKEN_ELEVATION>() as u32;
    // SAFETY: `token` was opened with TOKEN_QUERY; `info` is a writable TOKEN_ELEVATION of `size` bytes; `len` is a
    // valid out-pointer.
    let ok = unsafe { GetTokenInformation(token, TokenElevation, (&mut info as *mut TOKEN_ELEVATION).cast(), size, &mut len) } != 0;
    // SAFETY: `token` is a handle this function opened and has not closed.
    unsafe { CloseHandle(token) };
    ok && info.TokenIsElevated != 0
}

#[cfg(test)]
mod tests {
    #[test]
    fn answers_without_panicking() {
        eprintln!("elevated: {}", super::is_elevated());
    }
}
