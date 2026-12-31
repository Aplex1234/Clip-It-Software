use super::*;
use egui::ecolor::Hsva;
use std::{f32::consts::TAU, sync::OnceLock};

const WHEEL_STEPS: usize = 96;

// Use display RGB throughout so the wheel and typed channel values agree.
fn rgb(h: f32, s: f32, v: f32) -> Color32 {
    let [r, g, b] = Hsva::new(h, s, v, 1.)
        .to_rgb()
        .map(|c| (255. * c).round() as u8);
    Color32::from_rgb(r, g, b)
}

fn hsv(color: Color32) -> Hsva {
    Hsva::from_rgb([color.r(), color.g(), color.b()].map(|v| v as f32 / 255.))
}

fn wheel_samples() -> &'static [(Vec2, [f32; 3])] {
    static SAMPLES: OnceLock<Vec<(Vec2, [f32; 3])>> = OnceLock::new();
    SAMPLES.get_or_init(|| {
        (0..=WHEEL_STEPS)
            .map(|i| {
                let hue = i as f32 / WHEEL_STEPS as f32;
                (Vec2::angled(hue * TAU), Hsva::new(hue, 1., 1., 1.).to_rgb())
            })
            .collect()
    })
}

fn scaled_rgb(base: [f32; 3], brightness: f32) -> Color32 {
    let [r, g, b] = base.map(|c| (255. * (c * brightness)).round() as u8);
    Color32::from_rgb(r, g, b)
}

fn wheel(ui: &mut egui::Ui, center: Pos2, radius: f32, brightness: f32) {
    let samples = wheel_samples();
    let mut mesh = egui::Mesh::default();
    mesh.reserve_vertices(samples.len() + 1);
    mesh.reserve_triangles(WHEEL_STEPS);
    mesh.colored_vertex(center, rgb(0., 0., brightness));
    for (i, &(dir, base)) in samples.iter().enumerate() {
        mesh.colored_vertex(center + dir * radius, scaled_rgb(base, brightness));
        if i > 0 {
            mesh.add_triangle(0, i as u32, (i + 1) as u32);
        }
    }
    ui.painter().add(mesh);
}

fn marker(ui: &egui::Ui, center: Pos2) {
    ui.painter()
        .circle_stroke(center, 6., Stroke::new(3_f32, Color32::BLACK));
    ui.painter()
        .circle_stroke(center, 6., Stroke::new(1.6_f32, Color32::WHITE));
}

fn swatch(ui: &mut egui::Ui, color: Color32, selected: bool, tip: Option<&str>) -> bool {
    let (r, mut resp) = ui.allocate_exact_size(Vec2::splat(24.), Sense::click());
    ui.painter()
        .circle(r.center(), 8., color, Stroke::new(1_f32, col_line3()));
    if selected || resp.hovered() {
        ui.painter()
            .circle_stroke(r.center(), 11., Stroke::new(1.5_f32, col_t1()));
    }
    if let Some(tip) = tip {
        resp = resp.on_hover_text(tip);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn picker(ui: &mut egui::Ui, color: &mut Color32, state: &mut Hsva) {
    ui.set_width(224.);
    ui.spacing_mut().item_spacing = Vec2::new(6., 8.);
    ui.horizontal(|ui| {
        ui.strong("Custom color");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if secondary_button(ui, None, "Done", 27.).clicked() {
                ui.memory_mut(|m| m.close_popup());
            }
            let (r, _) = ui.allocate_exact_size(Vec2::splat(22.), Sense::hover());
            ui.painter()
                .circle(r.center(), 10., *color, Stroke::new(1_f32, col_line3()));
        });
    });
    let (r, response) = ui.allocate_exact_size(Vec2::new(224., 198.), Sense::click_and_drag());
    let radius = 91.;
    let center = r.center();
    if let Some(p) = response.interact_pointer_pos() {
        let offset = p - center;
        let dist = offset.length();
        if response.dragged() || dist <= radius + 6. {
            state.h = (offset.angle() / TAU).rem_euclid(1.);
            state.s = (dist / radius).min(1.);
            if state.v == 0. {
                state.v = 1.;
            }
        }
    }
    // Keep hues visible even when the current swatch is black.
    wheel(ui, center, radius, state.v.max(0.65));
    marker(ui, center + Vec2::angled(state.h * TAU) * radius * state.s);
    let (r, response) = ui.allocate_exact_size(Vec2::new(224., 20.), Sense::click_and_drag());
    let track = r.shrink2(Vec2::new(7., 4.));
    if let Some(p) = response.interact_pointer_pos() {
        state.v = ((p.x - track.left()) / track.width()).clamp(0., 1.);
    }
    response.on_hover_text("Brightness");
    let mut gradient = egui::Mesh::default();
    gradient.reserve_vertices(4);
    gradient.reserve_triangles(2);
    let bright = rgb(state.h, state.s, 1.);
    gradient.colored_vertex(track.left_top(), Color32::BLACK);
    gradient.colored_vertex(track.right_top(), bright);
    gradient.colored_vertex(track.left_bottom(), Color32::BLACK);
    gradient.colored_vertex(track.right_bottom(), bright);
    gradient.add_triangle(0, 1, 2);
    gradient.add_triangle(2, 1, 3);
    ui.painter().add(gradient);
    marker(
        ui,
        track.left_center() + Vec2::new(track.width() * state.v, 0.),
    );
    *color = rgb(state.h, state.s, state.v);
    let [mut r, mut g, mut b, _] = color.to_array();
    ui.horizontal(|ui| {
        for (name, value) in [("R", &mut r), ("G", &mut g), ("B", &mut b)] {
            ui.strong(name);
            ui.add_sized(
                [49., 28.],
                egui::DragValue::new(value).range(0..=255).speed(1.),
            );
        }
    });
    let typed = Color32::from_rgb(r, g, b);
    if typed != *color {
        *state = hsv(typed);
        *color = typed;
    }
}

const PRESETS: [(&str, Color32); 5] = [
    ("White", Color32::WHITE),
    ("Black", Color32::BLACK),
    ("Red", Color32::from_rgb(255, 85, 81)),
    ("Yellow", Color32::from_rgb(255, 211, 56)),
    ("Blue", Color32::from_rgb(67, 167, 255)),
];

pub(super) fn hex(color: Color32) -> String {
    format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b())
}

/// One row of presets, the last custom color, and the wheel on the right.
pub(super) fn row(ui: &mut egui::Ui, color: &mut Color32) -> bool {
    let before = *color;
    ui.horizontal(|ui| {
        ui.set_height(26.);
        ui.spacing_mut().item_spacing.x = 6.;
        for (name, preset) in PRESETS {
            if swatch(ui, preset, *color == preset, Some(name)) {
                *color = preset;
            }
        }
        let recent = ui.data(|d| d.get_temp::<Color32>(egui::Id::new("last-annotation-color")));
        if let Some(last) = recent.filter(|c| PRESETS.iter().all(|(_, p)| p != c)) {
            if swatch(ui, last, *color == last, Some(&hex(last))) {
                *color = last;
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            custom(ui, color)
        });
    });
    before != *color
}

fn custom(ui: &mut egui::Ui, color: &mut Color32) {
    let recent_id = egui::Id::new("last-annotation-color");
    let before = *color;
    let (r, response) = ui.allocate_exact_size(Vec2::splat(24.), Sense::click());
    wheel(ui, r.center(), 10., 1.);
    let id = response.id.with("picker");
    let state_id = id.with("hsv");
    if response.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
        ui.data_mut(|d| d.insert_temp(state_id, hsv(*color)));
    }
    let response = response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text("Choose a color");
    if response.hovered() || ui.memory(|m| m.is_popup_open(id)) {
        ui.painter()
            .circle_stroke(r.center(), 12., Stroke::new(1.5_f32, col_t1()));
    }
    egui::popup_below_widget(
        ui,
        id,
        &response,
        egui::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            let mut state = ui
                .data(|d| d.get_temp::<Hsva>(state_id))
                .unwrap_or_else(|| hsv(*color));
            picker(ui, color, &mut state);
            ui.data_mut(|d| {
                d.insert_temp(state_id, state);
                if *color != before {
                    d.insert_temp(recent_id, *color);
                }
            });
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_rgb_survives_wheel_conversion() {
        for c in [
            Color32::BLACK,
            Color32::WHITE,
            Color32::from_rgb(47, 224, 184),
            Color32::from_rgb(1, 2, 3),
        ] {
            let value = hsv(c);
            assert_eq!(rgb(value.h, value.s, value.v), c);
        }
    }

    #[test]
    fn cached_wheel_matches_direct_rgb() {
        for brightness in [0.0, 0.13, 0.5, 0.65, 0.73, 1.0] {
            for (i, &(_, base)) in wheel_samples().iter().enumerate() {
                let hue = i as f32 / WHEEL_STEPS as f32;
                assert_eq!(scaled_rgb(base, brightness), rgb(hue, 1., brightness));
            }
        }
    }
}
