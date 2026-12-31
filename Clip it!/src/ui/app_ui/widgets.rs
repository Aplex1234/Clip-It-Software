use super::*;

pub(super) fn sidebar(
    ctx: &egui::Context,
    current: NavPage,
    clips: usize,
    updates: impl FnOnce(&mut egui::Ui),
) -> Option<NavPage> {
    let mut destination = None;
    egui::SidePanel::left("sidebar")
        .resizable(false)
        .exact_width(232.0)
        // See-through in the new look, so the glow carries on behind it.
        .frame(
            egui::Frame::new()
                .fill(theme::look(
                    theme::tone(
                        Color32::from_black_alpha(92),
                        Color32::from_white_alpha(130),
                    ),
                    col_side(),
                ))
                .inner_margin(egui::Margin {
                    left: 14,
                    right: 14,
                    top: 20,
                    bottom: 14,
                }),
        )
        .show(ctx, |ui| {
            let edge = ui.max_rect().right() + 13.5;
            ui.painter().vline(
                edge,
                ui.clip_rect().y_range(),
                Stroke::new(1.0_f32, col_line()),
            );
            ui.spacing_mut().item_spacing.y = 6.0;
            let compact = ui.available_height() < 650.0;
            let (brand, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::hover());
            let mark = brand.left_center() + Vec2::new(NAV_ICON_X, 0.0);
            if theme::fresh() {
                onboarding::logo(ui.painter(), mark - Vec2::new(0.0, 1.0), 42.0);
            } else {
                theme::paint_brand_logo(
                    ui.painter(),
                    Rect::from_center_size(mark, Vec2::splat(44.0)),
                );
            }
            let title_rect = ui.painter().text(
                brand.left_center() + Vec2::new(NAV_TEXT_X + 5.0, -1.0),
                Align2::LEFT_CENTER,
                version::BRAND_NAME,
                if theme::fresh() {
                    theme::heading_font(ctx, 22.0)
                } else {
                    theme::sidebar_font(ctx, 23.0)
                },
                col_t1(),
            );
            if version::DEV_BUILD || version::PREVIEW {
                let pill = Rect::from_min_size(
                    Pos2::new(title_rect.right() + 8.0, brand.center().y - 9.0),
                    Vec2::new(if version::PREVIEW { 60.0 } else { 36.0 }, 18.0),
                );
                let fill = theme::tone(
                    Color32::from_rgba_unmultiplied(235, 68, 72, 34),
                    Color32::from_rgba_unmultiplied(220, 48, 54, 24),
                );
                let stroke = theme::tone(
                    Color32::from_rgba_unmultiplied(235, 68, 72, 110),
                    Color32::from_rgba_unmultiplied(210, 45, 50, 95),
                );
                let text_col = theme::tone(
                    Color32::from_rgb(245, 112, 115),
                    Color32::from_rgb(196, 38, 44),
                );
                let (fill, stroke, text_col) = if version::PREVIEW {
                    (
                        Color32::from_rgb(32, 93, 205),
                        Color32::from_rgb(65, 129, 238),
                        Color32::WHITE,
                    )
                } else {
                    (fill, stroke, text_col)
                };
                ui.painter().rect(
                    pill,
                    CornerRadius::same(5),
                    fill,
                    Stroke::new(1.0_f32, stroke),
                    StrokeKind::Inside,
                );
                ui.painter().text(
                    pill.center() + Vec2::new(0.0, 0.5),
                    Align2::CENTER_CENTER,
                    if version::PREVIEW { "PREVIEW" } else { "DEV" },
                    FontId::proportional(10.5),
                    text_col,
                );
            }
            ui.add_space(if compact { 14. } else { 24. });

            let mut item = |ui: &mut egui::Ui, page: NavPage, icon: Icon, label: &str| {
                let active = current == page;

                let badge = (page == NavPage::Library && clips > 0).then_some(clips);
                if nav_item(ui, icon, label, active, badge).clicked() {
                    destination = Some(page);
                }
            };
            item(ui, NavPage::Home, Icon::Home, "Home");
            item(ui, NavPage::Library, Icon::Library, "Library");

            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                updates(ui);
                ui.add_space(8.0);
                paint_hairline(ui, col_line());
                ui.add_space(6.0);
                item(ui, NavPage::Capture, Icon::Gear, "Settings");
                if version::PREVIEW {
                    item(ui, NavPage::WhatsNew, Icon::Changelog, "What's new");
                }
            });
        });
    destination
}

pub(super) fn nav_item(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    active: bool,
    badge: Option<usize>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(
            ui.available_width(),
            if ui.ctx().screen_rect().height() < 780. {
                31.
            } else {
                42.
            },
        ),
        Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, label)
    });
    let painter = ui.painter();
    let color = if active {
        if theme::fresh() {
            painter.rect(
                rect,
                CornerRadius::same(12),
                col_acc_dim(),
                Stroke::new(1.0_f32, col_acc_line()),
                StrokeKind::Inside,
            );
        } else {
            painter.rect_filled(
                rect,
                CornerRadius::same(10),
                theme::tone(
                    Color32::from_rgb(55, 41, 34),
                    Color32::from_rgb(251, 227, 214),
                ),
            );
        }
        col_acc2()
    } else if response.hovered() || response.has_focus() {
        painter.rect_filled(rect, CornerRadius::same(theme::look(12, 10)), col_hover());
        col_t1()
    } else {
        theme::look(
            col_t2(),
            theme::tone(
                Color32::from_rgb(183, 185, 195),
                Color32::from_rgb(68, 73, 83),
            ),
        )
    };
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0_f32, col_acc()),
            StrokeKind::Inside,
        );
    }
    paint_icon(
        painter,
        Rect::from_center_size(
            rect.left_center() + Vec2::new(NAV_ICON_X, 0.0),
            Vec2::splat(21.0),
        ),
        icon,
        color,
    );
    painter.text(
        rect.left_center() + Vec2::new(NAV_TEXT_X, -1.0),
        Align2::LEFT_CENTER,
        label,
        if theme::fresh() {
            theme::sidebar_font(ui.ctx(), 14.5)
        } else if active {
            theme::sidebar_font(ui.ctx(), 15.0)
        } else {
            FontId::proportional(15.0)
        },
        color,
    );
    if let Some(count) = badge {
        painter.text(
            rect.right_center() - Vec2::new(NAV_TRAILING, 1.0),
            Align2::RIGHT_CENTER,
            count.to_string(),
            FontId::proportional(13.0),
            if active { col_acc2() } else { col_t3() },
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub(super) fn sidebar_update_footer(
    ui: &mut egui::Ui,
    hint: &str,
    success: bool,
    checking: bool,
    rotation: f32,
) -> egui::Response {
    let row = Vec2::new(ui.available_width(), 26.0);
    ui.allocate_ui_with_layout(
        row,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            let left = ui.max_rect().left();
            let right = ui.max_rect().right() - NAV_TRAILING;
            ui.add_space(NAV_ICON_X - row.y * 0.5);
            let (hit, button) = ui.allocate_exact_size(Vec2::splat(row.y), Sense::click());
            let button = button.on_hover_cursor(egui::CursorIcon::PointingHand);
            let color = if button.hovered() || button.has_focus() {
                col_t1()
            } else {
                col_t2()
            };
            theme::paint_icon_rotated(
                ui.painter(),
                Rect::from_center_size(hit.center(), Vec2::splat(18.0)),
                Icon::Refresh,
                color,
                rotation,
            );
            let button = if checking || success {
                button
            } else {
                button.on_hover_text(hint)
            };
            let text_y = button.rect.center().y - 1.0;
            if checking || success {
                ui.painter().text(
                    Pos2::new(left + NAV_TEXT_X, text_y),
                    Align2::LEFT_CENTER,
                    if checking {
                        "Checking…"
                    } else {
                        "Up to date"
                    },
                    FontId::proportional(12.0),
                    col_t2(),
                );
            }
            ui.painter().text(
                Pos2::new(right, text_y),
                Align2::RIGHT_CENTER,
                format!("v{}", version::VERSION),
                FontId::proportional(12.0),
                col_t3(),
            );
            button
        },
    )
    .inner
}

pub(super) fn update_check_indicator(ui: &mut egui::Ui, label: &str, rotation: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(103.0, 28.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(radius_sm()), col_raise());
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(radius_sm()),
            Stroke::new(1.0_f32, col_line2()),
            StrokeKind::Inside,
        );
        let icon_rect = Rect::from_center_size(
            Pos2::new(rect.left() + 18.0, rect.center().y),
            Vec2::splat(17.0),
        );
        theme::paint_icon_rotated(ui.painter(), icon_rect, Icon::Refresh, col_t2(), rotation);
        ui.painter().text(
            Pos2::new(icon_rect.right() + 5.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(12.0),
            col_t2(),
        );
    }
}

pub(super) enum UpdatePopoverAction {
    Download,
    Restart,
    OpenPage(String),
}

pub(super) fn update_popover(
    ui: &egui::Ui,
    id: egui::Id,
    button: &egui::Response,
    state: &UpdateState,
) -> Option<UpdatePopoverAction> {
    egui::popup::popup_above_or_below_widget(
        ui,
        id,
        button,
        egui::AboveOrBelow::Above,
        egui::popup::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            ui.set_width(220.0);
            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let title = match state {
                    UpdateState::Idle | UpdateState::Checking { .. } => {
                        "Checking for updates…".into()
                    }
                    UpdateState::UpToDate { .. } => "You're up to date.".into(),
                    UpdateState::Available(info) => format!("Update available · v{}", info.version),
                    UpdateState::Downloading { version, progress } => {
                        format!("Downloading v{version} · {progress}%")
                    }
                    UpdateState::ReadyToInstall { version, .. } => {
                        format!("Update ready · v{version}")
                    }
                    UpdateState::Installing { .. } => "Restarting to update…".into(),
                    UpdateState::Unsupported { .. } => "Update feed unavailable".into(),
                    UpdateState::Error { .. } => "Couldn't check for updates".into(),
                };
                ui.add(egui::Label::new(RichText::new(title).size(12.0).color(col_t1())).wrap());

                match state {
                    UpdateState::Available(info) if version::is_portable() => {
                        primary_button(ui, Some(Icon::Download), "Download Page", 28.0)
                            .clicked()
                            .then(|| UpdatePopoverAction::OpenPage(Updater::release_page_url(info)))
                    }
                    UpdateState::Available(_) => {
                        secondary_button(ui, Some(Icon::Download), "Download Update", 28.0)
                            .clicked()
                            .then_some(UpdatePopoverAction::Download)
                    }
                    UpdateState::ReadyToInstall { .. } => {
                        primary_button(ui, None, "Restart to Update", 28.0)
                            .clicked()
                            .then_some(UpdatePopoverAction::Restart)
                    }
                    UpdateState::Downloading { progress, .. } => {
                        ui.add(
                            egui::ProgressBar::new(*progress as f32 / 100.0).desired_height(4.0),
                        );
                        None
                    }
                    UpdateState::Unsupported { .. } | UpdateState::Error { .. } => {
                        let detail = match state {
                            UpdateState::Error { message, .. } => message.clone(),
                            _ => Updater::unsupported_reason(),
                        };
                        egui::ScrollArea::vertical()
                            .max_height(80.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(detail).size(11.5).color(col_t2()),
                                    )
                                    .wrap(),
                                );
                            });
                        None
                    }
                    _ => None,
                }
            })
            .inner
        },
    )
    .flatten()
}

pub(super) fn build_sources_summary(
    settings: &Settings,
    telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if settings.listen_mic {
        parts.push("Mic".to_string());
    }
    let outs = settings.outputs.as_deref().unwrap_or(&[]);
    if let Some(first) = outs.first() {
        parts.push(crate::core::recorder::short_name(first));
    }
    if outs.len() > 1 {
        parts.push(format!("+{}", outs.len() - 1));
    }
    if parts.is_empty() && !telemetry.is_empty() {
        let mics = telemetry
            .keys()
            .filter(|k| k.kind == SourceKind::Mic)
            .count();
        let loops = telemetry.len().saturating_sub(mics);
        return format!("{} mic · {} outputs", mics, loops);
    }
    if parts.is_empty() {
        "No active sources".to_string()
    } else {
        parts.join(" + ")
    }
}

pub(super) fn paint_drop_hint(ctx: &egui::Context) {
    let screen = ctx.screen_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new("drop_hint"),
    ));
    painter.rect_filled(screen, 0, col_bg().gamma_multiply(0.88));
    painter.rect_stroke(
        screen.shrink(14.),
        14,
        Stroke::new(2.0_f32, col_acc()),
        StrokeKind::Inside,
    );
    painter.text(
        screen.center(),
        Align2::CENTER_CENTER,
        "Drop to open",
        if theme::fresh() {
            theme::heading_font(ctx, 30.)
        } else {
            FontId::proportional(24.)
        },
        col_t1(),
    );
}

pub(super) fn clip_exists(entry: &HistoryEntry) -> bool {
    !entry.file.is_empty() && Path::new(&entry.file).is_file()
}

pub(super) fn paint_library_preview_fallback(
    painter: &egui::Painter,
    rect: Rect,
    is_audio: bool,
    file_available: bool,
) {
    let painter = painter.with_clip_rect(rect);
    let compact = rect.height() < 140.0;
    let icon_radius = if compact { 14.0 } else { 21.0 };
    let icon_center = Pos2::new(
        rect.center().x,
        rect.center().y - if compact { 20.0 } else { 26.0 },
    );
    painter.circle_filled(icon_center, icon_radius + 7.0, col_raise());
    painter.circle_stroke(
        icon_center,
        icon_radius + 7.0,
        Stroke::new(1.0_f32, col_acc_line()),
    );
    paint_icon(
        &painter,
        Rect::from_center_size(icon_center, Vec2::splat(icon_radius)),
        if file_available {
            Icon::Play
        } else if is_audio {
            Icon::Audio
        } else {
            Icon::Video
        },
        col_acc2(),
    );

    let title = if !file_available {
        "Recording unavailable"
    } else if is_audio {
        "Audio clip"
    } else {
        "Video clip"
    };
    let hint = if !file_available {
        "File moved or deleted"
    } else if is_audio {
        "Open to listen"
    } else {
        "Open to watch"
    };
    let title_y = rect.center().y + if compact { 13.0 } else { 19.0 };
    painter.text(
        Pos2::new(rect.center().x, title_y),
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(if compact { 11.5 } else { 14.0 }),
        col_t2(),
    );
    painter.text(
        Pos2::new(rect.center().x, title_y + if compact { 17.0 } else { 21.0 }),
        Align2::CENTER_CENTER,
        hint,
        FontId::proportional(if compact { 9.5 } else { 11.5 }),
        col_t3(),
    );
}

pub(super) fn clip_format(entry: &HistoryEntry) -> &str {
    if entry.is_screenshot() {
        return "Screenshot";
    }
    match Path::new(&entry.file)
        .extension()
        .and_then(|ext| ext.to_str())
    {
        Some(ext) if ext.eq_ignore_ascii_case("wav") => "WAV",
        Some(ext) if ext.eq_ignore_ascii_case("m4a") => "M4A",
        Some(ext) if ext.eq_ignore_ascii_case("flac") => "FLAC",
        Some(ext) if ext.eq_ignore_ascii_case("mp3") => "MP3",
        Some(ext) if ext.eq_ignore_ascii_case("ogg") => "OGG",
        Some(ext) if ext.eq_ignore_ascii_case("opus") => "Opus",
        Some(ext) if ext.eq_ignore_ascii_case("mp4") => "MP4",
        Some(ext) if ext.eq_ignore_ascii_case("mkv") => "MKV",
        Some(ext) if ext.eq_ignore_ascii_case("mov") => "MOV",
        Some(ext) if ext.eq_ignore_ascii_case("webm") => "WEBM",
        _ => "",
    }
}

/// What a clip is, or what saved it. Shown under its title on Home and in the Library.
pub(super) fn clip_kind(entry: &HistoryEntry) -> &str {
    if entry.is_screenshot() && entry.is_edited() {
        "Edited screenshot"
    } else if entry.is_screenshot() {
        "Screenshot"
    } else if entry.is_edited() {
        "Edited"
    } else if entry.is_manual_recording() {
        "Recording"
    } else if entry.is_imported() && !entry.game.is_empty() {
        &entry.game
    } else if entry.is_imported() {
        "Imported"
    } else {
        sound_names(&entry.sound).0
    }
}

pub(super) fn clip_duration(length: u32) -> String {
    if length > 0 {
        format_duration(length)
    } else {
        String::new()
    }
}

pub(super) fn removable_phrase_chip(
    ui: &mut egui::Ui,
    phrase: &str,
    checked: &mut bool,
) -> (bool, bool) {
    let label = format!("\"{}\"", phrase);
    let font = FontId::proportional(12.0);
    let galley = ui
        .painter()
        .layout_no_wrap(label.clone(), font.clone(), col_t1());
    let close_w = 20.0;
    let w = galley.size().x + 30.0 + close_w;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let close_rect = Rect::from_min_max(
        Pos2::new(rect.right() - close_w - 2.0, rect.top()),
        rect.max,
    );
    let pointer_in_close = resp
        .hover_pos()
        .map(|p| close_rect.contains(p))
        .unwrap_or(false);

    let mut toggled = false;
    let mut removed = false;
    if resp.clicked() {
        let clicked_close = ui
            .ctx()
            .pointer_interact_pos()
            .map(|p| close_rect.contains(p))
            .unwrap_or(false);
        if clicked_close {
            removed = true;
        } else {
            *checked = !*checked;
            toggled = true;
        }
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::Checkbox,
            ui.is_enabled(),
            *checked,
            &label,
        )
    });

    if ui.is_rect_visible(rect) {
        theme::paint_check_chip(ui, rect, &resp, &label, font, 25.0, *checked);

        let cy = rect.center().y;
        let p = ui.painter();
        let x_col = if pointer_in_close {
            crate::ui::theme::col_danger()
        } else {
            col_t3()
        };
        p.text(
            Pos2::new(close_rect.center().x, cy),
            Align2::CENTER_CENTER,
            "\u{00d7}",
            FontId::proportional(13.5),
            x_col,
        );
    }

    let _ = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    (toggled, removed)
}

pub(super) fn format_duration(secs: u32) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}
