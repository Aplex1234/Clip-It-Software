use super::*;

#[derive(Clone, Copy)]
enum Drag {
    Resize(Pos2),
    /// One side of the starting rectangle, numbered like `sides`.
    Side(Rect, usize),
    Move(Rect, Pos2),
}

#[derive(Clone, Copy)]
enum Handle {
    Corner(usize),
    Side(usize),
}

/// Midpoints of the left, top, right and bottom sides.
fn sides(r: Rect) -> [Pos2; 4] {
    [
        r.left_center(),
        r.center_top(),
        r.right_center(),
        r.center_bottom(),
    ]
}

pub(super) struct Crop {
    pub rect: Rect,
    drag: Option<Drag>,
}

impl Crop {
    pub fn new(bounds: Rect) -> Self {
        Self {
            rect: bounds,
            drag: None,
        }
    }

    pub fn interact(&mut self, ui: &egui::Ui, response: &egui::Response, bounds: Rect) {
        let screen = response.rect;
        let scale = screen.width() / bounds.width();
        let map = |p: Pos2| (bounds.min + (screen.clamp(p) - screen.min) / scale).round();
        let display = |p: Pos2| screen.min + (p - bounds.min) * scale;
        let corners = |r: Rect| {
            [
                r.left_top(),
                r.right_top(),
                r.right_bottom(),
                r.left_bottom(),
            ]
        };
        let hit = |pos: Pos2| {
            if let Some(i) = corners(self.rect)
                .iter()
                .position(|&p| display(p).distance(pos) <= 13.)
            {
                return Some(Handle::Corner(i));
            }
            // The whole side can be grabbed. Small crops keep room in the middle for moving.
            let r = Rect::from_min_max(display(self.rect.min), display(self.rect.max));
            let reach = (r.size() * 0.25).min(Vec2::splat(10.));
            let near = [
                (pos.x - r.left()).abs() <= reach.x && r.y_range().contains(pos.y),
                (pos.y - r.top()).abs() <= reach.y && r.x_range().contains(pos.x),
                (pos.x - r.right()).abs() <= reach.x && r.y_range().contains(pos.y),
                (pos.y - r.bottom()).abs() <= reach.y && r.x_range().contains(pos.x),
            ];
            near.iter().position(|&n| n).map(Handle::Side)
        };
        if let Some(p) = response.hover_pos() {
            // Keep the resize cursor when the pointer strays off the side mid-drag.
            let handle = match self.drag {
                Some(Drag::Side(_, i)) => Some(Handle::Side(i)),
                _ => hit(p),
            };
            let cursor = match handle {
                Some(Handle::Corner(0 | 2)) => egui::CursorIcon::ResizeNwSe,
                Some(Handle::Corner(_)) => egui::CursorIcon::ResizeNeSw,
                Some(Handle::Side(0 | 2)) => egui::CursorIcon::ResizeHorizontal,
                Some(Handle::Side(_)) => egui::CursorIcon::ResizeVertical,
                None if self.rect != bounds && self.rect.contains(map(p)) => egui::CursorIcon::Grab,
                _ => egui::CursorIcon::Crosshair,
            };
            ui.ctx().set_cursor_icon(cursor);
        }
        if response.drag_started() {
            if let Some(p) = ui.input(|i| i.pointer.press_origin()) {
                self.drag = Some(match hit(p) {
                    Some(Handle::Corner(i)) => Drag::Resize(corners(self.rect)[(i + 2) % 4]),
                    Some(Handle::Side(i)) => Drag::Side(self.rect, i),
                    None if self.rect != bounds && self.rect.contains(map(p)) => {
                        Drag::Move(self.rect, map(p))
                    }
                    _ => Drag::Resize(map(p)),
                });
            }
        }
        if let (Some(drag), Some(pos)) = (self.drag, response.interact_pointer_pos()) {
            let p = map(pos);
            match drag {
                Drag::Resize(anchor) => {
                    let next = Rect::from_two_pos(anchor, p).intersect(bounds);
                    if next.width() >= 1. && next.height() >= 1. {
                        self.rect = next;
                    }
                }
                Drag::Side(rect, side) => {
                    let (fixed, moved) = match side {
                        0 => (rect.right_top(), Pos2::new(p.x, rect.bottom())),
                        1 => (rect.left_bottom(), Pos2::new(rect.right(), p.y)),
                        2 => (rect.left_top(), Pos2::new(p.x, rect.bottom())),
                        _ => (rect.left_top(), Pos2::new(rect.right(), p.y)),
                    };
                    let next = Rect::from_two_pos(fixed, moved).intersect(bounds);
                    if next.width() >= 1. && next.height() >= 1. {
                        self.rect = next;
                    }
                }
                Drag::Move(rect, start) => {
                    let delta = (p - start)
                        .max(bounds.min - rect.min)
                        .min(bounds.max - rect.max);
                    self.rect = rect.translate(delta);
                }
            }
        }
        if !response.dragged() {
            self.drag = None;
        }
        let r = Rect::from_min_max(display(self.rect.min), display(self.rect.max));
        let painter = ui.painter();
        for area in [
            Rect::from_min_max(screen.min, Pos2::new(screen.right(), r.top())),
            Rect::from_min_max(Pos2::new(screen.left(), r.bottom()), screen.max),
            Rect::from_min_max(Pos2::new(screen.left(), r.top()), r.left_bottom()),
            Rect::from_min_max(r.right_top(), Pos2::new(screen.right(), r.bottom())),
        ] {
            painter.rect_filled(area, 0., Color32::from_black_alpha(155));
        }
        painter.rect_stroke(
            r,
            0.,
            Stroke::new(1.5_f32, Color32::WHITE),
            egui::StrokeKind::Inside,
        );
        for fraction in [1. / 3., 2. / 3.] {
            let stroke = Stroke::new(1_f32, Color32::from_white_alpha(96));
            painter.vline(r.left() + r.width() * fraction, r.y_range(), stroke);
            painter.hline(r.x_range(), r.top() + r.height() * fraction, stroke);
        }
        for (i, mid) in sides(r).into_iter().enumerate() {
            let (length, size) = if i % 2 == 0 {
                (r.height(), Vec2::new(8., 28.))
            } else {
                (r.width(), Vec2::new(28., 8.))
            };
            // Leave the grip off sides too short to fit it between the corners.
            if length >= 56. {
                painter.rect(
                    Rect::from_center_size(mid, size),
                    egui::CornerRadius::same(4),
                    Color32::WHITE,
                    Stroke::new(1_f32, Color32::BLACK),
                    egui::StrokeKind::Inside,
                );
            }
        }
        for corner in corners(r) {
            painter.circle(
                corner,
                5.,
                Color32::WHITE,
                Stroke::new(1_f32, Color32::BLACK),
            );
        }
    }
}

pub(super) fn finish(mut image: RgbaImage, bounds: Rect) -> RgbaImage {
    if bounds
        == Rect::from_min_size(
            Pos2::ZERO,
            Vec2::new(image.width() as f32, image.height() as f32),
        )
    {
        return image;
    }
    imageops::crop(
        &mut image,
        bounds.min.x as u32,
        bounds.min.y as u32,
        bounds.width() as u32,
        bounds.height() as u32,
    )
    .to_image()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Drag across an 800 x 400 image shown at half size.
    fn drag(crop: &mut Crop, from: Pos2, to: Pos2) {
        let ctx = egui::Context::default();
        let bounds = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 400.));
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        for events in [
            vec![egui::Event::PointerMoved(from)],
            vec![button(from, true)],
            vec![egui::Event::PointerMoved(to)],
            vec![button(to, false)],
        ] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(500., 300.))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let shown = Rect::from_min_size(Pos2::ZERO, bounds.size() * 0.5);
                    let response = ui.interact(shown, ui.id().with("crop"), egui::Sense::drag());
                    crop.interact(ui, &response, bounds);
                });
            });
        }
    }

    #[test]
    fn each_side_resizes_alone() {
        let start = Rect::from_min_max(Pos2::new(200., 100.), Pos2::new(600., 300.));
        // Screen positions are half the image positions. The last case is away from the grip.
        for (from, to, min, max) in [
            ((100., 100.), (50., 120.), (100., 100.), (600., 300.)),
            ((200., 50.), (220., 20.), (200., 40.), (600., 300.)),
            ((300., 100.), (350., 90.), (200., 100.), (700., 300.)),
            ((200., 150.), (190., 180.), (200., 100.), (600., 360.)),
            ((300., 75.), (250., 75.), (200., 100.), (500., 300.)),
        ] {
            let mut crop = Crop {
                rect: start,
                drag: None,
            };
            drag(&mut crop, from.into(), to.into());
            assert_eq!(
                crop.rect,
                Rect::from_min_max(min.into(), max.into()),
                "from {from:?}"
            );
        }
    }

    #[test]
    fn corners_and_moving_still_work() {
        let start = Rect::from_min_max(Pos2::new(200., 100.), Pos2::new(600., 300.));
        let mut crop = Crop {
            rect: start,
            drag: None,
        };
        drag(&mut crop, Pos2::new(100., 50.), Pos2::new(50., 25.));
        assert_eq!(
            crop.rect,
            Rect::from_min_max(Pos2::new(100., 50.), start.max)
        );
        let mut crop = Crop {
            rect: start,
            drag: None,
        };
        drag(&mut crop, Pos2::new(200., 100.), Pos2::new(220., 110.));
        assert_eq!(crop.rect, start.translate(Vec2::new(40., 20.)));
    }
}
