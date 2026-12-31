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
            let fresh = theme::fresh();
            let folder_row = |app: &mut Self, ui: &mut egui::Ui| {
                setting_row(
                    ui,
                    "Clips folder",
                    fresh.then_some(folder_str.as_str()),
                    false,
                    true,
                    |ui| {
                        if !settings.audio_clips_folder.is_empty()
                            && ghost_button(ui, None, "Reset", 28.0, false).clicked()
                        {
                            app.ctrl
                                .lock()
                                .mutate_settings(|cfg| cfg.audio_clips_folder.clear());
                        }
                        if secondary_button(ui, None, "Open folder", 28.0).clicked() {
                            app.open_folder(&folder);
                        }
                        if secondary_button(ui, None, "Choose folder…", 28.0).clicked() {
                            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                let s = p.to_string_lossy().into_owned();
                                app.ctrl
                                    .lock()
                                    .mutate_settings(|cfg| cfg.audio_clips_folder = s);
                            }
                        }
                    },
                )
            };
            if fresh {
                panel_card(
                    ui,
                    "Clips",
                    summary.as_deref(),
                    |_| {},
                    |ui| {
                        folder_row(self, ui);
                        self.cleanup_setting(ui, settings);
                    },
                );
                ui.add_space(8.);
            } else {
                if let Some(summary) = summary {
                    ui.label(RichText::new("Clip storage").strong().size(16.));
                    ui.label(RichText::new(summary).color(col_t2()));
                    ui.add_space(10.);
                    paint_hairline(ui, col_line());
                    ui.add_space(8.);
                }
                self.cleanup_setting(ui, settings);
                ui.label(RichText::new(&folder_str).size(12.).color(col_t2()));
                folder_row(self, ui);
            }
            let (mut clips, mut shots) = (settings.clip_clipboard, settings.screenshot_clipboard);
            let mut copy_rows = |ui: &mut egui::Ui| {
                setting_row(ui, "Copy clips to clipboard", None, false, true, |ui| {
                    if toggle_switch(ui, &mut clips).changed() {
                        self.ctrl
                            .lock()
                            .mutate_settings(|s| s.clip_clipboard = clips);
                    }
                });
                setting_row(
                    ui,
                    "Copy screenshots to clipboard",
                    None,
                    false,
                    false,
                    |ui| {
                        if toggle_switch(ui, &mut shots).changed() {
                            self.ctrl
                                .lock()
                                .mutate_settings(|s| s.screenshot_clipboard = shots);
                        }
                    },
                );
            };
            const COPY_NOTE: &str = "Paste new clips and screenshots right after you take them. Each one replaces what you copied before.";
            if fresh {
                panel_card(ui, "Clipboard", Some(COPY_NOTE), |_| {}, copy_rows);
            } else {
                ui.add_space(16.);
                ui.label(RichText::new("Clipboard").strong().size(16.));
                ui.label(RichText::new(COPY_NOTE).color(col_t2()));
                ui.add_space(10.);
                paint_hairline(ui, col_line());
                ui.add_space(8.);
                copy_rows(ui);
            }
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
                    !theme::fresh(),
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
            });
            ui.add_space(8.);
            if !theme::fresh() {
                paint_hairline(ui, col_line());
                ui.add_space(12.);
            }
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
                let mut bitrate_preset = quality_preset(settings.video_bitrate_mbps);
                if recording_choices(
                    ui,
                    "Video quality",
                    true,
                    &mut bitrate_preset,
                    &[
                        (2, "Low", "Smaller files with less detail."),
                        (8, "Medium", "Balances detail and file size."),
                        (15, "High", "More detail and larger files."),
                        (25, "Max", "Most detail and largest video files."),
                    ],
                    video_quality_weight,
                    None,
                ) {
                    self.ctrl.lock().mutate_settings(|s| {
                        s.video_bitrate_mbps = bitrate_preset;
                    });
                }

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

                let mut cursor = settings.video_capture_cursor;
                setting_row(
                    ui,
                    "Show mouse cursor",
                    Some("Include your cursor in recorded video clips."),
                    false,
                    !theme::fresh(),
                    |ui| {
                        if toggle_switch(ui, &mut cursor).changed() {
                            self.ctrl
                                .lock()
                                .mutate_settings(|s| s.video_capture_cursor = cursor);
                        }
                    },
                );
            });
            return;
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 3.;
            if theme::fresh() {
                ui.add_space(10.);
                onboarding::clip_preview(
                    ui,
                    settings.audio_clip_length,
                    settings.audio_clip_forward,
                    0.,
                );
                ui.add_space(6.);
            }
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
                let mut on_drive = settings.long_buffer_on_drive;
                setting_row(
                    ui,
                    "Keep long buffers on your drive",
                    Some(&long_buffer_note(settings)),
                    false,
                    true,
                    |ui| {
                        if toggle_switch(ui, &mut on_drive).changed() {
                            self.ctrl
                                .lock()
                                .mutate_settings(|s| s.long_buffer_on_drive = on_drive);
                        }
                    },
                );

                let mut skip = settings.skip_unchanged_frames;
                setting_row(
                    ui,
                    "Skip unchanged frames",
                    Some("Uses less GPU when the screen is still. Audio keeps recording and motion is captured at your usual frame rate."),
                    false,
                    !theme::fresh(),
                    |ui| {
                        if toggle_switch(ui, &mut skip).changed() {
                            self.ctrl
                                .lock()
                                .mutate_settings(|s| s.skip_unchanged_frames = skip);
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
                            mini_level_meter(ui, lvl, 180.0);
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
        if theme::fresh() {
            ui.add_space(8.);
        }
        panel_card(
            ui,
            "PC audio outputs",
            Some("Choose which outputs to record. Set sound triggers in Detection."),
            |_| {},
            |ui| {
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
