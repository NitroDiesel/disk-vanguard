//! Classic folder tabs: the selected tab is larger than the others and opens into the page below it.

use egui::{Color32, CornerRadius, FontFamily, FontId, Rect, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};

use crate::theme::p;

/// Height of the strip in points, and how much lower the unselected tabs start.
const HEIGHT: f32 = 28.0;
const DROP: f32 = 3.0;
const CORNERS: CornerRadius = CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 };

/// What the tabs of a strip show.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fit {
    icon: bool,
    label: bool,
    /// Width of a tab beyond its label.
    pad: f32,
}

/// Fits `tabs` tabs whose labels are `labels` points wide in total into `width`, so that none ends up outside the
/// window: the icons go first, and the labels only when even they do not fit.
fn fit(width: f32, labels: f32, tabs: usize) -> Fit {
    let spare = ((width - labels) / tabs.max(1) as f32).floor();
    if spare >= 34.0 {
        Fit { icon: true, label: true, pad: spare.min(40.0) }
    } else if spare >= 8.0 {
        Fit { icon: false, label: true, pad: spare.min(24.0) }
    } else {
        Fit { icon: true, label: false, pad: 34.0 }
    }
}

/// A row of `(icon, name)` tabs with the bordered page of the selected one below. Returns the tab that was clicked.
pub fn show(ui: &mut Ui, tabs: &[(&str, &str)], selected: usize, page: impl FnOnce(&mut Ui)) -> Option<usize> {
    let spacing = ui.spacing().item_spacing;
    // The page starts right below the strip.
    ui.spacing_mut().item_spacing.y = 0.0;
    let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEIGHT), Sense::hover());
    let pt = ui.painter().clone();
    let labels: Vec<_> = tabs.iter().map(|(_, name)| pt.layout_no_wrap((*name).into(), FontId::new(13.0, FontFamily::Proportional), Color32::PLACEHOLDER)).collect();
    let fit = fit(row.width(), labels.iter().map(|g| g.size().x).sum(), tabs.len());
    let border = Stroke::new(1.0, p().border);
    let face = |r: Rect, i: usize, icon_color, text_color| {
        let (icon, galley) = (tabs[i].0, &labels[i]);
        let mut x = if fit.icon && fit.label { r.center().x - (galley.size().x + 18.0) / 2.0 } else { r.center().x };
        if fit.icon {
            let anchor = if fit.label { egui::Align2::LEFT_CENTER } else { egui::Align2::CENTER_CENTER };
            pt.text(pos2(x, r.center().y), anchor, icon, FontId::new(14.0, FontFamily::Proportional), icon_color);
            x += 18.0;
        } else {
            x -= galley.size().x / 2.0;
        }
        if fit.label {
            pt.galley(pos2(x, r.center().y - galley.size().y / 2.0), galley.clone(), text_color);
        }
    };
    let (mut clicked, mut front) = (None, None);
    let mut x = row.left();
    for (i, (_, name)) in tabs.iter().enumerate() {
        let w = if fit.label { labels[i].size().x + fit.pad } else { fit.pad };
        // One point into the page, whose top border is the bottom border of these tabs.
        let r = Rect::from_min_max(pos2(x, row.top() + DROP), pos2(x + w, row.bottom() + 1.0));
        let on = i == selected;
        let resp = ui.interact(r, ui.scope_id().with(("tab", i)), Sense::click());
        resp.widget_info(|| WidgetInfo::selected(Role::Tab, true, on, *name));
        if on {
            front = Some((i, Rect::from_min_max(pos2((r.left() - 2.0).max(row.left()), row.top()), pos2(r.right() + 2.0, row.bottom()))));
        } else {
            pt.rect(r, CORNERS, if resp.hovered() { p().sel } else { p().window }, border, egui::StrokeKind::Inside);
            face(r, i, p().text2, p().text2);
        }
        if resp.clicked() && !on {
            clicked = Some(i);
        }
        if !fit.label {
            resp.on_hover_text(*name);
        }
        x += w - 1.0;
    }

    let frame = egui::Frame::new().fill(p().panel).stroke(border).inner_margin(egui::Margin::same(10));
    let body = frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing = spacing;
        ui.set_width(ui.available_width());
        ui.set_min_height(ui.available_height());
        page(ui);
    });
    ui.spacing_mut().item_spacing = spacing;

    // The selected tab goes on top of the page: its fill covers the page's border, and its own lower end, border and
    // all, is covered again. Whole pixels keep the join clean at every scale.
    if let Some((i, r)) = front {
        let scale = ui.ctx().pixels_per_point();
        let line = scale.ceil() / scale;
        let top = (body.response.rect.top() * scale).round() / scale;
        let r = Rect::from_min_max(r.min, pos2(r.right(), top + 3.0 * line));
        pt.rect(r, CORNERS, p().panel, border, egui::StrokeKind::Inside);
        let left = if r.left() > row.left() { r.left() } else { r.left() + line };
        pt.rect_filled(Rect::from_min_max(pos2(left, top + line), r.max), CornerRadius::ZERO, p().panel);
        face(Rect::from_min_max(r.min, pos2(r.right(), row.bottom())), i, p().accent, p().text);
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{soft, theme};

    const NAMES: [(&str, &str); 4] = [(theme::icon::GAUGE, "Overview"), (theme::icon::THERMO, "Temperature"), (theme::icon::LIST, "Smart"), (theme::icon::INFO, "Info")];

    /// The strip and page as the window shows them: 0RGB pixels and their width.
    fn draw(scale: f32, selected: usize) -> (Vec<u32>, usize) {
        let ctx = egui::Context::default();
        theme::apply(&ctx, theme::is_dark());
        let size = vec2(480.0, 90.0);
        let mut raster = soft::Raster::default();
        let (w, h) = ((size.x * scale) as usize, (size.y * scale) as usize);
        let mut px = vec![0; w * h];
        for _ in 0..2 {
            let mut input = egui::RawInput { screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)), ..Default::default() };
            input.viewports.entry(egui::ViewportId::ROOT).or_default().native_pixels_per_point = Some(scale);
            let mut out = ctx.run_ui(input, |ui| {
                // An odd offset, so that the edges fall between pixels at 125 % and 150 %.
                egui::Frame::new().inner_margin(egui::Margin { left: 7, right: 7, top: 5, bottom: 5 }).show(ui, |ui| show(ui, &NAMES, selected, |_| {}));
            });
            raster.set_textures(&out.textures_delta);
            out.textures_delta.clear();
            assert_eq!(ctx.pixels_per_point(), scale);
            raster.paint(&mut px, w, 0..h, scale, &ctx.tessellate(out.shapes, scale), p().window);
        }
        (px, w)
    }

    #[test]
    fn the_selected_tab_opens_into_its_page() {
        let rgb = |c: Color32| u32::from_be_bytes([0, c.r(), c.g(), c.b()]);
        for dark in [false, true] {
            theme::set_dark(&egui::Context::default(), dark);
            let (panel, border) = (rgb(p().panel), rgb(p().border));
            for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
                for selected in [0, 1, 3] {
                    let what = format!("dark {dark}, scale {scale}, tab {selected}");
                    let (px, w) = draw(scale, selected);
                    let at = |x: usize, y: usize| px[y * w + x];
                    let row = |y: f32| ((5.0 + y) * scale) as usize;
                    // The page's top border, found at the far right where there is no tab.
                    let line = (row(20.0)..row(40.0)).find(|y| at(w - (30.0 * scale) as usize, *y) == border).expect(&what);
                    // Just above the border the selected tab is the panel-coloured run of pixels.
                    let above: Vec<usize> = (0..w).filter(|x| at(*x, line - 2) == panel).collect();
                    let (first, last) = (above[0], above[above.len() - 1]);
                    assert_eq!(above.len(), last - first + 1, "{what}: one selected tab");
                    // From inside the tab down into the page there is nothing but the panel colour.
                    for y in line - 2..line + (6.0 * scale) as usize {
                        for x in first..=last {
                            assert_eq!(at(x, y), panel, "{what}: seam at {x},{y}");
                        }
                    }
                    // The border runs right up to the tab on both sides. Its inner pixel is blended at 125 % to 175 %.
                    assert!([1, 2].iter().any(|d| at(last + d, line) == border), "{what}: gap right of the tab");
                    assert!([1, 2].iter().any(|d| at(first - d, line) == border), "{what}: gap left of the tab");
                    // The left border of the page is unbroken below the tab.
                    let edge = (7.0 * scale).round() as usize;
                    for y in line..line + (8.0 * scale) as usize {
                        assert_eq!(at(edge, y), border, "{what}: hole in the page border at {edge},{y}");
                    }
                }
            }
        }
    }

    #[test]
    fn every_tab_stays_inside_the_window() {
        // Eight tabs with 470 points of labels, in the page area of a default, a minimum and a tiny window.
        assert_eq!(fit(950.0, 470.0, 8), Fit { icon: true, label: true, pad: 40.0 });
        assert_eq!(fit(574.0, 470.0, 8), Fit { icon: false, label: true, pad: 13.0 });
        assert_eq!(fit(400.0, 470.0, 8), Fit { icon: true, label: false, pad: 34.0 });
        for width in 280..1200 {
            let f = fit(width as f32, 470.0, 8);
            let used = 8.0 * f.pad + if f.label { 470.0 } else { 0.0 };
            assert!(used <= width as f32, "{width}: {f:?}");
        }
    }
}
