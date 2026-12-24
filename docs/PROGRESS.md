# Project progress

The running record of what Disk Vanguard can do, what has been verified and how, and what is still open. Agents
update this file at the end of every work session. Newest entries go first in the log.

Updated 2026-12-24, version 0.6.0.

## Goal

One native, memory-safe tool for monitoring, diagnosing and repairing HDDs, SSDs, NVMe drives, USB enclosures, RAID
members and NAS disks on Windows, Linux and pre-OS (UEFI and bootable Linux). It should do more than CrystalDiskInfo,
CrystalDiskMark and GSmartControl together, with a smaller footprint and a default-deny command safety gate.

## Ground rules for agents

- **Safety first.** Read [SAFETY.md](SAFETY.md) before touching `dv-safety`, `dv-transport`, `dv-tests::repair` or
  any platform writer. Never weaken default-deny. Never send a state-changing or destructive command to a real drive
  without the owner's explicit consent in the current session.
- **`unsafe`** only in `dv-win`, `dv-linux` and `preos/dv-uefi`. `ci/check.sh` enforces this.
- **No real serial numbers** in the repo: fixtures, screenshots and reports use fake or redacted serials. GUI
  screenshots are captured off-screen with `diskvanguard --redact --screenshot <png>`. Never capture the desktop.
- **Commit and push only when the owner asks.** The repository is public.
- **Before you finish:** run `bash ci/check.sh`, then update this file: the status tables, and a new log entry.

## Layout

| Path | What it is |
|---|---|
| `crates/dv-proto` | `no_std` wire formats: ATA, SCSI (SAT-12/16), NVMe, USB bridges, CSMI, Intel RST NVMe |
| `crates/dv-safety` | `no_std` command classifier, `Confirmation`, `Capability` |
| `crates/dv-transport` | `no_std` transport traits (`raw_*` versus authorized `send_*`), bridge adapters, recording fixtures |
| `crates/dv-core` | `no_std` plus `alloc`: drive model, health scoring, attribute names (29 SSD families), raw-value decoding |
| `crates/dv-win`, `crates/dv-linux` | Platform I/O (IOCTLs, SG_IO, NVMe ioctls), volumes, raw writer with system-disk and mount refusal |
| `crates/dv-detect` | Enumeration across native, CSMI, RST NVMe, RAID tools, compatibility backend and SSH remotes |
| `crates/dv-tests` | Surface scan, raw and volume benchmarks, surface repair, refresh and overwrite |
| `crates/dv-compat` | Optional smartmontools backend, and NAS disks over SSH |
| `crates/dv-raid`, `crates/dv-report`, `crates/dv-history` | RAID CLIs, HTML/JSON/Markdown reports, ring-file history |
| `apps/dv-cli` | `dvg`, the scriptable CLI ([CLI.md](CLI.md)) |
| `apps/dv-gui` | `diskvanguard`, the egui desktop app |
| `apps/dv-tray` | `diskvanguard-tray`, the unprivileged notification-area agent; it reads the monitor's `status.json` |
| `preos/dv-uefi` | Read-only UEFI application, a separate workspace (target `x86_64-unknown-uefi`) |
| `installer/` | Windows installer (`diskvanguard.iss`) and Linux packages (`linux/build.sh`: .deb, .rpm, .tar.gz) |
| `assets/` | The logo (`brand/logo.jpg`), the emblem cut from it, and the icons made from the emblem |

## Feature status

✅ done and verified · ◐ done, verified only against reference layouts or emulation · ☐ not started

| Area | Status | Notes |
|---|---|---|
| Windows detection (ATA, SMART IOCTL, SAT, SCSI, NVMe) | ✅ | Real NVMe hardware |
| Linux detection (sysfs, SG_IO, NVMe ioctl) | ◐ | Real kernel 6.18 in QEMU with emulated NVMe and AHCI; a Firecracker cloud VM (Ubuntu 24.04, kernel 6.18) with virtio disks; no physical Linux machine yet |
| USB NVMe bridges (JMicron, ASMedia, Realtek) | ◐ | Unit tests against reference layouts |
| Legacy USB-ATA bridges (six families) | ◐ | Unit tests only |
| CSMI (Intel RST, AMD RAID SATA members), RST NVMe | ◐ | Unit tests only |
| SAS drive health | ◐ | Unit tests only, for the log pages and the S.M.A.R.T. page of the desktop app |
| Hardware RAID (StorCLI/PERCCLI, SSACLI) | ◐ | Sample tool output only |
| NAS over SSH (CLI, watch, desktop list) | ◐ | Sample smartctl output only |
| macOS and BSD (through smartmontools) | ◐ | Type-checks for x86_64-apple-darwin and x86_64-unknown-freebsd in CI; not run |
| Explainable health, temperature limits | ✅ | |
| Vendor attribute names and raw decoding | ✅ | 29 SSD families built in. The smartmontools drive database is read natively when installed: 792 entries parse, every pattern compiles, about 6 ms per lookup |
| Surface scan, raw benchmark | ✅ | Windows and Linux VM. A drive that is unplugged during a scan is recognized: checked by detaching a VHDX on Windows; on Linux only with mock readers |
| Volume benchmark (presets, mix, best-of-N, network shares) | ✅ | True queue depth: an I/O completion port on Windows, native AIO on Linux. On Windows, within about 0–13 % of DiskSpd run with CrystalDiskMark's arguments. Linux engine run on kernel 6.18 in QEMU |
| Self-tests (ATA, NVMe, SCSI) | ◐ | Encoders tested; started on real hardware only with consent |
| Surface repair, refresh, overwrite | ◐ | Revised writer tested on VHDX and Linux virtio with injected EIO. Windows EFI, mounted Linux and shared NVMe checks passed. Refresh writes the data again when a write fails, and never gives up in the middle of a block (simulated drives). Real-device hotplug remains open |
| History, lifetime estimate, alerts, service | ◐ | Windows one-shot remote failure handling, locking, disappearance alerts, credential and removal checks passed. Undelivered webhook alerts are sent again. Sleeping hard disks are left asleep by default; that is not tried on a real hard disk yet. Reboot still needs validation |
| Reports with redaction | ✅ | HTML, JSON and Markdown exports checked on Windows, including paths with spaces |
| Desktop app, classic disk-utility layout, light and dark | ✅ | Verified both palettes at 900×560 and sparse and full surface maps on Windows |
| Pre-OS UEFI app | ◐ | Verified under OVMF in QEMU; no physical firmware yet |
| Pre-OS bootable Linux image | ◐ | `preos/linux/build.sh` remasters the Alpine standard ISO. The kernel and initramfs, and the ISO itself under BIOS and under UEFI, boot in QEMU and list the NVMe and SATA disks with their health. Not yet run on physical hardware |
| Windows installer and Linux packages | ◐ | Built and tested by the release workflow, which upgrades from the latest release (0.6.0) while its monitor runs: installer on Windows, .deb on Ubuntu 22.04, .rpm on Fedora. Upgrading while the tray runs was checked on Windows with a stand-in program only |
| Tray agent (`diskvanguard-tray`) | ◐ | Windows synthetic snapshots and earlier live icon check. Linux VM passed session D-Bus single-instance, sign-out and unprivileged snapshot checks. Graphical host pending |
| E-mail alerts | ☐ | |

## Still to verify on real hardware

1. Linux on a physical PC: SATA through libata SAT, SAS, NVMe including multipath, USB enclosures, also as the
   monitor opens them (read-only).
2. A hard disk that spins down: that the monitor leaves it asleep and shows it as asleep.
3. A drive that really fails, or is unplugged, during a surface scan or a refresh (so far simulated disks and a
   detached virtual disk only).
4. A SAS drive on the S.M.A.R.T. page.
5. The Windows installer by hand: upgrading over a released version while its tray runs, and going back before
   installing.
6. The desktop app on a graphical Linux desktop, and moved between monitors with different scaling.
7. The UEFI app on physical firmware: NVMe and AHCI pass-through.
8. An Intel RST or AMD RAID system: CSMI and RST NVMe.
9. Legacy USB-ATA bridges and USB NVMe bridges.
10. A real NAS over SSH.
11. macOS or BSD with smartmontools.
12. The tray agent on a Linux desktop (StatusNotifierItem, notifications), with the monitor writing to
    `/var/lib/disk-vanguard`.

Items 1 to 6 come from the [December 22 review](REVIEW-2026-12-22.md#still-needs-hardware-or-a-manual-test).

Cloud-session validation prompt: [LINUX-VALIDATION.md](LINUX-VALIDATION.md). The same list is in the README under "Needs testing"; keep the two in step.

## Desktop UI notes

The desktop app follows the classic disk-utility layout: a menu bar and toolbar at the top, disk cards on the left
with partitions and NAS hosts below them, tabbed pages on the right, and a status bar at the bottom. It uses clean,
solid colours, in light and dark themes (`theme.rs` palette).

The Overview page:
- Performance and Health bars, each with a verdict word and a help icon.
- An explanation box tinted by status: green when the drive is good, yellow for a warning, red when critical.
  - For an SSD the box names the SSD values the score is based on.
  - It ends with the advice in bold.
  - For an SSD, the box also says whether the drive supports TRIM (ATA IDENTIFY word 169, NVMe ONCS bit 2).
- Power-on time and estimated remaining lifetime. SSDs show **lifetime writes**; HDDs show the start/stop count.
- A per-disk comment line, saved in the settings file under `comment.<device id>`.
- The health chart. History charts (health, temperature, attributes) show every sample, labelled with its time of day,
  while the history spans less than two days. After that they show one point per local day, labelled with its date:
  the lowest health, the highest temperature or the last attribute reading of that day, as the caption says.
- The status bar shows the local date and time of the last scan.

- On Windows the TRIM line also says whether the OS sends TRIM (the NTFS `DisableDeleteNotification` setting). Chart
  dates are in local time.

- On Linux the TRIM line says whether the system trims: an enabled `fstrim.timer` or a `discard` mount option. "Off" is
  only reported under systemd, because other systems may trim from cron.

## Log

- **2026-12-24, desktop and scan results.** A Windows VirtIO disk with 101 blocks showed green in unsampled
  regions. Quick scans now identify sampled results and draw only regions with readings. Redacted off-screen
  checks showed two regions for two samples and all 4096 cells for a full scan. Verified both palettes,
  unavailable health and temperature defaults. The selected theme now also controls native egui widgets.
  `bash ci/check.sh` passed with 367 tests passed and four ignored.

- **2026-12-24, monitoring.** Verified that `watch --once` exits with 1 for an invalid remote host while
  retaining local results, and 2 for missing remote, webhook or command values. Verified both sleeping disk
  policies, history and the status snapshot with two Windows VirtIO disks. `bash ci/check.sh` passed.

- **2026-12-24, CLI diagnostics.** On Windows with two VirtIO disks, a mistyped index printed both disks and
  a missing report filename could create a file called `--redact`. Invalid selectors and report options now exit
  with 2 before detection. A missing disk exits with 1. Verified exports, the quick scan, raw reads, mixed and
  read-only temporary benchmarks, tray self-test and `bash ci/check.sh`. VirtIO did not expose self-test status.

- **2026-12-22, version 0.6.0.** Released the changes of 2026-12-22 (#1 to #33), with
  [release notes](releases/v0.6.0.md). The release workflow was run on the release branch without publishing before
  the tag was pushed.

- **2026-12-22, chart dates.** History charts spaced their points by sample, so a day with many samples
  repeated its date along the axis ("26/11" eight times in the History picture). Longer histories now show one point
  per day, each date once. The README pictures were retaken.

- **2026-12-22, sleeping disks, new pictures and an [independent review](REVIEW-2026-12-22.md#after-an-independent-review),
  unreleased.** Merged #23 to #31.
  - The monitor leaves sleeping hard disks asleep and shows them as asleep. This is on by default; the Alerts page and
    `--sleeping-disks` change it (#23). Not tried on a real hard disk.
  - The README pictures show the current app, with masked serial numbers (#24).
  - Fixed what an independent review of #1 to #22 found (#25 to #30): refresh never gives up in the middle of a block,
    webhook attempts that sent nothing do not count, a drive pulled on Linux is recognized, tests stay out of the real
    data folder, the installer restarts the tray after going back, and the release workflow proves what it claims.
  - The owner decided that the NAS section keeps the name `smartctl`.
  - The release workflow was run on `main` by hand, which builds and tests without publishing. The
    [first run](https://github.com/NitroDiesel/disk-vanguard/actions/runs/51008383218) failed on Windows because of a
    test that assumed an ordinary user (#31). The [second run](https://github.com/NitroDiesel/disk-vanguard/actions/runs/51009459456)
    passed on Windows and Linux, including upgrades from 0.5.0 with the monitor running.
  - `bash ci/check.sh` passed with 359 tests and four hardware checks ignored. No writes to real drives, no release.

- **2026-12-22, [review and improvements](REVIEW-2026-12-22.md), unreleased.** Reviewed 0.5.0 for reliability,
  security, performance and the desktop app, and merged 21 pull requests (#1 to #21), each linked in the review.
  - Repair works with a CD/DVD drive or mounted ISO present, and refresh retries failed writes. Undelivered webhook
    alerts are sent again. History survives a brief lock and an interrupted first write. An unplugged drive is no longer
    reported as full of bad blocks. The Windows installer upgrades while the monitor or tray runs, and the Linux packages
    restart the monitor.
  - Linux opens drives read-only for checks and skips hidden NVMe multipath devices. Neither was run on Linux.
  - Desktop app: the selected tab joins its page, text has enough contrast, long histories are drawn as a line, scan
    results say when a scan was stopped, and frames are drawn up to twice as fast.
  - Captures: `--width W` sets the width, and `--redact` also hides volume serial numbers.
  - `bash ci/check.sh` passed with 337 tests and three hardware checks ignored. `ci/check-vhd.ps1` passed on
    disposable VHDX disks. No writes to real drives, no live service registration, no release.

- **2026-12-20, [version 0.5.0](releases/v0.5.0.md).** Includes the December review fixes and
  follow-up validation below. The release workflow checks Windows and Linux packages before publishing
  the installers, portable archives and SHA-256 checksums. If an upgrade fails, stop distribution and
  preserve the user's history. Use the prior version for read-only inspection only until a fix is ready.

- **2026-12-20, [follow-up validation](REVIEW-2026-12-20.md#follow-up-validation), unreleased.**
  Ran the revised writer on disposable Windows VHDX and Linux QEMU media. Added EFI refusal on Windows.
  Linux detected two NVMe namespaces with the same capacity before the fix. The retest confirmed 32 and
  64 MiB, separate histories and shared-controller write refusal. A virtual USB disk was also detected.
  - Windows monitor setup restricts its data directory and encrypts the webhook. Reinstall preserves a
    protected destination unless explicitly cleared. Added Linux package removal hooks, two-poll missing
    drive alerts, session-only desktop webhook activation, tray retries and Linux sign-out handling.
  - `bash ci/check.sh` passed with 312 tests and three hardware checks ignored. Clippy passed for both targets.
    Separately, 71 tests ran in the Alpine guest including ext4 queued I/O. D-Bus testing used an unprivileged
    account without a graphical desktop. No live service registration, real-drive writes or publishing.

- **2026-12-20, [project review](REVIEW-2026-12-20.md), unreleased.** Reviewed the workspace through
  `f060368`. Hardened raw write confirmation, target selection, range validation and handling of transient
  errors. Refresh skips unreadable sectors. Rechecked transport replies, benchmark file ownership and
  completions, history locking, monitor alerts, report privacy, service settings, GUI shutdown, tray behavior
  and release permissions. Updated the CLI and safety guidance. Earlier VHD and Linux VM results below
  describe the old writer. Repeat them on disposable disks before release.
  - `bash ci/check.sh` passed on Windows with 288 tests passing and three hardware checks ignored.
    Locked all-target Clippy passed on Windows and the Linux target including the GUI. Both lockfile audits
    found zero known vulnerabilities and the Linux dependency tree has three maintenance warnings.
  - Windows tray self-test with synthetic status files showed the hottest problem drive first and no data
    for stale or malformed input. No real-drive writes, package installation, release or publication.

- **2026-12-06, release 0.4.0:** The tray agent and the MIT-only licence, released as v0.4.0. Notes in
  `docs/releases/v0.4.0.md`, including how to move root history from `/root/.local/share` on Linux.

- **2026-12-05, tray agent:** New program `diskvanguard-tray` (`apps/dv-tray`). It runs as the signed-in user and
  never touches drives. The background monitor (`dvg watch`) is still the only process that reads them.
  - **Status snapshot.** After every cycle `dvg watch` rewrites `status.json` in the data directory (write to
    `status.json.tmp`, then rename). It holds a format version, the cycle time, the interval, and per drive the index,
    model, serial, health, condition (good/warning/critical/unknown), temperature, temperature state, problem count
    and that cycle's `notify::changes` events. The type and `write_status`/`read_status` are in
    `dv_report::status`, with serde (new dependency of dv-report).
  - **Linux data directory.** As root, `data_dir()` is now `/var/lib/disk-vanguard` (`dv_report::SYSTEM_DATA_DIR`)
    instead of `$HOME/.local/share/...`. The systemd unit has `ProtectHome=yes`, so the service could not write to
    `/root` before. The unit gains `StateDirectory=disk-vanguard` and `StateDirectoryMode=0755`, and the monitor
    makes its files 0644 when it runs as root. `DVG_DATA` still overrides everything; `XDG_DATA_HOME` applies to
    other users. The desktop app runs as root, so it now also reads and writes `/var/lib/disk-vanguard`; history
    it kept in `/root/.local/share/disk-vanguard` before is not moved.
  - **`dvg service install` on Windows** now also runs the task once (`schtasks /Run`), like `systemctl enable
    --now`, so the monitor starts without a reboot.
  - **The tray.** Re-reads the snapshot every 15 s. The icon is a rounded square, green, amber, red or grey (no data),
    with the hottest drive's temperature drawn in a built-in 3 × 5 pixel font, scaled to the size Windows asks for
    (16, 20, 24 or 32 px; any size works). The tooltip has one line per drive and fits Windows' 127 characters by
    shortening model names, then by "+N more". Grey and "The background monitor is not running" when the file is
    missing or older than 3 × interval + 60 s; the menu then offers "Set up background monitor…", which runs `dvg
    service install` through UAC (`ShellExecuteW` "runas") or `pkexec`. "Open Disk Vanguard" starts the desktop app,
    which asks for elevation itself. "Start at login" writes the HKCU `Run` value "Disk Vanguard Tray" or
    `~/.config/autostart/diskvanguard-tray.desktop`. New events give one notification per snapshot: a balloon
    (shown as a toast) on Windows, `org.freedesktop.Notifications` on Linux. One copy per session: a named mutex
    (`Local\DiskVanguardTray`) or the D-Bus name `org.diskvanguard.Tray`.
  - **Windows code** is in `dv_win::tray`: a hidden top-level window (so it gets "TaskbarCreated" and re-adds the
    icon when Explorer restarts), `Shell_NotifyIconW` with `NOTIFYICON_VERSION_4`, `TrackPopupMenu` with
    `TPM_RETURNCMD`, `CreateIcon` from RGBA, the mutex and the `Run` value. The window procedure only queues events;
    the caller's loop is `Tray::next_event`. Per-monitor DPI awareness is set at start.
  - **Linux code** uses `ksni` 0.3.8 (async-io + blocking features, no tokio) and zbus 5, both pure Rust; the only
    build script in the tree is `embed-resource`, as for `dvg`.
  - **Packaging.** The installer has an unchecked task "Show drive status in the notification area (starts with
    Windows)": it writes the HKLM `Run` value, also sets up the monitor, and starts the tray as the original
    (unelevated) user. Uninstalling closes running trays (`taskkill /IM`), removes the HKLM value and the
    uninstalling user's HKCU value. A user can turn the all-users start off from the menu; that leaves
    `%APPDATA%\DiskVanguard\tray-autostart-off`, and a copy started with `--autostart` then exits. The .deb, .rpm and
    .tar.gz ship `/usr/bin/diskvanguard-tray`; the release workflow builds `-p dv-tray` and checks the file in the
    Windows install test and the .deb, .rpm and .tar.gz tests.
  - **Verified:** unit tests (snapshot round trip and staleness, data-directory rules, the unit text, view, tooltip
    fitting, notification de-duplication, icon rendering at every size, menu); `--self-test` with and without a
    snapshot; the icons as PNGs, checked by eye; on Windows 11 the real tray started with a fake snapshot, stayed up,
    and a second copy exited at once (stopped by PID afterwards). `ci/check.sh` passes, including Linux clippy for
    dv-tray.
  - **Not verified:** the menu, toasts, "TaskbarCreated" and DPI changes by hand; the installer (Inno Setup is not
    installed here, so the script was not compiled); anything on Linux at run time (StatusNotifierItem hosts,
    notifications, `pkexec`, the systemd state directory). MSRV 1.88 was not built (no 1.88 toolchain installed);
    `slice::as_chunks` and let chains need 1.88, which is the declared MSRV.

- **2026-12-05, licence:** The owner chose the MIT License alone. `LICENSE-MIT` became `LICENSE` (the file GitHub
  detects), `LICENSE-APACHE` was removed, and the crates, the installer (`LICENSE.txt`), the Linux packages and the
  README say MIT. Dependencies keep their own licences (THIRD_PARTY.md).

- **2026-12-04, logo and Linux packages:** The owner's logo is in `assets/brand/logo.jpg` and heads the README. The
  shield emblem was cut out of it (background keyed to transparent; the interior is protected by mirroring the
  shield's left outline, because its navy matches the background) and rendered to `assets/icons`: a multi-size
  `diskvanguard.ico` embedded into both executables through `build.rs` + `app.rc` (`embed-resource`, which needs
  `rc.exe` from the Windows SDK), and PNGs from 16 to 512 px. The window and taskbar use the embedded icon on Windows;
  on Linux the window carries the 64 px PNG (X11) and the app id `diskvanguard`, which matches the desktop file
  (Wayland). The installer uses the icon and a small wizard image. `installer/linux/build.sh` builds a .deb, an .rpm
  and a .tar.gz from release binaries; the release workflow builds them on Ubuntu 22.04, installs and removes the
  .deb on Ubuntu and the .rpm in a Fedora container, and publishes them with the Windows files. The workflow can be
  run by hand to build and test without publishing.

- **2026-12-02, elevation at start:** The desktop app always runs with full rights, like other disk utilities and
  GParted. Started without them, it restarts itself through the UAC prompt (Windows, `ShellExecuteW` "runas") or
  polkit's `pkexec` (Linux, with the display variables passed through `env`), and the unprivileged copy exits. If
  the prompt is declined, the app does not start; there is no option to skip it. Only off-screen captures
  (`--screenshot`) skip it. The `dvg` command is unchanged.

- **2026-11-26, Windows installer and releases:** `installer/diskvanguard.iss` (Inno Setup 6) installs the desktop
  app and `dvg` for all users, with optional desktop shortcut, PATH entry and background monitor; uninstalling stops
  and removes the monitor task and the PATH entry and keeps the data folder. `.github/workflows/release.yml` builds it
  for every `v*` tag, installs and uninstalls it silently on the runner as a test, adds a portable zip and SHA-256
  checksums, and publishes the GitHub release (a full release; a tag with a suffix such as `v0.2.0-rc1` is a pre-release; notes from `docs/releases/<tag>.md`). Not
  code-signed yet.

- **2026-11-26, cloud Linux validation:** A cloud session ran [LINUX-VALIDATION.md](LINUX-VALIDATION.md) on a
  Firecracker VM (Ubuntu 24.04, kernel 6.18, six virtio disks), and steps 5 and 6 inside a nested QEMU VM with the
  Alpine 6.18 kernel and image-file disks only.
  - Verified: 216 tests; every other CI gate; `benchfs`; the UEFI app under OVMF; `build.sh`, and the ISO booting
    under BIOS and UEFI; surface scans of NVMe, IDE and virtio disks; with `scsi_debug`, the unreadable block at LBA
    4660–4669 found, repair writing only those 10 LBAs × 5 attempts, refresh with 0 mismatches, and a wrong serial
    and a mounted disk both refused with nothing written. No panics.
  - Fixed from its report:
    - Linux clippy error in `pcie_link`, which a Windows build never compiles. `ci/check.sh` now runs clippy for
      the Linux target, not only a type-check.
    - Virtio (`vd*`) and Xen (`xvd*`) disks were skipped. They are now listed via sysfs with a note: the serial
      comes from `/sys/block/vdX/serial`, the PCI vendor id is not used as a name, and media type is unknown
      (hypervisors report every disk as rotational).
    - "Run as Administrator/root" was shown to processes that already have those rights (`dv_detect::elevated`).
    - `dvg history` estimated "more than 1000 days" for a drive with no health data; it now says unknown.
    - The pre-OS help banner was wider than the 80-column BIOS console.
    - `dvg smart` printed SCSI health as a Rust debug dump; it is a table now.
    - Transport errors in notes were debug dumps (`Device { a: 5, b: 32, c: 0 }`); they are plain text now.
    - After a wrong confirmation on a drive with a serial, the message also offered the no-serial token.
    - The scan average used wall time, including time outside reads, so it could fall below the minimum.
    - Also: disks under 1 GB show in MB instead of "0.0 GB"; the `list` bus column fits "Unknown"; the Linux PCIe
      link of an NVMe drive is read from `/sys/class/nvme/nvmeX/device`.

- **2026-11-26, attribute history and drive details:**
  - **Attribute history.** A second bounded ring per drive (`<model>_<serial>.dva`, 2048 snapshots, about 650 KB)
    keeps every ATA attribute (id, normalized, raw) or every NVMe health field and sensor at each sample. The app and
    `dvg watch` write it next to the summary history. `dv-history` now has one generic ring (`RingFile<C: Codec>`)
    for both kinds. On the S.M.A.R.T. page every attribute and field gets a history chart; ATA can chart the raw or
    the normalized value.
  - **PCIe link.** `dv_win::pcie` reads the negotiated and highest supported link of the PCI Express controller
    behind a disk, through Configuration Manager; Linux reads sysfs. Shown on the Information page (PCIe 3.0 x4 on
    both NVMe drives here).
  - **Drive details.** `dv_core::ssd_db` is our own small table of popular SSD families (form factor, controller,
    NAND cell type, layers and maker, DRAM cache), written from the makers' published specifications. Values are
    short fields, not sentences. Hard Disk Sentinel's own database is not used.
  - Captures: `--field N` preselects a row on the S.M.A.R.T. page.

- **2026-11-26, after the goal was cleared:**
  - **Your own temperature limits** per drive, set on the Temperature page. They are stored with the drive's
    adjustments (`dv_core::adjust::TEMP_WARNING_C` / `TEMP_CRITICAL_C`) and used everywhere through
    `dv_report::evaluate_temp`: the app, `dvg`, reports, alerts and the monitor.
  - **SATA SSD traffic in the history.** `dv_core::rawfmt::lifetime_bytes` turns the host read and write attributes
    into bytes when the vendor name states the unit, so the daily read / written charts now work for SATA SSDs too.

- **2026-11-26, last:** Closing the remaining software gaps against the reference tools:
  - **Owner adjustments** (`dv_core::adjust`): offset a counter the owner already knows about, or leave an
    attribute out of the health score. Stored per drive in `adjustments.txt` in the data folder and applied by the
    app, `dvg` and the monitor alike (`dv_report::assess_adjusted`). Controls under the selected attribute on the
    S.M.A.R.T. page; adjusted rows say so in the table.
  - **Performance page:** the performance score and its parts, lifetime traffic, average writes per power-on day, and
    daily written / read charts from the history.
  - **Alerts page:** webhook and command settings, a test button, and a log of past changes for the worse. The app's
    monitor sends alerts on the same rules as `dvg watch` (`dv_report::notify`, moved from the CLI).
  - **Bug fixed:** on Windows the webhook path to curl lacked a backslash (`System32curl.exe`), so every webhook alert
    failed. A test now posts to a listener on 127.0.0.1 and checks the body.
  - **Memory:** frames are drawn and shown in 64-row bands through GDI on Windows (`dv_win::present`), and the font
    atlas is kept as alpha only. Private memory 10.9 → 6.2 MB, equal to CrystalDiskInfo alone; working set 20.3 MB,
    below CrystalDiskInfo's 24.3 MB. A test checks that banded drawing matches a whole frame pixel for pixel.
  - Then: no egui built-in fonts (a test checks glyph coverage), a 2048-wide font atlas and a reused 32-row band.
    Over five runs: private 6.1–7.0 MB (median 6.6; CrystalDiskInfo 6.2), working set 20.6–21.1 MB (CrystalDiskInfo
    24.3). GUI binary 5.5 MB.

- **2026-11-26, latest:** The remaining pages from the owner's reference screenshots:
  - **Monitoring while open.** The desktop app reads the drives again every 5 minutes (`refresh_minutes` in the
    settings file) and writes a history sample per drive, at most every 4 minutes, to the same files `dvg watch` uses.
    The data folder, record builder and problem counter moved to `dv-report` so the CLI and the app share them.
  - **Temperature page.** Current, today's average and highest, the drive's own lifetime maximum (ATA 194), and the
    highest and lowest ever recorded with their times. A tinted status note, then charts of recent samples and of
    daily average, maximum and minimum.
  - **S.M.A.R.T. page (NVMe).** Temperature sensor rows; selecting a field charts its history when the history keeps it
    (temperature, power-on hours, data read and written, media errors).
  - **Information page.** Collapsible sections: disk summary, volumes, NVMe controller (version, PCI vendor IDs, OUI,
    arbitration burst, transfer size, command and event limits, firmware slots, error-log entries, power states, queue
    entry sizes, maximum power), NVMe features (admin, I/O, format, sanitize, thermal, firmware and self-test support,
    with a link to Diagnostics), and namespace 1 with its LBA formats. `dv_proto::nvme::identify` now parses these
    fields (`ControllerDetails`, `LbaFormat`), and the drive keeps its Identify data (`Drive::nvme`).
  - **Volume page.** Clicking a volume card shows the volume (label, physical disk, file system, serial, sizes) and its
    partition (style, number, start offset, alignment, length, allocation units), with a used / free pie chart.
    Windows reads IOCTL_DISK_GET_PARTITION_INFO_EX and GetDiskFreeSpaceW; Linux reads the mount table, statvfs and
    sysfs. Checked against the reference screenshot: the same serial, offsets, length and allocation-unit counts.
  - Captures: `diskvanguard --volume N` opens a volume page.
- **2026-11-26, later:** Memory and the remaining drive-database formats.
  - The desktop app now draws on the CPU (`apps/dv-gui/src/soft.rs`: a safe triangle rasterizer plus a winit,
    egui-winit and softbuffer window loop). eframe and OpenGL are gone. Private memory fell from 88 MB to 10.9 MB,
    measured side by side with CrystalDiskInfo, CrystalDiskMark and GSmartControl (table in COMPARISON.md). A frame
    takes 11–14 ms at 1280×800.
  - Off-screen captures still work: screenshots are taken from the frame buffer before it is shown.
  - Drive-database byte orders (`raw24/raw24:z54z10`, `hex64:w012345r` and so on) and the older shortcut names
    (`loadunload`, `minutes`, `10xCelsius`, `increasing` and others) are decoded. A test checks that every
    format in the real database decodes.
  - Linux TRIM status (fstrim timer or `discard` mounts) is shown in the SSD note.

- **2026-11-26:** Benchmark checked against CrystalDiskMark's engine:
  - DiskSpd 2.2 was run with CrystalDiskMark's exact arguments on the same SSD.
  - The comparison found that `benchfs` ran QnT1 as n threads and overstated RND4K Q32T1 by about 2.4×.
  - On Windows, the volume benchmark now uses true queue depth: overlapped I/O through a completion port
    (`dv_win::queued`).
  - Results now agree with DiskSpd within about 0–13 % on every profile.
  - Linux now has true queue depth too, through native AIO (`dv_linux::queued`). It was run on kernel 6.18 in QEMU,
    on a vfat volume made inside the VM.
- **2026-11-26:** Bootable Linux pre-OS image (`preos/linux`):
  - `build.sh` remasters the Alpine standard ISO, with a checksum check and an initramfs overlay holding `dvg` and
    our init.
  - Booted in QEMU: drivers loaded, both disks detected, interactive `dvg` commands checked.
- **2026-11-26:** Native drive-database support (`dv-compat::drivedb`). An installed smartmontools `drivedb.h` is
  parsed at detection and gives ATA drives:
  - their model family;
  - per-model attribute names;
  - the power-on unit;
  - firmware warnings.

  The database is not shipped and is dropped after detection. The CLI grows by about 60 KB (regex-lite).
  - The per-model raw formats are decoded too (`dv_core::rawfmt::decode_format`): packed counters, byte and word
    views, hex, time formats and tenths of a degree. These cover every format in the current database except the
    byte-order variants and a few special counters.
- **2026-11-25, latest:** The Windows TRIM setting is shown in the SSD note (`dv_detect::os_trim_enabled`). History
  chart dates are in local time.
- **2026-11-25, later:**
  - The drive model has a TRIM-support field, read from ATA IDENTIFY, NVMe ONCS and smartctl JSON.
  - The Overview page states TRIM support for SSDs, and has a per-disk comment line.
  - The status bar shows the local date and time of the last scan. `dv_detect::utc_offset_seconds` gives the
    offset on Windows and Linux.
- **2026-11-25:** The Overview page is SSD-aware. The note box is tinted by status, names the SSD values health is
  based on, and SSDs show lifetime writes instead of the start/stop count. Screenshots were recaptured. This file
  and the agent notes were added.
- **2026-11:**
  - The Linux backend was validated on kernel 6.18 in QEMU.
  - A SAT fix: CK_COND is now set only for non-data commands, because libata rejected data-in commands that had it.
  - Repair was verified against a scsi_debug MEDIUM ERROR, and repair now refuses a disk with a mounted partition.
  - The Linux partitions list was added.
- **2026-11:** UEFI pre-OS preview (NVMe and ATA pass-through, read-only), verified under OVMF.
- **2026-11:** The desktop app was rebuilt in the classic layout with light and dark themes.
- **Earlier:**
  - The core engine, safety model, CLI and history.
  - Alerts and the service.
  - USB bridges, CSMI and RAID.
  - The NAS over SSH.
  - The volume benchmark presets.
  - Surface repair, verified on a Windows VHD.
