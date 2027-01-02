use super::*;

impl Controller {
    /// Freeze both sources before draining saves. Never record additional footage
    /// just to complete the forward part of a clip after a capture boundary.
    pub fn end_capture_session(&mut self) {
        self.stop_manual();
        self.collect_manual(true);
        self.end_game_replay();
    }

    pub(super) fn end_game_replay(&mut self) {
        if let Some(session) = &self.manual {
            session.share_game_video(&self.video_recorder, false, 0.);
        }
        self.engine.set_gated(true);
        self.voice.stop();
        let settings = self.snapshot_settings();
        self.video_recorder
            .sync_with_defer_clear(false, true, &settings);
        if self.pending.is_none()
            && self
                .toast
                .as_ref()
                .is_some_and(|t| t.mode == ToastMode::Ask)
        {
            self.dismiss_toast();
        }
        self.finish_highlights();
        self.video_recorder.stop();
        self.engine.recorder.clear();
    }

    /// Freeze capture at a game boundary and queue pending/forward clips without blocking
    /// the controller mutex. Returns `true` if background saves or a game manual recording
    /// are still finishing and must be polled on later ticks before clearing buffers.
    pub(super) fn begin_game_replay_close(&mut self, settings: &Settings) -> bool {
        if let Some(session) = &self.manual {
            if session.desktop {
                session.share_game_video(&self.video_recorder, false, 0.);
            } else {
                self.stop_manual();
            }
        }
        if self.game.is_some() {
            self.models_warm_until = Some(Instant::now() + MODELS_WARM);
            self.engine.rest();
        } else {
            self.engine.set_gated(true);
        }
        self.voice.stop();
        self.video_recorder
            .sync_with_defer_clear(false, true, settings);
        if self.pending.is_none()
            && self
                .toast
                .as_ref()
                .is_some_and(|t| t.mode == ToastMode::Ask)
        {
            self.dismiss_toast();
        }
        self.queue_pending_highlight();
        self.queue_accepted_forwards();
        self.collect_manual(false);
        self.drain_screenshots(false);
        while let Ok(res) = self.video_save_rx.try_recv() {
            self.on_video_saved_inner(res, true, false);
        }
        let waiting_manual = self.manual.as_ref().is_some_and(|m| !m.desktop);
        if waiting_manual || self.has_accepted_unfinished_saves() {
            self.closing_game = true;
            return true;
        }
        self.video_recorder.stop();
        self.engine.recorder.clear();
        false
    }

    pub fn check_game(&mut self, _ui_visible: bool) {
        let mut finished_closing = false;
        if self.closing_game {
            self.collect_manual(false);
            self.drain_screenshots(false);
            while let Ok(res) = self.video_save_rx.try_recv() {
                self.on_video_saved_inner(res, true, false);
            }
            let waiting_manual = self.manual.as_ref().is_some_and(|m| !m.desktop);
            if waiting_manual || self.has_accepted_unfinished_saves() {
                return;
            }
            self.closing_game = false;
            self.video_recorder.stop();
            self.engine.recorder.clear();
            finished_closing = true;
        }
        let s = self.settings_arc();
        let foreground = if s.running || self.manual.is_some() {
            winutil::foreground_window()
        } else {
            None
        };
        let (game, active_target) = if s.running {
            match resolve_game_with_target(
                &s,
                foreground.as_ref(),
                || capture_monitor(&s),
                winutil::open_windows,
                &mut self.last_gate_reason,
            ) {
                Some((game, target)) => {
                    if !s.games.iter().any(|g| g.exe == game.exe) {
                        log::info!("auto-added game: {} ({})", game.name, game.exe);
                        self.settings.write().track_game(game.clone());
                        self.refresh_settings_snapshot();
                        self.settings_dirty_at = Some(Instant::now());
                    }
                    (Some(game.name), Some(target))
                }
                None => (None, None),
            }
        } else {
            let desktop_target = if self.manual.as_ref().is_some_and(|m| m.desktop)
                && s.uses_app_audio_capture()
                && s.capture_active_game_audio
            {
                resolve_game_with_target(
                    &s,
                    foreground.as_ref(),
                    || capture_monitor(&s),
                    winutil::open_windows,
                    &mut self.last_gate_reason,
                )
                .map(|(_, target)| target)
            } else {
                None
            };
            (None, desktop_target)
        };
        if let Some(m) = self.manual.as_ref().filter(|m| m.desktop) {
            m.update_active_game_target(active_target.clone());
        }

        let want_video = s.running && s.use_video_mode() && (!s.game_only || game.is_some());
        let check_protected = want_video || self.manual.is_some();
        let target_mon = check_protected.then(|| capture_monitor(&s)).flatten();
        let mut block_seen = false;
        let mut runtime_reason: Option<String> = None;
        let next_block = if check_protected {
            let ignored_exes = s.ignored_block_exes();
            let proactive = winutil::find_protected_app(target_mon, &ignored_exes);
            let runtime = self
                .manual
                .as_ref()
                .and_then(|m| m.video.take_capture_block())
                .or_else(|| self.video_recorder.take_capture_block());
            block_seen = proactive.is_some() || runtime.is_some();
            if let Some(app) = proactive {
                let same_app = self
                    .protected_block
                    .as_ref()
                    .and_then(|b| b.app.as_ref())
                    .is_some_and(|prev| prev.name == app.name);
                let prev = self.protected_block.as_ref().filter(|_| same_app);
                Some(ProtectedBlockState {
                    since: prev.map_or_else(Instant::now, |p| p.since),
                    last_seen: Instant::now(),
                    foreground_at_block: prev
                        .and_then(|p| p.foreground_at_block.clone())
                        .or_else(|| foreground.as_ref().map(|f| (f.pid, f.exe.clone()))),
                    app: Some(app),
                    from_runtime: false,
                })
            } else if let Some(rt) = runtime {
                runtime_reason = Some(rt.reason);
                let app_name = rt.app.as_ref().map(|a| a.name.as_str());
                let same_app = self
                    .protected_block
                    .as_ref()
                    .is_some_and(|prev| prev.app.as_ref().map(|a| a.name.as_str()) == app_name);
                let prev = self.protected_block.as_ref().filter(|_| same_app);
                Some(ProtectedBlockState {
                    since: prev.map_or_else(Instant::now, |p| p.since),
                    last_seen: Instant::now(),
                    foreground_at_block: prev
                        .and_then(|p| p.foreground_at_block.clone())
                        .or_else(|| foreground.as_ref().map(|f| (f.pid, f.exe.clone()))),
                    app: rt.app,
                    from_runtime: true,
                })
            } else if let Some(existing) = self
                .protected_block
                .as_ref()
                .filter(|b| b.last_seen.elapsed() < BLOCK_RELEASE)
            {
                Some(existing.clone())
            } else if let Some(existing) = self.protected_block.as_ref().filter(|b| {
                b.app
                    .as_ref()
                    .is_none_or(|a| a.reason == winutil::ProtectedReason::DxgiBlocked)
            }) {
                let elapsed = existing.since.elapsed();
                let fg_same = foreground.as_ref().map(|f| (f.pid, f.exe.as_str()))
                    == existing
                        .foreground_at_block
                        .as_ref()
                        .map(|(p, e)| (*p, e.as_str()));
                let still_open = elapsed < Duration::from_secs(20)
                    && (elapsed < Duration::from_secs(3) || fg_same);
                if still_open {
                    Some(existing.clone())
                } else {
                    self.video_recorder.clear_block();
                    None
                }
            } else {
                None
            }
        } else {
            self.video_recorder.clear_block();
            None
        };

        let prev_block_name = self.protected_app_name().map(str::to_string);
        let next_block_name = next_block
            .as_ref()
            .and_then(|b| b.app.as_ref())
            .map(|a| a.name.clone())
            .filter(|n| !n.is_empty());
        let prev_blocked = self.protected_block.is_some();
        let now_blocked = next_block.is_some();
        let block_changed = prev_blocked != now_blocked || prev_block_name != next_block_name;

        if now_blocked {
            if self.manual.is_some() {
                let label = next_block_name
                    .clone()
                    .unwrap_or_else(|| "An open app".to_string());
                self.manual_blocked_app.get_or_insert(label);
                self.stop_manual();
            }
            if !prev_blocked {
                // The app's name can be a window title, so the log only gets the program's file name.
                let exe = next_block
                    .as_ref()
                    .and_then(|b| b.app.as_ref())
                    .map_or("an open app", |a| a.exe.as_str());
                log::info!("Pausing clipping while {exe} prevents screen recording");
                // Only when this interrupted clipping. A stopped manual recording says so itself.
                self.block_alert = (!self.engine.is_gated() && s.running && self.manual.is_none())
                    .then(|| (Instant::now(), 0));
            }
        } else if prev_blocked {
            self.block_alert = None;
            log::info!("Protected app cleared; resuming clipping");
            self.video_recorder.clear_block();
        }

        if block_seen {
            if let Some(ref block) = next_block {
                self.record_recent_block(block, runtime_reason.as_deref());
            }
        }
        self.protected_block = next_block;
        if block_changed {
            self.tray_dirty = true;
        }
        let leaving = !block_seen
            && self
                .protected_block
                .as_ref()
                .is_some_and(|b| b.last_seen.elapsed() < BLOCK_RELEASE);
        self.notify_block(Instant::now(), leaving);

        let prev_target = s.active_game_target.clone();
        let active_target_changed = prev_target != active_target;
        let gated = s.running && ((s.game_only && game.is_none()) || now_blocked);
        let gated_changed = gated != self.engine.is_gated();
        if game != self.game
            || active_target_changed
            || gated_changed
            || block_changed
            || finished_closing
        {
            if s.running
                && !self.engine.is_gated()
                && (gated || (s.game_only && self.game.is_some()))
            {
                if self.begin_game_replay_close(&s) {
                    return;
                }
            }
            let prev_exe = prev_target.as_ref().map(|t| t.exe.to_lowercase());
            let next_exe = active_target.as_ref().map(|t| t.exe.to_lowercase());
            {
                let mut w = self.settings.write();
                w.select_game(game.as_deref());
                w.select_game_target(active_target);
            }
            self.refresh_settings_snapshot();
            self.game = game;
            if active_target_changed
                && s.uses_app_audio_capture()
                && s.capture_active_game_audio
                && prev_exe != next_exe
            {
                let keep_buffers = self.has_accepted_unfinished_saves()
                    || self.pending.is_some()
                    || self.manual.is_some()
                    || self.has_live_prompt();
                if keep_buffers {
                    self.pending_capture_sync
                        .get_or_insert_with(|| s.as_ref().clone());
                    self.engine.stop_unwanted_keep_buffers();
                } else {
                    self.engine.sync();
                }
            }
            let resume = self.engine.is_gated() && !gated;
            if !gated {
                self.models_warm_until = None;
            }
            if gated && self.models_warm_until.is_some() {
                self.engine.rest();
            } else {
                self.engine.set_gated(gated);
            }
            self.tray_dirty = true;
            if gated_changed || resume || block_changed || finished_closing {
                if gated {
                    // A just-finished save may still be cancellable by voice.
                    self.sync_cancel_listening();
                }
                self.sync_video_recorder();
                self.sync_voice_model();
            }
        }
    }

    pub(super) fn blocking_app(&self) -> String {
        self.protected_app_name()
            .filter(|n| !n.is_empty())
            .unwrap_or("An open app")
            .to_string()
    }

    /// One popup once a block has lasted a few seconds, and one reminder if it goes on.
    /// `leaving` means the app is already gone and clipping is about to resume.
    pub(super) fn notify_block(&mut self, now: Instant, leaving: bool) {
        let Some((since, shown)) = self.block_alert else {
            return;
        };
        if leaving
            || shown >= 2
            || now.duration_since(since) < BLOCK_NOTICE_DELAY
            || self.toast.is_some()
            || !self.settings.read().block_notice
        {
            return;
        }
        let app = self.blocking_app();
        if self
            .block_notice
            .as_ref()
            .is_some_and(|(name, at)| *name == app && now.duration_since(*at) < BLOCK_NOTICE_GAP)
        {
            return;
        }
        self.show_info_for(
            "Clipping paused",
            &format!("{app} is blocking Clip it! from recording."),
            Duration::from_secs(5),
        );
        self.block_notice = Some((app, now));
        self.block_alert = Some((since, shown + 1));
    }

    /// Asking for a clip always gets an answer, even with the popups above turned off.
    pub(super) fn explain_blocked_clip(&mut self) {
        if self.protected_block.is_none() || !self.settings.read().running || self.has_live_prompt()
        {
            return;
        }
        let title = "Can't clip right now";
        let shown = Duration::from_secs(4);
        let subtitle = format!(
            "{} is blocking Clip it! from recording.",
            self.blocking_app()
        );
        if let Some(t) = self
            .toast
            .as_mut()
            .filter(|t| t.title == title && t.subtitle == subtitle)
        {
            t.expires_at = Some(Instant::now() + shown);
        } else {
            self.show_info_for(title, &subtitle, shown);
        }
    }
}
