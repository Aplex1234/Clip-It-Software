use super::*;

impl Controller {
    pub(super) fn on_devices(&mut self, list: AudioDeviceList) {
        let mut need_save = false;
        {
            let mut s = self.settings.write();
            if s.outputs.is_none() {
                s.outputs = Some(if list.default_speaker.is_empty() {
                    Vec::new()
                } else {
                    vec![list.default_speaker.clone()]
                });
                need_save = true;
            }
        }
        if need_save {
            let s = self.refresh_settings_snapshot();
            self.finish_settings_save(config::save(&s));
        }
        self.devices = list;
        self.engine.sync();
    }

    pub(super) fn check_health(&mut self, slept: bool) {
        if slept {
            log::info!("back from sleep: re-registering hotkeys");
            self.register_hotkeys();
            self.engine.reset_alive();
            self.sync_video_recorder();
        }
        let restarted = !self.engine.restart_stalled().is_empty();
        self.check_recording(slept, restarted);
        let problems = self.engine.problems(10.0);
        if problems != self.source_problems {
            self.source_problems = problems;
            self.tray_dirty = true;
        }
    }

    pub fn health_checks(&self) -> Vec<HealthCheck> {
        let s = self.settings.read();
        let lost: Vec<String> = self
            .source_problems
            .iter()
            .map(|k| k.short_label())
            .collect();
        let lost_str = lost.join(", ");

        let mut checks = {
            let audio_msg = if s.uses_app_audio_capture()
                && !crate::core::wasapi::process_loopback_supported()
            {
                "Per-app audio requires Windows 10 (build 20348+) or Windows 11. Switch back to All PC audio on the Audio page."
                    .to_string()
            } else {
                format!(
                    "Can't hear {}. Check it's plugged in and not in use by something else.",
                    lost_str
                )
            };
            let mut list = vec![
                HealthCheck {
                    key: "sources",
                    ok: Some(
                        !self.engine.wanted().is_empty()
                            || s.has_pc_audio_sources()
                            || !s.running,
                    ),
                    message:
                        "Nothing to listen to. Turn on your mic or some PC audio on the Audio page."
                            .into(),
                },
                HealthCheck {
                    key: "audio",
                    ok: Some(lost_str.is_empty()),
                    message: audio_msg,
                },
            ];
            if s.use_video_mode() && s.running && self.protected_block.is_some() {
                list.push(HealthCheck {
                    key: "protected_app",
                    ok: Some(false),
                    message: protected_warning_message(self.protected_app_name()),
                });
            } else if s.use_video_mode() && s.running && !self.engine.is_gated() {
                let vst = self.video_recorder.status();
                list.push(HealthCheck {
                    key: "video",
                    ok: Some(vst.error.is_none()),
                    message: vst
                        .error
                        .map(|e| format!("Screen recorder error: {}", e))
                        .unwrap_or_else(|| "Screen recorder ready.".into()),
                });
            }
            list
        };

        if self.history_unread.is_some() {
            checks.push(HealthCheck { key: "history-recovery", ok: Some(false),
                message: "Windows won't open your Library file right now. Your titles and favorites are safe and will return when it does.".into() });
        } else if self.history_recovered {
            checks.push(HealthCheck {
                key: "history-recovery",
                ok: Some(false),
                message: "Library history was unreadable. Some titles or favorites may be missing."
                    .into(),
            });
        }
        if self.history_dirty && self.history_unread.is_none() {
            checks.push(HealthCheck {
                key: "history",
                ok: Some(false),
                message: self.history_save_error.clone().unwrap_or_else(|| {
                    "Couldn't save clip history. Retrying automatically.".into()
                }),
            });
        }

        if let Some(last) = self.history.last() {
            if last.status == "failed" {
                let msg = if last.why == "queue_full" {
                    "The last clip couldn't be saved because too many clips were waiting to finish. Check your storage speed.".into()
                } else if last.why == "write_error" {
                    "The last clip couldn't be written to your clips folder.".into()
                } else {
                    "The last clip didn't save. Check your capture settings.".into()
                };
                checks.push(HealthCheck {
                    key: "last",
                    ok: Some(false),
                    message: msg,
                });
            }
        }
        if let Some((_, time)) = self
            .kept_clip
            .as_ref()
            .filter(|(id, _)| self.history.iter().any(|e| e.runtime_id == *id))
        {
            checks.push(HealthCheck { key: "kept-clip", ok: Some(false),
                message: format!("The clip you cancelled at {time} is still in your Library. Windows couldn't move it to the Recycle Bin.") });
        }
        if self.video_recorder.drive_buffer_failed() {
            checks.push(HealthCheck { key: "drive-buffer", ok: Some(false),
                message: "Couldn't keep the buffer on your drive, so it's back in RAM. Clips still save normally. Check that your Windows drive has more than 4 GB free.".into() });
        }
        if self.settings_save_failed {
            checks.push(HealthCheck { key: "settings", ok: Some(false),
                message: "Couldn't save your settings. Retrying automatically. Check that your drive isn't full.".into() });
        }
        if s.running && self.engine.sound_model_failed() {
            checks.push(HealthCheck { key: "sound-model", ok: Some(false),
                message: "Sound detection couldn't start, so laughter and other sounds won't be clipped. Restart Clip it!, or reinstall it if this keeps happening.".into() });
        }
        if s.running && self.voice.load_failed() {
            checks.push(HealthCheck { key: "voice-model", ok: Some(false),
                message: "Voice commands couldn't start. Restart Clip it!, or reinstall it if this keeps happening.".into() });
        }
        if self.recording_health.display_missing()
            && !checks
                .iter()
                .any(|c| c.key == "video" && c.ok == Some(false))
        {
            checks.push(HealthCheck { key: "display", ok: Some(false),
                message: "The display you chose to record is disconnected. Reconnect it or choose another in Video settings.".into() });
        }
        if s.running && !self.engine.is_gated() {
            self.recording_health
                .warnings(&mut checks, s.use_video_mode(), &s);
        }
        checks
    }

    pub fn diagnostics(&self) -> String {
        use std::io::{Read, Seek, SeekFrom};

        let s = self.settings_arc();
        let uptime_secs = self.started_at.elapsed().as_secs();
        let uptime_str = if uptime_secs >= 3600 {
            format!(
                "{}h {}m {}s",
                uptime_secs / 3600,
                (uptime_secs % 3600) / 60,
                uptime_secs % 60
            )
        } else if uptime_secs >= 60 {
            format!("{}m {}s", uptime_secs / 60, uptime_secs % 60)
        } else {
            format!("{}s", uptime_secs)
        };
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(0);
        let mem_str = winutil::process_memory_mb()
            .map(|mb| format!("{:.0} MB", mb))
            .unwrap_or_else(|| "unknown".into());
        let clips_dir = config::audio_clips_folder(&s);
        let disk_str = winutil::disk_free_space_bytes(&clips_dir)
            .map(|b| format!("{:.1} GiB free", b as f64 / (1024.0 * 1024.0 * 1024.0)))
            .unwrap_or_else(|| "unknown".into());

        let video = s
            .use_video_mode()
            .then(|| self.video_recorder.diagnostics());
        let mut lines = vec![
            format!("Clip it! {} | {}", version::VERSION, chrono::Local::now().format("%Y-%m-%d %H:%M:%S %:z")),
            format!("Status: {} | {} | uptime {uptime_str}", self.status().as_str(), s.clip_mode),
            format!("Runtime: {mem_str} app memory | {cores} logical processors | {disk_str} on clips drive"),
            String::new(),
            "Checks:".to_string(),
        ];
        lines.push(self.recording_health.report());
        let mut passed = Vec::new();
        for c in self.health_checks() {
            if c.key == "video"
                && video
                    .as_ref()
                    .is_some_and(|v| !v.status.active && v.status.error.is_none())
            {
                if let Some(reason) = video
                    .as_ref()
                    .and_then(|v| v.status.last_restart.as_deref())
                {
                    lines.push(format!("  Video: restarting after {reason}"));
                } else {
                    lines.push("  Video: waiting for encoder".into());
                }
                continue;
            }
            if c.key == "video" && self.recording_health.interrupted() && c.ok == Some(true) {
                continue;
            }
            match c.ok {
                Some(true) => passed.push(c.key),
                Some(false) => lines.push(format!("  Failed ({}): {}", c.key, c.message)),
                None => lines.push(format!("  Unknown ({}): {}", c.key, c.message)),
            }
        }
        if !passed.is_empty() {
            lines.push(format!("  Passed: {}", passed.join(", ")));
        }
        if let Some(v) = &video {
            lines.extend(v.status.observations());
        }
        lines.push(String::new());
        crate::core::hardware::report(&mut lines);
        lines.push(String::new());
        lines.push(crate::core::crashlog::report());
        lines.push(String::new());
        lines.push("Updates:".into());
        let state = match &self.update_state {
            UpdateState::Idle => "idle".into(),
            UpdateState::Checking { .. } => "checking".into(),
            UpdateState::UpToDate { .. } => "up to date".into(),
            UpdateState::Available(info) => format!("{} available", info.version),
            UpdateState::Downloading { version, progress } => {
                format!("downloading {version} ({progress}%)")
            }
            UpdateState::ReadyToInstall {
                version,
                startup_ready,
                ..
            } => format!(
                "{version} downloaded ({})",
                if *startup_ready && s.install_on_startup() {
                    "next launch"
                } else {
                    "manual install"
                }
            ),
            UpdateState::Installing { version } => format!("installing {version}"),
            UpdateState::Unsupported { .. } => "unsupported".into(),
            UpdateState::Error { .. } => "failed".into(),
        };
        lines.push(format!(
            "  {state} | automatic checks: {} | install on startup: {}",
            s.check_updates,
            s.install_on_startup()
        ));
        lines.push(crate::core::updater::startup::history());
        lines.push(String::new());
        lines.push("Game detection:".into());
        lines.push(format!(
            "  Active game: {} | auto-add: {} | game only: {} | capture gated: {}",
            self.game.as_deref().unwrap_or("none"),
            s.auto_add_games,
            s.game_only,
            self.engine.is_gated()
        ));
        if s.game_only {
            if let Some((exe, reason)) = &self.last_gate_reason {
                lines.push(format!(
                    "  Last foreground app outside Clip it!: {exe} ({reason})"
                ));
            }
        }
        if let Some(last) = &self.last_clip_decision {
            lines.push(format!("  Last video trigger: {last}"));
        }
        if let Some(v) = &video {
            lines.push(String::new());
            lines.push("Video:".into());
            lines.push(format!(
                "  Requested: display {}, {}, {} fps, {} Mbps, {}, cursor: {}",
                s.video_monitor,
                s.video_resolution,
                s.video_fps,
                s.video_bitrate_mbps,
                s.video_format,
                s.video_capture_cursor
            ));
            lines.extend(v.status.report(v.codec));
            lines.push(format!(
                "  Buffer: {:.1} s, {:.1} MiB, {} packets, {} keyframes",
                v.buffered_secs, v.buffer_mb, v.buffered_packets, v.buffered_keyframes
            ));
            if s.long_buffer_on_drive {
                lines.push(format!("  On the drive: {:.1} MiB", v.drive_mb));
            }
        }

        // Usage & session summary (computed on demand from clip history — zero background cost).
        let mut lib_saved = 0usize;
        let mut lib_failed = 0usize;
        let mut lib_favorites = 0usize;
        let mut lib_edited = 0usize;
        let mut game_counts: HashMap<&str, usize> = HashMap::new();
        let mut sess_saved = 0usize;
        let mut sess_sound = 0usize;
        let mut sess_voice = 0usize;
        let mut sess_button = 0usize;
        let mut sess_other = 0usize;
        let mut sess_failed = 0usize;
        for entry in &self.history {
            match entry.status.as_str() {
                "saved" => {
                    lib_saved += 1;
                    if entry.favorite {
                        lib_favorites += 1;
                    }
                    if entry.is_edited() {
                        lib_edited += 1;
                    }
                    if !entry.game.is_empty() {
                        *game_counts.entry(entry.game.as_str()).or_insert(0) += 1;
                    }
                }
                "failed" => lib_failed += 1,
                _ => {}
            }
            if entry.time >= self.started_at_iso {
                match entry.status.as_str() {
                    "saved" => {
                        sess_saved += 1;
                        // "Your mic" is also the source of laughter, so go by what set it off.
                        match entry.sound.as_str() {
                            _ if entry.is_edited()
                                || entry.is_imported()
                                || entry.is_screenshot()
                                || entry.is_manual_recording() =>
                            {
                                sess_other += 1
                            }
                            "hype" => sess_voice += 1,
                            "button" => sess_button += 1,
                            _ => sess_sound += 1,
                        }
                    }
                    "failed" => sess_failed += 1,
                    _ => {}
                }
            }
        }
        let mut top_games: Vec<(&str, usize)> = game_counts.into_iter().collect();
        top_games.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        top_games.truncate(5);

        lines.push(String::new());
        lines.push("Usage:".to_string());
        lines.push(format!(
            "  Library: {} saved ({} favorites, {} edited), {} failed",
            lib_saved, lib_favorites, lib_edited, lib_failed
        ));
        lines.push(format!(
            "  This session: {} saved (sound={}, voice={}, button={}, other={}), {} failed",
            sess_saved, sess_sound, sess_voice, sess_button, sess_other, sess_failed
        ));
        if !top_games.is_empty() {
            let formatted: Vec<String> = top_games
                .iter()
                .map(|(g, n)| format!("{} ({})", g, n))
                .collect();
            lines.push(format!("  Top games: {}", formatted.join(", ")));
        }
        let recent: Vec<&HistoryEntry> = self.history.iter().rev().take(5).collect();
        if !recent.is_empty() {
            lines.push("  Recent clips:".to_string());
            for entry in recent {
                let ext = Path::new(&entry.file)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("-");
                let game = if entry.game.is_empty() {
                    "-"
                } else {
                    entry.game.as_str()
                };
                let why = if entry.why.is_empty() {
                    String::new()
                } else {
                    format!(", why={}", entry.why)
                };
                lines.push(format!(
                    "    {} | {} | {} ({}) | game={} | {}s | .{}{}",
                    entry.time,
                    entry.status,
                    entry.source,
                    entry.sound,
                    game,
                    entry.length,
                    ext,
                    why
                ));
            }
        }

        // Live audio & sound detection telemetry (already maintained in memory — zero extra cost).
        let telemetry = self.engine.snapshot_telemetry();
        let wanted = self.engine.wanted();
        let mut source_keys: Vec<SourceKey> = wanted.iter().cloned().collect();
        source_keys.sort_by(|a, b| a.source_id().cmp(&b.source_id()));
        let active_profile =
            if !s.active_game.is_empty() && s.detection_profiles.contains_key(&s.active_game) {
                s.active_game.as_str()
            } else {
                "Default"
            };
        let now_inst = Instant::now();
        let now_u = crate::core::engine::now_unix();
        lines.push(String::new());
        lines.push("Audio & Detection:".to_string());
        let device_list = |names: &[String]| {
            if names.is_empty() {
                "none listed".into()
            } else {
                names.join(", ")
            }
        };
        lines.push(format!(
            "  Microphones: {}",
            device_list(&self.devices.mics)
        ));
        lines.push(format!(
            "  Outputs: {}",
            device_list(&self.devices.speakers)
        ));
        if !self.devices.default_speaker.is_empty() {
            lines.push(format!(
                "  Default output: {}",
                self.devices.default_speaker
            ));
        }
        lines.push(format!(
            "  Profile: {} | classifier: {} | buffer: {:.1} s | stall restarts: {}",
            active_profile,
            if self.engine.is_tagger_loaded() {
                "loaded"
            } else {
                "resting"
            },
            self.engine.recorder.buffered_seconds(None),
            self.engine.stalled_restarts()
        ));
        for k in &source_keys {
            if let Some(t) = telemetry.get(k) {
                let age = now_inst.saturating_duration_since(t.alive).as_secs_f64();
                let broken = t
                    .broken_since
                    .map(|since| format!(", broken={:.0}s", (now_u - since).max(0.0)))
                    .unwrap_or_default();
                let state = match t.level {
                    crate::core::engine::SourceLevel::Score(v) => format!("score={:.2}", v),
                    crate::core::engine::SourceLevel::Loading => "loading".into(),
                    crate::core::engine::SourceLevel::Error => "error".into(),
                };
                lines.push(format!(
                    "  Source [{}]: {}, vol={:.4}, heard=\"{}\", last heartbeat={:.1}s ago{}",
                    k.short_label(),
                    state,
                    t.volume,
                    t.heard.0,
                    age,
                    broken
                ));
                if t.channels > 0 {
                    let mix = t
                        .mix_format
                        .map(|(hz, ch)| format!("{hz} Hz, {ch} ch"))
                        .unwrap_or_else(|| "process loopback".into());
                    lines.push(format!(
                        "    {} | mix: {mix} | capture: {} Hz, {} ch | exclusion: {:?}",
                        t.device_name,
                        crate::core::wasapi::CAPTURE_SR,
                        t.channels,
                        t.exclusion_state
                    ));
                }
                if let Some(err) = &t.last_error {
                    lines.push(format!(
                        "    Stream interruptions: {} | last error: {err}",
                        t.stream_interruptions
                    ));
                }
            } else {
                lines.push(format!("  Source [{}]: starting", k.short_label()));
            }
        }

        // Voice recognition & adaptive silence-gate health.
        let vdiag = self.voice.diagnostics();
        let asleep_pct = if vdiag.stats.total_chunks > 0 {
            (vdiag.stats.gated_chunks as f64 / vdiag.stats.total_chunks as f64) * 100.0
        } else {
            0.0
        };
        lines.push(String::new());
        lines.push("Voice:".to_string());
        lines.push(format!(
            "  Backend: {} | {} | asleep: {:.1}% ({}/{} chunks) | wakes: {}",
            vdiag.backend,
            if vdiag.awake { "awake" } else { "asleep" },
            asleep_pct,
            vdiag.stats.gated_chunks,
            vdiag.stats.total_chunks,
            vdiag.stats.wakes
        ));
        lines.push(format!(
            "  Noise floor: {:.4} RMS | wake threshold: {:.4} RMS | hits: {} clip / {} screenshot / {} cancel",
            vdiag.noise_floor_rms,
            vdiag.wake_threshold_rms,
            vdiag.session_clip_hits,
            vdiag.session_screenshot_hits,
            vdiag.session_cancel_hits
        ));
        lines.push(format!(
            "  Voice cancel: {} | screenshot: {} | clip phrases: {} | phrases: {:?}",
            s.voice_cancel,
            screenshot_enabled(&s),
            s.hype_phrases,
            wanted_phrases(&s)
        ));

        lines.push(String::new());
        lines.push("Screenshots:".to_string());
        lines.extend(crate::core::screenshot::diagnostics_lines());

        lines.push(String::new());
        lines.push("Settings:".to_string());
        lines.push(format!(
            "  Lookback: {} s | forward: {} s | cleanup: {} days",
            s.audio_clip_length, s.audio_clip_forward, s.cleanup_days
        ));
        if !s.use_video_mode() {
            lines.push(format!("  Audio format: {}", s.audio_format));
        }
        lines.push(format!(
            "  Auto clip: {} | delay: {} s | max wait: {} s",
            s.auto_clip, s.clip_delay, s.max_wait
        ));
        lines.push(format!(
            "  Hotkeys: clip {:?}, pause {:?}, gamepad {:?}",
            s.hotkey, s.pause_hotkey, s.pad_button
        ));
        lines.push(format!(
            "  Triggers: {:?} | mic: {} | group laughs: {}",
            s.active_triggers().collect::<Vec<_>>(),
            s.listen_mic,
            s.detection().group_laughs
        ));
        lines.push(format!("  Threshold: {:.2} | min laugh: {:.2} s | pause tolerance: {:.2} s | cooldown: {:.1} s",
            s.detection().threshold, s.detection().min_laugh, s.detection().pause_tolerance, s.detection().cooldown));

        // Recent warnings & errors from the tail of the log file (bounded to last 64 KiB, on demand only).
        let log_file = version::log_path();
        if let Ok(mut f) = std::fs::File::open(&log_file) {
            if let Ok(meta) = f.metadata() {
                let len = meta.len();
                let start = len.saturating_sub(64 * 1024);
                if f.seek(SeekFrom::Start(start)).is_ok() {
                    let mut raw = Vec::new();
                    if f.read_to_end(&mut raw).is_ok() {
                        let buf = String::from_utf8_lossy(&raw);
                        let all_lines: Vec<&str> =
                            buf.lines().skip(usize::from(start > 0)).collect();
                        let user_profile = std::env::var("USERPROFILE").ok();
                        let warn_lines: Vec<String> = all_lines
                            .into_iter()
                            .filter(|l| {
                                l.contains(" WARN ") || l.contains(" ERROR ") || l.contains("PANIC")
                            })
                            .rev()
                            .take(12)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .map(|l| {
                                if let Some(ref prof) = user_profile {
                                    l.replace(prof, "%USERPROFILE%")
                                } else {
                                    l.to_string()
                                }
                            })
                            .collect();
                        if !warn_lines.is_empty() {
                            lines.push(String::new());
                            lines.push("Recent Warnings & Errors:".to_string());
                            for wl in warn_lines {
                                lines.push(format!("  {}", wl));
                            }
                        }
                    }
                }
            }
        }

        lines.join("\n")
    }
}
