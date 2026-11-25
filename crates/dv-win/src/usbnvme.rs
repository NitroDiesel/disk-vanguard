//! USB-to-NVMe bridges on Windows: the bridge commands from `dv-transport::NvmeOverUsb` over SCSI pass-through, plus
//! the cross-process `Global\Access_JMicron_SMART` mutex that other monitoring tools also take around JMicron bridge
//! commands, so two tools never interleave the two-phase JMicron sequence.

use std::ptr;

use dv_proto::nvme::{AdminCommand, Completion};
use dv_proto::usb::NvmeBridge;
use dv_safety::DeviceId;
use dv_transport::{NvmeOverUsb, NvmeTransport, Result, Target};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

use crate::ScsiPassThrough;

/// Held named mutex; released and closed on drop.
struct MutexGuard(HANDLE);

impl MutexGuard {
    fn acquire(name: &str, timeout_ms: u32) -> Option<Self> {
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: NUL-terminated name; default security; we do not request initial ownership.
        let h = unsafe { CreateMutexW(ptr::null(), 0, wide.as_ptr()) };
        if h.is_null() {
            return None;
        }
        // SAFETY: `h` is a valid mutex handle owned here.
        let r = unsafe { WaitForSingleObject(h, timeout_ms) };
        if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED {
            Some(Self(h))
        } else {
            // SAFETY: closing the handle we created; we do not own the mutex.
            unsafe { CloseHandle(h) };
            None
        }
    }
}

impl Drop for MutexGuard {
    fn drop(&mut self) {
        // SAFETY: we own the mutex (acquired above) and the handle; release then close exactly once.
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}

/// NVMe behind a USB bridge, with the JMicron mutex taken for JMicron bridges.
#[derive(Debug)]
pub struct UsbNvme(pub NvmeOverUsb<ScsiPassThrough>);

impl UsbNvme {
    pub fn new(scsi: ScsiPassThrough, bridge: NvmeBridge) -> Self {
        Self(NvmeOverUsb { inner: scsi, bridge })
    }
    pub fn bridge(&self) -> NvmeBridge {
        self.0.bridge
    }
    pub fn set_device_id(&mut self, id: DeviceId) {
        self.0.inner.set_device_id(id);
    }
}

impl Target for UsbNvme {
    fn device_id(&self) -> DeviceId {
        self.0.device_id()
    }
}

impl NvmeTransport for UsbNvme {
    fn raw_nvme(&mut self, cmd: &AdminCommand, buf: &mut [u8]) -> Result<(Completion, usize)> {
        let _guard = if self.0.bridge == NvmeBridge::JMicron {
            Some(MutexGuard::acquire(r"Global\Access_JMicron_SMART", 3000).ok_or(dv_transport::Error::Timeout)?)
        } else {
            None
        };
        self.0.raw_nvme(cmd, buf)
    }
}
