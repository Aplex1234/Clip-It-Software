//! Renders `SubtitleTrack` (including TikTok/Shorts word-by-word highlight styles)
//! into a sparse variable-framerate RGBA PNG-in-MKV overlay file that Clip it!'s
//! bundled slim FFmpeg composites with a single O(1) `overlay` filter.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use ab_glyph::{Font, FontVec, GlyphId, PxScale, ScaleFont};
use anyhow::{ensure, Context, Result};
use image::codecs::png::{CompressionType, FilterType, PngEncoder};
use image::{ExtendedColorType, ImageEncoder};
use once_cell::unsync::OnceCell;

use crate::core::subtitles::{format_word_display, SubtitleTrack};

const BRAND_EXTRA_BOLD: &[u8] = include_bytes!("../../../assets/onboarding/Manrope-ExtraBold.ttf");

pub struct PreparedSubtitles {
    pub mkv_path: PathBuf,
    pub band_y: u32,
}

#[derive(Clone, Copy)]
struct Rgba(u8, u8, u8, u8);

fn parse_hex_rgb(hex: &str, fallback: (u8, u8, u8)) -> (u8, u8, u8) {
    if hex.len() == 7 && hex.starts_with('#') {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&hex[1..3], 16),
            u8::from_str_radix(&hex[3..5], 16),
            u8::from_str_radix(&hex[5..7], 16),
        ) {
            return (r, g, b);
        }
    }
    fallback
}

/// Relative luminance to pick high-contrast dark vs white text on a colored pill.
fn is_bright(r: u8, g: u8, b: u8) -> bool {
    (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32) > 155.0
}

struct SubtitleFonts {
    primary: FontVec,
    fallback: Option<FontVec>,
    symbol_fallback: OnceCell<Option<FontVec>>,
}

impl SubtitleFonts {
    fn load() -> Result<Self> {
        let (primary, fallback) = match FontVec::try_from_vec(BRAND_EXTRA_BOLD.to_vec()) {
            Ok(p) => (p, load_system_bold_font().ok()),
            Err(_) => (load_system_bold_font()?, None),
        };
        Ok(Self {
            primary,
            fallback,
            symbol_fallback: OnceCell::new(),
        })
    }

    /// Pick primary Manrope ExtraBold when it has the glyph, else fall back to system bold
    /// and finally a lazy-loaded symbol/emoji font for non-ASCII symbols.
    fn pick(&self, ch: char) -> (&FontVec, GlyphId) {
        let id = self.primary.glyph_id(ch);
        if id != GlyphId(0) || ch.is_whitespace() {
            return (&self.primary, id);
        }
        if let Some(ref fb) = self.fallback {
            let fb_id = fb.glyph_id(ch);
            if fb_id != GlyphId(0) {
                return (fb, fb_id);
            }
        }
        if let Some(sym) = self
            .symbol_fallback
            .get_or_init(|| load_symbol_fallback_font().ok())
        {
            let sym_id = sym.glyph_id(ch);
            if sym_id != GlyphId(0) {
                return (sym, sym_id);
            }
        }
        (&self.primary, id)
    }
}

fn load_symbol_fallback_font() -> Result<FontVec> {
    let windir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let fonts = windir.join("Fonts");
    for candidate in ["seguisym.ttf", "seguiemj.ttf"] {
        let path = fonts.join(candidate);
        if path.is_file() {
            if let Ok(bytes) = std::fs::read(&path) {
                if let Ok(font) = FontVec::try_from_vec(bytes) {
                    return Ok(font);
                }
            }
        }
    }
    anyhow::bail!("No symbol fallback font found")
}

fn load_system_bold_font() -> Result<FontVec> {
    let windir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let fonts = windir.join("Fonts");
    for candidate in ["segoeuib.ttf", "arialbd.ttf", "calibrib.ttf", "segoeui.ttf"] {
        let path = fonts.join(candidate);
        if path.is_file() {
            let bytes =
                std::fs::read(&path).with_context(|| format!("reading font {}", path.display()))?;
            if let Ok(font) = FontVec::try_from_vec(bytes) {
                return Ok(font);
            }
        }
    }
    anyhow::bail!("Could not load a system bold font for subtitles")
}

struct MappedWord {
    text: String,
    start: f64,
    end: f64,
}

struct MappedCue {
    start: f64,
    end: f64,
    words: Vec<MappedWord>,
}

fn map_cues(track: &SubtitleTrack, ranges: &[[f64; 2]]) -> Vec<MappedCue> {
    let mut out = Vec::new();
    let mut acc = 0.0;
    for &[lo, hi] in ranges {
        if hi <= lo + 0.005 {
            continue;
        }
        for cue in &track.cues {
            let mut words = Vec::new();
            for w in &cue.words {
                let text = format_word_display(&w.text, track.all_caps, track.hide_punctuation);
                if text.is_empty() {
                    continue;
                }
                let ov_s = w.start.max(lo);
                let ov_e = w.end.max(w.start + 0.05).min(hi);
                if ov_e > ov_s + 0.005 {
                    words.push(MappedWord {
                        text,
                        start: acc + (ov_s - lo),
                        end: acc + (ov_e - lo),
                    });
                }
            }
            if words.is_empty() {
                continue;
            }
            words.sort_by(|a, b| a.start.total_cmp(&b.start));
            let word_start = words.first().unwrap().start;
            let word_end = words.last().unwrap().end;
            let start = if cue.start >= lo && cue.start <= hi {
                word_start.min(acc + (cue.start - lo))
            } else {
                word_start
            };
            let end = if cue.end >= lo && cue.end <= hi {
                word_end.max(acc + (cue.end - lo))
            } else {
                word_end
            }
            .max(start + 0.08)
            .min(acc + (hi - lo));
            if end > start + 0.02 {
                out.push(MappedCue { start, end, words });
            }
        }
        acc += hi - lo;
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    for i in 0..out.len().saturating_sub(1) {
        if out[i].end > out[i + 1].start {
            out[i].end = out[i + 1].start;
        }
    }
    out.retain(|c| c.end > c.start + 0.02);
    out
}

fn measure_word(fonts: &SubtitleFonts, scale: PxScale, text: &str) -> f32 {
    let mut w = 0.0f32;
    let mut prev: Option<(*const FontVec, GlyphId)> = None;
    for ch in text.chars() {
        let (font, id) = fonts.pick(ch);
        let sf = font.as_scaled(scale);
        let ptr = font as *const FontVec;
        if let Some((p_font, p_id)) = prev {
            if p_font == ptr {
                w += sf.kern(p_id, id);
            }
        }
        w += sf.h_advance(id);
        prev = Some((ptr, id));
    }
    w
}

/// Lay out a cue's words across 1 or 2 centered lines within `max_width`.
struct WordBox {
    word_idx: usize,
    x: f32,
    y_baseline: f32,
    width: f32,
}

struct LineLayout {
    boxes: Vec<WordBox>,
    line_bounds: Vec<(f32, f32, f32, f32)>,
    font_px: f32,
    ascent: f32,
    descent: f32,
}

fn layout_cue(
    fonts: &SubtitleFonts,
    words: &[MappedWord],
    base_font_px: f32,
    band_w: u32,
    band_h: u32,
    extra_space_factor: f32,
) -> LineLayout {
    let max_w = (band_w as f32 * 0.84).max(60.0);
    let mut font_px = base_font_px;

    for _ in 0..4 {
        let scale = PxScale::from(font_px);
        let widest = words
            .iter()
            .map(|w| measure_word(fonts, scale, &w.text))
            .fold(0.0f32, f32::max);
        if widest <= max_w || font_px <= 16.0 {
            break;
        }
        font_px = (font_px * (max_w / widest) * 0.96).max(16.0);
    }

    let scale = PxScale::from(font_px);
    let sf = fonts.primary.as_scaled(scale);
    let space_w = sf
        .h_advance(fonts.primary.glyph_id(' '))
        .max(font_px * 0.28)
        * extra_space_factor;
    let widths: Vec<f32> = words
        .iter()
        .map(|w| measure_word(fonts, scale, &w.text))
        .collect();

    let total_one_line: f32 =
        widths.iter().sum::<f32>() + space_w * (words.len().saturating_sub(1) as f32);

    let lines: Vec<Vec<usize>> = if total_one_line <= max_w || words.len() <= 1 {
        vec![(0..words.len()).collect()]
    } else {
        let mut best_split = words.len() / 2;
        let mut best_max = f32::INFINITY;
        for split in 1..words.len() {
            let w1: f32 =
                widths[..split].iter().sum::<f32>() + space_w * (split.saturating_sub(1) as f32);
            let w2: f32 = widths[split..].iter().sum::<f32>()
                + space_w * ((words.len() - split).saturating_sub(1) as f32);
            let m = w1.max(w2);
            if m < best_max {
                best_max = m;
                best_split = split;
            }
        }
        if best_max > max_w && font_px > 16.0 {
            font_px = (font_px * (max_w / best_max) * 0.96).max(16.0);
            return layout_cue(fonts, words, font_px, band_w, band_h, extra_space_factor);
        }
        vec![
            (0..best_split).collect(),
            (best_split..words.len()).collect(),
        ]
    };

    let sf = fonts.primary.as_scaled(PxScale::from(font_px));
    let ascent = sf.ascent();
    let descent = sf.descent().abs();
    let line_h = (ascent + descent) * 1.18;
    let total_h = line_h * lines.len() as f32;
    let top_y = (band_h as f32 - total_h) * 0.5;

    let mut boxes = Vec::with_capacity(words.len());
    let mut line_bounds = Vec::with_capacity(lines.len());

    for (li, line) in lines.iter().enumerate() {
        let lw: f32 = line.iter().map(|&idx| widths[idx]).sum::<f32>()
            + space_w * (line.len().saturating_sub(1) as f32);
        let mut x = (band_w as f32 - lw) * 0.5;
        let baseline = top_y + li as f32 * line_h + ascent + (line_h - (ascent + descent)) * 0.5;
        let y0 = baseline - ascent;
        let y1 = baseline + descent;
        line_bounds.push((x, y0, x + lw, y1));
        for &idx in line {
            boxes.push(WordBox {
                word_idx: idx,
                x,
                y_baseline: baseline,
                width: widths[idx],
            });
            x += widths[idx] + space_w;
        }
    }

    LineLayout {
        boxes,
        line_bounds,
        font_px,
        ascent,
        descent,
    }
}

/// Alpha-blend `src` over `dst` in straight RGBA.
#[inline]
fn blend_over(dst: &mut [u8], src: Rgba) {
    let sa = src.3 as u32;
    if sa == 0 {
        return;
    }
    if sa == 255 || dst[3] == 0 {
        dst[0] = src.0;
        dst[1] = src.1;
        dst[2] = src.2;
        dst[3] = src.3;
        return;
    }
    let da = dst[3] as u32;
    let inv_sa = 255 - sa;
    let out_a = sa + (da * inv_sa + 127) / 255;
    if out_a == 0 {
        dst[3] = 0;
        return;
    }
    let r = (src.0 as u32 * sa + (dst[0] as u32 * da * inv_sa + 127) / 255) / out_a;
    let g = (src.1 as u32 * sa + (dst[1] as u32 * da * inv_sa + 127) / 255) / out_a;
    let b = (src.2 as u32 * sa + (dst[2] as u32 * da * inv_sa + 127) / 255) / out_a;
    dst[0] = r.min(255) as u8;
    dst[1] = g.min(255) as u8;
    dst[2] = b.min(255) as u8;
    dst[3] = out_a.min(255) as u8;
}

/// Draw an anti-aliased rounded rectangle into an RGBA canvas.
fn fill_rounded_rect(
    buf: &mut [u8],
    w: u32,
    h: u32,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    color: Rgba,
) {
    let r = radius.min((x1 - x0) * 0.5).min((y1 - y0) * 0.5).max(0.0);
    let ix0 = (x0.floor() as i32).max(0) as u32;
    let iy0 = (y0.floor() as i32).max(0) as u32;
    let ix1 = (x1.ceil() as i32).clamp(0, w as i32) as u32;
    let iy1 = (y1.ceil() as i32).clamp(0, h as i32) as u32;
    let cx0 = x0 + r;
    let cy0 = y0 + r;
    let cx1 = x1 - r;
    let cy1 = y1 - r;

    for y in iy0..iy1 {
        let py = y as f32 + 0.5;
        let dy = if py < cy0 {
            cy0 - py
        } else if py > cy1 {
            py - cy1
        } else {
            0.0
        };
        for x in ix0..ix1 {
            let px = x as f32 + 0.5;
            let dx = if px < cx0 {
                cx0 - px
            } else if px > cx1 {
                px - cx1
            } else {
                0.0
            };
            let cov = if dx == 0.0 && dy == 0.0 {
                1.0
            } else {
                let dist = (dx * dx + dy * dy).sqrt();
                (r + 0.5 - dist).clamp(0.0, 1.0)
            };
            if cov > 0.004 {
                let a = (color.3 as f32 * cov).round().clamp(0.0, 255.0) as u8;
                let off = ((y * w + x) * 4) as usize;
                blend_over(&mut buf[off..off + 4], Rgba(color.0, color.1, color.2, a));
            }
        }
    }
}

/// Rasterize text into a tight local alpha mask `(x_off, y_off, mw, mh, alpha)` so outline
/// dilation and drop shadow only touch pixels near the word.
fn rasterize_word_mask(
    fonts: &SubtitleFonts,
    scale: PxScale,
    text: &str,
    origin_x: f32,
    baseline_y: f32,
    pad: i32,
) -> Option<(i32, i32, usize, usize, Vec<u8>)> {
    let mut pen_x = origin_x;
    let mut prev: Option<(*const FontVec, GlyphId)> = None;
    let mut glyphs = Vec::new();
    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;

    for ch in text.chars() {
        let (font, id) = fonts.pick(ch);
        let sf = font.as_scaled(scale);
        let ptr = font as *const FontVec;
        if let Some((p_font, p_id)) = prev {
            if p_font == ptr {
                pen_x += sf.kern(p_id, id);
            }
        }
        let g = id.with_scale_and_position(scale, ab_glyph::point(pen_x, baseline_y));
        if let Some(og) = font.outline_glyph(g) {
            let bb = og.px_bounds();
            min_x = min_x.min(bb.min.x.floor() as i32);
            min_y = min_y.min(bb.min.y.floor() as i32);
            max_x = max_x.max(bb.max.x.ceil() as i32);
            max_y = max_y.max(bb.max.y.ceil() as i32);
            glyphs.push(og);
        }
        pen_x += sf.h_advance(id);
        prev = Some((ptr, id));
    }
    if glyphs.is_empty() || max_x <= min_x || max_y <= min_y {
        return None;
    }

    let ox = min_x - pad;
    let oy = min_y - pad;
    let mw = (max_x - min_x + pad * 2 + 1).max(1) as usize;
    let mh = (max_y - min_y + pad * 2 + 1).max(1) as usize;
    let mut mask = vec![0u8; mw * mh];

    for og in glyphs {
        let bb = og.px_bounds();
        let gx0 = bb.min.x.floor() as i32 - ox;
        let gy0 = bb.min.y.floor() as i32 - oy;
        og.draw(|x, y, cov| {
            let tx = gx0 + x as i32;
            let ty = gy0 + y as i32;
            if tx >= 0 && ty >= 0 && (tx as usize) < mw && (ty as usize) < mh {
                let idx = ty as usize * mw + tx as usize;
                let v = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
                if v > mask[idx] {
                    mask[idx] = v;
                }
            }
        });
    }
    Some((ox, oy, mw, mh, mask))
}

fn build_disk_offsets(radius: i32) -> Vec<(i32, i32)> {
    let mut offsets = Vec::new();
    let r2 = (radius as f32 + 0.35) * (radius as f32 + 0.35);
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            if (dx * dx + dy * dy) as f32 <= r2 {
                offsets.push((dx, dy));
            }
        }
    }
    offsets
}

fn draw_word_styled(
    buf: &mut [u8],
    w: u32,
    h: u32,
    fonts: &SubtitleFonts,
    font_px: f32,
    text: &str,
    origin_x: f32,
    baseline_y: f32,
    fill_rgb: (u8, u8, u8),
    outline_r: i32,
    disk: &[(i32, i32)],
    draw_shadow: bool,
) {
    let pad = outline_r + 6;
    let Some((ox, oy, mw, mh, mask)) = rasterize_word_mask(
        fonts,
        PxScale::from(font_px),
        text,
        origin_x,
        baseline_y,
        pad,
    ) else {
        return;
    };

    // Dilated outline mask via precomputed disk kernel.
    let mut outline = if outline_r > 0 {
        let mut out = vec![0u8; mw * mh];
        for y in 0..mh {
            let row = y * mw;
            for x in 0..mw {
                let v = mask[row + x];
                if v == 0 {
                    continue;
                }
                for &(dx, dy) in disk {
                    let nx = x as i32 + dx;
                    let ny = y as i32 + dy;
                    if nx >= 0 && ny >= 0 && (nx as usize) < mw && (ny as usize) < mh {
                        let nidx = ny as usize * mw + nx as usize;
                        if v > out[nidx] {
                            out[nidx] = v;
                        }
                    }
                }
            }
        }
        Some(out)
    } else {
        None
    };

    // Layered ambient + crisp drop shadow under the outline so text stays readable over bright highlights.
    if draw_shadow {
        let shadow_src = outline.as_ref().unwrap_or(&mask);
        let sy_near = (outline_r.max(2) as f32 * 0.7).round() as i32;
        let sy_far = (outline_r.max(2) as f32 * 1.35).round() as i32;
        for &(dy, alpha_scale) in &[(sy_far, 95u32), (sy_near, 155u32)] {
            for y in 0..mh {
                let ty = oy + y as i32 + dy;
                if ty < 0 || ty >= h as i32 {
                    continue;
                }
                for x in 0..mw {
                    let a = shadow_src[y * mw + x];
                    if a == 0 {
                        continue;
                    }
                    let tx = ox + x as i32;
                    if tx < 0 || tx >= w as i32 {
                        continue;
                    }
                    let sa = ((a as u32 * alpha_scale) / 255) as u8;
                    let off = ((ty as u32 * w + tx as u32) * 4) as usize;
                    blend_over(&mut buf[off..off + 4], Rgba(5, 4, 8, sa));
                }
            }
        }
    }

    // Crisp dark outline
    if let Some(ref out_mask) = outline.take() {
        for y in 0..mh {
            let ty = oy + y as i32;
            if ty < 0 || ty >= h as i32 {
                continue;
            }
            for x in 0..mw {
                let a = out_mask[y * mw + x];
                if a == 0 {
                    continue;
                }
                let tx = ox + x as i32;
                if tx < 0 || tx >= w as i32 {
                    continue;
                }
                let off = ((ty as u32 * w + tx as u32) * 4) as usize;
                blend_over(&mut buf[off..off + 4], Rgba(7, 6, 10, a));
            }
        }
    }

    // Crisp anti-aliased glyph fill
    for y in 0..mh {
        let ty = oy + y as i32;
        if ty < 0 || ty >= h as i32 {
            continue;
        }
        for x in 0..mw {
            let a = mask[y * mw + x];
            if a == 0 {
                continue;
            }
            let tx = ox + x as i32;
            if tx < 0 || tx >= w as i32 {
                continue;
            }
            let off = ((ty as u32 * w + tx as u32) * 4) as usize;
            blend_over(
                &mut buf[off..off + 4],
                Rgba(fill_rgb.0, fill_rgb.1, fill_rgb.2, a),
            );
        }
    }
}

fn encode_png_fast(rgba: &[u8], w: u32, h: u32) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity((w * h / 8) as usize);
    let encoder = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, FilterType::Sub);
    encoder
        .write_image(rgba, w, h, ExtendedColorType::Rgba8)
        .context("encoding subtitle overlay PNG")?;
    Ok(out)
}

fn render_cue_png(
    fonts: &SubtitleFonts,
    cue: &MappedCue,
    layout: &LineLayout,
    outline_r: i32,
    disk: &[(i32, i32)],
    active_word: Option<usize>,
    track: &SubtitleTrack,
    band_w: u32,
    band_h: u32,
    buf: &mut [u8],
) -> Result<Vec<u8>> {
    buf.fill(0);
    let text_rgb = parse_hex_rgb(&track.color, (255, 255, 255));
    let accent_rgb = parse_hex_rgb(&track.accent, (255, 225, 53));

    // Style 3 (Box): dark rounded backdrop behind each line with soft shadow.
    if track.style == 3 {
        let pad_x = layout.font_px * 0.36;
        let pad_y = layout.font_px * 0.16;
        let rad = layout.font_px * 0.22;
        for &(x0, y0, x1, y1) in &layout.line_bounds {
            fill_rounded_rect(
                buf,
                band_w,
                band_h,
                x0 - pad_x,
                y0 - pad_y + 4.0,
                x1 + pad_x,
                y1 + pad_y + 4.0,
                rad,
                Rgba(0, 0, 0, 115),
            );
            fill_rounded_rect(
                buf,
                band_w,
                band_h,
                x0 - pad_x,
                y0 - pad_y,
                x1 + pad_x,
                y1 + pad_y,
                rad,
                Rgba(11, 10, 15, 218),
            );
        }
    }

    // Style 1 (Pill): visually cap-centered colored rounded badge with soft shadow behind active word.
    if track.style == 1 {
        if let Some(aw) = active_word {
            if let Some(wb) = layout.boxes.iter().find(|b| b.word_idx == aw) {
                let pad_x = layout.font_px * 0.20;
                let top = wb.y_baseline - layout.ascent * 0.86 - layout.font_px * 0.10;
                let bot = wb.y_baseline + layout.descent * 0.72 + layout.font_px * 0.10;
                let rad = layout.font_px * 0.22;
                fill_rounded_rect(
                    buf,
                    band_w,
                    band_h,
                    wb.x - pad_x,
                    top + 4.0,
                    wb.x + wb.width + pad_x,
                    bot + 4.0,
                    rad,
                    Rgba(0, 0, 0, 130),
                );
                fill_rounded_rect(
                    buf,
                    band_w,
                    band_h,
                    wb.x - pad_x,
                    top,
                    wb.x + wb.width + pad_x,
                    bot,
                    rad,
                    Rgba(accent_rgb.0, accent_rgb.1, accent_rgb.2, 250),
                );
            }
        }
    }

    // Draw words (draw active word last so its pop/outline sits cleanly on top).
    for pass_active in [false, true] {
        for wb in &layout.boxes {
            let is_act = active_word == Some(wb.word_idx) && track.style <= 1;
            if is_act != pass_active {
                continue;
            }
            let word = &cue.words[wb.word_idx];
            match track.style {
                0 if is_act => {
                    // Pop: highlighted accent color + 14% centered pop scale + subtle upward lift.
                    let pop_px = layout.font_px * 1.14;
                    let pop_w = measure_word(fonts, PxScale::from(pop_px), &word.text);
                    let dx = (wb.width - pop_w) * 0.5;
                    let dy = (pop_px - layout.font_px) * 0.12 - layout.font_px * 0.04;
                    draw_word_styled(
                        buf,
                        band_w,
                        band_h,
                        fonts,
                        pop_px,
                        &word.text,
                        wb.x + dx,
                        wb.y_baseline + dy,
                        accent_rgb,
                        outline_r,
                        disk,
                        true,
                    );
                }
                1 if is_act => {
                    // Pill: automatic dark/light ink contrast inside the colored pill.
                    let pill_fg = if is_bright(accent_rgb.0, accent_rgb.1, accent_rgb.2) {
                        (19, 16, 22)
                    } else {
                        (255, 255, 255)
                    };
                    draw_word_styled(
                        buf,
                        band_w,
                        band_h,
                        fonts,
                        layout.font_px,
                        &word.text,
                        wb.x,
                        wb.y_baseline,
                        pill_fg,
                        0,
                        &[],
                        false,
                    );
                }
                3 => {
                    draw_word_styled(
                        buf,
                        band_w,
                        band_h,
                        fonts,
                        layout.font_px,
                        &word.text,
                        wb.x,
                        wb.y_baseline,
                        text_rgb,
                        0,
                        &[],
                        false,
                    );
                }
                _ => {
                    draw_word_styled(
                        buf,
                        band_w,
                        band_h,
                        fonts,
                        layout.font_px,
                        &word.text,
                        wb.x,
                        wb.y_baseline,
                        text_rgb,
                        outline_r,
                        disk,
                        true,
                    );
                }
            }
        }
    }

    encode_png_fast(buf, band_w, band_h)
}

// ============================================================================
// Minimal Matroska (EBML) writer for sparse RGBA PNG video stream (`MPNG`)
// ============================================================================

fn ebml_vint(n: usize) -> Vec<u8> {
    if n < 0x7f {
        vec![(0x80 | n) as u8]
    } else if n < 0x3fff {
        (0x4000u16 | n as u16).to_be_bytes().to_vec()
    } else if n < 0x1f_ffff {
        vec![
            (0x20 | (n >> 16)) as u8,
            ((n >> 8) & 0xff) as u8,
            (n & 0xff) as u8,
        ]
    } else {
        (0x1000_0000u32 | n as u32).to_be_bytes().to_vec()
    }
}

fn ebml_elem(id: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(id.len() + 4 + data.len());
    out.extend_from_slice(id);
    out.extend_from_slice(&ebml_vint(data.len()));
    out.extend_from_slice(data);
    out
}

fn ebml_uint(id: &[u8], val: u64) -> Vec<u8> {
    let bytes = if val == 0 {
        vec![0u8]
    } else {
        let b = val.to_be_bytes();
        let first = b.iter().position(|&x| x != 0).unwrap_or(7);
        b[first..].to_vec()
    };
    ebml_elem(id, &bytes)
}

fn write_png_mkv(path: &Path, w: u32, h: u32, frames: &[(u64, &[u8])]) -> Result<()> {
    let mut ebml_body = Vec::new();
    ebml_body.extend_from_slice(&ebml_elem(&[0x42, 0x82], b"matroska"));
    ebml_body.extend_from_slice(&ebml_uint(&[0x42, 0x87], 4));
    ebml_body.extend_from_slice(&ebml_uint(&[0x42, 0x85], 2));
    let ebml_hdr = ebml_elem(&[0x1a, 0x45, 0xdf, 0xa3], &ebml_body);

    let info = ebml_elem(
        &[0x15, 0x49, 0xa9, 0x66],
        &ebml_uint(&[0x2a, 0xd7, 0xb1], 1_000_000),
    );

    let mut bih = Vec::with_capacity(40);
    bih.extend_from_slice(&40u32.to_le_bytes());
    bih.extend_from_slice(&(w as i32).to_le_bytes());
    bih.extend_from_slice(&(h as i32).to_le_bytes());
    bih.extend_from_slice(&1u16.to_le_bytes());
    bih.extend_from_slice(&32u16.to_le_bytes());
    bih.extend_from_slice(b"MPNG");
    bih.extend_from_slice(&[0u8; 20]);

    let mut video_body = Vec::new();
    video_body.extend_from_slice(&ebml_uint(&[0xb0], u64::from(w)));
    video_body.extend_from_slice(&ebml_uint(&[0xba], u64::from(h)));
    let video = ebml_elem(&[0xe0], &video_body);

    let mut te_body = Vec::new();
    te_body.extend_from_slice(&ebml_uint(&[0xd7], 1));
    te_body.extend_from_slice(&ebml_uint(&[0x73, 0xc5], 1));
    te_body.extend_from_slice(&ebml_uint(&[0x83], 1));
    te_body.extend_from_slice(&ebml_elem(&[0x86], b"V_MS/VFW/FOURCC"));
    te_body.extend_from_slice(&ebml_elem(&[0x63, 0xa2], &bih));
    te_body.extend_from_slice(&video);
    let tracks = ebml_elem(&[0x16, 0x54, 0xae, 0x6b], &ebml_elem(&[0xae], &te_body));

    let mut f = BufWriter::new(File::create(path)?);
    f.write_all(&ebml_hdr)?;
    f.write_all(&[0x18, 0x53, 0x80, 0x67])?;
    f.write_all(&[0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff])?;
    f.write_all(&info)?;
    f.write_all(&tracks)?;

    for &(pts_ms, png_bytes) in frames {
        let mut sb = Vec::with_capacity(4 + png_bytes.len());
        sb.extend_from_slice(&[0x81, 0x00, 0x00, 0x80]);
        sb.extend_from_slice(png_bytes);
        let mut cluster_body = ebml_uint(&[0xe7], pts_ms);
        cluster_body.extend_from_slice(&ebml_elem(&[0xa3], &sb));
        f.write_all(&ebml_elem(&[0x1f, 0x43, 0xb6, 0x75], &cluster_body))?;
    }
    f.flush()?;
    Ok(())
}

/// Build the sparse RGBA subtitle overlay MKV in `scratch` for the kept pre-speed timeline.
pub fn prepare(
    track: &SubtitleTrack,
    ranges: &[[f64; 2]],
    export_dims: Option<(u32, u32)>,
    scratch: &Path,
) -> Result<Option<PreparedSubtitles>> {
    if track.is_empty() {
        return Ok(None);
    }
    let mapped = map_cues(track, ranges);
    if mapped.is_empty() {
        return Ok(None);
    }
    let (width, height) = export_dims.context("Could not determine video size for subtitles")?;
    ensure!(width > 0 && height > 0, "Invalid video size");

    let fonts = SubtitleFonts::load()?;
    let base_font_px = (height as f32 * 0.062 * track.scale as f32).clamp(16.0, 220.0);
    let band_w = width;
    let band_h =
        (((base_font_px * 4.0).ceil() as u32).div_ceil(2) * 2).clamp(64.min(height), height);
    let center_y = (track.y * height as f64).round() as i32;
    let band_y = (center_y - (band_h as i32 / 2)).clamp(0, (height - band_h) as i32) as u32;
    let band_y = (band_y / 2) * 2;

    let mut canvas = vec![0u8; (band_w * band_h * 4) as usize];
    let empty_png = encode_png_fast(&canvas, band_w, band_h)?;

    let mut rendered: Vec<Vec<u8>> = Vec::new();
    let mut timeline: Vec<(u64, Option<usize>)> = Vec::new();

    let push_event = |timeline: &mut Vec<(u64, Option<usize>)>, pts_ms: u64, img: Option<usize>| {
        if let Some(last) = timeline.last_mut() {
            if last.0 == pts_ms {
                last.1 = img;
                return;
            }
            if pts_ms < last.0 {
                return;
            }
        }
        timeline.push((pts_ms, img));
    };

    push_event(&mut timeline, 0, None);

    let per_word = track.style <= 1;
    let space_factor = match track.style {
        1 => 1.75,
        0 => 1.65,
        2 => 1.45,
        _ => 1.25,
    };
    for (ci, cue) in mapped.iter().enumerate() {
        let cue_start_ms = (cue.start * 1000.0).round().max(0.0) as u64;
        let next_start_ms = mapped
            .get(ci + 1)
            .map(|n| (n.start * 1000.0).round().max(0.0) as u64);
        let mut cue_end_ms = (cue.end * 1000.0).round().max(cue_start_ms as f64 + 16.0) as u64;
        if let Some(ns) = next_start_ms {
            if cue_end_ms > ns && ns > cue_start_ms {
                cue_end_ms = ns;
            }
        }

        let layout = layout_cue(
            &fonts,
            &cue.words,
            base_font_px,
            band_w,
            band_h,
            space_factor,
        );
        let outline_r = (layout.font_px * 0.088).round().clamp(3.0, 9.0) as i32;
        let disk = build_disk_offsets(outline_r);

        if per_word {
            for (wi, w) in cue.words.iter().enumerate() {
                let w_ms = if wi == 0 {
                    cue_start_ms
                } else {
                    (w.start * 1000.0)
                        .round()
                        .max(cue_start_ms as f64)
                        .min((cue_end_ms.saturating_sub(1)) as f64) as u64
                };
                let png = render_cue_png(
                    &fonts,
                    cue,
                    &layout,
                    outline_r,
                    &disk,
                    Some(wi),
                    track,
                    band_w,
                    band_h,
                    &mut canvas,
                )?;
                let idx = rendered.len();
                rendered.push(png);
                push_event(&mut timeline, w_ms, Some(idx));
            }
        } else {
            let png = render_cue_png(
                &fonts,
                cue,
                &layout,
                outline_r,
                &disk,
                None,
                track,
                band_w,
                band_h,
                &mut canvas,
            )?;
            let idx = rendered.len();
            rendered.push(png);
            push_event(&mut timeline, cue_start_ms, Some(idx));
        }

        push_event(&mut timeline, cue_end_ms, None);
    }

    let mkv_frames: Vec<(u64, &[u8])> = timeline
        .iter()
        .map(|&(pts, idx)| {
            let bytes = match idx {
                Some(i) => rendered[i].as_slice(),
                None => empty_png.as_slice(),
            };
            (pts, bytes)
        })
        .collect();

    let mkv_path = scratch.join("subtitles.mkv");
    write_png_mkv(&mkv_path, band_w, band_h, &mkv_frames)?;

    Ok(Some(PreparedSubtitles { mkv_path, band_y }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::subtitles::{SubtitleCue, SubtitleWord};

    #[test]
    fn renders_all_four_styles_to_valid_mkv() {
        let tmp = tempfile::tempdir().unwrap();
        for style in 0..=3u8 {
            let track = SubtitleTrack {
                style,
                all_caps: style == 0,
                hide_punctuation: style == 1,
                cues: vec![SubtitleCue {
                    start: 0.5,
                    end: 2.2,
                    words: vec![
                        SubtitleWord {
                            text: "Clip".into(),
                            start: 0.5,
                            end: 1.0,
                        },
                        SubtitleWord {
                            text: "that".into(),
                            start: 1.0,
                            end: 1.5,
                        },
                        SubtitleWord {
                            text: "now!".into(),
                            start: 1.5,
                            end: 2.2,
                        },
                    ],
                }],
                ..Default::default()
            };
            let sub = prepare(&track, &[[0.0, 4.0]], Some((1280, 720)), tmp.path())
                .unwrap()
                .expect("expected prepared MKV");
            assert!(sub.mkv_path.is_file());
            assert!(std::fs::metadata(&sub.mkv_path).unwrap().len() > 1000);
        }
    }

    #[test]
    fn map_cues_splits_cue_crossing_middle_cut() {
        let track = SubtitleTrack {
            cues: vec![SubtitleCue {
                start: 4.0,
                end: 10.5,
                words: vec![
                    SubtitleWord {
                        text: "KeepLeft".into(),
                        start: 4.0,
                        end: 4.8,
                    },
                    SubtitleWord {
                        text: "DropMid".into(),
                        start: 6.0,
                        end: 7.0,
                    },
                    SubtitleWord {
                        text: "KeepRight".into(),
                        start: 9.5,
                        end: 10.5,
                    },
                ],
            }],
            ..Default::default()
        };
        let mapped = map_cues(&track, &[[1.0, 5.0], [9.0, 12.0]]);
        assert_eq!(
            mapped.len(),
            2,
            "cue crossing middle cut should split into 2 cues"
        );
        assert_eq!(mapped[0].words.len(), 1);
        assert_eq!(mapped[0].words[0].text, "KeepLeft");
        assert!((mapped[0].start - 3.0).abs() < 1e-3);
        assert!((mapped[0].end - 3.8).abs() < 1e-3);

        assert_eq!(mapped[1].words.len(), 1);
        assert_eq!(mapped[1].words[0].text, "KeepRight");
        assert!((mapped[1].start - 4.5).abs() < 1e-3);
        assert!((mapped[1].end - 5.5).abs() < 1e-3);
    }

    #[test]
    fn handles_non_ascii_curly_quotes_emoji_and_blank_cues() {
        let tmp = tempfile::tempdir().unwrap();
        let track = SubtitleTrack {
            cues: vec![
                SubtitleCue {
                    start: 0.2,
                    end: 0.8,
                    words: vec![SubtitleWord {
                        text: "   ".into(),
                        start: 0.2,
                        end: 0.8,
                    }],
                },
                SubtitleCue {
                    start: 1.0,
                    end: 2.5,
                    words: vec![
                        SubtitleWord {
                            text: "“Wait…”".into(),
                            start: 1.0,
                            end: 1.7,
                        },
                        SubtitleWord {
                            text: "🔥".into(),
                            start: 1.7,
                            end: 2.5,
                        },
                    ],
                },
            ],
            ..Default::default()
        };
        let sub = prepare(&track, &[[0.0, 3.0]], Some((1280, 720)), tmp.path())
            .unwrap()
            .expect("expected prepared MKV");
        assert!(sub.mkv_path.is_file());
    }
}
