//! File-system benchmark with read and write tests, several queue depths and threads (the CrystalDiskMark method):
//! - It creates one test file in a folder you choose, fills it with incompressible data, measures each profile, and
//!   deletes the file again. It never touches anything else, so it is safe on a system drive.
//! - The folder can be on a local volume, a USB disk or a NAS share (SMB/NFS), which makes it a NAS throughput test.
//! - I/O is unbuffered: FILE_FLAG_NO_BUFFERING plus WRITE_THROUGH on Windows, O_DIRECT on Linux. The OS cache is
//!   bypassed and the device is measured.
//! - Queue depth Q with T threads runs Q×T workers. Each worker keeps one request in flight, using positioned
//!   synchronous I/O on its own handle. For sequential profiles, each worker streams its own contiguous region.

use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::BenchResult;

const ALIGN: usize = 4096;

/// Access pattern of a profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    Sequential,
    Random,
}

/// One measurement profile, e.g. SEQ1M Q8T1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    pub pattern: Pattern,
    pub block: usize,
    pub queues: u32,
    pub threads: u32,
}

impl Profile {
    pub const fn new(pattern: Pattern, block: usize, queues: u32, threads: u32) -> Self {
        Self { pattern, block, queues, threads }
    }
    /// Short name in the usual notation: `SEQ1M Q8T1`, `RND4K Q32T1`.
    pub fn name(&self) -> String {
        let p = if self.pattern == Pattern::Sequential { "SEQ" } else { "RND" };
        let b = if self.block >= 1 << 20 { format!("{}M", self.block >> 20) } else { format!("{}K", self.block >> 10) };
        format!("{p}{b} Q{}T{}", self.queues, self.threads)
    }
    fn workers(&self) -> usize {
        (self.queues.max(1) * self.threads.max(1)) as usize
    }
}

/// The standard four profiles: SEQ1M Q8T1, SEQ1M Q1T1, RND4K Q32T1, RND4K Q1T1.
pub const STANDARD: [Profile; 4] = [
    Profile::new(Pattern::Sequential, 1 << 20, 8, 1),
    Profile::new(Pattern::Sequential, 1 << 20, 1, 1),
    Profile::new(Pattern::Random, 4096, 32, 1),
    Profile::new(Pattern::Random, 4096, 1, 1),
];

#[derive(Debug, Clone)]
pub struct Options {
    /// Folder for the test file.
    pub dir: PathBuf,
    /// Test file size in bytes; rounded down to a multiple of 1 MiB, minimum 16 MiB.
    pub file_bytes: u64,
    /// Measuring time per profile and direction.
    pub duration: Duration,
    /// Also run write tests (they write only to the test file).
    pub write: bool,
    pub profiles: Vec<Profile>,
}

impl Options {
    pub fn standard(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), file_bytes: 1 << 30, duration: Duration::from_secs(5), write: true, profiles: STANDARD.to_vec() }
    }
}

/// Result of one profile.
#[derive(Debug, Clone)]
pub struct ProfileResult {
    pub profile: Profile,
    pub read: BenchResult,
    pub write: Option<BenchResult>,
}

/// Stage reported to the progress callback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Preparing,
    Reading(usize),
    Writing(usize),
}

/// Deletes the test file however the benchmark ends.
struct TempFile(PathBuf);
impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A 4 KiB-aligned window into an owned buffer (unbuffered I/O needs aligned memory), in safe code.
struct Aligned {
    buf: Vec<u8>,
    off: usize,
    len: usize,
}
impl Aligned {
    fn new(len: usize, seed: u64) -> Self {
        let mut buf = vec![0u8; len + ALIGN];
        let off = (ALIGN - (buf.as_ptr() as usize % ALIGN)) % ALIGN;
        fill_random(&mut buf[off..off + len], seed);
        Self { buf, off, len }
    }
    fn get(&mut self) -> &mut [u8] {
        &mut self.buf[self.off..self.off + self.len]
    }
}

fn fill_random(b: &mut [u8], seed: u64) {
    let mut x = seed | 1;
    for c in b.chunks_mut(8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let v = x.to_le_bytes();
        c.copy_from_slice(&v[..c.len()]);
    }
}

fn open(path: &Path, write: bool, create: bool) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true).write(write || create).create(create).truncate(create);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
        const FILE_FLAG_WRITE_THROUGH: u32 = 0x8000_0000;
        o.custom_flags(FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
        const O_DIRECT: i32 = 0o200000;
        #[cfg(not(any(target_arch = "aarch64", target_arch = "arm")))]
        const O_DIRECT: i32 = 0o40000;
        o.custom_flags(O_DIRECT);
    }
    o.open(path)
}

fn read_at(f: &File, buf: &mut [u8], off: u64) -> io::Result<usize> {
    #[cfg(windows)]
    {
        std::os::windows::fs::FileExt::seek_read(f, buf, off)
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::read_at(f, buf, off)
    }
}

fn write_at(f: &File, buf: &[u8], off: u64) -> io::Result<usize> {
    #[cfg(windows)]
    {
        std::os::windows::fs::FileExt::seek_write(f, buf, off)
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::FileExt::write_at(f, buf, off)
    }
}

/// Runs every profile: all reads first, then all writes (writes run last so read results never see the write
/// cache). `progress` may return false to cancel.
pub fn run(o: &Options, mut progress: impl FnMut(Stage) -> bool) -> io::Result<Vec<ProfileResult>> {
    let size = (o.file_bytes & !((1 << 20) - 1)).max(16 << 20);
    let path = o.dir.join(format!("DiskVanguard-bench-{}.tmp", std::process::id()));
    let _guard = TempFile(path.clone());
    if !progress(Stage::Preparing) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    {
        let f = open(&path, true, true)?;
        let mut chunk = Aligned::new(1 << 20, 0xD15C);
        let mut off = 0;
        while off < size {
            let n = write_at(&f, chunk.get(), off)?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "disk full while preparing the test file"));
            }
            off += n as u64;
        }
        f.sync_all()?;
    }
    let mut out: Vec<ProfileResult> = Vec::new();
    for (i, p) in o.profiles.iter().enumerate() {
        if !progress(Stage::Reading(i)) {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
        }
        let read = measure(&path, size, *p, o.duration, false)?;
        out.push(ProfileResult { profile: *p, read, write: None });
    }
    if o.write {
        for (i, r) in out.iter_mut().enumerate() {
            if !progress(Stage::Writing(i)) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
            }
            r.write = Some(measure(&path, size, r.profile, o.duration, true)?);
        }
    }
    Ok(out)
}

fn measure(path: &Path, size: u64, p: Profile, duration: Duration, write: bool) -> io::Result<BenchResult> {
    let workers = p.workers();
    let stop = Arc::new(AtomicBool::new(false));
    let block = p.block as u64;
    let region = (size / workers as u64) & !(block - 1);
    let start = Instant::now();
    let handles: Vec<_> = (0..workers)
        .map(|w| {
            let stop = Arc::clone(&stop);
            let path = path.to_path_buf();
            std::thread::spawn(move || -> io::Result<(u64, Duration)> {
                let f = open(&path, write, false)?;
                let mut buf = Aligned::new(p.block, 0xA5A5 ^ w as u64);
                let (mut ops, mut busy) = (0u64, Duration::ZERO);
                let mut rng = 0x9E37_79B9_7F4A_7C15u64 ^ (w as u64 + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                let blocks = size / block;
                let mut seq = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    let off = match p.pattern {
                        Pattern::Sequential => {
                            let o = w as u64 * region + seq;
                            seq = if seq + 2 * block > region.max(block) { 0 } else { seq + block };
                            o
                        }
                        Pattern::Random => {
                            rng ^= rng << 13;
                            rng ^= rng >> 7;
                            rng ^= rng << 17;
                            (rng % blocks) * block
                        }
                    };
                    let t = Instant::now();
                    let n = if write { write_at(&f, buf.get(), off)? } else { read_at(&f, buf.get(), off)? };
                    busy += t.elapsed();
                    if n == 0 {
                        break;
                    }
                    ops += 1;
                }
                Ok((ops, busy))
            })
        })
        .collect();
    std::thread::sleep(duration);
    stop.store(true, Ordering::Relaxed);
    let mut ops = 0u64;
    let mut busy = Duration::ZERO;
    for h in handles {
        let (o, b) = h.join().map_err(|_| io::Error::other("benchmark worker panicked"))??;
        ops += o;
        busy += b;
    }
    let secs = start.elapsed().as_secs_f64().max(1e-9);
    Ok(BenchResult {
        mb_s: ops as f64 * p.block as f64 / secs / 1e6,
        iops: ops as f64 / secs,
        avg_latency_us: if ops == 0 { 0.0 } else { busy.as_secs_f64() * 1e6 / ops as f64 },
        ops,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let n: Vec<String> = STANDARD.iter().map(Profile::name).collect();
        assert_eq!(n, ["SEQ1M Q8T1", "SEQ1M Q1T1", "RND4K Q32T1", "RND4K Q1T1"]);
    }

    #[test]
    fn aligned_buffers() {
        for len in [4096, 1 << 20] {
            let mut a = Aligned::new(len, 7);
            let s = a.get();
            assert_eq!(s.as_ptr() as usize % ALIGN, 0);
            assert_eq!(s.len(), len);
            assert!(s.iter().any(|&b| b != 0), "incompressible fill");
        }
    }

    #[test]
    fn runs_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!("dvbench-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let o = Options {
            dir: dir.clone(),
            file_bytes: 16 << 20,
            duration: Duration::from_millis(150),
            write: true,
            profiles: vec![Profile::new(Pattern::Sequential, 1 << 20, 2, 1), Profile::new(Pattern::Random, 4096, 4, 1)],
        };
        let mut stages = Vec::new();
        let r = run(&o, |s| {
            stages.push(s);
            true
        })
        .unwrap();
        assert_eq!(r.len(), 2);
        assert!(r.iter().all(|x| x.read.ops > 0 && x.write.as_ref().is_some_and(|w| w.ops > 0)));
        assert_eq!(stages.first(), Some(&Stage::Preparing));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "test file removed");
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn cancel_removes_file() {
        let dir = std::env::temp_dir().join(format!("dvbench-c-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let o = Options { dir: dir.clone(), file_bytes: 16 << 20, duration: Duration::from_millis(50), write: false, profiles: STANDARD.to_vec() };
        let e = run(&o, |s| s == Stage::Preparing).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Interrupted);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir(&dir).unwrap();
    }
}
