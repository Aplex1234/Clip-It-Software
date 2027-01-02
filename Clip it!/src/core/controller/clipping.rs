use super::*;

impl Controller {
    pub(super) fn same_hotkey(a: &str, b: &str) -> bool {
        let a = a.trim();
        let b = b.trim();
        if a.is_empty() || b.is_empty() {
            return false;
        }
        match (
            crate::core::hotkey::parse_hotkey(a),
            crate::core::hotkey::parse_hotkey(b),
        ) {
            (Some(ka), Some(kb)) => ka == kb,
            _ => a.eq_ignore_ascii_case(b),
        }
    }

    pub(super) fn apply_recorded_hotkey(&mut self, setting: &str, combo: &str) {
        let s = self.settings_arc();
        if matches!(setting, "editor_undo" | "editor_redo")
            && crate::core::hotkey::parse_hotkey(combo).is_none_or(|k| {
                matches!(k.vk, 0x13 | 0x14 | 0x1B | 0x2C | 0x60..=0x6F | 0x90 | 0x91)
            })
        {
            self.show_or_defer_info(
                "Choose another shortcut",
                "Use a letter, number or function key.",
            );
            self.register_hotkeys();
            return;
        }
        let shortcuts = [
            ("hotkey", &s.hotkey, "Clip shortcut"),
            ("pause_hotkey", &s.pause_hotkey, "Pause / Resume"),
            (
                "recording_hotkey",
                &s.recording_hotkey,
                "Start / stop recording",
            ),
            ("screenshot_hotkey", &s.screenshot_hotkey, "Screenshot"),
            ("editor_undo", &s.editor_undo, "Undo edit"),
            ("editor_redo", &s.editor_redo, "Redo edit"),
        ];
        if let Some((_, _, label)) = shortcuts
            .iter()
            .find(|(key, value, _)| *key != setting && Self::same_hotkey(combo, value))
        {
            self.show_or_defer_info(
                "Shortcut already in use",
                &format!("{} is already used for {label}", hotkey_label(combo)),
            );
        } else {
            self.mutate_settings(|s| match setting {
                "hotkey" => s.hotkey = combo.into(),
                "pause_hotkey" => s.pause_hotkey = combo.into(),
                "recording_hotkey" => s.recording_hotkey = combo.into(),
                "screenshot_hotkey" => s.screenshot_hotkey = combo.into(),
                "editor_undo" => s.editor_undo = combo.into(),
                "editor_redo" => s.editor_redo = combo.into(),
                _ => {}
            });
        }
        self.register_hotkeys();
    }

    pub fn toggle_pause(&mut self) {
        let next = !self.settings.read().running;
        if self.manual_active() {
            if self.confirm_recording_change()
                || self.recording_change.as_ref().is_some_and(|c| c.confirmed)
            {
                return;
            }
            if !self
                .pause_confirm
                .take()
                .is_some_and(|t| t.elapsed() < Duration::from_secs(5))
            {
                if !self.has_live_prompt() {
                    self.pause_confirm = Some(Instant::now());
                    self.show_info_for(
                        "This will end the recording",
                        "Repeat within 5 seconds to stop, save and change detection.",
                        Duration::from_secs(5),
                    );
                }
                return;
            }
            self.mutate_settings(|s| s.running = next);
            self.resolve_recording_change(true);
            return;
        }
        self.mutate_settings(|s| s.running = next);
        let pause_hk = self.settings.read().pause_hotkey.clone();
        let sub = if next {
            "Listening for laughs again".to_string()
        } else if pause_hk.is_empty() {
            "Click Resume to listen again".to_string()
        } else {
            format!("Press {} to resume", hotkey_label(&pause_hk))
        };
        self.show_info(
            if next {
                "Detection on"
            } else {
                "Detection paused"
            },
            &sub,
        );
    }

    pub(super) fn on_hotkey_pressed(&mut self) {
        self.hotkey_presses = self.hotkey_presses.wrapping_add(1);
        let s = self.settings.read().clone();
        let has_popup = self
            .toast
            .as_ref()
            .map(|t| !t.is_test && matches!(t.mode, ToastMode::Ask | ToastMode::Pending))
            .unwrap_or(false);
        if has_popup {
            log::info!("clip (you pressed the hotkey)");
            self.clip();
        } else if s.running {
            log::info!("clip (manual hotkey)");
            let title = if s.use_video_mode() {
                "Video clip"
            } else {
                "Audio clip"
            };
            self.clip_now("Hotkey", "button", Some(title), false);
        }
    }

    pub(super) fn on_pad(&mut self, info: PadButton) {
        if self.pad_capture_until.is_some() {
            self.stop_pad_capture();
            log::info!("clip button: {}", gamepad::label(&info));
            self.mutate_settings(|s| s.pad_button = Some(info));
            return;
        }
        let s = self.settings.read().clone();
        let Some(bound) = s.pad_button.as_ref() else {
            return;
        };
        if !gamepad::same_button(&info, bound) {
            return;
        }
        let has_popup = self
            .toast
            .as_ref()
            .map(|t| !t.is_test && matches!(t.mode, ToastMode::Ask | ToastMode::Pending))
            .unwrap_or(false);
        if has_popup {
            log::info!("clip (controller button)");
            self.clip();
        } else if s.pad_mode == "always" {
            log::info!("clip (controller button, no popup)");
            let label = if info.name.is_empty() {
                "Controller"
            } else {
                &info.name
            };
            self.clip_now(label, "button", Some("Clip button"), false);
        }
    }

    pub(super) fn clip_app(&mut self) -> Option<String> {
        let settings = self.settings_arc();
        if !settings.use_video_mode() {
            return self.game.clone();
        }
        let (name, reason) = match capture_monitor(&settings) {
            Some(target) => video_clip_decision(
                &settings,
                target,
                winutil::foreground_window().as_ref(),
                winutil::open_windows,
            ),
            None => (None, "Desktop (capture display unavailable)".into()),
        };
        self.last_clip_decision = Some(format!(
            "{} | display {} | {reason}",
            chrono::Local::now().format("%H:%M:%S"),
            settings.video_monitor
        ));
        name
    }

    pub(super) fn on_laugh(
        &mut self,
        key: Option<SourceKey>,
        sound: &str,
        title: Option<String>,
        label_override: Option<String>,
    ) {
        let now = now_unix();
        let s = self.settings.read().clone();
        if self.pending.is_some()
            || !s.running
            || self.engine.is_gated()
            || !detects_moment(&s, sound)
            || (now - self.last_prompt_unix) < s.detection().cooldown
        {
            return;
        }
        self.last_prompt_unix = now;
        let label = label_override.unwrap_or_else(|| {
            key.as_ref()
                .map(|k| k.short_label())
                .unwrap_or_else(|| "Audio".to_string())
        });
        let peak = key
            .as_ref()
            .map(|k| self.engine.source_peak(k))
            .unwrap_or(0.0);
        self.moment = Some(Moment {
            key,
            sound: sound.to_string(),
            source: label.clone(),
            game: self.clip_app(),
            sound_profile: s
                .detection_profiles
                .contains_key(&s.active_game)
                .then(|| s.active_game.clone()),
            auto: s.auto_clip,
            peak,
            rec_trigger_ts: self.engine.recorder.now_secs(),
            length: 0,
            why: String::new(),
            commit: 0,
        });

        if s.auto_clip && s.clip_delay > 0.0 {
            self.pending = Some(PendingAutoClip {
                start_unix: now,
                last_unix: now,
            });
            self.show_toast(ToastMode::Pending, &label, sound, false, title);
            self.sync_buffer_retention();
        } else if s.auto_clip {
            self.show_toast(ToastMode::Saving, &label, sound, false, title);
            self.clip();
        } else {
            self.show_toast(ToastMode::Ask, &label, sound, false, title);
            self.sync_buffer_retention();
        }
    }

    pub(super) fn on_group_laugh(&mut self, key: SourceKey, sound: &str, others: Vec<SourceKey>) {
        let mut keys = vec![key.clone()];
        for o in others {
            if !keys.contains(&o) {
                keys.push(o);
            }
        }
        keys.sort_by_key(|k| k.kind != crate::core::recorder::SourceKind::Mic);
        let (sname, _) = sound_names(sound);
        let title = if sound == "laughter" {
            "Group laugh".to_string()
        } else {
            format!("Group {}", sname.to_lowercase())
        };
        let names: Vec<String> = keys
            .iter()
            .map(|k| {
                if k.kind == crate::core::recorder::SourceKind::Mic {
                    "You".to_string()
                } else {
                    k.short_label()
                }
            })
            .collect();
        self.on_laugh(Some(key), sound, Some(title), Some(names.join(" + ")));
    }

    pub(super) fn on_voice(&mut self, ev: VoiceHeard) {
        let settings = self.settings_arc();
        match ev.kind {
            VoiceKind::Cancel if settings.voice_cancel => self.on_voice_cancel(&ev.text),
            VoiceKind::Clip
                if settings.hype_phrases && wanted_phrases(&settings).contains(&ev.text) =>
            {
                if crate::core::crashlog::DETAILED.load(std::sync::atomic::Ordering::Relaxed) {
                    log::info!("clip (you said {:?})", ev.text);
                } else {
                    log::info!("clip (voice command)");
                }
                self.clip_voice("Your mic", "hype");
            }
            VoiceKind::Screenshot
                if screenshot_enabled(&settings)
                    && crate::core::voice::wanted_screenshot_phrases(&settings)
                        .contains(&ev.text)
                    && settings.listen_mic
                    && self.status() == AppStatus::Listening =>
            {
                self.take_screenshot(settings, "Voice");
            }
            _ => {}
        }
    }

    pub(super) fn take_screenshot(&mut self, settings: Arc<Settings>, source: &'static str) {
        if self.screenshot_workers.len() >= 3 {
            self.show_or_defer_info("Still saving screenshots", "Try again in a moment");
            return;
        }
        let game = self.clip_app().unwrap_or_default();
        let time = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let video = Arc::clone(&self.video_recorder);
        match std::thread::Builder::new()
            .name("screenshot".into())
            .spawn(move || {
                let saved = crate::core::screenshot::save(&settings, Some(&video))?;
                let entry = HistoryEntry {
                    time,
                    game,
                    file: saved.path.to_string_lossy().into_owned(),
                    sound: "screenshot".into(),
                    source: source.into(),
                    status: "saved".into(),
                    title: String::new(),
                    score: 0.0,
                    auto: false,
                    length: 0,
                    why: String::new(),
                    favorite: false,
                    cleanup: None,
                    file_id: None,
                    runtime_id: 0,
                };
                Ok(ScreenshotResult {
                    entry,
                    clipboard_failed: saved.clipboard_failed,
                })
            }) {
            Ok(worker) => self.screenshot_workers.push(worker),
            Err(err) => self.screenshot_failed(err.into()),
        }
    }

    pub(super) fn screenshot_failed(&mut self, error: anyhow::Error) {
        log::warn!("Screenshot failed: {error:#}");
        self.show_or_defer_info("Screenshot failed", "Check your monitor and clips folder");
    }

    pub(super) fn drain_screenshots(&mut self, wait: bool) {
        // Preserve capture order when several saves finish between ticks.
        while self
            .screenshot_workers
            .first()
            .is_some_and(|w| wait || w.is_finished())
        {
            let result = self
                .screenshot_workers
                .remove(0)
                .join()
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Screenshot worker stopped")));
            match result {
                Ok(saved) => {
                    let entry_id = self.next_history_id;
                    if !self.append_history(saved.entry) {
                        self.show_or_defer_info("Screenshot taken", "Retrying Library update");
                    } else if saved.clipboard_failed {
                        self.show_or_defer_info(
                            "Screenshot taken",
                            "Saved to Library. Clipboard unavailable.",
                        );
                    } else {
                        self.confirm_screenshot(ScreenshotNotice { entry_id });
                    }
                }
                Err(err) => self.screenshot_failed(err),
            }
        }
    }

    /// Quiet hands-free voice clip ("clip that"): pops a tiny 2-second confirmation pill
    /// (+ optional chime) immediately, then records any forward window and saves automatically
    /// in the background without bugging the user again.
    pub fn clip_voice(&mut self, label: &str, sound: &str) {
        if self.engine.is_gated() || !self.settings.read().running {
            return;
        }
        let has_popup = self
            .toast
            .as_ref()
            .map(|t| !t.is_test && matches!(t.mode, ToastMode::Ask | ToastMode::Pending))
            .unwrap_or(false);
        let now = now_unix();
        self.pending = None;
        self.last_prompt_unix = now;
        if !has_popup || self.moment.is_none() {
            self.moment = Some(Moment {
                key: None,
                sound: sound.to_string(),
                source: label.to_string(),
                game: self.clip_app(),
                sound_profile: None,
                auto: false,
                peak: 0.0,
                rec_trigger_ts: self.engine.recorder.now_secs(),
                length: 0,
                why: String::new(),
                commit: 0,
            });
        }
        let forward = self.settings.read().audio_clip_forward;
        if forward > 0 {
            self.show_clip_ack(f64::from(forward), true);
        } else {
            // Nothing left to record, so the first thing to say is "Clipped".
            self.instant_clip = Some(Instant::now());
            if has_popup {
                self.toast = None;
                self.toast_dirty = true;
            }
        }
        self.clip_inner(true);
    }

    pub fn clip_now(&mut self, label: &str, sound: &str, title: Option<&str>, force: bool) {
        if self.engine.is_gated() {
            self.explain_blocked_clip();
            return;
        }
        let has_popup = self
            .toast
            .as_ref()
            .map(|t| !t.is_test && matches!(t.mode, ToastMode::Ask | ToastMode::Pending))
            .unwrap_or(false);
        if has_popup {
            self.clip();
            return;
        }
        if !self.settings.read().running && !force {
            return;
        }
        let now = now_unix();
        self.pending = None;
        self.last_prompt_unix = now;
        self.moment = Some(Moment {
            key: None,
            sound: sound.to_string(),
            source: label.to_string(),
            game: self.clip_app(),
            sound_profile: None,
            auto: false,
            peak: 0.0,
            rec_trigger_ts: self.engine.recorder.now_secs(),
            length: 0,
            why: String::new(),
            commit: 0,
        });
        self.show_toast(
            ToastMode::Saving,
            label,
            sound,
            false,
            title.map(str::to_string),
        );
        self.clip();
    }

    pub(super) fn tick_pending(&mut self) {
        let Some(mut pend) = self.pending.clone() else {
            return;
        };
        let now = now_unix();
        if let Some(m) = self.moment.as_mut() {
            if let Some(k) = &m.key {
                m.peak = m.peak.max(self.engine.source_peak(k));
            }
        }
        let laughing = self.engine.laughing(now);
        if laughing {
            pend.last_unix = pend.last_unix.max(self.engine.last_activity());
        }
        let s = self.settings.read().clone();
        let mut remaining = s.clip_delay - (now - pend.last_unix);
        if s.max_wait > 0.0 && (now - pend.start_unix) >= s.max_wait {
            remaining = 0.0;
        }
        self.pending = Some(pend);
        if let Some(t) = self.toast.as_mut() {
            t.remaining_secs = remaining.max(0.0);
            t.total_secs = s.clip_delay.max(0.1);
            t.laughing = laughing && remaining > 0.0;
            t.level = self.engine.max_level();
            let (_, still) = sound_names(&t.sound);
            t.subtitle = if t.laughing {
                format!("{}…", still)
            } else {
                format!("Saving in {:.0}s · {}", remaining.ceil().max(1.0), t.source)
            };
            self.toast_dirty = true;
        }
        if remaining <= 0.0 {
            self.clip();
        }
    }

    pub(super) fn tick_forward_clips(&mut self) {
        if self.forward_clips.is_empty() {
            return;
        }
        let now_rec = self.engine.recorder.now_secs();
        let mut ready = Vec::new();
        let mut remaining = Vec::new();
        for fc in self.forward_clips.drain(..) {
            let caught_up = !fc.settings.use_video_mode()
                || self
                    .video_recorder
                    .latest_buffered_ts()
                    .is_some_and(|end| end >= fc.target_rec_ts);
            if now_rec >= fc.target_rec_ts && (caught_up || now_rec >= fc.target_rec_ts + 1.0) {
                ready.push(fc);
            } else {
                remaining.push(fc);
            }
        }
        self.forward_clips = remaining;
        if ready.is_empty() {
            return;
        }
        // Launch all ready savers BEFORE updating buffer retention so start pins transfer
        // seamlessly into `in_flight_save_pins` without any unpinned window.
        for fc in ready {
            self.finish_clip_window_with_settings(
                fc.settings,
                fc.start_rec_ts,
                fc.target_rec_ts,
                &fc.sound_key,
                &fc.game_name,
                fc.moment,
                fc.silent,
                fc.toast_id,
            );
        }
        self.sync_buffer_retention();
        if self.forward_clips.is_empty() && self.engine.is_gated() {
            // Stops capturing new frames while gated; defers clearing the video ring
            // if any video-mux worker is still in flight (`sync_video_recorder` handles this).
            self.sync_video_recorder();
        }
    }

    #[cfg(test)]
    pub(super) fn finish_audio_clip_window(
        &mut self,
        start_rec_ts: f64,
        end_rec_ts: f64,
        sound_key: &str,
        game_name: &str,
        moment: Option<Moment>,
        silent: bool,
    ) {
        let s = self.settings.read().clone();
        let toast_id = if silent {
            None
        } else {
            self.toast.as_ref().map(|t| t.id)
        };
        self.finish_clip_window_with_settings(
            s,
            start_rec_ts,
            end_rec_ts,
            sound_key,
            game_name,
            moment,
            silent,
            toast_id,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn finish_clip_window_with_settings(
        &mut self,
        s: Settings,
        start_rec_ts: f64,
        end_rec_ts: f64,
        sound_key: &str,
        game_name: &str,
        moment: Option<Moment>,
        silent: bool,
        toast_id: Option<u64>,
    ) {
        let is_video = s.use_video_mode();
        if is_video && !silent {
            if let Some(t) = self.toast.as_mut() {
                if toast_id.is_some() && Some(t.id) == toast_id {
                    t.mode = ToastMode::Saving;
                    t.title = "Saving video…".to_string();
                    t.subtitle = "Writing MP4 clip".to_string();
                    t.expires_at = None;
                    self.toast_dirty = true;
                }
            }
        }
        let save_id = self.next_save_id;
        self.next_save_id += 1;
        self.in_flight_save_pins.insert(save_id, start_rec_ts);
        self.sync_buffer_retention();

        let vrec = Arc::clone(&self.video_recorder);
        let arec = Arc::clone(&self.engine.recorder);
        let tx = self.video_save_tx.clone();
        let sound_owned = sound_key.to_string();
        let game_owned = game_name.to_string();
        let game_fallback = game_owned.clone();
        let moment_fallback = moment.clone();
        match self.queue_save(Box::new(move || {
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if is_video {
                    vrec.save_clip_window(
                        &arec,
                        &s,
                        start_rec_ts,
                        end_rec_ts,
                        None,
                        &sound_owned,
                        &game_owned,
                    )
                } else {
                    arec.save_clip_window(
                        &s,
                        start_rec_ts,
                        end_rec_ts,
                        None,
                        &sound_owned,
                        &game_owned,
                    )
                }
                .map_err(|e| format!("{e:#}"))
            }))
            .unwrap_or_else(|_| Err("Clip saver crashed unexpectedly".to_string()));
            let _ = tx.send(VideoSaveResult {
                is_video,
                save_id,
                game_name: game_owned,
                moment,
                silent,
                toast_id,
                result: res,
            });
        })) {
            Ok(()) => {
                self.in_flight_video_saves += 1;
            }
            Err(QueueSaveError::Full) => {
                self.in_flight_save_pins.remove(&save_id);
                self.sync_buffer_retention();
                log::warn!("Couldn't save clip: too many clips are already waiting to finish");
                let mut moment = moment_fallback;
                if let Some(m) = moment.as_mut() {
                    m.why = "queue_full".to_string();
                }
                self.apply_toast_failed(toast_id, ClipFailureKind::QueueFull);
                self.record_history_for(moment, "failed", "");
            }
            Err(QueueSaveError::Spawn(e)) => {
                self.in_flight_save_pins.remove(&save_id);
                self.sync_buffer_retention();
                self.handle_save_outcome(
                    is_video,
                    &game_fallback,
                    moment_fallback,
                    silent,
                    toast_id,
                    Err(format!("Could not queue clip: {e}")),
                    false,
                );
            }
        }
    }

    pub(super) fn queue_save(&mut self, job: SaveJob) -> Result<(), QueueSaveError> {
        if self.save_queue.is_none() {
            let (tx, rx) = crossbeam_channel::bounded::<SaveJob>(16);
            let worker = std::thread::Builder::new()
                .name("clip-writer".into())
                .spawn(move || {
                    for save in rx {
                        save();
                    }
                })
                .map_err(QueueSaveError::Spawn)?;
            self.video_save_workers.push(worker);
            self.save_queue = Some(tx);
        }
        self.save_queue
            .as_ref()
            .unwrap()
            .try_send(job)
            .map_err(|_| QueueSaveError::Full)
    }

    pub(super) fn on_video_saved(&mut self, res: VideoSaveResult) {
        self.on_video_saved_inner(res, true, true);
    }

    pub(super) fn on_video_saved_inner(
        &mut self,
        res: VideoSaveResult,
        prewarm_thumb: bool,
        sync_recorder: bool,
    ) {
        self.in_flight_video_saves = self.in_flight_video_saves.saturating_sub(1);
        self.in_flight_save_pins.remove(&res.save_id);
        self.sync_buffer_retention();
        self.handle_save_outcome(
            res.is_video,
            &res.game_name,
            res.moment,
            res.silent,
            res.toast_id,
            res.result,
            prewarm_thumb,
        );
        if sync_recorder && self.in_flight_video_saves == 0 {
            self.sync_video_recorder();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn handle_save_outcome(
        &mut self,
        is_video: bool,
        game_name: &str,
        mut moment: Option<Moment>,
        silent: bool,
        toast_id: Option<u64>,
        result: Result<Option<(String, u32)>, String>,
        prewarm_thumb: bool,
    ) {
        let commit = moment.as_ref().map_or(0, |m| m.commit);
        if commit != 0 && self.cancelled_commits.remove(&commit) {
            self.instant_clip = None;
            // "Don't clip" arrived while this video was still being written.
            if let Ok(Some((path, actual))) = &result {
                if recycle_clip_file(path, winutil::move_to_recycle_bin).is_err() {
                    if let Some(m) = moment.as_mut() {
                        m.length = *actual;
                    }
                    self.record_history_for(moment, "saved", path);
                    if let Some(id) = self.history.last().map(|e| e.runtime_id) {
                        self.note_kept_clip(id);
                    }
                    self.show_or_defer_info(
                        "Clip was saved",
                        "Couldn't move it to the Recycle Bin",
                    );
                }
            }
            self.storage_cache.invalidate();
            return;
        }
        match result {
            Ok(Some((path, actual))) => {
                if let Some(m) = moment.as_mut() {
                    m.length = actual;
                }
                let g = if game_name.is_empty() {
                    None
                } else {
                    Some(game_name)
                };
                if !silent {
                    self.apply_toast_saved(toast_id, is_video, g, Some(actual));
                }
                let history_ok = self.record_history_for(moment, "saved", &path);
                if !history_ok {
                    self.warn_history_save_failure(toast_id);
                }
                if self.settings.read().clip_clipboard {
                    self.copy_new_clip(&path);
                }
                let saved_id = self.history.last().map(|e| e.runtime_id);
                if !silent {
                    if let Some(t) = self
                        .toast
                        .as_mut()
                        .filter(|t| Some(t.id) == toast_id && t.mode == ToastMode::Saved)
                    {
                        t.entry_id = saved_id;
                    }
                } else if let Some(id) = saved_id.filter(|_| history_ok) {
                    let notice = self.clipped.get_or_insert_with(|| ClippedNotice {
                        ids: Vec::new(),
                        since: Instant::now(),
                    });
                    notice.ids.push(id);
                    notice.since = Instant::now();
                }
                if let Some(w) = self
                    .cancel_window
                    .as_mut()
                    .filter(|w| commit != 0 && w.commit == commit)
                {
                    w.saved = saved_id;
                    w.until = Instant::now() + CANCEL_GRACE;
                }
                if is_video && prewarm_thumb {
                    let _ = self.thumb_cache.get_or_load(&path);
                }
            }
            Ok(None) => {
                if is_video {
                    log::warn!("no buffered video available to save");
                } else {
                    log::warn!("no buffered audio available to save");
                }
                if let Some(m) = moment.as_mut() {
                    if m.why.is_empty() {
                        m.why = if is_video { "no_video" } else { "no_audio" }.to_string();
                    }
                }
                self.apply_toast_failed(toast_id, ClipFailureKind::NoBuffer { is_video });
                self.record_history_for(moment, "failed", "");
            }
            Err(e) => {
                if is_video {
                    log::warn!("Couldn't save built-in video clip: {}", e);
                } else {
                    log::warn!("Couldn't save built-in audio clip: {}", e);
                }
                if let Some(m) = moment.as_mut() {
                    m.why = "write_error".to_string();
                }
                self.apply_toast_failed(toast_id, ClipFailureKind::WriteError { is_video });
                self.record_history_for(moment, "failed", "");
            }
        }
    }

    /// Another app can hold the clipboard, so never wait for it here. The newest clip always wins.
    pub(super) fn copy_new_clip(&mut self, path: &str) {
        let earlier = self.clip_copy.take();
        let path = std::path::PathBuf::from(path);
        self.clip_copy = std::thread::Builder::new()
            .name("clip-copy".into())
            .spawn(move || {
                if let Some(earlier) = earlier {
                    let _ = earlier.join();
                }
                crate::core::screenshot::copy_file(&path)
                    .inspect_err(|e| log::warn!("Couldn't copy the new clip: {e:#}"))
                    .is_ok()
            })
            .ok();
    }

    pub(super) fn finish_clip_copy(&mut self) {
        if let Some(copy) = self.clip_copy.take_if(|c| c.is_finished()) {
            if !copy.join().unwrap_or(false) {
                self.show_or_defer_info("Clip saved", "Couldn't copy it to the clipboard");
            }
        }
    }

    pub fn clip(&mut self) {
        self.clip_inner(false);
    }

    pub(super) fn clip_inner(&mut self, quiet: bool) {
        self.voice.stop();
        self.pending = None;
        self.last_prompt_unix = now_unix();
        let s = self.settings.read().clone();
        let toast_id = self
            .toast
            .as_ref()
            .filter(|t| !quiet || t.mode == ToastMode::ClipAck)
            .map(|t| t.id);
        let is_test = self.moment.is_none()
            && self.toast.as_ref().is_some_and(|t| {
                t.is_test && matches!(t.mode, ToastMode::Ask | ToastMode::Pending)
            });

        if is_test {
            self.apply_toast_saved(toast_id, s.use_video_mode(), None, None);
            log::info!("test clip (built-in file not written)");
            self.sync_buffer_retention();
            return;
        }
        let mut moment = self.moment.take();
        if let Some(m) = moment.as_mut().filter(|_| s.voice_cancel) {
            m.commit = self.next_commit;
            self.next_commit += 1;
            let now = Instant::now();
            self.cancel_window = Some(CancelWindow {
                commit: m.commit,
                until: now + CANCEL_GRACE,
                started: now,
                saved: None,
            });
        }
        let sound_key = moment
            .as_ref()
            .map(|m| m.sound.clone())
            .unwrap_or_else(|| "clip".to_string());
        let game_name = moment
            .as_ref()
            .and_then(|m| m.game.clone())
            .unwrap_or_default();

        // With capture off there is nothing left to record, so save what is buffered now.
        let is_instant = sound_key == "test" || (sound_key == "button" && !s.running);
        let now_rec = self.engine.recorder.now_secs();
        let back = (s.audio_clip_length as f64).max(1.0);
        if !is_instant {
            let anchor = moment.as_ref().map(|m| m.rec_trigger_ts).unwrap_or(now_rec);
            let start_rec_ts = anchor - back;
            let target_rec_ts = anchor + s.audio_clip_forward as f64;
            let waiting_for_video = s.use_video_mode()
                && now_rec < target_rec_ts + 1.0
                && self
                    .video_recorder
                    .latest_buffered_ts()
                    .is_none_or(|end| end < target_rec_ts);
            if s.audio_clip_forward > 0 && (now_rec < target_rec_ts || waiting_for_video) {
                let fc_toast_id = if quiet {
                    toast_id
                } else {
                    // Swap the popup for the small pill. The popup already played the sound.
                    self.show_clip_ack(target_rec_ts - now_rec, false);
                    self.toast.as_ref().map(|t| t.id)
                };
                self.forward_clips.push(PendingForwardClip {
                    start_rec_ts,
                    target_rec_ts,
                    sound_key,
                    game_name,
                    moment,
                    silent: true,
                    toast_id: fc_toast_id,
                    settings: s,
                });
                self.sync_buffer_retention();
                return;
            }
            self.finish_clip_window_with_settings(
                s,
                start_rec_ts,
                target_rec_ts,
                &sound_key,
                &game_name,
                moment,
                quiet,
                toast_id,
            );
            return;
        }

        self.finish_clip_window_with_settings(
            s,
            now_rec - back,
            now_rec,
            &sound_key,
            &game_name,
            moment,
            quiet,
            toast_id,
        );
    }
}
