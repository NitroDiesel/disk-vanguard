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

use dv_core::{assess, evaluate_temperature, generic_name, HealthParams, HealthReport, Indicator, SmartSource, Status, TempState};
use dv_detect::Detected;
use egui::{self, Align, Color32, CornerRadius, FontFamily, FontId, Layout, RichText, Sense, Stroke, Ui};

use crate::theme::{self as t, icon, p, small};
use crate::{App, Tab, TestState, MAP_CELLS};

// ------------------------------------------------------------------------------------------------ formatting

fn health(d: &Detected) -> HealthReport {
    assess(&d.drive, &HealthParams::default())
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
        Some(Status::Good) => (icon::CHECK, p().good),
        Some(Status::Warning) => (icon::WARNING, p().warn),
        Some(Status::Critical) => (icon::CROSS, p().crit),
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

fn set_theme(app: &mut App, ctx: &egui::Context, dark: bool) {
    app.dark = dark;
    t::set_dark(ctx, dark);
    crate::save_setting("theme", if dark { "dark" } else { "light" });
}

pub fn menu_bar(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    egui::Panel::top("menu").frame(egui::Frame::new().fill(p().window).inner_margin(egui::Margin { left: 4, right: 4, top: 2, bottom: 0 })).show(ui, |ui| {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("Export report (HTML)…").clicked() {
                    app.exported = Some(export_report(&app.drives));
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
                        app.tab = tab;
                    }
                }
            });
            ui.menu_button("View", |ui| {
                for (tab, label) in TABS {
                    if ui.radio(app.tab == tab, label).clicked() {
                        app.tab = tab;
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
                    app.exported = Some(export_report(&app.drives));
                }
            });
            ui.menu_button("Help", |ui| {
                if ui.button("Documentation").clicked() {
                    ctx.open_url(egui::OpenUrl::new_tab("https://github.com/NitroDiesel/disk-vanguard#readme"));
                }
                ui.label(small(format!("Disk Vanguard {}", env!("CARGO_PKG_VERSION")), p().muted));
            });
        });
    });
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
                app.exported = Some(export_report(&app.drives));
            }
            ui.separator();
            for (tab, ic, tip) in [(Tab::Overview, icon::GAUGE, "Overview"), (Tab::Temperature, icon::THERMO, "Temperature"), (Tab::Smart, icon::LIST, "S.M.A.R.T."), (Tab::Info, icon::INFO, "Information")] {
                if t::tool(ui, ic, tip, true).clicked() {
                    app.tab = tab;
                }
            }
            ui.separator();
            let local = app.drives.get(app.selected).is_some_and(|d| d.via != "ssh");
            let running = app.test.lock().map(|s| s.running).unwrap_or(false);
            if t::tool(ui, icon::SCAN, "Quick surface scan of the selected disk", local && !running).clicked()
                && let Some(i) = app.drives.get(app.selected).map(|d| d.index)
            {
                app.tab = Tab::Tests;
                start_test(app, ctx, i, "quick");
            }
            if t::tool(ui, icon::BOLT, "Read benchmark of the selected disk", local && !running).clicked()
                && let Some(i) = app.drives.get(app.selected).map(|d| d.index)
            {
                app.tab = Tab::Tests;
                start_test(app, ctx, i, "bench");
            }
            ui.separator();
            let (ic, tip) = if app.dark { ("\u{e472}", "Light theme") } else { ("\u{e330}", "Dark theme") };
            if t::tool(ui, ic, tip, true).clicked() {
                let d = !app.dark;
                set_theme(app, ctx, d);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let n = app.drives.len();
                let warn = app.drives.iter().filter(|d| health(d).status() != Some(Status::Good) && health(d).health.is_some()).count();
                ui.label(small(if warn == 0 { format!("{n} disks · all OK") } else { format!("{n} disks · {warn} need attention") }, if warn == 0 { p().text2 } else { p().warn }));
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
            if let Some(e) = &app.exported {
                ui.separator();
                ui.label(small(e, p().accent));
            }
            if !app.drives.is_empty() && app.drives.iter().all(|d| d.via == "descriptor") {
                ui.separator();
                ui.label(small("Run as Administrator for S.M.A.R.T. data", p().warn));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(small("Pre-OS edition: UEFI app and bootable Linux image (preview)", p().muted));
            });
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
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            if app.drives.is_empty() {
                t::panel(ui, 10, |ui| {
                    ui.label(small(if app.loading.is_some() { "Detecting disks…" } else { "No disks found. Raw access needs Administrator or root." }, p().text2));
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
                for v in &app.volumes {
                    volume_card(ui, v);
                }
            }
            ui.add_space(6.0);
            t::divider(ui);
            ui.add_space(4.0);
            changed = nas_hosts(ui, &mut app.remotes, &app.remote_errors, &mut app.new_host, &mut app.new_sudo, app.loading.is_some());
        });
        if let Some(i) = clicked
            && app.selected != i
        {
            app.selected = i;
            app.history = None;
            app.smart_sel = None;
            app.anim_start = Instant::now();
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
                            ui.label(small(s, p().muted));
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
                        let te = evaluate_temperature(&d.drive);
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

fn volume_card(ui: &mut Ui, v: &dv_detect::Volume) {
    t::panel(ui, 6, |ui| {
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
                ui.label(small(v.disks.iter().map(|d| format!("Disk: {d}")).collect::<Vec<_>>().join(" "), p().muted));
            });
        });
    });
}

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
                if ui.add(egui::Button::new(t::icon_text(icon::CROSS, 12.0, p().muted)).frame(false)).on_hover_text("Remove host").clicked() {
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
        ui.label(small(e, p().warn));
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
        ui.label(small("Use [user@]host[:port]", p().warn));
    }
    ui.label(small("Read-only: runs smartctl over your SSH keys; nothing is installed on the NAS.", p().muted));
    changed
}

// ------------------------------------------------------------------------------------------------ right side

const TABS: [(Tab, &str); 6] = [(Tab::Overview, "Overview"), (Tab::Temperature, "Temperature"), (Tab::Smart, "S.M.A.R.T."), (Tab::Info, "Information"), (Tab::Tests, "Diagnostics"), (Tab::History, "History")];

fn tab_icon(tab: Tab) -> &'static str {
    match tab {
        Tab::Overview => icon::GAUGE,
        Tab::Temperature => icon::THERMO,
        Tab::Smart => icon::LIST,
        Tab::Info => icon::INFO,
        Tab::Tests => icon::SCAN,
        Tab::History => icon::HISTORY,
    }
}

pub fn main(app: &mut App, ui: &mut Ui, ctx: &egui::Context) {
    let Some(d) = app.drives.get(app.selected).cloned() else {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new(if app.loading.is_some() { "Detecting disks…" } else { "No disk selected" }).color(p().muted));
        });
        return;
    };
    tab_strip(app, ui);
    let page = egui::Frame::new().fill(p().panel).stroke(Stroke::new(1.0, p().border)).inner_margin(egui::Margin::same(10));
    page.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.set_min_height(ui.available_height());
        egui::ScrollArea::vertical().auto_shrink([false; 2]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            match app.tab {
                Tab::Overview => overview(app, ui, ctx, &d),
                Tab::Temperature => temperature(app, ui, &d),
                Tab::Smart => smart(app, ui, &d),
                Tab::Info => information(app, ui, &d),
                Tab::Tests => tests(app, ui, ctx, &d),
                Tab::History => history(app, ui, &d),
            }
        });
    });
}

/// Classic tabs: the selected tab joins the page below it.
fn tab_strip(app: &mut App, ui: &mut Ui) {
    let font = FontId::new(13.0, FontFamily::Proportional);
    let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), Sense::hover());
    let pt = ui.painter().clone();
    let mut x = row.left();
    for (i, (tab, label)) in TABS.iter().enumerate() {
        let g = pt.layout_no_wrap((*label).to_string(), font.clone(), p().text);
        let w = g.size().x + 40.0;
        let on = app.tab == *tab;
        let r = egui::Rect::from_min_size(egui::pos2(x, row.top() + if on { 0.0 } else { 3.0 }), egui::vec2(w, row.height() - if on { 0.0 } else { 3.0 }));
        let resp = ui.interact(r, ui.scope_id().with(("tab", i)), Sense::click());
        let fill = if on { p().panel } else if resp.hovered() { p().sel } else { p().window };
        pt.rect(r, CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, fill, Stroke::new(1.0, p().border), egui::StrokeKind::Inside);
        if on {
            pt.hline(r.x_range().shrink(1.0), r.bottom() + 0.5, Stroke::new(2.0, p().panel));
        }
        pt.text(egui::pos2(r.left() + 12.0, r.center().y), egui::Align2::LEFT_CENTER, tab_icon(*tab), FontId::new(14.0, FontFamily::Proportional), if on { p().accent } else { p().text2 });
        pt.galley(egui::pos2(r.left() + 30.0, r.center().y - g.size().y / 2.0), g, if on { p().text } else { p().text2 });
        if resp.clicked() && !on {
            app.tab = *tab;
            app.anim_start = Instant::now();
        }
        x += w - 1.0;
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
        return (vec!["Disk Vanguard could not read this drive's health data.".into(), "Run it as Administrator (Windows) or root (Linux); USB enclosures and RAID controllers may need the extended compatibility backend.".into()], String::new());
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

/// One-line free-text note about a disk (where it sits, what it holds), saved in the settings file when editing ends.
fn comment_row(app: &mut App, ui: &mut Ui, id: u64) {
    let key = format!("comment.{id:016x}");
    let text = app.comments.entry(id).or_insert_with(|| crate::load_setting(&key).unwrap_or_default());
    ui.horizontal(|ui| {
        ui.label(RichText::new("Comment:").color(p().text2));
        let r = ui.add(egui::TextEdit::singleline(text).hint_text("Add a note about this disk").desired_width(ui.available_width()));
        if r.lost_focus() {
            let clean: String = text.chars().filter(|c| !c.is_control()).collect();
            *text = clean.trim().to_string();
            crate::save_setting(&key, text);
        }
    });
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
        ui.label(t::icon_text(ic, 18.0, col));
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
    ui.label(t::medium("Health (%)", 12.5).color(p().text2));
    let (vals, labels) = series(&recs, |r| r.health.map(f32::from));
    egui::Frame::new().stroke(Stroke::new(1.0, p().border)).show(ui, |ui| t::line_chart(ui, 200.0, &vals, 100.0, p().accent, &labels));
    for n in &d.notes {
        ui.label(small(format!("Note: {n}"), p().muted));
    }
}

fn temperature(app: &mut App, ui: &mut Ui, d: &Detected) {
    let te = evaluate_temperature(&d.drive);
    ui.horizontal(|ui| {
        ui.label(t::icon_text(icon::THERMO, 22.0, temp_color(te.state)));
        ui.label(t::mono(te.current_c.map(|c| format!("{c} °C")).unwrap_or_else(|| "—".into()), 28.0));
        ui.add_space(10.0);
        ui.label(t::bold(
            match te.state {
                TempState::Critical => "Critical",
                TempState::Warning => "Hot",
                TempState::Normal => "Normal",
                TempState::Unknown => "Unknown",
            },
            14.0,
        ));
    });
    egui::Grid::new("temp-grid").num_columns(2).spacing([24.0, 4.0]).striped(true).show(ui, |ui| {
        let mut row = |k: &str, v: String| {
            ui.label(RichText::new(k).color(p().text2));
            ui.label(t::mono(v, 12.5));
            ui.end_row();
        };
        row("Warning limit", format!("{} °C", te.limits.warning_c));
        row("Critical limit", format!("{} °C", te.limits.critical_c));
        if let SmartSource::Nvme(h) = &d.drive.smart {
            row("Time above warning", format!("{} min", grouped(u64::from(h.warning_temp_minutes))));
            row("Time above critical", format!("{} min", grouped(u64::from(h.critical_temp_minutes))));
            for (i, k) in h.temp_sensors_k.iter().enumerate().filter(|(_, k)| **k != 0) {
                row(&format!("Sensor {}", i + 1), format!("{} °C", i32::from(*k) - 273));
            }
        }
        if let SmartSource::Ata(s) = &d.drive.smart
            && let Some(a) = s.get(194).or_else(|| s.get(190))
            && let Some(txt) = d.drive.attribute_raw_text(a)
        {
            row("Reported by the drive", txt);
        }
    });
    ui.add_space(6.0);
    ui.label(t::medium("Temperature (°C)", 12.5).color(p().text2));
    let recs = history_records(app, d);
    let (vals, labels) = series(&recs, |r| r.temp_c.map(f32::from));
    let max = vals.iter().copied().fold(f32::from(te.limits.critical_c), f32::max).max(60.0);
    egui::Frame::new().stroke(Stroke::new(1.0, p().border)).show(ui, |ui| t::line_chart(ui, 220.0, &vals, (max / 10.0).ceil() * 10.0, p().crit, &labels));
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
                    let (sic, scol) = if bad { (icon::CROSS, p().crit) } else { (icon::CHECK, p().good) };
                    pt.text(c[0].left_center(), egui::Align2::LEFT_CENTER, sic, FontId::new(13.0, FontFamily::Proportional), scol);
                    pt.text(c[0].left_center() + egui::vec2(18.0, 0.0), egui::Align2::LEFT_CENTER, a.id.to_string(), mf.clone(), p().text);
                    txt(pt, c[1], name, &font, p().text);
                    txt(pt, c[2], &a.threshold.map(|v| v.to_string()).unwrap_or_else(|| "—".into()), &mf, p().text);
                    txt(pt, c[3], &a.current.to_string(), &mf, p().text);
                    txt(pt, c[4], &a.worst.to_string(), &mf, p().text);
                    let status = if bad { "FAILING" } else if a.prefailure() { "OK" } else { "OK (advisory)" };
                    txt(pt, c[5], status, &font, if bad { p().crit } else { p().text });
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
                });
            } else {
                ui.label(small("Select an attribute to see its details.", p().muted));
            }
        }
        SmartSource::Nvme(h) => {
            let rows: Vec<(&str, String)> = vec![
                ("Critical warning", format!("0x{:02X}", h.critical_warning)),
                ("Composite temperature", h.temperature_c().map(|x| format!("{x} °C")).unwrap_or_else(|| "—".into())),
                ("Available spare", format!("{} %", h.available_spare)),
                ("Available spare threshold", format!("{} %", h.available_spare_threshold)),
                ("Percentage used", format!("{} %", h.percentage_used)),
                ("Data units read", format!("{} ({})", grouped(h.data_units_read as u64), tb(h.bytes_read()))),
                ("Data units written", format!("{} ({})", grouped(h.data_units_written as u64), tb(h.bytes_written()))),
                ("Host read commands", grouped(h.host_read_commands as u64)),
                ("Host write commands", grouped(h.host_write_commands as u64)),
                ("Controller busy time", format!("{} min", grouped(h.controller_busy_minutes as u64))),
                ("Power cycles", grouped(h.power_cycles as u64)),
                ("Power on hours", grouped(h.power_on_hours as u64)),
                ("Unsafe shutdowns", grouped(h.unsafe_shutdowns as u64)),
                ("Media and data integrity errors", grouped(h.media_errors as u64)),
                ("Error information log entries", grouped(h.error_log_entries as u64)),
                ("Warning temperature time", format!("{} min", grouped(u64::from(h.warning_temp_minutes)))),
                ("Critical temperature time", format!("{} min", grouped(u64::from(h.critical_temp_minutes)))),
            ];
            kv_table(ui, "nvme", &["NVMe health log field", "Value"], &rows);
        }
        SmartSource::Scsi(sc) => {
            ui.label(RichText::new(format!("{sc:#?}")).font(FontId::new(12.0, FontFamily::Monospace)).color(p().text2));
        }
        SmartSource::None => {
            ui.label(RichText::new("No S.M.A.R.T. data. Run Disk Vanguard as Administrator or root.").color(p().warn));
        }
    }
}

/// Two-column striped table with a header row.
fn kv_table(ui: &mut Ui, id: &str, heads: &[&str; 2], rows: &[(&str, String)]) {
    egui::Grid::new(id).num_columns(2).striped(true).spacing([32.0, 5.0]).min_col_width(220.0).show(ui, |ui| {
        ui.label(t::medium(heads[0], 12.0).color(p().text2));
        ui.label(t::medium(heads[1], 12.0).color(p().text2));
        ui.end_row();
        for (k, v) in rows {
            ui.label(RichText::new(*k).color(p().text));
            ui.label(t::mono(v, 12.5));
            ui.end_row();
        }
    });
}

fn information(app: &mut App, ui: &mut Ui, d: &Detected) {
    let id = &d.drive.identity;
    let rows: Vec<(&str, String)> = vec![
        ("Model", id.model.clone()),
        ("Serial number", sn(&id.serial)),
        ("Firmware revision", id.firmware.clone()),
        ("Capacity", format!("{} ({} bytes)", size(id.capacity_bytes), grouped(id.capacity_bytes))),
        ("Interface", format!("{:?}", id.bus)),
        ("Media", format!("{:?}{}", id.media, id.rpm.map(|r| format!(", {r} rpm")).unwrap_or_default())),
        ("Transport used", d.via.to_string()),
        ("Device path", d.path.clone()),
        ("Disk number", d.index.to_string()),
        ("Model family", d.drive.db.as_ref().map(|db| format!("{} (smartmontools drive database)", db.family)).unwrap_or_else(|| "—".into())),
        ("Attribute set", d.drive.attribute_family().map(|f| f.name.to_string()).unwrap_or_else(|| "generic".into())),
        ("Power on time", power_on_text(d.drive.power_on_hours)),
        ("Power cycles", d.drive.power_cycles.map(grouped).unwrap_or_else(|| "—".into())),
    ];
    t::group(ui, "Device", |ui| kv_table(ui, "info", &["Property", "Value"], &rows));
    let vols: Vec<&dv_detect::Volume> = app.volumes.iter().filter(|v| v.disks.contains(&d.index)).collect();
    if !vols.is_empty() {
        ui.add_space(6.0);
        t::group(ui, "Volumes on this disk", |ui| {
            for v in vols {
                ui.horizontal(|ui| {
                    fixed_label(ui, 160.0, t::bold(if v.label.is_empty() { v.name.clone() } else { format!("{} [{}]", v.name, v.label) }, 12.5));
                    ui.label(t::mono(format!("{} free of {}", size(v.free), size(v.total)), 12.5));
                });
            }
        });
    }
    if !d.notes.is_empty() {
        ui.add_space(6.0);
        t::group(ui, "Notes", |ui| {
            for n in &d.notes {
                ui.label(small(n, p().text2));
            }
        });
    }
}

// ------------------------------------------------------------------------------------------------ history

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

/// History samples of the selected drive (loaded once per selection).
fn history_records(app: &mut App, d: &Detected) -> Vec<dv_history::Record> {
    if app.history.as_ref().map(|h| h.0) != Some(app.selected) {
        let path = history_dir().join(dv_history::file_name(&d.drive.identity.model, &d.drive.identity.serial));
        let recs = if path.exists() { dv_history::Ring::open(&path, dv_history::DEFAULT_CAPACITY).and_then(|mut r| r.read_all()).unwrap_or_default() } else { Vec::new() };
        app.history = Some((app.selected, recs));
    }
    app.history.as_ref().map(|h| h.1.clone()).unwrap_or_default()
}

/// Values and day/month labels for a chart, from history records.
fn series(recs: &[dv_history::Record], f: impl Fn(&dv_history::Record) -> Option<f32>) -> (Vec<f32>, Vec<String>) {
    let mut v = Vec::new();
    let mut l = Vec::new();
    // Date labels in local time.
    let offset = i64::from(dv_detect::utc_offset_seconds());
    for r in recs {
        if let Some(x) = f(r) {
            v.push(x);
            let (_, m, d) = civil((r.time_s as i64 + offset).div_euclid(86_400));
            l.push(format!("{d}/{m}"));
        }
    }
    (v, l)
}

/// The OS TRIM setting, read once per run.
fn os_trim() -> Option<bool> {
    static V: std::sync::OnceLock<Option<bool>> = std::sync::OnceLock::new();
    *V.get_or_init(dv_detect::os_trim_enabled)
}

/// The current local date and time as "YYYY-MM-DD HH:MM:SS".
pub fn local_now_text() -> String {
    let utc = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    let t = utc + i64::from(dv_detect::utc_offset_seconds());
    let (y, m, d) = civil(t.div_euclid(86_400));
    let s = t.rem_euclid(86_400);
    format!("{y}-{m:02}-{d:02} {:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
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
    ui.label(t::medium("Health (%)", 12.5).color(p().text2));
    let (hv, hl) = series(&recs, |r| r.health.map(f32::from));
    egui::Frame::new().stroke(Stroke::new(1.0, p().border)).show(ui, |ui| t::line_chart(ui, 180.0, &hv, 100.0, p().accent, &hl));
    ui.add_space(6.0);
    ui.label(t::medium("Temperature (°C)", 12.5).color(p().text2));
    let (tv, tl) = series(&recs, |r| r.temp_c.map(f32::from));
    egui::Frame::new().stroke(Stroke::new(1.0, p().border)).show(ui, |ui| t::line_chart(ui, 180.0, &tv, 80.0, p().crit, &tl));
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
                st.error = Some(format!("Cannot open disk {index}: {e} (run as Administrator)"));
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
        let rep = dv_tests::surface_scan(&mut reader, dv_tests::ScanOptions { stride, ..Default::default() }, |pr| {
            let mut st = state.lock().unwrap_or_else(|e| e.into_inner());
            st.done = pr.done;
            st.total = pr.total;
            let cell = (pr.done.saturating_sub(1) * MAP_CELLS as u64 / pr.total.max(1)) as usize;
            if st.map.len() <= cell {
                st.map.resize(cell + 1, 0);
            }
            st.map[cell] = st.map[cell].max(pr.bucket);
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
                ui.label(RichText::new(e).color(p().crit));
            }
            if running {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(12.0));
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

fn surface_map(ui: &mut Ui, map: &[u8]) {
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
        let col = map.get(i).map(|b| t::BUCKET_COLORS[usize::from((*b).min(5))]).unwrap_or(p().track);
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
        if test_row(ui, icon::GRID, "Full surface scan", "Reads every block, maps latency and lists unreadable LBAs.", false, !running) {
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
            ui.label(RichText::new(e).color(p().crit));
        }
        if st.kind == "quick" || st.kind == "full" {
            section(
                ui,
                if st.kind == "quick" { "Surface map (quick)" } else { "Surface map (full)" },
                |ui| {
                    if st.running {
                        stop = t::button(ui, "Stop", Some(icon::STOP), false, true).clicked();
                        ui.label(t::mono(format!("{:.1} %", st.done as f64 * 100.0 / st.total.max(1) as f64), 13.0).color(p().accent));
                    } else if let Some(r) = &st.report {
                        let ok = r.bad_offsets.is_empty();
                        t::tag(ui, if ok { "no unreadable blocks" } else { "unreadable blocks found" }, if ok { p().good } else { p().crit });
                    }
                },
                |ui| {
                    surface_map(ui, &st.map);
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
            section(ui, "Raw read benchmark (Q1T1)", |_| {}, |ui| {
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
                ui.add(egui::Spinner::new().size(12.0));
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
    ("Refresh", "Reads every sector, writes the same data back and verifies it. Data is kept; do not power off while it runs."),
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
            ui.label(small(REPAIR_MODES[app.repair_mode].1, if app.repair_mode == 2 { p().crit } else { p().text2 }));
            ui.label(small("The system disk is refused, and every volume on the disk is locked and dismounted while this runs.", p().muted));
            let st = app.repair.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(e) = &st.error {
                ui.label(RichText::new(e).color(p().crit));
            }
            if running {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(12.0));
                    ui.label(small(format!("{mode_name} in progress…"), p().text2));
                });
                ctx.request_repaint_after(Duration::from_millis(300));
            }
            if let Some(r) = &st.report {
                t::divider(ui);
                egui::Grid::new("repair-res").num_columns(4).spacing([32.0, 2.0]).show(ui, |ui| {
                    for k in ["Processed", "Repaired sectors", "Unrepairable", "Verify mismatches"] {
                        ui.label(small(k, p().text2));
                    }
                    ui.end_row();
                    ui.label(t::mono(size(r.bytes_done), 15.0));
                    ui.label(t::mono(r.repaired.len().to_string(), 15.0));
                    ui.label(t::mono(r.unrepairable.len().to_string(), 15.0));
                    ui.label(t::mono(r.verify_mismatch.len().to_string(), 15.0));
                    ui.end_row();
                });
                if let Some(a) = &r.aborted {
                    ui.label(small(format!("Stopped: {a}"), p().warn));
                }
                if !r.unrepairable.is_empty() {
                    let l: Vec<String> = r.unrepairable.iter().take(20).map(u64::to_string).collect();
                    ui.label(mono_small(format!("Unrepairable LBAs: {}{}", l.join(" "), if r.unrepairable.len() > 20 { " …" } else { "" }), p().crit));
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
        set_msg(&msg, &ctx, text);
    });
}

/// Dialog frame for state-changing and destructive confirmations.
fn dialog_frame(danger: bool) -> egui::Frame {
    egui::Frame::new().fill(p().panel).stroke(Stroke::new(1.0, if danger { p().crit } else { p().warn })).corner_radius(CornerRadius::same(4)).inner_margin(egui::Margin::same(18))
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
            ui.label(t::icon_text(icon::WARNING, 16.0, p().warn));
            ui.label(t::medium("State-changing command", 12.5).color(p().warn));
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
        edit.request_focus();
        let ok = dv_safety::Confirmation::check(id, &token, &typed).is_some();
        ui.add_space(10.0);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if t::button(ui, "Confirm", Some(icon::PLAY), true, ok).clicked() || (ok && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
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
        set_msg(&msg, &ctx, "sending command…".into());
        std::thread::spawn(move || {
            let text = match dv_detect::open_control(index) {
                Ok(mut c) => match dv_safety::Confirmation::check(c.drive.id, &token, &typed) {
                    Some(conf) => match c.start(test, &dv_safety::Capability::confirmed(conf, dv_safety::Class::StateChanging)) {
                        Ok(()) if test == dv_detect::SelfTest::Abort => "self-test aborted".into(),
                        Ok(()) => format!("{test:?} self-test started · use Read status to follow it"),
                        Err(e) => format!("the drive refused the command: {e}"),
                    },
                    None => "the confirmation does not match this drive".into(),
                },
                Err(e) => format!("cannot open the drive: {e}"),
            };
            set_msg(&msg, &ctx, text);
        });
    } else if keep {
        app.confirm = Some((index, test, typed));
    }
}

/// Typed-serial confirmation for repair / refresh / overwrite. Overwrite also needs an explicit tick. The capability
/// is minted from the serial and checked again on the worker thread against the freshly detected drive.
pub fn repair_dialog(app: &mut App, ctx: &egui::Context) {
    let Some((index, mode, mut typed, mut understood)) = app.repair_confirm.take() else { return };
    let Some(d) = app.drives.iter().find(|d| d.index == index) else { return };
    let (id, model, serial, token) = (d.drive.id, d.drive.identity.model.clone(), d.drive.identity.serial.clone(), dv_detect::confirmation_token(d));
    let (mut keep, mut go) = (true, false);
    let resp = egui::Modal::new(egui::Id::unique("confirm-repair")).frame(dialog_frame(true)).show(ctx, |ui| {
        ui.set_width(460.0);
        ui.horizontal(|ui| {
            ui.label(t::icon_text(icon::WARNING, 16.0, p().crit));
            ui.label(t::medium("Destructive command: writes to the disk", 12.5).color(p().crit));
        });
        ui.label(t::bold(format!("{} the surface", REPAIR_MODES[mode].0), 17.0));
        ui.label(mono_small(format!("{model}  ·  S/N {}", sn(&serial)), p().text2));
        ui.add_space(6.0);
        ui.label(small(REPAIR_MODES[mode].1, if mode == 2 { p().crit } else { p().text2 }));
        ui.add_space(8.0);
        if mode == 2 {
            ui.checkbox(&mut understood, RichText::new("I understand that all data on this disk will be destroyed").color(p().crit));
        }
        ui.label(confirm_label(&serial, &token));
        let edit = ui.add(egui::TextEdit::singleline(&mut typed).font(FontId::new(14.0, FontFamily::Monospace)).desired_width(f32::INFINITY));
        edit.request_focus();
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
        *app.repair.lock().unwrap_or_else(|e| e.into_inner()) = crate::RepairState { running: true, mode: REPAIR_MODES[mode].0, ..Default::default() };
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
            let Some(conf) = dv_safety::Confirmation::check(fresh.drive.id, &dv_detect::confirmation_token(&fresh), &typed) else {
                return fail("the confirmation does not match this disk; nothing was written".into());
            };
            let cap = dv_safety::Capability::confirmed(conf, dv_safety::Class::Destructive);
            let mut w = match dv_detect::open_writer(index, fresh.drive.id) {
                Ok(w) => w,
                Err(e) => return fail(format!("Cannot open the disk for writing: {e}")),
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
