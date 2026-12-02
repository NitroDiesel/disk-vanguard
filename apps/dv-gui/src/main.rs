//! Disk Vanguard desktop application (egui). A thin view over the same engine as `dvg`: detection runs on a
//! background thread, long tests stream progress, and the UI repaints only when something changes.
#![windows_subsystem = "windows"]

mod capture;
mod soft;
mod theme;
mod views;

use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dv_detect::Detected;

/// Which page of the selected drive is shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Overview,
    Temperature,
    Smart,
    Info,
    Performance,
    Alerts,
    Tests,
    History,
}

impl Tab {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "overview" => Tab::Overview,
            "temperature" => Tab::Temperature,
            "smart" => Tab::Smart,
            "info" | "information" => Tab::Info,
            "performance" => Tab::Performance,
            "alerts" => Tab::Alerts,
            "tests" => Tab::Tests,
            "history" => Tab::History,
            _ => return None,
        })
    }
}

/// State of a running or finished read test.
#[derive(Default, Debug)]
pub struct TestState {
    pub running: bool,
    pub kind: &'static str,
    pub done: u64,
    pub total: u64,
    /// Latency bucket per scanned block, in scan order (bounded: at most `MAP_CELLS`).
    pub map: Vec<u8>,
    pub report: Option<dv_tests::SurfaceReport>,
    pub bench: Option<(dv_tests::BenchResult, dv_tests::BenchResult)>,
    pub error: Option<String>,
    pub cancel: bool,
}

pub const MAP_CELLS: usize = 4096;

/// State of the volume (file-level) benchmark.
#[derive(Default, Debug)]
pub struct FsBench {
    pub running: bool,
    pub stage: String,
    pub results: Vec<dv_tests::filebench::ProfileResult>,
    pub error: Option<String>,
    pub cancel: bool,
}

/// One rescan: drives, per-host NAS errors, mounted volumes.
/// One scan: drives, per-host errors, volumes, and the PCIe link of each drive that has one (index, negotiated,
/// supported).
type Scan = (Vec<Detected>, Vec<String>, Vec<dv_detect::Volume>, Vec<(u32, String, String)>);

#[derive(Debug)]
pub struct App {
    drives: Vec<Detected>,
    loading: Option<Receiver<Scan>>,
    /// Mounted volumes for the partitions list.
    pub volumes: Vec<dv_detect::Volume>,
    /// Dark palette (saved in the settings file).
    pub dark: bool,
    /// Selected ATA attribute id on the S.M.A.R.T. page.
    pub smart_sel: Option<u8>,
    /// Temperature chart: 0 recent samples, 1 daily average, 2 daily maximum, 3 daily minimum.
    pub temp_chart: u8,
    /// History of the attribute selected on the S.M.A.R.T. page: (drive and scan, attribute id, (time, normalized,
    /// raw) per sample). Loaded on selection and after each scan, then dropped with the next selection.
    pub attr_cache: Option<(String, u8, Vec<AttrPoint>)>,
    /// Chart the normalized value instead of the raw value (ATA).
    pub attr_normalized: bool,
    /// PCIe link per drive index from the last scan: (index, negotiated, highest supported).
    pub links: Vec<(u32, String, String)>,
    /// Volume shown instead of the disk pages, after a click on its card.
    pub volume_sel: Option<usize>,
    /// Alert delivery (saved in the settings file): on/off, webhook URL, command.
    pub alerts: AlertConfig,
    /// Outcome of the last test alert.
    pub alert_msg: Arc<Mutex<Option<String>>>,
    /// How often the drives are read again while the app is open (`refresh_minutes` in the settings file).
    refresh_every: std::time::Duration,
    last_scan: Option<Instant>,
    /// Local wall-clock time of the last scan, formatted once for the status bar.
    pub last_scan_text: String,
    /// Per-disk comments shown on the Overview page, keyed by device id; loaded from the settings file on first use.
    pub comments: std::collections::HashMap<u64, String>,
    selected: usize,
    tab: Tab,
    test: Arc<Mutex<TestState>>,
    history: Option<(usize, Vec<dv_history::Record>)>,
    /// Test to start once drives are known (`--run quick|full|bench`, used for demos and screenshots).
    pending_run: Option<&'static str>,
    capture: Option<capture::Capture>,
    /// Start of the entry animation (reset when the selected drive or page changes).
    pub anim_start: Instant,
    /// Self-test confirmation dialog: (drive index, test, typed serial).
    pub confirm: Option<(u32, dv_detect::SelfTest, String)>,
    /// Last self-test message (status or result), written by a worker thread.
    pub selftest_msg: Arc<Mutex<Option<String>>>,
    /// Outcome of the last report export.
    pub exported: Option<String>,
    pending_confirm: Option<dv_detect::SelfTest>,
    pub fsb: Arc<Mutex<FsBench>>,
    /// Volume benchmark settings: target folder, include writes, 1 GiB (else 256 MiB) test file.
    pub fs_dir: String,
    pub fs_write: bool,
    pub fs_large: bool,
    pub fs_preset: dv_tests::filebench::Preset,
    /// Run a mixed R70/W30 test after reads and writes.
    pub fs_mix: bool,
    /// Best of N runs per profile.
    pub fs_runs: u32,
    /// NAS / Linux hosts read over SSH on every rescan (saved in the user's config folder).
    pub remotes: Vec<RemoteHost>,
    /// Per-host problems from the last rescan ("host: reason").
    pub remote_errors: Vec<String>,
    /// "Add NAS host" input.
    pub new_host: String,
    pub new_sudo: bool,
    pub repair: Arc<Mutex<RepairState>>,
    /// Selected repair mode: 0 repair, 1 refresh, 2 overwrite.
    pub repair_mode: usize,
    /// Repair confirmation dialog: (drive index, mode, typed serial, "I understand the data is destroyed" ticked).
    pub repair_confirm: Option<(u32, usize, String, bool)>,
}

/// State of a running or finished surface repair / refresh / overwrite.
#[derive(Default, Debug)]
pub struct RepairState {
    pub running: bool,
    pub mode: &'static str,
    pub done: u64,
    pub total: u64,
    pub report: Option<dv_tests::repair::Report>,
    pub error: Option<String>,
    pub cancel: bool,
}

/// A NAS or Linux server reached with the user's SSH configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteHost {
    pub target: String,
    pub sudo: bool,
}

/// `%APPDATA%\DiskVanguard\nas-hosts.txt`, or `$XDG_CONFIG_HOME/disk-vanguard/nas-hosts.txt` (`~/.config/...`).
fn remotes_file() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    if cfg!(windows) {
        std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("DiskVanguard").join("nas-hosts.txt"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|c| c.join("disk-vanguard").join("nas-hosts.txt"))
    }
}

/// `key=value` from `settings.txt` next to the host list.
pub fn load_setting(key: &str) -> Option<String> {
    let p = remotes_file()?.with_file_name("settings.txt");
    std::fs::read_to_string(p).ok()?.lines().find_map(|l| l.split_once('=').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim().to_string()))
}

/// Writes one `key=value`, keeping the other settings.
pub fn save_setting(key: &str, value: &str) {
    let Some(p) = remotes_file().map(|f| f.with_file_name("settings.txt")) else { return };
    let old = std::fs::read_to_string(&p).unwrap_or_default();
    let mut lines: Vec<String> = old.lines().filter(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != key)).map(String::from).collect();
    lines.push(format!("{key}={value}"));
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(&p, lines.join("
") + "
");
}

/// One host per line: `target` or `target sudo`. Lines that are not valid targets are ignored.
pub fn load_remotes() -> Vec<RemoteHost> {
    let Some(text) = remotes_file().and_then(|p| std::fs::read_to_string(p).ok()) else { return Vec::new() };
    text.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let target = it.next()?.to_string();
            let sudo = it.next() == Some("sudo");
            dv_compat::remote::Remote::new(&target, sudo).ok().map(|_| RemoteHost { target, sudo })
        })
        .take(32)
        .collect()
}

pub fn save_remotes(r: &[RemoteHost]) -> Result<(), String> {
    let p = remotes_file().ok_or("no config folder")?;
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let text: String = r.iter().map(|h| if h.sudo { format!("{} sudo\n", h.target) } else { format!("{}\n", h.target) }).collect();
    std::fs::write(&p, text).map_err(|e| e.to_string())
}

impl App {
    fn new(ctx: &egui::Context, tab: Tab, selected: usize, pending_run: Option<&'static str>, capture: Option<capture::Capture>, pending_confirm: Option<dv_detect::SelfTest>, dark: bool) -> Self {
        theme::apply(ctx, dark);
        let mut app = Self {
            drives: Vec::new(),
            loading: None,
            volumes: Vec::new(),
            dark,
            smart_sel: None,
            temp_chart: 0,
            attr_cache: None,
            attr_normalized: false,
            links: Vec::new(),
            volume_sel: None,
            alerts: AlertConfig::load(),
            alert_msg: Arc::new(Mutex::new(None)),
            refresh_every: std::time::Duration::from_secs(60 * load_setting("refresh_minutes").and_then(|m| m.parse::<u64>().ok()).unwrap_or(5).clamp(1, 1440)),
            last_scan: None,
            last_scan_text: String::new(),
            comments: std::collections::HashMap::new(),
            selected,
            tab,
            test: Arc::new(Mutex::new(TestState::default())),
            history: None,
            pending_run,
            capture,
            anim_start: Instant::now(),
            confirm: None,
            selftest_msg: Arc::new(Mutex::new(None)),
            exported: None,
            pending_confirm,
            fsb: Arc::new(Mutex::new(FsBench::default())),
            fs_dir: views::TEMP_TOKEN.into(),
            fs_write: true,
            fs_large: false,
            fs_preset: dv_tests::filebench::Preset::Standard,
            fs_mix: false,
            fs_runs: 1,
            remotes: load_remotes(),
            remote_errors: Vec::new(),
            new_host: String::new(),
            new_sudo: false,
            repair: Arc::new(Mutex::new(RepairState::default())),
            repair_mode: 0,
            repair_confirm: None,
        };
        app.refresh(ctx);
        app
    }

    /// Detects local drives and RAID members, then reads every configured NAS host, on a worker thread.
    fn refresh(&mut self, ctx: &egui::Context) {
        if self.loading.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let remotes = self.remotes.clone();
        let alerts = self.alerts.clone();
        std::thread::spawn(move || {
            let mut drives = dv_detect::detect_all();
            let mut errors = Vec::new();
            for (i, h) in remotes.iter().enumerate() {
                match dv_detect::detect_remote(&h.target, h.sudo, i as u32) {
                    Ok(v) => drives.extend(v),
                    Err(e) => errors.push(format!("{}: {e}", h.target)),
                }
            }
            record_history(&drives, &alerts);
            let links = drives.iter().filter(|d| d.via != "ssh").filter_map(|d| dv_detect::pcie_link(d).map(|(c, m)| (d.index, c, m))).collect();
            let _ = tx.send((drives, errors, dv_detect::volumes(), links));
            ctx.request_repaint();
        });
        self.loading = Some(rx);
    }

    fn poll_loading(&mut self) {
        if let Some(rx) = &self.loading
            && let Ok((d, errors, vols, links)) = rx.try_recv() {
                self.remote_errors = errors;
                self.volumes = vols;
                self.links = links;
                self.drives = d;
                self.loading = None;
                self.last_scan = Some(Instant::now());
                self.last_scan_text = views::local_now_text();
                self.selected = self.selected.min(self.drives.len().saturating_sub(1));
                self.history = None;
                self.anim_start = Instant::now();
            }
    }
}

/// Shortest gap between two history samples of one drive written by the desktop app. `dvg watch` may write to the
/// same files; the gap keeps the two from crowding the ring.
const HISTORY_GAP_S: u64 = 240;

/// One sample of an attribute: (time, normalized value, raw value).
pub type AttrPoint = (u64, u8, u64);

/// Where alerts go when a drive gets worse.
#[derive(Clone, Debug, Default)]
pub struct AlertConfig {
    pub enabled: bool,
    pub webhook: String,
    pub command: String,
}

impl AlertConfig {
    fn load() -> Self {
        Self {
            enabled: load_setting("alerts").as_deref() == Some("on"),
            webhook: load_setting("alert_webhook").unwrap_or_default(),
            command: load_setting("alert_command").unwrap_or_default(),
        }
    }

    pub fn save(&self) {
        save_setting("alerts", if self.enabled { "on" } else { "off" });
        save_setting("alert_webhook", self.webhook.trim());
        save_setting("alert_command", self.command.trim());
    }

    /// Sends `events` for drive `d` to every configured destination. Returns the problems, if any.
    pub fn send(&self, d: &dv_detect::Detected, health: Option<u8>, events: &[String]) -> Vec<String> {
        let mut errors = Vec::new();
        let id = &d.drive.identity;
        if !self.webhook.trim().is_empty() {
            let json = dv_report::notify::payload(&id.model, &id.serial, d.index, health, d.drive.temperature_c, events);
            let plain = format!("Drive {} {}: {}", d.index, id.model, events.join("; "));
            if let Err(e) = dv_report::notify::webhook(self.webhook.trim(), &plain, &json) {
                errors.push(format!("webhook: {e}"));
            }
        }
        if !self.command.trim().is_empty()
            && let Err(e) = dv_report::notify::run_command(self.command.trim(), d.index, &id.model, &id.serial, events)
        {
            errors.push(format!("command: {e}"));
        }
        errors
    }
}

/// Appends one history sample per drive, so the charts fill while the app is open, and sends alerts for drives that
/// got worse since their previous sample.
fn record_history(drives: &[dv_detect::Detected], alerts: &AlertConfig) {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    if std::fs::create_dir_all(dv_report::data_dir()).is_err() {
        return;
    }
    for d in drives {
        // A disk without a serial, or a remote disk that could not be read, would get a bogus history file.
        if d.drive.identity.serial.trim().is_empty() || (d.via == "ssh" && !d.notes.is_empty()) {
            continue;
        }
        let Ok(mut ring) = dv_history::Ring::open(&dv_report::history_path(d), dv_history::DEFAULT_CAPACITY) else { continue };
        if ring.last().ok().flatten().is_some_and(|l| now.saturating_sub(l.time_s) < HISTORY_GAP_S) {
            continue;
        }
        let r = dv_report::assess_adjusted(d);
        let prev = ring.last().ok().flatten();
        let cur = dv_report::history_record(d, &r, now);
        let _ = ring.append(cur).and_then(|_| ring.sync());
        let _ = dv_report::record_attributes(d, now);
        if alerts.enabled
            && let Some(p) = prev
        {
            let events = dv_report::notify::changes(&p, &cur, dv_report::evaluate_temp(d).state);
            if !events.is_empty() {
                for e in alerts.send(d, r.health, &events) {
                    eprintln!("alert: {e}");
                }
            }
        }
    }
}

impl soft::AppUi for App {
    fn ui(&mut self, ui: &mut egui::Ui) {
        self.poll_loading();
        let ctx = ui.ctx().clone();
        // Read the drives again on a timer, as a monitor should. Documentation captures stay on one scan.
        if let (None, Some(t), None) = (&self.loading, self.last_scan, &self.capture) {
            match self.refresh_every.checked_sub(t.elapsed()) {
                Some(left) if !left.is_zero() => ctx.request_repaint_after(left),
                _ => self.refresh(&ctx),
            }
        }
        if let (Some(kind), false) = (self.pending_run, self.drives.is_empty()) {
            self.pending_run = None;
            if kind == "fsbench" {
                views::start_fsbench(self, &ctx);
            } else if let Some(index) = self.drives.get(self.selected).map(|d| d.index) {
                views::start_test(self, &ctx, index, kind);
            }
        }
        if let (Some(test), false) = (self.pending_confirm, self.drives.is_empty()) {
            self.pending_confirm = None;
            if let Some(index) = self.drives.get(self.selected).map(|d| d.index) {
                self.confirm = Some((index, test, String::new()));
            }
        }
        views::menu_bar(self, ui, &ctx);
        views::toolbar(self, ui, &ctx);
        if let Some(c) = self.capture.as_mut() {
            c.tick(&ctx);
        }
        views::status_bar(self, ui);
        views::drive_list(self, ui);
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::p().window).inner_margin(egui::Margin { left: 6, right: 6, top: 6, bottom: 4 })).show(ui, |ui| views::main(self, ui, &ctx));
        views::confirm_dialog(self, &ctx);
        views::repair_dialog(self, &ctx);
    }
}

/// Restarts the app with Administrator (Windows) or root (Linux) rights through the system prompt, then exits this
/// unprivileged copy. Never returns.
#[cfg(windows)]
fn restart_elevated(args: &[String]) -> ! {
    // Windows command-line quoting: wrap arguments that need it, escape embedded quotes.
    let params: Vec<String> = args[1..]
        .iter()
        .map(|a| if a.is_empty() || a.contains([' ', '\t', '"']) { format!("\"{}\"", a.replace('"', "\\\"")) } else { a.clone() })
        .collect();
    if let Ok(exe) = std::env::current_exe() {
        // When the prompt is declined there is nothing to show: the app simply does not start.
        dv_win::elevation::relaunch_elevated(&exe, &params.join(" "));
    }
    std::process::exit(0)
}

/// Restarts the app as root through polkit (`pkexec`, the password prompt GParted uses) and exits with its status.
/// `pkexec` clears the environment, so the display variables are passed on through `env`. Never returns.
#[cfg(target_os = "linux")]
fn restart_elevated(args: &[String]) -> ! {
    let Ok(exe) = std::env::current_exe() else { std::process::exit(1) };
    let mut vars: Vec<String> = ["DISPLAY", "XAUTHORITY", "WAYLAND_DISPLAY", "XDG_RUNTIME_DIR", "XDG_SESSION_TYPE", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| format!("{k}={v}")))
        .collect();
    // Without XAUTHORITY, X11 looks in ~/.Xauthority, and root's home is not the user's.
    if std::env::var_os("XAUTHORITY").is_none()
        && let Some(home) = std::env::var_os("HOME")
    {
        let xa = std::path::Path::new(&home).join(".Xauthority");
        if xa.exists() {
            vars.push(format!("XAUTHORITY={}", xa.display()));
        }
    }
    match std::process::Command::new("pkexec").arg("env").args(&vars).arg(&exe).args(&args[1..]).status() {
        // 126: the prompt was dismissed; 127: not authorized. Either way the app does not start.
        Ok(s) => std::process::exit(s.code().unwrap_or(1)),
        Err(_) => {
            eprintln!("Disk Vanguard needs root rights. Install polkit (pkexec), or start it with: sudo {}", exe.display());
            std::process::exit(1)
        }
    }
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    // Disk Vanguard always runs with full rights: S.M.A.R.T. and raw disk access need them. Without them it restarts
    // through the system prompt (UAC on Windows, polkit's pkexec on Linux) and this copy exits; if the prompt is
    // declined, the app does not start. Off-screen documentation captures (`--screenshot`) render once and close, so
    // they skip this.
    #[cfg(any(windows, target_os = "linux"))]
    if !args.iter().any(|a| a == "--screenshot") && !dv_detect::elevated() {
        restart_elevated(&args);
    }
    let tab = args.iter().position(|a| a == "--tab").and_then(|i| args.get(i + 1)).and_then(|s| Tab::parse(s)).unwrap_or(Tab::Overview);
    let selected = args.iter().position(|a| a == "--select").and_then(|i| args.get(i + 1)).and_then(|s| s.parse().ok()).unwrap_or(0);
    let run = args.iter().position(|a| a == "--run").and_then(|i| args.get(i + 1)).and_then(|s| match s.as_str() {
        "quick" => Some("quick"),
        "full" => Some("full"),
        "bench" => Some("bench"),
        "fsbench" => Some("fsbench"),
        _ => None,
    });
    // Opens the self-test confirmation dialog (nothing is sent until the serial is typed); used for documentation.
    let confirm = args.iter().position(|a| a == "--confirm").and_then(|i| args.get(i + 1)).and_then(|s| dv_detect::SelfTest::parse(s));
    views::REDACT.store(args.iter().any(|a| a == "--redact"), std::sync::atomic::Ordering::Relaxed);
    let capture = capture::Capture::from_args(&args);
    // `--height H` makes documentation captures taller than the default window.
    let height = args.iter().position(|a| a == "--height").and_then(|i| args.get(i + 1)).and_then(|s| s.parse::<f32>().ok()).unwrap_or(800.0).clamp(560.0, 2000.0);
    let options = soft::Options {
        title: "Disk Vanguard".into(),
        size: [1280.0, height],
        min_size: [900.0, 560.0],
        // Documentation captures render off-screen and without focus, so they never disturb the desktop.
        offscreen: capture.is_some(),
    };
    let dark = match args.iter().position(|a| a == "--theme").and_then(|i| args.get(i + 1)).map(String::as_str) {
        Some("dark") => true,
        Some("light") => false,
        _ => load_setting("theme").as_deref() == Some("dark"),
    };
    let volume = args.iter().position(|a| a == "--volume").and_then(|i| args.get(i + 1)).and_then(|s| s.parse::<usize>().ok());
    // `--field N` selects row N (NVMe) or attribute N (ATA) on the S.M.A.R.T. page, for captures.
    let field = args.iter().position(|a| a == "--field").and_then(|i| args.get(i + 1)).and_then(|s| s.parse::<u8>().ok());
    soft::run(options, move |ctx| {
        let mut app = App::new(ctx, tab, selected, run, capture, confirm, dark);
        app.volume_sel = volume;
        app.smart_sel = field;
        app
    })
}
