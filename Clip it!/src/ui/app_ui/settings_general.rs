use super::*;

impl ClipItApp {
    // ==================== NOTIFICATION VIEW ====================

    pub(super) fn ui_notification(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        devices: &crate::core::wasapi::AudioDeviceList,
        telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
    ) {
        let mut test_notify = false;
        ui.horizontal(|ui| {
            if secondary_button(ui, Some(Icon::Notification), "Show Test Notification", 30.0)
                .clicked()
            {
                test_notify = true;
            }
        });

        if theme::fresh() {
            ui.add_space(8.);
        }
        if test_notify {
            if !self.bridge.try_test_notification() {
                self.flash("Finish the current clip or dismiss its notification before testing.");
            }
        }

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 16.0;

            panel_card(
                ui,
                "Display & position",
                None,
                |_| {},
                |ui| {
                    let mons = winutil::enumerate_monitors();
                    let current_lbl = mons
                        .get(settings.monitor.saturating_sub(1))
                        .map(|m| m.display_label())
                        .unwrap_or_else(|| format!("Monitor {}", settings.monitor));
                    setting_row(ui, "Monitor", None, false, true, |ui| {

                        combo_box(ui, "monitor_combo", CHOICE_WIDTH, &current_lbl, |ui| {
                            for m in &mons {
                                if ui
                                    .selectable_label(
                                        settings.monitor == m.index,
                                        m.display_label(),
                                    )
                                    .clicked()
                                {
                                    let idx = m.index;
                                    self.ctrl.lock().mutate_settings(|s| s.monitor = idx);
                                    self.bridge.sync_toast_now();
                                }
                            }
                        });
                        if secondary_button(ui, None, "Identify Displays", 28.0).clicked() {
                            show_display_badges();
                        }
                    });

                    // Interactive 3x3 dark screen position picker
                    ui.scope(|ui| {
                        ui.spacing_mut().interact_size.y = 112.0;
                        setting_row(
                            ui,
                            "Popup position",
                            Some(&if theme::fresh() { sentence(&settings.position) } else { settings.position.clone() }),
                            false,
                            true,
                            |ui| {
                                let grid = [
                                    ["top-left", "top-center", "top-right"],
                                    ["middle-left", "center", "middle-right"],
                                    ["bottom-left", "bottom-center", "bottom-right"],
                                ];
                                ui.allocate_ui_with_layout(
                                    Vec2::new(176.0, 110.0),
                                    egui::Layout::top_down(egui::Align::LEFT),
                                    |ui| {
                                        egui::Frame::new()
                                            .fill(col_bg())
                                            .stroke(Stroke::new(1.0_f32, col_line2()))
                                            .corner_radius(CornerRadius::same(radius_sm()))
                                            .inner_margin(egui::Margin::same(7))
                                            .show(ui, |ui| {
                                                ui.spacing_mut().item_spacing = Vec2::splat(5.0);
                                                ui.spacing_mut().interact_size.y = 28.0;
                                                for row in grid {
                                                    ui.horizontal(|ui| {
                                                        for pos in row {
                                                            let active = settings.position == pos;
                                                            let (r, resp) = ui.allocate_exact_size(
                                                                Vec2::new(50.0, 28.0),
                                                                Sense::click(),
                                                            );
                                                            if resp.clicked() {
                                                                let p = pos.to_string();
                                                                self.ctrl.lock().mutate_settings(
                                                                    |s| s.position = p,
                                                                );
                                                                self.bridge.sync_toast_now();
                                                            }
                                                            let p = ui.painter();
                                                            let fill = if active {
                                                                col_acc_dim()
                                                            } else if resp.hovered() {
                                                                col_raise()
                                                            } else {
                                                                Color32::TRANSPARENT
                                                            };
                                                            let stroke = if active {
                                                                col_acc_line()
                                                            } else if resp.hovered() {
                                                                col_line3()
                                                            } else {
                                                                col_line2()
                                                            };
                                                            p.rect_filled(
                                                                r,
                                                                CornerRadius::same(5),
                                                                fill,
                                                            );
                                                            p.rect_stroke(
                                                                r,
                                                                CornerRadius::same(5),
                                                                Stroke::new(1.0_f32, stroke),
                                                                StrokeKind::Inside,
                                                            );
                                                            if active {
                                                                p.rect_filled(
                                                                    r.shrink2(Vec2::new(10.0, 7.0)),
                                                                    CornerRadius::same(3),
                                                                    col_acc(),
                                                                );
                                                            }
                                                            let _ = resp
                                                                .on_hover_cursor(
                                                                    egui::CursorIcon::PointingHand,
                                                                )
                                                                .on_hover_text(pos);
                                                        }
                                                    });
                                                }
                                            });
                                    },
                                );
                            },
                        );
                    });

                    let mut size_idx: u8 = match settings.popup_size.as_str() {
                        "small" => 0,
                        "large" => 2,
                        "xlarge" => 3,
                        _ => 1,
                    };
                    setting_row(ui, "Popup size", None, false, true, |ui| {
                        if choice(
                            ui,
                            "popup_size",
                            &mut size_idx,
                            &[("Small", 0), ("Medium", 1), ("Large", 2), ("Extra large", 3)],
                        ) {
                            let val = match size_idx {
                                0 => "small",
                                2 => "large",
                                3 => "xlarge",
                                _ => "medium",
                            }
                            .to_string();
                            self.ctrl.lock().mutate_settings(|s| s.popup_size = val);
                            self.bridge.sync_toast_now();
                        }
                    });

                    let mut secs = settings.popup_seconds;
                    setting_row(ui, "Popup duration", None, false, true, |ui| {
                        ui.label(RichText::new(format!("{} s", secs)).size(12.0).color(col_t1()));
                        if ui
                            .add(egui::Slider::new(&mut secs, 3..=30).show_value(false))
                            .changed()
                        {
                            self.ctrl.lock().mutate_settings(|s| s.popup_seconds = secs);
                        }
                    });

                    let mut quiet = settings.quiet_in_games;
                    let note = if settings.sound_cue {
                        "Clips and screenshots only play the sound while you're in a game. Problems still show."
                    } else {
                        "No popup for clips and screenshots while you're in a game. Turn on Sound cue below to hear them."
                    };
                    setting_row(ui, "Hide popups in games", Some(note), false, true, |ui| {
                        if toggle_switch(ui, &mut quiet).changed() {
                            self.ctrl.lock().mutate_settings(|s| s.quiet_in_games = quiet);
                        }
                    });

                    let mut blocked = settings.block_notice;
                    let note = "Names the app, like Netflix. Repeats at most once every 10 minutes.";
                    setting_row(ui, "Tell me when something blocks recording", Some(note), false, !theme::fresh(), |ui| {
                        if toggle_switch(ui, &mut blocked).changed() {
                            self.ctrl.lock().mutate_settings(|s| s.block_notice = blocked);
                        }
                    });
                },
            );

            let mut cue = settings.sound_cue;
            let cue_on = settings.sound_cue;
            panel_card(
                ui,
                "Sound cue",
                Some("Play a short sound when a popup appears."),
                |ui| {
                    if toggle_switch(ui, &mut cue).changed() {
                        self.ctrl.lock().mutate_settings(|s| s.sound_cue = cue);
                    }
                },
                |ui| {
                    if cue_on {
                        let has_custom = !settings.custom_sound_name.is_empty();
                        let cur_name = if settings.sound_name == "custom" {
                            settings.custom_sound_name.as_str()
                        } else { SOUND_CUES
                            .iter()
                            .find(|(k, _)| *k == settings.sound_name)
                            .map(|(_, l)| *l)
                            .unwrap_or("Soft chime") };
                        setting_row(ui, "Sound", None, false, true, |ui| {
                            combo_box(ui, "cue_sound_combo", CHOICE_WIDTH, cur_name, |ui| {
                                if has_custom {
                                    if ui.selectable_label(settings.sound_name == "custom", "Custom sound")
                                        .on_hover_text(&settings.custom_sound_name).clicked() {
                                        self.ctrl.lock().mutate_settings(|s| s.sound_name = "custom".into());
                                        self.sound_import_error = None;
                                    }
                                    ui.separator();
                                }
                                for &(k, l) in SOUND_CUES {
                                    if ui
                                        .selectable_label(settings.sound_name == k, l)
                                        .clicked()
                                    {
                                        let name = k.to_string();
                                        self.ctrl
                                            .lock()
                                            .mutate_settings(|s| s.sound_name = name);
                                    }
                                }
                            });
                        });

                        let button = if has_custom { "Replace sound\u{2026}" } else { "Choose file\u{2026}" };
                        setting_row(ui, "Custom sound", Some("WAV, MP3 or FLAC. Up to 3 seconds and 5 MB."), false, true, |ui| {
                            if secondary_button(ui, Some(Icon::Folder), button, 28.0)
                                .on_hover_text("Choose a short mono or stereo clip. A copy is saved on this PC.")
                                .clicked() {
                                if let Some(path) = rfd::FileDialog::new()
                                    .set_title("Choose a notification sound")
                                    .add_filter("Short audio", &["wav","mp3","flac"]).pick_file() {
                                    match sounds::import_sound(&path) {
                                        Ok(filename) => {
                                            self.ctrl.lock().mutate_settings(|s| {
                                                s.sound_name = "custom".into();
                                                s.custom_sound_name = filename;
                                            });
                                            self.sound_import_error = None;
                                            self.status_banner = Some(("Custom sound selected. Use Play Test Sound to preview it.".into(), Instant::now() + Duration::from_secs(4)));
                                        }
                                        Err(message) => self.sound_import_error = Some(message.to_owned()),
                                    }
                                }
                            }
                        });
                        if let Some(message) = &self.sound_import_error {
                            egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 8)).show(ui, |ui| {
                                ui.label(RichText::new(message).color(col_warn()).size(12.0));
                            });
                        }
                        let mut vol = settings.sound_volume;
                        setting_row(ui, "Volume", None, false, true, |ui| {
                            ui.label(RichText::new(format!("{}%", vol)).size(12.0).color(col_t1()));
                            if ui
                                .add(egui::Slider::new(&mut vol, 0..=100).show_value(false))
                                .changed()
                            {
                                self.ctrl.lock().mutate_settings(|s| s.sound_volume = vol);
                            }
                        });

                        let dev_lbl = if settings.sound_device.is_empty() {
                            "Windows default".to_string()
                        } else {
                            settings.sound_device.clone()
                        };
                        setting_row(ui, "Output device", None, false, true, |ui| {
                            if secondary_button(ui, Some(Icon::Play), "Play Test Sound", 28.0)
                                .clicked()
                            {
                                sounds::play_chime(
                                    settings.sound_volume,
                                    &settings.sound_device,
                                    &settings.sound_name,
                                );
                            }
                            combo_box(ui, "cue_output_combo", CHOICE_WIDTH, &dev_lbl, |ui| {
                                if ui
                                    .selectable_label(
                                        settings.sound_device.is_empty(),
                                        "Windows default",
                                    )
                                    .clicked()
                                {
                                    self.ctrl
                                        .lock()
                                        .mutate_settings(|s| s.sound_device.clear());
                                }
                                for spk in &devices.speakers {
                                    if ui
                                        .selectable_label(&settings.sound_device == spk, spk)
                                        .clicked()
                                    {
                                        let d = spk.clone();
                                        self.ctrl
                                            .lock()
                                            .mutate_settings(|s| s.sound_device = d);
                                    }
                                }
                            });
                        });

                        let mut excl = settings.exclude_sound_from_clips;
                        setting_row(
                            ui,
                            "Keep out of recorded clips",
                            Some("Hides the sound cue from clips while you still hear it (records all PC audio when on)."),
                            false,
                            false,
                            |ui| {
                                if toggle_switch(ui, &mut excl).changed() {
                                    self.ctrl
                                        .lock()
                                        .mutate_settings(|s| s.exclude_sound_from_clips = excl);
                                }
                            },
                        );
                        if settings.exclude_sound_from_clips {
                            use crate::core::wasapi::LoopbackExclusionState;
                            let outs = settings.outputs.as_deref().unwrap_or(&[]);
                            let warning_msg = if outs.len() > 1 {
                                Some("To use this, keep only 1 PC output turned on in Audio (or pick a different output device above).")
                            } else if outs.len() == 1 {
                                let state = telemetry
                                    .get(&SourceKey::out(outs[0].clone()))
                                    .map(|t| t.exclusion_state)
                                    .unwrap_or(LoopbackExclusionState::Standard);
                                match state {
                                    LoopbackExclusionState::NotDefaultDevice => {
                                        Some("To use this, select your default PC output in Audio (or pick a different output device above).")
                                    }
                                    LoopbackExclusionState::Unavailable => {
                                        Some("Not available on this PC — try picking a different output device above.")
                                    }
                                    LoopbackExclusionState::Active
                                    | LoopbackExclusionState::Standard => None,
                                }
                            } else {
                                None
                            };
                            if let Some(msg) = warning_msg {
                                egui::Frame::new()
                                    .inner_margin(egui::Margin {
                                        left: 20,
                                        right: 20,
                                        top: 0,
                                        bottom: 10,
                                    })
                                    .show(ui, |ui| {
                                        ui.label(RichText::new(msg).size(11.5).color(col_warn()));
                                    });
                            }
                        }
                    } else {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(20, 12))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("Sound cue is disabled.").size(12.0).color(col_t3()),
                                );
                            });
                    }
                },
            );
        });
    }

    // ==================== GENERAL VIEW ====================

    pub(super) fn appearance_picker(&self, ui: &mut egui::Ui, settings: &Settings) {
        let mut light = settings.light_mode;
        setting_row(ui, "Appearance", None, false, theme::fresh(), |ui| {
            if two_way(
                ui,
                "appearance",
                &mut light,
                &[("Dark", false), ("Light", true)],
            ) {
                self.ctrl.lock().mutate_settings(|s| s.light_mode = light);
                #[cfg(debug_assertions)]
                if version::design_preview() {
                    let _ =
                        std::fs::write(version::data_dir().join("light.json"), light.to_string());
                }
                ui.ctx().request_repaint();
            }
        });
    }

    pub(super) fn ui_general(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        update_state: &UpdateState,
    ) {
        let mut confirm = settings.confirm_delete;
        theme::group(ui, |ui| {
            self.appearance_picker(ui, settings);
            let mut colors = settings.tray_status_colors;
            setting_row(
                ui,
                "Color-coded system tray icon",
                Some("Green when ready, red while recording, yellow for warnings. Hover to see recording time."),
                false,
                true,
                |ui| {
                    if toggle_switch(ui, &mut colors).changed() {
                        self.ctrl.lock().mutate_settings(|s| s.tray_status_colors = colors);
                    }
                },
            );
            setting_row(
                ui,
                "Confirm before deleting clips",
                Some("Favorites always ask for confirmation."),
                false,
                false,
                |ui| {
                    if toggle_switch(ui, &mut confirm).changed() {
                        self.set_delete_confirmation(confirm);
                    }
                },
            );
        });
        if theme::fresh() {
            ui.add_space(8.);
        }

        let now = Instant::now();
        let checking = manual_check_visible(update_state, self.manual_update_started_at, now);
        let display_state = if checking {
            UpdateState::Checking { manual: true }
        } else {
            update_state.clone()
        };
        let rotation = self
            .manual_update_started_at
            .map(|start| update_spin_rotation(start, now))
            .unwrap_or(0.0);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 16.0;

            panel_card(
                ui,
                "Startup",
                None,
                |_| {},
                |ui| {
                    let mut start_win = winutil::startup_enabled();
                    setting_row(
                        ui,
                        "Start with Windows",
                        Some("Opens quietly in the system tray when you sign in."),
                        false,
                        true,
                        |ui| {
                            if toggle_switch(ui, &mut start_win).changed() {
                                winutil::set_startup(start_win);
                            }
                        },
                    );
                    let mut min = settings.start_minimized;
                    setting_row(
                        ui,
                        "Start in system tray when opened manually",
                        Some("Hide the main window when you launch Clip it! yourself."),
                        false,
                        true,
                        |ui| {
                            if toggle_switch(ui, &mut min).changed() {
                                self.ctrl
                                    .lock()
                                    .mutate_settings(|s| s.start_minimized = min);
                            }
                        },
                    );
                    let mut lazy = settings.lazy_tray_ui;
                    setting_row(
                        ui,
                        "Light tray startup",
                        Some("Uses less memory when Clip it! starts in the tray. The window takes a moment to open the first time. Applies the next time it starts."),
                        false,
                        false,
                        |ui| {
                            if toggle_switch(ui, &mut lazy).changed() {
                                self.ctrl
                                    .lock()
                                    .mutate_settings(|s| s.lazy_tray_ui = lazy);
                            }
                        },
                    );
                },
            );

            let ver_sub = if version::is_portable() {
                format!("{} v{} · Portable", version::APP_NAME, version::VERSION)
            } else {
                format!("{} v{}", version::APP_NAME, version::VERSION)
            };
            panel_card(
                ui,
                "Updates",
                Some(&ver_sub),
                |_| {},
                |ui| {
                    if Updater::supported() {
                        let mut chk = settings.check_updates;
                        setting_row(
                            ui,
                            "Check for updates automatically",
                            None,
                            false,
                            true,
                            |ui| {
                                if toggle_switch(ui, &mut chk).changed() {
                                    self.ctrl.lock().mutate_settings(|s| s.check_updates = chk);
                                }
                            },
                        );

                        let mut auto = settings.auto_install_updates;
                        if !version::is_portable() {
                            ui.add_enabled_ui(chk, |ui| {
                                setting_row(
                                    ui,
                                    "Automatically install updates on startup",
                                    Some("Install downloaded updates before recording starts."),
                                    false,
                                    true,
                                    |ui| {
                                        if toggle_switch(ui, &mut auto).changed() {
                                            self.ctrl.lock().mutate_settings(|s| s.auto_install_updates = auto);
                                        }
                                    },
                                );
                            });
                        }

                        let status_note = match &display_state {
                            UpdateState::Idle => "Ready to check for updates.".to_string(),
                            UpdateState::Unsupported { .. } => {
                                "Updates only run in packaged releases.".to_string()
                            }
                            UpdateState::Checking { .. } => {
                                format!("Looking for a newer version than v{}.", version::VERSION)
                            }
                            UpdateState::UpToDate { .. } => "You're up to date.".to_string(),
                            UpdateState::Available(info) if version::is_portable() => {
                                format!(
                                    "Version {} is available. Download the new portable ZIP and extract it over this folder.",
                                    info.version
                                )
                            }
                            UpdateState::Available(info) => {
                                format!("Version {} is available.", info.version)
                            }
                            UpdateState::Downloading { version, progress } => {
                                format!("Downloading v{}… {}%", version, progress)
                            }
                            UpdateState::ReadyToInstall { version, startup_ready: true, .. } if chk && auto => {
                                format!("Version {version} will install the next time Clip it! starts.")
                            }
                            UpdateState::ReadyToInstall { version, .. } => {
                                format!(
                                    "Version {} downloaded and ready — restart to apply.",
                                    version
                                )
                            }
                            UpdateState::Installing { version } => {
                                format!("Restarting to apply v{}…", version)
                            }
                            UpdateState::Error { message, .. } => format!("Error: {}", message),
                        };

                        setting_row(
                            ui,
                            "Current status",
                            Some(&status_note),
                            false,
                            true,
                            |ui| {
                                match &display_state {
                                    UpdateState::ReadyToInstall { .. } => {
                                        if primary_button(ui, None, "Restart to Update", 28.0)
                                            .clicked()
                                        {
                                            self.trigger_restart_update();
                                        }
                                    }
                                    UpdateState::Available(info) if version::is_portable() => {
                                        if primary_button(
                                            ui,
                                            Some(Icon::Download),
                                            "Download Page",
                                            28.0,
                                        )
                                        .clicked()
                                        {
                                            let url = Updater::release_page_url(info);
                                            winutil::open_url(&url);
                                        }
                                    }
                                    UpdateState::Available(_) => {
                                        if primary_button(ui, None, "Download Update", 28.0)
                                            .clicked()
                                        {
                                            self.ctrl.lock().updater.download_latest();
                                        }
                                    }
                                    _ => {}
                                }
                                if checking {
                                    update_check_indicator(ui, "Checking…", rotation);
                                } else if !display_state.is_busy()
                                    && !matches!(
                                        &display_state,
                                        UpdateState::Available(_)
                                            | UpdateState::ReadyToInstall { .. }
                                    )
                                    && secondary_button(ui, Some(Icon::Refresh), "Check Now", 28.0)
                                        .clicked()
                                {
                                    self.check_for_updates(&display_state);
                                }
                            },
                        );
                    } else {
                        setting_row(
                            ui,
                            if version::STORE { "Automatic updates" } else { "Update feed" },
                            Some(&Updater::unsupported_reason()),
                            false,
                            true,
                            |_| {},
                        );
                    }
                    setting_row(ui, "What's New", None, false, false, |ui| {
                        if secondary_button(ui, None, "View Changelog", 28.0).clicked() {
                            self.status_banner = None;
                            self.page = NavPage::WhatsNew;
                        }
                    });
                },
            );

            panel_card(
                ui,
                "Privacy",
                None,
                |_| {},
                |ui| {
                    setting_row(
                        ui,
                        "Privacy policy",
                        Some("Your clips and voice stay on this PC."),
                        false,
                        false,
                        |ui| {
                            if secondary_button(ui, None, "View Policy", 28.0).clicked() {
                                self.privacy_open = true;
                            }
                        },
                    );
                },
            );

            panel_card(
                ui,
                "Tools & diagnostics",
                None,
                |_| {},
                |ui| {
                    setting_row(
                        ui,
                        "Setup guide",
                        Some("Walk through clip mode and audio sources again."),
                        false,
                        true,
                        |ui| {
                            if secondary_button(ui, None, "Run Setup Guide", 28.0).clicked() {
                                self.setup_modal = Some(SetupModal::new(false));
                            }
                        },
                    );

                    setting_row(
                        ui, "Detailed logs", Some("Includes folder, device and game names until you quit."),
                        false, true, |ui| {
                            let flag = &crate::core::crashlog::DETAILED;
                            let mut enabled = flag.load(std::sync::atomic::Ordering::Relaxed);
                            if theme::checkbox(ui, &mut enabled, "Enable").changed() {
                                flag.store(enabled, std::sync::atomic::Ordering::Relaxed);
                            }
                            if secondary_button(ui, None, "Clear logs", 28.0).clicked() {
                                self.flash(if crate::core::crashlog::clear_logs().is_ok() {
                                    "Logs cleared."
                                } else { "Could not clear logs." });
                            }
                        },
                    );

                    setting_row(
                        ui,
                        "Diagnostics",
                        Some("Useful when reporting a bug."),
                        false,
                        false,
                        |ui| {
                            if secondary_button(ui, None, "Open Data / Logs Folder", 28.0).clicked()
                            {
                                let dir = version::data_dir();
                                let _ = std::fs::create_dir_all(&dir);
                                let store = version::STORE.then(crate::core::store::private_data_dir).flatten();
                                self.open_folder(&store.unwrap_or(dir));
                            }
                            if secondary_button(ui, None, "Copy Diagnostics", 28.0).clicked() {
                                let diag = self.ctrl.lock().diagnostics();
                                ui.ctx().copy_text(diag);
                                self.flash("Diagnostics copied to clipboard.");
                            }
                        },
                    );
                },
            );
        });
    }

    pub(super) fn ui_whats_new(&mut self, ui: &mut egui::Ui) {
        if version::PREVIEW {
            self.view_header(ui, "What's new", "Changes in this Preview build", |_| {});
            let notes = self
                .whats_new_releases
                .get_or_insert_with(whatsnew::preview_notes);
            show_release_notes(ui, notes);
            return;
        }
        let mut back = false;
        ui.horizontal(|ui| {
            back = secondary_button(ui, None, "Back to General", 30.0).clicked();
        });
        if back {
            self.page = NavPage::Settings(SettingsTab::General);
        }
        // Both the sidebar and General settings can open this page.
        let releases = self
            .whats_new_releases
            .get_or_insert_with(whatsnew::all_releases);
        show_release_notes(ui, releases);
    }
}
