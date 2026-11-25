//! Self-capture for documentation images: `--screenshot out.png [--delay SECONDS]` renders the window to a PNG from
//! the app's own framebuffer and exits. No desktop capture is involved, so nothing else on screen is recorded.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, ColorImage};

#[derive(Debug)]
pub struct Capture {
    path: PathBuf,
    start: Instant,
    delay: Duration,
    requested: bool,
}

impl Capture {
    pub fn from_args(args: &[String]) -> Option<Self> {
        let path = args.iter().position(|a| a == "--screenshot").and_then(|i| args.get(i + 1))?;
        let delay = args.iter().position(|a| a == "--delay").and_then(|i| args.get(i + 1)).and_then(|s| s.parse::<f32>().ok()).unwrap_or(4.0);
        Some(Self { path: PathBuf::from(path), start: Instant::now(), delay: Duration::from_secs_f32(delay), requested: false })
    }

    /// Call every frame. Requests the screenshot once the delay has passed; the callback writes the PNG and closes.
    pub fn tick(&mut self, ctx: &egui::Context) {
        if self.requested {
            return;
        }
        if self.start.elapsed() < self.delay {
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }
        self.requested = true;
        let path = self.path.clone();
        let c = ctx.clone();
        ctx.request_screenshot(move |img| {
            if let Err(e) = write_png(&path, &img) {
                eprintln!("screenshot {}: {e}", path.display());
            }
            c.send_viewport_cmd(egui::ViewportCommand::Close);
            c.request_repaint();
        });
        ctx.request_repaint();
    }
}

fn write_png(path: &std::path::Path, img: &Arc<ColorImage>) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let [w, h] = img.size;
    let file = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::High);
    let mut writer = enc.write_header().map_err(std::io::Error::other)?;
    let mut rgb = Vec::with_capacity(w * h * 3);
    for p in &img.pixels {
        rgb.extend_from_slice(&[p.r(), p.g(), p.b()]);
    }
    writer.write_image_data(&rgb).map_err(std::io::Error::other)?;
    writer.finish().map_err(std::io::Error::other)
}
