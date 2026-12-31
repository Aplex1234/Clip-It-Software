use super::*;

impl Controller {
    pub fn cancel_pending(&mut self) {
        self.voice.stop();
        let cancelled = self.pending.take().is_some();
        if cancelled {
            self.last_prompt_unix = now_unix();
            self.moment = None;
            self.dismiss_toast();
            self.sync_buffer_retention();
            log::info!("pending clip cancelled");
        }
    }

    pub(super) fn has_live_prompt(&self) -> bool {
        self.pending.is_some()
            || self.toast.as_ref().is_some_and(|t| {
                !t.is_test
                    && matches!(
                        t.mode,
                        ToastMode::Ask
                            | ToastMode::Pending
                            | ToastMode::Saving
                            | ToastMode::ClipAck
                    )
            })
    }

    pub fn test_toast(&mut self) {
        if self.has_live_prompt() || self.has_unfinished_saves() {
            log::info!("test toast skipped while a live prompt or save is active");
            return;
        }
        self.pending = None;
        self.moment = None;
        self.sync_buffer_retention();
        let trig = self
            .settings
            .read()
            .active_triggers()
            .next()
            .cloned()
            .unwrap_or_else(|| "laughter".to_string());
        self.show_toast(ToastMode::Ask, "Test", &trig, true, None);
    }

    /// What the popup window should show right now.
    pub fn visible_toast(&self) -> Option<ToastState> {
        self.toast.clone().filter(ToastState::on_screen)
    }

    pub(super) fn quiet_now(&self) -> bool {
        let s = self.settings.read();
        s.quiet_in_games && over_game(&s, winutil::foreground_window().as_ref())
    }

    pub(super) fn show_toast(
        &mut self,
        mode: ToastMode,
        source: &str,
        sound: &str,
        is_test: bool,
        title_override: Option<String>,
    ) {
        let s = self.settings.read().clone();
        let (sname, _) = sound_names(sound);
        let title = title_override.unwrap_or_else(|| format!("{} detected", sname));
        let secs = if mode == ToastMode::Pending {
            s.clip_delay.max(0.1)
        } else {
            (s.popup_seconds as f64).max(1.0)
        };
        let subtitle = match mode {
            ToastMode::Ask if s.hotkey.is_empty() => source.to_string(),
            ToastMode::Ask => format!("{} · Press {}", source, hotkey_label(&s.hotkey)),
            ToastMode::Pending => format!("Saving in {:.0}s · {}", secs.ceil(), source),
            ToastMode::Saving => "Saving clip…".to_string(),
            _ => source.to_string(),
        };
        let expires_at = match mode {
            ToastMode::Ask => Some(Instant::now() + Duration::from_secs_f64(secs)),
            ToastMode::Saved | ToastMode::Info => {
                Some(Instant::now() + Duration::from_millis(1800))
            }
            ToastMode::ClipAck | ToastMode::ScreenshotAck => {
                Some(Instant::now() + Duration::from_secs(2))
            }
            ToastMode::Pending | ToastMode::Saving | ToastMode::Failed => None,
        };

        let id = self.next_toast_id;
        self.next_toast_id += 1;
        let quiet = !is_test && self.quiet_now();
        self.toast = Some(ToastState {
            entry_id: None,
            id,
            mode,
            title,
            subtitle,
            source: source.to_string(),
            sound: sound.to_string(),
            total_secs: secs,
            remaining_secs: secs,
            laughing: false,
            level: 0.0,
            is_test,
            quiet,
            expires_at,
        });
        self.toast_dirty = true;

        if matches!(mode, ToastMode::Ask | ToastMode::Pending) && s.voice_cancel {
            self.voice.start();
        }
        if mode != ToastMode::Info && s.sound_cue {
            sounds::play_chime(s.sound_volume, &s.sound_device, &s.sound_name);
        }
    }

    /// Say "Clipping" while a clip records its last seconds. A short wait keeps the pill up so it
    /// can turn into "Clipped". A long one hides it after 2 seconds instead of covering the game.
    pub(super) fn show_clip_ack(&mut self, remaining: f64, chime: bool) {
        self.show_ack(ToastMode::ClipAck, "Clipping", chime);
        if remaining <= CLIP_ACK_HOLD {
            if let Some(toast) = &mut self.toast {
                // Replaced once the clip saves. The spare time covers a slow save.
                toast.expires_at =
                    Some(Instant::now() + Duration::from_secs_f64(remaining.max(0.0) + 5.0));
            }
        }
    }

    /// Show one "Clipped" for the clips that just saved, never on top of a question or an error.
    pub(super) fn deliver_clipped(&mut self) {
        let saving = self.in_flight_video_saves > 0;
        if self.clipped.is_none() {
            if !saving {
                self.instant_clip = None;
            } else if self.toast.is_none()
                && self.instant_clip.is_some_and(|t| t.elapsed() >= SLOW_SAVE)
            {
                self.show_clip_ack(0.0, false);
            }
            return;
        }
        let now = self.engine.recorder.now_secs();
        if saving
            || self
                .forward_clips
                .iter()
                .any(|fc| fc.target_rec_ts - now <= CLIP_ACK_HOLD)
        {
            return;
        }
        if let Some(toast) = &self.toast {
            let own_clip_recording = self
                .forward_clips
                .iter()
                .any(|fc| fc.toast_id == Some(toast.id));
            if toast.mode != ToastMode::ClipAck || own_clip_recording {
                if self
                    .clipped
                    .as_ref()
                    .is_some_and(|n| n.since.elapsed() >= CLIPPED_STALE)
                {
                    self.clipped = None;
                    self.instant_clip = None;
                }
                return;
            }
        }
        let chime = self.instant_clip.take().is_some();
        let Some(mut notice) = self.clipped.take() else {
            return;
        };
        // "Don't clip" may have removed some of them.
        notice
            .ids
            .retain(|id| self.history.iter().any(|e| e.runtime_id == *id));
        let title = match notice.ids.len() {
            0 => return,
            1 => "Clipped".to_string(),
            n => format!("Clipped ×{n}"),
        };
        let same_pill = self.toast.as_ref().map(|t| t.id);
        self.show_ack(ToastMode::ClipAck, &title, chime);
        if let Some(toast) = &mut self.toast {
            // Keeping the id changes the text in place instead of fading in a second pill.
            toast.id = same_pill.unwrap_or(toast.id);
            toast.entry_id = notice.ids.last().copied();
        }
    }

    pub(super) fn confirm_screenshot(&mut self, notice: ScreenshotNotice) {
        if self.has_live_prompt()
            || self
                .toast
                .as_ref()
                .is_some_and(|t| t.mode == ToastMode::Failed)
        {
            if self.deferred_toasts.len() < 8 {
                self.deferred_toasts
                    .push_back(DeferredToast::Screenshot(notice));
            }
            return;
        }
        self.show_ack(ToastMode::ScreenshotAck, "Screenshot taken", true);
        if let Some(toast) = &mut self.toast {
            toast.entry_id = Some(notice.entry_id);
        }
    }

    pub(super) fn show_ack(&mut self, mode: ToastMode, title: &str, chime: bool) {
        let quiet = self.quiet_now();
        let s = self.settings.read();
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toast = Some(ToastState {
            entry_id: None,
            id,
            mode,
            title: title.to_string(),
            subtitle: String::new(),
            source: String::new(),
            sound: String::new(),
            total_secs: 2.0,
            remaining_secs: 2.0,
            laughing: false,
            level: 0.0,
            is_test: false,
            quiet,
            expires_at: Some(Instant::now() + Duration::from_secs(2)),
        });
        self.toast_dirty = true;
        if chime && s.sound_cue {
            sounds::play_chime(s.sound_volume, &s.sound_device, &s.sound_name);
        }
    }

    pub fn show_info(&mut self, title: &str, subtitle: &str) {
        self.show_info_for(title, subtitle, Duration::from_millis(1800));
    }

    pub(super) fn show_info_for(&mut self, title: &str, subtitle: &str, shown: Duration) {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toast = Some(ToastState {
            entry_id: None,
            id,
            mode: ToastMode::Info,
            title: title.to_string(),
            subtitle: subtitle.to_string(),
            source: String::new(),
            sound: "laughter".to_string(),
            total_secs: shown.as_secs_f64(),
            remaining_secs: shown.as_secs_f64(),
            laughing: false,
            level: 0.0,
            is_test: true,
            quiet: false,
            expires_at: Some(Instant::now() + shown),
        });
        self.toast_dirty = true;
    }

    /// The popup is easy to miss in a game, so the app also shows a warning until the clip is gone.
    pub(super) fn note_kept_clip(&mut self, id: u64) {
        self.kept_clip = Some((id, Local::now().format("%-I:%M %p").to_string()));
    }

    pub(super) fn show_or_defer_info(&mut self, title: &str, subtitle: &str) {
        if self.has_live_prompt() {
            if self.deferred_toasts.len() < 8 {
                self.deferred_toasts.push_back(DeferredToast::Info {
                    title: title.to_string(),
                    subtitle: subtitle.to_string(),
                });
            }
            return;
        }
        self.show_info(title, subtitle);
    }

    pub(super) fn enqueue_deferred_failure(&mut self, kind: ClipFailureKind) {
        if self.deferred_toasts.len() < 8 {
            self.deferred_toasts.push_back(DeferredToast::Failed(kind));
        }
    }

    pub(super) fn show_failed_toast(&mut self, kind: ClipFailureKind) {
        let secs = self.settings.read().popup_seconds.max(2) as u64;
        let (title, subtitle) = kind.text();
        let expires_at = Some(Instant::now() + Duration::from_secs(secs));
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toast = Some(ToastState {
            entry_id: None,
            id,
            mode: ToastMode::Failed,
            title: title.to_string(),
            subtitle: subtitle.to_string(),
            source: String::new(),
            sound: "laughter".to_string(),
            total_secs: secs as f64,
            remaining_secs: secs as f64,
            laughing: false,
            level: 0.0,
            is_test: false,
            quiet: false,
            expires_at,
        });
        self.toast_dirty = true;
    }

    pub(super) fn deliver_deferred_toasts(&mut self) {
        if self.toast.is_some() {
            return;
        }
        if let Some(next) = self.deferred_toasts.pop_front() {
            match next {
                DeferredToast::Screenshot(notice) => self.confirm_screenshot(notice),
                DeferredToast::Failed(kind) => self.show_failed_toast(kind),
                DeferredToast::Info { title, subtitle } => self.show_info(&title, &subtitle),
            }
        }
    }

    pub(super) fn apply_toast_saved(
        &mut self,
        toast_id: Option<u64>,
        is_video: bool,
        game: Option<&str>,
        length: Option<u32>,
    ) {
        let Some(expected_id) = toast_id else {
            return;
        };
        let mut parts = Vec::new();
        if let Some(g) = game {
            if !g.is_empty() {
                parts.push(g.to_string());
            }
        }
        if let Some(l) = length {
            if l > 0 {
                parts.push(format!("{}s", l));
            }
        }
        let sub = if parts.is_empty() {
            if is_video {
                "Saved video clip".to_string()
            } else {
                "Saved audio clip".to_string()
            }
        } else {
            parts.join(" · ")
        };
        if let Some(t) = self.toast.as_mut() {
            if t.id != expected_id {
                return;
            }
            t.mode = ToastMode::Saved;
            t.title = "Clip saved".to_string();
            t.subtitle = sub;
            t.expires_at = Some(Instant::now() + Duration::from_millis(1800));
            self.toast_dirty = true;
        }
    }

    pub(super) fn apply_toast_failed(&mut self, toast_id: Option<u64>, kind: ClipFailureKind) {
        let instant = self.instant_clip.take().is_some();
        let secs = self.settings.read().popup_seconds.max(2) as u64;
        let (title, subtitle) = kind.text();
        let expires_at = Some(Instant::now() + Duration::from_secs(secs));

        if let Some(t) = self.toast.as_mut() {
            if (toast_id.is_some() && Some(t.id) == toast_id)
                || (instant && t.mode == ToastMode::ClipAck)
            {
                t.mode = ToastMode::Failed;
                t.title = title.to_string();
                t.subtitle = subtitle.to_string();
                t.expires_at = expires_at;
                self.toast_dirty = true;
                return;
            }
            if matches!(
                t.mode,
                ToastMode::Ask
                    | ToastMode::Pending
                    | ToastMode::Saving
                    | ToastMode::ClipAck
                    | ToastMode::Info
            ) {
                self.enqueue_deferred_failure(kind);
                return;
            }
        }

        self.show_failed_toast(kind);
    }

    pub fn dismiss_toast(&mut self) {
        if let Some(prev) = self.toast.take() {
            if matches!(prev.mode, ToastMode::Ask | ToastMode::Pending) {
                self.pending = None;
                self.moment = None;
            }
            self.voice.stop();
            self.toast_dirty = true;
            self.sync_buffer_retention();
            self.deliver_deferred_toasts();
        }
    }

    pub fn on_toast_close(&mut self) {
        if self.pending.is_some() {
            self.cancel_pending();
        } else {
            self.dismiss_toast();
        }
    }

    pub(super) fn on_voice_cancel(&mut self, text: &str) {
        let said = format!("You said “{}”", text);
        let prompt = self
            .toast
            .as_ref()
            .is_some_and(|t| matches!(t.mode, ToastMode::Ask | ToastMode::Pending));
        if prompt {
            self.pending = None;
            self.last_prompt_unix = now_unix();
            self.moment = None;
            self.sync_buffer_retention();
            if crate::core::crashlog::DETAILED.load(std::sync::atomic::Ordering::Relaxed) {
                log::info!("clip cancelled by voice (\"{}\")", text);
            } else {
                log::info!("clip cancelled by voice");
            }
            self.show_info_for("Clip not saved", &said, CANCEL_TOAST);
            return;
        }
        // The popup already closed: undo the clip it accepted.
        let Some(window) = self.cancel_window.take() else {
            return;
        };
        self.last_prompt_unix = now_unix();
        let before = self.forward_clips.len();
        self.forward_clips
            .retain(|fc| fc.moment.as_ref().map_or(0, |m| m.commit) != window.commit);
        let subtitle = if self.forward_clips.len() < before {
            self.sync_buffer_retention();
            said
        } else if let Some(id) = window.saved {
            match self.delete_clip(id) {
                Ok(_) => "Moved to the Recycle Bin".to_string(),
                Err(e) => {
                    if crate::core::crashlog::DETAILED.load(std::sync::atomic::Ordering::Relaxed) {
                        log::warn!("Couldn't undo clip after \"{}\": {}", text, e);
                    } else {
                        log::warn!("Couldn't undo clip after voice command: {}", e);
                    }
                    self.note_kept_clip(id);
                    self.show_info_for(
                        "Clip was saved",
                        "Couldn't move it to the Recycle Bin",
                        CANCEL_TOAST,
                    );
                    return;
                }
            }
        } else {
            // Still being written. Discard it as soon as it's ready.
            self.cancelled_commits.insert(window.commit);
            said
        };
        if crate::core::crashlog::DETAILED.load(std::sync::atomic::Ordering::Relaxed) {
            log::info!("accepted clip cancelled by voice (\"{}\")", text);
        } else {
            log::info!("accepted clip cancelled by voice");
        }
        self.show_info_for("Clip not saved", &subtitle, CANCEL_TOAST);
    }

    /// Listen for "don't clip" while a popup is up and while an accepted clip can still be undone.
    pub(super) fn sync_cancel_listening(&mut self) {
        let now = Instant::now();
        let has_forward = |commit: u64| {
            self.forward_clips
                .iter()
                .any(|fc| fc.moment.as_ref().is_some_and(|m| m.commit == commit))
        };
        let window_open = self.cancel_window.as_ref().is_some_and(|w| {
            w.until > now
                || has_forward(w.commit)
                || (w.saved.is_none()
                    && self.in_flight_video_saves > 0
                    && w.started.elapsed() < Duration::from_secs(120))
        });
        if !window_open {
            self.cancel_window = None;
        }
        let prompt = self
            .toast
            .as_ref()
            .is_some_and(|t| matches!(t.mode, ToastMode::Ask | ToastMode::Pending));
        let want = self.settings.read().voice_cancel && (prompt || window_open);
        if want && !self.voice.is_active() {
            self.voice.start();
        } else if !want && self.voice.is_active() {
            self.voice.stop();
            if self.engine.is_gated() {
                self.sync_voice_model();
            }
        }
    }

    pub fn on_not_funny(&mut self) {
        let ok = self
            .toast
            .as_ref()
            .map(|t| matches!(t.mode, ToastMode::Ask | ToastMode::Pending))
            .unwrap_or(false);
        if !ok {
            return;
        }
        self.voice.stop();
        self.pending = None;
        self.last_prompt_unix = now_unix();
        let Some(sound) = self.moment.as_ref().map(|m| m.sound.clone()) else {
            // Test notifications (and prompts whose moment is gone) have nothing to tune: still
            // acknowledge the click instead of silently ignoring it.
            let is_test = self.toast.as_ref().map(|t| t.is_test).unwrap_or(false);
            self.sync_buffer_retention();
            if is_test {
                self.show_info("Got it", "Test notification · nothing changed");
            } else {
                self.dismiss_toast();
            }
            return;
        };
        if !SOUNDS.iter().any(|d| d.key == sound) {
            log::info!("not funny: {} skipped, no sound threshold changed", sound);
            self.moment = None;
            self.sync_buffer_retention();
            self.show_info("Got it", "Skipped this one");
            return;
        }
        // A game can supply the sound settings even when the video shows Desktop.
        let key = self.moment.as_ref().and_then(|m| m.sound_profile.clone());
        let old = self
            .settings
            .read()
            .profile(key.as_deref())
            .sound_level(&sound);
        let new = (((old * 1.1).max(old + 0.02).min(0.90)) * 100.0).round() / 100.0;
        self.mutate_settings(|s| {
            s.profile_mut(key.as_deref())
                .sound_levels
                .insert(sound.clone(), new);
        });
        let has_custom_profiles = !self.settings.read().detection_profiles.is_empty();
        let profile_label = match key.as_deref() {
            Some("") => Some("Desktop"),
            Some(name) => Some(name),
            None if has_custom_profiles => Some("Default"),
            None => None,
        };
        log::info!(
            "not funny: {} level {:.2} -> {:.2} ({})",
            sound,
            old,
            new,
            profile_label.unwrap_or("Default")
        );
        self.moment = None;
        self.sync_buffer_retention();
        let (sname, _) = sound_names(&sound);
        let message = match (new > old, profile_label) {
            (true, Some(prof)) => format!(
                "{} threshold raised to {:.0}% · {}",
                sname,
                new * 100.0,
                prof
            ),
            (true, None) => format!("{} threshold raised to {:.0}%", sname, new * 100.0),
            (false, Some(prof)) => format!("{} threshold is already at maximum · {}", sname, prof),
            (false, None) => format!("{} threshold is already at maximum", sname),
        };
        self.show_info("Got it", &message);
    }

    pub(super) fn on_update_state(&mut self, st: UpdateState) {
        use crate::core::updater::startup::record_check;
        match &st {
            UpdateState::Checking { .. } => record_check("started"),
            UpdateState::UpToDate { .. } => record_check("up to date"),
            UpdateState::Available(info) => record_check(&format!("{} available", info.version)),
            UpdateState::Error { .. }
                if matches!(self.update_state, UpdateState::Checking { .. }) =>
            {
                record_check("failed")
            }
            _ => {}
        }
        if let UpdateState::Error { message, .. } = &st {
            let (stage, target) = match &self.update_state {
                UpdateState::Downloading { version, .. } => {
                    ("download or verification", version.as_str())
                }
                UpdateState::Available(info) => ("download or verification", info.version.as_str()),
                _ => ("check", "unknown"),
            };
            crate::core::updater::startup::failure(stage, target, message);
        }
        let ready_changed = self.update_state.ready_version() != st.ready_version();
        if let UpdateState::Error { manual: false, .. } = &st {
            if self.settings.read().check_updates {
                self.scheduled_update_at = Some(Instant::now() + Duration::from_secs(30 * 60));
            }
        }
        if matches!(
            st,
            UpdateState::Error { .. }
                | UpdateState::Unsupported { .. }
                | UpdateState::UpToDate { .. }
        ) {
            self.restart_after_download = None;
        }
        self.update_state = st;
        if ready_changed {
            self.tray_dirty = true;
        }
    }

    pub fn take_update_restart(&mut self) -> bool {
        let Some(ready) = self.update_state.ready_version() else {
            return false;
        };
        self.restart_after_download.take().as_deref() == Some(ready)
    }

    /// First step of restarting into a downloaded update. The slow steps belong to the returned
    /// `UpdateRestart`, so the caller can run them without holding the controller lock.
    pub fn begin_update_restart(&mut self) -> Option<UpdateRestart> {
        let UpdateState::ReadyToInstall { path, version, .. } = self.update_state.clone() else {
            return None;
        };
        let Some(staged) = self.updater.verified_staged_for(&path) else {
            crate::core::updater::startup::failure(
                "manual install",
                &version,
                "Unverified staged package",
            );
            log::warn!(
                "Refusing to apply unverified update path {}; re-checking updates",
                path
            );
            self.update_failed(
                "Staged update could not be verified. Please check for updates again.".into(),
            );
            return None;
        };
        Some(UpdateRestart {
            path,
            version,
            staged,
            feed: version::update_feed_config(),
        })
    }

    /// Second step. True once everything is saved and the update may be launched.
    pub fn approve_update_restart(&mut self, update: &UpdateRestart, check: UpdateCheck) -> bool {
        match check {
            UpdateCheck::Newer(newer) => {
                let next = newer.version.clone();
                crate::core::updater::startup::forget_pending(&update.version);
                if self.updater.start_download(newer, update.feed.clone()) {
                    self.restart_after_download = Some(next.clone());
                    self.update_state = UpdateState::Downloading {
                        version: next,
                        progress: 0,
                    };
                    self.tray_dirty = true;
                } else {
                    self.update_failed(
                        "Couldn't start the newer update. Please check again.".into(),
                    );
                }
                return false;
            }
            UpdateCheck::Missing => {
                log::warn!(
                    "Downloaded update missing at {}; re-downloading",
                    update.path
                );
                self.updater.download_latest();
                return false;
            }
            UpdateCheck::Invalid(e) => {
                crate::core::updater::startup::failure("manual verification", &update.version, &e);
                log::warn!("Staged update failed pre-apply verification: {}", e);
                let _ = std::fs::remove_file(&update.path);
                self.update_failed(format!("Update verification failed before restart: {}", e));
                return false;
            }
            UpdateCheck::Ready => {}
        }

        // Finish accepted forward saves and drain background video/history saves before restart.
        self.finish_saves();

        // Flush any pending settings edits cleanly before restarting.
        self.settings_dirty_at = None;
        let s = self.settings.read().clone();
        if let Err(e) = config::save(&s) {
            log::warn!("Couldn't save settings before update restart: {}", e);
        }

        // Release single-instance mutex so the updated instance can launch immediately.
        winutil::release_mutex();
        true
    }

    /// Last step. True when the updater has taken over and the app must quit.
    pub fn finish_update_restart(
        &mut self,
        update: UpdateRestart,
        launched: anyhow::Result<()>,
    ) -> bool {
        let version = update.version;
        match launched {
            Ok(()) => {
                crate::core::updater::startup::record_install(&version);
                log::info!("Applying update v{} and restarting", version);
                self.update_state = UpdateState::Installing { version };
                self.tray_dirty = true;
                self.quit_requested = true;
                true
            }
            Err(e) => {
                log::warn!("Couldn't start update apply: {}", e);
                crate::core::updater::startup::failure("manual install", &version, &e.to_string());
                winutil::create_mutex(winutil::MUTEX_NAME);
                self.update_failed(e.to_string());
                false
            }
        }
    }

    pub(super) fn update_failed(&mut self, message: String) {
        self.update_state = UpdateState::Error {
            manual: true,
            message,
        };
        self.tray_dirty = true;
    }

    pub fn shutdown(&mut self) {
        self.finish_saves();
        self.poll_cleanup(true);
        self.retry_unread_history();
        self.poll_history(true);
        if self.history_dirty {
            self.retry_save_history();
            self.poll_history(true);
        }
        self.video_recorder.stop();
        self.gamepad.stop();
        self.engine.stop_all();
        self.hotkeys.stop();
        let s = self.settings.read().clone();
        let _ = config::save(&s);
        winutil::release_mutex();
    }
}
