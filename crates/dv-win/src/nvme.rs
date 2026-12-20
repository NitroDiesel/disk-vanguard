//! NVMe through the inbox `stornvme` protocol-specific property query (`IOCTL_STORAGE_QUERY_PROPERTY` with
//! `StorageAdapterProtocolSpecificProperty` / `StorageDeviceProtocolSpecificProperty`). It needs no admin
//! pass-through and works for Identify and Get Log Page, which is all monitoring needs. Other admin commands are
//! [`Error::Unsupported`]: Windows does not expose them through this interface.
//!
//! Layout as in CrystalDiskInfo `AtaSmart.cpp` (MIT) `DoIdentifyDeviceNVMeStorageQuery` /
//! `GetSmartAttributeNVMeStorageQuery`; written from the Windows SDK documentation.

use std::mem::offset_of;

use dv_proto::nvme::{op, AdminCommand, Completion};
use dv_safety::DeviceId;
use dv_transport::{Error, NvmeTransport, Result, Target};
use windows_sys::Win32::System::Ioctl::{
    IOCTL_STORAGE_QUERY_PROPERTY, NVMeDataTypeIdentify, NVMeDataTypeLogPage, PropertyStandardQuery, ProtocolTypeNvme,
    STORAGE_PROPERTY_QUERY, STORAGE_PROTOCOL_DATA_DESCRIPTOR, STORAGE_PROTOCOL_SPECIFIC_DATA,
    StorageAdapterProtocolSpecificProperty, StorageDeviceProtocolSpecificProperty,
};

use crate::handle::DeviceHandle;
use crate::wire::{data_phase, get_u32, os_err, put_u32, scratch, Dir};

/// Start of `STORAGE_PROTOCOL_SPECIFIC_DATA` inside the query (`STORAGE_PROPERTY_QUERY.AdditionalParameters`).
const SPEC_OFF: usize = offset_of!(STORAGE_PROPERTY_QUERY, AdditionalParameters);
const SPEC_LEN: usize = size_of::<STORAGE_PROTOCOL_SPECIFIC_DATA>();
/// Data follows the protocol-specific header.
const DATA_OFF: usize = SPEC_OFF + SPEC_LEN;

/// Which property id to query: adapter-level works on most systems, device-level on some others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Adapter,
    Device,
}

#[derive(Debug)]
pub struct NvmeProtocolSpecific {
    handle: DeviceHandle,
    id: DeviceId,
    pub scope: Scope,
    buf: Vec<u8>,
}

impl NvmeProtocolSpecific {
    pub fn new(handle: DeviceHandle, id: DeviceId) -> Self {
        Self { handle, id, scope: Scope::Adapter, buf: Vec::new() }
    }
    pub fn set_device_id(&mut self, id: DeviceId) {
        self.id = id;
    }
    pub fn scsi_translation(&self) -> std::io::Result<crate::ScsiPassThrough> {
        Ok(crate::ScsiPassThrough::new(self.handle.duplicate()?, self.id))
    }
}

impl Target for NvmeProtocolSpecific {
    fn device_id(&self) -> DeviceId {
        self.id
    }
}

impl NvmeTransport for NvmeProtocolSpecific {
    fn raw_nvme(&mut self, cmd: &AdminCommand, out: &mut [u8]) -> Result<(Completion, usize)> {
        let (dir, len) = data_phase(cmd.data, out.len())?;
        if dir != Dir::In || len == 0 {
            return Err(Error::Unsupported);
        }
        let (data_type, request, sub) = match cmd.opcode {
            op::IDENTIFY => (NVMeDataTypeIdentify, cmd.cdw10 & 0xFF, cmd.nsid),
            // RequestValue = log id; SubValue = lower 32 bits of the log page offset (0 here).
            op::GET_LOG_PAGE => (NVMeDataTypeLogPage, cmd.cdw10 & 0xFF, 0),
            _ => return Err(Error::Unsupported),
        };
        let property = match self.scope {
            Scope::Adapter => StorageAdapterProtocolSpecificProperty,
            Scope::Device => StorageDeviceProtocolSpecificProperty,
        };
        let total = DATA_OFF + len;
        let b = scratch(&mut self.buf, total);
        put_u32(b, offset_of!(STORAGE_PROPERTY_QUERY, PropertyId), property as u32);
        put_u32(b, offset_of!(STORAGE_PROPERTY_QUERY, QueryType), PropertyStandardQuery as u32);
        let s = SPEC_OFF;
        put_u32(b, s + offset_of!(STORAGE_PROTOCOL_SPECIFIC_DATA, ProtocolType), ProtocolTypeNvme as u32);
        put_u32(b, s + offset_of!(STORAGE_PROTOCOL_SPECIFIC_DATA, DataType), data_type as u32);
        put_u32(b, s + offset_of!(STORAGE_PROTOCOL_SPECIFIC_DATA, ProtocolDataRequestValue), request);
        put_u32(b, s + offset_of!(STORAGE_PROTOCOL_SPECIFIC_DATA, ProtocolDataRequestSubValue), sub);
        put_u32(b, s + offset_of!(STORAGE_PROTOCOL_SPECIFIC_DATA, ProtocolDataOffset), SPEC_LEN as u32);
        put_u32(b, s + offset_of!(STORAGE_PROTOCOL_SPECIFIC_DATA, ProtocolDataLength), len as u32);
        let got = self.handle.ioctl_in_place(IOCTL_STORAGE_QUERY_PROPERTY, b, total).map_err(os_err)?;
        // Response: STORAGE_PROTOCOL_DATA_DESCRIPTOR { Version, Size, ProtocolSpecificData }, data at
        // ProtocolSpecificData + ProtocolDataOffset.
        let ps = offset_of!(STORAGE_PROTOCOL_DATA_DESCRIPTOR, ProtocolSpecificData);
        if got < ps + SPEC_LEN {
            return Err(Error::BadResponse("protocol data descriptor shorter than its header"));
        }
        let data_off = get_u32(b, ps + offset_of!(STORAGE_PROTOCOL_SPECIFIC_DATA, ProtocolDataOffset)) as usize;
        let data_len = get_u32(b, ps + offset_of!(STORAGE_PROTOCOL_SPECIFIC_DATA, ProtocolDataLength)) as usize;
        let start = ps.checked_add(data_off).ok_or(Error::BadResponse("data offset overflow"))?;
        if data_off < SPEC_LEN || data_len > len {
            return Err(Error::BadResponse("invalid NVMe response offset or length"));
        }
        let n = data_len;
        let src = crate::wire::slice_at(&b[..got], start, n).ok_or(Error::BadResponse("protocol data outside the response"))?;
        out[..n].copy_from_slice(src);
        Ok((Completion { dw0: get_u32(b, ps + offset_of!(STORAGE_PROTOCOL_SPECIFIC_DATA, FixedProtocolReturnData)), status: 0 }, n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_assumptions() {
        assert_eq!(SPEC_OFF, 8);
        assert_eq!(SPEC_LEN, 40);
        assert_eq!(offset_of!(STORAGE_PROTOCOL_DATA_DESCRIPTOR, ProtocolSpecificData), 8);
    }
}
