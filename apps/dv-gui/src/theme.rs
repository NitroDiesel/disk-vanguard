//! Disk Vanguard look: a classic, dense Windows-utility layout (menu, toolbar, disk cards on the left, tabbed pages on
//! the right, status bar) with two flat palettes, light (default) and dark.
//!
//! * Every colour is a solid value from the active [`Palette`]; there are no translucent overlays, glows or gradients.
//! * Radii: 3 px controls and bars, 2 px panels. Borders are 1 px.
//! * Type: Geist for text, Geist Mono for numbers; Phosphor Light icons.

use egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Mesh, Pos2, Rect, RichText, Sense, Shape, Stroke,
    TextStyle, Ui,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

// ------------------------------------------------------------------------------------------------ palette

/// One complete colour set. Status colours are tuned per palette for contrast.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// Window background (behind panels, menu, toolbar).
    pub window: Color32,
    /// Content panels and cards.
    pub panel: Color32,
    /// Alternate rows, input fields, card hover.
    pub panel_alt: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text2: Color32,
    pub muted: Color32,
    pub accent: Color32,
    /// Selected card / row fill and border.
    pub sel: Color32,
    pub sel_border: Color32,
    /// Empty part of a bar.
    pub track: Color32,
    /// Status colours of bars and tags.
    pub good: Color32,
    pub warn: Color32,
    pub crit: Color32,
    /// The same status colours for text and icons, which need more contrast with the background than a bar.
    pub good_text: Color32,
    pub warn_text: Color32,
    pub crit_text: Color32,
    /// Explanation box on the Overview page: yellow (warning or unknown), green (good) and red (critical).
    pub note: Color32,
    pub note_border: Color32,
    pub note_good: Color32,
    pub note_good_border: Color32,
    pub note_crit: Color32,
    pub note_crit_border: Color32,
}

pub const LIGHT: Palette = Palette {
    window: Color32::from_rgb(0xF0, 0xF0, 0xF0),
    panel: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    panel_alt: Color32::from_rgb(0xF6, 0xF7, 0xF9),
    border: Color32::from_rgb(0xC8, 0xCC, 0xD1),
    text: Color32::from_rgb(0x1A, 0x1A, 0x1A),
    text2: Color32::from_rgb(0x3F, 0x45, 0x4D),
    muted: Color32::from_rgb(0x5F, 0x65, 0x6D),
    accent: Color32::from_rgb(0x00, 0x67, 0xC0),
    sel: Color32::from_rgb(0xCC, 0xE4, 0xF7),
    sel_border: Color32::from_rgb(0x7E, 0xB4, 0xEA),
    track: Color32::from_rgb(0xE4, 0xE6, 0xEA),
    good: Color32::from_rgb(0x4C, 0xB8, 0x4C),
    warn: Color32::from_rgb(0xE8, 0xC2, 0x2A),
    crit: Color32::from_rgb(0xE0, 0x4F, 0x4F),
    good_text: Color32::from_rgb(0x1F, 0x7A, 0x2E),
    warn_text: Color32::from_rgb(0x8A, 0x5A, 0x00),
    crit_text: Color32::from_rgb(0xB3, 0x26, 0x1E),
    note: Color32::from_rgb(0xFF, 0xFD, 0xE7),
    note_border: Color32::from_rgb(0xE3, 0xDB, 0x9A),
    note_good: Color32::from_rgb(0xE9, 0xF7, 0xE6),
    note_good_border: Color32::from_rgb(0xA9, 0xD8, 0xA2),
    note_crit: Color32::from_rgb(0xFC, 0xE8, 0xE8),
    note_crit_border: Color32::from_rgb(0xE8, 0xA5, 0xA5),
};

pub const DARK: Palette = Palette {
    window: Color32::from_rgb(0x1F, 0x1F, 0x1F),
    panel: Color32::from_rgb(0x2A, 0x2A, 0x2A),
    panel_alt: Color32::from_rgb(0x31, 0x31, 0x31),
    border: Color32::from_rgb(0x44, 0x44, 0x44),
    text: Color32::from_rgb(0xE8, 0xE8, 0xE8),
    text2: Color32::from_rgb(0xBF, 0xBF, 0xBF),
    muted: Color32::from_rgb(0xA3, 0xA3, 0xA3),
    accent: Color32::from_rgb(0x4C, 0xA6, 0xF2),
    sel: Color32::from_rgb(0x26, 0x4F, 0x78),
    sel_border: Color32::from_rgb(0x3D, 0x7B, 0xB8),
    track: Color32::from_rgb(0x3A, 0x3A, 0x3A),
    good: Color32::from_rgb(0x4C, 0xAF, 0x50),
    warn: Color32::from_rgb(0xD9, 0xAE, 0x2E),
    crit: Color32::from_rgb(0xD9, 0x53, 0x4F),
    good_text: Color32::from_rgb(0x6C, 0xC8, 0x70),
    warn_text: Color32::from_rgb(0xE3, 0xBD, 0x4A),
    crit_text: Color32::from_rgb(0xF2, 0x8B, 0x87),
    note: Color32::from_rgb(0x36, 0x33, 0x22),
    note_border: Color32::from_rgb(0x5E, 0x57, 0x33),
    note_good: Color32::from_rgb(0x1F, 0x33, 0x22),
    note_good_border: Color32::from_rgb(0x34, 0x5E, 0x3A),
    note_crit: Color32::from_rgb(0x3A, 0x22, 0x22),
    note_crit_border: Color32::from_rgb(0x6E, 0x34, 0x34),
};

#[cfg(not(test))]
static DARK_MODE: AtomicBool = AtomicBool::new(false);
// Tests run side by side in one process, so each thread has its own theme.
#[cfg(test)]
thread_local!(static DARK_MODE: AtomicBool = const { AtomicBool::new(false) });

/// The active palette.
pub fn p() -> &'static Palette {
    if is_dark() { &DARK } else { &LIGHT }
}

#[cfg(not(test))]
pub fn is_dark() -> bool {
    DARK_MODE.load(Ordering::Relaxed)
}

#[cfg(test)]
pub fn is_dark() -> bool {
    DARK_MODE.with(|d| d.load(Ordering::Relaxed))
}

/// Switches palettes and rebuilds the widget visuals.
pub fn set_dark(ctx: &egui::Context, dark: bool) {
    #[cfg(not(test))]
    DARK_MODE.store(dark, Ordering::Relaxed);
    #[cfg(test)]
    DARK_MODE.with(|d| d.store(dark, Ordering::Relaxed));
    // Keep native widgets on the same palette even when the OS reports a different theme on the first frame.
    ctx.set_theme(if dark { egui::Theme::Dark } else { egui::Theme::Light });
    visuals(ctx);
}

// ------------------------------------------------------------------------------------------------ icons (Phosphor Light)

#[allow(dead_code)] // the icon palette; not every glyph is in use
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
pub const LIGHT_W: &str = "geist-light";
pub const MONO_MEDIUM: &str = "geist-mono-medium";

pub fn fam(name: &'static str) -> FontFamily {
    FontFamily::Name(name.into())
}

/// The app's fonts only: Geist, Geist Mono and Phosphor icons. egui's built-in fonts are not loaded, which keeps
/// them out of memory; `fonts_cover_every_character_the_ui_uses` checks nothing falls back to them.
fn font_definitions() -> FontDefinitions {
    let mut f = FontDefinitions { font_data: Default::default(), families: Default::default() };
    let add = |f: &mut FontDefinitions, name: &str, bytes: &'static [u8]| {
        f.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
    };
    add(&mut f, "geist", include_bytes!("../assets/fonts/Geist-Regular.ttf"));
    add(&mut f, MEDIUM, include_bytes!("../assets/fonts/Geist-Medium.ttf"));
    add(&mut f, SEMIBOLD, include_bytes!("../assets/fonts/Geist-SemiBold.ttf"));
    add(&mut f, LIGHT_W, include_bytes!("../assets/fonts/Geist-Light.ttf"));
    add(&mut f, "geist-mono", include_bytes!("../assets/fonts/GeistMono-Regular.ttf"));
    add(&mut f, MONO_MEDIUM, include_bytes!("../assets/fonts/GeistMono-Medium.ttf"));
    add(&mut f, "phosphor", include_bytes!("../assets/fonts/Phosphor-Light.ttf"));
    let prop = f.families.entry(FontFamily::Proportional).or_default();
    prop.insert(0, "geist".into());
    prop.insert(1, "phosphor".into());
    let mono = f.families.entry(FontFamily::Monospace).or_default();
    mono.insert(0, "geist-mono".into());
    mono.insert(1, "phosphor".into());
    for name in [MEDIUM, SEMIBOLD, LIGHT_W, MONO_MEDIUM] {
        f.families.insert(FontFamily::Name(name.into()), vec![name.into(), "phosphor".into(), "geist".into()]);
    }
    f
}

fn install_fonts(ctx: &egui::Context) {
    ctx.set_fonts(font_definitions());
}

/// Installs fonts and the visuals for `dark`.
pub fn apply(ctx: &egui::Context, dark: bool) {
    install_fonts(ctx);
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(6.0, 4.0);
        s.spacing.button_padding = egui::vec2(10.0, 4.0);
        s.spacing.interact_size.y = 24.0;
        s.spacing.menu_margin = egui::Margin::same(4);
        s.spacing.scroll.floating = true;
        s.text_styles = [
            (TextStyle::Heading, FontId::new(18.0, fam(SEMIBOLD))),
            (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(12.5, FontFamily::Monospace)),
            (TextStyle::Button, FontId::new(13.0, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(11.0, FontFamily::Proportional)),
        ]
        .into();
    });
    set_dark(ctx, dark);
}

fn visuals(ctx: &egui::Context) {
    let c = p();
    let mut v = if is_dark() { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = c.window;
    v.window_fill = c.panel;
    v.extreme_bg_color = c.panel;
    v.faint_bg_color = c.panel_alt;
    v.code_bg_color = c.panel_alt;
    v.override_text_color = Some(c.text);
    v.selection.bg_fill = c.sel;
    v.selection.stroke = Stroke::new(1.0, c.accent);
    v.hyperlink_color = c.accent;
    v.window_stroke = Stroke::new(1.0, c.border);
    v.window_corner_radius = CornerRadius::same(4);
    v.menu_corner_radius = CornerRadius::same(3);
    v.window_shadow = egui::epaint::Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(if is_dark() { 120 } else { 40 }) };
    v.popup_shadow = egui::epaint::Shadow { offset: [0, 2], blur: 8, spread: 0, color: Color32::from_black_alpha(if is_dark() { 100 } else { 30 }) };
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = CornerRadius::same(3);
    }
    v.widgets.noninteractive.bg_fill = c.panel;
    v.widgets.noninteractive.weak_bg_fill = c.panel;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, c.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, c.text);
    v.widgets.inactive.bg_fill = c.panel;
    v.widgets.inactive.weak_bg_fill = c.panel;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, c.border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, c.text);
    v.widgets.hovered.bg_fill = c.sel;
    v.widgets.hovered.weak_bg_fill = c.sel;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, c.sel_border);
    v.widgets.hovered.fg_stroke = Stroke::new(1.0, c.text);
    v.widgets.active.bg_fill = c.sel_border;
    v.widgets.active.weak_bg_fill = c.sel_border;
    v.widgets.active.bg_stroke = Stroke::new(1.0, c.accent);
    v.widgets.active.fg_stroke = Stroke::new(1.0, c.text);
    v.widgets.open.weak_bg_fill = c.sel;
    v.widgets.open.bg_stroke = Stroke::new(1.0, c.sel_border);
    ctx.set_visuals(v);
}

// ------------------------------------------------------------------------------------------------ text helpers

pub fn mono(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(FontId::new(size, fam(MONO_MEDIUM)))
}
pub fn bold(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(FontId::new(size, fam(SEMIBOLD)))
}
pub fn medium(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(FontId::new(size, fam(MEDIUM)))
}
pub fn icon_text(i: &str, size: f32, color: Color32) -> RichText {
    RichText::new(i).font(FontId::new(size, FontFamily::Proportional)).color(color)
}
pub fn small(s: impl Into<String>, c: Color32) -> RichText {
    RichText::new(s).font(FontId::new(11.5, FontFamily::Proportional)).color(c)
}

/// Status colour for a health percentage (bands: ≥ 75 good, ≥ 40 warning, below that critical).
pub fn health_color(h: Option<u8>) -> Color32 {
    match h {
        Some(h) if h >= 75 => p().good,
        Some(h) if h >= 40 => p().warn,
        Some(_) => p().crit,
        None => p().muted,
    }
}

/// The text and icon variant of a status colour; any other colour is returned as it is.
pub fn text_of(status: Color32) -> Color32 {
    let c = p();
    [(c.good, c.good_text), (c.warn, c.warn_text), (c.crit, c.crit_text)].iter().find(|(fill, _)| *fill == status).map_or(status, |(_, text)| *text)
}

/// Contrast ratio of two opaque colours as WCAG 2 defines it (1 to 21).
fn contrast(a: Color32, b: Color32) -> f32 {
    let luminance = |c: Color32| {
        let [r, g, b, _] = egui::Rgba::from(c).to_array();
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Dark or white text for a coloured fill, whichever is easier to read on it.
pub fn on_fill(fill: Color32) -> Color32 {
    let dark = Color32::from_rgb(0x10, 0x10, 0x10);
    if contrast(dark, fill) >= contrast(Color32::WHITE, fill) { dark } else { Color32::WHITE }
}

// ------------------------------------------------------------------------------------------------ surfaces

/// Bordered panel filling its slot (white in light mode).
pub fn panel<R>(ui: &mut Ui, pad: i8, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(p().panel)
        .stroke(Stroke::new(1.0, p().border))
        .corner_radius(CornerRadius::same(2))
        .inner_margin(egui::Margin::same(pad))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Titled group box: a bold caption, then the content in a bordered panel.
pub fn group<R>(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.label(medium(title, 12.5).color(p().text2));
    ui.add_space(2.0);
    panel(ui, 10, add)
}

/// 1 px horizontal divider.
pub fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, p().border);
}

/// How often [`busy`] moves.
const BUSY_STEP: std::time::Duration = std::time::Duration::from_millis(250);

/// Activity mark: three dots, one lit, moving four times a second. egui's own spinner asks for a new frame at once,
/// which keeps a CPU core busy for as long as a test runs and disturbs the benchmark being measured.
pub fn busy(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 12.0), Sense::hover());
    let lit = (ui.input(|i| i.time) / BUSY_STEP.as_secs_f64()) as u64 % 3;
    for k in 0..3u8 {
        let c = rect.left_center() + egui::vec2(3.0 + 6.0 * f32::from(k), 0.0);
        ui.painter().circle_filled(c, 2.0, if u64::from(k) == lit { p().accent } else { p().track });
    }
    ui.ctx().request_repaint_after(BUSY_STEP);
}

/// Small solid tag.
pub fn tag(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::new().fill(color).corner_radius(CornerRadius::same(3)).inner_margin(egui::Margin::symmetric(6, 1)).show(ui, |ui| {
        ui.label(RichText::new(text).font(FontId::new(11.0, fam(MEDIUM))).color(on_fill(color)));
    });
}

/// Push button with an optional leading icon, classic look (bordered, 24 px). `primary` uses the accent fill.
pub fn button(ui: &mut Ui, label: &str, icon: Option<&str>, primary: bool, enabled: bool) -> egui::Response {
    let text = match icon {
        Some(i) => format!("{i}  {label}"),
        None => label.to_owned(),
    };
    let mut b = egui::Button::new(RichText::new(text).color(if primary { on_fill(p().accent) } else { p().text })).min_size(egui::vec2(0.0, 24.0));
    if primary {
        b = b.fill(p().accent);
    }
    ui.add_enabled(enabled, b)
}

/// Toolbar icon button (28×28) with a tooltip.
pub fn tool(ui: &mut Ui, icon: &str, tip: &str, enabled: bool) -> egui::Response {
    let b = egui::Button::new(icon_text(icon, 17.0, if enabled { p().text } else { p().muted })).frame(false).min_size(egui::vec2(28.0, 28.0));
    ui.add_enabled(enabled, b).on_hover_text(tip)
}

// ------------------------------------------------------------------------------------------------ bars and charts

/// Solid status bar with the value drawn centred on it (the "Health: [ 92 % ]" bar on disk cards).
pub fn value_bar(ui: &mut Ui, w: f32, h: f32, frac: f32, color: Color32, text: &str) -> Rect {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h), Sense::hover());
    paint_value_bar(ui.painter(), rect, frac, color, text, (h * 0.62).clamp(10.0, 14.0));
    rect
}

pub fn paint_value_bar(pt: &egui::Painter, rect: Rect, frac: f32, color: Color32, text: &str, size: f32) {
    pt.rect_filled(rect, CornerRadius::same(2), p().track);
    let mut f = rect;
    f.set_width(rect.width() * frac.clamp(0.0, 1.0));
    if f.width() > 0.5 {
        pt.rect_filled(f, CornerRadius::same(2), color);
    }
    pt.rect_stroke(rect, CornerRadius::same(2), Stroke::new(1.0, p().border), egui::StrokeKind::Inside);
    // The label is drawn twice, clipped: dark or white over the filled part, normal text colour over the track, so it stays
    // readable wherever the fill edge crosses it.
    let font = FontId::new(size, fam(MONO_MEDIUM));
    let (on, off) = (f.intersect(rect), Rect::from_min_max(egui::pos2(f.right(), rect.top()), rect.max));
    pt.with_clip_rect(on).text(rect.center(), egui::Align2::CENTER_CENTER, text, font.clone(), on_fill(color));
    pt.with_clip_rect(off).text(rect.center(), egui::Align2::CENTER_CENTER, text, font, p().text);
}

/// Thin bar without text.
pub fn meter(ui: &mut Ui, frac: f32, color: Color32, height: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::hover());
    paint_meter(ui.painter(), rect, frac, color);
}

pub fn paint_meter(pt: &egui::Painter, rect: Rect, frac: f32, color: Color32) {
    pt.rect_filled(rect, CornerRadius::same(1), p().track);
    let mut fill = rect;
    fill.set_width(rect.width() * frac.clamp(0.0, 1.0));
    if fill.width() > 0.5 {
        pt.rect_filled(fill, CornerRadius::same(1), color);
    }
}

/// The samples worth drawing in `columns` columns: all of them if they fit, otherwise the first, last, lowest and
/// highest of each column, so that no peak is lost.
fn thin(values: &[f32], columns: usize) -> Vec<usize> {
    if values.len() <= columns.max(1) * 4 {
        return (0..values.len()).collect();
    }
    let mut keep = Vec::with_capacity(columns * 4);
    for c in 0..columns {
        let (from, to) = (c * values.len() / columns, (c + 1) * values.len() / columns);
        let by_value = |a: &usize, b: &usize| values[*a].total_cmp(&values[*b]);
        let mut column = [from, to - 1, (from..to).min_by(by_value).unwrap_or(from), (from..to).max_by(by_value).unwrap_or(from)];
        column.sort_unstable();
        keep.extend(column);
    }
    keep.dedup();
    keep
}

/// Line chart with point markers and value labels (health and temperature history). `labels` are x-axis texts.
pub fn line_chart(ui: &mut Ui, height: f32, values: &[f32], max: f32, color: Color32, labels: &[String]) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), height), Sense::hover());
    let pt = ui.painter();
    pt.rect_filled(rect, CornerRadius::ZERO, p().panel);
    let font = FontId::new(10.0, FontFamily::Monospace);
    let text = |s: String, c: Color32| pt.layout_no_wrap(s, font.clone(), c);
    let ticks: Vec<_> = (0..=4).map(|i| text(format!("{:.0}", max * i as f32 / 4.0), p().muted)).collect();
    let left = ticks.iter().map(|g| g.size().x).fold(18.0, f32::max) + 16.0;
    // Room above the plot for the label of a value at the top.
    let plot = Rect::from_min_max(rect.min + egui::vec2(left, 22.0), rect.max - egui::vec2(16.0, if labels.is_empty() { 10.0 } else { 26.0 }));
    pt.rect_stroke(plot, CornerRadius::ZERO, Stroke::new(1.0, p().border), egui::StrokeKind::Inside);
    for (i, g) in ticks.into_iter().enumerate() {
        let y = (plot.bottom() - plot.height() * i as f32 / 4.0).round() + 0.5;
        if i > 0 && i < 4 {
            pt.hline(plot.x_range(), y, Stroke::new(1.0, p().track));
        }
        pt.galley(egui::pos2(plot.left() - 6.0 - g.size().x, y - g.size().y / 2.0), g, p().muted);
    }
    if values.is_empty() {
        pt.text(plot.center(), egui::Align2::CENTER_CENTER, "No data yet", FontId::new(12.0, FontFamily::Proportional), p().muted);
        return;
    }
    let last = values.len() - 1;
    let width = plot.width() - 16.0;
    let at = |i: usize| {
        let x = if last == 0 { 0.5 } else { i as f32 / last as f32 };
        egui::pos2(plot.left() + 8.0 + width * x, plot.bottom() - plot.height() * (values[i] / max).clamp(0.0, 1.0))
    };
    let points: Vec<Pos2> = thin(values, width.max(1.0) as usize).into_iter().map(at).collect();
    // Markers only where they stay apart; otherwise they would run together and hide the line.
    let apart = width >= 8.0 * last as f32;
    if apart {
        for q in &points {
            pt.circle_filled(*q, 2.5, color);
        }
    }
    pt.add(Shape::line(points, Stroke::new(if apart { 2.0 } else { 1.5 }, color)));
    // Up to 11 labels, evenly spread from the first sample to the last.
    let steps = last.min(10).min((width / 44.0) as usize).max(1);
    let mut shown = None;
    for i in (0..=steps).map(|k| k * last / steps) {
        if shown.replace(i) == Some(i) {
            continue;
        }
        let q = at(i);
        let value = text(format!("{:.0}", values[i]), p().text);
        let r = Rect::from_center_size(q - egui::vec2(0.0, 11.0), egui::vec2(value.size().x.max(18.0) + 8.0, 14.0));
        pt.circle_filled(q, 2.5, color);
        pt.rect(r, CornerRadius::same(2), p().panel, Stroke::new(1.0, p().border), egui::StrokeKind::Inside);
        pt.galley(r.center() - value.size() / 2.0, value, p().text);
        if let Some(l) = labels.get(i) {
            pt.text(egui::pos2(q.x, plot.bottom() + 6.0), egui::Align2::CENTER_TOP, l, font.clone(), p().muted);
        }
    }
}

/// Area chart (transfer-rate curve), flat fill under the line.
pub fn area_chart(pt: &egui::Painter, rect: Rect, values: &[f32], max: f32, color: Color32) {
    if values.len() < 2 || max <= 0.0 {
        return;
    }
    let n = values.len() as f32 - 1.0;
    let at = |i: usize, v: f32| egui::pos2(rect.left() + rect.width() * i as f32 / n, rect.bottom() - rect.height() * (v / max).clamp(0.0, 1.0));
    let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 48);
    let mut m = Mesh::default();
    for (i, v) in values.iter().enumerate() {
        let top = at(i, *v);
        m.colored_vertex(top, fill);
        m.colored_vertex(egui::pos2(top.x, rect.bottom()), fill);
    }
    for i in 0..values.len() as u32 - 1 {
        let b = i * 2;
        m.add_triangle(b, b + 1, b + 2);
        m.add_triangle(b + 1, b + 2, b + 3);
    }
    pt.add(Shape::mesh(m));
    pt.add(Shape::line(values.iter().enumerate().map(|(i, v)| at(i, *v)).collect(), Stroke::new(1.5, color)));
}

/// Latency bucket colours for the surface map (fast → slow → unreadable).
pub const BUCKET_COLORS: [Color32; 6] = [
    Color32::from_rgb(0x2E, 0x8B, 0x3E),
    Color32::from_rgb(0x4C, 0xB8, 0x4C),
    Color32::from_rgb(0xB5, 0xCC, 0x3A),
    Color32::from_rgb(0xE8, 0xC2, 0x2A),
    Color32::from_rgb(0xE8, 0x8A, 0x2E),
    Color32::from_rgb(0xE0, 0x4F, 0x4F),
];


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_mark_does_not_repaint_continuously() {
        let ctx = egui::Context::default();
        let mut delay = std::time::Duration::ZERO;
        // The first frames repaint at once while egui settles.
        for _ in 0..5 {
            let mut out = ctx.run_ui(Default::default(), busy);
            delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            out.textures_delta.clear();
        }
        assert!(delay >= BUSY_STEP / 2, "{delay:?}");
    }

    #[test]
    fn thinned_charts_keep_every_peak() {
        assert_eq!(thin(&[1.0, 2.0, 3.0], 100), [0, 1, 2], "few samples are all drawn");
        assert!(thin(&[], 10).is_empty());
        let mut v = vec![40.0f32; 4096];
        (v[1234], v[3001]) = (71.0, 12.0);
        let keep = thin(&v, 500);
        assert!(keep.len() <= 2000 && keep.is_sorted());
        assert!([0, 1234, 3001, 4095].iter().all(|i| keep.contains(i)));
    }

    #[test]
    fn system_theme_does_not_replace_the_selected_widget_palette() {
        let ctx = egui::Context::default();
        for dark in [true, false] {
            set_dark(&ctx, dark);
            let system_theme = Some(if dark { egui::Theme::Light } else { egui::Theme::Dark });
            ctx.begin_pass(egui::RawInput { system_theme, ..Default::default() });
            assert_eq!(ctx.global_style().visuals.override_text_color, Some(p().text));
            assert_eq!(ctx.global_style().visuals.widgets.inactive.weak_bg_fill, p().panel);
            ctx.end_pass().textures_delta.clear();
        }
    }

    #[test]
    fn text_can_be_read_in_both_themes() {
        for (name, c) in [("light", LIGHT), ("dark", DARK)] {
            let pages = [c.window, c.panel, c.panel_alt, c.note, c.note_good, c.note_crit];
            for (what, text) in [("text", c.text), ("text2", c.text2), ("muted", c.muted), ("accent", c.accent), ("warn", c.warn_text), ("crit", c.crit_text), ("good", c.good_text)] {
                for bg in pages {
                    assert!(contrast(text, bg) >= 4.5, "{name}: {what} on {bg:?} is {:.1}", contrast(text, bg));
                }
            }
            // On a selected card: text, and the status icon, which is large.
            for (text, least) in [(c.text, 4.5), (c.text2, 4.5), (c.good_text, 3.0), (c.warn_text, 3.0), (c.crit_text, 3.0), (c.muted, 3.0)] {
                assert!(contrast(text, c.sel) >= least, "{name}: {text:?} on a selected card is {:.1}", contrast(text, c.sel));
            }
            for fill in [c.good, c.warn, c.crit, c.accent, c.muted] {
                assert!(contrast(on_fill(fill), fill) >= 4.5, "{name}: text on {fill:?} is {:.1}", contrast(on_fill(fill), fill));
            }
        }
    }

    #[test]
    fn fonts_cover_every_character_the_ui_uses() {
        let ctx = egui::Context::default();
        ctx.set_fonts(font_definitions());
        ctx.run_ui(Default::default(), |_| {}).textures_delta.clear();
        // Printable ASCII plus every other character the pages and messages use.
        let text: String = (0x20u8..0x7F).map(char::from).chain("—…·°−µ≤".chars()).collect();
        let families = [FontFamily::Proportional, FontFamily::Monospace, fam(MEDIUM), fam(SEMIBOLD), fam(LIGHT_W), fam(MONO_MEDIUM)];
        ctx.fonts_mut(|f| {
            for family in families {
                let id = egui::FontId::new(13.0, family.clone());
                let missing: String = text.chars().filter(|c| !f.has_glyph(&id, *c)).collect();
                assert!(missing.is_empty(), "{family:?} lacks {missing:?}");
            }
        });
    }
}
