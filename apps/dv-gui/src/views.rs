//! Pages and panels, laid out like a classic disk-health utility:
//! - **Frame:** a menu bar and a toolbar on top, a status bar at the bottom.
//! - **Left:** disk cards (model, health and temperature bars), then partitions with free-space bars, then NAS hosts.
//! - **Right:** tabbed pages for the selected disk: Overview, Temperature, S.M.A.R.T., Information, Diagnostics and
//!   History.
//!
//! Pure view code: it reads `App` state, starts background work and never blocks the UI thread. Every colour comes
//! from the active palette (`theme::p()`).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dv_core::{generic_name, HealthReport, Indicator, SmartSource, Status, TempState};
use dv_detect::Detected;
use dv_report::monitor::SleepingDisks;
use egui::{self, Align, Color32, CornerRadius, FontFamily, FontId, Layout, RichText, Sense, Stroke, Ui};

use crate::theme::{self as t, icon, p, small};
use crate::{now_s, tabs, App, Tab, TestState, MAP_CELLS};

// ------------------------------------------------------------------------------------------------ formatting

fn health(d: &Detected) -> HealthReport {
    dv_report::assess_adjusted(d)
}

fn size(bytes: u64) -> String {
    if bytes == 0 {
        return "—".into();
    }
    let g = bytes as f64 / 1e9;
    if g >= 1000.0 { format!("{:.2} TB", g / 1000.0) } else if g >= 10.0 { format!("{g:.1} GB") } else { format!("{g:.2} GB") }
}

fn tb(bytes: u128) -> String {
    let v = bytes as f64 / 1e12;
    if v >= 1.0 { format!("{v:.2} TB") } else { format!("{:.0} GB", bytes as f64 / 1e9) }
}

fn grouped(n: u64) -> String {
    dv_core::rawfmt::grouped(n)
}

/// Verdict word for a 0–100 score.
fn verdict(v: Option<u8>) -> &'static str {
    match v {
        Some(90..) => "Excellent",
        Some(75..) => "Good",
        Some(50..) => "Acceptable",
        Some(25..) => "Poor",
        Some(_) => "Critical",
        None => "Unknown",
    }
}

fn status_icon(r: &HealthReport) -> (&'static str, Color32) {
    match r.status() {
        Some(Status::Good) => (icon::CHECK, p().good_text),
        Some(Status::Warning) => (icon::WARNING, p().warn_text),
        Some(Status::Critical) => (icon::CROSS, p().crit_text),
        None => (icon::INFO, p().muted),
    }
}

fn temp_color(s: TempState) -> Color32 {
    match s {
        TempState::Critical => p().crit,
        TempState::Warning => p().warn,
        TempState::Normal => p().good,
        TempState::Unknown => p().muted,
    }
}

/// Masks serial numbers on screen (`--redact`, for documentation images). Drive records keep the real serial.
pub static REDACT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn sn(s: &str) -> String {
    if REDACT.load(std::sync::atomic::Ordering::Relaxed) {
        s.chars().enumerate().map(|(i, c)| if i < 4 { c } else { 'X' }).collect()
    } else {
        s.to_string()
    }
}

fn mono_small(s: impl Into<String>, c: Color32) -> RichText {
    RichText::new(s).font(FontId::new(11.5, FontFamily::Monospace)).color(c)
}

/// Left-aligned label in a fixed-width slot.
fn fixed_label(ui: &mut Ui, w: f32, text: RichText) {
    ui.allocate_ui_with_layout(egui::vec2(w, 18.0), Layout::left_to_right(Align::Center), |ui| {
        ui.set_width(w);
        ui.label(text);
    });
}

/// Single-line galley cut with an ellipsis at `width`.
fn elided(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping { max_width: width.max(8.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    ui.painter().layout_job(job)
}

fn power_on_text(h: Option<u64>) -> String {
    match h {
        Some(h) => format!("{} days, {} hours", grouped(h / 24), h % 24),
        None => "—".into(),
    }
}

/// Drive letters of volumes on drive `index`.
fn letters(app: &App, index: u32) -> String {
    app.volumes.iter().filter(|v| v.disks.contains(&index)).map(|v| v.name.clone()).collect::<Vec<_>>().join(", ")
}

/// Fleet group of a drive, from its index range (local < 1000 ≤ RAID < 2000 ≤ NAS).
fn group_of(d: &Detected) -> &'static str {
    match d.index {
        0..1000 => "",
        1000..2000 => "RAID",
        _ => "NAS",
    }
}

// ------------------------------------------------------------------------------------------------ frame

/// Opens a file or web address with the desktop's own program. `false` when the app runs as root outside Windows: a
/// browser started from here would run as root too. On Windows the address goes through Explorer, so the browser gets
/// the signed-in user's normal rights.
fn open_outside(target: &str) -> bool {
    let opener = if cfg!(windows) {
        std::env::var_os("SystemRoot").map_or_else(|| "explorer.exe".into(), |r| std::path::PathBuf::from(r).join("explorer.exe"))
    } else if dv_detect::elevated() {
        return false;
    } else {
        "xdg-open".into()
    };
    std::process::Command::new(opener).arg(target).spawn().is_ok()
}

/// The folder for reports: the user's Documents, or the temp folder. As root outside Windows, `reports` in the data
/// folder, where no other user can plant files or links.
fn report_dir() -> std::path::PathBuf {
    if !cfg!(windows) && dv_detect::elevated() {
        return dv_report::data_dir().join("reports");
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| std::path::PathBuf::from(h).join("Documents"))
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir)
}

/// Creates `dir/stem.html`, or `stem-2.html` and so on when the name is taken: an existing file or link is never
/// written to. On Unix only the owner can read it, because reports hold serial numbers; started through pkexec or sudo,
/// the owner is the user who did that.
fn save_new(dir: &std::path::Path, stem: &str, text: &str) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    for n in 1..1000 {
        let path = dir.join(if n == 1 { format!("{stem}.html") } else { format!("{stem}-{n}.html") });
        let mut f = match options.open(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            f => f?,
        };
        if let Err(e) = f.write_all(text.as_bytes()) {
            drop(f);
            let _ = std::fs::remove_file(&path);
            return Err(e);
        }
        #[cfg(unix)]
        if dv_detect::elevated()
            && let Some(uid) = ["PKEXEC_UID", "SUDO_UID"].iter().find_map(|k| std::env::var(k).ok()?.parse::<u32>().ok())
        {
            // Without this the file stays readable by root only, which is safe.
            let _ = std::os::unix::fs::fchown(&f, Some(uid), None);
        }
        return Ok(path);
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// Writes a self-contained HTML report to [`report_dir`] and opens it where that is safe. `redact` hides serial
/// numbers, for sharing; `--redact` always does.
fn export_report(drives: &[Detected], redact: bool) -> String {
    let redact = redact || REDACT.load(std::sync::atomic::Ordering::Relaxed);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let html = dv_report::render(drives, dv_report::Format::Html, &dv_report::Options { redact_serials: redact, generated_at: now });
    match save_new(&report_dir(), &format!("DiskVanguard-report-{now}"), &html) {
        Ok(path) => {
            let path = path.display().to_string();
            let hint = if open_outside(&path) { "" } else { " (open it in your browser)" };
            format!("Report saved to {path}{hint}")
        }
        Err(e) => format!("Could not save the report: {e}"),
    }
}

fn set_theme(app: &mut App, ctx: &egui::Context, dark: bool) {
    app.dark = dark;
    t::set_dark(ctx, dark);
    app.save_settings(&[("theme", if dark { "dark" } else { "light" })]);
}

pub fn menu_bar(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    egui::Panel::top("menu").frame(egui::Frame::new().fill(p().window).inner_margin(egui::Margin { left: 4, right: 4, top: 2, bottom: 0 })).show(ui, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("Export report (HTML)…").clicked() {
                    app.exported = Some(export_report(&app.drives, false));
                }
                ui.separator();
                if ui.button("Exit").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Disk", |ui| {
                if ui.button("Rescan disks").clicked() {
                    app.refresh(ctx);
                }
                ui.separator();
                for (label, tab) in [("Surface test…", Tab::Tests), ("Self-test…", Tab::Tests), ("Benchmark…", Tab::Tests)] {
                    if ui.button(label).clicked() {
                        app.open(tab);
                    }
                }
            });
            ui.menu_button("View", |ui| {
                for (tab, label) in TABS {
                    if ui.radio(app.volume_sel.is_none() && app.tab == tab, label).clicked() {
                        app.open(tab);
                    }
                }
                ui.separator();
                if ui.radio(!app.dark, "Light theme").clicked() {
                    set_theme(app, ctx, false);
                }
                if ui.radio(app.dark, "Dark theme").clicked() {
                    set_theme(app, ctx, true);
                }
            });
            ui.menu_button("Report", |ui| {
                if ui.button("Save HTML report…").clicked() {
                    app.exported = Some(export_report(&app.drives, false));
                }
                if ui.button("Save HTML report without serial numbers…").clicked() {
                    app.exported = Some(export_report(&app.drives, true));
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.button("Documentation").clicked() {
                    const DOCS: &str = "https://github.com/NitroDiesel/disk-vanguard#readme";
                    if !open_outside(DOCS) {
                        ctx.copy_text(DOCS.into());
                        app.exported = Some(format!("Link copied: {DOCS}"));
                    }
                }
                ui.label(small(format!("Disk Vanguard {}", env!("CARGO_PKG_VERSION")), p().muted));
            });
        });
    });
}

/// The toolbar's summary of every disk, and whether it is all good. "All OK" is said only when every disk was read and
/// every NAS answered.
fn fleet_summary(drives: &[Detected], failed_hosts: usize) -> (String, bool) {
    let (mut bad, mut unread) = (0, 0);
    for d in drives {
        let hot = matches!(dv_report::evaluate_temp(d).state, TempState::Warning | TempState::Critical);
        match health(d).status() {
            Some(Status::Good) if !hot => {}
            None if !hot => unread += 1,
            _ => bad += 1,
        }
    }
    let mut parts = vec![if drives.len() == 1 { "1 disk".to_string() } else { format!("{} disks", drives.len()) }];
    if bad > 0 {
        parts.push(format!("{bad} need attention"));
    }
    if unread > 0 {
        parts.push(format!("{unread} without health data"));
    }
    if failed_hosts > 0 {
        parts.push(format!("{failed_hosts} NAS not read"));
    }
    let ok = parts.len() == 1;
    if ok && !drives.is_empty() {
        parts.push("all OK".into());
    }
    (parts.join(" · "), ok)
}

pub fn toolbar(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    let r = egui::Panel::top("toolbar").frame(egui::Frame::new().fill(p().window).inner_margin(egui::Margin { left: 6, right: 8, top: 2, bottom: 4 })).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let busy = app.loading.is_some();
            if t::tool(ui, icon::REFRESH, "Rescan disks", !busy).clicked() {
                app.refresh(ctx);
            }
            if t::tool(ui, icon::WRITE, "Export report (HTML)", !app.drives.is_empty()).clicked() {
                app.exported = Some(export_report(&app.drives, false));
            }
            ui.separator();
            for (tab, ic, tip) in [(Tab::Overview, icon::GAUGE, "Overview"), (Tab::Temperature, icon::THERMO, "Temperature"), (Tab::Smart, icon::LIST, "S.M.A.R.T."), (Tab::Info, icon::INFO, "Information")] {
                if t::tool(ui, ic, tip, true).clicked() {
                    app.open(tab);
                }
            }
            ui.separator();
            let local = app.drives.get(app.selected).is_some_and(|d| d.via != "ssh");
            let running = app.test.lock().map(|s| s.running).unwrap_or(false);
            if t::tool(ui, icon::SCAN, "Quick surface scan of the selected disk", local && !running).clicked()
                && let Some(i) = app.drives.get(app.selected).map(|d| d.index)
            {
                app.open(Tab::Tests);
                start_test(app, ctx, i, "quick");
            }
            if t::tool(ui, icon::BOLT, "Read benchmark of the selected disk", local && !running).clicked()
                && let Some(i) = app.drives.get(app.selected).map(|d| d.index)
            {
                app.open(Tab::Tests);
                start_test(app, ctx, i, "bench");
            }
            ui.separator();
            let (ic, tip) = if app.dark { ("\u{e472}", "Light theme") } else { ("\u{e330}", "Dark theme") };
            if t::tool(ui, ic, tip, true).clicked() {
                let d = !app.dark;
                set_theme(app, ctx, d);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if app.last_scan.is_some() {
                    let (text, ok) = fleet_summary(&app.drives, app.remote_errors.len());
                    ui.label(small(text, if ok { p().text2 } else { p().warn_text }));
                }
                ui.label(t::icon_text(icon::SHIELD, 13.0, p().accent)).on_hover_text("Every device command passes the default-deny safety classifier");
            });
        });
    });
    let rect = r.response.rect;
    ctx.layer_painter(egui::LayerId::background()).hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p().border));
}

pub fn status_bar(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let r = egui::Panel::bottom("status").frame(egui::Frame::new().fill(p().window).inner_margin(egui::Margin { left: 8, right: 8, top: 4, bottom: 4 })).show(ui, |ui| {
        ui.horizontal(|ui| {
            match app.last_scan {
                Some(s) => ui.label(small(format!("Status last updated: {}", app.last_scan_text), p().text2)).on_hover_text(format!("{} s ago", s.elapsed().as_secs())),
                None => ui.label(small("Detecting disks…", p().text2)),
            };
            if app.closing.is_some() {
                ui.separator();
                ui.label(small("Stopping the running disk task, then closing. Do not power off…", p().warn_text));
            }
            if app.alerts.command_waiting() {
                ui.separator();
                ui.label(small("The alert command is off until you allow it on the Alerts page", p().warn_text));
            }
            if app.alerts.webhook_waiting() {
                ui.separator();
                ui.label(small("Enter the alert webhook again on the Alerts page", p().warn_text)).on_hover_text("The URL is never saved, so no alert reaches it until then.");
            } else if app.alerts.webhook_inactive() {
                ui.separator();
                ui.label(small("The alert webhook is off until you activate it on the Alerts page", p().warn_text));
            } else if app.alerts.no_destination() {
                ui.separator();
                ui.label(small("Alerts are on, but have no destination", p().warn_text));
            }
            if let Some(e) = &app.settings_error {
                ui.separator();
                ui.label(small(format!("Settings not saved: {e}"), p().crit_text));
            }
            if let Some(e) = &app.exported {
                ui.separator();
                ui.label(small(e, p().accent));
            }
            if !app.drives.is_empty() && app.drives.iter().all(|d| d.via == "descriptor") {
                ui.separator();
                ui.label(small("S.M.A.R.T. data unavailable", p().warn_text));
            }
            let text = small("Pre-OS edition: UEFI app and bootable Linux image (preview)", p().muted);
            let note = egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Small);
            // Only where a message has left room for it.
            if ui.available_width() >= note.size().x + 16.0 {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(note));
            }
        });
    });
    let rect = r.response.rect;
    ctx.layer_painter(egui::LayerId::background()).hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, p().border));
}

// ------------------------------------------------------------------------------------------------ left column

/// Disk cards, partitions and NAS hosts.
pub fn drive_list(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let mut changed = false;
    egui::Panel::left("drives").exact_size(312.0).resizable(false).frame(egui::Frame::new().fill(p().window).inner_margin(egui::Margin { left: 6, right: 4, top: 6, bottom: 6 })).show(ui, |ui| {
        let mut clicked = None;
        let mut clicked_volume = None;
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            if app.drives.is_empty() {
                t::panel(ui, 10, |ui| {
                    ui.label(small(if app.loading.is_some() { "Detecting disks…" } else { "No disks found." }, p().text2));
                });
            }
            let mut last_group = "";
            for (i, d) in app.drives.iter().enumerate() {
                let g = group_of(d);
                if g != last_group {
                    last_group = g;
                    ui.add_space(4.0);
                    ui.label(small(g, p().muted));
                }
                if disk_card(ui, app, d, i == app.selected, i).clicked() {
                    clicked = Some(i);
                }
            }
            if !app.volumes.is_empty() {
                ui.add_space(6.0);
                t::divider(ui);
                ui.add_space(4.0);
                for (i, v) in app.volumes.iter().enumerate() {
                    if volume_card(ui, v, app.volume_sel == Some(i), i).clicked() {
                        clicked_volume = Some(i);
                    }
                }
            }
            ui.add_space(6.0);
            t::divider(ui);
            ui.add_space(4.0);
            changed = nas_hosts(ui, &mut app.remotes, &app.remote_errors, &mut app.new_host, &mut app.new_sudo, app.loading.is_some());
        });
        if clicked_volume.is_some() {
            app.volume_sel = clicked_volume;
        }
        if let Some(i) = clicked {
            app.volume_sel = None;
            if app.selected != i {
                app.selected = i;
                app.history = None;
                app.smart_sel = None;
                app.anim_start = Instant::now();
            }
        }
    });
    if changed {
        if let Err(e) = crate::save_remotes(&app.remotes) {
            app.remote_errors.push(format!("could not save the host list: {e}"));
        }
        app.refresh(&ctx);
    }
}

/// One disk: model and size, status icon, Health and Temp bars, disk number and drive letters.
fn disk_card(ui: &mut Ui, app: &App, d: &Detected, selected: bool, i: usize) -> egui::Response {
    let r = health(d);
    let (ic, icol) = status_icon(&r);
    let (fill, stroke) = if selected { (p().sel, p().sel_border) } else { (p().panel, p().border) };
    let resp = egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, stroke))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin { left: 6, right: 8, top: 5, bottom: 6 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 3.0;
            let id = &d.drive.identity;
            let w = ui.available_width();
            let cap = format!("({})", size(id.capacity_bytes));
            let cap_w = ui.painter().layout_no_wrap(cap.clone(), FontId::new(11.5, FontFamily::Proportional), p().text2).size().x;
            let title = elided(ui, &id.model, FontId::new(12.5, t::fam(t::SEMIBOLD)), p().text, w - cap_w - 8.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let tw = title.size().x;
                let (rect, _) = ui.allocate_exact_size(egui::vec2(tw, 16.0), Sense::hover());
                ui.painter().galley(egui::pos2(rect.left(), rect.center().y - title.size().y / 2.0), title, p().text);
                ui.label(small(cap, p().text2));
            }).response.on_hover_text(&id.model);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                ui.allocate_ui_with_layout(egui::vec2(22.0, 40.0), Layout::top_down(Align::Center), |ui| {
                    ui.add_space(8.0);
                    ui.label(t::icon_text(ic, 18.0, icol));
                });
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    let right = |ui: &mut Ui, s: String| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(small(s, p().text2));
                        });
                    };
                    ui.horizontal(|ui| {
                        fixed_label(ui, 48.0, small("Health:", p().text2));
                        let hv = r.health;
                        t::value_bar(ui, 108.0, 16.0, f32::from(hv.unwrap_or(0)) / 100.0, t::health_color(hv), &hv.map(|h| format!("{h} %")).unwrap_or_else(|| "?".into()));
                        right(ui, format!("Disk: {}", d.index));
                    });
                    ui.horizontal(|ui| {
                        fixed_label(ui, 48.0, small("Temp.:", p().text2));
                        let te = dv_report::evaluate_temp(d);
                        let frac = te.current_c.map(|c| f32::from(c) / f32::from(te.limits.critical_c.max(1))).unwrap_or(0.0);
                        t::value_bar(ui, 108.0, 16.0, frac, temp_color(te.state), &te.current_c.map(|c| format!("{c} °C")).unwrap_or_else(|| "?".into()));
                        let l = letters(app, d.index);
                        right(ui, if l.is_empty() { d.via.to_string() } else { l });
                    });
                });
            });
        })
        .response;
    let click = ui.interact(resp.rect, ui.scope_id().with(("disk", i)), Sense::click());
    if click.hovered() && !selected {
        ui.painter().rect_stroke(resp.rect, CornerRadius::same(2), Stroke::new(1.0, p().sel_border), egui::StrokeKind::Inside);
    }
    click
}

fn volume_card(ui: &mut Ui, v: &dv_detect::Volume, selected: bool, i: usize) -> egui::Response {
    let (fill, stroke) = if selected { (p().sel, p().sel_border) } else { (p().panel, p().border) };
    let resp = egui::Frame::new().fill(fill).stroke(Stroke::new(1.0, stroke)).corner_radius(CornerRadius::same(2)).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.horizontal(|ui| {
            ui.label(t::bold(if v.label.is_empty() { v.name.clone() } else { format!("{} [{}]", v.name, v.label) }, 12.5));
            ui.label(small(format!("({})", size(v.total)), p().text2));
        });
        ui.horizontal(|ui| {
            fixed_label(ui, 70.0, small("Free space", p().text2));
            let frac = v.free as f32 / v.total.max(1) as f32;
            let col = if frac < 0.05 { p().crit } else if frac < 0.15 { p().warn } else { p().accent };
            t::value_bar(ui, 108.0, 16.0, frac, col, &size(v.free));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(small(v.disks.iter().map(|d| format!("Disk: {d}")).collect::<Vec<_>>().join(" "), p().text2));
            });
        });
    });
    let click = ui.interact(resp.response.rect, ui.scope_id().with(("volume", i)), Sense::click());
    if click.hovered() && !selected {
        ui.painter().rect_stroke(resp.response.rect, CornerRadius::same(2), Stroke::new(1.0, p().sel_border), egui::StrokeKind::Inside);
    }
    click
}

/// On Linux the app always runs as root, so `ssh` uses root's configuration.
const NAS_NOTE: &str = if cfg!(target_os = "linux") {
    "Read-only: runs smartctl over SSH. This app runs as root, so it uses root's SSH keys and known hosts (/root/.ssh), not your own. Nothing is installed on the NAS."
} else {
    "Read-only: runs smartctl over your SSH keys; nothing is installed on the NAS."
};

/// NAS hosts over SSH: configured hosts (removable), their last errors, and an add row. Returns true when the list
/// changed (the caller saves it and rescans).
fn nas_hosts(ui: &mut Ui, remotes: &mut Vec<crate::RemoteHost>, errors: &[String], new_host: &mut String, new_sudo: &mut bool, busy: bool) -> bool {
    let mut changed = false;
    ui.label(small("NAS hosts over SSH", p().muted));
    let mut remove = None;
    for (i, h) in remotes.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.label(t::icon_text(icon::PLUG, 12.0, p().muted));
            ui.label(mono_small(&h.target, p().text2));
            if h.sudo {
                ui.label(mono_small("sudo", p().muted));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                // A change during a scan would be missed until the next one, as with "Add".
                if ui.add_enabled(!busy, egui::Button::new(t::icon_text(icon::CROSS, 12.0, p().muted)).frame(false)).on_hover_text("Remove host").clicked() {
                    remove = Some(i);
                }
            });
        });
    }
    if let Some(i) = remove {
        remotes.remove(i);
        changed = true;
    }
    for e in errors {
        ui.label(small(e, p().warn_text));
    }
    let valid = dv_compat::remote::Remote::new(new_host.trim(), *new_sudo).is_ok();
    let edit = ui.add(egui::TextEdit::singleline(new_host).hint_text("user@nas.local").font(FontId::new(12.0, FontFamily::Monospace)).desired_width(f32::INFINITY));
    ui.horizontal(|ui| {
        ui.checkbox(new_sudo, small("sudo", p().text2)).on_hover_text("Run smartctl with sudo -n (it never prompts)");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (t::button(ui, "Add", Some(icon::PLUG), false, valid && !busy).clicked() || (enter && valid && !busy)) && !remotes.iter().any(|h| h.target == new_host.trim()) && remotes.len() < 32 {
                remotes.push(crate::RemoteHost { target: new_host.trim().to_string(), sudo: *new_sudo });
                new_host.clear();
                changed = true;
            }
        });
    });
    if !new_host.trim().is_empty() && !valid {
        ui.label(small("Use [user@]host[:port]", p().warn_text));
    }
    ui.label(small(NAS_NOTE, p().muted));
    changed
}

// ------------------------------------------------------------------------------------------------ right side

const TABS: [(Tab, &str); 8] = [
    (Tab::Overview, "Overview"),
    (Tab::Temperature, "Temperature"),
    (Tab::Smart, "S.M.A.R.T."),
    (Tab::Info, "Information"),
    (Tab::Performance, "Performance"),
    (Tab::Alerts, "Alerts"),
    (Tab::Tests, "Diagnostics"),
    (Tab::History, "History"),
];

fn tab_icon(tab: Tab) -> &'static str {
    match tab {
        Tab::Overview => icon::GAUGE,
        Tab::Temperature => icon::THERMO,
        Tab::Smart => icon::LIST,
        Tab::Info => icon::INFO,
        Tab::Performance => icon::BOLT,
        Tab::Alerts => icon::WARNING,
        Tab::Tests => icon::SCAN,
        Tab::History => icon::HISTORY,
    }
}

pub fn main(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    if let Some(v) = app.volume_sel.and_then(|i| app.volumes.get(i)).cloned() {
        let name = format!("Volume {}", v.name);
        tabs::show(ui, &[(icon::DRIVE, &name)], 0, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| volume_page(app, ui, &v));
        });
        return;
    }
    let Some(d) = app.drives.get(app.selected).cloned() else {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new(if app.loading.is_some() { "Detecting disks…" } else { "No disk selected" }).color(p().muted));
        });
        return;
    };
    let pages = TABS.map(|(tab, name)| (tab_icon(tab), name));
    let selected = TABS.iter().position(|(tab, _)| *tab == app.tab).unwrap_or(0);
    let clicked = tabs::show(ui, &pages, selected, |ui| {
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            match app.tab {
                Tab::Overview => overview(app, ui, ctx, &d),
                Tab::Temperature => temperature(app, ui, &d),
                Tab::Smart => smart(app, ui, &d),
                Tab::Info => information(app, ui, &d),
                Tab::Performance => performance_page(app, ui, &d),
                Tab::Alerts => alerts_page(app, ui, ctx, &d),
                Tab::Tests => tests(app, ui, ctx, &d),
                Tab::History => history(app, ui, &d),
            }
        });
    });
    if let Some(i) = clicked {
        app.tab = TABS[i].0;
        app.anim_start = Instant::now();
    }
}

fn indicator_text(i: Indicator) -> String {
    match i {
        Indicator::ThresholdExceeded(id) => format!("Attribute {id} ({}) is at or below its failure threshold", generic_name(id).unwrap_or("vendor specific")),
        Indicator::ReallocatedSectors => "Reallocated sectors: damaged sectors were moved to the spare area".into(),
        Indicator::PendingSectors => "Sectors waiting for reallocation (unreadable, not yet replaced)".into(),
        Indicator::OfflineUncorrectable => "Sectors the drive could not correct during offline scans".into(),
        Indicator::ReportedUncorrect => "Errors the drive could not correct while reading".into(),
        Indicator::UdmaCrc => "Interface CRC errors: check the cable and the port".into(),
        Indicator::SpinRetry => "Spin-up retries: the motor needed more than one attempt".into(),
        Indicator::SsdWear(id) => format!("Flash wear (attribute {id})"),
        Indicator::SsdSpare(id) => format!("Spare blocks consumed (attribute {id})"),
        Indicator::NvmeSpareBelowThreshold => "Available spare is below the drive's threshold".into(),
        Indicator::NvmeSpareLow => "Available spare is low".into(),
        Indicator::NvmeCriticalWarning(b) => format!("The drive raised NVMe critical warning bit {b}"),
        Indicator::NvmePercentageUsed => "Part of the rated write endurance is used".into(),
        Indicator::NvmeMediaErrors => "Media and data-integrity errors were recorded".into(),
        Indicator::NvmeThermalHistory => "The drive has spent time above its temperature thresholds".into(),
        Indicator::ScsiFailurePrediction => "The drive predicts its own failure".into(),
        Indicator::ScsiWarning => "The drive reports a warning condition".into(),
        Indicator::ScsiUncorrected => "Uncorrected read, write or verify errors".into(),
        Indicator::ScsiSsdWear => "Flash wear".into(),
    }
}

/// The explanation shown in the note box: what was found, and what to do.
fn explanation(d: &Detected, r: &HealthReport) -> (Vec<String>, String) {
    if r.health.is_none() {
        return (vec!["Disk Vanguard could not read this drive's health data.".into(), "USB enclosures and RAID controllers may need the extended compatibility backend. Virtual disks may omit health data.".into()], String::new());
    }
    let ssd = d.drive.is_ssd();
    let mut lines: Vec<String> = Vec::new();
    if r.reasons.is_empty() {
        lines.push(if ssd {
            "The status of the solid-state drive is perfect: no problematic or weak sectors were found.".into()
        } else {
            "The status of the hard disk is perfect: no problematic or weak sectors and no interface errors were found.".into()
        });
    }
    lines.extend(r.reasons.iter().map(|x| format!("{} (value {}, health −{} %).", indicator_text(x.indicator), x.value, x.penalty)));
    // Which values the score is based on, so the verdict can be checked.
    let basis: Vec<String> = match &d.drive.smart {
        SmartSource::Nvme(_) => ["Available Spare", "Percentage Used", "Media and Data Integrity Errors", "Critical Warning"].map(String::from).to_vec(),
        SmartSource::Ata(s) if ssd => [231u8, 177, 233, 202, 173, 169, 232, 170, 5, 187]
            .iter()
            .filter(|id| s.get(**id).is_some())
            .map(|id| d.drive.attribute_name(*id).to_string())
            .take(4)
            .collect(),
        SmartSource::Ata(_) => ["reallocated, pending and uncorrectable sectors", "interface CRC errors", "spin-up retries"].map(String::from).to_vec(),
        SmartSource::Scsi(_) => ["the drive's failure prediction", "uncorrected read/write/verify errors", "flash wear (SSDs)"].map(String::from).to_vec(),
        SmartSource::None => Vec::new(),
    };
    if !basis.is_empty() {
        lines.push(format!("Health is determined from {}: {}.", if ssd { "SSD-specific values" } else { "these values" }, basis.join(", ")));
    }
    if ssd {
        match d.drive.identity.trim {
            Some(true) => lines.push(match os_trim() {
                Some(false) if cfg!(windows) => "The drive supports TRIM, but Windows has it turned off (DisableDeleteNotify = 1). Turn it on with \"fsutil behavior set DisableDeleteNotify 0\" to preserve write speed and endurance.".into(),
                Some(true) if cfg!(windows) => "The drive supports TRIM, and Windows has it turned on, so free blocks are reported to the drive.".into(),
                Some(false) => "The drive supports TRIM, but this system does not trim it: the fstrim timer is off and no file system is mounted with discard. Turn the timer on with \"sudo systemctl enable --now fstrim.timer\" to preserve write speed and endurance.".into(),
                Some(true) => "The drive supports TRIM, and this system trims it (fstrim timer or discard mount option), so free blocks are reported to the drive.".into(),
                None => "The drive supports TRIM, which lets the operating system tell it which blocks are free. Keep TRIM enabled to preserve write speed and endurance.".into(),
            }),
            Some(false) => lines.push("The drive does not report TRIM support, so write speed may fall as it fills.".into()),
            None => {}
        }
    }
    let advice = match r.status() {
        Some(Status::Good) if r.reasons.is_empty() => "No action is needed.",
        Some(Status::Good) => "No action is needed now. New problems found by later scans will be listed here.",
        Some(Status::Warning) => "It is recommended to back up regularly and to watch this drive for new problems.",
        Some(Status::Critical) => "Back up the data now and plan to replace the drive.",
        None => "",
    };
    (lines, advice.into())
}

/// The note's edit box. It has its own id per drive, so text typed for one drive never ends up on another.
fn comment_edit(ui: &mut Ui, id: u64, text: &mut String) -> egui::Response {
    let width = ui.available_width();
    ui.add(egui::TextEdit::singleline(text).id(egui::Id::unique(("comment", id))).hint_text("Add a note about this disk").desired_width(width))
}

/// One-line free-text note about a disk (where it sits, what it holds), saved in the settings file as it is typed:
/// picking another disk or page, or closing the app, removes the edit box before it can report the end of editing.
fn comment_row(app: &mut App, ui: &mut Ui, id: u64) {
    let key = format!("comment.{id:016x}");
    let text = app.comments.entry(id).or_insert_with(|| crate::load_setting(&key).unwrap_or_default());
    let changed = ui.horizontal(|ui| {
        ui.label(RichText::new("Comment:").color(p().text2));
        comment_edit(ui, id, text).changed()
    });
    if changed.inner {
        let text = text.trim().to_string();
        app.save_settings(&[(&key, &text)]);
    }
}

/// For SSDs: total data written by the host (NVMe health log, or the vendor lifetime-writes attribute decoded to bytes).
fn lifetime_writes(d: &Detected) -> Option<(&'static str, String)> {
    if !d.drive.is_ssd() {
        return None;
    }
    let v = match &d.drive.smart {
        SmartSource::Nvme(h) => Some(tb(h.bytes_written())),
        SmartSource::Ata(s) => [241u8, 246, 233, 249].iter().find_map(|id| s.get(*id).and_then(|a| d.drive.attribute_raw_text(a)).filter(|t| t.ends_with("B"))),
        _ => None,
    };
    Some(("Lifetime writes:", v.unwrap_or_else(|| "—".into())))
}

/// Status icon, label, wide value bar and verdict word: one row of the Overview page.
fn score_row(ui: &mut Ui, label: &str, v: Option<u8>, tip: &str) {
    ui.horizontal(|ui| {
        let col = t::health_color(v);
        let ic = match v {
            Some(75..) => icon::CHECK,
            Some(_) => icon::WARNING,
            None => icon::INFO,
        };
        ui.label(t::icon_text(ic, 18.0, t::text_of(col)));
        fixed_label(ui, 96.0, RichText::new(label).color(p().text));
        let w = (ui.available_width() - 150.0).clamp(160.0, 360.0);
        t::value_bar(ui, w, 22.0, f32::from(v.unwrap_or(0)) / 100.0, col, &v.map(|h| format!("{h} %")).unwrap_or_else(|| "unknown".into()));
        ui.add_space(8.0);
        ui.label(t::bold(verdict(v), 13.0));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(t::icon_text(icon::INFO, 15.0, p().muted)).on_hover_text(tip);
        });
    });
}

fn overview(app: &mut App, ui: &mut Ui, ctx: &egui::Context, d: &Detected) {
    let r = health(d);
    let perf = dv_core::performance(&d.drive, &dv_core::PerfInputs { transfer_mode: None, native_sata: false, crc_events_31d: None }).map(|x| x.total);
    score_row(ui, "Performance:", perf.or(r.health.map(|_| 100)), "Performance falls with interface errors, slow transfer modes and seek degradation.");
    score_row(ui, "Health:", r.health, "Health falls with each problem the drive reports. Every deduction is listed in the box below.");
    ui.add_space(4.0);
    let (lines, advice) = explanation(d, &r);
    let (note, note_border) = match r.status() {
        Some(Status::Good) => (p().note_good, p().note_good_border),
        Some(Status::Critical) => (p().note_crit, p().note_crit_border),
        _ => (p().note, p().note_border),
    };
    egui::Frame::new().fill(note).stroke(Stroke::new(1.0, note_border)).corner_radius(CornerRadius::same(2)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(48.0);
        for l in &lines {
            ui.label(RichText::new(l).color(p().text));
        }
        if !advice.is_empty() {
            ui.add_space(6.0);
            ui.label(t::bold(&advice, 13.0));
        }
    });
    ui.add_space(4.0);
    let recs = history_records(app, d);
    let remaining = lifetime(&recs, d).map(|(days, more, _)| format!("{}{} days", if more { "more than " } else { "" }, grouped(days))).unwrap_or_else(|| "—".into());
    ui.horizontal_top(|ui| {
        egui::Grid::new("ov-figures").num_columns(2).spacing([24.0, 4.0]).show(ui, |ui| {
            for (k, v) in [
                ("Power on time:", power_on_text(d.drive.power_on_hours)),
                ("Estimated remaining lifetime:", remaining),
                lifetime_writes(d).unwrap_or_else(|| ("Total start/stop count:", d.drive.power_cycles.map(grouped).unwrap_or_else(|| "—".into()))),
            ] {
                ui.label(RichText::new(k).color(p().text2));
                ui.label(t::bold(v, 13.0));
                ui.end_row();
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            if t::button(ui, "Repeat test", Some(icon::REFRESH), false, app.loading.is_none()).on_hover_text("Read the health data of every disk again").clicked() {
                app.refresh(ctx);
            }
        });
    });
    ui.add_space(6.0);
    comment_row(app, ui, d.drive.id.0);
    ui.add_space(6.0);
    time_chart(ui, "Health (%)", &samples(&recs, |r| r.health.map(f32::from)), PerDay::Lowest, 200.0, Some(100.0), p().accent);
    for n in &d.notes {
        ui.label(small(format!("Note: {n}"), p().muted));
    }
}

/// The owner's own warning and critical limits for this drive. Saved with its adjustments, so `dvg`, alerts and the
/// monitor use them too.
fn temp_limit_controls(app: &mut App, ui: &mut Ui, d: &Detected) {
    use dv_core::adjust::{TEMP_CRITICAL_C, TEMP_WARNING_C};
    let drive_limits = dv_core::temp::limits_for(&d.drive);
    let mut list = dv_report::adjustments_for(d);
    let get = |k| list.iter().find(|a: &&dv_core::Adjustment| a.key == k && a.enabled && a.offset > 0).map(|a| a.offset as i64);
    let own = (get(TEMP_WARNING_C), get(TEMP_CRITICAL_C));
    if let Some(new) = ui.push_id(d.index, |ui| temp_limit_fields(ui, own, drive_limits)).inner {
        list.retain(|a| a.key != TEMP_WARNING_C && a.key != TEMP_CRITICAL_C);
        if let Some((warn, crit)) = new {
            list.push(dv_core::Adjustment { key: TEMP_WARNING_C, offset: warn as u64, enabled: true });
            list.push(dv_core::Adjustment { key: TEMP_CRITICAL_C, offset: crit.max(warn) as u64, enabled: true });
        }
        if let Err(e) = dv_report::set_adjustments(d, list) {
            app.exported = Some(format!("Could not save the limits: {e}"));
        }
    }
}

/// The limit fields. Returns what to save, once per change: a dragged value when the drag ends and a typed one when
/// it is entered, not each step on the way (which the monitor could alert on). `Some(None)` is a return to the
/// default limits.
fn temp_limit_fields(ui: &mut Ui, own: (Option<i64>, Option<i64>), drive: dv_core::TempLimits) -> Option<Option<(i64, i64)>> {
    let saved = (own.0.unwrap_or(drive.warning_c.into()), own.1.unwrap_or(drive.critical_c.into()));
    let draft = ui.scope_id().with("draft");
    let (mut warn, mut crit) = ui.data(|m| m.get_temp(draft)).unwrap_or(saved);
    let (mut reset, mut dragging) = (false, false);
    ui.horizontal(|ui| {
        let mut field = |ui: &mut Ui, value: &mut i64, max: i64| {
            let f = egui::DragValue::new(value).range(20..=max).clamp_existing_to_range(false).suffix(" °C").update_while_editing(false);
            dragging |= ui.add(f).dragged();
        };
        ui.label(RichText::new("Limits:").color(p().text2));
        ui.label(small("warning", p().text2));
        field(ui, &mut warn, 120);
        ui.label(small("critical", p().text2));
        field(ui, &mut crit, 130);
        if own != (None, None) {
            ui.label(small(format!("(custom, defaults {} / {} °C)", drive.warning_c, drive.critical_c), p().muted));
            reset = ui.small_button("Use defaults").clicked();
        } else {
            ui.label(small("(default limits for this disk)", p().muted));
        }
    });
    if dragging {
        ui.data_mut(|m| m.insert_temp(draft, (warn, crit)));
        return None;
    }
    ui.data_mut(|m| m.remove::<(i64, i64)>(draft));
    (reset || (warn, crit) != saved).then_some((!reset).then_some((warn, crit)))
}

/// Temperature figures from the history file plus the current reading.
struct TempStats {
    today_avg: Option<f32>,
    today_max: Option<i16>,
    /// (°C, Unix time) of the highest and lowest samples ever recorded.
    ever_max: Option<(i16, u64)>,
    ever_min: Option<(i16, u64)>,
}

fn temp_stats(recs: &[dv_history::Record], current: Option<i16>) -> TempStats {
    let now = now_s();
    let mut samples: Vec<(i16, u64)> = recs.iter().filter_map(|r| r.temp_c.map(|c| (c, r.time_s))).collect();
    if let Some(c) = current {
        samples.push((c, now));
    }
    let offset = utc_offset();
    let today: Vec<i16> = samples.iter().filter(|(_, t)| local_day(*t, offset) == local_day(now, offset)).map(|(c, _)| *c).collect();
    TempStats {
        today_avg: (!today.is_empty()).then(|| today.iter().map(|c| f32::from(*c)).sum::<f32>() / today.len() as f32),
        today_max: today.iter().copied().max(),
        // On ties the earliest sample is kept, so the date shows when the value was first reached.
        ever_max: samples.iter().copied().fold(None, |m: Option<(i16, u64)>, s| if m.is_none_or(|m| s.0 > m.0) { Some(s) } else { m }),
        ever_min: samples.iter().copied().fold(None, |m: Option<(i16, u64)>, s| if m.is_none_or(|m| s.0 < m.0) { Some(s) } else { m }),
    }
}

/// The highest temperature the drive itself has logged over its life (ATA attribute 194 min/max bytes), when present.
fn drive_lifetime_max(d: &Detected) -> Option<i16> {
    let SmartSource::Ata(s) = &d.drive.smart else { return None };
    let a = s.get(194)?;
    let (cur, min, max) = (a.raw[0], a.raw[2], a.raw[4]);
    (min > 0 && min <= cur && cur <= max && max < 100 && a.raw[1] == 0 && a.raw[3] == 0 && a.raw[5] == 0).then_some(i16::from(max))
}

/// Daily (average, maximum, minimum) temperatures in local days, oldest first, with "d/m" labels.
fn daily_temps(recs: &[dv_history::Record]) -> Vec<(String, f32, f32, f32)> {
    let offset = utc_offset();
    let mut out: Vec<(i64, f32, i16, i16, u32)> = Vec::new();
    for r in recs {
        let Some(c) = r.temp_c else { continue };
        let day = local_day(r.time_s, offset);
        match out.last_mut() {
            Some(last) if last.0 == day => {
                last.1 += f32::from(c);
                last.2 = last.2.max(c);
                last.3 = last.3.min(c);
                last.4 += 1;
            }
            _ => out.push((day, f32::from(c), c, c, 1)),
        }
    }
    out.into_iter()
        .map(|(day, sum, max, min, n)| {
            let (_, m, d) = civil(day);
            (format!("{d}/{m}"), sum / n as f32, f32::from(max), f32::from(min))
        })
        .collect()
}

fn temperature(app: &mut App, ui: &mut Ui, d: &Detected) {
    let te = dv_report::evaluate_temp(d);
    let recs = history_records(app, d);
    let st = temp_stats(&recs, te.current_c);
    let state_of = |c: i16| {
        if c >= te.limits.critical_c {
            TempState::Critical
        } else if c >= te.limits.warning_c {
            TempState::Warning
        } else {
            TempState::Normal
        }
    };
    // Bars run to a little past the critical limit, so a value at the limit is clearly near the end.
    let scale = f32::from(te.limits.critical_c) + 10.0;
    let row = |ui: &mut Ui, label: &str, v: Option<f32>, when: Option<u64>, mark: bool| {
        ui.horizontal(|ui| {
            let s = v.map_or(TempState::Unknown, |c| state_of(c.round() as i16));
            let ic = match s {
                TempState::Normal => icon::CHECK,
                TempState::Warning | TempState::Critical => icon::WARNING,
                TempState::Unknown => icon::INFO,
            };
            ui.add_sized([20.0, 22.0], egui::Label::new(t::icon_text(ic, 16.0, if mark { t::text_of(temp_color(s)) } else { Color32::TRANSPARENT })));
            fixed_label(ui, 250.0, RichText::new(label).color(p().text));
            let text = v.map(|c| if c.fract() == 0.0 { format!("{c:.0} °C") } else { format!("{c:.1} °C") }).unwrap_or_else(|| "—".into());
            t::value_bar(ui, 200.0, 20.0, v.map_or(0.0, |c| c / scale), temp_color(s), &text);
            if let Some(w) = when {
                ui.add_space(12.0);
                ui.label(RichText::new(local_time_text(w)).color(p().text2));
            }
        });
    };
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            row(ui, "Current temperature", te.current_c.map(f32::from), None, true);
            row(ui, "Average today", st.today_avg, None, true);
            row(ui, "Highest today", st.today_max.map(f32::from), None, true);
            if let Some(m) = drive_lifetime_max(d) {
                row(ui, "Highest over the drive's life (drive log)", Some(f32::from(m)), None, false);
            }
            row(ui, "Highest ever recorded", st.ever_max.map(|x| f32::from(x.0)), st.ever_max.map(|x| x.1), false);
            row(ui, "Lowest ever recorded", st.ever_min.map(|x| f32::from(x.0)), st.ever_min.map(|x| x.1), false);
        });
    });
    ui.add_space(6.0);
    let (msg, fill, border) = match te.state {
        TempState::Normal if te.limits.warning_c == te.limits.critical_c => (format!("Temperature is normal. The drive's limit is {} °C.", te.limits.critical_c), p().note_good, p().note_good_border),
        TempState::Normal => (format!("Temperature is normal. The drive warns at {} °C and is critical at {} °C.", te.limits.warning_c, te.limits.critical_c), p().note_good, p().note_good_border),
        TempState::Warning => (format!("The drive is running hot: at or above its {} °C warning limit. Improve airflow or reduce the load; long periods this hot shorten its life.", te.limits.warning_c), p().note, p().note_border),
        TempState::Critical => (format!("The drive is at or above its {} °C critical limit. Back up now and cool it down; it may throttle or shut down.", te.limits.critical_c), p().note_crit, p().note_crit_border),
        TempState::Unknown => ("The drive does not report its temperature.".to_string(), p().note, p().note_border),
    };
    egui::Frame::new().fill(fill).stroke(Stroke::new(1.0, border)).corner_radius(CornerRadius::same(2)).inner_margin(egui::Margin::same(10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(msg).color(p().text));
        let mut extra = Vec::new();
        if let SmartSource::Nvme(h) = &d.drive.smart {
            extra.push(format!("Time above the warning limit: {} min. Above the critical limit: {} min.", grouped(u64::from(h.warning_temp_minutes)), grouped(u64::from(h.critical_temp_minutes))));
            let sensors: Vec<String> = h.temp_sensors_k.iter().enumerate().filter(|(_, k)| **k != 0).map(|(i, k)| format!("sensor {} {} °C", i + 1, i32::from(*k) - 273)).collect();
            if !sensors.is_empty() {
                extra.push(format!("Other sensors: {}.", sensors.join(", ")));
            }
        }
        if let SmartSource::Ata(s) = &d.drive.smart
            && let Some(a) = s.get(194).or_else(|| s.get(190))
            && let Some(txt) = d.drive.attribute_raw_text(a)
        {
            extra.push(format!("Reported by the drive: {txt}."));
        }
        for e in extra {
            ui.label(RichText::new(e).color(p().text2));
        }
    });
    ui.add_space(6.0);
    temp_limit_controls(app, ui, d);
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        for (i, name) in ["Recent", "Daily average", "Daily maximum", "Daily minimum"].iter().enumerate() {
            if ui.selectable_label(app.temp_chart == i as u8, *name).clicked() {
                app.temp_chart = i as u8;
            }
        }
    });
    let (vals, labels): (Vec<f32>, Vec<String>) = if app.temp_chart == 0 {
        // The last day of samples, labelled with the time of day.
        let offset = utc_offset();
        let since = now_s().saturating_sub(86_400);
        let mut v: Vec<(f32, String)> = recs
            .iter()
            .filter(|r| r.time_s >= since)
            .filter_map(|r| r.temp_c.map(|c| (f32::from(c), { let s = (r.time_s as i64 + offset).rem_euclid(86_400); format!("{:02}:{:02}", s / 3600, s / 60 % 60) })))
            .collect();
        if v.is_empty() && let Some(c) = te.current_c {
            v.push((f32::from(c), "now".into()));
        }
        v.into_iter().unzip()
    } else {
        daily_temps(&recs).into_iter().rev().take(60).rev().map(|(l, avg, max, min)| ([avg, max, min][usize::from(app.temp_chart - 1)], l)).unzip()
    };
    let max = vals.iter().copied().fold(f32::from(te.limits.critical_c), f32::max).max(60.0);
    // A multiple of 20, so the four grid steps land on whole degrees.
    egui::Frame::new().stroke(Stroke::new(1.0, p().border)).show(ui, |ui| t::line_chart(ui, 220.0, &vals, (max / 20.0).ceil() * 20.0, p().crit, &labels));
}

fn smart(app: &mut App, ui: &mut Ui, d: &Detected) {
    match &d.drive.smart {
        SmartSource::Ata(s) => {
            if let Some(f) = d.drive.attribute_family() {
                ui.label(small(format!("Attribute names: {} attribute set", f.name), p().muted));
            }
            let heads = ["No.", "Attribute", "Thresh.", "Value", "Worst", "Status", "Data", "Decoded"];
            let widths = [44.0, 0.0, 56.0, 50.0, 50.0, 110.0, 118.0, 0.0];
            let fixed: f32 = widths.iter().sum();
            let flex = ((ui.available_width() - fixed) / 2.0).max(120.0);
            let w: Vec<f32> = widths.iter().map(|x| if *x == 0.0 { flex } else { *x }).collect();
            let row = |ui: &mut Ui, h: f32, fill: Color32, f: &mut dyn FnMut(&egui::Painter, &[egui::Rect])| -> egui::Response {
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::click());
                let pt = ui.painter();
                pt.rect_filled(rect, CornerRadius::ZERO, fill);
                pt.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, p().track));
                let mut x = rect.left() + 4.0;
                let cells: Vec<egui::Rect> = w.iter().map(|cw| {
                    let c = egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(*cw - 6.0, h));
                    x += cw;
                    c
                }).collect();
                f(pt, &cells);
                resp
            };
            ui.spacing_mut().item_spacing.y = 0.0;
            row(ui, 22.0, p().panel_alt, &mut |pt, c| {
                for (i, h) in heads.iter().enumerate() {
                    pt.text(c[i].left_center(), egui::Align2::LEFT_CENTER, *h, FontId::new(12.0, t::fam(t::MEDIUM)), p().text2);
                }
            });
            let adjusted = dv_report::adjustments_for(d);
            for (k, a) in s.iter().enumerate() {
                let sel = app.smart_sel == Some(a.id);
                let bad = a.failing_now();
                let fill = if sel { p().sel } else if k % 2 == 1 { p().panel_alt } else { p().panel };
                let name = d.drive.attribute_name(a.id);
                let decoded = d.drive.attribute_raw_text(a).unwrap_or_default();
                let font = FontId::new(12.5, FontFamily::Proportional);
                let mf = FontId::new(12.0, FontFamily::Monospace);
                let resp = row(ui, 22.0, fill, &mut |pt, c| {
                    let txt = |pt: &egui::Painter, r: egui::Rect, s: &str, f: &FontId, col: Color32| {
                        let mut j = egui::text::LayoutJob::simple_singleline(s.to_string(), f.clone(), col);
                        j.wrap = egui::text::TextWrapping { max_width: r.width(), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                        let g = pt.layout_job(j);
                        pt.galley(egui::pos2(r.left(), r.center().y - g.size().y / 2.0), g, col);
                    };
                    let (sic, scol) = if bad { (icon::CROSS, p().crit_text) } else { (icon::CHECK, p().good_text) };
                    pt.text(c[0].left_center(), egui::Align2::LEFT_CENTER, sic, FontId::new(13.0, FontFamily::Proportional), scol);
                    pt.text(c[0].left_center() + egui::vec2(18.0, 0.0), egui::Align2::LEFT_CENTER, a.id.to_string(), mf.clone(), p().text);
                    txt(pt, c[1], name, &font, p().text);
                    txt(pt, c[2], &a.threshold.map(|v| v.to_string()).unwrap_or_else(|| "—".into()), &mf, p().text);
                    txt(pt, c[3], &a.current.to_string(), &mf, p().text);
                    txt(pt, c[4], &a.worst.to_string(), &mf, p().text);
                    let adj = adjusted.iter().find(|x| x.key == u16::from(a.id));
                    let status = match adj {
                        Some(x) if !x.enabled => "Not counted".to_string(),
                        Some(x) => format!("Offset −{}", grouped(x.offset)),
                        None if bad => "FAILING".to_string(),
                        None if a.prefailure() => "OK".to_string(),
                        None => "OK (advisory)".to_string(),
                    };
                    let status = status.as_str();
                    txt(pt, c[5], status, &font, if bad { p().crit_text } else { p().text });
                    let hex: String = a.raw[..6].iter().rev().map(|b| format!("{b:02X}")).collect();
                    txt(pt, c[6], &hex, &FontId::new(12.0, t::fam(t::MONO_MEDIUM)), p().text);
                    txt(pt, c[7], &decoded, &font, p().text2);
                });
                if resp.clicked() {
                    app.smart_sel = Some(a.id);
                }
            }
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.add_space(8.0);
            if let Some(a) = app.smart_sel.and_then(|id| s.get(id)) {
                t::group(ui, d.drive.attribute_name(a.id), |ui| {
                    egui::Grid::new("attr-detail").num_columns(2).spacing([24.0, 3.0]).show(ui, |ui| {
                        let mut kv = |k: &str, v: String| {
                            ui.label(RichText::new(k).color(p().text2));
                            ui.label(t::mono(v, 12.5));
                            ui.end_row();
                        };
                        kv("Attribute", format!("{} (0x{:02X})", a.id, a.id));
                        kv("Type", if a.prefailure() { "Pre-failure: a value at the threshold predicts failure".into() } else { "Advisory: informational".into() });
                        kv("Normalized / worst / threshold", format!("{} / {} / {}", a.current, a.worst, a.threshold.map(|v| v.to_string()).unwrap_or_else(|| "—".into())));
                        kv("Raw", grouped(a.raw48()));
                        if let Some(txt) = d.drive.attribute_raw_text(a) {
                            kv("Decoded", txt);
                        }
                    });
                    ui.add_space(6.0);
                    let pts = attr_points(app, d, a.id);
                    ui.checkbox(&mut app.attr_normalized, "Chart the normalized value instead of the raw value");
                    let series: Vec<(u64, f32)> = pts.iter().map(|(t, cur, raw)| (*t, if app.attr_normalized { f32::from(*cur) } else { *raw as f32 })).collect();
                    let what = if app.attr_normalized { "normalized value" } else { "raw value" };
                    history_chart(ui, &format!("{}: {what}", d.drive.attribute_name(a.id)), &series, p().accent);
                    if pts.len() < 2 {
                        ui.label(small("The chart fills as the app or the background monitor takes samples (every few minutes while open).", p().muted));
                    }
                    ui.add_space(6.0);
                    adjust_controls(app, ui, d, u16::from(a.id), a.raw48() & 0xFFFF_FFFF);
                });
            } else {
                ui.label(small("Select an attribute to see its details.", p().muted));
            }
        }
        SmartSource::Nvme(h) => {
            // Fields the history file keeps can be charted: (pick, unit).
            type Pick = fn(&dv_history::Record) -> Option<f32>;
            // (label, value, summary-history pick, attribute-history field id)
            type Row = (String, String, Option<(Pick, &'static str)>, u8);
            let temp: Pick = |r| r.temp_c.map(f32::from);
            let hours: Pick = |r| Some(r.power_on_hours as f32);
            let read: Pick = |r| (r.read_mb > 0).then(|| r.read_mb as f32 / 1e6);
            let written: Pick = |r| (r.written_mb > 0).then(|| r.written_mb as f32 / 1e6);
            let errors: Pick = |r| Some(r.problems as f32);
            let mut rows: Vec<Row> = vec![
                ("Critical warning".into(), format!("0x{:02X}", h.critical_warning), None, 1),
                ("Composite temperature".into(), h.temperature_c().map(|x| format!("{x} °C")).unwrap_or_else(|| "—".into()), Some((temp, "°C")), 2),
                ("Available spare".into(), format!("{} %", h.available_spare), None, 3),
                ("Available spare threshold".into(), format!("{} %", h.available_spare_threshold), None, 4),
                ("Percentage used".into(), format!("{} %", h.percentage_used), None, 5),
                ("Data units read".into(), format!("{} ({})", grouped(h.data_units_read as u64), tb(h.bytes_read())), Some((read, "TB")), 6),
                ("Data units written".into(), format!("{} ({})", grouped(h.data_units_written as u64), tb(h.bytes_written())), Some((written, "TB")), 7),
                ("Host read commands".into(), grouped(h.host_read_commands as u64), None, 8),
                ("Host write commands".into(), grouped(h.host_write_commands as u64), None, 9),
                ("Controller busy time".into(), format!("{} min", grouped(h.controller_busy_minutes as u64)), None, 10),
                ("Power cycles".into(), grouped(h.power_cycles as u64), None, 11),
                ("Power on hours".into(), grouped(h.power_on_hours as u64), Some((hours, "h")), 12),
                ("Unsafe shutdowns".into(), grouped(h.unsafe_shutdowns as u64), None, 13),
                ("Media and data integrity errors".into(), grouped(h.media_errors as u64), Some((errors, "")), 14),
                ("Error information log entries".into(), grouped(h.error_log_entries as u64), None, 15),
                ("Warning temperature time".into(), format!("{} min", grouped(u64::from(h.warning_temp_minutes))), None, 16),
                ("Critical temperature time".into(), format!("{} min", grouped(u64::from(h.critical_temp_minutes))), None, 17),
            ];
            for (i, k) in h.temp_sensors_k.iter().enumerate().filter(|(_, k)| **k != 0) {
                rows.push((format!("Temperature sensor {}", i + 1), format!("{} °C ({k} K)", i32::from(*k) - 273), None, 18 + i as u8));
            }
            egui::Grid::new("nvme").num_columns(2).striped(true).spacing([32.0, 5.0]).min_col_width(240.0).show(ui, |ui| {
                ui.label(t::medium("NVMe health log field", 12.0).color(p().text2));
                ui.label(t::medium("Value", 12.0).color(p().text2));
                ui.end_row();
                for (i, (k, v, _, _)) in rows.iter().enumerate() {
                    if ui.selectable_label(app.smart_sel == Some(i as u8), k.as_str()).clicked() {
                        app.smart_sel = Some(i as u8);
                    }
                    ui.label(t::mono(v, 12.5));
                    ui.end_row();
                }
            });
            ui.add_space(8.0);
            match app.smart_sel.and_then(|i| rows.get(usize::from(i))).cloned() {
                Some((k, _, pick, id)) => {
                    let pts: Vec<(u64, f32)> = attr_points(app, d, id).iter().map(|(t, _, raw)| (*t, *raw as f32)).collect();
                    if pts.len() < 2
                        && let Some((pick, unit)) = pick
                    {
                        // Older samples from the summary history, recorded before attribute snapshots existed.
                        let recs = history_records(app, d);
                        let older = samples(&recs, pick);
                        history_chart(ui, &if unit.is_empty() { format!("{k}: history") } else { format!("{k}: history ({unit})") }, &older, p().accent);
                    } else {
                        history_chart(ui, &format!("{k}: history"), &pts, p().accent);
                    }
                    if k == "Media and data integrity errors" {
                        ui.add_space(6.0);
                        adjust_controls(app, ui, d, dv_core::adjust::NVME_MEDIA_ERRORS, u64::try_from(h.media_errors).unwrap_or(u64::MAX));
                    }
                }
                None => {
                    ui.label(small("Select a field to see its history.", p().muted));
                }
            }
        }
        SmartSource::Scsi(sc) => {
            egui::Grid::new("scsi").num_columns(2).striped(true).spacing([32.0, 5.0]).min_col_width(240.0).show(ui, |ui| {
                ui.label(t::medium("SCSI health field", 12.0).color(p().text2));
                ui.label(t::medium("Value", 12.0).color(p().text2));
                ui.end_row();
                for (k, v) in dv_report::scsi_rows(sc) {
                    ui.label(k);
                    ui.label(t::mono(v, 12.5));
                    ui.end_row();
                }
            });
        }
        SmartSource::None => {
            ui.label(RichText::new("S.M.A.R.T. data unavailable for this disk.").color(p().warn_text));
        }
    }
}

/// History of one attribute of the selected drive, from its attribute history file: (time, normalized, raw).
fn attr_points(app: &mut App, d: &Detected, id: u8) -> Vec<(u64, u8, u64)> {
    let key = format!("{}|{}", dv_report::drive_key(d), app.last_scan_text);
    if app.attr_cache.as_ref().is_none_or(|(k, i, _)| *k != key || *i != id) {
        let path = dv_report::attr_history_path(d);
        let snaps = if path.exists() { dv_history::AttrRing::open(&path, dv_history::ATTR_CAPACITY).and_then(|mut r| r.read_all()).unwrap_or_default() } else { Vec::new() };
        let pts = snaps.iter().filter_map(|s| s.values.iter().find(|v| v.id == id).map(|v| (s.time_s, v.current, v.raw))).collect();
        app.attr_cache = Some((key, id, pts));
    }
    app.attr_cache.as_ref().map(|c| c.2.clone()).unwrap_or_default()
}

/// Which of a day's samples a chart shows when it draws one point per day.
#[derive(Clone, Copy)]
enum PerDay {
    Lowest,
    Highest,
    Last,
}

impl PerDay {
    fn pick(self, kept: f32, next: f32) -> f32 {
        match self {
            PerDay::Lowest => kept.min(next),
            PerDay::Highest => kept.max(next),
            PerDay::Last => next,
        }
    }

    fn caption(self) -> &'static str {
        match self {
            PerDay::Lowest => "lowest of each day",
            PerDay::Highest => "highest of each day",
            PerDay::Last => "last reading of each day",
        }
    }
}

/// Values and x labels for `(time, value)` samples, oldest first, and whether they were reduced to one point per day.
/// Samples spanning less than two days are all kept, labelled with their time of day. Longer histories get one point
/// per local day, labelled "d/m", so that each date appears once and a day with many samples does not fill the chart.
/// `offset` is the local offset from UTC in seconds.
fn chart_points(pts: &[(u64, f32)], per_day: PerDay, offset: i64) -> (Vec<f32>, Vec<String>, bool) {
    let local = |t: u64| t as i64 + offset;
    if pts.last().zip(pts.first()).is_none_or(|(l, f)| l.0.saturating_sub(f.0) < 2 * 86_400) {
        let (v, l) = pts
            .iter()
            .map(|&(t, v)| {
                let s = local(t).rem_euclid(86_400);
                (v, format!("{:02}:{:02}", s / 3600, s / 60 % 60))
            })
            .unzip();
        return (v, l, false);
    }
    let mut days: Vec<(i64, f32)> = Vec::new();
    for &(t, v) in pts {
        let day = local(t).div_euclid(86_400);
        match days.last_mut() {
            Some(last) if last.0 == day => last.1 = per_day.pick(last.1, v),
            _ => days.push((day, v)),
        }
    }
    let (v, l) = days
        .into_iter()
        .map(|(day, v)| {
            let (_, m, d) = civil(day);
            (v, format!("{d}/{m}"))
        })
        .unzip();
    (v, l, true)
}

/// A captioned line chart of `(time, value)` samples, oldest first (see [`chart_points`]). `max` is the top of the
/// scale; without one, a round value above the highest point is used.
fn time_chart(ui: &mut Ui, title: &str, pts: &[(u64, f32)], per_day: PerDay, height: f32, max: Option<f32>, color: Color32) {
    let (vals, labels, daily) = chart_points(pts, per_day, utc_offset());
    ui.horizontal(|ui| {
        ui.label(t::medium(title, 12.5).color(p().text2));
        if daily {
            ui.label(small(format!("({})", per_day.caption()), p().muted));
        }
    });
    let max = max.unwrap_or_else(|| nice_max(vals.iter().copied().fold(0.0, f32::max)));
    egui::Frame::new().stroke(Stroke::new(1.0, p().border)).show(ui, |ui| t::line_chart(ui, height, &vals, max, color, &labels));
}

/// A titled history chart of an attribute's `(time, value)` samples.
fn history_chart(ui: &mut Ui, title: &str, pts: &[(u64, f32)], color: Color32) {
    time_chart(ui, title, pts, PerDay::Last, 180.0, None, color);
}

/// "Count in health" and offset controls for one attribute (`key`), whose counter currently reads `count`.
/// Changes are saved at once and apply to the CLI and the background monitor too.
fn adjust_controls(app: &mut App, ui: &mut Ui, d: &Detected, key: dv_core::adjust::Key, count: u64) {
    let mut list = dv_report::adjustments_for(d);
    let mut cur = list.iter().find(|x| x.key == key).copied().unwrap_or(dv_core::Adjustment { key, offset: 0, enabled: true });
    let before = cur;
    ui.horizontal(|ui| {
        ui.checkbox(&mut cur.enabled, "Count in health");
        ui.add_space(16.0);
        ui.label(RichText::new("Offset:").color(p().text2));
        if ui.small_button("−").clicked() {
            cur.offset = cur.offset.saturating_sub(1);
        }
        ui.label(t::mono(grouped(cur.offset), 12.5));
        if ui.small_button("+").clicked() {
            cur.offset = cur.offset.saturating_add(1);
        }
        if ui.small_button("Accept current value").on_hover_text("Treat the events counted so far as known; only new ones lower the health").clicked() {
            cur.offset = count;
        }
        if cur.is_active() && ui.small_button("Reset").clicked() {
            cur = dv_core::Adjustment { key, offset: 0, enabled: true };
        }
    });
    ui.label(small("Offsets and exclusions change only the health score, never the values shown. They are saved for this drive and also used by dvg and the background monitor.", p().muted));
    if cur != before {
        list.retain(|x| x.key != key);
        list.push(cur);
        if let Err(e) = dv_report::set_adjustments(d, list) {
            app.exported = Some(format!("Could not save the adjustment: {e}"));
        }
        app.history = None;
    }
}

/// A round chart top at or above `v` (1, 2 or 5 times a power of ten, times 4 grid steps).
fn nice_max(v: f32) -> f32 {
    if v <= 0.0 || !v.is_finite() {
        return 4.0;
    }
    let step = v / 4.0;
    let mag = 10f32.powf(step.log10().floor());
    let unit = [1.0, 2.0, 2.5, 5.0, 10.0].into_iter().map(|m| m * mag).find(|u| *u >= step).unwrap_or(10.0 * mag);
    unit * 4.0
}

/// Owner of a PCI vendor id, for the common storage controller makers.
fn pci_vendor(id: u16) -> Option<&'static str> {
    Some(match id {
        0x144D => "Samsung",
        0x15B7 | 0x1B96 => "Western Digital / SanDisk",
        0x1C5C => "SK hynix",
        0x8086 => "Intel",
        0x1987 => "Phison",
        0x126F => "Silicon Motion",
        0x1E0F => "Kioxia",
        0x1179 => "Toshiba",
        0x1344 | 0xC0A9 => "Micron / Crucial",
        0x1B4B => "Marvell",
        0x1CC1 => "ADATA",
        0x1E4B => "Maxio",
        0x2646 => "Kingston",
        0x1BB1 => "Seagate",
        0x1D79 => "Transcend",
        0x10EC => "Realtek",
        0x1E49 => "YMTC",
        _ => return None,
    })
}

fn bus_text(b: dv_core::BusKind) -> &'static str {
    use dv_core::BusKind::*;
    match b {
        Ata => "ATA",
        Sata => "SATA",
        Usb => "USB",
        Nvme => "NVMe (PCI Express)",
        Scsi => "SCSI",
        Sas => "SAS",
        Mmc => "eMMC / SD",
        Unknown => "Unknown",
    }
}

fn media_text(m: dv_core::MediaKind) -> &'static str {
    use dv_core::MediaKind::*;
    match m {
        Hdd => "Hard disk",
        Ssd => "Solid-state drive",
        Nvme => "NVMe solid-state drive",
        Unknown => "Unknown",
    }
}

fn yes_no(b: bool) -> String {
    if b { "Yes".into() } else { "No".into() }
}

fn supported(b: bool) -> String {
    if b { "Supported".into() } else { "Not supported".into() }
}

/// A collapsible, open-by-default section holding a property table.
fn info_section(ui: &mut Ui, title: &str, rows: &[(&str, String)]) {
    egui::CollapsingHeader::new(t::medium(title, 13.0).color(p().text)).id_salt(title).default_open(true).show(ui, |ui| {
        egui::Grid::new(title).num_columns(2).striped(true).spacing([32.0, 4.0]).min_col_width(260.0).show(ui, |ui| {
            for (k, v) in rows {
                ui.label(RichText::new(*k).color(p().text2));
                ui.label(t::mono(v, 12.5));
                ui.end_row();
            }
        });
    });
    ui.add_space(4.0);
}

fn information(app: &mut App, ui: &mut Ui, d: &Detected) {
    let id = &d.drive.identity;
    let vols: Vec<dv_detect::Volume> = app.volumes.iter().filter(|v| v.disks.contains(&d.index)).cloned().collect();
    {
        info_section(
            ui,
            "Disk summary",
            &[
                ("Disk number", d.index.to_string()),
                ("Interface", bus_text(id.bus).into()),
                ("Transport used", d.via.to_string()),
                ("Device path", d.path.clone()),
                ("Model", id.model.clone()),
                ("Firmware revision", id.firmware.clone()),
                ("Serial number", sn(&id.serial)),
                ("Capacity", format!("{} ({} bytes)", size(id.capacity_bytes), grouped(id.capacity_bytes))),
                ("Media", format!("{}{}", media_text(id.media), id.rpm.map(|r| format!(", {r} rpm")).unwrap_or_default())),
                ("TRIM", id.trim.map(supported).unwrap_or_else(|| "—".into())),
                ("Model family", d.drive.db.as_ref().map(|db| format!("{} (smartmontools drive database)", db.family)).unwrap_or_else(|| "—".into())),
                ("Attribute set", d.drive.attribute_family().map(|f| f.name.to_string()).unwrap_or_else(|| "generic".into())),
                ("Power on time", power_on_text(d.drive.power_on_hours)),
                ("Power cycles", d.drive.power_cycles.map(grouped).unwrap_or_else(|| "—".into())),
            ],
        );
        let known = dv_core::ssd_db::lookup(&id.model);
        let form = known.map(|k| k.form_factor).filter(|f| !f.is_empty()).or_else(|| dv_core::ssd_db::form_factor_from_model(&id.model));
        let mut disk_rows: Vec<(&str, String)> = Vec::new();
        if let Some(f) = form {
            disk_rows.push(("Form factor", f.to_string()));
        }
        if let Some(k) = known {
            if !k.controller.is_empty() {
                disk_rows.push(("SSD controller", k.controller.to_string()));
            }
            let nand = k.nand_text();
            if !nand.is_empty() {
                disk_rows.push(("NAND type", nand));
            }
            if let Some(dram) = k.dram {
                disk_rows.push(("DRAM cache", if dram { "Yes".into() } else { "No".into() }));
            }
        }
        if let Some((_, cur, _)) = app.links.iter().find(|l| l.0 == d.index) {
            disk_rows.push(("Disk interface", cur.clone()));
        }
        if !disk_rows.is_empty() {
            info_section(ui, "Disk information", &disk_rows);
        }
        if !vols.is_empty() {
            let rows: Vec<(&str, String)> = vols
                .iter()
                .map(|v| (v.name.as_str(), format!("{}{} free of {}", if v.label.is_empty() { String::new() } else { format!("[{}] ", v.label) }, size(v.free), size(v.total))))
                .collect();
            info_section(ui, "Volumes on this disk", &rows);
        }
        if let Some(nv) = d.drive.nvme.as_deref() {
            nvme_sections(app, ui, nv, d.index);
        }
        if !d.notes.is_empty() {
            let rows: Vec<(&str, String)> = d.notes.iter().map(|n| ("Note", n.clone())).collect();
            info_section(ui, "Notes", &rows);
        }
    }
}

/// Largest power of two (up to 1 MiB) that divides a partition's start offset.
fn alignment(start: u64) -> u64 {
    if start == 0 { 1 << 20 } else { (1u64 << start.trailing_zeros().min(20)).min(1 << 20) }
}

/// Partition and volume details, and a used / free chart, for a volume picked in the left panel.
fn volume_page(app: &App, ui: &mut Ui, v: &dv_detect::Volume) {
    let used = v.total.saturating_sub(v.free);
    let with_bytes = |b: u64| format!("{} ({} bytes)", size(b), grouped(b));
    let disks: Vec<String> = v
        .disks
        .iter()
        .map(|i| match app.drives.iter().find(|d| d.index == *i) {
            Some(d) => format!("{i}: {}", d.drive.identity.model),
            None => i.to_string(),
        })
        .collect();
    let mut rows: Vec<(&str, String)> = vec![
        ("Volume", v.name.clone()),
        ("Label", if v.label.is_empty() { "—".into() } else { v.label.clone() }),
        ("Physical disk", if disks.is_empty() { "—".into() } else { disks.join(", ") }),
        ("File system", if v.fs.is_empty() { "—".into() } else { v.fs.clone() }),
    ];
    if let Some(s) = v.serial {
        rows.push(("Volume serial number", sn(&format!("{:04X}-{:04X}", s >> 16, s & 0xFFFF))));
    }
    rows.extend([("Total space", with_bytes(v.total)), ("Free space", with_bytes(v.free)), ("Used space", with_bytes(used))]);
    info_section(ui, "Volume", &rows);
    let mut part: Vec<(&str, String)> = Vec::new();
    if let Some(pt) = &v.partition {
        if !pt.style.is_empty() {
            part.push(("Partition style", pt.style.to_string()));
        }
        if let Some(n) = pt.number {
            part.push(("Partition number", n.to_string()));
        }
        if let Some(s) = pt.start {
            part.push(("Start offset", format!("{} bytes", grouped(s))));
            let al = alignment(s);
            part.push(("Alignment", if al >= 1 << 20 { format!("{} MB", al >> 20) } else { format!("{} KB", al >> 10) }));
        }
        part.push(("Length", format!("{} bytes", grouped(pt.length))));
    }
    if v.cluster_bytes > 0 {
        part.extend([
            ("Allocation unit size", format!("{} bytes", grouped(v.cluster_bytes))),
            ("Total allocation units", grouped(v.total / v.cluster_bytes)),
            ("Free allocation units", grouped(v.free / v.cluster_bytes)),
            ("Used allocation units", grouped(used / v.cluster_bytes)),
        ]);
    }
    if !part.is_empty() {
        info_section(ui, "Partition", &part);
    }
    ui.add_space(6.0);
    let free_frac = v.free as f32 / v.total.max(1) as f32;
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(220.0, 200.0), Sense::hover());
        pie(ui.painter(), rect.center(), 90.0, 1.0 - free_frac, p().accent, p().track);
        ui.vertical(|ui| {
            ui.add_space(70.0);
            for (col, name, frac) in [(p().accent, "Used space", 1.0 - free_frac), (p().track, "Free space", free_frac)] {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), Sense::hover());
                    ui.painter().rect_filled(r, CornerRadius::ZERO, col);
                    ui.painter().rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.0, p().border), egui::StrokeKind::Inside);
                    ui.label(RichText::new(format!("{name}  {:.2} %", frac * 100.0)).color(p().text));
                });
            }
        });
    });
}

/// A filled pie: `frac` of the circle in `a`, the rest in `b`, starting at twelve o'clock and running clockwise.
fn pie(pt: &egui::Painter, c: egui::Pos2, r: f32, frac: f32, a: Color32, b: Color32) {
    let frac = frac.clamp(0.0, 1.0);
    let mut mesh = egui::epaint::Mesh::default();
    let steps = 96;
    let at = |k: usize| {
        let ang = k as f32 / steps as f32 * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
        c + egui::vec2(ang.cos(), ang.sin()) * r
    };
    let split = (frac * steps as f32).round() as usize;
    for k in 0..steps {
        let col = if k < split { a } else { b };
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(c, col);
        mesh.colored_vertex(at(k), col);
        mesh.colored_vertex(at(k + 1), col);
        mesh.add_triangle(base, base + 1, base + 2);
    }
    pt.add(egui::Shape::mesh(mesh));
    pt.circle_stroke(c, r, Stroke::new(1.0, p().border));
}

fn nvme_sections(app: &mut App, ui: &mut Ui, nv: &dv_core::NvmeIdentify, index: u32) {
    let c = &nv.controller;
    let (maj, min, ter) = c.version_triple();
    let vendor = |v: u16| format!("0x{v:04X}{}", pci_vendor(v).map(|n| format!(" ({n})")).unwrap_or_default());
    let kelvin = |k: u16| if k == 0 { "Not reported".to_string() } else { format!("{k} K ({} °C)", i32::from(k) - 273) };
    let mut rows: Vec<(&str, String)> = vec![
        ("NVMe version", if c.version == 0 { "1.0 or 1.1 (not reported)".into() } else if ter == 0 { format!("{maj}.{min}") } else { format!("{maj}.{min}.{ter}") }),
        ("PCI vendor ID", vendor(c.vid)),
        ("PCI subsystem vendor ID", vendor(c.ssvid)),
        ("IEEE OUI", format!("{:02X}-{:02X}-{:02X}", (c.ieee_oui >> 16) & 0xFF, (c.ieee_oui >> 8) & 0xFF, c.ieee_oui & 0xFF)),
        ("Namespaces", c.number_of_namespaces.to_string()),
        ("Total NVM capacity", if c.tnvmcap == 0 { "Not reported".into() } else { format!("{} bytes", grouped(u64::try_from(c.tnvmcap).unwrap_or(u64::MAX))) }),
        ("Warning composite temperature", kelvin(c.wctemp_k)),
        ("Critical composite temperature", kelvin(c.cctemp_k)),
    ];
    if let Some((_, cur, max)) = app.links.iter().find(|l| l.0 == index) {
        rows.push(("Highest supported link", max.clone()));
        rows.push(("Negotiated link", cur.clone()));
    }
    if let Some(x) = &c.details {
        let pow2 = |n: u8| 1u64.checked_shl(u32::from(n)).unwrap_or(0);
        rows.extend([
            ("Controller ID", x.controller_id.to_string()),
            ("Recommended arbitration burst", format!("{} commands", pow2(x.rab))),
            ("Multi-path and sharing capabilities", format!("0x{:02X}", x.cmic)),
            ("Maximum data transfer size", if x.mdts == 0 { "No limit".into() } else { format!("{} pages (2^{}), {} KiB with 4 KiB pages", pow2(x.mdts), x.mdts, pow2(x.mdts) * 4) }),
            ("Abort command limit", (u16::from(x.acl) + 1).to_string()),
            ("Asynchronous event request limit", (u16::from(x.aerl) + 1).to_string()),
            ("Firmware slots", x.firmware_slots().to_string()),
            ("Error log page entries", (u16::from(x.elpe) + 1).to_string()),
            ("Power states", (u16::from(x.npss) + 1).to_string()),
            ("Maximum power (state 0)", format!("{:.2} W", x.max_power_mw as f32 / 1000.0)),
            ("Submission queue entry size", format!("{} to {} bytes", pow2(x.sqes & 0xF), pow2(x.sqes >> 4))),
            ("Completion queue entry size", format!("{} to {} bytes", pow2(x.cqes & 0xF), pow2(x.cqes >> 4))),
            ("Vendor-specific admin command format", if x.avscc & 1 != 0 { "Standard".into() } else { "Vendor defined".into() }),
        ]);
    }
    info_section(ui, "NVMe controller", &rows);

    let oacs = c.oacs;
    let bit = |v: u32, n: u32| v & (1 << n) != 0;
    let mut feats: Vec<(&str, String)> = vec![
        ("Security send / receive", supported(bit(u32::from(oacs), 0))),
        ("Format NVM", supported(bit(u32::from(oacs), 1))),
        ("Firmware download and commit", supported(bit(u32::from(oacs), 2))),
        ("Namespace management", supported(bit(u32::from(oacs), 3))),
        ("Device self-test", supported(c.self_test)),
        ("Directives", supported(bit(u32::from(oacs), 5))),
        ("NVMe-MI send / receive", supported(bit(u32::from(oacs), 6))),
        ("Virtualization management", supported(bit(u32::from(oacs), 7))),
        ("Doorbell buffer config", supported(bit(u32::from(oacs), 8))),
    ];
    if let Some(x) = &c.details {
        let oncs = u32::from(x.oncs);
        feats.extend([
            ("Compare", supported(bit(oncs, 0))),
            ("Write uncorrectable", supported(bit(oncs, 1))),
            ("Dataset management (TRIM)", supported(bit(oncs, 2))),
            ("Write zeroes", supported(bit(oncs, 3))),
            ("Save / select feature fields", supported(bit(oncs, 4))),
            ("Reservations", supported(bit(oncs, 5))),
            ("Timestamp", supported(bit(oncs, 6))),
            ("Verify", supported(bit(oncs, 7))),
            ("Fused compare and write", supported(bit(u32::from(x.fuses), 0))),
            ("Format applies to all namespaces", yes_no(bit(u32::from(x.fna), 0))),
            ("Secure erase applies to all namespaces", yes_no(bit(u32::from(x.fna), 1))),
            ("Cryptographic erase", supported(bit(u32::from(x.fna), 2))),
            ("Volatile write cache", if bit(u32::from(x.vwc), 0) { "Present".into() } else { "Not present".into() }),
            ("Autonomous power state transitions", supported(bit(u32::from(x.apsta), 0))),
            ("Scatter-gather lists", supported(x.sgls & 0x3 != 0)),
            ("First firmware slot read-only", yes_no(bit(u32::from(x.frmw), 0))),
            ("Firmware activation without reset", supported(bit(u32::from(x.frmw), 4))),
            ("Host-controlled thermal management", supported(bit(u32::from(x.hctma), 0))),
            ("Sanitize: cryptographic erase", supported(bit(x.sanicap, 0))),
            ("Sanitize: block erase", supported(bit(x.sanicap, 1))),
            ("Sanitize: overwrite", supported(bit(x.sanicap, 2))),
        ]);
        if bit(u32::from(x.hctma), 0) {
            feats.push(("Thermal management range", format!("{} to {}", kelvin(x.mntmt_k), kelvin(x.mxtmt_k))));
        }
        if c.self_test {
            feats.push(("Extended self-test time", if x.edstt_minutes == 0 { "Not reported".into() } else { format!("{} minutes", x.edstt_minutes) }));
            feats.push(("Only one self-test at a time", yes_no(bit(u32::from(x.dsto), 0))));
        }
    }
    info_section(ui, "NVMe features", &feats);
    if c.self_test {
        ui.horizontal(|ui| {
            ui.label(small("The drive runs short and extended self-tests.", p().text2));
            if ui.link("Open Diagnostics to start one").clicked() {
                app.open(Tab::Tests);
            }
        });
        ui.add_space(4.0);
    }

    if let Some(ns) = &nv.namespace {
        let perf = |r: u8| ["best", "better", "good", "degraded"][usize::from(r & 3)];
        let mut rows: Vec<(&str, String)> = vec![
            ("Total sectors", grouped(ns.size_blocks)),
            ("Bytes per sector", ns.block_size.to_string()),
            ("Size", size(u64::try_from(ns.size_bytes()).unwrap_or(u64::MAX))),
            ("LBA formats supported", ns.format_count.to_string()),
            ("LBA format in use", ns.format_index.to_string()),
        ];
        let names = ["Format 0", "Format 1", "Format 2", "Format 3", "Format 4", "Format 5", "Format 6", "Format 7", "Format 8", "Format 9", "Format 10", "Format 11", "Format 12", "Format 13", "Format 14", "Format 15"];
        for (i, lf) in ns.formats.iter().take(usize::from(ns.format_count)).enumerate() {
            let meta = if lf.metadata == 0 { String::new() } else { format!(" + {} B metadata", lf.metadata) };
            let used = if i == usize::from(ns.format_index) { ", in use" } else { "" };
            rows.push((names[i], format!("{} B{meta} ({} performance{used})", lf.data_size, perf(lf.relative_performance))));
        }
        info_section(ui, "Namespace 1", &rows);
    }
}

// ------------------------------------------------------------------------------------------------ performance

/// Per local day: (label, gigabytes read, gigabytes written), from the growth of the drive's lifetime counters between
/// history samples. Days without a later sample are left out.
fn daily_traffic(recs: &[dv_history::Record]) -> Vec<(String, f32, f32)> {
    let offset = utc_offset();
    let mut days: Vec<(i64, u64, u64, u64, u64)> = Vec::new(); // day, first read, first written, last read, last written
    for r in recs.iter().filter(|r| r.read_mb > 0 || r.written_mb > 0) {
        let day = local_day(r.time_s, offset);
        match days.last_mut() {
            Some(x) if x.0 == day => {
                x.3 = r.read_mb;
                x.4 = r.written_mb;
            }
            _ => days.push((day, r.read_mb, r.written_mb, r.read_mb, r.written_mb)),
        }
    }
    // Each day runs from its first sample to the first sample of the next day (or its own last sample).
    let mut out = Vec::new();
    for i in 0..days.len() {
        let (day, r0, w0, r1, w1) = days[i];
        let (r_end, w_end) = days.get(i + 1).map_or((r1, w1), |n| (n.1, n.2));
        if r_end == r0 && w_end == w0 && i + 1 == days.len() && r1 == r0 {
            continue;
        }
        let (_, m, dd) = civil(day);
        out.push((format!("{dd}/{m}"), r_end.saturating_sub(r0) as f32 / 1000.0, w_end.saturating_sub(w0) as f32 / 1000.0));
    }
    out
}

fn performance_page(app: &mut App, ui: &mut Ui, d: &Detected) {
    let perf = dv_core::performance(&d.drive, &dv_core::PerfInputs { transfer_mode: None, native_sata: false, crc_events_31d: None });
    score_row(ui, "Performance:", perf.map(|x| x.total).or(health(d).health.map(|_| 100)), "Performance falls with interface errors, slow transfer modes and seek degradation.");
    let mut rows: Vec<(&str, String)> = Vec::new();
    if let Some(x) = perf {
        rows.extend([
            ("Transfer mode", format!("{} %", x.transfer)),
            ("Interface (CRC) errors", format!("{} %", x.crc)),
            ("Seek performance", format!("{} %", x.seek)),
        ]);
    }
    if let SmartSource::Nvme(h) = &d.drive.smart {
        rows.extend([
            ("Data read over the drive's life", tb(h.bytes_read())),
            ("Data written over the drive's life", tb(h.bytes_written())),
            ("Host read commands", grouped(h.host_read_commands as u64)),
            ("Host write commands", grouped(h.host_write_commands as u64)),
            ("Controller busy time", format!("{} min", grouped(h.controller_busy_minutes as u64))),
        ]);
        if h.power_on_hours > 0 {
            let days = h.power_on_hours as f64 / 24.0;
            rows.push(("Average writes per power-on day", format!("{:.1} GB", h.bytes_written() as f64 / 1e9 / days.max(1.0))));
        }
    } else if let Some((_, w)) = lifetime_writes(d) {
        rows.push(("Data written over the drive's life", w));
    }
    if !rows.is_empty() {
        info_section(ui, "Figures", &rows);
    }
    let recs = history_records(app, d);
    let traffic = daily_traffic(&recs);
    ui.label(t::medium("Data written per day (GB)", 12.5).color(p().text2));
    let (w, labels): (Vec<f32>, Vec<String>) = traffic.iter().rev().take(60).rev().map(|(l, _, w)| (*w, l.clone())).unzip();
    egui::Frame::new().stroke(Stroke::new(1.0, p().border)).show(ui, |ui| t::line_chart(ui, 170.0, &w, nice_max(w.iter().copied().fold(0.0, f32::max)), p().accent, &labels));
    ui.label(t::medium("Data read per day (GB)", 12.5).color(p().text2));
    let (r, labels): (Vec<f32>, Vec<String>) = traffic.iter().rev().take(60).rev().map(|(l, r, _)| (*r, l.clone())).unzip();
    egui::Frame::new().stroke(Stroke::new(1.0, p().border)).show(ui, |ui| t::line_chart(ui, 170.0, &r, nice_max(r.iter().copied().fold(0.0, f32::max)), p().good, &labels));
    if traffic.is_empty() {
        ui.label(small("Daily traffic appears once the history holds samples on two days. It comes from NVMe drives, and from SATA SSDs whose host read and write attributes state their unit. Hard disks do not report it.", p().muted));
    }
    ui.horizontal(|ui| {
        ui.label(small("Measure transfer rates on the Diagnostics page.", p().text2));
        if ui.link("Open Diagnostics").clicked() {
            app.open(Tab::Tests);
        }
    });
}

// ------------------------------------------------------------------------------------------------ alerts

/// Past changes for the worse, newest first: (time, events), from consecutive history samples.
fn alert_log(recs: &[dv_history::Record], d: &Detected) -> Vec<(u64, Vec<String>)> {
    let limits = dv_report::evaluate_temp(d).limits;
    let mut out: Vec<(u64, Vec<String>)> = recs.windows(2).filter_map(|w| {
        let ev = crate::worsened(&w[0], &w[1], limits);
        (!ev.is_empty()).then_some((w[1].time_s, ev))
    }).collect();
    out.reverse();
    out
}

/// What to know about using the background monitor and the app's own alerts together.
fn monitor_hint(monitored: bool) -> &'static str {
    if monitored {
        "The background monitor is running and also sends alerts to the destination it was installed with, if any. Use each destination in one of the two only: the monitor to be alerted while this app is closed, or this page. Otherwise every alert arrives twice."
    } else {
        "Checked on every scan while the app is open (every few minutes). For alerts while it is closed, install the background monitor with dvg service install --webhook-stdin, which reads the URL without showing it to other programs. Then leave that destination out here, or its alerts arrive twice."
    }
}

fn alerts_page(app: &mut App, ui: &mut Ui, ctx: &egui::Context, d: &Detected) {
    t::group(ui, "Alert delivery", |ui| {
        let saved = |a: &crate::AlertConfig| (a.enabled, a.webhook_used, a.command.clone());
        let before = saved(&app.alerts);
        let mut save = false;
        ui.checkbox(&mut app.alerts.enabled, "Send an alert when a disk gets worse (health drops, new problems, status change, high temperature)");
        egui::Grid::new("alert-cfg").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
            ui.label(RichText::new("Webhook URL").color(p().text2));
            ui.vertical(|ui| {
                let edit = ui.add(egui::TextEdit::singleline(&mut app.alerts.webhook).id(egui::Id::unique("alert-webhook")).password(true).hint_text("https://hooks.slack.com/…, Discord, Teams or ntfy").desired_width(460.0));
                if edit.changed() {
                    // Only the URL as the user activated it gets alerts, not one that is still being typed.
                    app.alerts.webhook_active = false;
                }
                let entered = !app.alerts.webhook.trim().is_empty();
                ui.horizontal(|ui| {
                    if t::button(ui, "Activate webhook", None, false, app.alerts.webhook_valid() && !app.alerts.webhook_ready()).clicked() {
                        app.alerts.activate_webhook();
                        // Also removes a URL saved by an older version, which this one replaces.
                        save = true;
                    }
                    if (entered || app.alerts.webhook_used) && t::button(ui, "Stop using a webhook", None, false, true).clicked() {
                        app.alerts.stop_webhook();
                    }
                    if app.alerts.webhook_ready() {
                        ui.label(small("Active until you edit the URL or close the app.", p().text2));
                    }
                });
                ui.label(small("Kept until the app closes and never saved, because anyone who has the URL can post to it.", p().muted));
                if !app.alerts.webhook.trim().is_empty() && !app.alerts.webhook_valid() {
                    ui.label(small("Enter a full https:// address without spaces.", p().warn_text));
                } else if !app.alerts.webhook.trim().is_empty() && !app.alerts.webhook_ready() {
                    ui.label(small("Not active. Nothing is sent to this URL, not even a test alert, until you activate it. Every edit turns it off again.", p().warn_text));
                }
                if app.alerts.webhook_waiting() {
                    ui.label(small("A webhook was in use before. Nothing is sent to it until you enter and activate its URL.", p().warn_text));
                }
            });
            ui.end_row();
            ui.label(RichText::new("Command").color(p().text2));
            let edit = ui.add(egui::TextEdit::singleline(&mut app.alerts.command).hint_text("program and arguments; drive details are passed in DVG_* variables").desired_width(460.0));
            if edit.changed() {
                // Permission is for the command as it was read, not for one that is still being typed.
                app.alerts.command_allowed = false;
            }
            ui.end_row();
        });
        if app.alerts.old_webhook {
            ui.label(small("An older version saved a webhook URL in the settings file as plain text. It is not used any more and is removed the next time a setting is saved. If others could read that file, create a new URL at the service that gave it to you.", p().warn_text));
            save |= t::button(ui, "Remove the saved URL now", None, false, true).clicked();
        }
        if !app.alerts.command.trim().is_empty() {
            ui.checkbox(&mut app.alerts.command_allowed, if cfg!(windows) { "Allow this command to run with Administrator rights until the app closes" } else { "Allow this command to run as root until the app closes" });
            ui.label(small("Asked again each time the app starts, because other programs can change the saved command.", p().muted));
        }
        if save || before != saved(&app.alerts) {
            app.save_alerts();
        }
        ui.horizontal(|ui| {
            let can = app.alerts.webhook_ready() || (app.alerts.command_allowed && !app.alerts.command.trim().is_empty());
            if t::button(ui, "Send a test alert", Some(icon::BOLT), false, can).clicked() {
                let cfg = app.alerts.clone();
                let msg = app.alert_msg.clone();
                let drive = d.clone();
                let c = ctx.clone();
                *msg.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some("Sending…".into());
                std::thread::spawn(move || {
                    let errs = cfg.send(&drive, health(&drive).health, &["test alert from Disk Vanguard".to_string()]);
                    let text = if errs.is_empty() { "Test alert sent.".to_string() } else { errs.join("; ") };
                    *msg.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(text);
                    c.request_repaint();
                });
            }
            if let Some(m) = app.alert_msg.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref() {
                ui.label(small(m, p().text2));
            }
        });
        ui.label(small(monitor_hint(app.monitored), if app.monitored && app.alerts.enabled { p().warn_text } else { p().muted }));
    });
    ui.add_space(8.0);
    t::group(ui, "Background monitor", |ui| {
        let mut leave = app.sleeping_disks == SleepingDisks::Leave;
        if ui.checkbox(&mut leave, "Leave sleeping hard disks asleep").changed() {
            app.set_sleeping_disks(if leave { SleepingDisks::Leave } else { SleepingDisks::Read });
        }
        ui.label(small("The monitor first asks each hard disk whether it is asleep, which does not wake it. A sleeping disk is skipped until something else uses it: it keeps its last-known values, and gets no history samples or temperature alerts meanwhile. When this is off, every check reads every disk, which can spin it up. SSDs are always read. A change applies from the next check on.", p().muted));
        ui.label(small("This is about the monitor only. While this app is open, its own scans read every disk.", p().muted));
    });
    ui.add_space(8.0);
    let recs = history_records(app, d);
    let log = alert_log(&recs, d);
    t::group(ui, "Changes for the worse on this disk", |ui| {
        if log.is_empty() {
            ui.label(small(if recs.len() < 2 { "No history yet. Changes are found by comparing consecutive samples." } else { "None recorded. Every sample so far was as good as the one before it." }, p().text2));
        }
        egui::Grid::new("alert-log").num_columns(2).striped(true).spacing([24.0, 4.0]).show(ui, |ui| {
            for (when, ev) in log.iter().take(200) {
                ui.label(t::mono(local_time_text(*when), 12.0));
                ui.label(RichText::new(ev.join("; ")).color(p().text));
                ui.end_row();
            }
        });
    });
}

// ------------------------------------------------------------------------------------------------ history

/// The samples in a history file, and why it could not be read. No file means no samples yet.
fn read_history(path: &std::path::Path) -> (Vec<dv_history::Record>, Option<String>) {
    if !path.exists() {
        return (Vec::new(), None);
    }
    match dv_history::Ring::open(path, dv_history::DEFAULT_CAPACITY).and_then(|mut r| r.read_all()) {
        Ok(recs) => (recs, None),
        // Without the path: its file name holds the serial, which `--redact` must be able to hide.
        Err(e) => (Vec::new(), Some(e.to_string())),
    }
}

/// History samples of the selected drive (loaded once per selection).
fn history_records(app: &mut App, d: &Detected) -> Vec<dv_history::Record> {
    if app.history.as_ref().map(|h| h.0) != Some(app.selected) {
        let path = dv_report::history_path(d);
        let recs;
        (recs, app.history_error) = read_history(&path);
        app.history = Some((app.selected, recs));
    }
    app.history.as_ref().map(|h| h.1.clone()).unwrap_or_default()
}

/// `(time, value)` samples for a chart, from the history records that have a value.
fn samples(recs: &[dv_history::Record], f: impl Fn(&dv_history::Record) -> Option<f32>) -> Vec<(u64, f32)> {
    recs.iter().filter_map(|r| f(r).map(|v| (r.time_s, v))).collect()
}

/// The OS TRIM setting, read once per run.
fn os_trim() -> Option<bool> {
    static V: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *V.get_or_init(dv_detect::os_trim_enabled)
}

/// The current local date and time as "YYYY-MM-DD HH:MM:SS".
pub fn local_now_text() -> String {
    local_time_text(now_s())
}

/// A Unix time as local "YYYY-MM-DD HH:MM:SS".
fn local_time_text(utc_s: u64) -> String {
    let t = utc_s as i64 + utc_offset();
    let (y, m, d) = civil(t.div_euclid(86_400));
    let s = t.rem_euclid(86_400);
    format!("{y}-{m:02}-{d:02} {:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// The local day number (days since 1970-01-01 in local time) of a Unix time. `offset` is the local offset from UTC in
/// seconds: asking the system for it once per sample would be slow.
fn local_day(utc_s: u64, offset: i64) -> i64 {
    (utc_s as i64 + offset).div_euclid(86_400)
}

fn utc_offset() -> i64 {
    i64::from(dv_detect::utc_offset_seconds())
}

/// Days since 1970-01-01 to (year, month, day) (proleptic Gregorian, Howard Hinnant's algorithm).
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// (remaining days, more than the cap, confident) from history.
fn lifetime(recs: &[dv_history::Record], d: &Detected) -> Option<(u64, bool, bool)> {
    let samples: Vec<dv_core::life::Sample> = recs.iter().filter_map(|r| r.health.map(|h| dv_core::life::Sample { t_s: r.time_s, health: h })).collect();
    let h = health(d).health?;
    let e = dv_core::estimate_lifetime(
        &dv_core::LifetimeInput { power_on_seconds: d.drive.power_on_hours.unwrap_or(0).saturating_mul(3600), health: Some(h), samples: &samples, thermal_penalty_days: 0 },
        &dv_core::LifetimeParams::default(),
    );
    Some((e.remaining_days as u64, e.more_than_cap, e.confident))
}

fn history(app: &mut App, ui: &mut Ui, d: &Detected) {
    let recs = history_records(app, d);
    if let Some(e) = &app.history_error {
        ui.label(t::bold("The history of this disk could not be read.", 13.0));
        ui.label(RichText::new(e).color(p().text2));
        ui.label(RichText::new("It is read again after the next scan.").color(p().text2));
        return;
    }
    if recs.is_empty() {
        ui.label(t::bold("No history recorded yet.", 13.0));
        ui.label(RichText::new("Start the background monitor (dvg watch, or dvg service install) to log health and temperature over time. Each disk keeps a fixed-size, checksummed history file.").color(p().text2));
        return;
    }
    let tmax = recs.iter().filter_map(|r| r.temp_c).max();
    let hmin = recs.iter().filter_map(|r| r.health).min();
    egui::Grid::new("hist-sum").num_columns(2).spacing([24.0, 4.0]).show(ui, |ui| {
        let mut kv = |k: &str, v: String| {
            ui.label(RichText::new(k).color(p().text2));
            ui.label(t::bold(v, 13.0));
            ui.end_row();
        };
        kv("Samples", grouped(recs.len() as u64));
        if let Some((days, more, confident)) = lifetime(&recs, d) {
            kv("Estimated remaining lifetime", format!("{}{} days ({})", if more { "more than " } else { "" }, grouped(days), if confident { "measured trend" } else { "age heuristic" }));
        }
        kv("Lowest health", hmin.map(|h| format!("{h} %")).unwrap_or_else(|| "—".into()));
        kv("Highest temperature", tmax.map(|v| format!("{v} °C")).unwrap_or_else(|| "—".into()));
    });
    ui.add_space(6.0);
    time_chart(ui, "Health (%)", &samples(&recs, |r| r.health.map(f32::from)), PerDay::Lowest, 180.0, Some(100.0), p().accent);
    ui.add_space(6.0);
    time_chart(ui, "Temperature (°C)", &samples(&recs, |r| r.temp_c.map(f32::from)), PerDay::Highest, 180.0, Some(80.0), p().crit);
}

// ------------------------------------------------------------------------------------------------ diagnostics

/// Titled section with controls on the right of the caption.
fn section(ui: &mut Ui, title: &str, right: impl FnOnce(&mut Ui), body: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.label(t::medium(title, 13.0));
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
    t::panel(ui, 10, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        body(ui)
    });
    ui.add_space(8.0);
}

/// "Disk 0 · Model", to name the disk a result belongs to.
fn disk_label(drives: &[Detected], index: u32) -> String {
    drives.iter().find(|d| d.index == index).map_or_else(|| format!("Disk {index}"), |d| format!("Disk {index} · {}", d.drive.identity.model))
}

pub(crate) fn start_test(app: &mut App, ctx: &egui::Context, index: u32, kind: &'static str) {
    let disk = disk_label(&app.drives, index);
    *app.test.lock().unwrap_or_else(|e| e.into_inner()) = TestState { running: true, kind, disk, ..Default::default() };
    let state = Arc::clone(&app.test);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let mut reader = match dv_detect::open_reader(index) {
            Ok(r) => r,
            Err(e) => {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.running = false;
                st.error = Some(format!("Cannot open disk {index}: {e}"));
                ctx.request_repaint();
                return;
            }
        };
        if kind == "bench" {
            let dur = Duration::from_secs(4);
            let res = dv_tests::bench_sequential(&mut reader, 1 << 20, dur).and_then(|s| dv_tests::bench_random_4k(&mut reader, dur, 0x5EED).map(|r| (s, r)));
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.running = false;
            match res {
                Ok(b) => st.bench = Some(b),
                Err(e) => st.error = Some(e.to_string()),
            }
            ctx.request_repaint();
            return;
        }
        let stride = if kind == "quick" { 100 } else { 1 };
        let mut last = Instant::now();
        let options = dv_tests::ScanOptions { stride, ..Default::default() };
        let blocks = dv_tests::BlockRead::size_bytes(&reader).div_ceil(options.block_bytes as u64);
        let rep = dv_tests::surface_scan(&mut reader, options, |pr| {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.done = pr.done;
            st.total = pr.total;
            record_sample(&mut st.map, (pr.done - 1) * stride, blocks, pr.bucket);
            let cancel = st.cancel;
            drop(st);
            if last.elapsed().as_millis() > 100 {
                ctx.request_repaint();
                last = Instant::now();
            }
            !cancel
        });
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        st.running = false;
        st.error = rep.lost.as_ref().map(|e| format!("the drive stopped responding ({e}); the scan is not complete"));
        st.report = Some(rep);
        ctx.request_repaint();
    });
}

fn record_sample(map: &mut Vec<Option<u8>>, block: u64, blocks: u64, bucket: u8) {
    // Small disks span several cells per block. On large disks many blocks share one cell.
    let boundary = |i: u64| (i * MAP_CELLS as u64 / blocks) as usize;
    let start = boundary(block);
    let end = boundary(block + 1).max(start + 1);
    if map.len() < end {
        map.resize(end, None);
    }
    for cell in &mut map[start..end] {
        *cell = (*cell).max(Some(bucket));
    }
}

/// The tag above a finished surface scan. Only a scan that reached the end can say that nothing is unreadable.
fn scan_verdict(r: &dv_tests::SurfaceReport) -> (&'static str, Color32) {
    if !r.bad_offsets.is_empty() {
        ("unreadable blocks found", p().crit)
    } else if r.stopped_early {
        ("not complete", p().warn)
    } else if r.blocks_read < r.blocks_total {
        ("sampled blocks readable", p().good)
    } else {
        ("no unreadable blocks", p().good)
    }
}

/// Why a scan ended before the last of its `total` blocks. A drive that went away has its own error line.
fn scan_stopped(r: &dv_tests::SurfaceReport, total: u64) -> Option<String> {
    if !r.stopped_early || r.lost.is_some() {
        return None;
    }
    let read = format!("after {} of {} blocks", grouped(r.blocks_read), grouped(total));
    Some(if r.bad_offsets.len() >= dv_tests::ScanOptions::default().max_errors {
        format!("Stopped {read}: too many are unreadable, and reading on could harm a failing drive.")
    } else {
        format!("Stopped {read}. The rest was not checked.")
    })
}

/// Where the unreadable blocks are, in MiB from the start of the disk (the unit `dvg repair --range` takes).
fn bad_blocks(r: &dv_tests::SurfaceReport) -> String {
    let at: Vec<String> = r.bad_offsets.iter().map(|o| (o >> 20).to_string()).collect();
    format!("Unreadable 1 MiB blocks, by position in MiB: {}", at.join(" "))
}

/// Default benchmark folder. Shown as a token rather than the expanded path, which contains the user name.
pub(crate) const TEMP_TOKEN: &str = if cfg!(windows) { "%TEMP%" } else { "$TMPDIR" };

/// Starts the volume benchmark (read and optionally write, multi-queue) in the folder from the settings.
pub(crate) fn start_fsbench(app: &mut App, ctx: &egui::Context) {
    use dv_tests::filebench::{self, Stage};
    let dir = match app.fs_dir.trim() {
        d if d == TEMP_TOKEN => std::env::temp_dir(),
        d => d.into(),
    };
    let mut o = filebench::Options::standard(dir);
    o.write = app.fs_write;
    o.file_bytes = if app.fs_large { 1 << 30 } else { 256 << 20 };
    o.profiles = app.fs_preset.profiles();
    o.mix_read_pct = (app.fs_write && app.fs_mix).then_some(70);
    o.runs = app.fs_runs;
    *app.fsb.lock().unwrap_or_else(|e| e.into_inner()) = crate::FsBench { running: true, stage: "Preparing test file".into(), ..Default::default() };
    let state = Arc::clone(&app.fsb);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let names: Vec<String> = o.profiles.iter().map(|x| x.name()).collect();
        let res = filebench::run(&o, |s| {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.stage = match s {
                Stage::Preparing => "Preparing test file".into(),
                Stage::Reading(i) => format!("Reading · {}", names[i]),
                Stage::Writing(i) => format!("Writing · {}", names[i]),
                Stage::Mixing(i) => format!("Mixed R70/W30 · {}", names[i]),
            };
            ctx.request_repaint();
            !st.cancel
        });
        let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
        st.running = false;
        match res {
            Ok(r) => st.results = r,
            Err(e) if st.cancel => st.error = Some(format!("Cancelled ({e})")),
            Err(e) => st.error = Some(e.to_string()),
        }
        ctx.request_repaint();
    });
}

fn rate(mb_s: f64) -> String {
    if mb_s >= 100.0 { format!("{mb_s:.0}") } else { format!("{mb_s:.2}") }
}

/// One benchmark result cell: MB/s with a log-scaled bar (so 4K random results stay visible), IOPS and latency.
fn bench_cell(ui: &mut Ui, w: f32, r: Option<&dv_tests::BenchResult>, max: f64, color: Color32) {
    ui.allocate_ui_with_layout(egui::vec2(w, 44.0), Layout::top_down(Align::LEFT), |ui| {
        ui.set_width(w);
        ui.spacing_mut().item_spacing.y = 2.0;
        match r {
            Some(x) => {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(t::mono(rate(x.mb_s), 18.0));
                    ui.label(mono_small("MB/s", p().muted));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(mono_small(format!("{} IOPS · {:.0} µs", grouped(x.iops as u64), x.avg_latency_us), p().muted));
                    });
                });
                let frac = ((1.0 + x.mb_s).ln() / (1.0 + max).ln().max(1e-9)) as f32;
                t::meter(ui, frac.clamp(0.0, 1.0), color, 6.0);
            }
            None => {
                ui.label(t::mono("—", 18.0).color(p().muted));
            }
        }
    });
}

fn volume_bench(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    let (running, has) = app.fsb.lock().map(|s| (s.running, !s.results.is_empty() || s.error.is_some())).unwrap_or((false, false));
    let (mut start, mut stop) = (false, false);
    let can_run = !app.fs_dir.trim().is_empty();
    section(
        ui,
        "Volume benchmark",
        |ui| {
            if running {
                stop = t::button(ui, "Stop", Some(icon::STOP), false, true).clicked();
            } else {
                start = t::button(ui, "Start", Some(icon::PLAY), true, can_run).clicked();
            }
        },
        |ui| {
            ui.label(small("Reads and writes through the file system, unbuffered. Works on any mounted volume or network share. Writes go only to a temporary file, which is deleted afterwards.", p().text2));
            ui.horizontal(|ui| {
                fixed_label(ui, 52.0, small("Folder", p().text2));
                ui.add_enabled(!running, egui::TextEdit::singleline(&mut app.fs_dir).font(FontId::new(12.5, FontFamily::Monospace)).desired_width((ui.available_width() - 240.0).max(160.0)));
                ui.add_enabled_ui(!running, |ui| {
                    ui.selectable_value(&mut app.fs_large, false, "256 MiB");
                    ui.selectable_value(&mut app.fs_large, true, "1 GiB");
                });
            });
            ui.add_enabled_ui(!running, |ui| {
                ui.horizontal(|ui| {
                    fixed_label(ui, 52.0, small("Preset", p().text2));
                    for pr in dv_tests::filebench::Preset::ALL {
                        ui.selectable_value(&mut app.fs_preset, pr, pr.name());
                    }
                    ui.separator();
                    ui.label(small("Runs", p().text2));
                    for n in [1u32, 3, 5] {
                        ui.selectable_value(&mut app.fs_runs, n, n.to_string());
                    }
                    ui.separator();
                    ui.checkbox(&mut app.fs_write, "Writes");
                    ui.add_enabled(app.fs_write, egui::Checkbox::new(&mut app.fs_mix, "Mixed R70/W30"));
                });
            });
            if !running && !has {
                return;
            }
            let st = app.fsb.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(e) = &st.error {
                ui.label(RichText::new(e).color(p().crit_text));
            }
            if running {
                ui.horizontal(|ui| {
                    t::busy(ui);
                    ui.label(small(format!("{}…", st.stage), p().text2));
                });
                ctx.request_repaint_after(Duration::from_millis(250));
            }
            if st.results.is_empty() {
                return;
            }
            let max = st.results.iter().flat_map(|r| [Some(r.read.mb_s), r.write.map(|w| w.mb_s), r.mix.map(|m| m.mb_s)]).flatten().fold(1.0, f64::max);
            let has_mix = st.results.iter().any(|r| r.mix.is_some());
            let cols = if has_mix { 3.0 } else { 2.0 };
            let name_w = 120.0;
            // Every column (header included) is followed by a 16 px gap; keep the row inside the panel.
            let cell_w = ((ui.available_width() - name_w - 12.0 - 16.0 * cols) / cols).max(140.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                fixed_label(ui, name_w, t::medium("Profile", 12.0).color(p().text2));
                ui.add_space(12.0);
                for h in ["Read", "Write", "Mixed R70/W30"].iter().take(cols as usize) {
                    fixed_label(ui, cell_w, t::medium(*h, 12.0).color(p().text2));
                    ui.add_space(16.0);
                }
            });
            for r in &st.results {
                t::divider(ui);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    fixed_label(ui, name_w, t::mono(r.profile.name(), 13.0));
                    ui.add_space(12.0);
                    bench_cell(ui, cell_w, Some(&r.read), max, p().accent);
                    ui.add_space(16.0);
                    bench_cell(ui, cell_w, r.write.as_ref(), max, p().good);
                    if has_mix {
                        ui.add_space(16.0);
                        bench_cell(ui, cell_w, r.mix.as_ref(), max, p().warn);
                    }
                });
            }
        },
    );
    if start {
        start_fsbench(app, ctx);
    }
    if stop
        && let Ok(mut s) = app.fsb.lock()
    {
        s.cancel = true;
    }
}

/// One row of the test list: icon, title, one-line description, button on the right.
fn test_row(ui: &mut Ui, ic: &str, title: &str, body: &str, primary: bool, enabled: bool) -> bool {
    let mut go = false;
    ui.horizontal(|ui| {
        ui.set_min_height(36.0);
        ui.label(t::icon_text(ic, 18.0, p().accent));
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.label(t::medium(title, 13.0));
            ui.label(small(body, p().text2));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            go = t::button(ui, "Start", Some(icon::PLAY), primary, enabled).clicked();
        });
    });
    go
}

fn surface_map(ui: &mut Ui, map: &[Option<u8>]) {
    let cols = 128usize;
    let rows = MAP_CELLS / cols;
    let cell = (ui.available_width() / cols as f32).floor().max(3.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(cell * cols as f32, cell * rows as f32), Sense::hover());
    let pt = ui.painter();
    pt.rect_filled(rect, CornerRadius::ZERO, p().border);
    for i in 0..MAP_CELLS {
        let (r, c) = (i / cols, i % cols);
        let min = rect.min + egui::vec2(c as f32 * cell, r as f32 * cell);
        let cr = egui::Rect::from_min_size(min, egui::vec2(cell - 1.0, cell - 1.0));
        let col = map.get(i).copied().flatten().map(|b| t::BUCKET_COLORS[usize::from(b)]).unwrap_or(p().track);
        pt.rect_filled(cr, CornerRadius::ZERO, col);
    }
}

fn tests(app: &mut App, ui: &mut Ui, ctx: &egui::Context, d: &Detected) {
    if d.via == "ssh" {
        section(ui, "Remote disk", |_| {}, |ui| {
            ui.label(RichText::new("This disk is read over SSH with the NAS's own smartmontools, which is read-only. Surface scans, raw benchmarks, self-tests and repair need direct device access and run only on local disks. To measure the NAS's throughput, run the volume benchmark on one of its mounted shares.").color(p().text2));
        });
        volume_bench(app, ui, ctx);
        return;
    }
    let running = app.test.lock().map(|s| s.running).unwrap_or(false);
    let mut start: Option<&'static str> = None;
    section(ui, "Read tests (read-only)", |_| {}, |ui| {
        if test_row(ui, icon::SCAN, "Quick surface scan", "Reads 1 % of the surface evenly: a fast check for slow or unreadable regions.", true, !running) {
            start = Some("quick");
        }
        t::divider(ui);
        if test_row(ui, icon::GRID, "Full surface scan", "Reads every block, maps latency and lists unreadable blocks.", false, !running) {
            start = Some("full");
        }
        t::divider(ui);
        if test_row(ui, icon::BOLT, "Raw read benchmark", "SEQ1M and RND4K reads from the device at Q1T1, bypassing the file system.", false, !running) {
            start = Some("bench");
        }
    });
    if let Some(kind) = start {
        start_test(app, ctx, d.index, kind);
    }
    let mut stop = false;
    {
        let st = app.test.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = &st.error {
            ui.label(RichText::new(format!("{}: {e}", st.disk)).color(p().crit_text));
        }
        if st.kind == "quick" || st.kind == "full" {
            section(
                ui,
                &format!("Surface map ({}) · {}", st.kind, st.disk),
                |ui| {
                    if st.running {
                        stop = t::button(ui, "Stop", Some(icon::STOP), false, true).clicked();
                        ui.label(t::mono(format!("{:.1} %", st.done as f64 * 100.0 / st.total.max(1) as f64), 13.0).color(p().accent));
                    } else if let Some(r) = &st.report {
                        let (text, color) = scan_verdict(r);
                        t::tag(ui, text, color);
                    }
                },
                |ui| {
                    surface_map(ui, &st.map);
                    if st.kind == "quick" {
                        ui.label(small("Each colored region shows its slowest sample. Gray regions were not sampled.", p().text2));
                    }
                    ui.horizontal(|ui| {
                        for (col, l) in t::BUCKET_COLORS.iter().zip(["≤5 ms", "≤20 ms", "≤50 ms", "≤150 ms", "≤500 ms", "slow / unreadable"]) {
                            let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
                            ui.painter().rect_filled(r, CornerRadius::ZERO, *col);
                            ui.label(mono_small(l, p().text2));
                            ui.add_space(6.0);
                        }
                    });
                    if let Some(r) = &st.report {
                        t::divider(ui);
                        egui::Grid::new("scan-stats").num_columns(4).spacing([32.0, 2.0]).show(ui, |ui| {
                            for k in ["Average", "Peak", "Blocks read", "Unreadable"] {
                                ui.label(small(k, p().text2));
                            }
                            ui.end_row();
                            ui.label(t::mono(format!("{:.0} MB/s", r.avg_mb_s), 15.0));
                            ui.label(t::mono(format!("{:.0} MB/s", r.max_mb_s), 15.0));
                            ui.label(t::mono(grouped(r.blocks_read), 15.0));
                            ui.label(t::mono(r.bad_offsets.len().to_string(), 15.0));
                            ui.end_row();
                        });
                        if let Some(note) = scan_stopped(r, st.total) {
                            ui.label(small(note, p().warn_text));
                        }
                        if !r.bad_offsets.is_empty() {
                            ui.label(mono_small(bad_blocks(r), p().crit_text));
                        }
                        ui.label(small("Transfer rate across the surface", p().text2));
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 110.0), Sense::hover());
                        let pt = ui.painter();
                        pt.rect_stroke(rect, CornerRadius::ZERO, Stroke::new(1.0, p().border), egui::StrokeKind::Inside);
                        let vals: Vec<f32> = r.rate_curve.iter().map(|x| x.1 as f32).collect();
                        t::area_chart(pt, rect.shrink(4.0), &vals, r.max_mb_s as f32 * 1.1, p().accent);
                    }
                },
            );
        }
        if let Some((s, r)) = &st.bench {
            section(ui, &format!("Raw read benchmark (Q1T1) · {}", st.disk), |_| {}, |ui| {
                ui.columns(2, |c| {
                    let (l, rt) = c.split_at_mut(1);
                    for (ui, name, x) in [(&mut l[0], "SEQ1M sequential", s), (&mut rt[0], "RND4K random", r)] {
                        ui.label(small(name, p().text2));
                        ui.horizontal(|ui| {
                            ui.label(t::mono(rate(x.mb_s), 26.0));
                            ui.label(mono_small("MB/s", p().muted));
                        });
                        ui.label(mono_small(format!("{} IOPS · {:.1} µs average latency", grouped(x.iops as u64), x.avg_latency_us), p().text2));
                    }
                });
            });
        } else if st.kind == "bench" && st.running {
            ui.horizontal(|ui| {
                t::busy(ui);
                ui.label(small("Measuring sequential and random reads…", p().text2));
            });
        }
        if st.running {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }
    if stop
        && let Ok(mut s) = app.test.lock()
    {
        s.cancel = true;
    }
    volume_bench(app, ui, ctx);
    selftest_card(app, ui, ctx, d);
    repair_card(app, ui, ctx, d);
}

/// Drive self-test controls. Every command goes through the typed-serial dialog.
fn selftest_card(app: &mut App, ui: &mut Ui, ctx: &egui::Context, d: &Detected) {
    let msg = app.selftest_msg.lock().ok().and_then(|g| g.clone());
    let mut pick: Option<dv_detect::SelfTest> = None;
    let mut status = false;
    section(
        ui,
        "Drive self-test",
        |ui| {
            if t::button(ui, "Abort", Some(icon::STOP), false, true).clicked() {
                pick = Some(dv_detect::SelfTest::Abort);
            }
            if t::button(ui, "Extended", Some(icon::PLAY), false, true).clicked() {
                pick = Some(dv_detect::SelfTest::Extended);
            }
            if t::button(ui, "Short", Some(icon::PLAY), false, true).clicked() {
                pick = Some(dv_detect::SelfTest::Short);
            }
            if t::button(ui, "Read status", Some(icon::INFO), false, true).clicked() {
                status = true;
            }
        },
        |ui| {
            ui.label(small("The drive runs its own built-in test in the background and stays usable. Starting or aborting a test changes drive state, so Disk Vanguard asks for the serial number first.", p().text2));
            if let Some(m) = msg {
                ui.label(t::mono(m, 12.5).color(p().accent));
            }
        },
    );
    if let Some(test) = pick {
        app.confirm = Some((d.index, test, String::new()));
    }
    if status {
        selftest_status(app, ctx, d.index);
    }
}

const REPAIR_MODES: [(&str, &str); 3] = [
    ("Repair", "Rewrites only sectors that cannot be read, so the drive recovers or reallocates them. Readable sectors are never written."),
    ("Refresh", "Reads every sector, writes the same data back and verifies it. Sectors that cannot be read are skipped, never overwritten. Data is kept; do not power off while it runs."),
    ("Overwrite", "Writes a pattern over the whole drive and verifies it. DESTROYS ALL DATA."),
];

/// Surface repair / refresh / overwrite. Starting always goes through the typed-serial dialog.
fn repair_card(app: &mut App, ui: &mut Ui, ctx: &egui::Context, d: &Detected) {
    let (running, done, total, mode_name) = app.repair.lock().map(|s| (s.running, s.done, s.total, s.mode)).unwrap_or((false, 0, 0, ""));
    let (mut start, mut stop) = (false, false);
    section(
        ui,
        "Surface repair (writes to the disk)",
        |ui| {
            if running {
                stop = t::button(ui, "Stop", Some(icon::STOP), false, true).clicked();
                ui.label(t::mono(format!("{:.1} %", done as f64 * 100.0 / total.max(1) as f64), 13.0).color(p().accent));
            } else {
                start = t::button(ui, "Start…", Some(icon::PLAY), false, true).clicked();
            }
        },
        |ui| {
            ui.add_enabled_ui(!running, |ui| {
                ui.horizontal(|ui| {
                    for (i, (name, _)) in REPAIR_MODES.iter().enumerate() {
                        ui.selectable_value(&mut app.repair_mode, i, *name);
                    }
                });
            });
            ui.label(small(REPAIR_MODES[app.repair_mode].1, if app.repair_mode == 2 { p().crit_text } else { p().text2 }));
            ui.label(small("The system disk is refused, and every volume on the disk is locked and dismounted while this runs.", p().muted));
            let st = app.repair.lock().unwrap_or_else(|e| e.into_inner());
            if running || st.error.is_some() || st.report.is_some() {
                ui.label(t::medium(format!("{} · {}", st.mode, st.disk), 12.5));
            }
            if let Some(e) = &st.error {
                ui.label(RichText::new(e).color(p().crit_text));
            }
            if running {
                ui.horizontal(|ui| {
                    t::busy(ui);
                    ui.label(small(format!("{mode_name} in progress…"), p().text2));
                });
                ctx.request_repaint_after(Duration::from_millis(300));
            }
            if let Some(r) = &st.report {
                t::divider(ui);
                // Refresh and overwrite do not try to repair: these are the sectors they had to leave as they were.
                let bad = if st.mode == REPAIR_MODES[0].0 { "Unrepairable" } else { "Unreadable or unwritable" };
                egui::Grid::new("repair-res").num_columns(4).spacing([32.0, 2.0]).show(ui, |ui| {
                    for k in ["Processed", "Repaired sectors", bad, "Verify mismatches"] {
                        ui.label(small(k, p().text2));
                    }
                    ui.end_row();
                    ui.label(t::mono(size(r.bytes_done), 15.0));
                    ui.label(t::mono(r.repaired.len().to_string(), 15.0));
                    ui.label(t::mono(r.unrepairable.len().to_string(), 15.0));
                    ui.label(t::mono(r.verify_mismatch.len().to_string(), 15.0));
                    ui.end_row();
                });
                if r.cancelled {
                    ui.label(small("Stopped before the end of the disk.", p().warn_text));
                }
                if let Some(a) = &r.aborted {
                    ui.label(small(format!("Stopped: {a}"), p().warn_text));
                }
                if !r.unrepairable.is_empty() {
                    let l: Vec<String> = r.unrepairable.iter().take(20).map(u64::to_string).collect();
                    ui.label(mono_small(format!("{bad} LBAs: {}{}", l.join(" "), if r.unrepairable.len() > 20 { " …" } else { "" }), p().crit_text));
                }
            }
        },
    );
    if start {
        app.repair_confirm = Some((d.index, app.repair_mode, String::new(), false));
    }
    if stop
        && let Ok(mut s) = app.repair.lock()
    {
        s.cancel = true;
    }
}

/// Records the progress of a repair. Returns whether it goes on.
pub(crate) fn repair_progress(state: &Mutex<crate::RepairState>, done: u64, total: u64) -> bool {
    let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
    s.done = done;
    s.total = total;
    !s.cancel
}

fn set_msg(msg: &Mutex<Option<String>>, ctx: &egui::Context, text: String) {
    if let Ok(mut g) = msg.lock() {
        *g = Some(text);
    }
    ctx.request_repaint();
}

/// Reads the drive's self-test state on a worker thread. Read-only.
fn selftest_status(app: &App, ctx: &egui::Context, index: u32) {
    let msg = Arc::clone(&app.selftest_msg);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let text = match dv_detect::open_control(index).and_then(|mut c| c.status()) {
            Ok(s) => {
                let running = s.running.map(|x| format!("running · {x} % complete")).unwrap_or_else(|| "idle".into());
                let last = s
                    .last
                    .map(|(k, r, h, l)| format!("last {k} test: {r} at {h} h{}", l.map(|x| format!(", first failing LBA {x}")).unwrap_or_default()))
                    .unwrap_or_else(|| "no completed self-tests recorded".into());
                format!("{running}  ·  {last}")
            }
            Err(e) => format!("status unavailable: {e}"),
        };
        set_msg(&msg, &ctx, format!("Disk {index}: {text}"));
    });
}

/// Confirms a self-test against the drive that was just opened: `typed` must match that drive's own serial, not the one
/// from the last scan, because disk numbers move when a disk is added or removed.
fn confirm_opened(index: u32, opened: &dv_core::Drive, typed: &str) -> Option<dv_safety::Confirmation> {
    dv_safety::Confirmation::check(opened.id, &dv_detect::confirmation_token_for(index, opened), typed)
}

/// Whether `fresh` is the disk the user confirmed. Serial-less disks have only these to tell them apart.
fn same_disk(confirmed: &Detected, fresh: &Detected) -> bool {
    let key = |d: &Detected| (d.index, d.drive.id, d.drive.identity.capacity_bytes);
    key(confirmed) == key(fresh) && confirmed.path == fresh.path
}

/// Dialog frame for state-changing and destructive confirmations.
fn dialog_frame(danger: bool) -> egui::Frame {
    egui::Frame::new().fill(p().panel).stroke(Stroke::new(1.0, if danger { p().crit } else { p().warn })).corner_radius(CornerRadius::same(4)).inner_margin(egui::Margin::same(18))
}

/// Puts the cursor in the dialog's text box unless something else has the focus. Taking it every frame would lock
/// keyboard users out of the tick box and the buttons.
fn focus_if_none(ui: &Ui, edit: &egui::Response) {
    if ui.memory(|m| m.focused().is_none()) {
        edit.request_focus();
    }
}

fn confirm_label(serial: &str, token: &str) -> RichText {
    small(if serial.trim().is_empty() { format!("This drive reports no serial number. Type {token} to confirm") } else { "Type the serial number to confirm".to_string() }, p().text2)
}

/// Typed-serial confirmation for a self-test command. The capability is minted only from a matching serial, and
/// is checked again against the freshly opened device on the worker thread.
pub fn confirm_dialog(app: &mut App, ctx: &egui::Context) {
    let Some((index, test, mut typed)) = app.confirm.take() else { return };
    let Some(d) = app.drives.iter().find(|d| d.index == index) else { return };
    let (id, model, serial, token) = (d.drive.id, d.drive.identity.model.clone(), d.drive.identity.serial.clone(), dv_detect::confirmation_token(d));
    let (mut keep, mut go) = (true, false);
    let resp = egui::Modal::new(egui::Id::unique("confirm-selftest")).frame(dialog_frame(false)).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.horizontal(|ui| {
            ui.label(t::icon_text(icon::WARNING, 16.0, p().warn_text));
            ui.label(t::medium("State-changing command", 12.5).color(p().warn_text));
        });
        let title = match test {
            dv_detect::SelfTest::Short => "Start short self-test",
            dv_detect::SelfTest::Extended => "Start extended self-test",
            dv_detect::SelfTest::Abort => "Abort running self-test",
        };
        ui.label(t::bold(title, 17.0));
        ui.label(mono_small(format!("{model}  ·  S/N {}", sn(&serial)), p().text2));
        ui.add_space(8.0);
        ui.label(confirm_label(&serial, &token));
        let edit = ui.add(egui::TextEdit::singleline(&mut typed).font(FontId::new(14.0, FontFamily::Monospace)).desired_width(f32::INFINITY));
        focus_if_none(ui, &edit);
        let ok = dv_safety::Confirmation::check(id, &token, &typed).is_some();
        ui.add_space(10.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if t::button(ui, "Confirm", Some(icon::PLAY), true, ok).clicked() || (ok && edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                go = true;
            }
            if t::button(ui, "Cancel", None, false, true).clicked() {
                keep = false;
            }
        });
    });
    if resp.should_close() {
        keep = false;
    }
    if go {
        let msg = Arc::clone(&app.selftest_msg);
        let ctx = ctx.clone();
        set_msg(&msg, &ctx, format!("Disk {index}: sending command…"));
        std::thread::spawn(move || {
            let text = match dv_detect::open_control(index) {
                Ok(mut c) => match confirm_opened(index, &c.drive, &typed) {
                    Some(conf) => match c.start(test, &dv_safety::Capability::confirmed(conf, dv_safety::Class::StateChanging)) {
                        Ok(()) if test == dv_detect::SelfTest::Abort => "self-test aborted".into(),
                        Ok(()) => format!("{test:?} self-test started · use Read status to follow it"),
                        Err(e) => format!("the drive refused the command: {e}"),
                    },
                    None => "the confirmation does not match this drive".into(),
                },
                Err(e) => format!("cannot open the drive: {e}"),
            };
            set_msg(&msg, &ctx, format!("Disk {index}: {text}"));
        });
    } else if keep {
        app.confirm = Some((index, test, typed));
    }
}

/// Typed-serial confirmation for repair / refresh / overwrite. Overwrite also needs an explicit tick. The capability
/// is minted from the serial and checked again on the worker thread against the freshly detected drive.
pub fn repair_dialog(app: &mut App, ctx: &egui::Context) {
    let Some((index, mode, mut typed, mut understood)) = app.repair_confirm.take() else { return };
    let Some(d) = app.drives.iter().find(|d| d.index == index).cloned() else { return };
    let (id, model, serial, token) = (d.drive.id, d.drive.identity.model.clone(), d.drive.identity.serial.clone(), dv_detect::confirmation_token(&d));
    let (mut keep, mut go) = (true, false);
    let resp = egui::Modal::new(egui::Id::unique("confirm-repair")).frame(dialog_frame(true)).show(ctx, |ui| {
        ui.set_width(460.0);
        ui.horizontal(|ui| {
            ui.label(t::icon_text(icon::WARNING, 16.0, p().crit_text));
            ui.label(t::medium("Destructive command: writes to the disk", 12.5).color(p().crit_text));
        });
        ui.label(t::bold(format!("{} the surface", REPAIR_MODES[mode].0), 17.0));
        ui.label(mono_small(format!("{model}  ·  S/N {}", sn(&serial)), p().text2));
        ui.add_space(6.0);
        ui.label(small(REPAIR_MODES[mode].1, if mode == 2 { p().crit_text } else { p().text2 }));
        ui.add_space(8.0);
        if mode == 2 {
            ui.checkbox(&mut understood, RichText::new("I understand that all data on this disk will be destroyed").color(p().crit_text));
        }
        ui.label(confirm_label(&serial, &token));
        let edit = ui.add(egui::TextEdit::singleline(&mut typed).font(FontId::new(14.0, FontFamily::Monospace)).desired_width(f32::INFINITY));
        focus_if_none(ui, &edit);
        let ok = dv_safety::Confirmation::check(id, &token, &typed).is_some() && (mode != 2 || understood);
        ui.add_space(10.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if t::button(ui, "Start", Some(icon::PLAY), true, ok).clicked() {
                go = true;
            }
            if t::button(ui, "Cancel", None, false, true).clicked() {
                keep = false;
            }
        });
    });
    if resp.should_close() {
        keep = false;
    }
    if go {
        use dv_tests::repair::{self, Mode, Pattern};
        let m = match mode {
            0 => Mode::Repair,
            1 => Mode::Refresh,
            _ => Mode::Overwrite(Pattern::Zero),
        };
        *app.repair.lock().unwrap_or_else(|e| e.into_inner()) = crate::RepairState { running: true, mode: REPAIR_MODES[mode].0, disk: disk_label(&app.drives, index), ..Default::default() };
        let state = Arc::clone(&app.repair);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let fail = |e: String| {
                let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                s.running = false;
                s.error = Some(e);
                ctx.request_repaint();
            };
            // Re-detect so the capability is bound to the drive that is at this index now.
            let Some(fresh) = dv_detect::detect_all().into_iter().find(|x| x.index == index) else { return fail(format!("disk {index} is gone")) };
            if !same_disk(&d, &fresh) {
                return fail(format!("disk {index} is no longer the disk you confirmed; nothing was written"));
            }
            let Some(conf) = dv_safety::Confirmation::check(fresh.drive.id, &dv_detect::confirmation_token(&fresh), &typed) else {
                return fail("the confirmation does not match this disk; nothing was written".into());
            };
            let cap = dv_safety::Capability::confirmed(conf, dv_safety::Class::Destructive);
            // Stopped while the disk was being checked: opening it would already dismount its volumes.
            if state.lock().unwrap_or_else(|e| e.into_inner()).cancel {
                return fail("stopped before anything was written".into());
            }
            let mut w = match dv_detect::open_writer(&fresh, &cap) {
                Ok(w) => w,
                Err(e) => return fail(format!("Cannot open the disk for writing: {e}")),
            };
            let mut last = Instant::now();
            let res = repair::run(&mut w, &cap, &repair::Options::new(m), |done, total| {
                let go_on = repair_progress(&state, done, total);
                if last.elapsed().as_millis() > 250 {
                    ctx.request_repaint();
                    last = Instant::now();
                }
                go_on
            });
            // Closes the disk and unlocks its volumes before the task counts as finished, which lets the app exit.
            drop(w);
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            s.running = false;
            match res {
                Ok(r) => s.report = Some(r),
                Err(e) => s.error = Some(e.to_string()),
            }
            ctx.request_repaint();
        });
    } else if keep {
        app.repair_confirm = Some((index, mode, typed, understood));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::disk;

    #[test]
    fn charts_show_each_date_once() {
        // 2026-11-26 00:00 UTC, as in the history that showed "26/11" eight times: eleven samples that day, one on 2/12
        // and three on 22/12.
        let day = 20_783 * 86_400;
        let mut pts: Vec<(u64, f32)> = (0..11).map(|i| (day + 3600 + i * 600, 30.0 + i as f32)).collect();
        pts.push((day + 6 * 86_400 + 7200, 39.0));
        pts.extend([(day + 26 * 86_400 + 100, 37.0), (day + 26 * 86_400 + 200, 41.0), (day + 26 * 86_400 + 300, 32.0)]);
        let (v, l, daily) = chart_points(&pts, PerDay::Highest, 0);
        assert!(daily);
        assert_eq!(l, ["26/11", "2/12", "22/12"]);
        assert_eq!(v, [40.0, 39.0, 41.0]);
        assert_eq!(chart_points(&pts, PerDay::Lowest, 0).0, [30.0, 39.0, 32.0]);
        assert_eq!(chart_points(&pts, PerDay::Last, 0).0, [40.0, 39.0, 32.0]);
        // Days follow local time: at UTC+9 the first sample (01:00 UTC) is already 10:00 on 26/11, and one at 20:00 UTC
        // on 26/11 belongs to 27/11.
        let (_, l, _) = chart_points(&[(day + 3600, 1.0), (day + 72_000, 2.0), (day + 3 * 86_400, 3.0)], PerDay::Last, 9 * 3600);
        assert_eq!(l, ["26/11", "27/11", "29/11"]);
    }

    #[test]
    fn short_histories_keep_every_sample_with_its_time() {
        let day = 20_783 * 86_400;
        let (v, l, daily) = chart_points(&[(day + 3600, 99.0), (day + 3600 + 1800, 99.0), (day + 86_400 + 60, 98.0)], PerDay::Lowest, 0);
        assert!(!daily);
        assert_eq!(v, [99.0, 99.0, 98.0]);
        assert_eq!(l, ["01:00", "01:30", "00:01"]);
        assert_eq!(chart_points(&[], PerDay::Lowest, 0), (vec![], vec![], false));
    }

    #[test]
    fn self_test_confirmation_is_for_the_drive_that_was_opened() {
        assert!(confirm_opened(1, &disk(1, "FAKE-A").drive, "fake-a").is_some());
        // Disk 1 was FAKE-A when the user typed its serial, and is another drive now.
        assert!(confirm_opened(1, &disk(1, "FAKE-B").drive, "FAKE-A").is_none());
    }

    #[test]
    fn reports_never_replace_a_file() {
        let dir = std::env::temp_dir().join(format!("dv-gui-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let a = save_new(&dir, "report", "one").unwrap();
        let b = save_new(&dir, "report", "two").unwrap();
        assert_eq!((a.file_name().unwrap().to_str(), b.file_name().unwrap().to_str()), (Some("report.html"), Some("report-2.html")));
        assert_eq!((std::fs::read_to_string(&a).unwrap(), std::fs::read_to_string(&b).unwrap()), ("one".into(), "two".into()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&a).unwrap().permissions().mode() & 0o777, 0o600);
            // A planted link is not followed, even when it points nowhere yet.
            let target = dir.join("target");
            std::os::unix::fs::symlink(&target, dir.join("link.html")).unwrap();
            assert!(save_new(&dir, "link", "x").unwrap().ends_with("link-2.html"));
            assert!(!target.exists());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn repair_refuses_a_disk_that_changed_after_confirmation() {
        let d = disk(1, "");
        assert!(same_disk(&d, &disk(1, "")));
        assert!(!same_disk(&d, &disk(2, "")), "number and path");
        assert!(!same_disk(&d, &disk(1, "FAKE-B")), "serial");
        assert!(!same_disk(&d, &Detected { path: "elsewhere".into(), ..disk(1, "") }), "path");
        let mut other = disk(1, "");
        other.drive.identity.capacity_bytes += 512;
        assert!(!same_disk(&d, &other), "capacity within the same MiB");
    }

    /// 200 blocks of 1 MiB; those listed cannot be read.
    struct Surface(Vec<u64>);

    impl dv_tests::BlockRead for Surface {
        fn size_bytes(&self) -> u64 {
            200 << 20
        }
        fn read(&mut self, offset: u64, len: usize) -> std::io::Result<usize> {
            if self.0.contains(&(offset >> 20)) { Err(std::io::Error::other("unreadable")) } else { Ok(len) }
        }
    }

    #[test]
    fn quick_scan_marks_only_sampled_regions() {
        let mut map = Vec::new();
        let options = dv_tests::ScanOptions { stride: 100, ..Default::default() };
        let report = dv_tests::surface_scan(&mut Surface(vec![]), options, |pr| {
            record_sample(&mut map, (pr.done - 1) * 100, 200, pr.bucket);
            true
        });
        assert_eq!(scan_verdict(&report).0, "sampled blocks readable");
        assert_eq!(map.iter().flatten().count(), 2 * (MAP_CELLS / 200));
        assert!(map[0].is_some() && map[MAP_CELLS / 2].is_some());
        assert!(map[MAP_CELLS / 4].is_none());
        record_sample(&mut map, 0, 200, 5);
        record_sample(&mut map, 0, 200, 0);
        assert_eq!(map[0], Some(5));
    }

    #[test]
    fn full_scan_covers_the_map_on_small_and_large_disks() {
        for blocks in [101, MAP_CELLS as u64, 10_000] {
            let mut map = Vec::new();
            for block in 0..blocks {
                record_sample(&mut map, block, blocks, 0);
            }
            assert_eq!(map.len(), MAP_CELLS);
            assert!(map.iter().all(|cell| *cell == Some(0)));
        }
    }

    #[test]
    fn a_scan_that_stopped_early_is_not_called_clean() {
        let scan = |bad: Vec<u64>, stop: u64| {
            let r = dv_tests::surface_scan(&mut Surface(bad), dv_tests::ScanOptions::default(), |pr| pr.done < stop);
            (scan_verdict(&r).0, scan_stopped(&r, 200), r)
        };
        let (verdict, note, _) = scan(vec![], u64::MAX);
        assert_eq!((verdict, note), ("no unreadable blocks", None));
        let (verdict, note, _) = scan(vec![], 50);
        assert_eq!((verdict, note.as_deref()), ("not complete", Some("Stopped after 50 of 200 blocks. The rest was not checked.")));
        let (verdict, note, r) = scan(vec![7, 150], u64::MAX);
        assert_eq!((verdict, note), ("unreadable blocks found", None));
        assert!(bad_blocks(&r).ends_with(": 7 150"), "{}", bad_blocks(&r));
        let (verdict, note, _) = scan((0..200).collect(), u64::MAX);
        assert_eq!(verdict, "unreadable blocks found");
        assert!(note.is_some_and(|n| n.starts_with("Stopped after 64 of 200 blocks: too many")));
    }

    #[test]
    fn temperature_limits_are_saved_once_per_change() {
        let ctx = egui::Context::default();
        let limits = dv_core::TempLimits { warning_c: 55, critical_c: 60 };
        let own = std::cell::Cell::new((None, None));
        let place = std::cell::Cell::new(None);
        // One frame; keeps what it saves, as the page does.
        let frame = |events: Vec<egui::Event>| {
            let mut saved = None;
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| saved = saved.or(temp_limit_fields(ui, own.get(), limits)));
            out.textures_delta.clear();
            let mut all = Vec::new();
            out.shapes.iter().for_each(|c| add_texts(&c.shape, &mut all));
            place.set(all.iter().find(|(t, _)| t == "55").map(|(_, r)| r.center()));
            if let Some(new) = saved {
                own.set(new.map_or((None, None), |(w, c)| (Some(w), Some(c))));
            }
            saved
        };
        frame(vec![]);
        let field: egui::Pos2 = place.get().unwrap();
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        assert_eq!(frame(vec![egui::Event::PointerMoved(field), button(field, true)]), None);
        for x in 1..=20 {
            assert_eq!(frame(vec![egui::Event::PointerMoved(field + egui::vec2(x as f32 * 3.0, 0.0))]), None, "still dragging");
        }
        let saved = frame(vec![button(field + egui::vec2(60.0, 0.0), false)]);
        assert!(matches!(saved, Some(Some((56..=120, 60)))), "{saved:?}");
        assert_eq!(frame(vec![]), None);

        // Typing "48" does not save the "4" (raised to the lowest limit allowed).
        frame(vec![egui::Event::PointerMoved(field), button(field, true)]);
        assert_eq!(frame(vec![button(field, false)]), None);
        assert_eq!(frame(vec![]), None);
        assert_eq!(frame(vec![egui::Event::Text("4".into())]), None);
        assert_eq!(frame(vec![egui::Event::Text("8".into())]), None);
        let enter = egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        let saved = [vec![enter], vec![], vec![]].into_iter().find_map(frame);
        assert_eq!(saved, Some(Some((48, 60))));
    }

    #[test]
    fn status_bar_texts_never_overlap() {
        let ctx = egui::Context::default();
        let mut app = App::idle(&ctx, Tab::Alerts, 0, false);
        app.drives = vec![disk(0, "FAKE-A")];
        let mut bar = |message: Option<&str>| {
            app.exported = message.map(String::from);
            placed_texts(&ctx, &mut app, vec![]).into_iter().filter(|(_, r)| r.top() > 870.0).collect::<Vec<_>>()
        };
        assert!(bar(None).iter().any(|(t, _)| t.starts_with("Pre-OS edition")));
        let message = r"Report saved: C:\Users\someone\AppData\Local\DiskVanguard\reports\in-another-folder\disk-vanguard-report-1766400000-with-a-long-name-in-a-long-folder.html";
        let mut row = bar(Some(message));
        row.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
        assert!(row.iter().any(|(t, _)| t.starts_with("Report saved")), "{row:?}");
        assert!(row.windows(2).all(|w| w[0].1.right() <= w[1].1.left()), "{row:?}");
    }

    #[test]
    fn a_sas_drive_has_a_readable_smart_page() {
        let ctx = egui::Context::default();
        let mut app = App::idle(&ctx, Tab::Smart, 0, false);
        let mut d = disk(0, "FAKE-A");
        d.drive.smart = SmartSource::Scsi(dv_core::ScsiHealth { ie_asc: Some(0x5D), uncorrected_read: Some(3), percent_used: Some(12), ..Default::default() });
        app.drives = vec![d];
        let page = texts(&ctx, &mut app, vec![]);
        for part in ["Informational exception\nfailure predicted", "Uncorrected read errors\n3", "Endurance used\n12 %", "Temperature\n-"] {
            assert!(page.contains(part), "{part}: {page}");
        }
        assert!(!page.contains("ScsiHealth"), "{page}");
    }

    #[test]
    fn an_unreadable_history_is_not_called_empty() {
        let path = std::env::temp_dir().join(format!("dv-gui-history-{}.dvh", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert_eq!(read_history(&path), (vec![], None));
        std::fs::write(&path, "not a history file, and longer than a header").unwrap();
        let (recs, error) = read_history(&path);
        std::fs::remove_file(path).unwrap();
        assert!(recs.is_empty() && error.is_some());

        let ctx = egui::Context::default();
        let mut app = App::idle(&ctx, Tab::History, 0, false);
        app.drives = vec![disk(0, "FAKE-A")];
        app.history = Some((0, vec![]));
        assert!(texts(&ctx, &mut app, vec![]).contains("No history recorded yet."));
        app.history_error = error;
        let t = texts(&ctx, &mut app, vec![]);
        assert!(t.contains("could not be read") && !t.contains("No history recorded yet."), "{t}");
    }

    #[test]
    fn summary_never_calls_unread_disks_ok() {
        assert_eq!(fleet_summary(&[], 0), ("0 disks".into(), true));
        assert_eq!(fleet_summary(&[disk(0, "FAKE-A")], 0), ("1 disk · 1 without health data".into(), false));
        assert_eq!(fleet_summary(&[], 1), ("0 disks · 1 NAS not read".into(), false));
    }

    #[test]
    fn a_note_is_reported_while_typing_and_stays_with_its_drive() {
        let ctx = egui::Context::default();
        let frame = |id: u64, text: &mut String, events: Vec<egui::Event>, focus: bool| {
            let mut changed = false;
            let input = egui::RawInput { events, ..Default::default() };
            ctx.run_ui(input, |ui| {
                let r = comment_edit(ui, id, text);
                if focus {
                    r.request_focus();
                }
                changed |= r.changed();
            })
            .textures_delta
            .clear();
            changed
        };
        let (mut a, mut b) = (String::new(), String::new());
        frame(1, &mut a, vec![], true);
        assert!(frame(1, &mut a, vec![egui::Event::Text("bay 3".into())], false));
        // Another drive is shown before the first box could lose the focus.
        assert!(!frame(2, &mut b, vec![egui::Event::Text("x".into())], false));
        assert_eq!((a.as_str(), b.as_str()), ("bay 3", ""));
    }

    /// Collects every text of a shape, with its place.
    fn add_texts(s: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match s {
            egui::Shape::Vec(v) => v.iter().for_each(|s| add_texts(s, out)),
            egui::Shape::Text(t) => out.push((t.galley.text().into(), t.visual_bounding_rect())),
            _ => {}
        }
    }

    /// Every text drawn by a frame of `app`, with its place.
    fn placed_texts(ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>) -> Vec<(String, egui::Rect)> {
        let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 900.0)));
        let mut out = ctx.run_ui(egui::RawInput { screen_rect, events, ..Default::default() }, |ui| crate::soft::AppUi::ui(app, ui));
        out.textures_delta.clear();
        let mut all = Vec::new();
        out.shapes.iter().for_each(|c| add_texts(&c.shape, &mut all));
        all
    }

    /// Every text drawn by a frame of `app`.
    fn texts(ctx: &egui::Context, app: &mut App, events: Vec<egui::Event>) -> String {
        placed_texts(ctx, app, events).into_iter().flat_map(|(t, _)| [t, "\n".into()]).collect()
    }

    /// Clicks the button whose text ends with `label`.
    fn click(ctx: &egui::Context, app: &mut App, label: &str) {
        let all = placed_texts(ctx, app, vec![]);
        let pos = all.iter().find(|(t, _)| t.ends_with(label)).unwrap_or_else(|| panic!("no {label}: {all:?}")).1.center();
        let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        texts(ctx, app, vec![egui::Event::PointerMoved(pos), button(true)]);
        texts(ctx, app, vec![button(false)]);
    }

    /// Types into the webhook field, at its end.
    fn type_url(ctx: &egui::Context, app: &mut App, event: egui::Event) {
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique("alert-webhook")));
        texts(ctx, app, vec![event]);
    }

    #[test]
    fn alerts_page_masks_the_webhook_and_warns_about_duplicates() {
        let ctx = egui::Context::default();
        let mut app = App::idle(&ctx, Tab::Alerts, 0, false);
        app.drives = vec![disk(0, "FAKE-A")];
        app.alerts = crate::AlertConfig { enabled: true, webhook_used: true, old_webhook: true, ..Default::default() };
        let t = texts(&ctx, &mut app, vec![]);
        assert!(t.contains("Enter the alert webhook again") && t.contains("Stop using a webhook") && t.contains("Remove the saved URL now"), "{t}");
        assert!(t.contains(monitor_hint(false)) && !t.contains(monitor_hint(true)), "{t}");

        // A pasted URL is taken, shown as dots, and settles the warnings about it.
        app.monitored = true;
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique("alert-webhook")));
        texts(&ctx, &mut app, vec![egui::Event::Paste("https://hooks.example/secret".into())]);
        assert_eq!(app.alerts.webhook, "https://hooks.example/secret");
        let t = texts(&ctx, &mut app, vec![]);
        assert!(!t.contains("hooks.example") && !t.contains("Enter the alert webhook again") && !t.contains("without spaces"), "{t}");
        assert!(t.contains(monitor_hint(true)), "{t}");

        app.alerts.webhook = "hooks.example".into();
        assert!(texts(&ctx, &mut app, vec![]).contains("without spaces"));
    }

    #[test]
    fn a_webhook_gets_nothing_until_activated_and_every_edit_turns_it_off() {
        use crate::tests::NOWHERE;
        let saved = || ["alert_webhook", "alert_webhook_used"].map(crate::load_setting);
        let ctx = egui::Context::default();
        let mut app = App::idle(&ctx, Tab::Alerts, 0, false);
        app.drives = vec![disk(0, "FAKE-A")];
        // As after an update from a version that saved the URL.
        app.save_settings(&[("alerts", "on")]);
        assert_eq!(app.settings_error, None);
        let file = crate::settings_file().unwrap();
        std::fs::write(&file, "theme=dark\nalerts=on\nalert_webhook=https://hooks.example/T0/secret\n").unwrap();
        app.alerts = crate::AlertConfig::from_settings(crate::load_setting);
        assert!(app.alerts.old_webhook && app.alerts.webhook_waiting());
        let quiet = |app: &App| app.alert_msg.lock().unwrap().is_none();

        // Typed, but not finished: already a valid URL, and nothing can be sent to it.
        type_url(&ctx, &mut app, egui::Event::Text(NOWHERE.into()));
        assert!(app.alerts.webhook == NOWHERE && app.alerts.webhook_valid() && !app.alerts.webhook_ready());
        assert!(texts(&ctx, &mut app, vec![]).contains("off until you activate it"));
        click(&ctx, &mut app, "Send a test alert");
        assert!(quiet(&app), "the test button is off");
        assert!(saved()[0].is_some(), "typing saves nothing");

        // Activating it also removes the URL the older version saved, and saves none.
        click(&ctx, &mut app, "Activate webhook");
        assert!(app.alerts.webhook_ready() && !app.alerts.old_webhook);
        assert_eq!(saved(), [None, Some("on".into())]);
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("theme=dark") && !text.contains("hooks.example") && !text.contains("127.0.0.1"), "{text}");
        assert!(!texts(&ctx, &mut app, vec![]).contains("off until you activate it"));

        // One more character, and undoing it, both leave it off.
        let backspace = egui::Event::Key { key: egui::Key::Backspace, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        type_url(&ctx, &mut app, egui::Event::Text("x".into()));
        assert!(app.alerts.webhook != NOWHERE && app.alerts.webhook_valid() && !app.alerts.webhook_active);
        click(&ctx, &mut app, "Activate webhook");
        assert!(app.alerts.webhook_ready());
        type_url(&ctx, &mut app, backspace);
        assert!(!app.alerts.webhook_active);
        click(&ctx, &mut app, "Send a test alert");
        assert!(quiet(&app), "the test button is off again");

        // Only a valid URL can be activated.
        app.alerts.webhook = "hooks.example".into();
        click(&ctx, &mut app, "Activate webhook");
        assert!(!app.alerts.webhook_active);

        // Once active, the test goes out.
        app.alerts.webhook = NOWHERE.into();
        click(&ctx, &mut app, "Activate webhook");
        click(&ctx, &mut app, "Send a test alert");
        assert!(!quiet(&app));

        click(&ctx, &mut app, "Stop using a webhook");
        assert!(app.alerts.webhook.is_empty() && !app.alerts.webhook_active && app.alerts.no_destination());
        assert_eq!(saved(), [None, Some("off".into())]);
    }
}
