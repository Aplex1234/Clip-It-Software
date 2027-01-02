use super::*;

impl ClipItApp {
    // ==================== CAPTURE VIEW ====================

    pub(super) fn ui_capture(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        video_status: &VideoStatus,

        storage_cache: &clips::StorageCache,
    ) {
        ui.spacing_mut().item_spacing.y = 6.;
        if self.page == NavPage::Storage {
            let folder = audio_clips_folder(settings);
            let folder_str = folder.to_string_lossy().into_owned();
            let summary = storage_cache
                .get_or_refresh(&folder)
                .map(format_storage_summary);
            panel_card(
                ui,
                "Clips",
                summary.as_deref(),
                |_| {},
                |ui| {
                    setting_row(
                        ui,
                        "Clips folder",
                        Some(folder_str.as_str()),
                        false,
                        true,
                        |ui| {
                            if !settings.audio_clips_folder.is_empty()
                                && ghost_button(ui, None, "Reset", 28.0, false).clicked()
                            {
                                self.ctrl
                                    .lock()
                                    .mutate_settings(|cfg| cfg.audio_clips_folder.clear());
                            }
                            if secondary_button(ui, None, "Open folder", 28.0).clicked() {
                                self.open_folder(&folder);
                            }
                            if secondary_button(ui, None, "Choose folder…", 28.0).clicked() {
                                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                    let s = p.to_string_lossy().into_owned();
                                    self.ctrl
                                        .lock()
                                        .mutate_settings(|cfg| cfg.audio_clips_folder = s);
                                }
                            }
                        },
                    );
                    self.cleanup_setting(ui, settings);
                },
            );
            ui.add_space(8.);
            panel_card(
                ui,
                "Clipboard",
                Some("Paste new clips and screenshots right after you take them. Each one replaces what you copied before."),
                |_| {},
                |ui| {
                    toggle_setting(&self.ctrl,ui, "Copy clips to clipboard", None, true, settings.clip_clipboard, |s, v| s.clip_clipboard = v);
                    toggle_setting(&self.ctrl,ui, "Copy screenshots to clipboard", None, false, settings.screenshot_clipboard, |s, v| s.screenshot_clipboard = v);
                },
            );
            return;
        }
        if self.page == NavPage::Video {
            let mons = winutil::enumerate_monitors();
            quality_section(ui, "Videos and screenshots", |ui| {
                let current_lbl = mons
                    .iter()
                    .find(|m| m.matches_capture(settings.video_monitor, &settings.video_display_id))
                    .map(|m| m.display_label())
                    .unwrap_or_else(|| {
                        format!("Monitor {} (disconnected)", settings.video_monitor)
                    });
                setting_row(
                    ui,
                    "Capture display",
                    Some("Main follows the main display set in Windows."),
                    false,
                    true,
                    |ui| {
                        combo_box(
                            ui,
                            "video_monitor_combo",
                            CHOICE_WIDTH,
                            &current_lbl,
                            |ui| {
                                for m in &mons {
                                    if ui
                                        .selectable_label(
                                            m.matches_capture(
                                                settings.video_monitor,
                                                &settings.video_display_id,
                                            ),
                                            m.display_label(),
                                        )
                                        .clicked()
                                    {
                                        let idx = m.index;
                                        self.ctrl.lock().mutate_settings(|s| {
                                            s.video_monitor = idx;
                                            s.video_display_id = if m.primary {
                                                String::new()
                                            } else {
                                                m.display_id()
                                            };
                                        });
                                    }
                                }
                            },
                        );
                        if secondary_button(ui, None, "Identify", 28.0).clicked() {
                            show_display_badges();
                        }
                    },
                );

                let display = mons.iter().find(|m| {
                    m.matches_capture(settings.video_monitor, &settings.video_display_id)
                });
                let options = resolution_options(display.map_or(0, |m| (m.bottom - m.top) as u32));
                // An existing higher cap already records at native size on a smaller display.
                let mut resolution = options
                    .iter()
                    .find(|(_, value)| *value == settings.video_resolution)
                    .map_or("native", |(_, value)| *value);
                let resolution_note = display
                    .map(|m| {
                        let (width, height) = crate::core::video_recorder::compute_output_size(
                            (m.right - m.left) as u32,
                            (m.bottom - m.top) as u32,
                            resolution,
                        );
                        format!("{width} × {height} on this display.")
                    })
                    .unwrap_or_else(|| "Native keeps your screen's full resolution.".to_owned());
                setting_row(
                    ui,
                    "Resolution",
                    Some(&resolution_note),
                    false,
                    true,
                    |ui| {
                        if choice(ui, "resolution", &mut resolution, &options) {
                            self.ctrl.lock().mutate_settings(|s| {
                                s.video_resolution = resolution.to_owned();
                            });
                        }
                    },
                );

                let mut quality = settings.screenshot_quality;
                if recording_choices(
                    ui,
                    "Screenshot quality",
                    version::DEV_BUILD,
                    &mut quality,
                    &[
                        (2, "Low", "Smaller JPEGs to save space."),
                        (8, "Medium", "Balances detail and file size."),
                        (15, "High", "More detail in larger JPEGs."),
                        (25, "Max", "Lossless PNG at the selected resolution."),
                    ],
                    screenshot_quality_weight,
                    Some("Estimates only. Sizes vary by image, especially for PNG."),
                ) {
                    self.ctrl
                        .lock()
                        .mutate_settings(|s| s.screenshot_quality = quality);
                }

                if version::DEV_BUILD {
                    let stats = screenshot::capture_stats();
                    let note = if stats.total() == 0 {
                        "No screenshots yet. GPU HDR-safe capture is active; any old GDI fallback is tracked here."
                            .to_string()
                    } else if stats.gdi_fallback == 0 {
                        let mut detail = format!("{} HDR, {} SDR", stats.gpu_hdr, stats.gpu_sdr);
                        if stats.gpu_hdr_windows > 0 {
                            detail.push_str(&format!(", {} HDR-Win", stats.gpu_hdr_windows));
                        }
                        format!(
                            "{} GPU ({detail}) - 0 old GDI fallbacks.",
                            stats.gpu_total()
                        )
                    } else {
                        let last = stats
                            .recent_fallbacks
                            .last()
                            .map(|f| format!(" Last: {} ({})", f.reason, f.time))
                            .unwrap_or_default();
                        format!(
                            "{} GPU, {} old GDI fallback{}.{last}",
                            stats.gpu_total(),
                            stats.gdi_fallback,
                            if stats.gdi_fallback == 1 { "" } else { "s" }
                        )
                    };
                    setting_row(
                        ui,
                        "Screenshot capture tracker (Dev)",
                        Some(&note),
                        false,
                        false,
                        |ui| {
                            if stats.total() > 0
                                && ghost_button(ui, None, "Reset", 28.0, false).clicked()
                            {
                                screenshot::reset_capture_stats();
                            }
                        },
                    );
                }
            });
            ui.add_space(8.);
            quality_section(ui, "Video only", |ui| {
                if !settings.use_video_mode() {
                    text_button_row(ui, 28., |ui| {
                        ui.label(RichText::new("Audio-only mode is on.").color(col_t2()));
                        if secondary_button(ui, None, "Enable video", 28.).clicked() {
                            self.ctrl
                                .lock()
                                .mutate_settings(|s| s.clip_mode = "video".into());
                        }
                    });
                    return;
                }
                const BITRATE_PRESETS: &[(u32, &str, &str)] = &[
                    (2, "Low (2 Mbps)", "Smaller files with less detail."),
                    (8, "Medium (8 Mbps)", "Balances detail and file size."),
                    (15, "High (15 Mbps)", "More detail and larger files."),
                    (25, "Max (25 Mbps)", "Most detail and largest video files."),
                ];
                let saved_mbps = settings.video_bitrate_mbps.clamp(2, 30);
                let is_preset = BITRATE_PRESETS.iter().any(|&(v, _, _)| v == saved_mbps);
                let show_custom = self.custom_bitrate_open || !is_preset;
                let display_mbps = self.custom_bitrate_draft.unwrap_or(saved_mbps).clamp(2, 30);
                let quality_desc = if show_custom {
                    "Custom bitrate (2 to 30 Mbps). Higher is sharper.".to_string()
                } else {
                    BITRATE_PRESETS
                        .iter()
                        .find(|&&(v, _, _)| v == saved_mbps)
                        .map_or("Balances detail and file size.", |&(_, _, d)| d)
                        .to_string()
                };
                let combo_label = if show_custom {
                    format!("Custom ({display_mbps} Mbps)")
                } else {
                    BITRATE_PRESETS
                        .iter()
                        .find(|&&(v, _, _)| v == saved_mbps)
                        .map_or("Medium (8 Mbps)", |&(_, n, _)| n)
                        .to_string()
                };
                setting_row(ui, "Bitrate", Some(&quality_desc), false, true, |ui| {
                    // `setting_row` lays out right-to-left: add dropdown first (rightmost), then custom slider.
                    combo_box(ui, "Bitrate", CHOICE_WIDTH, &combo_label, |ui| {
                        for &(value, name, description) in BITRATE_PRESETS {
                            let note = relative_size_badge(
                                video_quality_weight(value),
                                video_quality_weight(saved_mbps),
                            );
                            let selected = !show_custom && saved_mbps == value;
                            let hit = ui.selectable_label(selected, name);
                            if !note.is_empty() {
                                ui.painter().text(
                                    hit.rect.right_center() - Vec2::new(9., 0.),
                                    Align2::RIGHT_CENTER,
                                    note,
                                    FontId::proportional(12.),
                                    col_t3(),
                                );
                            }
                            if hit.clicked() {
                                self.custom_bitrate_open = false;
                                self.custom_bitrate_draft = None;
                                self.ctrl
                                    .lock()
                                    .mutate_settings(|s| s.video_bitrate_mbps = value);
                            }
                            hit.on_hover_text(description);
                        }
                        let custom_hit = ui.selectable_label(show_custom, "Custom…");
                        if custom_hit.clicked() {
                            self.custom_bitrate_open = true;
                        }
                        custom_hit.on_hover_text("Pick an exact bitrate from 2 to 30 Mbps.");
                    });
                    if show_custom {
                        ui.add_space(8.0);
                        let mut draft = display_mbps;
                        ui.spacing_mut().slider_width = 118.0;
                        let resp = theme::snapping_slider_u32(ui, &mut draft, 2..=30, 5);
                        if resp.dragged() {
                            self.custom_bitrate_draft = Some(draft);
                        } else if resp.drag_stopped() || resp.changed() {
                            self.custom_bitrate_draft = None;
                            if draft != saved_mbps {
                                self.ctrl
                                    .lock()
                                    .mutate_settings(|s| s.video_bitrate_mbps = draft);
                            }
                        }
                    }
                });

                let refresh_hz = mons
                    .iter()
                    .find(|m| m.matches_capture(settings.video_monitor, &settings.video_display_id))
                    .or_else(|| mons.first())
                    .map_or(60, |m| m.refresh_hz);
                let (mut fps_val, fps_options, fps_hint) =
                    frame_rate_choices(settings.video_fps, refresh_hz);
                setting_row(ui, "Frame rate", Some(&fps_hint), false, true, |ui| {
                    if choice(ui, "fps", &mut fps_val, &fps_options) {
                        self.ctrl.lock().mutate_settings(|s| s.video_fps = fps_val);
                    }
                });

                let supported = supported_video_formats();
                let saved_codec = VideoCodec::from_setting(&settings.video_format);
                let mut active_codec = match saved_codec {
                    VideoCodec::Av1 if supported.av1 => VideoCodec::Av1,
                    VideoCodec::Hevc if supported.hevc => VideoCodec::Hevc,
                    _ => VideoCodec::H264,
                };
                let mut formats = vec![(
                    VideoCodec::H264,
                    "Standard (H.264)",
                    "MP4 with broad compatibility.",
                )];
                if supported.av1 {
                    formats.push((VideoCodec::Av1, "AV1", "Smaller MP4s at similar quality."));
                }
                if supported.hevc {
                    formats.push((VideoCodec::Hevc, "HEVC", "Limited playback in older apps."));
                }
                if recording_choices(
                    ui,
                    "Video format",
                    true,
                    &mut active_codec,
                    &formats,
                    video_format_weight,
                    None,
                ) {
                    let next = active_codec.as_str().to_string();
                    self.ctrl.lock().mutate_settings(|s| {
                        s.video_format = next;
                    });
                }

                toggle_setting(
                    &self.ctrl,
                    ui,
                    "Show mouse cursor",
                    Some("Include your cursor in recorded video clips."),
                    false,
                    settings.video_capture_cursor,
                    |s, v| s.video_capture_cursor = v,
                );
            });
            return;
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 3.;
            ui.add_space(10.);
            onboarding::clip_preview(
                ui,
                settings.audio_clip_length,
                settings.audio_clip_forward,
                0.,
            );
            ui.add_space(6.);
            let mut record_video = settings.use_video_mode();
            let blocked_app = self.ctrl.lock().protected_app_name().map(str::to_string);
            let is_blocked = self.ctrl.lock().status() == AppStatus::Blocked;
            let video_sub = if record_video {
                if is_blocked {
                    match blocked_app {
                        Some(app) => format!("Paused: {app} prevents screen recording."),
                        None => "Paused: an open app prevents screen recording.".to_string(),
                    }
                } else if let Some(err) = &video_status.error {
                    format!("Screen capture error: {err}")
                } else if video_status.active && !video_status.encoder_name.is_empty() {
                    format!(
                        "{}×{} · {} fps · {}",
                        video_status.width,
                        video_status.height,
                        video_status.fps,
                        video_status.encoder_name,
                    )
                } else {
                    "Saves screen and audio as MP4.".to_string()
                }
            } else {
                match AudioFormat::from_setting(&settings.audio_format) {
                    AudioFormat::M4a => "Saves audio-only M4A clips.".to_string(),
                    AudioFormat::Flac => "Saves audio-only FLAC clips.".to_string(),
                    AudioFormat::Wav => "Saves audio-only WAV clips.".to_string(),
                }
            };
            setting_row(ui, "Recording mode", Some(&video_sub), false, true, |ui| {
                if two_way(
                    ui,
                    "recording_mode",
                    &mut record_video,
                    &[("Screen + audio", true), ("Audio only", false)],
                ) {
                    let next = if record_video { "video" } else { "audio" }.to_string();
                    self.ctrl.lock().mutate_settings(|s| s.clip_mode = next);
                }
            });

            let mut back_len = settings.audio_clip_length;
            setting_row(
                ui,
                "Before the moment",
                Some("How much to keep from the past."),
                false,
                true,
                |ui| {
                    if clip_length_control(ui, &mut back_len, 5..=MAX_LOOKBACK_SECS, 30) {
                        self.ctrl
                            .lock()
                            .mutate_settings(|s| s.audio_clip_length = back_len);
                    }
                },
            );

            let mut fwd_len = settings.audio_clip_forward;
            let fwd_sub = if fwd_len == 0 {
                format!(
                    "Stop at the trigger. Total length is {}.",
                    clip_length_label(back_len)
                )
            } else {
                format!(
                    "Recorded after it starts. Total length is {}.",
                    clip_length_label(back_len + fwd_len)
                )
            };
            setting_row(ui, "After the moment", Some(&fwd_sub), false, true, |ui| {
                if clip_length_control(ui, &mut fwd_len, 0..=60, 10) {
                    self.ctrl
                        .lock()
                        .mutate_settings(|s| s.audio_clip_forward = fwd_len);
                }
            });

            if settings.use_video_mode() {
                toggle_setting(&self.ctrl,
                    ui,
                    "Keep long buffers on your drive",
                    Some(&long_buffer_note(settings)),
                    true,
                    settings.long_buffer_on_drive,
                    |s, v| s.long_buffer_on_drive = v,
                );
                toggle_setting(&self.ctrl,
                    ui,
                    "Skip unchanged frames",
                    Some("Uses less GPU when the screen is still. Audio keeps recording and motion is captured at your usual frame rate."),
                    true,
                    settings.skip_unchanged_frames,
                    |s, v| s.skip_unchanged_frames = v,
                );
                let ignorable = self.ctrl.lock().ignorable_blocked_app();
                let count = settings.ignored_block_apps.len();
                let exc_sub = match (&ignorable, count) {
                    (Some((_, name)), 0) => format!(
                        "{name} is currently pausing recording. Ignore it if clips still look fine."
                    ),
                    (_, 0) => "No apps ignored. Let specific apps keep recording if they falsely pause Clip it!.".to_string(),
                    (_, 1) => "1 ignored app.".to_string(),
                    (_, n) => format!("{n} ignored apps."),
                };
                setting_row(
                    ui,
                    "Capture-block exceptions",
                    Some(&exc_sub),
                    false,
                    false,
                    |ui| {
                        if let Some((exe, name)) = &ignorable {
                            if ghost_button(ui, None, "Ignore app", 28.0, false)
                                .on_hover_text(format!("Ignore {name} for capture blocks"))
                                .clicked()
                            {
                                self.ctrl.lock().ignore_blocked_app(exe, name);
                                self.flash(format!("Ignoring {name} for capture blocks."));
                            }
                        }
                        if secondary_button(ui, None, "Manage", 28.0).clicked() {
                            self.block_exceptions_open = true;
                            self.block_exceptions_tab = BlockExceptionsTab::Ignored;
                        }
                    },
                );
            }

            if !settings.use_video_mode() {
                let mut audio_fmt = AudioFormat::from_setting(&settings.audio_format);
                if recording_choices(
                    ui,
                    "Audio format",
                    false,
                    &mut audio_fmt,
                    &[
                        (AudioFormat::M4a, "M4A", "Smallest files for sharing."),
                        (
                            AudioFormat::Flac,
                            "FLAC",
                            "Smaller files with no quality loss.",
                        ),
                        (
                            AudioFormat::Wav,
                            "WAV",
                            "Uncompressed audio. Largest files.",
                        ),
                    ],
                    audio_format_weight,
                    None,
                ) {
                    let next = match audio_fmt {
                        AudioFormat::M4a => "m4a",
                        AudioFormat::Flac => "flac",
                        AudioFormat::Wav => "wav",
                    }
                    .to_string();
                    self.ctrl.lock().mutate_settings(|s| {
                        s.audio_format = next;
                    });
                }
            }
        });
    }

    pub(super) fn capture_audio(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        devices: &crate::core::wasapi::AudioDeviceList,
        telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
    ) {
        let format_vol_badge = |pct: u32| -> String {
            if pct == 0 {
                "Muted".to_string()
            } else if pct == 100 {
                "100%".to_string()
            } else {
                let db_i = (20.0 * (pct as f64 / 100.0).log10()).round() as i32;
                if db_i > 0 {
                    format!("{pct}% (+{db_i} dB)")
                } else if db_i < 0 {
                    format!("{pct}% ({db_i} dB)")
                } else {
                    format!("{pct}%")
                }
            }
        };

        let hint = meter_hint(self.ctrl.lock().status());
        let mut listen_mic = settings.listen_mic;
        let mic_on = settings.listen_mic;
        panel_card(
            ui,
            "Microphone",
            None,
            |ui| {
                if toggle_switch(ui, &mut listen_mic).changed() {
                    self.ctrl
                        .lock()
                        .mutate_settings(|s| s.listen_mic = listen_mic);
                }
            },
            |ui| {
                if mic_on {
                    let selected_label = if settings.mic_device.is_empty() {
                        "Windows default".to_string()
                    } else {
                        settings.mic_device.clone()
                    };
                    setting_row(ui, "Microphone device", None, false, true, |ui| {
                        combo_box(
                            ui,
                            "mic_device_combo",
                            CHOICE_WIDTH,
                            &selected_label,
                            |ui| {
                                if ui
                                    .selectable_label(
                                        settings.mic_device.is_empty(),
                                        "Windows default",
                                    )
                                    .clicked()
                                {
                                    self.ctrl.lock().mutate_settings(|s| s.mic_device.clear());
                                }
                                for mic in &devices.mics {
                                    if ui
                                        .selectable_label(&settings.mic_device == mic, mic)
                                        .clicked()
                                    {
                                        let m = mic.clone();
                                        self.ctrl.lock().mutate_settings(|s| s.mic_device = m);
                                    }
                                }
                            },
                        );
                    });

                    let mut mic_vol = settings.mic_clip_volume;
                    let mic_vol_desc = if settings.exclude_mic_from_clips {
                        "Mic is excluded from clips in Labs."
                    } else {
                        "Loudness in saved clips. Doesn't affect voice commands."
                    };
                    setting_row(
                        ui,
                        "Mic volume",
                        Some(mic_vol_desc),
                        false,
                        true,
                        |ui| {
                            ui.add_enabled_ui(!settings.exclude_mic_from_clips, |ui| {
                                let label = if mic_vol == 0 {
                                    "Muted".to_string()
                                } else {
                                    format!("{mic_vol}%")
                                };
                                let tooltip = format_vol_badge(mic_vol);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(CHOICE_WIDTH, 24.0),
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_width(CHOICE_WIDTH);
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(48.0, 20.0),
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.set_min_width(48.0);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&label).size(12.0).color(
                                                            if mic_vol == 0 {
                                                                col_t3()
                                                            } else {
                                                                col_t1()
                                                            },
                                                        ),
                                                    )
                                                    .wrap_mode(egui::TextWrapMode::Extend),
                                                )
                                                .on_hover_text(&tooltip);
                                            },
                                        );
                                        ui.add_space(10.0);
                                        ui.spacing_mut().slider_width = CHOICE_WIDTH - 58.0;
                                        if theme::snapping_slider_u32(
                                            ui,
                                            &mut mic_vol,
                                            0..=300,
                                            25,
                                        )
                                        .on_hover_text(&tooltip)
                                        .changed()
                                        {
                                            self.ctrl
                                                .lock()
                                                .mutate_settings(|s| s.mic_clip_volume = mic_vol);
                                        }
                                    },
                                );
                            });
                        },
                    );

                    let mic_key = SourceKey::mic(settings.mic_device.clone());
                    let lvl = telemetry
                        .get(&mic_key)
                        .map(|t| loudness_meter(t.volume))
                        .unwrap_or(0.0);
                    setting_row(
                        ui,
                        "Mic level",
                        hint.or(Some("Speak to check your microphone.")),
                        false,
                        false,
                        |ui| {
                            mini_level_meter(ui, lvl, CHOICE_WIDTH);
                        },
                    );
                } else {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(20, 12))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("Microphone listening is turned off.")
                                    .size(12.0)
                                    .color(col_t3()),
                            );
                        });
                }
            },
        );
        ui.add_space(8.);

        let is_app_mode = settings.uses_app_audio_capture();
        let mut app_mode = is_app_mode;
        let pc_card_sub = if is_app_mode {
            "Record only specific apps (leaves music or browsers out of clips)."
        } else {
            "Choose which PC outputs to record. Set sound triggers in Detection."
        };
        panel_card(
            ui,
            "PC & game audio",
            Some(pc_card_sub),
            |ui| {
                if two_way(
                    ui,
                    "audio_capture_mode",
                    &mut app_mode,
                    &[("All PC audio", false), ("Selected apps", true)],
                ) {
                    let next = if app_mode { "apps" } else { "all" }.to_string();
                    self.ctrl
                        .lock()
                        .mutate_settings(|s| s.audio_capture_mode = next);
                }
            },
            |ui| {
                let mut pc_vol = settings.pc_clip_volume;
                setting_row(
                    ui,
                    "PC & game volume",
                    Some("Loudness of game and PC audio in saved clips."),
                    false,
                    true,
                    |ui| {
                        let label = if pc_vol == 0 {
                            "Muted".to_string()
                        } else {
                            format!("{pc_vol}%")
                        };
                        let tooltip = format_vol_badge(pc_vol);
                        ui.allocate_ui_with_layout(
                            Vec2::new(CHOICE_WIDTH, 24.0),
                            egui::Layout::right_to_left(egui::Align::Center),
                            |ui| {
                                ui.set_min_width(CHOICE_WIDTH);
                                ui.spacing_mut().item_spacing.x = 0.0;
                                ui.allocate_ui_with_layout(
                                    Vec2::new(48.0, 20.0),
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_width(48.0);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&label).size(12.0).color(
                                                    if pc_vol == 0 {
                                                        col_t3()
                                                    } else {
                                                        col_t1()
                                                    },
                                                ),
                                            )
                                            .wrap_mode(egui::TextWrapMode::Extend),
                                        )
                                        .on_hover_text(&tooltip);
                                    },
                                );
                                ui.add_space(10.0);
                                ui.spacing_mut().slider_width = CHOICE_WIDTH - 58.0;
                                if theme::snapping_slider_u32(ui, &mut pc_vol, 0..=200, 25)
                                    .on_hover_text(&tooltip)
                                    .changed()
                                {
                                    self.ctrl
                                        .lock()
                                        .mutate_settings(|s| s.pc_clip_volume = pc_vol);
                                }
                            },
                        );
                    },
                );

                if is_app_mode {
                    let supported = crate::core::wasapi::process_loopback_supported();
                    if !supported {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(20, 10))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(
                                        "Per-app audio requires Windows 10 (build 20348+) or Windows 11. Switch back to All PC audio on this PC.",
                                    )
                                    .size(12.0)
                                    .color(col_warn()),
                                );
                            });
                    }

                    // Auto-capture active game row
                    let mut auto_game = settings.capture_active_game_audio;
                    let mut active_game_vol = settings.active_game_audio_volume;
                    let active_target = settings.active_game_target.as_ref();
                    let active_in_list = active_target.is_some_and(|t| {
                        settings
                            .audio_apps
                            .iter()
                            .any(|a| a.exe.eq_ignore_ascii_case(&t.exe))
                    });
                    let active_key = active_target.map(|t| SourceKey::app(&t.exe));
                    let active_tel = active_key.as_ref().and_then(|k| telemetry.get(k));
                    let auto_game_desc = if !auto_game {
                        "Off. Only the apps listed below are recorded.".to_string()
                    } else if let Some(t) = active_target {
                        if active_in_list {
                            format!("{} is active (using its volume in the list below).", t.name)
                        } else if active_tel.is_some_and(|x| x.device_name == "Capturing") {
                            format!("Capturing {} automatically.", t.name)
                        } else {
                            format!("Active game: {}.", t.name)
                        }
                    } else {
                        "Automatically captures audio from whichever game you're playing."
                            .to_string()
                    };
                    const APP_ACTION_COL: f32 = 66.0;
                    const APP_PCT_COL: f32 = 44.0;
                    const APP_GAP: f32 = 8.0;
                    const APP_SLIDER_W: f32 =
                        CHOICE_WIDTH - APP_ACTION_COL - APP_PCT_COL - APP_GAP * 2.0;

                    setting_row(
                        ui,
                        "Active game",
                        Some(&auto_game_desc),
                        false,
                        true,
                        |ui| {
                            ui.allocate_ui_with_layout(
                                Vec2::new(CHOICE_WIDTH, 26.0),
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.set_min_width(CHOICE_WIDTH);
                                    ui.spacing_mut().item_spacing.x = 0.0;
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(APP_ACTION_COL, 26.0),
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.set_min_width(APP_ACTION_COL);
                                            if toggle_switch(ui, &mut auto_game).changed() {
                                                self.ctrl.lock().mutate_settings(|s| {
                                                    s.capture_active_game_audio = auto_game;
                                                });
                                            }
                                        },
                                    );
                                    if auto_game && !active_in_list {
                                        ui.add_space(APP_GAP);
                                        let tooltip = format_vol_badge(active_game_vol);
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(APP_PCT_COL, 20.0),
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.set_min_width(APP_PCT_COL);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(if active_game_vol == 0 {
                                                            "Muted".to_string()
                                                        } else {
                                                            format!("{active_game_vol}%")
                                                        })
                                                        .size(11.5)
                                                        .color(if active_game_vol == 0 {
                                                            col_t3()
                                                        } else {
                                                            col_t2()
                                                        }),
                                                    )
                                                    .wrap_mode(egui::TextWrapMode::Extend),
                                                )
                                                .on_hover_text(&tooltip);
                                            },
                                        );
                                        ui.add_space(APP_GAP);
                                        ui.spacing_mut().slider_width = APP_SLIDER_W;
                                        if theme::snapping_slider_u32(
                                            ui,
                                            &mut active_game_vol,
                                            0..=200,
                                            25,
                                        )
                                        .on_hover_text(&tooltip)
                                        .changed()
                                        {
                                            self.ctrl.lock().mutate_settings(|s| {
                                                s.active_game_audio_volume = active_game_vol;
                                            });
                                        }
                                    }
                                },
                            );
                        },
                    );

                    // Selected apps list
                    let apps = settings.audio_apps.clone();
                    let mut remove_app: Option<String> = None;
                    for app in &apps {
                        let key = SourceKey::app(&app.exe);
                        let tel = telemetry.get(&key);
                        let capturing = tel.is_some_and(|t| t.device_name == "Capturing");
                        let status_line = if hint.is_some() {
                            format!("Paused · {}", app.exe)
                        } else if let Some(t) = tel {
                            if let Some(err) = &t.last_error {
                                format!("{} · {}", app.exe, err)
                            } else if capturing {
                                format!("Capturing · {}", app.exe)
                            } else if !t.device_name.is_empty() {
                                format!("{} · {}", t.device_name, app.exe)
                            } else {
                                format!("Waiting · {}", app.exe)
                            }
                        } else {
                            format!("Waiting · {}", app.exe)
                        };
                        let mut vol = app.volume;
                        setting_row(
                            ui,
                            &app.name,
                            Some(&status_line),
                            false,
                            true,
                            |ui| {
                                ui.allocate_ui_with_layout(
                                    Vec2::new(CHOICE_WIDTH, 26.0),
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_width(CHOICE_WIDTH);
                                        ui.spacing_mut().item_spacing.x = 0.0;
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(APP_ACTION_COL, 26.0),
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.set_min_width(APP_ACTION_COL);
                                                if ghost_button(ui, None, "Remove", 26.0, false)
                                                    .clicked()
                                                {
                                                    remove_app = Some(app.exe.clone());
                                                }
                                            },
                                        );
                                        ui.add_space(APP_GAP);
                                        let tooltip = format_vol_badge(vol);
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(APP_PCT_COL, 20.0),
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.set_min_width(APP_PCT_COL);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(if vol == 0 {
                                                            "Muted".to_string()
                                                        } else {
                                                            format!("{vol}%")
                                                        })
                                                        .size(11.5)
                                                        .color(if vol == 0 {
                                                            col_t3()
                                                        } else {
                                                            col_t2()
                                                        }),
                                                    )
                                                    .wrap_mode(egui::TextWrapMode::Extend),
                                                )
                                                .on_hover_text(&tooltip);
                                            },
                                        );
                                        ui.add_space(APP_GAP);
                                        ui.spacing_mut().slider_width = APP_SLIDER_W;
                                        if theme::snapping_slider_u32(ui, &mut vol, 0..=200, 25)
                                            .on_hover_text(&tooltip)
                                            .changed()
                                        {
                                            let exe = app.exe.clone();
                                            self.ctrl.lock().mutate_settings(|s| {
                                                s.set_audio_app_volume(&exe, vol)
                                            });
                                        }
                                    },
                                );
                            },
                        );
                    }
                    if let Some(exe) = remove_app {
                        self.ctrl
                            .lock()
                            .mutate_settings(|s| s.remove_audio_app(&exe));
                    }

                    // Footer action row: Add app
                    let add_desc = if apps.is_empty() && auto_game {
                        "Add Discord or other apps you also want in clips."
                    } else if apps.is_empty() {
                        "No apps selected yet. Add apps to record their audio."
                    } else {
                        "Only listed apps (and your active game, if on) are recorded."
                    };
                    setting_row(ui, "Add apps to record", Some(add_desc), false, false, |ui| {
                        if secondary_button(ui, Some(Icon::Plus), "Add app", 28.0).clicked() {
                            self.audio_app_picker_open = true;
                            self.audio_app_picker_tab = AudioAppPickerTab::MakingAudio;
                            self.audio_app_picker_sessions =
                                crate::core::wasapi::list_audio_session_apps();
                            self.audio_app_picker_running = winutil::running_apps();
                        }
                    });
                    return;
                }

                let current_outs = settings.outputs.clone().unwrap_or_default();
                let outputs = output_choices(&devices.speakers, &current_outs);
                if outputs.is_empty() {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(20, 14))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("No output devices detected.")
                                    .size(12.5)
                                    .color(col_t3()),
                            );
                        });
                    return;
                }

                let count = outputs.len();
                for (i, spk) in outputs.iter().enumerate() {
                    let connected = devices.speakers.contains(spk);

                    let mut checked = current_outs.contains(spk);
                    let out_key = SourceKey::out(spk.clone());
                    let lvl = telemetry
                        .get(&out_key)
                        .map(|t| loudness_meter(t.volume))
                        .unwrap_or(0.0);

                    setting_row(
                        ui,
                        spk,
                        if !connected {
                            Some("Disconnected · Turn off to remove")
                        } else if checked {
                            hint
                        } else {
                            None
                        },
                        false,
                        i + 1 < count,
                        |ui| {
                            if toggle_switch(ui, &mut checked).changed() {
                                let spk_name = spk.clone();
                                self.ctrl.lock().mutate_settings(|s| {
                                    let list = s.outputs.get_or_insert_with(Vec::new);
                                    if checked {
                                        if !list.contains(&spk_name) {
                                            list.push(spk_name);
                                        }
                                    } else {
                                        list.retain(|x| x != &spk_name);
                                    }
                                });
                            }
                            if checked && connected && hint.is_none() {
                                ui.add_space(10.0);
                                mini_level_meter(ui, lvl, 140.0);
                            }
                        },
                    );
                }
            },
        );
    }
}
