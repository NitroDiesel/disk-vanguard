//! The monitor shares only its new snapshot with the signed-in user.
use std::io;
use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::{
    Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW, DACL_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, SetKernelObjectSecurity,
};

/// Apply permissions to the already-open temporary file, before its atomic rename.
pub fn share_with_tray(file: &std::fs::File) -> io::Result<()> {
    let acl = windows_sys::w!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FR;;;BU)");
    let mut descriptor = std::ptr::null_mut();
    // SAFETY: the ACL is a static, NUL-terminated string. The output pointer is writable.
    if unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(acl, 1, &mut descriptor, std::ptr::null_mut()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let flags = DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION;
    // SAFETY: both the borrowed handle and the converted security descriptor are live throughout the call.
    let ok = unsafe { SetKernelObjectSecurity(file.as_raw_handle(), flags, descriptor) };
    let result = if ok == 0 { Err(io::Error::last_os_error()) } else { Ok(()) };
    // SAFETY: conversion succeeded and allocated exactly this descriptor via LocalAlloc.
    unsafe { LocalFree(descriptor) };
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::GENERIC_WRITE;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_DELETE_ON_CLOSE, WRITE_DAC};

    #[test]
    fn snapshot_acl_can_be_set_on_a_new_file() -> io::Result<()> {
        let path = std::env::temp_dir().join(format!("dvg-snapshot-{}.tmp", std::process::id()));
        let file = std::fs::OpenOptions::new().create_new(true).write(true)
            .access_mode(GENERIC_WRITE | WRITE_DAC | 0x10000) // DELETE for temporary file cleanup
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE).open(path)?;
        share_with_tray(&file)
    }
}
