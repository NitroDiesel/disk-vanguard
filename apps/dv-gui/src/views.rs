//! Pages and panels. Pure view code: reads `App` state, starts background work, never blocks the UI thread.
//! Motion is event-driven: an entry animation runs for ~0.9 s after the selection or page changes, then the UI
//! idles without repainting.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dv_core::{assess, evaluate_temperature, generic_name, HealthParams, HealthReport, Indicator, SmartSource, Status, TempState};
use dv_detect::Detected;
use eframe::egui::{self, Align, Color32, CornerRadius, FontFamily, FontId, Layout, RichText, Sense, Stroke, Ui};

use crate::theme::{self as t, icon, ACCENT, CRIT, GOOD, MUTED, TEXT, TEXT_2, TRACK, VIOLET, WARN};
use crate::{App, Tab, TestState, MAP_CELLS};

const ANIM: f32 = 0.9;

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

fn status_word(r: &HealthReport) -> &'static str {
    match r.status() {
        Some(Status::Good) => "Healthy",
        Some(Status::Warning) => "Degraded",
        Some(Status::Critical) => "Critical",
        None => "Unknown",
    }
}

/// A metric row: label, value and an optional (fraction, colour) meter.
type Row = (String, String, Option<(f32, Color32)>);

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
    RichText::new(s).font(FontId::new(11.0, FontFamily::Proportional)).color(c)
}

/// Progress 0..1 of the entry animation, requesting repaints only while it runs.
fn entry(app: &App, ctx: &egui::Context) -> f32 {
    let el = app.anim_start.elapsed().as_secs_f32();
    if el < ANIM {
        ctx.request_repaint();
    }
    t::ease(el / ANIM)
}

// ------------------------------------------------------------------------------------------------ chrome

/// Floating header: brand, fleet status, rescan.
pub fn top_bar(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    egui::Panel::top("top").frame(egui::Frame::new().inner_margin(egui::Margin { left: 20, right: 20, top: 14, bottom: 4 })).show(ui, |ui| {
        ui.horizontal(|ui| {
            logo(ui);
            ui.label(t::display("Disk Vanguard", 17.0));
            ui.label(t::light(format!("v{}", env!("CARGO_PKG_VERSION")), 12.0).color(MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let busy = app.loading.is_some();
                if t::action(ui, if busy { "Scanning" } else { "Rescan" }, icon::REFRESH, false, !busy).clicked() {
                    app.refresh(ctx);
                }
                if t::action(ui, "Export report", icon::WRITE, false, !app.drives.is_empty()).clicked() {
                    app.exported = Some(export_report(&app.drives));
                }
                ui.add_space(4.0);
                let n = app.drives.len();
                let worst = app.drives.iter().filter_map(|d| health(d).health).min();
                let (txt, col, ic) = match worst {
                    Some(h) if h >= 75 => (format!("{n} drives · all healthy"), GOOD, icon::SHIELD),
                    Some(h) if h >= 40 => (format!("{n} drives · attention"), WARN, icon::WARNING),
                    Some(_) => (format!("{n} drives · critical"), CRIT, icon::WARNING),
                    None => (format!("{n} drives"), MUTED, icon::DRIVES),
                };
                t::pill(ui, Some(ic), &txt, col);
                t::pill(ui, Some(icon::LOCK), "guarded", ACCENT);
            });
        });
    });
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
            format!("report saved to {}", path.display())
        }
        Err(e) => format!("could not save the report: {e}"),
    }
}

pub fn status_bar(app: &mut App, ui: &mut Ui) {
    egui::Panel::bottom("status").frame(egui::Frame::new().inner_margin(egui::Margin { left: 22, right: 22, top: 4, bottom: 8 })).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(small("Every device command passes the default-deny safety classifier", MUTED));
            if let Some(e) = &app.exported {
                ui.label(small(format!("·  {e}"), ACCENT));
            }
            if !app.drives.is_empty() && app.drives.iter().all(|d| d.via == "descriptor") {
                ui.label(small("·  run as Administrator for S.M.A.R.T. data", WARN));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(s) = app.last_scan {
                    ui.label(small(format!("last scan {} s ago", s.elapsed().as_secs()), MUTED));
                }
                ui.label(small("pre-OS edition (UEFI · bootable Linux) coming soon  ·", MUTED));
            });
        });
    });
}

fn logo(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), Sense::hover());
    let c = rect.center();
    let p = ui.painter();
    p.circle_filled(c, 13.0, t::alpha(ACCENT, 0.12));
    let pts = vec![c + egui::vec2(0.0, -9.5), c + egui::vec2(8.0, -5.0), c + egui::vec2(6.5, 5.5), c + egui::vec2(0.0, 10.0), c + egui::vec2(-6.5, 5.5), c + egui::vec2(-8.0, -5.0)];
    p.add(egui::Shape::closed_line(pts, Stroke::new(1.4, ACCENT)));
    p.line_segment([c + egui::vec2(-3.8, -0.5), c + egui::vec2(-0.4, 3.6)], Stroke::new(1.6, ACCENT));
    p.line_segment([c + egui::vec2(-0.4, 3.6), c + egui::vec2(4.4, -3.6)], Stroke::new(1.6, ACCENT));
}

/// Fleet sidebar: one card per drive with a mini health ring.
pub fn drive_list(app: &mut App, ui: &mut Ui) {
    egui::Panel::left("drives").exact_size(304.0).resizable(false).frame(egui::Frame::new().inner_margin(egui::Margin { left: 18, right: 8, top: 12, bottom: 10 })).show(ui, |ui| {
        ui.label(t::eyebrow("Fleet"));
        ui.add_space(2.0);
        if app.drives.is_empty() {
            ui.label(RichText::new(if app.loading.is_some() { "Detecting drives…" } else { "No drives found" }).color(MUTED));
        }
        let mut clicked = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (i, d) in app.drives.iter().enumerate() {
                let r = health(d);
                let sel = i == app.selected;
                let col = t::health_color(r.health);
                let resp = ui
                    .scope(|ui| {
                        t::bezel(ui, sel.then_some(ACCENT), 12.0, |ui| {
                            ui.horizontal(|ui| {
                                let rect = t::ring(ui, 46.0, 4.0, f32::from(r.health.unwrap_or(0)) / 100.0, col);
                                ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, r.health.map(|h| h.to_string()).unwrap_or_else(|| "—".into()), FontId::new(13.0, t::fam(t::MONO_MEDIUM)), TEXT);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 3.0;
                                    ui.add_space(4.0);
                                    ui.label(RichText::new(&d.drive.identity.model).font(FontId::new(13.0, t::fam(t::MEDIUM))).color(if sel { TEXT } else { TEXT_2 }));
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        let meta = |s: String| RichText::new(s).font(FontId::new(11.0, FontFamily::Monospace)).color(MUTED);
                                        ui.label(meta(size(d.drive.identity.capacity_bytes)));
                                        ui.label(meta(format!("{:?}", d.drive.identity.bus).to_uppercase()));
                                        if let Some(c) = d.drive.temperature_c {
                                            ui.label(t::icon_text(icon::THERMO, 11.0, MUTED));
                                            ui.label(meta(format!("{c}°C")));
                                        }
                                    });
                                });
                            });
                        });
                    })
                    .response;
                let click = ui.interact(resp.rect, ui.scope_id().with(("drive", i)), Sense::click());
                if click.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if click.clicked() {
                    clicked = Some(i);
                }
                ui.add_space(2.0);
            }
        });
        if let Some(i) = clicked
            && app.selected != i {
                app.selected = i;
                app.history = None;
                app.anim_start = Instant::now();
            }
    });
}

// ------------------------------------------------------------------------------------------------ main

pub fn main(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    let Some(d) = app.drives.get(app.selected).cloned() else {
        ui.centered_and_justified(|ui| ui.label(t::light("Detecting drives…", 16.0).color(MUTED)));
        return;
    };
    // Constrain the page to the visible width (the scroll area must never be wider than the window).
    let right = ctx.content_rect().right() - 22.0;
    ui.set_max_width((right - ui.max_rect().left()).max(480.0));
    let id = &d.drive.identity;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        t::pill(ui, Some(icon::DRIVE), &format!("{:?}", id.bus).to_uppercase(), ACCENT);
        t::pill(ui, Some(icon::PLUG), &format!("via {}", d.via), TEXT_2);
        t::pill(ui, None, &d.path, MUTED);
    });
    ui.add_space(2.0);
    ui.label(t::display(&id.model, 28.0));
    ui.label(RichText::new(format!("S/N {}   ·   FW {}   ·   {}", sn(&id.serial), id.firmware, size(id.capacity_bytes))).font(FontId::new(12.5, FontFamily::Monospace)).color(TEXT_2));
    ui.add_space(12.0);
    tabs(app, ui, ctx);
    ui.add_space(14.0);
    let k = entry(app, ctx);
    let page_w = (ctx.content_rect().right() - 30.0 - ui.cursor().left()).max(480.0);
    egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
        ui.set_max_width(page_w);
        ui.set_opacity(0.3 + 0.7 * k);
        ui.add_space((1.0 - k) * 14.0);
        match app.tab {
            Tab::Overview => overview(ui, &d, k),
            Tab::Smart => smart(ui, &d, k),
            Tab::Tests => tests(app, ui, ctx, &d),
            Tab::History => history(app, ui, &d, k),
        }
        ui.add_space(18.0);
    });
}

/// Segmented control with a sliding indicator.
fn tabs(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    let items = [(Tab::Overview, icon::GAUGE, "Overview"), (Tab::Smart, icon::LIST, "S.M.A.R.T."), (Tab::Tests, icon::SCAN, "Diagnostics"), (Tab::History, icon::HISTORY, "History")];
    let font = FontId::new(13.0, t::fam(t::MEDIUM));
    let widths: Vec<f32> = items.iter().map(|(_, _, l)| ui.painter().layout_no_wrap((*l).into(), font.clone(), TEXT).size().x + 50.0).collect();
    let total: f32 = widths.iter().sum::<f32>() + 8.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(total, 42.0), Sense::hover());
    let p = ui.painter().clone();
    p.rect(rect, CornerRadius::same(255), t::SHELL, Stroke::new(1.0, t::HAIRLINE), egui::StrokeKind::Inside);
    let mut x = rect.left() + 4.0;
    let (mut sel_x, mut sel_w) = (x, widths[0]);
    for (i, (tab, _, _)) in items.iter().enumerate() {
        let r = egui::Rect::from_min_size(egui::pos2(x, rect.top() + 4.0), egui::vec2(widths[i], 34.0));
        if *tab == app.tab {
            sel_x = x;
            sel_w = widths[i];
        }
        let resp = ui.interact(r, ui.scope_id().with(("tab", i)), Sense::click());
        if resp.clicked() && app.tab != *tab {
            app.tab = *tab;
            app.anim_start = Instant::now();
        }
        if resp.hovered() {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        x += widths[i];
    }
    let ax = ctx.animate_value_with_time(ui.scope_id().with("tab-x"), sel_x, 0.22);
    let aw = ctx.animate_value_with_time(ui.scope_id().with("tab-w"), sel_w, 0.22);
    let ind = egui::Rect::from_min_size(egui::pos2(ax, rect.top() + 4.0), egui::vec2(aw, 34.0));
    p.rect(ind, CornerRadius::same(255), t::alpha(ACCENT, 0.14), Stroke::new(1.0, t::alpha(ACCENT, 0.45)), egui::StrokeKind::Inside);
    let mut x = rect.left() + 4.0;
    for (i, (tab, ic, label)) in items.iter().enumerate() {
        let on = *tab == app.tab;
        let cy = rect.center().y;
        p.text(egui::pos2(x + 17.0, cy), egui::Align2::LEFT_CENTER, *ic, FontId::new(16.0, FontFamily::Proportional), if on { ACCENT } else { MUTED });
        p.text(egui::pos2(x + 38.0, cy), egui::Align2::LEFT_CENTER, *label, font.clone(), if on { TEXT } else { MUTED });
        x += widths[i];
    }
}

fn indicator_text(i: Indicator) -> String {
    match i {
        Indicator::ThresholdExceeded(id) => format!("Attribute {id} ({}) at/below failure threshold", generic_name(id).unwrap_or("vendor specific")),
        Indicator::ReallocatedSectors => "Reallocated sectors".into(),
        Indicator::PendingSectors => "Sectors pending reallocation".into(),
        Indicator::OfflineUncorrectable => "Offline uncorrectable sectors".into(),
        Indicator::ReportedUncorrect => "Reported uncorrectable errors".into(),
        Indicator::UdmaCrc => "Interface CRC errors · check cable and port".into(),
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

/// Key figure tile: icon + eyebrow, large mono value, quiet sub line.
fn tile(ui: &mut Ui, ic: &str, value: String, label: &str, sub: Option<String>, accent: Color32) {
    t::bezel(ui, None, 16.0, |ui| {
        ui.horizontal(|ui| {
            ui.label(t::icon_text(ic, 16.0, accent));
            ui.label(t::eyebrow(label));
        });
        ui.add_space(2.0);
        ui.label(t::mono(value, 24.0).color(TEXT));
        ui.label(small(sub.unwrap_or_else(|| " ".into()), MUTED));
    });
}

fn overview(ui: &mut Ui, d: &Detected, k: f32) {
    let r = health(d);
    let temp = evaluate_temperature(&d.drive);
    let hcol = t::health_color(r.health);
    let full = ui.available_width();
    let gap = 14.0;

    // Row 1: asymmetric bento with a wide health hero, temperature and endurance.
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        let hero_w = (full - 2.0 * gap) * 0.48;
        let side_w = (full - 2.0 * gap - hero_w) / 2.0;
        ui.allocate_ui_with_layout(egui::vec2(hero_w, 250.0), Layout::top_down(Align::Min), |ui| {
            ui.set_max_width(hero_w);
            t::bezel(ui, None, 20.0, |ui| {
                ui.set_min_height(212.0);
                ui.label(t::eyebrow("Drive health"));
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(176.0, 176.0), Sense::hover());
                    let frac = f32::from(r.health.unwrap_or(0)) / 100.0 * k;
                    t::paint_ring(ui.painter(), rect.center(), 74.0, 10.0, frac, hcol);
                    let shown = r.health.map(|h| ((f32::from(h) * k).round() as u8).to_string()).unwrap_or_else(|| "—".into());
                    ui.painter().text(rect.center() + egui::vec2(0.0, -6.0), egui::Align2::CENTER_CENTER, shown, FontId::new(46.0, t::fam(t::SEMIBOLD)), TEXT);
                    ui.painter().text(rect.center() + egui::vec2(0.0, 27.0), egui::Align2::CENTER_CENTER, "percent", FontId::new(11.0, t::fam(t::LIGHT)), MUTED);
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.set_max_width(ui.available_width());
                        ui.add_space(22.0);
                        ui.label(t::display(status_word(&r), 24.0).color(hcol));
                        let blurb = match (r.health, r.reasons.len()) {
                            (None, _) => "No health data. Run as Administrator / root for S.M.A.R.T. access.".to_string(),
                            (Some(_), 0) => "Every indicator is at its ideal value.".to_string(),
                            (Some(_), n) => format!("{n} indicator{} lower{} the score. Full breakdown below.", if n == 1 { "" } else { "s" }, if n == 1 { "s" } else { "" }),
                        };
                        ui.label(RichText::new(blurb).color(TEXT_2));
                        ui.add_space(10.0);
                        // Pills are frames, which horizontal_wrapped cannot move to a new line, so stack them.
                        ui.spacing_mut().item_spacing.y = 6.0;
                        ui.vertical(|ui| {
                            match &d.drive.smart {
                                SmartSource::Nvme(h) => {
                                    t::pill(ui, Some(icon::CHECK), &format!("warning 0x{:02X}", h.critical_warning), if h.critical_warning == 0 { GOOD } else { CRIT });
                                    t::pill(ui, Some(icon::DATABASE), &format!("{} media errors", h.media_errors), if h.media_errors == 0 { GOOD } else { CRIT });
                                }
                                SmartSource::Ata(s) => {
                                    let bad: u64 = [5u8, 197, 198].iter().filter_map(|i| s.get(*i)).map(|a| a.raw48()).sum();
                                    t::pill(ui, Some(icon::GRID), &format!("{bad} problem sectors"), if bad == 0 { GOOD } else { WARN });
                                }
                                _ => {}
                            }
                        });
                    });
                });
            });
        });
        ui.allocate_ui_with_layout(egui::vec2(side_w, 250.0), Layout::top_down(Align::Min), |ui| {
            ui.set_max_width(side_w);
            t::bezel(ui, None, 20.0, |ui| {
                ui.set_min_height(212.0);
                ui.label(t::eyebrow("Temperature"));
                let col = match temp.state {
                    TempState::Critical => CRIT,
                    TempState::Warning => WARN,
                    TempState::Normal => GOOD,
                    TempState::Unknown => MUTED,
                };
                let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 120.0), Sense::hover());
                let c = egui::pos2(rect.center().x, rect.bottom() - 4.0);
                let rr = (rect.width() / 2.0 - 16.0).min(98.0);
                let max = f32::from(temp.limits.critical_c.max(1)) * 1.15;
                let frac = temp.current_c.map(|v| f32::from(v) / max).unwrap_or(0.0) * k;
                let marks = [(f32::from(temp.limits.warning_c) / max, WARN), (f32::from(temp.limits.critical_c) / max, CRIT)];
                t::paint_arc_gauge(ui.painter(), c, rr, 9.0, frac, col, &marks);
                ui.painter().text(c + egui::vec2(0.0, -28.0), egui::Align2::CENTER_CENTER, temp.current_c.map(|v| format!("{v}°")).unwrap_or_else(|| "—".into()), FontId::new(36.0, t::fam(t::SEMIBOLD)), TEXT);
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    t::pill(ui, None, &format!("warn {}°C", temp.limits.warning_c), WARN);
                    t::pill(ui, None, &format!("crit {}°C", temp.limits.critical_c), CRIT);
                });
            });
        });
        ui.allocate_ui_with_layout(egui::vec2(side_w, 250.0), Layout::top_down(Align::Min), |ui| {
            ui.set_max_width(side_w);
            t::bezel(ui, None, 20.0, |ui| {
                ui.set_min_height(212.0);
                ui.label(t::eyebrow("Endurance"));
                let (used, label) = match &d.drive.smart {
                    SmartSource::Nvme(h) => (Some(h.percentage_used), "of rated endurance used"),
                    SmartSource::Ata(s) => (s.get(231).or_else(|| s.get(177)).or_else(|| s.get(233)).map(|a| 100u8.saturating_sub(a.current)), "flash wear"),
                    SmartSource::Scsi(s) => (s.percent_used, "of rated endurance used"),
                    SmartSource::None => (None, "not reported"),
                };
                ui.vertical_centered(|ui| {
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(116.0, 116.0), Sense::hover());
                    let f = f32::from(used.unwrap_or(0)) / 100.0 * k;
                    t::paint_ring(ui.painter(), rect.center(), 48.0, 8.0, f.max(0.004), VIOLET);
                    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, used.map(|u| format!("{u}%")).unwrap_or_else(|| "—".into()), FontId::new(22.0, t::fam(t::MONO_MEDIUM)), TEXT);
                    ui.label(RichText::new(label).color(TEXT_2));
                });
                if let SmartSource::Nvme(h) = &d.drive.smart {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(small(format!("spare {}%", h.available_spare), MUTED));
                        t::meter(ui, f32::from(h.available_spare) / 100.0 * k, GOOD, 5.0);
                    });
                }
            });
        });
    });
    ui.add_space(gap);

    // Row 2: key figures.
    ui.columns(4, |c| {
        let poh = d.drive.power_on_hours;
        tile(&mut c[0], icon::BOLT, poh.map(|h| format!("{h} h")).unwrap_or_else(|| "—".into()), "Power-on", poh.map(|h| format!("{:.2} years in service", h as f64 / 8766.0)), ACCENT);
        tile(&mut c[1], icon::PLUG, d.drive.power_cycles.map(|v| v.to_string()).unwrap_or_else(|| "—".into()), "Power cycles", Some("start / stop count".into()), ACCENT);
        match &d.drive.smart {
            SmartSource::Nvme(h) => {
                tile(&mut c[2], icon::WRITE, tb(h.bytes_written()), "Written", Some(format!("{} host writes", h.host_write_commands)), VIOLET);
                tile(&mut c[3], icon::READ, tb(h.bytes_read()), "Read", Some(format!("{} unsafe shutdowns", h.unsafe_shutdowns)), VIOLET);
            }
            SmartSource::Ata(s) => {
                let g = |id: u8| s.get(id).map(|a| a.raw48().to_string()).unwrap_or_else(|| "—".into());
                tile(&mut c[2], icon::GRID, g(5), "Reallocated", Some(format!("pending {}", g(197))), WARN);
                tile(&mut c[3], icon::CPU, g(199), "Interface CRC", Some(format!("uncorrectable {}", g(198))), WARN);
            }
            _ => {
                tile(&mut c[2], icon::INFO, "—".into(), "Written", None, MUTED);
                tile(&mut c[3], icon::INFO, "—".into(), "Read", None, MUTED);
            }
        }
    });
    ui.add_space(gap);

    // Row 3: score breakdown + identity.
    ui.columns(2, |c| {
        t::bezel(&mut c[0], None, 20.0, |ui| {
            ui.label(t::eyebrow("Why this score"));
            ui.add_space(4.0);
            if r.reasons.is_empty() {
                ui.horizontal(|ui| {
                    ui.label(t::icon_text(icon::CHECK, 18.0, GOOD));
                    ui.label(RichText::new(if r.health.is_some() { "No deductions. Nothing lowers this drive's health." } else { "No data to judge." }).color(TEXT_2));
                });
            }
            for x in &r.reasons {
                ui.horizontal(|ui| {
                    ui.label(t::mono(format!("−{:>2}", x.penalty), 15.0).color(WARN));
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        ui.label(RichText::new(indicator_text(x.indicator)).color(TEXT));
                        ui.label(RichText::new(format!("observed value {}", x.value)).font(FontId::new(11.0, FontFamily::Monospace)).color(MUTED));
                        t::meter(ui, (f32::from(x.penalty) / 30.0) * k, WARN, 3.0);
                    });
                });
                ui.add_space(4.0);
            }
        });
        t::bezel(&mut c[1], None, 20.0, |ui| {
            ui.label(t::eyebrow("Identity"));
            ui.add_space(4.0);
            let id = &d.drive.identity;
            egui::Grid::new("ident").num_columns(2).spacing([24.0, 8.0]).show(ui, |ui| {
                let kv = |ui: &mut Ui, k: &str, v: String| {
                    ui.label(RichText::new(k).color(MUTED));
                    ui.label(RichText::new(v).font(FontId::new(12.5, FontFamily::Monospace)));
                    ui.end_row();
                };
                kv(ui, "Model", id.model.clone());
                kv(ui, "Serial", sn(&id.serial));
                kv(ui, "Firmware", id.firmware.clone());
                kv(ui, "Capacity", format!("{} · {} B", size(id.capacity_bytes), id.capacity_bytes));
                kv(ui, "Interface", format!("{:?} · {:?}", id.bus, id.media));
                if let Some(rpm) = id.rpm {
                    kv(ui, "Rotation", format!("{rpm} rpm"));
                }
                kv(ui, "Device path", d.path.clone());
            });
        });
    });
    for n in &d.notes {
        ui.label(small(format!("note: {n}"), MUTED));
    }
}

fn smart(ui: &mut Ui, d: &Detected, k: f32) {
    match &d.drive.smart {
        SmartSource::Ata(s) => {
            t::bezel(ui, None, 20.0, |ui| {
                ui.label(t::eyebrow("ATA S.M.A.R.T. attributes"));
                ui.add_space(4.0);
                egui::Grid::new("attrs").num_columns(7).spacing([20.0, 10.0]).show(ui, |ui| {
                    for h in ["ID", "Attribute", "Normalized", "Worst", "Threshold", "Raw", "State"] {
                        ui.label(t::eyebrow(h));
                    }
                    ui.end_row();
                    for a in s.iter() {
                        ui.label(t::mono(format!("{:02X}", a.id), 12.5).color(MUTED));
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(RichText::new(generic_name(a.id).unwrap_or("Vendor specific")).color(TEXT));
                            ui.label(small(if a.prefailure() { "pre-failure" } else { "advisory" }, MUTED));
                        });
                        ui.allocate_ui(egui::vec2(130.0, 20.0), |ui| {
                            ui.horizontal(|ui| {
                                ui.label(t::mono(format!("{:>3}", a.current), 12.5));
                                t::meter(ui, f32::from(a.current) / 200.0 * k, if a.failing_now() { CRIT } else { ACCENT }, 4.0);
                            });
                        });
                        ui.label(t::mono(a.worst.to_string(), 12.5).color(TEXT_2));
                        ui.label(t::mono(a.threshold.map(|v| v.to_string()).unwrap_or_else(|| "—".into()), 12.5).color(TEXT_2));
                        ui.label(t::mono(a.raw48().to_string(), 12.5));
                        if a.failing_now() {
                            t::pill(ui, Some(icon::CROSS), "failing", CRIT);
                        } else {
                            t::pill(ui, Some(icon::CHECK), "ok", GOOD);
                        }
                        ui.end_row();
                    }
                });
            });
        }
        SmartSource::Nvme(h) => {
            let group = |ui: &mut Ui, title: &str, ic: &str, rows: Vec<Row>| {
                t::bezel(ui, None, 20.0, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(t::icon_text(ic, 16.0, ACCENT));
                        ui.label(t::eyebrow(title));
                    });
                    ui.add_space(6.0);
                    for (k2, v, m) in rows {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(k2).color(TEXT_2));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(t::mono(v, 13.0)));
                        });
                        if let Some((f, c)) = m {
                            t::meter(ui, f * k, c, 3.0);
                        }
                        ui.add_space(4.0);
                    }
                });
            };
            let s = |x: &str| x.to_string();
            ui.columns(2, |c| {
                group(&mut c[0], "Endurance", icon::GAUGE, vec![
                    (s("Percentage used"), format!("{} %", h.percentage_used), Some((f32::from(h.percentage_used) / 100.0, VIOLET))),
                    (s("Available spare"), format!("{} %", h.available_spare), Some((f32::from(h.available_spare) / 100.0, GOOD))),
                    (s("Spare threshold"), format!("{} %", h.available_spare_threshold), None),
                    (s("Data written"), tb(h.bytes_written()), None),
                    (s("Data read"), tb(h.bytes_read()), None),
                ]);
                c[0].add_space(14.0);
                let mut thermal = vec![
                    (s("Composite"), h.temperature_c().map(|x| format!("{x} °C")).unwrap_or_else(|| "—".into()), None),
                    (s("Time above warning"), format!("{} min", h.warning_temp_minutes), None),
                    (s("Time above critical"), format!("{} min", h.critical_temp_minutes), None),
                ];
                for (i, kk) in h.temp_sensors_k.iter().enumerate().filter(|(_, kk)| **kk != 0) {
                    thermal.push((format!("Sensor {}", i + 1), format!("{} °C", i32::from(*kk) - 273), None));
                }
                group(&mut c[0], "Thermal", icon::THERMO, thermal);
                group(&mut c[1], "Reliability", icon::SHIELD, vec![
                    (s("Critical warning"), format!("0x{:02X}", h.critical_warning), None),
                    (s("Media / integrity errors"), h.media_errors.to_string(), None),
                    (s("Error log entries"), h.error_log_entries.to_string(), None),
                    (s("Unsafe shutdowns"), h.unsafe_shutdowns.to_string(), None),
                ]);
                c[1].add_space(14.0);
                group(&mut c[1], "Activity", icon::CHART, vec![
                    (s("Power-on hours"), h.power_on_hours.to_string(), None),
                    (s("Power cycles"), h.power_cycles.to_string(), None),
                    (s("Controller busy"), format!("{} min", h.controller_busy_minutes), None),
                    (s("Host read commands"), h.host_read_commands.to_string(), None),
                    (s("Host write commands"), h.host_write_commands.to_string(), None),
                ]);
            });
        }
        SmartSource::Scsi(sc) => {
            t::bezel(ui, None, 20.0, |ui| {
                ui.label(t::eyebrow("SCSI / SAS log pages"));
                ui.label(RichText::new(format!("{sc:#?}")).font(FontId::new(12.0, FontFamily::Monospace)));
            });
        }
        SmartSource::None => {
            t::bezel(ui, Some(WARN), 20.0, |ui| {
                ui.label(RichText::new("No S.M.A.R.T. data. Run Disk Vanguard as Administrator / root.").color(WARN));
            });
        }
    }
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
                st.error = Some(format!("cannot open drive {index}: {e} (run as Administrator)"));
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

fn test_card(ui: &mut Ui, ic: &str, title: &str, body: &str) {
    ui.horizontal(|ui| {
        ui.label(t::icon_text(ic, 22.0, ACCENT));
        ui.label(t::display(title, 16.0));
    });
    ui.label(RichText::new(body).color(TEXT_2));
    ui.add_space(8.0);
}

fn tests(app: &mut App, ui: &mut Ui, ctx: &egui::Context, d: &Detected) {
    let running = app.test.lock().map(|s| s.running).unwrap_or(false);
    let mut start: Option<&'static str> = None;
    ui.columns(3, |c| {
        t::bezel(&mut c[0], None, 20.0, |ui| {
            test_card(ui, icon::SCAN, "Quick scan", "Reads 1 % of the surface evenly. A fast check for slow or unreadable regions.");
            if t::action(ui, "Run quick scan", icon::PLAY, true, !running).clicked() {
                start = Some("quick");
            }
        });
        t::bezel(&mut c[1], None, 20.0, |ui| {
            test_card(ui, icon::GRID, "Full surface scan", "Reads every block, maps latency and lists unreadable LBAs. Read-only.");
            if t::action(ui, "Run full scan", icon::PLAY, false, !running).clicked() {
                start = Some("full");
            }
        });
        t::bezel(&mut c[2], None, 20.0, |ui| {
            test_card(ui, icon::BOLT, "Read benchmark", "Sequential 1 MiB and random 4 KiB reads at queue depth 1, thread 1.");
            if t::action(ui, "Run benchmark", icon::PLAY, false, !running).clicked() {
                start = Some("bench");
            }
        });
    });
    if let Some(kind) = start {
        start_test(app, ctx, d.index, kind);
    }
    ui.add_space(14.0);
    let mut stop = false;
    {
        let st = app.test.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = &st.error {
            t::bezel(ui, Some(CRIT), 16.0, |ui| ui.label(RichText::new(e).color(CRIT)));
        }
        if st.kind == "quick" || st.kind == "full" {
            t::bezel(ui, None, 20.0, |ui| {
                ui.horizontal(|ui| {
                    ui.label(t::eyebrow(if st.kind == "quick" { "Surface map · quick" } else { "Surface map · full" }));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if st.running {
                            if t::action(ui, "Stop", icon::STOP, false, true).clicked() {
                                stop = true;
                            }
                            ui.label(t::mono(format!("{:.1} %", st.done as f64 * 100.0 / st.total.max(1) as f64), 14.0).color(ACCENT));
                        } else if let Some(r) = &st.report {
                            let ok = r.bad_offsets.is_empty();
                            t::pill(ui, Some(if ok { icon::CHECK } else { icon::WARNING }), if ok { "no unreadable blocks" } else { "unreadable blocks found" }, if ok { GOOD } else { CRIT });
                        }
                    });
                });
                ui.add_space(6.0);
                surface_map(ui, &st.map);
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    for (col, l) in t::BUCKET_COLORS.iter().zip(["≤5 ms", "≤20 ms", "≤50 ms", "≤150 ms", "≤500 ms", "slow / unreadable"]) {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(9.0, 9.0), Sense::hover());
                        ui.painter().rect_filled(r, CornerRadius::same(2), *col);
                        ui.label(small(l, MUTED));
                    }
                });
                if let Some(r) = &st.report {
                    ui.add_space(10.0);
                    ui.columns(4, |c| {
                        let stat = |ui: &mut Ui, label: &str, v: String| {
                            ui.label(t::eyebrow(label));
                            ui.label(t::mono(v, 20.0));
                        };
                        stat(&mut c[0], "Average", format!("{:.0} MB/s", r.avg_mb_s));
                        stat(&mut c[1], "Peak", format!("{:.0} MB/s", r.max_mb_s));
                        stat(&mut c[2], "Blocks read", format!("{}", r.blocks_read));
                        stat(&mut c[3], "Unreadable", r.bad_offsets.len().to_string());
                    });
                    ui.add_space(8.0);
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 120.0), Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(rect, CornerRadius::same(10), t::CANVAS);
                    t::grid_lines(p, rect, 4);
                    let vals: Vec<f32> = r.rate_curve.iter().map(|x| x.1 as f32).collect();
                    t::area_chart(p, rect.shrink(8.0), &vals, r.max_mb_s as f32 * 1.1, ACCENT);
                    p.text(rect.left_top() + egui::vec2(12.0, 10.0), egui::Align2::LEFT_TOP, "TRANSFER RATE ACROSS THE SURFACE", FontId::new(10.0, t::fam(t::MEDIUM)), MUTED);
                }
            });
        }
        if let Some((s, r)) = &st.bench {
            t::bezel(ui, None, 20.0, |ui| {
                ui.label(t::eyebrow("Read benchmark · Q1T1"));
                ui.add_space(4.0);
                ui.columns(2, |c| {
                    let (l, rt) = c.split_at_mut(1);
                    for (ui, name, x) in [(&mut l[0], "SEQ1M  sequential", s), (&mut rt[0], "RND4K  random", r)] {
                        ui.label(RichText::new(name).font(FontId::new(12.0, t::fam(t::MEDIUM))).color(TEXT_2));
                        ui.horizontal(|ui| {
                            ui.label(t::mono(if x.mb_s >= 100.0 { format!("{:.0}", x.mb_s) } else { format!("{:.2}", x.mb_s) }, 42.0).color(ACCENT));
                            ui.label(RichText::new("MB/s").color(MUTED));
                        });
                        ui.label(RichText::new(format!("{:.0} IOPS   ·   {:.1} µs average latency", x.iops, x.avg_latency_us)).font(FontId::new(12.0, FontFamily::Monospace)).color(TEXT_2));
                    }
                });
            });
        } else if st.kind == "bench" && st.running {
            t::bezel(ui, None, 20.0, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().color(ACCENT));
                    ui.label(RichText::new("Measuring sequential and random reads…").color(TEXT_2));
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
    selftest_card(app, ui, ctx, d);
}

/// Drive self-test controls. Every command goes through the typed-serial dialog.
fn selftest_card(app: &mut App, ui: &mut Ui, ctx: &egui::Context, d: &Detected) {
    ui.add_space(14.0);
    t::bezel(ui, None, 20.0, |ui| {
        ui.horizontal(|ui| {
            ui.label(t::icon_text(icon::SHIELD, 22.0, VIOLET));
            ui.label(t::display("Drive self-test", 16.0));
            t::pill(ui, Some(icon::LOCK), "serial confirmation", VIOLET);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if t::action(ui, "Abort", icon::STOP, false, true).clicked() {
                    app.confirm = Some((d.index, dv_detect::SelfTest::Abort, String::new()));
                }
                if t::action(ui, "Extended", icon::PLAY, false, true).clicked() {
                    app.confirm = Some((d.index, dv_detect::SelfTest::Extended, String::new()));
                }
                if t::action(ui, "Short", icon::PLAY, true, true).clicked() {
                    app.confirm = Some((d.index, dv_detect::SelfTest::Short, String::new()));
                }
                if t::action(ui, "Read status", icon::INFO, false, true).clicked() {
                    selftest_status(app, ctx, d.index);
                }
            });
        });
        ui.label(RichText::new("The drive runs its own built-in test in the background and stays usable. Starting or aborting a test changes drive state, so Disk Vanguard asks for the serial number first.").color(TEXT_2));
        if let Some(m) = app.selftest_msg.lock().ok().and_then(|g| g.clone()) {
            ui.add_space(6.0);
            ui.label(t::mono(m, 12.5).color(ACCENT));
        }
    });
}

fn surface_map(ui: &mut Ui, map: &[u8]) {
    let cols = 128usize;
    let rows = MAP_CELLS / cols;
    let w = ui.available_width();
    let cell = (w / cols as f32).floor().max(3.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(cell * cols as f32, cell * rows as f32), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect.expand(5.0), CornerRadius::same(10), t::CANVAS);
    for i in 0..MAP_CELLS {
        let (r, c) = (i / cols, i % cols);
        let min = rect.min + egui::vec2(c as f32 * cell, r as f32 * cell);
        let cr = egui::Rect::from_min_size(min, egui::vec2(cell - 1.0, cell - 1.0));
        let col = map.get(i).map(|b| t::BUCKET_COLORS[usize::from((*b).min(5))]).unwrap_or(TRACK);
        p.rect_filled(cr, CornerRadius::same(1), col);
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
        t::bezel(ui, None, 20.0, |ui| {
            ui.label(t::eyebrow("History"));
            ui.label(RichText::new("No samples recorded yet. Start the background monitor with `dvg watch` to build a health and temperature timeline.").color(TEXT_2));
        });
        return;
    }
    let samples: Vec<dv_core::life::Sample> = recs.iter().filter_map(|r| r.health.map(|h| dv_core::life::Sample { t_s: r.time_s, health: h })).collect();
    let e = dv_core::estimate_lifetime(
        &dv_core::LifetimeInput { power_on_seconds: d.drive.power_on_hours.unwrap_or(0).saturating_mul(3600), health: health(d).health, samples: &samples, thermal_penalty_days: 0 },
        &dv_core::LifetimeParams::default(),
    );
    ui.columns(3, |c| {
        tile(&mut c[0], icon::HISTORY, recs.len().to_string(), "Samples", Some("bounded, checksummed ring file".into()), ACCENT);
        tile(&mut c[1], icon::HEART, format!("{}{} d", if e.more_than_cap { "> " } else { "" }, e.remaining_days), "Estimated life", Some(if e.confident { "measured trend".into() } else { "age heuristic · trend needs more history".into() }), GOOD);
        let tmax = recs.iter().filter_map(|r| r.temp_c).max();
        tile(&mut c[2], icon::THERMO, tmax.map(|v| format!("{v}°C")).unwrap_or_else(|| "—".into()), "Peak temperature", Some("over the recorded window".into()), WARN);
    });
    ui.add_space(14.0);
    t::bezel(ui, None, 20.0, |ui| {
        ui.horizontal(|ui| {
            ui.label(t::eyebrow("Timeline"));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                t::pill(ui, None, "temperature °C", WARN);
                t::pill(ui, None, "health %", GOOD);
            });
        });
        ui.add_space(4.0);
        let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 230.0), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(10), t::CANVAS);
        t::grid_lines(p, rect, 5);
        let inner = rect.shrink(10.0);
        let hv: Vec<f32> = recs.iter().map(|r| f32::from(r.health.unwrap_or(0)) * k).collect();
        let tv: Vec<f32> = recs.iter().map(|r| f32::from(r.temp_c.unwrap_or(0).clamp(0, 100)) * k).collect();
        t::area_chart(p, inner, &hv, 100.0, GOOD);
        t::area_chart(p, inner, &tv, 100.0, WARN);
    });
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
    let (id, model, serial) = (d.drive.id, d.drive.identity.model.clone(), d.drive.identity.serial.clone());
    let (mut keep, mut go) = (true, false);
    let frame = egui::Frame::new().fill(t::CORE).stroke(Stroke::new(1.0, t::alpha(VIOLET, 0.45))).corner_radius(CornerRadius::same(20)).inner_margin(egui::Margin::same(26));
    let resp = egui::Modal::new(egui::Id::unique("confirm-selftest")).frame(frame).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.label(t::eyebrow("State-changing command"));
        ui.add_space(4.0);
        let title = match test {
            dv_detect::SelfTest::Short => "Start short self-test",
            dv_detect::SelfTest::Extended => "Start extended self-test",
            dv_detect::SelfTest::Abort => "Abort running self-test",
        };
        ui.label(t::display(title, 21.0));
        ui.add_space(6.0);
        ui.label(t::mono(format!("{model}  ·  S/N {}", sn(&serial)), 12.5).color(TEXT_2));
        ui.add_space(12.0);
        ui.label(RichText::new("Type the serial number to confirm").color(TEXT_2));
        let edit = ui.add(egui::TextEdit::singleline(&mut typed).font(FontId::new(14.0, FontFamily::Monospace)).desired_width(f32::INFINITY));
        edit.request_focus();
        let ok = dv_safety::Confirmation::check(id, &serial, &typed).is_some();
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            if t::action(ui, "Confirm", icon::PLAY, true, ok).clicked() || (ok && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                go = true;
            }
            if t::action(ui, "Cancel", icon::CROSS, false, true).clicked() {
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
        set_msg(&msg, &ctx, "sending command…".into());
        std::thread::spawn(move || {
            let text = match dv_detect::open_control(index) {
                Ok(mut c) => match dv_safety::Confirmation::check(c.drive.id, &serial, &typed) {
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
