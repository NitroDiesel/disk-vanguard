//! Native-endian field access into request/response byte buffers at `offset_of!` positions.
//!
//! Writers index buffers this crate sized itself, so an out-of-range offset is a bug here, not device input.
//! Readers of device-controlled offsets use [`slice_at`], which checks bounds.

use dv_transport::Error;
use std::io;

pub(crate) fn put_u8(b: &mut [u8], off: usize, v: u8) {
    b[off] = v;
}
pub(crate) fn put_u16(b: &mut [u8], off: usize, v: u16) {
    b[off..off + 2].copy_from_slice(&v.to_ne_bytes());
}
pub(crate) fn put_u32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_ne_bytes());
}
pub(crate) fn put_usize(b: &mut [u8], off: usize, v: usize) {
    b[off..off + size_of::<usize>()].copy_from_slice(&v.to_ne_bytes());
}
pub(crate) fn get_u8(b: &[u8], off: usize) -> u8 {
    b[off]
}
pub(crate) fn get_u16(b: &[u8], off: usize) -> u16 {
    u16::from_ne_bytes([b[off], b[off + 1]])
}
pub(crate) fn get_u32(b: &[u8], off: usize) -> u32 {
    u32::from_ne_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// `len` bytes at `off`, or `None` if that range is not inside `b`.
pub(crate) fn slice_at(b: &[u8], off: usize, len: usize) -> Option<&[u8]> {
    b.get(off..off.checked_add(len)?)
}

pub(crate) const fn align8(n: usize) -> usize {
    (n + 7) & !7
}

/// Resizes the reusable scratch buffer to `len` zeroed bytes. Capacity only grows, so steady-state polling does not
/// allocate.
pub(crate) fn scratch(v: &mut Vec<u8>, len: usize) -> &mut [u8] {
    v.clear();
    v.resize(len, 0);
    v.as_mut_slice()
}

/// Maps an OS error from `DeviceIoControl` to a transport error.
pub(crate) fn os_err(e: io::Error) -> Error {
    const ERROR_INVALID_FUNCTION: i32 = 1;
    const ERROR_NOT_SUPPORTED: i32 = 50;
    const ERROR_SEM_TIMEOUT: i32 = 121;
    const WAIT_TIMEOUT: i32 = 258;
    const ERROR_TIMEOUT: i32 = 1460;
    match e.raw_os_error() {
        Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED) => Error::Unsupported,
        Some(ERROR_SEM_TIMEOUT | WAIT_TIMEOUT | ERROR_TIMEOUT) => Error::Timeout,
        Some(code) => Error::Os(code),
        None => Error::BadResponse("driver returned an inconsistent length"),
    }
}

/// Length of the data phase of a command and whether it is device-to-host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dir {
    None,
    In,
    Out,
}

pub(crate) fn data_phase(d: dv_proto::DataDir, buf_len: usize) -> Result<(Dir, usize), Error> {
    let (dir, len) = match d {
        dv_proto::DataDir::None => (Dir::None, 0),
        dv_proto::DataDir::In(n) => (Dir::In, n as usize),
        dv_proto::DataDir::Out(n) => (Dir::Out, n as usize),
    };
    if len > crate::MAX_TRANSFER {
        return Err(Error::Unsupported);
    }
    if len > buf_len {
        return Err(Error::BadResponse("caller buffer shorter than the command's data phase"));
    }
    Ok((dir, len))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_at_rejects_out_of_range() {
        let b = [0u8; 8];
        assert!(slice_at(&b, 4, 4).is_some());
        assert!(slice_at(&b, 5, 4).is_none());
        assert!(slice_at(&b, usize::MAX, 2).is_none());
    }

    #[test]
    fn data_phase_checks_lengths() {
        assert_eq!(data_phase(dv_proto::DataDir::In(512), 512), Ok((Dir::In, 512)));
        assert!(data_phase(dv_proto::DataDir::In(512), 511).is_err());
        assert_eq!(data_phase(dv_proto::DataDir::In(1 << 20), 1 << 20), Err(Error::Unsupported));
    }
}
