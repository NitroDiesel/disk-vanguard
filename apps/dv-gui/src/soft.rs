//! Software rendering. egui's triangles are rasterized on the CPU. On Windows each frame is drawn and shown in
//! horizontal bands through GDI (`dv_win::present`), so there is no full-window back buffer; elsewhere it goes through
//! `softbuffer` (shared memory on X11 and Wayland). No GPU driver is loaded into the process: an OpenGL or Direct3D
//! driver commits tens to hundreds of megabytes per process, which is most of what an egui window would otherwise cost.
//!
//! The UI only repaints on input, on a timer it asks for, or when a worker thread wakes it, so the CPU cost is a few
//! milliseconds per changed frame and nothing while idle.

use std::collections::HashMap;
use std::num::NonZeroU32;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::epaint::{ClippedPrimitive, Primitive, Vertex};
use egui::{Color32, ColorImage, TextureFilter, TextureId, TexturesDelta, ViewportId};
use egui_winit::winit;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

// ---------------------------------------------------------------------------------------------------------------
// Rasterizer
// ---------------------------------------------------------------------------------------------------------------

/// Texture pixels in premultiplied sRGBA, as egui supplies them. Textures whose every texel is premultiplied white
/// (the font atlas: coverage only) keep one byte per texel instead of four.
enum Texels {
    Rgba(Vec<[u8; 4]>),
    White(Vec<u8>),
}

struct Texture {
    w: usize,
    h: usize,
    px: Texels,
    linear: bool,
}

fn is_white(c: Color32) -> bool {
    let [r, g, b, a] = c.to_array();
    r == a && g == a && b == a
}

impl Texture {
    fn new(img: &ColorImage, linear: bool) -> Self {
        let [w, h] = img.size;
        let px = if img.pixels.iter().all(|c| is_white(*c)) {
            Texels::White(img.pixels.iter().map(|c| c.a()).collect())
        } else {
            Texels::Rgba(img.pixels.iter().map(|c| c.to_array()).collect())
        };
        Self { w, h, px, linear }
    }

    fn set(&mut self, i: usize, c: Color32) {
        if let Texels::White(a) = &self.px
            && !is_white(c)
        {
            self.px = Texels::Rgba(a.iter().map(|v| [*v; 4]).collect());
        }
        match &mut self.px {
            Texels::White(a) => a[i] = c.a(),
            Texels::Rgba(p) => p[i] = c.to_array(),
        }
    }

    fn texel(&self, x: isize, y: isize) -> [f32; 4] {
        let x = x.clamp(0, self.w as isize - 1) as usize;
        let y = y.clamp(0, self.h as isize - 1) as usize;
        match &self.px {
            Texels::White(a) => [f32::from(a[y * self.w + x]); 4],
            Texels::Rgba(p) => p[y * self.w + x].map(f32::from),
        }
    }

    /// Samples at normalized coordinates, with clamp-to-edge addressing.
    fn sample(&self, u: f32, v: f32) -> [f32; 4] {
        let fx = u * self.w as f32 - 0.5;
        let fy = v * self.h as f32 - 0.5;
        if !self.linear {
            return self.texel(fx.round() as isize, fy.round() as isize);
        }
        // `f32::floor`, without its library call.
        let floor = |v: f32| v as isize - isize::from(v < 0.0);
        let (x0, y0) = (floor(fx), floor(fy));
        let (tx, ty) = (fx - x0 as f32, fy - y0 as f32);
        let a = self.texel(x0, y0);
        let b = self.texel(x0 + 1, y0);
        let c = self.texel(x0, y0 + 1);
        let d = self.texel(x0 + 1, y0 + 1);
        std::array::from_fn(|i| {
            let top = a[i] + (b[i] - a[i]) * tx;
            let bottom = c[i] + (d[i] - c[i]) * tx;
            top + (bottom - top) * ty
        })
    }
}

/// Draws egui output straight into the window's 0RGB pixel buffer, so the frame exists only once in memory.
/// Blending happens in gamma space with premultiplied alpha, which is what egui's meshes are built for.
#[derive(Default)]
pub struct Raster {
    textures: HashMap<TextureId, Texture>,
}

impl Raster {
    pub fn set_textures(&mut self, delta: &TexturesDelta) {
        for (id, d) in delta.set.iter().flat_map(|(id, ds)| ds.iter().map(move |d| (id, d))) {
            let egui::ImageData::Color(img) = &d.image;
            let [w, h] = img.size;
            let linear = d.options.magnification == TextureFilter::Linear;
            match d.pos {
                None => {
                    self.textures.insert(*id, Texture::new(img, linear));
                }
                Some([x0, y0]) => {
                    let Some(t) = self.textures.get_mut(id) else { continue };
                    for y in 0..h.min(t.h.saturating_sub(y0)) {
                        for x in 0..w.min(t.w.saturating_sub(x0)) {
                            let i = (y0 + y) * t.w + x0 + x;
                            t.set(i, img.pixels[y * w + x]);
                        }
                    }
                }
            }
        }
    }

    pub fn free_textures(&mut self, delta: &TexturesDelta) {
        for id in &delta.free {
            self.textures.remove(id);
        }
    }

    /// Clears `px` to `clear` and draws every primitive into it. `px` holds frame rows `rows` (0RGB, `w` pixels each),
    /// so a frame can be drawn whole or one band at a time.
    pub fn paint(&self, px: &mut [u32], w: usize, rows: Range<usize>, pixels_per_point: f32, prims: &[ClippedPrimitive], clear: Color32) {
        let px = &mut px[..w * rows.len()];
        fill(px, pack(clear.to_array().map(f32::from)));
        for p in prims {
            let Primitive::Mesh(mesh) = &p.primitive else { continue };
            let c = p.clip_rect;
            let clip = [
                ((c.min.x * pixels_per_point).round().max(0.0) as usize).min(w),
                ((c.min.y * pixels_per_point).round().max(0.0) as usize).clamp(rows.start, rows.end),
                ((c.max.x * pixels_per_point).round().max(0.0) as usize).min(w),
                ((c.max.y * pixels_per_point).round().max(0.0) as usize).clamp(rows.start, rows.end),
            ];
            if clip[0] >= clip[2] || clip[1] >= clip[3] {
                continue;
            }
            // The rows to draw, in points.
            let (top, bottom) = (clip[1] as f32 / pixels_per_point, clip[3] as f32 / pixels_per_point);
            let Some(tex) = self.textures.get(&mesh.texture_id) else { continue };
            for t in mesh.indices.as_chunks::<3>().0 {
                let v = [t[0], t[1], t[2]].map(|i| mesh.vertices.get(i as usize));
                if let [Some(a), Some(b), Some(c)] = v {
                    // Most triangles of a frame lie outside a given band, so this is tested before anything else.
                    let (ya, yb, yc) = (a.pos.y, b.pos.y, c.pos.y);
                    if (ya < top && yb < top && yc < top) || (ya > bottom && yb > bottom && yc > bottom) {
                        continue;
                    }
                    triangle(px, w, rows.start, clip, pixels_per_point, [a, b, c], tex);
                }
            }
        }
    }

}

/// A painted 0RGB frame as an image, for screenshots.
fn image(px: &[u32], w: usize, h: usize) -> ColorImage {
    let pixels = px[..w * h].iter().map(|&p| Color32::from_rgb((p >> 16) as u8, (p >> 8) as u8, p as u8)).collect();
    ColorImage::new([w, h], pixels)
}

/// `slice::fill`, several times faster in a build optimized for size: past the first pixels it copies what is already
/// filled, which is a `memcpy`.
fn fill(px: &mut [u32], v: u32) {
    let mut done = px.len().min(32);
    px[..done].fill(v);
    while done < px.len() {
        let n = done.min(px.len() - done);
        px.copy_within(..n, done);
        done += n;
    }
}

fn pack(c: [f32; 4]) -> u32 {
    // Rounds to the nearest; the cast also limits negative values to 0. (`f32::round` is a slow library call.)
    let b = |v: f32| ((v + 0.5) as u32).min(255);
    (b(c[0]) << 16) | (b(c[1]) << 8) | b(c[2])
}

fn edge(a: [f32; 2], b: [f32; 2], p: [f32; 2]) -> f32 {
    (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
}

/// Whether a pixel centre that lies exactly on edge a→b belongs to this triangle. Two triangles that share an edge
/// walk it in opposite directions, so exactly one of them owns it, and no pixel is blended twice.
fn owns_edge(a: [f32; 2], b: [f32; 2]) -> bool {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    dy > 0.0 || (dy == 0.0 && dx < 0.0)
}

/// Draws one triangle. `px` starts at frame row `y_base`; `clip` is in frame pixels and lies inside `px`.
fn triangle(px: &mut [u32], w: usize, y_base: usize, clip: [usize; 4], ppp: f32, v: [&Vertex; 3], tex: &Texture) {
    let mut v = v;
    let mut p = v.map(|v| [v.pos.x * ppp, v.pos.y * ppp]);
    let mut area = edge(p[0], p[1], p[2]);
    if area.abs() < 1e-6 || !area.is_finite() {
        return;
    }
    if area < 0.0 {
        v.swap(1, 2);
        p.swap(1, 2);
        area = -area;
    }
    let x0 = (p[0][0].min(p[1][0]).min(p[2][0]).floor().max(clip[0] as f32)) as usize;
    let y0 = (p[0][1].min(p[1][1]).min(p[2][1]).floor().max(clip[1] as f32)) as usize;
    let x1 = (p[0][0].max(p[1][0]).max(p[2][0]).ceil().min(clip[2] as f32)) as usize;
    let y1 = (p[0][1].max(p[1][1]).max(p[2][1]).ceil().min(clip[3] as f32)) as usize;
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let own = [owns_edge(p[1], p[2]), owns_edge(p[2], p[0]), owns_edge(p[0], p[1])];
    let col = v.map(|v| v.color.to_array().map(f32::from));
    let uv = v.map(|v| [v.uv.x, v.uv.y]);
    // Most of the screen is flat fills: one colour and one texel for the whole triangle.
    let texel = (uv[0] == uv[1] && uv[1] == uv[2]).then(|| tex.sample(uv[0][0], uv[0][1]));
    let flat_src = texel.filter(|_| col[0] == col[1] && col[1] == col[2]).map(|t| modulate(col[0], t));
    if flat_src.is_some_and(|s| s[3] <= 0.0 && s[0] + s[1] + s[2] <= 0.0) {
        return;
    }
    let inv = 1.0 / area;
    let inside = |pc: [f32; 2]| {
        let e = [edge(p[1], p[2], pc), edge(p[2], p[0], pc), edge(p[0], p[1], pc)];
        (0..3).all(|i| e[i] > 0.0 || (e[i] == 0.0 && own[i])).then_some(e)
    };
    // Integer form of a flat source, for the fast paths.
    let flat_int = flat_src.map(|s| s.map(|c| c.round().clamp(0.0, 255.0) as u32));
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        let Some((l, r)) = row_span(&p, py, x0, x1, |x| inside([x as f32 + 0.5, py]).is_some()) else { continue };
        let o = (y - y_base) * w;
        let row = &mut px[o + l..=o + r];
        match flat_int {
            Some([sr, sg, sb, 255]) => fill(row, (sr << 16) | (sg << 8) | sb),
            Some(s) => row.iter_mut().for_each(|d| *d = blend_int(*d, s)),
            None => {
                // Weights of the three corners at the first pixel, and their change per pixel: everything
                // interpolated across the triangle is linear along the row.
                let pc = [l as f32 + 0.5, py];
                let first = [edge(p[1], p[2], pc), edge(p[2], p[0], pc), edge(p[0], p[1], pc)].map(|e| e * inv);
                let step = [p[1][1] - p[2][1], p[2][1] - p[0][1], p[0][1] - p[1][1]].map(|e| e * inv);
                let line = |v: [f32; 3]| (v[0] * first[0] + v[1] * first[1] + v[2] * first[2], v[0] * step[0] + v[1] * step[1] + v[2] * step[2]);
                let c: [(f32, f32); 4] = std::array::from_fn(|k| line(col.map(|c| c[k])));
                let (u, v) = (line(uv.map(|t| t[0])), line(uv.map(|t| t[1])));
                for (i, dst) in row.iter_mut().enumerate() {
                    let i = i as f32;
                    let t = texel.unwrap_or_else(|| tex.sample(u.0 + u.1 * i, v.0 + v.1 * i));
                    blend(dst, modulate(c.map(|c| c.0 + c.1 * i), t));
                }
            }
        }
    }
}

/// The pixels of row `py` covered by a triangle, as an inclusive range within `[x0, x1)`. A triangle is convex, so
/// the covered pixels are contiguous: the analytic edge crossings give the range, and the exact `inside` test then
/// settles the one or two pixels at each end (rounding and shared-edge ownership).
fn row_span(p: &[[f32; 2]; 3], py: f32, x0: usize, x1: usize, inside: impl Fn(usize) -> bool) -> Option<(usize, usize)> {
    let (mut lo, mut hi) = (x0 as f32, x1 as f32 - 1.0);
    for (a, b) in [(p[1], p[2]), (p[2], p[0]), (p[0], p[1])] {
        // edge(a, b, (x, py)) = k * x + m, with x the pixel centre.
        let k = -(b[1] - a[1]);
        let m = (b[0] - a[0]) * (py - a[1]) + (b[1] - a[1]) * a[0];
        if k > 0.0 {
            lo = lo.max(-m / k - 0.5);
        } else if k < 0.0 {
            hi = hi.min(-m / k - 0.5);
        } else if m < 0.0 {
            return None;
        }
    }
    if !(lo.is_finite() && hi.is_finite()) || hi < lo - 2.0 {
        return None;
    }
    let mut l = (lo.floor() as isize - 1).max(x0 as isize) as usize;
    let mut r = ((hi.ceil() as isize + 1).min(x1 as isize - 1)).max(x0 as isize) as usize;
    while l <= r && !inside(l) {
        l += 1;
    }
    while r > l && !inside(r) {
        r -= 1;
    }
    (l <= r && inside(l)).then_some((l, r))
}

/// Premultiplied "source over" blend of an integer source onto an opaque 0RGB pixel.
fn blend_int(dst: u32, s: [u32; 4]) -> u32 {
    let k = 255 - s[3].min(255);
    let ch = |shift: u32, sc: u32| (sc + (((dst >> shift) & 0xFF) * k + 127) / 255).min(255);
    (ch(16, s[0]) << 16) | (ch(8, s[1]) << 8) | ch(0, s[2])
}

/// Vertex colour times texel, both premultiplied 0–255.
fn modulate(c: [f32; 4], t: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|i| c[i] * t[i] / 255.0)
}

/// Premultiplied "source over" blend onto an opaque 0RGB pixel.
fn blend(dst: &mut u32, src: [f32; 4]) {
    let k = 1.0 - (src[3] / 255.0).clamp(0.0, 1.0);
    let d = [(*dst >> 16) & 0xFF, (*dst >> 8) & 0xFF, *dst & 0xFF].map(|c| c as f32);
    *dst = pack([src[0] + d[0] * k, src[1] + d[1] * k, src[2] + d[2] * k, 255.0]);
}

// ---------------------------------------------------------------------------------------------------------------
// Window loop
// ---------------------------------------------------------------------------------------------------------------

/// What the window shows each frame.
pub trait AppUi {
    fn ui(&mut self, ui: &mut egui::Ui);
    /// Asked when the window is about to close. `false` keeps it open; the app closes it later itself.
    fn may_close(&mut self) -> bool {
        true
    }
}

pub struct Options {
    pub title: String,
    pub size: [f32; 2],
    pub min_size: [f32; 2],
    /// Place the window off-screen, unfocused and out of the taskbar (documentation captures).
    pub offscreen: bool,
}

enum UserEvent {
    Repaint(Instant),
    AccessKit(egui_winit::accesskit_winit::Event),
}

impl From<egui_winit::accesskit_winit::Event> for UserEvent {
    fn from(e: egui_winit::accesskit_winit::Event) -> Self {
        Self::AccessKit(e)
    }
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
const APP_ID: &str = "diskvanguard";

/// The program icon, embedded in the executable as resource 1 (see app.rc).
#[cfg(windows)]
fn window_icon() -> Option<winit::window::Icon> {
    use winit::platform::windows::IconExtWindows;
    winit::window::Icon::from_resource(1, None).ok()
}

/// The program icon for window managers that take it from the window (X11); Wayland uses the desktop file's.
#[cfg(not(windows))]
fn window_icon() -> Option<winit::window::Icon> {
    let png = include_bytes!("../../../assets/icons/png/diskvanguard-64.png");
    let mut reader = png::Decoder::new(std::io::Cursor::new(&png[..])).read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    buf.truncate(info.buffer_size());
    winit::window::Icon::from_rgba(buf, info.width, info.height).ok()
}

#[cfg(not(windows))]
type Surface = softbuffer::Surface<Rc<Window>, Rc<Window>>;

/// Largest texture side offered to egui. The font atlas starts this wide, so a modest value keeps it small (2048 × 32
/// texels); it grows in height as more glyphs are used.
const MAX_TEXTURE_SIDE: usize = 2048;

/// Shortest time between frames of a window that is not visible.
const HIDDEN_FRAME_GAP: Duration = Duration::from_millis(250);

/// When to run the frame asked for at `t`. A hidden window is slowed down, because nothing it animates can be seen.
fn frame_time(t: Instant, now: Instant, hidden: bool) -> Instant {
    if hidden { t.max(now + HIDDEN_FRAME_GAP) } else { t }
}

/// What the window loop does before it sleeps.
#[derive(Debug, PartialEq, Eq)]
enum Next {
    /// Run a frame now, without a paint event.
    Frame,
    /// Ask the system for a paint event.
    Redraw,
    Sleep(Option<Instant>),
}

/// The next step when a frame was asked for at `at`. Windows never paints a hidden window, so its frames are run here.
fn next_step(at: Option<Instant>, now: Instant, hidden: bool) -> Next {
    match at {
        Some(t) if t <= now => if hidden { Next::Frame } else { Next::Redraw },
        t => Next::Sleep(t),
    }
}

struct Win {
    window: Rc<Window>,
    /// One band of pixels, reused from frame to frame (Windows).
    #[cfg(windows)]
    band: Vec<u32>,
    #[cfg(not(windows))]
    surface: Surface,
    #[cfg(windows)]
    hwnd: isize,
    state: egui_winit::State,
    info: egui::ViewportInfo,
    raster: Raster,
    shown: bool,
}

struct Runner<A, F> {
    opts: Options,
    make: Option<F>,
    app: Option<A>,
    ctx: egui::Context,
    proxy: EventLoopProxy<UserEvent>,
    win: Option<Win>,
    next_repaint: Option<Instant>,
    error: Option<String>,
}

/// Opens the window and runs until it is closed. `make` builds the app once the egui context exists.
pub fn run<A: AppUi, F: FnOnce(&egui::Context) -> A>(opts: Options, make: F) -> Result<(), String> {
    let event_loop = EventLoop::<UserEvent>::with_user_event().build().map_err(|e| e.to_string())?;
    let ctx = egui::Context::default();
    let proxy = event_loop.create_proxy();
    let waker = proxy.clone();
    ctx.set_request_repaint_callback(move |info| {
        let _ = waker.send_event(UserEvent::Repaint(Instant::now() + info.delay));
    });
    let mut runner = Runner { opts, make: Some(make), app: None, ctx, proxy, win: None, next_repaint: None, error: None };
    event_loop.run_app(&mut runner).map_err(|e| e.to_string())?;
    runner.error.map_or(Ok(()), Err)
}

impl<A: AppUi, F: FnOnce(&egui::Context) -> A> Runner<A, F> {
    fn create(&mut self, event_loop: &ActiveEventLoop) -> Result<Win, String> {
        let mut attrs = Window::default_attributes()
            .with_title(self.opts.title.clone())
            .with_inner_size(LogicalSize::new(self.opts.size[0], self.opts.size[1]))
            .with_min_inner_size(LogicalSize::new(self.opts.min_size[0], self.opts.min_size[1]))
            // AccessKit has to be attached before the window is first shown; it is shown after the first frame.
            .with_visible(false)
            .with_window_icon(window_icon());
        #[cfg(windows)]
        {
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs = attrs.with_taskbar_icon(window_icon());
        }
        // The name links the window to diskvanguard.desktop, which gives it its icon and name on Wayland.
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        {
            attrs = winit::platform::wayland::WindowAttributesExtWayland::with_name(attrs, APP_ID, APP_ID);
            attrs = winit::platform::x11::WindowAttributesExtX11::with_name(attrs, APP_ID, APP_ID);
        }
        if self.opts.offscreen {
            attrs = attrs.with_position(PhysicalPosition::new(-4000, 0)).with_active(false);
            #[cfg(windows)]
            {
                use winit::platform::windows::WindowAttributesExtWindows;
                attrs = attrs.with_skip_taskbar(true);
            }
        }
        let window = Rc::new(event_loop.create_window(attrs).map_err(|e| e.to_string())?);
        #[cfg(not(windows))]
        let surface = {
            let context = softbuffer::Context::new(window.clone()).map_err(|e| e.to_string())?;
            softbuffer::Surface::new(&context, window.clone()).map_err(|e| e.to_string())?
        };
        #[cfg(windows)]
        let hwnd = {
            use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
            match window.window_handle().map_err(|e| e.to_string())?.as_raw() {
                RawWindowHandle::Win32(h) => h.hwnd.get(),
                _ => return Err("not a Win32 window".into()),
            }
        };
        let mut state = egui_winit::State::new(self.ctx.clone(), ViewportId::ROOT, event_loop, Some(window.scale_factor() as f32), window.theme(), Some(MAX_TEXTURE_SIDE));
        state.init_accesskit(event_loop, &window, self.proxy.clone());
        let mut info = egui::ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, &self.ctx, &window, true);
        Ok(Win {
            window,
            #[cfg(not(windows))]
            surface,
            #[cfg(windows)]
            hwnd,
            #[cfg(windows)]
            band: Vec::new(),
            state,
            info,
            raster: Raster::default(),
            shown: false,
        })
    }

    /// Runs one UI frame and paints it. Returns false when the app asked to close.
    fn frame(&mut self) -> bool {
        let (Some(win), Some(app)) = (self.win.as_mut(), self.app.as_mut()) else { return true };
        egui_winit::update_viewport_info(&mut win.info, &self.ctx, &win.window, false);
        let mut raw = win.state.take_egui_input(&win.window);
        raw.viewports.insert(ViewportId::ROOT, win.info.clone());
        let mut out = self.ctx.run_ui(raw, |ui| app.ui(ui));
        win.state.handle_platform_output(&win.window, out.platform_output);

        let mut actions = Vec::new();
        let mut delay = Duration::MAX;
        if let Some(vo) = out.viewport_output.get(&ViewportId::ROOT) {
            delay = vo.repaint_delay;
            egui_winit::process_viewport_commands(&self.ctx, &mut win.info, vo.commands.iter().cloned(), &win.window, &mut actions);
        }
        let closing = win.info.events.iter().any(|e| matches!(e, egui::ViewportEvent::Close));
        win.info.events.clear();

        let mut shots = Vec::new();
        for a in actions {
            match a {
                egui_winit::ActionRequested::Screenshot(cb) => shots.push(cb),
                egui_winit::ActionRequested::Cut => win.state.egui_input_mut().events.push(egui::Event::Cut),
                egui_winit::ActionRequested::Copy => win.state.egui_input_mut().events.push(egui::Event::Copy),
                _ => {}
            }
        }
        win.raster.set_textures(&out.textures_delta);
        let size = win.window.inner_size();
        if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) {
            let prims = self.ctx.tessellate(out.shapes, out.pixels_per_point);
            let clear = self.ctx.global_style().visuals.panel_fill;
            match win.present(w, h, out.pixels_per_point, &prims, clear, !shots.is_empty()) {
                Ok(Some(img)) => {
                    let img = Arc::new(img);
                    for cb in shots.drain(..) {
                        cb.complete(Arc::clone(&img));
                    }
                }
                Ok(None) => {}
                Err(e) => eprintln!("paint: {e}"),
            }
        }
        win.raster.free_textures(&out.textures_delta);
        // Applied above; egui checks that every delta is consumed.
        out.textures_delta.clear();

        if !win.shown {
            win.shown = true;
            win.window.set_visible(true);
        }
        if delay.is_zero() && !win.hidden() {
            win.window.request_redraw();
        } else if let Some(t) = Instant::now().checked_add(delay) {
            let t = frame_time(t, Instant::now(), win.hidden());
            self.next_repaint = Some(self.next_repaint.map_or(t, |n| n.min(t)));
        }
        !(closing && app.may_close())
    }
}

impl Win {
    /// Minimized or not shown. Windows sends such a window no paint events, so its frames are run directly: the app
    /// keeps reading the drives and sending alerts while minimized.
    fn hidden(&self) -> bool {
        self.window.is_minimized() == Some(true) || self.window.is_visible() == Some(false)
    }

    /// Draws a frame of `w` × `h` pixels and shows it. Returns it as an image when `keep` is set (screenshots).
    /// Windows: drawn and copied to the window 32 rows at a time, so only one band is ever held in memory.
    #[cfg(windows)]
    fn present(&mut self, w: NonZeroU32, h: NonZeroU32, ppp: f32, prims: &[ClippedPrimitive], clear: Color32, keep: bool) -> Result<Option<ColorImage>, String> {
        const BAND: usize = 32;
        let (w, h) = (w.get() as usize, h.get() as usize);
        let dc = dv_win::present::WindowDc::new(self.hwnd).map_err(|e| e.to_string())?;
        let band = &mut self.band;
        band.resize(w * BAND.min(h), 0);
        let mut all = keep.then(|| Vec::with_capacity(w * h));
        for y in (0..h).step_by(BAND) {
            let rows = y..(y + BAND).min(h);
            let n = rows.len();
            self.raster.paint(band, w, rows, ppp, prims, clear);
            dc.band(y as i32, w as u32, n as u32, &band[..w * n]).map_err(|e| e.to_string())?;
            if let Some(a) = all.as_mut() {
                a.extend_from_slice(&band[..w * n]);
            }
        }
        Ok(all.map(|a| image(&a, w, h)))
    }

    /// Draws a frame into the softbuffer surface and shows it. Returns it as an image when `keep` is set.
    #[cfg(not(windows))]
    fn present(&mut self, w: NonZeroU32, h: NonZeroU32, ppp: f32, prims: &[ClippedPrimitive], clear: Color32, keep: bool) -> Result<Option<ColorImage>, String> {
        self.surface.resize(w, h).map_err(|e| e.to_string())?;
        let (pw, ph) = (w.get() as usize, h.get() as usize);
        let mut buf = self.surface.buffer_mut().map_err(|e| e.to_string())?;
        self.raster.paint(&mut buf, pw, 0..ph, ppp, prims, clear);
        let img = keep.then(|| image(&buf, pw, ph));
        buf.present().map_err(|e| e.to_string())?;
        Ok(img)
    }
}

impl<A: AppUi, F: FnOnce(&egui::Context) -> A> ApplicationHandler<UserEvent> for Runner<A, F> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.win.is_some() {
            return;
        }
        match self.create(event_loop) {
            Ok(win) => {
                self.win = Some(win);
                if let Some(make) = self.make.take() {
                    self.app = Some(make(&self.ctx));
                }
                // The window is still hidden, and Windows sends no paint events to hidden windows, so the first
                // frame is painted here; it then shows the window.
                if !self.frame() {
                    event_loop.exit();
                }
            }
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(win) = self.win.as_mut() else { return };
        match event {
            WindowEvent::CloseRequested => {
                if self.app.as_mut().is_none_or(AppUi::may_close) {
                    event_loop.exit();
                } else {
                    // Closed from the taskbar while minimized: show why the window stays.
                    if win.hidden() {
                        win.window.set_minimized(false);
                    }
                    win.window.request_redraw();
                }
                return;
            }
            WindowEvent::RedrawRequested => {
                if !self.frame() {
                    event_loop.exit();
                }
                return;
            }
            _ => {}
        }
        let r = win.state.on_window_event(&win.window, &event);
        if r.repaint || matches!(event, WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. }) {
            win.window.request_redraw();
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: UserEvent) {
        let Some(win) = self.win.as_mut() else { return };
        match event {
            UserEvent::Repaint(t) => {
                let t = frame_time(t, Instant::now(), win.hidden());
                if t <= Instant::now() {
                    win.window.request_redraw();
                } else {
                    self.next_repaint = Some(self.next_repaint.map_or(t, |n| n.min(t)));
                }
            }
            UserEvent::AccessKit(e) => {
                use egui_winit::accesskit_winit::WindowEvent as Ak;
                match e.window_event {
                    Ak::InitialTreeRequested => {
                        self.ctx.enable_accesskit();
                        win.window.request_redraw();
                    }
                    Ak::ActionRequested(req) => {
                        win.state.on_accesskit_action_request(req);
                        win.window.request_redraw();
                    }
                    Ak::AccessibilityDeactivated => self.ctx.disable_accesskit(),
                }
            }
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let hidden = self.win.as_ref().is_some_and(Win::hidden);
        let step = next_step(self.next_repaint, Instant::now(), hidden);
        if !matches!(step, Next::Sleep(_)) {
            self.next_repaint = None;
        }
        match step {
            Next::Frame => {
                if !self.frame() {
                    event_loop.exit();
                }
            }
            Next::Redraw => {
                if let Some(win) = &self.win {
                    win.window.request_redraw();
                }
            }
            Next::Sleep(_) => {}
        }
        event_loop.set_control_flow(self.next_repaint.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::epaint::Mesh;
    use egui::{pos2, Rect};

    fn white_texture(r: &mut Raster) {
        r.textures.insert(TextureId::default(), Texture { w: 1, h: 1, px: Texels::Rgba(vec![[255; 4]]), linear: true });
    }

    fn quad(rect: Rect, color: Color32) -> ClippedPrimitive {
        let mut m = Mesh::default();
        m.add_colored_rect(rect, color);
        ClippedPrimitive { clip_rect: Rect::EVERYTHING, primitive: Primitive::Mesh(m) }
    }

    #[test]
    fn hidden_windows_run_frames_slowly() {
        let now = Instant::now();
        assert_eq!(frame_time(now, now, false), now);
        assert_eq!(frame_time(now, now, true), now + HIDDEN_FRAME_GAP);
        let later = now + Duration::from_secs(300);
        assert_eq!(frame_time(later, now, true), later, "the next scan stays on time");
    }

    #[test]
    fn minimized_windows_get_frames_without_paint_events() {
        let now = Instant::now();
        let later = now + Duration::from_secs(1);
        assert_eq!(next_step(Some(now), now, true), Next::Frame);
        assert_eq!(next_step(Some(now), now, false), Next::Redraw);
        for hidden in [false, true] {
            assert_eq!(next_step(Some(later), now, hidden), Next::Sleep(Some(later)));
            assert_eq!(next_step(None, now, hidden), Next::Sleep(None));
        }
    }

    #[test]
    fn opaque_rect_covers_exactly_its_pixels() {
        let mut r = Raster::default();
        white_texture(&mut r);
        let mut px = vec![0u32; 64];
        r.paint(&mut px, 8, 0..8, 1.0, &[quad(Rect::from_min_max(pos2(2.0, 2.0), pos2(6.0, 5.0)), Color32::RED)], Color32::BLACK);
        assert_eq!(px.iter().filter(|p| **p == 0xFF0000).count(), 4 * 3);
        assert_eq!(px[2 * 8 + 2], 0xFF0000);
        assert_eq!(px[5 * 8 + 6], 0);
        assert_eq!(image(&px, 8, 8).pixels[2 * 8 + 2], Color32::RED);
    }

    #[test]
    fn fill_reaches_every_pixel() {
        for len in [0, 1, 31, 32, 33, 64, 100, 1000] {
            let mut px = vec![0u32; len + 1];
            fill(&mut px[..len], 7);
            assert!(px[..len].iter().all(|p| *p == 7) && px[len] == 0, "{len}");
        }
    }

    #[test]
    fn translucent_quad_blends_once_along_its_diagonal() {
        // Two triangles share the quad's diagonal, which passes through pixel centres. Each pixel must be blended
        // exactly once, so the whole quad has one uniform colour.
        let mut r = Raster::default();
        white_texture(&mut r);
        let half = Color32::from_rgba_premultiplied(128, 0, 0, 128);
        let mut px = vec![0u32; 100];
        r.paint(&mut px, 10, 0..10, 1.0, &[quad(Rect::from_min_max(pos2(0.0, 0.0), pos2(10.0, 10.0)), half)], Color32::BLACK);
        assert!(px.iter().all(|p| *p == px[0]), "seam on the diagonal");
        assert_eq!(px[0], 0x800000);
    }

    #[test]
    fn clip_rect_and_scale_are_applied() {
        let mut r = Raster::default();
        white_texture(&mut r);
        let mut p = quad(Rect::from_min_max(pos2(0.0, 0.0), pos2(4.0, 4.0)), Color32::WHITE);
        p.clip_rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(2.0, 4.0));
        let mut px = vec![0u32; 64];
        r.paint(&mut px, 8, 0..8, 2.0, &[p], Color32::BLACK);
        let lit = px.iter().filter(|p| **p == 0xFFFFFF).count();
        assert_eq!(lit, 4 * 8, "2 points wide at 2 px per point, 4 points tall");
    }

    #[test]
    fn bands_match_a_whole_frame() {
        let mut r = Raster::default();
        white_texture(&mut r);
        let half = Color32::from_rgba_premultiplied(0, 100, 0, 128);
        let mut tri = Mesh::default();
        tri.colored_vertex(pos2(1.3, 2.7), Color32::RED);
        tri.colored_vertex(pos2(30.2, 9.1), Color32::BLUE);
        tri.colored_vertex(pos2(12.6, 37.9), Color32::GREEN);
        tri.add_triangle(0, 1, 2);
        let prims = [
            quad(Rect::from_min_max(pos2(0.0, 0.0), pos2(40.0, 40.0)), Color32::WHITE),
            ClippedPrimitive { clip_rect: Rect::EVERYTHING, primitive: Primitive::Mesh(tri) },
            quad(Rect::from_min_max(pos2(5.5, 3.25), pos2(33.0, 29.75)), half),
        ];
        let mut whole = vec![0u32; 40 * 40];
        r.paint(&mut whole, 40, 0..40, 1.0, &prims, Color32::BLACK);
        let mut banded = Vec::new();
        let mut band = vec![0u32; 40 * 7];
        for y in (0..40).step_by(7) {
            let rows = y..(y + 7).min(40);
            let n = rows.len();
            r.paint(&mut band, 40, rows, 1.0, &prims, Color32::BLACK);
            banded.extend_from_slice(&band[..40 * n]);
        }
        assert_eq!(banded, whole);
    }

    #[test]
    fn texture_updates_patch_a_region() {
        let mut r = Raster::default();
        let img = |w, h, c| egui::ImageData::Color(Arc::new(ColorImage::new([w, h], vec![c; w * h])));
        let mut d = TexturesDelta::default();
        let ds = d.set.entry(TextureId::Managed(1)).or_default();
        ds.push(egui::epaint::ImageDelta::full(img(4, 4, Color32::BLACK), egui::TextureOptions::LINEAR));
        ds.push(egui::epaint::ImageDelta::partial([1, 1], img(2, 2, Color32::WHITE), egui::TextureOptions::LINEAR));
        r.set_textures(&d);
        d.clear();
        let t = &r.textures[&TextureId::Managed(1)];
        assert_eq!(t.texel(1, 1), [255.0; 4]);
        assert_eq!(t.texel(0, 0), [0.0, 0.0, 0.0, 255.0]);
        let mut free = TexturesDelta::default();
        free.free.insert(TextureId::Managed(1));
        r.free_textures(&free);
        free.clear();
        assert!(r.textures.is_empty());
    }
}
