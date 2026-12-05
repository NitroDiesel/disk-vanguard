# Third-party notices

## Embedded in the binaries

| Component | Use | Licence |
|---|---|---|
| [Geist and Geist Mono](https://github.com/vercel/geist-font) | GUI typefaces | SIL Open Font License 1.1 (`apps/dv-gui/assets/fonts/LICENSE-Geist-OFL.txt`) |
| [Phosphor Icons](https://github.com/phosphor-icons/core), Light weight | GUI icon font | MIT (`apps/dv-gui/assets/fonts/LICENSE-Phosphor-MIT.txt`) |
| Rust crates listed in `Cargo.lock` | Libraries | Each crate's own licence (MIT, Apache-2.0 or compatible; `ksni`, the Linux tray icon, is Unlicense). `cargo about` or `cargo license` produces the full list. |

## Reference implementations

Some device command layouts were written by following [CrystalDiskInfo](https://github.com/hiyohiyo/CrystalDiskInfo)
(`AtaSmart.cpp`, MIT, © hiyohiyo). This covers the Windows ATA and SCSI pass-through structures, the NVMe
protocol-specific query, the USB-to-NVMe bridge encodings (JMicron, ASMedia, Realtek), the legacy USB-to-ATA bridge
encodings (JMicron, Cypress, Sunplus, I-O DATA, Logitec, Prolific) and the SSD vendor-family rules. The vendor attribute
names in `crates/dv-core/src/vendor_names.rs` are generated from its `Language/English.lang`. The source files that do
this name the reference in their module comments.

```
The MIT License (MIT)
Copyright (c) 2008-2023 hiyohiyo

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the Software without restriction, including without limitation the
rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit
persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the
Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```

## Optional external programs (never bundled)

Disk Vanguard starts these only when the user has installed them, as separate processes, with a fixed list of
read-only arguments:

- **smartmontools** (GPL-2.0). This is the "extended compatibility backend", used only for devices that the native
  engine cannot read. When smartmontools is installed, Disk Vanguard also reads its drive database file
  (`drivedb.h`) as data at run time. The database is never copied into this repository or the binaries.
- **Broadcom StorCLI / Dell PERCCLI** and **HPE SSACLI**. These are vendor RAID tools, under the vendor's licence.
- **curl**, which ships with Windows 10 1803+ and with Linux distributions. It is used to post webhook alerts.

Running a separate program does not combine its code with Disk Vanguard. None of these programs is distributed with
Disk Vanguard.
