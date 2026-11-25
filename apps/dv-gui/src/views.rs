//! Pages and panels. Pure view code: reads `App` state, starts background work, never blocks the UI thread.
//! Motion is event-driven: a short fade runs after the selection or page changes, then the UI idles without
//! repainting.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dv_core::{assess, evaluate_temperature, generic_name, HealthParams, HealthReport, Indicator, SmartSource, Status, TempState};
use dv_detect::Detected;
use eframe::egui::{self, Align, Color32, CornerRadius, FontFamily, FontId, Layout, RichText, Sense, Stroke, Ui};

use crate::theme::{self as t, icon, ACCENT, ACCENT_2, CORE_HI, CRIT, GOOD, HAIRLINE, MUTED, RAIL, TEXT, TEXT_2, WARN};
use crate::{App, Tab, TestState, MAP_CELLS};

const ANIM: f32 = 0.22;
/// Gap between panels.
const GAP: f32 = 12.0;

fn health(d: &Detected) -> HealthReport {
    assess(&d.drive, &HealthParams::default())
}

fn size(bytes: u64) -> String {
    if bytes == 0 {
        return "—".into();
    }
    let g = bytes as f64 / 1e9;
    if g >= 1000.0 { format!("{:.2} TB", g / 1000.0) } else { format!("{g:.0} GB") }
}

fn tb(bytes: u128) -> String {
    let v = bytes as f64 / 1e12;
    if v >= 1.0 { format!("{v:.2} TB") } else { format!("{:.0} GB", bytes as f64 / 1e9) }
}

/// Thousands separators for counters.
fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut o = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            o.push(',');
        }
        o.push(c);
    }
    o
}

fn status_word(r: &HealthReport) -> &'static str {
    match r.status() {
        Some(Status::Good) => "Good",
        Some(Status::Warning) => "Degraded",
        Some(Status::Critical) => "Critical",
        None => "Unknown",
    }
}

fn temp_color(s: TempState) -> Color32 {
    match s {
        TempState::Critical => CRIT,
        TempState::Warning => WARN,
        TempState::Normal => GOOD,
        TempState::Unknown => MUTED,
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

fn small(s: impl Into<String>, c: Color32) -> RichText {
    RichText::new(s).font(FontId::new(11.5, FontFamily::Proportional)).color(c)
}

fn mono_small(s: impl Into<String>, c: Color32) -> RichText {
    RichText::new(s).font(FontId::new(11.5, FontFamily::Monospace)).color(c)
}

/// Single-line galley cut with an ellipsis at `width`.
fn elided(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping { max_width: width.max(8.0), max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    ui.painter().layout_job(job)
}

/// Progress 0..1 of the page fade, requesting repaints only while it runs.
fn entry(app: &App, ctx: &egui::Context) -> f32 {
    let el = app.anim_start.elapsed().as_secs_f32();
    if el < ANIM {
        ctx.request_repaint();
    }
    t::ease(el / ANIM)
}

/// Fleet group of a drive, from its index range (local < 1000 ≤ RAID < 2000 ≤ NAS).
fn group_of(d: &Detected) -> &'static str {
    match d.index {
        0..1000 => "Local",
        1000..2000 => "RAID",
        _ => "NAS",
    }
}

// ------------------------------------------------------------------------------------------------ chrome

/// Header bar: brand, safety state, fleet summary, actions.
pub fn top_bar(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    let r = egui::Panel::top("top").frame(egui::Frame::new().fill(RAIL).inner_margin(egui::Margin { left: 16, right: 12, top: 8, bottom: 8 })).show(ui, |ui| {
        ui.horizontal(|ui| {
            logo(ui);
            ui.label(t::display("Disk Vanguard", 14.0));
            ui.label(mono_small(format!("v{}", env!("CARGO_PKG_VERSION")), MUTED));
            ui.add_space(8.0);
            vrule(ui, 16.0);
            ui.add_space(8.0);
            t::pill(ui, Some(icon::LOCK), "Guarded", ACCENT);
            ui.add_space(4.0);
            let n = app.drives.len();
            let reports: Vec<HealthReport> = app.drives.iter().map(health).collect();
            let warn = reports.iter().filter(|r| r.status() == Some(Status::Warning)).count();
            let crit = reports.iter().filter(|r| r.status() == Some(Status::Critical)).count();
            ui.label(RichText::new(format!("{n} drive{}", if n == 1 { "" } else { "s" })).color(TEXT_2));
            if crit > 0 {
                ui.label(RichText::new(format!("· {crit} critical")).color(CRIT));
            }
            if warn > 0 {
                ui.label(RichText::new(format!("· {warn} warning")).color(WARN));
            }
            if crit == 0 && warn == 0 && n > 0 {
                ui.label(RichText::new("· all healthy").color(GOOD));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let busy = app.loading.is_some();
                if t::action(ui, if busy { "Scanning…" } else { "Rescan" }, icon::REFRESH, false, !busy).clicked() {
                    app.refresh(ctx);
                }
                if t::action(ui, "Export report", icon::WRITE, false, !app.drives.is_empty()).clicked() {
                    app.exported = Some(export_report(&app.drives));
                }
            });
        });
    });
    let rect = r.response.rect;
    ctx.layer_painter(egui::LayerId::background()).hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, HAIRLINE));
}

fn vrule(ui: &mut Ui, h: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(1.0, h), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, HAIRLINE);
}

/// Writes a self-contained HTML report to the user's Documents folder (or the temp folder) and opens it.
fn export_report(drives: &[Detected]) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let html = dv_report::render(drives, dv_report::Format::Html, &dv_report::Options { redact_serials: false, generated_at: now });
    let dir = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| std::path::PathBuf::from(h).join("Documents"))
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let path = dir.join(format!("DiskVanguard-report-{now}.html"));
    match std::fs::write(&path, html) {
        Ok(()) => {
            let opener = if cfg!(windows) { "explorer" } else { "xdg-open" };
            let _ = std::process::Command::new(opener).arg(&path).spawn();
            format!("Report saved to {}", path.display())
        }
        Err(e) => format!("Could not save the report: {e}"),
    }
}

pub fn status_bar(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let r = egui::Panel::bottom("status").frame(egui::Frame::new().fill(RAIL).inner_margin(egui::Margin { left: 16, right: 16, top: 5, bottom: 5 })).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(t::icon_text(icon::SHIELD, 12.0, MUTED));
            ui.label(small("Every device command passes the default-deny safety classifier", MUTED));
            if let Some(e) = &app.exported {
                ui.label(small(format!("·  {e}"), ACCENT));
            }
            if !app.drives.is_empty() && app.drives.iter().all(|d| d.via == "descriptor") {
                ui.label(small("·  Run as Administrator for S.M.A.R.T. data", WARN));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(s) = app.last_scan {
                    ui.label(mono_small(format!("last scan {} s ago", s.elapsed().as_secs()), MUTED));
                }
                ui.label(small("Pre-OS edition (UEFI, bootable Linux) coming soon  ·", MUTED));
            });
        });
    });
    let rect = r.response.rect;
    ctx.layer_painter(egui::LayerId::background()).hline(rect.x_range(), rect.top() + 0.5, Stroke::new(1.0, HAIRLINE));
}

fn logo(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), Sense::hover());
    let c = rect.center();
    let p = ui.painter();
    let pts = vec![c + egui::vec2(0.0, -8.5), c + egui::vec2(7.0, -4.5), c + egui::vec2(5.8, 5.0), c + egui::vec2(0.0, 9.0), c + egui::vec2(-5.8, 5.0), c + egui::vec2(-7.0, -4.5)];
    p.add(egui::Shape::convex_polygon(pts.clone(), t::alpha(ACCENT, 0.14), Stroke::NONE));
    p.add(egui::Shape::closed_line(pts, Stroke::new(1.3, ACCENT)));
    p.line_segment([c + egui::vec2(-3.4, -0.2), c + egui::vec2(-0.4, 3.2)], Stroke::new(1.5, ACCENT));
    p.line_segment([c + egui::vec2(-0.4, 3.2), c + egui::vec2(4.0, -3.2)], Stroke::new(1.5, ACCENT));
}

/// Fleet rail: drives grouped Local / RAID / NAS, one dense row each with a status edge.
pub fn drive_list(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let mut changed = false;
    let r = egui::Panel::left("drives").exact_size(288.0).resizable(false).frame(egui::Frame::new().fill(RAIL).inner_margin(egui::Margin { left: 0, right: 0, top: 12, bottom: 8 })).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            ui.label(t::caps("Fleet"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.add_space(16.0);
                ui.label(mono_small(app.drives.len().to_string(), MUTED));
            });
        });
        ui.add_space(4.0);
        if app.drives.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                if app.loading.is_some() {
                    ui.add(egui::Spinner::new().size(12.0).color(MUTED));
                    ui.label(small("Detecting drives…", MUTED));
                } else {
                    ui.label(small("No drives found. Raw access needs Administrator or root.", MUTED));
                }
            });
        }
        let mut clicked = None;
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            let mut last_group = "";
            for (i, d) in app.drives.iter().enumerate() {
                let g = group_of(d);
                if g != last_group {
                    last_group = g;
                    ui.add_space(if i == 0 { 0.0 } else { 10.0 });
                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        ui.label(t::caps(g));
                    });
                    ui.add_space(2.0);
                }
                if fleet_row(ui, d, i == app.selected, i).clicked() {
                    clicked = Some(i);
                }
            }
            ui.add_space(16.0);
            changed = nas_hosts(ui, &mut app.remotes, &app.remote_errors, &mut app.new_host, &mut app.new_sudo, app.loading.is_some());
        });
        if let Some(i) = clicked
            && app.selected != i {
                app.selected = i;
                app.history = None;
                app.anim_start = Instant::now();
            }
    });
    if changed {
        if let Err(e) = crate::save_remotes(&app.remotes) {
            app.remote_errors.push(format!("could not save the host list: {e}"));
        }
        app.refresh(&ctx);
    }
    let rect = r.response.rect;
    ctx.layer_painter(egui::LayerId::background()).vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, HAIRLINE));
}

/// NAS hosts section of the fleet rail: configured hosts (removable), their last errors, and an add row.
/// Returns true when the list changed (the caller saves it and rescans).
fn nas_hosts(ui: &mut Ui, remotes: &mut Vec<crate::RemoteHost>, errors: &[String], new_host: &mut String, new_sudo: &mut bool, busy: bool) -> bool {
    let mut changed = false;
    let pad = |ui: &mut Ui, f: &mut dyn FnMut(&mut Ui)| {
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.set_width(ui.available_width() - 16.0);
                f(ui);
            });
        });
    };
    pad(ui, &mut |ui| {
        ui.label(t::caps("NAS hosts over SSH"));
        ui.add_space(2.0);
        let mut remove = None;
        for (i, h) in remotes.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(t::icon_text(icon::PLUG, 12.0, MUTED));
                ui.label(mono_small(&h.target, TEXT_2));
                if h.sudo {
                    ui.label(mono_small("sudo", MUTED));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let b = ui.add(egui::Button::new(t::icon_text(icon::CROSS, 12.0, MUTED)).frame(false)).on_hover_text("Remove host");
                    if b.clicked() {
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
            ui.label(small(e, WARN));
        }
        ui.add_space(4.0);
        let valid = dv_compat::remote::Remote::new(new_host.trim(), *new_sudo).is_ok();
        let edit = ui.add(egui::TextEdit::singleline(new_host).hint_text("user@nas.local").font(FontId::new(12.0, FontFamily::Monospace)).desired_width(f32::INFINITY));
        ui.horizontal(|ui| {
            ui.checkbox(new_sudo, small("sudo", TEXT_2)).on_hover_text("Run smartctl with sudo -n (it never prompts)");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (t::action(ui, "Add", icon::PLUG, false, valid && !busy).clicked() || (enter && valid && !busy)) && !remotes.iter().any(|h| h.target == new_host.trim()) && remotes.len() < 32 {
                    remotes.push(crate::RemoteHost { target: new_host.trim().to_string(), sudo: *new_sudo });
                    new_host.clear();
                    changed = true;
                }
            });
        });
        if !new_host.trim().is_empty() && !valid {
            ui.label(small("Use [user@]host[:port]", WARN));
        }
        ui.label(small("Read-only: runs smartctl over your SSH keys. Nothing is installed on the NAS.", MUTED));
    });
    changed
}

fn fleet_row(ui: &mut Ui, d: &Detected, selected: bool, i: usize) -> egui::Response {
    let r = health(d);
    let col = t::health_color(r.health);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 48.0), Sense::hover());
    let resp = ui.interact(rect, ui.scope_id().with(("fleet", i)), Sense::click());
    let p = ui.painter();
    if selected {
        p.rect_filled(rect, CornerRadius::ZERO, CORE_HI);
    } else if resp.hovered() {
        p.rect_filled(rect, CornerRadius::ZERO, t::alpha(CORE_HI, 0.6));
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    p.rect_filled(egui::Rect::from_min_size(rect.min + egui::vec2(0.0, 8.0), egui::vec2(3.0, rect.height() - 16.0)), CornerRadius::same(1), col);
    let x0 = rect.left() + 16.0;
    p.text(egui::pos2(x0, rect.top() + 15.0), egui::Align2::LEFT_CENTER, r.health.map(|h| format!("{h}%")).unwrap_or_else(|| "—".into()), FontId::new(13.0, t::fam(t::MONO_MEDIUM)), col);
    let name_x = x0 + 48.0;
    let temp = d.drive.temperature_c.map(|c| format!("{c}°")).unwrap_or_default();
    let temp_w = 34.0;
    let name = elided(ui, &d.drive.identity.model, FontId::new(12.5, t::fam(t::MEDIUM)), if selected { TEXT } else { TEXT_2 }, rect.right() - 16.0 - temp_w - name_x);
    p.galley(egui::pos2(name_x, rect.top() + 15.0 - name.size().y / 2.0), name, TEXT);
    let bus = format!("{:?}", d.drive.identity.bus);
    let meta = if d.via.eq_ignore_ascii_case(&bus) {
        format!("{}  ·  {}", size(d.drive.identity.capacity_bytes), bus.to_uppercase())
    } else {
        format!("{}  ·  {}  ·  {}", size(d.drive.identity.capacity_bytes), bus.to_uppercase(), d.via)
    };
    let meta = elided(ui, &meta, FontId::new(11.0, FontFamily::Monospace), MUTED, rect.right() - 16.0 - name_x);
    p.galley(egui::pos2(name_x, rect.top() + 33.0 - meta.size().y / 2.0), meta, MUTED);
    p.text(egui::pos2(rect.right() - 16.0, rect.top() + 15.0), egui::Align2::RIGHT_CENTER, temp, FontId::new(12.0, FontFamily::Monospace), TEXT_2);
    resp
}

// ------------------------------------------------------------------------------------------------ main

pub fn main(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    let Some(d) = app.drives.get(app.selected).cloned() else {
        ui.centered_and_justified(|ui| {
            ui.label(t::light(if app.loading.is_some() { "Detecting drives…" } else { "No drive selected" }, 15.0).color(MUTED));
        });
        return;
    };
    let right = ctx.content_rect().right() - 20.0;
    ui.set_max_width((right - ui.max_rect().left()).max(480.0));
    let id = &d.drive.identity;
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.label(t::display(&id.model, 22.0));
        ui.add_space(4.0);
        let r = health(&d);
        t::pill(ui, None, status_word(&r), t::health_color(r.health));
    });
    ui.add_space(2.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let sep = |ui: &mut Ui| {
            ui.label(mono_small("·", MUTED));
        };
        ui.label(mono_small("S/N", MUTED));
        ui.label(mono_small(sn(&id.serial), TEXT_2));
        sep(ui);
        ui.label(mono_small("FW", MUTED));
        ui.label(mono_small(&id.firmware, TEXT_2));
        sep(ui);
        ui.label(mono_small(size(id.capacity_bytes), TEXT_2));
        sep(ui);
        ui.label(mono_small(format!("{:?}", id.bus).to_uppercase(), TEXT_2));
        sep(ui);
        ui.label(mono_small(format!("via {}", d.via), TEXT_2));
        sep(ui);
        ui.label(mono_small(&d.path, MUTED));
    });
    ui.add_space(10.0);
    tabs(app, ui, ctx);
    ui.add_space(14.0);
    let k = entry(app, ctx);
    let page_w = (ctx.content_rect().right() - 28.0 - ui.cursor().left()).max(480.0);
    egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
        ui.set_max_width(page_w);
        ui.set_opacity(0.4 + 0.6 * k);
        match app.tab {
            Tab::Overview => overview(ui, &d, k),
            Tab::Smart => smart(ui, &d, k),
            Tab::Tests => tests(app, ui, ctx, &d),
            Tab::History => history(app, ui, &d, k),
        }
        ui.add_space(16.0);
    });
}

/// Underline tabs with a sliding 2 px indicator and a hairline across the page.
fn tabs(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    let items = [(Tab::Overview, "Overview"), (Tab::Smart, "S.M.A.R.T."), (Tab::Tests, "Diagnostics"), (Tab::History, "History")];
    let font = FontId::new(13.0, t::fam(t::MEDIUM));
    let widths: Vec<f32> = items.iter().map(|(_, l)| ui.painter().layout_no_wrap((*l).into(), font.clone(), TEXT).size().x).collect();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 34.0), Sense::hover());
    let p = ui.painter().clone();
    p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, HAIRLINE));
    let mut x = rect.left();
    let (mut sel_x, mut sel_w) = (x, widths[0]);
    for (i, (tab, label)) in items.iter().enumerate() {
        let r = egui::Rect::from_min_size(egui::pos2(x - 4.0, rect.top()), egui::vec2(widths[i] + 8.0, rect.height()));
        let resp = ui.interact(r, ui.scope_id().with(("tab", i)), Sense::click());
        if resp.clicked() && app.tab != *tab {
            app.tab = *tab;
            app.anim_start = Instant::now();
        }
        let on = *tab == app.tab;
        if on {
            sel_x = x;
            sel_w = widths[i];
        }
        if resp.hovered() {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let c = if on { TEXT } else if resp.hovered() { TEXT_2 } else { MUTED };
        p.text(egui::pos2(x, rect.center().y - 2.0), egui::Align2::LEFT_CENTER, *label, font.clone(), c);
        x += widths[i] + 28.0;
    }
    let ax = ctx.animate_value_with_time(ui.scope_id().with("tab-x"), sel_x, 0.18);
    let aw = ctx.animate_value_with_time(ui.scope_id().with("tab-w"), sel_w, 0.18);
    p.rect_filled(egui::Rect::from_min_size(egui::pos2(ax, rect.bottom() - 2.0), egui::vec2(aw, 2.0)), CornerRadius::same(1), ACCENT);
}

fn indicator_text(i: Indicator) -> String {
    match i {
        Indicator::ThresholdExceeded(id) => format!("Attribute {id} ({}) at or below failure threshold", generic_name(id).unwrap_or("vendor specific")),
        Indicator::ReallocatedSectors => "Reallocated sectors".into(),
        Indicator::PendingSectors => "Sectors pending reallocation".into(),
        Indicator::OfflineUncorrectable => "Offline uncorrectable sectors".into(),
        Indicator::ReportedUncorrect => "Reported uncorrectable errors".into(),
        Indicator::UdmaCrc => "Interface CRC errors (check cable and port)".into(),
        Indicator::SpinRetry => "Spin-up retries".into(),
        Indicator::SsdWear(id) => format!("Flash wear (attribute {id})"),
        Indicator::SsdSpare(id) => format!("Spare blocks consumed (attribute {id})"),
        Indicator::NvmeSpareBelowThreshold => "Available spare below threshold".into(),
        Indicator::NvmeSpareLow => "Available spare low".into(),
        Indicator::NvmeCriticalWarning(b) => format!("NVMe critical warning bit {b}"),
        Indicator::NvmePercentageUsed => "Rated endurance consumed".into(),
        Indicator::NvmeMediaErrors => "Media and data-integrity errors".into(),
        Indicator::NvmeThermalHistory => "Time above temperature thresholds".into(),
        Indicator::ScsiFailurePrediction => "Drive predicts failure (informational exception)".into(),
        Indicator::ScsiWarning => "Drive warning (informational exception)".into(),
        Indicator::ScsiUncorrected => "Uncorrected read / write / verify errors".into(),
        Indicator::ScsiSsdWear => "Flash wear".into(),
    }
}

/// A figure: quiet label, large mono value, optional sub line.
fn stat(ui: &mut Ui, label: &str, value: String, unit: &str, sub: Option<String>) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(small(label, MUTED));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.label(t::mono(value, 20.0).color(TEXT));
            if !unit.is_empty() {
                ui.label(mono_small(unit, MUTED));
            }
        });
        if let Some(s) = sub {
            ui.label(small(s, MUTED));
        }
    });
}

/// Left-aligned label in a fixed-width slot (for meter rows).
fn fixed_label(ui: &mut Ui, w: f32, text: RichText) {
    ui.allocate_ui_with_layout(egui::vec2(w, 18.0), Layout::left_to_right(Align::Center), |ui| {
        ui.set_width(w);
        ui.label(text);
    });
}

/// Label / value row with a hairline under it.
fn kv_row(ui: &mut Ui, k: &str, v: String, vcol: Color32, rule: bool) {
    ui.horizontal(|ui| {
        ui.set_min_height(22.0);
        ui.label(RichText::new(k).color(TEXT_2));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(t::mono(v, 12.5).color(vcol)));
    });
    if rule {
        t::divider(ui);
        ui.add_space(2.0);
    }
}

/// Two columns of panels side by side with a fixed split; both get the same minimum height.
fn split(ui: &mut Ui, left_frac: f32, min_h: f32, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    let full = ui.available_width();
    let lw = ((full - GAP) * left_frac).floor();
    let rw = full - GAP - lw;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        ui.allocate_ui_with_layout(egui::vec2(lw, min_h), Layout::top_down(Align::Min), |ui| {
            ui.set_width(lw);
            ui.set_min_height(min_h);
            left(ui)
        });
        ui.allocate_ui_with_layout(egui::vec2(rw, min_h), Layout::top_down(Align::Min), |ui| {
            ui.set_width(rw);
            ui.set_min_height(min_h);
            right(ui)
        });
    });
}

fn overview(ui: &mut Ui, d: &Detected, k: f32) {
    let r = health(d);
    let temp = evaluate_temperature(&d.drive);
    let hcol = t::health_color(r.health);

    split(
        ui,
        0.56,
        0.0,
        |ui| {
            t::panel(ui, "Health", |_| {}, |ui| {
                ui.set_min_height(216.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let shown = r.health.map(|h| ((f32::from(h) * k).round() as u8).to_string()).unwrap_or_else(|| "—".into());
                    ui.label(t::mono(shown, 44.0).color(TEXT));
                    ui.label(t::mono("%", 20.0).color(MUTED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let src = match &d.drive.smart {
                            SmartSource::Nvme(_) => "NVMe health log",
                            SmartSource::Ata(_) => "ATA S.M.A.R.T.",
                            SmartSource::Scsi(_) => "SCSI log pages",
                            SmartSource::None => "no health data",
                        };
                        ui.label(small(format!("{} deduction{} · {src}", r.reasons.len(), if r.reasons.len() == 1 { "" } else { "s" }), MUTED));
                    });
                });
                ui.add_space(4.0);
                t::segments(ui, f32::from(r.health.unwrap_or(0)) / 100.0 * k, hcol, 20, 8.0);
                ui.add_space(14.0);
                ui.label(small("Why this score", MUTED));
                ui.add_space(2.0);
                if r.reasons.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label(t::icon_text(icon::CHECK, 14.0, if r.health.is_some() { GOOD } else { MUTED }));
                        ui.label(RichText::new(if r.health.is_some() { "No deductions. Every indicator is at its ideal value." } else { "No data to judge. Run as Administrator or root." }).color(TEXT_2));
                    });
                }
                for (i, x) in r.reasons.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.set_min_height(24.0);
                        ui.add_sized([30.0, 18.0], egui::Label::new(t::mono(format!("−{}", x.penalty), 13.0).color(WARN)));
                        ui.label(RichText::new(indicator_text(x.indicator)).color(TEXT));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(mono_small(format!("value {}", x.value), MUTED)));
                    });
                    if i + 1 < r.reasons.len() {
                        t::divider(ui);
                    }
                }
            });
        },
        |ui| {
            let col = temp_color(temp.state);
            let state = match temp.state {
                TempState::Critical => "Critical",
                TempState::Warning => "Hot",
                TempState::Normal => "Normal",
                TempState::Unknown => "Unknown",
            };
            t::panel(ui, "Temperature", |ui| t::pill(ui, None, state, col), |ui| {
                ui.set_min_height(216.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(t::mono(temp.current_c.map(|v| v.to_string()).unwrap_or_else(|| "—".into()), 44.0).color(TEXT));
                    ui.label(t::mono("°C", 20.0).color(MUTED));
                });
                ui.add_space(4.0);
                let (w, c) = (f32::from(temp.limits.warning_c), f32::from(temp.limits.critical_c));
                let max = (c.max(w) * 1.15).max(60.0);
                let ticks = if (c - w).abs() < 1.0 {
                    vec![(c, CRIT, format!("warn/crit {c:.0}°"))]
                } else {
                    vec![(w, WARN, format!("warn {w:.0}°")), (c, CRIT, format!("crit {c:.0}°"))]
                };
                t::scale(ui, temp.current_c.map(|v| f32::from(v) * k), max, col, &ticks);
                ui.add_space(10.0);
                if let SmartSource::Nvme(h) = &d.drive.smart {
                    kv_row(ui, "Time above warning", format!("{} min", grouped(u64::from(h.warning_temp_minutes))), if h.warning_temp_minutes > 0 { WARN } else { TEXT }, true);
                    kv_row(ui, "Time above critical", format!("{} min", grouped(u64::from(h.critical_temp_minutes))), if h.critical_temp_minutes > 0 { CRIT } else { TEXT }, true);
                    let sensors: Vec<String> = h.temp_sensors_k.iter().filter(|k| **k != 0).map(|k| format!("{}°", i32::from(*k) - 273)).collect();
                    kv_row(ui, "Sensors", if sensors.is_empty() { "—".into() } else { sensors.join("  ") }, TEXT_2, false);
                } else {
                    kv_row(ui, "Warning limit", format!("{w:.0} °C"), TEXT, true);
                    kv_row(ui, "Critical limit", format!("{c:.0} °C"), TEXT, false);
                }
            });
        },
    );
    ui.add_space(GAP);

    // Usage and endurance.
    t::panel(ui, "Lifetime and usage", |_| {}, |ui| {
        ui.columns(4, |c| {
            let poh = d.drive.power_on_hours;
            stat(&mut c[0], "Power-on time", poh.map(grouped).unwrap_or_else(|| "—".into()), "h", poh.map(|h| format!("{:.1} years", h as f64 / 8766.0)));
            stat(&mut c[1], "Power cycles", d.drive.power_cycles.map(grouped).unwrap_or_else(|| "—".into()), "", None);
            match &d.drive.smart {
                SmartSource::Nvme(h) => {
                    let (wv, wu) = split_unit(&tb(h.bytes_written()));
                    let (rv, ru) = split_unit(&tb(h.bytes_read()));
                    stat(&mut c[2], "Data written", wv, &wu, Some(format!("{} unsafe shutdowns", grouped(h.unsafe_shutdowns as u64))));
                    stat(&mut c[3], "Data read", rv, &ru, Some(format!("{} errors logged", grouped(h.error_log_entries as u64))));
                }
                SmartSource::Ata(s) => {
                    let g = |id: u8| s.get(id).map(|a| grouped(a.raw48())).unwrap_or_else(|| "—".into());
                    stat(&mut c[2], "Reallocated sectors", g(5), "", Some(format!("pending {}", g(197))));
                    stat(&mut c[3], "Interface CRC errors", g(199), "", Some(format!("uncorrectable {}", g(198))));
                }
                _ => {
                    stat(&mut c[2], "Data written", "—".into(), "", None);
                    stat(&mut c[3], "Data read", "—".into(), "", None);
                }
            }
        });
        let (used, spare) = match &d.drive.smart {
            SmartSource::Nvme(h) => (Some(h.percentage_used), Some(h.available_spare)),
            SmartSource::Ata(s) => (s.get(231).or_else(|| s.get(177)).or_else(|| s.get(233)).map(|a| 100u8.saturating_sub(a.current)), None),
            SmartSource::Scsi(s) => (s.percent_used, None),
            SmartSource::None => (None, None),
        };
        if used.is_some() || spare.is_some() {
            ui.add_space(10.0);
            t::divider(ui);
            ui.add_space(8.0);
            let bar = |ui: &mut Ui, label: &str, v: Option<u8>, col: Color32| {
                ui.horizontal(|ui| {
                    fixed_label(ui, 130.0, small(label, TEXT_2));
                    ui.add_sized([52.0, 18.0], egui::Label::new(t::mono(v.map(|v| format!("{v} %")).unwrap_or_else(|| "—".into()), 12.5)));
                    let w = ui.available_width();
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, 6.0), Sense::hover());
                    t::paint_meter(ui.painter(), rect, f32::from(v.unwrap_or(0)) / 100.0 * k, col);
                });
            };
            bar(ui, "Endurance used", used, ACCENT);
            if spare.is_some() {
                bar(ui, "Available spare", spare, GOOD);
            }
        }
    });
    ui.add_space(GAP);

    t::panel(ui, "Identity", |_| {}, |ui| {
        let id = &d.drive.identity;
        let rows: Vec<(&str, String)> = vec![
            ("Model", id.model.clone()),
            ("Serial", sn(&id.serial)),
            ("Firmware", id.firmware.clone()),
            ("Capacity", format!("{} · {} bytes", size(id.capacity_bytes), grouped(id.capacity_bytes))),
            ("Interface", format!("{:?} · {:?}{}", id.bus, id.media, id.rpm.map(|r| format!(" · {r} rpm")).unwrap_or_default())),
            ("Transport", d.via.to_string()),
            ("Device path", d.path.clone()),
            ("Attribute set", d.drive.attribute_family().map(|f| f.name.to_string()).unwrap_or_else(|| "generic".into())),
        ];
        ui.columns(2, |c| {
            for (i, (k2, v)) in rows.iter().enumerate() {
                let col = &mut c[i % 2];
                kv_row(col, k2, v.clone(), TEXT, i + 2 < rows.len());
            }
        });
    });
    for n in &d.notes {
        ui.add_space(6.0);
        ui.label(small(format!("Note: {n}"), MUTED));
    }
}

/// "12.79 TB" → ("12.79", "TB").
fn split_unit(s: &str) -> (String, String) {
    match s.rsplit_once(' ') {
        Some((v, u)) => (v.to_string(), u.to_string()),
        None => (s.to_string(), String::new()),
    }
}

fn smart(ui: &mut Ui, d: &Detected, k: f32) {
    match &d.drive.smart {
        SmartSource::Ata(s) => {
            let set = d.drive.attribute_family().map(|f| format!("{} attribute set", f.name)).unwrap_or_else(|| "generic attribute names".into());
            let failing = s.iter().filter(|a| a.failing_now()).count();
            t::panel(
                ui,
                "ATA attributes",
                |ui| {
                    t::pill(ui, None, &set, ACCENT);
                    if failing > 0 {
                        t::pill(ui, Some(icon::WARNING), &format!("{failing} failing"), CRIT);
                    }
                },
                |ui| {
                    // Fixed columns: id, name (flex), type, normalized (with bar), worst, threshold, raw, state.
                    let fixed = [40.0, 0.0, 84.0, 132.0, 52.0, 52.0, 120.0, 64.0];
                    let flex = (ui.available_width() - fixed.iter().sum::<f32>()).max(140.0);
                    let cols: Vec<f32> = fixed.iter().map(|w| if *w == 0.0 { flex } else { *w }).collect();
                    let header = ["ID", "Attribute", "Type", "Normalized", "Worst", "Thresh", "Raw", "State"];
                    table_row(ui, 24.0, None, |p, rect| {
                        let mut x = rect.left();
                        for (i, h) in header.iter().enumerate() {
                            p.text(egui::pos2(if i >= 4 { x + cols[i] - 8.0 } else { x }, rect.center().y), if i >= 4 { egui::Align2::RIGHT_CENTER } else { egui::Align2::LEFT_CENTER }, h.to_uppercase(), FontId::new(10.0, t::fam(t::MEDIUM)), MUTED);
                            x += cols[i];
                        }
                    });
                    for a in s.iter() {
                        let bad = a.failing_now();
                        let name = d.drive.attribute_name(a.id);
                        let decoded = d.drive.attribute_raw_text(a);
                        table_row(ui, 30.0, bad.then_some(t::alpha(CRIT, 0.08)), |p, rect| {
                            let cy = rect.center().y;
                            let m = FontId::new(12.5, FontFamily::Monospace);
                            let mut x = rect.left();
                            p.text(egui::pos2(x, cy), egui::Align2::LEFT_CENTER, format!("{:02X}", a.id), m.clone(), MUTED);
                            x += cols[0];
                            let g = p.layout_job({
                                let mut j = egui::text::LayoutJob::simple_singleline(name.to_string(), FontId::new(12.5, FontFamily::Proportional), TEXT);
                                if let Some(t) = &decoded {
                                    j.append(&format!("   {t}"), 0.0, egui::TextFormat::simple(FontId::new(11.5, FontFamily::Monospace), MUTED));
                                }
                                j.wrap = egui::text::TextWrapping { max_width: cols[1] - 12.0, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
                                j
                            });
                            p.galley(egui::pos2(x, cy - g.size().y / 2.0), g, TEXT);
                            x += cols[1];
                            p.text(egui::pos2(x, cy), egui::Align2::LEFT_CENTER, if a.prefailure() { "pre-fail" } else { "advisory" }, FontId::new(11.5, FontFamily::Proportional), if a.prefailure() { TEXT_2 } else { MUTED });
                            x += cols[2];
                            p.text(egui::pos2(x, cy), egui::Align2::LEFT_CENTER, format!("{:>3}", a.current), m.clone(), TEXT);
                            let bar = egui::Rect::from_min_size(egui::pos2(x + 34.0, cy - 2.0), egui::vec2(cols[3] - 48.0, 4.0));
                            t::paint_meter(p, bar, f32::from(a.current) / 200.0 * k, if bad { CRIT } else { ACCENT });
                            x += cols[3];
                            for (w, v) in [(cols[4], a.worst.to_string()), (cols[5], a.threshold.map(|v| v.to_string()).unwrap_or_else(|| "—".into())), (cols[6], grouped(a.raw48()))] {
                                p.text(egui::pos2(x + w - 8.0, cy), egui::Align2::RIGHT_CENTER, v, m.clone(), TEXT_2);
                                x += w;
                            }
                            let (txt, c) = if bad { ("FAILING", CRIT) } else { ("OK", GOOD) };
                            p.text(egui::pos2(x + cols[7] - 8.0, cy), egui::Align2::RIGHT_CENTER, txt, FontId::new(11.0, t::fam(t::MEDIUM)), c);
                        });
                    }
                },
            );
        }
        SmartSource::Nvme(h) => {
            let s = |x: &str| x.to_string();
            let group = |ui: &mut Ui, title: &str, rows: Vec<(String, String, Color32)>, meters: Vec<(String, f32, Color32)>| {
                t::panel(ui, title, |_| {}, |ui| {
                    for (label, f, c) in meters {
                        ui.horizontal(|ui| {
                            fixed_label(ui, 120.0, RichText::new(label).color(TEXT_2));
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 6.0), Sense::hover());
                            t::paint_meter(ui.painter(), rect, f * k, c);
                        });
                        ui.add_space(4.0);
                    }
                    let n = rows.len();
                    for (i, (k2, v, c)) in rows.into_iter().enumerate() {
                        kv_row(ui, &k2, v, c, i + 1 < n);
                    }
                });
            };
            let warn_col = if h.critical_warning == 0 { TEXT } else { CRIT };
            let media_col = if h.media_errors == 0 { TEXT } else { CRIT };
            split(
                ui,
                0.5,
                0.0,
                |ui| {
                    group(
                        ui,
                        "Endurance",
                        vec![
                            (s("Percentage used"), format!("{} %", h.percentage_used), TEXT),
                            (s("Available spare"), format!("{} %", h.available_spare), TEXT),
                            (s("Spare threshold"), format!("{} %", h.available_spare_threshold), TEXT),
                            (s("Data written"), tb(h.bytes_written()), TEXT),
                            (s("Data read"), tb(h.bytes_read()), TEXT),
                        ],
                        vec![(s("Used"), f32::from(h.percentage_used) / 100.0, ACCENT), (s("Spare"), f32::from(h.available_spare) / 100.0, GOOD)],
                    );
                    ui.add_space(GAP);
                    let mut thermal = vec![
                        (s("Composite"), h.temperature_c().map(|x| format!("{x} °C")).unwrap_or_else(|| "—".into()), TEXT),
                        (s("Time above warning"), format!("{} min", grouped(u64::from(h.warning_temp_minutes))), TEXT),
                        (s("Time above critical"), format!("{} min", grouped(u64::from(h.critical_temp_minutes))), TEXT),
                    ];
                    for (i, kk) in h.temp_sensors_k.iter().enumerate().filter(|(_, kk)| **kk != 0) {
                        thermal.push((format!("Sensor {}", i + 1), format!("{} °C", i32::from(*kk) - 273), TEXT_2));
                    }
                    group(ui, "Thermal", thermal, vec![]);
                },
                |ui| {
                    group(
                        ui,
                        "Reliability",
                        vec![
                            (s("Critical warning"), format!("0x{:02X}", h.critical_warning), warn_col),
                            (s("Media and integrity errors"), grouped(h.media_errors as u64), media_col),
                            (s("Error log entries"), grouped(h.error_log_entries as u64), TEXT),
                            (s("Unsafe shutdowns"), grouped(h.unsafe_shutdowns as u64), TEXT),
                        ],
                        vec![],
                    );
                    ui.add_space(GAP);
                    group(
                        ui,
                        "Activity",
                        vec![
                            (s("Power-on hours"), grouped(h.power_on_hours as u64), TEXT),
                            (s("Power cycles"), grouped(h.power_cycles as u64), TEXT),
                            (s("Controller busy"), format!("{} min", grouped(h.controller_busy_minutes as u64)), TEXT),
                            (s("Host read commands"), grouped(h.host_read_commands as u64), TEXT),
                            (s("Host write commands"), grouped(h.host_write_commands as u64), TEXT),
                        ],
                        vec![],
                    );
                },
            );
        }
        SmartSource::Scsi(sc) => {
            t::panel(ui, "SCSI / SAS log pages", |_| {}, |ui| {
                ui.label(RichText::new(format!("{sc:#?}")).font(FontId::new(12.0, FontFamily::Monospace)).color(TEXT_2));
            });
        }
        SmartSource::None => {
            t::bezel(ui, Some(WARN), 16.0, |ui| {
                ui.horizontal(|ui| {
                    ui.label(t::icon_text(icon::WARNING, 16.0, WARN));
                    ui.label(RichText::new("No S.M.A.R.T. data. Run Disk Vanguard as Administrator or root.").color(TEXT));
                });
            });
        }
    }
}

/// One table row of fixed height painted by `paint`, with an optional background and a hairline under it.
fn table_row(ui: &mut Ui, h: f32, bg: Option<Color32>, paint: impl FnOnce(&egui::Painter, egui::Rect)) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), h), Sense::hover());
    let p = ui.painter();
    if let Some(c) = bg {
        p.rect_filled(rect, CornerRadius::ZERO, c);
    } else if resp.hovered() {
        p.rect_filled(rect, CornerRadius::ZERO, t::alpha(CORE_HI, 0.7));
    }
    p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, HAIRLINE));
    paint(p, rect.shrink2(egui::vec2(6.0, 0.0)));
}

pub(crate) fn start_test(app: &mut App, ctx: &egui::Context, index: u32, kind: &'static str) {
    {
        let mut st = app.test.lock().unwrap_or_else(|e| e.into_inner());
        *st = TestState { running: true, kind, ..Default::default() };
    }
    let state = Arc::clone(&app.test);
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let mut reader = match dv_detect::open_reader(index) {
            Ok(r) => r,
            Err(e) => {
                let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
                st.running = false;
                st.error = Some(format!("Cannot open drive {index}: {e} (run as Administrator)"));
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
        let rep = dv_tests::surface_scan(&mut reader, dv_tests::ScanOptions { stride, ..Default::default() }, |p| {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.done = p.done;
            st.total = p.total;
            let cell = (p.done.saturating_sub(1) * MAP_CELLS as u64 / p.total.max(1)) as usize;
            if st.map.len() <= cell {
                st.map.resize(cell + 1, 0);
            }
            st.map[cell] = st.map[cell].max(p.bucket);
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
        st.report = Some(rep);
        ctx.request_repaint();
    });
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
        let names: Vec<String> = o.profiles.iter().map(|p| p.name()).collect();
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

/// One benchmark result cell: MB/s, a log-scaled bar (so 4K random results stay visible next to sequential ones),
/// IOPS and latency.
fn bench_cell(ui: &mut Ui, w: f32, r: Option<&dv_tests::BenchResult>, max: f64, color: Color32) {
    ui.allocate_ui_with_layout(egui::vec2(w, 52.0), Layout::top_down(Align::LEFT), |ui| {
        ui.set_width(w);
        ui.spacing_mut().item_spacing.y = 3.0;
        match r {
            Some(x) => {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(t::mono(rate(x.mb_s), 22.0).color(TEXT));
                    ui.label(mono_small("MB/s", MUTED));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(mono_small(format!("{} IOPS · {:.0} µs", grouped(x.iops as u64), x.avg_latency_us), MUTED));
                    });
                });
                let frac = ((1.0 + x.mb_s).ln() / (1.0 + max).ln().max(1e-9)) as f32;
                t::meter(ui, frac.clamp(0.0, 1.0), color, 4.0);
            }
            None => {
                ui.label(t::mono("—", 22.0).color(MUTED));
            }
        }
    });
}

fn volume_bench(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    let (running, has) = app.fsb.lock().map(|s| (s.running, !s.results.is_empty() || s.error.is_some())).unwrap_or((false, false));
    let mut start = false;
    let mut stop = false;
    let can_run = !app.fs_dir.trim().is_empty();
    t::panel(
        ui,
        "Volume benchmark",
        |ui| {
            if running {
                if t::action(ui, "Stop", icon::STOP, false, true).clicked() {
                    stop = true;
                }
            } else if t::action(ui, "Run", icon::PLAY, true, can_run).clicked() {
                start = true;
            }
        },
        |ui| {
            ui.label(small("Reads and writes through the file system, unbuffered. Works on any mounted volume or network share. Writes go only to a temporary file, which is deleted afterwards.", TEXT_2));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                fixed_label(ui, 52.0, small("Folder", MUTED));
                ui.add_enabled(!running, egui::TextEdit::singleline(&mut app.fs_dir).font(FontId::new(12.5, FontFamily::Monospace)).desired_width((ui.available_width() - 200.0).max(160.0)));
                ui.add_space(8.0);
                ui.add_enabled_ui(!running, |ui| {
                    ui.selectable_value(&mut app.fs_large, false, "256 MiB");
                    ui.selectable_value(&mut app.fs_large, true, "1 GiB");
                });
            });
            ui.add_space(2.0);
            ui.add_enabled_ui(!running, |ui| {
                ui.horizontal(|ui| {
                    fixed_label(ui, 52.0, small("Preset", MUTED));
                    for p in dv_tests::filebench::Preset::ALL {
                        ui.selectable_value(&mut app.fs_preset, p, p.name());
                    }
                    ui.add_space(12.0);
                    ui.label(small("Runs", MUTED));
                    for n in [1u32, 3, 5] {
                        ui.selectable_value(&mut app.fs_runs, n, format!("{n}"));
                    }
                    ui.add_space(12.0);
                    ui.checkbox(&mut app.fs_write, "Writes");
                    ui.add_enabled(app.fs_write, egui::Checkbox::new(&mut app.fs_mix, "Mixed R70/W30"));
                });
                let names: Vec<String> = app.fs_preset.profiles().iter().map(|p| p.name()).collect();
                ui.horizontal(|ui| {
                    ui.add_space(60.0);
                    ui.label(mono_small(names.join("  ·  "), MUTED));
                });
            });
            if !running && !has {
                return;
            }
            ui.add_space(10.0);
            let st = app.fsb.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(e) = &st.error {
                ui.label(RichText::new(e).color(CRIT));
            }
            if running {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(12.0).color(ACCENT));
                    ui.label(small(format!("{}…", st.stage), TEXT_2));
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
            let gap = 16.0;
            let cell_w = ((ui.available_width() - name_w - 12.0 - gap * (cols - 1.0)) / cols).max(140.0);
            table_row(ui, 24.0, None, |p, rect| {
                let f = FontId::new(10.0, t::fam(t::MEDIUM));
                p.text(egui::pos2(rect.left(), rect.center().y), egui::Align2::LEFT_CENTER, "PROFILE", f.clone(), MUTED);
                let mut x = rect.left() + name_w + 6.0;
                for h in ["READ", "WRITE", "MIXED R70/W30"].iter().take(cols as usize) {
                    p.text(egui::pos2(x, rect.center().y), egui::Align2::LEFT_CENTER, *h, f.clone(), MUTED);
                    x += cell_w + gap;
                }
            });
            for r in &st.results {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    fixed_label(ui, name_w, t::mono(r.profile.name(), 13.0).color(TEXT));
                    ui.add_space(12.0);
                    bench_cell(ui, cell_w, Some(&r.read), max, ACCENT);
                    ui.add_space(gap);
                    bench_cell(ui, cell_w, r.write.as_ref(), max, ACCENT_2);
                    if has_mix {
                        ui.add_space(gap);
                        bench_cell(ui, cell_w, r.mix.as_ref(), max, t::TEXT_2);
                    }
                });
                t::divider(ui);
            }
        },
    );
    if start {
        start_fsbench(app, ctx);
    }
    if stop
        && let Ok(mut s) = app.fsb.lock() {
            s.cancel = true;
        }
}

/// One row of the test list: icon, title, one-line description, action on the right.
fn test_row(ui: &mut Ui, ic: &str, title: &str, body: &str, button: &str, primary: bool, enabled: bool) -> bool {
    let mut go = false;
    ui.horizontal(|ui| {
        ui.set_min_height(44.0);
        ui.label(t::icon_text(ic, 18.0, ACCENT));
        ui.add_space(4.0);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(RichText::new(title).font(FontId::new(13.0, t::fam(t::MEDIUM))).color(TEXT));
            ui.label(small(body, TEXT_2));
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            go = t::action(ui, button, icon::PLAY, primary, enabled).clicked();
        });
    });
    go
}

fn tests(app: &mut App, ui: &mut Ui, ctx: &egui::Context, d: &Detected) {
    if d.via == "ssh" {
        // Surface scans, raw benchmarks and self-tests need direct device access, which SSH reads do not give.
        t::panel(ui, "Remote disk", |ui| t::pill(ui, Some(icon::PLUG), "SSH", ACCENT), |ui| {
            ui.label(small("This disk is read over SSH with the NAS's own smartmontools, which is read-only. Surface scans, raw benchmarks and self-tests need direct device access and run only on local drives. To measure the NAS's throughput, run the volume benchmark below on one of its mounted shares.", TEXT_2));
        });
        ui.add_space(GAP);
        volume_bench(app, ui, ctx);
        return;
    }
    let running = app.test.lock().map(|s| s.running).unwrap_or(false);
    let mut start: Option<&'static str> = None;
    t::panel(ui, "Read tests", |ui| t::pill(ui, Some(icon::LOCK), "read-only", GOOD), |ui| {
        if test_row(ui, icon::SCAN, "Quick scan", "Reads 1 % of the surface evenly: a fast check for slow or unreadable regions.", "Run", true, !running) {
            start = Some("quick");
        }
        t::divider(ui);
        if test_row(ui, icon::GRID, "Full surface scan", "Reads every block, maps latency and lists unreadable LBAs.", "Run", false, !running) {
            start = Some("full");
        }
        t::divider(ui);
        if test_row(ui, icon::BOLT, "Raw read benchmark", "SEQ1M and RND4K reads from the device at Q1T1, bypassing the file system.", "Run", false, !running) {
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
            ui.add_space(GAP);
            t::bezel(ui, Some(CRIT), 14.0, |ui| ui.label(RichText::new(e).color(CRIT)));
        }
        if st.kind == "quick" || st.kind == "full" {
            ui.add_space(GAP);
            let title = if st.kind == "quick" { "Surface map · quick" } else { "Surface map · full" };
            t::panel(
                ui,
                title,
                |ui| {
                    if st.running {
                        if t::action(ui, "Stop", icon::STOP, false, true).clicked() {
                            stop = true;
                        }
                        ui.label(t::mono(format!("{:.1} %", st.done as f64 * 100.0 / st.total.max(1) as f64), 13.0).color(ACCENT));
                    } else if let Some(r) = &st.report {
                        let ok = r.bad_offsets.is_empty();
                        t::pill(ui, Some(if ok { icon::CHECK } else { icon::WARNING }), if ok { "no unreadable blocks" } else { "unreadable blocks found" }, if ok { GOOD } else { CRIT });
                    }
                },
                |ui| {
                    surface_map(ui, &st.map);
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        for (col, l) in t::BUCKET_COLORS.iter().zip(["≤5 ms", "≤20 ms", "≤50 ms", "≤150 ms", "≤500 ms", "slow / unreadable"]) {
                            let (r, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), Sense::hover());
                            ui.painter().rect_filled(r, CornerRadius::same(1), *col);
                            ui.label(mono_small(l, MUTED));
                            ui.add_space(6.0);
                        }
                    });
                    if let Some(r) = &st.report {
                        ui.add_space(10.0);
                        t::divider(ui);
                        ui.add_space(8.0);
                        ui.columns(4, |c| {
                            stat(&mut c[0], "Average", format!("{:.0}", r.avg_mb_s), "MB/s", None);
                            stat(&mut c[1], "Peak", format!("{:.0}", r.max_mb_s), "MB/s", None);
                            stat(&mut c[2], "Blocks read", grouped(r.blocks_read), "", None);
                            stat(&mut c[3], "Unreadable", r.bad_offsets.len().to_string(), "", None);
                        });
                        ui.add_space(8.0);
                        ui.label(small("Transfer rate across the surface", MUTED));
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 110.0), Sense::hover());
                        let p = ui.painter();
                        t::grid_lines(p, rect, 4);
                        p.hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, HAIRLINE));
                        let vals: Vec<f32> = r.rate_curve.iter().map(|x| x.1 as f32).collect();
                        t::area_chart(p, rect.shrink2(egui::vec2(0.0, 4.0)), &vals, r.max_mb_s as f32 * 1.1, ACCENT);
                    }
                },
            );
        }
        if let Some((s, r)) = &st.bench {
            ui.add_space(GAP);
            t::panel(ui, "Raw read benchmark · Q1T1", |_| {}, |ui| {
                ui.columns(2, |c| {
                    let (l, rt) = c.split_at_mut(1);
                    for (ui, name, x) in [(&mut l[0], "SEQ1M sequential", s), (&mut rt[0], "RND4K random", r)] {
                        ui.label(small(name, MUTED));
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            ui.label(t::mono(rate(x.mb_s), 34.0).color(TEXT));
                            ui.label(mono_small("MB/s", MUTED));
                        });
                        ui.label(mono_small(format!("{} IOPS · {:.1} µs average latency", grouped(x.iops as u64), x.avg_latency_us), TEXT_2));
                    }
                });
            });
        } else if st.kind == "bench" && st.running {
            ui.add_space(GAP);
            t::bezel(ui, None, 14.0, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(12.0).color(ACCENT));
                    ui.label(small("Measuring sequential and random reads…", TEXT_2));
                });
            });
        }
        if st.running {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }
    if stop
        && let Ok(mut s) = app.test.lock() {
            s.cancel = true;
        }
    ui.add_space(GAP);
    volume_bench(app, ui, ctx);
    ui.add_space(GAP);
    selftest_card(app, ui, ctx, d);
    ui.add_space(GAP);
    repair_card(app, ui, ctx, d);
}

const REPAIR_MODES: [(&str, &str); 3] = [
    ("Repair", "Rewrites only sectors that cannot be read, so the drive recovers or reallocates them. Readable sectors are never written."),
    ("Refresh", "Reads every sector, writes the same data back and verifies it. Data is kept; do not power off while it runs."),
    ("Overwrite", "Writes a pattern over the whole drive and verifies it. DESTROYS ALL DATA."),
];

/// Surface repair / refresh / overwrite. Starting always goes through the typed-serial dialog.
fn repair_card(app: &mut App, ui: &mut Ui, ctx: &egui::Context, d: &Detected) {
    let (running, done, total, mode_name) = app.repair.lock().map(|s| (s.running, s.done, s.total, s.mode)).unwrap_or((false, 0, 0, ""));
    let mut start = false;
    let mut stop = false;
    t::panel(
        ui,
        "Surface repair",
        |ui| {
            if running {
                if t::action(ui, "Stop", icon::STOP, false, true).clicked() {
                    stop = true;
                }
                ui.label(t::mono(format!("{:.1} %", done as f64 * 100.0 / total.max(1) as f64), 13.0).color(ACCENT));
            } else if t::action(ui, "Start", icon::PLAY, false, true).clicked() {
                start = true;
            }
            t::pill(ui, Some(icon::LOCK), "writes · serial confirmation", CRIT);
        },
        |ui| {
            ui.add_enabled_ui(!running, |ui| {
                ui.horizontal(|ui| {
                    for (i, (name, _)) in REPAIR_MODES.iter().enumerate() {
                        ui.selectable_value(&mut app.repair_mode, i, *name);
                    }
                });
            });
            let col = if app.repair_mode == 2 { CRIT } else { TEXT_2 };
            ui.label(small(REPAIR_MODES[app.repair_mode].1, col));
            ui.label(small("The system disk is refused, and every volume on the drive is locked and dismounted while this runs.", MUTED));
            let st = app.repair.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(e) = &st.error {
                ui.label(RichText::new(e).color(CRIT));
            }
            if running {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(12.0).color(ACCENT));
                    ui.label(small(format!("{mode_name} in progress…"), TEXT_2));
                });
                ctx.request_repaint_after(Duration::from_millis(300));
            }
            if let Some(r) = &st.report {
                ui.add_space(6.0);
                t::divider(ui);
                ui.add_space(6.0);
                ui.columns(4, |c| {
                    stat(&mut c[0], "Processed", size(r.bytes_done), "", None);
                    stat(&mut c[1], "Repaired", r.repaired.len().to_string(), "sectors", None);
                    stat(&mut c[2], "Unrepairable", r.unrepairable.len().to_string(), "sectors", None);
                    stat(&mut c[3], "Verify mismatches", r.verify_mismatch.len().to_string(), "", None);
                });
                if let Some(a) = &r.aborted {
                    ui.label(small(format!("Stopped: {a}"), WARN));
                }
                if !r.unrepairable.is_empty() {
                    let l: Vec<String> = r.unrepairable.iter().take(20).map(u64::to_string).collect();
                    ui.label(mono_small(format!("Unrepairable LBAs: {}{}", l.join(" "), if r.unrepairable.len() > 20 { " …" } else { "" }), CRIT));
                }
            }
        },
    );
    if start {
        app.repair_confirm = Some((d.index, app.repair_mode, String::new(), false));
    }
    if stop
        && let Ok(mut s) = app.repair.lock() {
            s.cancel = true;
        }
}

/// Typed-serial confirmation for repair / refresh / overwrite. Overwrite also needs an explicit tick. The capability
/// is minted from the serial and checked again on the worker thread against the freshly detected drive.
pub fn repair_dialog(app: &mut App, ctx: &egui::Context) {
    let Some((index, mode, mut typed, mut understood)) = app.repair_confirm.take() else { return };
    let Some(d) = app.drives.iter().find(|d| d.index == index) else { return };
    let (id, model, serial, token) = (d.drive.id, d.drive.identity.model.clone(), d.drive.identity.serial.clone(), dv_detect::confirmation_token(d));
    let (mut keep, mut go) = (true, false);
    let frame = egui::Frame::new().fill(t::CORE).stroke(Stroke::new(1.0, t::alpha(CRIT, 0.6))).corner_radius(CornerRadius::same(10)).inner_margin(egui::Margin::same(22));
    let resp = egui::Modal::new(egui::Id::unique("confirm-repair")).frame(frame).show(ctx, |ui| {
        ui.set_width(460.0);
        ui.horizontal(|ui| {
            ui.label(t::icon_text(icon::WARNING, 14.0, CRIT));
            ui.label(RichText::new("Destructive command: writes to the drive").font(FontId::new(12.0, t::fam(t::MEDIUM))).color(CRIT));
        });
        ui.add_space(4.0);
        ui.label(t::display(format!("{} the surface", REPAIR_MODES[mode].0), 19.0));
        ui.add_space(4.0);
        ui.label(mono_small(format!("{model}  ·  S/N {}", sn(&serial)), TEXT_2));
        ui.add_space(8.0);
        ui.label(small(REPAIR_MODES[mode].1, if mode == 2 { CRIT } else { TEXT_2 }));
        ui.add_space(10.0);
        if mode == 2 {
            ui.checkbox(&mut understood, RichText::new("I understand that all data on this drive will be destroyed").color(CRIT));
            ui.add_space(6.0);
        }
        ui.label(small(if serial.trim().is_empty() { format!("This drive reports no serial number. Type {token} to confirm") } else { "Type the serial number to confirm".to_string() }, TEXT_2));
        let edit = ui.add(egui::TextEdit::singleline(&mut typed).font(FontId::new(14.0, FontFamily::Monospace)).desired_width(f32::INFINITY));
        edit.request_focus();
        let ok = dv_safety::Confirmation::check(id, &token, &typed).is_some() && (mode != 2 || understood);
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if t::action(ui, "Start", icon::PLAY, true, ok).clicked() {
                    go = true;
                }
                if t::action(ui, "Cancel", icon::CROSS, false, true).clicked() {
                    keep = false;
                }
            });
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
        let name = REPAIR_MODES[mode].0;
        *app.repair.lock().unwrap_or_else(|e| e.into_inner()) = crate::RepairState { running: true, mode: name, ..Default::default() };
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
            let Some(fresh) = dv_detect::detect_all().into_iter().find(|x| x.index == index) else { return fail(format!("drive {index} is gone")) };
            let Some(conf) = dv_safety::Confirmation::check(fresh.drive.id, &dv_detect::confirmation_token(&fresh), &typed) else { return fail("the confirmation does not match this drive; nothing was written".into()) };
            let cap = dv_safety::Capability::confirmed(conf, dv_safety::Class::Destructive);
            let mut w = match dv_detect::open_writer(index, fresh.drive.id) {
                Ok(w) => w,
                Err(e) => return fail(format!("Cannot open the drive for writing: {e}")),
            };
            let mut last = Instant::now();
            let res = repair::run(&mut w, &cap, &repair::Options::new(m), |done, total| {
                let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                s.done = done;
                s.total = total;
                let go_on = !s.cancel;
                drop(s);
                if last.elapsed().as_millis() > 250 {
                    ctx.request_repaint();
                    last = Instant::now();
                }
                go_on
            });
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

/// Drive self-test controls. Every command goes through the typed-serial dialog.
fn selftest_card(app: &mut App, ui: &mut Ui, ctx: &egui::Context, d: &Detected) {
    let msg = app.selftest_msg.lock().ok().and_then(|g| g.clone());
    let mut pick: Option<dv_detect::SelfTest> = None;
    let mut status = false;
    t::panel(
        ui,
        "Drive self-test",
        |ui| {
            if t::action(ui, "Abort", icon::STOP, false, true).clicked() {
                pick = Some(dv_detect::SelfTest::Abort);
            }
            if t::action(ui, "Extended", icon::PLAY, false, true).clicked() {
                pick = Some(dv_detect::SelfTest::Extended);
            }
            if t::action(ui, "Short", icon::PLAY, false, true).clicked() {
                pick = Some(dv_detect::SelfTest::Short);
            }
            if t::action(ui, "Read status", icon::INFO, false, true).clicked() {
                status = true;
            }
            t::pill(ui, Some(icon::LOCK), "serial confirmation", WARN);
        },
        |ui| {
            ui.label(small("The drive runs its own built-in test in the background and stays usable. Starting or aborting a test changes drive state, so Disk Vanguard asks for the serial number first.", TEXT_2));
            if let Some(m) = msg {
                ui.add_space(6.0);
                ui.label(t::mono(m, 12.5).color(ACCENT));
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

fn surface_map(ui: &mut Ui, map: &[u8]) {
    let cols = 128usize;
    let rows = MAP_CELLS / cols;
    let w = ui.available_width();
    let cell = (w / cols as f32).floor().max(3.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(cell * cols as f32, cell * rows as f32), Sense::hover());
    let p = ui.painter();
    for i in 0..MAP_CELLS {
        let (r, c) = (i / cols, i % cols);
        let min = rect.min + egui::vec2(c as f32 * cell, r as f32 * cell);
        let cr = egui::Rect::from_min_size(min, egui::vec2(cell - 1.0, cell - 1.0));
        let col = map.get(i).map(|b| t::BUCKET_COLORS[usize::from((*b).min(5))]).unwrap_or(t::TRACK);
        p.rect_filled(cr, CornerRadius::ZERO, col);
    }
}

fn history_dir() -> std::path::PathBuf {
    if let Some(d) = std::env::var_os("DVG_DATA") {
        return d.into();
    }
    if cfg!(windows) {
        let base = std::env::var_os("ProgramData").map(std::path::PathBuf::from).unwrap_or_else(|| r"C:\ProgramData".into());
        return base.join("DiskVanguard");
    }
    std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share/disk-vanguard")).unwrap_or_else(|| "/var/lib/disk-vanguard".into())
}

fn history(app: &mut App, ui: &mut Ui, d: &Detected, k: f32) {
    if app.history.as_ref().map(|h| h.0) != Some(app.selected) {
        let path = history_dir().join(dv_history::file_name(&d.drive.identity.model, &d.drive.identity.serial));
        let recs = if path.exists() { dv_history::Ring::open(&path, dv_history::DEFAULT_CAPACITY).and_then(|mut r| r.read_all()).unwrap_or_default() } else { Vec::new() };
        app.history = Some((app.selected, recs));
    }
    let recs = app.history.as_ref().map(|h| h.1.clone()).unwrap_or_default();
    if recs.is_empty() {
        t::panel(ui, "History", |_| {}, |ui| {
            ui.horizontal(|ui| {
                ui.label(t::icon_text(icon::HISTORY, 16.0, MUTED));
                ui.label(RichText::new("No samples recorded yet.").color(TEXT));
            });
            ui.label(small("Start the background monitor (dvg watch, or dvg service install) to build a health and temperature timeline. Each drive keeps a fixed-size, checksummed ring file.", TEXT_2));
        });
        return;
    }
    let samples: Vec<dv_core::life::Sample> = recs.iter().filter_map(|r| r.health.map(|h| dv_core::life::Sample { t_s: r.time_s, health: h })).collect();
    let e = dv_core::estimate_lifetime(
        &dv_core::LifetimeInput { power_on_seconds: d.drive.power_on_hours.unwrap_or(0).saturating_mul(3600), health: health(d).health, samples: &samples, thermal_penalty_days: 0 },
        &dv_core::LifetimeParams::default(),
    );
    let tmax = recs.iter().filter_map(|r| r.temp_c).max();
    let hmin = recs.iter().filter_map(|r| r.health).min();
    t::panel(ui, "Summary", |_| {}, |ui| {
        ui.columns(4, |c| {
            stat(&mut c[0], "Samples", grouped(recs.len() as u64), "", Some("bounded ring file".into()));
            stat(&mut c[1], "Estimated life", format!("{}{}", if e.more_than_cap { "> " } else { "" }, grouped(e.remaining_days as u64)), "days", Some(if e.confident { "measured trend".into() } else { "age heuristic; trend needs more history".into() }));
            stat(&mut c[2], "Lowest health", hmin.map(|h| h.to_string()).unwrap_or_else(|| "—".into()), "%", None);
            stat(&mut c[3], "Peak temperature", tmax.map(|v| v.to_string()).unwrap_or_else(|| "—".into()), "°C", None);
        });
    });
    ui.add_space(GAP);
    t::panel(
        ui,
        "Timeline",
        |ui| {
            for (c, l) in [(WARN, "temperature °C"), (GOOD, "health %")] {
                ui.label(mono_small(l, MUTED));
                let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 2.0), Sense::hover());
                ui.painter().rect_filled(r, CornerRadius::ZERO, c);
                ui.add_space(8.0);
            }
        },
        |ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 240.0), Sense::hover());
            let p = ui.painter();
            let plot = egui::Rect::from_min_max(rect.min + egui::vec2(28.0, 4.0), rect.max - egui::vec2(0.0, 4.0));
            t::grid_lines(p, plot, 4);
            p.hline(plot.x_range(), plot.bottom() - 0.5, Stroke::new(1.0, HAIRLINE));
            for i in 0..=4 {
                let y = plot.bottom() - plot.height() * i as f32 / 4.0;
                p.text(egui::pos2(rect.left(), y), egui::Align2::LEFT_CENTER, (i * 25).to_string(), FontId::new(10.0, FontFamily::Monospace), MUTED);
            }
            let hv: Vec<f32> = recs.iter().map(|r| f32::from(r.health.unwrap_or(0)) * k).collect();
            let tv: Vec<f32> = recs.iter().map(|r| f32::from(r.temp_c.unwrap_or(0).clamp(0, 100)) * k).collect();
            t::area_chart(p, plot, &hv, 100.0, GOOD);
            t::area_chart(p, plot, &tv, 100.0, WARN);
        },
    );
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
                let running = s.running.map(|p| format!("running · {p} % complete")).unwrap_or_else(|| "idle".into());
                let last = s
                    .last
                    .map(|(k, r, h, l)| format!("last {k} test: {r} at {h} h{}", l.map(|x| format!(", first failing LBA {x}")).unwrap_or_default()))
                    .unwrap_or_else(|| "no completed self-tests recorded".into());
                format!("{running}  ·  {last}")
            }
            Err(e) => format!("status unavailable: {e}"),
        };
        set_msg(&msg, &ctx, text);
    });
}

/// Typed-serial confirmation for a self-test command. The capability is minted only from a matching serial, and
/// is checked again against the freshly opened device on the worker thread.
pub fn confirm_dialog(app: &mut App, ctx: &egui::Context) {
    let Some((index, test, mut typed)) = app.confirm.take() else { return };
    let Some(d) = app.drives.iter().find(|d| d.index == index) else { return };
    let (id, model, serial, token) = (d.drive.id, d.drive.identity.model.clone(), d.drive.identity.serial.clone(), dv_detect::confirmation_token(d));
    let (mut keep, mut go) = (true, false);
    let frame = egui::Frame::new().fill(t::CORE).stroke(Stroke::new(1.0, t::alpha(WARN, 0.5))).corner_radius(CornerRadius::same(10)).inner_margin(egui::Margin::same(22));
    let resp = egui::Modal::new(egui::Id::unique("confirm-selftest")).frame(frame).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.horizontal(|ui| {
            ui.label(t::icon_text(icon::WARNING, 14.0, WARN));
            ui.label(RichText::new("State-changing command").font(FontId::new(12.0, t::fam(t::MEDIUM))).color(WARN));
        });
        ui.add_space(4.0);
        let title = match test {
            dv_detect::SelfTest::Short => "Start short self-test",
            dv_detect::SelfTest::Extended => "Start extended self-test",
            dv_detect::SelfTest::Abort => "Abort running self-test",
        };
        ui.label(t::display(title, 19.0));
        ui.add_space(4.0);
        ui.label(mono_small(format!("{model}  ·  S/N {}", sn(&serial)), TEXT_2));
        ui.add_space(14.0);
        ui.label(small(if serial.trim().is_empty() { format!("This drive reports no serial number. Type {token} to confirm") } else { "Type the serial number to confirm".to_string() }, TEXT_2));
        let edit = ui.add(egui::TextEdit::singleline(&mut typed).font(FontId::new(14.0, FontFamily::Monospace)).desired_width(f32::INFINITY));
        edit.request_focus();
        let ok = dv_safety::Confirmation::check(id, &token, &typed).is_some();
        ui.add_space(16.0);
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if t::action(ui, "Confirm", icon::PLAY, true, ok).clicked() || (ok && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                    go = true;
                }
                if t::action(ui, "Cancel", icon::CROSS, false, true).clicked() {
                    keep = false;
                }
            });
        });
    });
    if resp.should_close() {
        keep = false;
    }
    if go {
        let msg = Arc::clone(&app.selftest_msg);
        let ctx = ctx.clone();
        set_msg(&msg, &ctx, "sending command…".into());
        std::thread::spawn(move || {
            let text = match dv_detect::open_control(index) {
                Ok(mut c) => match dv_safety::Confirmation::check(c.drive.id, &token, &typed) {
                    Some(conf) => match c.start(test, &dv_safety::Capability::confirmed(conf, dv_safety::Class::StateChanging)) {
                        Ok(()) if test == dv_detect::SelfTest::Abort => "self-test aborted".into(),
                        Ok(()) => format!("{test:?} self-test started · use Read status to follow it"),
                        Err(e) => format!("the drive refused the command: {e}"),
                    },
                    None => "the serial does not match this drive".into(),
                },
                Err(e) => format!("cannot open the drive: {e}"),
            };
            set_msg(&msg, &ctx, text);
        });
    } else if keep {
        app.confirm = Some((index, test, typed));
    }
}
