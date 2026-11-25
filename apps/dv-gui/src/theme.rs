//! Disk Vanguard design system.
//!
//! * Canvas: near-black with two static radial glows (painted once per frame, no animation).
//! * Surfaces: "double-bezel" cards: an outer translucent shell with a hairline, an inner core with a top highlight.
//! * Type: Geist (UI) and Geist Mono (all numbers), with Phosphor Light icons as a fallback font.
//! * Color: one cyan accent; semantic emerald / amber / rose only for state.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Mesh, Pos2, Rect, RichText, Sense, Shape, Stroke,
    TextStyle, Ui, Vec2,
};
use std::f32::consts::{PI, TAU};
use std::sync::Arc;

// ------------------------------------------------------------------------------------------------ palette

pub const CANVAS: Color32 = Color32::from_rgb(0x07, 0x08, 0x0B);
pub const SHELL: Color32 = Color32::from_rgba_premultiplied(9, 10, 13, 170);
pub const CORE: Color32 = Color32::from_rgb(0x0E, 0x11, 0x17);
pub const CORE_HI: Color32 = Color32::from_rgb(0x14, 0x18, 0x21);
pub const TRACK: Color32 = Color32::from_rgb(0x1A, 0x1F, 0x2A);
pub const HAIRLINE: Color32 = Color32::from_rgba_premultiplied(18, 20, 24, 24);
pub const HIGHLIGHT: Color32 = Color32::from_rgba_premultiplied(9, 10, 11, 9);
pub const TEXT: Color32 = Color32::from_rgb(0xE6, 0xEA, 0xF1);
pub const TEXT_2: Color32 = Color32::from_rgb(0xA4, 0xAE, 0xBE);
pub const MUTED: Color32 = Color32::from_rgb(0x6B, 0x76, 0x88);
pub const ACCENT: Color32 = Color32::from_rgb(0x52, 0xC8, 0xFF);
pub const VIOLET: Color32 = Color32::from_rgb(0x8B, 0x7B, 0xFF);
pub const GOOD: Color32 = Color32::from_rgb(0x34, 0xD3, 0x99);
pub const WARN: Color32 = Color32::from_rgb(0xF5, 0xB0, 0x41);
pub const CRIT: Color32 = Color32::from_rgb(0xFB, 0x60, 0x7A);

pub fn alpha(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a)
}

// ------------------------------------------------------------------------------------------------ icons (Phosphor Light)

pub mod icon {
    pub const DRIVES: &str = "\u{e2a0}";
    pub const DRIVE: &str = "\u{e29e}";
    pub const THERMO: &str = "\u{e5cc}";
    pub const HEART: &str = "\u{e2ac}";
    pub const GAUGE: &str = "\u{e628}";
    pub const HISTORY: &str = "\u{e1a0}";
    pub const CHART: &str = "\u{e156}";
    pub const SHIELD: &str = "\u{e40c}";
    pub const WARNING: &str = "\u{e4e0}";
    pub const REFRESH: &str = "\u{e094}";
    pub const BOLT: &str = "\u{e2de}";
    pub const INFO: &str = "\u{e2ce}";
    pub const SCAN: &str = "\u{e30c}";
    pub const PLAY: &str = "\u{e3d0}";
    pub const STOP: &str = "\u{e46c}";
    pub const DATABASE: &str = "\u{e1de}";
    pub const CHECK: &str = "\u{e184}";
    pub const CROSS: &str = "\u{e4f8}";
    pub const CPU: &str = "\u{e610}";
    pub const GRID: &str = "\u{e296}";
    pub const PLUG: &str = "\u{e3da}";
    pub const LOCK: &str = "\u{e2fe}";
    pub const READ: &str = "\u{e20c}";
    pub const WRITE: &str = "\u{e4c0}";
    pub const LIST: &str = "\u{ebe0}";
}

// ------------------------------------------------------------------------------------------------ fonts

pub const MEDIUM: &str = "geist-medium";
pub const SEMIBOLD: &str = "geist-semibold";
pub const LIGHT: &str = "geist-light";
pub const MONO_MEDIUM: &str = "geist-mono-medium";

pub fn fam(name: &'static str) -> FontFamily {
    FontFamily::Name(name.into())
}

fn install_fonts(ctx: &egui::Context) {
    let mut f = FontDefinitions::default();
    let add = |f: &mut FontDefinitions, name: &str, bytes: &'static [u8]| {
        f.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
    };
    add(&mut f, "geist", include_bytes!("../assets/fonts/Geist-Regular.ttf"));
    add(&mut f, MEDIUM, include_bytes!("../assets/fonts/Geist-Medium.ttf"));
    add(&mut f, SEMIBOLD, include_bytes!("../assets/fonts/Geist-SemiBold.ttf"));
    add(&mut f, LIGHT, include_bytes!("../assets/fonts/Geist-Light.ttf"));
    add(&mut f, "geist-mono", include_bytes!("../assets/fonts/GeistMono-Regular.ttf"));
    add(&mut f, MONO_MEDIUM, include_bytes!("../assets/fonts/GeistMono-Medium.ttf"));
    add(&mut f, "phosphor", include_bytes!("../assets/fonts/Phosphor-Light.ttf"));
    let prop = f.families.entry(FontFamily::Proportional).or_default();
    prop.insert(0, "geist".into());
    prop.insert(1, "phosphor".into());
    let mono = f.families.entry(FontFamily::Monospace).or_default();
    mono.insert(0, "geist-mono".into());
    mono.insert(1, "phosphor".into());
    for (fam_name, primary) in [(MEDIUM, MEDIUM), (SEMIBOLD, SEMIBOLD), (LIGHT, LIGHT), (MONO_MEDIUM, MONO_MEDIUM)] {
        f.families.insert(FontFamily::Name(fam_name.into()), vec![primary.into(), "phosphor".into(), "geist".into()]);
    }
    ctx.set_fonts(f);
}

pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    let mut v = egui::Visuals::dark();
    v.panel_fill = Color32::TRANSPARENT;
    v.window_fill = CORE;
    v.extreme_bg_color = CANVAS;
    v.faint_bg_color = CORE_HI;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = alpha(ACCENT, 0.28);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.window_stroke = Stroke::new(1.0, HAIRLINE);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(255);
        w.bg_stroke = Stroke::new(1.0, HAIRLINE);
    }
    v.widgets.noninteractive.bg_stroke = Stroke::NONE;
    v.widgets.inactive.weak_bg_fill = CORE_HI;
    v.widgets.inactive.bg_fill = CORE_HI;
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x1B, 0x21, 0x2D);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, alpha(ACCENT, 0.45));
    v.widgets.active.weak_bg_fill = alpha(ACCENT, 0.22);
    ctx.set_visuals(v);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(10.0, 8.0);
        s.spacing.button_padding = egui::vec2(16.0, 8.0);
        s.spacing.scroll.floating = true;
        s.text_styles = [
            (TextStyle::Heading, FontId::new(26.0, fam(SEMIBOLD))),
            (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
            (TextStyle::Button, FontId::new(13.0, fam(MEDIUM))),
            (TextStyle::Small, FontId::new(11.0, FontFamily::Proportional)),
        ]
        .into();
    });
}

// ------------------------------------------------------------------------------------------------ text helpers

pub fn eyebrow(text: &str) -> RichText {
    RichText::new(spaced(&text.to_uppercase())).font(FontId::new(10.5, fam(MEDIUM))).color(MUTED)
}
/// Letter-spacing for eyebrows (egui has no tracking; thin spaces between letters approximate 0.18em).
fn spaced(s: &str) -> String {
    let mut o = String::with_capacity(s.len() * 2);
    for (i, c) in s.chars().enumerate() {
        if i > 0 {
            o.push('\u{200A}');
        }
        o.push(c);
    }
    o
}
pub fn mono(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(FontId::new(size, fam(MONO_MEDIUM)))
}
pub fn display(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(FontId::new(size, fam(SEMIBOLD)))
}
pub fn light(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(FontId::new(size, fam(LIGHT)))
}
pub fn icon_text(i: &str, size: f32, color: Color32) -> RichText {
    RichText::new(i).font(FontId::new(size, FontFamily::Proportional)).color(color)
}

pub fn health_color(h: Option<u8>) -> Color32 {
    match h {
        Some(h) if h >= 75 => GOOD,
        Some(h) if h >= 40 => WARN,
        Some(_) => CRIT,
        None => MUTED,
    }
}

// ------------------------------------------------------------------------------------------------ canvas

/// Static ambient glows behind everything: cyan top-left, violet bottom-right.
pub fn paint_canvas(ctx: &egui::Context) {
    let rect = ctx.content_rect();
    let p = ctx.layer_painter(egui::LayerId::background());
    p.rect_filled(rect, CornerRadius::ZERO, CANVAS);
    radial(&p, rect.left_top() + egui::vec2(rect.width() * 0.18, -40.0), rect.width() * 0.55, alpha(ACCENT, 0.10));
    radial(&p, rect.right_bottom() + egui::vec2(-rect.width() * 0.10, 60.0), rect.width() * 0.50, alpha(VIOLET, 0.08));
}

fn radial(p: &egui::Painter, c: Pos2, r: f32, color: Color32) {
    let mut m = Mesh::default();
    let n = 64;
    m.colored_vertex(c, color);
    for i in 0..=n {
        let a = i as f32 / n as f32 * TAU;
        m.colored_vertex(c + egui::vec2(a.cos(), a.sin()) * r, Color32::TRANSPARENT);
    }
    for i in 0..n {
        m.add_triangle(0, i + 1, i + 2);
    }
    p.add(Shape::mesh(m));
}

// ------------------------------------------------------------------------------------------------ surfaces

/// Double-bezel card: outer shell (translucent, hairline, radius 18) around an inner core (radius 14) with a top
/// highlight line. `accent` tints the shell hairline (used for selection and state).
pub fn bezel<R>(ui: &mut Ui, accent: Option<Color32>, pad: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let shell_stroke = accent.map(|c| Stroke::new(1.0, alpha(c, 0.55))).unwrap_or(Stroke::new(1.0, HAIRLINE));
    egui::Frame::new()
        .fill(SHELL)
        .stroke(shell_stroke)
        .corner_radius(CornerRadius::same(18))
        .inner_margin(egui::Margin::same(5))
        .show(ui, |ui| {
            let r = egui::Frame::new()
                .fill(CORE)
                .corner_radius(CornerRadius::same(14))
                .inner_margin(egui::Margin::same(pad as i8))
                .show(ui, |ui| {
                    // Fill the slot: frames otherwise shrink to their content.
                    ui.set_width(ui.available_width());
                    add(ui)
                });
            let rr = r.response.rect;
            ui.painter().line_segment(
                [rr.left_top() + egui::vec2(16.0, 0.5), rr.right_top() + egui::vec2(-16.0, 0.5)],
                Stroke::new(1.0, HIGHLIGHT),
            );
            r.inner
        })
        .inner
}

/// Small rounded pill with an optional leading icon.
pub fn pill(ui: &mut Ui, icon: Option<&str>, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(alpha(color, 0.10))
        .stroke(Stroke::new(1.0, alpha(color, 0.30)))
        .corner_radius(CornerRadius::same(255))
        .inner_margin(egui::Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            ui.horizontal(|ui| {
                if let Some(i) = icon {
                    ui.label(icon_text(i, 12.0, color));
                }
                ui.label(RichText::new(text).font(FontId::new(11.0, fam(MEDIUM))).color(color));
            });
        });
}

/// Pill button with a nested circular icon well ("button-in-button"). Returns the click response.
pub fn action(ui: &mut Ui, label: &str, icon: &str, primary: bool, enabled: bool) -> egui::Response {
    let font = FontId::new(13.0, fam(MEDIUM));
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, TEXT);
    let size = egui::vec2(galley.size().x + 18.0 + 34.0 + 6.0, 36.0);
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let hover = enabled && resp.hovered();
    let press = enabled && resp.is_pointer_button_down_on();
    let k = ui.ctx().animate_bool_with_time(resp.id, hover, 0.18);
    let rect = if press { rect.shrink(0.8) } else { rect };
    let p = ui.painter();
    let (fill, stroke, text) = if !enabled {
        (CORE_HI, HAIRLINE, MUTED)
    } else if primary {
        (alpha(ACCENT, 0.16 + 0.08 * k), alpha(ACCENT, 0.45 + 0.3 * k), TEXT)
    } else {
        (Color32::from_rgb(0x12, 0x16, 0x1E), alpha(TEXT, 0.10 + 0.12 * k), TEXT)
    };
    p.rect(rect, CornerRadius::same(255), fill, Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
    p.galley(rect.left_center() + egui::vec2(18.0, -galley.size().y / 2.0), galley, text);
    let well = Rect::from_center_size(rect.right_center() + egui::vec2(-20.0 + 1.5 * k, -k), egui::vec2(26.0, 26.0) * (1.0 + 0.05 * k));
    let well_fill = if primary && enabled { alpha(ACCENT, 0.30) } else { Color32::from_rgba_premultiplied(18, 20, 24, 30) };
    p.circle_filled(well.center(), well.width() / 2.0, well_fill);
    p.text(well.center(), egui::Align2::CENTER_CENTER, icon, FontId::new(14.0, FontFamily::Proportional), if enabled { TEXT } else { MUTED });
    if hover {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp
}

// ------------------------------------------------------------------------------------------------ data viz

/// Ring gauge. `frac` 0..1 is drawn as an arc from 12 o'clock clockwise with a soft glow under the stroke.
pub fn ring(ui: &mut Ui, diameter: f32, thickness: f32, frac: f32, color: Color32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::hover());
    paint_ring(ui.painter(), rect.center(), diameter / 2.0 - thickness, thickness, frac, color);
    rect
}

pub fn paint_ring(p: &egui::Painter, c: Pos2, r: f32, thickness: f32, frac: f32, color: Color32) {
    p.circle_stroke(c, r, Stroke::new(thickness, TRACK));
    let frac = frac.clamp(0.0, 1.0);
    if frac <= 0.0 {
        return;
    }
    let pts = arc_points(c, r, -PI / 2.0, -PI / 2.0 + TAU * frac);
    p.add(Shape::line(pts.clone(), Stroke::new(thickness + 8.0, alpha(color, 0.07))));
    p.add(Shape::line(pts, Stroke::new(thickness, color)));
    let end = -PI / 2.0 + TAU * frac;
    p.circle_filled(c + egui::vec2(end.cos(), end.sin()) * r, thickness / 2.0, color);
    p.circle_filled(c + egui::vec2(0.0, -r), thickness / 2.0, color);
}

/// Half-circle gauge (speedometer style) from 180° to 360°.
pub fn paint_arc_gauge(p: &egui::Painter, c: Pos2, r: f32, thickness: f32, frac: f32, color: Color32, marks: &[(f32, Color32)]) {
    p.add(Shape::line(arc_points(c, r, PI, TAU), Stroke::new(thickness, TRACK)));
    let f = frac.clamp(0.0, 1.0);
    if f > 0.0 {
        let pts = arc_points(c, r, PI, PI + PI * f);
        p.add(Shape::line(pts.clone(), Stroke::new(thickness + 8.0, alpha(color, 0.07))));
        p.add(Shape::line(pts, Stroke::new(thickness, color)));
    }
    for (m, col) in marks {
        let a = PI + PI * m.clamp(0.0, 1.0);
        let d = egui::vec2(a.cos(), a.sin());
        p.line_segment([c + d * (r - thickness), c + d * (r + thickness)], Stroke::new(2.0, *col));
    }
}

fn arc_points(c: Pos2, r: f32, a0: f32, a1: f32) -> Vec<Pos2> {
    let n = (((a1 - a0).abs() / TAU) * 120.0).ceil().max(2.0) as usize;
    (0..=n).map(|i| {
        let a = a0 + (a1 - a0) * i as f32 / n as f32;
        c + egui::vec2(a.cos(), a.sin()) * r
    }).collect()
}

/// Thin horizontal meter.
pub fn meter(ui: &mut Ui, frac: f32, color: Color32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(255), TRACK);
    let mut fill = rect;
    fill.set_width((rect.width() * frac.clamp(0.0, 1.0)).max(if frac > 0.0 { height } else { 0.0 }));
    p.rect_filled(fill, CornerRadius::same(255), color);
}

/// Area chart with a vertical gradient fill under the line.
pub fn area_chart(p: &egui::Painter, rect: Rect, values: &[f32], max: f32, color: Color32) {
    if values.len() < 2 || max <= 0.0 {
        return;
    }
    let n = values.len() as f32 - 1.0;
    let pt = |i: usize, v: f32| egui::pos2(rect.left() + rect.width() * i as f32 / n, rect.bottom() - rect.height() * (v / max).clamp(0.0, 1.0));
    let mut m = Mesh::default();
    for (i, v) in values.iter().enumerate() {
        let top = pt(i, *v);
        m.colored_vertex(top, alpha(color, 0.28));
        m.colored_vertex(egui::pos2(top.x, rect.bottom()), Color32::TRANSPARENT);
    }
    for i in 0..values.len() as u32 - 1 {
        let b = i * 2;
        m.add_triangle(b, b + 1, b + 2);
        m.add_triangle(b + 1, b + 2, b + 3);
    }
    p.add(Shape::mesh(m));
    let line: Vec<Pos2> = values.iter().enumerate().map(|(i, v)| pt(i, *v)).collect();
    p.add(Shape::line(line, Stroke::new(1.6, color)));
}

/// Faint horizontal grid lines inside a chart rect.
pub fn grid_lines(p: &egui::Painter, rect: Rect, rows: usize) {
    for i in 1..rows {
        let y = rect.top() + rect.height() * i as f32 / rows as f32;
        p.line_segment([egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)], Stroke::new(1.0, Color32::from_rgba_premultiplied(10, 11, 13, 10)));
    }
}

/// Latency bucket colors for the surface map (fast → slow → unreadable).
pub const BUCKET_COLORS: [Color32; 6] = [
    Color32::from_rgb(0x1E, 0x7A, 0x5C),
    Color32::from_rgb(0x34, 0xD3, 0x99),
    Color32::from_rgb(0xC9, 0xD8, 0x4A),
    Color32::from_rgb(0xF5, 0xB0, 0x41),
    Color32::from_rgb(0xF7, 0x7B, 0x4D),
    Color32::from_rgb(0xFB, 0x60, 0x7A),
];

/// Ease-out with a soft landing (approximates cubic-bezier(0.32, 0.72, 0, 1)).
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(4)
}
