//! Still image viewer and non-destructive annotations. Mark coordinates are source pixels.
mod colors;
mod crop;
mod history;
mod sidebar;
use super::{
    bridge::{AppBridge, ExitAction},
    theme::*,
};
use crate::core::{clips::HistoryEntry, config, screenshot, winutil};
use ab_glyph::{point, Font, FontArc, ScaleFont};
use crossbeam_channel::{bounded, Receiver};
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Stroke, Vec2};
use image::{
    codecs::png::{CompressionType, FilterType, PngEncoder},
    imageops, RgbaImage,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone)]
enum Mark {
    Pen {
        points: Arc<Vec<Pos2>>,
        color: Color32,
        width: f32,
    },
    Text {
        at: Pos2,
        pixels: Arc<RgbaImage>,
        caption: Caption,
        preview: egui::TextureHandle,
    },
    Cover {
        rect: Rect,
        color: Color32,
        blur: bool,
    },
}

impl Mark {
    fn text_rect(&self) -> Option<Rect> {
        match self {
            Self::Text { at, preview, .. } => Some(Rect::from_min_size(*at, preview.size_vec2())),
            Self::Pen { .. } | Self::Cover { .. } => None,
        }
    }

    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Pen {
                    points: a,
                    color: c,
                    width: w,
                },
                Self::Pen {
                    points: b,
                    color,
                    width,
                },
            ) => Arc::ptr_eq(a, b) && c == color && w == width,
            (
                Self::Text {
                    at: a, pixels: p, ..
                },
                Self::Text { at, pixels, .. },
            ) => a == at && Arc::ptr_eq(p, pixels),
            (
                Self::Cover {
                    rect: r,
                    color: c,
                    blur: b,
                },
                Self::Cover { rect, color, blur },
            ) => r == rect && c == color && b == blur,
            _ => false,
        }
    }

    fn cover_rect(&self) -> Option<Rect> {
        match self {
            Self::Cover { rect, .. } => Some(*rect),
            Self::Pen { .. } | Self::Text { .. } => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CoverEdge {
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
}

impl CoverEdge {
    const ALL: [Self; 8] = [
        Self::Nw,
        Self::N,
        Self::Ne,
        Self::E,
        Self::Se,
        Self::S,
        Self::Sw,
        Self::W,
    ];

    fn has_w(self) -> bool {
        matches!(self, Self::Nw | Self::W | Self::Sw)
    }

    fn has_e(self) -> bool {
        matches!(self, Self::Ne | Self::E | Self::Se)
    }

    fn has_n(self) -> bool {
        matches!(self, Self::Nw | Self::N | Self::Ne)
    }

    fn has_s(self) -> bool {
        matches!(self, Self::Sw | Self::S | Self::Se)
    }

    fn pos_on(self, rect: Rect) -> Pos2 {
        let x = if self.has_w() {
            rect.left()
        } else if self.has_e() {
            rect.right()
        } else {
            rect.center().x
        };
        let y = if self.has_n() {
            rect.top()
        } else if self.has_s() {
            rect.bottom()
        } else {
            rect.center().y
        };
        Pos2::new(x, y)
    }

    fn cursor(self) -> egui::CursorIcon {
        match self {
            Self::Nw | Self::Se => egui::CursorIcon::ResizeNwSe,
            Self::Ne | Self::Sw => egui::CursorIcon::ResizeNeSw,
            Self::N | Self::S => egui::CursorIcon::ResizeVertical,
            Self::E | Self::W => egui::CursorIcon::ResizeHorizontal,
        }
    }
}

#[derive(Clone, Copy)]
enum CoverDrag {
    Move {
        index: usize,
        origin: Pos2,
        start_rect: Rect,
    },
    Resize {
        index: usize,
        edge: CoverEdge,
        origin: Pos2,
        start_rect: Rect,
    },
    Create {
        origin: Pos2,
        index: Option<usize>,
    },
}

/// Editor header height and the space around its image and panels.
const HEADER: f32 = 60.;
const PAD: f32 = 18.;
const MAX_COVERS: usize = 16;
/// Blur radius as a share of the image height, matching the video editor.
const BLUR_STRENGTH: f32 = 0.027;

#[derive(Clone, Copy, PartialEq)]
enum Style {
    Outline,
    Box,
    Plain,
}

#[derive(Clone)]
struct Caption {
    text: String,
    color: Color32,
    style: Style,
    scale: f32,
}

impl Default for Caption {
    fn default() -> Self {
        Self {
            text: String::new(),
            color: Color32::WHITE,
            style: Style::Outline,
            scale: 1.,
        }
    }
}

fn fit_origin(center: Pos2, dims: Vec2, bounds: Vec2) -> Pos2 {
    (center - dims * 0.5)
        .min((bounds - dims).to_pos2())
        .max(Pos2::ZERO)
        .round()
}

fn fit_in_view(center: Pos2, dims: Vec2, view: Rect) -> Pos2 {
    view.min + fit_origin((center - view.min).to_pos2(), dims, view.size()).to_vec2()
}

fn dilate_1d(src: &[u8], dst: &mut [u8], prefix: &mut [u8], suffix: &mut [u8], radius: usize) {
    let n = src.len();
    if n == 0 {
        return;
    }
    let block = radius * 2 + 1;
    for start in (0..n).step_by(block) {
        let end = (start + block).min(n);
        prefix[start] = src[start];
        for j in (start + 1)..end {
            prefix[j] = prefix[j - 1].max(src[j]);
        }
        suffix[end - 1] = src[end - 1];
        for j in (start..end - 1).rev() {
            suffix[j] = suffix[j + 1].max(src[j]);
        }
    }
    for (i, out) in dst.iter_mut().enumerate() {
        let lo = i.saturating_sub(radius);
        let hi = (i + radius).min(n - 1);
        *out = if lo == 0 {
            prefix[hi]
        } else if hi == n - 1 && lo / block == hi / block {
            suffix[lo]
        } else {
            suffix[lo].max(prefix[hi])
        };
    }
}

fn outline_alpha(img: &RgbaImage, bg: &mut RgbaImage, radius: u32) {
    let (w, h, r) = (img.width() as usize, img.height() as usize, radius as usize);
    let span = w.max(h);
    let mut line = vec![0u8; span];
    let mut col_out = vec![0u8; h];
    let mut prefix = vec![0u8; span];
    let mut suffix = vec![0u8; span];
    let mut mask = vec![0u8; w * h];
    let src_raw = img.as_raw();
    for y in 0..h {
        let row = &src_raw[y * w * 4..(y + 1) * w * 4];
        let mut any = 0u8;
        for (dst, px) in line[..w].iter_mut().zip(row.chunks_exact(4)) {
            *dst = px[3];
            any |= px[3];
        }
        if any != 0 {
            dilate_1d(
                &line[..w],
                &mut mask[y * w..(y + 1) * w],
                &mut prefix[..w],
                &mut suffix[..w],
                r,
            );
        }
    }
    let bg_raw = bg.as_mut();
    for x in 0..w {
        let mut any = 0u8;
        for y in 0..h {
            let a = mask[y * w + x];
            line[y] = a;
            any |= a;
        }
        if any != 0 {
            dilate_1d(
                &line[..h],
                &mut col_out,
                &mut prefix[..h],
                &mut suffix[..h],
                r,
            );
            for y in 0..h {
                bg_raw[(y * w + x) * 4 + 3] = col_out[y];
            }
        }
    }
}

fn label(caption: &Caption, bounds: Vec2) -> anyhow::Result<RgbaImage> {
    static FONT: std::sync::OnceLock<Option<FontArc>> = std::sync::OnceLock::new();
    let text = caption.text.trim();
    let color = caption.color;
    let font = FONT
        .get_or_init(|| {
            [
                r"C:\Windows\Fonts\segoeuib.ttf",
                r"C:\Windows\Fonts\segoeui.ttf",
                r"C:\Windows\Fonts\arial.ttf",
            ]
            .iter()
            .find_map(|p| FontArc::try_from_vec(std::fs::read(p).ok()?).ok())
        })
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("Couldn't load a text font."))?;
    let unit = font.as_scaled(1.);
    let advance: f32 = text.chars().map(|c| unit.h_advance(unit.glyph_id(c))).sum();
    let size = (bounds.y * 0.105 * caption.scale)
        .min(bounds.x * 0.96 / (advance + 0.4))
        .clamp(1., 400.);
    let pad = (size * 0.12).ceil();
    let radius = (size * 0.035).ceil() as u32;
    let scaled = font.as_scaled(size);
    let mut x = pad;
    let mut glyphs = Vec::new();
    for ch in text.chars() {
        let id = scaled.glyph_id(ch);
        anyhow::ensure!(id.0 != 0, "This font can't display that character.");
        let glyph = id.with_scale_and_position(size, point(x, scaled.ascent() + pad));
        if let Some(outline) = font.outline_glyph(glyph) {
            glyphs.push(outline);
        }
        x += scaled.h_advance(id);
    }
    let w = (x + pad).ceil() as u32;
    let h = (size + pad * 2.).ceil() as u32;
    anyhow::ensure!(
        w <= bounds.x as u32 && h <= bounds.y as u32,
        "Text won't fit this image."
    );
    let mut img = RgbaImage::new(w, h);
    for glyph in glyphs {
        let bounds = glyph.px_bounds();
        glyph.draw(|x, y, a| {
            let x = x as i32 + bounds.min.x as i32;
            let y = y as i32 + bounds.min.y as i32;
            if let Some(p) = img.get_pixel_mut_checked(x as u32, y as u32) {
                *p = image::Rgba([color.r(), color.g(), color.b(), (a * 255.).round() as u8]);
            }
        });
    }
    if caption.style == Style::Plain {
        return Ok(img);
    }
    let contrast = if color.r() as u32 * 3 + color.g() as u32 * 6 + (color.b() as u32) < 750 {
        255
    } else {
        0
    };
    let mut bg = RgbaImage::from_pixel(
        w,
        h,
        image::Rgba([
            contrast,
            contrast,
            contrast,
            if caption.style == Style::Box { 192 } else { 0 },
        ]),
    );
    if caption.style == Style::Outline {
        // Dilate the glyph mask in two O(w * h) passes to give it a contrasting edge.
        outline_alpha(&img, &mut bg, radius);
    }
    imageops::overlay(&mut bg, &img, 0, 0);
    Ok(bg)
}

fn ink(img: &mut RgbaImage, a: Pos2, b: Pos2, color: Color32, width: f32) {
    let delta = b - a;
    let radius = width * 0.5;
    let reach = radius + 0.5;
    let reach2 = reach * reach;
    // Sample the capsule only around this segment, with an antialiased edge.
    let lo = a.min(b) - Vec2::splat(radius + 1.);
    let hi = a.max(b) + Vec2::splat(radius + 1.);
    let len2 = delta.length_sq().max(0.0001);
    let [cr, cg, cb, _] = color.to_array();
    let [rf, gf, bf] = [cr as f32, cg as f32, cb as f32];
    let x0 = (lo.x as u32).min(img.width());
    let x1 = (hi.x.ceil() as u32).min(img.width());
    let y0 = (lo.y as u32).min(img.height());
    let y1 = (hi.y.ceil() as u32).min(img.height());
    for y in y0..y1 {
        let py = y as f32 + 0.5;
        for x in x0..x1 {
            let p = Pos2::new(x as f32 + 0.5, py);
            let t = ((p - a).dot(delta) / len2).clamp(0., 1.);
            let d2 = p.distance_sq(a + delta * t);
            if d2 >= reach2 {
                continue;
            }
            let alpha = (reach - d2.sqrt()).min(1.);
            let pixel = img.get_pixel_mut(x, y);
            if alpha >= 1. {
                pixel.0 = [cr, cg, cb, 255];
            } else {
                let inv = 1. - alpha;
                pixel.0[0] = (pixel.0[0] as f32 * inv + rf * alpha).round() as u8;
                pixel.0[1] = (pixel.0[1] as f32 * inv + gf * alpha).round() as u8;
                pixel.0[2] = (pixel.0[2] as f32 * inv + bf * alpha).round() as u8;
                pixel.0[3] = 255;
            }
        }
    }
}

fn box_blur_radii(sigma: f32) -> [usize; 3] {
    if !sigma.is_finite() || sigma <= 0.25 {
        return [0, 0, 0];
    }
    let s2 = sigma * sigma;
    let w_ideal = (4.0 * s2 + 1.0).sqrt();
    let mut wl = w_ideal.floor() as i32;
    if wl % 2 == 0 {
        wl -= 1;
    }
    wl = wl.max(1);
    let wu = wl + 2;
    let m_ideal =
        (12.0 * s2 - 3.0 * (wl * wl) as f32 - 12.0 * wl as f32 - 9.0) / (-4.0 * wl as f32 - 4.0);
    let m = m_ideal.round().clamp(0.0, 3.0) as usize;
    let rl = ((wl - 1) / 2) as usize;
    let ru = ((wu - 1) / 2) as usize;
    [
        if 0 < m { rl } else { ru },
        if 1 < m { rl } else { ru },
        if 2 < m { rl } else { ru },
    ]
}

fn box_blur_pass(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize, horizontal: bool) {
    if radius == 0 || w == 0 || h == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let window = (radius * 2 + 1) as u32;
    let half = window / 2;
    if horizontal {
        for y in 0..h {
            let row = y * w * 4;
            let mut sum = [0u32; 4];
            let first = &src[row..row + 4];
            for c in 0..4 {
                sum[c] = first[c] as u32 * (radius as u32 + 1);
            }
            for x in 1..=radius {
                let cx = x.min(w - 1);
                let p = &src[row + cx * 4..row + cx * 4 + 4];
                for c in 0..4 {
                    sum[c] += p[c] as u32;
                }
            }
            for x in 0..w {
                let out = &mut dst[row + x * 4..row + x * 4 + 4];
                for c in 0..4 {
                    out[c] = ((sum[c] + half) / window) as u8;
                }
                let rem_x = x.saturating_sub(radius);
                let add_x = (x + radius + 1).min(w - 1);
                let rem = &src[row + rem_x * 4..row + rem_x * 4 + 4];
                let add = &src[row + add_x * 4..row + add_x * 4 + 4];
                for c in 0..4 {
                    sum[c] = sum[c] + add[c] as u32 - rem[c] as u32;
                }
            }
        }
    } else {
        let stride = w * 4;
        for x in 0..w {
            let col = x * 4;
            let mut sum = [0u32; 4];
            let first = &src[col..col + 4];
            for c in 0..4 {
                sum[c] = first[c] as u32 * (radius as u32 + 1);
            }
            for y in 1..=radius {
                let cy = y.min(h - 1);
                let p = &src[cy * stride + col..cy * stride + col + 4];
                for c in 0..4 {
                    sum[c] += p[c] as u32;
                }
            }
            for y in 0..h {
                let out = &mut dst[y * stride + col..y * stride + col + 4];
                for c in 0..4 {
                    out[c] = ((sum[c] + half) / window) as u8;
                }
                let rem_y = y.saturating_sub(radius);
                let add_y = (y + radius + 1).min(h - 1);
                let rem = &src[rem_y * stride + col..rem_y * stride + col + 4];
                let add = &src[add_y * stride + col..add_y * stride + col + 4];
                for c in 0..4 {
                    sum[c] = sum[c] + add[c] as u32 - rem[c] as u32;
                }
            }
        }
    }
}

/// Fast 3-pass separable box blur approximating a Gaussian blur of standard deviation `sigma`.
fn gaussian_blur_rgba(img: &RgbaImage, sigma: f32) -> RgbaImage {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w == 0 || h == 0 {
        return img.clone();
    }
    let mut buf_a = img.as_raw().clone();
    let mut buf_b = vec![0u8; buf_a.len()];
    for r in box_blur_radii(sigma) {
        if r == 0 {
            continue;
        }
        box_blur_pass(&buf_a, &mut buf_b, w, h, r, true);
        box_blur_pass(&buf_b, &mut buf_a, w, h, r, false);
    }
    RgbaImage::from_raw(img.width(), img.height(), buf_a).unwrap_or_else(|| img.clone())
}

fn apply_cover(img: &mut RgbaImage, rect: Rect, color: Color32, blur: bool) {
    let x0 = (rect.left().floor().max(0.) as u32).min(img.width());
    let y0 = (rect.top().floor().max(0.) as u32).min(img.height());
    let x1 = (rect.right().ceil().max(0.) as u32).min(img.width());
    let y1 = (rect.bottom().ceil().max(0.) as u32).min(img.height());
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    if blur {
        let patch = imageops::crop_imm(img, x0, y0, x1 - x0, y1 - y0).to_image();
        let sigma = img.height() as f32 * BLUR_STRENGTH;
        let blurred = gaussian_blur_rgba(&patch, sigma);
        imageops::replace(img, &blurred, x0 as i64, y0 as i64);
    } else {
        let px = image::Rgba([color.r(), color.g(), color.b(), 255]);
        for y in y0..y1 {
            for x in x0..x1 {
                img.put_pixel(x, y, px);
            }
        }
    }
}

/// Draw marks in order. `scale` maps source pixels to `img`, so previews match the saved file.
fn compose(img: &mut RgbaImage, marks: &[Mark], scale: f32) {
    let at_scale = |p: Pos2| (p.to_vec2() * scale).to_pos2();
    for mark in marks {
        match mark {
            Mark::Text { at, pixels, .. } => {
                let at = at_scale(*at);
                if scale == 1. {
                    imageops::overlay(img, pixels.as_ref(), at.x as i64, at.y as i64);
                } else {
                    let side = |v: u32| ((v as f32 * scale).round() as u32).max(1);
                    let label = imageops::resize(
                        pixels.as_ref(),
                        side(pixels.width()),
                        side(pixels.height()),
                        imageops::FilterType::Triangle,
                    );
                    imageops::overlay(img, &label, at.x.round() as i64, at.y.round() as i64);
                }
            }
            Mark::Pen {
                points,
                color,
                width,
            } => {
                if points.len() == 1 {
                    let p = at_scale(points[0]);
                    ink(img, p, p, *color, *width * scale);
                }
                for pair in points.windows(2) {
                    ink(
                        img,
                        at_scale(pair[0]),
                        at_scale(pair[1]),
                        *color,
                        *width * scale,
                    );
                }
            }
            Mark::Cover { rect, color, blur } => apply_cover(
                img,
                Rect::from_min_max(at_scale(rect.min), at_scale(rect.max)),
                *color,
                *blur,
            ),
        }
    }
}

fn render(path: &Path, marks: &[Mark]) -> anyhow::Result<RgbaImage> {
    let mut img = image::open(path)?.into_rgba8();
    compose(&mut img, marks, 1.);
    Ok(img)
}

/// Preview of one blur cover. The saved image blurs everything beneath the cover, including
/// earlier drawings and text, so the preview blurs the same layers at reduced size.
struct Blur {
    below: Vec<Mark>,
    under: Arc<RgbaImage>,
    rect: Rect,
    texture: egui::TextureHandle,
    uv: Rect,
}

fn save_copy(folder: &Path, image: &RgbaImage) -> anyhow::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let temp = tempfile::NamedTempFile::new_in(folder)?;
    {
        use image::ImageEncoder;
        use std::io::{BufWriter, Write};
        let mut out = BufWriter::new(temp.as_file());
        let encoder =
            PngEncoder::new_with_quality(&mut out, CompressionType::Default, FilterType::Adaptive);
        let (w, h) = image.dimensions();
        if image.pixels().all(|p| p[3] == 255) {
            let rgb: image::RgbImage = image::buffer::ConvertBuffer::convert(image);
            encoder.write_image(&rgb, w, h, image::ExtendedColorType::Rgb8)?;
        } else {
            encoder.write_image(image, w, h, image::ExtendedColorType::Rgba8)?;
        }
        out.flush()?;
    }
    let name = chrono::Local::now()
        .format("Screenshot %Y-%m-%d %H-%M-%S-%3f (edit).png")
        .to_string();
    let new_path = folder.join(name);
    temp.persist_noclobber(&new_path)?;
    Ok(new_path)
}

fn texture(ctx: &egui::Context, image: &RgbaImage) -> egui::TextureHandle {
    ctx.load_texture(
        "screenshot",
        egui::ColorImage::from_rgba_unmultiplied(
            [image.width() as usize, image.height() as usize],
            image.as_raw(),
        ),
        egui::TextureOptions::LINEAR,
    )
}

/// What the pen draws.
#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Free,
    Arrow,
    Box,
}

impl Shape {
    /// Arrows and boxes are saved as a few straight pen strokes.
    fn points(self, from: Pos2, to: Pos2, width: f32) -> Vec<Pos2> {
        match self {
            Self::Free => vec![from, to],
            Self::Box => vec![
                from,
                Pos2::new(to.x, from.y),
                to,
                Pos2::new(from.x, to.y),
                from,
            ],
            Self::Arrow => {
                let line = from - to;
                let head = line.normalized() * (width * 4.).max(12.).min(line.length() * 0.6);
                let side = |angle: f32| to + egui::emath::Rot2::from_angle(angle) * head;
                vec![from, to, side(0.55), to, side(-0.55)]
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Tool {
    Pen,
    Text,
    Cover,
}

pub(super) struct Viewer {
    entry: HistoryEntry,
    editing: bool,
    tool: Tool,
    shape: Shape,
    /// Rarely used text settings are unfolded.
    more: bool,
    color: Color32,
    thickness: u32,
    caption: Caption,
    cover_color: Color32,
    cover_blur: bool,
    selected: Option<usize>,
    inline: bool,
    focus_text: bool,
    drag_offset: Option<Vec2>,
    resize: Option<(f32, Vec2, Pos2)>,
    cover_drag: Option<CoverDrag>,
    marks: Vec<Mark>,
    view: Rect,
    crop: Option<crop::Crop>,
    history: history::History,

    drawing: bool,
    preview: Option<egui::TextureHandle>,
    preview_pixels: Option<Arc<RgbaImage>>,
    blur_base: Option<Arc<RgbaImage>>,
    blurs: std::collections::HashMap<usize, Blur>,
    original: Vec2,
    loading: Option<Receiver<Option<(Vec2, RgbaImage)>>>,
    job: Option<Receiver<Result<Option<HistoryEntry>, String>>>,
    notice: String,
    discard: bool,
    exit: Option<ExitAction>,
}

impl Viewer {
    pub fn new(entry: HistoryEntry, editing: bool) -> Self {
        let (tx, rx) = bounded(1);
        let path = entry.file.clone();
        let _ = std::thread::Builder::new()
            .name("screenshot-view".into())
            .spawn(move || {
                let _ = tx.send(image::open(path).ok().map(|image| {
                    let dims = Vec2::new(image.width() as f32, image.height() as f32);
                    let preview = if dims.max_elem() > 2048. {
                        image.thumbnail(2048, 2048)
                    } else {
                        image
                    };
                    (dims, preview.into_rgba8())
                }));
            });
        Self {
            entry,
            editing,
            tool: Tool::Pen,
            shape: Shape::Free,
            more: false,
            color: Color32::from_rgb(255, 85, 81),
            thickness: 7,
            caption: Caption::default(),
            cover_color: Color32::BLACK,
            cover_blur: false,
            selected: None,
            inline: false,
            focus_text: false,
            drag_offset: None,
            resize: None,
            cover_drag: None,
            marks: Vec::new(),
            view: Rect::ZERO,
            crop: None,
            history: history::History::default(),

            drawing: false,
            preview: None,
            preview_pixels: None,
            blur_base: None,
            blurs: Default::default(),
            original: Vec2::ZERO,
            loading: Some(rx),
            job: None,
            notice: String::new(),
            discard: false,
            exit: None,
        }
    }

    pub fn request_exit(&mut self, exit: ExitAction) {
        self.exit = Some(exit);
        self.discard = true;
    }

    /// Make way for another file. `None` means wait for a save or for the user's answer.
    pub fn give_way(&mut self, asked: bool) -> Option<bool> {
        if self.job.is_some() || self.exit.is_some() {
            return None;
        }
        if !self.dirty() {
            return Some(true);
        }
        if asked && !self.discard {
            return Some(false);
        }
        self.discard = true;
        None
    }

    pub fn asking_to_discard(&self) -> bool {
        self.discard
    }

    fn export(&mut self, bridge: &AppBridge, copy: bool) {
        let mut entry = self.entry.clone();
        let marks = self.marks.clone();
        let view = self.view;
        let ctrl = bridge.ctrl.clone();
        let (tx, rx) = bounded(1);
        let work = move || -> anyhow::Result<Option<HistoryEntry>> {
            let path = Path::new(&entry.file);
            let image = crop::finish(render(path, &marks)?, view);
            if copy {
                screenshot::copy_image(&image)?;
                return Ok(None);
            }
            // Edits of a picture from elsewhere on the PC belong with the other screenshots.
            let folder = if entry.in_library() {
                path.parent()
                    .ok_or_else(|| anyhow::anyhow!("Missing screenshot folder"))?
                    .to_path_buf()
            } else {
                config::screenshots_folder(&ctrl.lock().settings_arc())
            };
            let saved = save_copy(&folder, &image)?;
            entry.file = saved.to_string_lossy().into_owned();
            let mut c = ctrl.lock();
            c.register_edit(entry);
            Ok(c.history.last().cloned())
        };
        match bridge.start_export(move || {
            let _ = tx.send(work().map_err(|e| {
                log::warn!("Screenshot action failed: {e}");
                if copy {
                    "Couldn't copy. Try again."
                } else {
                    "Couldn't save. Check the folder."
                }
                .to_string()
            }));
        }) {
            Ok(()) => {
                self.job = Some(rx);
                self.notice = if copy { "Copying..." } else { "Saving..." }.into();
            }
            Err(e) => self.notice = e.into(),
        }
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok(Some((dims, img))) => {
                    self.original = dims;
                    self.view = Rect::from_min_size(Pos2::ZERO, dims);
                    self.thickness = (dims.min_elem() / 160.).round().clamp(2., 24.) as u32;
                    self.preview = Some(texture(ctx, &img));
                    self.preview_pixels = Some(Arc::new(img));
                    self.blur_base = None;
                    self.blurs.clear();
                    self.loading = None;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => (),
                _ => {
                    self.loading = None;
                    self.notice = "Couldn't open this image.".into();
                }
            }
        }
        if let Some(rx) = &self.job {
            match rx.try_recv() {
                Ok(Ok(Some(entry))) => {
                    *self = Self::new(entry, false);
                    self.notice = "Copy saved to Library".into();
                }
                Ok(Ok(None)) => {
                    self.notice = "Copied".into();
                    self.job = None;
                }
                Ok(Err(e)) => {
                    self.notice = e;
                    self.job = None;
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.notice = "Action interrupted. Try again.".into();
                    self.job = None;
                }
                _ => (),
            }
        }
        if self.loading.is_some() || self.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(40));
        }
    }

    fn dirty(&self) -> bool {
        !self.marks.is_empty() || self.view.size() != self.original
    }

    fn begin_caption_change(&mut self) {
        if !self.history.grouping {
            self.checkpoint();
            self.history.grouping = true;
        }
    }

    fn refresh_blurs(&mut self, ctx: &egui::Context) {
        let marks = &self.marks;
        self.blurs
            .retain(|i, _| matches!(marks.get(*i), Some(Mark::Cover { blur: true, .. })));
        if !marks
            .iter()
            .any(|m| matches!(m, Mark::Cover { blur: true, .. }))
        {
            return;
        }
        let Some(pixels) = &self.preview_pixels else {
            return;
        };
        let base = self.blur_base.get_or_insert_with(|| {
            if pixels.height() > 540 {
                let (w, h) = ((pixels.width() / 2).max(1), (pixels.height() / 2).max(1));
                Arc::new(imageops::resize(
                    pixels.as_ref(),
                    w,
                    h,
                    imageops::FilterType::Triangle,
                ))
            } else {
                Arc::clone(pixels)
            }
        });
        let scale = base.width() as f32 / self.original.x;
        for (i, mark) in marks.iter().enumerate() {
            let Mark::Cover {
                rect, blur: true, ..
            } = mark
            else {
                continue;
            };
            let below = &marks[..i];
            let cached = self.blurs.get(&i).filter(|b| {
                b.below.len() == i && b.below.iter().zip(below).all(|(a, b)| a.same(b))
            });
            if cached.is_some_and(|b| b.rect == *rect) {
                continue;
            }
            let under = match cached {
                Some(b) => Arc::clone(&b.under),
                None if below.is_empty() => Arc::clone(base),
                None => {
                    let mut img = base.as_ref().clone();
                    compose(&mut img, below, scale);
                    Arc::new(img)
                }
            };
            let (min, max) = (rect.min.to_vec2() * scale, rect.max.to_vec2() * scale);
            let x0 = (min.x.floor().max(0.) as u32).min(under.width() - 1);
            let y0 = (min.y.floor().max(0.) as u32).min(under.height() - 1);
            let x1 = (max.x.ceil().max(0.) as u32).clamp(x0 + 1, under.width());
            let y1 = (max.y.ceil().max(0.) as u32).clamp(y0 + 1, under.height());
            let patch = imageops::crop_imm(under.as_ref(), x0, y0, x1 - x0, y1 - y0).to_image();
            let patch = gaussian_blur_rgba(&patch, under.height() as f32 * BLUR_STRENGTH);
            let origin = Vec2::new(x0 as f32, y0 as f32);
            let dims = Vec2::new((x1 - x0) as f32, (y1 - y0) as f32);
            self.blurs.insert(
                i,
                Blur {
                    below: below.to_vec(),
                    under,
                    rect: *rect,
                    texture: texture(ctx, &patch),
                    uv: Rect::from_min_max(
                        ((min - origin) / dims).to_pos2(),
                        ((max - origin) / dims).to_pos2(),
                    ),
                },
            );
        }
    }

    fn cover_count(&self) -> usize {
        self.marks
            .iter()
            .filter(|m| matches!(m, Mark::Cover { .. }))
            .count()
    }

    fn selected_cover(&self) -> Option<usize> {
        let i = self.selected?;
        matches!(self.marks.get(i), Some(Mark::Cover { .. })).then_some(i)
    }

    fn selected_text(&self) -> Option<usize> {
        let i = self.selected?;
        matches!(self.marks.get(i), Some(Mark::Text { .. })).then_some(i)
    }

    fn select_cover(&mut self, index: usize) {
        if let Some(Mark::Cover { color, blur, .. }) = self.marks.get(index) {
            self.selected = Some(index);
            self.cover_color = *color;
            self.cover_blur = *blur;
        }
    }

    fn add_default_cover(&mut self) {
        if self.cover_count() >= MAX_COVERS || self.view.width() <= 0. || self.view.height() <= 0. {
            return;
        }
        let idx = self.cover_count();
        let y0 = (0.44 + (idx % 4) as f32 * 0.13).min(0.88);
        let y1 = (y0 + 0.12).min(1.0);
        let size = self.view.size();
        let rect = Rect::from_min_max(
            self.view.min + Vec2::new(size.x * 0.35, size.y * y0),
            self.view.min + Vec2::new(size.x * 0.65, size.y * y1),
        );
        self.checkpoint();
        self.marks.push(Mark::Cover {
            rect,
            color: self.cover_color,
            blur: self.cover_blur,
        });
        self.selected = Some(self.marks.len() - 1);
        self.notice.clear();
    }

    /// The layer under the pointer. Clicking again reaches the ones underneath, and dragging
    /// keeps hold of the selected one.
    fn layer_at(&self, clicked: bool, contains: impl Fn(&Mark) -> bool) -> Option<usize> {
        let below = |end: usize| self.marks[..end].iter().rposition(&contains);
        match self
            .selected
            .filter(|&i| self.marks.get(i).is_some_and(&contains))
        {
            Some(i) if !clicked => Some(i),
            Some(i) => below(i).or_else(|| below(self.marks.len())),
            None => below(self.marks.len()),
        }
    }

    fn select_text(&mut self, index: usize) {
        if let Some(Mark::Text { caption, .. }) = self.marks.get(index) {
            self.selected = Some(index);
            self.caption = caption.clone();
        }
    }

    /// Select the newest layer the current tool edits. With none left, forget the old caption so
    /// the next style or color change can't add a second copy of it.
    fn select_last(&mut self) {
        self.selected = None;
        match self.tool {
            Tool::Pen => {}
            Tool::Text => match self
                .marks
                .iter()
                .rposition(|m| matches!(m, Mark::Text { .. }))
            {
                Some(i) => self.select_text(i),
                None => self.caption.text.clear(),
            },
            Tool::Cover => {
                if let Some(i) = self
                    .marks
                    .iter()
                    .rposition(|m| matches!(m, Mark::Cover { .. }))
                {
                    self.select_cover(i);
                }
            }
        }
    }

    fn set_tool(&mut self, tool: Tool, ctx: &egui::Context) {
        self.finish_inline(ctx);
        self.crop = None;
        self.cover_drag = None;
        if self.tool != tool {
            self.tool = tool;
            self.select_last();
            if tool == Tool::Cover && self.selected.is_none() {
                self.add_default_cover();
            }
        }
        self.focus_text = tool == Tool::Text;
    }

    fn remove_selected(&mut self) {
        let Some(i) = self.selected.filter(|i| *i < self.marks.len()) else {
            return;
        };
        self.checkpoint();
        self.marks.remove(i);
        self.cover_drag = None;
        self.inline = false;
        self.select_last();
        self.notice.clear();
    }

    fn refresh_caption(&mut self, ctx: &egui::Context) {
        self.notice.clear();
        if self.caption.text.trim().is_empty() {
            if let Some(i) = self.selected_text() {
                self.selected = None;
                self.begin_caption_change();
                self.marks.remove(i);
            }
            return;
        }
        let pixels = match label(&self.caption, self.view.size()) {
            Ok(img) => img,
            Err(e) => {
                self.notice = e.to_string();
                if let Some(Mark::Text { caption, .. }) =
                    self.selected_text().map(|i| &self.marks[i])
                {
                    self.caption = caption.clone();
                } else {
                    self.caption.text.clear();
                }
                return;
            }
        };
        self.begin_caption_change();
        let center = self
            .selected_text()
            .and_then(|i| self.marks[i].text_rect())
            .map(|rect| rect.center())
            .unwrap_or(self.view.min + self.view.size() * Vec2::new(0.5, 0.87));
        let preview = texture(ctx, &pixels);
        let mark = Mark::Text {
            at: fit_in_view(center, preview.size_vec2(), self.view),
            pixels: Arc::new(pixels),
            caption: self.caption.clone(),
            preview,
        };
        if let Some(i) = self.selected_text() {
            self.marks[i] = mark;
        } else {
            self.selected = Some(self.marks.len());
            self.marks.push(mark);
        }
    }

    fn finish_inline(&mut self, ctx: &egui::Context) {
        if self.inline && self.caption.text.trim().is_empty() {
            self.refresh_caption(ctx);
        }
        self.inline = false;
    }

    fn pen_input(&mut self, ui: &egui::Ui, response: egui::Response, r: Rect, scale: f32) {
        let offset = self.view.min.to_vec2();
        let map = |p: Pos2| ((p - r.min) / scale + offset).to_pos2();
        let response = response.on_hover_cursor(egui::CursorIcon::Crosshair);
        if response.drag_started() || (response.clicked() && self.shape == Shape::Free) {
            if let Some(pos) = ui
                .input(|i| i.pointer.press_origin())
                .or(response.interact_pointer_pos())
            {
                self.checkpoint();
                self.marks.push(Mark::Pen {
                    points: Arc::new(vec![map(r.clamp(pos))]),
                    color: self.color,
                    width: self.thickness as f32,
                });
                self.drawing = true;
                self.notice.clear();
            }
        }
        if self.drawing {
            if let (Some(pos), Some(Mark::Pen { points, width, .. })) =
                (response.interact_pointer_pos(), self.marks.last_mut())
            {
                let pt = map(r.clamp(pos));
                if self.shape != Shape::Free {
                    *points = Arc::new(self.shape.points(points[0], pt, *width));
                } else if points.last().is_none_or(|p| p.distance(pt) > 0.4) {
                    Arc::make_mut(points).push(pt);
                }
            }
            if !response.dragged() {
                self.drawing = false;
            }
        }
    }

    fn cover_input(&mut self, ui: &egui::Ui, response: &egui::Response, r: Rect, scale: f32) {
        let offset = self.view.min.to_vec2();
        let map = |p: Pos2| ((p - r.min) / scale + offset).to_pos2();
        let screen_rect = |rect: Rect| {
            Rect::from_min_size(
                r.min + (rect.min.to_vec2() - offset) * scale,
                rect.size() * scale,
            )
        };
        let selected_rect = self
            .selected_cover()
            .and_then(|i| self.marks[i].cover_rect())
            .map(screen_rect);
        let hit_edge = |p: Pos2| -> Option<CoverEdge> {
            let rect = selected_rect?;
            CoverEdge::ALL.into_iter().find(|edge| {
                Rect::from_center_size(edge.pos_on(rect), Vec2::splat(16.)).contains(p)
            })
        };
        let clicked = response.clicked();
        let hit_cover = |pos: Pos2| {
            let p = map(pos);
            self.layer_at(clicked, |m| {
                m.cover_rect().is_some_and(|rect| rect.contains(p))
            })
        };

        let hover = response.hover_pos();
        match self.cover_drag {
            Some(CoverDrag::Resize { edge, .. }) => ui.ctx().set_cursor_icon(edge.cursor()),
            Some(CoverDrag::Move { .. }) => ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing),
            Some(CoverDrag::Create { .. }) => ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair),
            None => {
                if let Some(edge) = hover.and_then(hit_edge) {
                    ui.ctx().set_cursor_icon(edge.cursor());
                } else if hover.and_then(hit_cover).is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
                } else {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
                }
            }
        }

        let origin = ui
            .input(|i| i.pointer.press_origin())
            .or(response.interact_pointer_pos());
        if response.drag_started() {
            if let Some(pos) = origin {
                if let (Some(edge), Some(idx)) = (hit_edge(pos), self.selected_cover()) {
                    if let Some(start_rect) = self.marks[idx].cover_rect() {
                        self.checkpoint();
                        self.cover_drag = Some(CoverDrag::Resize {
                            index: idx,
                            edge,
                            origin: map(pos),
                            start_rect,
                        });
                    }
                } else if let Some(idx) = hit_cover(pos) {
                    self.select_cover(idx);
                    if let Some(start_rect) = self.marks[idx].cover_rect() {
                        self.checkpoint();
                        self.cover_drag = Some(CoverDrag::Move {
                            index: idx,
                            origin: map(pos),
                            start_rect,
                        });
                    }
                } else if self.cover_count() < MAX_COVERS {
                    self.cover_drag = Some(CoverDrag::Create {
                        origin: map(r.clamp(pos)),
                        index: None,
                    });
                }
            }
        } else if response.clicked() {
            if let Some(pos) = origin {
                if let Some(idx) = hit_cover(pos) {
                    self.select_cover(idx);
                } else if hit_edge(pos).is_none() {
                    self.selected = None;
                }
            }
        }

        let min_span = (12. / scale).max(2.);
        if let Some(pos) = response.interact_pointer_pos() {
            let cur = map(r.clamp(pos));
            match self.cover_drag {
                Some(CoverDrag::Resize {
                    index,
                    edge,
                    origin: start_p,
                    start_rect,
                }) => {
                    let delta = cur - start_p;
                    let mut x0 = start_rect.left();
                    let mut y0 = start_rect.top();
                    let mut x1 = start_rect.right();
                    let mut y1 = start_rect.bottom();
                    let min_x = min_span.min((x1 - x0).max(1.));
                    let min_y = min_span.min((y1 - y0).max(1.));
                    if edge.has_w() {
                        x0 = (x0 + delta.x).max(self.view.left()).min(x1 - min_x);
                    }
                    if edge.has_e() {
                        x1 = (x1 + delta.x).min(self.view.right()).max(x0 + min_x);
                    }
                    if edge.has_n() {
                        y0 = (y0 + delta.y).max(self.view.top()).min(y1 - min_y);
                    }
                    if edge.has_s() {
                        y1 = (y1 + delta.y).min(self.view.bottom()).max(y0 + min_y);
                    }
                    if let Some(Mark::Cover { rect, .. }) = self.marks.get_mut(index) {
                        *rect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
                    }
                }
                Some(CoverDrag::Move {
                    index,
                    origin: start_p,
                    start_rect,
                }) => {
                    let delta = cur - start_p;
                    // A crop can leave the view smaller than the cover, which swaps the two limits.
                    let a = self.view.min - start_rect.min;
                    let b = self.view.max - start_rect.max;
                    let Vec2 { x: dx, y: dy } = delta.clamp(a.min(b), a.max(b));
                    if let Some(Mark::Cover { rect, .. }) = self.marks.get_mut(index) {
                        *rect = start_rect.translate(Vec2::new(dx, dy));
                    }
                }
                Some(CoverDrag::Create {
                    origin: start_p,
                    index,
                }) => {
                    let next = Rect::from_two_pos(start_p, cur).intersect(self.view);
                    if let Some(idx) = index {
                        let min_w = min_span.min(self.view.width());
                        let min_h = min_span.min(self.view.height());
                        let x0 = next.left().min(self.view.right() - min_w);
                        let y0 = next.top().min(self.view.bottom() - min_h);
                        let x1 = next.right().max(x0 + min_w).min(self.view.right());
                        let y1 = next.bottom().max(y0 + min_h).min(self.view.bottom());
                        if let Some(Mark::Cover { rect, .. }) = self.marks.get_mut(idx) {
                            *rect = Rect::from_min_max(Pos2::new(x0, y0), Pos2::new(x1, y1));
                        }
                    } else if (cur - start_p).length() * scale >= 6. {
                        self.checkpoint();
                        self.marks.push(Mark::Cover {
                            rect: next,
                            color: self.cover_color,
                            blur: self.cover_blur,
                        });
                        let idx = self.marks.len() - 1;
                        self.selected = Some(idx);
                        self.cover_drag = Some(CoverDrag::Create {
                            origin: start_p,
                            index: Some(idx),
                        });
                        self.notice.clear();
                    }
                }
                None => {}
            }
        }
        if !response.dragged() {
            self.cover_drag = None;
        }
    }

    fn text_input(
        &mut self,
        ui: &egui::Ui,
        response: &egui::Response,
        r: Rect,
        scale: f32,
    ) -> bool {
        let offset = self.view.min.to_vec2();
        let map = |p: Pos2| ((p - r.min) / scale + offset).to_pos2();
        let screen_rect = |rect: Rect| {
            Rect::from_min_size(
                r.min + (rect.min.to_vec2() - offset) * scale,
                rect.size() * scale,
            )
        };
        let selected_rect = self
            .selected
            .and_then(|i| self.marks[i].text_rect())
            .map(screen_rect);
        let handle =
            selected_rect.map(|rect| Rect::from_center_size(rect.right_bottom(), Vec2::splat(24.)));
        let on_handle = |p: Pos2| handle.is_some_and(|h| h.contains(p));
        let clicked = response.clicked() && !response.double_clicked();
        let hit = |pos: Pos2| {
            let p = map(pos);
            self.layer_at(clicked, |m| {
                m.text_rect().is_some_and(|rect| rect.contains(p))
            })
        };
        let origin = ui
            .input(|i| i.pointer.press_origin())
            .or(response.interact_pointer_pos());
        let hit_handle = origin.is_some_and(on_handle);
        let hover = response.hover_pos();
        let (under_hover, under_press) = (hover.and_then(hit), origin.and_then(hit));
        if response.drag_started() && hit_handle {
            self.resize = selected_rect
                .zip(origin)
                .map(|(rect, from)| (self.caption.scale, rect.size().max(Vec2::splat(1.)), from));
        }
        if self.resize.is_some() || hover.is_some_and(on_handle) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
        } else if self.drag_offset.is_some() || under_hover.is_some() {
            ui.ctx().set_cursor_icon(if response.dragged() {
                egui::CursorIcon::Grabbing
            } else {
                egui::CursorIcon::Grab
            });
        }
        let mut focus_inline = false;
        if let (Some((start, dims, from)), Some(pos)) =
            (self.resize, response.interact_pointer_pos())
        {
            let next =
                (start * (1. + 2. * (pos - from).dot(dims) / dims.length_sq())).clamp(0.4, 2.5);
            if (next - self.caption.scale).abs() > 0.001 {
                self.caption.scale = next;
                self.refresh_caption(ui.ctx());
            }
        } else if (response.clicked() || response.drag_started()) && !hit_handle {
            if let Some(pos) = origin {
                if let Some(i) = under_press {
                    if response.drag_started() {
                        self.checkpoint();
                    }
                    if let Mark::Text { at, caption, .. } = &self.marks[i] {
                        focus_inline = response.double_clicked();
                        self.inline = focus_inline;
                        self.selected = Some(i);
                        self.caption = caption.clone();
                        self.drag_offset = Some(map(pos) - *at);
                    }
                } else if response.clicked() && !self.inline {
                    if let Some(i) = self.selected {
                        self.checkpoint();
                        if let Mark::Text { at, preview, .. } = &mut self.marks[i] {
                            *at = fit_in_view(map(pos), preview.size_vec2(), self.view);
                        }
                    }
                }
            }
        }
        if let (Some(delta), Some(i), Some(pos)) = (
            self.drag_offset,
            self.selected,
            response.interact_pointer_pos(),
        ) {
            if let Mark::Text { at, preview, .. } = &mut self.marks[i] {
                let dims = preview.size_vec2();
                *at = fit_in_view(map(pos) - delta + dims * 0.5, dims, self.view);
            }
        }
        if !response.dragged() {
            self.drag_offset = None;
            self.resize = None;
        }
        focus_inline
    }

    fn inline_editor(&mut self, ui: &mut egui::Ui, r: Rect, rect: Rect, focus_inline: bool) {
        let font = (rect.height() * 0.64).clamp(16., 58.);
        let size = Vec2::new((rect.width() + 36.).max(156.).min(r.width()), font + 20.);
        let bounds = Rect::from_min_size(
            r.min + fit_origin(rect.center() - r.min.to_vec2(), size, r.size()).to_vec2(),
            size,
        );
        let mut overlay = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(bounds)
                .layout(egui::Layout::top_down(egui::Align::Center)),
        );
        let input = egui::TextEdit::singleline(&mut self.caption.text)
            .id(egui::Id::new("screenshot-inline-caption"))
            .char_limit(100)
            .font(egui::FontId::proportional(font))
            .horizontal_align(egui::Align::Center)
            .desired_width(f32::INFINITY)
            .margin(egui::Margin::symmetric(7, 5))
            .show(&mut overlay);
        if focus_inline {
            input.response.request_focus();
            let mut state = input.state;
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(self.caption.text.chars().count()),
                )));
            state.store(ui.ctx(), input.response.id);
        }
        if input.response.changed() && !self.caption.text.trim().is_empty() {
            self.refresh_caption(ui.ctx());
        }
        if !focus_inline && !input.response.has_focus() {
            self.finish_inline(ui.ctx());
        }
    }

    fn canvas(&mut self, ui: &mut egui::Ui, size: Vec2) {
        let Some(image_id) = self.preview.as_ref().map(|t| t.id()) else {
            ui.add_space(40.);
            if self.loading.is_some() {
                ui.spinner();
            }
            ui.add_space(40.);
            return;
        };
        let active = self.editing && self.job.is_none() && !self.discard;
        let uv = Rect::from_min_max(
            (self.view.min.to_vec2() / self.original).to_pos2(),
            (self.view.max.to_vec2() / self.original).to_pos2(),
        );
        let response = ui.add(egui::Image::new((image_id, size)).uv(uv).sense(if active {
            Sense::click_and_drag()
        } else {
            Sense::hover()
        }));
        let r = response.rect;
        let scale = r.width() / self.view.width();
        let offset = self.view.min.to_vec2() * scale;
        let mut focus_inline = false;
        if self.tool != Tool::Text || !active || self.selected_text().is_none() {
            self.inline = false;
        }
        if active && self.crop.is_none() {
            match self.tool {
                Tool::Pen => self.pen_input(ui, response.clone(), r, scale),
                Tool::Text => focus_inline = self.text_input(ui, &response, r, scale),
                Tool::Cover => self.cover_input(ui, &response, r, scale),
            }
        }
        self.refresh_blurs(ui.ctx());
        let mut inline_rect = None;
        let mut selected_cover_rect = None;
        let painter = ui.painter_at(r);
        for (index, mark) in self.marks.iter().enumerate() {
            match mark {
                Mark::Pen {
                    points,
                    color,
                    width,
                } => {
                    let screen = |p: &Pos2| r.min + p.to_vec2() * scale - offset;
                    if points.len() == 1 {
                        painter.circle_filled(screen(&points[0]), width * scale / 2., *color);
                    } else if points.len() <= 5 {
                        // Round every corner like the saved image. Sharp turns would spike otherwise.
                        for pair in points.windows(2) {
                            painter.line_segment(
                                [screen(&pair[0]), screen(&pair[1])],
                                Stroke::new(width * scale, *color),
                            );
                        }
                        for point in points.iter() {
                            painter.circle_filled(screen(point), width * scale / 2., *color);
                        }
                    } else {
                        painter.add(egui::Shape::line(
                            points.iter().map(screen).collect(),
                            Stroke::new(width * scale, *color),
                        ));
                    }
                }
                Mark::Cover { rect, color, blur } => {
                    let screen = Rect::from_min_size(
                        r.min + rect.min.to_vec2() * scale - offset,
                        rect.size() * scale,
                    );
                    if *blur {
                        if let Some(blur) = self.blurs.get(&index) {
                            painter.image(blur.texture.id(), screen, blur.uv, Color32::WHITE);
                        } else {
                            painter.rect_filled(screen, 0., Color32::from_black_alpha(180));
                        }
                    } else {
                        painter.rect_filled(screen, 0., *color);
                    }
                    if active
                        && self.crop.is_none()
                        && self.tool == Tool::Cover
                        && self.selected == Some(index)
                        && r.intersects(screen)
                    {
                        selected_cover_rect = Some(screen);
                    }
                }
                Mark::Text {
                    at, preview: label, ..
                } => {
                    let rect = Rect::from_min_size(
                        r.min + at.to_vec2() * scale - offset,
                        label.size_vec2() * scale,
                    );
                    if active
                        && self.crop.is_none()
                        && self.tool == Tool::Text
                        && self.selected == Some(index)
                        && r.intersects(rect)
                    {
                        if self.inline {
                            inline_rect = Some(rect);
                            continue;
                        }
                        painter.rect_stroke(
                            rect,
                            3.,
                            Stroke::new(2_f32, Color32::from_black_alpha(145)),
                            egui::StrokeKind::Outside,
                        );
                        painter.rect_stroke(
                            rect,
                            3.,
                            Stroke::new(1_f32, Color32::WHITE),
                            egui::StrokeKind::Outside,
                        );
                        if r.contains(rect.right_bottom()) {
                            ui.painter().circle(
                                rect.right_bottom(),
                                5.5,
                                Color32::WHITE,
                                Stroke::new(1.5_f32, Color32::BLACK),
                            );
                        }
                    }
                    painter.image(
                        label.id(),
                        rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
                        Color32::WHITE,
                    );
                }
            }
        }
        if let Some(screen) = selected_cover_rect {
            let clipped = screen.intersect(r);
            painter.rect_stroke(
                clipped,
                0.,
                Stroke::new(2_f32, Color32::from_black_alpha(153)),
                egui::StrokeKind::Outside,
            );
            painter.rect_stroke(
                clipped,
                0.,
                Stroke::new(1_f32, Color32::WHITE),
                egui::StrokeKind::Outside,
            );
            let grip_stroke = Stroke::new(1.2_f32, Color32::from_rgb(0x18, 0x18, 0x18));
            for edge in CoverEdge::ALL {
                let pos = edge.pos_on(screen);
                if r.expand(1.).contains(pos) {
                    ui.painter().rect(
                        Rect::from_center_size(pos, Vec2::splat(10.)),
                        egui::CornerRadius::same(3),
                        Color32::WHITE,
                        grip_stroke,
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
        if active {
            if let Some(crop) = &mut self.crop {
                crop.interact(ui, &response, self.view);
            }
        }
        if let Some(rect) = inline_rect {
            self.inline_editor(ui, r, rect, focus_inline);
        }
    }

    /// Returns true when the changes should be thrown away.
    fn discard_row(&mut self, ui: &mut egui::Ui) -> bool {
        ui.strong("Discard your changes?");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let discard = danger_button(ui, None, "Discard", 32.).clicked();
            if secondary_button(ui, None, "Keep editing", 32.).clicked() {
                self.discard = false;
                self.exit = None;
            }
            discard
        })
        .inner
    }

    /// Return true when this viewer can be removed.
    pub fn show(&mut self, ctx: &egui::Context, bridge: &std::sync::Arc<AppBridge>) -> bool {
        self.poll(ctx);
        if self.inline && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.finish_inline(ctx);
        }
        let mut close = false;
        let mut discard = false;
        let mut save = false;
        let mut copy = false;
        let busy = self.job.is_some();
        let screen = ctx.screen_rect().size();
        let frame = super::theme::dialog_frame(0).inner_margin(0);
        let modal = if self.editing {
            // Size from the original image, never the tool or crop, so nothing jumps while editing.
            let side = (screen.x * 0.24).clamp(248., 310.);
            let room = (screen - Vec2::new(48., 48. + HEADER)).max(Vec2::new(500., 300.));
            let width = room.x.min(1720.);
            let aspect = if self.original.x > 0. {
                self.original.y / self.original.x
            } else {
                9. / 16.
            };
            let height = ((width - side - PAD * 2.) * aspect + PAD * 2.)
                .max(500.)
                .min(room.y);
            let settings = bridge.ctrl.lock().settings_arc();
            egui::Modal::new(egui::Id::new("screenshot-editor"))
                .frame(frame)
                .show(ctx, |ui| {
                    let (all, _) =
                        ui.allocate_exact_size(Vec2::new(width, HEADER + height), Sense::hover());
                    let (top, body) = all.split_top_bottom_at_y(all.top() + HEADER);
                    let (left, right) = body.split_left_right_at_x(body.right() - side);
                    let line = Stroke::new(1_f32, col_line());
                    ui.painter().hline(all.x_range(), top.bottom(), line);
                    ui.painter().vline(right.left(), right.y_range(), line);
                    let area =
                        |rect: Rect, layout| egui::UiBuilder::new().max_rect(rect).layout(layout);
                    let row = egui::Layout::left_to_right(egui::Align::Center);
                    ui.scope_builder(area(top.shrink2(Vec2::new(PAD, 0.)), row), |ui| {
                        if self.discard {
                            discard = self.discard_row(ui);
                            return;
                        }
                        let (rect, back) = ui.allocate_exact_size(Vec2::splat(32.), Sense::click());
                        back.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Back")
                        });
                        if back.hovered() || back.has_focus() {
                            ui.painter().rect_filled(rect, 7, col_hover());
                        }
                        paint_icon_rotated(
                            ui.painter(),
                            Rect::from_center_size(rect.center(), Vec2::splat(18.)),
                            Icon::ArrowRight,
                            col_t1(),
                            std::f32::consts::PI,
                        );
                        close = back
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Back")
                            .clicked();
                        if super::theme::fresh() {
                            ui.label(super::theme::title(ui.ctx(), "Edit screenshot", 18., 16.));
                        } else {
                            ui.label(egui::RichText::new("Edit screenshot").strong().size(16.));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let ready = !busy && self.preview.is_some() && self.crop.is_none();
                            save = ui
                                .add_enabled_ui(ready && self.dirty(), |ui| {
                                    accent_button(ui, "Save copy", 34.)
                                })
                                .inner
                                .clicked();
                            if ghost_icon_button(ui, Icon::Folder, 32., "Show in folder").clicked()
                            {
                                winutil::reveal(&self.entry.file);
                            }
                            ui.add_enabled_ui(ready, |ui| {
                                let reset = ui
                                    .add_enabled_ui(self.dirty(), |ui| {
                                        ghost_button(ui, None, "Reset", 32., false)
                                    })
                                    .inner;
                                if reset.on_hover_text("Clear every edit").clicked() {
                                    self.reset();
                                }
                                self.history_controls(ui, &settings);
                            });
                            ui.add(
                                egui::Label::new(egui::RichText::new(&self.notice).color(col_t2()))
                                    .truncate(),
                            )
                            .on_hover_text(&self.notice);
                        });
                    });
                    let left = left.shrink(PAD);
                    let fit = |view: Rect| (left.size() / view.size()).min_elem().min(2.);
                    let column = egui::Layout::top_down(egui::Align::Min);
                    // The canvas may apply or replace what the panel edits, so the panel runs first.
                    ui.scope_builder(area(right.shrink2(Vec2::new(PAD, 0.)), column), |ui| {
                        ui.add_enabled_ui(!busy && self.preview.is_some() && !self.discard, |ui| {
                            self.sidebar(ui)
                        });
                    });
                    let size = if self.preview.is_some() {
                        self.view.size() * fit(self.view)
                    } else {
                        Vec2::new(left.width(), 120.)
                    };
                    let spot = Rect::from_center_size(left.center(), size);
                    ui.scope_builder(
                        area(spot, egui::Layout::top_down(egui::Align::Center)),
                        |ui| self.canvas(ui, size),
                    );
                })
        } else {
            let bounds = (screen - Vec2::new(94., 144.)).max(Vec2::splat(100.));
            let size = if self.preview.is_some() {
                self.view.size() * (bounds / self.view.size()).min_elem().min(2.)
            } else {
                Vec2::new(600., 260.)
            };
            egui::Modal::new(egui::Id::new("screenshot-preview"))
                .frame(frame.inner_margin(14))
                .show(ctx, |ui| {
                    ui.set_width(size.x.max(550.).min(bounds.x));
                    ui.spacing_mut().item_spacing.y = 9.;
                    ui.horizontal(|ui| {
                        ui.set_height(30.);
                        if self.discard {
                            discard = self.discard_row(ui);
                            return;
                        }
                        if super::theme::fresh() {
                            ui.label(super::theme::title(ui.ctx(), "Screenshot", 18., 16.));
                        } else {
                            ui.strong("Screenshot");
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            close = close_button(ui, 30., "Close screenshot", col_t1()).clicked();
                            ui.add_enabled_ui(!busy && self.preview.is_some(), |ui| {
                                if primary_button(ui, None, "Edit", 30.).clicked() {
                                    self.editing = true;
                                    self.notice.clear();
                                }
                                copy = ghost_button(ui, None, "Copy", 30., false).clicked();
                            });
                            if icon_square_button(ui, Icon::Folder, 30., "Show in folder").clicked()
                            {
                                winutil::reveal(&self.entry.file);
                            }
                            ui.add(
                                egui::Label::new(egui::RichText::new(&self.notice).color(col_t2()))
                                    .truncate(),
                            )
                            .on_hover_text(&self.notice);
                        });
                    });
                    ui.vertical_centered(|ui| self.canvas(ui, size));
                })
        };
        if save || copy {
            self.export(bridge, copy);
        }
        let dirty = self.dirty();
        if (close || modal.should_close()) && self.job.is_none() {
            if !close && !self.discard && self.crop.take().is_some() {
                return false;
            }
            if dirty {
                self.discard = !self.discard;
                self.exit = None;
            } else {
                discard = true;
            }
        }
        bridge.set_editing(dirty && !discard);
        if discard {
            if let Some(exit) = self.exit.take() {
                bridge.schedule_exit(exit);
            }
        }
        discard
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn caption_styles_fit_and_stay_in_bounds() {
        let bounds = Vec2::new(1024., 576.);
        for style in [Style::Outline, Style::Box, Style::Plain] {
            let caption = Caption {
                text: "W".repeat(100),
                style,
                ..Default::default()
            };
            let img = label(&caption, bounds).unwrap();
            let dims = Vec2::new(img.width() as f32, img.height() as f32);
            let origin = fit_origin(Pos2::new(2000., 2000.), dims, bounds);
            assert_eq!(origin + dims, bounds.to_pos2());
            assert_eq!(
                img.get_pixel(0, 0)[3],
                if style == Style::Box { 192 } else { 0 }
            );
            assert!(img.pixels().any(|p| p[0] > 200 && p[3] > 100));
        }
    }

    #[test]
    fn saved_png_preserves_opaque_and_translucent_pixels() {
        for alpha in [255, 127] {
            let tmp = tempfile::tempdir().unwrap();
            let img = RgbaImage::from_pixel(3, 2, image::Rgba([13, 48, 91, alpha]));
            let saved = save_copy(tmp.path(), &img).unwrap();
            assert_eq!(image::open(saved).unwrap().into_rgba8(), img);
        }
    }

    #[test]
    fn pen_and_text_are_saved_at_original_resolution_without_overwriting() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("original.jpg");
        image::RgbImage::new(800, 400).save(&path).unwrap();
        let before = std::fs::read(&path).unwrap();
        let caption = Caption {
            text: "Finish".into(),
            ..Default::default()
        };
        let text = label(&caption, Vec2::new(800., 400.)).unwrap();
        let marks = [
            Mark::Pen {
                points: Arc::new(vec![Pos2::new(0., 0.), Pos2::new(70., 70.)]),
                color: Color32::RED,
                width: 6.,
            },
            Mark::Text {
                at: Pos2::new(280., 110.),
                preview: texture(&egui::Context::default(), &text),
                caption,
                pixels: Arc::new(text),
            },
        ];
        let img = render(&path, &marks).unwrap();
        let cropped = crop::finish(
            img.clone(),
            Rect::from_min_max(Pos2::new(30., 20.), Pos2::new(120., 90.)),
        );
        assert_eq!(cropped.dimensions(), (90, 70));
        assert_eq!(cropped.get_pixel(10, 20).0, [255, 0, 0, 255]);
        let saved = save_copy(tmp.path(), &img).unwrap();
        let loaded = image::open(&saved).unwrap().into_rgba8();
        assert!(loaded == img);
        assert_eq!(loaded.dimensions(), (800, 400));
        assert_eq!(loaded.get_pixel(40, 40).0, [255, 0, 0, 255]);
        assert!(loaded
            .enumerate_pixels()
            .any(|(x, y, p)| x > 280 && y > 110 && p[1] > 200));
        assert_eq!(before, std::fs::read(path).unwrap());
        assert_eq!(loaded, img);
    }

    #[test]
    fn dilate_1d_and_outline_match_bruteforce() {
        for n in 1..=25 {
            let src: Vec<u8> = (0..n).map(|i| ((i * 73 + 19) % 256) as u8).collect();
            let mut dst = vec![0u8; n];
            let mut prefix = vec![0u8; n];
            let mut suffix = vec![0u8; n];
            for radius in 0..=15 {
                dilate_1d(&src, &mut dst, &mut prefix, &mut suffix, radius);
                let expected: Vec<u8> = (0..n)
                    .map(|i| {
                        let lo = i.saturating_sub(radius);
                        let hi = (i + radius).min(n - 1);
                        *src[lo..=hi].iter().max().unwrap()
                    })
                    .collect();
                assert_eq!(dst, expected, "n={n}, radius={radius}");
            }
        }

        let (w, h, radius) = (23, 19, 4);
        let mut img = RgbaImage::new(w, h);
        for &(x, y, a) in &[(0, 0, 120), (5, 3, 255), (12, 10, 80), (22, 18, 200)] {
            img.put_pixel(x, y, image::Rgba([255, 255, 255, a]));
        }
        let mut fast = RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 0, 0]));
        outline_alpha(&img, &mut fast, radius);

        let mut slow = RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 0, 0]));
        let mut mask = image::GrayImage::new(w, h);
        for (x, y, p) in mask.enumerate_pixels_mut() {
            p[0] = (x.saturating_sub(radius)..=(x + radius).min(w - 1))
                .map(|i| img.get_pixel(i, y)[3])
                .max()
                .unwrap_or(0);
        }
        for (x, y, p) in slow.enumerate_pixels_mut() {
            p[3] = (y.saturating_sub(radius)..=(y + radius).min(h - 1))
                .map(|i| mask.get_pixel(x, i)[0])
                .max()
                .unwrap_or(0);
        }
        assert_eq!(fast, slow);
    }

    #[test]
    fn ink_matches_reference_formula() {
        let base = RgbaImage::from_fn(40, 32, |x, y| {
            image::Rgba([(x * 6) as u8, (y * 7) as u8, ((x + y) * 3) as u8, 255])
        });
        let color = Color32::from_rgb(47, 224, 184);
        for (a, b, width) in [
            (Pos2::new(-2., 4.3), Pos2::new(35.7, 29.2), 7.),
            (Pos2::new(15.2, 12.8), Pos2::new(15.2, 12.8), 11.),
            (Pos2::new(10., 10.), Pos2::new(28., 10.), 2.),
        ] {
            let mut actual = base.clone();
            ink(&mut actual, a, b, color, width);

            let mut expected = base.clone();
            let delta = b - a;
            let radius = width * 0.5;
            let lo = a.min(b) - Vec2::splat(radius + 1.);
            let hi = a.max(b) + Vec2::splat(radius + 1.);
            let len2 = delta.length_sq().max(0.0001);
            for y in lo.y as u32..(hi.y.ceil() as u32).min(expected.height()) {
                for x in lo.x as u32..(hi.x.ceil() as u32).min(expected.width()) {
                    let p = Pos2::new(x as f32 + 0.5, y as f32 + 0.5);
                    let t = ((p - a).dot(delta) / len2).clamp(0., 1.);
                    let alpha = (radius + 0.5 - p.distance(a + delta * t)).clamp(0., 1.);
                    if alpha > 0. {
                        let pixel = expected.get_pixel_mut(x, y);
                        for (c, value) in pixel.0[..3].iter_mut().zip(color.to_array()) {
                            *c = (*c as f32 * (1. - alpha) + value as f32 * alpha).round() as u8;
                        }
                        pixel.0[3] = 255;
                    }
                }
            }
            assert_eq!(actual, expected);
        }
    }

    fn viewer(size: Vec2) -> Viewer {
        let entry = serde_json::from_value(serde_json::json!({"file":"","time":""})).unwrap();
        let mut v = Viewer::new(entry, true);
        v.loading = None;
        v.original = size;
        v.view = Rect::from_min_size(Pos2::ZERO, size);
        v
    }

    /// Lay out the sidebar and report where each piece of text was painted.
    fn sidebar(
        v: &mut Viewer,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> Vec<(String, Pos2)> {
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(212., 500.));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| v.sidebar(ui));
        });
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, Pos2)>) {
            match shape {
                egui::Shape::Text(t) => {
                    out.push((t.galley.text().to_owned(), t.pos + t.galley.size() * 0.5))
                }
                egui::Shape::Vec(all) => all.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        out.shapes.iter().for_each(|s| walk(&s.shape, &mut found));
        found
    }

    fn click(v: &mut Viewer, ctx: &egui::Context, label: &str) {
        let pos = sidebar(v, ctx, vec![])
            .iter()
            .find(|(t, _)| t == label)
            .unwrap_or_else(|| panic!("{label} is not on the panel: {:?}", sidebar(v, ctx, vec![])))
            .1;
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        sidebar(v, ctx, vec![egui::Event::PointerMoved(pos)]);
        sidebar(v, ctx, vec![button(true)]);
        sidebar(v, ctx, vec![button(false)]);
    }

    #[test]
    fn another_file_waits_for_an_answer_about_unsaved_edits() {
        let mut v = viewer(Vec2::new(800., 400.));
        assert_eq!(v.give_way(false), Some(true));
        v.add_default_cover();
        assert_eq!(v.give_way(false), None);
        assert!(v.discard, "the usual discard question is showing");
        assert_eq!(v.give_way(true), None);
        v.discard = false; // Keep editing
        assert_eq!(v.give_way(true), Some(false));
        assert!(v.dirty());
        // A copy in progress waits without counting as an answer.
        let (_tx, rx) = bounded(1);
        v.job = Some(rx);
        assert_eq!(v.give_way(false), None);
        assert!(!v.asking_to_discard());
    }

    #[test]
    fn returning_to_text_edits_the_caption_instead_of_duplicating_it() {
        let ctx = egui::Context::default();
        let mut v = viewer(Vec2::new(800., 450.));
        click(&mut v, &ctx, "Text");
        v.caption.text = "Hello".into();
        v.refresh_caption(&ctx);
        click(&mut v, &ctx, "Pen");
        click(&mut v, &ctx, "Text");
        click(&mut v, &ctx, "More options");
        click(&mut v, &ctx, "Box");
        assert!(
            matches!(&v.marks[..], [Mark::Text { caption, .. }] if caption.style == Style::Box)
        );
        // Removing the last caption must not leave text behind that a style change brings back.
        v.remove_selected();
        click(&mut v, &ctx, "Outline");
        assert!(v.marks.is_empty());
        click(&mut v, &ctx, "Cover");
        assert_eq!(v.cover_count(), 1);
        click(&mut v, &ctx, "Blur");
        assert!(matches!(&v.marks[..], [Mark::Cover { blur: true, .. }]));
        click(&mut v, &ctx, "Crop");
        assert!(v.crop.is_some());
        click(&mut v, &ctx, "Pen");
        assert!(v.crop.is_none() && v.tool == Tool::Pen);
    }

    #[test]
    fn dragging_on_the_image_draws_and_moves_covers() {
        let ctx = egui::Context::default();
        let mut v = viewer(Vec2::new(400., 200.));
        v.preview = Some(texture(&ctx, &RgbaImage::new(400, 200)));
        let drag = |v: &mut Viewer, from: Pos2, to: Pos2| {
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            for events in [
                vec![egui::Event::PointerMoved(from)],
                vec![button(from, true)],
                vec![egui::Event::PointerMoved(from.lerp(to, 0.5))],
                vec![egui::Event::PointerMoved(to)],
                vec![button(to, false)],
            ] {
                let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(400., 200.));
                let input = egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| v.canvas(ui, Vec2::new(400., 200.)));
                });
            }
        };
        drag(&mut v, Pos2::new(20., 20.), Pos2::new(120., 60.));
        assert!(matches!(&v.marks[..], [Mark::Pen { points, .. }] if points.len() > 1));
        v.marks.pop();
        for (shape, corners) in [(Shape::Arrow, 5), (Shape::Box, 5)] {
            v.shape = shape;
            drag(&mut v, Pos2::new(20., 20.), Pos2::new(120., 60.));
            let Some(Mark::Pen { points, .. }) = v.marks.pop() else {
                panic!("Nothing drawn")
            };
            assert!(points.len() == corners && points[0] == Pos2::new(20., 20.));
            assert!(points.contains(&Pos2::new(120., 60.)));
        }
        v.marks.push(Mark::Pen {
            points: Arc::new(vec![Pos2::ZERO]),
            color: Color32::RED,
            width: 2.,
        });
        v.tool = Tool::Cover;
        v.add_default_cover();
        let before = v.marks[1].cover_rect().unwrap();
        drag(
            &mut v,
            before.center(),
            before.center() + Vec2::new(30., -20.),
        );
        assert_eq!(
            v.marks[1].cover_rect().unwrap(),
            before.translate(Vec2::new(30., -20.))
        );
        let corner = v.marks[1].cover_rect().unwrap().right_bottom();
        drag(&mut v, corner, corner + Vec2::new(15., 10.));
        assert_eq!(
            v.marks[1].cover_rect().unwrap().right_bottom(),
            corner + Vec2::new(15., 10.)
        );

        // Cropped smaller than the cover: it slides but always fills the picture.
        let cover = v.marks[1].cover_rect().unwrap();
        v.view = Rect::from_center_size(cover.center(), cover.size() * 0.5);
        for by in [Vec2::new(9., 9.), Vec2::splat(500.), Vec2::splat(-500.)] {
            let from = Pos2::new(200., 100.);
            drag(&mut v, from, from + by);
            assert!(v.marks[1].cover_rect().unwrap().contains_rect(v.view));
        }
        // A thin cover straddling the crop's edge: its sides can't be pulled past each other.
        v.view = Rect::from_min_size(Pos2::new(100., 100.), Vec2::new(50., 25.));
        for (x, press) in [(100.5, 100.2), (149.5, 149.8)] {
            let rect = Rect::from_center_size(Pos2::new(x, 112.), Vec2::new(2., 10.));
            v.marks[1] = Mark::Cover {
                rect,
                color: Color32::BLACK,
                blur: true,
            };
            v.selected = Some(1);
            let from = ((Pos2::new(press, 112.) - v.view.min) * 8.).to_pos2();
            drag(
                &mut v,
                from,
                from + Vec2::new(if x < 125. { 40. } else { -40. }, 0.),
            );
            assert!(v.marks[1].cover_rect().unwrap().width() >= 2.);
        }
    }

    #[test]
    fn panel_fits_the_smallest_window() {
        let ctx = egui::Context::default();
        let mut v = viewer(Vec2::new(800., 450.));
        for tab in ["Pen", "Text", "Cover"] {
            click(&mut v, &ctx, tab);
            if tab == "Text" {
                v.caption.text = "One".into();
                v.refresh_caption(&ctx);
                click(&mut v, &ctx, "More options");
            }
            if tab == "Cover" {
                click(&mut v, &ctx, "Blur");
            }
            let items = sidebar(&mut v, &ctx, vec![]);
            assert!(
                items.iter().all(|(_, p)| p.y < 475. && p.x <= 212.),
                "{tab}: {items:?}"
            );
        }
    }

    #[test]
    fn clicking_again_reaches_the_cover_underneath() {
        let mut v = viewer(Vec2::new(800., 450.));
        v.tool = Tool::Cover;
        v.add_default_cover();
        v.add_default_cover();
        let any = |m: &Mark| m.cover_rect().is_some();
        assert_eq!(v.selected, Some(1));
        assert_eq!(v.layer_at(false, any), Some(1));
        v.selected = v.layer_at(true, any);
        assert_eq!((v.selected, v.layer_at(false, any)), (Some(0), Some(0)));
        assert_eq!(v.layer_at(true, any), Some(1));
    }

    #[test]
    fn blur_preview_shows_the_same_pixels_as_the_saved_image() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("shot.png");
        let base = RgbaImage::from_fn(200, 120, |x, y| {
            image::Rgba([(x * 255 / 199) as u8, (y * 255 / 119) as u8, 90, 255])
        });
        base.save(&path).unwrap();
        let mut v = viewer(Vec2::new(200., 120.));
        v.preview_pixels = Some(Arc::new(base));
        v.marks = vec![
            Mark::Pen {
                points: Arc::new(vec![Pos2::new(20., 60.), Pos2::new(180., 60.)]),
                color: Color32::WHITE,
                width: 14.,
            },
            Mark::Cover {
                rect: Rect::from_min_max(Pos2::new(60., 30.), Pos2::new(140., 90.)),
                color: Color32::BLACK,
                blur: true,
            },
        ];
        let ctx = egui::Context::default();
        v.refresh_blurs(&ctx);
        let first = v.blurs[&1].texture.id();
        let saved = render(&path, &v.marks).unwrap();
        let mut shown = v.blurs[&1].under.as_ref().clone();
        compose(&mut shown, &v.marks[1..], 1.);
        assert_eq!(shown, saved);
        assert_eq!(
            v.blurs[&1].uv,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.))
        );
        v.refresh_blurs(&ctx);
        assert_eq!(
            v.blurs[&1].texture.id(),
            first,
            "Unchanged layers must reuse the preview"
        );
        v.marks.remove(0);
        v.refresh_blurs(&ctx);
        assert_eq!(v.blurs.len(), 1);
        assert!(v.blurs.contains_key(&0));
    }

    #[test]
    fn solid_and_blur_covers_render_and_preserve_outside_pixels() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("shot.png");
        let base = RgbaImage::from_fn(200, 120, |x, y| {
            let v = if ((x / 8) + (y / 8)) % 2 == 0 {
                240
            } else {
                20
            };
            image::Rgba([v, v, v, 255])
        });
        base.save(&path).unwrap();

        let marks = [
            Mark::Cover {
                rect: Rect::from_min_max(Pos2::new(10., 10.), Pos2::new(90., 110.)),
                color: Color32::from_rgb(12, 34, 56),
                blur: false,
            },
            Mark::Cover {
                rect: Rect::from_min_max(Pos2::new(110., 10.), Pos2::new(190., 110.)),
                color: Color32::BLACK,
                blur: true,
            },
        ];
        let out = render(&path, &marks).unwrap();
        assert_eq!(out.get_pixel(50, 60).0, [12, 34, 56, 255]);
        assert_eq!(out.get_pixel(100, 60).0, base.get_pixel(100, 60).0);

        let edge_energy = |img: &RgbaImage| -> u64 {
            (115..185)
                .flat_map(|x| (15..105).map(move |y| (x, y)))
                .map(|(x, y)| {
                    (img.get_pixel(x, y)[0].abs_diff(img.get_pixel(x + 1, y)[0]) as u64).pow(2)
                })
                .sum()
        };
        assert!(
            edge_energy(&out) * 4 < edge_energy(&base),
            "Blur cover should strongly smooth sharp edges inside its rectangle"
        );
    }
}
