use super::*;

impl ClipItApp {
    // ==================== MODALS ====================

    pub(super) fn ui_assign_game(&mut self, ctx: &egui::Context) {
        let Some((ids, mut name, focus)) = self.assign_game.take() else {
            return;
        };
        let games: Vec<(String, usize)> = {
            let c = self.ctrl.lock();
            let settings = c.settings_arc();
            let mut by_key: HashMap<String, (String, usize)> = HashMap::new();
            for g in &settings.games {
                let trimmed = g.name.trim();
                if !trimmed.is_empty() {
                    by_key
                        .entry(trimmed.to_lowercase())
                        .or_insert_with(|| (trimmed.to_owned(), 0));
                }
            }
            for e in &c.history {
                let trimmed = e.game.trim();
                if !trimmed.is_empty() {
                    let entry = by_key
                        .entry(trimmed.to_lowercase())
                        .or_insert_with(|| (trimmed.to_owned(), 0));
                    if e.is_kept() {
                        entry.1 += 1;
                    }
                }
            }
            let mut list: Vec<(String, usize)> = by_key.into_values().collect();
            list.sort_by_cached_key(|(g, _)| g.to_lowercase());
            list
        };
        let mut save = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::new("assign_game"))
            .frame(theme::dialog_frame(24))
            .show(ctx, |ui| {
                ui.set_width(440.);
                ui.spacing_mut().item_spacing.y = 0.;

                // Header
                let heading = if ids.len() == 1 {
                    "Assign game".to_owned()
                } else {
                    format!("Assign game to {} clips", ids.len())
                };
                ui.label(theme::title(ui.ctx(), heading, 18., 18.));
                ui.add_space(4.);
                ui.label(
                    RichText::new("Group clips in your Library without moving any files.")
                        .size(12.5)
                        .color(col_t2()),
                );

                ui.add_space(16.);

                // Search / custom game name input
                let input = egui::TextEdit::singleline(&mut name)
                    .id(egui::Id::new("assign_game_input"))
                    .desired_width(f32::INFINITY)
                    .min_size(Vec2::new(0., 36.))
                    .margin(egui::Margin::symmetric(12, 9))
                    .char_limit(120)
                    .hint_text(RichText::new("Search games or type a new name...").color(col_t3()))
                    .show(ui);
                if focus {
                    winutil::restore_keyboard_focus_if_foreground(self.bridge.ensure_hwnd());
                    input.response.request_focus();
                    let mut state = input.state;
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(name.chars().count()),
                        )));
                    state.store(ctx, input.response.id);
                }
                if !name.trim().is_empty()
                    && input.response.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    save = true;
                }

                ui.add_space(12.);

                let trimmed = name.trim().to_owned();
                let query = trimmed.to_lowercase();
                let exact_match =
                    !query.is_empty() && games.iter().any(|(g, _)| g.eq_ignore_ascii_case(&query));
                let filter = !query.is_empty() && !focus && !exact_match;
                let visible: Vec<&(String, usize)> = games
                    .iter()
                    .filter(|(g, _)| !filter || g.to_lowercase().contains(&query))
                    .collect();

                // Recessed game list container
                egui::Frame::new()
                    .fill(col_sub_bg())
                    .stroke(Stroke::new(1.0_f32, col_line()))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .max_height(220.)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 3.;
                                if !trimmed.is_empty() && !exact_match {
                                    let row_w = ui.available_width();
                                    let (rect, resp) = ui
                                        .allocate_exact_size(Vec2::new(row_w, 36.), Sense::click());
                                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                    if ui.is_rect_visible(rect) {
                                        let bg = if resp.hovered() {
                                            col_acc_dim().linear_multiply(1.25)
                                        } else {
                                            col_acc_dim()
                                        };
                                        ui.painter().rect(
                                            rect,
                                            CornerRadius::same(8),
                                            bg,
                                            Stroke::new(1.0_f32, col_acc_line()),
                                            StrokeKind::Inside,
                                        );
                                        let icon_rect = Rect::from_center_size(
                                            Pos2::new(rect.left() + 20., rect.center().y),
                                            Vec2::splat(14.),
                                        );
                                        paint_icon(ui.painter(), icon_rect, Icon::Plus, col_acc());
                                        let mut create_job = egui::text::LayoutJob::single_section(
                                            format!("Create \"{trimmed}\""),
                                            egui::TextFormat {
                                                font_id: FontId::proportional(13.5),
                                                color: col_acc2(),
                                                ..Default::default()
                                            },
                                        );
                                        create_job.wrap = egui::text::TextWrapping {
                                            max_width: (rect.width() - 48.).max(40.),
                                            max_rows: 1,
                                            break_anywhere: true,
                                            overflow_character: Some('…'),
                                        };
                                        let create_galley = ui.painter().layout_job(create_job);
                                        ui.painter().galley(
                                            Pos2::new(
                                                rect.left() + 36.,
                                                rect.center().y - create_galley.size().y * 0.5,
                                            ),
                                            create_galley,
                                            Color32::TRANSPARENT,
                                        );
                                    }
                                    if resp.clicked() {
                                        save = true;
                                    }
                                }

                                for (game, count) in &visible {
                                    let selected =
                                        !trimmed.is_empty() && trimmed.eq_ignore_ascii_case(game);
                                    let row_w = ui.available_width();
                                    let (rect, resp) = ui
                                        .allocate_exact_size(Vec2::new(row_w, 36.), Sense::click());
                                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                    if ui.is_rect_visible(rect) {
                                        if selected {
                                            ui.painter().rect(
                                                rect,
                                                CornerRadius::same(8),
                                                col_acc_dim(),
                                                Stroke::new(1.0_f32, col_acc_line()),
                                                StrokeKind::Inside,
                                            );
                                        } else if resp.hovered() {
                                            ui.painter().rect_filled(
                                                rect,
                                                CornerRadius::same(8),
                                                col_hover(),
                                            );
                                        }
                                        let icon_rect = Rect::from_center_size(
                                            Pos2::new(rect.left() + 20., rect.center().y),
                                            Vec2::splat(14.),
                                        );
                                        paint_icon(
                                            ui.painter(),
                                            icon_rect,
                                            Icon::Games,
                                            if selected { col_acc() } else { col_t3() },
                                        );

                                        let right_pad = if selected { 32. } else { 12. };
                                        let badge = match *count {
                                            0 => String::new(),
                                            1 => "1 clip".to_owned(),
                                            n => format!("{n} clips"),
                                        };
                                        let badge_x = rect.right() - right_pad;
                                        let mut max_name_w =
                                            (badge_x - (rect.left() + 36.)).max(40.);
                                        if !badge.is_empty() {
                                            let badge_galley = ui.painter().layout_no_wrap(
                                                badge,
                                                FontId::proportional(11.5),
                                                if selected { col_acc2() } else { col_t3() },
                                            );
                                            let bw = badge_galley.size().x;
                                            max_name_w = (max_name_w - bw - 10.).max(40.);
                                            ui.painter().galley(
                                                Pos2::new(
                                                    badge_x - bw,
                                                    rect.center().y - badge_galley.size().y * 0.5,
                                                ),
                                                badge_galley,
                                                Color32::TRANSPARENT,
                                            );
                                        }

                                        let mut job = egui::text::LayoutJob::single_section(
                                            game.clone(),
                                            egui::TextFormat {
                                                font_id: FontId::proportional(13.5),
                                                color: if selected { col_acc2() } else { col_t1() },
                                                ..Default::default()
                                            },
                                        );
                                        job.wrap = egui::text::TextWrapping {
                                            max_width: max_name_w,
                                            max_rows: 1,
                                            break_anywhere: true,
                                            overflow_character: Some('…'),
                                        };
                                        let galley = ui.painter().layout_job(job);
                                        ui.painter().galley(
                                            Pos2::new(
                                                rect.left() + 36.,
                                                rect.center().y - galley.size().y * 0.5,
                                            ),
                                            galley,
                                            Color32::TRANSPARENT,
                                        );

                                        if selected {
                                            let cx = rect.right() - 16.;
                                            let cy = rect.center().y;
                                            ui.painter().add(egui::Shape::line(
                                                vec![
                                                    Pos2::new(cx - 4.5, cy + 0.2),
                                                    Pos2::new(cx - 1.2, cy + 3.5),
                                                    Pos2::new(cx + 4.8, cy - 3.3),
                                                ],
                                                Stroke::new(1.8_f32, col_acc()),
                                            ));
                                        }
                                    }
                                    if resp.double_clicked() {
                                        name.clone_from(game);
                                        save = true;
                                    } else if resp.clicked() {
                                        name.clone_from(game);
                                    }
                                }

                                if visible.is_empty() && trimmed.is_empty() {
                                    ui.add_space(16.);
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new(
                                                "No games yet — type a name above to create one.",
                                            )
                                            .size(12.5)
                                            .color(col_t3()),
                                        );
                                    });
                                    ui.add_space(16.);
                                }
                            });
                    });

                ui.add_space(16.);
                paint_hairline(ui, col_line());
                ui.add_space(14.);

                // Footer actions
                ui.horizontal(|ui| {
                    if ghost_button(ui, None, "Move to Desktop", 32., false).clicked() {
                        name.clear();
                        save = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.;
                        save |= ui
                            .add_enabled_ui(!name.trim().is_empty(), |ui| {
                                primary_button(ui, None, "Save", 32.)
                            })
                            .inner
                            .clicked();
                        cancel = secondary_button(ui, None, "Cancel", 32.).clicked();
                    });
                });
            });
        if save {
            let game = games
                .iter()
                .find(|(g, _)| g.eq_ignore_ascii_case(name.trim()))
                .map_or(name.trim(), |(g, _)| g.as_str());
            let (result, dirty) = {
                let mut ctrl = self.ctrl.lock();
                (ctrl.assign_game(&ids, game), ctrl.has_unsaved_history())
            };
            match result {
                Ok(()) => {
                    self.selected.clear();
                    self.selecting = false;
                    let group = if game.is_empty() { "Desktop" } else { game };
                    if dirty {
                        self.flash(format!("Grouped under {group} (waiting to save Library)."));
                    } else {
                        self.flash(format!("Grouped under {group}."));
                    }
                }
                Err(err) => self.flash(err),
            }
        } else if !cancel && !modal.should_close() {
            self.assign_game = Some((ids, name, false));
        }
    }

    pub(super) fn ui_rename_clip(&mut self, ctx: &egui::Context) {
        let Some((id, mut title, focus)) = self.rename_clip.take() else {
            return;
        };
        let mut save = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::new("rename_clip"))
            .frame(theme::dialog_frame(24))
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.spacing_mut().item_spacing.y = 12.0;
                ui.label(theme::title(ui.ctx(), "Rename", 18., 18.));
                let input = egui::TextEdit::singleline(&mut title)
                    .id(egui::Id::new("rename_clip_input"))
                    .desired_width(f32::INFINITY)
                    .min_size(Vec2::new(0.0, 36.0))
                    .margin(egui::Margin::symmetric(12, 9))
                    .char_limit(120)
                    .hint_text(RichText::new("Automatic title").color(col_t3()))
                    .show(ui);
                if focus {
                    winutil::restore_keyboard_focus_if_foreground(self.bridge.ensure_hwnd());
                    input.response.request_focus();
                    let mut state = input.state;
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(title.chars().count()),
                        )));
                    state.store(ctx, input.response.id);
                }
                save = input.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.label(
                    RichText::new(
                        "Leave blank to restore the automatic title. The file name stays the same.",
                    )
                    .size(12.5)
                    .color(col_t2()),
                );
                ui.add_space(2.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    save |= primary_button(ui, None, "Save", 32.0).clicked();
                    cancel = secondary_button(ui, None, "Cancel", 32.0).clicked();
                });
            });
        if save {
            let (result, dirty) = {
                let mut ctrl = self.ctrl.lock();
                (ctrl.rename_clip(id, &title), ctrl.has_unsaved_history())
            };
            match result {
                Ok(()) => {
                    if dirty {
                        self.flash("Clip title updated (waiting to save Library).");
                    } else {
                        self.flash("Clip title updated.");
                    }
                }
                Err(err) => self.flash(err),
            }
        } else if !cancel && !modal.should_close() {
            self.rename_clip = Some((id, title, false));
        }
    }

    pub(super) fn ui_delete_unsaved_modal(&mut self, ctx: &egui::Context) {
        let Some(req) = self.confirm_delete_unsaved.clone() else {
            return;
        };
        let mut confirm = false;
        let mut cancel = false;
        let dialog = egui::Modal::new(egui::Id::new("delete_unsaved"))
            .frame(theme::question_frame())
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.spacing_mut().item_spacing.y = 14.0;
                ui.label(theme::title(ui.ctx(), format!("Move {} to the Recycle Bin?", clip_count(req.ids.len())), 18., 17.));
                let mut body = String::from(
                    "They'll be removed from your Library and your clips folder. Manual recordings, favorites, screenshots and edited copies stay.",
                );
                if let Some(scope) = &req.scope {
                    body = format!("{scope} {body}");
                }
                ui.label(RichText::new(body).size(13.0).color(col_t2()));
                let mut note = String::from("You can restore clips from the Windows Recycle Bin.");
                if req.bytes > 0 {
                    note = format!("Frees about {}. {note}", format_library_size(req.bytes));
                }
                ui.label(RichText::new(note).size(12.5).color(col_t3()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    confirm = danger_button(ui, Some(Icon::Trash), "Move to Recycle Bin", 30.0)
                        .clicked();
                    cancel = secondary_button(ui, None, "Cancel", 30.0).clicked();
                });
            });
        if confirm {
            self.start_delete_unsaved(ctx, &req.ids);
        }
        if confirm || cancel || dialog.should_close() {
            self.confirm_delete_unsaved = None;
        }
    }

    pub(super) fn start_delete_unsaved(&mut self, ctx: &egui::Context, ids: &[u64]) {
        // Re-check against the live Library: a clip favorited since the click stays.
        let targets = self.ctrl.lock().unsaved_clip_files(ids);
        if targets.is_empty() {
            self.flash("Nothing to delete. Manual recordings, favorites, screenshots and edited copies stay.");
            return;
        }
        self.start_delete(ctx, targets, 0, DeleteKind::Unsaved);
    }

    pub(super) fn deleting_many(&self) -> bool {
        self.delete_jobs
            .iter()
            .any(|job| job.kind != DeleteKind::Single)
    }

    /// The Recycle Bin can take seconds on a slow drive, so the window never waits for it.
    /// Quitting waits for this job, and the Library updates even while the window is hidden.
    pub(super) fn start_delete(
        &mut self,
        ctx: &egui::Context,
        targets: Vec<(u64, String)>,
        refused: usize,
        kind: DeleteKind,
    ) {
        let (tx, done) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        let ctrl = Arc::clone(&self.ctrl);
        let started = self.bridge.start_export(move || {
            let result = recycle_clip_files(targets, winutil::move_to_recycle_bin);
            let saved = ctrl.lock().finish_unsaved_cleanup(&result.removed);
            let _ = tx.send((result, saved));
            ctx.request_repaint();
        });
        match started {
            Ok(()) => self.delete_jobs.push(DeleteJob {
                done,
                refused,
                kind,
            }),
            Err(_) => self.flash("Could not start deleting clips. Try again."),
        }
    }

    pub(super) fn poll_deletes(&mut self) {
        let mut i = 0;
        while i < self.delete_jobs.len() {
            let outcome = match self.delete_jobs[i].done.try_recv() {
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    i += 1;
                    continue;
                }
                result => result.ok(),
            };
            let DeleteJob { refused, kind, .. } = self.delete_jobs.remove(i);
            self.library_files.last_check = None;
            if kind != DeleteKind::Single {
                self.selected.clear();
                self.selecting = false;
            }
            let Some((result, saved)) = outcome else {
                self.flash("Deleting clips stopped early. Check your Library.");
                continue;
            };
            if self
                .preview_clip
                .as_ref()
                .is_some_and(|p| result.removed.contains(&p.runtime_id))
            {
                self.preview_clip = None;
            }
            let failed = result.failed + refused;
            if kind == DeleteKind::Unsaved {
                self.flash(unsaved_delete_message(&result, saved));
            } else if failed > 0 {
                self.flash(format!("Could not delete {}.", clip_count(failed)));
            }
        }
    }

    pub(super) fn ui_privacy_modal(&mut self, ctx: &egui::Context) {
        if !self.privacy_open {
            return;
        }
        let dialog = egui::Modal::new(egui::Id::new("privacy_policy"))
            .frame(theme::question_frame())
            .show(ctx, |ui| {
                ui.set_width(560.);
                ui.label(theme::title(ui.ctx(), "Privacy policy", 20., 20.));
                ui.add_space(6.);
                let height = (ctx.screen_rect().height() - 220.).clamp(160., 440.);
                egui::ScrollArea::vertical()
                    .max_height(height)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 7.;
                        show_note_lines(ui, &whatsnew::privacy_policy());
                    });
                ui.add_space(12.);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    primary_button(ui, None, "Done", 30.).clicked()
                })
                .inner
            });
        if dialog.inner || dialog.should_close() {
            self.privacy_open = false;
        }
    }

    pub(super) fn start_subtitles_lab_download(
        &mut self,
        ctx: &egui::Context,
        engine: crate::core::subtitles::SubtitleEngine,
    ) {
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        let (tx, rx) = crossbeam_channel::unbounded();
        let ctx_bg = ctx.clone();
        std::thread::spawn(move || {
            let mut on_prog = |p: crate::core::subtitles::Progress| {
                let _ = tx.send(SubLabMsg::Progress {
                    message: p.message,
                    fraction: p.fraction.clamp(0.0, 1.0),
                });
                ctx_bg.request_repaint();
            };
            let res = crate::core::subtitles::ensure_engine(engine, &cancel_bg, &mut on_prog);
            match res {
                Ok(_) => {
                    let _ = tx.send(SubLabMsg::Done);
                }
                Err(err) => {
                    let cancelled = cancel_bg.load(std::sync::atomic::Ordering::Relaxed);
                    let _ = tx.send(SubLabMsg::Failed {
                        cancelled,
                        error: format!("{err}"),
                    });
                }
            }
            ctx_bg.request_repaint();
        });
        self.subtitles_lab_modal = Some(SubtitlesLabModal::Downloading {
            engine,
            message: format!(
                "Downloading {} subtitle model (0 / {} MB)...",
                engine.label(),
                engine.download_mb()
            ),
            fraction: 0.02,
            cancel,
            rx,
        });
    }

    pub(super) fn ui_subtitles_lab_modal(&mut self, ctx: &egui::Context) {
        use crate::core::subtitles::{self, SubtitleEngine};
        let Some(modal_state) = self.subtitles_lab_modal.as_mut() else {
            return;
        };

        let mut finish_ok: Option<SubtitleEngine> = None;
        let mut finish_cancel = false;
        let mut failed_err: Option<(SubtitleEngine, String)> = None;

        if let SubtitlesLabModal::Downloading {
            engine,
            message,
            fraction,
            rx,
            ..
        } = modal_state
        {
            let engine = *engine;
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    SubLabMsg::Progress {
                        message: m,
                        fraction: f,
                    } => {
                        *message = m;
                        *fraction = f;
                    }
                    SubLabMsg::Done => {
                        finish_ok = Some(engine);
                    }
                    SubLabMsg::Failed { cancelled, error } => {
                        if cancelled {
                            finish_cancel = true;
                        } else {
                            failed_err = Some((engine, error));
                        }
                    }
                }
            }
            ctx.request_repaint_after(Duration::from_millis(80));
        }

        if let Some(engine) = finish_ok {
            self.subtitles_lab_modal = None;
            self.ctrl.lock().mutate_settings(|s| {
                s.subtitles_lab = true;
                s.subtitles_lite_model = engine == SubtitleEngine::TinyAsr;
                s.subtitles_cohere_model = engine == SubtitleEngine::CohereNano;
                if engine == SubtitleEngine::CohereNano {
                    s.subtitles_cohere_lab = true;
                }
            });
            self.flash(format!(
                "{} subtitles are ready in the clip editor.",
                engine.label()
            ));
            return;
        }
        if finish_cancel {
            self.subtitles_lab_modal = None;
            return;
        }
        if let Some((engine, error)) = failed_err {
            self.subtitles_lab_modal = Some(SubtitlesLabModal::Error { engine, error });
        }

        let mut start_download: Option<SubtitleEngine> = None;
        let mut confirm_delete: Option<SubtitleEngine> = None;
        let mut close_modal = false;
        let mut cancel_download = false;

        let dialog = egui::Modal::new(egui::Id::new("subtitles_lab_setup"))
            .frame(theme::dialog_frame(24))
            .show(ctx, |ui| {
                ui.set_width(396.);
                match self.subtitles_lab_modal.as_ref().unwrap() {
                    SubtitlesLabModal::Confirm { engine } => {
                        let engine = *engine;
                        let heading = match engine {
                            SubtitleEngine::TinyAsr => "Turn on TinyASR subtitles?",
                            SubtitleEngine::CohereNano => "Turn on Cohere 2 Nano subtitles?",
                            SubtitleEngine::Parakeet => "Turn on Parakeet subtitles?",
                        };
                        ui.label(theme::title(ui.ctx(), heading, 20., 20.));
                        ui.add_space(8.);
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "Subtitles runs 100% offline on your PC. Turning this on downloads the one-time {} MB {} speech model. Any other subtitle model you already downloaded stays on disk so you can switch between them.",
                                    engine.download_mb(),
                                    engine.label()
                                ))
                                .color(col_t2()),
                            )
                            .wrap(),
                        );
                        ui.add_space(18.);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if primary_button(ui, Some(Icon::Download), "Download & turn on", 34.).clicked() {
                                start_download = Some(engine);
                            }
                            ui.add_space(6.);
                            if secondary_button(ui, None, "Cancel", 34.).clicked() {
                                close_modal = true;
                            }
                        });
                    }
                    SubtitlesLabModal::Downloading {
                        engine,
                        message,
                        fraction,
                        ..
                    } => {
                        ui.label(theme::title(
                            ui.ctx(),
                            &format!("Setting up {} subtitles", engine.label()),
                            20.,
                            20.,
                        ));
                        ui.add_space(8.);
                        ui.add(egui::Label::new(RichText::new(message).color(col_t2())).wrap());
                        ui.add_space(12.);
                        let (bar_rect, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), 8.),
                            Sense::hover(),
                        );
                        ui.painter().rect_filled(bar_rect, CornerRadius::same(4), col_raise());
                        let fill_w = (bar_rect.width() * fraction.clamp(0.02, 1.0)).max(6.);
                        let fill_rect = Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_rect.height()));
                        ui.painter().rect_filled(fill_rect, CornerRadius::same(4), col_acc());
                        ui.add_space(16.);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if secondary_button(ui, None, "Cancel", 32.).clicked() {
                                cancel_download = true;
                            }
                        });
                    }
                    SubtitlesLabModal::Error { engine, error } => {
                        let engine = *engine;
                        ui.label(theme::title(ui.ctx(), "Couldn't download model", 20., 20.));
                        ui.add_space(8.);
                        ui.add(egui::Label::new(RichText::new(error).color(col_danger())).wrap());
                        ui.add_space(18.);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if primary_button(ui, Some(Icon::Refresh), "Try again", 34.).clicked() {
                                start_download = Some(engine);
                            }
                            ui.add_space(6.);
                            if secondary_button(ui, None, "Cancel", 34.).clicked() {
                                close_modal = true;
                            }
                        });
                    }
                    SubtitlesLabModal::ConfirmDelete { engine, size_mb } => {
                        let engine = *engine;
                        ui.label(theme::title(
                            ui.ctx(),
                            &format!("Delete {} model?", engine.label()),
                            20.,
                            20.,
                        ));
                        ui.add_space(8.);
                        let body = if *size_mb > 0 {
                            format!(
                                "Deletes the downloaded {} offline speech model (frees about {} MB). Any other subtitle model stays untouched, and you can download it again anytime.",
                                engine.label(),
                                size_mb
                            )
                        } else {
                            format!(
                                "Deletes the downloaded {} offline speech model. You can download it again anytime.",
                                engine.label()
                            )
                        };
                        ui.add(egui::Label::new(RichText::new(body).color(col_t2())).wrap());
                        ui.add_space(18.);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if theme::danger_button(ui, Some(Icon::Trash), "Delete model", 34.)
                                .clicked()
                            {
                                confirm_delete = Some(engine);
                            }
                            ui.add_space(6.);
                            if secondary_button(ui, None, "Cancel", 34.).clicked() {
                                close_modal = true;
                            }
                        });
                    }
                    SubtitlesLabModal::DeleteError(err) => {
                        ui.label(theme::title(ui.ctx(), "Couldn't delete model", 20., 20.));
                        ui.add_space(8.);
                        ui.add(egui::Label::new(RichText::new(err).color(col_danger())).wrap());
                        ui.add_space(18.);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if secondary_button(ui, None, "Close", 34.).clicked() {
                                close_modal = true;
                            }
                        });
                    }
                }
            });

        if cancel_download {
            if let Some(SubtitlesLabModal::Downloading {
                cancel, message, ..
            }) = self.subtitles_lab_modal.as_mut()
            {
                cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                *message = "Cancelling...".into();
            }
        } else if let Some(engine) = start_download {
            self.start_subtitles_lab_download(ctx, engine);
        } else if let Some(engine) = confirm_delete {
            match subtitles::delete_engine(engine) {
                Ok(()) => {
                    self.subtitles_lab_modal = None;
                    self.ctrl.lock().mutate_settings(|s| {
                        if engine == SubtitleEngine::CohereNano {
                            s.subtitles_cohere_model = false;
                        } else if engine == SubtitleEngine::TinyAsr && s.subtitles_lite_model {
                            if subtitles::is_engine_installed(SubtitleEngine::Parakeet) {
                                s.subtitles_lite_model = false;
                            }
                        } else if engine == SubtitleEngine::Parakeet && !s.subtitles_lite_model {
                            if subtitles::is_engine_installed(SubtitleEngine::TinyAsr) {
                                s.subtitles_lite_model = true;
                            }
                        }
                    });
                    self.flash(format!("{} subtitle model deleted.", engine.label()));
                }
                Err(err) => {
                    self.subtitles_lab_modal =
                        Some(SubtitlesLabModal::DeleteError(err.to_string()));
                }
            }
        } else if close_modal
            || (dialog.should_close()
                && !matches!(
                    self.subtitles_lab_modal,
                    Some(SubtitlesLabModal::Downloading { .. })
                ))
        {
            self.subtitles_lab_modal = None;
        }
    }

    pub(super) fn ui_phrases_modal(&mut self, ctx: &egui::Context, settings: &Settings) {
        let Some(target) = self.phrase_editor else {
            self.confirm_phrase_reset = false;
            return;
        };
        let screenshot = target == PhraseEditor::Screenshots;
        let (defaults, custom, off, listening) = if screenshot {
            (
                &[config::SCREENSHOT_PHRASE][..],
                &settings.custom_screenshot_phrases,
                &settings.screenshot_phrases_off,
                voice::screenshot_enabled(settings),
            )
        } else {
            (
                CLIP_PHRASES,
                &settings.custom_clip_phrases,
                &settings.phrases_off,
                settings.hype_phrases,
            )
        };
        // The question on top closes first.
        if !self.confirm_phrase_reset && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.phrase_editor = None;
            self.new_phrase_error = None;
            return;
        }

        let mut close_modal = false;
        let mut try_add = false;
        let mut remove_phrase: Option<String> = None;
        let mut toggle_off: Option<(String, bool)> = None;
        let mut reset_defaults = false;

        egui::Modal::new(egui::Id::new("clip_phrases"))

            .frame(theme::dialog_frame(20))
            .show(ctx, |ui| {
                ui.set_width(480.);
                ui.heading(if screenshot { "Screenshot phrases" } else { "Clip phrases" });
                ui.spacing_mut().item_spacing.y = 12.0;
                ui.label(
                    RichText::new(match (screenshot, listening) {
                        (true, true) => "Say any checked word or phrase to take a screenshot.",
                        (true, false) => "Turn on Screenshot phrases in Voice commands to use these.",
                        (false, true) => "Say any checked word or phrase to save a clip.",
                        (false, false) => "Turn on Clip phrases in Voice commands to use these.",
                    })
                        .size(12.5)
                        .color(col_t2()),
                );

                // Add phrase input row
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let input_w = (ui.available_width() - 74.0).max(180.0);
                    let resp = ui.add_sized(
                        Vec2::new(input_w, 30.0),
                        egui::TextEdit::singleline(&mut self.new_phrase_input)
                            .hint_text(RichText::new(if screenshot { "e.g. snap that" } else { "e.g. save that" }).color(col_t3()))
                            .margin(egui::Margin::symmetric(10, 6)),
                    );
                    if resp.changed() {
                        self.new_phrase_error = None;
                    }
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        try_add = true;
                    }
                    if primary_button(ui, None, "Save", 30.0).clicked() {
                        try_add = true;
                    }
                });

                if let Some(err) = &self.new_phrase_error {
                    ui.label(RichText::new(err).size(12.0).color(col_warn()));
                }
                ui.label(
                    RichText::new("Added phrases are experimental. They may be less accurate and use a bit more system resources.")
                        .size(12.0)
                        .color(col_t3()),
                );

                paint_hairline(ui, col_line());

                egui::ScrollArea::vertical().max_height(180.).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.horizontal_wrapped(|ui| {
                        for &p in defaults {
                            let mut on = !off.iter().any(|x| x == p);
                            if check_chip(ui, &format!("\"{}\"", p), &mut on).changed() {
                                toggle_off = Some((p.to_string(), on));
                            }
                        }
                        for p in custom {
                            let mut on = !off.iter().any(|x| x == p);
                            let (toggled, removed) = removable_phrase_chip(ui, p, &mut on);
                            if toggled {
                                toggle_off = Some((p.clone(), on));
                            }
                            if removed {
                                remove_phrase = Some(p.clone());
                            }
                        }
                    });
                });

                ui.add_space(4.0);
                let has_changes = !custom.is_empty() || !off.is_empty();
                ui.horizontal(|ui| {
                    if has_changes
                        && ghost_button(ui, None, "Reset defaults", 30.0, false).clicked()
                    {
                        self.confirm_phrase_reset = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_button(ui, None, "Done", 30.0).clicked() {
                            close_modal = true;
                        }
                    });
                });
            });

        if self.confirm_phrase_reset {
            let mut cancel = false;
            let dialog = egui::Modal::new(egui::Id::new("reset_phrases"))
                .frame(theme::question_frame())
                .show(ctx, |ui| {
                    ui.set_width(360.);
                    ui.label(theme::title(ui.ctx(), "Reset phrases?", 20., 20.));
                    ui.add_space(6.);
                    ui.label(RichText::new(phrase_reset_message(custom.len())).color(col_t2()));
                    ui.add_space(16.);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        reset_defaults = danger_button(ui, None, "Reset", 34.).clicked();
                        cancel = secondary_button(ui, None, "Cancel", 34.).clicked();
                    });
                });
            if reset_defaults || cancel || dialog.should_close() {
                self.confirm_phrase_reset = false;
            }
        }

        if try_add {
            let cleaned = clean_phrase(&self.new_phrase_input);
            if !cleaned.chars().any(|c| c.is_ascii_alphanumeric()) {
                self.new_phrase_error = Some("Enter a word or short phrase first.".to_string());
            } else if let Some(reason) = voice::phrase_conflict(&cleaned, screenshot, settings) {
                self.new_phrase_error = Some(reason.to_owned());
            } else {
                self.ctrl.lock().mutate_settings(|s| {
                    let (custom, off) = target.lists_mut(s);
                    off.retain(|x| x != &cleaned);
                    custom.push(cleaned);
                });
                self.new_phrase_input.clear();
                self.new_phrase_error = None;
            }
        }
        if let Some((phrase, on)) = toggle_off {
            self.ctrl.lock().mutate_settings(|s| {
                let (_, off) = target.lists_mut(s);
                if on {
                    off.retain(|x| x != &phrase);
                } else if !off.contains(&phrase) {
                    off.push(phrase);
                }
            });
        }
        if let Some(phrase) = remove_phrase {
            self.ctrl.lock().mutate_settings(|s| {
                let (custom, off) = target.lists_mut(s);
                custom.retain(|x| x != &phrase);
                off.retain(|x| x != &phrase);
            });
            self.new_phrase_error = None;
        }
        if reset_defaults {
            self.ctrl.lock().mutate_settings(|s| {
                let (custom, off) = target.lists_mut(s);
                custom.clear();
                off.clear();
            });
            self.new_phrase_error = None;
        }
        if close_modal {
            self.phrase_editor = None;
            self.new_phrase_error = None;
        }
    }

    pub(super) fn ui_setup_modal(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
        devices: &crate::core::wasapi::AudioDeviceList,
        telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
    ) {
        if let Some(began) = self.setup_swipe {
            let p = (ctx.input(|i| i.time) - began) / onboarding::SWIPE;
            if p >= 0.5 {
                self.setup_modal = None;
                onboarding::release_guide_art(ctx);
            }
            if p < 1. {
                onboarding::swipe(ctx, p as f32);
                ctx.request_repaint();
            } else {
                self.setup_swipe = None;
            }
        }
        let Some(mut modal) = self.setup_modal.take() else {
            return;
        };
        let t = modal.scene.tick(ctx);
        let screen = ctx.screen_rect();
        let mut keep_open = true;

        let response = egui::Modal::new(egui::Id::new("setup-guide"))
            .backdrop_color(Color32::TRANSPARENT)
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                ui.set_max_size(screen.size());
                modal.scene.background(ui.painter(), screen, t);

                if modal.scene.welcoming() {
                    if modal.scene.welcome(ui, screen, t) {
                        modal.scene.enter(t);
                    }
                } else {
                    // Wide windows keep the words and the card together.
                    let stage = Rect::from_center_size(
                        screen.center(),
                        Vec2::new(screen.width().min(1320.), screen.height().min(860.)),
                    );
                    let card_size = Vec2::new(
                        (stage.width() * 0.54).clamp(500., 620.),
                        (stage.height() - 56.).min(564.),
                    );
                    let card = Rect::from_center_size(
                        Pos2::new(
                            stage.right() - stage.width() * 0.035 - card_size.x / 2.,
                            stage.center().y,
                        ),
                        card_size,
                    );
                    let left = stage.left() + stage.width() * 0.05;
                    let column = Rect::from_min_max(
                        Pos2::new(left, card.top()),
                        Pos2::new(card.left() - 30., card.bottom()),
                    );
                    let (headline, note, mood) = setup_words(modal.step, settings, t);
                    modal.scene.side(
                        ui,
                        screen,
                        column,
                        t,
                        [&headline.0, &headline.1],
                        note,
                        mood,
                    );
                    keep_open =
                        self.setup_card(ui, card, &mut modal, settings, devices, telemetry, t);
                }
                if let Some(cue) = modal.scene.poke(ui, t) {
                    sounds::play_chime(settings.sound_volume, &settings.sound_device, cue);
                }
                if !modal.first_run {
                    let corner = Rect::from_min_size(
                        Pos2::new(screen.right() - 44., screen.top() + 10.),
                        Vec2::splat(32.),
                    );
                    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(corner));
                    if theme::close_button(
                        &mut ui,
                        32.,
                        "Close setup",
                        Color32::from_rgb(0xE8, 0xDD, 0xD8),
                    )
                    .clicked()
                    {
                        keep_open = false;
                    }
                }
            });

        if !modal.first_run && response.should_close() {
            keep_open = false;
        }
        if keep_open {
            self.setup_modal = Some(modal);
        }
    }

    /// The settings half of the guide. Returns false once the guide should close.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn setup_card(
        &mut self,
        ui: &mut egui::Ui,
        card: Rect,
        modal: &mut SetupModal,
        settings: &Settings,
        devices: &crate::core::wasapi::AudioDeviceList,
        telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
        t: f32,
    ) -> bool {
        let arrived = modal.scene.card(t);
        let card = card.translate(Vec2::new((1. - arrived) * card.width() * 0.9, 0.));
        let mut ui =
            ui.new_child(egui::UiBuilder::new().max_rect(card.shrink2(Vec2::new(26., 22.))));
        ui.set_opacity(arrived);
        ui.painter().add(
            egui::Shadow {
                offset: [0, 18],
                blur: 60,
                spread: 4,
                color: Color32::from_black_alpha(150),
            }
            .as_shape(card, 20),
        );
        ui.painter().rect(
            card,
            20,
            col_card(),
            Stroke::new(1.0_f32, col_line2()),
            StrokeKind::Inside,
        );

        let before = modal.step;
        let labels = ["Clips", "Audio", "Sounds", "Voice", "Behavior", "Ready"];
        if let Some(step) = onboarding::progress(
            &mut ui,
            &labels,
            modal.step as usize,
            modal.furthest as usize,
        ) {
            modal.step = step as u8;
            modal.editing = false;
        }
        ui.add_space(12.);

        let footer = 58.;
        let content = ui.available_rect_before_wrap();
        let content = content.with_max_y(content.bottom() - footer);
        let (shift, shown) = modal.scene.slide(t);
        let mut body =
            ui.new_child(egui::UiBuilder::new().max_rect(content.translate(Vec2::new(shift, 0.))));
        body.multiply_opacity(shown);
        body.shrink_clip_rect(content.expand2(Vec2::new(24., 0.)));
        let (edit_step, audio_sources_available) = egui::ScrollArea::vertical()
            .id_salt(("setup_step", modal.step))
            .auto_shrink(false)
            .show(&mut body, |ui| {
                ui.spacing_mut().item_spacing.y = 2.;
                self.setup_step(ui, modal, settings, devices, telemetry, t)
            })
            .inner;

        let mut open = true;
        let bar = Rect::from_min_max(
            Pos2::new(content.left(), content.bottom() + 14.),
            Pos2::new(content.right(), content.bottom() + footer),
        );
        let mut ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(bar)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        let next = match modal.step {
            5 => "Start clipping",
            _ if modal.editing => "Back to summary",
            _ => "Next",
        };
        let can_advance = modal.step != 1 || settings.use_video_mode() || audio_sources_available;
        let clicked = ui
            .add_enabled_ui(can_advance, |ui| {
                onboarding::big_button(
                    ui,
                    next,
                    Vec2::new(if next == "Next" { 118. } else { 178. }, 42.),
                )
                .clicked()
            })
            .inner;
        if clicked && self.setup_swipe.is_none() {
            if modal.step == 5 {
                self.ctrl.lock().complete_setup();
                if modal.scene.still() {
                    open = false;
                } else {
                    self.setup_swipe = Some(ui.input(|i| i.time));
                }
            } else {
                modal.step = if modal.editing { 5 } else { modal.step + 1 };
                modal.editing = false;
            }
        }
        if modal.step > 0 && ghost_button(&mut ui, None, "Back", 42., false).clicked() {
            modal.editing = false;
            modal.step -= 1;
        }
        if let Some(step) = edit_step {
            modal.step = step;
            modal.editing = true;
        }
        modal.furthest = modal.furthest.max(modal.step);
        if modal.step != before {
            modal.scene.step_to(t, modal.step > before);
        }
        open
    }

    /// One page of settings. Returns a page to edit, and whether there is anything to record from.
    pub(super) fn setup_step(
        &mut self,
        ui: &mut egui::Ui,
        modal: &SetupModal,
        settings: &Settings,
        devices: &crate::core::wasapi::AudioDeviceList,
        telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
        t: f32,
    ) -> (Option<u8>, bool) {
        let hint = meter_hint(self.ctrl.lock().status());
        let mut audio_sources_available = settings.listen_mic
            || if settings.uses_app_audio_capture() {
                settings.has_pc_audio_sources()
            } else {
                connected_outputs(
                    settings.outputs.as_deref().unwrap_or_default(),
                    &devices.speakers,
                ) > 0
            };
        let startup_enabled = winutil::startup_enabled();
        let mut edit_step = None;
        match modal.step {
            0 => {
                onboarding::clip_preview(
                    ui,
                    settings.audio_clip_length,
                    settings.audio_clip_forward,
                    t,
                );
                ui.add_space(8.);
                let mut back_len = settings.audio_clip_length;
                let mut forward_len = settings.audio_clip_forward;
                setting_row(ui, "Before the moment", None, false, false, |ui| {
                    if clip_length_control(ui, &mut back_len, 5..=MAX_LOOKBACK_SECS, 30) {
                        self.ctrl
                            .lock()
                            .mutate_settings(|s| s.audio_clip_length = back_len);
                    }
                });
                setting_row(
                    ui,
                    "After the moment",
                    Some(&format!(
                        "Up to {} per clip",
                        clip_length_label(setup_total_clip_duration(back_len, forward_len))
                    )),
                    false,
                    false,
                    |ui| {
                        if clip_length_control(ui, &mut forward_len, 0..=60, 10) {
                            self.ctrl
                                .lock()
                                .mutate_settings(|s| s.audio_clip_forward = forward_len);
                        }
                    },
                );
                self.cleanup_setting(ui, settings);

                if settings.use_video_mode() {
                    let mut quality = quality_preset(settings.video_bitrate_mbps);
                    let options = setup_quality_options(quality);
                    if version::LOCAL_TEST {
                        static FIRST_VIEW: std::sync::Once = std::sync::Once::new();
                        FIRST_VIEW.call_once(|| log::info!("Setup guide opened on Clips with video quality options: {options:?}"));
                    }
                    setting_row(
                        ui,
                        "Video quality",
                        Some("Higher quality uses more storage."),
                        false,
                        false,
                        |ui| {
                            if choice(ui, "setup_quality", &mut quality, options) {
                                self.ctrl
                                    .lock()
                                    .mutate_settings(|s| s.video_bitrate_mbps = quality);
                            }
                        },
                    );

                    let monitors = winutil::enumerate_monitors();
                    let refresh_hz = monitors
                        .iter()
                        .find(|m| {
                            m.matches_capture(settings.video_monitor, &settings.video_display_id)
                        })
                        .or_else(|| monitors.first())
                        .map_or(60, |m| m.refresh_hz);
                    let (mut fps_now, fps_options, fps_hint) =
                        frame_rate_choices(settings.video_fps, refresh_hz);
                    setting_row(ui, "Frame rate", Some(&fps_hint), false, false, |ui| {
                        if choice(ui, "setup_fps", &mut fps_now, &fps_options) {
                            self.ctrl.lock().mutate_settings(|s| s.video_fps = fps_now);
                        }
                    });
                }
            }
            1 => {
                let mut mic_enabled = settings.listen_mic;
                setting_row(
                    ui,
                    "Your microphone",
                    Some("Records your voice."),
                    false,
                    true,
                    |ui| {
                        if toggle_switch(ui, &mut mic_enabled).changed() {
                            self.ctrl.lock().mutate_settings(|s| {
                                s.listen_mic = mic_enabled;
                            });
                        }
                    },
                );
                if mic_enabled {
                    let mic_label = if settings.mic_device.is_empty() {
                        "Windows default".to_string()
                    } else {
                        settings.mic_device.clone()
                    };
                    setting_row(ui, "Microphone device", None, true, true, |ui| {
                        combo_box(
                            ui,
                            "setup_mic_device",
                            SETUP_DEVICE_WIDTH,
                            &mic_label,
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
                                        .selectable_label(settings.mic_device == *mic, mic)
                                        .clicked()
                                    {
                                        let name = mic.clone();
                                        self.ctrl.lock().mutate_settings(|s| {
                                            s.mic_device = name;
                                        });
                                    }
                                }
                            },
                        );
                    });
                    let mic_level = telemetry
                        .get(&SourceKey::mic(settings.mic_device.clone()))
                        .map(|source| loudness_meter(source.volume))
                        .unwrap_or(0.0);
                    setting_row(
                        ui,
                        "Mic level",
                        if modal.first_run {
                            Some("Microphone starts after setup.")
                        } else {
                            hint.or(Some("Speak to check your microphone."))
                        },
                        true,
                        true,
                        |ui| mini_level_meter(ui, mic_level, 130.0),
                    );
                }

                let mut selected_outputs = settings.outputs.clone().unwrap_or_default();
                let outputs = output_choices(&devices.speakers, &selected_outputs);
                let label = match selected_outputs.as_slice() {
                    [] => "Off".to_owned(),
                    [one] => one.clone(),
                    many => format!("{} devices", many.len()),
                };
                setting_row(
                    ui,
                    "PC / game audio",
                    Some("Where you hear games and voice chat."),
                    false,
                    true,
                    |ui| {
                        let opened = multi_combo_box(
                            ui,
                            "setup_outputs",
                            SETUP_DEVICE_WIDTH,
                            &label,
                            |ui| {
                                if outputs.is_empty() {
                                    ui.label(
                                        RichText::new("No output devices found.").color(col_t3()),
                                    );
                                }
                                for name in &outputs {
                                    let on = selected_outputs.contains(name);
                                    let shown = if devices.speakers.contains(name) {
                                        name.clone()
                                    } else {
                                        format!("Disconnected · {name}")
                                    };
                                    if tick_item(ui, &shown, on) {
                                        if on {
                                            selected_outputs.retain(|item| item != name);
                                        } else {
                                            selected_outputs.push(name.clone());
                                        }
                                        self.ctrl.lock().mutate_settings(|s| {
                                            s.audio_capture_mode = "all".to_string();
                                            s.outputs = Some(selected_outputs.clone());
                                        });
                                    }
                                }
                            },
                        );
                        if opened {
                            // Picks up headphones plugged in while the guide is open.
                            self.ctrl.lock().engine.refresh_devices();
                        }
                    },
                );
                if connected_outputs(&selected_outputs, &devices.speakers) > 0 {
                    let level = selected_outputs
                        .iter()
                        .filter_map(|name| telemetry.get(&SourceKey::out(name.clone())))
                        .map(|source| loudness_meter(source.volume))
                        .fold(0., f32::max);
                    let note = if modal.first_run {
                        "PC audio starts after setup."
                    } else {
                        hint.unwrap_or("Play something to check your PC audio.")
                    };
                    setting_row(ui, "PC level", Some(note), true, true, |ui| {
                        mini_level_meter(ui, level, 130.)
                    });
                }
                audio_sources_available = mic_enabled
                    || if settings.uses_app_audio_capture() {
                        settings.has_pc_audio_sources()
                    } else {
                        connected_outputs(&selected_outputs, &devices.speakers) > 0
                    };
                if !audio_sources_available {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new("Choose a microphone or a connected output to record audio.")
                            .size(11.5)
                            .color(col_warn()),
                    );
                }
            }
            2 => {
                ui.spacing_mut().item_spacing.y = 7.;
                for (index, sound) in SOUNDS.iter().enumerate() {
                    let enabled = settings.defaults.sound_detection_enabled
                        && settings
                            .defaults
                            .triggers
                            .iter()
                            .any(|trigger| trigger == sound.key);
                    if onboarding::sound_card(ui, sound.name, sound.hint, enabled, index, t) {
                        let key = sound.key.to_string();
                        self.ctrl.lock().mutate_settings(|s| {
                            if !s.defaults.sound_detection_enabled {
                                s.defaults.triggers.clear();
                            }
                            if enabled {
                                s.defaults.triggers.retain(|item| item != &key);
                            } else if !s.defaults.triggers.contains(&key) {
                                s.defaults.triggers.push(key);
                            }
                            s.defaults.sound_detection_enabled = !s.defaults.triggers.is_empty();
                        });
                    }
                }
                ui.label(
                    RichText::new(
                        "You can adjust sensitivity or customize these per game later in Detection.",
                    )
                    .size(11.5)
                    .color(col_t3()),
                );
            }
            3 => {
                onboarding::phrases(ui, &["“Clip that”", "“Clip it”", "“Save a clip”"], t);
                ui.label(
                    RichText::new(
                        "Works offline on this PC. You can customize phrases in Voice commands.",
                    )
                    .color(col_t2()),
                );
                ui.add_space(14.);

                let voice_available = voice::available();
                let voice_enabled = settings.listen_mic && voice_available;
                let mut clip_phrases = settings.hype_phrases;
                setting_row(
                    ui,
                    "Listen for clip phrases",
                    Some("Say a selected phrase to save hands-free."),
                    false,
                    true,
                    |ui| {
                        let changed = ui
                            .add_enabled_ui(voice_enabled, |ui| {
                                toggle_switch(ui, &mut clip_phrases).changed()
                            })
                            .inner;
                        if changed {
                            self.ctrl.lock().mutate_settings(|s| {
                                s.hype_phrases = clip_phrases;
                            });
                        }
                    },
                );
                let mut voice_cancel = settings.voice_cancel;
                setting_row(
                    ui,
                    "Say “don’t clip” to cancel",
                    Some("Cancel a sound-triggered clip during its countdown."),
                    false,
                    false,
                    |ui| {
                        let changed = ui
                            .add_enabled_ui(voice_enabled, |ui| {
                                toggle_switch(ui, &mut voice_cancel).changed()
                            })
                            .inner;
                        if changed {
                            self.ctrl.lock().mutate_settings(|s| {
                                s.voice_cancel = voice_cancel;
                            });
                        }
                    },
                );
                if !settings.listen_mic {
                    text_button_row(ui, 26., |ui| {
                        ui.label(
                            RichText::new("Voice commands need your microphone.")
                                .size(11.5)
                                .color(col_t3()),
                        );
                        if secondary_button(ui, None, "Turn mic on", 26.0).clicked() {
                            self.ctrl.lock().mutate_settings(|s| s.listen_mic = true);
                        }
                    });
                }
                if !voice_available {
                    ui.label(
                        RichText::new("Speech model unavailable on this device.")
                            .size(11.5)
                            .color(col_t3()),
                    );
                }
            }
            4 => {
                let card_width = (ui.available_width() - 8.0) * 0.5;
                let mut auto_save = settings.auto_clip;
                ui.horizontal(|ui| {
                    if setup_choice_card(
                        ui,
                        card_width,
                        "Ask me first",
                        "Show a popup for sound triggers",
                        !auto_save,
                    ) {
                        auto_save = false;
                        self.ctrl.lock().mutate_settings(|s| s.auto_clip = false);
                    }
                    if setup_choice_card(
                        ui,
                        card_width,
                        "Auto-save",
                        "Save sound triggers automatically",
                        auto_save,
                    ) {
                        auto_save = true;
                        self.ctrl.lock().mutate_settings(|s| s.auto_clip = true);
                    }
                });
                if settings.hype_phrases {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Voice clip phrases save immediately. “Ask me first” only applies to sound triggers.",
                        )
                        .size(11.5)
                        .color(col_acc2()),
                    );
                }

                ui.add_space(14.0);
                let mut game_only = settings.game_only;
                ui.horizontal(|ui| {
                    if setup_choice_card(
                        ui,
                        card_width,
                        "Games and desktop",
                        "Listen in games and outside them",
                        !game_only,
                    ) {
                        game_only = false;
                        self.ctrl.lock().mutate_settings(|s| s.game_only = false);
                    }
                    if setup_choice_card(
                        ui,
                        card_width,
                        "Game in front only",
                        "Pause when you switch away",
                        game_only,
                    ) {
                        game_only = true;
                        self.ctrl.lock().mutate_settings(|s| s.game_only = true);
                    }
                });
                ui.add_space(14.0);
                let mut starts_with_windows = startup_enabled;
                setting_row(
                    ui,
                    "Start with Windows",
                    Some("Open quietly in the background when you sign in."),
                    false,
                    false,
                    |ui| {
                        if toggle_switch(ui, &mut starts_with_windows).changed() {
                            winutil::set_startup(starts_with_windows);
                        }
                    },
                );
                self.appearance_picker(ui, settings);
            }
            _ => {
                let recording = if settings.use_video_mode() {
                    match VideoCodec::from_setting(&settings.video_format) {
                        VideoCodec::H264 => "Screen video (.mp4)",
                        VideoCodec::Av1 => "Screen video (AV1 · .mp4)",
                        VideoCodec::Hevc => "Screen video (HEVC · .mp4)",
                    }
                } else {
                    match AudioFormat::from_setting(&settings.audio_format) {
                        AudioFormat::M4a => "Audio only (.m4a)",
                        AudioFormat::Flac => "Audio only (.flac)",
                        AudioFormat::Wav => "Audio only (.wav)",
                    }
                };
                let monitor_summary = if settings.use_video_mode() {
                    let monitors = winutil::enumerate_monitors();
                    let selected = monitors.iter().find(|monitor| {
                        monitor.matches_capture(settings.video_monitor, &settings.video_display_id)
                    });
                    let display = selected
                        .filter(|_| monitors.len() > 1)
                        .map(|monitor| format!(" · {}", monitor.display_label()))
                        .unwrap_or_else(|| {
                            if selected.is_none() {
                                " · Display disconnected".to_string()
                            } else {
                                String::new()
                            }
                        });
                    let fps = config::capture_fps(
                        settings.video_fps,
                        selected
                            .or_else(|| monitors.first())
                            .map_or(60, |m| m.refresh_hz),
                    );
                    format!("{display} · {fps} fps")
                } else {
                    String::new()
                };
                let recording_summary = format!(
                    "{}{} · {} before + {}s after",
                    recording,
                    monitor_summary,
                    clip_length_label(settings.audio_clip_length),
                    settings.audio_clip_forward
                );
                setting_row(
                    ui,
                    "Recording",
                    Some(&recording_summary),
                    false,
                    true,
                    |ui| {
                        if secondary_button(ui, None, "Edit", 28.0).clicked() {
                            edit_step = Some(0);
                        }
                    },
                );

                let mic_summary = if settings.listen_mic {
                    if settings.mic_device.is_empty() {
                        "Microphone (Windows default)".to_string()
                    } else {
                        format!("Microphone ({})", settings.mic_device)
                    }
                } else {
                    "Microphone off".to_string()
                };
                let audio_summary = if settings.uses_app_audio_capture() {
                    let mut parts = Vec::new();
                    if settings.capture_active_game_audio {
                        parts.push("active game".to_string());
                    }
                    if !settings.audio_apps.is_empty() {
                        let n = settings.audio_apps.len();
                        parts.push(format!("{n} app{}", if n == 1 { "" } else { "s" }));
                    }
                    if parts.is_empty() {
                        format!("{mic_summary} · no PC apps")
                    } else {
                        format!("{mic_summary} · {}", parts.join(" + "))
                    }
                } else {
                    let output_count = connected_outputs(
                        settings.outputs.as_deref().unwrap_or_default(),
                        &devices.speakers,
                    );
                    format!(
                        "{} · {} PC output{}",
                        mic_summary,
                        output_count,
                        if output_count == 1 { "" } else { "s" }
                    )
                };
                setting_row(ui, "Audio", Some(&audio_summary), false, true, |ui| {
                    if secondary_button(ui, None, "Edit", 28.0).clicked() {
                        edit_step = Some(1);
                    }
                });

                let mut trigger_names: Vec<String> = Vec::new();
                if settings.defaults.sound_detection_enabled {
                    for sound in SOUNDS {
                        if settings
                            .defaults
                            .triggers
                            .iter()
                            .any(|trigger| trigger == sound.key)
                        {
                            trigger_names.push(sound.name.to_string());
                        }
                    }
                }

                let trigger_summary = if trigger_names.is_empty() {
                    "No sound triggers".to_string()
                } else {
                    trigger_names.join(" · ")
                };
                setting_row(ui, "Triggers", Some(&trigger_summary), false, true, |ui| {
                    if secondary_button(ui, None, "Edit", 28.0).clicked() {
                        edit_step = Some(2);
                    }
                });
                let voice_summary = voice_summary(settings, voice::available());

                setting_row(
                    ui,
                    "Voice commands",
                    Some(voice_summary),
                    false,
                    false,
                    |ui| {
                        if secondary_button(ui, None, "Edit", 28.).clicked() {
                            edit_step = Some(3);
                        }
                    },
                );
                let behavior_summary = format!(
                    "{} · {} · {}",
                    if settings.auto_clip {
                        "Auto-save"
                    } else {
                        "Ask first"
                    },
                    if settings.game_only {
                        "Game in front only"
                    } else {
                        "Games and desktop"
                    },
                    if startup_enabled {
                        "Starts with Windows"
                    } else {
                        "Doesn’t start with Windows"
                    }
                );
                setting_row(ui, "Behavior", Some(&behavior_summary), false, true, |ui| {
                    if secondary_button(ui, None, "Edit", 28.0).clicked() {
                        edit_step = Some(4);
                    }
                });

                ui.add_space(6.);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.;
                    onboarding::keycap(ui, &hotkey_label(&settings.hotkey), 32.);
                    ui.label(
                        RichText::new("saves a clip anytime.")
                            .size(13.5)
                            .color(col_t1()),
                    );
                });
                ui.label(
                    RichText::new(
                        if settings.use_video_mode() && settings.long_buffer_on_drive {
                            "After you click Start clipping, Clip it! keeps recording your screen and the audio you chose, until you pause or quit. Only clips you save are kept. It stays in the system tray when you close this window. Run this guide again from General settings anytime."
                        } else if settings.use_video_mode() {
                            "After you click Start clipping, Clip it! keeps recording your screen and the audio you chose in memory, until you pause or quit. Only clips you save are kept. It stays in the system tray when you close this window. Run this guide again from General settings anytime."
                        } else {
                            "After you click Start clipping, Clip it! keeps recording the audio you chose in memory, until you pause or quit. Only clips you save are kept. It stays in the system tray when you close this window. Run this guide again from General settings anytime."
                        },
                    )
                    .size(11.5)
                    .color(col_t3()),
                );
            }
        }
        (edit_step, audio_sources_available)
    }

    pub(super) fn ui_call_calibration(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        key: Option<&str>,
    ) {
        let engine = Arc::clone(&self.ctrl.lock().engine);
        let mut session = engine.calibration.lock();
        if let Some(sample) = session.as_ref() {
            let remaining = sample.remaining();
            if !remaining.is_zero() {
                let secs = remaining.as_secs_f64().ceil() as u64;
                let title = format!(
                    "Calibrating {} · {}:{:02} left",
                    profile_label(sample.target()),
                    secs / 60,
                    secs % 60
                );
                let received = sample.has_scores();
                drop(session);
                let hint =
                    if engine.is_gated() || !settings.running || !settings.has_active_triggers() {
                        "No active detection. Resume listening or cancel and try again."
                    } else if !received && secs < 285 {
                        "No audio detected yet. Check the inputs for this profile."
                    } else {
                        "Talk and play normally. Sound alerts and auto-clips are paused."
                    };
                let mut cancel = false;
                setting_row(ui, &title, Some(hint), false, false, |ui| {
                    cancel = secondary_button(ui, None, "Cancel", 28.0).clicked();
                });
                let progress = 1.0 - remaining.as_secs_f32() / CALL_TIME.as_secs_f32();
                mini_level_meter(ui, progress, ui.available_width());
                if cancel {
                    *engine.calibration.lock() = None;
                }
                return;
            }
            let done = session.take().unwrap();
            drop(session);
            self.calibration_report = Some(done.finish());
        } else {
            drop(session);
        }

        if let Some(report) = &self.calibration_report {
            let valid = report.still_matches(settings);
            let data = report.rows.iter().any(|row| row.observed);
            let changes = report.rows.iter().any(|row| row.suggested > row.current);
            let title = format!(
                "5-minute call · {}",
                profile_label(report.target.as_deref())
            );
            let hint = if !valid {
                "This profile changed. Start a new sample to update it."
            } else if !data {
                "No audio detected. Check your inputs and try again."
            } else if changes {
                "Higher thresholds reduce routine triggers. Review before applying."
            } else if report.rows.iter().any(|row| row.moments >= 4) {
                "Frequent matches stayed strong. Try limiting the sound to your mic."
            } else {
                "Only occasional matches. Keep your current thresholds."
            };
            let mut apply = false;
            let mut discard = false;
            setting_row(ui, &title, Some(hint), false, true, |ui| {
                discard = theme::close_button(ui, 28., "Close report", col_t1()).clicked();
                if changes && valid {
                    apply = primary_button(ui, None, "Apply", 28.0).clicked();
                }
            });
            if data {
                for row in &report.rows {
                    let summary = if row.observed {
                        call_summary(row.moments)
                    } else {
                        "No audio from selected inputs".into()
                    };
                    setting_row(
                        ui,
                        sound_names(&row.sound).0,
                        Some(&summary),
                        true,
                        false,
                        |ui| {
                            let label = if row.suggested > row.current {
                                format!(
                                    "{:.0}% → {:.0}% · {} after",
                                    row.current * 100.0,
                                    row.suggested * 100.0,
                                    call_summary_short(row.remaining)
                                )
                            } else {
                                format!("{:.0}% · unchanged", row.current * 100.0)
                            };
                            ui.label(RichText::new(label).color(col_t2()).size(12.0));
                        },
                    );
                }
                ui.label(RichText::new("Estimated sound matches before popup cooldown. Simultaneous inputs count once.").color(col_t3()).size(11.5));
            }
            if apply {
                self.ctrl.lock().mutate_settings(|s| report.apply(s));
                self.flash("Applied call calibration.");
            }
            if apply || discard {
                self.calibration_report = None;
            }
            paint_hairline(ui, col_line());
            return;
        }

        let sources = engine.wanted();
        let has_input = settings.triggers_for(key).any(|sound| {
            sources
                .iter()
                .any(|src| settings.profile(key).listens_to(sound, &src.source_id()))
        });
        let unavailable = if !settings.running || engine.is_gated() {
            Some("Resume detection before calibration.")
        } else if !settings.has_active_triggers() || settings.triggers_for(key).next().is_none() {
            Some("Enable sounds in the active and selected profiles first.")
        } else if !has_input {
            Some("Select an audio input for this profile before starting.")
        } else {
            None
        };
        setting_row(
            ui,
            "5-minute call calibration",
            Some(unavailable.unwrap_or("Find sounds that trigger too often during a normal call.")),
            false,
            false,
            |ui| {
                if ui
                    .add_enabled_ui(unavailable.is_none(), |ui| {
                        secondary_button(ui, None, "Start", 28.0).clicked()
                    })
                    .inner
                {
                    *engine.calibration.lock() = Some(CallSample::new(settings, key));
                }
            },
        );
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new("Sound alerts and auto-clips pause during the sample. Calibration saves no audio.").size(11.5).color(col_t3()));
        });
        ui.add_space(6.0);
        paint_hairline(ui, col_line());
    }

    pub(super) fn ui_block_exceptions_modal(&mut self, ctx: &egui::Context, settings: &Settings) {
        if !self.block_exceptions_open {
            return;
        }
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut remove_exe: Option<String> = None;
        let recent_blocks = self.ctrl.lock().recent_capture_blocks();
        let mut add_app: Option<(String, String)> = None;
        let mut browse = false;

        let modal = egui::Modal::new(egui::Id::new("block_exceptions_modal"))
            .frame(theme::dialog_frame(20))
            .show(ctx, |ui| {
                ui.set_width(470.);
                ui.spacing_mut().item_spacing.y = 0.;

                ui.label(theme::title(ui.ctx(), "Capture-block exceptions", 18., 18.));
                ui.add_space(6.);
                ui.label(
                    RichText::new(
                        "Ignored apps keep recording even if they hide a window from capture. Streaming services like Netflix still pause Clip it!.",
                    )
                    .size(12.5)
                    .color(col_t2()),
                );
                ui.add_space(14.);

                let ignored_label = if settings.ignored_block_apps.is_empty() {
                    "Ignored".to_string()
                } else {
                    format!("Ignored ({})", settings.ignored_block_apps.len())
                };
                let recent_label = if recent_blocks.is_empty() {
                    "Recent blocks".to_string()
                } else {
                    format!("Recent blocks ({})", recent_blocks.len())
                };
                let prev_tab = self.block_exceptions_tab;
                theme::segmented(
                    ui,
                    &mut self.block_exceptions_tab,
                    &[
                        (BlockExceptionsTab::Ignored, ignored_label.as_str()),
                        (BlockExceptionsTab::Recent, recent_label.as_str()),
                        (BlockExceptionsTab::Running, "Running apps"),
                    ],
                );
                if self.block_exceptions_tab == BlockExceptionsTab::Running
                    && prev_tab != BlockExceptionsTab::Running
                {
                    self.block_exceptions_apps = winutil::running_apps();
                }

                ui.add_space(12.);

                let compact_row = |ui: &mut egui::Ui,
                                   divider: bool,
                                   left: &mut dyn FnMut(&mut egui::Ui),
                                   right: &mut dyn FnMut(&mut egui::Ui)| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let max_left_w = (ui.available_width() - 96.).max(200.);
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.set_max_width(max_left_w);
                                    ui.spacing_mut().item_spacing.y = 2.;
                                    left(ui);
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        right(ui);
                                    },
                                );
                            });
                        });
                    if divider {
                        let rect = ui.available_rect_before_wrap();
                        let y = rect.top();
                        ui.painter().line_segment(
                            [
                                Pos2::new(rect.left() + 10., y),
                                Pos2::new(rect.right() - 10., y),
                            ],
                            Stroke::new(1.0_f32, col_line()),
                        );
                    }
                };

                // Single clean recessed list container for whichever tab is active.
                egui::Frame::new()
                    .fill(col_sub_bg())
                    .stroke(Stroke::new(1.0_f32, col_line()))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt(("block_exceptions_scroll", self.block_exceptions_tab as u8))
                            .max_height(230.)
                            .auto_shrink([false, true])
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                            )
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 0.;
                                match self.block_exceptions_tab {
                                    BlockExceptionsTab::Ignored => {
                                        if settings.ignored_block_apps.is_empty() {
                                            egui::Frame::new()
                                                .inner_margin(egui::Margin::symmetric(12, 18))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new("No apps ignored yet.")
                                                            .size(12.5)
                                                            .color(col_t3()),
                                                    );
                                                });
                                        } else {
                                            let total = settings.ignored_block_apps.len();
                                            for (idx, app) in
                                                settings.ignored_block_apps.iter().enumerate()
                                            {
                                                compact_row(
                                                    ui,
                                                    idx + 1 < total,
                                                    &mut |ui| {
                                                        ui.label(
                                                            RichText::new(&app.name)
                                                                .size(13.0)
                                                                .strong()
                                                                .color(col_t1()),
                                                        );
                                                        ui.label(
                                                            RichText::new(&app.exe)
                                                                .size(11.5)
                                                                .color(col_t3()),
                                                        );
                                                    },
                                                    &mut |ui| {
                                                        if ghost_button(
                                                            ui, None, "Remove", 26.0, false,
                                                        )
                                                        .clicked()
                                                        {
                                                            remove_exe = Some(app.exe.clone());
                                                        }
                                                    },
                                                );
                                            }
                                        }
                                    }
                                    BlockExceptionsTab::Recent => {
                                        if recent_blocks.is_empty() {
                                            egui::Frame::new()
                                                .inner_margin(egui::Margin::symmetric(12, 18))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new(
                                                            "No apps have blocked recording since Clip it! started.",
                                                        )
                                                        .size(12.5)
                                                        .color(col_t3()),
                                                    );
                                                });
                                        } else {
                                            let total = recent_blocks.len();
                                            for (idx, entry) in recent_blocks.iter().enumerate() {
                                                let secs = entry.last_seen.elapsed().as_secs();
                                                let ago = if secs < 60 {
                                                    "Just now".to_string()
                                                } else if secs < 3600 {
                                                    format!("{}m ago", secs / 60)
                                                } else {
                                                    format!("{}h ago", secs / 3600)
                                                };
                                                let already_ignored = !entry.exe.is_empty()
                                                    && settings.ignored_block_apps.iter().any(
                                                        |ig| ig.exe.eq_ignore_ascii_case(&entry.exe),
                                                    );
                                                let max_text_w = if entry.ignorable {
                                                    (ui.available_width() - 96.).max(220.)
                                                } else {
                                                    (ui.available_width() - 24.).max(260.)
                                                };
                                                compact_row(
                                                    ui,
                                                    idx + 1 < total,
                                                    &mut |ui| {
                                                        ui.set_max_width(max_text_w);
                                                        ui.horizontal_wrapped(|ui| {
                                                            ui.spacing_mut().item_spacing.x = 6.;
                                                            ui.label(
                                                                RichText::new(&entry.name)
                                                                    .size(13.0)
                                                                    .strong()
                                                                    .color(col_t1()),
                                                            );
                                                            ui.label(
                                                                RichText::new(format!("· {ago}"))
                                                                    .size(11.5)
                                                                    .color(col_t3()),
                                                            );
                                                        });
                                                        ui.label(
                                                            RichText::new(&entry.reason)
                                                                .size(12.0)
                                                                .color(col_t2()),
                                                        );
                                                        if !entry.exe.is_empty() {
                                                            ui.label(
                                                                RichText::new(&entry.exe)
                                                                    .size(11.0)
                                                                    .color(col_t3()),
                                                            );
                                                        }
                                                    },
                                                    &mut |ui| {
                                                        if entry.ignorable {
                                                            if already_ignored {
                                                                ui.label(
                                                                    RichText::new("Ignored")
                                                                        .size(12.0)
                                                                        .color(col_t3()),
                                                                );
                                                            } else if secondary_button(
                                                                ui, None, "Ignore", 26.0,
                                                            )
                                                            .clicked()
                                                            {
                                                                add_app = Some((
                                                                    entry.exe.clone(),
                                                                    entry.name.clone(),
                                                                ));
                                                            }
                                                        }
                                                    },
                                                );
                                            }
                                        }
                                    }
                                    BlockExceptionsTab::Running => {
                                        let available: Vec<&winutil::AppWindow> = self
                                            .block_exceptions_apps
                                            .iter()
                                            .filter(|a| {
                                                let lower = a.exe.to_lowercase();
                                                lower != "clip-it.exe"
                                                    && !lower.starts_with("clip-it-dev")
                                                    && !lower.starts_with("clip-it-preview")
                                                    && !settings.ignored_block_apps.iter().any(|ig| {
                                                        ig.exe.eq_ignore_ascii_case(&a.exe)
                                                    })
                                            })
                                            .collect();
                                        if available.is_empty() {
                                            egui::Frame::new()
                                                .inner_margin(egui::Margin::symmetric(12, 18))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new("No other open apps to add.")
                                                            .size(12.5)
                                                            .color(col_t3()),
                                                    );
                                                });
                                        } else {
                                            let total = available.len();
                                            for (idx, app) in available.iter().enumerate() {
                                                let name = app.game_name();
                                                compact_row(
                                                    ui,
                                                    idx + 1 < total,
                                                    &mut |ui| {
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(&name)
                                                                    .size(13.0)
                                                                    .strong()
                                                                    .color(col_t1()),
                                                            )
                                                            .truncate(),
                                                        );
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(&app.exe)
                                                                    .size(11.5)
                                                                    .color(col_t3()),
                                                            )
                                                            .truncate(),
                                                        );
                                                    },
                                                    &mut |ui| {
                                                        if secondary_button(
                                                            ui,
                                                            Some(Icon::Plus),
                                                            "Add",
                                                            26.0,
                                                        )
                                                        .clicked()
                                                        {
                                                            add_app =
                                                                Some((app.exe.clone(), name.clone()));
                                                        }
                                                    },
                                                );
                                            }
                                        }
                                    }
                                }
                            });
                    });

                ui.add_space(14.);

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.;
                    if secondary_button(ui, Some(Icon::Folder), "Browse…", 30.0).clicked() {
                        browse = true;
                    }
                    if self.block_exceptions_tab == BlockExceptionsTab::Running
                        && ghost_button(ui, None, "Refresh", 30.0, false).clicked()
                    {
                        self.block_exceptions_apps = winutil::running_apps();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_button(ui, None, "Done", 30.0).clicked() {
                            close = true;
                        }
                    });
                });
            });

        if browse {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Executables", &["exe"])
                .pick_file()
            {
                if let Some(file) = path.file_name() {
                    let exe = file.to_string_lossy().to_lowercase();
                    let is_self = exe == "clip-it.exe"
                        || exe.starts_with("clip-it-dev")
                        || exe.starts_with("clip-it-preview")
                        || std::env::current_exe()
                            .ok()
                            .and_then(|p| p.file_name().map(|f| f.to_string_lossy().to_lowercase()))
                            .is_some_and(|me| me == exe);
                    if winutil::SYSTEM_EXES.contains(&exe.as_str()) || is_self {
                        self.flash("Choose an app instead of a Windows system app or Clip it!.");
                    } else {
                        let name = winutil::game_display_name(&path.to_string_lossy());
                        add_app = Some((exe, name));
                    }
                }
            }
        }
        if let Some((exe, name)) = add_app {
            self.ctrl.lock().ignore_blocked_app(&exe, &name);
            if self.block_exceptions_tab == BlockExceptionsTab::Running {
                self.block_exceptions_tab = BlockExceptionsTab::Ignored;
            }
        }
        if let Some(exe) = remove_exe {
            self.ctrl
                .lock()
                .mutate_settings(|s| s.unignore_block_app(&exe));
        }
        if close || modal.should_close() {
            self.block_exceptions_open = false;
            self.block_exceptions_tab = BlockExceptionsTab::Ignored;
        }
    }

    pub(super) fn ui_audio_app_picker_modal(&mut self, ctx: &egui::Context, settings: &Settings) {
        if !self.audio_app_picker_open {
            return;
        }
        let mut close = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        let mut add_app: Option<(String, String)> = None;
        let mut browse = false;

        let modal = egui::Modal::new(egui::Id::new("audio_app_picker_modal"))
            .frame(theme::dialog_frame(20))
            .show(ctx, |ui| {
                ui.set_width(460.);
                ui.spacing_mut().item_spacing.y = 0.;

                ui.label(theme::title(ui.ctx(), "Add app to record", 18., 18.));
                ui.add_space(6.);
                ui.label(
                    RichText::new(
                        "Pick apps whose audio should be included in saved clips. Other apps like Spotify or browsers stay out.",
                    )
                    .size(12.5)
                    .color(col_t2()),
                );
                ui.add_space(14.);

                let prev_tab = self.audio_app_picker_tab;
                theme::segmented(
                    ui,
                    &mut self.audio_app_picker_tab,
                    &[
                        (AudioAppPickerTab::MakingAudio, "Making audio"),
                        (AudioAppPickerTab::Running, "Running apps"),
                    ],
                );
                if self.audio_app_picker_tab != prev_tab {
                    match self.audio_app_picker_tab {
                        AudioAppPickerTab::MakingAudio => {
                            self.audio_app_picker_sessions =
                                crate::core::wasapi::list_audio_session_apps();
                        }
                        AudioAppPickerTab::Running => {
                            self.audio_app_picker_running = winutil::running_apps();
                        }
                    }
                }

                ui.add_space(12.);

                let compact_row = |ui: &mut egui::Ui,
                                   divider: bool,
                                   left: &mut dyn FnMut(&mut egui::Ui),
                                   right: &mut dyn FnMut(&mut egui::Ui)| {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let max_left_w = (ui.available_width() - 96.).max(200.);
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.set_max_width(max_left_w);
                                    ui.spacing_mut().item_spacing.y = 2.;
                                    left(ui);
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        right(ui);
                                    },
                                );
                            });
                        });
                    if divider {
                        let rect = ui.available_rect_before_wrap();
                        let y = rect.top();
                        ui.painter().line_segment(
                            [
                                Pos2::new(rect.left() + 10., y),
                                Pos2::new(rect.right() - 10., y),
                            ],
                            Stroke::new(1.0_f32, col_line()),
                        );
                    }
                };

                egui::Frame::new()
                    .fill(col_sub_bg())
                    .stroke(Stroke::new(1.0_f32, col_line()))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(4))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt(("audio_app_picker_scroll", self.audio_app_picker_tab as u8))
                            .max_height(240.)
                            .auto_shrink([false, true])
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
                            )
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.spacing_mut().item_spacing.y = 0.;
                                match self.audio_app_picker_tab {
                                    AudioAppPickerTab::MakingAudio => {
                                        let available: Vec<&crate::core::wasapi::AudioSessionApp> =
                                            self.audio_app_picker_sessions
                                                .iter()
                                                .filter(|a| {
                                                    !settings.audio_apps.iter().any(|sel| {
                                                        sel.exe.eq_ignore_ascii_case(&a.exe)
                                                    })
                                                })
                                                .collect();
                                        if available.is_empty() {
                                            egui::Frame::new()
                                                .inner_margin(egui::Margin::symmetric(12, 18))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new(
                                                            "No other apps have an active audio session right now. Try Running apps or Browse.",
                                                        )
                                                        .size(12.5)
                                                        .color(col_t3()),
                                                    );
                                                });
                                        } else {
                                            let total = available.len();
                                            for (idx, app) in available.iter().enumerate() {
                                                let sub = if app.active {
                                                    format!("Playing audio · {}", app.exe)
                                                } else {
                                                    app.exe.clone()
                                                };
                                                compact_row(
                                                    ui,
                                                    idx + 1 < total,
                                                    &mut |ui| {
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(&app.name)
                                                                    .size(13.0)
                                                                    .strong()
                                                                    .color(col_t1()),
                                                            )
                                                            .truncate(),
                                                        );
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(&sub).size(11.5).color(
                                                                    if app.active {
                                                                        col_acc()
                                                                    } else {
                                                                        col_t3()
                                                                    },
                                                                ),
                                                            )
                                                            .truncate(),
                                                        );
                                                    },
                                                    &mut |ui| {
                                                        if secondary_button(
                                                            ui,
                                                            Some(Icon::Plus),
                                                            "Add",
                                                            26.0,
                                                        )
                                                        .clicked()
                                                        {
                                                            add_app = Some((
                                                                app.exe.clone(),
                                                                app.name.clone(),
                                                            ));
                                                        }
                                                    },
                                                );
                                            }
                                        }
                                    }
                                    AudioAppPickerTab::Running => {
                                        let available: Vec<&winutil::AppWindow> = self
                                            .audio_app_picker_running
                                            .iter()
                                            .filter(|a| {
                                                let lower = a.exe.to_lowercase();
                                                lower != "clip-it.exe"
                                                    && !lower.starts_with("clip-it-dev")
                                                    && !lower.starts_with("clip-it-preview")
                                                    && !settings.audio_apps.iter().any(|sel| {
                                                        sel.exe.eq_ignore_ascii_case(&a.exe)
                                                    })
                                            })
                                            .collect();
                                        if available.is_empty() {
                                            egui::Frame::new()
                                                .inner_margin(egui::Margin::symmetric(12, 18))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new("No other open apps to add.")
                                                            .size(12.5)
                                                            .color(col_t3()),
                                                    );
                                                });
                                        } else {
                                            let total = available.len();
                                            for (idx, app) in available.iter().enumerate() {
                                                let name = app.game_name();
                                                compact_row(
                                                    ui,
                                                    idx + 1 < total,
                                                    &mut |ui| {
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(&name)
                                                                    .size(13.0)
                                                                    .strong()
                                                                    .color(col_t1()),
                                                            )
                                                            .truncate(),
                                                        );
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(&app.exe)
                                                                    .size(11.5)
                                                                    .color(col_t3()),
                                                            )
                                                            .truncate(),
                                                        );
                                                    },
                                                    &mut |ui| {
                                                        if secondary_button(
                                                            ui,
                                                            Some(Icon::Plus),
                                                            "Add",
                                                            26.0,
                                                        )
                                                        .clicked()
                                                        {
                                                            add_app = Some((
                                                                app.exe.clone(),
                                                                name.clone(),
                                                            ));
                                                        }
                                                    },
                                                );
                                            }
                                        }
                                    }
                                }
                            });
                    });

                ui.add_space(14.);

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.;
                    if secondary_button(ui, Some(Icon::Folder), "Browse…", 30.0).clicked() {
                        browse = true;
                    }
                    if ghost_button(ui, None, "Refresh", 30.0, false).clicked() {
                        self.audio_app_picker_sessions =
                            crate::core::wasapi::list_audio_session_apps();
                        self.audio_app_picker_running = winutil::running_apps();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_button(ui, None, "Done", 30.0).clicked() {
                            close = true;
                        }
                    });
                });
            });

        if browse {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Executables", &["exe"])
                .pick_file()
            {
                if let Some(file) = path.file_name() {
                    let exe = file.to_string_lossy().to_lowercase();
                    let is_self = exe == "clip-it.exe"
                        || exe.starts_with("clip-it-dev")
                        || exe.starts_with("clip-it-preview")
                        || std::env::current_exe()
                            .ok()
                            .and_then(|p| p.file_name().map(|f| f.to_string_lossy().to_lowercase()))
                            .is_some_and(|me| me == exe);
                    if winutil::SYSTEM_EXES.contains(&exe.as_str()) || is_self {
                        self.flash("Choose an app instead of a Windows system app or Clip it!.");
                    } else {
                        let name = winutil::game_display_name(&path.to_string_lossy());
                        add_app = Some((exe, name));
                    }
                }
            }
        }
        if let Some((exe, name)) = add_app {
            self.ctrl
                .lock()
                .mutate_settings(|s| s.add_audio_app(&exe, &name));
        }
        if close || modal.should_close() {
            self.audio_app_picker_open = false;
        }
    }
}
