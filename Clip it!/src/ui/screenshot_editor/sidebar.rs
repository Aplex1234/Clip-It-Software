//! Editing panel, laid out like the video editor's: tabs, then the open tool's controls.
use super::*;

fn field(ui: &mut egui::Ui, name: &str, value: &str) {
    ui.add_space(14.);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(name).size(12.).color(col_t2()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(egui::RichText::new(value).size(12.).color(col_t2()));
        });
    });
    ui.add_space(4.);
}

fn hint(ui: &mut egui::Ui, text: &str, color: Color32) {
    ui.add_space(14.);
    ui.label(egui::RichText::new(text).size(12.).color(color));
}

/// Folds away settings most edits don't need.
fn more_options(ui: &mut egui::Ui, open: &mut bool) {
    ui.add_space(12.);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 30.), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::CollapsingHeader,
            ui.is_enabled(),
            *open,
            "More options",
        )
    });
    let color = if resp.hovered() || resp.has_focus() {
        col_t1()
    } else {
        col_t2()
    };
    ui.painter().text(
        rect.left_center(),
        egui::Align2::LEFT_CENTER,
        "More options",
        egui::FontId::proportional(13.),
        color,
    );
    let (tip, dir) = (
        rect.right_center() - Vec2::new(9., 0.),
        if *open { -1. } else { 1. },
    );
    ui.painter().add(egui::Shape::line(
        [(-4., -2.), (0., 2.), (4., -2.)]
            .map(|(x, y)| tip + Vec2::new(x, y * dir))
            .to_vec(),
        Stroke::new(1.6_f32, color),
    ));
    if resp
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
    {
        *open = !*open;
    }
}

fn slider(
    ui: &mut egui::Ui,
    value: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    step: u32,
) -> bool {
    ui.spacing_mut().slider_width = ui.available_width();
    snapping_slider_u32(ui, value, range, step).changed()
}

impl Viewer {
    pub(super) fn sidebar(&mut self, ui: &mut egui::Ui) {
        if ui.input(|i| i.pointer.any_pressed()) {
            self.history.grouping = false;
        }
        ui.spacing_mut().item_spacing.y = 0.;
        ui.add_space(look(14., 8.));
        self.tabs(ui);
        ui.add_space(16.);
        if self.crop.is_some() {
            self.crop_panel(ui);
            return;
        }
        match self.tool {
            Tool::Pen => self.pen_panel(ui),
            Tool::Text => self.text_panel(ui),
            Tool::Cover => self.cover_panel(ui),
        }
        let pressed = self.selected.is_some()
            && self.tool != Tool::Pen
            && ui.is_enabled()
            && self.cover_drag.is_none()
            && !self.inline
            && !ui.ctx().wants_keyboard_input()
            && !ui.memory(|m| m.any_popup_open())
            && ui
                .input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace));
        if pressed {
            self.remove_selected();
        }
    }

    /// The add button with a trash button beside it. Returns true when adding.
    fn add_row(&mut self, ui: &mut egui::Ui, kind: &str, can_add: bool) -> bool {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.;
            let add = ui
                .scope(|ui| {
                    ui.set_max_width(ui.available_width() - 42.);
                    ui.add_enabled_ui(can_add, |ui| {
                        wide_button(
                            ui,
                            Some(Icon::Plus),
                            &format!("Add {kind}"),
                            Wide::Secondary,
                        )
                        .clicked()
                    })
                    .inner
                })
                .inner;
            let remove = ui
                .add_enabled_ui(self.selected.is_some(), |ui| {
                    danger_icon_button(ui, Icon::Trash, 34., &format!("Remove {kind}")).clicked()
                })
                .inner;
            if remove {
                self.remove_selected();
            }
            add
        })
        .inner
    }

    fn tabs(&mut self, ui: &mut egui::Ui) {
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), look(58., 50.)),
            Sense::hover(),
        );
        let rect = if fresh() {
            ui.painter().rect_filled(rect, 12, col_bg());
            rect.shrink(4.)
        } else {
            ui.painter().hline(
                rect.x_range(),
                rect.bottom(),
                Stroke::new(1_f32, col_line()),
            );
            rect
        };
        let width = rect.width() / 4.;
        for (i, (tool, name, icon)) in [
            (Some(Tool::Pen), "Pen", Icon::Pen),
            (Some(Tool::Text), "Text", Icon::Text),
            (Some(Tool::Cover), "Cover", Icon::Cover),
            (None, "Crop", Icon::Crop),
        ]
        .into_iter()
        .enumerate()
        {
            let tab = Rect::from_min_size(
                rect.min + Vec2::new(width * i as f32, 0.),
                Vec2::new(width, 50.),
            );
            let active = if self.crop.is_some() {
                tool.is_none()
            } else {
                tool == Some(self.tool)
            };
            let resp = ui
                .interact(tab, ui.id().with(("tab", name)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            resp.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::SelectableLabel,
                    ui.is_enabled(),
                    active,
                    name,
                )
            });
            if active && fresh() {
                ui.painter().rect_filled(tab, 9, col_acc_dim());
            }
            let color = if active {
                col_acc2()
            } else if resp.hovered() || resp.has_focus() {
                col_t1()
            } else {
                col_t2()
            };
            paint_icon(
                ui.painter(),
                Rect::from_center_size(tab.center() - Vec2::new(0., 10.), Vec2::splat(17.)),
                icon,
                color,
            );
            ui.painter().text(
                tab.center() + Vec2::new(0., 11.),
                egui::Align2::CENTER_CENTER,
                name,
                if fresh() {
                    sidebar_font(ui.ctx(), 12.)
                } else {
                    egui::FontId::proportional(12.5)
                },
                color,
            );
            if active && !fresh() {
                ui.painter()
                    .hline(tab.x_range(), tab.bottom(), Stroke::new(2_f32, col_acc()));
            }
            if resp.clicked() {
                if let Some(tool) = tool {
                    self.set_tool(tool, ui.ctx());
                } else if self.crop.is_none() {
                    self.finish_inline(ui.ctx());
                    self.cover_drag = None;
                    self.crop = Some(crop::Crop::new(self.view));
                }
            }
        }
    }

    fn pen_panel(&mut self, ui: &mut egui::Ui) {
        segmented(
            ui,
            &mut self.shape,
            &[
                (Shape::Free, "Draw"),
                (Shape::Arrow, "Arrow"),
                (Shape::Box, "Box"),
            ],
        );
        field(ui, "Color", &colors::hex(self.color));
        colors::row(ui, &mut self.color);
        field(ui, "Thickness", &format!("{} px", self.thickness));
        slider(ui, &mut self.thickness, 1..=64, 8);
        hint(
            ui,
            match self.shape {
                Shape::Free => "Draw on the screenshot. Click once for a dot.",
                Shape::Arrow => "Drag toward the thing you want to point at.",
                Shape::Box => "Drag around the thing you want to highlight.",
            },
            col_t2(),
        );
    }

    fn text_panel(&mut self, ui: &mut egui::Ui) {
        if self.add_row(ui, "text", true) {
            self.finish_inline(ui.ctx());
            self.selected = None;
            self.caption.text.clear();
            self.focus_text = true;
        }
        field(ui, "Caption", "");
        let edit = ui.add(
            egui::TextEdit::singleline(&mut self.caption.text)
                .font(egui::FontId::proportional(14.))
                .margin(egui::Margin::symmetric(10, 8))
                .desired_width(f32::INFINITY)
                .char_limit(100)
                .hint_text(egui::RichText::new("Type a caption").color(col_t3())),
        );
        let mut changed = edit.changed();
        if std::mem::take(&mut self.focus_text) {
            edit.request_focus();
        }
        field(ui, "Color", &colors::hex(self.caption.color));
        changed |= colors::row(ui, &mut self.caption.color);
        let mut size = (self.caption.scale * 100.).round() as u32;
        field(ui, "Size", &format!("{size}%"));
        if slider(ui, &mut size, 40..=250, 50) {
            self.caption.scale = size as f32 / 100.;
            changed = true;
        }
        more_options(ui, &mut self.more);
        if self.more {
            ui.add_space(-8.);
            field(ui, "Style", "");
            changed |= segmented(
                ui,
                &mut self.caption.style,
                &[
                    (Style::Outline, "Outline"),
                    (Style::Box, "Box"),
                    (Style::Plain, "Plain"),
                ],
            );
        }
        if self.selected.is_some() {
            hint(
                ui,
                "Drag to move, pull the corner to resize, or double-click to edit.",
                col_t2(),
            );
        }
        if changed {
            self.refresh_caption(ui.ctx());
        }
    }

    fn cover_panel(&mut self, ui: &mut egui::Ui) {
        let room = self.cover_count() < MAX_COVERS;
        if self.add_row(ui, "cover", room) {
            self.add_default_cover();
        }
        hint(ui, "Hide a name, chat or scoreboard.", col_t2());
        field(ui, "Type", "");
        let mut changed = segmented(
            ui,
            &mut self.cover_blur,
            &[(false, "Solid"), (true, "Blur")],
        );
        if !self.cover_blur {
            field(ui, "Color", &colors::hex(self.cover_color));
            changed |= colors::row(ui, &mut self.cover_color);
        }
        if self.cover_blur {
            hint(
                ui,
                "Use Solid to hide private information completely.",
                col_warn(),
            );
        }
        if let Some(i) = self.selected_cover().filter(|_| changed) {
            self.begin_caption_change();
            if let Some(Mark::Cover { color, blur, .. }) = self.marks.get_mut(i) {
                *color = self.cover_color;
                *blur = self.cover_blur;
            }
        }
    }

    fn crop_panel(&mut self, ui: &mut egui::Ui) {
        let Some(rect) = self.crop.as_ref().map(|c| c.rect) else {
            return;
        };
        ui.add_space(-14.);
        field(
            ui,
            "Crop area",
            &format!("{} × {}", rect.width() as u32, rect.height() as u32),
        );
        ui.add_space(6.);
        let chosen = rect != self.view;
        let apply = ui
            .add_enabled_ui(chosen, |ui| {
                wide_button(ui, None, "Apply crop", Wide::Primary).clicked()
            })
            .inner;
        ui.add_space(8.);
        let cancel = wide_button(ui, None, "Cancel", Wide::Secondary).clicked();
        hint(
            ui,
            "Drag on the screenshot to select an area, then adjust its corners or sides.",
            col_t2(),
        );
        if apply || (chosen && ui.is_enabled() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
            self.checkpoint();
            self.view = rect;
            self.crop = None;
            self.tool = Tool::Pen;
            self.select_last();
        } else if cancel {
            self.crop = None;
        }
    }
}
