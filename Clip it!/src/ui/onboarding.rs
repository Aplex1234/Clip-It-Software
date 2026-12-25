//! The look of the setup guide: glowing waves, Scout flying in and big two-tone headlines.
//! `app_ui` owns the settings shown on the card.

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, FontFamily, FontId, Mesh, Painter, Pos2, Rect,
    Response, Sense, Shape, Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, Vec2,
};
use std::f32::consts::{PI, TAU};

use super::theme::{self, col_acc, col_acc_dim, col_line2, col_raise, col_t1, col_t2, col_t3};

const CREAM: Color32 = Color32::from_rgb(0xFF, 0xFA, 0xF3);
const PEACH: Color32 = Color32::from_rgb(0xFB, 0xB5, 0x84);
const NIGHT: Color32 = Color32::from_rgb(0x0E, 0x0C, 0x11);
const EMBER: [f32; 3] = [240., 104., 56.];

/// Seconds into the guide when Scout takes off and lands.
const TAKEOFF: f32 = 0.35;
const LANDING: f32 = 1.3;
/// How long the closing swipe takes. It covers the whole window halfway through.
pub const SWIPE: f64 = 0.8;

const SCOUT: Vec2 = vec2(620., 504.);
const EYES: [f32; 2] = [227.5, 392.5];

/// 0 to 1, fast at first and slow at the end.
fn ease(t: f32, start: f32, length: f32) -> f32 {
    1. - (1. - ((t - start) / length).clamp(0., 1.)).powi(3)
}

/// Settles to 0 with a few bounces after `t` passes 0.
fn bounce(t: f32, speed: f32) -> f32 {
    if t < 0. { 0. } else { (-5.5 * t).exp() * (speed * t).cos() }
}

fn mix(a: Pos2, b: Pos2, t: f32) -> Pos2 {
    a + (b - a) * t
}

/// Light added on top of what is already there.
fn light(rgb: [f32; 3], strength: f32) -> Color32 {
    let c = |v: f32| (v * strength).clamp(0., 255.) as u8;
    Color32::from_rgba_premultiplied(c(rgb[0]), c(rgb[1]), c(rgb[2]), 0)
}

pub fn font(ctx: &egui::Context, size: f32, heavy: bool) -> FontId {
    let family = FontFamily::Name(if heavy { "brand" } else { "brand_semibold" }.into());
    if ctx.fonts(|f| f.families().contains(&family)) {
        FontId::new(size, family)
    } else {
        FontId::proportional(size)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Mood {
    Calm,
    Happy,
    Wide,
}

#[derive(Clone, Copy)]
struct Pose {
    center: Pos2,
    width: f32,
    tilt: f32,
    squash: f32,
}

#[derive(Default)]
struct Line {
    text: String,
    old: String,
    changed: f32,
}

pub struct Scene {
    began: Option<f64>,
    /// When the welcome screen gave way to the settings.
    entered: Option<f32>,
    step_changed: f32,
    forward: bool,
    lines: [Line; 2],
    /// Windows is set to show fewer animations.
    still: bool,
    scout: Option<TextureHandle>,
    grain: Option<TextureHandle>,
    /// Where Scout was last drawn, for clicks.
    body: Rect,
    /// When Scout was last clicked, and how many times so far.
    poked: Option<(f32, usize)>,
}

impl Scene {
    pub fn new() -> Self {
        Self {
            began: None,
            entered: None,
            step_changed: 0.,
            forward: true,
            lines: Default::default(),
            still: !crate::core::winutil::animations_enabled(),
            scout: None,
            grain: None,
            body: Rect::NOTHING,
            poked: None,
        }
    }

    /// Seconds since the guide opened. Without animations it starts after the intro.
    pub fn tick(&mut self, ctx: &egui::Context) -> f32 {
        let now = ctx.input(|i| i.time);
        let began = *self.began.get_or_insert(if self.still { now - 60. } else { now });
        if !self.still {
            // Waves in a window behind something else don't need every frame.
            if ctx.input(|i| i.focused) {
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
        (now - began) as f32
    }

    pub fn still(&self) -> bool {
        self.still
    }

    pub fn welcoming(&self) -> bool {
        self.entered.is_none()
    }

    pub fn enter(&mut self, t: f32) {
        let settled = if self.still { t - 60. } else { t };
        self.entered = Some(settled);
        self.step_changed = settled + 0.25;
    }

    pub fn step_to(&mut self, t: f32, forward: bool) {
        self.step_changed = if self.still { t - 60. } else { t };
        self.forward = forward;
    }

    /// How far the card has arrived, from 0 to 1.
    pub fn card(&self, t: f32) -> f32 {
        self.entered.map_or(0., |at| ease(t, at + 0.12, 0.65))
    }

    /// Sideways offset and opacity of the settings while a step slides in.
    pub fn slide(&self, t: f32) -> (f32, f32) {
        let e = ease(t, self.step_changed, 0.38);
        ((1. - e) * if self.forward { 46. } else { -46. }, e)
    }

    pub fn background(&mut self, painter: &Painter, rect: Rect, t: f32) {
        let ctx = painter.ctx().clone();
        let (w, h) = (rect.width(), rect.height());
        let at = |x: f32, y: f32| rect.min + vec2(x * w, y * h);
        painter.rect_filled(rect, 0, NIGHT);
        let clock = if self.still { 4. } else { t };
        let reveal = ease(t, 0., 1.6);
        // Quieter behind the settings, with a flare on every step.
        let calm = self.entered.map_or(0., |s| ease(t, s, 0.8));
        let flare = 1. - ease(t, self.step_changed, 0.9);
        let power = reveal * (1. - 0.42 * calm + 0.25 * flare * calm);
        let drift = (clock * 0.25).sin() * 0.03;
        glow(painter, at(0.12 + drift, 0.02), vec2(0.55 * w, 0.52 * h), light(EMBER, 0.5 * power));
        glow(painter, at(0.13 + drift, 0.13), vec2(0.3 * w, 0.2 * h), light([255., 132., 62.], 0.34 * power));
        glow(painter, at(0.04, 1.04 - drift), vec2(0.42 * w, 0.42 * h), light(EMBER, 0.36 * power));
        glow(painter, at(0.98, 0.86 + drift), vec2(0.5 * w, 0.5 * h), light([150., 50., 34.], 0.42 * power));
        for (flip_x, flip_y, strength) in [(false, false, 1.), (true, true, 0.6), (false, true, 0.42)] {
            waves(painter, rect, clock, ease(t, 0., 1.5), strength * power, flip_x, flip_y);
        }
        // A little grain hides the steps in the dark gradients.
        let grain = self.grain.get_or_insert_with(|| {
            let mut seed = 0x9E37_79B9_u32;
            let pixels = (0..128 * 128).map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let v = (seed % 7) as u8;
                Color32::from_rgba_premultiplied(v, v, v, 0)
            }).collect();
            ctx.load_texture("setup_grain", egui::ColorImage { size: [128, 128], pixels },
                TextureOptions { wrap_mode: egui::TextureWrapMode::Repeat, ..TextureOptions::NEAREST })
        });
        let tiles = rect.size() * ctx.pixels_per_point() / 128.;
        painter.image(grain.id(), rect, Rect::from_min_size(Pos2::ZERO, tiles), Color32::WHITE);
    }

    /// The opening: Scout flies in and lands on the name. Returns true once the guide should begin.
    pub fn welcome(&mut self, ui: &mut Ui, rect: Rect, t: f32) -> bool {
        let ctx = ui.ctx().clone();
        let k = (rect.height() / 720.).min(rect.width() / 1000.).clamp(0.72, 1.5);
        let painter = ui.painter().clone();
        let home = self.home(rect, None);
        self.wave_and_scout(&painter, rect, t, home, Mood::Calm);

        let center = rect.center().x;
        let top = rect.top() + rect.height() * 0.55;
        let line = |text: &str, y: f32, size: f32, heavy: bool, color: Color32, start: f32| {
            let e = ease(t, start, 0.55);
            let galley = layout(&ctx, text, size * k, heavy);
            let pos = pos2(center - galley.size().x / 2., top + y * k + (1. - e) * 26. * k);
            painter.add(egui::epaint::TextShape::new(pos, galley, color.gamma_multiply(e)));
        };
        line("Welcome to", 0., 25., false, Color32::from_rgb(0xD9, 0xD0, 0xCC), LANDING + 0.1);
        line("Clip it!", 24., 92., true, CREAM, LANDING + 0.2);
        line("Let’s get you started.", 152., 25., true, PEACH, LANDING + 0.38);

        let e = ease(t, LANDING + 0.6, 0.5);
        if e == 0. {
            // The impatient can skip the flight.
            if ui.input(|i| i.pointer.any_click() || i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space)) {
                self.began = self.began.map(|b| b - (LANDING + 1.2 - t) as f64);
            }
            return false;
        }
        let size = vec2(208., 50.);
        let spot = Rect::from_center_size(pos2(center, top + 238. * k + (1. - e) * 24.), size);
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(spot));
        child.set_opacity(e);
        big_button(&mut child, "Get started", size).clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter))
    }

    /// Scout answers a click with a hop, a dance or a flip. Returns the sound to play with it.
    pub fn poke(&mut self, ui: &Ui, t: f32) -> Option<&'static str> {
        if t < LANDING + 0.6 { return None; }
        let response = ui.interact(self.body, ui.id().with("scout"), Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Scout"));
        let count = match self.poked {
            // Let a trick get going before the next click starts another.
            Some((at, _)) if t - at < 0.25 => return None,
            Some((_, count)) => count + 1,
            None => 0,
        };
        if !response.clicked() { return None; }
        self.poked = Some((t, count));
        ui.ctx().request_repaint();
        Some(TRICKS[count % TRICKS.len()].1)
    }

    /// Scout, the headline and a short explanation beside the settings.
    pub fn side(&mut self, ui: &Ui, rect: Rect, column: Rect, t: f32, headline: [&str; 2], note: &str, mood: Mood) {
        let painter = ui.painter();
        let from = self.home(rect, None);
        let to = self.home(rect, Some(column));
        let e = self.entered.map_or(0., |at| t - at);
        // A quick hop over to the side, slightly past it and back.
        let travel = if self.still { 1. } else { ease(e, 0., 0.7) + 0.05 * (PI * (e / 0.7).clamp(0., 1.)).sin() };
        let hop = (PI * (e / 0.7).clamp(0., 1.)).sin();
        let since = t - self.step_changed - 0.05;
        let nudge = if self.still { 0. } else { bounce(since, 13.) };
        let pose = Pose {
            center: mix(from.center, to.center, travel) - vec2(0., hop * 34. + nudge * 9.),
            width: egui::lerp(from.width..=to.width, travel),
            tilt: -0.07 - 0.22 * hop + if self.forward { 0.09 } else { -0.09 } * nudge,
            squash: 0.07 * nudge,
        };
        self.wave_and_scout(painter, rect, t, pose, mood);

        let size = (column.width() / 7.4).clamp(33., 56.);
        let mut y = column.top() + column.height() * 0.5;
        for (i, text) in headline.into_iter().enumerate() {
            let line = &mut self.lines[i];
            if line.text != text {
                line.old = std::mem::replace(&mut line.text, text.to_owned());
                line.changed = (if self.still { t - 60. } else { t }).max(self.entered.unwrap_or(0.) + 0.25) + i as f32 * 0.07;
            }
            let color = if i == 0 { CREAM } else { PEACH };
            let draw = |text: &str, lift: f32, alpha: f32| {
                if alpha <= 0. || text.is_empty() { return; }
                let mut galley = layout(painter.ctx(), text, size, true);
                if galley.size().x > column.width() {
                    galley = layout(painter.ctx(), text, size * column.width() / galley.size().x, true);
                }
                painter.add(egui::epaint::TextShape::new(pos2(column.left(), y + lift), galley, color.gamma_multiply(alpha)));
            };
            let gone = ease(t, line.changed, 0.16);
            draw(&line.old, -20. * gone, 1. - gone);
            let here = ease(t, line.changed + 0.14, 0.42);
            draw(&line.text, 24. * (1. - here), here);
            y += size * 1.16;
        }
        let shown = ease(t, self.step_changed + 0.2, 0.45);
        let note = painter.layout(note.to_owned(), font(painter.ctx(), 15., false), Color32::PLACEHOLDER, column.width().min(330.));
        painter.add(egui::epaint::TextShape::new(pos2(column.left() + 2., y + 14.), note, Color32::from_rgb(0xBD, 0xB4, 0xB4).gamma_multiply(shown)));
    }

    /// Where Scout rests: above the name, or in the corner beside the settings.
    fn home(&self, rect: Rect, column: Option<Rect>) -> Pose {
        let (center, width) = match column {
            None => (pos2(rect.center().x, rect.top() + rect.height() * 0.335), (rect.height() * 0.46).min(rect.width() * 0.34)),
            Some(c) => {
                let width = (c.width() * 0.56).min(c.height() * 0.36).clamp(130., 260.);
                (pos2(c.left() + width * 0.5, c.top() + c.height() * 0.27), width)
            }
        };
        Pose { center, width, tilt: 0., squash: 0. }
    }

    fn wave_and_scout(&mut self, painter: &Painter, rect: Rect, t: f32, home: Pose, mood: Mood) {
        let landed = t - LANDING;
        let clock = if self.still { 1. } else { t };
        let k = home.width / SCOUT.x;
        let (since, trick) = self.poked.map_or((f32::MAX, Trick::Hop), |(at, n)| (t - at, TRICKS[n % TRICKS.len()].0));
        let playing = since < TRICK_LENGTH;
        let mood = if playing { Mood::Happy } else { mood };
        if playing && self.still {
            painter.ctx().request_repaint_after(std::time::Duration::from_secs_f32(TRICK_LENGTH - since));
        }
        let life = if mood == Mood::Calm { 1. } else { 1.45 };
        let heart = home.center + vec2(0., 28. * k);
        glow(painter, heart, Vec2::splat(home.width * 1.15), light([176., 66., 26.], 0.55 * ease(landed, -0.15, 0.4)));
        sound_bars(painter, rect, heart, k, clock, landed, life);

        if !self.still {
            burst(painter, heart, home.width, landed);
            burst(painter, heart, home.width * 0.85, since);
        }

        let ctx = painter.ctx().clone();
        let texture = self.scout.get_or_insert_with(|| {
            let art = image::load_from_memory(include_bytes!("../../assets/onboarding/mascot.png"))
                .expect("bundled picture").into_rgba8();
            let size = [art.width() as usize, art.height() as usize];
            ctx.load_texture("setup_scout", egui::ColorImage::from_rgba_unmultiplied(size, &art),
                TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..TextureOptions::LINEAR })
        }).id();
        if landed < 0. {
            // Fading copies along the path read as speed.
            for i in (0..9).rev() {
                let Some(pose) = flight(rect, home, t - i as f32 * 0.016) else { continue };
                let alpha = if i == 0 { 1. } else { 0.17 * (1. - i as f32 / 9.) };
                scout(painter, texture, pose, alpha, Vec2::ZERO, 1., Mood::Wide);
            }
            return;
        }
        let hit = if self.still { 0. } else { bounce(landed, 17.) };
        let idle = (clock * 1.7).sin();
        let (lift, turn, squash) = if playing && !self.still { trick.pose(since) } else { (0., 0., 0.) };
        let pose = Pose {
            center: home.center + vec2(0., idle * 9. * k + hit * 26. * k - lift * home.width),
            tilt: home.tilt + (clock * 0.9).sin() * 0.018 + turn,
            squash: home.squash + 0.17 * hit + squash,
            ..home
        };
        self.body = Rect::from_center_size(home.center, SCOUT * k);
        let look = painter.ctx().pointer_latest_pos().filter(|_| !self.still).map_or(Vec2::ZERO, |p| {
            let d = (p - pose.center) / 420.;
            vec2(d.x.clamp(-1., 1.), d.y.clamp(-1., 1.))
        });
        // Blink now and then, with a double blink right after landing.
        let shut = |at: f32| (1. - ((clock - at).abs() / 0.085)).max(0.);
        let round = (clock / 3.7).floor() * 3.7 + 2.9;
        let open = 1. - shut(LANDING + 0.42).max(shut(LANDING + 0.68)).max(shut(round)).min(0.93);
        scout(painter, texture, pose, 1., look, open, mood);
    }
}

#[derive(Clone, Copy)]
enum Trick {
    Hop,
    Dance,
    Flip,
}

/// What Scout does on each click, in turn, with the sound that fits it.
const TRICKS: [(Trick, &str); 3] = [(Trick::Hop, "pop"), (Trick::Dance, "marimba"), (Trick::Flip, "sparkle")];
const TRICK_LENGTH: f32 = 1.1;

impl Trick {
    /// Height in Scout widths, turn and squash, `t` seconds into the trick. All end at rest.
    fn pose(self, t: f32) -> (f32, f32, f32) {
        let arc = |length: f32| (PI * (t / length).min(1.)).sin();
        match self {
            Trick::Hop => (0.2 * arc(0.4), 0., 0.16 * bounce(t - 0.4, 17.) - 0.08 * arc(0.4)),
            Trick::Dance => {
                let fade = 1. - ease(t, 0.55, TRICK_LENGTH - 0.55);
                (0.05 * (t * 17.).sin().abs() * fade, 0.24 * (t * 17.).sin() * fade, 0.05 * (t * 34.).sin() * fade)
            }
            Trick::Flip => {
                let p = (t / 0.62).min(1.);
                (0.14 * arc(0.62), TAU * p * p * (3. - 2. * p), 0.16 * bounce(t - 0.62, 17.))
            }
        }
    }
}

/// A ring and sparks flying out, `t` seconds after a landing or a click.
fn burst(painter: &Painter, center: Pos2, width: f32, t: f32) {
    if !(0. ..0.9).contains(&t) { return; }
    let e = ease(t, 0., 0.9);
    painter.circle_stroke(center, width * (0.35 + 0.95 * e), Stroke::new(1. + 7. * (1. - e), light(EMBER, 0.75 * (1. - e))));
    let length = 52. * (width / SCOUT.x).max(0.3) * (1. - e);
    for i in 0..18 {
        let dir = Vec2::angled(i as f32 / 18. * TAU + 0.2);
        let reach = width * (0.45 + (0.5 + 0.35 * (i as f32 * 2.4).sin()) * e);
        painter.line_segment([center + dir * reach, center + dir * (reach + length)],
            Stroke::new(3.5_f32, light([255., 176., 120.], 1. - e)));
    }
}

fn layout(ctx: &egui::Context, text: &str, size: f32, heavy: bool) -> std::sync::Arc<egui::Galley> {
    let format = egui::TextFormat {
        font_id: font(ctx, size, heavy),
        extra_letter_spacing: -0.028 * size,
        color: Color32::PLACEHOLDER,
        ..Default::default()
    };
    ctx.fonts(|f| f.layout_job(egui::text::LayoutJob::single_section(text.to_owned(), format)))
}

/// Scout's way in: from far off, around past the viewer and down onto the spot.
fn flight(rect: Rect, home: Pose, t: f32) -> Option<Pose> {
    let p = (t - TAKEOFF) / (LANDING - TAKEOFF);
    if p <= 0. { return None; }
    let p = p.min(1.);
    let e = p * p * (3. - 2. * p);
    let at = |x: f32, y: f32| rect.min + rect.size() * vec2(x, y);
    let (a, b, c) = (at(0.97, 0.05), at(-0.16, 0.12), at(0.36, 1.02));
    let (ab, bc, cd) = (mix(a, b, e), mix(b, c, e), mix(c, home.center, e));
    let center = mix(mix(ab, bc, e), mix(bc, cd, e), e);
    Some(Pose {
        center,
        width: home.width * (0.06 + 0.94 * e * e + 1.9 * (PI * e).sin().powi(2) * e * e),
        tilt: 0.75 * (PI * 2. * e).sin() * (1. - e * 0.5),
        squash: -0.1 * (PI * e).sin(),
    })
}

fn scout(painter: &Painter, texture: egui::TextureId, pose: Pose, alpha: f32, look: Vec2, open: f32, mood: Mood) {
    let k = pose.width / SCOUT.x;
    let (sin, cos) = pose.tilt.sin_cos();
    let at = |x: f32, y: f32| {
        let (x, y) = ((x - SCOUT.x / 2.) * k * (1. + pose.squash), (y - SCOUT.y / 2.) * k * (1. - pose.squash));
        pose.center + vec2(x * cos - y * sin, x * sin + y * cos)
    };
    let mut mesh = Mesh::with_texture(texture);
    let tint = Color32::WHITE.gamma_multiply(alpha);
    for (x, y) in [(0., 0.), (1., 0.), (1., 1.), (0., 1.)] {
        mesh.vertices.push(egui::epaint::Vertex { pos: at(x * SCOUT.x, y * SCOUT.y), uv: pos2(x, y), color: tint });
    }
    mesh.indices.extend([0, 1, 2, 0, 2, 3]);
    painter.add(mesh);

    let ink = Color32::from_rgb(0x10, 0x0D, 0x10).gamma_multiply(alpha);
    for x in EYES {
        let (x, y) = (x + look.x * 17., 322. + look.y * 13.);
        if mood == Mood::Happy {
            let arc = (0..=14).map(|i| {
                let a = PI * i as f32 / 14.;
                at(x - 36. * a.cos(), y + 20. - 44. * a.sin())
            }).collect::<Vec<_>>();
            for end in [arc[0], arc[14]] { painter.circle_filled(end, 10. * k, ink); }
            painter.add(Shape::line(arc, Stroke::new(20. * k, ink)));
            continue;
        }
        let (rx, ry) = if mood == Mood::Wide { (28., 62.) } else { (24.5, 55.) };
        let straight = (ry * open - rx).max(0.);
        let cap = rx.min(ry * open);
        let eye = (0..32).map(|i| {
            let a = TAU * i as f32 / 32.;
            at(x + rx * a.cos(), y + cap * a.sin() + if a < PI { straight } else { -straight })
        }).collect();
        painter.add(Shape::convex_polygon(eye, ink, Stroke::NONE));
        if open > 0.6 {
            painter.circle_filled(at(x + 1., y - ry + 17.), 6.5 * k, Color32::from_rgb(0x5A, 0x50, 0x52).gamma_multiply(alpha * 0.8));
        }
    }
}

fn sound_bars(painter: &Painter, rect: Rect, center: Pos2, k: f32, t: f32, landed: f32, life: f32) {
    let gap = (20.4 * k).max(8.);
    let reach = (rect.width() / gap) as i32;
    for i in -reach..=reach {
        let x = center.x + i as f32 * gap;
        let far = i.abs() as f32;
        let grown = ease(landed, far * 0.014, 0.45) + 0.35 * bounce(landed - far * 0.014 - 0.1, 14.) * ease(landed, far * 0.014, 0.1);
        let fade = 1. - (far * gap / (rect.width() * 0.46)).clamp(0., 1.);
        if !rect.x_range().contains(x) || grown <= 0. || fade <= 0. { continue; }
        let n = i as f32;
        let wave = (0.55 + 0.45 * (n * 0.43 + t * 2.3 * life).sin()) * (0.62 + 0.38 * (n * 0.19 - t * 1.4 * life).sin());
        let half = (12. + 92. * wave * life.sqrt()) * k * grown;
        let bar = Rect::from_center_size(pos2(x, center.y), vec2(12.4 * k, half * 2.));
        painter.rect_filled(bar, CornerRadius::same((6.2 * k) as u8), Color32::from_rgb(0xD9, 0x7E, 0x58).gamma_multiply(0.42 * fade.sqrt()));
    }
}

fn glow(painter: &Painter, center: Pos2, radius: Vec2, color: Color32) {
    const RINGS: u32 = 12;
    const SIDES: u32 = 40;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, color);
    for ring in 1..=RINGS {
        let r = ring as f32 / RINGS as f32;
        let fade = (1. - r * r).powi(2);
        let c = |v: u8| (v as f32 * fade) as u8;
        let shade = Color32::from_rgba_premultiplied(c(color.r()), c(color.g()), c(color.b()), 0);
        for side in 0..SIDES {
            let dir = Vec2::angled(TAU * side as f32 / SIDES as f32);
            mesh.colored_vertex(center + dir * radius * r, shade);
            let next = (side + 1) % SIDES;
            let here = 1 + (ring - 1) * SIDES;
            if ring == 1 {
                mesh.add_triangle(0, here + side, here + next);
            } else {
                let inner = here - SIDES;
                mesh.add_triangle(inner + side, here + side, here + next);
                mesh.add_triangle(inner + side, here + next, inner + next);
            }
        }
    }
    painter.add(mesh);
}

/// A sheet of fine lines that fan out and pinch together.
fn waves(painter: &Painter, rect: Rect, t: f32, reveal: f32, strength: f32, flip_x: bool, flip_y: bool) {
    const LINES: usize = 26;
    const POINTS: u32 = 84;
    let phase = if flip_x { 1.9 } else if flip_y { 4.1 } else { 0. };
    let mut mesh = Mesh::default();
    for line in 0..LINES {
        let n = line as f32 / LINES as f32;
        let first = mesh.vertices.len() as u32;
        for point in 0..=POINTS {
            let x = point as f32 / POINTS as f32;
            let swell = (x * 4.3 + phase + t * 0.22).sin();
            let spread = 0.10 + 0.17 * (0.5 + 0.5 * (x * 3.1 - 0.6 + phase + t * 0.16).cos());
            let y = -0.02 + 0.15 * (swell * 0.5 + 0.5) + n * spread + 0.02 * (x * 7. + n * 2.4 + t * 0.4).sin();
            let hot = (-(x - 0.14).powi(2) / 0.085).exp() + 0.14;
            // A streak of light runs along the lines.
            let streak = (-((x + n * 0.12 - (t * 0.16 + phase).fract() * 1.7 + 0.25) / 0.07).powi(2)).exp();
            let edge = ((reveal * 1.25 - x) / 0.25).clamp(0., 1.);
            let glow = light([255., 138., 80.], strength * edge * (1. - n * 0.55) * (0.8 * hot + 0.6 * streak));
            let spot = pos2(
                rect.left() + rect.width() * if flip_x { 1. - x } else { x },
                rect.top() + rect.height() * if flip_y { 1. - y } else { y },
            );
            for (offset, color) in [(-1.3, Color32::TRANSPARENT), (0., glow), (1.3, Color32::TRANSPARENT)] {
                mesh.colored_vertex(spot + vec2(0., offset), color);
            }
            if point > 0 {
                let b = first + point * 3;
                let a = b - 3;
                for side in 0..2 {
                    mesh.add_triangle(a + side, a + side + 1, b + side);
                    mesh.add_triangle(b + side, a + side + 1, b + side + 1);
                }
            }
        }
    }
    painter.add(mesh);
}

/// The orange swipe that reveals the app. `p` runs from 0 to 1.
pub fn swipe(ctx: &egui::Context, p: f32) {
    let rect = ctx.screen_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("setup_swipe")));
    let (w, h) = (rect.width(), rect.height());
    let slant = h * 0.36;
    let e = p * p * (3. - 2. * p);
    let front = rect.left() - slant + e * (w * 2.75 + slant * 2.);
    let band = |right: f32, width: f32, top: Color32, bottom: Color32| {
        let mut mesh = Mesh::default();
        for (x, y, color) in [(right - width + slant, 0., top), (right + slant, 0., top), (right, h, bottom), (right - width, h, bottom)] {
            mesh.colored_vertex(pos2(x, rect.top() + y), color);
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        painter.add(mesh);
    };
    band(front, w * 0.22, Color32::from_rgb(0xFA, 0xEB, 0xD9), Color32::from_rgb(0xFA, 0xEB, 0xD9));
    band(front - w * 0.22 + 1., w * 1.3, Color32::from_rgb(0xFF, 0x5A, 0x22), Color32::from_rgb(0xFD, 0xC7, 0x9E));
    band(front - w * 1.52 + 2., w * 0.22, NIGHT, NIGHT);
}

pub fn big_button(ui: &mut Ui, label: &str, size: Vec2) -> Response {
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    let hover = ui.ctx().animate_bool(response.id, response.hovered() || response.has_focus());
    let painter = ui.painter();
    if enabled {
        glow(painter, rect.center() + vec2(0., 6.), size * vec2(0.72, 1.25), light(EMBER, 0.2 + 0.25 * hover));
    }
    let rect = rect.translate(vec2(0., if response.is_pointer_button_down_on() { 1. } else { -1.5 * hover }));
    let radius = CornerRadius::same((size.y / 2.).min(16.) as u8);
    painter.rect_filled(rect, radius, PEACH.lerp_to_gamma(CREAM, 0.35 * hover));
    let galley = layout(ui.ctx(), label, (size.y * 0.35).clamp(13.5, 17.), true);
    let arrow = 20.;
    let left = rect.center().x - (galley.size().x + arrow) / 2.;
    painter.add(egui::epaint::TextShape::new(pos2(left, rect.center().y - galley.size().y / 2.), galley.clone(), NIGHT));
    let tip = pos2(left + galley.size().x + arrow - 3. + 3. * hover, rect.center().y + 0.5);
    painter.add(Shape::line(vec![tip - vec2(5., 5.), tip, tip + vec2(-5., 5.)], Stroke::new(2.2_f32, NIGHT)));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Progress along the top of the card. Returns a finished step the user clicked.
pub fn progress(ui: &mut Ui, labels: &[&str], step: usize, furthest: usize) -> Option<usize> {
    let mut clicked = None;
    let gap = 6.;
    let width = (ui.available_width() - gap * (labels.len() - 1) as f32) / labels.len() as f32;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (i, label) in labels.iter().enumerate() {
            let sense = if i <= furthest { Sense::click() } else { Sense::hover() };
            let (rect, response) = ui.allocate_exact_size(vec2(width, 30.), sense);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, i <= furthest, format!("{}. {label}", i + 1)));
            let fill = ui.ctx().animate_value_with_time(response.id, if i <= step { 1. } else { 0. }, 0.35);
            let bar = Rect::from_min_size(rect.min, vec2(width, 4.));
            ui.painter().rect_filled(bar, 2, col_line2());
            if fill > 0. {
                ui.painter().rect_filled(bar.with_max_x(bar.left() + width * fill), 2, col_acc());
            }
            let color = if i == step { col_t1() } else if response.hovered() && i <= furthest { col_t2() } else { col_t3() };
            ui.painter().text(rect.left_bottom(), Align2::LEFT_BOTTOM, label, font(ui.ctx(), 12., i == step), color);
            if i <= furthest && response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                clicked = Some(i);
            }
        }
    });
    clicked
}

/// The saved clip as sound: what came before the moment, and what comes after.
pub fn clip_preview(ui: &mut Ui, before: u32, after: u32, t: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 84.), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 12, col_raise());
    let track = rect.shrink2(vec2(16., 0.)).with_min_y(rect.top() + 12.).with_max_y(rect.bottom() - 30.);
    // Long clips would squeeze "after" out of sight, so its share has a floor.
    let share = if after == 0 { 0. } else { (after as f32 / (before + after) as f32).clamp(0.12, 0.6) };
    let share = ui.ctx().animate_value_with_time(ui.id().with("clip_share"), share, 0.3);
    let moment = track.right() - track.width() * share;
    let count = (track.width() / 6.) as usize;
    for i in 0..count {
        let x = track.left() + (i as f32 + 0.5) * track.width() / count as f32;
        let near = (-((x - moment) / 46.).powi(2)).exp();
        let n = i as f32;
        let wave = 0.16 + 0.2 * (n * 0.9 + t * 1.6).sin().abs() * (0.5 + 0.5 * (n * 0.21).sin()) + 0.62 * near * (0.7 + 0.3 * (n * 1.7 + t * 5.).sin());
        let color = if x < moment { col_acc() } else { col_acc().gamma_multiply(0.5) };
        painter.rect_filled(Rect::from_center_size(pos2(x, track.center().y), vec2(3., track.height() * wave)), 1, color);
    }
    painter.line_segment([pos2(moment, rect.top() + 8.), pos2(moment, track.bottom() + 4.)], Stroke::new(2_f32, col_t1()));
    let y = rect.bottom() - 15.;
    let small = font(ui.ctx(), 12., false);
    painter.text(pos2(track.left(), y), Align2::LEFT_CENTER, format!("{before} sec before"), small.clone(), col_t2());
    if after > 0 {
        painter.text(pos2(track.right(), y), Align2::RIGHT_CENTER, format!("{after} sec after"), small, col_t2());
    }
}

/// A sound that can trigger a clip, with its own little wave. Returns true when clicked.
pub fn sound_card(ui: &mut Ui, name: &str, hint: &str, on: bool, index: usize, t: f32) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 54.), Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, on, name));
    let lit = ui.ctx().animate_bool(response.id, on);
    let hover = response.hovered() || response.has_focus();
    card_back(ui, rect, lit, hover);
    let painter = ui.painter();
    let shape: [f32; 7] = match index {
        0 => [0.4, 0.9, 0.35, 0.8, 0.3, 0.7, 0.25],
        1 => [0.3, 0.5, 0.7, 0.9, 1.0, 0.9, 0.7],
        2 => [0.2, 1.0, 0.9, 0.7, 0.45, 0.3, 0.2],
        3 => [0.6, 0.8, 1.0, 1.0, 1.0, 0.8, 0.6],
        _ => [0.1, 0.2, 0.4, 0.7, 1.0, 0.2, 0.1],
    };
    for (i, size) in shape.into_iter().enumerate() {
        let move_ = if on { 0.75 + 0.25 * (t * 7. + i as f32 * 1.3 + index as f32).sin() } else { 0.55 };
        let bar = Rect::from_center_size(pos2(rect.left() + 20. + i as f32 * 5.5, rect.center().y), vec2(3.2, (28. * size * move_).max(4.)));
        painter.rect_filled(bar, 1, col_t3().lerp_to_gamma(col_acc(), lit));
    }
    let x = rect.left() + 72.;
    painter.text(pos2(x, rect.center().y - 9.), Align2::LEFT_CENTER, name, font(ui.ctx(), 14., true), col_t1());
    painter.text(pos2(x, rect.center().y + 10.), Align2::LEFT_CENTER, hint, FontId::proportional(12.), col_t2());
    let spot = pos2(rect.right() - 24., rect.center().y);
    painter.circle(spot, 9., Color32::TRANSPARENT.lerp_to_gamma(col_acc(), lit), Stroke::new(1.5_f32, col_t3().lerp_to_gamma(col_acc(), lit)));
    if lit > 0.3 {
        painter.add(Shape::line(vec![spot + vec2(-4., 0.), spot + vec2(-1., 3.2), spot + vec2(4.2, -3.)],
            Stroke::new(2_f32, NIGHT.gamma_multiply(lit))));
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// The fill and outline shared by everything selectable on the card.
pub fn card_back(ui: &Ui, rect: Rect, lit: f32, hover: bool) {
    let idle = if hover { theme::col_hover() } else { col_raise() };
    ui.painter().rect(rect, 11, idle.lerp_to_gamma(col_acc_dim(), lit),
        Stroke::new(1. + 0.5 * lit, col_line2().lerp_to_gamma(col_acc(), lit)), StrokeKind::Inside);
}

/// Phrases to say, lighting up one after another.
pub fn phrases(ui: &mut Ui, phrases: &[&str], t: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 64.), Sense::hover());
    let mut x = rect.left();
    for (i, phrase) in phrases.iter().enumerate() {
        let galley = layout(ui.ctx(), phrase, 18., true);
        let size = galley.size() + vec2(30., 20.);
        let turn = (t * 0.7 - i as f32).rem_euclid(phrases.len() as f32);
        let lit = (1. - (turn - 0.5).abs() / 0.5).clamp(0., 1.).sqrt();
        let bubble = Rect::from_min_size(pos2(x, rect.center().y - size.y / 2. - 3. * lit), size);
        card_back(ui, bubble, lit, false);
        ui.painter().add(egui::epaint::TextShape::new(bubble.min + vec2(15., 10.), galley, col_t2().lerp_to_gamma(theme::col_acc2(), lit)));
        x += size.x + 10.;
    }
}

/// A shortcut drawn as a key.
pub fn keycap(ui: &mut Ui, label: &str) {
    let galley = layout(ui.ctx(), label, 14., true);
    let (rect, _) = ui.allocate_exact_size(vec2(galley.size().x.max(16.) + 20., 32.), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, 7, Color32::from_rgb(0xC9, 0x76, 0x48));
    let face = rect.with_max_y(rect.bottom() - 4.);
    painter.rect_filled(face, 7, PEACH);
    painter.add(egui::epaint::TextShape::new(face.center() - galley.size() / 2., galley, NIGHT));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scout_tricks_end_at_rest_and_have_their_own_sounds() {
        for (trick, cue) in TRICKS {
            let (lift, turn, squash) = trick.pose(TRICK_LENGTH);
            assert!(lift.abs() < 0.01 && squash.abs() < 0.01);
            assert!((turn / TAU - (turn / TAU).round()).abs() < 0.01);
            assert!(crate::core::config::CUE_NAMES.contains(&cue));
        }
    }
}
