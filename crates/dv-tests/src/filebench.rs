//! File-system benchmark with read and write tests, several queue depths and threads (the CrystalDiskMark method):
//! - It creates one test file in a folder you choose, fills it with incompressible data, measures each profile, and
//!   deletes the file again. It never touches anything else, so it is safe on a system drive.
//! - The folder can be on a local volume, a USB disk or a NAS share (SMB/NFS), which makes it a NAS throughput test.
//! - I/O is unbuffered: FILE_FLAG_NO_BUFFERING plus WRITE_THROUGH on Windows, O_DIRECT on Linux. The OS cache is
//!   bypassed and the device is measured.
//! - Queue depth Q with T threads: T threads each keep Q requests in flight, as CrystalDiskMark's engine does (an I/O
//!   completion port on Windows, native AIO on Linux). Elsewhere, Q×T workers each keep one positioned synchronous
//!   request in flight. For sequential profiles, each thread streams its own contiguous region.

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

    /// Parses `SEQ1M Q8T1`, `seq1m:q8t1`, `RND4K-Q32T16` or `SEQ128K Q32T1`. Block 4 KiB to 64 MiB (a multiple of
    /// 4 KiB), queues 1 to 512, threads 1 to 64.
    pub fn parse(s: &str) -> Option<Self> {
        let s: String = s.chars().filter(|c| !matches!(c, ' ' | ':' | '-' | '_')).collect::<String>().to_ascii_uppercase();
        let (pattern, rest) = match s.strip_prefix("SEQ") {
            Some(r) => (Pattern::Sequential, r),
            None => (Pattern::Random, s.strip_prefix("RND")?),
        };
        let q = rest.find('Q')?;
        let (size, qt) = rest.split_at(q);
        let (num, mult) = match size.chars().last()? {
            'K' => (&size[..size.len() - 1], 1usize << 10),
            'M' => (&size[..size.len() - 1], 1 << 20),
            _ => return None,
        };
        let block = num.parse::<usize>().ok()?.checked_mul(mult)?;
        let (q, t) = qt[1..].split_once('T')?;
        let (queues, threads) = (q.parse::<u32>().ok()?, t.parse::<u32>().ok()?);
        let ok = (4096..=64 << 20).contains(&block) && block % 4096 == 0 && (1..=512).contains(&queues) && (1..=64).contains(&threads);
        ok.then_some(Self { pattern, block, queues, threads })
    }
}

/// The standard four profiles: SEQ1M Q8T1, SEQ1M Q1T1, RND4K Q32T1, RND4K Q1T1.
pub const STANDARD: [Profile; 4] = [
    Profile::new(Pattern::Sequential, 1 << 20, 8, 1),
    Profile::new(Pattern::Sequential, 1 << 20, 1, 1),
    Profile::new(Pattern::Random, 4096, 32, 1),
    Profile::new(Pattern::Random, 4096, 1, 1),
];

/// Peak performance: deep queues and many threads, to find the device's ceiling (NVMe needs T > 1 to saturate).
pub const PEAK: [Profile; 4] = [
    Profile::new(Pattern::Sequential, 1 << 20, 8, 1),
    Profile::new(Pattern::Sequential, 128 << 10, 32, 1),
    Profile::new(Pattern::Random, 4096, 32, 16),
    Profile::new(Pattern::Random, 4096, 1, 1),
];

/// Real-world desktop load: one request at a time, as most applications issue I/O.
pub const REAL_WORLD: [Profile; 2] = [Profile::new(Pattern::Sequential, 1 << 20, 1, 1), Profile::new(Pattern::Random, 4096, 1, 1)];

/// Named profile sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Standard,
    Peak,
    RealWorld,
}

impl Preset {
    pub const ALL: [Preset; 3] = [Preset::Standard, Preset::Peak, Preset::RealWorld];
    pub fn profiles(self) -> Vec<Profile> {
        match self {
            Preset::Standard => STANDARD.to_vec(),
            Preset::Peak => PEAK.to_vec(),
            Preset::RealWorld => REAL_WORLD.to_vec(),
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Preset::Standard => "Standard",
            Preset::Peak => "Peak",
            Preset::RealWorld => "Real world",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "standard" | "default" => Some(Preset::Standard),
            "peak" => Some(Preset::Peak),
            "real" | "realworld" | "real-world" => Some(Preset::RealWorld),
            _ => None,
        }
    }
}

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
    /// Mixed test: percentage of reads (1..=99) in a combined read/write load, e.g. 70 for R70/W30. Needs `write`.
    pub mix_read_pct: Option<u8>,
    /// Measure each profile this many times and keep the best run (1..=9).
    pub runs: u32,
}

impl Options {
    pub fn standard(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), file_bytes: 1 << 30, duration: Duration::from_secs(5), write: true, profiles: STANDARD.to_vec(), mix_read_pct: None, runs: 1 }
    }
}

/// Result of one profile.
#[derive(Debug, Clone)]
pub struct ProfileResult {
    pub profile: Profile,
    pub read: BenchResult,
    pub write: Option<BenchResult>,
    /// Combined read/write throughput when a mixed test was requested.
    pub mix: Option<BenchResult>,
}

/// Stage reported to the progress callback, with the profile index.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Preparing,
    Reading(usize),
    Writing(usize),
    Mixing(usize),
}

/// What the workers do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Read,
    Write,
    Mix(u8),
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

fn create_test_file(path: &Path) -> io::Result<File> {
    let mut o = OpenOptions::new();
    o.read(true).write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_NO_BUFFERING: u32 = 0x2000_0000;
        const FILE_FLAG_WRITE_THROUGH: u32 = 0x8000_0000;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        o.custom_flags(FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH | FILE_FLAG_DELETE_ON_CLOSE);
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
    let file = o.open(path)?;
    #[cfg(unix)]
    std::fs::remove_file(path)?;
    Ok(file)
}

#[cfg(not(any(windows, target_os = "linux")))]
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
    for p in &o.profiles {
        if !(4096..=64 << 20).contains(&p.block) || !p.block.is_multiple_of(4096)
            || !(1..=512).contains(&p.queues) || !(1..=64).contains(&p.threads) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid benchmark profile"));
        }
        let threads = if cfg!(any(windows, target_os = "linux")) { p.threads as usize } else { p.workers() };
        let regions = if p.pattern == Pattern::Sequential { threads } else { 1 };
        if (p.block as u64) * regions as u64 > size || threads > 512 || p.workers() as u64 * p.block as u64 > 512 << 20 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "profile exceeds file size, 512 workers or 512 MiB buffer budget"));
        }
    }
    if !progress(Stage::Preparing) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    let f = create_test_file(&path)?;
    {
        let mut chunk = Aligned::new(1 << 20, 0xD15C);
        let mut off = 0;
        while off < size {
            let n = write_at(&f, chunk.get(), off)?;
            if n != 1 << 20 {
                return Err(io::Error::new(io::ErrorKind::WriteZero, "disk full while preparing the test file"));
            }
            off += n as u64;
        }
        f.sync_all()?;
    }
    let runs = o.runs.clamp(1, 9);
    let cancelled = || io::Error::new(io::ErrorKind::Interrupted, "cancelled");
    // Best of `runs`, as benchmark tools conventionally report.
    let best = |p: Profile, mode: Mode| -> io::Result<BenchResult> {
        let mut b: Option<BenchResult> = None;
        for _ in 0..runs {
            let r = measure(&f, size, p, o.duration, mode)?;
            if b.as_ref().is_none_or(|x| r.mb_s > x.mb_s) {
                b = Some(r);
            }
        }
        Ok(b.expect("runs >= 1"))
    };
    let mut out: Vec<ProfileResult> = Vec::new();
    for (i, p) in o.profiles.iter().enumerate() {
        if !progress(Stage::Reading(i)) {
            return Err(cancelled());
        }
        out.push(ProfileResult { profile: *p, read: best(*p, Mode::Read)?, write: None, mix: None });
    }
    if o.write {
        for (i, r) in out.iter_mut().enumerate() {
            if !progress(Stage::Writing(i)) {
                return Err(cancelled());
            }
            r.write = Some(best(r.profile, Mode::Write)?);
        }
        if let Some(pct) = o.mix_read_pct.map(|p| p.clamp(1, 99)) {
            for (i, r) in out.iter_mut().enumerate() {
                if !progress(Stage::Mixing(i)) {
                    return Err(cancelled());
                }
                r.mix = Some(best(r.profile, Mode::Mix(pct))?);
            }
        }
    }
    Ok(out)
}

/// Offset and direction of each request of one worker: sequential (its own contiguous region, wrapping) or uniformly
/// random over the file; for a mix, an independent stream decides read or write.
struct Gen {
    pattern: Pattern,
    mode: Mode,
    block: u64,
    blocks: u64,
    base: u64,
    region: u64,
    seq: u64,
    rng: u64,
    mix: u64,
}

impl Gen {
    fn new(p: Profile, w: usize, size: u64, workers: usize, mode: Mode) -> Self {
        let block = p.block as u64;
        let region = (size / workers as u64 / block * block).max(block);
        Self {
            pattern: p.pattern,
            mode,
            block,
            blocks: size / block,
            base: w as u64 * region,
            region,
            seq: 0,
            rng: 0x9E37_79B9_7F4A_7C15u64 ^ (w as u64 + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9),
            mix: 0xD6E8_FEB8_6659_FD93u64 ^ (w as u64 + 7).wrapping_mul(0x94D0_49BB_1331_11EB),
        }
    }

    fn next(&mut self) -> (u64, bool) {
        let off = match self.pattern {
            Pattern::Sequential => {
                let o = self.base + self.seq;
                self.seq = if self.seq + 2 * self.block > self.region { 0 } else { self.seq + self.block };
                o
            }
            Pattern::Random => {
                self.rng ^= self.rng << 13;
                self.rng ^= self.rng >> 7;
                self.rng ^= self.rng << 17;
                (self.rng % self.blocks) * self.block
            }
        };
        let write = match self.mode {
            Mode::Read => false,
            Mode::Write => true,
            Mode::Mix(pct) => {
                self.mix ^= self.mix << 13;
                self.mix ^= self.mix >> 7;
                self.mix ^= self.mix << 17;
                (self.mix % 100) as u8 >= pct
            }
        };
        (off, write)
    }
}

/// One worker: `depth` requests in flight (Windows completion port, Linux native AIO); elsewhere one synchronous
/// request.
#[cfg(windows)]
fn worker(file: File, p: Profile, depth: usize, mut g: Gen, seed: u64, _write: bool, stop: &AtomicBool) -> io::Result<(u64, Duration)> {
    let f = dv_win::queued::QueuedFile::from_file(&file, _write)?;
    f.run(depth, p.block, |i, b| fill_random(b, seed ^ i as u64), || g.next(), stop)
}

#[cfg(target_os = "linux")]
fn worker(file: File, p: Profile, depth: usize, mut g: Gen, seed: u64, _write: bool, stop: &AtomicBool) -> io::Result<(u64, Duration)> {
    let f = dv_linux::queued::QueuedFile::from_file(file, depth)?;
    f.run(depth, p.block, |i, b| fill_random(b, seed ^ i as u64), || g.next(), stop)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn worker(file: File, p: Profile, _depth: usize, mut g: Gen, seed: u64, _write: bool, stop: &AtomicBool) -> io::Result<(u64, Duration)> {
    let f = file;
    let mut buf = Aligned::new(p.block, seed);
    let (mut ops, mut busy) = (0u64, Duration::ZERO);
    while !stop.load(Ordering::Relaxed) {
        let (off, this_write) = g.next();
        let t = Instant::now();
        let n = if this_write { write_at(&f, buf.get(), off)? } else { read_at(&f, buf.get(), off)? };
        busy += t.elapsed();
        if n != p.block {
            return Err(io::Error::other("short benchmark I/O"));
        }
        ops += 1;
    }
    Ok((ops, busy))
}

fn measure(file: &File, size: u64, p: Profile, duration: Duration, mode: Mode) -> io::Result<BenchResult> {
    let write = mode != Mode::Read;
    // Windows and Linux: T threads with Q requests each (true queue depth). Elsewhere: Q×T threads with one each.
    let (workers, depth) = if cfg!(any(windows, target_os = "linux")) { (p.threads.max(1) as usize, p.queues.max(1) as usize) } else { (p.workers(), 1) };
    let stop = Arc::new(AtomicBool::new(false));
    let start = Instant::now();
    let mut handles = Vec::new();
    let mut failure = None;
    for w in 0..workers {
        let flag = Arc::clone(&stop);
        let g = Gen::new(p, w, size, workers, mode);
        match file.try_clone().and_then(|f| std::thread::Builder::new().spawn(move || {
            worker(f, p, depth, g, 0xA5A5 ^ (w as u64) << 16, write, &flag)
        })) {
            Ok(handle) => handles.push(handle),
            Err(e) => {
                failure = Some(e);
                break;
            }
        }
    }
    if failure.is_none() {
        std::thread::sleep(duration);
    }
    stop.store(true, Ordering::Relaxed);
    let mut ops = 0u64;
    let mut busy = Duration::ZERO;
    for h in handles {
        match h.join().unwrap_or_else(|_| Err(io::Error::other("benchmark worker panicked"))) {
            Ok((o, b)) => {
                ops += o;
                busy += b;
            }
            Err(e) => { failure.get_or_insert(e); }
        }
    }
    if let Some(e) = failure {
        return Err(e);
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
    fn presets_and_parsing() {
        let peak: Vec<String> = Preset::Peak.profiles().iter().map(Profile::name).collect();
        assert_eq!(peak, ["SEQ1M Q8T1", "SEQ128K Q32T1", "RND4K Q32T16", "RND4K Q1T1"]);
        assert_eq!(Preset::parse("real-world"), Some(Preset::RealWorld));
        for s in ["SEQ1M Q8T1", "seq1m:q8t1", "RND4K-Q32T16", "SEQ128K Q32T1", "rnd512k q4t2"] {
            let p = Profile::parse(s).unwrap_or_else(|| panic!("{s}"));
            assert_eq!(Profile::parse(&p.name()), Some(p), "round trip {s}");
        }
        for bad in ["SEQ1G Q1T1", "RND3K Q1T1", "SEQ1M Q0T1", "SEQ1M Q1T65", "FOO1M Q1T1", "SEQ1M", "SEQ1M Q8"] {
            assert_eq!(Profile::parse(bad), None, "{bad}");
        }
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
            mix_read_pct: Some(70),
            runs: 2,
        };
        let mut stages = Vec::new();
        let r = run(&o, |s| {
            stages.push(s);
            true
        })
        .unwrap();
        assert_eq!(r.len(), 2);
        assert!(r.iter().all(|x| x.read.ops > 0 && x.write.as_ref().is_some_and(|w| w.ops > 0) && x.mix.as_ref().is_some_and(|m| m.ops > 0)));
        assert_eq!(stages.first(), Some(&Stage::Preparing));
        assert!(stages.contains(&Stage::Mixing(1)));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "test file removed");
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn existing_files_and_impossible_profiles_are_safe() {
        let dir = std::env::temp_dir().join(format!("dvbench-guard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("DiskVanguard-bench-{}.tmp", std::process::id()));
        std::fs::write(&path, b"existing").unwrap();
        let mut o = Options::standard(&dir);
        o.file_bytes = 16 << 20;
        assert!(run(&o, |_| true).is_err());
        assert!(run(&o, |_| false).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"existing");
        std::fs::remove_file(path).unwrap();
        for p in ["RND64M Q1T1", "SEQ16M Q1T2", "RND4M Q512T64"] {
            o.profiles = vec![Profile::parse(p).unwrap()];
            assert_eq!(run(&o, |_| true).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn cancel_removes_file() {
        let dir = std::env::temp_dir().join(format!("dvbench-c-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let o = Options { dir: dir.clone(), file_bytes: 16 << 20, duration: Duration::from_millis(50), write: false, profiles: STANDARD.to_vec(), mix_read_pct: None, runs: 1 };
        let e = run(&o, |s| s == Stage::Preparing).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Interrupted);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir(&dir).unwrap();
    }
}
