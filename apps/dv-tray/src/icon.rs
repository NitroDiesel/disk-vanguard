//! The tray icon: a rounded square tinted by the worst drive state, with the hottest drive's temperature drawn in a
//! built-in 3 × 5 pixel font scaled to the icon size. Output is RGBA, top row first.

use crate::model::Level;

/// Digits 0–9 and '-', 3 × 5 pixels each, one row per byte (bit 2 is the left column).
const GLYPHS: [(char, [u8; 5]); 11] = [
    ('0', [0b111, 0b101, 0b101, 0b101, 0b111]),
    ('1', [0b010, 0b110, 0b010, 0b010, 0b111]),
    ('2', [0b111, 0b001, 0b111, 0b100, 0b111]),
    ('3', [0b111, 0b001, 0b111, 0b001, 0b111]),
    ('4', [0b101, 0b101, 0b111, 0b001, 0b001]),
    ('5', [0b111, 0b100, 0b111, 0b001, 0b111]),
    ('6', [0b111, 0b100, 0b111, 0b101, 0b111]),
    ('7', [0b111, 0b001, 0b010, 0b010, 0b010]),
    ('8', [0b111, 0b101, 0b111, 0b101, 0b111]),
    ('9', [0b111, 0b101, 0b111, 0b001, 0b111]),
    ('-', [0b000, 0b000, 0b111, 0b000, 0b000]),
];

/// Background and text colour per state.
fn colours(level: Level) -> ([u8; 3], [u8; 3]) {
    const WHITE: [u8; 3] = [255, 255, 255];
    match level {
        Level::Ok => ([0x2E, 0x9E, 0x4F], WHITE),
        // Dark text: white on amber is hard to read.
        Level::Warning => ([0xF0, 0xA0, 0x20], [0x20, 0x20, 0x20]),
        Level::Problem => ([0xD9, 0x3A, 0x3A], WHITE),
        Level::NoData => ([0x80, 0x80, 0x80], WHITE),
    }
}

/// The text on the icon: the temperature, or "--" without one.
pub fn label(temp: Option<i16>) -> String {
    temp.map(|t| t.clamp(-99, 999).to_string()).unwrap_or_else(|| "--".into())
}

/// Renders a `size` × `size` icon.
pub fn render(size: u32, level: Level, temp: Option<i16>) -> Vec<u8> {
    let n = size as usize;
    let mut px = vec![0u8; n * n * 4];
    let (bg, fg) = colours(level);
    let border = bg.map(|c| (u16::from(c) * 7 / 10) as u8);
    // Rounded corners: radius about an eighth of the size.
    let r = (size / 8).max(2) as i64;
    let s = i64::from(size);
    let inside = |x: i64, y: i64, inset: i64| {
        let (lo, hi) = (inset, s - 1 - inset);
        if x < lo || y < lo || x > hi || y > hi {
            return false;
        }
        let rr = r - inset;
        let cx = if x < lo + rr { lo + rr } else if x > hi - rr { hi - rr } else { x };
        let cy = if y < lo + rr { lo + rr } else if y > hi - rr { hi - rr } else { y };
        (x - cx).pow(2) + (y - cy).pow(2) <= rr.pow(2)
    };
    let mut put = |x: i64, y: i64, c: [u8; 3]| {
        let i = (y as usize * n + x as usize) * 4;
        px[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
    };
    for y in 0..s {
        for x in 0..s {
            if inside(x, y, 1) {
                put(x, y, bg);
            } else if inside(x, y, 0) {
                put(x, y, border);
            }
        }
    }

    let text = label(temp);
    let chars: Vec<[u8; 5]> = text.chars().filter_map(|c| GLYPHS.iter().find(|g| g.0 == c).map(|g| g.1)).collect();
    let k = chars.len() as i64;
    if k == 0 {
        return px;
    }
    // Inside the 1-pixel border; at 16 px two digits then fill the square at scale 2.
    let pad = (s / 16).max(1);
    let avail = s - 2 * pad;
    // The largest whole-pixel scale at which the text fits: k glyphs 3 wide with 1-unit gaps, 5 high.
    let scale = (1..=s).take_while(|sc| (4 * k - 1) * sc <= avail && 5 * sc <= avail).last().unwrap_or(1);
    let (w, h) = ((4 * k - 1) * scale, 5 * scale);
    let (x0, y0) = ((s - w) / 2, (s - h) / 2);
    for (i, rows) in chars.iter().enumerate() {
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..3 {
                if bits & (0b100 >> col) == 0 {
                    continue;
                }
                let gx = x0 + (i as i64 * 4 + col) * scale;
                let gy = y0 + row as i64 * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        if (0..s).contains(&(gx + dx)) && (0..s).contains(&(gy + dy)) {
                            put(gx + dx, gy + dy, fg);
                        }
                    }
                }
            }
        }
    }
    px
}

/// A rough text picture of an icon, for `--self-test`: `#` text, `o` background, `.` transparent.
pub fn ascii(size: u32, rgba: &[u8], level: Level) -> String {
    let fg = colours(level).1;
    let mut s = String::new();
    for row in rgba.chunks_exact(size as usize * 4) {
        for p in row.as_chunks::<4>().0 {
            s.push(if p[3] == 0 { '.' } else if p[..3] == fg { '#' } else { 'o' });
        }
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [u32; 4] = [16, 20, 24, 32];

    #[test]
    fn every_size_and_state_renders_inside_the_square() {
        for size in SIZES {
            for level in [Level::NoData, Level::Ok, Level::Warning, Level::Problem] {
                for temp in [None, Some(7), Some(41), Some(100), Some(-5)] {
                    let px = render(size, level, temp);
                    assert_eq!(px.len(), (size * size * 4) as usize);
                    // Corners are transparent, the centre is opaque.
                    assert_eq!(px[3], 0, "{size} {level:?}");
                    let c = ((size / 2 * size + size / 2) * 4 + 3) as usize;
                    assert_eq!(px[c], 255);
                    // Some text was drawn.
                    let fg = colours(level).1;
                    assert!(px.as_chunks::<4>().0.iter().any(|p| p[..3] == fg && p[3] == 255), "{size} {level:?} {temp:?}");
                }
            }
        }
    }

    #[test]
    fn two_digits_are_legible_at_16_px() {
        let px = render(16, Level::Ok, Some(41));
        let art = ascii(16, &px, Level::Ok);
        // At 16 px the digits are drawn at scale 2: each glyph column is two pixels wide.
        assert!(art.lines().any(|l| l.contains("##")), "{art}");
        assert_eq!(label(Some(41)), "41");
        assert_eq!(label(None), "--");
        assert_eq!(label(Some(1500)), "999");
    }

    /// Writes the icons as PNG files for a visual check when `DV_TRAY_ICON_DIR` is set.
    #[test]
    fn write_pngs_on_request() {
        let Some(dir) = std::env::var_os("DV_TRAY_ICON_DIR") else { return };
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        for size in SIZES {
            for (name, level, temp) in [("ok", Level::Ok, Some(41)), ("warn", Level::Warning, Some(52)), ("problem", Level::Problem, Some(68)), ("nodata", Level::NoData, None)] {
                let f = std::fs::File::create(dir.join(format!("{name}-{size}.png"))).unwrap();
                let mut e = png::Encoder::new(std::io::BufWriter::new(f), size, size);
                e.set_color(png::ColorType::Rgba);
                e.write_header().unwrap().write_image_data(&render(size, level, temp)).unwrap();
            }
        }
    }
}
