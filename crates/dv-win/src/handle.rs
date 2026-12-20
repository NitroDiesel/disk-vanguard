//! RAII device handle and the checked `DeviceIoControl` wrapper. All Win32 `unsafe` lives here.

use std::fmt;
use std::io;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
use windows_sys::Win32::System::IO::DeviceIoControl;

/// Access rights requested when opening a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// `GENERIC_READ | GENERIC_WRITE`. Pass-through IOCTLs need this, which needs Administrator rights.
    ReadWrite,
    /// `GENERIC_READ`. Enough for `IOCTL_DISK_GET_LENGTH_INFO`.
    Read,
    /// No data access. Enough for `IOCTL_STORAGE_QUERY_PROPERTY` descriptors, works without elevation.
    Query,
}

impl Access {
    fn rights(self) -> u32 {
        match self {
            Access::ReadWrite => GENERIC_READ | GENERIC_WRITE,
            Access::Read => GENERIC_READ,
            Access::Query => 0,
        }
    }
}

/// An open device (`\\.\PhysicalDriveN`, `\\.\ScsiN:` or any other device path). Closed on drop.
pub struct DeviceHandle {
    raw: HANDLE,
    path: String,
    access: Access,
}

// SAFETY: a Win32 file handle is a process-wide kernel object reference with no thread affinity; using and closing
// it from another thread is allowed. The handle is owned exclusively by this value.
unsafe impl Send for DeviceHandle {}

impl fmt::Debug for DeviceHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceHandle").field("path", &self.path).field("access", &self.access).finish()
    }
}

impl DeviceHandle {
    /// Opens `path` (for example `\\.\PhysicalDrive0`) with shared read/write and `OPEN_EXISTING`.
    pub fn open(path: &str, access: Access) -> io::Result<Self> {
        Self::open_with_flags(path, access, 0)
    }

    pub(crate) fn open_with_flags(path: &str, access: Access, flags: u32) -> io::Result<Self> {
        let wide: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call; the security attributes and
        // template handle are null, which CreateFileW accepts.
        let raw = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access.rights(),
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                flags,
                ptr::null_mut(),
            )
        };
        if raw == INVALID_HANDLE_VALUE || raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { raw, path: path.to_owned(), access })
    }

    /// Opens `\\.\PhysicalDrive{index}`.
    pub fn physical_drive(index: u32, access: Access) -> io::Result<Self> {
        Self::open(&format!(r"\\.\PhysicalDrive{index}"), access)
    }

    /// Opens the SCSI port `\\.\Scsi{index}:` (miniport IOCTLs).
    pub fn scsi_port(index: u32, access: Access) -> io::Result<Self> {
        Self::open(&format!(r"\\.\Scsi{index}:"), access)
    }

    /// Opens the same path again, possibly with other access rights.
    pub fn reopen(&self, access: Access) -> io::Result<Self> {
        Self::open(&self.path, access)
    }

    /// Duplicate the kernel handle without resolving a possibly reassigned disk number.
    pub(crate) fn duplicate(&self) -> io::Result<Self> {
        use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut raw = ptr::null_mut();
        // SAFETY: the process pseudo-handle is valid as source and destination, self owns
        // the live source, and raw receives a separately owned handle on success.
        let ok = unsafe {
            let process = GetCurrentProcess();
            DuplicateHandle(process, self.raw, process, &mut raw, 0, 0, DUPLICATE_SAME_ACCESS)
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { raw, path: self.path.clone(), access: self.access })
    }

    pub fn path(&self) -> &str {
        &self.path
    }

    pub fn access(&self) -> Access {
        self.access
    }

    /// The raw handle, for IOCTLs this crate does not wrap. It stays owned by `self`.
    pub fn as_raw(&self) -> HANDLE {
        self.raw
    }

    /// Synchronous `DeviceIoControl` with separate input and output buffers. Returns the number of bytes the
    /// driver reports writing to `output`, which is checked to lie within `output`.
    pub fn ioctl(&self, code: u32, input: &[u8], output: &mut [u8]) -> io::Result<usize> {
        let in_len = len_u32(input.len())?;
        let out_len = len_u32(output.len())?;
        let in_ptr = if input.is_empty() { ptr::null() } else { input.as_ptr().cast() };
        let out_ptr = if output.is_empty() { ptr::null_mut() } else { output.as_mut_ptr().cast() };
        let mut returned = 0u32;
        // SAFETY: `self.raw` is an open handle owned by `self`. The pointers are null with length 0, or point to
        // live slices whose lengths are passed; the input and output slices cannot overlap (shared vs. exclusive
        // borrow). The handle is synchronous (no FILE_FLAG_OVERLAPPED), so the call completes before returning and
        // nothing writes to the buffers afterwards.
        let ok = unsafe {
            DeviceIoControl(self.raw, code, in_ptr, in_len, out_ptr, out_len, &mut returned, ptr::null_mut())
        };
        finish(ok, returned, output.len())
    }

    /// Synchronous `DeviceIoControl` where the request and the response share `buf` (the usual pattern for the
    /// pass-through IOCTLs). The first `in_len` bytes are the input; all of `buf` is the output.
    pub fn ioctl_in_place(&self, code: u32, buf: &mut [u8], in_len: usize) -> io::Result<usize> {
        if in_len > buf.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "input length exceeds buffer"));
        }
        let in_len = len_u32(in_len)?;
        let out_len = len_u32(buf.len())?;
        let p = if buf.is_empty() { ptr::null_mut() } else { buf.as_mut_ptr().cast::<core::ffi::c_void>() };
        let mut returned = 0u32;
        // SAFETY: `self.raw` is an open handle owned by `self`. `p` points to `buf`, exclusively borrowed for the
        // call, with `in_len <= out_len == buf.len()`. Passing the same buffer as input and output is allowed for
        // METHOD_BUFFERED IOCTLs: the I/O manager copies the input to a system buffer before the driver runs. The
        // handle is synchronous, so the call completes before returning.
        let ok = unsafe { DeviceIoControl(self.raw, code, p, in_len, p, out_len, &mut returned, ptr::null_mut()) };
        finish(ok, returned, buf.len())
    }
}

impl Drop for DeviceHandle {
    fn drop(&mut self) {
        // SAFETY: `self.raw` is a valid handle returned by CreateFileW, owned by this value and closed only here.
        unsafe {
            CloseHandle(self.raw);
        }
    }
}

fn len_u32(n: usize) -> io::Result<u32> {
    u32::try_from(n).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "buffer larger than 4 GiB"))
}

fn finish(ok: i32, returned: u32, cap: usize) -> io::Result<usize> {
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let n = returned as usize;
    if n > cap {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "driver reported more bytes than the buffer holds"));
    }
    Ok(n)
}
