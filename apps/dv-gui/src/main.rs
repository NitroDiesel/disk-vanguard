//! Disk Vanguard desktop application (egui). A thin view over the same engine as `dvg`: detection runs on a
//! background thread, long tests stream progress, and the UI repaints only when something changes.
#![windows_subsystem = "windows"]

mod capture;
mod soft;
mod tabs;
mod theme;
mod views;

use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dv_detect::Detected;
use dv_report::monitor::SleepingDisks;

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
    /// The disk the test runs or ran on ("Disk 0 · Model"): results stay on screen when another disk is selected.
    pub disk: String,
    pub kind: &'static str,
    pub done: u64,
    pub total: u64,
    /// Worst latency per disk region. None means no block in the region was sampled.
    pub map: Vec<Option<u8>>,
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

/// The result of one scan.
#[derive(Debug)]
struct Scan {
    drives: Vec<Detected>,
    /// NAS hosts that could not be read ("host: reason").
    errors: Vec<String>,
    volumes: Vec<dv_detect::Volume>,
    /// PCIe link of each drive that has one: (index, negotiated, highest supported).
    links: Vec<(u32, String, String)>,
    /// The background monitor samples at least one of the drives.
    monitored: bool,
    /// Drives that got worse since the scan before.
    worse: Vec<Worse>,
}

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
    /// Alert delivery. All but the webhook URL is saved in the settings file.
    pub alerts: AlertConfig,
    /// The background monitor watches these drives too, so a shared destination gets every alert twice.
    pub monitored: bool,
    /// What the background monitor does with sleeping disks. Shared with it through the data folder.
    pub sleeping_disks: SleepingDisks,
    /// Why the last change to the settings could not be saved.
    pub settings_error: Option<String>,
    /// Outcome of the last test alert.
    pub alert_msg: Arc<Mutex<Option<String>>>,
    /// How often the drives are read again while the app is open (`refresh_minutes` in the settings file).
    refresh_every: std::time::Duration,
    last_scan: Option<Instant>,
    /// The previous sample of every drive, which alerts compare against.
    watched: Arc<Mutex<Watched>>,
    /// When closing was first asked for while a repair or volume benchmark was still running.
    closing: Option<Instant>,
    /// Local wall-clock time of the last scan, formatted once for the status bar.
    pub last_scan_text: String,
    /// Per-disk comments shown on the Overview page, keyed by device id; loaded from the settings file on first use.
    pub comments: std::collections::HashMap<u64, String>,
    selected: usize,
    tab: Tab,
    test: Arc<Mutex<TestState>>,
    history: Option<(usize, Vec<dv_history::Record>)>,
    /// Why the history file of the selected drive could not be read.
    history_error: Option<String>,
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
    /// The disk being written ("Disk 0 · Model").
    pub disk: String,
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
    if cfg!(test) {
        // Tests never read or change the settings of the user who runs them.
        Some(std::env::temp_dir().join(format!("dv-gui-test-{}", std::process::id())).join("nas-hosts.txt"))
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("DiskVanguard").join("nas-hosts.txt"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|c| c.join("disk-vanguard").join("nas-hosts.txt"))
    }
}

/// The settings file, next to the host list.
fn settings_file() -> Option<std::path::PathBuf> {
    Some(remotes_file()?.with_file_name("settings.txt"))
}

/// Versions up to 0.4.0 saved the webhook URL, which often is a credential, under this key. It is dropped from the
/// file whenever a setting is saved.
const OLD_WEBHOOK: &str = "alert_webhook";

/// "on" when a webhook is in use. Its URL is not saved, so this is how the next start knows to ask for it.
const WEBHOOK_USED: &str = "alert_webhook_used";

/// The value of `key` in the text of a settings file.
fn setting(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| l.split_once('=').filter(|(k, _)| k.trim() == key).map(|(_, v)| v.trim().to_string()))
}

/// `key=value` from the settings file.
pub fn load_setting(key: &str) -> Option<String> {
    setting(&String::from_utf8_lossy(&std::fs::read(settings_file()?).ok()?), key)
}

/// The text of a settings file with `values` set, the other settings kept and the old webhook URL removed. That a
/// webhook was in use is kept.
fn with_settings(old: &str, values: &[(&str, &str)]) -> String {
    let dropped = |k: &str| k == OLD_WEBHOOK || values.iter().any(|(n, _)| *n == k);
    let mut text: String = old.lines().filter(|l| l.split_once('=').is_none_or(|(k, _)| !dropped(k.trim()))).flat_map(|l| [l, "\n"]).collect();
    for (k, v) in values {
        let v: String = v.chars().filter(|c| !c.is_control()).collect();
        text += &format!("{k}={v}\n");
    }
    if setting(old, OLD_WEBHOOK).is_some_and(|w| !w.is_empty()) && setting(&text, WEBHOOK_USED).is_none() {
        text += &format!("{WEBHOOK_USED}=on\n");
    }
    text
}

/// Sets `values` in the settings file `p`. The file is replaced as a whole, so a failure leaves the old one in place.
fn save_settings_to(p: &std::path::Path, values: &[(&str, &str)]) -> std::io::Result<()> {
    use std::io::Write;
    let old = match std::fs::read(p) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        // Writing now would lose every other setting.
        Err(e) => return Err(e),
    };
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_file_name(format!("settings.{}.tmp", std::process::id()));
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let mut file = open.open(&tmp)?;
    let written = file.write_all(with_settings(&String::from_utf8_lossy(&old), values).as_bytes());
    drop(file);
    let saved = written.and_then(|()| std::fs::rename(&tmp, p));
    if saved.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    saved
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
    /// Shows `tab` of the selected disk, leaving a volume page if one is open.
    pub fn open(&mut self, tab: Tab) {
        self.volume_sel = None;
        self.tab = tab;
    }

    fn new(ctx: &egui::Context, tab: Tab, selected: usize, pending_run: Option<&'static str>, capture: Option<capture::Capture>, pending_confirm: Option<dv_detect::SelfTest>, dark: bool) -> Self {
        let mut app = Self { pending_run, capture, pending_confirm, ..Self::idle(ctx, tab, selected, dark) };
        app.refresh(ctx);
        app
    }

    /// The app before its first scan. Touches no drive.
    fn idle(ctx: &egui::Context, tab: Tab, selected: usize, dark: bool) -> Self {
        theme::apply(ctx, dark);
        Self {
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
            alerts: AlertConfig::from_settings(load_setting),
            sleeping_disks: SleepingDisks::load(),
            monitored: false,
            settings_error: None,
            alert_msg: Arc::new(Mutex::new(None)),
            refresh_every: std::time::Duration::from_secs(60 * load_setting("refresh_minutes").and_then(|m| m.parse::<u64>().ok()).unwrap_or(5).clamp(1, 1440)),
            last_scan: None,
            watched: Arc::default(),
            closing: None,
            last_scan_text: String::new(),
            comments: std::collections::HashMap::new(),
            selected,
            tab,
            test: Arc::new(Mutex::new(TestState::default())),
            history: None,
            history_error: None,
            pending_run: None,
            capture: None,
            anim_start: Instant::now(),
            confirm: None,
            selftest_msg: Arc::new(Mutex::new(None)),
            exported: None,
            pending_confirm: None,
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
        }
    }

    /// Saves `values` in the settings file. A problem is shown in the status bar.
    pub fn save_settings(&mut self, values: &[(&str, &str)]) {
        let saved = settings_file().ok_or_else(|| "no config folder".to_string()).and_then(|p| save_settings_to(&p, values).map_err(|e| e.to_string()));
        if saved.is_ok() {
            self.alerts.old_webhook = false;
        }
        self.settings_error = saved.err();
    }

    /// Saves the choice for the background monitor. When that fails, the page goes on showing what the monitor does.
    pub fn set_sleeping_disks(&mut self, choice: SleepingDisks) {
        match choice.save() {
            Ok(()) => (self.sleeping_disks, self.settings_error) = (choice, None),
            Err(e) => self.settings_error = Some(e.to_string()),
        }
    }

    pub fn save_alerts(&mut self) {
        let a = self.alerts.clone();
        self.save_settings(&a.settings());
    }

    /// Detects local drives and RAID members, then reads every configured NAS host, on a worker thread.
    fn refresh(&mut self, ctx: &egui::Context) {
        if self.loading.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        let remotes = self.remotes.clone();
        let watched = Arc::clone(&self.watched);
        std::thread::spawn(move || {
            let mut drives = dv_detect::detect_all();
            let mut errors = Vec::new();
            for (i, h) in remotes.iter().enumerate() {
                match dv_detect::detect_remote(&h.target, h.sudo, i as u32) {
                    Ok(v) => drives.extend(v),
                    Err(e) => errors.push(format!("{}: {e}", h.target)),
                }
            }
            let monitor = dv_report::status::read_newest();
            let monitored = drives.iter().any(|d| monitor_covers(monitor.as_ref(), d, now_s()));
            let worse = record_history(&drives, monitor.as_ref(), &mut watched.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            let links = drives.iter().filter(|d| d.via != "ssh").filter_map(|d| dv_detect::pcie_link(d).map(|(c, m)| (d.index, c, m))).collect();
            let _ = tx.send(Scan { drives, errors, volumes: dv_detect::volumes(), links, monitored, worse });
            ctx.request_repaint();
        });
        self.loading = Some(rx);
    }

    /// Sends the alerts of a finished scan with the settings as they are now, not as they were when the scan started:
    /// a destination that was edited or turned off in between gets nothing. On a thread of its own, because a slow
    /// webhook or a command that never exits must not hold up the display or the next scan.
    fn deliver(&self, worse: Vec<Worse>, ctx: &egui::Context) -> Option<std::thread::JoinHandle<()>> {
        if !self.alerts.enabled || worse.is_empty() {
            return None;
        }
        let (alerts, alert_msg, ctx) = (self.alerts.clone(), Arc::clone(&self.alert_msg), ctx.clone());
        Some(std::thread::spawn(move || {
            for (d, health, events) in worse {
                let failed = alerts.send(&d, health, &events);
                if !failed.is_empty() {
                    let text = format!("An alert for disk {} was not delivered: {}", d.index, failed.join("; "));
                    *alert_msg.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(text);
                    ctx.request_repaint();
                }
            }
        }))
    }

    /// Takes over the results of a finished scan. Returns the thread that delivers its alerts, if there are any.
    fn poll_loading(&mut self, ctx: &egui::Context) -> Option<std::thread::JoinHandle<()>> {
        let mut delivery = None;
        if let Some(rx) = &self.loading
            && let Ok(Scan { drives: d, errors, volumes: vols, links, monitored, worse }) = rx.try_recv() {
                delivery = self.deliver(worse, ctx);
                self.remote_errors = errors;
                self.monitored = monitored;
                // Positions change when a disk or volume comes or goes; follow the selected one, not its position.
                self.volume_sel = match self.volume_sel.and_then(|i| self.volumes.get(i)) {
                    Some(v) => vols.iter().position(|n| n.name == v.name),
                    None => self.volume_sel.filter(|_| self.last_scan.is_none()),
                };
                let (selected, same) = reselect(&self.drives, self.selected, &d);
                self.selected = selected;
                if !same {
                    self.smart_sel = None;
                }
                self.volumes = vols;
                self.links = links;
                self.drives = d;
                self.loading = None;
                self.last_scan = Some(Instant::now());
                self.last_scan_text = views::local_now_text();
                self.history = None;
                self.anim_start = Instant::now();
            }
        delivery
    }
}

/// Where the drive selected before a scan is in the new list, and whether it is still the same drive. When it is gone,
/// the position is kept if it exists.
fn reselect(old: &[Detected], selected: usize, new: &[Detected]) -> (usize, bool) {
    let clamped = selected.min(new.len().saturating_sub(1));
    // The first scan: the position comes from the command line.
    let Some(was) = old.get(selected) else { return (clamped, true) };
    // Drives without a serial number can share an id, so the same id at the same number wins.
    let found = new
        .iter()
        .position(|d| d.drive.id == was.drive.id && d.index == was.index)
        .or_else(|| new.iter().position(|d| d.drive.id == was.drive.id));
    found.map_or((clamped, false), |i| (i, true))
}

/// Shortest gap between two history samples of one drive written by the desktop app.
const HISTORY_GAP_S: u64 = 240;

/// One sample of an attribute: (time, normalized value, raw value).
pub type AttrPoint = (u64, u8, u64);

/// Where alerts go when a drive gets worse.
#[derive(Clone, Default)]
pub struct AlertConfig {
    pub enabled: bool,
    /// Whoever knows the URL can often post to it, so it is kept until the app closes and never saved.
    pub webhook: String,
    /// Whether the user activated `webhook` as it reads now. Every edit turns this off, because a URL that is still
    /// being typed can already be a valid one. Nothing is sent to a URL that is not active. Never saved.
    pub webhook_active: bool,
    /// A webhook is in use, as far as saved settings can tell: after a restart its URL has to be entered again.
    pub webhook_used: bool,
    /// The settings file still holds a URL saved by an older version. It is not used: any program of the signed-in
    /// user can change that file, and alerts carry serial numbers.
    pub old_webhook: bool,
    pub command: String,
    /// Whether the user allowed `command` since the app started. Never saved: the app runs with full rights, but the
    /// settings file can be changed by any program of the signed-in user, so a command found there is only offered.
    pub command_allowed: bool,
}

impl std::fmt::Debug for AlertConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AlertConfig").field("enabled", &self.enabled).field("webhook_set", &!self.webhook.is_empty()).finish_non_exhaustive()
    }
}

impl AlertConfig {
    fn from_settings(get: impl Fn(&str) -> Option<String>) -> Self {
        let old_webhook = get(OLD_WEBHOOK).is_some_and(|w| !w.is_empty());
        Self {
            enabled: get("alerts").as_deref() == Some("on"),
            webhook: String::new(),
            webhook_active: false,
            webhook_used: old_webhook || get(WEBHOOK_USED).as_deref() == Some("on"),
            old_webhook,
            command: get("alert_command").unwrap_or_default(),
            command_allowed: false,
        }
    }

    /// What is saved: everything but the webhook URL and the permission for the command.
    fn settings(&self) -> [(&'static str, &str); 3] {
        let on = |b| if b { "on" } else { "off" };
        [("alerts", on(self.enabled)), (WEBHOOK_USED, on(self.webhook_used)), ("alert_command", self.command.trim())]
    }

    /// Alerts are on, but their command waits for the user's permission.
    pub fn command_waiting(&self) -> bool {
        self.enabled && !self.command.trim().is_empty() && !self.command_allowed
    }

    /// Alerts are on, but the URL of the webhook in use was not entered since the app started.
    pub fn webhook_waiting(&self) -> bool {
        self.enabled && self.webhook_used && self.webhook.trim().is_empty()
    }

    /// `webhook` can be activated.
    pub fn webhook_valid(&self) -> bool {
        dv_report::notify::valid_webhook(self.webhook.trim())
    }

    /// `webhook` is the URL the user activated, so alerts and test alerts go to it.
    pub fn webhook_ready(&self) -> bool {
        self.webhook_active && self.webhook_valid()
    }

    /// Alerts are on, but the URL that was entered is not active.
    pub fn webhook_inactive(&self) -> bool {
        self.enabled && !self.webhook.trim().is_empty() && !self.webhook_ready()
    }

    /// Starts sending to `webhook`, if it is a valid URL.
    pub fn activate_webhook(&mut self) {
        self.webhook_active = self.webhook_valid();
        self.webhook_used |= self.webhook_active;
    }

    /// Forgets the webhook, also for the next start.
    pub fn stop_webhook(&mut self) {
        self.webhook.clear();
        self.webhook_active = false;
        self.webhook_used = false;
    }

    /// Alerts are on with nowhere to send them.
    pub fn no_destination(&self) -> bool {
        self.enabled && !self.webhook_used && self.webhook.trim().is_empty() && self.command.trim().is_empty()
    }

    /// Sends `events` for drive `d` to every destination the user activated or allowed. Returns the problems, if any.
    pub fn send(&self, d: &dv_detect::Detected, health: Option<u8>, events: &[String]) -> Vec<String> {
        let mut errors = Vec::new();
        let id = &d.drive.identity;
        if !self.webhook.trim().is_empty() && !self.webhook_ready() {
            errors.push("webhook: not sent, because its URL is not activated".into());
        } else if self.webhook_ready() {
            let json = dv_report::notify::payload(&id.model, &id.serial, d.index, health, d.drive.temperature_c, events);
            let plain = format!("Drive {} {}: {}", d.index, id.model, events.join("; "));
            if let Err(e) = dv_report::notify::webhook(self.webhook.trim(), &plain, &json) {
                errors.push(format!("webhook: {e}"));
            }
        }
        if !self.command.trim().is_empty() {
            if !self.command_allowed {
                errors.push("command: not run, because it was not allowed since the app started".into());
            } else if let Err(e) = dv_report::notify::run_command(self.command.trim(), d.index, &id.model, &id.serial, events) {
                errors.push(format!("command: {e}"));
            }
        }
        errors
    }
}

/// The last sample seen of each drive, by [`dv_report::drive_key`].
type Watched = std::collections::HashMap<String, dv_history::Record>;

/// A drive that got worse: the drive, its health, and what changed.
type Worse = (Detected, Option<u8>, Vec<String>);

/// The state of temperature `c` against `limits`.
fn temp_state(limits: dv_core::temp::TempLimits, c: Option<i16>) -> dv_core::TempState {
    use dv_core::TempState::*;
    match c {
        Some(c) if c >= limits.critical_c => Critical,
        Some(c) if c >= limits.warning_c => Warning,
        Some(_) => Normal,
        None => Unknown,
    }
}

/// What got worse from `prev` to `cur`. A high temperature counts when it starts or becomes critical, not again for
/// every sample while the drive stays hot.
pub fn worsened(prev: &dv_history::Record, cur: &dv_history::Record, limits: dv_core::temp::TempLimits) -> Vec<String> {
    use dv_core::TempState;
    let rank = |s| match s {
        TempState::Critical => 2,
        TempState::Warning => 1,
        TempState::Normal | TempState::Unknown => 0,
    };
    let (was, is) = (temp_state(limits, prev.temp_c), temp_state(limits, cur.temp_c));
    dv_report::notify::changes(prev, cur, if rank(is) > rank(was) { is } else { TempState::Unknown })
}

/// The current time in Unix seconds.
pub fn now_s() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Whether the running background monitor samples local drive `d`.
fn monitor_covers(s: Option<&dv_report::status::Snapshot>, d: &Detected, now: u64) -> bool {
    d.via != "ssh"
        && s.is_some_and(|s| s.time_s <= now.saturating_add(60) && !s.is_stale(now) && s.drives.iter().any(|x| x.index == d.index && x.model == d.drive.identity.model))
}

/// Appends one history sample per drive, so the charts fill while the app is open, and returns the drives that got
/// worse since `watched`, the samples of the previous scan (on the first scan, the newest one in the history file).
///
/// Drives the background monitor samples are left to it. It compares with the newest sample in the file, so a sample
/// written here first would hide the change from its alerts and from the tray agent.
fn record_history(drives: &[Detected], monitor: Option<&dv_report::status::Snapshot>, watched: &mut Watched) -> Vec<Worse> {
    let now = now_s();
    let _ = std::fs::create_dir_all(dv_report::data_dir());
    let mut worse = Vec::new();
    for d in drives {
        // A disk without a serial, or a remote disk that could not be read, would get a bogus history file.
        if d.drive.identity.serial.trim().is_empty() || (d.via == "ssh" && !d.notes.is_empty()) {
            continue;
        }
        let r = dv_report::assess_adjusted(d);
        let cur = dv_report::history_record(d, &r, now);
        // Without a usable history file (a full disk, no permission) changes are still found between scans.
        let mut ring = dv_history::Ring::open(&dv_report::history_path(d), dv_history::DEFAULT_CAPACITY).ok();
        let last = ring.as_mut().and_then(|r| r.last().ok().flatten());
        if let Some(p) = watched.insert(dv_report::drive_key(d), cur).or(last) {
            let events = worsened(&p, &cur, dv_report::evaluate_temp(d).limits);
            if !events.is_empty() {
                worse.push((d.clone(), r.health, events));
            }
        }
        if monitor_covers(monitor, d, now) || last.is_some_and(|l| now.saturating_sub(l.time_s) < HISTORY_GAP_S) {
            continue;
        }
        if let Some(ring) = ring.as_mut() {
            let _ = ring.append(cur).and_then(|_| ring.sync());
            let _ = dv_report::record_attributes(d, now);
        }
    }
    worse
}

/// How long closing waits for a volume benchmark to stop before a further close request is obeyed.
const CLOSE_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Asks a running repair and volume benchmark to stop. Returns which of the two (repair, benchmark) still run.
fn stop_writers(repair: &Mutex<RepairState>, bench: &Mutex<FsBench>) -> (bool, bool) {
    let mut r = repair.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut b = bench.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    r.cancel |= r.running;
    b.cancel |= b.running;
    (r.running, b.running)
}

/// Whether the app may exit, `waited` after closing was first asked for. Never during a repair, refresh or overwrite:
/// the disk would be left with a half-written block. A benchmark that does not stop only leaves its test file behind.
fn may_exit((repair, bench): (bool, bool), waited: Option<std::time::Duration>) -> bool {
    !repair && (!bench || waited.is_some_and(|w| w >= CLOSE_WAIT))
}

impl soft::AppUi for App {
    /// A repair finishes the block it is writing, and a volume benchmark deletes its test file, before the app exits.
    fn may_close(&mut self) -> bool {
        if may_exit(stop_writers(&self.repair, &self.fsb), self.closing.map(|t| t.elapsed())) {
            return true;
        }
        self.closing.get_or_insert_with(Instant::now);
        false
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.poll_loading(&ctx);
        if self.closing.is_some() && stop_writers(&self.repair, &self.fsb) == (false, false) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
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
    // `--width W` and `--height H` set the size of documentation captures.
    let size = |name: &str, default: f32, max: f32, min: f32| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).and_then(|s| s.parse::<f32>().ok()).unwrap_or(default).clamp(min, max);
    let (width, height) = (size("--width", 1280.0, 3840.0, 900.0), size("--height", 800.0, 2000.0, 560.0));
    let options = soft::Options {
        title: "Disk Vanguard".into(),
        size: [width, height],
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use dv_core::temp::TempLimits;
    use dv_history::Record;

    pub fn disk(index: u32, serial: &str) -> Detected {
        dv_report::isolate_data_dir();
        let identity = dv_core::Identity {
            model: "Example Disk".into(),
            serial: serial.into(),
            firmware: "1".into(),
            capacity_bytes: 1 << 30,
            bus: dv_core::BusKind::Sata,
            media: dv_core::MediaKind::Hdd,
            rpm: None,
            trim: None,
        };
        Detected { index, path: format!("disk{index}"), via: "sat", drive: dv_core::Drive::new(identity, dv_core::SmartSource::None), notes: vec![], slot: 0 }
    }

    #[test]
    fn tests_do_not_see_the_real_data_folder() {
        assert!(dv_report::history_path(&disk(0, "FAKE-A")).starts_with(std::env::temp_dir()));
    }

    #[test]
    fn selection_follows_the_drive_when_positions_change() {
        let old = [disk(0, "FAKE-A"), disk(1, "FAKE-B"), disk(2, "FAKE-C")];
        assert_eq!(reselect(&old, 1, &[disk(1, "FAKE-B"), disk(2, "FAKE-C")]), (0, true), "a disk before it was removed");
        assert_eq!(reselect(&old, 1, &[disk(0, "FAKE-A"), disk(1, "FAKE-C"), disk(2, "FAKE-B")]), (2, true), "renumbered");
        assert_eq!(reselect(&old, 2, &[disk(0, "FAKE-A")]), (0, false), "removed");
        assert_eq!(reselect(&[], 5, &old), (2, true), "first scan");
        assert_eq!(reselect(&old, 1, &[]), (0, false));
        // Two drives without serials share an id; the number tells them apart.
        let twins = [disk(0, ""), disk(1, "")];
        assert_eq!(reselect(&twins, 1, &twins), (1, true));
    }

    #[test]
    fn a_drive_that_stays_hot_alerts_once() {
        let limits = TempLimits { warning_c: 50, critical_c: 60 };
        let at = |c| Record { health: Some(100), temp_c: Some(c), ..Default::default() };
        assert_eq!(worsened(&at(45), &at(51), limits).len(), 1);
        assert!(worsened(&at(51), &at(55), limits).is_empty(), "still hot");
        assert_eq!(worsened(&at(55), &at(61), limits).len(), 1, "now critical");
        assert!(worsened(&at(61), &at(55), limits).is_empty(), "cooling down");
        let dropped = Record { health: Some(90), ..at(55) };
        assert_eq!(worsened(&at(55), &dropped, limits).len(), 1, "a health drop on a hot drive still counts");
    }

    #[test]
    fn samples_are_left_to_a_running_monitor() {
        use dv_report::status::{Condition, DriveStatus, Snapshot, TempWord, VERSION};
        let d = disk(0, "FAKE-A");
        let status = DriveStatus { index: 0, model: "Example Disk".into(), serial: String::new(), health: None, condition: Condition::Good, temp_c: None, temp_state: TempWord::Unknown, problems: 0, ..Default::default() };
        let s = Snapshot { version: VERSION, time_s: 10_000, interval_s: 600, drives: vec![status] };
        assert!(monitor_covers(Some(&s), &d, 10_300));
        assert!(!monitor_covers(None, &d, 10_300));
        assert!(!monitor_covers(Some(&s), &d, 20_000), "the monitor stopped");
        assert!(!monitor_covers(Some(&s), &d, 5_000), "a snapshot from the future proves nothing");
        assert!(!monitor_covers(Some(&s), &disk(1, "FAKE-B"), 10_300), "a drive the monitor does not see");
    }

    #[test]
    fn closing_stops_writers_first() {
        let repair = Mutex::new(RepairState { running: true, ..Default::default() });
        let bench = Mutex::new(FsBench::default());
        assert_eq!(stop_writers(&repair, &bench), (true, false));
        assert!(repair.lock().unwrap().cancel && !bench.lock().unwrap().cancel);
        repair.lock().unwrap().running = false;
        assert_eq!(stop_writers(&repair, &bench), (false, false));
        bench.lock().unwrap().running = true;
        assert_eq!(stop_writers(&repair, &bench), (false, true));
        assert!(bench.lock().unwrap().cancel);
    }

    #[test]
    fn closing_again_never_interrupts_a_repair() {
        let long = Some(CLOSE_WAIT * 100);
        assert!(!may_exit((true, false), None) && !may_exit((true, false), long) && !may_exit((true, true), long));
        assert!(!may_exit((false, true), None) && !may_exit((false, true), Some(CLOSE_WAIT / 2)));
        assert!(may_exit((false, true), long) && may_exit((false, false), None));
    }

    #[test]
    fn a_saved_alert_command_does_not_run_by_itself() {
        // Every setting reads "on", including any that might try to grant permission.
        let mut a = AlertConfig::from_settings(|k| Some(if k == OLD_WEBHOOK { "" } else if k == "alert_command" { "dvg-test-no-such-program" } else { "on" }.into()));
        assert!(a.enabled && a.command_waiting());
        let d = disk(0, "FAKE-A");
        let e = a.send(&d, None, &["test".into()]);
        assert!(e.len() == 1 && e[0].contains("not allowed"), "{e:?}");
        a.command_allowed = true;
        assert!(!a.command_waiting());
        let e = a.send(&d, None, &["test".into()]);
        assert!(e.len() == 1 && !e[0].contains("not allowed"), "now it is tried: {e:?}");
    }

    /// Looks like a credential; leads nowhere.
    const SECRET: &str = "https://hooks.example/T0/secret";

    #[test]
    fn a_saved_webhook_is_not_loaded_and_goes_with_the_next_save() {
        let dir = std::env::temp_dir().join(format!("dv-gui-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("settings.txt");
        std::fs::write(&p, format!("theme=dark\nalerts=on\nalert_webhook={SECRET}\n alert_webhook = {SECRET}\ncomment.01=bay 3\n")).unwrap();
        let text = || std::fs::read_to_string(&p).unwrap();

        let a = AlertConfig::from_settings(|k| setting(&text(), k));
        assert_eq!((a.webhook.as_str(), a.old_webhook), ("", true));
        assert!(a.webhook_waiting() && !a.no_destination(), "the user is told that the URL is missing");
        assert!(a.send(&disk(0, "FAKE-A"), None, &["test".into()]).is_empty(), "nothing is sent anywhere");
        assert!(text().contains(SECRET), "reading changes nothing");

        // Any setting does, not only those of the alerts.
        save_settings_to(&p, &[("theme", "light")]).unwrap();
        assert_eq!(text(), "alerts=on\ncomment.01=bay 3\ntheme=light\nalert_webhook_used=on\n");
        assert!(AlertConfig::from_settings(|k| setting(&text(), k)).webhook_waiting(), "still reported at the next start");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no temporary copy is left");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_webhook_url_is_never_saved() {
        let mut a = AlertConfig { enabled: true, webhook: SECRET.into(), ..Default::default() };
        a.activate_webhook();
        assert!(a.webhook_ready() && !a.webhook_waiting() && !a.no_destination());
        let saved = with_settings("", &a.settings());
        assert!(!saved.contains("hooks.example") && !format!("{a:?}").contains("hooks.example"), "{saved}");
        // The next start knows that a URL is missing.
        let next = AlertConfig::from_settings(|k| setting(&saved, k));
        assert!(next.webhook.is_empty() && !next.webhook_active && next.webhook_waiting() && !next.old_webhook);
        // The user gives up the webhook: alerts then have no destination, which is reported too.
        a.stop_webhook();
        assert!(AlertConfig::from_settings(|k| setting(&with_settings(&saved, &a.settings()), k)).no_destination());
    }

    /// A valid URL on this computer where nothing listens, so trying it fails without leaving the machine.
    pub const NOWHERE: &str = "http://127.0.0.1:1/hook";

    #[test]
    fn nothing_is_sent_to_a_webhook_that_is_not_active() {
        let d = disk(0, "FAKE-A");
        let mut a = AlertConfig { enabled: true, webhook: NOWHERE.into(), webhook_used: true, ..Default::default() };
        assert!(a.webhook_valid() && !a.webhook_ready() && a.webhook_inactive() && !a.webhook_waiting());
        let e = a.send(&d, None, &["test".into()]);
        assert!(e.len() == 1 && e[0].contains("not activated"), "{e:?}");
        a.activate_webhook();
        assert!(a.webhook_ready() && !a.webhook_inactive());
        let e = a.send(&d, None, &["test".into()]);
        assert!(e.len() == 1 && !e[0].contains("not activated"), "now it is tried: {e:?}");
        a.webhook = "hooks.example".into();
        a.activate_webhook();
        assert!(!a.webhook_active, "only a valid URL can be activated");
    }

    #[test]
    fn a_scan_alerts_with_the_settings_at_its_end() {
        let ctx = egui::Context::default();
        let mut app = App::idle(&ctx, Tab::Overview, 0, false);
        // The message left by a scan during which `edit` is made, after it started with an active webhook.
        let mut scan = |edit: fn(&mut AlertConfig)| {
            app.alerts = AlertConfig { enabled: true, webhook: NOWHERE.into(), ..Default::default() };
            app.alerts.activate_webhook();
            *app.alert_msg.lock().unwrap() = None;
            let (tx, rx) = channel();
            app.loading = Some(rx);
            edit(&mut app.alerts);
            let d = disk(0, "FAKE-A");
            tx.send(Scan { drives: vec![d.clone()], errors: vec![], volumes: vec![], links: vec![], monitored: false, worse: vec![(d, None, vec!["test".into()])] }).unwrap();
            app.poll_loading(&ctx)?.join().unwrap();
            app.alert_msg.lock().unwrap().clone()
        };
        let m = scan(|_| {}).unwrap();
        assert!(m.contains("webhook: ") && !m.contains("not activated"), "{m}");
        let m = scan(|a| a.webhook_active = false).unwrap();
        assert!(m.contains("not activated"), "{m}");
        assert_eq!(scan(|a| a.enabled = false), None);
    }

    #[test]
    fn a_settings_file_that_cannot_be_read_is_not_replaced() {
        let dir = std::env::temp_dir().join(format!("dv-gui-unreadable-{}", std::process::id()));
        // A folder in its place: reading fails, but not because the file is missing.
        std::fs::create_dir_all(dir.join("settings.txt")).unwrap();
        assert!(save_settings_to(&dir.join("settings.txt"), &[("theme", "dark")]).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(with_settings("", &[("a", "x\nalerts=on")]), "a=xalerts=on\n", "a value cannot add a setting");
    }

    /// A 4 MiB disk in memory. Each write reports that it started, then waits to be let through.
    struct SlowDisk {
        data: Vec<u8>,
        started: std::sync::mpsc::Sender<()>,
        go: Receiver<()>,
    }

    impl dv_tests::repair::SectorIo for SlowDisk {
        fn device_id(&self) -> dv_safety::DeviceId {
            dv_safety::DeviceId(1)
        }
        fn size_bytes(&self) -> u64 {
            self.data.len() as u64
        }
        fn sector_bytes(&self) -> usize {
            512
        }
        fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
            buf.copy_from_slice(&self.data[offset as usize..][..buf.len()]);
            Ok(())
        }
        fn write_at(&mut self, offset: u64, buf: &[u8]) -> std::io::Result<()> {
            self.started.send(()).unwrap();
            self.go.recv().unwrap();
            self.data[offset as usize..][..buf.len()].copy_from_slice(buf);
            Ok(())
        }
    }

    /// Whether the window is asked to close by a frame of `app`.
    fn frame_closes(ctx: &egui::Context, app: &mut App) -> bool {
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| soft::AppUi::ui(app, ui));
        out.textures_delta.clear();
        out.viewport_output[&egui::ViewportId::ROOT].commands.contains(&egui::ViewportCommand::Close)
    }

    #[test]
    fn closing_waits_for_a_slow_write_to_finish() {
        use dv_tests::repair::{Mode, Options, Pattern};
        use soft::AppUi;
        let ctx = egui::Context::default();
        let mut app = App::idle(&ctx, Tab::Tests, 0, false);
        app.repair.lock().unwrap().running = true;
        let (started, on_start) = channel();
        let (let_go, go) = channel();
        let state = Arc::clone(&app.repair);
        let writer = std::thread::spawn(move || {
            let mut d = SlowDisk { data: vec![0xFF; 4 << 20], started, go };
            let conf = dv_safety::Confirmation::check(dv_safety::DeviceId(1), "FAKE-A", "FAKE-A").unwrap();
            let cap = dv_safety::Capability::confirmed(conf, dv_safety::Class::Destructive);
            let r = dv_tests::repair::run(&mut d, &cap, &Options::new(Mode::Overwrite(Pattern::Zero)), |done, total| views::repair_progress(&state, done, total)).unwrap();
            state.lock().unwrap().running = false;
            (r, d.data)
        });
        on_start.recv().unwrap();
        assert!(!app.may_close(), "the first block is being written");
        assert!(!frame_closes(&ctx, &mut app));
        // Asked again long after, with the write still stuck.
        app.closing = Instant::now().checked_sub(CLOSE_WAIT * 2).or(app.closing);
        assert!(!app.may_close() && !frame_closes(&ctx, &mut app));
        let_go.send(()).unwrap();
        let (report, data) = writer.join().unwrap();
        assert!(report.cancelled && report.verify_mismatch.is_empty());
        let block = 1 << 20;
        assert!(data[..block].iter().all(|b| *b == 0) && data[block..].iter().all(|b| *b == 0xFF), "one whole block, and no more");
        assert!(frame_closes(&ctx, &mut app), "the window closes by itself");
        assert!(app.may_close());
    }

    /// Clicks through the real toolbar: every page button must leave the volume page, which hides the disk pages.
    #[test]
    fn toolbar_buttons_leave_the_volume_page() {
        let ctx = egui::Context::default();
        let mut app = App::idle(&ctx, Tab::Overview, 0, false);
        theme::apply(&ctx, false);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let frame = |app: &mut App, events: Vec<egui::Event>| {
            let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            ctx.run_ui(input, |ui| views::toolbar(app, ui, &ui.ctx().clone())).textures_delta.clear();
        };
        // A scan is running, so "Rescan disks" is off and nothing is read or recorded.
        let (_running, rx) = channel();
        app.loading = Some(rx);
        let mut reached = Vec::new();
        for x in (0..400).step_by(8) {
            // The page buttons come before the scan, benchmark and theme buttons.
            if reached.len() == 4 {
                break;
            }
            app.volume_sel = Some(0);
            app.tab = Tab::History;
            let pos = egui::pos2(x as f32, 16.0);
            let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default() };
            frame(&mut app, vec![]);
            frame(&mut app, vec![egui::Event::PointerMoved(pos), button(true)]);
            frame(&mut app, vec![button(false)]);
            if app.tab != Tab::History {
                assert_eq!(app.volume_sel, None, "{:?} opened behind the volume page", app.tab);
                if !reached.contains(&app.tab) {
                    reached.push(app.tab);
                }
            }
        }
        assert_eq!(reached, [Tab::Overview, Tab::Temperature, Tab::Smart, Tab::Info]);
    }

    #[test]
    fn a_new_app_waits_for_its_first_scan() {
        let ctx = egui::Context::default();
        let mut app = App::idle(&ctx, Tab::Overview, 3, false);
        app.pending_run = Some("full");
        assert!(!frame_closes(&ctx, &mut app));
        assert!(app.loading.is_none() && app.pending_run.is_some() && !app.test.lock().unwrap().running, "no scan or test without drives");
        let (tx, rx) = channel();
        app.loading = Some(rx);
        app.pending_run = None;
        tx.send(Scan { drives: vec![disk(0, "FAKE-A"), disk(1, "FAKE-B")], errors: vec![], volumes: vec![], links: vec![], monitored: true, worse: vec![] }).unwrap();
        frame_closes(&ctx, &mut app);
        assert!(app.loading.is_none() && app.last_scan.is_some() && app.monitored);
        assert_eq!(app.selected, 1, "the position from the command line is kept within the list");
    }
}
