use super::*;

impl ClipItApp {
    // ==================== LIBRARY VIEW ====================

    pub(super) fn cleanup_picker(&self, ui: &mut egui::Ui, settings: &Settings) {
        let label = |d| match d {
            7 => "7 days",
            14 => "14 days",
            30 => "30 days",
            _ => "Never",
        };
        let mut days = settings.cleanup_days;
        combo_box(ui, "auto_delete", CHOICE_WIDTH, label(days), |ui| {
            for value in [0, 7, 14, 30] {
                ui.selectable_value(&mut days, value, label(value));
            }
        });

        if days != settings.cleanup_days {
            self.ctrl.lock().mutate_settings(|s| s.cleanup_days = days);
        }
    }

    pub(super) fn cleanup_setting(&self, ui: &mut egui::Ui, settings: &Settings) {
        let title = if settings.use_video_mode() {
            "Auto-delete new clips"
        } else {
            "Auto-delete new audio clips"
        };
        setting_row(
            ui,
            title,
            Some(if settings.cleanup_days == 0 {
                "Off: keeps all clips until you delete them."
            } else if !settings.use_video_mode() {
                "Only new audio and video clips go to the Recycle Bin. Manual recordings, favorites, screenshots and edited copies stay."
            } else {
                "Only new clips go to the Recycle Bin. Manual recordings, favorites, screenshots and edited copies stay."
            }),
            false,
            false,
            |ui| self.cleanup_picker(ui, settings),
        );
    }

    pub(super) fn ui_history(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        history: &[HistoryEntry],
        wav_cache: &clips::WavEnvelopeCache,
        thumb_cache: &clips::VideoThumbnailCache,
        storage_cache: &clips::StorageCache,
    ) {
        let mut open_folder_clicked = false;

        let folder = audio_clips_folder(settings);
        let count = self.library_cache.visible.len();
        let header = ui.available_rect_before_wrap();
        ui.allocate_space(Vec2::new(ui.available_width(), header_height()));
        ui.add_space(14.);

        ui.scope(|ui| {
            let today = Local::now().date_naive();
            self.library_search.subtitles_enabled = settings.subtitles_lab;
            let has_clips = count != 0;
            if !has_clips {
                self.library_search = LibrarySearch::default();
            }
            let was_popup_open = self.library_game_popup_open;
            let mut popup_is_open = false;
            let mut prefs_changed = false;
            if has_clips {
                let width = ui.available_width();
                let inline = width >= 835.;
                let shortcuts = !self.page.is_setting()
                    && !self.asking_about_clips()
                    && self.screenshot_preview.is_none();
                if !inline {
                    self.library_search.field(ui, width, shortcuts);
                    ui.add_space(4.0);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().interact_size.y = 29.0;
                    if inline {
                        self.library_search
                            .field(ui, (width - 585.).min(420.), shortcuts);
                    }
                    let choices = &self
                        .library_cache
                        .results(
                            history,
                            &self.library_files.sizes,
                            &mut self.library_search,
                            today,
                            &mut self.library_filters,
                        )
                        .choices;

                    theme::dropdown("library_game")
                        .width(156.)
                        .height(library_game_popup_height(choices.len()))
                        .truncate()
                        .selected_text(self.library_filters.game.label())
                        .show_ui(ui, |ui| {
                            popup_is_open = true;
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.set_min_height((choices.len().min(5) * 32 - 4) as f32);
                            for (game, count) in choices {
                                let label = game.label();
                                let active = self.library_filters.game == *game;
                                let (rect, row) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 28.0),
                                    Sense::click(),
                                );
                                let color = if active { col_acc() } else { col_t1() };
                                if active || row.hovered() {
                                    ui.painter().rect_filled(
                                        rect,
                                        CornerRadius::same(5),
                                        if active { col_raise() } else { col_hover() },
                                    );
                                }
                                if active && !was_popup_open {
                                    row.scroll_to_me(Some(egui::Align::Center));
                                }
                                let mut job = egui::text::LayoutJob::simple(
                                    label.into(),
                                    FontId::proportional(13.0),
                                    color,
                                    rect.width(),
                                );
                                job.wrap.max_width = (rect.width() - 68.0).max(1.0);
                                job.wrap.max_rows = 1;
                                job.wrap.break_anywhere = true;
                                let text = ui.painter().layout_job(job);
                                let truncated = text.elided;
                                ui.painter().galley(
                                    Pos2::new(
                                        rect.left() + 10.0,
                                        rect.center().y - text.size().y / 2.0,
                                    ),
                                    text,
                                    color,
                                );
                                if row.clicked() {
                                    if self.library_filters.game != *game {
                                        self.library_filters.game = game.clone();
                                        prefs_changed = true;
                                    }
                                    ui.close_menu();
                                }
                                ui.painter().text(
                                    Pos2::new(row.rect.right() - 10.0, row.rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    count.to_string(),
                                    FontId::proportional(12.0),
                                    col_t2(),
                                );
                                if truncated {
                                    row.on_hover_text(label);
                                }
                            }
                        });
                    theme::dropdown("library_sort")
                        .width(108.)
                        .selected_text(self.library_filters.sort.label())
                        .show_ui(ui, |ui| {
                            for sort in [
                                LibrarySort::Newest,
                                LibrarySort::Largest,
                                LibrarySort::Smallest,
                            ] {
                                if ui
                                    .selectable_value(
                                        &mut self.library_filters.sort,
                                        sort,
                                        sort.label(),
                                    )
                                    .changed()
                                {
                                    prefs_changed = true;
                                }
                            }
                        });
                    let filters = &mut self.library_filters;
                    let mut toggle = |name: &str, active: &mut bool| {
                        if theme::filter_chip(ui, name, *active) {
                            *active = !*active;
                            prefs_changed = true;
                        }
                    };
                    toggle("Favorites", &mut filters.favorites);
                    toggle("Edited", &mut filters.edited);
                    toggle("Screenshots", &mut filters.screenshots);
                });
                ui.add_space(12.0);
            }
            if prefs_changed {
                let next_sort = self.library_filters.sort.to_setting().to_string();
                let next_game = self.library_filters.game.to_setting();
                let next_fav = self.library_filters.favorites;
                let next_edited = self.library_filters.edited;
                let next_screenshots = self.library_filters.screenshots;
                self.ctrl.lock().mutate_settings(|s| {
                    s.library_sort = next_sort;
                    s.library_game_filter = next_game;
                    s.library_favorites_only = next_fav;
                    s.library_edited_only = next_edited;
                    s.library_screenshots_only = next_screenshots;
                });
            }
            self.library_game_popup_open = popup_is_open;

            // A toolbar click can change the filters after the dropdown was drawn.
            let (filtered, subtitle_hits) = {
                let res = self.library_cache.results(
                    history,
                    &self.library_files.sizes,
                    &mut self.library_search,
                    today,
                    &mut self.library_filters,
                );
                (Arc::clone(&res.rows), Arc::clone(&res.subtitle_hits))
            };

            if filtered.is_empty() && !self.deleting_many() {
                self.selecting = false;
                self.selected.clear();
            }
            let mut toolbar = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(header.with_max_y(header.top() + header_height()))
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            if self.selecting || self.deleting_many() {
                self.selection_bar(&mut toolbar, filtered.iter().map(|&i| &history[i]));
            } else {
                let mut select = false;
                let n = filtered.len();
                let count_label = match (self.library_filters.screenshots, n) {
                    (true, 1) => "1 screenshot".to_owned(),
                    (true, _) => format!("{n} screenshots"),
                    (false, _) if n != count => format!("{n} of {count} items"),
                    (false, 1) => "1 item".to_owned(),
                    _ => format!("{n} items"),
                };
                let subtitle = storage_cache
                    .get_or_refresh(&folder)
                    .map(|summary| {
                        format!("{count_label}   ·   {}", format_storage_summary(summary))
                    })
                    .unwrap_or(count_label);
                self.view_header(&mut toolbar, "Library", &subtitle, |ui| {
                    select = ui
                        .add_enabled_ui(!filtered.is_empty(), |ui| {
                            secondary_button(ui, None, "Select", 32.)
                        })
                        .inner
                        .clicked();
                    open_folder_clicked =
                        ghost_button(ui, Some(Icon::Folder), "Open folder", 32., false).clicked();
                });
                if select {
                    self.selecting = true;
                }
                if open_folder_clicked {
                    self.open_capture_folder(settings, self.library_filters.screenshots);
                }
                if !self.hidden_preview.is_empty()
                    && ui.button("Restore hidden preview clips").clicked()
                {
                    self.hidden_preview.clear();
                }
            }

            if filtered.is_empty() {
                let note = if self.library_filters.screenshots {
                    "No screenshots match. Turn off Screenshots to see other clips."
                } else if !self.library_search.query.trim().is_empty() {
                    "No clips match your search and filters. Try a different title, app or date."
                } else if self.library_filters.edited {
                    "No edited clips match these filters. Turn off Edited to see originals."
                } else if self.library_filters.favorites {
                    "No favorites here yet. Click the heart beside a clip to add it."
                } else {
                    "Your clips and screenshots will appear here."
                };
                onboarding::empty_state(
                    ui,
                    if has_clips {
                        "No matches."
                    } else {
                        "No clips yet."
                    },
                    note,
                    true,
                );
            } else {
                self.library_grid(
                    ui,
                    history,
                    &filtered,
                    &subtitle_hits,
                    wav_cache,
                    thumb_cache,
                    settings,
                );
                if !self.selected.is_empty() {
                    ui.add_space(72.);
                }
            }
        });
    }

    pub(super) fn library_grid(
        &mut self,
        ui: &mut egui::Ui,
        history: &[HistoryEntry],
        clips: &[usize],
        subtitle_hits: &HashMap<u64, crate::core::edit::SubtitleSearchHit>,
        wav_cache: &clips::WavEnvelopeCache,
        thumb_cache: &clips::VideoThumbnailCache,
        settings: &Settings,
    ) {
        let width = ui.available_width();
        let large_window = ui.input(|i| {
            i.viewport().fullscreen.unwrap_or(false) || i.viewport().maximized.unwrap_or(false)
        });
        let columns = library_columns(width, large_window);
        let gap = 16.0;
        let card_width = (width - gap * (columns - 1) as f32) / columns as f32;
        let frame = clip_card(false);
        let padding = frame.total_margin().sum();
        let inner_width = card_width - padding.x;
        let thumbnail = Vec2::new(inner_width, inner_width * 9.0 / 16.0);
        let card_spacing = 6.0;
        let card_height = thumbnail.y + 46.0 + card_spacing + padding.y;

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(gap);
            for row in clips.chunks(columns) {
                let row_size = Vec2::new(width, card_height);
                // Skip file and thumbnail lookups for rows outside the viewport.
                if !ui.is_rect_visible(Rect::from_min_size(ui.next_widget_position(), row_size)) {
                    ui.allocate_space(row_size);
                    continue;
                }
                ui.horizontal_top(|ui| {
                    for &i in row {
                        let entry = &history[i];
                        ui.push_id(entry.runtime_id, |ui| {
                            ui.allocate_ui_with_layout(
                                Vec2::new(card_width, card_height),
                                egui::Layout::top_down(egui::Align::LEFT),
                                |ui| {
                                    ui.set_width(card_width);
                                    clip_card(self.selected.contains(&entry.runtime_id)).show(
                                        ui,
                                        |ui| {
                                            ui.set_width(inner_width);
                                            ui.spacing_mut().item_spacing =
                                                Vec2::splat(card_spacing);
                                            let size_bytes = self
                                                .library_files
                                                .sizes
                                                .get(&entry.file)
                                                .copied()
                                                .flatten()
                                                .map(|(bytes, _)| bytes);
                                            let exists = size_bytes.is_some();
                                            let size_label = size_bytes
                                                .map(format_library_size)
                                                .unwrap_or_default();
                                            self.recording_thumbnail(
                                                ui,
                                                entry,
                                                thumbnail,
                                                exists,
                                                wav_cache,
                                                thumb_cache,
                                                entry
                                                    .cleanup_deadline(
                                                        settings.cleanup_days,
                                                        settings.cleanup_earliest,
                                                    )
                                                    .map(|due| due - Local::now().timestamp()),
                                                subtitle_hits.get(&entry.runtime_id),
                                            );

                                            let meta = format!(
                                                "{}  ·  {}  ·  {}",
                                                format_when(&entry.time),
                                                clip_kind(entry),
                                                size_label
                                            );
                                            self.clip_footer(ui, entry, &meta, exists);
                                        },
                                    );
                                },
                            );
                        });
                    }
                });
            }
        });
    }
}
