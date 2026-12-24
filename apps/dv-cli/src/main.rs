//! `dvg`: Disk Vanguard command line.
//!
//! ```text
//! dvg list            one line per drive: model, size, bus, temperature, health
//! dvg info  [N]       identity, health with reasons, temperature, power-on time (all drives or drive N)
//! dvg smart [N]       raw health data: ATA attribute table, NVMe health log or SCSI log values
//! dvg json            everything as JSON (for scripts and the future daemon/UI)
//! ```
//! These inspection commands are read-only. SMART data needs Administrator (Windows) or root (Linux); without it, drives are
//! listed from their storage descriptor only.

mod monitor;
mod service;

use std::fmt::Write as _;
use std::process::ExitCode;

use dv_core::{generic_name, HealthReport, Indicator, SmartSource, Status, TempState};
use dv_detect::{detect_all, BlockRead, Detected};
use dv_report::monitor::SleepingDisks;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("list");
    let pick = args.get(1).and_then(|s| s.parse::<u32>().ok());
    if args.iter().any(|a| a == "--help" || a == "-h") || cmd == "help" {
        print(&usage());
        return ExitCode::SUCCESS;
    }
    match cmd {
        "list" | "ls" => print(&list(&detect_all())),
        "info" | "smart" => {
            if args.len() > 2 || (args.len() == 2 && pick.is_none()) {
                eprintln!("usage: dvg {cmd} [N]");
                return ExitCode::from(2);
            }
            return each(pick, if cmd == "info" { info } else { smart });
        }
        "json" => print(&json(&detect_all())),
        "surface" | "scan" => return surface(pick, args.iter().any(|a| a == "--quick")),
        "bench" => return bench(pick),
        "benchfs" => return benchfs(&args),
        "remote" => return remote(&args),
        "watch" => return watch(&args),
        "history" => return history(pick, &args),
        "report" => return report(&args),
        "selftest" => return selftest(pick, &args),
        "repair" => return repair_cmd(pick, &args),
        "service" => return service_cmd(&args),
        "-V" | "--version" | "version" => print(&format!("dvg {}\n", env!("CARGO_PKG_VERSION"))),
        _ => {
            eprint!("{}", usage());
            return ExitCode::from(2);
        }
    }
    ExitCode::SUCCESS
}

fn usage() -> String {
    format!(
        "usage: dvg [list | info [N] | smart [N] | json | surface N [--quick] | bench N\n             | benchfs DIR [--preset P] [--profile LIST] [--mix PCT] [--runs N] [--size MIB] [--seconds S] [--read-only] [--json]\n             | remote [USER@]HOST[:PORT] [--sudo] [--json]\n             | watch [--interval SECONDS] [--once] [--sleeping-disks leave|read] [--exec COMMAND] [--remote HOST]... [--sudo] | history N
             | report [--format html|json|md] [--out FILE] [--redact]
             | selftest N status|short|extended|abort [--confirm SERIAL]
             | repair N repair|refresh|overwrite [--pattern P --erase] [--range START_MIB:END_MIB] [--confirm SERIAL]
             | watch ... [--webhook URL] | service install [--interval S] [--sleeping-disks leave|read] [--webhook-stdin | --webhook URL | --no-webhook] | service uninstall | --version]\n\
                 history is kept in $DVG_DATA (default: {})\n",
        dv_report::data_dir().display()
    )
}

fn print(s: &str) {
    print!("{s}");
}

fn each(pick: Option<u32>, render: fn(&Detected) -> String) -> ExitCode {
    let mut found = false;
    for d in detect_all().iter().filter(|d| pick.is_none_or(|n| n == d.index)) {
        println!("{}", render(d));
        found = true;
    }
    if !found {
        eprintln!("no matching drive");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn gb(bytes: u64) -> String {
    if bytes == 0 {
        return "?".into();
    }
    let g = bytes as f64 / 1e9;
    if g >= 1000.0 {
        format!("{:.2} TB", g / 1000.0)
    } else if g >= 1.0 {
        format!("{g:.1} GB")
    } else {
        format!("{:.0} MB", (bytes as f64 / 1e6).max(1.0))
    }
}

/// " (run as Administrator/root)" when this process lacks those rights, and nothing when it already has them.
fn rights_hint() -> &'static str {
    if dv_detect::elevated() { "" } else { " (run as Administrator/root)" }
}

fn health_of(d: &Detected) -> HealthReport {
    dv_report::assess_adjusted(d)
}

fn status_word(r: &HealthReport) -> &'static str {
    match r.status() {
        Some(Status::Good) => "good",
        Some(Status::Warning) => "WARNING",
        Some(Status::Critical) => "CRITICAL",
        None => "unknown",
    }
}

fn list(all: &[Detected]) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "{:<3} {:<36} {:>10} {:<7} {:<12} {:>5} {:>7}  status", "#", "model", "size", "bus", "via", "temp", "health");
    for d in all {
        let r = health_of(d);
        let _ = writeln!(
            o,
            "{:<3} {:<36} {:>10} {:<7} {:<12} {:>5} {:>7}  {}",
            d.index,
            trunc(&d.drive.identity.model, 36),
            gb(d.drive.identity.capacity_bytes),
            format!("{:?}", d.drive.identity.bus),
            d.via,
            d.drive.temperature_c.map(|t| format!("{t}°C")).unwrap_or_else(|| "-".into()),
            r.health.map(|h| format!("{h}%")).unwrap_or_else(|| "-".into()),
            status_word(&r),
        );
    }
    if all.is_empty() {
        o.push_str("no drives found\n");
    }
    o
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n { s.to_string() } else { s.chars().take(n - 1).chain(Some('…')).collect() }
}

fn indicator_text(i: Indicator) -> String {
    match i {
        Indicator::ThresholdExceeded(id) => format!("attribute {id} ({}) at or below its failure threshold", generic_name(id).unwrap_or("vendor specific")),
        Indicator::ReallocatedSectors => "reallocated sectors".into(),
        Indicator::PendingSectors => "sectors pending reallocation".into(),
        Indicator::OfflineUncorrectable => "offline uncorrectable sectors".into(),
        Indicator::ReportedUncorrect => "reported uncorrectable errors".into(),
        Indicator::UdmaCrc => "interface CRC errors (check the cable)".into(),
        Indicator::SpinRetry => "spin-up retries".into(),
        Indicator::SsdWear(id) => format!("SSD wear (attribute {id})"),
        Indicator::SsdSpare(id) => format!("SSD spare blocks used (attribute {id})"),
        Indicator::NvmeSpareBelowThreshold => "available spare below threshold".into(),
        Indicator::NvmeSpareLow => "available spare low".into(),
        Indicator::NvmeCriticalWarning(b) => format!("NVMe critical warning bit {b}"),
        Indicator::NvmePercentageUsed => "endurance used".into(),
        Indicator::NvmeMediaErrors => "media and data integrity errors".into(),
        Indicator::NvmeThermalHistory => "time spent above temperature thresholds".into(),
        Indicator::ScsiFailurePrediction => "drive predicts failure (informational exception)".into(),
        Indicator::ScsiWarning => "drive warning (informational exception)".into(),
        Indicator::ScsiUncorrected => "uncorrected read/write/verify errors".into(),
        Indicator::ScsiSsdWear => "SSD wear".into(),
    }
}

fn info(d: &Detected) -> String {
    let id = &d.drive.identity;
    let r = health_of(d);
    let t = dv_report::evaluate_temp(d);
    let mut o = String::new();
    let _ = writeln!(o, "Drive {}  ({}, via {})", d.index, d.path, d.via);
    let _ = writeln!(o, "  Model      {}", id.model);
    let _ = writeln!(o, "  Serial     {}", id.serial);
    let _ = writeln!(o, "  Firmware   {}", id.firmware);
    if let Some(db) = &d.drive.db {
        let _ = writeln!(o, "  Family     {}", db.family);
    }
    let _ = writeln!(o, "  Capacity   {} ({} bytes)", gb(id.capacity_bytes), id.capacity_bytes);
    let _ = writeln!(o, "  Bus/media  {:?} / {:?}{}", id.bus, id.media, id.rpm.map(|r| format!(", {r} rpm")).unwrap_or_default());
    match r.health {
        Some(h) => {
            let _ = writeln!(o, "  Health     {h}% — {}", status_word(&r));
            for reason in &r.reasons {
                let _ = writeln!(o, "               -{:>3}  {} (value {})", reason.penalty, indicator_text(reason.indicator), reason.value);
            }
            if r.reasons.is_empty() {
                let _ = writeln!(o, "               no problems found");
            }
        }
        None => {
            let _ = writeln!(o, "  Health     unknown (no SMART data{})", if dv_detect::elevated() { "" } else { " — run as Administrator/root" });
        }
    }
    let state = match t.state {
        TempState::Unknown => "unknown",
        TempState::Normal => "normal",
        TempState::Warning => "WARNING",
        TempState::Critical => "CRITICAL",
    };
    let _ = writeln!(
        o,
        "  Temp       {} ({state}; warning {}°C, critical {}°C)",
        t.current_c.map(|c| format!("{c}°C")).unwrap_or_else(|| "-".into()),
        t.limits.warning_c,
        t.limits.critical_c
    );
    if let Some(h) = d.drive.power_on_hours {
        let _ = writeln!(o, "  Power-on   {h} h ({:.1} years)", h as f64 / 8766.0);
    }
    if let Some(c) = d.drive.power_cycles {
        let _ = writeln!(o, "  Cycles     {c}");
    }
    for n in &d.notes {
        let _ = writeln!(o, "  note: {n}");
    }
    o
}

fn smart(d: &Detected) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "Drive {}: {}", d.index, d.drive.identity.model);
    match &d.drive.smart {
        SmartSource::Ata(s) => {
            let _ = writeln!(o, "  {:>3}  {:<34} {:>4} {:>4} {:>4} {:>14}  {:<8}  decoded", "id", "attribute", "cur", "wst", "thr", "raw", "type");
            for a in s.iter() {
                let _ = writeln!(
                    o,
                    "  {:>3}  {:<34} {:>4} {:>4} {:>4} {:>14}  {:<8}  {}{}",
                    a.id,
                    trunc(d.drive.attribute_name(a.id), 34),
                    a.current,
                    a.worst,
                    a.threshold.map(|t| t.to_string()).unwrap_or_else(|| "-".into()),
                    a.raw48(),
                    if a.prefailure() { "pre-fail" } else { "advisory" },
                    d.drive.attribute_raw_text(a).unwrap_or_default(),
                    if a.failing_now() { "  FAILING" } else { "" },
                );
            }
        }
        SmartSource::Nvme(h) => {
            let rows: [(&str, String); 16] = [
                ("Critical warning", format!("0x{:02X}", h.critical_warning)),
                ("Composite temperature", h.temperature_c().map(|c| format!("{c} °C")).unwrap_or_else(|| "-".into())),
                ("Available spare", format!("{} %", h.available_spare)),
                ("Available spare threshold", format!("{} %", h.available_spare_threshold)),
                ("Percentage used", format!("{} %", h.percentage_used)),
                ("Data read", format!("{:.2} TB", h.bytes_read() as f64 / 1e12)),
                ("Data written", format!("{:.2} TB", h.bytes_written() as f64 / 1e12)),
                ("Host read commands", h.host_read_commands.to_string()),
                ("Host write commands", h.host_write_commands.to_string()),
                ("Controller busy time", format!("{} min", h.controller_busy_minutes)),
                ("Power cycles", h.power_cycles.to_string()),
                ("Power-on hours", h.power_on_hours.to_string()),
                ("Unsafe shutdowns", h.unsafe_shutdowns.to_string()),
                ("Media / integrity errors", h.media_errors.to_string()),
                ("Error log entries", h.error_log_entries.to_string()),
                ("Warning / critical temp time", format!("{} / {} min", h.warning_temp_minutes, h.critical_temp_minutes)),
            ];
            for (k, v) in rows {
                let _ = writeln!(o, "  {k:<30} {v}");
            }
            for (i, k) in h.temp_sensors_k.iter().enumerate().filter(|(_, k)| **k != 0) {
                let _ = writeln!(o, "  {:<30} {} °C", format!("Temperature sensor {}", i + 1), i32::from(*k) - 273);
            }
        }
        SmartSource::Scsi(s) => {
            for (k, v) in dv_report::scsi_rows(s) {
                let _ = writeln!(o, "  {k:<30} {v}");
            }
        }
        SmartSource::None => {
            let _ = writeln!(o, "  no SMART data{}", rights_hint());
            for n in &d.notes {
                let _ = writeln!(o, "  note: {n}");
            }
        }
    }
    o
}

fn need_drive(pick: Option<u32>, what: &str) -> Option<u32> {
    if pick.is_none() {
        eprintln!("dvg {what}: give a drive number from `dvg list`");
    }
    pick
}

/// Read-only surface scan: every 1 MiB block (or every 100th with --quick), latency buckets, unreadable blocks.
fn surface(pick: Option<u32>, quick: bool) -> ExitCode {
    let Some(n) = need_drive(pick, "surface") else { return ExitCode::from(2) };
    let mut r = match dv_detect::open_reader(n) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("cannot open drive {n} for reading: {e}{}", rights_hint());
            return ExitCode::from(1);
        }
    };
    let opt = dv_tests::ScanOptions { stride: if quick { 100 } else { 1 }, ..Default::default() };
    eprintln!("read-only surface scan of drive {n} ({}){} — Ctrl+C to stop", gb(r.size_bytes()), if quick { ", quick (1%)" } else { "" });
    let mut last = std::time::Instant::now();
    let rep = dv_tests::surface_scan(&mut r, opt, |p| {
        let (done, total) = (p.done, p.total);
        if last.elapsed().as_millis() >= 500 {
            eprint!("\r  {:5.1}%  ({done}/{total} blocks)", done as f64 * 100.0 / total.max(1) as f64);
            last = std::time::Instant::now();
        }
        true
    });
    eprintln!();
    let mut o = String::new();
    let _ = writeln!(o, "blocks read  {} of {} (up to {} MiB each){}", rep.blocks_read, rep.blocks_total, rep.block_bytes >> 20, if rep.stopped_early { "  [stopped early]" } else { "" });
    let labels = ["<=5 ms", "<=20 ms", "<=50 ms", "<=150 ms", "<=500 ms", "slower/err"];
    for (l, c) in labels.iter().zip(rep.buckets) {
        let _ = writeln!(o, "  {l:>11}  {c}");
    }
    let _ = writeln!(o, "throughput   avg {:.0} MB/s, min {:.0} MB/s, max {:.0} MB/s, {:.1} s", rep.avg_mb_s, rep.min_mb_s, rep.max_mb_s, rep.elapsed.as_secs_f64());
    if let Some(e) = &rep.lost {
        let _ = writeln!(o, "result       the drive stopped responding ({e}); the scan is not complete");
    } else if rep.bad_offsets.is_empty() && rep.blocks_read < rep.blocks_total {
        let _ = writeln!(o, "result       no unreadable blocks in the sample");
    } else if rep.bad_offsets.is_empty() {
        let _ = writeln!(o, "result       no unreadable blocks");
    }
    if !rep.bad_offsets.is_empty() {
        let _ = writeln!(o, "result       {} UNREADABLE block(s):", rep.bad_offsets.len());
        for off in &rep.bad_offsets {
            let _ = writeln!(o, "  block starting at byte offset {off}");
        }
    }
    print(&o);
    match (rep.bad_offsets.is_empty(), &rep.lost) {
        (false, _) => ExitCode::from(3),
        (true, Some(_)) => ExitCode::from(1),
        (true, None) => ExitCode::SUCCESS,
    }
}

/// Read benchmark: sequential 1 MiB and random 4 KiB reads, Q1T1, 5 s each.
fn bench(pick: Option<u32>) -> ExitCode {
    let Some(n) = need_drive(pick, "bench") else { return ExitCode::from(2) };
    let mut r = match dv_detect::open_reader(n) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("cannot open drive {n} for reading: {e}{}", rights_hint());
            return ExitCode::from(1);
        }
    };
    let d = std::time::Duration::from_secs(5);
    let seq = dv_tests::bench_sequential(&mut r, 1 << 20, d);
    let rnd = dv_tests::bench_random_4k(&mut r, d, 0x5EED);
    match (seq, rnd) {
        (Ok(s), Ok(x)) => {
            println!("SEQ1M Q1T1 read   {:>9.1} MB/s", s.mb_s);
            println!("RND4K Q1T1 read   {:>9.2} MB/s  {:>9.0} IOPS  {:>7.1} µs", x.mb_s, x.iops, x.avg_latency_us);
            ExitCode::SUCCESS
        }
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("benchmark failed: {e}");
            ExitCode::from(1)
        }
    }
}

/// `--runs`, `--size` and `--seconds` of `dvg benchfs`.
fn benchfs_numbers(args: &[String], o: &mut dv_tests::filebench::Options) -> Result<(), String> {
    if let Some(n) = number::<u32>(args, "--runs")? {
        o.runs = n.clamp(1, 9);
    }
    if let Some(m) = number::<u64>(args, "--size")? {
        o.file_bytes = m.checked_mul(1 << 20).ok_or("--size is too large")?;
    }
    if let Some(s) = number::<f64>(args, "--seconds")? {
        if s.is_nan() {
            return Err("--seconds needs a number".into());
        }
        o.duration = std::time::Duration::from_secs_f64(s.clamp(0.5, 60.0));
    }
    Ok(())
}

/// Read/write benchmark on a temporary file in DIR (a volume, USB disk or NAS share), standard four profiles.
fn benchfs(args: &[String]) -> ExitCode {
    use dv_tests::filebench::{Preset, Profile};
    let usage = "usage: dvg benchfs DIR [--preset standard|peak|real] [--profile \"SEQ1M Q8T1,RND4K Q32T16\"] [--mix READ_PCT]\n                     [--runs N] [--size MIB] [--seconds S] [--read-only] [--json]";
    let Some(dir) = args.get(1).filter(|a| !a.starts_with("--")) else {
        eprintln!("{usage}");
        return ExitCode::from(2);
    };
    let mut o = dv_tests::filebench::Options::standard(dir);
    if let Some(p) = arg_value(args, "--preset") {
        let Some(p) = Preset::parse(p) else {
            eprintln!("unknown preset {p} (standard, peak, real)");
            return ExitCode::from(2);
        };
        o.profiles = p.profiles();
    }
    if let Some(list) = arg_value(args, "--profile") {
        let parsed: Option<Vec<Profile>> = list.split(',').map(Profile::parse).collect();
        match parsed {
            Some(v) if !v.is_empty() && v.len() <= 16 => o.profiles = v,
            _ => {
                eprintln!("invalid --profile {list}: use e.g. \"SEQ1M Q8T1,RND4K Q32T16\" (block 4K..64M, Q1..512, T1..64)");
                return ExitCode::from(2);
            }
        }
    }
    if let Some(m) = arg_value(args, "--mix") {
        match m.parse::<u8>() {
            Ok(p) if (1..=99).contains(&p) => o.mix_read_pct = Some(p),
            _ => {
                eprintln!("--mix takes the read percentage, 1 to 99 (e.g. 70 for R70/W30)");
                return ExitCode::from(2);
            }
        }
    }
    if let Err(e) = benchfs_numbers(args, &mut o) {
        eprintln!("{e}");
        return ExitCode::from(2);
    }
    o.write = !args.iter().any(|a| a == "--read-only");
    let as_json = args.iter().any(|a| a == "--json");
    let names: Vec<String> = o.profiles.iter().map(|p| p.name()).collect();
    let res = dv_tests::filebench::run(&o, |st| {
        if !as_json {
            match st {
                dv_tests::filebench::Stage::Preparing => eprintln!("preparing {} MiB test file in {dir} ...", o.file_bytes >> 20),
                dv_tests::filebench::Stage::Reading(i) => eprintln!("read  {}", names[i]),
                dv_tests::filebench::Stage::Writing(i) => eprintln!("write {}", names[i]),
                dv_tests::filebench::Stage::Mixing(i) => eprintln!("mix   {}", names[i]),
            }
        }
        true
    });
    match res {
        Ok(r) if as_json => {
            let rows: Vec<String> = r
                .iter()
                .map(|x| {
                    let j = |b: Option<dv_tests::BenchResult>| b.map(|w| format!("{{\"mb_s\":{:.2},\"iops\":{:.0},\"latency_us\":{:.1}}}", w.mb_s, w.iops, w.avg_latency_us)).unwrap_or_else(|| "null".into());
                    format!("{{\"profile\":\"{}\",\"read\":{},\"write\":{},\"mix\":{}}}", x.profile.name(), j(Some(x.read)), j(x.write), j(x.mix))
                })
                .collect();
            println!("{{\"runs\":{},\"mix_read_pct\":{},\"results\":[{}]}}", o.runs, o.mix_read_pct.map(|p| p.to_string()).unwrap_or_else(|| "null".into()), rows.join(","));
            ExitCode::SUCCESS
        }
        Ok(r) => {
            let mix_h = o.mix_read_pct.map(|p| format!("mix R{p}/W{} MB/s", 100 - p));
            print!("{:<14} {:>12} {:>12} {:>11} {:>11}", "profile", "read MB/s", "write MB/s", "read IOPS", "write IOPS");
            if let Some(h) = &mix_h {
                print!(" {h:>18}");
            }
            println!();
            for x in &r {
                let (wm, wi) = x.write.map(|w| (format!("{:.2}", w.mb_s), format!("{:.0}", w.iops))).unwrap_or(("—".into(), "—".into()));
                print!("{:<14} {:>12.2} {:>12} {:>11.0} {:>11}", x.profile.name(), x.read.mb_s, wm, x.read.iops, wi);
                if mix_h.is_some() {
                    print!(" {:>18}", x.mix.map(|m| format!("{:.2}", m.mb_s)).unwrap_or_else(|| "—".into()));
                }
                println!();
            }
            if o.runs > 1 {
                eprintln!("best of {} runs per profile", o.runs);
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("benchmark failed: {e}");
            ExitCode::from(1)
        }
    }
}

/// Where history files live: `$DVG_DATA`, else `%ProgramData%\DiskVanguard` / `$XDG_DATA_HOME/disk-vanguard` /
/// `~/.local/share/disk-vanguard`.
fn arg_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

/// What `--sleeping-disks` asks for, `None` when the option is absent.
fn sleeping_disks(args: &[String]) -> Result<Option<SleepingDisks>, &'static str> {
    if !args.iter().any(|a| a == "--sleeping-disks") {
        return Ok(None);
    }
    arg_value(args, "--sleeping-disks").and_then(SleepingDisks::parse).map(Some).ok_or(service::SLEEPING_DISKS_VALUES)
}

/// The number after `name`, `None` when the option is absent. A missing or malformed value is an error: falling back to
/// the default would run something other than what was asked for.
fn number<T: std::str::FromStr>(args: &[String], name: &str) -> Result<Option<T>, String> {
    let Some(i) = args.iter().position(|a| a == name) else { return Ok(None) };
    match args.get(i + 1).map(|v| (v, v.parse())) {
        Some((_, Ok(n))) => Ok(Some(n)),
        Some((v, Err(_))) => Err(format!("{name}: \"{v}\" is not a valid number")),
        None => Err(format!("{name} needs a number")),
    }
}

fn now_s() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Polls every drive, appends one sample per drive to its ring file and prints/executes alerts on changes.
fn watch(args: &[String]) -> ExitCode {
    let switches = ["--once", "--sudo", "--service-webhook"];
    let values = ["--interval", "--sleeping-disks", "--exec", "--webhook", "--remote"];
    if let Err(e) = validate_options(args, &switches, &values, &["--remote"]) {
        eprintln!("{e}");
        return ExitCode::from(2);
    }
    if args.iter().any(|a| a == "--service-webhook") && args.iter().any(|a| a == "--webhook") {
        eprintln!("choose only one webhook source");
        return ExitCode::from(2);
    }
    let interval = match number::<u64>(args, "--interval") {
        Ok(n) => n.unwrap_or(600).max(10),
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    // Given here, it applies to this run. Otherwise the saved setting does, and is read again before every check.
    let sleeping = match sleeping_disks(args) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let once = args.iter().any(|a| a == "--once");
    let exec = arg_value(args, "--exec");
    let secret;
    let hook = if args.iter().any(|a| a == "--service-webhook") {
        secret = match service::read_webhook() {
            Ok(s) => s,
            Err(e) => {
                eprintln!("cannot load the service webhook: {e}");
                return ExitCode::FAILURE;
            }
        };
        Some(secret.as_str())
    } else {
        arg_value(args, "--webhook")
    };
    if hook.is_some_and(|url| url.len() > 8192 || !dv_report::notify::valid_webhook(url)) {
        eprintln!("invalid webhook URL");
        return ExitCode::from(2);
    }
    let dir = dv_report::data_dir();
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("cannot create {}: {e}", dir.display());
        return ExitCode::from(1);
    }
    eprintln!("dvg watch: every {interval} s, history in {}", dir.display());
    let hosts: Vec<&str> = args.windows(2).filter(|w| w[0] == "--remote").map(|w| w[1].as_str()).collect();
    let sudo = args.iter().any(|a| a == "--sudo");
    // The tray only needs permission to traverse the system directory and read status.json.
    // Never widen permissions on an explicit DVG_DATA directory or its private history.
    if !cfg!(windows) && dv_detect::elevated() && std::env::var_os("DVG_DATA").is_none() {
        dv_report::share_readable(&dir);
    }
    // Last-known values for disks that are asleep when this run starts.
    let saved = dv_report::status::read_status(&dir.join(dv_report::status::FILE)).map(|s| s.drives).unwrap_or_default();
    let mut baseline = monitor::Baseline::default();
    let mut outbox = hook.map(|_| monitor::Outbox::default());
    loop {
        dv_report::reload_adjustments();
        let started = now_s();
        let leave = sleeping.unwrap_or_else(SleepingDisks::load) == SleepingDisks::Leave;
        let mut all = dv_detect::detect(&|slot| leave && !baseline.is_ssd(slot));
        let mut remote_failed = false;
        for (i, h) in hosts.iter().enumerate() {
            match remote_drives(h, sudo, i as u32) {
                Ok(v) => all.extend(v),
                Err(e) => {
                    eprintln!("remote {h}: {e}");
                    remote_failed = true;
                }
            }
        }
        let (mut drives, mut failed) = check_drives(all, &mut baseline, &saved, &mut |status, serial, time_s| monitor::deliver(exec, outbox.as_mut(), status, serial, time_s));
        failed |= remote_failed;
        for (status, serial) in baseline.finish_poll() {
            eprintln!("ALERT: last seen as drive {} {}: {}", status.index, status.model, status.events.join("; "));
            monitor::deliver(exec, outbox.as_mut(), &status, &serial, now_s());
            drives.push(status);
        }
        // The tray agent shows this snapshot; it never reads drives itself.
        let snapshot = dv_report::status::Snapshot { version: dv_report::status::VERSION, time_s: started, interval_s: interval, drives };
        if let Err(e) = dv_report::status::write_status(&dir, &snapshot) {
            eprintln!("status file in {}: {e}", dir.display());
            failed = true;
        }
        // Last, because a slow server must not delay the history or the status file.
        if let (Some(url), Some(outbox)) = (hook, outbox.as_mut()) {
            outbox.send(now_s(), |plain, json| dv_report::notify::webhook(url, plain, json));
            failed |= !outbox.is_empty();
        }
        if once {
            return if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS };
        }
        std::thread::sleep(std::time::Duration::from_secs(interval));
    }
}

/// One check: a history sample, the changes since the last one and a line of output for every drive that was read. A disk
/// that is asleep gets none of these and keeps its last-known values. Returns the status of every drive and whether
/// a remote disk could not be read or a result could not be saved.
fn check_drives(
    all: Vec<Detected>,
    baseline: &mut monitor::Baseline,
    saved: &[dv_report::status::DriveStatus],
    deliver: &mut dyn FnMut(&dv_report::status::DriveStatus, &str, u64),
) -> (Vec<dv_report::status::DriveStatus>, bool) {
    let mut drives = Vec::new();
    let mut failed = false;
    for d in all {
        if d.asleep() {
            if let Some(status) = baseline.asleep(&d, saved) {
                println!("[{}] drive {} {}: asleep, not read", now_s(), status.index, status.model);
                drives.push(status);
            }
            continue;
        }
        if d.via == "ssh" && !d.notes.is_empty() {
            eprintln!("{}: {}", d.path, d.notes.join("; "));
            // Failed SSH reads have no SMART payload. ATA firmware advisories also add notes to valid samples.
            if matches!(d.drive.smart, dv_core::SmartSource::None) {
                failed = true;
                continue;
            }
        }
        let r = health_of(&d);
        let t = dv_report::evaluate_temp(&d);
        let cur = dv_report::history_record(&d, &r, now_s());
        let path = dv_report::history_path(&d);
        let mut status = dv_report::drive_status(&d, &r, &t, Vec::new());
        let mut prev = baseline.observe(&status, &d.drive.identity.serial, if d.via == "ssh" { &d.path } else { "" }, d.drive.is_ssd(), cur);
        let history = (|| -> std::io::Result<()> {
            let mut ring = dv_history::Ring::open(&path, dv_history::DEFAULT_CAPACITY)?;
            if prev.is_none() && !d.drive.identity.serial.trim().is_empty() {
                prev = ring.last()?;
            }
            ring.append(cur)?;
            ring.sync()
        })();
        if let Err(e) = history {
            eprintln!("history {}: {e}", path.display());
            failed = true;
        }
        if let Err(e) = dv_report::record_attributes(&d, cur.time_s) {
            eprintln!("attribute history: {e}");
            failed = true;
        }
        let events = dv_report::notify::monitor_changes(prev.as_ref(), &cur, &t);
        status.events.clone_from(&events);
        deliver(&status, &d.drive.identity.serial, cur.time_s);
        drives.push(status);
        let when = now_s();
        println!(
            "[{when}] drive {} {}: health {} temp {} {}",
            d.index,
            d.drive.identity.model,
            r.health.map(|h| format!("{h}%")).unwrap_or_else(|| "-".into()),
            d.drive.temperature_c.map(|c| format!("{c}°C")).unwrap_or_else(|| "-".into()),
            if events.is_empty() { "ok".to_string() } else { format!("ALERT: {}", events.join("; ")) }
        );
    }
    (drives, failed)
}

use dv_detect::detect_remote as remote_drives;

fn remote(args: &[String]) -> ExitCode {
    let Some(target) = args.get(1).filter(|a| !a.starts_with('-')) else {
        eprintln!("usage: dvg remote [USER@]HOST[:PORT] [--sudo] [--json]\n  uses your SSH keys (BatchMode); the host needs smartmontools");
        return ExitCode::from(2);
    };
    match remote_drives(target, args.iter().any(|a| a == "--sudo"), 0) {
        Ok(v) => {
            print(&if args.iter().any(|a| a == "--json") { json(&v) } else { list(&v) });
            for d in v.iter().filter(|d| !d.notes.is_empty()) {
                eprintln!("{}: {}", d.path, d.notes.join("; "));
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("remote {target}: {e}");
            ExitCode::from(1)
        }
    }
}

/// Shows the recorded history of drive N and the remaining-lifetime estimate.
fn history(pick: Option<u32>, _args: &[String]) -> ExitCode {
    let Some(n) = need_drive(pick, "history") else { return ExitCode::from(2) };
    let Some(d) = detect_all().into_iter().find(|d| d.index == n) else {
        eprintln!("no drive {n}");
        return ExitCode::from(1);
    };
    let path = dv_report::history_path(&d);
    let recs = match dv_history::Ring::open(&path, dv_history::DEFAULT_CAPACITY).and_then(|mut r| r.read_all()) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("no history for drive {n} ({}): {e} — run `dvg watch` first", path.display());
            return ExitCode::from(1);
        }
    };
    println!("{} samples for {} in {}", recs.len(), d.drive.identity.model, path.display());
    for r in recs.iter().rev().take(10).rev() {
        println!(
            "  t={}  health {:>4}  temp {:>5}  problems {}  power-on {} h",
            r.time_s,
            r.health.map(|h| format!("{h}%")).unwrap_or_else(|| "-".into()),
            r.temp_c.map(|c| format!("{c}°C")).unwrap_or_else(|| "-".into()),
            r.problems,
            r.power_on_hours
        );
    }
    let samples: Vec<dv_core::life::Sample> = recs.iter().filter_map(|r| r.health.map(|h| dv_core::life::Sample { t_s: r.time_s, health: h })).collect();
    let Some(health) = health_of(&d).health else {
        // No health figure means no basis for an estimate; the estimator would treat the drive as new.
        println!("estimated remaining lifetime: unknown (the drive reports no health data)");
        return ExitCode::SUCCESS;
    };
    let input = dv_core::LifetimeInput {
        power_on_seconds: d.drive.power_on_hours.unwrap_or(0).saturating_mul(3600),
        health: Some(health),
        samples: &samples,
        thermal_penalty_days: 0,
    };
    let e = dv_core::estimate_lifetime(&input, &dv_core::LifetimeParams::default());
    println!(
        "estimated remaining lifetime: {}{} days ({:?}{}{})",
        if e.more_than_cap { "more than " } else { "" },
        e.remaining_days,
        e.basis,
        if e.confident { ", measured trend" } else { ", not enough history for a trend" },
        e.slope_per_day.map(|s| format!(", {s:+.3} health/day")).unwrap_or_default()
    );
    ExitCode::SUCCESS
}

/// Installs or removes the background monitor (needs Administrator / root).
fn service_cmd(args: &[String]) -> ExitCode {
    let action = args.get(1).map(String::as_str).unwrap_or("");
    let Some(exe) = std::env::current_exe().ok().and_then(|p| p.into_os_string().into_string().ok())
        .filter(|p| std::path::Path::new(p).is_absolute() && !p.chars().any(char::is_control)) else {
        eprintln!("cannot determine a safe absolute dvg executable path");
        return ExitCode::FAILURE;
    };
    if !matches!(action, "install" | "uninstall") || (action == "uninstall" && args.len() != 2) {
        eprintln!("usage: dvg service install [--interval S] [--sleeping-disks leave|read] [--webhook-stdin | --webhook URL | --no-webhook] | uninstall");
        return ExitCode::from(2);
    }
    let service::Options { interval, webhook: secret, sleeping_disks } = match service::options(&args[2..], std::io::stdin().lock()) {
        Ok(options) => options,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    if action == "install"
        && let Some(warning) = service::path_warning(std::path::Path::new(&exe))
    {
        eprintln!("{warning}\n");
    }
    #[cfg(windows)]
    let done = match service::windows(action, &exe, &service::watch_args(interval, matches!(secret, service::Webhook::Replace(_))), &secret) {
        Ok(_) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("service {action}: {e}");
            ExitCode::FAILURE
        }
    };
    #[cfg(not(windows))]
    let done = service_unix(action, &exe, interval, secret);
    // Afterwards, because installing creates the data folder and restricts who can write there. The monitor reads the
    // setting before every check.
    if done == ExitCode::SUCCESS
        && let Some(s) = sleeping_disks
        && let Err(e) = s.save()
    {
        eprintln!("the monitor is installed, but --sleeping-disks could not be saved: {e}");
        return ExitCode::FAILURE;
    }
    done
}

#[cfg(not(windows))]
fn service_unix(action: &str, exe: &str, interval: u64, secret: service::Webhook) -> ExitCode {
    let run = |prog: &str, a: &[String]| match std::process::Command::new(prog).args(a).status() {
        Ok(s) if s.success() => ExitCode::SUCCESS,
        Ok(s) => {
            eprintln!("{prog} failed ({s}); run from an elevated shell");
            ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("cannot run {prog}: {e}");
            ExitCode::from(1)
        }
    };
    match action {
        "install" => {
            let configured = match secret {
                service::Webhook::Keep => {
                    if std::fs::read_to_string(service::UNIT_PATH).is_ok_and(|u| u.contains(" --webhook ")) {
                        eprintln!("legacy webhook found. Use --webhook-stdin to replace it or --no-webhook to remove it");
                        return ExitCode::FAILURE;
                    }
                    match service::read_webhook() {
                        Ok(_) => true,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                        Err(e) => {
                            eprintln!("cannot check saved webhook: {e}");
                            return ExitCode::FAILURE;
                        }
                    }
                }
                service::Webhook::Replace(ref url) => {
                    if let Err(e) = service::set_webhook(Some(url)) {
                        eprintln!("cannot update service webhook: {e}");
                        return ExitCode::FAILURE;
                    }
                    true
                }
                service::Webhook::Clear => false,
            };
            let unit = service::systemd_unit(exe, &service::watch_args(interval, configured));
            if let Err(e) = std::fs::write(service::UNIT_PATH, unit) {
                eprintln!("cannot write {}: {e} (run as root)", service::UNIT_PATH);
                return ExitCode::FAILURE;
            }
            if run("systemctl", &["daemon-reload".into()]) != ExitCode::SUCCESS
                || run("systemctl", &["enable".into(), "disk-vanguard.service".into()]) != ExitCode::SUCCESS {
                return ExitCode::FAILURE;
            }
            let result = run("systemctl", &["restart".into(), "disk-vanguard.service".into()]);
            if result == ExitCode::SUCCESS && secret == service::Webhook::Clear
                && let Err(e) = service::set_webhook(None)
            {
                eprintln!("cannot remove saved webhook: {e}");
                return ExitCode::FAILURE;
            }
            result
        },
        "uninstall" => {
            let c = run("systemctl", &["disable".into(), "--now".into(), "disk-vanguard.service".into()]);
            if c != ExitCode::SUCCESS {
                return c;
            }
            if let Err(e) = std::fs::remove_file(service::UNIT_PATH) {
                eprintln!("cannot remove service unit: {e}");
                return ExitCode::FAILURE;
            }
            #[cfg(unix)]
            if let Err(e) = service::set_webhook(None) {
                eprintln!("cannot remove service webhook: {e}");
                return ExitCode::FAILURE;
            }
            run("systemctl", &["daemon-reload".into()])
        }
        _ => {
            eprintln!("usage: dvg service install [--interval S] [--sleeping-disks leave|read] [--webhook-stdin | --webhook URL | --no-webhook] | uninstall");
            ExitCode::from(2)
        }
    }
}

/// Validate every option before probing drives. A missing or misspelled range must never mean "whole disk".
fn repair_range(args: &[String]) -> Result<Option<std::ops::Range<u64>>, &'static str> {
    let mut options = args.iter().skip(3);
    let mut seen = std::collections::HashSet::new();
    let mut range = None;
    while let Some(flag) = options.next() {
        if !seen.insert(flag) {
            return Err("duplicate repair option");
        }
        match flag.as_str() {
            "--erase" if args[2] == "overwrite" => continue,
            "--pattern" if args[2] == "overwrite" => {}
            "--confirm" | "--range" => {}
            _ => return Err("unknown or misplaced repair option"),
        }
        let value = options.next().filter(|v| !v.starts_with("--") && !v.trim().is_empty()).ok_or("missing repair option value")?;
        if flag == "--range" {
            let err = "--range takes START_MIB:END_MIB with start < end";
            let bytes = |v: &str| v.parse::<u64>().ok().and_then(|m| m.checked_mul(1 << 20)).ok_or(err);
            let (a, b) = value.split_once(':').ok_or(err)?;
            let (start, end) = (bytes(a)?, bytes(b)?);
            if start >= end {
                return Err(err);
            }
            range = Some(start..end);
        }
    }
    Ok(range)
}

/// `dvg repair N repair|refresh|overwrite`: the write-capable surface operations (dv_tests::repair). Every mode needs
/// the drive's serial typed in; `overwrite` also needs `--erase`. The system disk and disks with volumes that cannot
/// be locked are refused by the platform layer.
fn repair_cmd(pick: Option<u32>, args: &[String]) -> ExitCode {
    use dv_tests::repair::{self, Mode, Pattern};
    let Some(n) = need_drive(pick, "repair") else { return ExitCode::from(2) };
    let range = match repair_range(args) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let mode = match args.get(2).map(String::as_str) {
        Some("repair") => Mode::Repair,
        Some("refresh") => Mode::Refresh,
        Some("overwrite") => {
            let p = match arg_value(args, "--pattern").unwrap_or("zero") {
                "zero" => Pattern::Zero,
                "alt" | "alternating" => Pattern::Alternating,
                "random" => Pattern::Random,
                "lba" | "sector-number" => Pattern::SectorNumber,
                other => {
                    eprintln!("unknown pattern {other}: zero, alt, random or lba");
                    return ExitCode::from(2);
                }
            };
            if !args.iter().any(|a| a == "--erase") {
                eprintln!("overwrite DESTROYS ALL DATA on the drive. Add --erase to confirm you mean it.");
                return ExitCode::from(3);
            }
            Mode::Overwrite(p)
        }
        _ => {
            eprintln!("usage: dvg repair N repair|refresh|overwrite [--pattern zero|alt|random|lba --erase] [--range START_MIB:END_MIB] [--confirm SERIAL]\n  repair:    rewrite persistently unreadable sectors (may destroy recoverable data)\n  refresh:   rewrite and verify readable sectors, skip unreadable sectors (do not power off)\n  overwrite: write a pattern over the whole range and verify (DESTROYS DATA)");
            return ExitCode::from(2);
        }
    };
    let Some(d) = detect_all().into_iter().find(|d| d.index == n) else {
        eprintln!("no drive {n}");
        return ExitCode::from(1);
    };
    let id = &d.drive.identity;
    if let Some(r) = &range {
        if r.end > id.capacity_bytes {
            eprintln!("requested range exceeds the detected disk capacity");
            return ExitCode::from(2);
        }
        eprintln!("Selected range: {}..{} MiB (end exclusive)", r.start >> 20, r.end >> 20);
    }
    let what = match mode {
        Mode::Repair => "Repair: rewriting persistently unreadable sectors can destroy recoverable data. Make an image or backup first.",
        Mode::Refresh => "Refresh: readable sectors are rewritten with their original data and verified. Unreadable sectors are skipped and reported. Do not power off or unplug the drive while it runs.",
        Mode::Overwrite(_) => "OVERWRITE: every sector in the range is replaced with a pattern. ALL DATA IN THE RANGE WILL BE DESTROYED.",
    };
    eprintln!("{what}\nDrive {n}: {} (S/N {}), {}", id.model, id.serial, gb(id.capacity_bytes));
    let token = dv_detect::confirmation_token(&d);
    let typed = match arg_value(args, "--confirm") {
        Some(s) => s.to_string(),
        None => {
            if id.serial.trim().is_empty() {
                eprint!("This drive reports no serial number. Type {token} to confirm: ");
            } else {
                eprint!("Type the serial number to confirm: ");
            }
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            line
        }
    };
    let Some(conf) = dv_safety::Confirmation::check(d.drive.id, &token, &typed) else {
        if id.serial.trim().is_empty() {
            eprintln!("confirmation does not match (expected {token}); nothing was written");
        } else {
            eprintln!("confirmation does not match (expected the drive's serial number); nothing was written");
        }
        return ExitCode::from(3);
    };
    let cap = dv_safety::Capability::confirmed(conf, dv_safety::Class::Destructive);
    let mut opt = repair::Options::new(mode);
    opt.range = range;
    let mut w = match dv_detect::open_writer(&d, &cap) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("cannot open drive {n} for writing: {e}");
            return ExitCode::from(1);
        }
    };
    let mut last = std::time::Instant::now();
    let res = repair::run(&mut w, &cap, &opt, |done, total| {
        if last.elapsed().as_secs() >= 2 {
            eprintln!("{:.1} %", done as f64 * 100.0 / total.max(1) as f64);
            last = std::time::Instant::now();
        }
        true
    });
    match res {
        Ok(r) => {
            println!("processed {} · sectors written {}", gb(r.bytes_done), r.sectors_written);
            println!("repaired {} · unrepairable {} · verify mismatches {}", r.repaired.len(), r.unrepairable.len(), r.verify_mismatch.len());
            for (label, list) in [("repaired LBAs", &r.repaired), ("unrepairable LBAs", &r.unrepairable), ("mismatch LBAs", &r.verify_mismatch)] {
                if !list.is_empty() {
                    let shown: Vec<String> = list.iter().take(50).map(u64::to_string).collect();
                    println!("{label}: {}{}", shown.join(" "), if list.len() > 50 { " …" } else { "" });
                }
            }
            if let Some(a) = &r.aborted {
                eprintln!("stopped: {a}");
                return ExitCode::from(1);
            }
            if r.unrepairable.is_empty() && r.verify_mismatch.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(5) }
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(3)
        }
    }
}

fn selftest(pick: Option<u32>, args: &[String]) -> ExitCode {
    let Some(n) = need_drive(pick, "selftest") else { return ExitCode::from(2) };
    let action = args.get(2).map(String::as_str).unwrap_or("status");
    let mut c = match dv_detect::open_control(n) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("drive {n}: {e}");
            return ExitCode::from(1);
        }
    };
    if action == "status" {
        return match c.status() {
            Ok(s) => {
                match s.running {
                    Some(p) => println!("self-test running: {p}% complete"),
                    None => println!("no self-test running"),
                }
                match s.last {
                    Some((kind, result, hours, lba)) => println!("last: {kind} test, {result}, at {hours} power-on hours{}", lba.map(|l| format!(", first failing LBA {l}")).unwrap_or_default()),
                    None => println!("no completed self-tests recorded"),
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("status: {e}");
                ExitCode::from(1)
            }
        };
    }
    let Some(test) = dv_detect::SelfTest::parse(action) else {
        eprintln!("unknown self-test {action:?}: use status, short, extended or abort");
        return ExitCode::from(2);
    };
    let id = &c.drive.identity;
    eprintln!("{action} self-test on {} (S/N {}).", id.model, id.serial);
    eprintln!("The drive stays usable while the test runs in the background; it does not modify data.");
    let token = dv_detect::confirmation_token_for(n, &c.drive);
    let typed = match arg_value(args, "--confirm") {
        Some(s) => s.to_string(),
        None => {
            if id.serial.trim().is_empty() {
                eprint!("This drive reports no serial number. Type {token} to confirm: ");
            } else {
                eprint!("Type the serial number to confirm: ");
            }
            let mut line = String::new();
            let _ = std::io::stdin().read_line(&mut line);
            line
        }
    };
    let Some(conf) = dv_safety::Confirmation::check(c.drive.id, &token, &typed) else {
        eprintln!("serial number did not match; nothing was sent");
        return ExitCode::from(3);
    };
    let cap = dv_safety::Capability::confirmed(conf, dv_safety::Class::StateChanging);
    match c.start(test, &cap) {
        Ok(()) => {
            println!("{action} self-test started; check progress with `dvg selftest {n} status`");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("could not start the self-test: {e}");
            ExitCode::from(1)
        }
    }
}

/// Check the entire option list before probing disks or creating output files.
fn validate_options(args: &[String], switches: &[&str], values: &[&str], repeatable: &[&str]) -> Result<(), String> {
    let mut options = args.iter().skip(1).map(String::as_str);
    let mut seen = std::collections::HashSet::new();
    while let Some(flag) = options.next() {
        if !repeatable.contains(&flag) && !seen.insert(flag) {
            return Err(format!("duplicate option {flag}"));
        }
        if switches.contains(&flag) {
            continue;
        }
        if !values.contains(&flag) {
            return Err(format!("unknown option for {}", args[0]));
        }
        if options.next().is_none_or(|v| v.starts_with("--") || v.trim().is_empty()) {
            return Err(format!("{flag} needs a value"));
        }
    }
    Ok(())
}

/// Writes a report of every drive (default: HTML to dvg-report-<time>.html).
fn report(args: &[String]) -> ExitCode {
    if let Err(e) = validate_options(args, &["--redact"], &["--format", "--out"], &[]) {
        eprintln!("{e}");
        return ExitCode::from(2);
    }
    let Some(fmt) = dv_report::Format::parse(arg_value(args, "--format").unwrap_or("html")) else {
        eprintln!("--format takes html, json or md");
        return ExitCode::from(2);
    };
    let opts = dv_report::Options { redact_serials: args.iter().any(|a| a == "--redact"), generated_at: now_s() };
    let text = dv_report::render(&detect_all(), fmt, &opts);
    let out = arg_value(args, "--out").map(String::from).unwrap_or_else(|| format!("dvg-report-{}.{}", opts.generated_at, fmt.extension()));
    if out == "-" {
        print(&text);
        return ExitCode::SUCCESS;
    }
    match std::fs::write(&out, text) {
        Ok(()) => {
            println!("report written to {out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("cannot write {out}: {e}");
            ExitCode::from(1)
        }
    }
}

fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map(|x| x.to_string()).unwrap_or_else(|| "null".into())
}

fn json(all: &[Detected]) -> String {
    let mut o = String::from("[\n");
    for (i, d) in all.iter().enumerate() {
        let id = &d.drive.identity;
        let r = health_of(d);
        let t = dv_report::evaluate_temp(d);
        let reasons: Vec<String> = r
            .reasons
            .iter()
            .map(|x| format!("{{\"indicator\":{},\"value\":{},\"penalty\":{}}}", esc(&format!("{:?}", x.indicator)), x.value, x.penalty))
            .collect();
        let _ = write!(
            o,
            "  {{\"index\":{},\"path\":{},\"via\":{},\"model\":{},\"serial\":{},\"firmware\":{},\"capacity_bytes\":{},\"bus\":{},\"media\":{},\"health\":{},\"status\":{},\"reasons\":[{}],\"temperature_c\":{},\"temperature_state\":{},\"power_on_hours\":{},\"power_cycles\":{},\"notes\":[{}]}}",
            d.index,
            esc(&d.path),
            esc(d.via),
            esc(&id.model),
            esc(&id.serial),
            esc(&id.firmware),
            id.capacity_bytes,
            esc(&format!("{:?}", id.bus)),
            esc(&format!("{:?}", id.media)),
            opt(r.health),
            esc(status_word(&r)),
            reasons.join(","),
            opt(t.current_c),
            esc(&format!("{:?}", t.state)),
            opt(d.drive.power_on_hours),
            opt(d.drive.power_cycles),
            d.notes.iter().map(|n| esc(n)).collect::<Vec<_>>().join(","),
        );
        o.push_str(if i + 1 < all.len() { ",\n" } else { "\n" });
    }
    o.push_str("]\n");
    o
}

#[cfg(test)]
mod repair_tests {
    use super::repair_range;

    #[test]
    fn range_cannot_silently_expand_to_whole_disk() {
        let parse = |args: &str| repair_range(&format!("repair 1 overwrite --erase {args}").split_whitespace().map(String::from).collect::<Vec<_>>());
        assert_eq!(parse("").unwrap(), None);
        assert_eq!(parse("--range 1:3 --confirm FAKE").unwrap(), Some(1 << 20..3 << 20));
        for bad in ["--range", "--range --confirm FAKE", "--range 3:3", "--range 1:17592186044416",
            "--range 0:1 --range 1:2", "--rang 1:2", "--range=1:2", "--pattern", "--erase"] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}

#[cfg(test)]
mod number_tests {
    use super::{benchfs_numbers, number};

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn a_malformed_number_is_refused_instead_of_replaced_by_the_default() {
        assert_eq!(number::<u64>(&args("watch --once"), "--interval"), Ok(None));
        assert_eq!(number::<u64>(&args("watch --interval 60"), "--interval"), Ok(Some(60)));
        for bad in ["watch --interval abc", "watch --interval --once", "watch --interval -5", "watch --interval"] {
            assert!(number::<u64>(&args(bad), "--interval").is_err(), "{bad}");
        }
    }

    #[test]
    fn benchfs_numbers_are_checked() {
        let parse = |s: &str| {
            let mut o = dv_tests::filebench::Options::standard(".");
            benchfs_numbers(&args(s), &mut o).map(|()| (o.runs, o.file_bytes >> 20, o.duration.as_secs()))
        };
        assert_eq!(parse("benchfs . --runs 3 --size 64 --seconds 2"), Ok((3, 64, 2)));
        assert_eq!(parse("benchfs . --seconds inf --runs 3 --size 64"), Ok((3, 64, 60)));
        for bad in ["--seconds nan", "--size 1GB", "--size 17592186044416", "--runs x"] {
            assert!(parse(&format!("benchfs . {bad}")).is_err(), "{bad}");
        }
    }
}
