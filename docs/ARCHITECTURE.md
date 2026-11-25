# Architecture

```
                    ┌───────────── apps ─────────────┐
                    │  dvg (CLI)      diskvanguard   │
                    │                 (egui GUI)     │
                    └───────┬───────────────┬────────┘
                            │               │
     dv-report  dv-history  dv-tests   dv-detect ─── dv-raid, dv-compat  (optional external tools)
                            │               │
                            │       ┌───────┴────────┐
                            │    dv-win          dv-linux        ← the only crates with `unsafe`
                            │       └───────┬────────┘
                            └────────► dv-core ◄── dv-transport ◄── dv-safety ◄── dv-proto
                                     (no_std + alloc)  (no_std)       (no_std)      (no_std)
```

## Crates

| Crate | `std`? | Role |
|---|---|---|
| `dv-proto` | no_std | Command builders and parsers: ATA IDENTIFY / SMART data / thresholds / logs (summary and extended self-test, device statistics), SAT-12/16, SCSI INQUIRY / sense (fixed and descriptor) / log pages, NVMe Identify / SMART-health / self-test log, USB-to-NVMe and legacy USB-to-ATA bridge CDBs, CSMI (`IOCTL_SCSI_MINIPORT`) phy info and STP pass-through buffers, Intel RST NVMe (`IntelNvm`) pass-through |
| `dv-safety` | no_std | Command classifier, `Confirmation`, `Capability`, `authorize` |
| `dv-transport` | no_std | `AtaTransport` / `ScsiTransport` / `NvmeTransport` (`raw_*` vs authorized `send_*`), `SatOverScsi`, `NvmeOverUsb`, `AtaOverUsb`, recording fixture |
| `dv-core` | no_std + alloc | Drive model; explainable health engine; temperature limits; power-on normalisation (with built-in vendor units); performance and lifetime estimation; attribute names (29 SSD vendor families) and raw-value decoding (`rawfmt`) |
| `dv-win` | std, unsafe | Enumeration (`\\.\PhysicalDriveN` storage, adapter and size descriptors), ATA pass-through, SMART IOCTL, SCSI pass-through, NVMe protocol-specific query, USB-NVMe bridges with the shared JMicron mutex, CSMI transport for Intel RST / AMD RAID members, Intel RST NVMe pass-through, aligned unbuffered reads |
| `dv-linux` | std, unsafe | sysfs enumeration, SG_IO, NVMe admin ioctl, O_DIRECT reads |
| `dv-detect` | std | Probe pipeline that turns a device path into a `dv_core::Drive`; self-test control |
| `dv-tests` | std | Surface scan, the capability-gated repair / refresh / overwrite engine (`repair`), (progress callback, latency buckets, bad-block list), raw read benchmarks, and the volume benchmark (`filebench`: unbuffered positioned I/O, Q×T worker threads, reads and writes to its own temp file; Standard, Peak and Real-world presets, custom profiles, mixed tests, best-of-N runs) |
| `dv-history` | std | Fixed-size ring file (48-byte records, CRC-32, sequence numbers) |
| `dv-report` | std | HTML / JSON / Markdown reports, with serial redaction |
| `dv-raid` | std | StorCLI / PERCCLI (JSON) and SSACLI (text) parsers; runs `show` commands only |
| `dv-compat` | std | Extended compatibility backend (a separately installed smartmontools, read-only arguments), and `remote`: NAS and Linux servers over the system ssh, with validated device names |

## Probe pipeline

For each physical drive, `dv-detect` tries the transports in order, and keeps the first one that returns real data:

- **Windows:** NVMe protocol query → ATA pass-through → SMART IOCTL → SAT over SCSI → USB-NVMe bridges (ASMedia →
  Realtek → JMicron) → legacy USB-ATA bridges (USB only; IDENTIFY answer checked for plausibility) → SCSI log pages →
  compatibility backend → storage descriptor only. Then SATA members behind Intel RST / AMD RAID through CSMI
  (`\.ScsiN:`), skipping any drive already listed (same serial).
- **Linux:** NVMe admin ioctl for NVMe nodes; for SCSI-generic nodes, SAT via SG_IO → USB-NVMe bridges → legacy USB-ATA bridges (USB-attached only) → SCSI log
  pages. Then the compatibility backend for either kind.

The transport that succeeded is recorded as `via`, and shown in the UI and in JSON. After that, RAID members reported
by the vendor tools are appended (index 1000+).

## GUI

`apps/dv-gui` is immediate-mode (egui), drawn on the CPU by `soft.rs` and shown with softbuffer, so no GPU driver is
loaded. It repaints only on input, while an entry animation runs, while a test is running, or when its 5-minute
monitoring timer reads the drives again. It does not repaint continuously while idle.

- **Background work:** detection, tests and self-test commands run on worker threads, which publish into
  `Arc<Mutex<…>>` state and request a repaint.
- **Typography and icons:** Geist and Phosphor Light are embedded, so the binary has no runtime asset dependencies.
- **Documentation images:** `--screenshot FILE --delay S` renders the window off-screen and writes a PNG.
  `--redact` masks serial numbers on screen. `--tab NAME`, `--select N` and `--volume N` choose the page.
