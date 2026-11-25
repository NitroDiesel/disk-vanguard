//! Disk Vanguard desktop application (egui). A thin view over the same engine as `dvg`: detection runs on a
//! background thread, long tests stream progress, and the UI repaints only when something changes.
#![windows_subsystem = "windows"]

mod capture;
mod theme;
mod views;

use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dv_detect::Detected;
use eframe::egui;

/// Which page of the selected drive is shown.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Overview,
    Smart,
    Tests,
    History,
}

impl Tab {
    fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "overview" => Tab::Overview,
            "smart" => Tab::Smart,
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

#[derive(Debug)]
pub struct App {
    drives: Vec<Detected>,
    loading: Option<Receiver<Vec<Detected>>>,
    last_scan: Option<Instant>,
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
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, tab: Tab, selected: usize, pending_run: Option<&'static str>, capture: Option<capture::Capture>, pending_confirm: Option<dv_detect::SelfTest>) -> Self {
        theme::apply(&cc.egui_ctx);
        let mut app = Self {
            drives: Vec::new(),
            loading: None,
            last_scan: None,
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
        };
        app.refresh(&cc.egui_ctx);
        app
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        if self.loading.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(dv_detect::detect_all());
            ctx.request_repaint();
        });
        self.loading = Some(rx);
    }

    fn poll_loading(&mut self) {
        if let Some(rx) = &self.loading
            && let Ok(d) = rx.try_recv() {
                self.drives = d;
                self.loading = None;
                self.last_scan = Some(Instant::now());
                self.selected = self.selected.min(self.drives.len().saturating_sub(1));
                self.history = None;
                self.anim_start = Instant::now();
            }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.poll_loading();
        let ctx = ui.ctx().clone();
        theme::paint_canvas(&ctx);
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
        views::top_bar(self, ui, &ctx);
        if let Some(c) = self.capture.as_mut() {
            c.tick(&ctx);
        }
        views::status_bar(self, ui);
        views::drive_list(self, ui);
        egui::CentralPanel::default().frame(egui::Frame::new().inner_margin(egui::Margin { left: 24, right: 4, top: 0, bottom: 0 })).show(ui, |ui| views::main(self, ui, &ctx));
        views::confirm_dialog(self, &ctx);
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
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
    let mut viewport = egui::ViewportBuilder::default().with_title("Disk Vanguard");
    if capture.is_some() {
        // Render off-screen and without focus so documentation captures never disturb the desktop.
        viewport = viewport.with_position([-4000.0, 0.0]).with_active(false).with_taskbar(false);
    }
    // `--height H` makes documentation captures taller than the default window.
    let height = args.iter().position(|a| a == "--height").and_then(|i| args.get(i + 1)).and_then(|s| s.parse::<f32>().ok()).unwrap_or(800.0).clamp(560.0, 2000.0);
    let options = eframe::NativeOptions {
        viewport: viewport
            .with_inner_size([1280.0, height])
            .with_min_inner_size([900.0, 560.0]),
        ..Default::default()
    };
    eframe::run_native("Disk Vanguard", options, Box::new(move |cc| Ok(Box::new(App::new(cc, tab, selected, run, capture, confirm)))))
}
