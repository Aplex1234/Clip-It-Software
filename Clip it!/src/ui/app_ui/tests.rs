
use super::*;

#[test]
fn dismissals_expire_on_recovery_or_a_new_failed_save() {
    use crate::core::controller::HealthCheck;
    let mut dismissed = DismissedWarnings::default();
    let last = HealthCheck {
        key: "last",
        ok: Some(false),
        message: "Failed".into(),
    };
    let audio = HealthCheck {
        key: "audio",
        ok: Some(false),
        message: "Disconnected".into(),
    };
    dismissed.0.insert("last", (last.message.clone(), 4));
    dismissed.0.insert("audio", (audio.message.clone(), 4));
    let mut checks = vec![last.clone(), audio.clone()];
    dismissed.filter(&mut checks, 4);
    assert!(checks.is_empty());
    checks.extend([last, audio.clone()]);
    dismissed.filter(&mut checks, 5);
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].key, "last");
    dismissed.filter(&mut Vec::new(), 5);
    let mut checks = vec![audio];
    dismissed.filter(&mut checks, 5);
    assert_eq!(checks.len(), 1);
}

#[test]
fn thumbnail_decode_size_covers_cropped_cards() {
    let card = Vec2::new(800.0, 450.0);
    assert_eq!(thumb_crop_factor(Vec2::new(960.0, 540.0), card), 1.0);
    // Portrait / 4:3 frames crop top and bottom, so width already fills the card.
    assert_eq!(thumb_crop_factor(Vec2::new(720.0, 960.0), card), 1.0);
    // A 21:9 frame shows only its middle 75%, so it needs a wider decode.
    let ultrawide = thumb_crop_factor(Vec2::new(2560.0, 1080.0), card);
    assert!((ultrawide - 4.0 / 3.0).abs() < 0.01);
    assert_eq!(clips::thumbnail_tier(card.x * ultrawide), 1440);
    assert_eq!(thumb_crop_factor(Vec2::new(10_000.0, 1.0), card), 4.0);
    assert_eq!(thumb_crop_factor(Vec2::new(960.0, 540.0), Vec2::ZERO), 1.0);
}

#[test]
fn library_reuses_rows_and_updates_filters_counts_and_dates() {
    let entry: HistoryEntry = serde_json::from_value(serde_json::json!({
        "time":"2026-12-11T12:00:00", "status":"saved", "game":"Arena"
    }))
    .unwrap();
    let mut history: Vec<_> = (0..500)
        .map(|i| HistoryEntry {
            runtime_id: i,
            file: format!("{i}.mp4"),
            ..entry.clone()
        })
        .collect();
    history[0].game = "Race".into();
    history[0].file = "Race.JPG".into();
    history[2].file = "Arena.png".into();
    history[0].favorite = true;
    history[1].favorite = true;
    history[1].source = "Edited copy".into();
    let mut files = LibraryFiles::default();
    for e in &history {
        files
            .sizes
            .insert(e.file.clone(), Some((e.runtime_id + 1, None)));
    }
    let mut cache = LibraryCache::default();
    let mut search = LibrarySearch::default();
    let mut filters = LibraryFilters {
        favorites: false,
        edited: false,
        screenshots: false,
        game: HistoryGameFilter::All,
        sort: LibrarySort::Newest,
    };
    let mut day = chrono::NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
    let hidden = std::collections::HashSet::new();
    let visible = cache.refresh_visible(&history, 1, &files, &hidden);
    macro_rules! rows {
        () => {
            Arc::clone(
                &cache
                    .results(&history, &files.sizes, &mut search, day, &mut filters)
                    .rows,
            )
        };
    }
    let first = rows!();
    assert_eq!(first.len(), 500);
    assert_eq!(first[0], 499);
    for _ in 0..100 {
        assert!(Arc::ptr_eq(
            &visible,
            &cache.refresh_visible(&history, 1, &files, &hidden)
        ));
        assert!(Arc::ptr_eq(&first, &rows!()));
    }
    filters.sort = LibrarySort::Smallest;
    assert_eq!(rows!()[0], 0);
    filters.screenshots = true;
    assert_eq!(rows!().as_slice(), &[0, 2]);
    assert_eq!(clip_format(&history[2]), "Screenshot");
    filters.screenshots = false;
    search.query = "screenshots".into();
    assert_eq!(rows!().as_slice(), &[0, 2]);
    search.query.clear();
    filters.favorites = true;
    filters.screenshots = true;
    assert_eq!(rows!().as_slice(), &[0]);
    filters.screenshots = false;
    assert_eq!(rows!().as_slice(), &[0, 1]);
    filters.game = HistoryGameFilter::Game("Race".into());
    assert_eq!(rows!().as_slice(), &[0]);
    let choices = &cache.results.as_ref().unwrap().choices;
    assert_eq!(choices[0].1, 2);
    assert_eq!(choices.len(), 3);
    filters.game = HistoryGameFilter::All;
    filters.edited = true;
    assert_eq!(rows!().as_slice(), &[1]);
    filters.edited = false;
    search.query = "today".into();
    assert_eq!(rows!().len(), 2);
    day = day.succ_opt().unwrap();
    assert!(rows!().is_empty());
    search.query = "finish".into();
    assert!(rows!().is_empty());
    history[0].title = "Finish".into();
    cache.refresh_visible(&history, 2, &files, &hidden);
    assert_eq!(rows!().as_slice(), &[0]);
    cache.refresh_visible(&history, 2, &files, &[0].into());
    assert!(rows!().is_empty());
    cache.refresh_visible(&history, 2, &files, &hidden);
    assert_eq!(rows!().as_slice(), &[0]);
    history.remove(0);
    cache.refresh_visible(&history, 3, &files, &hidden);
    search.query.clear();
    assert_eq!(rows!().as_slice(), &[0]);
    assert_eq!(history[rows!()[0]].runtime_id, 1);
}

#[test]
fn library_scans_only_new_paths_between_full_checks() {
    let entry: HistoryEntry = serde_json::from_value(serde_json::json!({
        "time":"", "file":"", "status":"saved"
    }))
    .unwrap();
    let history: Vec<_> = (0..501)
        .map(|i| HistoryEntry {
            file: format!("{i}.mp4"),
            ..entry.clone()
        })
        .collect();
    let (requests, batches) = crossbeam_channel::bounded(1);
    let (done, results) = crossbeam_channel::bounded(1);
    let mut files = LibraryFiles {
        requests,
        results,
        ..LibraryFiles::default()
    };

    files.refresh(&history[..500], 1, false, true);
    assert!(batches.is_empty());
    files.refresh(&history[..500], 1, true, true);
    let first = batches.try_recv().unwrap();
    assert_eq!(first.len(), 500);
    files.refresh(&history, 2, true, true);
    assert!(batches.is_empty());
    done.send(first.into_iter().map(|p| (p, Some((10, None)))).collect())
        .unwrap();
    files.refresh(&history, 2, true, true);
    assert_eq!(batches.try_recv().unwrap(), ["500.mp4"]);
    done.send(HashMap::from([("500.mp4".into(), Some((20, None)))]))
        .unwrap();
    files.refresh(&history, 2, true, true);
    assert_eq!(files.sizes.len(), 501);
    assert_eq!(files.revision, 2);

    files.last_check = Some(Instant::now() - Duration::from_secs(15));
    files.refresh(&history, 3, true, true); // title or favorite change
    assert!(batches.is_empty());
    files.refresh(&history, 3, true, false);
    files.refresh(&history, 3, false, true); // refocused in Settings
    assert!(batches.is_empty());
    files.refresh(&history, 3, true, true);
    assert_eq!(batches.try_recv().unwrap().len(), 501);
    done.send(files.sizes.clone()).unwrap();
    files.refresh(&history, 3, true, true);
    assert_eq!(
        files.revision, 2,
        "identical scans must preserve cached rows"
    );
    let mut resized = files.sizes.clone();
    resized.insert("500.mp4".into(), Some((1, None)));
    files.last_check = None;
    files.refresh(&history, 3, true, true);
    batches.try_recv().unwrap();
    done.send(resized).unwrap();
    files.refresh(&history, 3, true, true);
    assert_eq!(files.revision, 3);
}

#[test]
fn moved_clip_disappears_and_returns_with_its_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("recording.mp4");
    let away = dir.path().join("elsewhere.mp4");
    std::fs::write(&path, b"video").unwrap();
    let entry: HistoryEntry = serde_json::from_value(serde_json::json!({
        "time":"", "file":path, "status":"saved", "title":"Sunset", "favorite":true
    }))
    .unwrap();
    let mut files = LibraryFiles::default();
    let mut check = |expected, restored| {
        let previous_revision = files.revision;
        files.last_check = None;
        files.refresh(std::slice::from_ref(&entry), 0, true, true);
        let start = Instant::now();
        let mut changed = false;
        while files.pending {
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(5));
            changed |= !files
                .refresh(std::slice::from_ref(&entry), 0, true, true)
                .is_empty();
        }
        assert_eq!(changed, restored);
        assert_eq!(files.revision, previous_revision + 1);
        assert_eq!(files.visible(&entry), expected);
    };
    check(true, false);
    std::fs::rename(&path, &away).unwrap();
    check(false, true);
    std::fs::rename(&away, &path).unwrap();
    check(true, true);
    assert!(entry.favorite);
    assert_eq!(entry.title, "Sunset");
}

#[test]
fn setup_total_clip_duration_sums_before_and_after_safely() {
    assert_eq!(setup_total_clip_duration(30, 15), 45);
    assert_eq!(setup_total_clip_duration(60, 0), 60);
    assert_eq!(setup_total_clip_duration(u32::MAX, 1), u32::MAX);
}

#[test]
fn refresh_stays_inside_the_button_at_every_angle() {
    let ctx = egui::Context::default();
    let rect = Rect::from_center_size(Pos2::new(70.0, 70.0), Vec2::splat(18.0));
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        let painter = ctx.debug_painter();
        for step in 0..24 {
            theme::paint_icon_rotated(
                &painter,
                rect,
                Icon::Refresh,
                col_t1(),
                std::f32::consts::TAU * step as f32 / 24.0,
            );
        }
    });
    assert!(!output.shapes.is_empty());
    for shape in output.shapes {
        assert!(rect
            .expand(2.0)
            .contains_rect(shape.shape.visual_bounding_rect()));
    }
}

#[test]
fn manual_update_feedback_has_a_minimum_duration_and_keeps_slow_checks_visible() {
    let started = Instant::now();
    let fast_result = UpdateState::UpToDate { manual: true };
    assert!(manual_check_visible(
        &fast_result,
        Some(started),
        started + Duration::from_millis(1200)
    ));
    assert!(!manual_check_visible(
        &fast_result,
        Some(started),
        started + UPDATE_CHECK_FEEDBACK
    ));
    assert!(manual_check_visible(
        &UpdateState::Checking { manual: true },
        Some(started),
        started + Duration::from_secs(5)
    ));
    assert!(
        (update_spin_rotation(started, started + Duration::from_millis(650))
            - std::f32::consts::TAU)
            .abs()
            < 0.01
    );
}

#[test]
fn sidebar_opens_settings_without_expanding_the_workspace() {
    for height in [620.0, 1010.0] {
        let ctx = egui::Context::default();
        theme::apply_theme(&ctx);
        let render = |page, events| {
            let mut destination = None;
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(920.0, height))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    destination = sidebar(ctx, page, 3, |ui| {
                        sidebar_update_footer(ui, "Check for updates", false, false, 0.0);
                    });
                },
            );
            (output, destination)
        };
        let label = |output: &egui::FullOutput, name: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(t) if t.galley.job.text == name => Some((
                        Rect::from_min_size(t.pos, t.galley.size()),
                        t.fallback_color,
                    )),
                    _ => None,
                })
                .expect("sidebar label missing")
        };
        let (output, _) = render(NavPage::Library, vec![]);
        let pos = label(&output, "Settings").0.center();
        if version::PREVIEW {
            let notes = label(&output, "What's new").0;
            assert!(notes.bottom() < pos.y);
            assert!(!NavPage::WhatsNew.is_setting());
        } else {
            assert!(NavPage::WhatsNew.is_setting());
        }
        assert!(pos.y > height - 180.);
        assert!(output.shapes.iter().all(|s| !matches!(&s.shape,egui::Shape::Text(t) if matches!(t.galley.text(),"Capture"|"Detection"|"General"|"Shortcuts"))));

        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let (_, destination) = render(
            NavPage::Library,
            vec![egui::Event::PointerMoved(pos), click(true), click(false)],
        );
        assert_eq!(destination, Some(NavPage::Capture));
    }
}

#[test]
fn update_popover_keeps_sidebar_layout_and_footer_alignment() {
    let ctx = egui::Context::default();
    theme::apply_theme(&ctx);
    let mut footer = Rect::NOTHING;
    let mut settings = Rect::NOTHING;
    let mut closed_layout = None;
    for open in [false, true, true] {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 620.0))),
                ..Default::default()
            },
            |ctx| {
                egui::SidePanel::left("test sidebar")
                    .exact_width(232.0)
                    .show(ctx, |ui| {
                        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                            let button =
                                sidebar_update_footer(ui, "Check for updates", open, false, 0.0);
                            footer = button.rect;
                            let id = button.id.with("update-popover");
                            if open {
                                ui.memory_mut(|mem| mem.open_popup(id));
                            }
                            update_popover(
                                ui,
                                id,
                                &button,
                                &UpdateState::Checking { manual: true },
                            );
                            (settings, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 34.0),
                                Sense::hover(),
                            );
                        });
                    });
            },
        );
        let version_text = format!("v{}", version::VERSION);
        let text_bounds = |label: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == label => {
                    Some(Rect::from_min_size(text.pos, text.galley.size()))
                }
                _ => None,
            })
        };
        let version_text = text_bounds(&version_text).expect("footer version is visible");
        assert!((version_text.center().y - footer.center().y).abs() <= 1.0);
        if open {
            assert_eq!(closed_layout, Some((footer, settings)));
            let inline = text_bounds("Up to date").unwrap();
            assert!(inline.left() > footer.right() && inline.right() < version_text.left());
            assert!((footer.center().x - settings.left() - NAV_ICON_X).abs() <= 0.5);
            assert!((inline.left() - settings.left() - NAV_TEXT_X).abs() <= 0.5);
            assert!((version_text.right() - settings.right() + NAV_TRAILING).abs() <= 1.0);
            if let Some(result_text) = text_bounds("Checking for updates…") {
                assert!(result_text.bottom() <= footer.top());
                assert!(result_text.top() >= footer.top() - 50.0);
                return;
            }
        } else {
            closed_layout = Some((footer, settings));
        }
    }
    panic!("update result should be visible above the refresh button");
}

#[test]
fn library_orders_sizes_with_unavailable_files_last() {
    let entries: Vec<HistoryEntry> = ["small", "missing", "large"]
        .into_iter()
        .map(|file| serde_json::from_value(serde_json::json!({"file":file,"time":""})).unwrap())
        .collect();
    let mut rows: Vec<_> = (0..entries.len()).collect();
    let sizes = HashMap::from([
        ("large".into(), Some((1_100_000_000, None))),
        ("small".into(), Some((2_350_000, None))),
    ]);
    sort_library_entries(&mut rows, &entries, LibrarySort::Largest, &sizes);
    assert_eq!(entries[rows[0]].file, "large");
    assert_eq!(entries[rows[2]].file, "missing");
    sort_library_entries(&mut rows, &entries, LibrarySort::Smallest, &sizes);
    assert_eq!(entries[rows[0]].file, "small");
    assert_eq!(entries[rows[2]].file, "missing");
    assert_eq!(format_library_size(12_300), "12 KB");
    assert_eq!(format_library_size(2_400_000), "2.4 MB");
    assert_eq!(format_library_size(1_100_000_000), "1.1 GB");
}

#[test]
fn audio_cards_use_their_own_format() {
    for (file, label) in [
        ("one.m4a", "M4A"),
        ("two.Flac", "FLAC"),
        ("three.wav", "WAV"),
    ] {
        let entry: HistoryEntry =
            serde_json::from_value(serde_json::json!({"file": file, "time": ""})).unwrap();
        assert_eq!(clip_format(&entry), label);
        assert!(crate::core::edit::is_audio(Path::new(file)));
    }
}

#[test]
fn unavailable_outputs_stay_removable_but_do_not_count() {
    let selected = vec!["Headset".into(), "Speakers".into()];
    let connected = vec!["Speakers".into()];
    assert_eq!(
        output_choices(&connected, &selected),
        ["Speakers", "Headset"]
    );
    assert_eq!(connected_outputs(&selected, &connected), 1);
    assert_eq!(connected_outputs(&selected, &[]), 0);
    assert!(meter_hint(AppStatus::Paused).is_some());
    assert!(meter_hint(AppStatus::Waiting).is_some());
    assert!(meter_hint(AppStatus::Blocked).is_some());
    assert!(meter_hint(AppStatus::Listening).is_none());
}

#[test]
fn setup_only_promises_available_commands() {
    let mut s = Settings {
        hype_phrases: true,
        listen_mic: false,
        ..Settings::default()
    };
    assert!(voice_summary(&s, true).contains("Microphone off"));
    s.listen_mic = true;
    assert!(voice_summary(&s, false).contains("missing"));
    assert_eq!(voice_summary(&s, true), "Save by voice");
    s.phrases_off = voice::wanted_phrases(&s);
    assert!(voice_summary(&s, true).contains("No phrases"));
}

#[test]
fn voice_warning_follows_mic_and_enabled_commands() {
    let mut settings = Settings::default();
    settings.listen_mic = false;
    assert!(!voice_needs_mic(&settings));
    settings.voice_screenshot = Some(true);
    assert!(voice_needs_mic(&settings));
    settings.listen_mic = true;
    assert_eq!(voice_summary(&settings, true), "Save by voice");
    settings.listen_mic = false;
    settings.voice_screenshot = Some(false);
    settings.hype_phrases = true;
    assert!(voice_needs_mic(&settings));
    settings.phrases_off = voice::wanted_phrases(&settings);
    assert!(!voice_needs_mic(&settings));
    settings.voice_cancel = true;
    assert!(voice_needs_mic(&settings));
    settings.listen_mic = true;
    assert!(!voice_needs_mic(&settings));
}

#[test]
fn search_matches_renamed_clips_apps_and_dates_and_refreshes() {
    let mut entry: HistoryEntry = serde_json::from_value(serde_json::json!({
        "time": "2026-12-11T15:39:00", "game": "Roblox", "title": "Big Win", "status": "saved"
    }))
    .unwrap();
    entry.runtime_id = 7;
    let mut search = LibrarySearch::default();
    let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
    let mut matches = |entry: &HistoryEntry, day, q: &str| {
        search.query = q.into();
        let mut entries = vec![0];
        search.filter(&mut entries, std::slice::from_ref(entry), day);
        !entries.is_empty()
    };
    for q in [
        " WIN  big ",
        "robl win",
        "Dec 11",
        "December 11",
        "12/11/2026",
        "2026-12-11",
        "today",
        "3:39 PM",
    ] {
        assert!(matches(&entry, today, q), "{q}");
    }
    assert!(!matches(&entry, today, "Roblox yesterday"));
    assert!(matches(&entry, today.succ_opt().unwrap(), "yesterday"));
    entry.title = "Final".into();
    assert!(!matches(&entry, today.succ_opt().unwrap(), "win"));
    assert!(matches(&entry, today.succ_opt().unwrap(), "final"));
    entry.game.clear();
    entry.runtime_id = 8;
    assert!(matches(&entry, today, "desktop"));
    assert!(matches(&entry, today, "  "));
}

#[test]
fn resolution_menu_follows_the_selected_display_height() {
    for (height, expected) in [(0, 1), (768, 4), (1080, 5), (1440, 6), (2160, 7), (2880, 7)] {
        let choices = resolution_options(height);
        assert_eq!(choices.len(), expected);
        assert_eq!(choices.last(), Some(&("Native", "native")));
        assert_eq!(choices.iter().any(|(_, v)| *v == "1440p"), height >= 1440);
        assert_eq!(choices.iter().any(|(_, v)| *v == "2160p"), height >= 2160);
    }
}

#[test]
fn quality_menu_exposes_and_selects_every_resolution() {
    let ctx = egui::Context::default();
    theme::apply_theme(&ctx);
    let mut selected = "1080p";
    let mut render = |events| {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                choice(ui, "resolution", &mut selected, &resolution_options(2160));
            });
        });
        (output, selected)
    };
    let click = |pos| {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    };
    render(vec![]);
    for (label, value) in resolution_options(2160) {
        render(click(Pos2::new(100., 22.)));
        render(vec![]);
        let (output, _) = render(vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label && t.pos.y > 40. => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {label}"));
        assert_eq!(render(click(pos)).1, value);
        render(vec![]);
    }
}

#[test]
fn library_search_keyboard_and_clear_control() {
    let ctx = egui::Context::default();
    let mut search = LibrarySearch::default();
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    let mut frame = |events: Vec<egui::Event>| {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    search.field(ui, 280.0, true);
                    assert!(ui.next_widget_position().x >= 280.0);
                });
            });
        });
        search.query.clone()
    };
    frame(vec![]);
    frame(vec![key(egui::Key::F, egui::Modifiers::CTRL)]);
    assert_eq!(frame(vec![egui::Event::Text("Test".into())]), "Test");
    assert_eq!(
        frame(vec![key(egui::Key::Escape, egui::Modifiers::NONE)]),
        ""
    );
    frame(vec![key(egui::Key::F, egui::Modifiers::CTRL)]);
    frame(vec![egui::Event::Text("Test".into())]);
    let pos = Pos2::new(273.0, 23.0);
    for pressed in [true, false] {
        frame(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
    assert_eq!(frame(vec![]), "");
}

#[test]
fn library_search_clear_caches_keeps_query_and_rebuilds() {
    let mut search = LibrarySearch::default();
    search.query = "valorant".to_string();
    search.subtitles_enabled = true;
    let entry: HistoryEntry = serde_json::from_value(serde_json::json!({
        "time": "",
        "game": "VALORANT",
        "title": "Ace clutch",
        "status": "saved"
    }))
    .unwrap();
    let history = vec![entry];
    let today = chrono::Local::now().date_naive();

    let mut matched = vec![0];
    let _ = search.filter(&mut matched, &history, today);
    assert_eq!(matched, vec![0]);
    assert!(!search.index.is_empty());
    assert!(search.draft_hashes.is_some());

    search.clear_caches();
    assert_eq!(search.query, "valorant");
    assert!(search.index.is_empty());
    assert!(search.sub_index.is_empty());
    assert!(search.draft_hashes.is_none());

    let mut rebuilt = vec![0];
    let _ = search.filter(&mut rebuilt, &history, today);
    assert_eq!(rebuilt, vec![0]);
    assert!(!search.index.is_empty());
}

#[test]
fn library_counts_kept_clips_by_frequency_then_name() {
    let entries: Vec<HistoryEntry> = [
        ("Roblox", "saved"),
        ("Fortnite", "saved"),
        (" Roblox ", "unchecked"),
        ("", "saved"),
        ("Fortnite", "failed"),
        ("Fortnite", "not_funny"),
    ]
    .into_iter()
    .map(|(game, status)| {
        serde_json::from_value(serde_json::json!({
            "time":"", "game":game, "status":status
        }))
        .unwrap()
    })
    .collect();
    let choices = game_choices(
        &entries
            .iter()
            .filter(|entry| entry.is_kept())
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        choices
            .iter()
            .map(|(g, n)| (g.label(), *n))
            .collect::<Vec<_>>(),
        [
            ("All apps", 4),
            ("Roblox", 2),
            ("Desktop", 1),
            ("Fortnite", 1)
        ]
    );
}

#[test]
fn library_grid_uses_three_columns_at_fullscreen_width() {
    assert_eq!(library_columns(570.0, false), 1);
    assert_eq!(library_columns(990.0, false), 2);
    assert_eq!(library_columns(990.0, true), 3);
    assert_eq!(library_columns(1350.0, false), 3);
    assert_eq!(library_columns(680.0, true), 2);
}

#[test]
fn changelog_wraps_long_notes_within_the_scroll_view() {
    let ctx = egui::Context::default();
    theme::apply_theme(&ctx);
    let line = "A long release note must remain readable all the way to the last word. ".repeat(4);
    let releases = [whatsnew::ReleaseEntry {
        version: version::VERSION.to_string(),
        lines: vec![line.clone()],
    }];
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 480.0))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let scroll = egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| show_release_notes(ui, &releases));
                assert!(scroll.content_size.x <= scroll.inner_rect.width() + 1.0);
            });
        },
    );
    let (text, clip) = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == line => {
                Some((text, shape.clip_rect))
            }
            _ => None,
        })
        .expect("release note should be painted");
    assert!(text.galley.rows.len() > 1);
    assert!(text.pos.x >= clip.left());
    assert!(text.pos.x + text.galley.size().x <= clip.right() + 1.0);
}

#[test]
fn calibration_summary_uses_five_minute_interval() {
    assert_eq!(call_summary(60), "60 matches · about every 5 s");
    assert_eq!(call_summary(1), "1 match");
    assert_eq!(call_summary(0), "No matches");
}

#[test]
fn library_filter_and_sort_setting_roundtrip() {
    assert_eq!(
        HistoryGameFilter::from_setting(None),
        HistoryGameFilter::All
    );
    assert_eq!(
        HistoryGameFilter::from_setting(Some("")),
        HistoryGameFilter::NoGame
    );
    assert_eq!(HistoryGameFilter::NoGame.label(), "Desktop");
    assert_eq!(
        HistoryGameFilter::from_setting(Some("Roblox")),
        HistoryGameFilter::Game("Roblox".into())
    );
    assert_eq!(HistoryGameFilter::All.to_setting(), None);
    assert_eq!(HistoryGameFilter::NoGame.to_setting().as_deref(), Some(""));
    assert_eq!(
        HistoryGameFilter::Game("Roblox".into())
            .to_setting()
            .as_deref(),
        Some("Roblox")
    );

    for sort in [
        LibrarySort::Newest,
        LibrarySort::Largest,
        LibrarySort::Smallest,
    ] {
        assert_eq!(LibrarySort::from_setting(sort.to_setting()), sort);
    }
}

#[test]
fn frame_rates_follow_the_display() {
    let (fps, options, hint) = frame_rate_choices(240, 60);
    assert_eq!(fps, 60, "a 60 Hz display records at its top rate");
    assert_eq!(options, [("30 fps", 30), ("60 fps", 60)]);
    assert!(hint.contains("60 fps"));
    let (_, _, hint) = frame_rate_choices(60, 240);
    assert!(hint.contains("60 fps") && !hint.contains("240"));
    let (fps, options, hint) = frame_rate_choices(240, 239);
    assert_eq!(fps, 240);
    assert_eq!(options.last(), Some(&("240 fps", 240)));
    assert!(hint.contains("240 fps"));
    assert_eq!(frame_rate_choices(360, 165).0, 120);
}

#[test]
fn delete_unsaved_labels_follow_filters_and_report_failures() {
    let roblox = HistoryGameFilter::Game("Roblox".into());
    assert_eq!(
        delete_unsaved_label(&HistoryGameFilter::All),
        "Delete Unsaved Clips"
    );
    assert_eq!(delete_unsaved_label(&roblox), "Delete Unsaved Roblox Clips");
    assert_eq!(
        delete_unsaved_label(&HistoryGameFilter::Game(
            "A Very Long Game Name Here".into()
        )),
        "Delete Unsaved Clips"
    );
    assert_eq!(delete_unsaved_scope(&HistoryGameFilter::All, false), None);
    assert_eq!(
        delete_unsaved_scope(&roblox, true).as_deref(),
        Some("Only Roblox clips matching your search are included.")
    );

    let done = BulkRecycle {
        removed: vec![1, 2, 3],
        recycled: 3,
        failed: 0,
    };
    assert_eq!(
        unsaved_delete_message(&done, true),
        "Moved 3 clips to the Recycle Bin."
    );
    let partial = BulkRecycle {
        removed: vec![1],
        recycled: 1,
        failed: 2,
    };
    assert_eq!(
        unsaved_delete_message(&partial, true),
        "Moved 1 clip to the Recycle Bin. 2 clips couldn't be moved and stay in your Library."
    );
    let none = BulkRecycle {
        removed: vec![],
        recycled: 0,
        failed: 1,
    };
    assert_eq!(
            unsaved_delete_message(&none, false),
            "1 clip couldn't be moved and stays in your Library. Library changes will be saved automatically."
        );
}

#[test]
fn finishing_progress_and_storage_labels() {
    assert_eq!(
        finishing_progress_label((1, 8)),
        "Finishing clip \u{00b7} 8s remaining"
    );
    assert_eq!(
        finishing_progress_label((2, 5)),
        "Finishing 2 clips \u{00b7} 5s remaining"
    );
    assert_eq!(
        format_storage_summary(clips::StorageSummary {
            used_bytes: 1_200_000_000,
            free_bytes: Some(50_000_000_000),
        }),
        "1.2 GB used \u{00b7} 50.0 GB free"
    );
}

#[test]
fn player_html_keeps_mute_icon_and_spacebar_on_range_inputs() {
    let html = include_str!("../player.html");
    assert!(html.contains(r#"icon(muted ? "sound" : "silent")"#));
    assert!(html.contains(r#"input:not([type="range"])"#));
    assert!(html.contains("function prepareSuspend(token)"));
    assert!(html.contains(r#"send("suspend_ack:" + token)"#));
    assert!(html.contains("function resumeSuspend()"));
    assert!(html.contains("flushDraft(true)"));
}

#[test]
fn suspended_restore_modal_copy_covers_missing_replaced_webview_and_exit_actions() {
    use crate::ui::{bridge::ExitAction, player::RestoreFailure};
    let (h, b, d) =
        suspended_restore_modal_copy(&RestoreFailure::Missing, "My Clip", true, false, None);
    assert_eq!(h, "Clip file unavailable");
    assert!(b.contains("My Clip") && b.contains("unsaved edits"));
    assert_eq!(d, "Discard edits");

    let (h, b, d) = suspended_restore_modal_copy(
        &RestoreFailure::Replaced,
        "My Clip",
        true,
        true,
        Some(ExitAction::Quit),
    );
    assert_eq!(h, "Original clip was replaced");
    assert!(b.contains("different file"));
    assert_eq!(d, "Discard & Quit");

    let (h, _, d) = suspended_restore_modal_copy(
        &RestoreFailure::WebViewFailed("init error".into()),
        "My Clip",
        false,
        true,
        Some(ExitAction::Restart),
    );
    assert_eq!(h, "Couldn't reopen editor");
    assert_eq!(d, "Close & Restart");
}

#[cfg(test)]
mod format_ui_tests {
    use super::*;

    #[test]
    fn home_offers_the_right_actions() {
        let idle = HomeActions::new(false, None, Some(true), Some(false));
        assert_eq!(
            idle,
            HomeActions {
                resume: true,
                record: Some("Record desktop"),
                ..Default::default()
            }
        );
        let live = HomeActions::new(true, None, Some(false), Some(false));
        assert_eq!(
            live,
            HomeActions {
                pause: true,
                save: Some(false),
                record: Some("Record"),
                ..Default::default()
            }
        );
        // A manual recording can run while detection is paused, and can't be stopped twice.
        for running in [true, false] {
            let busy = HomeActions::new(running, Some("Saving\u{2026}"), None, Some(true));
            assert_eq!(
                busy,
                HomeActions {
                    stop: Some(false),
                    ..Default::default()
                }
            );
            assert_eq!(
                HomeActions::new(running, Some("Recording 0:04"), None, None).stop,
                Some(true)
            );
        }
    }

    #[test]
    fn an_imported_clip_is_labeled_with_its_game() {
        let mut entry: HistoryEntry = serde_json::from_value(serde_json::json!({
            "time": "2026-12-11T15:39:00", "status": "imported"
        }))
        .unwrap();
        assert_eq!(clip_kind(&entry), "Imported");
        entry.game = "Roblox".into();
        assert_eq!(clip_kind(&entry), "Roblox");
    }

    #[test]
    fn card_lengths_cover_short_clips_and_long_imports() {
        assert_eq!(clip_duration(0), "");
        assert_eq!(clip_duration(30), "0:30");
        assert_eq!(clip_duration(1093), "18:13");
        assert_eq!(clip_duration(3725), "1:02:05");
    }

    #[test]
    fn forward_limit_displays_seconds_only() {
        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut back = 60;
                let mut forward = 60;
                clip_length_control(ui, &mut back, 5..=MAX_LOOKBACK_SECS, 30);
                clip_length_control(ui, &mut forward, 0..=60, 10);
            });
        });
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            labels.contains(&"60s (1m)") && labels.contains(&"60s"),
            "{labels:?}"
        );
    }

    #[test]
    fn exact_minutes_also_show_minutes() {
        assert_eq!(clip_length_label(60), "60s (1m)");
        assert_eq!(clip_length_label(120), "120s (2m)");
        assert_eq!(clip_length_label(124), "124s");
        assert_eq!(clip_length_label(360), "360s (6m)");
    }

    #[test]
    fn relative_comparisons_adapt_to_current_selection() {
        // Video format: H.264 vs AV1 / HEVC
        assert_eq!(
            relative_size_badge(
                video_format_weight(VideoCodec::Av1),
                video_format_weight(VideoCodec::H264)
            ),
            "~45% smaller"
        );
        assert_eq!(
            relative_size_badge(
                video_format_weight(VideoCodec::H264),
                video_format_weight(VideoCodec::Av1)
            ),
            "~80% bigger"
        );
        assert_eq!(
            relative_size_badge(
                video_format_weight(VideoCodec::Hevc),
                video_format_weight(VideoCodec::H264)
            ),
            "~35% smaller"
        );

        // Video size estimates at Medium vs Low / Max
        assert_eq!(
            relative_size_badge(video_quality_weight(2), video_quality_weight(8)),
            "~75% smaller"
        );
        assert_eq!(
            relative_size_badge(video_quality_weight(25), video_quality_weight(8)),
            "~3\u{00d7} bigger"
        );
        assert_eq!(quality_preset(4), 2);
        assert_eq!(quality_preset(8), 8);
        assert_eq!(quality_preset(15), 15);
        assert_eq!(quality_preset(25), 25);

        // Audio format: WAV vs M4A / FLAC
        assert_eq!(
            relative_size_badge(
                audio_format_weight(AudioFormat::M4a),
                audio_format_weight(AudioFormat::Wav)
            ),
            "~90% smaller"
        );
        assert_eq!(
            relative_size_badge(
                audio_format_weight(AudioFormat::Flac),
                audio_format_weight(AudioFormat::Wav)
            ),
            "~45% smaller"
        );
        assert_eq!(
            relative_size_badge(
                audio_format_weight(AudioFormat::Wav),
                audio_format_weight(AudioFormat::M4a)
            ),
            "~10\u{00d7} bigger"
        );
    }

    #[test]
    fn settings_search_ranks_v242_settings_and_handles_typos() {
        let bitrate = search_settings_items("bitr");
        assert_eq!(bitrate.first().map(|i| i.title), Some("Bitrate"));
        assert_eq!(bitrate.first().map(|i| i.page), Some(NavPage::Video));

        let typo_bitrate = search_settings_items("bitarte");
        assert_eq!(typo_bitrate.first().map(|i| i.title), Some("Bitrate"));

        let per_app = search_settings_items("per-app");
        assert_eq!(
            per_app.first().map(|i| i.title),
            Some("Selected apps (per-app audio)")
        );
        assert_eq!(per_app.first().map(|i| i.page), Some(NavPage::Audio));

        let spotify = search_settings_items("spotify");
        assert_eq!(
            spotify.first().map(|i| i.title),
            Some("Selected apps (per-app audio)")
        );

        let subs = search_settings_items("subtitls");
        assert_eq!(subs.first().map(|i| i.title), Some("Subtitles"));
        assert_eq!(
            subs.first().map(|i| i.page),
            Some(NavPage::Settings(SettingsTab::General))
        );

        let cohere = search_settings_items("cohere");
        assert_eq!(
            cohere.first().map(|i| i.title),
            Some("Cohere Transcribe 2 Nano")
        );
        assert_eq!(
            cohere.first().map(|i| i.page),
            Some(NavPage::Settings(SettingsTab::Labs))
        );

        let valorant = search_settings_items("valorant");
        assert_eq!(
            valorant.first().map(|i| i.title),
            Some("Capture-block exceptions")
        );
    }

    #[test]
    fn settings_search_keyboard_nav_and_clear() {
        let dir = tempfile::tempdir().unwrap();
        let ctrl = Arc::new(Mutex::new(Controller::new(Settings {
            running: false,
            setup_done: true,
            audio_clips_folder: dir.path().display().to_string(),
            ..Settings::default()
        })));
        let toast = crate::ui::toast::ToastOverlay::start(ctrl.lock().toast_action_tx.clone());
        let bridge = AppBridge::new(ctrl, Arc::clone(&toast), crate::ui::tray::TrayController::preview(), false);
        let mut app = ClipItApp::new(bridge, false, false);
        app.page = NavPage::Audio;

        let ctx = egui::Context::default();
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let mut run = |events: Vec<egui::Event>| -> (String, NavPage) {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 760.0))),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                app.settings_dialog(ctx, false, |_, _| {});
            });
            (app.settings_search.clone(), app.page)
        };

        run(vec![]);
        run(vec![key(egui::Key::F, egui::Modifiers::CTRL)]);
        assert_eq!(run(vec![egui::Event::Text("bitarte".into())]).0, "bitarte");
        let (query, page) = run(vec![key(egui::Key::Enter, egui::Modifiers::NONE)]);
        assert_eq!(page, NavPage::Video);
        assert!(query.is_empty());

        // Escape clears an active search before closing Settings.
        run(vec![key(egui::Key::F, egui::Modifiers::CTRL)]);
        assert_eq!(run(vec![egui::Event::Text("spotify".into())]).0, "spotify");
        let (query, page) = run(vec![key(egui::Key::Escape, egui::Modifiers::NONE)]);
        assert!(query.is_empty());
        assert_eq!(page, NavPage::Video);

        toast.stop();
    }
}
