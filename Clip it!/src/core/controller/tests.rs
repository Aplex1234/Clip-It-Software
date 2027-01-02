use super::*;
use crate::core::clips::load_history;
use crate::core::recorder::SR;
use once_cell::sync::Lazy;
use parking_lot::Mutex as TestMutex;
use tempfile::tempdir;

static APPDATA_LOCK: Lazy<TestMutex<()>> = Lazy::new(|| TestMutex::new(()));

struct ScopedAppData {
    _guard: parking_lot::MutexGuard<'static, ()>,
    _dir: tempfile::TempDir,
    prev: Option<std::ffi::OsString>,
    feed: Vec<(&'static str, std::ffi::OsString)>,
}

impl ScopedAppData {
    fn new() -> Self {
        let guard = APPDATA_LOCK.lock();
        let dir = tempdir().unwrap();
        let prev = std::env::var_os("APPDATA");
        std::env::set_var("APPDATA", dir.path());
        // The release build sets CLIP_IT_REPO, which would win over a test's own update feed.
        let feed = [
            "CLIP_IT_UPDATE_MANIFEST",
            "CLIP_IT_FEED_URL",
            "CLIP_IT_REPO",
        ]
        .into_iter()
        .filter_map(|name| {
            let value = std::env::var_os(name)?;
            std::env::remove_var(name);
            Some((name, value))
        })
        .collect();
        Self {
            _guard: guard,
            _dir: dir,
            prev,
            feed,
        }
    }
}

impl Drop for ScopedAppData {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("APPDATA", v),
            None => std::env::remove_var("APPDATA"),
        }
        for (name, value) in &self.feed {
            std::env::set_var(name, value);
        }
    }
}

fn make_test_controller(settings: Settings) -> Controller {
    let ctrl = Controller::new(settings);
    ctrl.video_recorder.stop();
    ctrl.engine.stop_all();
    ctrl.hotkeys.stop();
    ctrl.gamepad.stop();
    ctrl
}

fn audio_test_settings(dir: &Path, length: u32, forward: u32) -> Settings {
    Settings {
        running: true,
        clip_mode: "audio".into(),
        audio_clip_length: length,
        audio_clip_forward: forward,
        audio_clips_folder: dir.to_string_lossy().into_owned(),
        sound_cue: false,
        ..Settings::default()
    }
}

fn feed_mic_range(
    ctrl: &Controller,
    range: std::ops::RangeInclusive<usize>,
    amp: f32,
    max_secs: f64,
) {
    let mic = SourceKey::mic("");
    let block = vec![amp; SR as usize / 20];
    for i in range {
        ctrl.engine
            .recorder
            .feed(&mic, &block, 1, max_secs, Some(i as f64 * 0.05));
    }
}

fn feed_mic_recent(ctrl: &Controller, count: usize) {
    let mic = SourceKey::mic("");
    let block = vec![0.25_f32; SR as usize / 20];
    let now = ctrl.engine.recorder.now_secs();
    for i in 0..count {
        ctrl.engine.recorder.feed(
            &mic,
            &block,
            1,
            30.0,
            Some(now - (count - 1 - i) as f64 * 0.05),
        );
    }
}

#[test]
fn library_folder_import_rename_and_persistence() {
    let _iso = ScopedAppData::new();
    let tmp = tempdir().unwrap();
    let first = tmp.path().join("external.mp4");
    let second = tmp.path().join("renamed.mp4");
    std::fs::write(&first, b"video").unwrap();
    let settings = Settings {
        running: false,
        audio_clips_folder: tmp.path().display().to_string(),
        ..Default::default()
    };
    let mut ctrl = make_test_controller(settings.clone());
    let mut sync = super::super::library_folder::FolderSync::default();
    let mut refresh = |ctrl: &mut Controller| {
        let deadline = Instant::now() + Duration::from_secs(5);
        let history = Arc::new(ctrl.history.clone());
        loop {
            if let Some(Some(update)) = sync.poll(&settings, ctrl.history_revision, &history) {
                ctrl.apply_folder_history(update);
                return;
            }
            assert!(Instant::now() < deadline, "folder refresh timed out");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    refresh(&mut ctrl);
    assert_eq!(ctrl.history.len(), 1);
    let id = ctrl.history[0].runtime_id;
    assert!(id > 0 && ctrl.unsaved_clip_files(&[id]).is_empty());
    ctrl.toggle_favorite(id).unwrap();
    ctrl.rename_clip(id, "Keep me").unwrap();
    std::fs::rename(&first, &second).unwrap();
    refresh(&mut ctrl);
    assert_eq!(ctrl.history[0].runtime_id, id);
    ctrl.poll_history(true);
    let saved = load_history();
    assert_eq!(saved.len(), 1);
    assert!(saved[0].favorite && saved[0].file_id.is_some());
    assert_eq!(saved[0].display_title(), "Keep me");
    assert_eq!(Path::new(&saved[0].file), second);
}

#[test]
fn cleanup_only_recycles_due_original_recordings() {
    let _iso = ScopedAppData::new();
    let tmp = tempdir().unwrap();
    let file = tmp.path().join("new.wav");
    std::fs::write(&file, b"audio").unwrap();
    let mut ctrl = make_test_controller(Settings::default());
    ctrl.history.clear();
    assert!(ctrl.record_history("saved", file.to_str().unwrap()));
    ctrl.poll_history(true);
    ctrl.history = load_history();
    ctrl.history[0].runtime_id = 1;
    let start = ctrl.history[0].cleanup.as_ref().unwrap().recorded;
    let due = start + 30 * clips::DAY;
    assert_eq!(
        ctrl.history[0].cleanup_deadline(7, 0),
        Some(start + 7 * clips::DAY)
    );
    assert_eq!(ctrl.history[0].cleanup_deadline(14, due), Some(due));
    let unexpected = |_: &Path| -> std::io::Result<()> { panic!("protected clip") };
    assert!(!ctrl.cleanup_one(due - 1, unexpected));
    ctrl.settings.write().cleanup_days = 0;
    assert!(!ctrl.cleanup_one(due, unexpected));
    ctrl.settings.write().cleanup_days = 30;
    ctrl.history[0].favorite = true;
    assert!(!ctrl.cleanup_one(due, unexpected));
    ctrl.history[0].favorite = false;
    ctrl.history[0].source = "Edited copy".into();
    assert!(!ctrl.cleanup_one(due, unexpected));
    ctrl.history[0].source.clear();
    ctrl.playing_clip = Some(1);
    assert!(!ctrl.cleanup_one(due, unexpected));
    ctrl.playing_clip = None;
    assert!(ctrl.cleanup_one(due, |_| Err(std::io::ErrorKind::PermissionDenied.into())));
    assert!(file.exists());
    assert_eq!(ctrl.history.len(), 1);
    ctrl.cleanup_cursor = 0;
    let away = tmp.path().join("away.wav");
    std::fs::rename(&file, &away).unwrap();
    std::fs::write(&file, b"replacement").unwrap();
    assert!(ctrl.cleanup_one(due, unexpected));
    assert_eq!(std::fs::read(&file).unwrap(), b"replacement");
    std::fs::rename(&file, tmp.path().join("replacement.wav")).unwrap();
    std::fs::rename(&away, &file).unwrap();
    ctrl.cleanup_cursor = 0;
    assert!(ctrl.cleanup_one(due, |path| std::fs::rename(
        path,
        tmp.path().join("bin.wav")
    )));
    assert!(!file.exists());
    ctrl.poll_history(true);
    assert!(load_history().is_empty());
}

#[test]
fn preview_test_notification_can_be_dismissed() {
    let _iso = ScopedAppData::new();
    let mut ctrl = Controller::new(Settings {
        running: false,
        ..Settings::default()
    });
    ctrl.test_toast();
    let id = ctrl.toast.as_ref().unwrap().id;
    ctrl.toast_action_tx.send(ToastAction::Close(id)).unwrap();
    ctrl.tick_preview_toast();
    assert!(ctrl.toast.is_none());
}

#[test]
fn replacement_keeps_the_library_entry_and_drops_a_stray_import() {
    let _iso = ScopedAppData::new();
    let tmp = tempdir().unwrap();
    let file = tmp.path().join("clip.mp4");
    std::fs::write(&file, b"original").unwrap();
    let mut ctrl = Controller::new(Settings {
        running: false,
        ..Settings::default()
    });
    ctrl.history.clear();
    ctrl.record_history("saved", file.to_str().unwrap());
    let id = ctrl.history[0].runtime_id;
    ctrl.toggle_favorite(id).unwrap();
    ctrl.rename_clip(id, "Best one").unwrap();
    let original = ctrl.replaceable_clip(id).unwrap();
    let old_id = original.file_id.clone();
    std::fs::remove_file(&file).unwrap();
    let made = tmp.path().join("clip - edited 1.mp4");
    std::fs::write(&made, b"edited").unwrap();
    let mut edited = original.clone();
    edited.file = made.to_string_lossy().into_owned();
    edited.length = 9;
    let mut stray = edited.clone();
    (stray.status, stray.runtime_id) = ("imported".into(), 900);
    ctrl.history.push(stray);
    std::fs::rename(&made, &file).unwrap();

    // The entry survives even if a folder check dropped it during the swap.
    ctrl.history.retain(|e| e.runtime_id != id);
    let (entry, saved) = ctrl.register_replacement(original, &edited, &file);
    assert!(saved && ctrl.history.len() == 1);
    assert_eq!(
        (entry.runtime_id, entry.length, entry.title.as_str()),
        (id, 9, "Best one")
    );
    assert!(entry.favorite && entry.is_edited() && entry.cleanup.is_none());
    assert!(entry.file_id.is_some() && entry.file_id != old_id);

    ctrl.record_history("saved", file.to_str().unwrap());
    assert!(
        ctrl.replaceable_clip(id).is_none(),
        "shared files are never replaced"
    );
}

#[test]
fn explicit_favorite_confirmation_does_not_bypass_other_favorites() {
    let _iso = ScopedAppData::new();
    let tmp = tempdir().unwrap();
    let file = tmp.path().join("favorite.wav");
    std::fs::write(&file, b"test").unwrap();
    let mut ctrl = Controller::new(Settings {
        running: false,
        ..Settings::default()
    });
    ctrl.history.clear();
    ctrl.record_history("saved", file.to_str().unwrap());
    let id = ctrl.history.last().unwrap().runtime_id;
    ctrl.toggle_favorite(id).unwrap();
    assert!(ctrl.delete_clip(id).is_err());
    ctrl.record_history("saved", file.to_str().unwrap());
    let other = ctrl.history.last().unwrap().runtime_id;
    ctrl.toggle_favorite(other).unwrap();
    assert!(ctrl
        .recycle_entry(id, true, |_| panic!("shared file"))
        .is_err());
    ctrl.toggle_favorite(other).unwrap();
    assert!(ctrl.recycle_entry(id, true, |_| Ok(())).unwrap());
    assert!(!ctrl.history.iter().any(|e| e.runtime_id == id));
}

#[test]
fn favorites_block_file_deletion_and_survive_clear() {
    let _iso = ScopedAppData::new();
    let tmp = tempdir().unwrap();
    let file = tmp.path().join("favorite.wav");
    std::fs::write(&file, b"test").unwrap();
    let mut ctrl = make_test_controller(Settings::default());
    ctrl.history.clear();
    ctrl.record_history("saved", file.to_str().unwrap());
    let id = ctrl.history.last().unwrap().runtime_id;
    assert!(ctrl.toggle_favorite(id).unwrap());
    ctrl.rename_clip(id, "  My highlight  ").unwrap();
    ctrl.poll_history(true);
    let original = load_history().remove(0);
    assert_eq!(original.display_title(), "My highlight");
    assert!(ctrl.register_edit(original));
    assert!(ctrl.history.last().unwrap().is_edited());
    assert_eq!(
        ctrl.history.last().unwrap().display_title(),
        "My highlight (edit)"
    );
    ctrl.rename_clip(id, "").unwrap();
    ctrl.poll_history(true);
    assert!(load_history()[0]
        .display_title()
        .starts_with("Desktop \u{00b7} "));
    ctrl.record_history("saved", file.to_str().unwrap());
    let duplicate = ctrl.history.last().unwrap().runtime_id;
    assert!(ctrl.delete_clip(duplicate).is_err());
    assert!(ctrl.delete_clip(id).is_err());
    let ids: Vec<u64> = ctrl.history.iter().map(|e| e.runtime_id).collect();
    assert!(
        ctrl.unsaved_clip_files(&ids).is_empty(),
        "a duplicate entry must not recycle a Favorite's file"
    );
    assert_eq!(ctrl.history.len(), 3);
    ctrl.poll_history(true);
    assert!(load_history()[0].favorite);
    assert!(file.exists());
    assert!(!ctrl.toggle_favorite(id).unwrap());
    assert!(ctrl.delete_clip(id).unwrap());
    assert!(!file.exists());
}

#[test]
fn test_thumbs_down_raises_threshold_per_sound() {
    let _iso = ScopedAppData::new();
    let mut settings = Settings::default();
    settings.running = true;
    settings.clip_mode = "audio".into();
    settings.defaults.cooldown = 0.0;
    settings.defaults.threshold = 0.30;
    settings.defaults.triggers = vec![
        "laughter".into(),
        "cheering".into(),
        "shouting".into(),
        "screaming".into(),
        "gasp".into(),
    ];

    let mut ctrl = make_test_controller(settings);

    for sound in ["laughter", "cheering", "shouting", "screaming", "gasp"] {
        let before = ctrl.snapshot_settings().defaults.sound_level(sound);
        ctrl.last_prompt_unix = 0.0;
        ctrl.on_laugh(Some(SourceKey::mic("")), sound, None, None);
        assert!(ctrl.toast.is_some(), "toast should show for {}", sound);
        ctrl.on_not_funny();
        let after = ctrl.snapshot_settings().defaults.sound_level(sound);
        assert!(
            after > before,
            "expected thumbs-down to raise {} threshold (before {}, after {})",
            sound,
            before,
            after
        );
        assert!(
            (after - 0.33).abs() < 1e-5,
            "expected 0.30 -> 0.33 for {}",
            sound
        );
    }

    assert!(ctrl.history.is_empty());
    // Pressing thumbs down on cheering again should only raise cheering, not laughter
    let laugh_before = ctrl.snapshot_settings().defaults.sound_level("laughter");
    let cheer_before = ctrl.snapshot_settings().defaults.sound_level("cheering");
    ctrl.last_prompt_unix = 0.0;
    ctrl.on_laugh(Some(SourceKey::mic("")), "cheering", None, None);
    ctrl.on_not_funny();
    assert_eq!(
        ctrl.snapshot_settings().defaults.sound_level("laughter"),
        laugh_before
    );
    assert!(ctrl.snapshot_settings().defaults.sound_level("cheering") > cheer_before);

    ctrl.game = Some("Fortnite".into());
    ctrl.mutate_settings(|s| {
        s.select_game(Some("Fortnite"));
        s.profile_mut(Some("Fortnite"))
            .sound_levels
            .insert("cheering".into(), 0.5);
    });
    ctrl.last_prompt_unix = 0.0;
    ctrl.on_laugh(Some(SourceKey::mic("")), "cheering", None, None);
    ctrl.game = None;
    ctrl.mutate_settings(|s| {
        s.select_game(None);
    });
    let desktop = ctrl.snapshot_settings().detection().sound_level("cheering");
    ctrl.on_not_funny();
    let s = ctrl.snapshot_settings();
    assert_eq!(s.profile(Some("Fortnite")).sound_level("cheering"), 0.55);
    assert_eq!(s.detection().sound_level("cheering"), desktop);
}

#[test]
fn test_sound_and_phrase_detection_can_be_disabled_independently() {
    let _iso = ScopedAppData::new();
    let clips = tempdir().unwrap();
    let mut settings = audio_test_settings(
        clips.path(),
        Settings::default().audio_clip_length,
        Settings::default().audio_clip_forward,
    );
    settings.defaults.cooldown = 0.0;
    settings.auto_clip = true;
    settings.clip_delay = 5.0;

    let mut ctrl = make_test_controller(settings);
    let mic = SourceKey::mic("");

    ctrl.on_laugh(Some(mic.clone()), "laughter", None, None);
    assert!(ctrl.pending.is_some());
    ctrl.mutate_settings(|s| s.defaults.sound_detection_enabled = false);
    assert_eq!(ctrl.snapshot_settings().defaults.triggers, ["laughter"]);
    assert!(!ctrl.snapshot_settings().has_active_triggers());
    ctrl.mutate_settings(|s| s.defaults.sound_detection_enabled = true);
    assert!(ctrl.snapshot_settings().active_triggers().eq(["laughter"]));
    ctrl.mutate_settings(|s| s.defaults.sound_detection_enabled = false);
    assert!(ctrl.pending.is_none());
    assert!(ctrl.toast.is_none());
    ctrl.on_laugh(Some(mic.clone()), "laughter", None, None);
    assert!(ctrl.toast.is_none());

    let phrase = || VoiceHeard {
        kind: VoiceKind::Clip,
        text: "clip it".into(),
    };
    ctrl.mutate_settings(|s| s.hype_phrases = false);
    ctrl.on_voice(phrase());
    assert!(ctrl.toast.is_none());

    assert!(ctrl.snapshot_settings().running);
    feed_mic_recent(&ctrl, 20);
    ctrl.mutate_settings(|s| s.audio_clip_forward = 0);
    ctrl.clip_now("Manual", "button", Some("Manual clip"), true);
    ctrl.drain_clip_queue();
    let saved = ctrl.history.last().expect("manual clip should be saved");
    assert_eq!(saved.status, "saved");
    assert!(Path::new(&saved.file).is_file());
}

#[test]
fn test_forward_clip_records_back_plus_forward_window() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut settings = audio_test_settings(dir.path(), 4, 2);
    settings.defaults.cooldown = 0.0;
    let mut ctrl = make_test_controller(settings);

    // Feed 6 seconds of audio spanning t = 0..6s (anchor at t = 4s -> window [0, 6])
    feed_mic_range(&ctrl, 1..=120, 0.25, 10.0);

    // Anchor at t = 4.0 -> [0.0, 6.0] = 6s clip (4s back + 2s forward)
    let moment = Moment {
        key: Some(SourceKey::mic("")),
        sound: "laughter".into(),
        source: "Your mic".into(),
        game: None,
        sound_profile: None,
        auto: false,
        peak: 0.8,
        rec_trigger_ts: 4.0,
        length: 0,
        why: String::new(),
        commit: 0,
    };
    ctrl.finish_audio_clip_window(0.0, 6.0, "laughter", "", Some(moment), false);

    ctrl.drain_clip_queue();
    let last = ctrl.history.last().expect("saved clip entry");
    assert_eq!(last.status, "saved");
    assert_eq!(last.length, 6);
    assert!(Path::new(&last.file).is_file());
}

#[test]
fn test_voice_clip_shows_compact_ack_and_saves_silently() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut ctrl = make_test_controller(audio_test_settings(dir.path(), 2, 2));
    ctrl.game = Some("Roblox".into());

    // Seed 2 seconds of audio before saying "save that"
    feed_mic_range(&ctrl, 1..=40, 0.25, 10.0);

    ctrl.mutate_settings(|s| {
        s.hype_phrases = true;
        s.custom_clip_phrases.push("save that".into());
    });
    ctrl.on_voice(VoiceHeard {
        kind: VoiceKind::Clip,
        text: "save that".into(),
    });
    let toast = ctrl
        .toast
        .as_ref()
        .expect("compact ack pill should be visible");
    assert_eq!(toast.mode, ToastMode::ClipAck);
    assert_eq!(toast.title, "Clipping");
    assert!(toast.expires_at.is_some());
    let fc = ctrl
        .forward_clips
        .pop()
        .expect("forward clip should be queued");
    assert!(fc.silent, "voice forward clip must finish silently");
    assert!((fc.target_rec_ts - fc.start_rec_ts - 4.0).abs() < 1e-6);

    // Simulate 2s compact ack expiring before the forward window completes
    ctrl.dismiss_toast();

    // Feed the remaining 2s of forward audio and complete the forward clip window
    feed_mic_range(&ctrl, 41..=80, 0.25, 10.0);
    ctrl.finish_audio_clip_window(0.0, 4.0, &fc.sound_key, &fc.game_name, fc.moment, fc.silent);

    ctrl.drain_clip_queue();
    // Clip is saved automatically into Roblox subfolder with zero follow-up toast
    assert!(ctrl.toast.is_none(), "forward clip save must stay silent");
    let last = ctrl.history.last().expect("saved clip entry");
    assert_eq!(last.status, "saved");
    assert_eq!(last.game, "Roblox");
    assert!(Path::new(&last.file).is_file());
    assert_eq!(
        Path::new(&last.file)
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str()),
        Some("Roblox")
    );
}

#[test]
fn dont_clip_after_the_popup_closes_still_cancels_and_says_so() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut settings = audio_test_settings(dir.path(), 2, 2);
    settings.voice_cancel = true;
    let mut ctrl = make_test_controller(settings);
    ctrl.history.clear();
    let mic = SourceKey::mic("");
    feed_mic_range(&ctrl, 1..=40, 0.25, 10.0);
    let cancel = || VoiceHeard {
        kind: VoiceKind::Cancel,
        text: "don't clip".into(),
    };
    let prompt = |ctrl: &mut Controller| {
        ctrl.moment = Some(Moment {
            key: Some(mic.clone()),
            sound: "laughter".into(),
            source: "Your mic".into(),
            game: None,
            sound_profile: None,
            auto: false,
            peak: 0.5,
            rec_trigger_ts: 2.0,
            length: 0,
            why: String::new(),
            commit: 0,
        });
        ctrl.show_toast(ToastMode::Ask, "Your mic", "laughter", false, None);
    };
    let not_saved = |ctrl: &Controller| {
        let t = ctrl.toast.as_ref().expect("cancel must show a popup");
        assert_eq!(
            (t.mode, t.title.as_str()),
            (ToastMode::Info, "Clip not saved")
        );
    };

    // 1. While the popup is up.
    prompt(&mut ctrl);
    ctrl.on_voice(cancel());
    not_saved(&ctrl);
    assert!(ctrl.forward_clips.is_empty() && ctrl.history.is_empty());

    // 2. Accepted, popup closed, still recording the seconds after the moment.
    prompt(&mut ctrl);
    ctrl.clip();
    assert_eq!(ctrl.toast.as_ref().unwrap().title, "Clipping");
    assert_eq!(ctrl.forward_clips.len(), 1);
    ctrl.sync_cancel_listening();
    assert!(
        ctrl.voice.is_active(),
        "must keep listening until the clip is written"
    );
    ctrl.on_voice(cancel());
    not_saved(&ctrl);
    assert!(ctrl.forward_clips.is_empty() && ctrl.history.is_empty());

    // 3. Already written a moment ago: moved to the Recycle Bin.
    ctrl.mutate_settings(|s| s.audio_clip_forward = 0);
    prompt(&mut ctrl);
    ctrl.clip();
    ctrl.drain_clip_queue();
    let file = ctrl.history.last().expect("saved").file.clone();
    assert!(Path::new(&file).is_file());
    ctrl.on_voice(cancel());
    not_saved(&ctrl);
    assert_eq!(
        ctrl.toast.as_ref().unwrap().subtitle,
        "Moved to the Recycle Bin"
    );
    assert!(ctrl.history.is_empty() && !Path::new(&file).exists());

    // 4. Video still being written when cancelled: discarded on arrival, never listed.
    let late = dir.path().join("late.mp4");
    std::fs::write(&late, b"mp4").unwrap();
    ctrl.cancelled_commits.insert(99);
    prompt(&mut ctrl);
    let mut m = ctrl.moment.take();
    m.as_mut().unwrap().commit = 99;
    ctrl.dismiss_toast();
    ctrl.handle_save_outcome(
        true,
        "",
        m,
        true,
        None,
        Ok(Some((late.to_string_lossy().into(), 4))),
        false,
    );
    assert!(ctrl.history.is_empty() && !late.exists() && ctrl.cancelled_commits.is_empty());

    // 5. The same, but Windows won't recycle the file: it's listed, and the app says so.
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::write(&late, b"mp4").unwrap();
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&late)
        .unwrap();
    ctrl.cancelled_commits.insert(100);
    prompt(&mut ctrl);
    let mut m = ctrl.moment.take();
    m.as_mut().unwrap().commit = 100;
    ctrl.dismiss_toast();
    ctrl.handle_save_outcome(
        true,
        "",
        m,
        true,
        None,
        Ok(Some((late.to_string_lossy().into(), 4))),
        false,
    );
    drop(lock);
    assert_eq!(ctrl.toast.as_ref().unwrap().title, "Clip was saved");
    assert!(late.exists() && ctrl.history.len() == 1 && ctrl.history[0].length == 4);
    assert!(ctrl.health_checks().iter().any(|h| h.key == "kept-clip"));
    ctrl.delete_clip(ctrl.history[0].runtime_id).unwrap();
    assert!(!ctrl.health_checks().iter().any(|h| h.key == "kept-clip"));

    // Nothing left to undo: stop listening.
    ctrl.cancel_window = None;
    ctrl.sync_cancel_listening();
    assert!(!ctrl.voice.is_active());
}

#[test]
fn test_apply_update_rejects_unverified_path_and_surfaces_rollback_notice() {
    let _iso = ScopedAppData::new();

    // Seed a simulated rollback report from a previous restart-to-update attempt
    let updates = version::updates_dir();
    std::fs::create_dir_all(&updates).unwrap();
    let report = crate::core::updater::UpdateApplyResult {
        status: "rolled_back".to_string(),
        target_version: "9.9.9".to_string(),
        message: "Update v9.9.9 failed on startup and was rolled back.".to_string(),
    };
    std::fs::write(
        updates.join("last-update-result.json"),
        serde_json::to_string(&report).unwrap(),
    )
    .unwrap();

    let mut ctrl = make_test_controller(Settings {
        running: false,
        ..Settings::default()
    });

    assert_eq!(
        ctrl.last_update_notice.as_deref(),
        Some("Update v9.9.9 failed on startup and was rolled back.")
    );
    assert!(matches!(ctrl.update_state, UpdateState::Error { .. }));
    assert!(!updates.join("last-update-result.json").exists());
    assert!(ctrl.diagnostics().contains("9.9.9 | rolled_back"));
    ctrl.on_update_state(UpdateState::Error {
        manual: false,
        message: "Connection failed https://example.com/?private_token".into(),
    });
    ctrl.on_update_state(UpdateState::UpToDate { manual: false });
    let report = ctrl.diagnostics();
    assert!(report.contains("check | Connection failed"));
    assert!(report.contains(" | up to date"));
    crate::core::updater::startup::record_install("99.0.0");
    crate::core::updater::startup::confirm_install(None);
    assert!(!updates.join("last-success.txt").exists());
    crate::core::updater::startup::record_install(version::VERSION);
    crate::core::updater::startup::confirm_install(None);
    assert!(updates.join("last-success.txt").exists());
    assert!(!report.contains("private_token"));

    // Only the requested replacement may resume the restart, and only once.
    ctrl.restart_after_download = Some("9.9.9".into());
    assert!(!ctrl.take_update_restart());
    ctrl.update_state = UpdateState::ReadyToInstall {
        startup_ready: false,
        path: r"C:\Windows\System32\cmd.exe".to_string(),
        version: "9.9.9".to_string(),
        page: String::new(),
        is_installer: false,
    };
    assert!(ctrl.take_update_restart());
    assert!(!ctrl.take_update_restart());
    ctrl.restart_after_download = Some("10.0.0".into());
    assert!(!ctrl.take_update_restart());
    // Injecting an arbitrary untracked ReadyToInstall path must be rejected without quitting
    assert!(ctrl.begin_update_restart().is_none());
    assert!(!ctrl.quit_requested);
    assert!(matches!(ctrl.update_state, UpdateState::Error { .. }));
}

/// Answers one update check after `delay`, reporting `version` as the latest release.
fn slow_update_server(version: &str, delay: Duration) -> String {
    use std::io::{Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/latest.json", server.local_addr().unwrap());
    let body = serde_json::json!({
            "channel": version::UPDATE_CHANNEL, "app_id": version::APP_ID, "version": version,
            "assets": [{ "name": "ClipIt-Setup.exe", "kind": "installer", "size": 1, "sha256": "a".repeat(64),
                "browser_download_url": url.replace("latest.json", "ClipIt-Setup.exe") }],
        }).to_string();
    std::thread::spawn(move || {
        let (mut client, _) = server.accept().unwrap();
        let _ = client.read(&mut [0; 4096]);
        std::thread::sleep(delay);
        let _ = write!(client, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    });
    url
}

#[test]
fn restarting_to_update_never_holds_up_the_app() {
    use crate::ui::{
        bridge::{AppBridge, ExitAction},
        toast::ToastOverlay,
        tray::TrayController,
    };
    let _iso = ScopedAppData::new();
    let updates = version::updates_dir();
    std::fs::create_dir_all(&updates).unwrap();
    let package = updates.join("ClipIt-Update-98.0.0.exe");

    for (latest, quit) in [("98.0.0", false), ("99.0.0", false), ("98.0.0", true)] {
        std::fs::write(&package, b"not the real update").unwrap();
        let info = ReleaseInfo {
            version: "98.0.0".into(),
            asset_name: "ClipIt-Setup.exe".into(),
            url: String::new(),
            size: 0,
            page: String::new(),
            sha256: "b".repeat(64),
            is_installer: true,
            manual: true,
        };
        let mut ctrl = make_test_controller(Settings {
            running: false,
            ..Settings::default()
        });
        ctrl.updater.stage_for_test(&package, info);
        ctrl.update_state = UpdateState::ReadyToInstall {
            startup_ready: false,
            path: package.display().to_string(),
            version: "98.0.0".into(),
            page: String::new(),
            is_installer: true,
        };
        let feed = slow_update_server(latest, Duration::from_millis(1200));
        std::fs::write(
            version::user_feed_config_path(),
            serde_json::json!({ "channel": version::UPDATE_CHANNEL, "feed_url": feed }).to_string(),
        )
        .unwrap();
        assert!(
            matches!(version::update_feed_config(), version::UpdateFeedConfig::ManifestUrl { url, .. } if url == feed)
        );

        let toast = ToastOverlay::start(ctrl.toast_action_tx.clone());
        let b = AppBridge::new(
            Arc::new(parking_lot::Mutex::new(ctrl)),
            toast,
            TrayController::preview(),
            true,
        );
        b.schedule_exit(ExitAction::Restart);
        let worker = {
            let b = Arc::clone(&b);
            std::thread::spawn(move || b.exit_ready())
        };

        // The window asks for this lock on every frame, so a long wait here is a frozen app.
        let started = Instant::now();
        let mut longest = Duration::ZERO;
        while !worker.is_finished() {
            let asked = Instant::now();
            drop(b.ctrl.lock());
            longest = longest.max(asked.elapsed());
            if quit && started.elapsed() > Duration::from_millis(300) && !b.is_quitting() {
                b.perform_shutdown();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            started.elapsed() >= Duration::from_secs(1),
            "the slow check really ran"
        );
        assert!(
            longest < Duration::from_millis(500),
            "the app was stuck for {longest:?}"
        );
        assert!(
            !worker.join().unwrap(),
            "nothing to install, so the app stays open"
        );

        let c = b.ctrl.lock();
        assert!(!c.quit_requested);
        if quit {
            assert!(
                package.is_file() && c.update_state.ready_version().is_some(),
                "quitting leaves the update for later"
            );
        } else if latest == "99.0.0" {
            assert!(!b.exit_pending() && package.is_file());
            assert_eq!(c.restart_after_download.as_deref(), Some("99.0.0"));
            assert!(
                matches!(&c.update_state, UpdateState::Downloading { version, .. } if version == "99.0.0")
            );
        } else {
            assert!(
                !b.exit_pending() && !package.exists(),
                "a damaged download is removed"
            );
            assert!(
                matches!(&c.update_state, UpdateState::Error { message, .. } if message.contains("SHA-256"))
            );
        }
        drop(c);
        b.toast.stop();
    }
}

#[test]
fn setup_blocks_capture_and_manual_start() {
    let _iso = ScopedAppData::new();
    let mut ctrl = Controller::startup(Settings::default());
    ctrl.mutate_settings(|s| {
        s.running = true;
        s.game_only = false;
    });
    ctrl.start_manual();
    ctrl.tick(true);
    assert!(ctrl.engine.wanted().is_empty());
    assert!(!ctrl.video_recorder.is_running());
    assert!(!ctrl.manual_active());
}

#[test]
fn excluding_an_unplugged_mic_frees_it_once_saves_finish() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings {
        running: false,
        ..Settings::default()
    });
    let rec = Arc::clone(&ctrl.engine.recorder);
    let mic = SourceKey::mic("Mic");
    let buffered = || rec.buffered_range_for(0.0..1.0, true).is_some();
    // The mic never delivers another block after this.
    rec.feed(&mic, &vec![0.4; 2400], 1, 30.0, Some(1.0));
    ctrl.mutate_settings(|s| s.exclude_mic_from_clips = true);
    assert!(!buffered());

    // While a save still needs it, it stays until that save is done.
    ctrl.mutate_settings(|s| s.exclude_mic_from_clips = false);
    rec.feed(&mic, &vec![0.4; 2400], 1, 30.0, Some(1.0));
    ctrl.in_flight_save_pins.insert(7, 0.0);
    ctrl.sync_buffer_retention();
    ctrl.mutate_settings(|s| s.exclude_mic_from_clips = true);
    assert!(buffered());
    ctrl.in_flight_save_pins.remove(&7);
    ctrl.sync_buffer_retention();
    assert!(!buffered());
}

#[test]
fn forward_save_waits_for_encoded_frames() {
    let _iso = ScopedAppData::new();
    let settings = Settings {
        running: false,
        clip_mode: "video".into(),
        ..Settings::default()
    };
    let mut ctrl = make_test_controller(settings.clone());
    let target = ctrl.engine.recorder.now_secs();
    ctrl.forward_clips.push(PendingForwardClip {
        start_rec_ts: target - 2.0,
        target_rec_ts: target,
        sound_key: "clip".into(),
        game_name: String::new(),
        moment: None,
        silent: true,
        toast_id: None,
        settings,
    });
    ctrl.tick_forward_clips();
    assert_eq!(ctrl.forward_clips.len(), 1);
    ctrl.forward_clips[0].target_rec_ts -= 2.0;
    ctrl.tick_forward_clips();
    assert!(ctrl.forward_clips.is_empty());
    ctrl.drain_clip_queue();
    ctrl.poll_history(true);
}

#[test]
fn assign_imports_preserves_files_and_import_protection() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings {
        running: false,
        ..Settings::default()
    });
    for file in ["goal.mp4", "save.mp4"] {
        ctrl.append_history(
            serde_json::from_value(serde_json::json!({
                "file": file, "time": "today", "status": "imported", "favorite": true
            }))
            .unwrap(),
        );
    }
    let ids: Vec<_> = ctrl.history.iter().map(|e| e.runtime_id).collect();
    ctrl.assign_game(&ids, " EA SPORTS FC 26 ").unwrap();
    ctrl.poll_history(true);
    let saved = load_history();
    assert!(saved
        .iter()
        .all(|e| e.is_imported() && e.favorite && e.game == "EA SPORTS FC 26"));
    assert_eq!(saved[0].file, "goal.mp4");
    ctrl.assign_game(&ids[..1], "").unwrap();
    ctrl.poll_history(true);
    assert!(load_history()[0].game.is_empty());
}

#[test]
fn clip_queue_drains_in_order() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings {
        running: false,
        ..Settings::default()
    });
    let (tx, rx) = unbounded();
    for i in 0..8 {
        let out = tx.clone();
        ctrl.queue_save(Box::new(move || {
            out.send(i).unwrap();
        }))
        .unwrap();
    }
    ctrl.drain_clip_queue();
    assert!(rx.try_iter().eq(0..8));
}

#[test]
fn main_display_is_followed_and_other_displays_are_pinned() {
    // Profiles saved by earlier builds may have pinned the main display's identity.
    let mut s = Settings {
        video_monitor: 1,
        video_display_id: "old monitor".into(),
        ..Settings::default()
    };
    pin_display(&mut s);
    assert!(s.video_display_id.is_empty());
    let main = winutil::enumerate_monitors()[0].clone();
    if main.handle != 0 {
        assert_eq!(capture_monitor(&s), Some(main.handle));
        assert_eq!(winutil::main_monitor(), main.handle);
    }
    let mut s = Settings {
        video_monitor: 2,
        video_display_id: "second monitor".into(),
        ..Settings::default()
    };
    pin_display(&mut s);
    assert_eq!(s.video_display_id, "second monitor");
    assert_eq!(capture_monitor(&s), None);
}

#[test]
fn unplugged_display_is_announced_once_even_while_waiting_for_a_game() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings {
        running: true,
        game_only: true,
        clip_mode: "video".into(),
        video_monitor: 2,
        video_display_id: "unplugged".into(),
        ..Settings::default()
    });
    ctrl.engine.set_gated(true);
    let s = ctrl.settings_arc();
    ctrl.check_display(false, &s);
    assert!(ctrl.toast.is_none());
    ctrl.check_display(false, &s);
    assert_eq!(
        ctrl.toast.take().unwrap().title,
        "Not recording: display disconnected"
    );
    assert!(ctrl.health_checks().iter().any(|c| c.key == "display"));
    ctrl.check_display(false, &s);
    assert!(ctrl.toast.is_none());
    ctrl.mutate_settings(|s| {
        s.video_monitor = 1;
        s.video_display_id.clear();
    });
    let s = ctrl.settings_arc();
    ctrl.check_display(false, &s);
    assert!(!ctrl.health_checks().iter().any(|c| c.key == "display"));
}

#[test]
fn recording_monitor_leaves_paused_gated_and_pending_sessions_alone() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings {
        running: false,
        clip_mode: "video".into(),
        ..Settings::default()
    });
    ctrl.check_recording(false, false);
    assert!(!ctrl.video_recorder.is_running());
    ctrl.settings.write().running = true;
    ctrl.refresh_settings_snapshot();
    ctrl.engine.set_gated(true);
    ctrl.check_recording(false, false);
    assert!(!ctrl.video_recorder.is_running());
    ctrl.engine.set_gated(false);
    ctrl.in_flight_video_saves = 1;
    ctrl.check_recording(false, false);
    assert!(!ctrl.video_recorder.is_running());
    assert!(!ctrl.health_checks().iter().any(|c| c.key == "capture"));
    ctrl.check_recording(false, false);
    assert!(ctrl.health_checks().iter().any(|c| c.key == "capture"));
    assert!(ctrl.toast.is_none());
    ctrl.in_flight_video_saves = 0;
}

#[test]
fn light_voice_switches_both_ways_and_follows_game_resume() {
    let _iso = ScopedAppData::new();
    assert!(crate::core::voice::asr_model_files(None).is_some());
    let mut ctrl = make_test_controller(Settings {
        running: false,
        hype_phrases: true,
        game_only: true,
        ..Settings::default()
    });
    ctrl.settings.write().running = true;
    ctrl.refresh_settings_snapshot();
    ctrl.engine.set_gated(false);
    let check = |ctrl: &Controller, expected| {
        let start = Instant::now();
        while ctrl.voice.is_loading() {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(ctrl.voice.diagnostics().backend, expected);
    };
    ctrl.mutate_settings(|s| s.voice_lite_mode = true);
    check(&ctrl, "Clip it! light voice");
    ctrl.mutate_settings(|s| s.voice_lite_mode = false);
    check(&ctrl, "VoxNexus 24M");
    ctrl.engine.set_gated(true);
    ctrl.sync_voice_model();
    ctrl.mutate_settings(|s| s.voice_lite_mode = true);
    check(&ctrl, "unloaded");
    ctrl.engine.set_gated(false);
    ctrl.sync_voice_model();
    ctrl.mutate_settings(|s| s.voice_lite_mode = false);
    check(&ctrl, "VoxNexus 24M");
    ctrl.voice.unload();
}

#[test]
fn game_only_keeps_voice_until_cancel_closes_then_reloads_on_resume() {
    let _iso = ScopedAppData::new();
    if !crate::core::voice::available() {
        return;
    }
    let mut ctrl = make_test_controller(Settings {
        running: false,
        voice_cancel: true,
        game_only: true,
        ..Settings::default()
    });
    ctrl.settings.write().running = true;
    for _ in 0..2 {
        ctrl.engine.set_gated(false);
        ctrl.sync_voice_model();
        let deadline = Instant::now() + Duration::from_secs(15);
        while ctrl.voice.is_loading() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ctrl.voice.is_ready());
        ctrl.voice.start();
        ctrl.engine.set_gated(true);
        ctrl.sync_voice_model();
        assert!(ctrl.voice.is_ready());
        ctrl.sync_cancel_listening();
        assert!(!ctrl.voice.is_ready());
        assert!(!ctrl.voice.is_active());
    }
}

#[test]
fn tabbing_out_keeps_models_ready_for_a_while_without_listening() {
    let _iso = ScopedAppData::new();
    if !crate::core::voice::available() {
        return;
    }
    let mut ctrl = make_test_controller(Settings {
        running: false,
        hype_phrases: true,
        game_only: true,
        ..Settings::default()
    });
    ctrl.settings.write().running = true;
    ctrl.refresh_settings_snapshot();
    let ready = |ctrl: &Controller| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while ctrl.voice.is_loading() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        ctrl.voice.is_ready()
    };
    // Starting on the desktop loads nothing.
    let s = ctrl.snapshot_settings();
    ctrl.begin_game_replay_close(&s);
    ctrl.sync_voice_model();
    assert!(!ready(&ctrl) && ctrl.models_warm_until.is_none());

    ctrl.game = Some("FIFA".into());
    ctrl.engine.set_gated(false);
    ctrl.sync_voice_model();
    assert!(ready(&ctrl));
    ctrl.begin_game_replay_close(&s);
    ctrl.game = None;
    ctrl.sync_voice_model();
    assert!(ready(&ctrl), "a quick look away must not reload the model");
    assert!(
        ctrl.engine.is_gated() && !ctrl.voice.is_active(),
        "capture and listening still stop at once"
    );
    assert!(!ctrl.can_save_clip_now() && ctrl.engine.recorder.latest_buffered_ts().is_none());

    // Staying away gives the memory back.
    ctrl.models_warm_until = Some(Instant::now());
    ctrl.last_game_check = Instant::now();
    ctrl.tick(false);
    assert!(ctrl.models_warm_until.is_none() && !ctrl.voice.is_ready());
}

#[test]
fn locked_library_file_is_never_replaced_and_returns_when_it_opens() {
    use std::os::windows::fs::OpenOptionsExt;
    let _iso = ScopedAppData::new();
    let path = version::history_path();
    let dir = tempdir().unwrap();
    let clip = |name: &str| dir.path().join(name).display().to_string();
    let entry = |file: String, title: &str, favorite: bool| HistoryEntry {
        title: title.into(),
        time: format!("2026-01-01T12:00:{:02}", title.len()),
        sound: "laughter".into(),
        source: "Your mic".into(),
        game: String::new(),
        score: 0.9,
        auto: false,
        length: 10,
        status: "saved".into(),
        file,
        why: String::new(),
        favorite,
        cleanup: None,
        file_id: None,
        runtime_id: 0,
    };
    // The backup is one save behind: it misses the newest favorite and still has a deleted clip.
    assert!(clips::save_history_to(
        &[
            entry(clip("a.mp4"), "Old", false),
            entry(clip("gone.mp4"), "Deleted", false)
        ],
        &path
    ));
    assert!(clips::save_history_to(
        &[
            entry(clip("a.mp4"), "Old", true),
            entry(clip("b.mp4"), "Newest", true)
        ],
        &path
    ));
    let before = std::fs::read(&path).unwrap();
    let backup = path.with_extension("backup.json");
    let backup_before = std::fs::read(&backup).unwrap();

    let lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    let mut ctrl = make_test_controller(Settings {
        running: false,
        ..Settings::default()
    });
    assert!(ctrl.history_unread.is_some());
    // The folder scan finds both clips again without their titles, and a new clip arrives.
    ctrl.append_history(HistoryEntry {
        status: "imported".into(),
        ..entry(clip("b.mp4"), "", false)
    });
    ctrl.append_history(entry(clip("new.mp4"), "New clip", false));
    assert!(ctrl.toggle_favorite(ctrl.history[0].runtime_id).is_err());
    ctrl.retry_unread_history();
    assert!(ctrl.history_unread.is_some() && ctrl.history_dirty);
    drop(lock);
    assert_eq!(
        std::fs::read(&path).unwrap(),
        before,
        "a busy Library file must stay as it was"
    );
    assert_eq!(std::fs::read(&backup).unwrap(), backup_before);

    ctrl.retry_unread_history();
    ctrl.poll_history(true);
    assert!(ctrl.history_unread.is_none() && !ctrl.history_dirty && !ctrl.history_recovered);
    let titles = |items: &[HistoryEntry]| {
        items
            .iter()
            .map(|e| (e.title.clone(), e.favorite))
            .collect::<Vec<_>>()
    };
    let expected = vec![
        ("Old".to_owned(), true),
        ("Newest".to_owned(), true),
        ("New clip".to_owned(), false),
    ];
    assert_eq!(titles(&ctrl.history), expected);
    assert_eq!(titles(&load_history()), expected);
    let ids: HashSet<_> = ctrl.history.iter().map(|e| e.runtime_id).collect();
    assert_eq!(ids.len(), 3);
    assert!(ids.iter().all(|id| *id > 0 && *id < ctrl.next_history_id));
}

#[test]
fn chosen_deletes_respect_favorites_and_shared_files() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings::default());
    ctrl.history.clear();
    for file in ["a.wav", "fav.wav", "shared.wav", "SHARED.wav", ""] {
        ctrl.record_history("saved", file);
    }
    let ids: Vec<_> = ctrl.history.iter().map(|e| e.runtime_id).collect();
    ctrl.history[1].favorite = true;
    ctrl.history[3].favorite = true;
    let picked = |confirmed: &[u64]| {
        ctrl.chosen_clip_files(&ids, confirmed)
            .iter()
            .map(|t| t.0)
            .collect::<Vec<_>>()
    };
    assert_eq!(picked(&[]), vec![ids[0], ids[4]]);
    assert_eq!(picked(&[ids[1]]), vec![ids[0], ids[1], ids[4]]);
    // The file another favorite uses stays, even when both were confirmed.
    assert_eq!(
        picked(&[ids[1], ids[3]]),
        vec![ids[0], ids[1], ids[3], ids[4]]
    );
}

#[test]
fn screenshot_confirmation_waits_for_clip_prompts() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings {
        sound_cue: false,
        ..Settings::default()
    });
    ctrl.show_toast(ToastMode::Ask, "Your mic", "laughter", false, None);
    ctrl.confirm_screenshot(ScreenshotNotice { entry_id: 7 });
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::Ask);
    ctrl.dismiss_toast();
    let ack = ctrl.toast.as_ref().unwrap();
    assert_eq!(ack.mode, ToastMode::ScreenshotAck);
    assert_eq!(ack.title, "Screenshot taken");
    assert!(!ack.is_test && ack.expires_at.is_some());
}

#[test]
fn screenshot_rechecks_permissions_and_handles_missing_display() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut settings = Settings {
        running: true,
        game_only: false,
        clip_mode: "audio".into(),
        listen_mic: true,
        video_monitor: usize::MAX,
        audio_clips_folder: dir.path().to_string_lossy().into_owned(),
        ..Settings::default()
    };
    let mut ctrl = make_test_controller(settings.clone());
    let command = || VoiceHeard {
        kind: VoiceKind::Screenshot,
        text: "screenshot this".into(),
    };
    ctrl.on_voice(command());
    assert!(!ctrl.has_unfinished_saves());
    settings.voice_screenshot = Some(true);
    *ctrl.settings.write() = settings.clone();
    ctrl.refresh_settings_snapshot();
    ctrl.on_voice(VoiceHeard {
        kind: VoiceKind::Screenshot,
        text: "removed phrase".into(),
    });
    assert!(!ctrl.has_unfinished_saves());
    for (running, mic, gated) in [
        (false, true, false),
        (true, false, false),
        (true, true, true),
    ] {
        settings.running = running;
        settings.listen_mic = mic;
        *ctrl.settings.write() = settings.clone();
        ctrl.refresh_settings_snapshot();
        ctrl.engine.set_gated(gated);
        ctrl.on_voice(command());
        assert!(!ctrl.has_unfinished_saves());
    }
    ctrl.engine.set_gated(false);
    ctrl.on_voice(command());
    assert!(ctrl.has_unfinished_saves());
    ctrl.finish_saves();
    assert!(!ctrl.has_unfinished_saves());
    assert_eq!(ctrl.toast.as_ref().unwrap().title, "Screenshot failed");
    assert!(ctrl.history.is_empty());
    assert!(!config::screenshots_folder(&settings).exists());
}

#[test]
#[ignore = "Needs a desktop with a visible display"]
fn live_screenshot_shortcut_without_mic_or_thumbnail() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut ctrl = make_test_controller(Settings {
        running: true,
        game_only: false,
        listen_mic: false,
        voice_screenshot: Some(false),
        screenshot_hotkey: "ctrl+f7".into(),
        video_monitor: std::env::var("CLIP_IT_TEST_DISPLAY")
            .map(|v| v.parse().unwrap())
            .unwrap_or(1),
        sound_cue: false,
        audio_clips_folder: dir.path().to_string_lossy().into_owned(),
        ..Settings::default()
    });
    let (tx, rx) = crossbeam_channel::unbounded();
    ctrl.hotkey_rx = rx;
    tx.send(HotkeyEvent::Screenshot).unwrap();
    ctrl.tick(false);
    ctrl.finish_saves();
    let ack = ctrl.toast.as_ref().unwrap();
    assert_eq!(ack.mode, ToastMode::ScreenshotAck);
    assert!(ack.entry_id.is_some());
    let id = ack.id;
    let file = ctrl.history[0].file.clone();
    assert!(Path::new(&file).is_file());
    ctrl.record_history("saved", "newer.mp4");
    ctrl.toast_action_tx.send(ToastAction::Open(id)).unwrap();
    ctrl.drain_toast_actions();
    assert_eq!(ctrl.open_screenshot.unwrap().file, file);
}

#[test]
#[ignore = "Needs a desktop and CLIP_IT_SCREENSHOT_WAV (48 kHz mono i16 speech)"]
fn live_voice_screenshot() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let video = std::env::var_os("CLIP_IT_TEST_VIDEO").is_some();
    let monitor_index = std::env::var("CLIP_IT_TEST_DISPLAY")
        .map(|v| v.parse::<usize>().unwrap())
        .unwrap_or(1);
    let settings = Settings {
        running: true,
        game_only: false,
        clip_mode: if video { "video" } else { "audio" }.into(),
        video_monitor: monitor_index,
        video_resolution: if video { "720p" } else { "1080p" }.into(),
        listen_mic: true,
        voice_screenshot: if video { None } else { Some(true) },
        custom_screenshot_phrases: std::env::var("CLIP_IT_TEST_SHOT_PHRASE")
            .into_iter()
            .collect(),
        sound_cue: false,
        hype_phrases: video,
        audio_clips_folder: dir.path().to_string_lossy().into_owned(),
        ..Settings::default()
    };
    let mut ctrl = make_test_controller(settings.clone());
    if video {
        ctrl.sync_video_recorder();
    }
    let mut wav = hound::WavReader::open(std::env::var("CLIP_IT_SCREENSHOT_WAV").unwrap()).unwrap();
    assert_eq!(wav.spec().sample_rate, 48000);
    assert_eq!(wav.spec().channels, 1);
    let mut samples = vec![0.0; 48000];
    samples.extend(wav.samples::<i16>().map(|s| s.unwrap() as f32 / 32768.0));
    samples.extend(vec![0.0; 120000]);
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ctrl.voice.is_ready() {
        assert!(Instant::now() < deadline, "Voice model did not load");
        std::thread::sleep(Duration::from_millis(50));
    }
    let config = crate::core::voice::VoiceSettings::from_settings(&settings);
    for block in samples.chunks(2400) {
        ctrl.voice.feed_with_config(block, false, &config);
    }
    assert_eq!(ctrl.voice.diagnostics().session_screenshot_hits, 1);
    ctrl.tick(true);
    ctrl.finish_saves();
    assert_eq!(ctrl.toast.as_ref().unwrap().title, "Screenshot taken");
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::ScreenshotAck);
    let ack = ctrl.toast.as_ref().unwrap();
    assert_eq!(ack.entry_id, Some(ctrl.history[0].runtime_id));
    ctrl.toast_action_tx
        .send(ToastAction::Open(ack.id))
        .unwrap();
    ctrl.drain_toast_actions();
    assert!(ctrl.toast.is_none());
    assert_eq!(
        ctrl.open_screenshot.take().unwrap().file,
        ctrl.history[0].file
    );
    assert!(ctrl.forward_clips.is_empty());
    ctrl.poll_history(true);
    let history = load_history();
    assert_eq!(history.len(), 1);
    assert!(history[0].is_screenshot());
    assert!(history[0].cleanup.is_none());
    assert_eq!(ctrl.history[0].file, history[0].file);
    if video {
        assert!(ctrl.video_recorder.status().active);
        assert!(ctrl.video_recorder.buffered_seconds(None) > 0.0);
        ctrl.video_recorder.stop();
    }
    let mut files = std::fs::read_dir(config::screenshots_folder(&settings)).unwrap();
    let path = files.next().unwrap().unwrap().path();
    assert_eq!(Path::new(&history[0].file), path);
    assert!(files.next().is_none());
    assert_eq!(path.extension().unwrap(), "jpg");
    let image = image::open(path).unwrap().to_rgba8();
    let monitor = &winutil::enumerate_monitors()[monitor_index - 1];
    assert_eq!(
        image.dimensions(),
        crate::core::video_recorder::compute_output_size(
            (monitor.right - monitor.left) as u32,
            (monitor.bottom - monitor.top) as u32,
            &settings.video_resolution,
        )
    );
    assert!(image.pixels().any(|p| p[0] != 0 || p[1] != 0 || p[2] != 0));
    let id = ctrl.history[0].runtime_id;
    assert!(ctrl.unsaved_clip_files(&[id]).is_empty());
    ctrl.rename_clip(id, "Test screenshot").unwrap();
    assert!(ctrl.toggle_favorite(id).unwrap());
    assert!(ctrl.delete_clip(id).is_err());
    assert!(!ctrl.toggle_favorite(id).unwrap());
    assert!(ctrl
        .delete_clip_with(id, |p| std::fs::rename(p, dir.path().join("bin.jpg")))
        .unwrap());
    ctrl.poll_history(true);
    assert!(load_history().is_empty());
}

#[test]
fn capture_boundary_finishes_accepted_clips_and_blocks_new_triggers() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut ctrl = voice_clip_controller(60, dir.path());

    ctrl.clip_voice("Your mic", "hype");
    assert!(ctrl.has_unfinished_saves());
    ctrl.end_capture_session();
    assert!(ctrl.engine.is_gated());
    assert!(ctrl.engine.recorder.latest_buffered_ts().is_none());
    assert_eq!(ctrl.history.len(), 1);
    ctrl.clip_voice("Your mic", "hype");
    ctrl.clip_now("Hotkey", "button", None, false);
    assert!(!ctrl.has_unfinished_saves());
    assert_eq!(ctrl.history.len(), 1);
    ctrl.check_game(true);
    assert!(!ctrl.engine.is_gated());
    ctrl.shutdown();
}

#[test]
fn test_forward_clips_queued_not_dropped_by_manual_or_voice_clips() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut ctrl = voice_clip_controller(10, dir.path());

    // Queue first forward voice clip
    ctrl.clip_voice("Your mic", "hype");
    assert_eq!(ctrl.forward_clips.len(), 1);

    // Trigger a manual clip while first forward clip is waiting: must NOT drop it
    ctrl.clip_now("Hotkey", "button", Some("Audio clip"), false);
    assert_eq!(ctrl.forward_clips.len(), 2);

    // Trigger a second forward voice clip: every forward clip remains queued
    ctrl.clip_voice("Your mic", "hype");
    assert_eq!(ctrl.forward_clips.len(), 3);
    assert!(ctrl.has_unfinished_saves());

    // Finalizing all saves persists every queued forward clip cleanly with unique files
    ctrl.finish_saves();
    assert!(!ctrl.has_unfinished_saves());
    assert_eq!(ctrl.history.len(), 3);
    let files: std::collections::HashSet<&str> =
        ctrl.history.iter().map(|h| h.file.as_str()).collect();
    assert_eq!(files.len(), 3);
    for entry in &ctrl.history {
        assert_eq!(entry.status, "saved");
        assert!(Path::new(&entry.file).is_file());
    }
}

#[test]
fn test_delayed_and_confirmed_clips_anchor_at_original_trigger_with_zero_forward() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut settings = audio_test_settings(dir.path(), 4, 0);
    settings.auto_clip = false;
    settings.popup_seconds = 15;
    settings.defaults.cooldown = 0.0;

    let mut ctrl = make_test_controller(settings);

    // Feed loud audio (0.6) in [0..4s] and quiet audio (0.05) in [4..12s]
    feed_mic_range(&ctrl, 1..=80, 0.6, 30.0);
    feed_mic_range(&ctrl, 81..=240, 0.05, 30.0);

    // Detected laugh at original trigger t = 4.0, confirmed later (e.g. after 6s delay)
    ctrl.on_laugh(Some(SourceKey::mic("")), "laughter", None, None);
    ctrl.moment.as_mut().unwrap().rec_trigger_ts = 4.0;
    ctrl.sync_buffer_retention();

    // Confirm the prompt via clip() with zero forward: window must be [0.0, 4.0], not [now-4, now]
    ctrl.clip();
    ctrl.drain_clip_queue();
    let saved = ctrl.history.last().expect("confirmed clip should save");
    assert_eq!(saved.status, "saved");
    assert_eq!(saved.length, 4);

    // Verify the saved WAV contains the loud [0..4s] footage, not the quiet [8..12s] footage
    let mut reader = hound::WavReader::open(&saved.file).unwrap();
    let peak = reader
        .samples::<i16>()
        .filter_map(Result::ok)
        .map(|s| s.unsigned_abs())
        .max()
        .unwrap_or(0);
    assert!(
        peak > 15_000,
        "expected clip anchored at original trigger [0..4s] (loud), got peak {peak}"
    );
}

#[test]
fn test_toast_accuracy_quiet_failure_write_vs_buffer_and_no_stale_clobber() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();

    // 1. Voice clip with zero forward and empty buffer must NOT say "Clipped"; must show Failed/NoBuffer
    let mut ctrl = make_test_controller(audio_test_settings(dir.path(), 2, 0));
    ctrl.clip_voice("Your mic", "hype");
    ctrl.drain_clip_queue();
    let toast = ctrl.toast.as_ref().expect("failure toast must be visible");
    assert_eq!(toast.mode, ToastMode::Failed);
    assert_eq!(toast.title, "Clip didn't save");
    assert_eq!(toast.subtitle, "No buffered audio yet");
    assert_eq!(ctrl.history.last().unwrap().why, "no_audio");

    // 2. Quiet forward save failing after ack dismissed still reports a failure toast
    ctrl.dismiss_toast();
    ctrl.finish_clip_window_with_settings(
        ctrl.snapshot_settings(),
        0.0,
        2.0,
        "hype",
        "",
        None,
        true,
        None,
    );
    ctrl.drain_clip_queue();
    let toast = ctrl
        .toast
        .as_ref()
        .expect("quiet failure must still raise a toast");
    assert_eq!(toast.mode, ToastMode::Failed);
    assert_eq!(toast.subtitle, "No buffered audio yet");

    // 3. Write failure is distinguished from missing buffer
    let blocker = dir.path().join("not_a_directory");
    std::fs::write(&blocker, b"block").unwrap();
    ctrl.mutate_settings(|s| {
        s.audio_clips_folder = blocker.to_string_lossy().into_owned();
    });
    feed_mic_recent(&ctrl, 40);
    ctrl.clip_voice("Your mic", "hype");
    ctrl.drain_clip_queue();
    let toast = ctrl.toast.as_ref().expect("write failure toast");
    assert_eq!(toast.mode, ToastMode::Failed);
    assert_eq!(toast.subtitle, "Couldn't write audio file");
    assert_eq!(ctrl.history.last().unwrap().why, "write_error");

    // 4. A pill starts as "Clipping" (never "Clipped" before success)
    ctrl.mutate_settings(|s| {
        s.clip_mode = "video".into();
        s.audio_clips_folder = dir.path().to_string_lossy().into_owned();
    });
    ctrl.video_recorder.stop();
    ctrl.show_clip_ack(0.0, true);
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::ClipAck);
    assert_eq!(ctrl.toast.as_ref().unwrap().title, "Clipping");

    // 5. Stale save completions (success or failure) must NOT replace an unrelated active Ask prompt
    let stale_id = ctrl.toast.as_ref().unwrap().id;
    ctrl.mutate_settings(|s| {
        s.clip_mode = "audio".into();
        s.defaults.cooldown = 0.0;
    });
    ctrl.on_laugh(Some(SourceKey::mic("")), "laughter", None, None);
    let prompt_id = ctrl.toast.as_ref().unwrap().id;
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::Ask);
    assert_ne!(prompt_id, stale_id);

    ctrl.on_video_saved(VideoSaveResult {
        is_video: true,
        save_id: 9001,
        game_name: "Test".into(),
        moment: None,
        silent: false,
        toast_id: Some(stale_id),
        result: Ok(Some(("fake.mp4".into(), 10))),
    });
    assert_eq!(ctrl.toast.as_ref().unwrap().id, prompt_id);
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::Ask);

    ctrl.on_video_saved(VideoSaveResult {
        is_video: true,
        save_id: 9002,
        game_name: "Test".into(),
        moment: None,
        silent: false,
        toast_id: Some(stale_id),
        result: Err("disk full".into()),
    });
    assert_eq!(ctrl.toast.as_ref().unwrap().id, prompt_id);
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::Ask);
}

fn voice_clip_controller(forward: u32, dir: &Path) -> Controller {
    let mut ctrl = make_test_controller(audio_test_settings(dir, 2, forward));
    ctrl.history.clear();
    feed_mic_recent(&ctrl, 40);
    ctrl
}

/// Finish the oldest clip that is still recording, as if its last seconds had passed.
fn save_next(ctrl: &mut Controller, result: Result<Option<(String, u32)>, String>) {
    let fc = ctrl.forward_clips.remove(0);
    ctrl.in_flight_video_saves += 1;
    ctrl.on_video_saved(VideoSaveResult {
        is_video: false,
        save_id: 0,
        game_name: String::new(),
        moment: fc.moment,
        silent: fc.silent,
        toast_id: fc.toast_id,
        result,
    });
    ctrl.expire_toasts();
}

fn saved(name: &str) -> Result<Option<(String, u32)>, String> {
    Ok(Some((name.into(), 4)))
}

fn pill(ctrl: &Controller) -> Option<&str> {
    ctrl.toast.as_ref().map(|t| t.title.as_str())
}

#[test]
fn short_clip_turns_one_pill_from_clipping_to_clipped() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut ctrl = voice_clip_controller(2, dir.path());
    ctrl.clip_voice("Your mic", "hype");
    let (id, until) = ctrl
        .toast
        .as_ref()
        .map(|t| (t.id, t.expires_at.unwrap()))
        .unwrap();
    assert_eq!(pill(&ctrl), Some("Clipping"));
    assert!(
        until > Instant::now() + Duration::from_secs(4),
        "must stay up until the clip saves"
    );
    save_next(&mut ctrl, saved("a.wav"));
    assert_eq!(pill(&ctrl), Some("Clipped"));
    assert_eq!(
        ctrl.toast.as_ref().unwrap().id,
        id,
        "same pill, not a second popup"
    );
    ctrl.dismiss_toast();
    ctrl.expire_toasts();
    assert!(ctrl.toast.is_none(), "only announced once");
}

#[test]
fn hotkey_controller_and_save_button_follow_the_after_setting() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    for (label, force) in [("Hotkey", false), ("Controller", false), ("Manual", true)] {
        let mut ctrl = voice_clip_controller(2, dir.path());
        let pressed = ctrl.engine.recorder.now_secs();
        ctrl.clip_now(label, "button", Some("Audio clip"), force);
        ctrl.drain_clip_queue();
        assert!(
            ctrl.history.is_empty(),
            "{label} must wait for the time after the press"
        );
        assert_eq!(pill(&ctrl), Some("Clipping"));
        let fc = &ctrl.forward_clips[0];
        assert!((fc.start_rec_ts - (pressed - 2.0)).abs() < 0.5);
        assert!((fc.target_rec_ts - (pressed + 2.0)).abs() < 0.5);
        save_next(&mut ctrl, saved("a.wav"));
        assert_eq!(pill(&ctrl), Some("Clipped"));

        // Zero seconds after, or capture turned off, still saves at once.
        for (forward, running) in [(0, true), (2, false)] {
            let mut ctrl = voice_clip_controller(forward, dir.path());
            ctrl.settings.write().running = running;
            ctrl.clip_now(label, "button", Some("Audio clip"), true);
            assert!(ctrl.forward_clips.is_empty());
            ctrl.drain_clip_queue();
            assert_eq!(ctrl.history.len(), 1);
        }
    }
}

#[test]
fn long_clip_hides_clipping_then_says_clipped() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut ctrl = voice_clip_controller(15, dir.path());
    ctrl.clip_voice("Your mic", "hype");
    assert!(
        ctrl.toast.as_ref().unwrap().expires_at.unwrap() <= Instant::now() + Duration::from_secs(2)
    );
    ctrl.dismiss_toast();
    ctrl.expire_toasts();
    assert!(ctrl.toast.is_none());
    save_next(&mut ctrl, saved("a.wav"));
    assert_eq!(pill(&ctrl), Some("Clipped"));
}

#[test]
fn clip_with_no_seconds_after_only_says_clipped() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut ctrl = voice_clip_controller(0, dir.path());
    ctrl.clip_voice("Your mic", "hype");
    ctrl.deliver_clipped();
    assert!(ctrl.toast.is_none() && ctrl.instant_clip.is_some());
    ctrl.drain_clip_queue();
    ctrl.expire_toasts();
    assert_eq!(pill(&ctrl), Some("Clipped"));
    assert!(ctrl.instant_clip.is_none());

    // A slow drive still gets an answer, and a failure replaces it at once.
    ctrl.dismiss_toast();
    ctrl.in_flight_video_saves = 1;
    ctrl.instant_clip = Instant::now().checked_sub(SLOW_SAVE);
    ctrl.expire_toasts();
    assert_eq!(pill(&ctrl), Some("Clipping"));
    ctrl.on_video_saved(VideoSaveResult {
        is_video: false,
        save_id: 0,
        game_name: String::new(),
        moment: None,
        silent: true,
        toast_id: None,
        result: Err("disk full".into()),
    });
    ctrl.expire_toasts();
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::Failed);
}

#[test]
fn clips_close_together_share_one_clipped() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut ctrl = voice_clip_controller(2, dir.path());
    for _ in 0..3 {
        ctrl.clip_voice("Your mic", "hype");
    }
    save_next(&mut ctrl, saved("a.wav"));
    assert_eq!(pill(&ctrl), Some("Clipping"));
    save_next(&mut ctrl, saved("b.wav"));
    assert_eq!(pill(&ctrl), Some("Clipping"));
    save_next(&mut ctrl, saved("c.wav"));
    assert_eq!(pill(&ctrl), Some("Clipped ×3"));

    // A clip that still has a while to go doesn't hold up the one that's done.
    ctrl.dismiss_toast();
    ctrl.clip_voice("Your mic", "hype");
    ctrl.mutate_settings(|s| s.audio_clip_forward = 30);
    ctrl.clip_voice("Your mic", "hype");
    save_next(&mut ctrl, saved("d.wav"));
    assert_eq!(
        pill(&ctrl),
        Some("Clipping"),
        "this pill belongs to the newer clip"
    );
    ctrl.dismiss_toast();
    ctrl.expire_toasts();
    assert_eq!(pill(&ctrl), Some("Clipped"));
}

#[test]
fn clipped_never_covers_a_question_or_follows_a_cancel_or_failure() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut ctrl = voice_clip_controller(2, dir.path());
    ctrl.clip_voice("Your mic", "hype");
    ctrl.show_toast(ToastMode::Ask, "Your mic", "laughter", false, None);
    save_next(&mut ctrl, saved("a.wav"));
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::Ask);
    ctrl.dismiss_toast();
    ctrl.expire_toasts();
    assert_eq!(pill(&ctrl), Some("Clipped"));

    // Too late to be useful.
    ctrl.show_toast(ToastMode::Ask, "Your mic", "laughter", false, None);
    ctrl.clipped = Some(ClippedNotice {
        ids: vec![ctrl.history[0].runtime_id],
        since: Instant::now().checked_sub(CLIPPED_STALE).unwrap(),
    });
    ctrl.expire_toasts();
    ctrl.dismiss_toast();
    ctrl.expire_toasts();
    assert!(ctrl.toast.is_none());

    // "Don't clip" while it was still recording.
    ctrl.mutate_settings(|s| s.voice_cancel = true);
    ctrl.clip_voice("Your mic", "hype");
    ctrl.on_voice(VoiceHeard {
        kind: VoiceKind::Cancel,
        text: "don't clip".into(),
    });
    assert_eq!(pill(&ctrl), Some("Clip not saved"));
    ctrl.dismiss_toast();
    ctrl.expire_toasts();
    assert!(ctrl.toast.is_none());

    // Deleted before its turn came.
    ctrl.clipped = Some(ClippedNotice {
        ids: vec![u64::MAX],
        since: Instant::now(),
    });
    ctrl.expire_toasts();
    assert!(ctrl.toast.is_none() && ctrl.clipped.is_none());

    ctrl.clip_voice("Your mic", "hype");
    save_next(&mut ctrl, Err("disk full".into()));
    assert_eq!(pill(&ctrl), Some("Clip didn't save"));
}

#[test]
fn accepted_popup_confirms_and_clicking_opens_the_clip() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut ctrl = voice_clip_controller(15, dir.path());
    ctrl.on_laugh(Some(SourceKey::mic("")), "laughter", None, None);
    ctrl.clip();
    assert_eq!(pill(&ctrl), Some("Clipping"));
    save_next(&mut ctrl, saved("a.wav"));
    assert_eq!(pill(&ctrl), Some("Clipped"));
    let id = ctrl.toast.as_ref().unwrap().id;
    ctrl.toast_action_tx.send(ToastAction::Open(id)).unwrap();
    ctrl.drain_toast_actions();
    assert_eq!(ctrl.open_screenshot.take().unwrap().file, "a.wav");
    assert!(ctrl.toast.is_none());

    // The shortcut's larger popup opens too, but its close button only closes it.
    ctrl.mutate_settings(|s| s.audio_clip_forward = 0);
    for (action, opens) in [
        (ToastAction::Open as fn(u64) -> ToastAction, true),
        (ToastAction::Close, false),
    ] {
        ctrl.clip_now("Hotkey", "button", Some("Audio clip"), false);
        ctrl.drain_clip_queue();
        ctrl.expire_toasts();
        let toast = ctrl.toast.as_ref().unwrap();
        assert_eq!(
            (toast.mode, toast.title.as_str()),
            (ToastMode::Saved, "Clip saved")
        );
        ctrl.toast_action_tx.send(action(toast.id)).unwrap();
        ctrl.drain_toast_actions();
        assert_eq!(ctrl.open_screenshot.take().is_some(), opens);
        assert!(ctrl.toast.is_none());
    }
}

#[test]
fn test_shutdown_drains_forward_clips_and_background_video_saves() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut settings = Settings::default();
    settings.running = true;
    settings.clip_mode = "audio".into();
    settings.audio_clip_length = 2;
    settings.audio_clip_forward = 15;
    settings.audio_clips_folder = dir.path().to_string_lossy().into_owned();
    settings.sound_cue = false;

    let mut ctrl = make_test_controller(settings);
    let mic = SourceKey::mic("");
    let block = vec![0.25_f32; SR as usize / 20];
    let now = ctrl.engine.recorder.now_secs();
    for i in 0..40 {
        ctrl.engine
            .recorder
            .feed(&mic, &block, 1, 30.0, Some(now - (39 - i) as f64 * 0.05));
    }

    // Queue an accepted forward clip
    ctrl.clip_voice("Your mic", "hype");
    assert!(ctrl.has_unfinished_saves());

    // Simulate an in-flight background video mux worker finishing after 60 ms
    let tx = ctrl.video_save_tx.clone();
    let fake_mp4 = dir.path().join("bg_clip.mp4");
    std::fs::write(&fake_mp4, b"mp4bytes").unwrap();
    let fake_mp4_str = fake_mp4.to_string_lossy().into_owned();
    let worker = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        let _ = tx.send(VideoSaveResult {
            is_video: true,
            save_id: 9003,
            game_name: "Roblox".into(),
            moment: None,
            silent: true,
            toast_id: None,
            result: Ok(Some((fake_mp4_str, 12))),
        });
    });
    ctrl.in_flight_video_saves += 1;
    ctrl.video_save_workers.push(worker);
    assert!(ctrl.has_unfinished_saves());

    // Shutdown must finish the forward clip AND join/drain the background video save before teardown
    ctrl.shutdown();
    assert!(!ctrl.has_unfinished_saves());
    assert_eq!(ctrl.history.len(), 2);
    assert!(ctrl.history.iter().all(|e| e.status == "saved"));
    ctrl.poll_history(true);
    let persisted = load_history();
    assert_eq!(persisted.len(), 2);
}

fn app_window(exe: &str, monitor: isize) -> AppWindow {
    AppWindow {
        pid: 0,
        path: format!(r"C:\Apps\{exe}"),
        exe: exe.into(),
        minecraft_java: false,
        monitor,
        minimized: false,
    }
}

#[test]
fn popups_can_stay_off_over_games_only() {
    let _iso = ScopedAppData::new();
    let mut settings = Settings::default();
    let game = app_window("game.exe", 1);
    settings.track_game(GameEntry {
        exe: "game.exe".into(),
        name: "Game".into(),
    });
    assert!(over_game(&settings, Some(&game)));
    assert!(!over_game(&settings, Some(&app_window("notes.exe", 1))));
    assert!(!over_game(&settings, None));

    let mut ctrl = make_test_controller(settings);
    ctrl.show_toast(ToastMode::Ask, "Your mic", "laughter", false, None);
    assert!(ctrl.visible_toast().is_some(), "off by default");
    ctrl.toast.as_mut().unwrap().quiet = true;
    assert!(ctrl.visible_toast().is_none());
    assert!(
        ctrl.has_live_prompt(),
        "a hidden question can still be answered"
    );
    ctrl.toast.as_mut().unwrap().mode = ToastMode::Failed;
    assert!(ctrl.visible_toast().is_some(), "a problem always shows");
    ctrl.show_info("Recording started", "");
    assert!(ctrl.visible_toast().is_some());
}

#[test]
fn a_clip_that_cannot_be_copied_says_so() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut ctrl = voice_clip_controller(2, dir.path());
    ctrl.clip_voice("Your mic", "hype");
    save_next(&mut ctrl, saved("a.wav"));
    assert!(ctrl.clip_copy.is_none(), "off by default");
    ctrl.dismiss_toast();

    ctrl.clip_copy = Some(std::thread::spawn(|| false));
    while !ctrl.clip_copy.as_ref().unwrap().is_finished() {
        std::thread::yield_now();
    }
    ctrl.finish_clip_copy();
    assert_eq!(pill(&ctrl), Some("Clip saved"));
    assert!(ctrl.clip_copy.is_none());
}

#[test]
#[ignore = "replaces what is on the clipboard"]
fn new_clips_are_copied_as_files() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut ctrl = voice_clip_controller(2, dir.path());
    ctrl.mutate_settings(|s| s.clip_clipboard = true);
    for name in ["first.wav", "second.wav"] {
        let file = dir.path().join(name);
        std::fs::write(&file, b"clip").unwrap();
        ctrl.clip_voice("Your mic", "hype");
        save_next(&mut ctrl, saved(&file.to_string_lossy()));
    }
    if let Some(copy) = ctrl.clip_copy.take() {
        assert!(copy.join().unwrap());
    }
    let copied = arboard::Clipboard::new()
        .unwrap()
        .get()
        .file_list()
        .unwrap();
    assert!(
        copied.len() == 1 && copied[0].ends_with("second.wav"),
        "{copied:?}"
    );
}

#[test]
fn minecraft_java_tracking_is_scoped_to_the_game_window() {
    let mut forge = app_window("javaw.exe", 1);
    forge.minecraft_java = true;
    let mut settings = Settings::default();
    assert_eq!(
        video_clip_game(&settings, 1, Some(&forge), Vec::new).as_deref(),
        Some("Minecraft"),
    );
    let (_, detail) = video_clip_decision(&settings, 1, Some(&forge), Vec::new);
    assert!(detail.contains("javaw.exe") && detail.contains("Minecraft Java window"));
    let game = detect_game_window(&settings, &forge).unwrap();
    settings.auto_add_games = false;
    assert!(detect_game_window(&settings, &forge).is_none());
    settings.track_game(game.clone());
    assert_eq!(detect_game_window(&settings, &forge), Some(game.clone()));
    let java = app_window("javaw.exe", 1);
    assert!(detect_game_window(&settings, &java).is_none());
    settings.auto_add_games = true;
    let launcher = app_window("curseforge.exe", 1);
    assert_eq!(
        video_clip_game(&settings, 1, Some(&launcher), || vec![forge.clone()]),
        None
    );
    let (_, detail) = video_clip_decision(&settings, 1, Some(&launcher), || vec![forge.clone()]);
    assert!(detail.contains("Desktop") && detail.contains("curseforge.exe"));
    settings.ignore_game(&game.exe);
    assert!(detect_game_window(&settings, &forge).is_none());
    assert!(detect_game_window(&settings, &app_window("minecraft.windows.exe", 1)).is_some());
}

#[test]
fn only_recognized_or_explicitly_added_games_count() {
    let mut s = Settings::default();
    for exe in [
        "chrome.exe",
        "msedge.exe",
        "firefox.exe",
        "brave.exe",
        "opera.exe",
        "chrome_proxy.exe",
        "msedge_proxy.exe",
        "youtube.exe",
        "clip-it.exe",
        "t3 code.exe",
        "powerpnt.exe",
        "spotify.exe",
        "discord.exe",
    ] {
        let mut w = app_window(exe, 1);
        w.path = format!(r"C:\Steam\steamapps\common\Test\{exe}");
        assert_eq!(detect_game_window(&s, &w), None);
    }
    let mut w = app_window("newgame.exe", 1);
    assert_eq!(detect_game_window(&s, &w), None);
    w.path = r"C:\Steam\steamapps\common\Test\newgame.exe".into();
    let game = detect_game_window(&s, &w).unwrap();
    s.track_game(game.clone());
    s.ignore_game(&w.exe);
    assert_eq!(detect_game_window(&s, &w), None);
    s.track_game(game.clone());
    s.auto_add_games = false;
    assert_eq!(detect_game_window(&s, &w), Some(game));
    assert_eq!(
        detect_game_window(&s, &app_window("robloxplayerbeta.exe", 1)),
        None
    );
    s.track_game(GameEntry {
        exe: "chrome.exe".into(),
        name: "Web game".into(),
    });
    assert_eq!(
        detect_game_window(&s, &app_window("chrome.exe", 1))
            .unwrap()
            .name,
        "Web game"
    );
}

#[test]
fn open_games_supply_profiles_but_video_uses_the_capture_screen() {
    let mut s = Settings::default();
    let chrome = app_window("chrome.exe", 1);
    let mut roblox = app_window("robloxplayerbeta.exe", 2);
    let fortnite = app_window("fortniteclient-win64-shipping.exe", 1);
    roblox.minimized = true;
    let windows = || vec![chrome.clone(), roblox.clone()];
    assert_eq!(
        playing_game(&s, Some(&chrome), || None, windows)
            .unwrap()
            .name,
        "Roblox"
    );
    assert_eq!(video_clip_game(&s, 1, Some(&chrome), windows), None);
    assert_eq!(video_clip_game(&s, 2, Some(&chrome), windows), None);
    assert_eq!(
        playing_game(&s, Some(&fortnite), || None, windows)
            .unwrap()
            .name,
        "Fortnite"
    );
    assert_eq!(
        video_clip_game(&s, 1, Some(&fortnite), windows).as_deref(),
        Some("Fortnite")
    );
    let behind = || vec![chrome.clone(), fortnite.clone()];
    assert_eq!(video_clip_game(&s, 1, None, behind), None);
    assert_eq!(
        playing_game(&s, Some(&chrome), || None, behind)
            .unwrap()
            .name,
        "Fortnite"
    );
    assert_eq!(
        video_clip_game(&s, 1, None, || vec![fortnite.clone()]).as_deref(),
        Some("Fortnite")
    );
    s.game_only = true;
    assert_eq!(playing_game(&s, Some(&chrome), || Some(1), windows), None);
    assert_eq!(playing_game(&s, Some(&fortnite), || Some(2), windows), None);
    assert!(playing_game(&s, Some(&fortnite), || Some(1), windows).is_some());
    s.clip_mode = "audio".into();
    assert!(playing_game(&s, Some(&fortnite), || None, windows).is_some());
}

#[test]
fn test_history_write_failure_warns_and_recovers_on_retry() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut settings = Settings::default();
    settings.running = true;
    settings.clip_mode = "audio".into();
    settings.audio_clip_length = 2;
    settings.audio_clip_forward = 0;
    settings.audio_clips_folder = dir.path().to_string_lossy().into_owned();
    settings.sound_cue = false;

    let mut ctrl = make_test_controller(settings);
    let mic = SourceKey::mic("");
    let block = vec![0.25_f32; SR as usize / 20];
    let now = ctrl.engine.recorder.now_secs();
    for i in 0..40 {
        ctrl.engine
            .recorder
            .feed(&mic, &block, 1, 30.0, Some(now - (39 - i) as f64 * 0.05));
    }

    // Block history.json writes by placing a directory at history_path()
    let hist_path = version::history_path();
    std::fs::create_dir_all(&hist_path).unwrap();

    // Save clip: clip file writes, history write fails -> warning surfaced via HealthCheck + toast
    ctrl.clip_now("Manual", "button", Some("Audio clip"), true);
    ctrl.drain_clip_queue();
    assert_eq!(ctrl.history.len(), 1);
    assert!(Path::new(&ctrl.history[0].file).is_file());
    ctrl.poll_history(true);
    assert!(ctrl.history_dirty);
    assert!(ctrl
        .health_checks()
        .iter()
        .any(|c| c.key == "history" && c.ok == Some(false)));
    assert!(ctrl.toast.as_ref().unwrap().title.contains("history"));
    let id = ctrl.history[0].runtime_id;
    let clip_file = std::path::PathBuf::from(&ctrl.history[0].file);
    ctrl.delete_clip(id).unwrap();
    assert!(!clip_file.exists());
    assert!(ctrl.history.is_empty());
    ctrl.poll_history(true);
    assert!(ctrl.history_dirty);

    // Unblock history.json and recover via retry_save_history()
    std::fs::remove_dir(&hist_path).unwrap();
    assert!(ctrl.retry_save_history());
    assert!(!ctrl.history_dirty);
    assert!(!ctrl.health_checks().iter().any(|c| c.key == "history"));
    ctrl.poll_history(true);
    assert!(load_history().is_empty());
}

#[test]
fn test_duplicate_shortcuts_rejected_both_ways_with_info_feedback() {
    let _iso = ScopedAppData::new();
    let mut settings = Settings::default();
    settings.running = false;
    settings.hotkey = "ctrl+shift+f8".into();
    settings.pause_hotkey = "ctrl+alt+p".into();

    let mut ctrl = make_test_controller(settings);

    // Reject pause_hotkey matching clip hotkey
    ctrl.apply_recorded_hotkey("pause_hotkey", "ctrl+shift+f8");
    assert_eq!(ctrl.snapshot_settings().pause_hotkey, "ctrl+alt+p");
    let t1 = ctrl
        .toast
        .as_ref()
        .expect("info toast for duplicate pause hotkey");
    assert_eq!(t1.mode, ToastMode::Info);
    assert!(t1.title.contains("Shortcut"));

    ctrl.dismiss_toast();

    // Reject clip hotkey matching pause_hotkey (including canonical case/order equivalence)
    ctrl.apply_recorded_hotkey("hotkey", "ALT+CTRL+P");
    assert_eq!(ctrl.snapshot_settings().hotkey, "ctrl+shift+f8");
    let t2 = ctrl
        .toast
        .as_ref()
        .expect("info toast for duplicate clip hotkey");
    assert_eq!(t2.mode, ToastMode::Info);
    assert!(t2.title.contains("Shortcut"));
    ctrl.apply_recorded_hotkey("editor_undo", "ctrl+f5");
    ctrl.apply_recorded_hotkey("editor_redo", "CTRL+F5");
    assert_eq!(ctrl.snapshot_settings().editor_redo, "ctrl+y");
    assert_eq!(ctrl.snapshot_settings().editor_undo, "ctrl+f5");
    ctrl.apply_recorded_hotkey("screenshot_hotkey", "SHIFT+CTRL+F8");
    assert!(ctrl.snapshot_settings().screenshot_hotkey.is_empty());
    ctrl.apply_recorded_hotkey("screenshot_hotkey", "ctrl+f7");
    ctrl.apply_recorded_hotkey("hotkey", "CTRL+F7");
    ctrl.apply_recorded_hotkey("pause_hotkey", "ctrl+f7");
    assert_eq!(ctrl.snapshot_settings().screenshot_hotkey, "ctrl+f7");
    assert_eq!(ctrl.snapshot_settings().hotkey, "ctrl+shift+f8");
    assert_eq!(ctrl.snapshot_settings().pause_hotkey, "ctrl+alt+p");
}

#[test]
fn test_in_flight_video_save_holds_pins_and_defers_gated_ring_clear() {
    let _iso = ScopedAppData::new();
    let mut settings = Settings::default();
    settings.running = true;
    settings.clip_mode = "video".into();
    settings.game_only = true;
    settings.sound_cue = false;

    let mut ctrl = make_test_controller(settings);
    ctrl.engine.set_gated(false);
    ctrl.video_recorder.seed_test_packets(0, 15);
    assert!(ctrl.video_recorder.buffered_seconds(Some(15.0)) >= 14.0);

    // Register an in-flight video save pinned at t = 0.0
    let save_id = 777;
    ctrl.in_flight_video_saves = 1;
    ctrl.in_flight_save_pins.insert(save_id, 0.0);
    ctrl.sync_buffer_retention();
    assert_eq!(ctrl.engine.recorder.retain_since_for_test(), Some(0.0));
    assert_eq!(ctrl.video_recorder.retain_since_for_test(), Some(0.0));

    // Gating transitions to true mid-save: no new capture starts AND ring buffer is NOT cleared
    ctrl.engine.set_gated(true);
    ctrl.sync_video_recorder();
    assert!(!ctrl.video_recorder.is_running());
    assert!(
        ctrl.video_recorder.buffered_seconds(Some(15.0)) >= 14.0,
        "video ring buffer must stay intact while in-flight video save has not drained"
    );
    assert_eq!(ctrl.engine.recorder.retain_since_for_test(), Some(0.0));
    assert_eq!(ctrl.video_recorder.retain_since_for_test(), Some(0.0));

    // Once the in-flight save completes, pins release and deferred gated clear drains the ring
    ctrl.on_video_saved(VideoSaveResult {
        is_video: true,
        save_id,
        game_name: String::new(),
        moment: None,
        silent: true,
        toast_id: None,
        result: Ok(Some(("saved.mp4".into(), 10))),
    });
    assert_eq!(ctrl.in_flight_video_saves, 0);
    assert_eq!(ctrl.engine.recorder.retain_since_for_test(), None);
    assert_eq!(ctrl.video_recorder.retain_since_for_test(), None);
    assert_eq!(
        ctrl.video_recorder.buffered_seconds(Some(15.0)),
        0.0,
        "deferred gated clear should clear the video ring once in-flight saves drain"
    );
}

#[test]
fn test_deferred_failure_test_toast_guard_and_shortcut_conflict_during_pending() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut settings = Settings::default();
    settings.running = true;
    settings.clip_mode = "audio".into();
    settings.audio_clip_length = 2;
    settings.audio_clip_forward = 0;
    settings.auto_clip = true;
    settings.clip_delay = 5.0;
    settings.defaults.cooldown = 0.0;
    settings.hotkey = "ctrl+shift+f8".into();
    settings.pause_hotkey = "ctrl+alt+p".into();
    settings.audio_clips_folder = dir.path().to_string_lossy().into_owned();
    settings.sound_cue = false;

    let mut ctrl = make_test_controller(settings);
    let mic = SourceKey::mic("");
    let block = vec![0.25_f32; SR as usize / 20];
    let now = ctrl.engine.recorder.now_secs();
    for i in 0..40 {
        ctrl.engine
            .recorder
            .feed(&mic, &block, 1, 30.0, Some(now - (39 - i) as f64 * 0.05));
    }

    // Start a real Pending auto-save countdown
    ctrl.on_laugh(Some(mic), "laughter", None, None);
    let pending_toast_id = ctrl.toast.as_ref().unwrap().id;
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::Pending);
    assert!(ctrl.pending.is_some());

    // 1. test_toast() must NOT clobber the live Pending countdown or moment
    ctrl.test_toast();
    assert_eq!(ctrl.toast.as_ref().unwrap().id, pending_toast_id);
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::Pending);
    assert!(ctrl.pending.is_some());
    assert!(ctrl.moment.is_some());

    // 2. Shortcut conflict during live Pending must NOT replace the prompt or set is_test
    ctrl.apply_recorded_hotkey("pause_hotkey", "ctrl+shift+f8");
    assert_eq!(ctrl.snapshot_settings().pause_hotkey, "ctrl+alt+p");
    assert_eq!(ctrl.toast.as_ref().unwrap().id, pending_toast_id);
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::Pending);

    // 3. Unrelated save failure during live Pending must be deferred, not dropped or clobbering
    ctrl.on_video_saved(VideoSaveResult {
        is_video: true,
        save_id: 888,
        game_name: String::new(),
        moment: None,
        silent: true,
        toast_id: None,
        result: Err("write failed".into()),
    });
    assert_eq!(ctrl.toast.as_ref().unwrap().id, pending_toast_id);
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::Pending);

    // 4. Completing the auto-save MUST write the real clip (not discard it as a test clip!)
    ctrl.clip();
    ctrl.drain_clip_queue();
    let saved = ctrl
        .history
        .iter()
        .find(|h| h.status == "saved")
        .expect("auto-save must succeed and not be discarded as test clip");
    assert!(Path::new(&saved.file).is_file());
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::Saved);

    // 5. Once Saved toast dismisses, deferred toasts (conflict info + deferred failure) are delivered
    ctrl.dismiss_toast();
    let first_deferred = ctrl
        .toast
        .as_ref()
        .expect("first deferred toast should be delivered");
    assert_eq!(first_deferred.mode, ToastMode::Info);
    assert!(first_deferred.title.contains("Shortcut"));

    ctrl.dismiss_toast();
    let second_deferred = ctrl
        .toast
        .as_ref()
        .expect("deferred failure toast must be delivered after blocking toasts clear");
    assert_eq!(second_deferred.mode, ToastMode::Failed);
    assert_eq!(second_deferred.subtitle, "Couldn't write video file");
}

#[test]
fn test_register_edit_retains_in_memory_and_recovers_on_history_write_failure() {
    let _iso = ScopedAppData::new();
    let mut settings = Settings::default();
    settings.running = false;
    let mut ctrl = make_test_controller(settings);

    let hist_path = version::history_path();
    std::fs::create_dir_all(&hist_path).unwrap();

    let edited = HistoryEntry {
        title: "Big play".into(),
        time: String::new(),
        sound: "laughter".into(),
        source: "Your mic".into(),
        game: "Valorant".into(),
        score: 0.8,
        auto: false,
        length: 12,
        status: "saved".into(),
        file: r"C:\Clips\edit.mp4".into(),
        why: String::new(),
        favorite: false,
        cleanup: None,
        file_id: None,
        runtime_id: 0,
    };

    // A queued write reports failure on completion, retaining the edit for retry.
    assert!(ctrl.register_edit(edited));
    assert_eq!(ctrl.history.len(), 1);
    assert_eq!(ctrl.history[0].display_title(), "Big play (edit)");
    assert!(ctrl.history[0].is_edited());
    ctrl.poll_history(true);
    assert!(ctrl.history_dirty);
    assert!(ctrl
        .health_checks()
        .iter()
        .any(|c| c.key == "history" && c.ok == Some(false)));

    // Unblock history.json and verify automatic retry persists the retained edited clip
    std::fs::remove_dir(&hist_path).unwrap();
    assert!(ctrl.retry_save_history());
    assert!(!ctrl.history_dirty);
    ctrl.poll_history(true);
    let persisted = load_history();
    assert_eq!(persisted.len(), 1);
    assert_eq!(persisted[0].file, r"C:\Clips\edit.mp4");
    assert_eq!(persisted[0].display_title(), "Big play (edit)");
}

#[test]
fn test_finish_saves_accepts_queued_pending_auto_clip_but_not_unconfirmed_ask() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut settings = Settings::default();
    settings.running = true;
    settings.clip_mode = "audio".into();
    settings.audio_clip_length = 2;
    settings.audio_clip_forward = 10;
    settings.auto_clip = false;
    settings.defaults.cooldown = 0.0;
    settings.audio_clips_folder = dir.path().to_string_lossy().into_owned();
    settings.sound_cue = false;

    let mut ctrl = make_test_controller(settings);
    let mic = SourceKey::mic("");
    let block = vec![0.25_f32; SR as usize / 20];
    let now = ctrl.engine.recorder.now_secs();
    for i in 0..40 {
        ctrl.engine
            .recorder
            .feed(&mic, &block, 1, 30.0, Some(now - (39 - i) as f64 * 0.05));
    }

    // Unconfirmed Ask prompt must NOT be accepted by finish_saves
    ctrl.on_laugh(Some(mic.clone()), "laughter", None, None);
    assert_eq!(ctrl.toast.as_ref().unwrap().mode, ToastMode::Ask);
    assert!(!ctrl.has_unfinished_saves());
    ctrl.finish_saves();
    assert!(ctrl.history.is_empty());

    // Queued auto-save countdown (self.pending) MUST be accepted and persisted before teardown
    ctrl.dismiss_toast();
    ctrl.mutate_settings(|s| {
        s.auto_clip = true;
        s.clip_delay = 10.0;
    });
    ctrl.last_prompt_unix = 0.0;
    ctrl.on_laugh(Some(mic), "laughter", None, None);
    assert!(ctrl.pending.is_some());
    assert!(ctrl.has_unfinished_saves());

    ctrl.shutdown();
    assert!(!ctrl.has_unfinished_saves());
    assert_eq!(ctrl.history.len(), 1);
    assert_eq!(ctrl.history[0].status, "saved");
    assert!(Path::new(&ctrl.history[0].file).is_file());
    ctrl.poll_history(true);
    assert_eq!(load_history().len(), 1);
}

#[test]
fn test_reposition_marks_active_toast_dirty() {
    let _iso = ScopedAppData::new();
    let mut settings = Settings::default();
    settings.sound_cue = false;
    let mut ctrl = make_test_controller(settings);

    ctrl.test_toast();
    assert!(ctrl.toast.is_some());
    ctrl.toast_dirty = false;
    ctrl.mutate_settings(|s| s.position = "top-right".into());
    assert!(ctrl.toast_dirty);

    ctrl.toast_dirty = false;
    ctrl.mutate_settings(|s| s.monitor = 2);
    assert!(ctrl.toast_dirty);

    ctrl.toast_dirty = false;
    ctrl.mutate_settings(|s| s.popup_size = "large".into());
    assert!(ctrl.toast_dirty);
}

#[test]
fn test_can_save_clip_now_and_finishing_clip_progress() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut settings = Settings::default();
    settings.running = true;
    settings.clip_mode = "audio".into();
    settings.audio_clip_length = 2;
    settings.audio_clip_forward = 8;
    settings.audio_clips_folder = dir.path().to_string_lossy().into_owned();
    settings.sound_cue = false;

    let mut ctrl = make_test_controller(settings);
    // No buffered audio yet -> Save Clip Now disabled.
    assert!(!ctrl.can_save_clip_now());
    assert_eq!(ctrl.finishing_clip_progress(), None);

    let mic = SourceKey::mic("");
    let block = vec![0.25_f32; SR as usize / 20];
    let now = ctrl.engine.recorder.now_secs();
    for i in 0..40 {
        ctrl.engine
            .recorder
            .feed(&mic, &block, 1, 30.0, Some(now - (39 - i) as f64 * 0.05));
    }
    assert!(ctrl.can_save_clip_now());

    // Paused or gated -> Save Clip Now disabled.
    ctrl.engine.set_gated(true);
    assert!(!ctrl.can_save_clip_now());
    ctrl.engine.set_gated(false);
    assert!(ctrl.can_save_clip_now());

    ctrl.mutate_settings(|s| s.running = false);
    assert!(!ctrl.can_save_clip_now());
    ctrl.mutate_settings(|s| s.running = true);
    let now = ctrl.engine.recorder.now_secs();
    for i in 0..40 {
        ctrl.engine
            .recorder
            .feed(&mic, &block, 1, 30.0, Some(now - (39 - i) as f64 * 0.05));
    }
    assert!(ctrl.can_save_clip_now());

    // Trigger a forward clip and verify progress reports ~8s remaining.
    ctrl.clip_voice("Your mic", "hype");
    let progress = ctrl
        .finishing_clip_progress()
        .expect("forward clip should report progress");
    assert_eq!(progress.0, 1);
    assert!((7..=9).contains(&progress.1));

    ctrl.finish_saves();
    assert_eq!(ctrl.finishing_clip_progress(), None);
}

#[test]
fn moved_out_and_returned_video_preserves_history_metadata_favorites_and_avoids_duplicates() {
    let _iso = ScopedAppData::new();
    let clips_dir = tempdir().unwrap();
    let outside_dir = tempdir().unwrap();
    let game_dir = clips_dir.path().join("Valorant");
    std::fs::create_dir_all(&game_dir).unwrap();

    let fav_video = game_dir.join("Valorant_2026-12-13_13-00-00.mp4");
    let fav_outside = outside_dir.path().join("Valorant_2026-12-13_13-00-00.mp4");
    let fav_bytes = vec![0xABu8; 4096];
    std::fs::write(&fav_video, &fav_bytes).unwrap();

    let regular_video = game_dir.join("Valorant_2026-12-13_13-05-00.mp4");
    let regular_outside = outside_dir.path().join("Valorant_2026-12-13_13-05-00.mp4");
    let regular_bytes = vec![0xCDu8; 2048];
    std::fs::write(&regular_video, &regular_bytes).unwrap();

    let mut settings = Settings::default();
    settings.running = false;
    settings.audio_clips_folder = clips_dir.path().to_string_lossy().into_owned();
    settings.sound_cue = false;

    let mut ctrl = make_test_controller(settings.clone());
    ctrl.moment = Some(Moment {
        key: None,
        sound: "cheering".into(),
        source: "Your mic".into(),
        game: Some("Valorant".into()),
        sound_profile: None,
        auto: true,
        peak: 0.87,
        rec_trigger_ts: 10.0,
        length: 24,
        why: String::new(),
        commit: 0,
    });
    assert!(ctrl.record_history("saved", fav_video.to_str().unwrap()));
    let fav_id = ctrl.history.last().unwrap().runtime_id;
    assert!(ctrl.toggle_favorite(fav_id).unwrap());
    ctrl.rename_clip(fav_id, "Clutch ace").unwrap();

    ctrl.moment = Some(Moment {
        key: None,
        sound: "laughter".into(),
        source: "Discord".into(),
        game: Some("Valorant".into()),
        sound_profile: None,
        auto: false,
        peak: 0.64,
        rec_trigger_ts: 20.0,
        length: 15,
        why: String::new(),
        commit: 0,
    });
    assert!(ctrl.record_history("saved", regular_video.to_str().unwrap()));

    let fav_before = ctrl
        .history
        .iter()
        .find(|e| e.file == fav_video.to_str().unwrap())
        .cloned()
        .unwrap();
    let regular_before = ctrl
        .history
        .iter()
        .find(|e| e.file == regular_video.to_str().unwrap())
        .cloned()
        .unwrap();

    assert_eq!(
        clips::measure_clips_storage(clips_dir.path()).used_bytes,
        6144
    );

    // Move both recorded videos outside the clips folder.
    std::fs::rename(&fav_video, &fav_outside).unwrap();
    std::fs::rename(&regular_video, &regular_outside).unwrap();
    assert!(!fav_video.exists());
    assert!(!regular_video.exists());
    assert_eq!(clips::measure_clips_storage(clips_dir.path()).used_bytes, 0);

    // Running controller ticks and recording another clip while moved out must not prune
    // or mutate the moved clips' history entries.
    ctrl.tick(true);
    let kept_video = game_dir.join("Valorant_2026-12-13_13-10-00.mp4");
    std::fs::write(&kept_video, vec![0xEFu8; 1024]).unwrap();
    assert!(ctrl.record_history("saved", kept_video.to_str().unwrap()));
    assert_eq!(ctrl.history.len(), 3);

    // Reloading history from disk while files remain moved out preserves all entries & metadata.
    ctrl.poll_history(true);
    let mut reloaded_while_away = make_test_controller(settings.clone());
    assert_eq!(reloaded_while_away.history.len(), 3);
    let away_fav = reloaded_while_away
        .history
        .iter()
        .find(|e| e.file == fav_video.to_str().unwrap())
        .expect("favorite clip history must remain while file is moved out");
    assert_eq!(away_fav.title, fav_before.title);
    assert_eq!(away_fav.time, fav_before.time);
    assert_eq!(away_fav.sound, fav_before.sound);
    assert_eq!(away_fav.source, fav_before.source);
    assert_eq!(away_fav.game, fav_before.game);
    assert_eq!(away_fav.score, fav_before.score);
    assert_eq!(away_fav.auto, fav_before.auto);
    assert_eq!(away_fav.length, fav_before.length);
    assert_eq!(away_fav.status, fav_before.status);
    assert!(away_fav.favorite);

    let away_regular = reloaded_while_away
        .history
        .iter()
        .find(|e| e.file == regular_video.to_str().unwrap())
        .expect("non-favorite clip history must remain while file is moved out");
    assert_eq!(away_regular.title, regular_before.title);
    assert_eq!(away_regular.sound, regular_before.sound);
    assert_eq!(away_regular.source, regular_before.source);
    assert_eq!(away_regular.game, regular_before.game);
    assert_eq!(away_regular.length, regular_before.length);
    assert!(!away_regular.favorite);

    // Return both videos to their exact original paths.
    std::fs::rename(&fav_outside, &fav_video).unwrap();
    std::fs::rename(&regular_outside, &regular_video).unwrap();
    reloaded_while_away.tick(true);

    // Full reload after returning files: no duplicates, exact metadata/favorites preserved,
    // real files untouched, and storage usage restored.
    let reloaded_after_return = make_test_controller(settings);
    assert_eq!(reloaded_after_return.history.len(), 3);
    let fav_matches: Vec<_> = reloaded_after_return
        .history
        .iter()
        .filter(|e| e.file == fav_video.to_str().unwrap())
        .collect();
    assert_eq!(
        fav_matches.len(),
        1,
        "returning video must not create duplicate history"
    );
    let fav_after = fav_matches[0];
    assert_eq!(fav_after.title, "Clutch ace");
    assert_eq!(fav_after.display_title(), "Clutch ace");
    assert_eq!(fav_after.time, fav_before.time);
    assert_eq!(fav_after.sound, "cheering");
    assert_eq!(fav_after.source, "Your mic");
    assert_eq!(fav_after.game, "Valorant");
    assert_eq!(fav_after.score, fav_before.score);
    assert!(fav_after.auto);
    assert_eq!(fav_after.length, 24);
    assert_eq!(fav_after.status, "saved");
    assert!(fav_after.favorite);

    let regular_matches: Vec<_> = reloaded_after_return
        .history
        .iter()
        .filter(|e| e.file == regular_video.to_str().unwrap())
        .collect();
    assert_eq!(
        regular_matches.len(),
        1,
        "returning regular video must not duplicate history"
    );
    assert_eq!(regular_matches[0].game, "Valorant");
    assert_eq!(regular_matches[0].source, "Discord");
    assert_eq!(regular_matches[0].length, 15);
    assert!(!regular_matches[0].favorite);

    assert_eq!(std::fs::read(&fav_video).unwrap(), fav_bytes);
    assert_eq!(std::fs::read(&regular_video).unwrap(), regular_bytes);
    assert_eq!(
        clips::measure_clips_storage(clips_dir.path()).used_bytes,
        7168
    );
    let kept: Vec<_> = reloaded_after_return
        .history
        .iter()
        .filter(|e| e.is_kept())
        .collect();
    assert_eq!(kept.len(), 3);
    assert!(kept.iter().any(|e| e.game == "Valorant"));
}

#[test]
fn manual_recording_confirmation_keeps_settings_until_worker_finishes() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings {
        running: false,
        ..Settings::default()
    });
    let (tx, rx) = crossbeam_channel::bounded(1);
    let stop = Arc::new(parking_lot::Mutex::new(None));
    ctrl.manual = Some(crate::core::video_recorder::manual::Session {
        video: ctrl.video_recorder.clone(),
        desktop: false,
        desktop_engine: None,
        clock: Instant::now(),
        game: String::new(),
        time: String::new(),
        start: Arc::new(parking_lot::Mutex::new(Some(0.))),
        stop: stop.clone(),
        worker: std::thread::spawn(move || {
            let _ = rx.recv_timeout(Duration::from_secs(3));
            Ok(None)
        }),
    });
    let initial = ctrl.snapshot_settings().video_bitrate_mbps;
    ctrl.mutate_settings(|s| s.video_bitrate_mbps = initial + 1);
    assert!(ctrl.confirm_recording_change());
    assert_eq!(ctrl.snapshot_settings().video_bitrate_mbps, initial);
    ctrl.resolve_recording_change(false);
    assert!(stop.lock().is_none());
    assert!(!ctrl.confirm_recording_change());
    ctrl.mutate_settings(|s| s.video_bitrate_mbps = initial + 2);
    ctrl.resolve_recording_change(true);
    assert!(stop.lock().is_some());
    assert!(!ctrl.manual_exit_ready());
    assert_eq!(ctrl.snapshot_settings().video_bitrate_mbps, initial);
    ctrl.mutate_settings(|s| s.audio_clip_length = 17);
    tx.send(()).unwrap();
    for _ in 0..100 {
        if ctrl.manual_exit_ready() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!ctrl.manual_active());
    assert_eq!(ctrl.snapshot_settings().video_bitrate_mbps, initial + 2);
    assert_eq!(ctrl.snapshot_settings().audio_clip_length, 17);
}

#[test]
fn manual_recording_protected_without_favorite() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let file = dir.path().join("recording.mp4");
    std::fs::write(&file, b"test").unwrap();
    let mut ctrl = make_test_controller(Settings::default());
    ctrl.record_history("saved", file.to_str().unwrap());
    let entry = ctrl.history.last_mut().unwrap();
    entry.source = "Manual recording".to_string();
    assert!(entry.cleanup_deadline(7, 0).is_none());
    let id = entry.runtime_id;
    assert!(ctrl.unsaved_clip_files(&[id]).is_empty());
}

#[test]
fn delete_unsaved_clips_recycles_files_and_keeps_protected_and_failed_clips() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let mut ctrl = make_test_controller(Settings::default());
    ctrl.history.clear();
    let mut ids = Vec::new();
    for name in [
        "plain",
        "locked",
        "favorite",
        "edited",
        "playing",
        "old-version",
        "gone",
    ] {
        let file = dir.path().join(format!("{name}.wav"));
        std::fs::write(&file, name).unwrap();
        ctrl.record_history("saved", file.to_str().unwrap());
        ids.push(ctrl.history.last().unwrap().runtime_id);
    }
    ctrl.history[2].favorite = true;
    ctrl.history[3].source = "Edited copy".into();
    ctrl.playing_clip = Some(ids[4]);
    // Clips from before automatic cleanup have no stamp but are still deleted on request.
    ctrl.history[5].cleanup = None;
    std::fs::remove_file(dir.path().join("gone.wav")).unwrap();

    let targets = ctrl.unsaved_clip_files(&ids);
    let target_ids: Vec<u64> = targets.iter().map(|(id, _)| *id).collect();
    assert_eq!(target_ids, vec![ids[0], ids[1], ids[5], ids[6]]);

    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let result = recycle_clip_files(targets, |path| {
        if path.ends_with("locked.wav") {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        std::fs::rename(path, bin.join(path.file_name().unwrap()))
    });
    assert_eq!(result.recycled, 2);
    assert_eq!(result.failed, 1);
    assert_eq!(result.removed, vec![ids[0], ids[5], ids[6]]);

    assert!(ctrl.finish_unsaved_cleanup(&result.removed));
    ctrl.poll_history(true);
    assert_eq!(load_history().len(), 4);
    assert_eq!(
        ctrl.history
            .iter()
            .map(|e| e.runtime_id)
            .collect::<Vec<_>>(),
        vec![ids[1], ids[2], ids[3], ids[4]]
    );
    for name in ["locked", "favorite", "edited", "playing"] {
        assert!(
            dir.path().join(format!("{name}.wav")).exists(),
            "{name} must stay"
        );
    }
    assert!(bin.join("plain.wav").exists() && bin.join("old-version.wav").exists());
}

#[test]
fn failed_settings_save_warns_and_retries() {
    let _iso = ScopedAppData::new();
    // Already picked, so the PC's device list arriving can't save early.
    let mut ctrl = make_test_controller(Settings {
        outputs: Some(Vec::new()),
        ..Settings::default()
    });
    let warned = |c: &Controller| c.health_checks().iter().any(|h| h.key == "settings");
    ctrl.finish_settings_save(Err(std::io::ErrorKind::StorageFull.into()));
    assert!(warned(&ctrl) && ctrl.settings_dirty_at.is_some());
    // Still waiting for its next try.
    ctrl.tick(false);
    assert!(warned(&ctrl));
    ctrl.settings_dirty_at = Instant::now().checked_sub(Duration::from_secs(1));
    ctrl.tick(false);
    assert!(!warned(&ctrl) && ctrl.settings_dirty_at.is_none());
}

#[test]
fn delete_clip_preserves_file_and_history_when_recycle_fails() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let file = dir.path().join("keep-me.wav");
    let payload = b"precious clip bytes";
    std::fs::write(&file, payload).unwrap();

    let mut ctrl = make_test_controller(Settings::default());
    ctrl.history.clear();
    ctrl.record_history("saved", file.to_str().unwrap());
    let id = ctrl.history[0].runtime_id;
    ctrl.poll_history(true);
    assert_eq!(load_history().len(), 1);

    let err = ctrl
        .delete_clip_with(id, |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Recycle Bin unavailable",
            ))
        })
        .expect_err("recycle failure must return Err");
    assert!(err.contains("Recycle Bin"));
    assert!(
        file.is_file(),
        "clip file must stay on disk after recycle failure"
    );
    assert_eq!(std::fs::read(&file).unwrap(), payload);
    assert_eq!(
        ctrl.history.len(),
        1,
        "in-memory history must remain intact"
    );
    assert_eq!(ctrl.history[0].runtime_id, id);
    ctrl.poll_history(true);
    assert_eq!(
        load_history().len(),
        1,
        "persisted history.json must remain intact"
    );
    assert!(!ctrl.history_dirty);
}

#[test]
fn delete_clip_locked_file_fails_safely_with_file_and_history_intact() {
    use std::os::windows::fs::OpenOptionsExt;

    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let file = dir.path().join("in-use.wav");
    let payload = b"in-use clip bytes";
    std::fs::write(&file, payload).unwrap();

    let mut ctrl = make_test_controller(Settings::default());
    ctrl.history.clear();
    ctrl.record_history("saved", file.to_str().unwrap());
    let id = ctrl.history[0].runtime_id;

    let _lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&file)
        .unwrap();

    let err = ctrl
        .delete_clip(id)
        .expect_err("deleting an open/locked clip must fail safely");
    assert!(err.to_lowercase().contains("open") || err.to_lowercase().contains("recycle bin"));
    drop(_lock);
    assert!(file.is_file());
    assert_eq!(std::fs::read(&file).unwrap(), payload);
    assert_eq!(ctrl.history.len(), 1);
    ctrl.poll_history(true);
    assert_eq!(load_history().len(), 1);
}

#[test]
fn delete_clip_removes_missing_and_empty_file_entries_without_recycling() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let missing = dir.path().join("already-gone.wav");

    let mut ctrl = make_test_controller(Settings::default());
    ctrl.history.clear();
    ctrl.record_history("saved", missing.to_str().unwrap());
    ctrl.record_history("saved", "");
    let missing_id = ctrl.history[0].runtime_id;
    let empty_id = ctrl.history[1].runtime_id;
    ctrl.poll_history(true);
    assert_eq!(load_history().len(), 2);

    let deleted_missing = ctrl
        .delete_clip_with(missing_id, |_| {
            panic!("recycle must not be invoked when the clip file is already missing")
        })
        .unwrap();
    assert!(!deleted_missing);
    assert_eq!(ctrl.history.len(), 1);
    ctrl.poll_history(true);
    assert_eq!(load_history().len(), 1);

    let deleted_empty = ctrl
        .delete_clip_with(empty_id, |_| {
            panic!("recycle must not be invoked when the clip entry has no file path")
        })
        .unwrap();
    assert!(!deleted_empty);
    assert!(ctrl.history.is_empty());
    ctrl.poll_history(true);
    assert!(load_history().is_empty());
}

#[test]
fn delete_clip_favorites_protection_blocks_normalized_duplicate_paths_and_unknown_id() {
    let _iso = ScopedAppData::new();
    let dir = tempdir().unwrap();
    let file = dir.path().join("fav-clip.wav");
    std::fs::write(&file, b"favorite clip").unwrap();

    let mut ctrl = make_test_controller(Settings::default());
    ctrl.history.clear();
    ctrl.record_history("saved", file.to_str().unwrap());
    let fav_id = ctrl.history[0].runtime_id;
    assert!(ctrl.toggle_favorite(fav_id).unwrap());

    let slash_variant = file.to_string_lossy().replace('\\', "/");
    ctrl.record_history("saved", &slash_variant);
    let dup_id = ctrl.history[1].runtime_id;

    let err = ctrl
        .delete_clip_with(dup_id, |_| {
            panic!("recycle must not be called for a file protected by Favorites")
        })
        .expect_err("duplicate entry pointing to a favorited file must be blocked");
    assert!(err.contains("Favorites"));
    assert!(file.is_file());
    assert_eq!(ctrl.history.len(), 2);

    // Unknown runtime_id is a clean no-op.
    assert!(!ctrl
        .delete_clip_with(999_999, |_| panic!("recycle must not be called"))
        .unwrap());
    assert_eq!(ctrl.history.len(), 2);
}

#[test]
fn paused_wait_preserves_input_and_skips_time_sensitive_work() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings {
        running: false,
        ..Settings::default()
    });
    assert!(ctrl.can_idle_in_tray());
    let wait = ctrl.paused_waiter();
    ctrl.toast_action_tx.send(ToastAction::Clip(42)).unwrap();
    wait();
    assert!(matches!(
        ctrl.toast_action_rx.try_recv(),
        Ok(ToastAction::Clip(42))
    ));
    ctrl.start_pad_capture();
    assert!(!ctrl.can_idle_in_tray());
    ctrl.stop_pad_capture();
    ctrl.in_flight_video_saves = 1;
    assert!(!ctrl.can_idle_in_tray());
    ctrl.in_flight_video_saves = 0;
    ctrl.settings.write().running = true;
    assert!(!ctrl.can_idle_in_tray());
}

#[test]
fn settings_arc_shares_pointer_until_mutation_and_diagnostics_reports_full_sections() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings::default());
    let a = ctrl.settings_arc();
    let b = ctrl.settings_arc();
    assert!(
        Arc::ptr_eq(&a, &b),
        "unchanged reads should share the same Arc<Settings>"
    );

    ctrl.mutate_settings(|s| s.audio_clip_length = 45);
    let c = ctrl.settings_arc();
    assert!(
        !Arc::ptr_eq(&a, &c),
        "mutation must publish a fresh Arc<Settings>"
    );
    assert_eq!(c.audio_clip_length, 45);

    let report = ctrl.diagnostics();
    for section in [
        "Runtime:",
        "System:",
        "CPU:",
        "Game detection:",
        "Previous session:",
        "Last confirmed install:",
        "Last check:",
        "Checks:",
        "Usage:",
        "Audio & Detection:",
        "Voice:",
        "Settings:",
    ] {
        assert!(
            report.contains(section),
            "diagnostics missing expected section {section}:\n{report}"
        );
    }
}

#[test]
fn recording_change_during_save_updates_visible_settings_and_honors_revert() {
    let _iso = ScopedAppData::new();
    let mut settings = Settings::default();
    settings.running = false;
    settings.video_fps = 60;
    let mut ctrl = make_test_controller(settings);
    ctrl.in_flight_video_saves = 1;

    ctrl.mutate_settings(|s| s.video_fps = 30);
    assert_eq!(ctrl.snapshot_settings().video_fps, 30);
    assert!(ctrl.pending_capture_sync.is_some());

    ctrl.mutate_settings(|s| s.video_fps = 60);
    assert_eq!(ctrl.snapshot_settings().video_fps, 60);

    ctrl.in_flight_video_saves = 0;
    ctrl.tick(false);
    assert_eq!(ctrl.snapshot_settings().video_fps, 60);
    assert!(ctrl.pending_capture_sync.is_none());
}

#[test]
fn history_retry_does_not_spam_toasts_and_clears_recovery_banner_on_save() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings::default());
    ctrl.history_recovered = true;
    let hist_path = version::history_path();
    std::fs::create_dir_all(&hist_path).unwrap();

    assert!(ctrl.persist());
    ctrl.poll_history(true);
    assert!(ctrl.history_dirty);
    let first_toast_id = ctrl.toast.as_ref().expect("first failure toast").id;

    ctrl.dismiss_toast();
    assert!(ctrl.toast.is_none());
    assert!(!ctrl.retry_save_history());
    assert!(ctrl.history_dirty);
    assert!(
        ctrl.toast.is_none(),
        "repeat retry failure must not spam another toast"
    );

    std::fs::remove_dir(&hist_path).unwrap();
    assert!(ctrl.retry_save_history());
    assert!(!ctrl.history_dirty);
    assert!(
        !ctrl.history_recovered,
        "clean save should clear the recovery banner"
    );
    assert!(first_toast_id > 0);
}

#[test]
fn library_edits_do_not_clear_dirty_or_recovery_before_disk_write_succeeds() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings::default());
    ctrl.history.push(HistoryEntry {
        title: String::new(),
        time: "2026-01-01T12:00:00".into(),
        sound: "laughter".into(),
        source: "Your mic".into(),
        game: String::new(),
        score: 0.9,
        auto: false,
        length: 10,
        status: "imported".into(),
        file: r"C:\Clips\fifa.mp4".into(),
        why: String::new(),
        favorite: false,
        cleanup: None,
        file_id: None,
        runtime_id: 1,
    });
    ctrl.next_history_id = 2;
    ctrl.history_recovered = true;
    let hist_path = version::history_path();
    std::fs::create_dir_all(&hist_path).unwrap();

    ctrl.assign_game(&[1], "EA SPORTS FC 26").unwrap();
    assert!(
        ctrl.history_recovered,
        "queuing a write must not clear recovery banner"
    );
    ctrl.poll_history(true);
    assert!(ctrl.history_dirty);
    assert!(ctrl.history_recovered);
    ctrl.dismiss_toast();

    ctrl.rename_clip(1, "Top bins").unwrap();
    assert!(
        ctrl.history_dirty,
        "starting a new write must not clear dirty flag"
    );
    ctrl.poll_history(true);
    assert!(ctrl.history_dirty);
    assert!(
        ctrl.toast.is_none(),
        "subsequent failed edits must not spam toasts"
    );

    std::fs::remove_dir(&hist_path).unwrap();
    assert!(ctrl.retry_save_history());
    assert!(!ctrl.history_dirty);
    assert!(!ctrl.history_recovered);
}

#[test]
fn audio_source_change_during_save_immediately_stops_accepting_removed_source() {
    let _iso = ScopedAppData::new();
    let mut settings = Settings::default();
    settings.running = true;
    settings.listen_mic = true;
    settings.outputs = Some(vec![]);
    let mut ctrl = make_test_controller(settings);
    let mic = SourceKey::mic(String::new());
    let now = ctrl.engine.recorder.now_secs();
    let block = vec![0.25_f32; 800];
    ctrl.engine
        .recorder
        .feed(&mic, &block, 1, 30.0, Some(now - 1.0));
    assert!(ctrl.engine.recorder.latest_buffered_ts().is_some());

    ctrl.in_flight_video_saves = 1;
    ctrl.mutate_settings(|s| s.listen_mic = false);
    assert!(ctrl.pending_capture_sync.is_some());
    // Already-buffered audio stays available for the in-flight clip save...
    assert!(ctrl.engine.recorder.latest_buffered_ts().is_some());
    // ...but new samples from the disabled mic are rejected immediately.
    ctrl.engine
        .recorder
        .feed(&mic, &block, 1, 30.0, Some(now + 1.0));
    assert!(ctrl.engine.recorder.latest_buffered_ts().unwrap() < now);
}

#[test]
fn game_exit_with_in_flight_save_defers_cleanup_without_blocking() {
    let _iso = ScopedAppData::new();
    let mut settings = Settings::default();
    settings.running = true;
    settings.game_only = true;
    let mut ctrl = make_test_controller(settings);
    ctrl.game = Some("FIFA".into());
    ctrl.engine.set_gated(false);
    ctrl.in_flight_video_saves = 1;

    let s = ctrl.snapshot_settings();
    assert!(ctrl.begin_game_replay_close(&s));
    assert!(ctrl.closing_game);
    assert!(ctrl.engine.is_gated());
    assert!(!ctrl.can_idle_in_tray());

    ctrl.in_flight_video_saves = 0;
    ctrl.check_game(false);
    assert!(!ctrl.closing_game);
}

#[test]
fn full_clip_save_queue_shows_clear_failure_notification() {
    let _iso = ScopedAppData::new();
    let mut settings = Settings::default();
    settings.running = true;
    settings.clip_mode = "audio".into();
    let mut ctrl = make_test_controller(settings);
    let (tx, _rx) = crossbeam_channel::bounded::<SaveJob>(16);
    for _ in 0..16 {
        tx.try_send(Box::new(|| {})).unwrap();
    }
    ctrl.save_queue = Some(tx);

    ctrl.mutate_settings(|s| s.audio_clip_forward = 0);
    ctrl.clip_now("Manual", "button", Some("Rapid"), true);
    let toast = ctrl.toast.as_ref().expect("queue-full failure toast");
    assert_eq!(toast.mode, ToastMode::Failed);
    assert_eq!(toast.title, "Clip couldn't be saved");
    assert!(toast.subtitle.contains("Too many clips waiting"));
    assert_eq!(ctrl.history.last().unwrap().why, "queue_full");
    assert!(ctrl
        .health_checks()
        .iter()
        .any(|c| c.key == "last" && c.message.contains("too many clips")));
}

#[test]
fn a_blocking_app_is_named_without_spamming_and_the_clip_key_always_answers() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings {
        running: false,
        hotkey: "f9".into(),
        ..Settings::default()
    });
    ctrl.settings.write().running = true;
    ctrl.refresh_settings_snapshot();
    let block = |ctrl: &mut Controller| {
        ctrl.video_recorder.set_capture_block_for_test(Some(
            crate::core::video_recorder::CaptureBlock {
                app: Some(winutil::ProtectedApp {
                    name: "Netflix".into(),
                    hwnd: 0,
                    pid: 4242,
                    exe: "chrome.exe".into(),
                    path: r"C:\Chrome\chrome.exe".into(),
                    title: "Netflix".into(),
                    monitor: 1,
                    reason: winutil::ProtectedReason::DxgiBlocked,
                    affinity: 0,
                    window_size: (1920, 1080),
                }),
                reason: "test".into(),
            },
        ));
        ctrl.check_game(false);
        assert_eq!(ctrl.status(), AppStatus::Blocked);
    };
    block(&mut ctrl);
    assert!(ctrl.toast.is_none(), "nothing right away");
    let start = ctrl.block_alert.expect("this interrupted clipping").0;
    let at = |secs| start + Duration::from_secs(secs);
    let popup = |ctrl: &mut Controller, secs, leaving| {
        ctrl.notify_block(at(secs), leaving);
        ctrl.toast.take().map(|t| t.subtitle)
    };
    let named = Some("Netflix is blocking Clip it! from recording.".to_string());
    assert_eq!(popup(&mut ctrl, 2, false), None);
    assert_eq!(popup(&mut ctrl, 4, true), None, "already closed");
    ctrl.show_info("Something else", "");
    assert_eq!(
        popup(&mut ctrl, 4, false),
        Some(String::new()),
        "waits its turn"
    );
    assert_eq!(popup(&mut ctrl, 5, false), named);
    assert_eq!(popup(&mut ctrl, 300, false), None);
    assert_eq!(popup(&mut ctrl, 606, false), named, "one reminder");
    assert_eq!(popup(&mut ctrl, 5000, false), None, "and then quiet");

    // Opening and closing the same app doesn't start over.
    for secs in [700, 800, 900] {
        ctrl.block_alert = Some((at(secs), 0));
        assert_eq!(popup(&mut ctrl, secs + 60, false), None);
    }
    assert_eq!(popup(&mut ctrl, 1300, false), named);

    ctrl.settings.write().block_notice = false;
    ctrl.block_alert = Some((at(9000), 0));
    assert_eq!(popup(&mut ctrl, 9010, false), None, "switched off");
    ctrl.on_hotkey_pressed();
    let first = ctrl.toast.clone().expect("the clip key always answers");
    assert_eq!(
        (first.title.as_str(), Some(first.subtitle)),
        ("Can't clip right now", named)
    );
    ctrl.on_hotkey_pressed();
    assert_eq!(
        ctrl.toast.take().unwrap().id,
        first.id,
        "pressing again keeps the same popup"
    );

    ctrl.protected_block = None;
    ctrl.on_hotkey_pressed();
    assert!(ctrl.toast.is_none(), "waiting for a game stays quiet");
    ctrl.video_recorder.stop();
    ctrl.engine.stop_all();
}

#[test]
fn protected_app_pauses_clipping_and_emits_yellow_health_warning() {
    let _iso = ScopedAppData::new();
    let mut settings = Settings::default();
    settings.running = true;
    settings.game_only = false;
    settings.clip_mode = "video".into();
    let mut ctrl = make_test_controller(settings);

    ctrl.protected_block = Some(ProtectedBlockState {
        app: Some(winutil::ProtectedApp {
            name: "Netflix".into(),
            hwnd: 0,
            pid: 4242,
            exe: "msedge.exe".into(),
            path: r"C:\Edge\msedge.exe".into(),
            title: "Netflix - Microsoft Edge".into(),
            monitor: 1,
            reason: winutil::ProtectedReason::DrmService,
            affinity: 0,
            window_size: (1920, 1080),
        }),
        since: Instant::now(),
        last_seen: Instant::now(),
        foreground_at_block: None,
        from_runtime: false,
    });
    ctrl.engine.set_gated(true);
    ctrl.sync_video_recorder();

    assert_eq!(ctrl.status(), AppStatus::Blocked);
    assert_eq!(ctrl.protected_app_name(), Some("Netflix"));
    assert!(!ctrl.video_recorder.is_running());
    assert!(!ctrl.can_save_clip_now());

    let checks = ctrl.health_checks();
    let warning = checks
        .iter()
        .find(|c| c.key == "protected_app")
        .expect("yellow protected_app warning must be present");
    assert_eq!(warning.ok, Some(false));
    assert!(warning.message.contains("Netflix"));
    assert!(warning.message.contains("prevents screen recording"));
    assert!(!checks.iter().any(|c| c.key == "video"));

    // Manual recording refuses to fight the protected app and notifies clearly.
    ctrl.start_manual();
    assert!(!ctrl.manual_active());
    let toast = ctrl.toast.as_ref().expect("blocked manual recording toast");
    assert_eq!(toast.title, "Can't record right now");
    assert!(toast.subtitle.contains("Netflix"));

    // Fallback wording when Windows hides which app triggered protection.
    assert!(protected_warning_message(None).contains("An open app prevents screen recording"));

    // A runtime DXGI block without a known protected app never blames an unrelated
    // foreground app, pauses clipping cleanly, and clears after its cooldown expires.
    ctrl.protected_block = None;
    ctrl.video_recorder.set_capture_block_for_test(Some(
        crate::core::video_recorder::CaptureBlock {
            app: None,
            reason: "Display capture denied".into(),
        },
    ));
    ctrl.check_game(false);
    assert_eq!(ctrl.status(), AppStatus::Blocked);
    assert_eq!(ctrl.protected_app_name(), None);
    assert!(ctrl.video_recorder.capture_block().is_none());

    // Simulate cooldown expiry so clipping resumes automatically.
    let block = ctrl.protected_block.as_mut().unwrap();
    block.since = Instant::now() - Duration::from_secs(25);
    ctrl.check_game(false);
    assert_eq!(
        ctrl.status(),
        AppStatus::Blocked,
        "a page change must not flap capture"
    );
    ctrl.protected_block.as_mut().unwrap().last_seen = Instant::now() - Duration::from_secs(25);
    ctrl.check_game(false);
    assert_eq!(ctrl.status(), AppStatus::Listening);
    ctrl.video_recorder.stop();
    ctrl.engine.stop_all();
}

#[test]
fn ignore_blocked_app_only_allows_display_affinity_and_clears_pause() {
    let _iso = ScopedAppData::new();
    let mut settings = Settings::default();
    settings.running = true;
    settings.clip_mode = "video".into();
    let mut ctrl = make_test_controller(settings);

    // DRM streaming services cannot be ignored via the DisplayAffinity exception list.
    ctrl.protected_block = Some(ProtectedBlockState {
        app: Some(winutil::ProtectedApp {
            name: "Netflix".into(),
            hwnd: 1,
            pid: 100,
            exe: "msedge.exe".into(),
            path: r"C:\Edge\msedge.exe".into(),
            title: "Netflix".into(),
            monitor: 1,
            reason: winutil::ProtectedReason::DrmService,
            affinity: 0,
            window_size: (1920, 1080),
        }),
        since: Instant::now(),
        last_seen: Instant::now(),
        foreground_at_block: None,
        from_runtime: false,
    });
    assert!(ctrl.ignorable_blocked_app().is_none());

    // Runtime DXGI denials are not ignorable, even if attributed to a DisplayAffinity app.
    ctrl.protected_block = Some(ProtectedBlockState {
        app: Some(winutil::ProtectedApp {
            name: "Private Document Title".into(),
            hwnd: 2,
            pid: 200,
            exe: "valorant-win64-shipping.exe".into(),
            path: r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe".into(),
            title: "Private Document Title".into(),
            monitor: 1,
            reason: winutil::ProtectedReason::DisplayAffinity,
            affinity: 1,
            window_size: (1920, 1080),
        }),
        since: Instant::now(),
        last_seen: Instant::now(),
        foreground_at_block: None,
        from_runtime: true,
    });
    assert!(ctrl.ignorable_blocked_app().is_none());

    // Proactive DisplayAffinity blocks are ignorable, use a safe app label (never window title),
    // persist to settings, and clear the pause.
    ctrl.protected_block.as_mut().unwrap().from_runtime = false;
    assert_eq!(
        ctrl.ignorable_blocked_app(),
        Some(("valorant-win64-shipping.exe".into(), "VALORANT".into()))
    );

    ctrl.ignore_blocked_app("valorant-win64-shipping.exe", "VALORANT");
    assert!(ctrl.protected_block.is_none());
    assert_eq!(
        ctrl.snapshot_settings().ignored_block_exes(),
        vec!["valorant-win64-shipping.exe"]
    );
    assert_eq!(
        ctrl.video_recorder.live_ignored_block_exes(),
        vec!["valorant-win64-shipping.exe"]
    );

    // Managing exceptions through mutate_settings also refreshes the live recorder immediately.
    ctrl.mutate_settings(|s| s.ignore_block_app("helper.exe", "Helper"));
    assert_eq!(
        ctrl.video_recorder.live_ignored_block_exes(),
        vec!["valorant-win64-shipping.exe", "helper.exe"]
    );
    ctrl.mutate_settings(|s| s.unignore_block_app("valorant-win64-shipping.exe"));
    assert_eq!(
        ctrl.video_recorder.live_ignored_block_exes(),
        vec!["helper.exe"]
    );

    ctrl.video_recorder.stop();
    ctrl.engine.stop_all();
}

#[test]
fn recent_capture_blocks_records_reason_dedups_and_marks_ignorable() {
    let _iso = ScopedAppData::new();
    let mut ctrl = make_test_controller(Settings::default());

    let val_state = ProtectedBlockState {
        app: Some(winutil::ProtectedApp {
            name: "Private Window Title".into(),
            hwnd: 10,
            pid: 100,
            exe: "valorant-win64-shipping.exe".into(),
            path: r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe".into(),
            title: "Private Window Title".into(),
            monitor: 1,
            reason: winutil::ProtectedReason::DisplayAffinity,
            affinity: 1, // WDA_MONITOR
            window_size: (1920, 1080),
        }),
        since: Instant::now(),
        last_seen: Instant::now(),
        foreground_at_block: None,
        from_runtime: false,
    };
    ctrl.record_recent_block(&val_state, None);
    // Duplicate consecutive block updates in place instead of adding a second row.
    ctrl.record_recent_block(&val_state, None);

    let drm_state = ProtectedBlockState {
        app: Some(winutil::ProtectedApp {
            name: "Netflix".into(),
            hwnd: 11,
            pid: 101,
            exe: "msedge.exe".into(),
            path: r"C:\Edge\msedge.exe".into(),
            title: "Netflix - Microsoft Edge".into(),
            monitor: 1,
            reason: winutil::ProtectedReason::DrmService,
            affinity: 0,
            window_size: (1920, 1080),
        }),
        since: Instant::now(),
        last_seen: Instant::now(),
        foreground_at_block: None,
        from_runtime: false,
    };
    ctrl.record_recent_block(&drm_state, None);

    let dxgi_state = ProtectedBlockState {
        app: None,
        since: Instant::now(),
        last_seen: Instant::now(),
        foreground_at_block: None,
        from_runtime: true,
    };
    ctrl.record_recent_block(&dxgi_state, Some("Display capture denied"));

    let recent = ctrl.recent_capture_blocks();
    assert_eq!(recent.len(), 3);
    // Most recent first.
    assert_eq!(recent[0].name, "Unknown app");
    assert!(!recent[0].ignorable);
    assert!(recent[0].reason.contains("Windows denied screen capture"));

    assert_eq!(recent[1].name, "Netflix");
    assert!(!recent[1].ignorable);
    assert!(recent[1].reason.contains("Streaming protection"));

    assert_eq!(recent[2].name, "VALORANT");
    assert_eq!(recent[2].exe, "valorant-win64-shipping.exe");
    assert!(recent[2].ignorable);
    assert!(recent[2].reason.contains("black-out flag"));
    assert!(recent[2].reason.contains("1920x1080"));

    ctrl.video_recorder.stop();
    ctrl.engine.stop_all();
}
