//! Design system tokens, typography, custom vector icons, and reusable widgets
//! matching the Clip it! sleek-black + warm-peach aesthetic.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Pos2, Rect,
    Response, Sense, Stroke, StrokeKind, Ui, Vec2,
};

// ---------- Color Palette ----------

thread_local! { static LIGHT: std::cell::Cell<bool> = const {std::cell::Cell::new(false)}; }
pub fn set_light(value: bool) {
    LIGHT.set(value);
}
pub fn light() -> bool {
    LIGHT.get()
}

/// Labs: the new look. Chosen once at startup, so only one look's fonts and pictures are loaded.
static FRESH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn set_fresh(on: bool) {
    FRESH.store(on, std::sync::atomic::Ordering::Relaxed);
}
pub fn fresh() -> bool {
    // The interface tests run in either look.
    if cfg!(test) {
        return std::env::var_os("CLIP_IT_NEW_LOOK").is_some();
    }
    FRESH.load(std::sync::atomic::Ordering::Relaxed)
}
/// Pick between the new look and the standard one.
pub fn look<T>(new: T, standard: T) -> T {
    if fresh() {
        new
    } else {
        standard
    }
}
pub fn tone(dark: Color32, day: Color32) -> Color32 {
    if light() {
        day
    } else {
        dark
    }
}

pub fn col_bg() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0x0E, 0x0C, 0x11),
            Color32::from_rgb(0xFC, 0xF8, 0xF4),
        ),
        tone(
            Color32::from_rgb(0x0D, 0x0D, 0x10),
            Color32::from_rgb(250, 250, 250),
        ),
    )
}
pub fn col_side() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0x15, 0x12, 0x1A),
            Color32::from_rgb(0xF6, 0xEE, 0xE7),
        ),
        tone(
            Color32::from_rgb(0x17, 0x18, 0x1C),
            Color32::from_rgb(240, 241, 243),
        ),
    )
}
pub fn col_card() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0x17, 0x14, 0x1B),
            Color32::from_rgb(0xFF, 0xFF, 0xFF),
        ),
        tone(
            Color32::from_rgb(0x15, 0x15, 0x19),
            Color32::from_rgb(255, 255, 255),
        ),
    )
}
pub fn col_raise() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0x20, 0x1C, 0x24),
            Color32::from_rgb(0xF7, 0xF0, 0xEA),
        ),
        tone(
            Color32::from_rgb(0x1C, 0x1C, 0x22),
            Color32::from_rgb(240, 241, 244),
        ),
    )
}
pub fn col_hover() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0x2B, 0x25, 0x2E),
            Color32::from_rgb(0xF0, 0xE6, 0xDE),
        ),
        tone(
            Color32::from_rgb(0x25, 0x25, 0x2C),
            Color32::from_rgb(229, 231, 237),
        ),
    )
}
pub fn col_sub_bg() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0x13, 0x10, 0x16),
            Color32::from_rgb(0xFA, 0xF4, 0xEF),
        ),
        tone(
            Color32::from_rgb(0x11, 0x11, 0x15),
            Color32::from_rgb(245, 246, 248),
        ),
    )
}
pub fn col_line() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0x2A, 0x25, 0x2D),
            Color32::from_rgb(0xEA, 0xDF, 0xD6),
        ),
        tone(
            Color32::from_rgb(0x26, 0x26, 0x2E),
            Color32::from_rgb(222, 223, 228),
        ),
    )
}
pub fn col_line2() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0x39, 0x31, 0x39),
            Color32::from_rgb(0xDB, 0xCE, 0xC3),
        ),
        tone(
            Color32::from_rgb(0x31, 0x31, 0x3A),
            Color32::from_rgb(205, 208, 215),
        ),
    )
}
pub fn col_line3() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0x4C, 0x41, 0x4A),
            Color32::from_rgb(0xB8, 0xA8, 0x9D),
        ),
        tone(
            Color32::from_rgb(0x30, 0x30, 0x3A),
            Color32::from_rgb(166, 171, 181),
        ),
    )
}
pub fn col_t1() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0xFF, 0xFA, 0xF3),
            Color32::from_rgb(0x24, 0x1C, 0x1B),
        ),
        tone(
            Color32::from_rgb(0xF3, 0xF3, 0xF5),
            Color32::from_rgb(30, 32, 38),
        ),
    )
}
pub fn col_t2() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0xBD, 0xB4, 0xB4),
            Color32::from_rgb(0x56, 0x4B, 0x48),
        ),
        tone(
            Color32::from_rgb(0xA3, 0xA3, 0xAD),
            Color32::from_rgb(73, 78, 89),
        ),
    )
}
pub fn col_t3() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0xA0, 0x96, 0x9A),
            Color32::from_rgb(0x70, 0x62, 0x5D),
        ),
        tone(
            Color32::from_rgb(0x94, 0x94, 0xA2),
            Color32::from_rgb(98, 104, 117),
        ),
    )
}
pub fn col_t4() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0x57, 0x4D, 0x55),
            Color32::from_rgb(0x9A, 0x8B, 0x84),
        ),
        tone(
            Color32::from_rgb(0x4A, 0x4A, 0x53),
            Color32::from_rgb(136, 142, 153),
        ),
    )
}
pub fn col_acc() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0xFB, 0xB5, 0x84),
            Color32::from_rgb(0xBD, 0x52, 0x28),
        ),
        tone(
            Color32::from_rgb(0xE8, 0xA2, 0x7C),
            Color32::from_rgb(189, 82, 40),
        ),
    )
}
pub fn col_acc2() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0xFF, 0xC7, 0x9F),
            Color32::from_rgb(0xA7, 0x41, 0x1B),
        ),
        tone(
            Color32::from_rgb(0xF2, 0xBC, 0x9C),
            Color32::from_rgb(167, 65, 27),
        ),
    )
}
pub fn col_acc_dim() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0x36, 0x23, 0x1A),
            Color32::from_rgb(251, 231, 218),
        ),
        tone(
            Color32::from_rgba_premultiplied(36, 25, 19, 255),
            Color32::from_rgb(251, 231, 218),
        ),
    )
}
pub fn col_acc_line() -> Color32 {
    look(
        tone(
            Color32::from_rgb(0x7A, 0x4F, 0x37),
            Color32::from_rgb(0xE3, 0xAD, 0x8C),
        ),
        tone(
            Color32::from_rgb(0x5A, 0x40, 0x32),
            Color32::from_rgb(227, 173, 140),
        ),
    )
}
pub fn col_warn() -> Color32 {
    tone(
        Color32::from_rgb(0xE4, 0xB0, 0x62),
        Color32::from_rgb(145, 81, 14),
    )
}
pub fn col_warn_bg() -> Color32 {
    tone(
        Color32::from_rgb(0x19, 0x15, 0x0E),
        Color32::from_rgb(255, 243, 219),
    )
}
pub fn col_danger() -> Color32 {
    tone(
        Color32::from_rgb(0xE5, 0x8E, 0x8E),
        Color32::from_rgb(174, 41, 52),
    )
}
pub fn col_danger_line() -> Color32 {
    tone(
        Color32::from_rgb(0x54, 0x35, 0x37),
        Color32::from_rgb(234, 185, 188),
    )
}
pub fn col_bar_idle() -> Color32 {
    tone(
        Color32::from_rgb(0x3E, 0x3E, 0x48),
        Color32::from_rgb(168, 173, 183),
    )
}
pub fn col_bar_subtle() -> Color32 {
    tone(
        Color32::from_rgb(0x2A, 0x2A, 0x32),
        Color32::from_rgb(222, 223, 229),
    )
}

pub fn radius_card() -> u8 {
    look(16, 12)
}
pub fn radius_sm() -> u8 {
    look(10, 8)
}

/// Install native Windows sans/mono fonts (with safe fallback) and apply sleek black visuals.
pub fn apply_theme(ctx: &egui::Context) {
    // Fonts never change with the theme. Reading them again would also rebuild every glyph.
    let installed = egui::Id::new("fonts_installed");
    if !ctx.data(|d| d.get_temp(installed).unwrap_or(false)) {
        install_fonts(ctx);
        ctx.data_mut(|d| d.insert_temp(installed, true));
    }

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.slider_width = 210.0;
    style.spacing.combo_width = 220.0;
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.floating = false;
    // A soft handle instead of the text color.
    style.spacing.scroll.foreground_color = !fresh();
    style.spacing.scroll.bar_inner_margin = 10.0;

    let mut v = if light() {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    v.dark_mode = !light();
    v.panel_fill = col_bg();
    v.window_fill = col_card();
    v.extreme_bg_color = col_bg();
    v.faint_bg_color = col_sub_bg();
    v.code_bg_color = col_raise();
    v.override_text_color = Some(col_t1());
    v.warn_fg_color = col_warn();
    v.error_fg_color = col_danger();
    v.hyperlink_color = col_acc2();

    v.window_corner_radius = CornerRadius::same(look(18, 14));
    v.window_stroke = Stroke::new(1.0_f32, col_line2());
    v.menu_corner_radius = CornerRadius::same(radius_sm());

    v.selection.bg_fill = col_acc_dim();
    v.slider_trailing_fill = fresh();
    v.selection.stroke = Stroke::new(1.0_f32, col_acc());

    v.widgets.noninteractive.bg_fill = col_card();
    v.widgets.noninteractive.weak_bg_fill = col_raise();
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, col_line());
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, col_t2());
    v.widgets.noninteractive.corner_radius = CornerRadius::same(radius_sm());

    v.widgets.inactive.bg_fill = look(col_line3(), col_raise());
    v.widgets.inactive.weak_bg_fill = col_raise();
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, col_line2());
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, col_t1());
    v.widgets.inactive.corner_radius = CornerRadius::same(radius_sm());

    v.widgets.hovered.bg_fill = look(col_t4(), col_hover());
    v.widgets.hovered.weak_bg_fill = col_hover();
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, col_line3());
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, col_t1());
    v.widgets.hovered.corner_radius = CornerRadius::same(radius_sm());
    v.widgets.hovered.expansion = 0.0;

    v.widgets.active.bg_fill = look(col_acc(), col_hover());
    v.widgets.active.weak_bg_fill = col_hover();
    v.widgets.active.bg_stroke = Stroke::new(1.0_f32, col_acc_line());
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, col_t1());
    v.widgets.active.corner_radius = CornerRadius::same(radius_sm());
    v.widgets.active.expansion = 0.0;

    v.widgets.open.bg_fill = col_raise();
    v.widgets.open.weak_bg_fill = col_raise();
    v.widgets.open.bg_stroke = Stroke::new(1.0_f32, col_line3());
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, col_t1());
    v.widgets.open.corner_radius = CornerRadius::same(radius_sm());

    style.visuals = v;
    ctx.set_style(style);
}

fn windows_font(path: &str) -> Option<FontData> {
    // An owned font is kept twice, once here and once by the text renderer.
    crate::core::winutil::map_system_file(path).map(FontData::from_static)
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    let sans_candidates = [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\SegUIVar.ttf",
        r"C:\Windows\Fonts\arial.ttf",
    ];
    for path in sans_candidates {
        if let Some(face) = windows_font(path) {
            fonts.font_data.insert("win_sans".to_owned(), face.into());
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .insert(0, "win_sans".to_owned());
            break;
        }
    }

    if !fresh() {
        if let Some(face) = windows_font(r"C:\Windows\Fonts\seguisb.ttf") {
            fonts.font_data.insert("win_semibold".into(), face.into());
            fonts.families.insert(
                FontFamily::Name("sidebar".into()),
                vec!["win_semibold".into()],
            );
        }
    }

    for (family, name, bytes) in [
        (
            "brand",
            "manrope_bold",
            include_bytes!("../../assets/onboarding/Manrope-ExtraBold.ttf").as_slice(),
        ),
        (
            "brand_semibold",
            "manrope_semibold",
            include_bytes!("../../assets/onboarding/Manrope-SemiBold.ttf").as_slice(),
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), FontData::from_static(bytes).into());
        // The brand font only has English letters. Windows fills in the rest.
        let mut faces = vec![name.to_owned()];
        faces.extend(fonts.families[&FontFamily::Proportional].iter().cloned());
        fonts
            .families
            .insert(FontFamily::Name(family.into()), faces);
    }

    let mono_candidates = [
        r"C:\Windows\Fonts\CascadiaMono.ttf",
        r"C:\Windows\Fonts\CascadiaCode.ttf",
        r"C:\Windows\Fonts\consola.ttf",
    ];
    for path in mono_candidates {
        if let Some(face) = windows_font(path) {
            fonts.font_data.insert("win_mono".to_owned(), face.into());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, "win_mono".to_owned());
            break;
        }
    }

    ctx.set_fonts(fonts);
}

// ---------- Brand Logo & Vector Icons ----------

/// Buttons, menus and row titles.
pub fn sidebar_font(ctx: &egui::Context, size: f32) -> FontId {
    if fresh() {
        return super::onboarding::font(ctx, size, false);
    }
    // The Windows font may be unavailable or still pending on the first frame.
    let family = FontFamily::Name("sidebar".into());
    if ctx.fonts(|fonts| fonts.families().contains(&family)) {
        FontId::new(size, family)
    } else {
        FontId::proportional(size)
    }
}

/// Titles.
pub fn heading_font(ctx: &egui::Context, size: f32) -> FontId {
    super::onboarding::font(ctx, size, true)
}

/// A title in a window or on a page. Each look has its own size.
pub fn title(
    ctx: &egui::Context,
    text: impl Into<String>,
    new_size: f32,
    size: f32,
) -> egui::RichText {
    let text = egui::RichText::new(text).color(col_t1());
    if fresh() {
        text.font(heading_font(ctx, new_size))
    } else {
        text.size(size).strong()
    }
}

/// Scout, drawn at the sidebar's scale so the cutouts stay sharp at any DPI.
pub fn paint_brand_logo(painter: &egui::Painter, rect: Rect) {
    let ink = if crate::core::version::PREVIEW {
        Color32::from_rgb(80, 153, 255)
    } else {
        col_acc2()
    };
    let scale = rect.width().min(rect.height()) / 100.0;
    let p = |x: f32, y: f32| rect.center() + Vec2::new(x - 50.0, y - 50.0) * scale;
    let radius = |r: f32| CornerRadius::same((r * scale).round() as u8);
    let mut band = vec![p(20.0, 54.0)];
    for i in 0..=32 {
        let (sin, cos) = (std::f32::consts::PI * i as f32 / 32.0).sin_cos();
        band.push(p(50.0 - 30.0 * cos, 44.0 - 28.0 * sin));
    }
    band.push(p(80.0, 54.0));
    painter.add(egui::Shape::line(band, Stroke::new(6.0 * scale, ink)));
    painter.rect_filled(
        Rect::from_min_max(p(10.0, 44.0), p(90.0, 70.0)),
        radius(8.0),
        ink,
    );
    let face = Rect::from_min_max(p(20.0, 32.0), p(80.0, 81.0));
    painter.rect_filled(face.expand(2.0 * scale), radius(21.0), col_side());
    painter.rect_filled(face.shrink(2.0 * scale), radius(17.0), ink);
    for x in [38.5, 61.5] {
        painter.rect_filled(
            Rect::from_min_max(p(x - 3.5, 49.0), p(x + 3.5, 64.0)),
            radius(3.5),
            col_side(),
        );
    }
}

/// The shadow under anything that floats over the app.
pub fn float_shadow() -> egui::Shadow {
    egui::Shadow {
        offset: [0, 18],
        blur: 60,
        spread: 4,
        color: Color32::from_black_alpha(if light() { 50 } else { 150 }),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Home,
    Library,
    Quality,
    Changelog,
    Audio,
    Detection,
    Microphone,
    Games,
    Shortcuts,
    Notification,
    Folder,
    Play,
    Pause,
    Record,
    Refresh,
    Plus,
    Alert,
    ArrowRight,
    Video,
    Trash,
    Download,
    Gear,
    Labs,
    Undo,
    Redo,
    Pen,
    Text,
    Cover,
    Crop,
}

/// Paint a crisp 16×16-ish minimalist vector icon inside `rect`.
pub fn paint_icon(painter: &egui::Painter, rect: Rect, icon: Icon, color: Color32) {
    paint_icon_rotated(painter, rect, icon, color, 0.0);
}

/// Paint an icon with a rotation around the center of its target rectangle.
pub fn paint_icon_rotated(
    painter: &egui::Painter,
    rect: Rect,
    icon: Icon,
    color: Color32,
    rotation: f32,
) {
    let s = rect.width().min(rect.height()) / 24.0;
    let center = rect.center();
    let (sin, cos) = rotation.sin_cos();
    let p = |x: f32, y: f32| {
        let x = (x - 12.0) * s;
        let y = (y - 12.0) * s;
        center + Vec2::new(x * cos - y * sin, x * sin + y * cos)
    };
    let st = Stroke::new((1.65 * s).max(1.2), color);

    // Align fine horizontal and vertical strokes to physical pixel centers.
    let grid = |x, y| {
        let pos = p(x, y);
        let scale = painter.ctx().pixels_per_point();
        let snap = |v: f32| ((v * scale - 0.5).round() + 0.5) / scale;
        if rotation == 0.0 && st.width * scale < 1.6 {
            egui::pos2(snap(pos.x), snap(pos.y))
        } else {
            pos
        }
    };
    let rounded = |points: &[(f32, f32)], radius: f32, closed: bool| {
        let n = points.len();
        let at = |i: usize| p(points[i % n].0, points[i % n].1);
        let mut path = Vec::with_capacity(n * 5);
        for i in 0..n {
            let mid = at(i);
            if !closed && (i == 0 || i + 1 == n) {
                path.push(mid);
                continue;
            }
            let towards = |other: egui::Pos2| {
                let delta = other - mid;
                mid + delta.normalized() * (radius * s).min(delta.length() * 0.5)
            };
            let a = towards(at(i + n - 1));
            let b = towards(at(i + 1));
            for j in 0..=4 {
                let t = j as f32 / 4.0;
                path.push(mid + (a - mid) * (1.0 - t).powi(2) + (b - mid) * t * t);
            }
        }
        painter.add(if closed {
            egui::Shape::closed_line(path, st)
        } else {
            egui::Shape::line(path, st)
        });
    };

    match icon {
        Icon::Pen => {
            painter.add(egui::Shape::closed_line(
                vec![
                    p(4., 20.),
                    p(5., 15.),
                    p(16.5, 3.5),
                    p(20.5, 7.5),
                    p(9., 19.),
                ],
                st,
            ));
            painter.line_segment([p(13.5, 6.5), p(17.5, 10.5)], st);
        }
        Icon::Text => {
            painter.add(egui::Shape::line(
                vec![p(4., 7.), p(4., 4.), p(20., 4.), p(20., 7.)],
                st,
            ));
            painter.line_segment([grid(12., 4.), grid(12., 20.)], st);
            painter.line_segment([grid(8., 20.), grid(16., 20.)], st);
        }
        Icon::Cover => {
            painter.rect_stroke(
                Rect::from_min_max(p(3., 5.), p(21., 19.)),
                CornerRadius::same(1),
                st,
                StrokeKind::Middle,
            );
            for (a, b) in [
                ((3., 13.), (11., 5.)),
                ((5., 19.), (19., 5.)),
                ((13., 19.), (21., 11.)),
            ] {
                painter.line_segment([p(a.0, a.1), p(b.0, b.1)], st);
            }
        }
        Icon::Crop => {
            painter.add(egui::Shape::line(
                vec![p(6., 2.), p(6., 18.), p(22., 18.)],
                st,
            ));
            painter.add(egui::Shape::line(
                vec![p(2., 6.), p(18., 6.), p(18., 22.)],
                st,
            ));
        }
        Icon::Home => {
            painter.add(egui::Shape::closed_line(
                vec![
                    p(3.5, 10.0),
                    p(12.0, 3.0),
                    p(20.5, 10.0),
                    p(20.5, 21.0),
                    p(15.0, 21.0),
                    p(15.0, 14.0),
                    p(9.0, 14.0),
                    p(9.0, 21.0),
                    p(3.5, 21.0),
                ],
                st,
            ));
        }
        Icon::Library => {
            for x in [3.0, 14.0] {
                for y in [3.0, 14.0] {
                    painter.rect_stroke(
                        Rect::from_min_max(p(x, y), p(x + 7.0, y + 7.0)),
                        CornerRadius::same(1),
                        st,
                        StrokeKind::Middle,
                    );
                }
            }
        }
        Icon::Quality => {
            for (x, y) in [(7.5, 5.0), (16.5, 12.0), (9.0, 19.0)] {
                painter.line_segment([grid(2.5, y), grid(21.5, y)], st);
                painter.circle_filled(grid(x, y), 2.55 * s, color);
            }
        }
        Icon::Changelog => {
            painter.rect_stroke(
                Rect::from_min_max(p(3.5, 3.0), p(20.5, 21.0)),
                CornerRadius::same(2),
                st,
                StrokeKind::Middle,
            );
            for (y, end) in [(8.0, 16.5), (12.0, 16.5), (16.0, 12.0)] {
                painter.line_segment([p(7.5, y), p(end, y)], st);
            }
        }
        Icon::Audio => {
            for (x, half) in [(3.5, 2.), (7.75, 5.), (12., 9.), (16.25, 4.), (20.5, 6.)] {
                painter.line_segment([grid(x, 12. - half), grid(x, 12. + half)], st);
            }
        }
        Icon::Detection => {
            rounded(
                &[
                    (1.5, 12.),
                    (6., 12.),
                    (9.5, 3.),
                    (14.5, 21.),
                    (18., 12.),
                    (22.5, 12.),
                ],
                1.6,
                false,
            );
        }
        Icon::Microphone => {
            painter.rect_stroke(
                Rect::from_min_max(p(8.6, 2.2), p(15.4, 14.)),
                CornerRadius::same((3.4 * s).round() as u8),
                st,
                StrokeKind::Middle,
            );
            let cradle = (0..=20)
                .map(|i| {
                    let angle = std::f32::consts::PI * i as f32 / 20.;
                    p(12. + 7. * angle.cos(), 10.5 + 7. * angle.sin())
                })
                .collect();
            painter.add(egui::Shape::line(cradle, st));
            painter.line_segment([p(12., 17.5), p(12., 21.5)], st);
            painter.line_segment([p(8.5, 21.5), p(15.5, 21.5)], st);
        }
        Icon::Games => {
            // Tapered grips and a recessed lower edge keep the silhouette readable at 17 px.
            painter.add(egui::Shape::closed_line(
                vec![
                    p(7.1, 5.0),
                    p(16.9, 5.0),
                    p(18.9, 5.5),
                    p(20.2, 7.0),
                    p(21.0, 9.4),
                    p(22.3, 16.0),
                    p(22.1, 18.0),
                    p(21.0, 19.2),
                    p(19.4, 19.4),
                    p(18.0, 18.7),
                    p(15.2, 15.6),
                    p(8.8, 15.6),
                    p(6.0, 18.7),
                    p(4.6, 19.4),
                    p(3.0, 19.2),
                    p(1.9, 18.0),
                    p(1.7, 16.0),
                    p(3.0, 9.4),
                    p(3.8, 7.0),
                    p(5.1, 5.5),
                ],
                st,
            ));
            painter.line_segment([grid(7.8, 8.3), grid(7.8, 12.7)], st);
            painter.line_segment([grid(5.6, 10.5), grid(10., 10.5)], st);
            painter.circle_filled(grid(14.8, 12.), 1.28 * s, color);
            painter.circle_filled(grid(17.2, 9.), 1.28 * s, color);
        }
        Icon::Shortcuts => {
            painter.rect_stroke(
                Rect::from_min_max(grid(2., 5.), grid(22., 19.)),
                CornerRadius::same((3.0 * s).round() as u8),
                st,
                StrokeKind::Middle,
            );
            for x in [6.5, 12., 17.5] {
                painter.line_segment([grid(x - 1.35, 9.5), grid(x + 1.35, 9.5)], st);
            }
            painter.line_segment([grid(6.5, 14.5), grid(17.5, 14.5)], st);
        }
        Icon::Notification => {
            let mut bell = Vec::with_capacity(26);
            for i in 0..=16 {
                let angle = std::f32::consts::PI * i as f32 / 16.;
                bell.push(p(12. - 6. * angle.cos(), 10. - 6.5 * angle.sin()));
            }
            bell.extend([
                p(18.2, 13.),
                p(18.7, 14.4),
                p(20., 16.1),
                p(20., 16.7),
                p(19.5, 17.),
                p(4.5, 17.),
                p(4., 16.7),
                p(4., 16.1),
                p(5.3, 14.4),
                p(5.8, 13.),
            ]);
            painter.add(egui::Shape::closed_line(bell, st));
            let clapper = (0..=10)
                .map(|i| {
                    let angle = std::f32::consts::PI * i as f32 / 10.;
                    p(12. + 2.3 * angle.cos(), 19.4 + 1.8 * angle.sin())
                })
                .collect();
            painter.add(egui::Shape::line(clapper, st));
        }
        Icon::Folder => {
            rounded(
                &[
                    (2.5, 4.5),
                    (9., 4.5),
                    (12., 7.5),
                    (21.5, 7.5),
                    (21.5, 19.5),
                    (2.5, 19.5),
                ],
                2.,
                true,
            );
        }
        Icon::Play => {
            painter.add(egui::Shape::convex_polygon(
                vec![p(7.5, 5.0), p(19.0, 12.0), p(7.5, 19.0)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Pause => {
            painter.line_segment(
                [p(9.0, 5.5), p(9.0, 18.5)],
                Stroke::new((2.2 * s).max(1.5), color),
            );
            painter.line_segment(
                [p(15.0, 5.5), p(15.0, 18.5)],
                Stroke::new((2.2 * s).max(1.5), color),
            );
        }
        Icon::Record => {
            painter.circle_stroke(p(12.0, 12.0), 8.0 * s, st);
            painter.circle_filled(p(12.0, 12.0), 3.3 * s, color);
        }
        Icon::Refresh => {
            for sign in [1., -1.] {
                let point = |x: f32, y: f32| p(12. + sign * x, 12. + sign * y);
                let mut arc = Vec::with_capacity(22);
                for i in 0..=20 {
                    let angle = std::f32::consts::PI * (1.06 + 0.69 * i as f32 / 20.);
                    arc.push(point(8.5 * angle.cos(), 8.5 * angle.sin()));
                }
                // Continue along the tangent into the center of the arrowhead.
                arc.push(point(9., -3.));
                painter.add(egui::Shape::line(arc, st));
                painter.add(egui::Shape::line(
                    vec![point(9., -8.5), point(9., -3.), point(3.5, -3.)],
                    st,
                ));
            }
        }
        Icon::Plus => {
            painter.line_segment([p(12.0, 5.5), p(12.0, 18.5)], st);
            painter.line_segment([p(5.5, 12.0), p(18.5, 12.0)], st);
        }
        Icon::Labs => {
            painter.line_segment([grid(8., 2.), grid(16., 2.)], st);
            rounded(
                &[
                    (9., 2.),
                    (9., 9.),
                    (3., 19.),
                    (4., 22.),
                    (20., 22.),
                    (21., 19.),
                    (15., 9.),
                    (15., 2.),
                ],
                2.,
                false,
            );
            painter.line_segment([grid(6., 14.), grid(18., 14.)], st);
        }
        Icon::Undo | Icon::Redo => {
            let q = |x: f32, y: f32| p(if icon == Icon::Undo { x } else { 24.0 - x }, y);
            painter.add(egui::Shape::line(
                vec![q(9.0, 14.0), q(4.0, 9.0), q(9.0, 4.0)],
                st,
            ));
            let mut path = vec![q(4.0, 9.0)];
            path.extend((0..=12).map(|i| {
                let a = std::f32::consts::PI * (i as f32 / 12.0 - 0.5);
                q(14.5 + a.cos() * 5.5, 14.5 + a.sin() * 5.5)
            }));
            path.push(q(11.0, 20.0));
            painter.add(egui::Shape::line(path, st));
        }
        Icon::Alert => {
            rounded(&[(12., 2.), (22.5, 20.5), (1.5, 20.5)], 2.8, true);
            painter.line_segment([p(12., 9.), p(12., 13.8)], st);
            painter.circle_filled(p(12., 16.8), 1.05 * s, color);
        }
        Icon::ArrowRight => {
            painter.line_segment([p(5.0, 12.0), p(19.0, 12.0)], st);
            painter.add(egui::Shape::line(
                vec![p(13.5, 6.5), p(19.0, 12.0), p(13.5, 17.5)],
                st,
            ));
        }
        Icon::Video => {
            let r = Rect::from_min_max(p(3.0, 6.0), p(16.0, 18.0));
            painter.rect_stroke(
                r,
                CornerRadius::same((2.5 * s).round() as u8),
                st,
                StrokeKind::Middle,
            );
            painter.add(egui::Shape::line(
                vec![p(16.0, 10.0), p(21.0, 7.2), p(21.0, 16.8), p(16.0, 14.0)],
                st,
            ));
        }
        Icon::Trash => {
            // Separate the lid from the sides so the rim stays clear at small sizes.
            painter.line_segment([p(3.0, 6.0), p(21.0, 6.0)], st);
            painter.add(egui::Shape::line(
                vec![p(8.0, 5.8), p(9.2, 3.0), p(14.8, 3.0), p(16.0, 5.8)],
                st,
            ));
            painter.add(egui::Shape::line(
                vec![
                    p(5.4, 8.3),
                    p(6.3, 19.1),
                    p(6.8, 20.3),
                    p(8.0, 21.0),
                    p(16.0, 21.0),
                    p(17.2, 20.3),
                    p(17.7, 19.1),
                    p(18.6, 8.3),
                ],
                st,
            ));
            for x in [9.8, 14.2] {
                painter.line_segment([p(x, 10.0), p(x, 17.0)], st);
            }
        }
        Icon::Download => {
            painter.line_segment([p(12.0, 4.5), p(12.0, 15.0)], st);
            painter.add(egui::Shape::line(
                vec![p(7.5, 11.0), p(12.0, 15.5), p(16.5, 11.0)],
                st,
            ));
            painter.add(egui::Shape::line(
                vec![p(4.5, 16.5), p(4.5, 19.5), p(19.5, 19.5), p(19.5, 16.5)],
                st,
            ));
        }
        Icon::Gear => {
            let mut outline = Vec::with_capacity(36);
            for tooth in 0..6 {
                for (phase, radius) in [
                    (-0.50, 8.1),
                    (-0.30, 8.3),
                    (-0.18, 10.5),
                    (0.18, 10.5),
                    (0.30, 8.3),
                ] {
                    let angle = std::f32::consts::FRAC_PI_2
                        + (tooth as f32 + phase) * std::f32::consts::FRAC_PI_3;
                    let (sin, cos) = angle.sin_cos();
                    outline.push(p(12.0 + cos * radius, 12.0 + sin * radius));
                }
            }
            painter.add(egui::Shape::closed_line(outline, st));
            painter.circle_stroke(p(12.0, 12.0), 3.3 * s, st);
        }
    }
}

// ---------- Reusable Frames & Styled Controls ----------

pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(col_card())
        .stroke(Stroke::new(1.0_f32, col_line()))
        .corner_radius(CornerRadius::same(radius_card()))
}

/// A window over the page that asks something.
pub fn dialog_frame(margin: i8) -> egui::Frame {
    if !fresh() {
        return egui::Frame::new()
            .fill(col_card())
            .stroke(Stroke::new(1.0_f32, col_line2()))
            .corner_radius(14)
            .inner_margin(margin);
    }
    egui::Frame::new()
        .fill(tone(Color32::from_rgb(0x16, 0x13, 0x1A), Color32::WHITE))
        .stroke(Stroke::new(1.0_f32, col_line2()))
        .shadow(float_shadow())
        .corner_radius(20)
        .inner_margin(24)
}

/// A small question. The standard look draws it like any other card.
pub fn question_frame() -> egui::Frame {
    if fresh() {
        dialog_frame(24)
    } else {
        card_frame().inner_margin(egui::Margin::same(22))
    }
}

/// A square tick box. Buttons are round enough to turn a plain one into a dot.
pub fn checkbox(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    if !fresh() {
        return ui.checkbox(on, label);
    }
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        for state in [
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
        ] {
            state.corner_radius = CornerRadius::same(4);
            state.bg_stroke = Stroke::new(1.0_f32, if *on { col_acc() } else { col_line3() });
            state.bg_fill = if *on { col_acc_dim() } else { col_sub_bg() };
        }
        ui.checkbox(on, label)
    })
    .inner
}

/// The small arrow at the end of a dropdown.
fn paint_drop_arrow(p: &egui::Painter, center: Pos2, color: Color32) {
    if !fresh() {
        p.add(egui::Shape::convex_polygon(
            vec![
                center + Vec2::new(-3.6, -1.8),
                center + Vec2::new(3.6, -1.8),
                center + Vec2::new(0.0, 2.4),
            ],
            color,
            Stroke::NONE,
        ));
        return;
    }
    p.line_segment(
        [center + Vec2::new(-4.0, -2.0), center + Vec2::new(0.0, 2.0)],
        Stroke::new(1.6_f32, color),
    );
    p.line_segment(
        [center + Vec2::new(0.0, 2.0), center + Vec2::new(4.0, -2.0)],
        Stroke::new(1.6_f32, color),
    );
}

/// A dropdown with the arrow this look uses.
pub fn dropdown(id: &str) -> egui::ComboBox {
    let combo = egui::ComboBox::from_id_salt(id);
    if !fresh() {
        return combo;
    }
    combo.icon(|ui, rect, _, open, _| {
        paint_drop_arrow(
            ui.painter(),
            rect.center(),
            if open { col_t1() } else { col_t2() },
        );
    })
}

/// A block of related settings. The standard look has no box around them.
pub fn group<R>(ui: &mut Ui, body: impl FnOnce(&mut Ui) -> R) -> R {
    if fresh() {
        group_frame().show(ui, body).inner
    } else {
        ui.scope(body).inner
    }
}

fn group_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(tone(
            Color32::from_rgb(0x1D, 0x19, 0x21),
            Color32::from_rgb(0xFC, 0xF7, 0xF3),
        ))
        .stroke(Stroke::new(1.0_f32, col_line()))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin {
            left: 16,
            right: 16,
            top: 6,
            bottom: 8,
        })
}

/// A filter that is either on or off.
pub fn filter_chip(ui: &mut Ui, label: &str, on: bool) -> bool {
    if !fresh() {
        let text =
            egui::RichText::new(label)
                .size(13.)
                .color(if on { col_acc2() } else { col_t2() });
        return ui.selectable_label(on, text).clicked();
    }
    let font = sidebar_font(ui.ctx(), 12.5);
    let text = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font, Color32::PLACEHOLDER);
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(text.size().x + 26.0, 30.0), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), on, label)
    });
    let lit = ui.ctx().animate_bool(resp.id, on);
    let active = resp.hovered() || resp.has_focus();
    let idle = if active { col_hover() } else { col_raise() };
    ui.painter().rect(
        rect,
        CornerRadius::same(15),
        idle.lerp_to_gamma(col_acc_dim(), lit),
        Stroke::new(1.0_f32, col_line2().lerp_to_gamma(col_acc(), lit)),
        StrokeKind::Inside,
    );
    let color = if on {
        col_acc2()
    } else if active {
        col_t1()
    } else {
        col_t2()
    };
    ui.painter()
        .galley(rect.center() - text.size() * 0.5, text, color);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// Shows which control the keyboard is on. Clicking with the mouse doesn't give these controls focus.
pub fn focus_ring(p: &egui::Painter, rect: Rect, radius: u8) {
    p.rect_stroke(
        rect.expand(3.0),
        CornerRadius::same(radius + 2),
        Stroke::new(1.0_f32, col_acc2()),
        StrokeKind::Inside,
    );
}

/// The title of the settings row a control sits in, which is the only name a bare switch has.
const ROW_TITLE: &str = "row title";

pub fn toggle_switch(ui: &mut Ui, on: &mut bool) -> Response {
    let desired = Vec2::new(36.0, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| {
        let title = ui
            .stack()
            .iter()
            .find_map(|s| s.tags().get_downcast::<String>(ROW_TITLE));
        egui::WidgetInfo::selected(
            egui::WidgetType::Checkbox,
            ui.is_enabled(),
            *on,
            title.map_or("", String::as_str),
        )
    });
    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(resp.id, *on);
        let track_col = if *on {
            col_acc()
        } else if resp.hovered() {
            col_line3()
        } else {
            col_line2()
        };
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(10), track_col);
        let knob_x = egui::lerp((rect.left() + 10.0)..=(rect.right() - 10.0), how_on);
        let knob_col = if *on {
            col_card()
        } else {
            Color32::from_rgb(0x8C, 0x8C, 0x96)
        };
        painter.circle_filled(Pos2::new(knob_x, rect.center().y), 7.5, knob_col);
        if resp.has_focus() {
            focus_ring(painter, rect, 10);
        }
    }
    resp
}

pub fn primary_button(ui: &mut Ui, icon: Option<Icon>, label: &str, height: f32) -> Response {
    styled_button(
        ui,
        icon,
        label,
        height,
        look(col_acc(), col_t1()),
        look(accent_hover(), tone(Color32::WHITE, col_t2())),
        look(accent_ink(), col_bg()),
        None,
        None,
    )
}

pub fn secondary_button(ui: &mut Ui, icon: Option<Icon>, label: &str, height: f32) -> Response {
    styled_button(
        ui,
        icon,
        label,
        height,
        col_raise(),
        col_hover(),
        col_t1(),
        Some(col_line2()),
        Some(col_line3()),
    )
}

pub fn ghost_button(
    ui: &mut Ui,
    icon: Option<Icon>,
    label: &str,
    height: f32,
    danger: bool,
) -> Response {
    let fg = if danger { col_danger() } else { col_t2() };
    styled_button(
        ui,
        icon,
        label,
        height,
        Color32::TRANSPARENT,
        col_hover(),
        fg,
        None,
        None,
    )
}

fn accent_hover() -> Color32 {
    tone(
        Color32::from_rgb(0xF7, 0xCB, 0xB0),
        Color32::from_rgb(142, 53, 20),
    )
}
fn accent_ink() -> Color32 {
    tone(Color32::from_rgb(0x25, 0x16, 0x0E), Color32::WHITE)
}

/// The editors' main action, in the accent color.
pub fn accent_button(ui: &mut Ui, label: &str, height: f32) -> Response {
    styled_button(
        ui,
        None,
        label,
        height,
        col_acc2(),
        accent_hover(),
        accent_ink(),
        None,
        None,
    )
}

/// Panel buttons that span the whole sidebar.
pub fn wide_button(ui: &mut Ui, icon: Option<Icon>, label: &str, kind: Wide) -> Response {
    let (fill, hover, fg, line, hover_line) = match kind {
        Wide::Primary => (col_acc2(), accent_hover(), accent_ink(), None, None),
        Wide::Secondary => (
            col_raise(),
            col_hover(),
            col_t1(),
            Some(col_line2()),
            Some(col_line3()),
        ),
    };
    let width = ui.available_width();
    styled_button_sized(
        ui,
        icon,
        label,
        34.,
        Some(width),
        fill,
        hover,
        fg,
        line,
        hover_line,
    )
}

#[derive(Clone, Copy)]
pub enum Wide {
    Primary,
    Secondary,
}

/// Borderless icon action for toolbars.
pub fn ghost_icon_button(ui: &mut Ui, icon: Icon, size: f32, label: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    let active = resp.hovered() || resp.has_focus();
    if active {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(7), col_hover());
    }
    paint_icon(
        ui.painter(),
        Rect::from_center_size(rect.center(), Vec2::splat(17.0)),
        icon,
        if active { col_t1() } else { col_t2() },
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
}

/// A trash button that sits beside a panel's add button.
pub fn danger_icon_button(ui: &mut Ui, icon: Icon, size: f32, label: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    let active = resp.hovered() || resp.has_focus();
    ui.painter().rect(
        rect,
        CornerRadius::same(radius_sm()),
        if active { col_hover() } else { col_raise() },
        Stroke::new(1.0_f32, if active { col_line3() } else { col_line2() }),
        StrokeKind::Inside,
    );
    paint_icon(
        ui.painter(),
        Rect::from_center_size(rect.center(), Vec2::splat(16.0)),
        icon,
        col_danger(),
    );
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
}

/// Joined options for a short choice, with the picked one tinted like an active tool.
pub fn segmented<T: PartialEq + Copy>(ui: &mut Ui, value: &mut T, options: &[(T, &str)]) -> bool {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
    ui.painter().rect(
        rect,
        CornerRadius::same(radius_sm()),
        col_raise(),
        Stroke::new(1.0_f32, col_line2()),
        StrokeKind::Inside,
    );
    let before = *value;
    let width = rect.width() / options.len() as f32;
    for (i, (option, label)) in options.iter().enumerate() {
        let part = Rect::from_min_size(
            rect.min + Vec2::new(width * i as f32, 0.0),
            Vec2::new(width, rect.height()),
        );
        let resp = ui
            .interact(part, ui.id().with(("segment", *label)), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        resp.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::RadioButton,
                ui.is_enabled(),
                before == *option,
                *label,
            )
        });
        if resp.clicked() {
            *value = *option;
        }
        let on = before == *option;
        if on {
            ui.painter().rect(
                part,
                CornerRadius::same(radius_sm()),
                col_acc_dim(),
                Stroke::new(1.0_f32, col_acc_line()),
                StrokeKind::Inside,
            );
        }
        ui.painter().text(
            part.center(),
            Align2::CENTER_CENTER,
            label,
            if fresh() {
                sidebar_font(ui.ctx(), 12.5)
            } else {
                FontId::proportional(13.0)
            },
            if on {
                col_acc2()
            } else if resp.hovered() || resp.has_focus() {
                col_t1()
            } else {
                col_t2()
            },
        );
    }
    before != *value
}

/// Two or three choices side by side, at the right of a setting.
pub fn switcher<T: PartialEq + Copy>(
    ui: &mut Ui,
    width: f32,
    value: &mut T,
    options: &[(T, &str)],
) -> bool {
    ui.allocate_ui_with_layout(
        Vec2::new(width, 34.0),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| segmented(ui, value, options),
    )
    .inner
}

#[allow(clippy::too_many_arguments)]
fn styled_button(
    ui: &mut Ui,
    icon: Option<Icon>,
    label: &str,
    height: f32,
    fill: Color32,
    hover_fill: Color32,
    fg: Color32,
    stroke: Option<Color32>,
    hover_stroke: Option<Color32>,
) -> Response {
    styled_button_sized(
        ui,
        icon,
        label,
        height,
        None,
        fill,
        hover_fill,
        fg,
        stroke,
        hover_stroke,
    )
}

#[allow(clippy::too_many_arguments)]
fn styled_button_sized(
    ui: &mut Ui,
    icon: Option<Icon>,
    label: &str,
    height: f32,
    width: Option<f32>,
    fill: Color32,
    hover_fill: Color32,
    fg: Color32,
    stroke: Option<Color32>,
    hover_stroke: Option<Color32>,
) -> Response {
    let face = |size| {
        if fresh() {
            sidebar_font(ui.ctx(), size)
        } else {
            FontId::proportional(size)
        }
    };
    let font = face(if height >= 42. {
        look(14.5, 15.)
    } else if height <= 29.0 {
        12.0
    } else {
        13.0
    });
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), fg);
    let pad_x = if height >= 42. {
        24.
    } else if height <= 29.0 {
        11.0
    } else {
        14.0
    };
    let icon_w = if icon.is_some() { 14.0 + 7.0 } else { 0.0 };
    let w = width.unwrap_or_else(|| (galley.size().x + icon_w + pad_x * 2.0).max(height));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });

    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let bg = if hovered { hover_fill } else { fill };
        let fg_col = if hovered && fill == Color32::TRANSPARENT && fg == col_t2() {
            col_t1()
        } else {
            fg
        };
        let p = ui.painter();
        if bg != Color32::TRANSPARENT {
            p.rect_filled(rect, CornerRadius::same(radius_sm()), bg);
        }
        if let Some(sc) = if hovered {
            hover_stroke.or(stroke)
        } else {
            stroke
        } {
            p.rect_stroke(
                rect,
                CornerRadius::same(radius_sm()),
                Stroke::new(1.0_f32, sc),
                StrokeKind::Inside,
            );
        }
        let content_w = galley.size().x + icon_w;
        let mut x = rect.center().x - content_w * 0.5;
        if let Some(ic) = icon {
            let irec = Rect::from_center_size(
                Pos2::new(x + 7.0, rect.center().y),
                Vec2::splat(if ic == Icon::Refresh { 17.0 } else { 14.0 }),
            );
            paint_icon(p, irec, ic, fg_col);
            x += icon_w;
        }
        p.text(
            Pos2::new(x, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font,
            fg_col,
        );
        if resp.has_focus() {
            focus_ring(p, rect, radius_sm());
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn close_button(ui: &mut Ui, size: f32, label: &str, color: Color32) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    let active = response.hovered() || response.has_focus();
    if active {
        ui.painter()
            .rect_filled(rect, 6, color.gamma_multiply(0.12));
    }
    for y in [-5., 5.] {
        let v = Vec2::new(5., y);
        ui.painter().line_segment(
            [rect.center() - v, rect.center() + v],
            Stroke::new(1.6_f32, color),
        );
    }
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
}

pub fn icon_square_button(ui: &mut Ui, icon: Icon, size: f32, tooltip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let p = ui.painter();
        p.rect_filled(
            rect,
            CornerRadius::same(7),
            if hovered { col_hover() } else { col_raise() },
        );
        p.rect_stroke(
            rect,
            CornerRadius::same(7),
            Stroke::new(1.0_f32, if hovered { col_line3() } else { col_line2() }),
            StrokeKind::Inside,
        );
        let icon_size = match icon {
            Icon::Gear | Icon::Refresh => 18.0,
            _ => 14.0,
        };
        let irec = Rect::from_center_size(rect.center(), Vec2::splat(icon_size));
        paint_icon(p, irec, icon, if hovered { col_t1() } else { col_t2() });
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip)
}

pub fn danger_button(ui: &mut Ui, icon: Option<Icon>, label: &str, height: f32) -> Response {
    styled_button(
        ui,
        icon,
        label,
        height,
        tone(
            Color32::from_rgb(0x32, 0x1B, 0x1E),
            Color32::from_rgb(255, 237, 239),
        ),
        tone(
            Color32::from_rgb(0x45, 0x22, 0x26),
            Color32::from_rgb(255, 220, 223),
        ),
        col_danger(),
        Some(col_danger_line()),
        Some(col_danger()),
    )
}

fn standard_hotkey_button(ui: &mut Ui, label: &str, recording: bool) -> Response {
    let font = FontId::monospace(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), col_t1());
    let w = (galley.size().x + 24.0).max(68.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 30.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let (fill, stroke, fg) = if recording {
            (col_acc_dim(), col_acc_line(), col_acc2())
        } else if hovered {
            (col_hover(), col_line3(), col_t1())
        } else {
            (col_raise(), col_line2(), col_t1())
        };
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(radius_sm()), fill);
        p.rect_stroke(
            rect,
            CornerRadius::same(radius_sm()),
            Stroke::new(1.0_f32, stroke),
            StrokeKind::Inside,
        );
        p.text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A shortcut to click and change, drawn as the keys to press.
pub fn hotkey_button(ui: &mut Ui, label: &str, recording: bool) -> Response {
    if !fresh() {
        return standard_hotkey_button(ui, label, recording);
    }
    let unset = label == "Not set";
    let plain = recording || unset;
    let font = sidebar_font(ui.ctx(), 13.0);
    let ink = if recording {
        col_acc2()
    } else if unset {
        col_t2()
    } else {
        super::onboarding::NIGHT
    };
    let caps: Vec<_> = if plain {
        vec![label]
    } else {
        label.split(" + ").collect()
    };
    let caps: Vec<_> = caps
        .into_iter()
        .map(|cap| {
            ui.painter()
                .layout_no_wrap(cap.to_owned(), font.clone(), ink)
        })
        .collect();
    let cap_width = |text: &std::sync::Arc<egui::Galley>| {
        (text.size().x + 22.0).max(if plain { 74.0 } else { 40.0 })
    };
    let width = caps.iter().map(cap_width).sum::<f32>() + 5.0 * (caps.len() - 1) as f32;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 34.0), Sense::click());
    let enabled = ui.is_enabled();
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    if ui.is_rect_visible(rect) {
        let lit = resp.hovered() || resp.has_focus();
        let p = ui.painter();
        let mut x = rect.left();
        for text in caps {
            let cap = Rect::from_min_size(
                Pos2::new(x, rect.top()),
                Vec2::new(cap_width(&text), rect.height()),
            );
            x = cap.right() + 5.0;
            let middle = if plain {
                let (fill, line) = if recording {
                    (col_acc_dim(), col_acc())
                } else if lit {
                    (col_hover(), col_line3())
                } else {
                    (Color32::TRANSPARENT, col_line2())
                };
                p.rect(
                    cap,
                    CornerRadius::same(9),
                    fill,
                    Stroke::new(1.0_f32, line),
                    StrokeKind::Inside,
                );
                cap.center()
            } else {
                super::onboarding::key_face(p, cap, 9, lit).center()
            };
            p.galley(middle - text.size() * 0.5, text, ink);
        }
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn chip_pill(ui: &mut Ui, label: &str, accent: bool, danger: bool) {
    let font = FontId::proportional(11.0);
    let (fill, stroke, fg) = if danger {
        (
            tone(
                Color32::from_rgb(0x1B, 0x10, 0x11),
                Color32::from_rgb(255, 234, 238),
            ),
            col_danger_line(),
            col_danger(),
        )
    } else if accent {
        (col_acc_dim(), col_acc_line(), col_acc2())
    } else {
        (col_raise(), col_line2(), col_t2())
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), fg);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(galley.size().x + 18.0, 22.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(11), fill);
        p.rect_stroke(
            rect,
            CornerRadius::same(11),
            Stroke::new(1.0_f32, stroke),
            StrokeKind::Inside,
        );
        p.text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    }
}

pub fn check_chip(ui: &mut Ui, label: &str, checked: &mut bool) -> Response {
    let font = FontId::proportional(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font.clone(), col_t1());
    let w = galley.size().x + 34.0;
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *checked, label)
    });
    if ui.is_rect_visible(rect) {
        paint_check_chip(ui, rect, &resp, label, font, 26.0, *checked);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The box, tick and label of a chip that is either on or off. `text_x` is where the label starts.
pub fn paint_check_chip(
    ui: &Ui,
    rect: Rect,
    resp: &Response,
    label: &str,
    font: FontId,
    text_x: f32,
    checked: bool,
) {
    let hovered = resp.hovered();
    let p = ui.painter();
    let stroke = if checked || hovered {
        col_line3()
    } else {
        col_line2()
    };
    p.rect_filled(
        rect,
        CornerRadius::same(7),
        if hovered { col_hover() } else { col_raise() },
    );
    p.rect_stroke(
        rect,
        CornerRadius::same(7),
        Stroke::new(1.0_f32, stroke),
        StrokeKind::Inside,
    );

    let cx = rect.left() + 14.0;
    let cy = rect.center().y;
    if checked {
        p.add(egui::Shape::line(
            vec![
                Pos2::new(cx - 4.0, cy + 0.2),
                Pos2::new(cx - 1.2, cy + 3.2),
                Pos2::new(cx + 4.4, cy - 3.2),
            ],
            Stroke::new(1.8_f32, col_acc()),
        ));
    } else {
        p.circle_stroke(Pos2::new(cx, cy), 4.0, Stroke::new(1.2_f32, col_t4()));
    }

    p.text(
        Pos2::new(rect.left() + text_x, cy),
        Align2::LEFT_CENTER,
        label,
        font,
        if checked { col_t1() } else { col_t2() },
    );
    if resp.has_focus() {
        focus_ring(p, rect, 7);
    }
}

/// Settings panel card with header bar + cleanly separated rows.
pub fn panel_card(
    ui: &mut Ui,
    title: &str,
    subtitle: Option<&str>,
    header_right: impl FnOnce(&mut Ui),
    body: impl FnOnce(&mut Ui),
) {
    group(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        setting_text_row(ui, title, subtitle, false, true, header_right);
        paint_hairline(ui, look(col_line2(), col_line()));
        ui.add_space(5.0);
        body(ui);
    });
}

/// Text followed by a button, both centered on the button's height.
pub fn text_button_row(ui: &mut Ui, button_height: f32, add: impl FnOnce(&mut Ui)) {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.y = button_height;
        ui.horizontal_wrapped(add);
    });
}

pub fn setting_row(
    ui: &mut Ui,
    title: &str,
    subtitle: Option<&str>,
    indented: bool,
    separator_below: bool,
    right: impl FnOnce(&mut Ui),
) {
    setting_text_row(ui, title, subtitle, indented, false, right);
    if !separator_below {
    } else if !fresh() {
        ui.add_space(3.0);
    } else {
        paint_hairline(ui, col_line());
    }
}

fn setting_text_row(
    ui: &mut Ui,
    title: &str,
    subtitle: Option<&str>,
    indented: bool,
    header: bool,
    right: impl FnOnce(&mut Ui),
) {
    egui::Frame::new()
        .fill(Color32::TRANSPARENT)
        .inner_margin(egui::Margin {
            left: if indented { 16 } else { 0 },
            right: 0,
            top: if header { 12 } else { 9 },
            bottom: if header { 12 } else { 9 },
        })
        .show(ui, |ui| {
            let width = ui.available_width();
            // The control is laid out after the row height is set, so use its width from last time.
            let id = ui.id().with((title, "control width"));
            let known: Option<f32> = ui.data(|d| d.get_temp(id));
            let subtitle = subtitle.map(|s| {
                let mut job = egui::text::LayoutJob::simple(
                    s.to_owned(),
                    FontId::proportional(12.0),
                    col_t3(),
                    (width - known.unwrap_or(52.0)).max(1.0),
                );
                job.wrap.max_rows = 3;
                ui.fonts(|f| f.layout_job(job))
            });
            let extra = subtitle.as_ref().map_or(0.0, |g| {
                g.size().y - ui.fonts(|f| f.row_height(&FontId::proportional(12.0)))
            });
            let height: f32 = if subtitle.is_some() { 38.0 } else { 30.0 };
            let height = (height + extra.max(0.0)).max(ui.spacing().interact_size.y);
            let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
            let mut controls = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(rect)
                    .layout(egui::Layout::right_to_left(egui::Align::Center))
                    .ui_stack_info(
                        egui::UiStackInfo::default().with_tag_value(ROW_TITLE, title.to_owned()),
                    ),
            );
            // Sliders fill with the selection color.
            if fresh() {
                controls.visuals_mut().selection.bg_fill = col_acc();
            }
            controls.spacing_mut().slider_width = (width * 0.32).clamp(108.0, 210.0);
            right(&mut controls);

            let text_end = if controls.min_rect().width() > 0.0 {
                controls.min_rect().left() - 10.0
            } else {
                rect.right()
            };
            let used = rect.right() - text_end;
            if known.is_none_or(|k| (k - used).abs() > 0.5) {
                ui.data_mut(|d| d.insert_temp(id, used));
                ui.ctx().request_discard("setting control width");
            }
            labels(
                ui,
                rect.with_max_x(text_end.max(rect.left())),
                title,
                subtitle.map(egui::Label::new),
                header,
                extra.max(0.0),
            );
        });
}

pub fn centered_labels(ui: &mut Ui, rect: Rect, title: &str, subtitle: Option<&str>, strong: bool) {
    let subtitle = subtitle.map(|s| {
        egui::Label::new(
            egui::RichText::new(s)
                .font(FontId::proportional(12.0))
                .color(col_t3()),
        )
        .truncate()
    });
    labels(ui, rect, title, subtitle, strong, 0.0);
}

/// `extra` is the height of the subtitle's lines after the first.
fn labels(
    ui: &mut Ui,
    rect: Rect,
    title: &str,
    subtitle: Option<egui::Label>,
    strong: bool,
    extra: f32,
) {
    let title_font = match (fresh(), strong) {
        (true, true) => heading_font(ui.ctx(), 14.5),
        (true, false) => sidebar_font(ui.ctx(), 13.5),
        (false, _) => FontId::proportional(if strong { 15.0 } else { 14.0 }),
    };
    let subtitle_font = FontId::proportional(12.0);
    let height = ui.fonts(|fonts| {
        fonts.row_height(&title_font)
            + if subtitle.is_some() {
                fonts.row_height(&subtitle_font) + 2.0 + extra
            } else {
                0.0
            }
    });
    let bounds = Rect::from_min_size(
        Pos2::new(rect.left(), rect.center().y - height * 0.5),
        Vec2::new(rect.width(), height),
    );
    let mut text = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(bounds)
            .layout(egui::Layout::top_down(egui::Align::LEFT)),
    );
    text.spacing_mut().item_spacing.y = 2.0;
    let label = egui::RichText::new(title).font(title_font).color(col_t1());
    text.add(
        egui::Label::new(if strong && !fresh() {
            label.strong()
        } else {
            label
        })
        .truncate(),
    );
    if let Some(subtitle) = subtitle {
        text.add(subtitle);
    }
}

pub fn paint_hairline(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, color);
}

/// Map a normalized horizontal slider position `t` in `0..=1` to an integer value in `min_v..=max_v`
/// with gentle magnetic detents at every multiple of `snap_step` while keeping every intermediate
/// integer smoothly reachable by mouse.
pub fn snap_slider_value(t: f32, min_v: u32, max_v: u32, snap_step: u32, track_w: f32) -> u32 {
    if max_v <= min_v {
        return min_v;
    }
    let t = t.clamp(0.0, 1.0);
    let span = (max_v - min_v) as f32;
    let raw = min_v as f32 + t * span;
    if snap_step <= 1 {
        return (raw.round() as u32).clamp(min_v, max_v);
    }

    let step = snap_step as f32;
    let px_per_unit = (track_w / span).max(0.25);
    let detent = (4.5 / px_per_unit).clamp(0.75, step * 0.28);

    let lo_mult = ((raw / step).floor() as i32) * (snap_step as i32);
    let hi_mult = lo_mult + (snap_step as i32);

    if lo_mult >= min_v as i32 && (raw - lo_mult as f32) <= detent {
        return (lo_mult as u32).clamp(min_v, max_v);
    }
    if hi_mult <= max_v as i32 && (hi_mult as f32 - raw) <= detent {
        return (hi_mult as u32).clamp(min_v, max_v);
    }

    let left_val = if lo_mult >= min_v as i32 {
        (lo_mult + 1) as f32
    } else {
        min_v as f32
    };
    let left_edge = if lo_mult >= min_v as i32 {
        lo_mult as f32 + detent
    } else {
        min_v as f32
    };
    let right_val = if hi_mult <= max_v as i32 {
        (hi_mult - 1) as f32
    } else {
        max_v as f32
    };
    let right_edge = if hi_mult <= max_v as i32 {
        hi_mult as f32 - detent
    } else {
        max_v as f32
    };

    if right_edge > left_edge && right_val >= left_val {
        let frac = ((raw - left_edge) / (right_edge - left_edge)).clamp(0.0, 1.0);
        let mapped = left_val + frac * (right_val - left_val);
        (mapped.round() as u32).clamp(min_v, max_v)
    } else {
        (raw.round() as u32).clamp(min_v, max_v)
    }
}

/// Sleek horizontal slider with magnetic detents every `snap_step` units and ±1 arrow-key stepping.
pub fn snapping_slider_u32(
    ui: &mut Ui,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    snap_step: u32,
) -> Response {
    let min_v = *range.start();
    let max_v = *range.end();
    let width = ui.spacing().slider_width;
    let height = 22.0;
    let (rect, mut resp) =
        ui.allocate_exact_size(Vec2::new(width, height), Sense::click_and_drag());

    let knob_r = 7.5_f32;
    let track_left = rect.left() + knob_r;
    let track_right = rect.right() - knob_r;
    let track_w = (track_right - track_left).max(1.0);
    let cy = rect.center().y;

    if resp.clicked() || resp.drag_started() {
        resp.request_focus();
    }

    if resp.is_pointer_button_down_on() {
        if let Some(pos) = ui.ctx().pointer_interact_pos() {
            let t = ((pos.x - track_left) / track_w).clamp(0.0, 1.0);
            let next = snap_slider_value(t, min_v, max_v, snap_step, track_w);
            if next != *value {
                *value = next;
                resp.mark_changed();
            }
        }
    }

    if resp.has_focus() {
        let (inc, dec, home, end) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::Home),
                i.key_pressed(egui::Key::End),
            )
        });
        let mut next = *value;
        if inc {
            next = next.saturating_add(1).min(max_v);
        }
        if dec {
            next = next.saturating_sub(1).max(min_v);
        }
        if home {
            next = min_v;
        }
        if end {
            next = max_v;
        }
        if next != *value {
            *value = next;
            resp.mark_changed();
        }
    }

    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let span = (max_v.saturating_sub(min_v)).max(1) as f32;
        let frac = ((*value).clamp(min_v, max_v) - min_v) as f32 / span;
        let knob_x = track_left + frac * track_w;

        // Track background
        let track_rect = Rect::from_min_max(
            Pos2::new(track_left, cy - 2.0),
            Pos2::new(track_right, cy + 2.0),
        );
        p.rect_filled(track_rect, CornerRadius::same(2), col_bar_subtle());

        // Subtle detent ticks at multiples of `snap_step`
        if snap_step > 1 {
            let first = ((min_v + snap_step - 1) / snap_step) * snap_step;
            let mut m = first;
            while m <= max_v {
                let mf = (m - min_v) as f32 / span;
                let mx = track_left + mf * track_w;
                let active_detent = *value == m;
                let tick_col = if active_detent {
                    col_acc_line()
                } else {
                    col_line2()
                };
                p.line_segment(
                    [Pos2::new(mx, cy - 4.0), Pos2::new(mx, cy + 4.0)],
                    Stroke::new(1.0_f32, tick_col),
                );
                m = m.saturating_add(snap_step);
                if m == 0 {
                    break;
                }
            }
        }

        // Filled track portion up to knob
        if knob_x > track_left + 1.0 {
            let fill_rect =
                Rect::from_min_max(Pos2::new(track_left, cy - 2.0), Pos2::new(knob_x, cy + 2.0));
            p.rect_filled(
                fill_rect,
                CornerRadius::same(2),
                look(col_acc(), col_line3()),
            );
        }

        // Focus ring
        if resp.has_focus() {
            p.circle_stroke(
                Pos2::new(knob_x, cy),
                knob_r + 2.5,
                Stroke::new(1.0_f32, col_acc_line()),
            );
        }

        // Knob matching existing egui dark slider aesthetic
        let knob_center = Pos2::new(knob_x, cy);
        if fresh() {
            p.circle_filled(
                knob_center,
                knob_r,
                if resp.hovered() || resp.dragged() {
                    col_acc2()
                } else {
                    col_acc()
                },
            );
        } else {
            let fill = if resp.dragged() {
                col_hover()
            } else if resp.hovered() {
                col_raise()
            } else {
                col_card()
            };
            let line = if resp.dragged() || resp.has_focus() {
                col_acc()
            } else {
                col_t1()
            };
            p.circle_filled(knob_center, knob_r, fill);
            p.circle_stroke(knob_center, knob_r, Stroke::new(1.3_f32, line));
        }
    }

    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Settings dropdown with a scrollable list that fits the viewport.
pub fn combo_box(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    width: f32,
    selected_text: &str,
    add_contents: impl FnOnce(&mut Ui),
) {
    combo_popup(
        ui,
        id_salt,
        width,
        selected_text,
        egui::PopupCloseBehavior::CloseOnClick,
        add_contents,
    );
}

/// A dropdown that stays open while several items are ticked. Returns true when it is opened.
pub fn multi_combo_box(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    width: f32,
    selected_text: &str,
    add_contents: impl FnOnce(&mut Ui),
) -> bool {
    combo_popup(
        ui,
        id_salt,
        width,
        selected_text,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        add_contents,
    )
}

/// One item of a `multi_combo_box`, with a tick when it is on.
pub fn tick_item(ui: &mut Ui, label: &str, on: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), on, label)
    });
    let p = ui.painter();
    if on || resp.hovered() || resp.has_focus() {
        p.rect_filled(
            rect,
            CornerRadius::same(radius_sm()),
            if on { col_acc_dim() } else { col_hover() },
        );
    }
    let mut job = egui::text::LayoutJob::simple(
        label.into(),
        FontId::proportional(13.),
        col_t1(),
        rect.width() - 42.,
    );
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let text = p.layout_job(job);
    p.galley(
        rect.left_center() + Vec2::new(8., -text.size().y * 0.5),
        text,
        col_t1(),
    );
    if on {
        let c = rect.right_center() - Vec2::new(16., 0.);
        p.add(egui::Shape::line(
            vec![
                c + Vec2::new(-4.5, 0.),
                c + Vec2::new(-1.3, 3.4),
                c + Vec2::new(4.7, -3.4),
            ],
            Stroke::new(2.0_f32, col_acc()),
        ));
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
        .clicked()
}

fn combo_popup(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash,
    width: f32,
    selected_text: &str,
    close: egui::PopupCloseBehavior,
    add_contents: impl FnOnce(&mut Ui),
) -> bool {
    let height = 32.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let popup_id = ui.make_persistent_id(id_salt);
    let is_open = ui.memory(|m| m.is_popup_open(popup_id));

    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }

    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered();
        let p = ui.painter();
        let fill = if hovered || is_open {
            col_hover()
        } else {
            col_raise()
        };
        let stroke = if is_open || hovered {
            col_line3()
        } else {
            col_line2()
        };

        p.rect_filled(rect, CornerRadius::same(radius_sm()), fill);
        p.rect_stroke(
            rect,
            CornerRadius::same(radius_sm()),
            Stroke::new(1.0_f32, stroke),
            StrokeKind::Inside,
        );
        let font = FontId::proportional(13.);
        let mut job =
            egui::text::LayoutJob::simple(selected_text.into(), font, col_t1(), width - 38.);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let text = p.layout_job(job);
        p.galley(
            rect.left_center() + Vec2::new(11., -text.size().y * 0.5),
            text,
            col_t1(),
        );

        paint_drop_arrow(
            p,
            rect.right_center() - Vec2::new(look(15.0, 13.0), 0.0),
            if hovered || is_open {
                col_t1()
            } else {
                col_t2()
            },
        );
    }

    let resp = resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(selected_text);
    let below = ui.ctx().screen_rect().bottom() - rect.bottom();
    let above = rect.top() - ui.ctx().screen_rect().top();
    let flip = below < 272. && above > below;
    let space = if flip { above } else { below };
    egui::popup_above_or_below_widget(
        ui,
        popup_id,
        &resp,
        if flip {
            egui::AboveOrBelow::Above
        } else {
            egui::AboveOrBelow::Below
        },
        close,
        |ui| {
            ui.spacing_mut().item_spacing.y = 2.;
            ui.spacing_mut().interact_size.y = 30.;
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            egui::ScrollArea::vertical()
                .max_height((space - 24.).clamp(64., 260.))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.with_layout(
                        egui::Layout::top_down_justified(egui::Align::LEFT),
                        add_contents,
                    );
                });
        },
    );
    resp.clicked() && !is_open
}

pub fn mini_level_meter(ui: &mut Ui, level: f32, width: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 5.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect_filled(rect, CornerRadius::same(3), col_raise());
        let fill_w =
            (rect.width() * level.clamp(0.0, 1.0)).max(if level > 0.01 { 3.0 } else { 0.0 });
        if fill_w > 0.0 {
            let fill_rect = Rect::from_min_size(rect.min, Vec2::new(fill_w, rect.height()));
            let col = if level > 0.72 {
                col_acc()
            } else {
                Color32::from_rgb(0xB8, 0xB8, 0xC4)
            };
            p.rect_filled(fill_rect, CornerRadius::same(3), col);
        }
    }
}

// ---------- Data Viz & Placeholder Thumbnail Painters ----------

/// Paint subtle waveform bars; peaks above `hot_threshold` illuminate in warm peach `col_acc()`.
pub fn paint_waveform_bars(painter: &egui::Painter, rect: Rect, amps: &[f32], hot_threshold: f32) {
    if amps.is_empty() || rect.width() <= 2.0 {
        return;
    }
    let n = amps.len() as f32;
    let step = rect.width() / n;
    let bw = (step * 0.56).clamp(0.75, 4.0);
    let cy = rect.center().y;
    for (i, &raw) in amps.iter().enumerate() {
        let a = raw.clamp(0.06, 1.0);
        let bh = (a * rect.height()).max(2.0);
        let x = rect.left() + i as f32 * step + (step - bw) * 0.5;
        let bar = Rect::from_min_size(Pos2::new(x, cy - bh * 0.5), Vec2::new(bw, bh));
        let col = if a >= hot_threshold {
            col_acc()
        } else {
            col_bar_idle()
        };
        painter.rect_filled(bar, CornerRadius::same(1), col);
    }
}

/// Paint audio artwork, a real video thumbnail frame, or a placeholder when no frame is loaded.
#[allow(clippy::too_many_arguments)]
pub fn paint_clip_thumbnail(
    painter: &egui::Painter,
    rect: Rect,
    is_wav: bool,
    can_play: bool,
    waveform: &[f32],
    thumbnail: Option<(egui::TextureId, Vec2)>,
    format_tag: &str,
    duration_tag: &str,
    hovered: bool,
    compact: bool,
) {
    let painter = &painter.with_clip_rect(rect);
    let radius = CornerRadius::same(look(11, 7));
    let fill = if is_wav { col_sub_bg() } else { col_bg() };
    painter.rect_filled(rect, radius, fill);

    if is_wav && !waveform.is_empty() {
        let wave_rect = rect.shrink2(Vec2::new(rect.width() * 0.10, rect.height() * 0.27));
        paint_waveform_bars(painter, wave_rect, waveform, 0.65);
    } else if let Some((tex_id, tex_size)) = thumbnail.filter(|_| !is_wav) {
        // Aspect-fill (cover) UV mapping so the thumbnail fills the 16:9 rect with zero distortion.
        let rect_ar = (rect.width() / rect.height().max(1.0)).max(0.01);
        let tex_ar = (tex_size.x / tex_size.y.max(1.0)).max(0.01);
        let uv = if tex_ar > rect_ar {
            let keep = rect_ar / tex_ar;
            let pad = (1.0 - keep) * 0.5;
            Rect::from_min_max(Pos2::new(pad, 0.0), Pos2::new(1.0 - pad, 1.0))
        } else {
            let keep = tex_ar / rect_ar;
            let pad = (1.0 - keep) * 0.5;
            Rect::from_min_max(Pos2::new(0.0, pad), Pos2::new(1.0, 1.0 - pad))
        };
        painter.add(
            egui::epaint::RectShape::filled(rect, radius, Color32::WHITE).with_texture(tex_id, uv),
        );
        // Subtle scrim so the play button and format/duration badges stay crisp over bright frames.
        let scrim_alpha = if hovered { 58 } else { 32 };
        painter.rect_filled(
            rect,
            radius,
            Color32::from_rgba_unmultiplied(0x06, 0x06, 0x08, scrim_alpha),
        );
    }

    if can_play {
        // Centered circular play button
        let play_r = if compact {
            12.5
        } else if !fresh() {
            18.0
        } else if hovered {
            24.0
        } else {
            21.0
        };
        let (play_bg, play_stroke, play_fg) = if hovered {
            look(
                (
                    Color32::from_rgb(0xFB, 0xB5, 0x84),
                    Color32::from_rgb(0xFF, 0xFA, 0xF3),
                    Color32::from_rgb(0x0E, 0x0C, 0x11),
                ),
                (Color32::WHITE, Color32::WHITE, Color32::BLACK),
            )
        } else {
            (
                Color32::from_rgba_unmultiplied(0x0B, 0x0B, 0x0E, 195),
                Color32::from_rgba_unmultiplied(0xF3, 0xF3, 0xF5, 65),
                Color32::WHITE,
            )
        };
        painter.circle_filled(rect.center(), play_r, play_bg);
        painter.circle_stroke(rect.center(), play_r, Stroke::new(1.0_f32, play_stroke));
        let tri_sz = if compact { 11.0 } else { look(17.0, 14.0) };
        paint_icon(
            painter,
            Rect::from_center_size(
                Pos2::new(rect.center().x + 1.0, rect.center().y),
                Vec2::splat(tri_sz),
            ),
            Icon::Play,
            play_fg,
        );
    }

    // Top-right format chip (MP4 / WAV) & bottom-right duration pill
    let pad = if compact { 4.0 } else { 8.0 };
    let chip_font = if fresh() {
        sidebar_font(painter.ctx(), if compact { 9.0 } else { 11.0 })
    } else {
        FontId::monospace(if compact { 8.5 } else { 10.0 })
    };
    let chip_radius = CornerRadius::same(look(6, 4));
    let chip_bg = Color32::from_rgba_unmultiplied(0x06, 0x06, 0x08, 220);
    let chip_stroke = Color32::from_rgba_unmultiplied(0xF3, 0xF3, 0xF5, 50);

    if !format_tag.is_empty() {
        let g = painter.layout_no_wrap(format_tag.to_string(), chip_font.clone(), Color32::WHITE);
        let cr = Rect::from_min_size(
            Pos2::new(rect.right() - pad - g.size().x - 10.0, rect.top() + pad),
            Vec2::new(g.size().x + 10.0, g.size().y + 4.0),
        );
        painter.rect_filled(cr, chip_radius, chip_bg);
        painter.rect_stroke(
            cr,
            chip_radius,
            Stroke::new(1.0_f32, chip_stroke),
            StrokeKind::Inside,
        );
        painter.text(
            cr.center(),
            Align2::CENTER_CENTER,
            format_tag,
            chip_font.clone(),
            Color32::WHITE,
        );
    }

    if !duration_tag.is_empty() {
        let g = painter.layout_no_wrap(duration_tag.to_string(), chip_font.clone(), Color32::WHITE);
        let cr = Rect::from_min_size(
            Pos2::new(
                rect.right() - pad - g.size().x - 10.0,
                rect.bottom() - pad - g.size().y - 4.0,
            ),
            Vec2::new(g.size().x + 10.0, g.size().y + 4.0),
        );
        painter.rect_filled(cr, chip_radius, chip_bg);
        painter.rect_stroke(
            cr,
            chip_radius,
            Stroke::new(1.0_f32, chip_stroke),
            StrokeKind::Inside,
        );
        painter.text(
            cr.center(),
            Align2::CENTER_CENTER,
            duration_tag,
            chip_font,
            Color32::WHITE,
        );
    }

    painter.rect_stroke(
        rect,
        radius,
        if hovered && fresh() {
            Stroke::new(2.0_f32, col_acc())
        } else {
            Stroke::new(1.0_f32, col_line2())
        },
        StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_setting_descriptions_wrap_instead_of_being_cut_off() {
        let text = "Uses less memory when Clip it! starts minimized. The window takes a moment to open the first time.";
        let ctx = egui::Context::default();
        super::apply_theme(&ctx);
        for width in [900.0, 420.0] {
            let input = || egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 400.0))),
                ..Default::default()
            };
            let mut row = Rect::NOTHING;
            let out = ctx.run(input(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    row = ui
                        .scope(|ui| {
                            super::setting_row(ui, "Title", Some(text), false, false, |ui| {
                                ui.allocate_exact_size(Vec2::new(120.0, 20.0), Sense::hover());
                            })
                        })
                        .response
                        .rect;
                });
            });
            let (pos, galley) = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == text => {
                        Some((t.pos, t.galley.clone()))
                    }
                    _ => None,
                })
                .expect("description missing");
            let bounds = Rect::from_min_size(pos, galley.size());
            assert!(
                !galley.elided && row.contains_rect(bounds),
                "{width}: {bounds:?} in {row:?}"
            );
            assert!(bounds.right() <= row.right() - 120.0);
            assert_eq!(galley.rows.len() > 1, width < 500.0);
        }
    }

    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_focus_ring_follows_the_keyboard_and_not_the_mouse() {
        use egui::output::OutputEvent;
        let ctx = egui::Context::default();
        super::apply_theme(&ctx);
        let (mut on, mut ticked) = (false, false);
        let mut spots = [Rect::NOTHING; 3];
        let mut run = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))),
                events,
                ..Default::default()
            };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    setting_row(ui, "Show mouse cursor", None, false, false, |ui| {
                        spots[0] = toggle_switch(ui, &mut on).rect;
                    });
                    spots[1] = secondary_button(ui, None, "Open folder", 28.0).rect;
                    spots[2] = check_chip(ui, "Laughs", &mut ticked).rect;
                });
            });
            let ringed = spots.map(|spot| {
                out.shapes.iter().any(|s| match &s.shape {
                    egui::Shape::Rect(r) => {
                        r.rect == spot.expand(3.0) && r.stroke.color == col_acc2()
                    }
                    _ => false,
                })
            });
            let focused = out.platform_output.events.iter().find_map(|e| match e {
                OutputEvent::FocusGained(info) => info.label.clone(),
                _ => None,
            });
            (spots, ringed, focused)
        };
        run(vec![]);
        let (spots, ringed, _) = run(vec![]);
        assert_eq!(ringed, [false; 3]);
        for spot in spots {
            let pos = spot.center();
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            run(vec![egui::Event::PointerMoved(pos)]);
            run(vec![button(true)]);
            run(vec![button(false)]);
            assert_eq!(run(vec![]).1, [false; 3]);
        }
        let tab = |pressed| egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: Default::default(),
        };
        for (i, name) in ["Show mouse cursor", "Open folder", "Laughs"]
            .into_iter()
            .enumerate()
        {
            let first = run(vec![tab(true), tab(false)]);
            let second = run(vec![]);
            assert_eq!(first.2.or(second.2).as_deref(), Some(name));
            let mut want = [false; 3];
            want[i] = true;
            assert_eq!(second.1, want, "{name}");
        }
        assert!(on && ticked);
    }

    #[test]
    fn text_beside_a_button_is_centered_on_it() {
        let ctx = egui::Context::default();
        super::apply_theme(&ctx);
        let (mut text, mut button) = (Rect::NOTHING, Rect::NOTHING);
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    text_button_row(ui, 28.0, |ui| {
                        text = ui.label("Find your screenshots").rect;
                        button =
                            ghost_button(ui, Some(Icon::Folder), "Open folder", 28.0, false).rect;
                    });
                });
            });
        }
        let gap = (text.center().y - button.center().y).abs();
        assert!(gap <= 1.0, "text is {gap} px off the button's center");
    }

    #[test]
    fn test_snap_slider_detents_and_full_coverage() {
        // Back length slider: 5..=360 with 30s detents
        let mut seen = HashSet::new();
        let mut prev = 5u32;
        for i in 0..=5000 {
            let t = i as f32 / 5000.0;
            let v = snap_slider_value(t, 5, 360, 30, 210.0);
            assert!(v >= prev, "slider should be monotonic ({} < {})", v, prev);
            prev = v;
            seen.insert(v);
        }
        // Every single integer (including 36, 5..9, etc.) must be reachable
        for expected in 5..=360 {
            assert!(seen.contains(&expected), "missing value {}", expected);
        }

        // Near 30s should snap cleanly to 30
        let t30 = (30.0 - 5.0) / (360.0 - 5.0);
        assert_eq!(snap_slider_value(t30 - 0.01, 5, 360, 30, 210.0), 30);
        assert_eq!(snap_slider_value(t30 + 0.01, 5, 360, 30, 210.0), 30);

        // Forward length slider: 0..=60 with 10s detents
        let mut seen_fwd = HashSet::new();
        for i in 0..=600 {
            let t = i as f32 / 600.0;
            seen_fwd.insert(snap_slider_value(t, 0, 60, 10, 210.0));
        }
        for expected in 0..=60 {
            assert!(
                seen_fwd.contains(&expected),
                "missing forward value {}",
                expected
            );
        }
    }
}
