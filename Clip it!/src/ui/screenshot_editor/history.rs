use super::*;
use crate::core::{config::Settings, hotkey};

struct Snapshot {
    marks: Vec<Mark>,
    view: Rect,
}

#[derive(Default)]
pub(super) struct History {
    past: std::collections::VecDeque<Snapshot>,
    future: Vec<Snapshot>,
    pub grouping: bool,
}

impl Viewer {
    pub(super) fn checkpoint(&mut self) {
        if self.history.past.len() >= 32 {
            self.history.past.pop_front();
        }
        self.history.past.push_back(Snapshot {
            marks: self.marks.clone(),
            view: self.view,
        });
        self.history.future.clear();
    }

    fn step(&mut self, redo: bool) {
        let item = if redo {
            self.history.future.pop()
        } else {
            self.history.past.pop_back()
        };
        let Some(item) = item else {
            return;
        };
        let previous = Snapshot {
            marks: std::mem::replace(&mut self.marks, item.marks),
            view: std::mem::replace(&mut self.view, item.view),
        };
        if redo {
            self.history.past.push_back(previous);
        } else {
            self.history.future.push(previous);
        }
        self.history.grouping = false;
        self.selected = None;
        self.caption.text.clear();
        self.drawing = false;
        self.inline = false;
        self.drag_offset = None;
        self.resize = None;
        self.cover_drag = None;
        self.select_last();
        self.notice.clear();
    }

    /// Clear every edit. Undo brings them back.
    pub(super) fn reset(&mut self) {
        self.checkpoint();
        self.marks.clear();
        self.view = Rect::from_min_size(Pos2::ZERO, self.original);
        self.selected = None;
        self.caption.text.clear();
        self.inline = false;
        self.notice.clear();
    }

    /// Undo and redo buttons for a right-to-left header, plus their shortcuts.
    pub(super) fn history_controls(&mut self, ui: &mut egui::Ui, settings: &Settings) {
        let pressed = if ui.is_enabled()
            && !self.drawing
            && self.resize.is_none()
            && self.drag_offset.is_none()
            && self.cover_drag.is_none()
            && !ui.ctx().wants_keyboard_input()
            && !ui.memory(|m| m.any_popup_open())
        {
            ui.input(|i| {
                i.events.iter().find_map(|e| {
                    let egui::Event::Key {
                        key,
                        physical_key,
                        modifiers,
                        pressed: true,
                        repeat: false,
                    } = e
                    else {
                        return None;
                    };
                    let name =
                        super::super::app_ui::egui_key_to_hotkey_name(*key).or_else(|| {
                            physical_key.and_then(super::super::app_ui::egui_key_to_hotkey_name)
                        })?;
                    Some(hotkey::KeyCombo {
                        ctrl: modifiers.ctrl,
                        alt: modifiers.alt,
                        shift: modifiers.shift,
                        win: hotkey::win_modifier_down(),
                        vk: hotkey::name_to_vk(name)?,
                    })
                })
            })
        } else {
            None
        };
        let redo = ui
            .add_enabled_ui(!self.history.future.is_empty(), |ui| {
                ghost_icon_button(ui, Icon::Redo, 32., "Redo")
            })
            .inner;
        let undo = ui
            .add_enabled_ui(!self.history.past.is_empty(), |ui| {
                ghost_icon_button(ui, Icon::Undo, 32., "Undo")
            })
            .inner;
        if undo.clicked()
            || (pressed.is_some() && pressed == hotkey::parse_hotkey(&settings.editor_undo))
        {
            self.step(false);
        } else if redo.clicked()
            || pressed.is_some() && pressed == hotkey::parse_hotkey(&settings.editor_redo)
        {
            self.step(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejected_caption_keeps_redo() {
        let entry = serde_json::from_value(serde_json::json!({"file":"","time":""})).unwrap();
        let mut v = Viewer::new(entry, true);
        v.view = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 400.));
        v.checkpoint();
        v.view = v.view.shrink(10.);
        v.step(false);
        v.caption.text = "\u{10ffff}".into();
        v.refresh_caption(&egui::Context::default());
        assert!(!v.notice.is_empty());
        assert!(v.history.past.is_empty());
        v.step(true);
        assert_eq!(v.view.width(), 780.);
    }

    #[test]
    fn leaving_cleared_inline_caption_commits_one_undoable_removal() {
        let entry = serde_json::from_value(serde_json::json!({"file":"","time":""})).unwrap();
        let mut v = Viewer::new(entry, true);
        let ctx = egui::Context::default();
        v.view = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 400.));
        v.caption.text = "Hello".into();
        v.refresh_caption(&ctx);
        v.history.grouping = false;
        v.inline = true;
        v.caption.text.clear();
        v.finish_inline(&ctx);
        assert!(!v.inline && v.selected.is_none() && v.marks.is_empty());
        v.step(false);
        assert!(matches!(&v.marks[..], [Mark::Text { caption, .. }] if caption.text == "Hello"));
    }

    #[test]
    fn logical_z_undoes_on_qwertz() {
        let entry = serde_json::from_value(serde_json::json!({"file":"","time":""})).unwrap();
        let mut v = Viewer::new(entry, true);
        v.view = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 400.));
        v.checkpoint();
        v.view = v.view.shrink(10.);
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: egui::Key::Z,
            physical_key: Some(egui::Key::Y),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::CTRL,
        });
        let _ = egui::Context::default().run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                v.history_controls(ui, &Settings::default());
            });
        });
        assert_eq!(v.view.width(), 800.);
    }

    #[test]
    fn crop_undo_redo_and_branch() {
        let entry = serde_json::from_value(serde_json::json!({"file":"","time":""})).unwrap();
        let mut v = Viewer::new(entry, true);
        let initial = Rect::from_min_size(Pos2::ZERO, Vec2::new(120., 100.));
        v.view = initial;
        v.checkpoint();
        v.view = initial.shrink(10.);
        v.step(false);
        assert_eq!(v.view, initial);
        v.step(true);
        assert_eq!(v.view, initial.shrink(10.));
        v.step(false);
        v.checkpoint();
        assert!(v.history.future.is_empty());
    }

    #[test]
    fn reset_clears_everything_and_can_be_undone() {
        let entry = serde_json::from_value(serde_json::json!({"file":"","time":""})).unwrap();
        let mut v = Viewer::new(entry, true);
        v.original = Vec2::new(800., 450.);
        v.view = Rect::from_min_size(Pos2::ZERO, v.original).shrink(20.);
        v.add_default_cover();
        v.reset();
        assert!(!v.dirty());
        v.step(false);
        assert!(v.cover_count() == 1 && v.view.width() == 760.);
    }

    #[test]
    fn cover_add_and_remove_undo_redo() {
        let entry = serde_json::from_value(serde_json::json!({"file":"","time":""})).unwrap();
        let mut v = Viewer::new(entry, true);
        v.view = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 450.));
        v.add_default_cover();
        assert_eq!(v.cover_count(), 1);
        assert!(v.selected_cover().is_some());
        v.remove_selected();
        assert_eq!(v.cover_count(), 0);
        v.step(false);
        assert_eq!(v.cover_count(), 1);
        v.step(false);
        assert_eq!(v.cover_count(), 0);
        v.step(true);
        assert_eq!(v.cover_count(), 1);
    }
}
