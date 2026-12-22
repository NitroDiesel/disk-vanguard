//! Reports for one machine: a self-contained HTML page (no external assets, safe to e-mail or attach to a ticket),
//! machine-readable JSON, and Markdown for issue trackers. Serial numbers can be redacted for public sharing.

pub mod monitor;
pub mod notify;
pub mod status;

use std::fmt::Write as _;

use dv_core::{assess, HealthParams, HealthReport, SmartSource, Status, TempState};
use dv_detect::Detected;

/// Output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Html,
    Json,
    Markdown,
}

impl Format {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "html" | "htm" => Format::Html,
            "json" => Format::Json,
            "md" | "markdown" => Format::Markdown,
            _ => return None,
        })
    }
    pub fn extension(self) -> &'static str {
        match self {
            Format::Html => "html",
            Format::Json => "json",
            Format::Markdown => "md",
        }
    }
}

/// Report options.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Replace serial numbers with a short non-reversible tag.
    pub redact_serials: bool,
    /// Seconds since the Unix epoch, printed as the report time.
    pub generated_at: u64,
}

struct Row<'a> {
    d: &'a Detected,
    health: HealthReport,
    serial: String,
}

fn rows<'a>(drives: &'a [Detected], o: &Options) -> Vec<Row<'a>> {
    drives
        .iter()
        .map(|d| Row {
            d,
            health: assess_adjusted(d),
            serial: if o.redact_serials { redact(&d.drive.identity.serial) } else { d.drive.identity.serial.clone() },
        })
        .collect()
}

/// `****` plus the last 4 characters of a short hash, so two drives stay distinguishable.
pub fn redact(serial: &str) -> String {
    let h = serial.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("****{:04X}", h & 0xFFFF)
}

fn status(r: &HealthReport) -> &'static str {
    match r.status() {
        Some(Status::Good) => "Healthy",
        Some(Status::Warning) => "Degraded",
        Some(Status::Critical) => "Critical",
        None => "Unknown",
    }
}

fn esc_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn esc_json(s: &str) -> String {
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

fn size(bytes: u64) -> String {
    if bytes == 0 {
        return "—".into();
    }
    let g = bytes as f64 / 1e9;
    if g >= 1000.0 { format!("{:.2} TB", g / 1000.0) } else { format!("{g:.1} GB") }
}

/// Renders the report.
pub fn render(drives: &[Detected], format: Format, o: &Options) -> String {
    match format {
        Format::Html => html(drives, o),
        Format::Json => json(drives, o),
        Format::Markdown => markdown(drives, o),
    }
}

fn json(drives: &[Detected], o: &Options) -> String {
    let mut s = format!("{{\n  \"generator\": \"Disk Vanguard {}\",\n  \"generated_at\": {},\n  \"drives\": [\n", env!("CARGO_PKG_VERSION"), o.generated_at);
    let rs = rows(drives, o);
    for (i, r) in rs.iter().enumerate() {
        let id = &r.d.drive.identity;
        let t = evaluate_temp(r.d);
        let reasons: Vec<String> = r.health.reasons.iter().map(|x| format!("{{\"indicator\":{},\"value\":{},\"penalty\":{}}}", esc_json(&format!("{:?}", x.indicator)), x.value, x.penalty)).collect();
        let smart = match &r.d.drive.smart {
            SmartSource::Ata(sd) => {
                let a: Vec<String> = sd
                    .iter()
                    .map(|a| format!("{{\"id\":{},\"name\":{},\"current\":{},\"worst\":{},\"threshold\":{},\"raw\":{},\"decoded\":{},\"prefailure\":{},\"failing\":{}}}", a.id, esc_json(r.d.drive.attribute_name(a.id)), a.current, a.worst, a.threshold.map(|v| v.to_string()).unwrap_or_else(|| "null".into()), a.raw48(), r.d.drive.attribute_raw_text(a).map(|t| esc_json(&t)).unwrap_or_else(|| "null".into()), a.prefailure(), a.failing_now()))
                    .collect();
                format!("{{\"type\":\"ata\",\"attributes\":[{}]}}", a.join(","))
            }
            SmartSource::Nvme(h) => format!(
                "{{\"type\":\"nvme\",\"critical_warning\":{},\"temperature_k\":{},\"available_spare\":{},\"available_spare_threshold\":{},\"percentage_used\":{},\"data_units_read\":{},\"data_units_written\":{},\"power_cycles\":{},\"power_on_hours\":{},\"unsafe_shutdowns\":{},\"media_errors\":{},\"error_log_entries\":{}}}",
                h.critical_warning, h.temperature_k, h.available_spare, h.available_spare_threshold, h.percentage_used, h.data_units_read, h.data_units_written, h.power_cycles, h.power_on_hours, h.unsafe_shutdowns, h.media_errors, h.error_log_entries
            ),
            SmartSource::Scsi(_) => "{\"type\":\"scsi\"}".into(),
            SmartSource::None => "null".into(),
        };
        let _ = write!(
            s,
            "    {{\"index\":{},\"model\":{},\"serial\":{},\"firmware\":{},\"capacity_bytes\":{},\"bus\":{},\"media\":{},\"health\":{},\"status\":{},\"reasons\":[{}],\"temperature_c\":{},\"temperature_state\":{},\"power_on_hours\":{},\"power_cycles\":{},\"smart\":{}}}",
            r.d.index,
            esc_json(&id.model),
            esc_json(&r.serial),
            esc_json(&id.firmware),
            id.capacity_bytes,
            esc_json(&format!("{:?}", id.bus)),
            esc_json(&format!("{:?}", id.media)),
            r.health.health.map(|h| h.to_string()).unwrap_or_else(|| "null".into()),
            esc_json(status(&r.health)),
            reasons.join(","),
            t.current_c.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
            esc_json(&format!("{:?}", t.state)),
            r.d.drive.power_on_hours.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
            r.d.drive.power_cycles.map(|v| v.to_string()).unwrap_or_else(|| "null".into()),
            smart
        );
        s.push_str(if i + 1 < rs.len() { ",\n" } else { "\n" });
    }
    s.push_str("  ]\n}\n");
    s
}

fn markdown(drives: &[Detected], o: &Options) -> String {
    let mut s = format!("# Disk Vanguard report\n\nGenerated by Disk Vanguard {} at unix time {}.\n\n", env!("CARGO_PKG_VERSION"), o.generated_at);
    s.push_str("| # | Model | Serial | Capacity | Bus | Health | Status | Temp | Power-on |\n|---|---|---|---|---|---|---|---|---|\n");
    let rs = rows(drives, o);
    for r in &rs {
        let id = &r.d.drive.identity;
        let _ = writeln!(
            s,
            "| {} | {} | `{}` | {} | {:?} | {} | {} | {} | {} |",
            r.d.index,
            id.model,
            r.serial,
            size(id.capacity_bytes),
            id.bus,
            r.health.health.map(|h| format!("{h}%")).unwrap_or_else(|| "—".into()),
            status(&r.health),
            r.d.drive.temperature_c.map(|t| format!("{t} °C")).unwrap_or_else(|| "—".into()),
            r.d.drive.power_on_hours.map(|h| format!("{h} h")).unwrap_or_else(|| "—".into()),
        );
    }
    for r in &rs {
        if r.health.reasons.is_empty() {
            continue;
        }
        let _ = writeln!(s, "\n## {}: why the score is {}%\n", r.d.drive.identity.model, r.health.health.unwrap_or(0));
        for x in &r.health.reasons {
            let _ = writeln!(s, "- −{} · {:?} (value {})", x.penalty, x.indicator, x.value);
        }
    }
    s
}

const CSS: &str = "*{box-sizing:border-box}body{margin:0;background:#0b0c0e;color:#e8eaed;font:14px/1.5 ui-sans-serif,system-ui,-apple-system,'Segoe UI',sans-serif;padding:40px 24px}main{max-width:1080px;margin:0 auto}h1{font-weight:600;font-size:28px;margin:0 0 4px}.sub{color:#6d747e;margin:0 0 28px}.card{background:#121418;border:1px solid #23272d;border-radius:8px;margin-bottom:14px}.core{padding:20px}.muted{color:#6d747e}.top{display:flex;gap:22px;align-items:center}.ring{width:96px;height:96px;border-radius:50%;display:grid;place-items:center;font:600 26px ui-monospace,Consolas,monospace}.model{font-size:19px;font-weight:600}.meta{color:#a4aab3;font:12.5px ui-monospace,Consolas,monospace}.pill{display:inline-block;border-radius:4px;padding:2px 10px;font-size:11px;font-weight:600;margin-right:6px}.eyebrow{font-size:12px;font-weight:500;color:#a4aab3;margin:18px 0 8px}table{width:100%;border-collapse:collapse;font:12.5px ui-monospace,Consolas,monospace}td,th{padding:6px 8px;text-align:left;border-bottom:1px solid #23272d}th{color:#6d747e;font-weight:500;font-family:ui-sans-serif,system-ui,sans-serif;text-transform:uppercase;letter-spacing:.08em;font-size:10.5px}.ok{color:#3ec28f}.warn{color:#e2a53b}.crit{color:#e85a6e}footer{color:#6d747e;font-size:12px;margin-top:28px}";

fn color_for(h: Option<u8>) -> (&'static str, &'static str) {
    match h {
        Some(h) if h >= 75 => ("#3ec28f", "ok"),
        Some(h) if h >= 40 => ("#e2a53b", "warn"),
        Some(_) => ("#e85a6e", "crit"),
        None => ("#6d747e", ""),
    }
}

fn html(drives: &[Detected], o: &Options) -> String {
    let mut s = String::with_capacity(16 * 1024);
    let _ = write!(s, "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>Disk Vanguard report</title><style>{CSS}</style></head><body><main>");
    let _ = write!(s, "<h1>Disk Vanguard report</h1><p class=\"sub\">{} drive(s) · generated by Disk Vanguard {} · unix time {}</p>", drives.len(), env!("CARGO_PKG_VERSION"), o.generated_at);
    for r in rows(drives, o) {
        let id = &r.d.drive.identity;
        let (col, cls) = color_for(r.health.health);
        let h = r.health.health.unwrap_or(0);
        let t = evaluate_temp(r.d);
        let tcls = match t.state {
            TempState::Critical => "crit",
            TempState::Warning => "warn",
            _ => "ok",
        };
        let _ = write!(
            s,
            "<section class=\"card\"><div class=\"core\"><div class=\"top\"><div class=\"ring\" style=\"background:conic-gradient({col} {h}%, #22262c 0);\"><div style=\"width:78px;height:78px;border-radius:50%;background:#121418;display:grid;place-items:center\">{}</div></div><div><div class=\"model\">{}</div><div class=\"meta\">S/N {} · FW {} · {} · {:?} · {:?}</div><div style=\"margin-top:8px\"><span class=\"pill {cls}\" style=\"border:1px solid {col}55;background:{col}18\">{}</span><span class=\"pill {tcls}\" style=\"border:1px solid #ffffff22\">{}</span><span class=\"pill\" style=\"border:1px solid #ffffff22;color:#a4aebe\">{}</span></div></div></div>",
            r.health.health.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
            esc_html(&id.model),
            esc_html(&r.serial),
            esc_html(&id.firmware),
            size(id.capacity_bytes),
            id.bus,
            id.media,
            status(&r.health),
            t.current_c.map(|v| format!("{v} °C")).unwrap_or_else(|| "temp —".into()),
            r.d.drive.power_on_hours.map(|v| format!("{v} h powered on")).unwrap_or_default(),
        );
        s.push_str("<div class=\"eyebrow\">Why this score</div>");
        if r.health.reasons.is_empty() {
            s.push_str("<div class=\"ok\">No deductions.</div>");
        } else {
            s.push_str("<table><tr><th>Penalty</th><th>Indicator</th><th>Value</th></tr>");
            for x in &r.health.reasons {
                let _ = write!(s, "<tr><td class=\"warn\">−{}</td><td>{:?}</td><td>{}</td></tr>", x.penalty, x.indicator, x.value);
            }
            s.push_str("</table>");
        }
        match &r.d.drive.smart {
            SmartSource::Ata(sd) => {
                s.push_str("<div class=\"eyebrow\">S.M.A.R.T. attributes</div><table><tr><th>ID</th><th>Attribute</th><th>Cur</th><th>Worst</th><th>Thr</th><th>Raw</th><th>State</th></tr>");
                for a in sd.iter() {
                    let _ = write!(
                        s,
                        "<tr><td>{:02X}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td class=\"{}\">{}</td></tr>",
                        a.id,
                        esc_html(r.d.drive.attribute_name(a.id)),
                        a.current,
                        a.worst,
                        a.threshold.map(|v| v.to_string()).unwrap_or_else(|| "—".into()),
                        match r.d.drive.attribute_raw_text(a) {
                            Some(t) => format!("{} <span class=\"muted\">({})</span>", a.raw48(), esc_html(&t)),
                            None => a.raw48().to_string(),
                        },
                        if a.failing_now() { "crit" } else { "ok" },
                        if a.failing_now() { "FAILING" } else { "ok" }
                    );
                }
                s.push_str("</table>");
            }
            SmartSource::Nvme(hl) => {
                s.push_str("<div class=\"eyebrow\">NVMe health log</div><table>");
                let rows = [
                    ("Critical warning", format!("0x{:02X}", hl.critical_warning)),
                    ("Percentage used", format!("{} %", hl.percentage_used)),
                    ("Available spare", format!("{} % (threshold {} %)", hl.available_spare, hl.available_spare_threshold)),
                    ("Data read", format!("{:.2} TB", hl.bytes_read() as f64 / 1e12)),
                    ("Data written", format!("{:.2} TB", hl.bytes_written() as f64 / 1e12)),
                    ("Power cycles", hl.power_cycles.to_string()),
                    ("Power-on hours", hl.power_on_hours.to_string()),
                    ("Unsafe shutdowns", hl.unsafe_shutdowns.to_string()),
                    ("Media / integrity errors", hl.media_errors.to_string()),
                    ("Error log entries", hl.error_log_entries.to_string()),
                ];
                for (k, v) in rows {
                    let _ = write!(s, "<tr><th style=\"width:40%\">{k}</th><td>{v}</td></tr>");
                }
                s.push_str("</table>");
            }
            _ => {}
        }
        s.push_str("</div></section>");
    }
    s.push_str("<footer>Read-only report. Every command Disk Vanguard sends is checked by a default-deny safety classifier.</footer></main></body></html>\n");
    s
}

/// The data directory of the system-wide monitor on Linux (`StateDirectory=disk-vanguard` in its systemd unit).
pub const SYSTEM_DATA_DIR: &str = "/var/lib/disk-vanguard";

/// Where history files and the monitor's status live: `DVG_DATA` if set; otherwise `%ProgramData%\DiskVanguard` on
/// Windows; [`SYSTEM_DATA_DIR`] when running as root elsewhere (the monitor service, and the desktop app, which always
/// runs as root); and `$XDG_DATA_HOME/disk-vanguard` or `~/.local/share/disk-vanguard` for other users. The CLI, the
/// desktop app and the tray agent share it.
pub fn data_dir() -> std::path::PathBuf {
    if cfg!(test) {
        isolate_data_dir();
    }
    if let Some(d) = ISOLATED.get() {
        return d.clone();
    }
    let var = std::env::var_os;
    let root = !cfg!(windows) && dv_detect::elevated();
    data_dir_from(var("DVG_DATA"), cfg!(windows), var("ProgramData"), root, var("XDG_DATA_HOME"), var("HOME"))
}

static ISOLATED: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

/// Points [`data_dir`] of this process at a temporary folder that does not exist yet. For tests, which must neither
/// read nor change the real history and settings of the machine they run on. The tests of the apps call it where they
/// make their drives.
#[doc(hidden)]
pub fn isolate_data_dir() {
    ISOLATED.get_or_init(|| std::env::temp_dir().join(format!("dvg-test-data-{}", std::process::id())));
}

/// [`data_dir`] from its inputs, so the rules can be tested without touching the environment.
fn data_dir_from(
    dvg: Option<std::ffi::OsString>,
    windows: bool,
    program_data: Option<std::ffi::OsString>,
    root: bool,
    xdg: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> std::path::PathBuf {
    use std::path::PathBuf;
    if let Some(d) = dvg {
        return PathBuf::from(d);
    }
    if windows {
        return program_data.map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData")).join("DiskVanguard");
    }
    if root {
        return PathBuf::from(SYSTEM_DATA_DIR);
    }
    if let Some(x) = xdg {
        return PathBuf::from(x).join("disk-vanguard");
    }
    home.map(|h| PathBuf::from(h).join(".local/share/disk-vanguard")).unwrap_or_else(|| PathBuf::from(SYSTEM_DATA_DIR))
}

/// Let the tray traverse the system directory without listing private history filenames.
pub fn share_readable(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if path.is_dir() { 0o711 } else { 0o644 };
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// The history file of a drive, inside [`data_dir`].
pub fn history_path(d: &Detected) -> std::path::PathBuf {
    data_dir().join(format!("{}.dvh", drive_key(d)))
}

/// Owner adjustments per drive (see `dv_core::adjust`), keyed by [`drive_key`].
pub type Adjustments = std::collections::BTreeMap<String, Vec<dv_core::Adjustment>>;

/// The key a drive's adjustments are stored under: its model and serial, as in its history file name.
pub fn drive_key(d: &Detected) -> String {
    let f = dv_history::file_name(&d.drive.identity.model, &dv_detect::confirmation_token(d));
    let key = f.strip_suffix(".dvh").unwrap_or(&f);
    match d.drive.nvme_nsid {
        Some(n) if n > 1 => format!("{key}.ns{n}"),
        _ => key.to_owned(),
    }
}

/// The adjustments file, `adjustments.txt` in [`data_dir`]: one drive per line, `KEY ID:OFFSET:ENABLED ...`.
pub fn adjustments_path() -> std::path::PathBuf {
    data_dir().join("adjustments.txt")
}

pub fn parse_adjustments(text: &str) -> Adjustments {
    let mut out = Adjustments::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else { continue };
        let list: Vec<dv_core::Adjustment> = parts
            .filter_map(|p| {
                let mut f = p.split(':');
                let key = f.next()?.parse().ok()?;
                let offset = f.next()?.parse().ok()?;
                let enabled = f.next()? != "0";
                Some(dv_core::Adjustment { key, offset, enabled })
            })
            .filter(dv_core::Adjustment::is_active)
            .collect();
        if !list.is_empty() {
            out.insert(key.to_string(), list);
        }
    }
    out
}

pub fn format_adjustments(a: &Adjustments) -> String {
    let mut s = String::from("# Disk Vanguard owner adjustments: KEY ID:OFFSET:ENABLED (ATA attribute id, or 256 for NVMe media errors)\n");
    for (k, list) in a.iter().filter(|(_, l)| l.iter().any(dv_core::Adjustment::is_active)) {
        s.push_str(k);
        for x in list.iter().filter(|x| x.is_active()) {
            let _ = write!(s, " {}:{}:{}", x.key, x.offset, u8::from(x.enabled));
        }
        s.push('\n');
    }
    s
}

fn adjustment_cache() -> &'static std::sync::Mutex<Option<Adjustments>> {
    static C: std::sync::OnceLock<std::sync::Mutex<Option<Adjustments>>> = std::sync::OnceLock::new();
    C.get_or_init(|| std::sync::Mutex::new(None))
}

/// Start a new monitoring cycle with the latest settings saved by the desktop app.
pub fn reload_adjustments() {
    *adjustment_cache().lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

/// The adjustments of one drive, cached between reloads.
pub fn adjustments_for(d: &Detected) -> Vec<dv_core::Adjustment> {
    let mut c = adjustment_cache().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let map = c.get_or_insert_with(|| parse_adjustments(&std::fs::read_to_string(adjustments_path()).unwrap_or_default()));
    map.get(&drive_key(d)).cloned().unwrap_or_default()
}

/// Replaces the adjustments of one drive and saves the file (written to a temporary file, then renamed).
pub fn set_adjustments(d: &Detected, list: Vec<dv_core::Adjustment>) -> std::io::Result<()> {
    let mut c = adjustment_cache().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut map = c.take().unwrap_or_else(|| parse_adjustments(&std::fs::read_to_string(adjustments_path()).unwrap_or_default()));
    let list: Vec<_> = list.into_iter().filter(dv_core::Adjustment::is_active).collect();
    if list.is_empty() {
        map.remove(&drive_key(d));
    } else {
        map.insert(drive_key(d), list);
    }
    let text = format_adjustments(&map);
    let path = adjustments_path();
    std::fs::create_dir_all(data_dir())?;
    write_private(&path, &text)?;
    *c = Some(map);
    Ok(())
}

/// Replaces a file in the data folder, readable only by its owner on Unix (written to a temporary file, then renamed).
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = path.with_extension(format!("{}.{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let mut opts = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let mut file = opts.create_new(true).write(true).open(&tmp)?;
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

/// Health of `d` with the owner's adjustments applied. Every health figure the CLI, the monitor and the desktop app
/// show goes through here.
pub fn assess_adjusted(d: &Detected) -> HealthReport {
    let adj = adjustments_for(d);
    if adj.is_empty() {
        return assess(&d.drive, &HealthParams::default());
    }
    let mut drive = d.drive.clone();
    drive.smart = dv_core::adjust::apply(&drive.smart, &adj);
    assess(&drive, &HealthParams::default())
}

/// Temperature of `d` against the owner's own limits when set, otherwise the drive's.
pub fn evaluate_temp(d: &Detected) -> dv_core::TempReport {
    let base = dv_core::temp::limits_for(&d.drive);
    dv_core::evaluate_temperature_with(&d.drive, dv_core::adjust::temp_limits(&adjustments_for(d), base))
}

/// Lifetime bytes (read, written) a SATA SSD reports in its vendor attributes, when the unit is known.
fn ata_traffic(d: &Detected) -> (Option<u128>, Option<u128>) {
    let SmartSource::Ata(s) = &d.drive.smart else { return (None, None) };
    let id = &d.drive.identity;
    let ssd = d.drive.is_ssd();
    let pick = |ids: &[u8]| ids.iter().find_map(|i| s.get(*i).and_then(|a| dv_core::rawfmt::lifetime_bytes(&id.model, ssd, *i, &a.raw)));
    (pick(&[242, 234]), pick(&[241, 246, 233, 249]))
}

/// The attribute history file of a drive, inside [`data_dir`].
pub fn attr_history_path(d: &Detected) -> std::path::PathBuf {
    data_dir().join(format!("{}.dva", drive_key(d)))
}

/// NVMe health-log fields as numbered in the attribute history (sensors follow as 17 + sensor number).
pub const NVME_FIELDS: [&str; 17] = [
    "Critical warning",
    "Composite temperature",
    "Available spare",
    "Available spare threshold",
    "Percentage used",
    "Data units read",
    "Data units written",
    "Host read commands",
    "Host write commands",
    "Controller busy time",
    "Power cycles",
    "Power on hours",
    "Unsafe shutdowns",
    "Media and data integrity errors",
    "Error information log entries",
    "Warning temperature time",
    "Critical temperature time",
];

/// Every attribute of `d` at `time_s`, for the attribute history. `None` when the drive reports none.
pub fn attr_snapshot(d: &Detected, time_s: u64) -> Option<dv_history::AttrSnapshot> {
    use dv_history::{AttrKind, AttrSnapshot, AttrValue};
    let sat = |v: u128| u64::try_from(v).unwrap_or(u64::MAX);
    let (kind, values): (AttrKind, Vec<AttrValue>) = match &d.drive.smart {
        SmartSource::Ata(s) => (AttrKind::Ata, s.iter().map(|a| AttrValue { id: a.id, current: a.current, raw: a.raw48() }).collect()),
        SmartSource::Nvme(h) => {
            let fields = [
                u64::from(h.critical_warning),
                h.temperature_c().map_or(0, |c| u64::try_from(c).unwrap_or(0)),
                u64::from(h.available_spare),
                u64::from(h.available_spare_threshold),
                u64::from(h.percentage_used),
                sat(h.data_units_read),
                sat(h.data_units_written),
                sat(h.host_read_commands),
                sat(h.host_write_commands),
                sat(h.controller_busy_minutes),
                sat(h.power_cycles),
                sat(h.power_on_hours),
                sat(h.unsafe_shutdowns),
                sat(h.media_errors),
                sat(h.error_log_entries),
                u64::from(h.warning_temp_minutes),
                u64::from(h.critical_temp_minutes),
            ];
            let mut v: Vec<AttrValue> = fields.iter().enumerate().map(|(i, x)| AttrValue { id: i as u8 + 1, current: 0, raw: *x }).collect();
            for (i, k) in h.temp_sensors_k.iter().enumerate().filter(|(_, k)| **k != 0) {
                v.push(AttrValue { id: 18 + i as u8, current: 0, raw: u64::from(*k).saturating_sub(273) });
            }
            (AttrKind::Nvme, v)
        }
        _ => return None,
    };
    (!values.is_empty()).then_some(AttrSnapshot { seq: 0, time_s, kind, values })
}

/// Appends one attribute snapshot of `d` to its attribute history.
pub fn record_attributes(d: &Detected, time_s: u64) -> std::io::Result<()> {
    let Some(s) = attr_snapshot(d, time_s) else { return Ok(()) };
    let mut ring = dv_history::AttrRing::open(&attr_history_path(d), dv_history::ATTR_CAPACITY)?;
    ring.append(s)?;
    ring.sync()
}

/// The health fields a SCSI/SAS drive reports, named and formatted for display ("-" where the drive reports none).
pub fn scsi_rows(s: &dv_core::ScsiHealth) -> [(&'static str, String); 9] {
    let num = |v: Option<u64>| v.map(|v| v.to_string()).unwrap_or_else(|| "-".into());
    let temp = |v: Option<i16>| v.map(|c| format!("{c} °C")).unwrap_or_else(|| "-".into());
    let exception = match (s.ie_asc, s.ie_ascq) {
        (None, _) => "-".to_string(),
        (Some(0), _) => "none".into(),
        (Some(0x5D), _) => "failure predicted".into(),
        (Some(0x0B), _) => "warning".into(),
        (Some(asc), q) => format!("ASC 0x{asc:02X}, ASCQ 0x{:02X}", q.unwrap_or(0)),
    };
    [
        ("Informational exception", exception),
        ("Uncorrected read errors", num(s.uncorrected_read)),
        ("Uncorrected write errors", num(s.uncorrected_write)),
        ("Uncorrected verify errors", num(s.uncorrected_verify)),
        ("Endurance used", s.percent_used.map(|p| format!("{p} %")).unwrap_or_else(|| "-".into())),
        ("Temperature", temp(s.temperature_c)),
        ("Reference temperature", temp(s.reference_temperature_c)),
        ("Power-on hours", num(s.power_on_hours)),
        ("Start/stop cycles", num(s.start_stop_cycles)),
    ]
}

/// Problem counter tracked over time: reallocated + pending + offline uncorrectable (ATA), media errors (NVMe),
/// uncorrected errors (SCSI).
pub fn problems(d: &dv_core::Drive) -> u32 {
    let v: u64 = match &d.smart {
        SmartSource::Ata(s) => [5u8, 197, 198].iter().filter_map(|id| s.get(*id)).map(|a| a.raw48() & 0xFFFF_FFFF).sum(),
        SmartSource::Nvme(h) => u64::try_from(h.media_errors).unwrap_or(u64::MAX),
        SmartSource::Scsi(s) => [s.uncorrected_read, s.uncorrected_write, s.uncorrected_verify].into_iter().flatten().fold(0, u64::saturating_add),
        SmartSource::None => 0,
    };
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// One history sample of a drive, taken at `time_s` (Unix seconds).
pub fn history_record(d: &Detected, r: &HealthReport, time_s: u64) -> dv_history::Record {
    let mb = |b: u128| u64::try_from(b / 1_000_000).unwrap_or(u64::MAX);
    let (read_mb, written_mb) = match &d.drive.smart {
        SmartSource::Nvme(h) => (mb(h.bytes_read()), mb(h.bytes_written())),
        SmartSource::Ata(_) => {
            let (r, w) = ata_traffic(d);
            (r.map_or(0, mb), w.map_or(0, mb))
        }
        _ => (0, 0),
    };
    dv_history::Record {
        seq: 0,
        time_s,
        health: r.health,
        status: match r.status() {
            Some(Status::Good) => 0,
            Some(Status::Warning) => 1,
            Some(Status::Critical) => 2,
            None => 3,
        },
        temp_c: d.drive.temperature_c,
        power_on_hours: d.drive.power_on_hours.map(|h| u32::try_from(h).unwrap_or(u32::MAX)).unwrap_or(0),
        read_mb,
        written_mb,
        problems: problems(&d.drive),
    }
}

/// A drive's line in the monitor's status snapshot.
pub fn drive_status(d: &Detected, r: &HealthReport, t: &dv_core::TempReport, events: Vec<String>) -> status::DriveStatus {
    status::DriveStatus {
        index: d.index,
        model: d.drive.identity.model.clone(),
        // Keep the v1 field name for older tray agents. Only a stable comparison key is needed.
        serial: if d.drive.identity.serial.trim().is_empty() {
            format!("disk-{:016x}-{}", d.drive.id.0, d.index)
        } else {
            format!("disk-{:016x}", d.drive.id.0)
        },
        health: r.health,
        condition: r.status().into(),
        temp_c: d.drive.temperature_c,
        temp_state: t.state.into(),
        problems: problems(&d.drive),
        events,
        asleep: false,
        slot: d.slot,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_core::{BusKind, Drive, Identity, MediaKind};

    fn sample() -> Vec<Detected> {
        let id = Identity { model: "Test <SSD>".into(), serial: "SN\"1".into(), firmware: "1.0".into(), capacity_bytes: 500_000_000_000, bus: BusKind::Nvme, media: MediaKind::Nvme, rpm: None, trim: None };
        vec![Detected { index: 0, path: "test".into(), via: "fixture", drive: Drive::new(id, SmartSource::None), notes: vec![], slot: 0 }]
    }

    #[test]
    fn another_namespace_cannot_share_history_or_alert_identity() {
        let mut a = sample().remove(0);
        let legacy = history_path(&a);
        a.drive.set_namespace(Some(1), 32 << 20);
        let mut b = a.clone();
        b.drive.set_namespace(Some(2), 64 << 20);
        assert_eq!(history_path(&a), legacy);
        assert_ne!(history_path(&a), history_path(&b));
        assert_ne!(a.drive.id, b.drive.id);
        assert_eq!(b.drive.identity.capacity_bytes, 64 << 20);
    }

    #[test]
    fn identical_models_without_serials_have_separate_history() {
        let mut disks = sample();
        let a = &mut disks[0];
        a.drive.identity.serial.clear();
        let mut b = a.clone();
        b.index += 1;
        assert_ne!(history_path(a), history_path(&b));
        assert_ne!(attr_history_path(a), attr_history_path(&b));
    }

    #[test]
    fn public_snapshot_omits_hardware_serial() {
        let d = &sample()[0];
        let status = drive_status(d, &assess_adjusted(d), &evaluate_temp(d), vec![]);
        assert!(!status.serial.contains(&d.drive.identity.serial));
        assert!(status.serial.starts_with("disk-"));
    }

    #[test]
    fn html_escapes_and_is_self_contained() {
        let h = render(&sample(), Format::Html, &Options::default());
        assert!(h.contains("Test &lt;SSD&gt;"));
        assert!(!h.contains("<script"));
        assert!(!h.contains("http://") && !h.contains("https://"), "no external assets");
    }

    #[test]
    fn json_escapes_and_redacts() {
        let j = render(&sample(), Format::Json, &Options { redact_serials: true, generated_at: 1 });
        assert!(j.contains("\"model\":\"Test <SSD>\""));
        assert!(!j.contains("SN\\\"1"));
        assert!(j.contains("\"serial\":\"****"));
        assert!(j.contains("\"health\":null"));
    }

    #[test]
    fn format_parsing() {
        assert_eq!(Format::parse("MD"), Some(Format::Markdown));
        assert_eq!(Format::parse("xml"), None);
        assert_eq!(redact("A"), redact("A"));
        assert_ne!(redact("A"), redact("B"));
    }

    #[test]
    fn tests_do_not_see_the_real_data_folder() {
        assert!(data_dir().starts_with(std::env::temp_dir()) && !data_dir().exists(), "{}", data_dir().display());
    }

    #[test]
    fn data_dir_rules() {
        let o = |s: &str| Some(std::ffi::OsString::from(s));
        let p = std::path::PathBuf::from;
        assert_eq!(data_dir_from(o("/x"), false, None, true, o("/xdg"), o("/home/u")), p("/x"));
        assert_eq!(data_dir_from(None, true, o(r"D:\PD"), false, None, None), p(r"D:\PD").join("DiskVanguard"));
        // Root (the monitor service) uses the system directory even when HOME or XDG_DATA_HOME is set.
        assert_eq!(data_dir_from(None, false, None, true, o("/xdg"), o("/root")), p(SYSTEM_DATA_DIR));
        assert_eq!(data_dir_from(None, false, None, false, o("/xdg"), o("/home/u")), p("/xdg").join("disk-vanguard"));
        assert_eq!(data_dir_from(None, false, None, false, None, o("/home/u")), p("/home/u").join(".local/share/disk-vanguard"));
        assert_eq!(data_dir_from(None, false, None, false, None, None), p(SYSTEM_DATA_DIR));
    }

    #[test]
    fn adjustments_round_trip_and_drop_inactive_entries() {
        let text = "# comment\nWDC_X_SN1 5:8:1 197:0:0 9:0:1\nEMPTY_SN2 5:0:1\n";
        let a = parse_adjustments(text);
        assert_eq!(a.len(), 1);
        assert_eq!(a["WDC_X_SN1"], [dv_core::Adjustment { key: 5, offset: 8, enabled: true }, dv_core::Adjustment { key: 197, offset: 0, enabled: false }]);
        assert_eq!(parse_adjustments(&format_adjustments(&a)), a);
    }
}
