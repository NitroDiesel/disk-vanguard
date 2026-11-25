# Safety model

Disk Vanguard runs with Administrator or root rights and sends raw commands to storage devices. One wrong opcode can
erase a disk. The safety model makes that mistake impossible to make by accident, and impossible to compile in without
it being visible.

## 1. Every command is classified

`dv-safety` sorts every ATA, SCSI and NVMe command into one of three classes:

| Class | Examples | Needs |
|---|---|---|
| **ReadOnly** | IDENTIFY, SMART READ DATA / THRESHOLDS / LOG, READ LOG EXT, READ SECTORS / VERIFY, INQUIRY, LOG SENSE, NVMe Identify / Get Log Page | nothing |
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
- A capability is bound to one `DeviceId`, a hash of model and serial. It cannot be used on a different drive.
- In the GUI, the confirmation is the dialog where you type the serial number. In the CLI it is
  `--confirm <SERIAL>`. The GUI checks the serial a second time against the freshly opened device, just before the
  command is sent.

## 3. Transports cannot be bypassed

The transport traits (`AtaTransport`, `ScsiTransport`, `NvmeTransport`) separate `raw_*` methods (implemented by the
platform crates) from `send_*` methods (called by everything else). `send_*` authorizes the command first, and calls
`raw_*` only if authorization succeeds. Adapters that build vendor CDBs (SAT, USB-to-NVMe bridges) authorize the
*inner* command before they encode anything. Tests use a recording fixture transport to prove that denied commands
never reach the device.

## 4. What the shipped tools actually send

| Feature | Commands | Class |
|---|---|---|
| Detection, S.M.A.R.T., temperature, history | identify, SMART read, log pages, inquiry | ReadOnly |
| Surface scan | unbuffered reads of the block device | ReadOnly (OS read, no pass-through) |
| Benchmark | unbuffered reads | ReadOnly |
| Self-test start / abort | SMART EXECUTE OFFLINE IMMEDIATE, NVMe Device Self-test, SEND DIAGNOSTIC | StateChanging, needs confirmation |
| Self-test status | SMART READ DATA / self-test log, NVMe log 06h | ReadOnly |
| Volume benchmark | unbuffered reads and writes of its own temporary file, through the file system | file I/O, no device command |
| Surface repair / refresh / overwrite (`dvg repair`) | raw sector writes to the block device | **Destructive**: needs the typed serial, and `--erase` for overwrite |

No pass-through feature sends a Destructive command. The only raw writes are in the surface repair engine
(`dv_tests::repair`). It is fenced as follows:

- **One capability.** It authorizes a Destructive capability for the exact device before its first write. A
  capability for another drive, or of a lower class, writes nothing; tests prove this.
- **The platform layer refuses risky targets:**
  - On Windows it refuses the disk holding `%SystemDrive%`.
  - On Windows it locks and dismounts every volume on the target disk first. A volume that cannot be locked aborts
    the open; there is never a "continue unlocked".
  - On Linux the block node is opened with `O_EXCL`, which the kernel refuses for a disk with any mounted partition.
- **No kernel driver** is installed.
- **Repair writes only sectors that are already unreadable.** Tests check that every readable sector stays
  byte-identical.
- **Repair stops on a dying disk:** once it fails at least `max_unrepairable` sectors and fails more than it fixes.
- **Refresh and overwrite verify every block.** Mismatching sectors are listed.
- **Cancelling** finishes the block in flight, so no block is left half-written by the tool.
- **Drives without a serial number**, such as virtual disks and some USB sticks, confirm with `DRIVE<number>-<MiB>MB`. That names this drive number and size together.

Verified on Windows against an attached 256 MiB virtual disk:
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
- Webhook URLs must be `http(s)://` and contain no whitespace. The alert body goes through stdin, not the command line.

## 6. Memory safety

- `unsafe` is confined to `dv-win` and `dv-linux` (FFI: `DeviceIoControl`, `ioctl`, aligned allocations). Each block has
  a `SAFETY:` comment, and CI fails if `unsafe` appears in any other crate. All other crates use
  `unsafe_code = "forbid"`.
- Every parser (`dv-proto`) is `no_std`, length-checks its input, and is tested with short and garbage buffers.

Verified on Linux in a VM (Alpine 3.24, kernel 6.18, emulated AHCI and scsi_debug disks):
- **Mounted disk:** repair was refused with "in use (mounted …)" and nothing was written.
- **Refresh:** all 262,144 sectors of an unmounted disk were rewritten and verified, with 0 mismatches.
- **Repair against a real kernel MEDIUM ERROR:** it wrote only to the 10 failing sectors (LBAs 4660–4669, 5 passes
  each) and reported them unrepairable, because scsi_debug keeps failing them by design. No readable sector was
  touched.
