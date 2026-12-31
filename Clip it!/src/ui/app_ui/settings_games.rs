use super::*;

impl ClipItApp {
    // ==================== GAMES VIEW ====================

    pub(super) fn toggle_game_picker(&mut self, settings: &Settings) {
        self.show_running_apps = !self.show_running_apps;
        self.game_query.clear();
        if self.show_running_apps {
            self.running_apps_cache = winutil::running_apps()
                .into_iter()
                .filter(|app| !settings.games.iter().any(|g| g.exe == app.game_key()))
                .collect();
        }
    }

    pub(super) fn game_picker(&mut self, ui: &mut egui::Ui, edit_after: bool) {
        if !self.show_running_apps {
            return;
        }
        let mut cancel = false;
        let mut browse = false;
        let mut picked = None;
        panel_card(
            ui,
            "Choose a running game",
            Some("Or browse for a game that is closed."),
            |ui| {
                cancel = ghost_button(ui, None, "Cancel", 28.0, false).clicked();
                browse = secondary_button(ui, Some(Icon::Folder), "Browse", 28.).clicked();
            },
            |ui| {
                ui.add_space(8.);
                ui.add(
                    egui::TextEdit::singleline(&mut self.game_query)
                        .hint_text("Search running apps")
                        .desired_width(f32::INFINITY),
                );
                let query = self.game_query.trim().to_lowercase();
                if self.running_apps_cache.is_empty() {
                    ui.label("No other apps are open.");
                }

                egui::ScrollArea::vertical()
                    .max_height(230.0)
                    .show(ui, |ui| {
                        for (idx, app) in self.running_apps_cache.iter().enumerate() {
                            let name = app.game_name();
                            let path = &app.path;
                            if !query.is_empty()
                                && !name.to_lowercase().contains(&query)
                                && !path.to_lowercase().contains(&query)
                            {
                                continue;
                            }
                            let exe = app.game_key();
                            setting_row(
                                ui,
                                &name,
                                Some(exe),
                                false,
                                idx + 1 < self.running_apps_cache.len(),
                                |ui| {
                                    if ghost_button(ui, Some(Icon::Plus), "Add", 26.0, false)
                                        .on_hover_text(path)
                                        .clicked()
                                    {
                                        picked = Some(GameEntry {
                                            exe: exe.to_owned(),
                                            name: name.clone(),
                                        });
                                    }
                                },
                            );
                        }
                    });
            },
        );
        if browse {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Executables", &["exe"])
                .pick_file()
            {
                if let Some(file) = path.file_name() {
                    picked = Some(GameEntry {
                        exe: file.to_string_lossy().to_lowercase(),
                        name: winutil::game_display_name(&path.to_string_lossy()),
                    });
                }
            }
        }
        if let Some(game) = picked {
            if winutil::SYSTEM_EXES.contains(&game.exe.as_str())
                || std::env::current_exe()
                    .ok()
                    .and_then(|p| p.file_name().map(|f| f.to_string_lossy().to_lowercase()))
                    .is_some_and(|exe| exe == game.exe)
            {
                self.flash("Choose a game instead of a system app or Clip it!");
                return;
            }
            let mut ctrl = self.ctrl.lock();
            ctrl.mutate_settings(|s| s.track_game(game.clone()));
            if edit_after {
                self.editing_profile = ctrl
                    .snapshot_settings()
                    .games
                    .iter()
                    .find(|g| g.exe == game.exe)
                    .map(|g| g.name.clone());
            }
            self.show_running_apps = false;
        } else if cancel {
            self.show_running_apps = false;
        }
        ui.add_space(8.0);
    }

    pub(super) fn ui_games(&mut self, ui: &mut egui::Ui, settings: &Settings, game: Option<&str>) {
        let mut add = false;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if settings.game_only {
                    "Only the game in front can start capture."
                } else {
                    "Open games switch sound profiles."
                })
                .color(col_t2()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                add = secondary_button(ui, Some(Icon::Plus), "Add game", 32.).clicked();
            });
        });
        if add {
            self.toggle_game_picker(settings);
        }

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 16.0;
            self.game_picker(ui, false);
            panel_card(
                ui,
                "Game detection",
                None,
                |ui| {
                    if let Some(g) = game {
                        chip_pill(ui, &format!("Playing: {}", g), true, false);
                    } else {
                        chip_pill(ui, "No game detected", false, false);
                    }
                },
                |ui| {
                    let mut game_only = settings.game_only;
                    setting_row(
                        ui,
                        "Only listen while a game is in front",
                        Some("Pause capture when you switch away."),
                        false,
                        true,
                        |ui| {
                            if toggle_switch(ui, &mut game_only).changed() {
                                self.ctrl
                                    .lock()
                                    .mutate_settings(|s| s.game_only = game_only);
                            }
                        },
                    );

                    let mut auto_add = settings.auto_add_games;
                    setting_row(
                        ui,
                        "Automatically add games",
                        Some("Steam, Epic, Xbox, Riot, GOG, Roblox and other PC games."),
                        false,
                        false,
                        |ui| {
                            if toggle_switch(ui, &mut auto_add).changed() {
                                self.ctrl
                                    .lock()
                                    .mutate_settings(|s| s.auto_add_games = auto_add);
                            }
                        },
                    );
                },
            );

            let count_txt = format!("{} tracked", settings.games.len());
            panel_card(
                ui,
                "Tracked games",
                Some(&count_txt),
                |_| {},
                |ui| {
                    if settings.games.is_empty() {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(20, 16))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("No games added yet.")
                                        .size(12.5)
                                        .color(col_t3()),
                                );
                            });
                    } else {
                        let mut remove_exe: Option<String> = None;
                        let n = settings.games.len();
                        for (i, g) in settings.games.iter().enumerate() {
                            setting_row(ui, &g.name, Some(&g.exe), false, i + 1 < n, |ui| {
                                if ghost_button(ui, None, "Not a game", 26.0, true).clicked() {
                                    remove_exe = Some(g.exe.clone());
                                }
                            });
                        }
                        if let Some(exe) = remove_exe {
                            self.ctrl.lock().mutate_settings(|s| s.ignore_game(&exe));
                        }
                    }
                },
            );
            if !settings.ignored_games.is_empty() {
                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::CollapsingHeader::new(format!(
                        "Ignored apps ({})",
                        settings.ignored_games.len()
                    ))
                    .id_salt("ignored_apps")
                    .show(ui, |ui| {
                        for game in &settings.ignored_games {
                            setting_row(ui, &game.name, Some(&game.exe), false, false, |ui| {
                                if ghost_button(ui, None, "Restore as game", 26.0, false).clicked()
                                {
                                    self.ctrl
                                        .lock()
                                        .mutate_settings(|s| s.track_game(game.clone()));
                                }
                            });
                        }
                    });
                });
            }
        });
    }

    // ==================== SHORTCUTS VIEW ====================

    pub(super) fn cancel_shortcut_capture(&self) {
        let mut c = self.ctrl.lock();
        if c.recording_hotkey().is_some() {
            c.cancel_record_hotkey();
        }
        if c.is_pad_capturing() {
            c.stop_pad_capture();
        }
    }

    pub(super) fn ui_shortcuts(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        rec_hk: &Option<String>,
        pad_capturing: bool,
    ) {
        if pad_capturing && ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
            self.ctrl.lock().stop_pad_capture();
        }

        // Direct in-window key capture backs up the global WH_KEYBOARD_LL hook so recording
        // works reliably even if Windows drops the low-level hook or focus flickers on Alt/Win.
        if let Some(setting) = rec_hk.as_deref() {
            let captured = ui.ctx().input(|i| {
                let mut cancel = false;
                let mut combo: Option<String> = None;
                for ev in &i.events {
                    if let egui::Event::Key {
                        key,
                        physical_key,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    } = ev
                    {
                        let win = hotkey::win_modifier_down();
                        if *key == egui::Key::Escape
                            && !modifiers.ctrl
                            && !modifiers.alt
                            && !modifiers.shift
                            && !win
                        {
                            cancel = true;
                            break;
                        }
                        if let Some(name) = egui_key_to_hotkey_name(physical_key.unwrap_or(*key)) {
                            combo = Some(hotkey::format_combo(
                                modifiers.ctrl,
                                modifiers.alt,
                                modifiers.shift,
                                win,
                                name,
                            ));
                            break;
                        }
                    }
                }
                (cancel, combo)
            });
            if captured.0 {
                self.ctrl.lock().cancel_record_hotkey();
            } else if let Some(combo) = captured.1 {
                self.ctrl.lock().finish_record_hotkey(setting, &combo);
            }
        }

        let live_prompt = if rec_hk.is_some() {
            recording_prompt_label(ui.ctx())
        } else {
            String::new()
        };

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = theme::look(16., 5.);

            panel_card(
                ui,
                "Keyboard hotkeys",
                Some(theme::look("Click a key, then press the new one. Esc cancels.", "Click a key, then press the new combination (Esc to cancel).")),
                |_| {},
                |ui| {
                    for (key, title, value, hint) in [
                        ("hotkey", "Clip hotkey", &settings.hotkey, Some("Saves the current buffer while listening.")),
                        ("recording_hotkey", "Start / stop recording", &settings.recording_hotkey,
                            Some("Press twice to confirm when starting desktop recording outside normal video capture.")),
                        ("screenshot_hotkey", "Screenshot hotkey", &settings.screenshot_hotkey,
                            Some("Capture your selected display, even with your mic off.")),
                        ("pause_hotkey", "Pause / resume hotkey", &settings.pause_hotkey, None),
                        ("editor_undo", "Undo edit", &settings.editor_undo, Some("While editing videos and screenshots.")),
                        ("editor_redo", "Redo edit", &settings.editor_redo, Some("Restore the last edit you undid.")),
                    ] {
                        let recording = rec_hk.as_deref() == Some(key);
                        let label = if recording {
                            live_prompt.clone()
                        } else {
                            hotkey_label(value)
                        };
                        ui.push_id(key, |ui| {
                            setting_row(ui, title, hint, false, key != "editor_redo", |ui| {
                                if !value.is_empty() && ghost_button(ui, None, "Clear", 28., false).clicked() {
                                    self.cancel_shortcut_capture();
                                    self.ctrl.lock().mutate_settings(|s| {
                                        match key {
                                            "hotkey" => s.hotkey.clear(),
                                            "recording_hotkey" => s.recording_hotkey.clear(),
                                            "screenshot_hotkey" => s.screenshot_hotkey.clear(),
                                            "editor_undo" => s.editor_undo.clear(),
                                            "editor_redo" => s.editor_redo.clear(),
                                            _ => s.pause_hotkey.clear(),
                                        }
                                    });
                                }
                                let resp = hotkey_button(ui, &label, recording);
                                if resp.clicked() {
                                    resp.surrender_focus();
                                    self.cancel_shortcut_capture();
                                    if !recording {
                                        self.ctrl.lock().start_record_hotkey(key);
                                    }
                                }
                            });
                        });
                    }
                },
            );

            panel_card(
                ui,
                "Controller / racing wheel button",
                None,
                |_| {},
                |ui| {
                    let lbl = if pad_capturing {
                        "Press a button…".to_string()
                    } else if let Some(b) = &settings.pad_button {
                        gamepad::label(b)
                    } else {
                        "Not set".to_string()
                    };
                    setting_row(
                        ui,
                        "Button",
                        Some("Gamepad or racing wheel input."),
                        false,
                        true,
                        |ui| {
                            if settings.pad_button.is_some()
                                && ghost_button(ui, None, "Clear", 28.0, false).clicked()
                            {
                                self.cancel_shortcut_capture();
                                self.ctrl.lock().mutate_settings(|s| s.pad_button = None);
                            }
                            if hotkey_button(ui, &lbl, pad_capturing).clicked() {
                                if pad_capturing {
                                    self.ctrl.lock().stop_pad_capture();
                                } else {
                                    self.cancel_shortcut_capture();
                                    self.ctrl.lock().start_pad_capture();
                                }
                            }
                        },
                    );

                    let mut pad_mode: u8 = if settings.pad_mode == "always" { 1 } else { 0 };
                    setting_row(ui, "Works", None, false, false, |ui| {
                        if choice(
                            ui,
                            "pad_mode",
                            &mut pad_mode,
                            &[("While a popup shows", 0), ("Any time", 1)],
                        ) {
                            let val = if pad_mode == 1 { "always" } else { "popup" }.to_string();
                            self.ctrl.lock().mutate_settings(|s| s.pad_mode = val);
                        }
                    });
                },
            );
        });
    }
}
