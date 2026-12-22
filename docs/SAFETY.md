# Safety model

Disk Vanguard runs with Administrator or root rights and sends raw commands to storage devices. One wrong opcode can
erase a disk. These controls reduce that risk. Back up valuable data before any write. If recovery matters, image
the disk before attempting repair. This document describes version 0.5.0.

## 1. Every command is classified

`dv-safety` sorts every ATA, SCSI and NVMe command into one of three classes:

| Class | Examples | Needs |
|---|---|---|
| **ReadOnly** | IDENTIFY, CHECK POWER MODE, SMART READ DATA / THRESHOLDS / LOG, READ LOG EXT, READ SECTORS / VERIFY, INQUIRY, LOG SENSE, NVMe Identify / Get Log Page | nothing |
| **StateChanging** | SMART EXECUTE OFFLINE IMMEDIATE (self-tests), SMART enable/disable, STANDBY / IDLE / SLEEP, SET FEATURES, NVMe Device Self-test, SCSI SEND DIAGNOSTIC | a capability of class StateChanging or higher |
| **Destructive** | any WRITE, WRITE LOG, TRIM / DATA SET MANAGEMENT, SECURITY ERASE, SANITIZE, DOWNLOAD MICROCODE, SET MAX ADDRESS, NVMe Format / Sanitize / Firmware | a capability of class Destructive |

**Default deny:** a command that the classifier does not recognise gets no class, and is refused.

SAT pass-through (ATA PASS-THROUGH 12/16 inside a SCSI CDB) is classified by the ATA command it wraps, never by the
SCSI wrapper. A write hidden inside a SAT CDB is still a write.

## 2. Capabilities can only come from a confirmation

```rust
let conf = Confirmation::check(drive.id, &drive.identity.serial, typed)?;   // typed == serial, or None
let cap  = Capability::confirmed(conf, Class::StateChanging);
control.start(SelfTest::Short, &cap)?;
```

- `Confirmation` and `Capability` have private fields. The only constructors are the ones above, so code that skipped
  the confirmation cannot hold a capability.
- A capability is bound to one `DeviceId`, derived from model and serial and, for additional native Linux
  NVMe namespaces, their namespace ID. Missing or duplicated serials can make
  different drives look identical. Never swap devices between selection and completion.
- In the GUI, the confirmation is the dialog where you type the serial number. In the CLI it is
  `--confirm <SERIAL>`. The GUI checks the serial a second time against the freshly opened device, just before the
  command is sent.

## 3. Transport authorization

The transport traits (`AtaTransport`, `ScsiTransport`, `NvmeTransport`) separate `raw_*` methods (implemented by the
platform crates) from `send_*` methods (called by everything else). `send_*` authorizes the command first, and calls
`raw_*` only if authorization succeeds. Adapters that build vendor CDBs (SAT, USB-to-NVMe bridges) authorize the
*inner* command before they encode anything. Tests use a recording fixture transport to prove that denied commands
never reach the device.

## 4. What the shipped tools actually send

| Feature | Commands | Class |
|---|---|---|
| Detection, S.M.A.R.T., temperature, history | identify, SMART read, log pages, inquiry | ReadOnly |
| Is a hard disk asleep? (background monitor) | CHECK POWER MODE, which asks and changes nothing | ReadOnly |
| Surface scan | unbuffered reads of the block device | ReadOnly (OS read, no pass-through) |
| Benchmark | unbuffered reads | ReadOnly |
| Self-test start / abort | SMART EXECUTE OFFLINE IMMEDIATE, NVMe Device Self-test, SEND DIAGNOSTIC | StateChanging, needs confirmation |
| Self-test status | SMART READ DATA / self-test log, NVMe log 06h | ReadOnly |
| Volume benchmark | unbuffered reads and writes of its own temporary file, through the file system | file I/O, no device command |
| Surface repair / refresh / overwrite (`dvg repair`) | raw sector writes to the block device | **Destructive**: needs the typed serial, and `--erase` for overwrite |

No pass-through feature sends a Destructive command. The only raw writes are in the surface repair engine
(`dv_tests::repair`). It is fenced as follows:

- **Authorization and bounds.** The application checks the destructive capability before opening the writer.
  The engine checks it again and refuses empty, misaligned or out-of-bounds ranges. The writer rechecks identity,
  capacity and sector geometry. An invalid CLI range never defaults to the whole disk.
- **Windows.** The writer resolves the running Windows directory through the OS and refuses disks backing its
  volume. A failed volume lookup or incomplete list of extents aborts the operation, even for an unrelated volume.
  Two kinds of volume have no extents and are identified by their device type instead: CD/DVD volumes, including
  mounted ISO images, are on no disk, and an empty card reader counts as the one disk it names.
  It checks the descriptor and size on the open handle and obtains all target locks before dismounting volumes.
  The target handle's partition layout is also checked for EFI system partitions, including those on
  another disk. Unknown or incomplete layouts are refused.
- **Linux.** The writer requires exclusive block access with `O_EXCL`, a stable sysfs `diskseq` across the open
  and matching device numbers. It refuses ambiguous namespaces sharing one controller.
- **No kernel driver** is installed.
- **Repair can destroy recoverable data.** A read error alone does not prove data loss. Before writing a pattern,
  the engine waits, retries, requires a readable adjacent sector inside the range, then retries the target again.
  Ambiguous errors such as Linux `EIO` and Windows timeouts stop the operation. A single-sector range has no
  adjacent sector to check, so a persistently unreadable sector there is reported as unrepairable.
- **Repair stops on a dying disk:** once it fails at least `max_unrepairable` sectors and fails more than it fixes.
- **Refresh** writes back verified reads and skips sectors that remain unreadable after media errors.
  **Overwrite** destroys everything in the selected range. Both modes read back writes for verification.
  When a refresh write fails or reads back wrong, the engine still holds the data and writes it again, up to two more
  times. Controller and link errors are retried in the same way. A disk that fails too often is given up only between
  blocks, when every sector that still accepts data has its own again. If the run stops while writing, the message names the sectors that may not hold valid data.
- **Cancelling** waits for in-flight work. Power loss, device removal and failed writes can still leave partial data.
- **Drives without a serial number**, such as virtual disks and some USB sticks, confirm with `DRIVE<number>-<MiB>MB`. That names this drive number and size together.

### December 20 verification

The [Windows VHDX check](../ci/check-vhd.ps1) creates a new disposable image and takes no disk argument.
The revised writer refused an incorrect confirmation, an oversized range, a locked file and a separate
EFI partition. A full refresh preserved an NTFS test file. The Linux VM preserved a disk hash across
refresh, rejected a mounted disk and invalid disk sequence, and stopped on injected `EIO` with zero writes.
See the [validation record](REVIEW-2026-12-20.md#follow-up-validation).

### Historical Windows verification

The following checks used an attached 256 MiB virtual disk before the December 20 writer changes.
- Overwrite and refresh wrote and verified all 524,288 sectors.
- Repair on a healthy disk wrote nothing.
- A wrong confirmation was refused.
- Refresh under a mounted NTFS volume (locked and dismounted by the tool) left a 4 MiB file hash-identical, and the volume scanned clean.
- The real system disk was refused even with the correct serial.

## 5. External programs

The optional helpers (the extended compatibility backend, StorCLI/PERCCLI, SSACLI and curl) run as separate
processes:

- Arguments come from a fixed allow-list. The compatibility backend may only pass `--json=c -i -H -A -n standby
  [-d type]`. RAID tools may only run `show` verbs.
- No shell is involved, and every helper runs under a timeout.
- Webhook URLs must be `http(s)://` and contain no whitespace. Curl receives the URL and payload through stdin
  with its default configuration and globbing disabled. See [alert privacy](CLI.md#alerts) for remaining exposure.
- The background monitor runs as SYSTEM or root, from wherever `dvg` was when `dvg service install` ran. Before it
  registers the service, `dvg` checks who can change the program, its folder and the folders above. If users who are
  not administrators can, it prints a warning that names those paths, and then installs the service anyway. Anyone
  who can replace the program can take over the computer, so install from Program Files or a package, not from a
  portable copy in a user folder. Monitors that are already installed are not checked.
- A user-specified alert command runs with the caller's privileges. The desktop app requires permission each session.

## 6. Memory safety

- `unsafe` is confined to `dv-win`, `dv-linux` and the separate UEFI app. Each block has
  a `SAFETY:` comment, and CI fails if `unsafe` appears in any other crate. All other crates use
  `unsafe_code = "forbid"`.
- Every parser (`dv-proto`) is `no_std`, length-checks its input, and is tested with short and garbage buffers.

### Historical Linux verification

The following VM checks predate the December 20 writer changes (Alpine 3.24, kernel 6.18, emulated AHCI and
scsi_debug disks). If the kernel returns only `EIO`, the revised engine now stops without attempting a pattern write.
- **Mounted disk:** repair was refused with "in use (mounted …)" and nothing was written.
- **Refresh:** all 262,144 sectors of an unmounted disk were rewritten and verified, with 0 mismatches.
- **Repair against a real kernel MEDIUM ERROR:** it wrote only to the 10 failing sectors (LBAs 4660–4669, 5 passes
  each) and reported them unrepairable, because scsi_debug keeps failing them by design. No readable sector was
  touched.
