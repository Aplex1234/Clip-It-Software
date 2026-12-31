use super::*;

impl ClipItApp {
    // ==================== DETECTION VIEW ====================

    pub(super) fn ui_detection(&mut self, ui: &mut egui::Ui, settings: &Settings) {
        let sound_detection = settings.has_active_triggers();

        let mut names: Vec<_> = settings.games.iter().map(|g| g.name.as_str()).collect();
        names.sort_by_cached_key(|name| (name.to_lowercase(), *name));
        names.dedup();
        if self
            .editing_profile
            .as_deref()
            .is_some_and(|k| !k.is_empty() && !names.contains(&k))
        {
            self.editing_profile = None;
        }
        let active = settings.active_game.as_str();
        let current = profile_label(Some(active));
        let active_label = if !sound_detection {
            format!("Active: {current} (sounds off)")
        } else if settings.detection_profiles.contains_key(active) {
            format!("Active: {current} (Custom)")
        } else {
            format!("Active: {current} (Default)")
        };
        egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().interact_size.y = 29.0;
                ui.add_sized([78.0, 29.0], egui::Label::new(RichText::new("Sound profile").size(13.0).color(col_t1())));
                theme::dropdown("detection_profile").width(CHOICE_WIDTH).height(260.0)
                    .truncate().selected_text(profile_label(self.editing_profile.as_deref()))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.editing_profile, None, "Default");
                        ui.selectable_value(&mut self.editing_profile, Some(String::new()), "Desktop");
                        for name in names {
                            ui.selectable_value(&mut self.editing_profile, Some(name.to_owned()), name);
                        }
                    });
                if secondary_button(ui, Some(Icon::Plus), "Add game", 28.0).clicked() {
                    self.toggle_game_picker(settings);
                }
                let selected = self.editing_profile.as_deref();
                if selected.is_some_and(|key| settings.detection_profiles.contains_key(key))
                    && ghost_button(ui, None, "Use default", 28.0, false)
                        .on_hover_text("Remove this profile's custom sound settings and follow Default again.")
                        .clicked() {
                    self.ctrl.lock().mutate_settings(|s| {
                        Arc::make_mut(&mut s.detection_profiles).remove(selected.unwrap());
                    });
                }
                if let Some(name) = selected.filter(|k| !k.is_empty()) {
                    let mut matches = settings.games.iter().filter(|g| g.name == name);
                    if let Some(game) = matches.next() {
                        if ghost_button(ui, None, "Not a game", 28.0, true)
                            .on_hover_text("Remove from profiles. You can undo this in Games.")
                            .clicked()
                        {
                            if matches.next().is_some() {
                                // Shared display name. Let the user choose the executable.
                                self.navigate(NavPage::Settings(SettingsTab::Games));
                            } else {
                                self.ctrl.lock().mutate_settings(|s| s.ignore_game(&game.exe));
                                self.editing_profile = None;
                            }
                        }
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 14.;
                ui.label(RichText::new(active_label).size(12.0).color(col_acc2()));
                let note = match self.editing_profile.as_deref() {
                    None => "Turn a sound off here to mute it everywhere.",
                    Some("") if settings.game_only => "Capture pauses outside games. Change this in Games.",
                    Some("") => "Applies when no game is open.",
                    Some(_) => "Changes apply only to this game.",
                };
                ui.label(RichText::new(note).size(12.0).color(col_t3()));
            });
        });
        ui.add_space(8.0);
        self.game_picker(ui, true);
        let editing = self.editing_profile.clone();
        let key = editing.as_deref();
        let profile = settings.profile(key);

        ui.spacing_mut().item_spacing.y = 16.0;

        let mut avail_sources: Vec<(String, String)> = Vec::new();
        if settings.listen_mic {
            avail_sources.push(("mic".to_string(), "Your mic".to_string()));
        }
        for out in settings.outputs.as_deref().unwrap_or(&[]) {
            avail_sources.push((
                format!("out:{}", out),
                crate::core::recorder::short_name(out),
            ));
        }

        let default_sounds_on = settings.defaults.sound_detection_enabled;
        let editing_custom = key.is_some();
        let overridden_by_default = editing_custom && !default_sounds_on;
        let effective_sounds_on = if overridden_by_default {
            false
        } else {
            profile.sound_detection_enabled
        };
        let mut sounds_on = effective_sounds_on;
        panel_card(
            ui,
            "Trigger sounds",
            Some(if overridden_by_default {
                "Off in Default. Turn Trigger sounds on in Default first."
            } else if !profile.sound_detection_enabled {
                if editing_custom {
                    "Sound detection is off for this profile."
                } else {
                    "Sound detection is off for all profiles."
                }
            } else {
                "Mic only by default. Use the gear to add PC audio for each sound."
            }),
            |ui| {
                ui.add_enabled_ui(!overridden_by_default, |ui| {
                    if toggle_switch(ui, &mut sounds_on)
                        .on_hover_text(if overridden_by_default {
                            "Turn Trigger sounds on in Default first"
                        } else if editing_custom {
                            "Enable sound detection for this profile"
                        } else {
                            "Enable sound detection across all profiles"
                        })
                        .changed()
                    {
                        self.ctrl
                            .lock()
                            .mutate_profile(key, |s| s.sound_detection_enabled = sounds_on);
                    }
                });
            },
            |ui| {
                if !effective_sounds_on {
                    ui.disable();
                }
                for (idx, def) in SOUNDS.iter().enumerate() {
                    let blocked =
                        editing_custom && !settings.defaults.triggers.iter().any(|t| t == def.key);
                    let mut enabled = settings.triggers_for(key).any(|t| t == def.key);
                    let is_last = idx + 1 == SOUNDS.len();
                    let expanded = enabled && self.sound_tuning == Some(def.key);

                    setting_row(
                        ui,
                        def.name,
                        Some(if blocked { "Off in Default" } else { def.hint }),
                        false,
                        expanded || !is_last,
                        |ui| {
                            if blocked {
                                ui.disable();
                            }
                            if toggle_switch(ui, &mut enabled).changed() {
                                let k = def.key.to_string();
                                self.ctrl.lock().mutate_profile(key, |s| {
                                    if enabled {
                                        if !s.triggers.contains(&k) {
                                            s.triggers.push(k);
                                        }
                                    } else {
                                        s.triggers.retain(|x| x != &k);
                                    }
                                });
                            }
                            if enabled
                                && icon_square_button(ui, Icon::Gear, 26.0, "Tune this sound")
                                    .clicked()
                            {
                                self.sound_tuning = if expanded { None } else { Some(def.key) };
                            }
                        },
                    );

                    if enabled && self.sound_tuning == Some(def.key) {
                        let mut lvl = profile.sound_level(def.key);
                        let has_sources = !avail_sources.is_empty();
                        setting_row(
                            ui,
                            "Sensitivity threshold",
                            None,
                            true,
                            has_sources || !is_last,
                            |ui| {
                                ui.label(
                                    RichText::new(format!("{:.0}%", lvl * 100.0))
                                        .size(12.0)
                                        .color(col_t1()),
                                );
                                if ui
                                    .add(
                                        egui::Slider::new(&mut lvl, 0.05..=0.90)
                                            .step_by(0.01)
                                            .show_value(false),
                                    )
                                    .changed()
                                {
                                    let k = def.key.to_string();
                                    self.ctrl.lock().mutate_profile(key, |s| {
                                        s.sound_levels.insert(k, (lvl * 100.0).round() / 100.0);
                                    });
                                }
                            },
                        );

                        if has_sources {
                            egui::Frame::new()
                                .fill(col_sub_bg())
                                .inner_margin(egui::Margin {
                                    left: 36,
                                    right: 20,
                                    top: 8,
                                    bottom: 8,
                                })
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.scope(|ui| {
                                        ui.spacing_mut().interact_size.y = 28.0;
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(
                                                RichText::new("Sources").size(12.0).color(col_t2()),
                                            );
                                            for (src_id, label) in &avail_sources {
                                                let mut on = profile.listens_to(def.key, src_id);
                                                if check_chip(ui, label, &mut on).changed() {
                                                    self.ctrl.lock().mutate_profile(key, |s| {
                                                        s.set_sound_source(def.key, src_id, on);
                                                    });
                                                }
                                            }
                                        });
                                    });
                                });
                            if !is_last {
                                paint_hairline(ui, col_line());
                            }
                        }
                    }
                }
            },
        );

        ui.add_space(10.0);
        let mut auto = settings.auto_clip;
        let auto_on = settings.auto_clip;
        let auto_sub = if sound_detection {
            "Automatically saves clips after a detected sound stops. Voice commands and hotkeys always save without asking."
        } else {
            "Only applies to automatic sound triggers above (voice commands and hotkeys always save without asking)."
        };
        panel_card(
            ui,
            "Auto-save detected sounds",
            Some(auto_sub),
            |ui| {
                if toggle_switch(ui, &mut auto).changed() {
                    self.ctrl.lock().mutate_settings(|s| s.auto_clip = auto);
                }
            },
            |ui| {
                if auto_on {
                    let mut delay = settings.clip_delay;
                    setting_row(
                        ui,
                        "Extra seconds after sound stops",
                        None,
                        false,
                        true,
                        |ui| {
                            ui.label(
                                RichText::new(format!("{:.1} s", delay))
                                    .size(12.0)
                                    .color(col_t1()),
                            );
                            if ui
                                .add(
                                    egui::Slider::new(&mut delay, 0.0..=30.0)
                                        .step_by(0.5)
                                        .show_value(false),
                                )
                                .changed()
                            {
                                self.ctrl.lock().mutate_settings(|s| s.clip_delay = delay);
                            }
                        },
                    );
                    let mut max_w_s = settings.max_wait;
                    setting_row(
                        ui,
                        "Max wait before saving",
                        Some("0 = wait until the sound stops"),
                        false,
                        false,
                        |ui| {
                            let lbl = if max_w_s <= 0.01 {
                                "None".to_string()
                            } else {
                                format!("{:.0} s", max_w_s)
                            };
                            ui.label(RichText::new(lbl).size(12.0).color(col_t1()));
                            if ui
                                .add(
                                    egui::Slider::new(&mut max_w_s, 0.0..=120.0)
                                        .step_by(1.0)
                                        .show_value(false),
                                )
                                .changed()
                            {
                                self.ctrl.lock().mutate_settings(|s| s.max_wait = max_w_s);
                            }
                        },
                    );
                }
            },
        );
        ui.add_space(6.0);

        egui::Frame::new().show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::CollapsingHeader::new(
                RichText::new("Advanced timing & sensitivity")
                    .strong()
                    .color(col_t1()),
            )
            .show_unindented(ui, |ui| {
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    self.ui_call_calibration(ui, settings, key);
                });
                let mut thr = profile.threshold;
                setting_row(
                    ui,
                    "Default trigger threshold",
                    Some("Applies unless a sound has its own threshold."),
                    false,
                    true,
                    |ui| {
                        ui.label(
                            RichText::new(format!("{:.0}%", thr * 100.0))
                                .size(12.0)
                                .color(col_t1()),
                        );
                        if ui
                            .add(
                                egui::Slider::new(&mut thr, 0.05..=0.90)
                                    .step_by(0.01)
                                    .show_value(false),
                            )
                            .changed()
                        {
                            self.ctrl.lock().mutate_profile(key, |s| {
                                s.threshold = (thr * 100.0).round() / 100.0
                            });
                        }
                    },
                );

                let mut min_l = profile.min_laugh;
                setting_row(ui, "Min laugh duration", None, false, true, |ui| {
                    ui.label(
                        RichText::new(format!("{:.2} s", min_l))
                            .size(12.0)
                            .color(col_t1()),
                    );
                    if ui
                        .add(
                            egui::Slider::new(&mut min_l, 0.25..=5.0)
                                .step_by(0.25)
                                .show_value(false),
                        )
                        .changed()
                    {
                        self.ctrl
                            .lock()
                            .mutate_profile(key, |s| s.min_laugh = min_l);
                    }
                });

                let mut ptol = profile.pause_tolerance;
                setting_row(ui, "Pause tolerance", None, false, true, |ui| {
                    ui.label(
                        RichText::new(format!("{:.2} s", ptol))
                            .size(12.0)
                            .color(col_t1()),
                    );
                    if ui
                        .add(
                            egui::Slider::new(&mut ptol, 0.25..=5.0)
                                .step_by(0.25)
                                .show_value(false),
                        )
                        .changed()
                    {
                        self.ctrl
                            .lock()
                            .mutate_profile(key, |s| s.pause_tolerance = ptol);
                    }
                });

                let mut cd = profile.cooldown;
                setting_row(ui, "Cooldown between popups", None, false, true, |ui| {
                    ui.label(
                        RichText::new(format!("{:.0} s", cd))
                            .size(12.0)
                            .color(col_t1()),
                    );
                    if ui
                        .add(
                            egui::Slider::new(&mut cd, 0.0..=120.0)
                                .step_by(1.0)
                                .show_value(false),
                        )
                        .changed()
                    {
                        self.ctrl.lock().mutate_profile(key, |s| s.cooldown = cd);
                    }
                });

                let mut grp = profile.group_laughs;
                setting_row(
                    ui,
                    "Group laughs",
                    Some("Works when you select your mic and another source for detection."),
                    false,
                    false,
                    |ui| {
                        if toggle_switch(ui, &mut grp).changed() {
                            self.ctrl
                                .lock()
                                .mutate_profile(key, |s| s.group_laughs = grp);
                        }
                    },
                );
            });
        });
    }

    pub(super) fn ui_voice_detection(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        voice_ready: bool,
        voice_loading: bool,
    ) {
        let avail = voice::available();
        panel_card(
            ui,
            "Offline voice commands",
            Some(if voice_needs_mic(settings) {
                "Turn on the microphone in Audio to use voice commands."
            } else if settings.voice_lite_mode {
                "Runs locally on this PC."
            } else {
                "Runs locally on this PC. Powered by VoxNexus."
            }),
            |ui| {
                if !settings.voice_cancel
                    && !settings.hype_phrases
                    && !voice::screenshot_enabled(settings)
                {
                    chip_pill(ui, "Voice off", false, false);
                } else if voice_needs_mic(settings) {
                    chip_pill(ui, "Mic off", false, true);
                } else if !avail {
                    chip_pill(ui, "Model missing", false, true);
                } else if voice_loading {
                    chip_pill(ui, "Loading…", false, false);
                } else if voice_ready {
                    chip_pill(ui, "Speech model: Ready", true, false);
                } else if self.ctrl.lock().voice.load_failed() {
                    chip_pill(ui, "Couldn’t load", false, true);
                }
            },
            |ui| {
                let mut vc = settings.voice_cancel;
                setting_row(
                    ui,
                    "Say \"don't clip\" to cancel",
                    Some("While a popup is up."),
                    false,
                    true,
                    |ui| {
                        if toggle_switch(ui, &mut vc).changed() {
                            self.ctrl.lock().mutate_settings(|s| s.voice_cancel = vc);
                        }
                    },
                );

                for (target, title, mut listen, phrases) in [
                    (
                        PhraseEditor::Clips,
                        "Clip phrases",
                        settings.hype_phrases,
                        voice::wanted_phrases(settings),
                    ),
                    (
                        PhraseEditor::Screenshots,
                        "Screenshot phrases",
                        voice::screenshot_enabled(settings),
                        voice::wanted_screenshot_phrases(settings),
                    ),
                ] {
                    let summary = match phrases.as_slice() {
                        [] => "No phrases selected".to_owned(),
                        [one] => format!("Say \"{one}\""),
                        [first, rest @ ..] => format!("\"{first}\" and {} more", rest.len()),
                    };
                    ui.push_id(title, |ui| {
                        setting_row(
                            ui,
                            title,
                            Some(&summary),
                            false,
                            target == PhraseEditor::Clips,
                            |ui| {
                                if toggle_switch(ui, &mut listen).changed() {
                                    self.ctrl.lock().mutate_settings(|s| match target {
                                        PhraseEditor::Clips => s.hype_phrases = listen,
                                        PhraseEditor::Screenshots => {
                                            s.voice_screenshot = Some(listen)
                                        }
                                    });
                                }
                                if secondary_button(ui, None, "Edit phrases…", 28.).clicked() {
                                    self.phrase_editor = Some(target);
                                    self.new_phrase_input.clear();
                                    self.new_phrase_error = None;
                                }
                            },
                        );
                    });
                }
            },
        );
        ui.add_space(12.);
        text_button_row(ui, 28., |ui| {
            ui.label(
                RichText::new("Find your screenshots in Library under Screenshots.")
                    .color(col_t2()),
            );
            if ghost_button(ui, Some(Icon::Folder), "Open folder", 28., false).clicked() {
                self.open_capture_folder(settings, true);
            }
        });
        if settings.voice_cancel {
            ui.label(RichText::new("Say “don’t clip” to cancel a prompt.").color(col_t2()));
        }
        if !settings.listen_mic && secondary_button(ui, None, "Open Audio", 30.).clicked() {
            self.navigate(NavPage::Audio);
        }
    }
}
