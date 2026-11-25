//! Disk Vanguard design system: "precision instrument".
//!
//! * Canvas and surfaces: one cool-neutral grey family, flat fills, 1 px hairlines. No glows, no nested cards.
//! * Radius scale: 8 px panels, 6 px controls, 4 px tags, 2 px meters.
//! * Type: Geist for UI text, Geist Mono for every number. Sentence-case labels; small caps only for table headers.
//! * Colour: one desaturated cyan accent (with a lighter tone of the same hue); green / amber / red for state only.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Mesh, Pos2, Rect, RichText, Sense, Shape, Stroke,
    TextStyle, Ui,
};
use std::sync::Arc;

// ------------------------------------------------------------------------------------------------ palette

/// Window background.
pub const CANVAS: Color32 = Color32::from_rgb(0x0B, 0x0C, 0x0E);
/// Sidebar and bars: a half step above the canvas.
pub const RAIL: Color32 = Color32::from_rgb(0x0E, 0x10, 0x13);
/// Panels.
pub const CORE: Color32 = Color32::from_rgb(0x12, 0x14, 0x18);
/// Hovered or selected rows, inputs, secondary buttons.
pub const CORE_HI: Color32 = Color32::from_rgb(0x19, 0x1C, 0x21);
/// Meter and gauge tracks.
pub const TRACK: Color32 = Color32::from_rgb(0x22, 0x26, 0x2C);
/// Hairline borders and dividers.
pub const HAIRLINE: Color32 = Color32::from_rgb(0x23, 0x27, 0x2D);
pub const TEXT: Color32 = Color32::from_rgb(0xE8, 0xEA, 0xED);
pub const TEXT_2: Color32 = Color32::from_rgb(0xA4, 0xAA, 0xB3);
pub const MUTED: Color32 = Color32::from_rgb(0x6D, 0x74, 0x7E);
/// The single interaction / information accent.
pub const ACCENT: Color32 = Color32::from_rgb(0x4C, 0xB4, 0xDB);
/// A lighter tone of the accent hue, for a second data series (e.g. writes next to reads).
pub const ACCENT_2: Color32 = Color32::from_rgb(0x9A, 0xD3, 0xE8);
pub const GOOD: Color32 = Color32::from_rgb(0x3E, 0xC2, 0x8F);
pub const WARN: Color32 = Color32::from_rgb(0xE2, 0xA5, 0x3B);
pub const CRIT: Color32 = Color32::from_rgb(0xE8, 0x5A, 0x6E);

pub fn alpha(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(a)
}

// ------------------------------------------------------------------------------------------------ icons (Phosphor Light)

#[allow(dead_code)] // the full icon palette, not every glyph is in use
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
    v.extreme_bg_color = RAIL;
    v.faint_bg_color = CORE_HI;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = alpha(ACCENT, 0.30);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.window_stroke = Stroke::new(1.0, HAIRLINE);
    v.window_corner_radius = CornerRadius::same(10);
    v.window_shadow = egui::epaint::Shadow { offset: [0, 12], blur: 32, spread: 0, color: Color32::from_black_alpha(110) };
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(6);
        w.bg_stroke = Stroke::new(1.0, HAIRLINE);
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, HAIRLINE);
    v.widgets.inactive.weak_bg_fill = CORE_HI;
    v.widgets.inactive.bg_fill = CORE_HI;
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x20, 0x24, 0x2A);
    v.widgets.hovered.bg_fill = Color32::from_rgb(0x20, 0x24, 0x2A);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, alpha(ACCENT, 0.5));
    v.widgets.active.weak_bg_fill = alpha(ACCENT, 0.25);
    v.widgets.active.bg_fill = alpha(ACCENT, 0.25);
    ctx.set_visuals(v);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size.y = 28.0;
        s.spacing.scroll.floating = true;
        s.text_styles = [
            (TextStyle::Heading, FontId::new(22.0, fam(SEMIBOLD))),
            (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
            (TextStyle::Button, FontId::new(12.5, fam(MEDIUM))),
            (TextStyle::Small, FontId::new(11.0, FontFamily::Proportional)),
        ]
        .into();
    });
}

// ------------------------------------------------------------------------------------------------ text helpers

/// Section label in sentence case (panel titles, field labels).
pub fn eyebrow(text: &str) -> RichText {
    RichText::new(text).font(FontId::new(12.0, fam(MEDIUM))).color(TEXT_2)
}
/// Small-caps label with tracking, reserved for table headers and fleet group names.
pub fn caps(text: &str) -> RichText {
    RichText::new(spaced(&text.to_uppercase())).font(FontId::new(10.0, fam(MEDIUM))).color(MUTED)
}
/// Letter-spacing (egui has no tracking; hair spaces between letters approximate 0.12em).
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

/// Flat window background.
pub fn paint_canvas(ctx: &egui::Context) {
    let rect = ctx.content_rect();
    ctx.layer_painter(egui::LayerId::background()).rect_filled(rect, CornerRadius::ZERO, CANVAS);
}

// ------------------------------------------------------------------------------------------------ surfaces

/// Panel: one flat surface with a hairline border and 8 px radius. `accent` tints the border (state or selection).
/// The panel fills the width of its slot.
pub fn bezel<R>(ui: &mut Ui, accent: Option<Color32>, pad: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let stroke = accent.map(|c| Stroke::new(1.0, alpha(c, 0.55))).unwrap_or(Stroke::new(1.0, HAIRLINE));
    egui::Frame::new()
        .fill(CORE)
        .stroke(stroke)
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(pad.min(18.0) as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Panel with a title row (sentence case) and an optional right-aligned slot for tags or actions.
pub fn panel<R>(ui: &mut Ui, title: &str, right: impl FnOnce(&mut Ui), add: impl FnOnce(&mut Ui) -> R) -> R {
    bezel(ui, None, 16.0, |ui| {
        // Fixed-height title row, so panels with and without tags or buttons line up.
        let (row, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), Sense::hover());
        let mut title_ui = ui.new_child(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::left_to_right(egui::Align::Center)));
        title_ui.label(eyebrow(title));
        title_ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
        ui.add_space(6.0);
        ui.spacing_mut().item_spacing.y = 4.0;
        add(ui)
    })
}

/// 1 px horizontal divider across the available width.
pub fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, HAIRLINE);
}

/// Square-cornered status tag with an optional leading icon.
pub fn pill(ui: &mut Ui, icon: Option<&str>, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(alpha(color, 0.13))
        .corner_radius(CornerRadius::same(4))
        .inner_margin(egui::Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.horizontal(|ui| {
                if let Some(i) = icon {
                    ui.label(icon_text(i, 11.5, color));
                }
                ui.label(RichText::new(text).font(FontId::new(11.0, fam(MEDIUM))).color(color));
            });
        });
}

/// Compact button: leading icon and label, 28 px tall, 6 px radius. Primary is a solid accent fill. Hover lightens,
/// press nudges down 1 px. Returns the click response.
pub fn action(ui: &mut Ui, label: &str, icon: &str, primary: bool, enabled: bool) -> egui::Response {
    let font = FontId::new(12.5, fam(MEDIUM));
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, TEXT);
    let size = egui::vec2(galley.size().x + 12.0 + 16.0 + 6.0 + 12.0, 28.0);
    let (rect, resp) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let hover = enabled && resp.hovered();
    let press = enabled && resp.is_pointer_button_down_on();
    let k = ui.ctx().animate_bool_with_time(resp.id, hover, 0.12);
    let rect = if press { rect.translate(egui::vec2(0.0, 1.0)) } else { rect };
    let p = ui.painter();
    let (fill, stroke, text) = if !enabled {
        (CORE, HAIRLINE, MUTED)
    } else if primary {
        (lerp(ACCENT, Color32::WHITE, 0.10 * k), Color32::TRANSPARENT, Color32::from_rgb(0x06, 0x14, 0x1A))
    } else {
        (lerp(CORE_HI, Color32::from_rgb(0x26, 0x2B, 0x32), k), lerp(HAIRLINE, alpha(ACCENT, 0.6), k), TEXT)
    };
    p.rect(rect, CornerRadius::same(6), fill, Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
    p.text(rect.left_center() + egui::vec2(12.0 + 8.0, 0.0), egui::Align2::CENTER_CENTER, icon, FontId::new(14.0, FontFamily::Proportional), text);
    p.galley(rect.left_center() + egui::vec2(12.0 + 16.0 + 6.0, -galley.size().y / 2.0), galley, text);
    if hover {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if resp.has_focus() {
        p.rect_stroke(rect.expand(2.0), CornerRadius::same(8), Stroke::new(1.0, ACCENT), egui::StrokeKind::Outside);
    }
    resp
}

fn lerp(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let m = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_premultiplied(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()), m(a.a(), b.a()))
}

// ------------------------------------------------------------------------------------------------ data viz

/// Thin horizontal meter, 2 px radius.
pub fn meter(ui: &mut Ui, frac: f32, color: Color32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::hover());
    paint_meter(ui.painter(), rect, frac, color);
}

pub fn paint_meter(p: &egui::Painter, rect: Rect, frac: f32, color: Color32) {
    p.rect_filled(rect, CornerRadius::same(2), TRACK);
    let mut fill = rect;
    fill.set_width(rect.width() * frac.clamp(0.0, 1.0));
    if fill.width() > 0.5 {
        p.rect_filled(fill, CornerRadius::same(2), color);
    }
}

/// Segmented gauge: `segments` blocks, filled up to `frac`, partial last block drawn proportionally.
pub fn segments(ui: &mut Ui, frac: f32, color: Color32, segments: usize, height: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::hover());
    let p = ui.painter();
    let gap = 3.0;
    let w = (rect.width() - gap * (segments as f32 - 1.0)) / segments as f32;
    let filled = frac.clamp(0.0, 1.0) * segments as f32;
    for i in 0..segments {
        let r = Rect::from_min_size(rect.min + egui::vec2(i as f32 * (w + gap), 0.0), egui::vec2(w, height));
        p.rect_filled(r, CornerRadius::same(1), TRACK);
        let part = (filled - i as f32).clamp(0.0, 1.0);
        if part > 0.0 {
            let mut f = r;
            f.set_width(w * part);
            p.rect_filled(f, CornerRadius::same(1), color);
        }
    }
}

/// Linear scale from 0 to `max` with the current value as a filled bar plus marker, and labelled threshold ticks
/// below it. Used for temperature against the drive's warning and critical limits.
pub fn scale(ui: &mut Ui, value: Option<f32>, max: f32, color: Color32, ticks: &[(f32, Color32, String)]) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 30.0), Sense::hover());
    let p = ui.painter();
    let bar = Rect::from_min_size(rect.min + egui::vec2(0.0, 4.0), egui::vec2(rect.width(), 6.0));
    let x = |v: f32| bar.left() + bar.width() * (v / max.max(1.0)).clamp(0.0, 1.0);
    p.rect_filled(bar, CornerRadius::same(2), TRACK);
    if let Some(v) = value {
        let mut f = bar;
        f.set_right(x(v));
        p.rect_filled(f, CornerRadius::same(2), alpha(color, 0.55));
        p.rect_filled(Rect::from_center_size(egui::pos2(x(v), bar.center().y), egui::vec2(3.0, 14.0)), CornerRadius::same(1), color);
    }
    let font = FontId::new(10.5, FontFamily::Monospace);
    let mut last_right = f32::NEG_INFINITY;
    for (v, c, label) in ticks {
        let tx = x(*v);
        p.line_segment([egui::pos2(tx, bar.top() - 2.0), egui::pos2(tx, bar.bottom() + 3.0)], Stroke::new(1.0, *c));
        let g = p.layout_no_wrap(label.clone(), font.clone(), *c);
        // Labels that would overlap the previous one are merged into it.
        let left = (tx - g.size().x / 2.0).min(rect.right() - g.size().x);
        if left > last_right + 4.0 {
            last_right = left + g.size().x;
            p.galley(egui::pos2(left, bar.bottom() + 5.0), g, *c);
        }
    }
}

/// Area chart with a soft vertical fill under the line.
pub fn area_chart(p: &egui::Painter, rect: Rect, values: &[f32], max: f32, color: Color32) {
    if values.len() < 2 || max <= 0.0 {
        return;
    }
    let n = values.len() as f32 - 1.0;
    let pt = |i: usize, v: f32| egui::pos2(rect.left() + rect.width() * i as f32 / n, rect.bottom() - rect.height() * (v / max).clamp(0.0, 1.0));
    let mut m = Mesh::default();
    for (i, v) in values.iter().enumerate() {
        let top = pt(i, *v);
        m.colored_vertex(top, alpha(color, 0.18));
        m.colored_vertex(egui::pos2(top.x, rect.bottom()), Color32::TRANSPARENT);
    }
    for i in 0..values.len() as u32 - 1 {
        let b = i * 2;
        m.add_triangle(b, b + 1, b + 2);
        m.add_triangle(b + 1, b + 2, b + 3);
    }
    p.add(Shape::mesh(m));
    let line: Vec<Pos2> = values.iter().enumerate().map(|(i, v)| pt(i, *v)).collect();
    p.add(Shape::line(line, Stroke::new(1.5, color)));
}

/// Faint horizontal grid lines inside a chart rect.
pub fn grid_lines(p: &egui::Painter, rect: Rect, rows: usize) {
    for i in 1..rows {
        let y = (rect.top() + rect.height() * i as f32 / rows as f32).round() + 0.5;
        p.line_segment([egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)], Stroke::new(1.0, alpha(HAIRLINE, 0.8)));
    }
}

/// Latency bucket colours for the surface map (fast → slow → unreadable).
pub const BUCKET_COLORS: [Color32; 6] = [
    Color32::from_rgb(0x1F, 0x6E, 0x55),
    Color32::from_rgb(0x3E, 0xC2, 0x8F),
    Color32::from_rgb(0xB9, 0xC9, 0x4E),
    Color32::from_rgb(0xE2, 0xA5, 0x3B),
    Color32::from_rgb(0xE8, 0x7A, 0x4C),
    Color32::from_rgb(0xE8, 0x5A, 0x6E),
];

/// Ease-out with a soft landing.
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(4)
}
