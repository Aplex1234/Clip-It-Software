use super::*;

impl ClipItApp {
    // ==================== HOME VIEW ====================

    #[allow(clippy::too_many_arguments)]
    pub(super) fn ui_home(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        status: AppStatus,
        game: Option<&str>,
        telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
        health: &[crate::core::controller::HealthCheck],
        history: &[HistoryEntry],
        visible: &[usize],
        wav_cache: &clips::WavEnvelopeCache,
        thumb_cache: &clips::VideoThumbnailCache,
        can_save_clip: bool,
        finishing_progress: Option<(usize, u32)>,
    ) {
        let seconds = settings.audio_clip_length;
        const READY: &str = "Ready to clip";
        let fresh = theme::fresh();
        let good = theme::look(col_acc(), Color32::from_rgb(89, 210, 154));
        let (label, color) = match status {
            _ if self.preview_recording => (READY, good),
            AppStatus::Waiting => theme::look(
                ("Waiting for a game", col_acc()),
                ("Waiting for game", col_warn()),
            ),
            AppStatus::Blocked => ("Clipping paused", col_warn()),
            AppStatus::Paused => {
                theme::look(("Clip it! is paused", col_acc()), ("Paused", col_t3()))
            }
            AppStatus::Listening => {
                let c = self.ctrl.lock();
                let now = c.engine.recorder.now_secs();
                let window = now - f64::from(seconds)..now;
                let range = if settings.use_video_mode() {
                    c.video_recorder.buffered_range(window)
                } else {
                    c.engine
                        .recorder
                        .buffered_range_for(window, !settings.exclude_mic_from_clips)
                };
                if settings.use_video_mode() && c.video_recorder.status().error.is_some()
                    || range.as_ref().is_some_and(|r| now - r.end > 1.0)
                {
                    ("Capture interrupted", col_danger())
                } else if range.is_none() {
                    ("Starting capture", theme::look(col_acc(), col_warn()))
                } else {
                    (READY, good)
                }
            }
        };
        let sources = build_sources_summary(settings, telemetry);
        let mode = if settings.use_video_mode() {
            "Screen + audio"
        } else {
            "Audio only"
        };
        let detail = finishing_progress
            .map(finishing_progress_label)
            .unwrap_or_else(|| {
                format!(
                    "{}{}  ·  {}  ·  {} lookback",
                    game.map_or(String::new(), |g| format!("{g}  ·  ")),
                    mode,
                    sources,
                    clip_length_label(seconds)
                )
            });
        let running = settings.running || self.preview_recording;
        let live = label == READY;
        let recording = self.ctrl.lock().recording_label();
        let desktop_record = !settings.use_video_mode() || status != AppStatus::Listening;
        let offer_record =
            (desktop_record || live) && status != AppStatus::Blocked && !version::design_preview();
        let actions = HomeActions::new(
            running,
            recording.as_deref(),
            (status == AppStatus::Listening || self.preview_recording)
                .then_some(can_save_clip || self.preview_recording),
            offer_record.then_some(desktop_record),
        );
        let mut start_record = false;
        let mut stop_record = false;
        if recording.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
        let preview = version::design_preview();
        let hotkey = hotkey_label(&settings.hotkey);
        let wide = ui.available_width() > 780.;
        let mut toggle = false;
        let mut save = false;
        let save_id = ui.id().with("last_home_save");
        // Seed feedback from the complete history, before asynchronous file checks.
        let newest = self
            .history_snapshot
            .as_ref()
            .and_then(|(_, entries)| entries.last());
        let latest = newest.map(|e| e.runtime_id);
        let now = ui.input(|i| i.time);
        let (prior, mut feedback) = ui
            .data_mut(|d| d.get_temp::<(Option<u64>, f64)>(save_id))
            .unwrap_or((latest, -10.));
        if latest > prior && newest.is_some_and(|e| e.status == "saved" && !e.is_edited()) {
            feedback = now;
        }
        let saved = recording.is_none() && now - feedback < 1.7;
        let stop = theme::look(".", "");
        let headline = if let Some(text) = &recording {
            text.clone()
        } else if saved {
            if preview {
                "Preview only"
            } else if newest.is_some_and(HistoryEntry::is_manual_recording) {
                "Recording saved"
            } else if newest.is_some_and(HistoryEntry::is_screenshot) {
                "Screenshot taken"
            } else {
                "Clip saved"
            }
            .to_owned()
                + stop
        } else {
            format!("{label}{stop}")
        };
        let color = if !fresh {
            color
        } else if recording.is_some() {
            col_danger()
        } else if saved {
            col_acc()
        } else {
            color
        };
        let detail = if saved && preview {
            "No file was written".to_owned()
        } else {
            detail
        };
        let recent: Vec<_> = visible.iter().rev().take(3).map(|&i| &history[i]).collect();
        let width = ui.available_width();
        let split = width >= 860. && recent.len() >= 3;
        let gap = 22.;
        // Two 16:9 previews plus the extra footer line up with the large preview.
        let lead = if split {
            ((width - gap) * 2.
                + theme::look(
                    (52. + CLIP_PADDING + gap) * 16. / 9. - CLIP_PADDING,
                    (62. + gap) * 16. / 9.,
                ))
                / 3.
        } else {
            width
        };
        let side = width - lead - gap;

        let level = telemetry
            .values()
            .filter(|s| s.alive.elapsed().as_secs() < 2)
            .map(|s| loudness_meter(s.volume))
            .fold(0.0_f32, f32::max);
        let level = if self.preview_recording {
            0.48 + 0.22 * (now as f32 * 3.8).sin()
        } else {
            level
        };
        let level = ui
            .ctx()
            .animate_value_with_time(ui.id().with("level"), level, 0.12);
        if fresh {
            ui.add_space(if wide { 10. } else { 0. });
            let (hero, _) = ui.allocate_exact_size(Vec2::new(width, 158.), Sense::hover());
            let stage = if wide { 214. } else { 164. };
            let scout = Pos2::new(hero.left() + stage * 0.5, hero.center().y + 4.);
            let awake = running || recording.is_some();
            if let Some(cue) = onboarding::buddy(ui, scout, stage * 0.62, level, awake, saved) {
                sounds::play_chime(settings.sound_volume, &settings.sound_device, cue);
            }
            let column = hero.with_min_x(hero.left() + stage + if wide { 20. } else { 10. });
            let title = onboarding::headline(
                ui.painter(),
                column.min + Vec2::new(0., 2.),
                column.width(),
                if wide { 42. } else { 34. },
                &headline,
                color,
            );
            let line = ui.painter().layout_job({
                let mut job = egui::text::LayoutJob::simple_singleline(
                    detail,
                    FontId::proportional(13.5),
                    col_t2(),
                );
                job.wrap = egui::text::TextWrapping::truncate_at_width(column.width());
                job
            });
            ui.painter().galley(
                Pos2::new(column.left() + 1., column.top() + 62.),
                line,
                col_t2(),
            );
            if preview && self.preview_recording && !saved {
                ui.painter().text(
                    title.right_center() + Vec2::new(12., 4.),
                    Align2::LEFT_CENTER,
                    "Preview",
                    FontId::proportional(12.),
                    col_t3(),
                );
            }
            // Hold the key on screen down long enough to see, however short the real press was.
            let press_id = ui.id().with("shortcut_press");
            let (seen, mut until) = ui
                .data(|d| d.get_temp::<(u32, f64)>(press_id))
                .unwrap_or((self.hotkey_presses, 0.));
            if seen != self.hotkey_presses {
                until = now + 0.15;
            }
            ui.data_mut(|d| d.insert_temp(press_id, (self.hotkey_presses, until)));
            let shortcut_held = now < until;
            if shortcut_held {
                ui.ctx().request_repaint();
            }
            let bar = Rect::from_min_size(
                Pos2::new(column.left(), column.top() + 100.),
                Vec2::new(column.width(), 44.),
            );
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(bar)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 10.;
                    use onboarding::key_button;
                    if actions.resume {
                        toggle = key_button(ui, None, "Resume", 146., true, false).clicked();
                    }
                    if let Some(enabled) = actions.save {
                        let mut action = |label: &str, width: f32, held: bool| {
                            save |= ui
                                .add_enabled_ui(enabled, |ui| {
                                    key_button(ui, None, label, width, true, held)
                                })
                                .inner
                                .on_disabled_hover_text(save_disabled_reason(status))
                                .clicked();
                        };
                        action("Save clip", 146., false);
                        if !settings.hotkey.is_empty() && wide {
                            action(&hotkey, 48., shortcut_held);
                        }
                    }
                    if let Some(enabled) = actions.stop {
                        stop_record = ui
                            .add_enabled_ui(enabled, |ui| {
                                key_button(ui, None, "Stop", 0., false, false)
                            })
                            .inner
                            .clicked();
                    }
                    if let Some(label) = actions.record {
                        start_record = key_button(ui, None, label, 0., false, false).clicked();
                    }
                    if actions.pause {
                        toggle =
                            key_button(ui, Some(Icon::Pause), "Pause", 0., false, false).clicked();
                    }
                },
            );
        } else {
            ui.add_space(if wide { 20. } else { 8. });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = if split { gap } else { 0. };
                ui.allocate_ui_with_layout(
                    Vec2::new(width, 70.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing.x = 12.;
                        let (mark, _) = ui.allocate_exact_size(Vec2::splat(64.), Sense::hover());
                        let p = ui.painter();
                        if saved {
                            let c = mark.center();
                            p.circle_filled(c, 25., col_acc());
                            p.add(egui::Shape::line(
                                vec![
                                    c + Vec2::new(-11., 0.),
                                    c + Vec2::new(-3., 8.),
                                    c + Vec2::new(12., -8.),
                                ],
                                Stroke::new(3.5_f32, col_bg()),
                            ));
                        } else {
                            // The two tallest strokes double as the pause symbol.
                            for (i, base) in [5., 12., 22., 40., 24., 13., 28., 36., 18., 10., 5.]
                                .into_iter()
                                .enumerate()
                            {
                                let center = mark.center() + Vec2::new((i as f32 - 5.) * 5.7, 0.);
                                let height = if live {
                                    let phase = (now as f32 * 9. + i as f32 * 1.6).sin();
                                    base * (0.45 + level * (0.78 + 0.35 * phase))
                                } else if i == 4 || i == 6 {
                                    32.
                                } else {
                                    4.
                                };
                                let ink = if live {
                                    col_acc2()
                                } else if i == 4 || i == 6 {
                                    color
                                } else {
                                    col_line3()
                                };
                                p.rect_filled(
                                    Rect::from_center_size(center, Vec2::new(4., height.max(4.))),
                                    2,
                                    ink,
                                );
                            }
                        }
                        let action_space = if recording.is_some() {
                            if status == AppStatus::Listening {
                                274.
                            } else {
                                120.
                            }
                        } else if offer_record && running && live {
                            if desktop_record {
                                424.
                            } else {
                                374.
                            }
                        } else if offer_record {
                            330.
                        } else if running {
                            286.
                        } else {
                            160.
                        };
                        let (text, _) = ui.allocate_exact_size(
                            Vec2::new((ui.available_width() - action_space).max(120.), 66.),
                            Sense::hover(),
                        );
                        if recording
                            .as_ref()
                            .is_some_and(|s| s.starts_with("Recording"))
                        {
                            ui.painter().circle_filled(
                                mark.right_top() + Vec2::new(-4., 8.),
                                5.,
                                col_danger(),
                            );
                        }
                        let title = ui.painter().text(
                            text.left_center(),
                            Align2::LEFT_CENTER,
                            &headline,
                            theme::sidebar_font(
                                ui.ctx(),
                                if headline.len() > 20 && text.width() < 380. {
                                    (text.width() / (headline.len() as f32 * 0.55)).clamp(15., 26.)
                                } else if wide {
                                    31.
                                } else {
                                    26.
                                },
                            ),
                            col_t1(),
                        );
                        if preview && self.preview_recording && !saved {
                            ui.painter().text(
                                title.right_center() + Vec2::new(12., 2.),
                                Align2::LEFT_CENTER,
                                "Preview",
                                FontId::proportional(12.),
                                col_t3(),
                            );
                        }
                        ui.interact(text, ui.id().with("capture_details"), Sense::hover())
                            .on_hover_text(detail);

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.;
                            if actions.resume {
                                toggle = home_action(ui, "Resume").clicked();
                            }
                            if let Some(enabled) = actions.stop {
                                stop_record = ui
                                    .add_enabled_ui(enabled, |ui| {
                                        secondary_button(ui, None, "Stop", 42.)
                                    })
                                    .inner
                                    .clicked();
                            }
                            if actions.pause {
                                toggle =
                                    secondary_button(ui, Some(Icon::Pause), "Pause", 42.).clicked();
                            }
                            if let Some(label) = actions.record {
                                start_record = secondary_button(ui, None, label, 42.).clicked();
                            }
                            if let Some(enabled) = actions.save {
                                save = ui
                                    .add_enabled_ui(enabled, |ui| home_action(ui, "Save clip"))
                                    .inner
                                    .on_disabled_hover_text(save_disabled_reason(status))
                                    .on_hover_text(&hotkey)
                                    .clicked();
                            }
                        });
                    },
                );
            });
        }
        if start_record {
            let mut c = self.ctrl.lock();
            if desktop_record
                == (c.status() != AppStatus::Listening || !c.snapshot_settings().use_video_mode())
            {
                c.start_manual();
            }
        }
        if stop_record {
            self.ctrl.lock().stop_manual();
        }
        if toggle {
            if preview {
                self.preview_recording = !self.preview_recording;
            } else {
                self.ctrl.lock().mutate_settings(|s| s.running = !s.running);
            }
            feedback = -10.;
        }
        if save {
            if preview {
                feedback = now;
            } else {
                self.ctrl
                    .lock()
                    .clip_now("Manual", "button", Some("Manual clip"), true);
            }
        }
        ui.data_mut(|d| d.insert_temp(save_id, (latest.max(prior), feedback)));
        if fresh {
            ui.add_space(if wide { 12. } else { 4. });
        } else {
            ui.add_space(if wide { 22. } else { 10. });
            paint_hairline(ui, col_line());
        }

        // Optional compact health-check alert strip
        let bad_checks: Vec<_> = health.iter().filter(|h| h.ok == Some(false)).collect();
        if !bad_checks.is_empty() {
            ui.add_space(12.0);
            egui::Frame::new()
                .fill(col_warn_bg())
                .stroke(Stroke::new(
                    1.0_f32,
                    theme::look(
                        theme::tone(
                            Color32::from_rgb(0x55, 0x40, 0x22),
                            Color32::from_rgb(0xEB, 0xCF, 0x98),
                        ),
                        Color32::from_rgb(0x46, 0x38, 0x22),
                    ),
                ))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin {
                    left: 14,
                    right: 6,
                    top: 5,
                    bottom: 5,
                })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let width = ui.available_width();
                        let joined = bad_checks
                            .iter()
                            .map(|h| h.message.as_str())
                            .collect::<Vec<_>>()
                            .join("  ·  ");
                        let text = ui.painter().layout(
                            joined,
                            FontId::proportional(12.),
                            col_warn(),
                            (width - 57.).max(1.),
                        );
                        let height = text.size().y.max(26.);
                        ui.set_height(height);
                        let (body, _) = ui.allocate_exact_size(
                            Vec2::new(width - 26. - ui.spacing().item_spacing.x, height),
                            Sense::hover(),
                        );
                        let center = body.left_center();
                        paint_icon(
                            ui.painter(),
                            Rect::from_center_size(center + Vec2::new(7.5, 0.), Vec2::splat(15.)),
                            Icon::Alert,
                            col_warn(),
                        );
                        ui.painter().galley(
                            center + Vec2::new(23., -text.size().y * 0.5),
                            text,
                            col_warn(),
                        );
                        if theme::close_button(ui, 26., "Dismiss warning", col_warn()).clicked() {
                            let id = history.last().map_or(0, |e| e.runtime_id);
                            for check in &bad_checks {
                                self.dismissed_warnings
                                    .0
                                    .insert(check.key, (check.message.clone(), id));
                            }
                        }
                    });
                });
        }

        if settings.look_card && !fresh {
            ui.add_space(16.);
            if let Some(yes) = onboarding::look_card(ui, recording.is_none()) {
                self.ctrl.lock().mutate_settings(|s| {
                    s.look_card = false;
                    s.new_look = yes;
                });
                if yes {
                    self.bridge
                        .schedule_exit(crate::ui::bridge::ExitAction::Relaunch);
                } else {
                    onboarding::release_art(ui.ctx());
                }
            }
            ui.add_space(8.);
        }

        // The selection tools replace the headings in the same slot, so all
        // thumbnails and their click targets stay still as selection changes.
        self.selected
            .retain(|id| recent.iter().any(|e| e.runtime_id == *id));
        let heading_font = if fresh {
            theme::heading_font(ui.ctx(), 17.)
        } else {
            theme::sidebar_font(ui.ctx(), 18.)
        };
        let heading = |ui: &mut egui::Ui, label: &str| {
            ui.label(
                RichText::new(label)
                    .font(heading_font.clone())
                    .color(col_t1()),
            );
        };
        if !recent.is_empty() || !self.hidden_preview.is_empty() {
            ui.add_space(4.);
            let (slot, _) = ui.allocate_exact_size(Vec2::new(width, 46.), Sense::hover());
            let mut bar = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(slot)
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            if !self.selected.is_empty() {
                self.selection_bar(&mut bar, recent.iter().copied());
            } else {
                bar.allocate_ui_with_layout(
                    slot.size(),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        if !recent.is_empty() {
                            heading(
                                ui,
                                if recent[0].is_screenshot() {
                                    "Latest screenshot"
                                } else {
                                    "Latest clip"
                                },
                            );
                        }
                        if !self.hidden_preview.is_empty()
                            && ui.button("Restore hidden preview clips").clicked()
                        {
                            self.hidden_preview.clear();
                        }
                        if split {
                            ui.painter().text(
                                slot.left_center() + Vec2::new(lead + gap, 0.),
                                Align2::LEFT_CENTER,
                                "Earlier",
                                heading_font.clone(),
                                col_t1(),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ghost_button(ui, Some(Icon::ArrowRight), "Open Library", 28., false)
                                .clicked()
                            {
                                self.navigate(NavPage::Library);
                            }
                        });
                    },
                );
            }
        }
        if recent.is_empty() {
            let note = match (running, status) {
                (false, _) => "Resume recording to capture your first clip.",
                (true, AppStatus::Waiting) => "Open a game to start recording your first moment.",
                (true, AppStatus::Blocked) => {
                    "Close or minimize the app preventing screen recording to resume."
                }
                (true, _) => "Use Save clip to keep your first moment.",
            };
            if fresh {
                onboarding::empty_state(ui, "No clips yet.", note, false);
            } else {
                ui.vertical_centered(|ui| {
                    ui.add_space(52.);
                    heading(ui, "No clips yet");
                    ui.label(RichText::new(note).color(col_t2()));
                });
            }
        } else if split {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.allocate_ui_with_layout(
                    Vec2::new(lead, 0.),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(lead);
                        ui.spacing_mut().item_spacing = Vec2::new(8., 6.);
                        self.render_recording_card(ui, recent[0], lead, wav_cache, thumb_cache);
                    },
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(side, 0.),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(side);
                        ui.spacing_mut().item_spacing = Vec2::new(8., 6.);
                        self.render_recording_card(ui, recent[1], side, wav_cache, thumb_cache);
                        ui.add_space(gap - 12.);
                        self.render_recording_card(ui, recent[2], side, wav_cache, thumb_cache);
                    },
                );
            });
        } else {
            let w = width.min(930.);
            self.render_recording_card(ui, recent[0], w, wav_cache, thumb_cache);
            if recent.len() > 1 {
                ui.add_space(12.);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.;
                    for clip in &recent[1..] {
                        self.render_recording_card(
                            ui,
                            clip,
                            (w - 12.) / 2.,
                            wav_cache,
                            thumb_cache,
                        );
                    }
                });
            }
        }
    }

    pub(super) fn render_recording_card(
        &mut self,
        ui: &mut egui::Ui,
        entry: &HistoryEntry,
        width: f32,
        wav_cache: &clips::WavEnvelopeCache,
        thumb_cache: &clips::VideoThumbnailCache,
    ) {
        let exists = !entry.file.is_empty();

        let time = format_when(&entry.time);
        let meta = format!("{} · {time}", clip_kind(entry));

        // A vertical scope keeps the card contents vertical inside the horizontal grid.
        ui.allocate_ui_with_layout(
            Vec2::new(width, 0.0),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_width(width);
                clip_card(self.selected.contains(&entry.runtime_id)).show(ui, |ui| {
                    let inner_width = ui.available_width();
                    ui.spacing_mut().item_spacing.y = 6.0;
                    let thumb_h = inner_width * 9.0 / 16.0;
                    self.recording_thumbnail(
                        ui,
                        entry,
                        Vec2::new(inner_width, thumb_h),
                        exists,
                        wav_cache,
                        thumb_cache,
                        None,
                    );
                    self.clip_footer(ui, entry, &meta, exists);
                });
            },
        );
    }

    pub(super) fn recording_thumbnail(
        &mut self,
        ui: &mut egui::Ui,
        entry: &HistoryEntry,
        size: Vec2,
        exists: bool,
        wav_cache: &clips::WavEnvelopeCache,
        thumb_cache: &clips::VideoThumbnailCache,
        expires_in: Option<i64>,
    ) {
        let format = clip_format(entry);
        let screenshot = entry.is_screenshot();
        let is_audio = crate::core::edit::is_audio(Path::new(&entry.file));
        let wave = if exists && is_audio {
            wav_cache.get_or_load(&entry.file).unwrap_or_default()
        } else {
            Vec::new()
        };
        let thumb = if exists && !is_audio {
            let display = size * ui.ctx().pixels_per_point();
            self.video_thumb_texture(ui.ctx(), thumb_cache, &entry.file, display)
        } else {
            None
        };
        let preview_available = if is_audio {
            !wave.is_empty()
        } else {
            thumb.is_some()
        };
        let selecting = self.selecting_clips();
        let sense = if exists || selecting {
            Sense::click()
        } else {
            Sense::hover()
        };
        // Imported files have no recorded length, so read it from the file itself.
        let length = if entry.length == 0 && exists && !screenshot {
            self.clip_lengths.get_or_load(&entry.file).unwrap_or(0)
        } else {
            entry.length
        };
        let (rect, response) = ui.allocate_exact_size(size, sense);
        paint_clip_thumbnail(
            ui.painter(),
            rect,
            is_audio,
            exists && preview_available && !selecting && !screenshot,
            &wave,
            thumb,
            format,
            &clip_duration(length),
            exists && response.hovered(),
            false,
        );
        if !preview_available {
            if screenshot {
                ui.painter().text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Screenshot",
                    FontId::proportional(14.),
                    col_t2(),
                );
            } else {
                paint_library_preview_fallback(ui.painter(), rect, is_audio, exists);
            }
        }
        if selecting {
            let checked = self.selected.contains(&entry.runtime_id);
            let c = rect.left_top() + Vec2::splat(21.);
            ui.painter().circle_filled(
                c,
                11.,
                if checked {
                    col_acc()
                } else {
                    Color32::from_black_alpha(155)
                },
            );
            ui.painter()
                .circle_stroke(c, 11., Stroke::new(1.5_f32, Color32::WHITE));
            if checked {
                ui.painter().add(egui::Shape::line(
                    vec![
                        c + Vec2::new(-5., 0.),
                        c + Vec2::new(-1., 4.),
                        c + Vec2::new(6., -4.),
                    ],
                    Stroke::new(2.2_f32, col_bg()),
                ));
            }
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
                && !self.selected.remove(&entry.runtime_id)
            {
                self.selected.insert(entry.runtime_id);
            }
            return;
        }
        let response = if let Some(seconds) = expires_in.filter(|s| *s <= 3 * clips::DAY) {
            paint_cleanup_warning(ui.painter(), rect, seconds);
            response.on_hover_text("Moves to the Recycle Bin. Click the heart to keep this clip.")
        } else {
            response
        };
        if exists
            && response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
        {
            if screenshot {
                self.screenshot_preview = Some(crate::ui::screenshot_editor::Viewer::new(
                    entry.clone(),
                    false,
                ));
            } else {
                self.preview_clip = Some(entry.clone());
            }
        }
    }
}
