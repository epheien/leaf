use super::source::Picture;
use latex_rust::{layout_with_em_size_pt, parse, render_png, Dim, MathFont, MathStyle, PngOptions};
use ratatui::style::Color;
use std::sync::LazyLock;

// Rasterize above terminal resolution so fractional rules and scripts remain smooth.
const EM: u32 = 48;
const MAX_PIXELS: u64 = 8_000_000;
static FONT: LazyLock<Option<MathFont>> = LazyLock::new(|| MathFont::stix_two_math().ok());

pub(super) fn render(tex: &str, display: bool, color: Color) -> Option<Picture> {
    let font = FONT.as_ref()?;
    let style = if display {
        MathStyle::Display
    } else {
        MathStyle::Text
    };
    let options = PngOptions {
        font_size_pt: Dim::from_i64(12),
        dpi: Dim::from_i64(288),
        color: foreground(color),
        ..Default::default()
    };
    let tree =
        layout_with_em_size_pt(&parse(tex).ok()?, font, style, &options.font_size_pt).ok()?;
    let scale = Dim::from_i64(i64::from(EM));
    let w = (&tree.width * &scale).ceil_to_u32().ok()?;
    let h = ((&tree.height + &tree.depth) * &scale).ceil_to_u32().ok()?;
    if w == 0 || h == 0 || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return None;
    }
    Some(Picture {
        png: render_png(&tree, font, &options).ok()?,
        size: (w, h),
        png_size: (w, h),
    })
}

/// Match Kitty's centered, aspect-preserving virtual placement when Herdr
/// stretches a regular placement over the entire grid. Keep the glyph pixels
/// intact and round the transparent padding to the nearest pixel.
pub(super) fn canvas_size(
    (w, h): (u32, u32),
    (cols, rows): (u16, u16),
    (cw, ch): (u16, u16),
) -> Option<(u32, u32)> {
    let width = u64::from(cols) * u64::from(cw);
    let height = u64::from(rows) * u64::from(ch);
    let padded_w = (u64::from(h) * width + height / 2).checked_div(height)?;
    let padded_h = (u64::from(w) * height + width / 2).checked_div(width)?;
    let w = w.max(u32::try_from(padded_w).ok()?);
    let h = h.max(u32::try_from(padded_h).ok()?);
    (u64::from(w) * u64::from(h) <= MAX_PIXELS).then_some((w, h))
}

fn foreground(color: Color) -> latex_rust::Color {
    use Color::*;
    let rgb = match color {
        Rgb(r, g, b) => [r, g, b],
        Indexed(n @ 16..=231) => {
            let levels = [0, 95, 135, 175, 215, 255];
            let n = usize::from(n - 16);
            [levels[n / 36], levels[n / 6 % 6], levels[n % 6]]
        }
        Indexed(n @ 232..=255) => [8 + (n - 232) * 10; 3],
        standard => {
            const ANSI: [[u8; 3]; 16] = [
                [0, 0, 0],
                [128, 0, 0],
                [0, 128, 0],
                [128, 128, 0],
                [0, 0, 128],
                [128, 0, 128],
                [0, 128, 128],
                [192, 192, 192],
                [128, 128, 128],
                [255, 0, 0],
                [0, 255, 0],
                [255, 255, 0],
                [0, 0, 255],
                [255, 0, 255],
                [0, 255, 255],
                [255, 255, 255],
            ];
            let index = match standard {
                Black => 0,
                Red => 1,
                Green => 2,
                Yellow => 3,
                Blue => 4,
                Magenta => 5,
                Cyan => 6,
                Gray => 7,
                DarkGray => 8,
                LightRed => 9,
                LightGreen => 10,
                LightYellow => 11,
                LightBlue => 12,
                LightMagenta => 13,
                LightCyan => 14,
                Indexed(n) => usize::from(n),
                _ => 15,
            };
            ANSI[index]
        }
    };
    latex_rust::Color::rgb(rgb[0], rgb[1], rgb[2])
}

pub(super) fn grid(
    (w, h): (u32, u32),
    cell: (u16, u16),
    width: usize,
    display: bool,
) -> (u16, u16) {
    // Inline math shares one text row. Display math can use several rows for limits and fractions.
    let em = f64::from(cell.1) * if display { 1.25 } else { 0.9 };
    let mut scale = em / f64::from(EM);
    if !display {
        scale = scale.min(f64::from(cell.1) / f64::from(h));
    }
    let pixels = |n| (f64::from(n) * scale).round().max(1.0) as u32;
    super::kitty::grid((pixels(w), pixels(h)), cell, width)
}
