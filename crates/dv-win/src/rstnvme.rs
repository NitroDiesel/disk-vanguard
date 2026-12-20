//! NVMe drives inside Intel RST / VROC volumes, through the RST miniport's `IntelNvm` pass-through on `\\.\ScsiN:`
//! (buffers in `dv_proto::intel_nvme`). Only Identify and the SMART / Health log are encoded; there is no `unsafe`
//! here (the IOCTL goes through the checked `DeviceHandle` wrapper).

use dv_proto::intel_nvme as rst;
use dv_proto::nvme::{AdminCommand, Completion};
use dv_safety::DeviceId;
use dv_transport::{Error, NvmeTransport, Result, Target};

use crate::handle::{Access, DeviceHandle};
use crate::wire::os_err;

#[derive(Debug)]
pub struct RstNvme {
    handle: DeviceHandle,
    pub port: u32,
    pub path_id: u8,
    id: DeviceId,
}

impl RstNvme {
    pub fn set_device_id(&mut self, id: DeviceId) {
        self.id = id;
    }
    pub fn location(&self) -> String {
        format!(r"\\.\Scsi{}: path {}", self.port, self.path_id)
    }
}

impl Target for RstNvme {
    fn device_id(&self) -> DeviceId {
        self.id
    }
}

impl NvmeTransport for RstNvme {
    fn raw_nvme(&mut self, cmd: &AdminCommand, out: &mut [u8]) -> Result<(Completion, usize)> {
        let mut buf = vec![0u8; rst::BUF_LEN].into_boxed_slice();
        let b: &mut [u8; rst::BUF_LEN] = (&mut *buf).try_into().map_err(|_| Error::BadResponse("buffer"))?;
        rst::request(b, self.path_id, cmd).ok_or(Error::Unsupported)?;
        self.handle.ioctl_in_place(rst::IOCTL_SCSI_MINIPORT, b, rst::BUF_LEN).map_err(os_err)?;
        if rst::return_code(b) != 0 {
            return Err(Error::Device { a: 0, b: 0, c: rst::return_code(b) as u16 });
        }
        let status = rst::completion_status(b);
        if status != 0 {
            return Err(Error::Device { a: 0, b: 0, c: status });
        }
        let n = out.len().min(rst::DATA_LEN);
        out[..n].copy_from_slice(&rst::data(b)[..n]);
        Ok((Completion { dw0: 0, status }, n))
    }
}

/// NVMe drives answering the RST pass-through on SCSI ports 0..16, path ids 0..8. A port whose miniport rejects the
/// `IntelNvm` signature (every non-RST driver) is skipped after its first request. Needs Administrator rights.
pub fn enumerate() -> Vec<RstNvme> {
    let mut out = Vec::new();
    for port in 0..16u32 {
        let Ok(h) = DeviceHandle::scsi_port(port, Access::ReadWrite) else { continue };
        for path_id in 0..8u8 {
            let Ok(handle) = h.reopen(Access::ReadWrite) else { break };
            let mut t = RstNvme { handle, port, path_id, id: DeviceId(0x5EED_A570_0000_0000 | u64::from(port) << 8 | u64::from(path_id)) };
            let mut id = vec![0u8; 4096];
            match t.send_nvme(&AdminCommand::identify_controller(), &mut id, None) {
                // A plausible Identify Controller: non-zero PCI vendor id and a model string.
                Ok(_) if id[0..2] != [0, 0] && id[24..64].iter().any(|c| c.is_ascii_alphanumeric()) => out.push(t),
                Ok(_) | Err(Error::Device { .. }) => {}
                // The miniport does not know the request: not an RST port.
                Err(_) => break,
            }
        }
    }
    out
}
