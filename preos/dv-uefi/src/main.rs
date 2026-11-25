//! Disk Vanguard pre-OS edition: a UEFI application that lists every NVMe and SATA drive the firmware can reach and
//! reports its health before any operating system boots. It's useful on machines that no longer boot, and for checking
//! a drive before installing an OS on it.
//!
//! - It reuses the same `no_std` engine as the desktop and CLI tools: `dv-proto` parsers, the `dv-core` health
//!   model, and the `dv-safety` classifier.
//! - **Read-only:** every command goes through `send_ata` / `send_nvme` with no capability, so the safety gate
//!   rejects anything that is not classified read-only before the firmware sees it.
//! - **Transports:** NVMe uses `EFI_NVM_EXPRESS_PASS_THRU_PROTOCOL` (Identify Controller, SMART / Health log). SATA
//!   uses `EFI_ATA_PASS_THRU_PROTOCOL` (IDENTIFY DEVICE, SMART READ DATA / THRESHOLDS, PIO data-in only).
//! - **Protocol handles** are opened with `GET_PROTOCOL`, which neither disconnects nor takes over the firmware's own
//!   drivers.
#![no_std]
#![no_main]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use dv_core::{assess, Drive, HealthParams, Identity, SmartSource, Status as Health};
use dv_proto::ata::smart_data::SmartData;
use dv_proto::ata::{identify::Identify, AtaCommand, AtaStatus, Protocol};
use dv_proto::nvme::health::HealthLog;
use dv_proto::nvme::identify::{IdentifyController, IdentifyNamespace};
use dv_proto::nvme::{AdminCommand, Completion};
use dv_proto::DataDir;
use dv_safety::DeviceId;
use dv_transport::{AtaTransport, Error as TErr, NvmeTransport, Result as TResult, Target};
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol};
use uefi::prelude::*;
use uefi::println;
use uefi::proto::ata::pass_thru::AtaPassThru;
use uefi::proto::ata::AtaRequestBuilder;
use uefi::proto::nvme::pass_thru::NvmePassThru;
use uefi::proto::nvme::{NvmeQueueType, NvmeRequestBuilder};
use uefi::proto::ProtocolPointer;

/// Opens protocol `P` on `handle` without taking it away from the firmware driver that owns it.
fn open<P: ProtocolPointer + ?Sized>(handle: Handle) -> Option<ScopedProtocol<P>> {
    let params = OpenProtocolParams { handle, agent: boot::image_handle(), controller: None };
    // SAFETY: GET_PROTOCOL does not change driver bindings. The handle comes from the firmware's own handle database
    // and is not uninstalled while this application runs, so the interface stays valid for the ScopedProtocol's life.
    unsafe { boot::open_protocol::<P>(params, OpenProtocolAttributes::GetProtocol).ok() }
}

/// One NVMe controller reached through the NVMe pass-through protocol.
struct UefiNvme {
    pt: ScopedProtocol<NvmePassThru>,
}

impl Target for UefiNvme {
    fn device_id(&self) -> DeviceId {
        DeviceId(0)
    }
}

impl NvmeTransport for UefiNvme {
    fn raw_nvme(&mut self, cmd: &AdminCommand, buf: &mut [u8]) -> TResult<(Completion, usize)> {
        let len = match cmd.data {
            DataDir::In(n) => n as usize,
            DataDir::None => 0,
            DataDir::Out(_) => return Err(TErr::Unsupported),
        };
        let align = self.pt.io_align();
        let mut b = NvmeRequestBuilder::new(align, cmd.opcode, NvmeQueueType::ADMIN)
            .with_timeout(Duration::from_secs(5))
            .with_cdw10(cmd.cdw10)
            .with_cdw11(cmd.cdw11)
            .with_cdw12(cmd.cdw12)
            .with_cdw13(cmd.cdw13)
            .with_cdw14(cmd.cdw14)
            .with_cdw15(cmd.cdw15);
        if len > 0 {
            b = b.with_transfer_buffer(len).map_err(|_| TErr::BadResponse("buffer"))?;
        }
        let req = b.build();
        // NSID 0xFFFFFFFF (all namespaces) for controller-wide logs, 0 for the controller, otherwise that namespace.
        let mut target = match cmd.nsid {
            0xFFFF_FFFF => self.pt.broadcast(),
            0 => self.pt.controller(),
            id => self.pt.iter_namespaces().find(|n| n.namespace_id() == id).ok_or(TErr::Unsupported)?,
        };
        let resp = target.execute_command(req).map_err(|_| TErr::Device { a: 0, b: 0, c: 1 })?;
        let n = resp.transfer_buffer().map(|d| {
            let n = d.len().min(buf.len()).min(len);
            buf[..n].copy_from_slice(&d[..n]);
            n
        });
        let c = resp.completion();
        Ok((Completion { dw0: c.dw0, status: ((c.dw3 >> 17) & 0x7FF) as u16 }, n.unwrap_or(0)))
    }
}

/// One ATA device (port, port-multiplier port) behind an ATA pass-through controller.
struct UefiAta<'a> {
    pt: &'a AtaPassThru,
    port: u16,
    pmp: u16,
}

impl Target for UefiAta<'_> {
    fn device_id(&self) -> DeviceId {
        DeviceId(0)
    }
}

impl AtaTransport for UefiAta<'_> {
    fn raw_ata(&mut self, cmd: &AtaCommand, buf: &mut [u8]) -> TResult<(AtaStatus, usize)> {
        // PIO data-in only: IDENTIFY and SMART reads. Everything else is refused here (and by the safety gate).
        let len = match (cmd.protocol, cmd.data) {
            (Protocol::PioIn, DataDir::In(n)) if !cmd.ext => n as usize,
            _ => return Err(TErr::Unsupported),
        };
        let [low, mid, high, ..] = cmd.lba.to_le_bytes();
        let req = AtaRequestBuilder::read_pio(self.pt.io_align(), cmd.command)
            .map_err(|_| TErr::BadResponse("buffer"))?
            .with_timeout(Duration::from_secs(5))
            .with_features(cmd.feature as u8)
            .with_sector_count(cmd.count as u8)
            .with_sector_number(low)
            .with_cylinder(mid, high)
            .with_device_head(cmd.device)
            .with_read_buffer(len)
            .map_err(|_| TErr::BadResponse("buffer"))?
            .build();
        let mut dev = self.pt.iter_devices().find(|d| d.port() == self.port && d.port_multiplier_port() == self.pmp).ok_or(TErr::Unsupported)?;
        let resp = dev.execute_command(req).map_err(|e| {
            let s = e.data().status();
            TErr::Device { a: s.status, b: s.error, c: 0 }
        })?;
        let s = resp.status();
        let n = resp.read_buffer().map(|d| {
            let n = d.len().min(buf.len());
            buf[..n].copy_from_slice(&d[..n]);
            n
        });
        Ok((AtaStatus { status: s.status, error: s.error, ..Default::default() }, n.unwrap_or(0)))
    }
}

fn read_nvme(t: &mut UefiNvme) -> Option<Drive> {
    let mut id = alloc::vec![0u8; 4096];
    t.send_nvme(&AdminCommand::identify_controller(), &mut id, None).ok()?;
    let c = IdentifyController::parse(&id).ok()?;
    // Namespace 1 gives the capacity when the controller does not report TNVMCAP.
    let mut nsb = alloc::vec![0u8; 4096];
    let ns = t.send_nvme(&AdminCommand::identify_namespace(1), &mut nsb, None).ok().and_then(|_| IdentifyNamespace::parse(&nsb).ok());
    let mut log = alloc::vec![0u8; 512];
    let smart = match t.send_nvme(&AdminCommand::smart_health_log(), &mut log, None) {
        Ok(_) => HealthLog::parse(&log).map(SmartSource::Nvme).unwrap_or(SmartSource::None),
        Err(_) => SmartSource::None,
    };
    Some(Drive::new(Identity::from_nvme(&c, ns.as_ref()), smart).with_nvme_thresholds(c.wctemp_k, c.cctemp_k))
}

fn read_ata(t: &mut UefiAta) -> Option<Drive> {
    let mut id = alloc::vec![0u8; 512];
    t.send_ata(&AtaCommand::identify(), &mut id, None).ok()?;
    let ident = Identify::parse(&id).ok()?;
    if ident.model.as_str().trim().is_empty() {
        return None;
    }
    let mut smart = SmartSource::None;
    if ident.smart_supported {
        let (mut data, mut thr) = (alloc::vec![0u8; 512], alloc::vec![0u8; 512]);
        if t.send_ata(&AtaCommand::smart_read_data(), &mut data, None).is_ok() {
            let have_thr = t.send_ata(&AtaCommand::smart_read_thresholds(), &mut thr, None).is_ok();
            if let Ok(sd) = SmartData::parse(&data, have_thr.then_some(&thr[..])) {
                smart = SmartSource::Ata(sd);
            }
        }
    }
    Some(Drive::new(Identity::from_ata(&ident), smart))
}

fn size(bytes: u64) -> String {
    let g = bytes as f64 / 1e9;
    if g >= 1000.0 { format!("{:.2} TB", g / 1000.0) } else { format!("{g:.1} GB") }
}

fn report(n: usize, via: &str, d: &Drive) {
    let r = assess(d, &HealthParams::default());
    let status = match r.status() {
        Some(Health::Good) => "good",
        Some(Health::Warning) => "WARNING",
        Some(Health::Critical) => "CRITICAL",
        None => "unknown",
    };
    let id = &d.identity;
    println!(
        "{:<3} {:<36} {:>10}  {:<5} {:>5}  {:>6}  {}",
        n,
        id.model.chars().take(36).collect::<String>(),
        size(id.capacity_bytes),
        via,
        d.temperature_c.map(|t| format!("{t}C")).unwrap_or_else(|| "-".into()),
        r.health.map(|h| format!("{h}%")).unwrap_or_else(|| "-".into()),
        status
    );
    for x in &r.reasons {
        println!("      -{:<3} {:?} (value {})", x.penalty, x.indicator, x.value);
    }
}

#[entry]
fn main() -> Status {
    if uefi::helpers::init().is_err() {
        return Status::ABORTED;
    }
    println!("Disk Vanguard pre-OS edition {} (read-only)", env!("CARGO_PKG_VERSION"));
    println!("{:<3} {:<36} {:>10}  {:<5} {:>5}  {:>6}  status", "#", "model", "size", "bus", "temp", "health");
    let mut n = 0usize;
    for h in boot::find_handles::<NvmePassThru>().unwrap_or_default() {
        if let Some(pt) = open::<NvmePassThru>(h)
            && let Some(d) = read_nvme(&mut UefiNvme { pt })
        {
            report(n, "NVMe", &d);
            n += 1;
        }
    }
    for h in boot::find_handles::<AtaPassThru>().unwrap_or_default() {
        let Some(pt) = open::<AtaPassThru>(h) else { continue };
        let devices: Vec<(u16, u16)> = pt.iter_devices().map(|d| (d.port(), d.port_multiplier_port())).collect();
        for (port, pmp) in devices {
            if let Some(d) = read_ata(&mut UefiAta { pt: &pt, port, pmp }) {
                report(n, "SATA", &d);
                n += 1;
            }
        }
    }
    if n == 0 {
        println!("No NVMe or ATA pass-through drives found. (USB and RAID volumes are not reported in this edition.)");
    }
    println!();
    println!("Press any key to exit (closes automatically after 5 minutes).");
    for _ in 0..6000 {
        if uefi::system::with_stdin(|s| s.read_key()).ok().flatten().is_some() {
            break;
        }
        boot::stall(Duration::from_millis(50));
    }
    Status::SUCCESS
}
