use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::version;

pub const MAX_LOOKBACK_SECS: u32 = 360;
pub const SOUND_KEYS: &[&str] = &["laughter", "cheering", "shouting", "screaming", "gasp"];
pub const CUE_NAMES: &[&str] = &[
    "chime",
    "pop",
    "marimba",
    "bell",
    "sparkle",
    "woodblock",
    "ping",
    "retro",
];
pub const SCREENSHOT_PHRASE: &str = "screenshot this";
pub const ALL_VOICE_PHRASES: &[&str] = &["clip that", "clip it", "save a clip"];
pub const DEFAULT_SILENCE_LEVEL: f32 = 0.0015;
pub const VIDEO_FPS_CHOICES: &[u32] = &[30, 60, 120, 240, 360];
pub const VIDEO_RESOLUTIONS: [&str; 7] =
    ["360p", "480p", "720p", "1080p", "1440p", "2160p", "native"];

/// Snap any saved frame rate to a supported choice.
pub fn snap_video_fps(fps: u64) -> u32 {
    match fps {
        0..=45 => 30,
        46..=90 => 60,
        91..=180 => 120,
        181..=300 => 240,
        _ => 360,
    }
}

/// Frame rates a display can show. Windows reports 119.88 Hz as 119, so allow a small gap.
pub fn video_fps_choices(refresh_hz: u32) -> Vec<u32> {
    VIDEO_FPS_CHOICES
        .iter()
        .copied()
        .filter(|&fps| fps <= 60 || refresh_hz + 2 >= fps)
        .collect()
}

/// The highest choice this display supports that doesn't exceed the saved frame rate.
pub fn capture_fps(saved: u32, refresh_hz: u32) -> u32 {
    video_fps_choices(refresh_hz)
        .into_iter()
        .filter(|&fps| fps <= saved)
        .max()
        .unwrap_or(30)
}

pub fn clean_phrase(raw: &str) -> String {
    let mut cleaned = String::new();
    let mut last_space = true;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '\'' {
            cleaned.push(ch.to_ascii_lowercase());
            last_space = false;
        } else if ch.is_whitespace() && !last_space {
            cleaned.push(' ');
            last_space = true;
        }
    }
    cleaned.trim().to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameEntry {
    pub exe: String,
    pub name: String,
}

fn default_audio_volume() -> u32 {
    100
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioAppEntry {
    pub exe: String,
    pub name: String,
    /// Per-app volume percentage in saved clips (0..=200, default 100).
    #[serde(default = "default_audio_volume")]
    pub volume: u32,
}

/// Runtime-only identity of the currently detected active game for per-app audio capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveGameAudio {
    pub exe: String,
    pub name: String,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PadButton {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub button: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DetectionProfile {
    pub triggers: Vec<String>,
    pub sound_detection_enabled: bool,
    pub sound_levels: HashMap<String, f32>,
    pub sound_sources: HashMap<String, Vec<String>>,
    pub threshold: f32,
    pub min_laugh: f64,
    pub pause_tolerance: f64,
    pub cooldown: f64,
    pub silence_level: f32,
    pub group_laughs: bool,
}

impl Default for DetectionProfile {
    fn default() -> Self {
        Self {
            triggers: vec!["laughter".to_string()],
            sound_detection_enabled: true,
            sound_levels: HashMap::new(),
            sound_sources: HashMap::new(),
            threshold: 0.30,
            min_laugh: 1.0,
            pause_tolerance: 1.5,
            cooldown: 20.0,
            silence_level: DEFAULT_SILENCE_LEVEL,
            group_laughs: false,
        }
    }
}

impl DetectionProfile {
    pub fn active_triggers(&self) -> &[String] {
        if self.sound_detection_enabled {
            &self.triggers
        } else {
            &[]
        }
    }

    // Missing entries (including older profiles) always mean mic only.
    // Even selecting every current output must not opt in future devices.
    pub fn listens_to(&self, sound: &str, source: &str) -> bool {
        self.sound_sources
            .get(sound)
            .map_or(source == "mic", |ids| ids.iter().any(|id| id == source))
    }

    pub fn set_sound_source(&mut self, sound: &str, source: &str, enabled: bool) {
        if enabled == self.listens_to(sound, source) {
            return;
        }
        let ids = self
            .sound_sources
            .entry(sound.into())
            .or_insert_with(|| vec!["mic".into()]);
        if enabled {
            ids.push(source.into());
        } else {
            ids.retain(|id| id != source);
        }
        if ids.is_empty() || (ids.len() == 1 && ids[0] == "mic") {
            self.sound_sources.remove(sound);
        }
    }

    pub fn sound_level(&self, sound: &str) -> f32 {
        self.sound_levels
            .get(sound)
            .copied()
            .unwrap_or(self.threshold)
    }

    fn parse(obj: &serde_json::Map<String, Value>) -> Self {
        let mut s = Self::default();
        if let Some(v) = obj.get("sound_detection_enabled").and_then(Value::as_bool) {
            s.sound_detection_enabled = v;
        }
        if let Some(arr) = obj.get("triggers").and_then(Value::as_array) {
            let set: HashSet<&str> = arr.iter().filter_map(Value::as_str).collect();
            let filtered: Vec<String> = SOUND_KEYS
                .iter()
                .filter(|k| set.contains(**k))
                .map(|k| (*k).to_string())
                .collect();
            if arr.is_empty() || !filtered.is_empty() {
                s.triggers = filtered;
            }
        }
        if let Some(map) = obj.get("sound_levels").and_then(Value::as_object) {
            for (k, v) in map {
                if SOUND_KEYS.contains(&k.as_str()) {
                    if let Some(num) = as_f64_num(v) {
                        s.sound_levels
                            .insert(k.clone(), (num as f32).clamp(0.05, 0.90));
                    }
                }
            }
        }
        if let Some(map) = obj.get("sound_sources").and_then(Value::as_object) {
            for (k, v) in map {
                if SOUND_KEYS.contains(&k.as_str()) {
                    if let Some(arr) = v.as_array() {
                        let srcs: Vec<String> = arr
                            .iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect();
                        if !srcs.is_empty() {
                            s.sound_sources.insert(k.clone(), srcs);
                        }
                    }
                }
            }
        }
        if let Some(v) = obj.get("threshold").and_then(as_f64_num) {
            s.threshold = (v as f32).clamp(0.05, 0.90);
        }
        // Migration: hits_needed -> min_laugh
        if let Some(v) = obj.get("min_laugh").and_then(as_f64_num) {
            s.min_laugh = v.clamp(0.25, 10.0);
        } else if let Some(hits) = obj.get("hits_needed").and_then(as_f64_num) {
            s.min_laugh = (hits * 0.5).clamp(0.25, 10.0);
        }
        if let Some(v) = obj.get("pause_tolerance").and_then(as_f64_num) {
            s.pause_tolerance = v.clamp(0.0, 10.0);
        }
        if let Some(v) = obj.get("cooldown").and_then(as_f64_num) {
            s.cooldown = v.clamp(0.0, 300.0);
        }
        if let Some(v) = obj.get("silence_level").and_then(as_f64_num) {
            s.silence_level = (v as f32).min(DEFAULT_SILENCE_LEVEL).max(0.0);
        }
        if let Some(v) = obj.get("group_laughs").and_then(Value::as_bool) {
            s.group_laughs = v;
        }
        s
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub running: bool,

    // notification
    pub monitor: usize,
    pub position: String,
    pub popup_size: String,
    pub popup_seconds: u32,
    pub quiet_in_games: bool,
    pub block_notice: bool,

    // audio
    pub listen_mic: bool,
    pub mic_device: String,
    pub outputs: Option<Vec<String>>,
    /// Microphone volume percentage in saved clips (0..=300, default 100).
    pub mic_clip_volume: u32,
    /// PC / game audio volume percentage in saved clips (0..=200, default 100).
    pub pc_clip_volume: u32,
    /// `"all"` records selected PC outputs; `"apps"` captures selected apps via WASAPI process loopback.
    pub audio_capture_mode: String,
    /// When `audio_capture_mode == "apps"`, automatically capture the currently active game's audio.
    pub capture_active_game_audio: bool,
    /// Relative volume percentage for the auto-captured active game in `"apps"` mode (0..=200, default 100).
    pub active_game_audio_volume: u32,
    /// Apps captured in `"apps"` mode (each with its own relative volume).
    pub audio_apps: Vec<AudioAppEntry>,
    /// Runtime-only active game process identity (never persisted).
    #[serde(skip)]
    pub active_game_target: Option<ActiveGameAudio>,

    // clipping
    pub clip_mode: String,
    pub audio_clip_length: u32,
    pub audio_clip_forward: u32,
    pub audio_clips_folder: String,
    pub video_monitor: usize,
    pub video_display_id: String,
    pub video_resolution: String,
    pub video_fps: u32,
    pub video_bitrate_mbps: u32,
    pub screenshot_quality: u32,
    pub video_format: String,
    pub audio_format: String,
    pub video_capture_cursor: bool,
    pub skip_unchanged_frames: bool,
    /// One-time v2.41 migration flag so upgrading enables `skip_unchanged_frames` once
    /// while still respecting users who turn it off afterwards.
    pub skip_unchanged_frames_v241_migrated: bool,
    /// Labs: buffers over a minute keep their older video on the drive.
    pub long_buffer_on_drive: bool,
    pub hotkey: String,
    pub auto_clip: bool,
    pub clip_delay: f64,
    pub max_wait: f64,
    pub tray_status_colors: bool,
    pub voice_always_awake: bool,
    pub voice_lite_mode: bool,
    /// Starting in the tray waits to create the window until it is first opened.
    pub lazy_tray_ui: bool,
    /// One-time v2.42 migration flag so upgrading enables `lazy_tray_ui` once
    /// while still respecting users who turn it off afterwards.
    pub lazy_tray_ui_v242_migrated: bool,
    /// Legacy flag kept for config compatibility; subtitles are always available in the editor.
    pub subtitles_lab: bool,
    /// Use the lightweight ~207 MB TinyASR subtitle model instead of Regular (Parakeet, 488 MB).
    pub subtitles_lite_model: bool,
    /// Labs: enable Cohere Transcribe 2.0 Nano as a subtitle model option in the editor.
    pub subtitles_cohere_lab: bool,
    /// Active selection: use Cohere Transcribe 2.0 Nano (int8, ~494 MB) for subtitle generation.
    pub subtitles_cohere_model: bool,
    pub exclude_mic_from_clips: bool,
    pub voice_cancel: bool,
    /// Legacy profiles inherit their clip phrase state once at load time.
    pub voice_screenshot: Option<bool>,
    pub phrases_off: Vec<String>,
    pub custom_clip_phrases: Vec<String>,
    pub custom_screenshot_phrases: Vec<String>,
    pub screenshot_phrases_off: Vec<String>,
    pub hype_phrases: bool,
    pub pause_hotkey: String,
    pub screenshot_hotkey: String,
    #[serde(default)]
    pub recording_hotkey: String,
    pub editor_undo: String,
    pub editor_redo: String,
    pub screenshot_clipboard: bool,
    pub clip_clipboard: bool,
    pub pad_button: Option<PadButton>,
    pub pad_mode: String,

    // sound cue
    pub sound_cue: bool,
    pub sound_volume: u32,
    pub sound_device: String,
    pub sound_name: String,
    pub custom_sound_name: String,
    pub exclude_sound_from_clips: bool,

    // games
    pub game_only: bool,
    pub games: Vec<GameEntry>,
    pub auto_add_games: bool,
    pub ignored_games: Vec<GameEntry>,
    pub ignored_block_apps: Vec<GameEntry>,

    // detection
    #[serde(flatten)]
    pub defaults: DetectionProfile,
    pub detection_profiles: std::sync::Arc<HashMap<String, DetectionProfile>>,
    /// Empty key is the desktop. Never persist which game happened to be open.
    #[serde(skip)]
    pub active_game: String,

    // app
    pub light_mode: bool,
    pub confirm_delete: bool,
    pub setup_done: bool,
    pub start_minimized: bool,
    pub check_updates: bool,
    pub auto_install_updates: bool,

    // library preferences
    // Legacy cleanup_days could be enabled by default. Only honor a new opt-in.
    #[serde(rename = "opt_in_cleanup_days")]
    pub cleanup_days: u32,
    pub cleanup_earliest: i64,
    pub library_sort: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library_game_filter: Option<String>,
    pub library_favorites_only: bool,
    pub library_edited_only: bool,
    pub library_screenshots_only: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            running: true,
            monitor: 1,
            position: "bottom-center".to_string(),
            popup_size: "medium".to_string(),
            popup_seconds: 8,
            listen_mic: true,
            mic_device: String::new(),
            outputs: None,
            mic_clip_volume: 100,
            pc_clip_volume: 100,
            audio_capture_mode: "all".to_string(),
            capture_active_game_audio: true,
            active_game_audio_volume: 100,
            audio_apps: Vec::new(),
            active_game_target: None,
            clip_mode: "video".to_string(),
            audio_clip_length: 30,
            audio_clip_forward: 0,
            audio_clips_folder: String::new(),
            video_monitor: 1,
            video_display_id: String::new(),
            video_resolution: "1080p".to_string(),
            video_fps: 60,
            video_bitrate_mbps: 8,
            screenshot_quality: 8,
            video_format: "h264".to_string(),
            audio_format: "wav".to_string(),
            video_capture_cursor: true,
            skip_unchanged_frames: true,
            skip_unchanged_frames_v241_migrated: true,
            long_buffer_on_drive: false,
            hotkey: "f9".to_string(),
            auto_clip: false,
            clip_delay: 10.0,
            max_wait: 30.0,
            tray_status_colors: true,
            voice_always_awake: false,
            voice_lite_mode: false,
            lazy_tray_ui: true,
            lazy_tray_ui_v242_migrated: true,
            subtitles_lab: true,
            subtitles_lite_model: false,
            subtitles_cohere_lab: false,
            subtitles_cohere_model: false,
            exclude_mic_from_clips: false,
            voice_cancel: false,
            voice_screenshot: None,
            phrases_off: Vec::new(),
            custom_clip_phrases: Vec::new(),
            custom_screenshot_phrases: Vec::new(),
            screenshot_phrases_off: Vec::new(),
            hype_phrases: false,
            pause_hotkey: String::new(),
            screenshot_hotkey: String::new(),
            recording_hotkey: String::new(),
            editor_undo: "ctrl+z".into(),
            editor_redo: "ctrl+y".into(),
            screenshot_clipboard: false,
            clip_clipboard: false,
            quiet_in_games: false,
            block_notice: true,
            pad_button: None,
            pad_mode: "popup".to_string(),
            sound_cue: false,
            sound_volume: 50,
            sound_device: String::new(),
            sound_name: "chime".to_string(),
            custom_sound_name: String::new(),
            exclude_sound_from_clips: false,
            game_only: false,
            games: Vec::new(),
            auto_add_games: true,
            ignored_games: Vec::new(),
            ignored_block_apps: Vec::new(),
            defaults: DetectionProfile::default(),
            detection_profiles: Default::default(),
            active_game: String::new(),
            light_mode: false,
            confirm_delete: true,
            setup_done: false,
            start_minimized: false,
            check_updates: true,
            auto_install_updates: true,
            cleanup_days: 0,
            cleanup_earliest: 0,
            library_sort: "newest".to_string(),
            library_game_filter: None,
            library_favorites_only: false,
            library_edited_only: false,
            library_screenshots_only: false,
        }
    }
}

/// Shared quality levels for both the video encoder and still images.
pub fn quality_preset(mbps: u32) -> u32 {
    if mbps <= 4 {
        2
    } else if mbps <= 11 {
        8
    } else if mbps <= 19 {
        15
    } else {
        25
    }
}

impl Settings {
    pub fn install_on_startup(&self) -> bool {
        self.check_updates && self.auto_install_updates
    }

    pub fn profile(&self, key: Option<&str>) -> &DetectionProfile {
        key.and_then(|k| self.detection_profiles.get(k))
            .unwrap_or(&self.defaults)
    }

    pub fn profile_mut(&mut self, key: Option<&str>) -> &mut DetectionProfile {
        match key {
            None => &mut self.defaults,
            Some(key) => std::sync::Arc::make_mut(&mut self.detection_profiles)
                .entry(key.to_string())
                .or_insert_with(|| DetectionProfile {
                    // Custom triggers are local permissions. New profiles allow every
                    // sound so later changes to Default apply until explicitly muted.
                    triggers: SOUND_KEYS.iter().map(|k| k.to_string()).collect(),
                    sound_detection_enabled: true,
                    ..self.defaults.clone()
                }),
        }
    }

    pub fn detection(&self) -> &DetectionProfile {
        self.profile(Some(&self.active_game))
    }

    /// Default is the master switch for each sound. Keep local choices intact
    /// while disabled globally, including on profiles saved by older versions.
    pub fn triggers_for(&self, key: Option<&str>) -> impl Iterator<Item = &String> + Clone {
        let profile = self.profile(key);
        self.defaults.active_triggers().iter().filter(move |sound| {
            profile.sound_detection_enabled && profile.triggers.contains(sound)
        })
    }

    pub fn active_triggers(&self) -> impl Iterator<Item = &String> + Clone {
        self.triggers_for(Some(&self.active_game))
    }

    pub fn has_active_triggers(&self) -> bool {
        self.active_triggers().next().is_some()
    }

    pub fn select_game(&mut self, game: Option<&str>) {
        self.active_game = game.unwrap_or_default().trim().to_owned();
    }

    pub fn select_game_target(&mut self, target: Option<ActiveGameAudio>) {
        self.active_game_target = target;
    }

    pub fn uses_app_audio_capture(&self) -> bool {
        self.audio_capture_mode == "apps"
    }

    pub fn has_pc_audio_sources(&self) -> bool {
        if self.uses_app_audio_capture() {
            self.capture_active_game_audio || !self.audio_apps.is_empty()
        } else {
            self.outputs.as_ref().is_some_and(|o| !o.is_empty())
        }
    }

    pub fn add_audio_app(&mut self, exe: &str, name: &str) {
        let exe = exe.trim().to_lowercase();
        if exe.is_empty() {
            return;
        }
        let label = name.trim();
        let display = if label.is_empty() {
            Path::new(&exe)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| exe.clone())
        } else {
            label.to_owned()
        };
        if let Some(existing) = self
            .audio_apps
            .iter_mut()
            .find(|a| a.exe.eq_ignore_ascii_case(&exe))
        {
            if !label.is_empty() {
                existing.name = display;
            }
        } else {
            self.audio_apps.push(AudioAppEntry {
                exe,
                name: display,
                volume: 100,
            });
        }
    }

    pub fn remove_audio_app(&mut self, exe: &str) {
        self.audio_apps
            .retain(|a| !a.exe.eq_ignore_ascii_case(exe));
    }

    pub fn set_audio_app_volume(&mut self, exe: &str, volume: u32) {
        if let Some(app) = self
            .audio_apps
            .iter_mut()
            .find(|a| a.exe.eq_ignore_ascii_case(exe))
        {
            app.volume = volume.clamp(0, 200);
        }
    }

    pub fn track_game(&mut self, game: GameEntry) {
        self.ignored_games.retain(|g| g.exe != game.exe);
        if !self.games.iter().any(|g| g.exe == game.exe) {
            self.games.push(game);
        }
    }

    pub fn ignore_game(&mut self, exe: &str) {
        if let Some(i) = self.games.iter().position(|g| g.exe == exe) {
            self.ignored_games.push(self.games.remove(i));
        }
    }

    pub fn ignore_block_app(&mut self, exe: &str, name: &str) {
        let exe = exe.trim().to_lowercase();
        if exe.is_empty() {
            return;
        }
        let label = name.trim();
        let display = if label.is_empty() {
            Path::new(&exe)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| exe.clone())
        } else {
            label.to_owned()
        };
        if let Some(existing) = self
            .ignored_block_apps
            .iter_mut()
            .find(|g| g.exe.eq_ignore_ascii_case(&exe))
        {
            if !label.is_empty() {
                existing.name = display;
            }
        } else {
            self.ignored_block_apps.push(GameEntry { exe, name: display });
        }
    }

    pub fn unignore_block_app(&mut self, exe: &str) {
        self.ignored_block_apps
            .retain(|g| !g.exe.eq_ignore_ascii_case(exe));
    }

    pub fn ignored_block_exes(&self) -> Vec<String> {
        self.ignored_block_apps
            .iter()
            .map(|g| g.exe.clone())
            .collect()
    }

    pub fn use_video_mode(&self) -> bool {
        self.clip_mode == "video"
    }
}

/// Wait times and forward windows are covered by per-clip retention pins.
/// Between triggers we only need the configured lookback.
pub fn required_buffer_secs(s: &Settings) -> f64 {
    s.audio_clip_length as f64
}

impl Settings {
    /// Parse from raw JSON map with migrations and clamping.
    pub fn from_json_value(val: &Value) -> Result<Self, String> {
        let obj = val
            .as_object()
            .ok_or_else(|| "not a settings object".to_string())?;
        let mut s = Settings::default();

        macro_rules! load_bool {
            ($($field:ident),* $(,)?) => {
                $(if let Some(v) = obj.get(stringify!($field)).and_then(Value::as_bool) {
                    s.$field = v;
                })*
            };
        }
        macro_rules! load_str {
            ($($field:ident),* $(,)?) => {
                $(if let Some(v) = obj.get(stringify!($field)).and_then(Value::as_str) {
                    s.$field = v.to_owned();
                })*
            };
        }
        macro_rules! load_str_if {
            ($field:ident, $pred:expr) => {
                if let Some(v) = obj.get(stringify!($field)).and_then(Value::as_str) {
                    if ($pred)(v) {
                        s.$field = v.to_owned();
                    }
                }
            };
        }
        macro_rules! load_u32_f64 {
            ($field:ident, $lo:expr, $hi:expr) => {
                if let Some(v) = obj.get(stringify!($field)).and_then(as_f64_num) {
                    s.$field = (v.round() as i64).clamp($lo as i64, $hi as i64) as u32;
                }
            };
        }

        load_bool!(
            running,
            listen_mic,
            capture_active_game_audio,
            video_capture_cursor,
            long_buffer_on_drive,
            auto_clip,
            tray_status_colors,
            voice_always_awake,
            voice_lite_mode,
            subtitles_lite_model,
            subtitles_cohere_lab,
            subtitles_cohere_model,
            exclude_mic_from_clips,
            voice_cancel,
            hype_phrases,
            screenshot_clipboard,
            clip_clipboard,
            quiet_in_games,
            block_notice,
            sound_cue,
            exclude_sound_from_clips,
            game_only,
            auto_add_games,
            confirm_delete,
            light_mode,
            start_minimized,
            check_updates,
            auto_install_updates,
            library_favorites_only,
            library_edited_only,
            library_screenshots_only,
        );
        load_str!(
            position,
            mic_device,
            audio_clips_folder,
            video_display_id,
            hotkey,
            screenshot_hotkey,
            editor_undo,
            editor_redo,
            pause_hotkey,
            sound_device,
            custom_sound_name,
        );
        load_str_if!(clip_mode, |v| matches!(v, "video" | "audio"));
        load_str_if!(audio_capture_mode, |v| matches!(v, "all" | "apps"));
        load_u32_f64!(mic_clip_volume, 0, 300);
        if s.subtitles_cohere_model && !obj.contains_key("subtitles_cohere_lab") {
            s.subtitles_cohere_lab = true;
        }
        if !s.subtitles_cohere_lab {
            s.subtitles_cohere_model = false;
        }
        load_u32_f64!(pc_clip_volume, 0, 200);
        load_u32_f64!(active_game_audio_volume, 0, 200);
        load_str_if!(video_resolution, |v| VIDEO_RESOLUTIONS.contains(&v));
        load_str_if!(video_format, |v| matches!(v, "h264" | "av1" | "hevc"));
        load_str_if!(audio_format, |v| matches!(v, "m4a" | "flac" | "wav"));
        load_str_if!(pad_mode, |v| matches!(v, "popup" | "always"));
        load_str_if!(popup_size, |v| matches!(
            v,
            "small" | "medium" | "large" | "xlarge"
        ));
        load_str_if!(library_sort, |v| matches!(
            v,
            "newest" | "largest" | "smallest"
        ));

        if let Some(v) = obj.get("monitor").and_then(as_u64_num) {
            s.monitor = (v as usize).max(1);
        }
        if let Some(v) = obj.get("popup_seconds").and_then(as_u64_num) {
            s.popup_seconds = (v as u32).clamp(2, 60);
        }
        if let Some(v) = obj.get("outputs") {
            if v.is_null() {
                s.outputs = None;
            } else if let Some(arr) = v.as_array() {
                s.outputs = Some(
                    arr.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect(),
                );
            }
        }
        // Migration (pre-v1.2.0): old built-in "audio" configs had no video settings yet;
        // default them to "video" on upgrade (users can toggle back to "audio" anytime).
        if !obj.contains_key("video_resolution") && s.clip_mode == "audio" {
            s.clip_mode = "video".to_string();
        }
        load_u32_f64!(audio_clip_length, 5, MAX_LOOKBACK_SECS);
        load_u32_f64!(audio_clip_forward, 0, 60);
        if let Some(v) = obj.get("video_monitor").and_then(as_u64_num) {
            s.video_monitor = (v as usize).max(1);
        }
        if let Some(v) = obj.get("video_fps").and_then(as_u64_num) {
            s.video_fps = snap_video_fps(v);
        }
        load_u32_f64!(video_bitrate_mbps, 2, 30);
        // Older profiles shared one preset. Split it once, keeping the user's choice.
        s.screenshot_quality = quality_preset(
            obj.get("screenshot_quality")
                .and_then(Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .unwrap_or(s.video_bitrate_mbps),
        );
        let migrated_skip = obj
            .get("skip_unchanged_frames_v241_migrated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if migrated_skip {
            load_bool!(skip_unchanged_frames);
        } else {
            s.skip_unchanged_frames = true;
        }
        s.skip_unchanged_frames_v241_migrated = true;
        let migrated_lazy_tray = obj
            .get("lazy_tray_ui_v242_migrated")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if migrated_lazy_tray {
            load_bool!(lazy_tray_ui);
        } else {
            s.lazy_tray_ui = true;
        }
        s.lazy_tray_ui_v242_migrated = true;
        if let Some(v) = obj.get("clip_delay").and_then(as_f64_num) {
            s.clip_delay = v.clamp(0.0, 60.0);
        }
        if let Some(v) = obj.get("max_wait").and_then(as_f64_num) {
            s.max_wait = v.clamp(0.0, 180.0);
        }
        if let Some(v) = obj.get("voice_screenshot").and_then(Value::as_bool) {
            s.voice_screenshot = Some(v);
        }
        // Older versions stored prompt-only phrases separately.
        let mut seen: HashSet<String> =
            ALL_VOICE_PHRASES.iter().map(|p| (*p).to_string()).collect();
        for key in ["custom_clip_phrases", "custom_hype_phrases"] {
            if let Some(arr) = obj.get(key).and_then(Value::as_array) {
                for phrase in arr.iter().filter_map(Value::as_str).map(clean_phrase) {
                    if !phrase.is_empty() && seen.insert(phrase.clone()) {
                        s.custom_clip_phrases.push(phrase);
                    }
                }
            }
        }
        seen.insert(SCREENSHOT_PHRASE.into());
        seen.insert("screen shot this".into());
        if let Some(arr) = obj
            .get("custom_screenshot_phrases")
            .and_then(Value::as_array)
        {
            for phrase in arr.iter().filter_map(Value::as_str).map(clean_phrase) {
                if !phrase.is_empty() && seen.insert(phrase.clone()) {
                    s.custom_screenshot_phrases.push(phrase);
                }
            }
        }
        if let Some(arr) = obj.get("screenshot_phrases_off").and_then(Value::as_array) {
            let off: HashSet<_> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(clean_phrase)
                .collect();
            s.screenshot_phrases_off = std::iter::once(SCREENSHOT_PHRASE)
                .chain(s.custom_screenshot_phrases.iter().map(String::as_str))
                .filter(|p| off.contains(*p))
                .map(str::to_owned)
                .collect();
        }
        if let Some(arr) = obj.get("phrases_off").and_then(Value::as_array) {
            let off_set: HashSet<String> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(clean_phrase)
                .collect();
            let mut known: Vec<String> =
                ALL_VOICE_PHRASES.iter().map(|p| (*p).to_string()).collect();
            known.extend(s.custom_clip_phrases.iter().cloned());
            s.phrases_off = known.into_iter().filter(|p| off_set.contains(p)).collect();
        }
        s.voice_screenshot = Some(super::voice::screenshot_enabled(&s));
        if let Some(value) = obj.get("recording_hotkey").and_then(Value::as_str) {
            if let Some(combo) = super::hotkey::parse_hotkey(value) {
                if ![
                    &s.hotkey,
                    &s.pause_hotkey,
                    &s.screenshot_hotkey,
                    &s.editor_undo,
                    &s.editor_redo,
                ]
                .iter()
                .any(|other| super::hotkey::parse_hotkey(other).as_ref() == Some(&combo))
                {
                    s.recording_hotkey = value.to_owned();
                }
            }
        }
        // Preserve existing global bindings if an older profile already used Ctrl+Z or Ctrl+Y.
        for binding in [&mut s.editor_undo, &mut s.editor_redo] {
            if let Some(key) = super::hotkey::parse_hotkey(binding) {
                if [&s.hotkey, &s.pause_hotkey, &s.screenshot_hotkey]
                    .iter()
                    .any(|global| super::hotkey::parse_hotkey(global).as_ref() == Some(&key))
                {
                    binding.clear();
                }
            }
        }
        if let Some(pad) = obj.get("pad_button").and_then(Value::as_object) {
            if let Some(id) = pad.get("id").and_then(Value::as_str) {
                let btn = match pad.get("button") {
                    Some(Value::String(st)) => Some(st.clone()),
                    Some(Value::Number(n)) => Some(n.to_string()),
                    _ => None,
                };
                if let Some(button) = btn {
                    let name = pad
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    s.pad_button = Some(PadButton {
                        id: id.to_string(),
                        name,
                        button,
                    });
                }
            }
        }
        load_u32_f64!(sound_volume, 0, 100);
        if let Some(v) = obj.get("sound_name").and_then(Value::as_str) {
            if CUE_NAMES.contains(&v) || (v == "custom" && !s.custom_sound_name.is_empty()) {
                s.sound_name = v.to_string();
            }
        }
        if let Some(v) = obj.get("games") {
            s.games = clean_games_value(v);
        }
        if let Some(v) = obj.get("ignored_games") {
            // Legacy lists contained only executable names.
            s.ignored_games = clean_games_value(v);
            s.games
                .retain(|g| !s.ignored_games.iter().any(|ig| ig.exe == g.exe));
        }
        if let Some(v) = obj.get("ignored_block_apps") {
            s.ignored_block_apps = clean_games_value(v);
        }
        if let Some(v) = obj.get("audio_apps") {
            s.audio_apps = clean_audio_apps_value(v);
        }
        s.defaults = DetectionProfile::parse(obj);
        if let Some(profiles) = obj.get("detection_profiles").and_then(Value::as_object) {
            for (name, profile) in profiles {
                if let Some(data) = profile.as_object() {
                    std::sync::Arc::make_mut(&mut s.detection_profiles)
                        .insert(name.trim().to_owned(), DetectionProfile::parse(data));
                }
            }
        }
        // Migration: existing settings without setup_done count as already set up
        s.setup_done = obj
            .get("setup_done")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if let Some(days) = obj.get("opt_in_cleanup_days") {
            s.cleanup_days = match days.as_u64() {
                Some(v @ (7 | 14 | 30)) => v as u32,
                _ => 0,
            };
        }
        if s.cleanup_days != 0 {
            s.cleanup_earliest = obj
                .get("cleanup_earliest")
                .and_then(Value::as_i64)
                .unwrap_or(0);
        }
        if let Some(v) = obj.get("library_game_filter").and_then(Value::as_str) {
            s.library_game_filter = Some(v.trim().to_string());
        }

        Ok(s)
    }

    pub fn to_json_pretty(&self) -> Result<String, serde_json::Error> {
        // Older versions expect {} instead of null
        let mut val = serde_json::to_value(self)?;
        if let Some(obj) = val.as_object_mut() {
            if self.pad_button.is_none() {
                obj.insert("pad_button".to_string(), serde_json::json!({}));
            }
        }
        serde_json::to_string_pretty(&val)
    }
}

fn as_f64_num(v: &Value) -> Option<f64> {
    if v.is_boolean() {
        return None;
    }
    v.as_f64()
}

fn as_u64_num(v: &Value) -> Option<u64> {
    if v.is_boolean() {
        return None;
    }
    v.as_u64().or_else(|| v.as_f64().map(|f| f.max(0.0) as u64))
}

pub fn clean_games(games: &[GameEntry]) -> Vec<GameEntry> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for g in games {
        let trimmed = g.exe.trim();
        if trimmed.is_empty() {
            continue;
        }
        let exe = Path::new(trimmed)
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_else(|| trimmed.to_lowercase());
        if exe.is_empty() || !seen.insert(exe.clone()) {
            continue;
        }
        let name = if g.name.trim().is_empty() {
            Path::new(&exe)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| exe.clone())
        } else {
            g.name.clone()
        };
        out.push(GameEntry { exe, name });
    }
    out
}

pub fn clean_games_value(val: &Value) -> Vec<GameEntry> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut raw = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str() {
            raw.push(GameEntry {
                exe: s.to_string(),
                name: String::new(),
            });
        } else if let Some(obj) = item.as_object() {
            if let Some(exe) = obj.get("exe").and_then(Value::as_str) {
                let name = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                raw.push(GameEntry {
                    exe: exe.to_string(),
                    name,
                });
            }
        }
    }
    clean_games(&raw)
}

pub fn clean_audio_apps_value(val: &Value) -> Vec<AudioAppEntry> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(raw_exe) = obj.get("exe").and_then(Value::as_str) else {
            continue;
        };
        let exe = raw_exe.trim().to_lowercase();
        if exe.is_empty() || !seen.insert(exe.clone()) {
            continue;
        }
        let raw_name = obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let name = if raw_name.is_empty() {
            Path::new(&exe)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| exe.clone())
        } else {
            raw_name.to_owned()
        };
        let volume = obj
            .get("volume")
            .and_then(as_f64_num)
            .map(|v| (v.round() as i64).clamp(0, 200) as u32)
            .unwrap_or(100);
        out.push(AudioAppEntry { exe, name, volume });
    }
    out
}

/// Load settings from `%APPDATA%\Clip it!`, and never from any other folder.
/// Returns `(settings, loaded_existing)` where `loaded_existing == false` means first run.
pub fn load() -> (Settings, bool) {
    load_in(&version::data_dir())
}

/// Backup and antivirus programs can hold a file for a moment at startup.
fn read_settled(path: &Path) -> std::io::Result<String> {
    for _ in 0..10 {
        match fs::read_to_string(path) {
            Err(e)
                if !matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData
                ) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            other => return other,
        }
    }
    fs::read_to_string(path)
}

pub fn load_in(data_dir: &Path) -> (Settings, bool) {
    let _ = fs::create_dir_all(data_dir);
    let settings_path = data_dir.join("settings.json");
    let backup_path = data_dir.join("settings.backup.json");
    let bad_path = data_dir.join("settings.bad.json");

    let mut unread = false;
    for path in [settings_path.clone(), backup_path.clone()] {
        let raw = match read_settled(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                log::warn!("Couldn't read {}: {}", path.display(), e);
                unread |= path == settings_path;
                continue;
            }
        };
        let parsed: Result<Settings, String> = serde_json::from_str::<Value>(&raw)
            .map_err(|e| e.to_string())
            .and_then(|v| Settings::from_json_value(&v));
        match parsed {
            Ok(settings) => {
                if path == backup_path {
                    log::warn!("Settings restored from the backup");
                }
                if path != settings_path {
                    // Never replace a file that only couldn't be opened. It is newer than the backup.
                    if !unread {
                        let _ = save_to(&settings, data_dir);
                    }
                } else if let Ok(bytes) = fs::read(&path) {
                    let _ = fs::write(&backup_path, bytes);
                }
                return (settings, true);
            }
            Err(e) => {
                log::warn!("Couldn't parse {}: {}", path.display(), e);
                if path == settings_path {
                    let _ = fs::rename(&path, &bad_path);
                }
            }
        }
    }
    (
        Settings {
            voice_screenshot: Some(false),
            ..Settings::default()
        },
        false,
    )
}

pub fn save(settings: &Settings) -> std::io::Result<()> {
    save_to(settings, &version::data_dir())
}

pub fn save_to(settings: &Settings, data_dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(data_dir)?;
    let path = data_dir.join("settings.json");
    let tmp = data_dir.join("settings.tmp");
    let text = settings
        .to_json_pretty()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    fs::write(&tmp, text)?;
    super::winutil::replace_file_atomic(&tmp, &path)?;
    Ok(())
}

/// `'bottom-center' -> ("bottom", "center")`; `'center' -> ("middle", "center")`.
pub fn split_position(pos: &str) -> (&str, &str) {
    if pos == "center" {
        return ("middle", "center");
    }
    match pos.split_once('-') {
        Some((v, h)) => (v, if h.is_empty() { "center" } else { h }),
        None => (pos, "center"),
    }
}

/// `'ctrl+alt+p' -> "Ctrl + Alt + P"`, `'shift+f7' -> "Shift + F7"`, `'' -> "Not set"`.
pub fn hotkey_label(hk: &str) -> String {
    let parts = super::hotkey::hotkey_parts(hk);
    if parts.is_empty() {
        return "Not set".to_owned();
    }
    parts
        .iter()
        .map(|p| match p.as_str() {
            "num plus" => "Num +".to_string(),
            "ctrl" | "control" => "Ctrl".to_string(),
            "alt" => "Alt".to_string(),
            "shift" => "Shift".to_string(),
            "windows" | "win" | "meta" | "cmd" => "Win".to_string(),
            "esc" | "escape" => "Esc".to_string(),
            "space" => "Space".to_string(),
            "enter" | "return" => "Enter".to_string(),
            "tab" => "Tab".to_string(),
            low if low.len() <= 3 => low.to_uppercase(),
            low => {
                let mut chars = low.chars();
                match chars.next() {
                    Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

pub fn default_audio_clips_folder() -> PathBuf {
    if version::PREVIEW || version::LOCAL_TEST {
        return version::data_dir().join("Clips");
    }
    if let Some(user) = directories::UserDirs::new() {
        if let Some(docs) = user.document_dir() {
            return docs.join("Clip it! Clips");
        }
        return user.home_dir().join("Documents").join("Clip it! Clips");
    }
    PathBuf::from("Clip it! Clips")
}

pub fn screenshots_folder(settings: &Settings) -> PathBuf {
    audio_clips_folder(settings).join("Screenshots")
}

pub fn audio_clips_folder(settings: &Settings) -> PathBuf {
    let custom = settings.audio_clips_folder.trim();
    if custom.is_empty() {
        default_audio_clips_folder()
    } else {
        PathBuf::from(custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn locked_settings_are_never_replaced_by_the_backup() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut s = Settings {
            popup_seconds: 7,
            ..Settings::default()
        };
        save_to(&s, dir.path()).unwrap();
        assert!(load_in(dir.path()).1); // writes the backup
        s.popup_seconds = 9;
        save_to(&s, dir.path()).unwrap();

        // Held for good: use the backup, leave the newer file alone.
        let lock = |p: &Path| {
            fs::OpenOptions::new()
                .read(true)
                .share_mode(4)
                .open(p)
                .unwrap()
        };
        let held = lock(&path);
        assert_eq!(load_in(dir.path()).0.popup_seconds, 7);
        drop(held);
        assert_eq!(load_in(dir.path()).0.popup_seconds, 9);

        // Held for a moment: wait for it.
        let held = lock(&path);
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(250));
            drop(held)
        });
        assert_eq!(load_in(dir.path()).0.popup_seconds, 9);
        release.join().unwrap();
    }

    #[test]
    fn settings_from_other_folders_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("laugh_clipper_settings.json"),
            r#"{"audio_clips_folder":"C:\\\\planted"}"#,
        )
        .unwrap();
        let (settings, existed) = load_in(dir.path());
        assert!(!existed && settings.audio_clips_folder.is_empty());
    }

    #[test]
    fn theme_and_delete_preferences_survive_restart() {
        let old = Settings::from_json_value(&serde_json::json!({})).unwrap();
        assert!(old.confirm_delete && !old.light_mode);
        let dir = tempdir().unwrap();
        let settings = Settings {
            confirm_delete: false,
            light_mode: true,
            ..old
        };
        save_to(&settings, dir.path()).unwrap();
        let (loaded, _) = load_in(dir.path());
        assert!(!loaded.confirm_delete && loaded.light_mode);
    }

    #[test]
    fn startup_update_defaults_and_opt_out_survive_reload() {
        let legacy = Settings::from_json_value(&serde_json::json!({})).unwrap();
        assert!(legacy.install_on_startup());
        let disabled =
            Settings::from_json_value(&serde_json::json!({"check_updates":false})).unwrap();
        assert!(!disabled.install_on_startup());
        let mut s = legacy;
        s.auto_install_updates = false;
        let saved = serde_json::from_str(&s.to_json_pretty().unwrap()).unwrap();
        let loaded = Settings::from_json_value(&saved).unwrap();
        assert!(loaded.check_updates && !loaded.install_on_startup());
    }

    #[test]
    fn custom_sound_selection_survives_restart() {
        let mut s = Settings::default();
        s.sound_name = "custom".into();
        s.custom_sound_name = "soft chime.mp3".into();
        let loaded = Settings::from_json_value(&serde_json::to_value(s).unwrap()).unwrap();
        assert_eq!(loaded.sound_name, "custom");
        assert_eq!(loaded.custom_sound_name, "soft chime.mp3");
    }

    #[test]
    fn detection_overrides_roundtrip_and_follow_game_changes() {
        let dir = tempdir().unwrap();
        let mut s = Settings::from_json_value(&serde_json::json!({
            "threshold": 0.38, "triggers": ["laughter", "cheering"]
        }))
        .unwrap();
        assert!(s.active_triggers().eq(["laughter", "cheering"]));
        s.profile_mut(Some("")).sound_detection_enabled = false;
        assert!(!s.has_active_triggers());
        s.select_game(Some("Roblox"));
        assert_eq!(s.detection().threshold, 0.38);
        s.profile_mut(Some("Roblox")).triggers = vec!["screaming".into()];
        s.profile_mut(Some("Roblox"))
            .sound_levels
            .insert("screaming".into(), 0.55);
        s.profile_mut(Some("Roblox")).cooldown = 4.0;
        s.defaults.threshold = 0.61;
        save_to(&s, dir.path()).unwrap();
        let (mut loaded, ok) = load_in(dir.path());
        assert!(ok);
        assert!(!loaded.has_active_triggers());
        assert!(loaded.active_game.is_empty());
        loaded.select_game(Some("Roblox"));
        assert!(!loaded.has_active_triggers());
        loaded.defaults.triggers.push("screaming".into());
        assert!(loaded.active_triggers().eq(["screaming"]));
        loaded.defaults.triggers.pop();
        assert_eq!(loaded.detection().sound_level("screaming"), 0.55);
        assert_eq!(loaded.detection().cooldown, 4.0);
        loaded.select_game(Some("Fortnite"));
        assert_eq!(loaded.detection().threshold, 0.61);
        assert!(loaded.active_triggers().eq(["laughter", "cheering"]));
        loaded.select_game(None);
        assert!(!loaded.has_active_triggers());
    }

    #[test]
    fn default_sound_detection_off_overrides_all_profiles() {
        let mut s = Settings::default();
        s.defaults.triggers = vec!["laughter".into(), "cheering".into()];
        s.profile_mut(Some("")).sound_detection_enabled = true;
        s.profile_mut(Some("")).triggers = vec!["laughter".into()];
        s.profile_mut(Some("Roblox")).sound_detection_enabled = true;
        s.profile_mut(Some("Roblox")).triggers = vec!["laughter".into(), "screaming".into()];

        s.defaults.sound_detection_enabled = false;
        s.select_game(None);
        assert!(!s.has_active_triggers());
        s.select_game(Some("Roblox"));
        assert!(!s.has_active_triggers());
        s.select_game(Some("Fortnite"));
        assert!(!s.has_active_triggers());

        s.defaults.sound_detection_enabled = true;
        s.select_game(Some("Roblox"));
        assert!(s.active_triggers().eq(["laughter"]));
        s.select_game(None);
        assert!(s.active_triggers().eq(["laughter"]));
    }

    #[test]
    fn global_mutes_preserve_local_choices_across_restart() {
        let mut s = Settings::default();
        s.profile_mut(Some("")).sound_detection_enabled = false;
        s.profile_mut(Some("Roblox")).cooldown = 5.0;
        s.defaults.triggers.push("cheering".into());
        s.profile_mut(Some("Fortnite"))
            .triggers
            .retain(|t| t != "cheering");
        assert!(s.triggers_for(Some("Roblox")).eq(["laughter", "cheering"]));
        s.defaults.triggers.retain(|t| t != "cheering");
        assert!(s.triggers_for(Some("Roblox")).eq(["laughter"]));
        let mut s = Settings::from_json_value(&serde_json::to_value(&s).unwrap()).unwrap();
        s.defaults.triggers.push("cheering".into());
        assert!(s.triggers_for(Some("Roblox")).eq(["laughter", "cheering"]));
        assert!(s.triggers_for(Some("Fortnite")).eq(["laughter"]));
        assert!(s.triggers_for(Some("")).next().is_none());
        assert!(s
            .triggers_for(Some("New game"))
            .eq(["laughter", "cheering"]));
    }

    #[test]
    fn forgotten_apps_stay_hidden_and_restore_with_their_profile() {
        let mut s = Settings::from_json_value(&serde_json::json!({
            "games": [{"exe":"RobloxPlayerBeta.exe","name":"Roblox"}],
            "ignored_games": ["Chrome.exe"], "seen_games": ["PowerPoint", "Chrome"],
            "detection_profiles": {"Roblox": {"cooldown": 6.0}, "Chrome": {"cooldown": 7.0}}
        }))
        .unwrap();
        assert_eq!(s.games.len(), 1);
        assert_eq!(s.ignored_games[0].exe, "chrome.exe");
        s.ignore_game("robloxplayerbeta.exe");
        let mut s = Settings::from_json_value(&serde_json::to_value(&s).unwrap()).unwrap();
        assert!(s.games.is_empty());
        s.track_game(s.ignored_games[1].clone());
        assert_eq!(s.ignored_games.len(), 1);
        assert_eq!(s.games[0].name, "Roblox");
        assert_eq!(s.profile(Some("Roblox")).cooldown, 6.0);
    }

    #[test]
    fn test_split_position_and_hotkey_label() {
        assert_eq!(split_position("bottom-center"), ("bottom", "center"));
        assert_eq!(split_position("center"), ("middle", "center"));
        assert_eq!(split_position("top-right"), ("top", "right"));
        assert_eq!(hotkey_label("shift+f7"), "Shift + F7");
        assert_eq!(hotkey_label("ctrl+alt+p"), "Ctrl + Alt + P");
        assert_eq!(hotkey_label("windows+space"), "Win + Space");
        assert_eq!(hotkey_label("ctrl+num +"), "Ctrl + Num +");
        assert_eq!(hotkey_label(""), "Not set");
    }

    #[test]
    fn setup_shows_until_finished_and_never_again() {
        let dir = tempdir().unwrap();
        let (mut s, existed) = load_in(dir.path());
        assert!(!existed && !s.setup_done, "a new install starts with setup");
        save_to(&s, dir.path()).unwrap();
        assert!(
            !load_in(dir.path()).0.setup_done,
            "closing setup early brings it back"
        );

        s.setup_done = true;
        save_to(&s, dir.path()).unwrap();
        for _ in 0..2 {
            let (s, existed) = load_in(dir.path());
            assert!(existed && s.setup_done);
        }
        // A damaged file falls back to the backup, which remembers it too.
        fs::write(dir.path().join("settings.json"), "{ broken").unwrap();
        let (s, existed) = load_in(dir.path());
        assert!(existed && s.setup_done);
    }

    #[test]
    fn test_clean_games_dedup_and_migrate() {
        let dir = tempdir().unwrap();
        let json = serde_json::json!({
            "hits_needed": 3,
            "games": ["C:\\Games\\RocketLeague.exe", {"exe": "rocketleague.exe", "name": "RL"}],
            "audio_clip_length": 999,
            "sound_volume": -5,
            "pad_button": {}
        });
        fs::write(dir.path().join("settings.json"), json.to_string()).unwrap();
        let (s, existed) = load_in(dir.path());
        assert!(existed);
        assert!((s.defaults.min_laugh - 1.5).abs() < 1e-6);
        assert!(s.setup_done);
        assert_eq!(s.audio_clip_length, MAX_LOOKBACK_SECS);
        assert_eq!(s.sound_volume, 0);
        assert_eq!(s.games.len(), 1);
        assert_eq!(s.games[0].exe, "rocketleague.exe");
        assert!(s.pad_button.is_none());
    }

    #[test]
    fn test_corrupt_settings_recovers_from_backup() {
        let dir = tempdir().unwrap();
        let mut good = Settings::default();
        good.hotkey = "f9".to_string();
        fs::write(
            dir.path().join("settings.backup.json"),
            good.to_json_pretty().unwrap(),
        )
        .unwrap();
        fs::write(dir.path().join("settings.json"), "{not valid json").unwrap();

        let (loaded, existed) = load_in(dir.path());
        assert!(existed);
        assert_eq!(loaded.hotkey, "f9");
        assert!(dir.path().join("settings.bad.json").exists());
    }

    #[test]
    fn inherited_screenshot_voice_is_independent_after_loading() {
        for enabled in [false, true] {
            let mut s =
                Settings::from_json_value(&serde_json::json!({"hype_phrases": enabled})).unwrap();
            s.hype_phrases = !enabled;
            assert_eq!(crate::core::voice::screenshot_enabled(&s), enabled);
        }
    }

    #[test]
    fn tray_status_colors_are_on_by_default_and_can_stay_off() {
        let mut settings = Settings::from_json_value(&serde_json::json!({})).unwrap();
        assert!(settings.tray_status_colors);
        settings.tray_status_colors = false;
        let saved = serde_json::to_value(settings).unwrap();
        assert!(
            !Settings::from_json_value(&saved)
                .unwrap()
                .tray_status_colors
        );
    }

    #[test]
    fn retired_experimental_voice_setting_is_ignored_and_dropped() {
        // v2.26 to v2.29 stored this Labs switch. VoxNexus is now the standard voice.
        for (lite, vox) in [(false, true), (false, false), (true, false)] {
            let data = serde_json::json!({"voice_voxnexus": vox, "voice_lite_mode": lite});
            let s = Settings::from_json_value(&data).unwrap();
            assert_eq!(s.voice_lite_mode, lite);
            assert!(serde_json::to_value(&s)
                .unwrap()
                .get("voice_voxnexus")
                .is_none());
        }
    }

    #[test]
    fn test_clip_forward_and_custom_phrases_roundtrip() {
        let dir = tempdir().unwrap();
        let mut s = Settings::default();
        assert!(!s.voice_always_awake);
        assert!(!s.exclude_mic_from_clips);
        assert!(!s.voice_lite_mode);
        assert!(
            !Settings::from_json_value(&serde_json::json!({}))
                .unwrap()
                .voice_always_awake
        );
        assert!(
            !Settings::from_json_value(&serde_json::json!({}))
                .unwrap()
                .exclude_mic_from_clips
        );
        assert!(
            !Settings::from_json_value(&serde_json::json!({}))
                .unwrap()
                .voice_lite_mode
        );
        s.voice_always_awake = true;
        s.voice_lite_mode = true;
        s.exclude_mic_from_clips = true;
        s.audio_clip_length = 360;
        s.audio_clip_forward = 15;
        s.defaults.triggers.clear();
        s.hype_phrases = true;
        s.voice_screenshot = Some(false);
        s.custom_screenshot_phrases = vec!["snap it".into(), "cheese".into()];
        s.screenshot_phrases_off = vec![SCREENSHOT_PHRASE.into(), "cheese".into()];
        s.custom_clip_phrases = vec!["save that".to_string(), "insane".to_string()];
        s.phrases_off = vec!["clip it".to_string(), "insane".to_string()];
        s.sound_name = "sparkle".to_string();
        save_to(&s, dir.path()).unwrap();

        let (loaded, existed) = load_in(dir.path());
        assert!(existed);
        assert_eq!(loaded.audio_clip_length, 360);
        assert_eq!(loaded.audio_clip_forward, 15);
        assert!(loaded.defaults.triggers.is_empty());
        assert!(loaded.voice_always_awake);
        assert!(loaded.voice_lite_mode);
        assert!(loaded.exclude_mic_from_clips);
        assert!(loaded.hype_phrases);
        assert_eq!(loaded.voice_screenshot, Some(false));
        assert_eq!(
            loaded.custom_screenshot_phrases,
            s.custom_screenshot_phrases
        );
        assert_eq!(loaded.screenshot_phrases_off, s.screenshot_phrases_off);
        assert_eq!(loaded.custom_clip_phrases, s.custom_clip_phrases);
        assert_eq!(loaded.phrases_off, s.phrases_off);
        assert_eq!(loaded.sound_name, "sparkle");
    }

    #[test]
    fn migrate_legacy_phrases() {
        let s = Settings::from_json_value(&serde_json::json!({
            "custom_clip_phrases": ["save that"],
            "custom_hype_phrases": ["insane", "save that", "oh my god"],
            "phrases_off": ["insane", "no way"]
        }))
        .unwrap();
        assert_eq!(s.custom_clip_phrases, ["save that", "insane", "oh my god"]);
        assert_eq!(s.phrases_off, ["insane"]);
    }

    #[test]
    fn test_video_settings_default_and_roundtrip() {
        let dir = tempdir().unwrap();
        let def = Settings::default();
        assert_eq!(def.clip_mode, "video");
        let migrated = Settings::from_json_value(
            &serde_json::json!({"clip_mode":"legacy", "audio_clip_length":45}),
        )
        .unwrap();
        assert!(migrated.use_video_mode());
        assert_eq!(migrated.audio_clip_length, 45);
        assert!(def.use_video_mode());
        assert_eq!(def.video_resolution, "1080p");
        assert_eq!(def.video_fps, 60);
        assert_eq!(def.video_bitrate_mbps, 8);
        assert_eq!(def.video_format, "h264");
        assert_eq!(def.audio_format, "wav");
        assert!(def.video_capture_cursor);
        assert!(def.skip_unchanged_frames && !def.long_buffer_on_drive);
        assert!(migrated.skip_unchanged_frames && migrated.skip_unchanged_frames_v241_migrated);
        // Pre-v2.41 profiles with skip_unchanged_frames=false migrate once to true.
        let pre_v241_off =
            Settings::from_json_value(&serde_json::json!({"skip_unchanged_frames": false}))
                .unwrap();
        assert!(
            pre_v241_off.skip_unchanged_frames && pre_v241_off.skip_unchanged_frames_v241_migrated
        );
        // Turning it off after v2.41 stays off.
        let post_v241_off = Settings::from_json_value(&serde_json::json!({
            "skip_unchanged_frames": false,
            "skip_unchanged_frames_v241_migrated": true
        }))
        .unwrap();
        assert!(!post_v241_off.skip_unchanged_frames);
        assert!(def.lazy_tray_ui && def.lazy_tray_ui_v242_migrated);
        assert!(migrated.lazy_tray_ui && migrated.lazy_tray_ui_v242_migrated);
        // Pre-v2.42 profiles with lazy_tray_ui=false migrate once to true.
        let pre_v242_lazy_off =
            Settings::from_json_value(&serde_json::json!({"lazy_tray_ui": false})).unwrap();
        assert!(pre_v242_lazy_off.lazy_tray_ui && pre_v242_lazy_off.lazy_tray_ui_v242_migrated);
        // Turning it off after v2.42 stays off.
        let post_v242_lazy_off = Settings::from_json_value(&serde_json::json!({
            "lazy_tray_ui": false,
            "lazy_tray_ui_v242_migrated": true
        }))
        .unwrap();
        assert!(!post_v242_lazy_off.lazy_tray_ui);
        assert!(def.subtitles_lab && migrated.subtitles_lab);
        // Legacy new_look/look_card keys in older settings files are ignored cleanly.
        assert!(Settings::from_json_value(
            &serde_json::json!({"new_look": false, "look_card": true})
        )
        .is_ok());

        let mut s = def;
        s.video_monitor = 2;
        s.video_resolution = "720p".into();
        s.video_fps = 30;
        s.video_bitrate_mbps = 15;
        s.video_format = "av1".into();
        s.audio_format = "m4a".into();
        s.video_capture_cursor = false;
        s.skip_unchanged_frames = false;
        s.long_buffer_on_drive = true;
        s.lazy_tray_ui = false;
        save_to(&s, dir.path()).unwrap();

        let (loaded, existed) = load_in(dir.path());
        assert!(existed);
        assert_eq!(loaded.clip_mode, "video");
        assert_eq!(loaded.video_monitor, 2);
        assert_eq!(loaded.video_resolution, "720p");
        assert_eq!(loaded.video_fps, 30);
        assert_eq!(loaded.video_bitrate_mbps, 15);
        assert_eq!(loaded.video_format, "av1");
        assert_eq!(loaded.audio_format, "m4a");
        assert!(!loaded.video_capture_cursor);
        assert!(!loaded.skip_unchanged_frames && loaded.long_buffer_on_drive);
        assert!(!loaded.lazy_tray_ui && loaded.lazy_tray_ui_v242_migrated);

        for (saved, want) in [(24, 30), (59, 60), (144, 120), (240, 240), (999, 360)] {
            let s = Settings::from_json_value(&serde_json::json!({ "video_fps": saved })).unwrap();
            assert_eq!(s.video_fps, want);
        }
        assert_eq!(video_fps_choices(60), [30, 60]);
        assert_eq!(video_fps_choices(144), [30, 60, 120]);
        assert_eq!(video_fps_choices(119), [30, 60, 120]);
        assert_eq!(video_fps_choices(239), [30, 60, 120, 240]);
        assert_eq!(video_fps_choices(360), [30, 60, 120, 240, 360]);
        assert_eq!(capture_fps(240, 60), 60);
        assert_eq!(capture_fps(240, 165), 120);
        assert_eq!(capture_fps(30, 240), 30);

        let bogus = Settings::from_json_value(&serde_json::json!({
            "video_format": "bogus",
            "audio_format": "bogus"
        }))
        .unwrap();
        assert_eq!(bogus.video_format, "h264");
        assert_eq!(bogus.audio_format, "wav");
    }

    #[test]
    fn test_video_resolution_choices_and_persistence() {
        assert_eq!(
            VIDEO_RESOLUTIONS,
            ["360p", "480p", "720p", "1080p", "1440p", "2160p", "native"]
        );
        assert_eq!(Settings::default().video_resolution, "1080p");
        assert_eq!(
            Settings::from_json_value(&serde_json::json!({}))
                .unwrap()
                .video_resolution,
            "1080p"
        );

        let dir = tempdir().unwrap();
        for &res in &VIDEO_RESOLUTIONS {
            let mut s = Settings::default();
            s.video_resolution = res.to_string();
            save_to(&s, dir.path()).unwrap();

            let (loaded, existed) = load_in(dir.path());
            assert!(existed);
            assert_eq!(loaded.video_resolution, res);
        }

        for invalid in ["", "240p", "4k", "1080P", "Native", "bogus"] {
            let parsed = Settings::from_json_value(&serde_json::json!({
                "video_resolution": invalid
            }))
            .unwrap();
            assert_eq!(
                parsed.video_resolution, "1080p",
                "invalid preset {invalid:?}"
            );
        }

        let audio_with_new_res = Settings::from_json_value(&serde_json::json!({
            "clip_mode": "audio",
            "video_resolution": "1440p"
        }))
        .unwrap();
        assert_eq!(audio_with_new_res.clip_mode, "audio");
        assert_eq!(audio_with_new_res.video_resolution, "1440p");
    }

    #[test]
    fn cleanup_requires_a_new_opt_in_after_upgrade() {
        let dir = tempdir().unwrap();
        for days in [0, 7, 14, 30] {
            let legacy = serde_json::json!({
                "cleanup_days": days, "cleanup_earliest": 123, "setup_done": true
            });
            fs::write(dir.path().join("settings.json"), legacy.to_string()).unwrap();
            let (mut settings, found) = load_in(dir.path());
            assert!(found && settings.setup_done);
            assert_eq!((settings.cleanup_days, settings.cleanup_earliest), (0, 0));
            settings.cleanup_days = days;
            save_to(&settings, dir.path()).unwrap();
            let (reloaded, found) = load_in(dir.path());
            assert!(found);
            assert_eq!(reloaded.cleanup_days, days);
        }
    }

    #[test]
    fn test_library_preferences_roundtrip() {
        let dir = tempdir().unwrap();
        let mut s = Settings::default();
        assert_eq!(s.cleanup_days, 0);
        assert_eq!(s.library_sort, "newest");
        assert_eq!(s.library_game_filter, None);
        assert!(!s.library_favorites_only);
        assert!(!s.library_edited_only);
        assert!(!s.library_screenshots_only);

        s.library_sort = "largest".into();
        s.library_game_filter = Some(String::new()); // Desktop
        s.library_favorites_only = true;
        s.library_edited_only = true;
        save_to(&s, dir.path()).unwrap();

        let (loaded, existed) = load_in(dir.path());
        assert!(existed);
        assert_eq!(loaded.cleanup_days, 0);
        assert_eq!(loaded.library_sort, "largest");
        assert_eq!(loaded.library_game_filter.as_deref(), Some(""));
        assert!(loaded.library_favorites_only);
        assert!(loaded.library_edited_only);
        s.library_edited_only = false;
        s.library_screenshots_only = true;
        save_to(&s, dir.path()).unwrap();
        assert!(load_in(dir.path()).0.library_screenshots_only);

        let fallback = Settings::from_json_value(&serde_json::json!({
            "library_sort": "bogus",
            "library_game_filter": "Roblox"
        }))
        .unwrap();
        assert_eq!(fallback.library_sort, "newest");
        assert_eq!(fallback.library_game_filter.as_deref(), Some("Roblox"));
    }

    #[test]
    fn screenshot_quality_migrates_then_stays_independent() {
        let mut settings = Settings::from_json_value(&serde_json::json!({
            "video_bitrate_mbps": 15,
            "screenshot_hotkey": "CTRL+Z"
        }))
        .unwrap();
        assert_eq!(settings.screenshot_quality, 15);
        assert!(settings.editor_undo.is_empty());
        assert_eq!(settings.screenshot_hotkey, "CTRL+Z");
        settings.screenshot_quality = 25;
        settings.video_bitrate_mbps = 8;
        let loaded = Settings::from_json_value(&serde_json::to_value(settings).unwrap()).unwrap();
        assert_eq!(
            (loaded.screenshot_quality, loaded.video_bitrate_mbps),
            (25, 8)
        );
    }

    #[test]
    fn test_popup_size_exclude_sound_and_default_hotkey() {
        let dir = tempdir().unwrap();
        let mut s = Settings::default();
        assert_eq!(s.hotkey, "f9");
        assert_eq!(s.cleanup_days, 0);
        assert_eq!(s.popup_size, "medium");
        assert!(!s.exclude_sound_from_clips);

        assert!(!s.screenshot_clipboard && s.screenshot_hotkey.is_empty());
        s.screenshot_clipboard = true;
        assert!(!s.clip_clipboard && !s.quiet_in_games && s.block_notice);
        s.clip_clipboard = true;
        s.quiet_in_games = true;
        s.block_notice = false;
        assert_eq!(s.editor_undo, "ctrl+z");
        assert_eq!(s.editor_redo, "ctrl+y");
        s.editor_redo.clear();
        s.editor_undo = "ctrl+u".into();
        s.screenshot_hotkey = "ctrl+f7".into();
        s.popup_size = "xlarge".into();
        s.exclude_sound_from_clips = true;
        save_to(&s, dir.path()).unwrap();

        let (loaded, existed) = load_in(dir.path());
        assert!(existed);
        assert!(
            loaded.screenshot_clipboard
                && loaded.clip_clipboard
                && loaded.quiet_in_games
                && !loaded.block_notice
        );
        assert_eq!(loaded.screenshot_hotkey, "ctrl+f7");
        assert_eq!(loaded.editor_undo, "ctrl+u");
        assert!(loaded.editor_redo.is_empty());
        assert_eq!(loaded.popup_size, "xlarge");
        assert!(loaded.exclude_sound_from_clips);

        let fallback = Settings::from_json_value(&serde_json::json!({
            "popup_size": "giant",
            "exclude_sound_from_clips": true
        }))
        .unwrap();
        assert_eq!(fallback.popup_size, "medium");
        assert!(fallback.exclude_sound_from_clips);
    }

    #[test]
    fn ignored_block_apps_round_trips_and_deduplicates() {
        let mut s = Settings::default();
        assert!(s.ignored_block_apps.is_empty());

        s.ignore_block_app("VALORANT-Win64-Shipping.exe", "VALORANT");
        s.ignore_block_app("valorant-win64-shipping.exe", "Valorant Updated");
        assert_eq!(s.ignored_block_apps.len(), 1);
        assert_eq!(s.ignored_block_apps[0].exe, "valorant-win64-shipping.exe");
        assert_eq!(s.ignored_block_apps[0].name, "Valorant Updated");

        let reloaded = Settings::from_json_value(&serde_json::to_value(&s).unwrap()).unwrap();
        assert_eq!(reloaded.ignored_block_apps.len(), 1);
        assert_eq!(reloaded.ignored_block_exes(), vec!["valorant-win64-shipping.exe"]);

        let mut s = reloaded;
        s.unignore_block_app("VALORANT-WIN64-SHIPPING.EXE");
        assert!(s.ignored_block_apps.is_empty());
    }

    #[test]
    fn audio_mix_volumes_and_per_app_capture_roundtrip_and_clamp() {
        let def = Settings::default();
        assert_eq!(def.mic_clip_volume, 100);
        assert_eq!(def.pc_clip_volume, 100);
        assert_eq!(def.audio_capture_mode, "all");
        assert!(!def.uses_app_audio_capture());
        assert!(def.capture_active_game_audio);
        assert_eq!(def.active_game_audio_volume, 100);
        assert!(def.audio_apps.is_empty());

        let clamped = Settings::from_json_value(&serde_json::json!({
            "mic_clip_volume": 999,
            "pc_clip_volume": 999,
            "active_game_audio_volume": -5,
            "audio_capture_mode": "bogus",
            "audio_apps": [
                {"exe": "Discord.exe", "name": "Discord", "volume": 250},
                {"exe": "discord.exe", "name": "Duplicate", "volume": 50},
                {"exe": "Spotify.exe", "name": "", "volume": 80}
            ]
        }))
        .unwrap();
        assert_eq!(clamped.mic_clip_volume, 300);
        assert_eq!(clamped.pc_clip_volume, 200);
        assert_eq!(clamped.active_game_audio_volume, 0);
        assert_eq!(clamped.audio_capture_mode, "all");
        assert_eq!(clamped.audio_apps.len(), 2);
        assert_eq!(clamped.audio_apps[0].exe, "discord.exe");
        assert_eq!(clamped.audio_apps[0].volume, 200);
        assert_eq!(clamped.audio_apps[1].exe, "spotify.exe");
        assert_eq!(clamped.audio_apps[1].name, "spotify");
        assert_eq!(clamped.audio_apps[1].volume, 80);

        let dir = tempdir().unwrap();
        let mut s = Settings::default();
        s.mic_clip_volume = 250;
        s.pc_clip_volume = 60;
        s.audio_capture_mode = "apps".into();
        s.capture_active_game_audio = false;
        s.active_game_audio_volume = 120;
        s.add_audio_app("Discord.exe", "Discord");
        s.set_audio_app_volume("DISCORD.EXE", 140);
        s.select_game_target(Some(ActiveGameAudio {
            exe: "valorant-win64-shipping.exe".into(),
            name: "VALORANT".into(),
            pid: 4242,
        }));
        save_to(&s, dir.path()).unwrap();

        let (loaded, existed) = load_in(dir.path());
        assert!(existed);
        assert_eq!(loaded.mic_clip_volume, 250);
        assert_eq!(loaded.pc_clip_volume, 60);
        assert!(loaded.uses_app_audio_capture());
        assert!(!loaded.capture_active_game_audio);
        assert_eq!(loaded.active_game_audio_volume, 120);
        assert_eq!(loaded.audio_apps.len(), 1);
        assert_eq!(loaded.audio_apps[0].volume, 140);
        assert!(loaded.active_game_target.is_none());
    }

    #[test]
    fn cohere_labs_toggle_persists_when_switching_models_and_migrates_legacy() {
        // Legacy settings file with only `subtitles_cohere_model: true` migrates `subtitles_cohere_lab = true`.
        let migrated = Settings::from_json_value(&serde_json::json!({
            "subtitles_cohere_model": true
        }))
        .unwrap();
        assert!(migrated.subtitles_cohere_lab);
        assert!(migrated.subtitles_cohere_model);

        // Turning off Labs clears the active Cohere selection too.
        let lab_off = Settings::from_json_value(&serde_json::json!({
            "subtitles_cohere_lab": false,
            "subtitles_cohere_model": true
        }))
        .unwrap();
        assert!(!lab_off.subtitles_cohere_lab);
        assert!(!lab_off.subtitles_cohere_model);

        // Switching active model to Regular or Lite keeps `subtitles_cohere_lab = true` across restarts.
        let dir = tempdir().unwrap();
        let mut s = Settings::default();
        s.subtitles_cohere_lab = true;
        s.subtitles_cohere_model = false;
        s.subtitles_lite_model = true;
        save_to(&s, dir.path()).unwrap();

        let (reloaded, existed) = load_in(dir.path());
        assert!(existed);
        assert!(reloaded.subtitles_cohere_lab);
        assert!(!reloaded.subtitles_cohere_model);
        assert!(reloaded.subtitles_lite_model);
    }
}
