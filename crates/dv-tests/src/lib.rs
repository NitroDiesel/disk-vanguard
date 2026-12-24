//! Read-only disk tests over any [`BlockRead`] source (a raw physical drive, a file, or a test double).
//!
//! * [`surface_scan`]: reads every block (or an even sample), classifies latency into buckets like a classic
//!   surface map, records unreadable blocks and throughput over the disk.
//! * [`bench_sequential`] / [`bench_random_4k`]: CrystalDiskMark-style read measurements (Q1T1).
//!
//! * [`filebench`]: read and write benchmark on a temporary test file, with queue depths and threads (also for NAS
//!   shares).
//!
//! Raw writes are confined to the capability-gated [`repair`] module. The file benchmark writes only its own file.

use std::io;
use std::time::{Duration, Instant};

pub mod filebench;
pub mod repair;

/// A readable block device or file.
pub trait BlockRead {
    /// Total readable size in bytes.
    fn size_bytes(&self) -> u64;
    /// Reads `len` bytes at `offset`. The final block can be shorter, aligned to the logical sector size.
    fn read(&mut self, offset: u64, len: usize) -> io::Result<usize>;
    /// Whether the drive is still there. Asked after a failed read, for systems whose error does not tell.
    fn present(&self) -> bool {
        true
    }
}

/// Latency classes of a surface map (upper bounds, inclusive).
pub const BUCKETS_MS: [u64; 6] = [5, 20, 50, 150, 500, u64::MAX];

#[derive(Debug, Clone, PartialEq)]
pub struct SurfaceReport {
    pub block_bytes: usize,
    pub blocks_total: u64,
    pub blocks_read: u64,
    /// Blocks per latency bucket (see [`BUCKETS_MS`]).
    pub buckets: [u64; 6],
    /// Byte offsets of blocks that failed to read.
    pub bad_offsets: Vec<u64>,
    /// Throughput samples in MB/s at evenly spaced positions (position %, MB/s), for a transfer-rate graph.
    pub rate_curve: Vec<(u8, f64)>,
    pub min_mb_s: f64,
    pub max_mb_s: f64,
    pub avg_mb_s: f64,
    pub elapsed: Duration,
    pub stopped_early: bool,
    /// The drive went away during the scan (unplugged or no longer answering), with the system's error text. The scan
    /// stops there; blocks after that point are not counted as unreadable.
    pub lost: Option<String>,
}

/// Scan options.
#[derive(Debug, Clone, Copy)]
pub struct ScanOptions {
    pub block_bytes: usize,
    /// Read only every `stride`-th block (1 = full scan). A quick scan uses e.g. 100.
    pub stride: u64,
    /// Stop after this many unreadable blocks (protects a dying drive from a long hammering).
    pub max_errors: usize,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self { block_bytes: 1 << 20, stride: 1, max_errors: 64 }
    }
}

/// Progress of a scan, reported after each block.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub done: u64,
    pub total: u64,
    /// Latency bucket of the block just read (index into [`BUCKETS_MS`]; 5 also means unreadable).
    pub bucket: u8,
}

/// Whether `e` says the drive itself is gone, rather than that one block cannot be read. Only codes that mean nothing
/// else count; a general I/O error stays an unreadable block.
pub fn device_gone(e: &io::Error) -> bool {
    match e.raw_os_error() {
        // ERROR_NOT_READY, DEV_NOT_EXIST, NO_SUCH_DEVICE, FILE_INVALID, NO_MEDIA_IN_DRIVE, DEVICE_NOT_CONNECTED,
        // DEVICE_REMOVED
        Some(c) if cfg!(windows) => matches!(c, 21 | 55 | 433 | 1006 | 1112 | 1167 | 1617),
        // ENXIO, ENODEV, ENOMEDIUM
        Some(c) if cfg!(target_os = "linux") => matches!(c, 6 | 19 | 123),
        _ => false,
    }
}

/// Reads the device and builds a [`SurfaceReport`]. `progress` is called after each block and may
/// return `false` to stop.
pub fn surface_scan<R: BlockRead>(r: &mut R, opt: ScanOptions, mut progress: impl FnMut(Progress) -> bool) -> SurfaceReport {
    let bs = opt.block_bytes.max(4096) / 4096 * 4096;
    let size = r.size_bytes();
    let total = size.div_ceil(bs as u64);
    let stride = opt.stride.max(1);
    let to_read = total.div_ceil(stride);
    let mut rep = SurfaceReport {
        block_bytes: bs,
        blocks_total: total,
        blocks_read: 0,
        buckets: [0; 6],
        bad_offsets: Vec::new(),
        rate_curve: Vec::with_capacity(101),
        min_mb_s: f64::MAX,
        max_mb_s: 0.0,
        avg_mb_s: 0.0,
        elapsed: Duration::ZERO,
        stopped_early: false,
        lost: None,
    };
    let start = Instant::now();
    let mut bytes_ok = 0u64;
    // Time spent in successful reads only, so the average is on the same footing as the per-window min and max.
    let mut read_t = Duration::ZERO;
    let mut window_bytes = 0u64;
    let mut window_t = Duration::ZERO;
    let mut last_pct = u8::MAX;
    let mut i = 0u64;
    while i < total {
        let off = i * bs as u64;
        let t0 = Instant::now();
        let request = (size - off).min(bs as u64) as usize;
        let res = r.read(off, request);
        let dt = t0.elapsed();
        // Inside the known size, only a drive that is gone returns nothing: Linux sets the size of a removed drive to 0.
        let lost = match &res {
            Ok(0) => Some("the drive returns no data any more".to_string()),
            Err(e) if device_gone(e) || !r.present() => Some(e.to_string()),
            _ => None,
        };
        if lost.is_some() {
            rep.lost = lost;
            rep.stopped_early = true;
            break;
        }
        rep.blocks_read += 1;
        let mut bucket = 5u8;
        match res {
            Ok(n) if n == request => {
                let ms = dt.as_millis() as u64;
                let b = BUCKETS_MS.iter().position(|&u| ms <= u).unwrap_or(5);
                bucket = b as u8;
                rep.buckets[b] += 1;
                bytes_ok += n as u64;
                read_t += dt;
                window_bytes += n as u64;
                window_t += dt;
            }
            _ => {
                rep.buckets[5] += 1;
                rep.bad_offsets.push(off);
                if rep.bad_offsets.len() >= opt.max_errors {
                    // Publish the final unreadable block to the map before stopping.
                    rep.stopped_early = true;
                }
            }
        }
        let pct = (i * 100 / total.max(1)) as u8;
        if pct != last_pct && window_t > Duration::ZERO {
            let mbs = window_bytes as f64 / 1e6 / window_t.as_secs_f64();
            rep.rate_curve.push((pct, mbs));
            rep.min_mb_s = rep.min_mb_s.min(mbs);
            rep.max_mb_s = rep.max_mb_s.max(mbs);
            window_bytes = 0;
            window_t = Duration::ZERO;
            last_pct = pct;
        }
        if !progress(Progress { done: rep.blocks_read, total: to_read, bucket }) {
            rep.stopped_early = true;
        }
        if rep.stopped_early {
            break;
        }
        i = i.saturating_add(stride);
    }
    rep.elapsed = start.elapsed();
    // The reads after the last whole percent still count towards min and max.
    if window_t > Duration::ZERO {
        let mbs = window_bytes as f64 / 1e6 / window_t.as_secs_f64();
        rep.min_mb_s = rep.min_mb_s.min(mbs);
        rep.max_mb_s = rep.max_mb_s.max(mbs);
    }
    let busy = read_t.as_secs_f64();
    rep.avg_mb_s = if busy > 0.0 { bytes_ok as f64 / 1e6 / busy } else { 0.0 };
    if rep.min_mb_s == f64::MAX {
        rep.min_mb_s = 0.0;
    }
    rep
}

/// Result of a read benchmark.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BenchResult {
    pub mb_s: f64,
    pub iops: f64,
    pub avg_latency_us: f64,
    pub ops: u64,
}

/// Sequential reads of `block` bytes for up to `duration` (or the end of the device), CDM "SEQ1M Q1T1" style.
pub fn bench_sequential<R: BlockRead>(r: &mut R, block: usize, duration: Duration) -> io::Result<BenchResult> {
    let size = r.size_bytes();
    if block == 0 || block as u64 > size {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid block size for this device"));
    }
    // Start in the middle third, away from the very beginning which often holds cached metadata.
    let mut off = (size / 3) / block as u64 * block as u64;
    let start = Instant::now();
    let mut ops = 0u64;
    let mut bytes = 0u64;
    while start.elapsed() < duration && off <= size - block as u64 {
        if r.read(off, block)? != block {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        bytes += block as u64;
        off += block as u64;
        ops += 1;
    }
    Ok(result(bytes, ops, start.elapsed()))
}

/// Random 4 KiB reads across the whole device for `duration`, CDM "RND4K Q1T1" style.
pub fn bench_random_4k<R: BlockRead>(r: &mut R, duration: Duration, seed: u64) -> io::Result<BenchResult> {
    let blocks = r.size_bytes() / 4096;
    if blocks == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "device smaller than one block"));
    }
    let mut x = seed | 1;
    let start = Instant::now();
    let mut ops = 0u64;
    let mut bytes = 0u64;
    while start.elapsed() < duration {
        // xorshift64*
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        let b = x.wrapping_mul(0x2545_F491_4F6C_DD1D) % blocks;
        if r.read(b * 4096, 4096)? != 4096 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        bytes += 4096;
        ops += 1;
    }
    Ok(result(bytes, ops, start.elapsed()))
}

fn result(bytes: u64, ops: u64, t: Duration) -> BenchResult {
    let s = t.as_secs_f64().max(1e-9);
    BenchResult {
        mb_s: bytes as f64 / 1e6 / s,
        iops: ops as f64 / s,
        avg_latency_us: if ops > 0 { s * 1e6 / ops as f64 } else { 0.0 },
        ops,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In-memory device; blocks listed in `bad` fail.
    struct Mem {
        size: u64,
        bad: Vec<u64>,
        reads: u64,
    }
    impl BlockRead for Mem {
        fn size_bytes(&self) -> u64 {
            self.size
        }
        fn read(&mut self, offset: u64, len: usize) -> io::Result<usize> {
            self.reads += 1;
            if self.bad.contains(&offset) {
                return Err(io::Error::other("unreadable"));
            }
            Ok(len.min((self.size - offset) as usize))
        }
    }

    #[test]
    fn scan_includes_the_last_partial_block_and_small_devices() {
        let mut m = Mem { size: (1 << 20) + 512, bad: vec![1 << 20], reads: 0 };
        let r = surface_scan(&mut m, ScanOptions::default(), |_| true);
        assert_eq!(r.bad_offsets, [1 << 20]);
        assert_eq!(r.blocks_read, 2);
        m.size = 512;
        let r = surface_scan(&mut m, ScanOptions::default(), |_| true);
        assert_eq!(r.blocks_read, 1);
        assert!(r.bad_offsets.is_empty());
        assert!(bench_sequential(&mut m, 0, Duration::ZERO).is_err());
    }

    #[test]
    fn full_scan_counts_every_block_and_bad_ones() {
        let mut m = Mem { size: 100 << 20, bad: vec![5 << 20, 50 << 20], reads: 0 };
        let r = surface_scan(&mut m, ScanOptions::default(), |_| true);
        assert_eq!(r.blocks_total, 100);
        assert_eq!(r.blocks_read, 100);
        assert_eq!(r.bad_offsets, vec![5 << 20, 50 << 20]);
        assert_eq!(r.buckets.iter().sum::<u64>(), 100);
        assert!(!r.stopped_early);
    }

    #[test]
    fn a_drive_that_goes_away_is_not_a_drive_full_of_bad_blocks() {
        struct Unplugged(u64);
        impl BlockRead for Unplugged {
            fn size_bytes(&self) -> u64 {
                100 << 20
            }
            fn read(&mut self, offset: u64, len: usize) -> io::Result<usize> {
                if offset < self.0 {
                    return Ok(len);
                }
                // "The device is not connected" / "No such device".
                Err(io::Error::from_raw_os_error(if cfg!(windows) { 1167 } else { 19 }))
            }
        }
        if cfg!(any(windows, target_os = "linux")) {
            let r = surface_scan(&mut Unplugged(10 << 20), ScanOptions::default(), |_| true);
            assert!(r.lost.is_some() && r.stopped_early && r.bad_offsets.is_empty(), "{r:?}");
            assert_eq!((r.blocks_read, r.buckets[5]), (10, 0));
        }
        // Linux: the size drops to 0, so reads return nothing, or an I/O error when the read was already under way.
        struct Removed(fn() -> io::Result<usize>, bool);
        impl BlockRead for Removed {
            fn size_bytes(&self) -> u64 {
                100 << 20
            }
            fn read(&mut self, offset: u64, len: usize) -> io::Result<usize> {
                if offset < 10 << 20 { Ok(len) } else { (self.0)() }
            }
            fn present(&self) -> bool {
                self.1
            }
        }
        let io_error = || Err(io::Error::from_raw_os_error(5));
        for mut disk in [Removed(|| Ok(0), true), Removed(io_error, false)] {
            let r = surface_scan(&mut disk, ScanOptions::default(), |_| true);
            assert!(r.lost.is_some() && r.stopped_early && r.bad_offsets.is_empty(), "{r:?}");
            assert_eq!((r.blocks_read, r.buckets[5]), (10, 0));
        }
        // The same error from a drive that is still there.
        let r = surface_scan(&mut Removed(io_error, true), ScanOptions::default(), |_| true);
        assert!(r.lost.is_none() && r.bad_offsets.len() == 64, "{r:?}");
        // Data errors, and errors that can mean many things, are still unreadable blocks.
        for code in [5, 23, 31, 61, 121, 1117] {
            assert!(!device_gone(&io::Error::from_raw_os_error(code)));
        }
    }

    /// Reads that take a millisecond, with slow progress handling in between: the average must stay between the
    /// minimum and maximum, because time spent outside reads is not read time.
    #[test]
    fn average_speed_lies_between_min_and_max() {
        /// A disk of this many 1 MiB blocks.
        struct Slow(u64);
        impl BlockRead for Slow {
            fn size_bytes(&self) -> u64 {
                self.0 << 20
            }
            fn read(&mut self, _offset: u64, len: usize) -> io::Result<usize> {
                std::thread::sleep(Duration::from_millis(1));
                Ok(len)
            }
        }
        for size in [1u64, 3] {
            let r = surface_scan(&mut Slow(size), ScanOptions::default(), |_| {
                std::thread::sleep(Duration::from_millis(5));
                true
            });
            assert!(r.min_mb_s > 0.0, "{size} block(s): {r:?}");
            assert!(r.min_mb_s <= r.avg_mb_s * 1.0001 && r.avg_mb_s <= r.max_mb_s * 1.0001, "{size} block(s): avg {} min {} max {}", r.avg_mb_s, r.min_mb_s, r.max_mb_s);
        }
    }

    #[test]
    fn quick_scan_samples_and_error_cap_stops() {
        let mut m = Mem { size: 1000 << 20, bad: vec![], reads: 0 };
        let r = surface_scan(&mut m, ScanOptions { stride: 100, ..Default::default() }, |_| true);
        assert_eq!(r.blocks_read, 10);
        let bad: Vec<u64> = (0..10).map(|i| i << 20).collect();
        let mut m = Mem { size: 100 << 20, bad, reads: 0 };
        let mut samples = Vec::new();
        let r = surface_scan(&mut m, ScanOptions { max_errors: 3, ..Default::default() }, |p| {
            samples.push((p.done, p.bucket));
            true
        });
        assert_eq!(samples, [(1, 5), (2, 5), (3, 5)]);
        assert_eq!(m.reads, 3);
        assert!(r.stopped_early);
        assert_eq!(r.bad_offsets.len(), 3);
    }

    #[test]
    fn progress_can_cancel() {
        let mut m = Mem { size: 100 << 20, bad: vec![], reads: 0 };
        let r = surface_scan(&mut m, ScanOptions::default(), |p| p.done < 10);
        assert_eq!(r.blocks_read, 10);
        assert!(r.stopped_early);
    }

    #[test]
    fn benches_run_and_stay_in_bounds() {
        let mut m = Mem { size: 64 << 20, bad: vec![], reads: 0 };
        let s = bench_sequential(&mut m, 1 << 20, Duration::from_millis(20)).unwrap();
        assert!(s.ops > 0 && s.ops <= 43);
        let r = bench_random_4k(&mut m, Duration::from_millis(20), 42).unwrap();
        assert!(r.ops > 0 && r.iops > 0.0);
    }
}
