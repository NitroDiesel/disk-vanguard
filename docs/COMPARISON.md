# Comparison

Disk Vanguard aims to replace a combined CrystalDiskInfo + CrystalDiskMark + GSmartControl setup with one tool. This
page shows where it already does that, and where those mature tools are still ahead.

✅ supported · ◐ partial · — not available

| Capability | Disk Vanguard | CrystalDiskInfo | CrystalDiskMark | GSmartControl |
|---|---|---|---|---|
| Windows | ✅ | ✅ | ✅ | ✅ |
| Linux | ✅ verified on a real Linux kernel (Alpine 3.24, kernel 6.18) with emulated NVMe and AHCI SATA disks: detection, NVMe health, SAT S.M.A.R.T., volume benchmark, refresh, repair against a real kernel MEDIUM ERROR (scsi_debug), and the mounted-disk refusal. Not yet run on physical Linux hardware | — | — | ✅ |
| macOS / BSD | ◐ through an installed smartmontools (builds for macOS, not yet run on a Mac or BSD) | — | — | ✅ |
| ATA / SATA S.M.A.R.T. | ✅ native | ✅ native | — | ✅ via smartctl |
| NVMe health log | ✅ native | ✅ native | — | ✅ via smartctl |
| SAS / SCSI log pages | ✅ native | ◐ | — | ✅ via smartctl |
| USB SATA (SAT) | ✅ | ✅ | — | ✅ |
| USB NVMe bridges | ✅ JMicron, ASMedia, Realtek | ✅ | — | ✅ via smartctl |
| Legacy USB-ATA bridges (JMicron 203xx, Cypress, Sunplus, I-O DATA, Logitec, Prolific) | ◐ implemented to reference layouts, not yet run on real bridges | ✅ | — | ◐ some, via smartctl |
| Hardware RAID members | ◐ via StorCLI/PERCCLI/SSACLI if installed | ◐ MegaRAID, CSMI, Intel RST | — | ◐ via smartctl device types |
| SATA members behind Intel RST / AMD RAID (CSMI) | ◐ native, built to the CSMI layout, not yet run on an RST system | ✅ | — | — |
| NVMe members of Intel RST / VROC volumes | ◐ native (`IntelNvm` pass-through), not yet run on an RST system | ✅ | — | — |
| NAS disks (Synology, QNAP, TrueNAS, Unraid, OMV) | ✅ over SSH, read-only, with history and alerts | — | — | — |
| Explainable health score (each deduction shown) | ✅ | — Good/Caution/Bad | — | — |
| Owner adjustments (offset a known counter, leave an attribute out of health) | ✅ ATA attributes and NVMe media errors, shared by the app, `dvg` and the monitor | — | — | — |
| Temperature limits from the drive (WCTEMP/CCTEMP), or your own per drive | ✅ | ◐ | — | — |
| Self-tests (short / extended / abort, results log) | ✅ behind serial confirmation | — | — | ✅ |
| Surface scan (latency map, unreadable LBAs) | ✅ read-only | — | — | — |
| Surface repair, refresh (read-write-read), verified overwrite | ✅ CLI and desktop app, serial-gated, system disk refused. Run for real on an attached virtual disk: overwrite and refresh verified with 0 mismatches, and refresh under a live NTFS volume kept a 4 MiB file hash-identical with a clean chkdsk. Repair of truly bad sectors is tested on a simulated failing disk only | — | — | — |
| Raw-device read benchmark | ✅ SEQ1M / RND4K Q1T1 | — | — | — |
| Volume benchmark, reads and writes | ✅ Standard, Peak and Real-world presets, any custom SEQ/RND QnTn profile | — | ✅ | — |
| Mixed read/write test, best-of-N runs | ✅ R70/W30 (any ratio in the CLI), 1–9 runs | — | ✅ | — |
| Benchmark a network share | ✅ | — | ✅ | — |
| History and lifetime estimate | ✅ ring file, trend fit; a chart for every ATA attribute and NVMe field | ◐ graphs | — | — |
| Controller, NAND type, form factor, PCIe link | ✅ PCIe link read from the system; controller and NAND from a built-in table of popular SSDs | — | — | ◐ PCIe link via smartctl |
| Alerts | ✅ webhook (Slack/Discord/Teams/ntfy) and custom command, from the desktop app or the background monitor, with a log of past changes per disk | ✅ mail, sound, event log | — | — |
| Daily data written / read charts | ✅ NVMe and SATA SSDs | — | — | — |
| Boot-time background monitor | ✅ scheduled task / systemd | ✅ resident tray | — | — |
| Notification-area status icon | ◐ `diskvanguard-tray`: worst state and hottest temperature on the icon, one line per drive, notifications; runs unprivileged and reads the monitor's results. Windows run briefly on a real desktop; Linux (StatusNotifierItem) not yet run | ✅ temperature icons per drive | — | — |
| Reports | ✅ HTML / JSON / Markdown, serial redaction | ◐ text copy | ◐ text copy | ◐ text output |
| Scriptable CLI with JSON | ✅ `dvg` | — | — | ◐ smartctl itself |
| Default-deny command safety gate | ✅ | — | — | — |
| Memory-safe implementation | ✅ Rust, `unsafe` only in FFI crates | — C++ | — C++ | — C++ |
| Vendor attribute names | ✅ 29 SSD vendor families built in. Per-model names, family, power-on unit and firmware warnings for every drive in the smartmontools drive database, read natively when smartmontools is installed | ✅ | — | ✅ smartmontools drivedb, per model |
| Raw-value decoding (packed Seagate counters, temperature min/max, lifetime writes in bytes, power-on units) | ✅ shown next to the raw value | ◐ | — | ✅ drivedb |
| NAS disks in the desktop app | ✅ add hosts in the fleet rail | — | — | — |
| Pre-OS (bootable) edition | ◐ UEFI app (`preos/dv-uefi`, read-only NVMe and SATA health), run under OVMF UEFI firmware in QEMU. Bootable Linux ISO (`preos/linux`) with the full `dvg`, including surface scan and repair of the disk that normally holds the OS, booted in QEMU. Neither has run on a physical machine yet | — | — | — |

## Footprint (measured on Windows 11, two NVMe drives)

| | Disk Vanguard |
|---|---|
| CLI binary | ~0.65 MB |
| GUI binary (fonts and icons embedded) | ~5.5 MB |
| `dvg watch` background monitor | ~4 MB working set, ~0.7 MB private |
| History per drive | fixed 192 KiB, never grows |

### Desktop app memory, side by side

Each program was started on the same machine (Windows 11, NVIDIA RTX 2060, two NVMe drives), left 20 s to finish
its first scan, then sampled five times over 5 s. The official portable builds were used, unpacked without
installing. Values are averages for the whole process tree.

| Program | Private memory | Working set |
|---|---|---|
| Disk Vanguard (monitor, S.M.A.R.T., benchmark, tests and repair in one window) | 6.1–7.0 MB (median 6.6 over 5 runs) | 20.6–21.1 MB |
| CrystalDiskInfo 9.9.5 | 6.2 MB (6.2–6.3 over 3 runs) | 24.3 MB |
| CrystalDiskMark 9.0.3 | 4.3 MB | 18.5 MB |
| CrystalDiskInfo and CrystalDiskMark together | 10.4 MB | 42.8 MB |
| GSmartControl 2.0.2 | 18.3 MB | 63.3 MB |

Disk Vanguard does the work of the first two together in about 65 % of their combined private memory and half their
combined working set, and in about a third of GSmartControl's. Against CrystalDiskInfo alone it is level on private
memory (its runs vary more) and about 3 MB lower on working set.

How it got there:
- The window is drawn on the CPU (`apps/dv-gui/src/soft.rs`), so no GPU driver is loaded. With OpenGL through eframe
  the app took 88 MB private memory; an empty eframe window alone measured 65–122 MB with OpenGL and 337–385 MB with
  wgpu, almost all of it the graphics driver.
- On Windows each frame is drawn and copied to the window 32 rows at a time (`dv_win::present`), so there is no
  full-window back buffer (4 MB at 1280×800).
- The font atlas, which holds coverage only, is kept at one byte per texel, and starts 2048 texels wide instead of 8192.
- egui's built-in fonts are not loaded; a test checks the embedded Geist fonts cover every character the UI uses.
  The GUI binary shrank from 6.1 to 5.5 MB.

A frame takes 13–15 ms to draw and show at 1280×800, and nothing is drawn while the window is idle.

## Measured: volume benchmark

This compares Disk Vanguard against CrystalDiskMark's own engine. CrystalDiskMark runs Microsoft DiskSpd with
`-b<size>K -o<Q> -t<T> -W0 -S -w0|100 [-r] -ag`, using random write buffers. Here DiskSpd 2.2 was run with exactly
those arguments, on a 1 GiB file pre-filled with random data (as CrystalDiskMark prepares it), 5 s per test. The other
column is `dvg benchfs` with the same file size and duration. The drive is a WD PC SN530 512 GB, on the same volume.

| Profile | Disk Vanguard read | DiskSpd read | Disk Vanguard write | DiskSpd write |
|---|---|---|---|---|
| SEQ1M Q8T1 | 2475 | 2486 | 1806 | 1724 |
| SEQ1M Q1T1 | 1942 | 1925 | 1779 | 1640 |
| RND4K Q32T1 | 420 | 370 | 294 | 261 |
| RND4K Q1T1 | 43.2 | 40.0 | 106.7 | 101.9 |

All values are MB/s. Every profile agrees within about 0–13 %; a second round agreed just as closely on reads.

Running this comparison found a real bug, now fixed. `benchfs` used to run "Q32T1" as 32 threads with one request
each. That reported about 2.4 times what CrystalDiskMark shows for RND4K Q32T1, because it drops the submission cost
of a single thread. Each thread now keeps Q requests in flight, as DiskSpd does: through an I/O completion port on Windows, and with
the kernel's native AIO on `O_DIRECT` files on Linux. The Linux engine was run on kernel 6.18 in QEMU, where every
profile completed and Q32 reached about 2.8 times the IOPS of Q1.

## Where the others are still better

- **CrystalDiskInfo** has years of field testing across thousands of drive and bridge combinations. Disk Vanguard
  implements the same legacy bridge, CSMI and RST NVMe protocols, but they have only been checked against reference layouts, not
  real bridges or RST systems.
- **CrystalDiskMark** has a long track record, and its scores are the reference people quote. Disk Vanguard covers
  its presets, custom profiles, mixed test and repeated runs. On Windows, side by side with CrystalDiskMark's own
  engine and arguments, its results agree within about 0–13 % (above), but that was measured on one machine only.
- **GSmartControl**, through smartmontools, runs on more operating systems. Disk Vanguard reads the same drive
  database natively when smartmontools is installed: per-model names, families, power-on units, firmware warnings and
  every raw-value format it uses (checked against all 792 entries of the current database, including byte-order
  variants and the older shortcut names). Without it, hard disks get generic names and the built-in vendor decoders.
