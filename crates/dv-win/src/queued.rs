//! Queued file I/O for the volume benchmark. One thread keeps `depth` unbuffered requests in flight through an I/O
//! completion port, the way CrystalDiskMark's engine (Microsoft DiskSpd) measures "Q32T1". Running Q threads with
//! one request each would measure a different thing: it removes the per-thread submission cost that a real T1
//! workload has.
//!
//! Lifetime rule: every OVERLAPPED and buffer stays allocated until the kernel has returned its completion. `run`
//! drains all outstanding requests before it returns. If the port ever stops answering, the request memory is leaked
//! on purpose, never freed while the kernel may still write to it.

use std::io;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_NO_BUFFERING, FILE_FLAG_OVERLAPPED, FILE_FLAG_WRITE_THROUGH, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_SHARE_DELETE, OPEN_EXISTING, ReOpenFile,
};
use windows_sys::Win32::System::IO::{CancelIoEx, CreateIoCompletionPort, GetQueuedCompletionStatus, OVERLAPPED};

use crate::raw::AlignedBuf;

/// One in-flight request. `ov` must stay the first field: the completion port hands back a pointer to it, and that
/// pointer is cast back to the whole request.
#[repr(C)]
struct Req {
    ov: OVERLAPPED,
    started: Instant,
}

/// An existing file opened for queued, unbuffered, write-through I/O.
pub struct QueuedFile {
    file: HANDLE,
    port: HANDLE,
}

impl QueuedFile {
    /// Opens `path`, which must already exist. `write` adds write access.
    pub fn open(path: &Path, write: bool) -> io::Result<Self> {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let access = if write { GENERIC_READ | GENERIC_WRITE } else { GENERIC_READ };
        // SAFETY: NUL-terminated path; OPEN_EXISTING, so no file is created or truncated here.
        let file = unsafe {
            CreateFileW(
                wide.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED | FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH,
                ptr::null_mut(),
            )
        };
        Self::attach(file)
    }

    /// A distinct overlapped handle to the file created by the coordinator, even if its path changes.
    pub fn from_file(original: &std::fs::File, write: bool) -> io::Result<Self> {
        use std::os::windows::io::AsRawHandle;
        let access = if write { GENERIC_READ | GENERIC_WRITE } else { GENERIC_READ };
        // SAFETY: original is live for the call. On success ReOpenFile returns a new owned handle.
        let file = unsafe {
            ReOpenFile(original.as_raw_handle(), access, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                FILE_FLAG_OVERLAPPED | FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH)
        };
        Self::attach(file)
    }

    fn attach(file: HANDLE) -> io::Result<Self> {
        if file == INVALID_HANDLE_VALUE || file.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `file` is a valid overlapped handle we own; a null existing port creates a new one.
        let port = unsafe { CreateIoCompletionPort(file, ptr::null_mut(), 0, 1) };
        if port.is_null() {
            let e = io::Error::last_os_error();
            // SAFETY: `file` is open and owned here, and closed exactly once.
            unsafe { CloseHandle(file) };
            return Err(e);
        }
        Ok(Self { file, port })
    }

    /// Keeps `depth` requests of `block` bytes in flight until `stop` is set. `next` gives the byte offset of each new
    /// request and whether it is a write; `fill` sets the initial contents of each request's buffer. Returns the
    /// number of completed requests and the sum of their latencies. Offsets and `block` must be multiples of the
    /// sector size, and inside the file.
    pub fn run(
        self,
        depth: usize,
        block: usize,
        mut fill: impl FnMut(usize, &mut [u8]),
        mut next: impl FnMut() -> (u64, bool),
        stop: &AtomicBool,
    ) -> io::Result<(u64, Duration)> {
        let depth = depth.clamp(1, 1024);
        let len = u32::try_from(block).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "block too large"))?;
        let mut bufs = Vec::with_capacity(depth);
        for i in 0..depth {
            let mut b = AlignedBuf::new(block)?;
            fill(i, &mut b.as_mut_slice()[..block]);
            bufs.push(b);
        }
        // SAFETY: OVERLAPPED is plain data and all-zero is its documented initial state.
        let mut reqs: Box<[Req]> = (0..depth).map(|_| Req { ov: unsafe { std::mem::zeroed() }, started: Instant::now() }).collect();
        let base = reqs.as_mut_ptr();

        let mut outstanding = 0usize;
        let mut error: Option<io::Error> = None;
        let (mut ops, mut busy) = (0u64, Duration::ZERO);

        // Starts request `i` at the next offset. Returns false when submission failed (the error is recorded).
        let mut submit = |i: usize, outstanding: &mut usize, error: &mut Option<io::Error>| -> bool {
            let Ok((off, write)) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut next)) else {
                error.get_or_insert_with(|| io::Error::other("benchmark offset callback failed"));
                return false;
            };
            // SAFETY: `i < depth`, so `base.add(i)` is inside `reqs`, which outlives every request (see `run`'s drain
            // loop). The request is not in flight (it was just created or just completed), so we may reset it.
            let r = unsafe { &mut *base.add(i) };
            // SAFETY: as above; zero is the documented reset state of an OVERLAPPED.
            r.ov = unsafe { std::mem::zeroed() };
            r.ov.Anonymous.Anonymous.Offset = off as u32;
            r.ov.Anonymous.Anonymous.OffsetHigh = (off >> 32) as u32;
            r.started = Instant::now();
            let buf = bufs[i].as_mut_slice().as_mut_ptr();
            // SAFETY: the handle is open for overlapped I/O; `buf` is a page-aligned buffer of at least `len` bytes that
            // is not touched by Rust code while the request is in flight; `r.ov` stays at a fixed address until its
            // completion has been dequeued.
            let ok = unsafe {
                if write {
                    WriteFile(self.file, buf.cast_const(), len, ptr::null_mut(), &mut r.ov)
                } else {
                    ReadFile(self.file, buf, len, ptr::null_mut(), &mut r.ov)
                }
            };
            // SAFETY: reads the calling thread's last-error value; no preconditions.
            if ok == 0 && unsafe { GetLastError() } != ERROR_IO_PENDING {
                error.get_or_insert_with(io::Error::last_os_error);
                return false;
            }
            // Success or pending: either way a completion packet will be queued (skip-on-success is not enabled).
            *outstanding += 1;
            true
        };

        for i in 0..depth {
            if !submit(i, &mut outstanding, &mut error) {
                break;
            }
        }

        let mut stalls = 0;
        while outstanding > 0 {
            let mut bytes = 0u32;
            let mut key = 0usize;
            let mut done: *mut OVERLAPPED = ptr::null_mut();
            // SAFETY: valid port handle and out-pointers to locals; a 5 s timeout so a lost completion cannot hang us.
            let ok = unsafe { GetQueuedCompletionStatus(self.port, &mut bytes, &mut key, &mut done, 5000) };
            if done.is_null() {
                // No request completed: a timeout or a port failure. Cancel the rest and keep waiting for them.
                // SAFETY: reads the calling thread's last-error value; no preconditions.
                let timeout = unsafe { GetLastError() } == WAIT_TIMEOUT;
                error.get_or_insert_with(|| if timeout { io::ErrorKind::TimedOut.into() } else { io::Error::last_os_error() });
                // SAFETY: a null OVERLAPPED cancels every request this process has on the handle.
                unsafe { CancelIoEx(self.file, ptr::null()) };
                stalls += 1;
                if stalls >= 6 {
                    // The kernel may still own the requests: leak their memory rather than free it under it.
                    std::mem::forget(reqs);
                    std::mem::forget(bufs);
                    return Err(error.unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "queued I/O did not complete")));
                }
                continue;
            }
            outstanding -= 1;
            stalls = 0;
            // SAFETY: every OVERLAPPED we submit is the first field of a `Req` inside `reqs` (repr(C)), so the pointer
            // the port returns is that request's address.
            let idx = unsafe { (done as *mut Req).offset_from(base) } as usize;
            if ok == 0 {
                error.get_or_insert_with(io::Error::last_os_error);
                continue;
            }
            if bytes != len {
                error.get_or_insert_with(|| io::Error::other("short queued I/O completion"));
                continue;
            }
            // SAFETY: `idx` identifies a request in `reqs` whose completion was just dequeued.
            let started = unsafe { (*base.add(idx)).started };
            ops += 1;
            busy += started.elapsed();
            if error.is_none() && !stop.load(Ordering::Relaxed) {
                submit(idx, &mut outstanding, &mut error);
            }
        }
        drop(reqs);
        drop(bufs);
        match error {
            Some(e) => Err(e),
            _ => Ok((ops, busy)),
        }
    }
}

impl Drop for QueuedFile {
    fn drop(&mut self) {
        // SAFETY: both handles are owned by `self` and closed exactly once. `run` never returns with requests in flight.
        unsafe {
            CloseHandle(self.port);
            CloseHandle(self.file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_reads_and_writes_complete_and_drain() {
        let dir = std::env::temp_dir().join(format!("dv-queued-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("q.bin");
        std::fs::write(&path, vec![0u8; 4 << 20]).unwrap();
        let f = QueuedFile::open(&path, true).unwrap();
        let stop = AtomicBool::new(false);
        let mut n = 0u64;
        let mut seq = 0u64;
        // Writes a distinct byte per slot, sequentially, then stops after enough completions.
        let (ops, _) = f
            .run(
                8,
                4096,
                |i, b| b.fill(i as u8 + 1),
                || {
                    n += 1;
                    if n > 200 {
                        stop.store(true, Ordering::Relaxed);
                    }
                    let off = seq;
                    seq = (seq + 4096) % (4 << 20);
                    (off, true)
                },
                &stop,
            )
            .unwrap();
        assert!(ops >= 200, "{ops}");
        let data = std::fs::read(&path).unwrap();
        assert!(data[..4096].iter().all(|&b| b != 0), "first block was written");
        let f = QueuedFile::open(&path, false).unwrap();
        let stop = AtomicBool::new(false);
        let mut k = 0u64;
        let (ops, _) = f
            .run(
                32,
                4096,
                |_, _| {},
                || {
                    k += 1;
                    if k > 500 {
                        stop.store(true, Ordering::Relaxed);
                    }
                    ((k * 7919 % 1024) * 4096, false)
                },
                &stop,
            )
            .unwrap();
        assert!(ops >= 500);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_open_is_an_error() {
        assert!(QueuedFile::open(Path::new(r"C:\definitely\not\here\x.bin"), false).is_err());
    }
}
