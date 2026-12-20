//! Queued file I/O for the volume benchmark on Linux. One thread keeps `depth` O_DIRECT requests in flight with the
//! kernel's native AIO interface (`io_setup` / `io_submit` / `io_getevents`). That gives a real "Q32T1", the same
//! model as the Windows completion-port engine and CrystalDiskMark's DiskSpd.
//!
//! Lifetime rule: an iocb and its buffer stay allocated until its completion has been reaped. `run` reaps every
//! outstanding request before it returns. If the kernel stops reporting completions, the memory is leaked on purpose,
//! never freed while the kernel may still use it.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::raw::AlignedBuf;

const IOCB_CMD_PREAD: u16 = 0;
const IOCB_CMD_PWRITE: u16 = 1;

/// `struct iocb` from `<linux/aio_abi.h>`, little-endian layout (x86-64, AArch64), 64 bytes.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Iocb {
    data: u64,
    key: u32,
    rw_flags: u32,
    opcode: u16,
    reqprio: i16,
    fildes: u32,
    buf: u64,
    nbytes: u64,
    offset: i64,
    reserved2: u64,
    flags: u32,
    resfd: u32,
}

/// `struct io_event`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct IoEvent {
    data: u64,
    obj: u64,
    res: i64,
    res2: i64,
}

/// An existing file opened with O_DIRECT, plus an AIO context.
pub struct QueuedFile {
    file: File,
    ctx: libc::c_ulong,
}

impl QueuedFile {
    /// Opens `path`, which must already exist. `write` adds write access. `depth` is the most requests `run` may keep
    /// in flight.
    pub fn open(path: &Path, write: bool, depth: usize) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(write).custom_flags(libc::O_DIRECT).open(path)?;
        Self::from_file(file, depth)
    }

    /// Take ownership of the coordinator's duplicated O_DIRECT file.
    pub fn from_file(file: File, depth: usize) -> io::Result<Self> {
        let mut ctx: libc::c_ulong = 0;
        // SAFETY: io_setup writes one context id into `ctx`, a local we own; it must be 0 on entry, which it is.
        let r = unsafe { libc::syscall(libc::SYS_io_setup, depth.clamp(1, 1024) as libc::c_long, &mut ctx as *mut libc::c_ulong) };
        if r < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { file, ctx })
    }

    /// Keeps `depth` requests of `block` bytes in flight until `stop` is set. `next` gives the byte offset of each new
    /// request and whether it is a write; `fill` sets the initial contents of each request's buffer. Returns the number
    /// of completed requests and the sum of their latencies.
    pub fn run(
        self,
        depth: usize,
        block: usize,
        mut fill: impl FnMut(usize, &mut [u8]),
        mut next: impl FnMut() -> (u64, bool),
        stop: &AtomicBool,
    ) -> io::Result<(u64, Duration)> {
        let depth = depth.clamp(1, 1024);
        let mut bufs = Vec::with_capacity(depth);
        for i in 0..depth {
            let mut b = AlignedBuf::new(block)?;
            fill(i, &mut b.as_mut_slice()[..block]);
            bufs.push(b);
        }
        let mut iocbs: Box<[Iocb]> = vec![Iocb::default(); depth].into_boxed_slice();
        let mut started = vec![Instant::now(); depth];
        let base = iocbs.as_mut_ptr();
        let fd = self.file.as_raw_fd() as u32;

        let mut outstanding = 0usize;
        let mut error: Option<io::Error> = None;
        let (mut ops, mut busy) = (0u64, Duration::ZERO);

        let mut submit = |i: usize, outstanding: &mut usize, error: &mut Option<io::Error>, started: &mut [Instant]| {
            let Ok((off, write)) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut next)) else {
                error.get_or_insert_with(|| io::Error::other("benchmark offset callback failed"));
                return;
            };
            let buf = bufs[i].as_mut_slice().as_mut_ptr();
            // SAFETY: `i < depth`, so the pointer is inside `iocbs`. This iocb is not in flight (new or just reaped).
            let cb = unsafe { &mut *base.add(i) };
            *cb = Iocb {
                data: i as u64,
                opcode: if write { IOCB_CMD_PWRITE } else { IOCB_CMD_PREAD },
                fildes: fd,
                buf: buf as u64,
                nbytes: block as u64,
                offset: off as i64,
                ..Iocb::default()
            };
            started[i] = Instant::now();
            let mut list = [cb as *mut Iocb];
            // SAFETY: one valid iocb pointer; the iocb and its aligned buffer stay at fixed addresses, untouched by Rust,
            // until io_getevents returns its completion.
            let r = unsafe { libc::syscall(libc::SYS_io_submit, self.ctx, 1 as libc::c_long, list.as_mut_ptr()) };
            if r == 1 {
                *outstanding += 1;
            } else {
                error.get_or_insert_with(|| if r < 0 { io::Error::last_os_error() } else { io::Error::other("io_submit accepted nothing") });
            }
        };

        for i in 0..depth {
            submit(i, &mut outstanding, &mut error, &mut started);
            if error.is_some() {
                break;
            }
        }

        let mut events = vec![IoEvent::default(); depth];
        let mut stalls = 0;
        while outstanding > 0 {
            let mut ts = libc::timespec { tv_sec: 5, tv_nsec: 0 };
            // SAFETY: `events` has room for `depth` entries; `ts` is a valid timeout.
            let n = unsafe {
                libc::syscall(libc::SYS_io_getevents, self.ctx, 1 as libc::c_long, depth as libc::c_long, events.as_mut_ptr(), &mut ts as *mut libc::timespec)
            };
            if n < 0 {
                let e = io::Error::last_os_error();
                if e.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                error.get_or_insert(e);
            }
            if n <= 0 {
                stalls += 1;
                if stalls >= 6 {
                    // The kernel may still own the requests: leak their memory rather than free it under it.
                    std::mem::forget(iocbs);
                    std::mem::forget(bufs);
                    return Err(error.unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "queued I/O did not complete")));
                }
                continue;
            }
            stalls = 0;
            for ev in &events[..n as usize] {
                outstanding -= 1;
                let i = ev.data as usize;
                if ev.res < 0 {
                    error.get_or_insert_with(|| io::Error::from_raw_os_error(-ev.res as i32));
                    continue;
                }
                if ev.res as u64 != block as u64 {
                    error.get_or_insert_with(|| io::Error::other("short queued I/O completion"));
                    continue;
                }
                ops += 1;
                busy += started[i].elapsed();
                if error.is_none() && !stop.load(Ordering::Relaxed) {
                    submit(i, &mut outstanding, &mut error, &mut started);
                }
            }
        }
        drop(iocbs);
        drop(bufs);
        match error {
            Some(e) => Err(e),
            _ => Ok((ops, busy)),
        }
    }
}

impl Drop for QueuedFile {
    fn drop(&mut self) {
        // SAFETY: `ctx` came from io_setup and is destroyed once; `run` never returns with requests in flight.
        unsafe { libc::syscall(libc::SYS_io_destroy, self.ctx) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iocb_layout_matches_the_kernel_abi() {
        assert_eq!(std::mem::size_of::<Iocb>(), 64);
        assert_eq!(std::mem::size_of::<IoEvent>(), 32);
        assert_eq!(std::mem::offset_of!(Iocb, opcode), 16);
        assert_eq!(std::mem::offset_of!(Iocb, fildes), 20);
        assert_eq!(std::mem::offset_of!(Iocb, buf), 24);
        assert_eq!(std::mem::offset_of!(Iocb, offset), 40);
        assert_eq!(std::mem::offset_of!(Iocb, flags), 56);
    }

    /// Needs a file system with O_DIRECT (not tmpfs): set `DVG_AIO_TEST_DIR`, otherwise the test only checks layout.
    #[test]
    fn queued_reads_and_writes_complete_and_drain() {
        let Some(dir) = std::env::var_os("DVG_AIO_TEST_DIR") else { return };
        let path = Path::new(&dir).join(format!("dv-aio-{}.bin", std::process::id()));
        std::fs::write(&path, vec![0u8; 4 << 20]).unwrap();
        let f = QueuedFile::open(&path, true, 32).unwrap();
        let stop = AtomicBool::new(false);
        let mut k = 0u64;
        let (ops, _) = f
            .run(
                32,
                4096,
                |i, b| b.fill(i as u8 + 1),
                || {
                    k += 1;
                    if k > 500 {
                        stop.store(true, Ordering::Relaxed);
                    }
                    ((k * 7919 % 1024) * 4096, k.is_multiple_of(2))
                },
                &stop,
            )
            .unwrap();
        assert!(ops >= 500);
        let _ = std::fs::remove_file(&path);
    }
}
