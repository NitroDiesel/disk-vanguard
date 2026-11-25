//! Pure, `no_std` storage protocol layer: typed commands and parsers for ATA (ACS), SAT (SCSI/ATA translation),
//! NVMe admin commands and SCSI. Nothing here performs I/O; platform crates move the bytes and the safety
//! classifier (`dv-safety`) decides whether a command may be sent.
//!
//! Every parser treats its input as untrusted: lengths are checked, nothing panics on short or malformed buffers.
#![no_std]

pub mod ata;
pub mod nvme;
pub mod scsi;
pub mod csmi;
pub mod intel_nvme;
pub mod usb;
mod bytes;

pub use bytes::{FixedStr, ParseError};

/// Direction and size of the data phase of a command, independent of transport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataDir {
    None,
    /// Device to host, `len` bytes.
    In(u32),
    /// Host to device, `len` bytes.
    Out(u32),
}
