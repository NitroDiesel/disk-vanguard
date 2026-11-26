//! Whether this process runs elevated (as Administrator), so messages only suggest elevation when it would help, and
//! a way to restart elevated.

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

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

/// Starts `exe` with `params` through the elevation prompt. `true` when the elevated copy started; `false` when the
/// user declined the prompt or it could not be shown, in which case the caller carries on without elevation.
pub fn relaunch_elevated(exe: &std::path::Path, params: &str) -> bool {
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (verb, file, args) = (wide("runas"), wide(&exe.display().to_string()), wide(params));
    // SAFETY: every string is NUL-terminated and outlives the call; a null window handle and directory are allowed.
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), args.as_ptr(), std::ptr::null(), SW_SHOWNORMAL) };
    // ShellExecuteW reports success as a value greater than 32.
    r as usize > 32
}

#[cfg(test)]
mod tests {
    #[test]
    fn answers_without_panicking() {
        eprintln!("elevated: {}", super::is_elevated());
    }
}
