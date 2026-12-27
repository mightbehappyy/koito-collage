use std::io::Cursor;

use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use image::{
    DynamicImage, ImageFormat, Rgba, RgbaImage,
    imageops::{self, FilterType},
};
use imageproc::drawing::draw_text_mut;

use crate::koito::AlbumTileData;

pub struct RenderOptions {
    pub grid: u32,
    pub tile_size: u32,
    pub draw_labels: bool,
    pub draw_plays: bool,
    pub jpeg: bool,
}

pub fn load_font() -> Option<FontArc> {
    let mut candidates = Vec::new();
    if let Ok(custom) = std::env::var("FONT_PATH") {
        candidates.push(custom);
    }
    candidates.extend([
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf".to_string(),
        "/usr/share/fonts/TTF/DejaVuSans.ttf".to_string(),
        "/usr/share/fonts/noto/NotoSans-Regular.ttf".to_string(),
    ]);

    for path in candidates {
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(font) = FontArc::try_from_vec(bytes) {
                eprintln!("Loaded font: {path}");
                return Some(font);
            }
        }
    }

    eprintln!("Warning: no TTF font found; collage labels will be skipped.");
    None
}

pub fn render_grid(
    tiles: &[AlbumTileData],
    opts: &RenderOptions,
    font: Option<&FontArc>,
) -> image::ImageResult<Vec<u8>> {
    let dim = opts.grid * opts.tile_size;
    let mut canvas = RgbaImage::from_pixel(dim, dim, Rgba([18, 18, 22, 255]));
    let max_tiles = (opts.grid * opts.grid) as usize;

    for (idx, tile) in tiles.iter().take(max_tiles).enumerate() {
        let col = (idx as u32) % opts.grid;
        let row = (idx as u32) / opts.grid;
        let x0 = col * opts.tile_size;
        let y0 = row * opts.tile_size;

        let cell = match &tile.image_bytes {
            Some(raw) => match image::load_from_memory(raw) {
                Ok(img) => img
                    .resize_to_fill(opts.tile_size, opts.tile_size, FilterType::Lanczos3)
                    .to_rgba8(),
                Err(_) => {
                    RgbaImage::from_pixel(opts.tile_size, opts.tile_size, Rgba([38, 38, 46, 255]))
                }
            },
            None => RgbaImage::from_pixel(opts.tile_size, opts.tile_size, Rgba([38, 38, 46, 255])),
        };

        imageops::overlay(&mut canvas, &cell, x0 as i64, y0 as i64);

        if (opts.draw_labels || opts.draw_plays) && font.is_some() {
            let font = font.unwrap();
            draw_tile_overlay(&mut canvas, x0, y0, opts.tile_size, tile, opts, font);
        }
    }

    let dynamic = DynamicImage::ImageRgba8(canvas);
    let mut out = Cursor::new(Vec::new());
    if opts.jpeg {
        dynamic.to_rgb8().write_to(&mut out, ImageFormat::Jpeg)?;
    } else {
        dynamic.write_to(&mut out, ImageFormat::Png)?;
    }
    Ok(out.into_inner())
}

fn draw_tile_overlay(
    canvas: &mut RgbaImage,
    x0: u32,
    y0: u32,
    size: u32,
    tile: &AlbumTileData,
    opts: &RenderOptions,
    font: &FontArc,
) {
    let pad = ((size as f32) * 0.04).round().max(5.0) as i32;
    let max_text_w = (size as i32 - pad * 2).max(1) as f32;
    let title_px = (size as f32 * 0.068).clamp(10.0, 24.0);
    let sub_px = (size as f32 * 0.052).clamp(9.0, 18.0);
    let gap = 3.0_f32;

    let sub_text = if opts.draw_labels && opts.draw_plays {
        if tile.artist.is_empty() {
            format!("{} plays", tile.listen_count)
        } else {
            format!("{} · {} plays", tile.artist, tile.listen_count)
        }
    } else if opts.draw_plays {
        format!("{} plays", tile.listen_count)
    } else if !tile.artist.is_empty() {
        tile.artist.clone()
    } else {
        String::new()
    };

    let bar_h = ((title_px + sub_px + gap) * 1.9 + pad as f32 * 2.0)
        .round()
        .min(size as f32 * 0.45) as u32;
    apply_bottom_gradient(canvas, x0, y0, size, bar_h);

    let bottom = (y0 + size) as i32 - pad;
    let mut cursor_y = bottom;

    if !sub_text.is_empty() {
        let sub_scale = PxScale::from(sub_px);
        let clipped = truncate_to_width(&sub_text, font, sub_scale, max_text_w);
        cursor_y -= sub_px.round() as i32;
        draw_text_mut(
            canvas,
            Rgba([220, 220, 228, 255]),
            x0 as i32 + pad,
            cursor_y,
            sub_scale,
            font,
            &clipped,
        );
        cursor_y -= gap.round() as i32;
    }

    if opts.draw_labels {
        let title_scale = PxScale::from(title_px);
        let clipped = truncate_to_width(&tile.title, font, title_scale, max_text_w);
        cursor_y -= title_px.round() as i32;
        draw_text_mut(
            canvas,
            Rgba([255, 255, 255, 255]),
            x0 as i32 + pad,
            cursor_y,
            title_scale,
            font,
            &clipped,
        );
    }
}

fn apply_bottom_gradient(canvas: &mut RgbaImage, x0: u32, y0: u32, size: u32, bar_h: u32) {
    let start_y = y0 + size.saturating_sub(bar_h);
    for dy in 0..bar_h {
        let y = start_y + dy;
        let t = (dy + 1) as f32 / bar_h as f32;
        let alpha = (t.powf(1.25) * 0.85).clamp(0.0, 0.88);
        for dx in 0..size {
            let px = canvas.get_pixel_mut(x0 + dx, y);
            px[0] = (px[0] as f32 * (1.0 - alpha)) as u8;
            px[1] = (px[1] as f32 * (1.0 - alpha)) as u8;
            px[2] = (px[2] as f32 * (1.0 - alpha)) as u8;
        }
    }
}

fn truncate_to_width(text: &str, font: &FontArc, scale: PxScale, max_width: f32) -> String {
    let scaled = font.as_scaled(scale);
    let total_w: f32 = text
        .chars()
        .map(|c| scaled.h_advance(scaled.glyph_id(c)))
        .sum();
    if total_w <= max_width {
        return text.to_string();
    }

    let ellipsis = "…";
    let ellipsis_w: f32 = ellipsis
        .chars()
        .map(|c| scaled.h_advance(scaled.glyph_id(c)))
        .sum();
    let budget = (max_width - ellipsis_w).max(0.0);

    let mut out = String::new();
    let mut acc = 0.0;
    for ch in text.chars() {
        let w = scaled.h_advance(scaled.glyph_id(ch));
        if acc + w > budget {
            break;
        }
        out.push(ch);
        acc += w;
    }
    out.push_str(ellipsis);
    out
}
