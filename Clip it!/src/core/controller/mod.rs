//! Central application controller: wires together the audio engine, voice commands,
//! global hotkeys, controller buttons, game detection, clip history,
//! auto-clip countdown, health checks, diagnostics, and native toast overlay state.

mod clipping;
mod game_watch;
mod health;
mod history;
#[cfg(test)]
mod tests;
mod toasts;

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Local;
use crossbeam_channel::{unbounded, Receiver, Sender};
use parking_lot::RwLock;

use super::clips::{self, HistoryEntry, StorageCache, VideoThumbnailCache, WavEnvelopeCache};
use super::config::{self, hotkey_label, GameEntry, PadButton, Settings};
use super::engine::{now_unix, sound_names, Engine, EngineEvent, SourceTelemetry, SOUNDS};
use super::gamepad::{self, GamepadWatcher};
use super::hotkey::{HotkeyEvent, HotkeyManager};
use super::recorder::SourceKey;
use super::sounds;
use super::updater::{ReleaseInfo, UpdateState, Updater, VerifiedStagedUpdate};
use super::version;
use super::video_recorder::VideoRecorder;
use super::voice::{screenshot_enabled, wanted_phrases, VoiceCommands, VoiceHeard, VoiceKind};
use super::wasapi::AudioDeviceList;
use super::winutil::{self, AppWindow};

/// A downloaded update the user chose to restart into. Its methods can take seconds
/// (network, checksum, signature), so never call them while holding the controller lock.
pub struct UpdateRestart {
    path: String,
    version: String,
    staged: VerifiedStagedUpdate,
    feed: version::UpdateFeedConfig,
}

pub enum UpdateCheck {
    Ready,
    Newer(ReleaseInfo),
    Missing,
    Invalid(String),
}

impl UpdateRestart {
    /// Look for a newer release, then re-verify the downloaded package.
    pub fn check(&self) -> UpdateCheck {
        let info = &self.staged.info;
        if let Some(newer) =
            super::updater::replacement_for(&self.feed, &self.version, info.is_installer, true)
        {
            return UpdateCheck::Newer(newer);
        }
        let path = Path::new(&self.path);
        if !path.is_file() {
            return UpdateCheck::Missing;
        }
        match super::updater::verify_download(path, info) {
            Ok(()) => UpdateCheck::Ready,
            Err(e) => UpdateCheck::Invalid(e.to_string()),
        }
    }

    /// Verify once more and hand over to the updater, which waits for this process to exit.
    pub fn launch(&self) -> anyhow::Result<()> {
        super::updater::spawn_verified_update_and_restart(
            &self.path,
            &self.staged.info,
            self.staged.required_signer_thumbprint.as_deref(),
        )
    }
}

fn detects_moment(settings: &Settings, sound: &str) -> bool {
    if sound == "hype" {
        settings.hype_phrases
    } else {
        settings.active_triggers().any(|trigger| trigger == sound)
    }
}

fn same_clip_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let s = s.trim();
        let s = s.strip_prefix(r"\\?\").unwrap_or(s);
        s.replace('/', "\\")
    };
    norm(a).eq_ignore_ascii_case(&norm(b))
}

/// `Ok(true)` when the file went to the Recycle Bin, `Ok(false)` when there was no
/// file to move. An error means the file is still in place.
fn recycle_clip_file(
    file: &str,
    recycle: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<bool, String> {
    if file.is_empty() {
        return Ok(false);
    }
    let p = Path::new(file);
    match std::fs::metadata(p) {
        Ok(meta) if meta.is_file() => match recycle(p) {
            Ok(()) => {
                crate::core::edit::delete_clip_edit(p);
                log::info!("moved clip file to Recycle Bin: {}", file);
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !p.exists() => {
                crate::core::edit::delete_clip_edit(p);
                log::info!(
                    "clip file was already missing before Recycle Bin move: {}",
                    file
                );
                Ok(false)
            }
            Err(e) => {
                log::warn!("Couldn't move clip file {} to Recycle Bin: {}", file, e);
                Err(format!("Couldn't move file to Recycle Bin: {}", e))
            }
        },
        // Never delete directories or non-files; drop only the history entry.
        Ok(_) => Ok(false),
        // Missing file: drop only the Library entry.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            crate::core::edit::delete_clip_edit(p);
            Ok(false)
        }
        Err(e) => {
            log::warn!(
                "Couldn't inspect clip file {} before Recycle Bin move: {}",
                file,
                e
            );
            Err(format!("Couldn't move file to Recycle Bin: {}", e))
        }
    }
}

#[derive(Debug, Default)]
pub struct BulkRecycle {
    /// Entries whose file was recycled or was already gone.
    pub removed: Vec<u64>,
    pub recycled: usize,
    pub failed: usize,
}

/// Runs without the controller lock so detection keeps going during large deletes.
pub fn recycle_clip_files(
    targets: Vec<(u64, String)>,
    recycle: impl Fn(&Path) -> std::io::Result<()>,
) -> BulkRecycle {
    let mut out = BulkRecycle::default();
    for (id, file) in targets {
        match recycle_clip_file(&file, &recycle) {
            Ok(moved) => {
                out.recycled += usize::from(moved);
                out.removed.push(id);
            }
            Err(_) => out.failed += 1,
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppStatus {
    Paused,
    Waiting,
    Blocked,
    Listening,
}

impl AppStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            AppStatus::Paused => "paused",
            AppStatus::Waiting => "waiting",
            AppStatus::Blocked => "blocked",
            AppStatus::Listening => "listening",
        }
    }
}

/// How long a protected app must be gone before capture starts again.
const BLOCK_RELEASE: Duration = Duration::from_secs(2);
/// Minimum time between "Clipping paused" popups about the same app.
const BLOCK_NOTICE_GAP: Duration = Duration::from_secs(600);
/// An app that is only open for a moment gets no popup.
const BLOCK_NOTICE_DELAY: Duration = Duration::from_secs(3);

/// Maximum recent capture blocks kept in memory for the Manage exceptions dialog.
const MAX_RECENT_BLOCKS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentCaptureBlock {
    pub name: String,
    pub exe: String,
    pub reason: String,
    pub ignorable: bool,
    pub last_seen: Instant,
}

#[derive(Debug, Clone)]
pub(super) struct ProtectedBlockState {
    pub(super) app: Option<winutil::ProtectedApp>,
    pub(super) since: Instant,
    /// Last check that still found the app, so a page change can't flap capture.
    pub(super) last_seen: Instant,
    pub(super) foreground_at_block: Option<(u32, String)>,
    pub(super) from_runtime: bool,
}

pub(crate) fn protected_warning_message(app_name: Option<&str>) -> String {
    match app_name.filter(|n| !n.is_empty()) {
        Some(name) => format!(
            "{name} is open and prevents screen recording. Close or minimize it to resume clipping."
        ),
        None => "An open app prevents screen recording. Close or minimize it to resume clipping."
            .to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastMode {
    Ask,
    Pending,
    Saving,
    Saved,
    Failed,
    Info,
    /// Compact 2-second confirmation pill for hands-free voice clip commands ("clip that").
    ClipAck,
    ScreenshotAck,
}

#[derive(Debug, Clone)]
pub struct ScreenshotNotice {
    pub entry_id: u64,
}

/// Saved clips waiting for their "Clipped" pill.
#[derive(Debug)]
struct ClippedNotice {
    ids: Vec<u64>,
    since: Instant,
}

struct ScreenshotResult {
    entry: HistoryEntry,
    clipboard_failed: bool,
}

#[derive(Debug, Clone)]
pub struct ToastState {
    /// Library entry to open when the popup is clicked.
    pub entry_id: Option<u64>,
    pub id: u64,
    pub mode: ToastMode,
    pub title: String,
    pub subtitle: String,
    pub source: String,
    pub sound: String,
    pub total_secs: f64,
    pub remaining_secs: f64,
    pub laughing: bool,
    pub level: f32,
    pub is_test: bool,
    /// Raised over a game while popups are off there.
    pub quiet: bool,
    pub expires_at: Option<Instant>,
}

impl ToastState {
    /// Problems and messages have no sound of their own, so they always show.
    fn on_screen(&self) -> bool {
        !self.quiet || matches!(self.mode, ToastMode::Failed | ToastMode::Info)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastAction {
    Clip(u64),
    NotFunny(u64),
    /// The popup itself was clicked, not its close button.
    Open(u64),
    Close(u64),
}

#[derive(Debug, Clone)]
struct VideoSaveResult {
    is_video: bool,
    save_id: u64,
    game_name: String,
    moment: Option<Moment>,
    silent: bool,
    toast_id: Option<u64>,
    result: Result<Option<(String, u32)>, String>,
}

const SETTINGS_RETRY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClipFailureKind {
    NoBuffer { is_video: bool },
    WriteError { is_video: bool },
    QueueFull,
}

impl ClipFailureKind {
    /// Popup title and subtitle.
    fn text(self) -> (&'static str, &'static str) {
        match self {
            Self::NoBuffer { is_video: true } => ("Clip didn't save", "No buffered video yet"),
            Self::NoBuffer { is_video: false } => ("Clip didn't save", "No buffered audio yet"),
            Self::WriteError { is_video: true } => {
                ("Clip didn't save", "Couldn't write video file")
            }
            Self::WriteError { is_video: false } => {
                ("Clip didn't save", "Couldn't write audio file")
            }
            Self::QueueFull => (
                "Clip couldn't be saved",
                "Too many clips waiting to finish. Check storage speed.",
            ),
        }
    }
}

#[derive(Debug)]
enum QueueSaveError {
    Full,
    Spawn(std::io::Error),
}

#[derive(Debug, Clone)]
enum DeferredToast {
    Screenshot(ScreenshotNotice),
    Failed(ClipFailureKind),
    Info { title: String, subtitle: String },
}

fn detect_game_window(s: &Settings, window: &AppWindow) -> Option<GameEntry> {
    classify_window(s, window).0
}

fn over_game(s: &Settings, foreground: Option<&AppWindow>) -> bool {
    foreground.is_some_and(|w| detect_game_window(s, w).is_some())
}

fn classify_window(s: &Settings, window: &AppWindow) -> (Option<GameEntry>, &'static str) {
    let exe = window.game_key();
    if window.pid == std::process::id() {
        return (None, "Clip it! window");
    }
    if exe.is_empty() {
        return (None, "executable unavailable");
    }
    if winutil::SYSTEM_EXES.contains(&window.exe.as_str()) {
        return (None, "system window");
    }
    if s.ignored_games.iter().any(|g| g.exe == exe) {
        return (None, "ignored game");
    }
    if let Some(game) = s.games.iter().find(|g| g.exe == exe) {
        return (Some(game.clone()), "tracked game");
    }
    // Honor older manual Java rules unless Minecraft has its own entry.
    if window.minecraft_java {
        if s.ignored_games.iter().any(|g| g.exe == window.exe) {
            return (None, "ignored Java executable");
        }
        if !s.auto_add_games {
            if let Some(game) = s.games.iter().find(|g| g.exe == window.exe) {
                return (Some(game.clone()), "manual Java rule");
            }
        }
    }
    if !s.auto_add_games {
        return (None, "untracked, automatic detection off");
    }
    let reason = if window.minecraft_java {
        "Minecraft Java window"
    } else if winutil::is_library_game(&window.path) {
        "game library path"
    } else {
        return (None, "untracked, no game library or Minecraft match");
    };
    (
        Some(GameEntry {
            exe: exe.to_owned(),
            name: window.game_name(),
        }),
        reason,
    )
}

/// Display 1 follows Windows' main display, so a new monitor or a different port keeps recording.
/// Any other display is remembered by identity because its number changes with the layout.
fn pin_display(settings: &mut Settings) {
    if settings.video_monitor <= 1 {
        settings.video_display_id.clear();
    } else if settings.video_display_id.is_empty() {
        if let Some(m) = winutil::enumerate_monitors()
            .iter()
            .find(|m| m.index == settings.video_monitor)
        {
            settings.video_display_id = m.display_id();
        }
    }
}

fn capture_monitor(settings: &Settings) -> Option<isize> {
    let monitors = winutil::enumerate_monitors();
    monitors
        .iter()
        .find(|m| m.matches_capture(settings.video_monitor, &settings.video_display_id))
        .map(|m| m.handle)
        .filter(|m| *m != 0)
}

#[cfg(test)]
fn playing_game(
    settings: &Settings,
    foreground: Option<&AppWindow>,
    target: impl FnOnce() -> Option<isize>,
    open_windows: impl FnOnce() -> Vec<AppWindow>,
) -> Option<GameEntry> {
    resolve_game(settings, foreground, target, open_windows, &mut None)
}

fn resolve_game_with_target(
    settings: &Settings,
    foreground: Option<&AppWindow>,
    target: impl FnOnce() -> Option<isize>,
    open_windows: impl FnOnce() -> Vec<AppWindow>,
    last_gate: &mut Option<(String, &'static str)>,
) -> Option<(GameEntry, config::ActiveGameAudio)> {
    if let Some(fg) = foreground {
        let (game, reason) = classify_window(settings, fg);
        let wrong_display = game.is_some()
            && settings.game_only
            && settings.use_video_mode()
            && target() != Some(fg.monitor);
        if settings.game_only && fg.pid != std::process::id() {
            let reason = if wrong_display {
                "recognized game on a different display"
            } else {
                reason
            };
            if !last_gate
                .as_ref()
                .is_some_and(|(exe, why)| exe == &fg.exe && *why == reason)
            {
                *last_gate = Some((fg.exe.clone(), reason));
            }
        }
        if let Some(g) = game.filter(|_| !wrong_display) {
            let active = config::ActiveGameAudio {
                exe: fg.exe.clone(),
                name: g.name.clone(),
                pid: fg.pid,
            };
            return Some((g, active));
        }
    }
    // Background games never authorize foreground-only recording.
    if settings.game_only {
        return None;
    }
    let windows = open_windows();
    // Within each group, Windows gives us the most recently focused window first.
    windows
        .iter()
        .filter(|w| !w.minimized)
        .chain(windows.iter().filter(|w| w.minimized))
        .find_map(|w| {
            let g = detect_game_window(settings, w)?;
            let active = config::ActiveGameAudio {
                exe: w.exe.clone(),
                name: g.name.clone(),
                pid: w.pid,
            };
            Some((g, active))
        })
}

#[cfg(test)]
fn resolve_game(
    settings: &Settings,
    foreground: Option<&AppWindow>,
    target: impl FnOnce() -> Option<isize>,
    open_windows: impl FnOnce() -> Vec<AppWindow>,
    last_gate: &mut Option<(String, &'static str)>,
) -> Option<GameEntry> {
    resolve_game_with_target(settings, foreground, target, open_windows, last_gate).map(|(g, _)| g)
}

#[cfg(test)]
fn video_clip_game(
    settings: &Settings,
    target: isize,
    foreground: Option<&AppWindow>,
    open_windows: impl FnOnce() -> Vec<AppWindow>,
) -> Option<String> {
    video_clip_decision(settings, target, foreground, open_windows).0
}

fn video_clip_decision(
    settings: &Settings,
    target: isize,
    foreground: Option<&AppWindow>,
    open_windows: impl FnOnce() -> Vec<AppWindow>,
) -> (Option<String>, String) {
    // Only inspect the front app on the capture display, never a hidden game behind it.
    let describe = |w: &AppWindow, source: &str| {
        let (game, reason) = classify_window(settings, w);
        let label = game.map(|g| g.name);
        let detail = format!(
            "{source}: {} (key {}) -> {} ({reason})",
            w.exe,
            w.game_key(),
            label.as_deref().unwrap_or("Desktop")
        );
        (label, detail)
    };
    if let Some(fg) = foreground.filter(|w| w.monitor == target) {
        return describe(fg, "foreground");
    }
    match open_windows()
        .iter()
        .find(|w| w.monitor == target && !w.minimized)
    {
        Some(top) => describe(top, "top visible window on capture display"),
        None => (
            None,
            "Desktop (no visible window on capture display)".into(),
        ),
    }
}

#[derive(Debug, Clone)]
pub struct HealthCheck {
    pub key: &'static str,
    pub ok: Option<bool>,
    pub message: String,
}

#[derive(Debug, Clone)]
struct Moment {
    key: Option<SourceKey>,
    sound: String,
    source: String,
    game: Option<String>,
    sound_profile: Option<String>,
    auto: bool,
    peak: f32,
    rec_trigger_ts: f64,
    length: u32,
    why: String,
    /// Non-zero once the clip is accepted; "don't clip" can still undo that commit.
    commit: u64,
}

/// After a clip is accepted, "don't clip" keeps working until the file is written and
/// for a short grace period after, covering speech that ends as the popup closes.
#[derive(Debug, Clone)]
struct CancelWindow {
    commit: u64,
    until: Instant,
    started: Instant,
    saved: Option<u64>,
}

struct UnreadHistory {
    /// Entries with an older id came from the backup, not from this session.
    first_new_id: u64,
    retry_at: Instant,
}

const UNREAD_RETRY: Duration = Duration::from_secs(3);
/// Covers a quick look at another window without reloading the AI models each time.
const MODELS_WARM: Duration = Duration::from_secs(120);

const CANCEL_GRACE: Duration = Duration::from_secs(6);
const CANCEL_TOAST: Duration = Duration::from_secs(3);

/// A clip that finishes within this many seconds keeps one pill up from "Clipping" to "Clipped".
/// Clips finishing this close together share one "Clipped".
const CLIP_ACK_HOLD: f64 = 5.0;
/// Say "Clipping" if a clip with nothing left to record takes longer than this to save.
const SLOW_SAVE: Duration = Duration::from_millis(700);
/// Old news. Skip "Clipped" if other popups kept it waiting this long.
const CLIPPED_STALE: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
struct PendingAutoClip {
    start_unix: f64,
    last_unix: f64,
}

#[derive(Debug, Clone)]
struct PendingForwardClip {
    start_rec_ts: f64,
    target_rec_ts: f64,
    sound_key: String,
    game_name: String,
    moment: Option<Moment>,
    silent: bool,
    toast_id: Option<u64>,
    settings: Settings,
}

mod recording_health;

type SaveJob = Box<dyn FnOnce() + Send>;

pub struct Controller {
    setup_pending: bool,
    save_queue: Option<Sender<SaveJob>>,
    pub settings: Arc<RwLock<Settings>>,
    settings_snapshot: Arc<RwLock<Arc<Settings>>>,
    pub engine: Arc<Engine>,
    pub video_recorder: Arc<VideoRecorder>,
    manual: Option<super::video_recorder::manual::Session>,
    confirm_desktop: Option<Instant>,
    recording_started: bool,
    recording_change: Option<RecordingChange>,
    pending_capture_sync: Option<Settings>,
    pause_confirm: Option<Instant>,
    closing_game: bool,
    pub voice: Arc<VoiceCommands>,
    pub hotkeys: HotkeyManager,
    pub gamepad: GamepadWatcher,
    pub updater: Updater,
    pub wav_cache: WavEnvelopeCache,
    pub thumb_cache: VideoThumbnailCache,
    pub storage_cache: StorageCache,

    engine_rx: Receiver<EngineEvent>,
    voice_rx: Receiver<VoiceHeard>,
    hotkey_rx: Receiver<HotkeyEvent>,
    pad_rx: Receiver<PadButton>,
    update_rx: Receiver<UpdateState>,
    pub toast_action_tx: Sender<ToastAction>,
    toast_action_rx: Receiver<ToastAction>,
    video_save_tx: Sender<VideoSaveResult>,
    video_save_rx: Receiver<VideoSaveResult>,
    video_save_workers: Vec<std::thread::JoinHandle<()>>,
    screenshot_workers: Vec<std::thread::JoinHandle<anyhow::Result<ScreenshotResult>>>,
    pub open_screenshot: Option<HistoryEntry>,
    in_flight_video_saves: usize,
    next_save_id: u64,
    in_flight_save_pins: HashMap<u64, f64>,

    pub devices: AudioDeviceList,
    pub history: Vec<HistoryEntry>,
    pub history_revision: u64,
    pub playing_clip: Option<u64>,
    next_cleanup: Instant,
    cleanup_cursor: u64,
    cleanup_job: Option<std::thread::JoinHandle<BulkRecycle>>,
    /// Set while the Library file exists but can't be opened. Nothing is saved over it.
    history_unread: Option<UnreadHistory>,
    /// Keep the AI models ready until this time after leaving a game.
    models_warm_until: Option<Instant>,
    history_writer: Option<std::thread::JoinHandle<bool>>,
    history_pending: bool,
    history_recovered: bool,
    history_dirty: bool,
    history_save_error: Option<String>,
    last_history_retry: Option<Instant>,
    pub update_state: UpdateState,
    restart_after_download: Option<String>,
    pub last_update_notice: Option<String>,
    pub toast: Option<ToastState>,
    deferred_toasts: VecDeque<DeferredToast>,
    clipped: Option<ClippedNotice>,
    clip_copy: Option<std::thread::JoinHandle<bool>>,
    /// When a voice clip with nothing left to record was accepted. It has had no popup or sound yet.
    instant_clip: Option<Instant>,
    next_toast_id: u64,
    next_history_id: u64,
    pending: Option<PendingAutoClip>,
    forward_clips: Vec<PendingForwardClip>,
    moment: Option<Moment>,
    last_prompt_unix: f64,
    /// Counts clip shortcut presses, so the key on Home can move with the real one.
    pub hotkey_presses: u32,
    cancel_window: Option<CancelWindow>,
    cancelled_commits: HashSet<u64>,
    /// A cancelled clip Windows wouldn't recycle, and when. It stays in the Library.
    kept_clip: Option<(u64, String)>,
    next_commit: u64,

    pub game: Option<String>,
    protected_block: Option<ProtectedBlockState>,
    recent_blocks: std::collections::VecDeque<RecentCaptureBlock>,
    /// App named by the last "Clipping paused" popup, to avoid repeating it on every tab switch.
    /// The last app a "Clipping paused" popup named, and when.
    block_notice: Option<(String, Instant)>,
    /// When something began blocking capture, and how many popups that has had.
    block_alert: Option<(Instant, u8)>,
    manual_blocked_app: Option<String>,
    last_clip_decision: Option<String>,
    last_gate_reason: Option<(String, &'static str)>,
    pub source_problems: Vec<SourceKey>,
    pub pad_capture_until: Option<Instant>,

    settings_dirty_at: Option<Instant>,
    settings_save_failed: bool,
    started_at: Instant,
    started_at_iso: String,
    last_game_check: Instant,
    last_health_check: Instant,
    recording_health: recording_health::Monitor,
    last_update_check: Instant,
    scheduled_update_at: Option<Instant>,
    pub tray_dirty: bool,
    pub toast_dirty: bool,
    pub quit_requested: bool,
}

// Remember only changed capture fields so a delayed apply cannot overwrite
// unrelated profile changes, hotkeys or games detected during finalization.
struct RecordingChange {
    before: Settings,
    after: Settings,
    confirmed: bool,
}

impl RecordingChange {
    fn transfer(before: &Settings, after: &Settings, mut target: Option<&mut Settings>) -> bool {
        let mut changed = false;
        macro_rules! fields {
            ($($field:ident),+) => { $(
                if before.$field != after.$field {
                    changed = true;
                    if let Some(s) = target.as_deref_mut() {
                        s.$field = after.$field.clone();
                    }
                }
            )+ };
        }
        fields!(
            running,
            game_only,
            clip_mode,
            video_monitor,
            video_display_id,
            video_resolution,
            video_fps,
            video_bitrate_mbps,
            video_format,
            listen_mic,
            exclude_mic_from_clips,
            outputs,
            audio_capture_mode,
            capture_active_game_audio,
            audio_apps,
            mic_device,
            exclude_sound_from_clips
        );
        changed
    }
}

impl Controller {
    pub fn startup(mut settings: Settings) -> Self {
        pin_display(&mut settings);
        let pending = !settings.setup_done;
        Self::initialize(settings, pending)
    }

    pub fn new(settings: Settings) -> Self {
        Self::initialize(settings, false)
    }

    pub fn complete_setup(&mut self) {
        if !self.setup_pending {
            return;
        }
        self.setup_pending = false;
        self.mutate_settings(|s| {
            s.setup_done = true;
            s.running = true;
        });
        self.register_hotkeys();
        self.update_pads();
    }

    fn initialize(mut settings: Settings, setup_pending: bool) -> Self {
        if setup_pending {
            settings.running = false;
        }
        let settings_snapshot = Arc::new(RwLock::new(Arc::new(settings.clone())));
        let settings = Arc::new(RwLock::new(settings));
        let (engine_tx, engine_rx) = unbounded();
        let (voice_tx, voice_rx) = unbounded();
        let (hotkey_tx, hotkey_rx) = unbounded();
        let (pad_tx, pad_rx) = unbounded();
        let (update_tx, update_rx) = unbounded();
        let (toast_action_tx, toast_action_rx) = unbounded();
        let (video_save_tx, video_save_rx) = unbounded();

        let voice = VoiceCommands::new(voice_tx);
        let engine = Engine::new(
            Arc::clone(&settings),
            Arc::clone(&settings_snapshot),
            engine_tx,
            Arc::clone(&voice),
        );
        let video_recorder = VideoRecorder::new(engine.recorder.epoch(), &settings.read());
        #[cfg(not(test))]
        if let Some(folder) = super::video_recorder::spill::folder() {
            super::video_recorder::spill::sweep(&folder);
        }
        let hotkeys = HotkeyManager::start(hotkey_tx);
        let gamepad = GamepadWatcher::start(pad_tx);
        let updater = Updater::new(update_tx);
        let clips::Recovered {
            items: mut history,
            warning: history_recovered,
            unread: history_unread,
        } = clips::recover_history(&version::history_path());
        let mut next_history_id = 1u64;
        for entry in &mut history {
            entry.runtime_id = next_history_id;
            next_history_id += 1;
        }

        let now = Instant::now();
        let started_at_iso = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let mut ctrl = Self {
            setup_pending,
            save_queue: None,
            settings,
            settings_snapshot,
            engine,
            video_recorder,
            manual: None,
            confirm_desktop: None,
            recording_started: false,
            recording_change: None,
            pending_capture_sync: None,
            pause_confirm: None,
            closing_game: false,
            voice,
            hotkeys,
            gamepad,
            updater,
            wav_cache: WavEnvelopeCache::default(),
            thumb_cache: VideoThumbnailCache::default(),
            storage_cache: StorageCache::default(),
            engine_rx,
            voice_rx,
            hotkey_rx,
            pad_rx,
            update_rx,
            toast_action_tx,
            toast_action_rx,
            video_save_tx,
            video_save_rx,
            video_save_workers: Vec::new(),
            screenshot_workers: Vec::new(),
            open_screenshot: None,
            in_flight_video_saves: 0,
            next_save_id: 1,
            in_flight_save_pins: HashMap::new(),
            devices: AudioDeviceList::default(),
            history,
            history_writer: None,
            history_pending: false,
            history_recovered,
            history_dirty: false,
            history_revision: 0,
            playing_clip: None,
            next_cleanup: now + Duration::from_secs(60),
            cleanup_cursor: 0,
            cleanup_job: None,
            history_unread: history_unread.then_some(UnreadHistory {
                first_new_id: next_history_id,
                retry_at: now + UNREAD_RETRY,
            }),
            models_warm_until: None,
            history_save_error: None,
            last_history_retry: None,
            update_state: UpdateState::Idle,
            restart_after_download: None,
            last_update_notice: None,
            toast: None,
            deferred_toasts: VecDeque::new(),
            clipped: None,
            clip_copy: None,
            instant_clip: None,
            next_toast_id: 1,
            next_history_id,
            pending: None,
            forward_clips: Vec::new(),
            moment: None,
            last_prompt_unix: 0.0,
            hotkey_presses: 0,
            cancel_window: None,
            cancelled_commits: HashSet::new(),
            kept_clip: None,
            next_commit: 1,
            game: None,
            protected_block: None,
            recent_blocks: std::collections::VecDeque::new(),
            block_notice: None,
            block_alert: None,
            manual_blocked_app: None,
            last_clip_decision: None,
            last_gate_reason: None,
            source_problems: Vec::new(),
            pad_capture_until: None,
            settings_dirty_at: None,
            settings_save_failed: false,
            started_at: now,
            started_at_iso,
            last_game_check: now - Duration::from_secs(2),
            last_health_check: now,
            recording_health: Default::default(),
            last_update_check: now,
            scheduled_update_at: None,
            tray_dirty: true,
            toast_dirty: false,
            quit_requested: false,
        };

        if super::version::design_preview() {
            ctrl.engine.refresh_devices();
            return ctrl;
        }
        let result = super::updater::consume_last_apply_result();
        super::updater::startup::confirm_install(
            result
                .as_ref()
                .filter(|r| r.status == "applied")
                .map(|r| r.target_version.as_str()),
        );
        if let Some(res) = result {
            if res.status == "applied" {
                log::info!("{}", res.message);
            } else {
                super::updater::startup::failure(&res.status, &res.target_version, &res.message);
                log::warn!(
                    "Previous update to v{} did not complete ({}): {}",
                    res.target_version,
                    res.status,
                    res.message
                );
                ctrl.last_update_notice = Some(res.message.clone());
                ctrl.update_state = UpdateState::Error {
                    manual: res.status != "install_failed",
                    message: res.message,
                };
            }
        }
        super::video_recorder::prewarm_supported_video_formats();
        {
            let s = ctrl.settings.read();
            if s.check_updates && Updater::supported() {
                ctrl.scheduled_update_at = Some(now + Duration::from_secs(5));
            }
        }
        if history_unread {
            ctrl.show_or_defer_info(
                "Library file is busy",
                "Your titles and favorites are safe. Trying again.",
            );
        } else if history_recovered {
            ctrl.show_or_defer_info(
                "Library history damaged",
                "Some titles or favorites may be missing.",
            );
        }
        if setup_pending {
            ctrl.engine.refresh_devices();
            return ctrl;
        }
        ctrl.register_hotkeys();
        ctrl.update_pads();
        ctrl.engine.refresh_devices();
        ctrl.check_game(false);
        ctrl.sync_video_recorder();
        ctrl.sync_voice_model();
        ctrl
    }

    pub fn sync_voice_model(&self) {
        let s = self.settings.read();
        let want_voice = (s.voice_cancel || s.hype_phrases || screenshot_enabled(&s)) && s.running;
        self.voice.set_lite_mode(s.voice_lite_mode);
        if !want_voice
            || (self.engine.is_gated()
                && self.models_warm_until.is_none()
                && !(s.voice_cancel && self.voice.is_active()))
        {
            self.voice.unload();
        } else {
            self.voice.load();
        }
    }

    pub fn recording_label(&self) -> Option<String> {
        let session = self.manual.as_ref()?;
        if session.stop.lock().is_some() {
            return Some("Saving\u{2026}".into());
        }
        let Some(start) = *session.start.lock() else {
            return Some("Starting\u{2026}".into());
        };
        let secs = (session.clock.elapsed().as_secs_f64() - start) as u64;
        let title = if session.desktop {
            "Recording desktop"
        } else {
            "Recording"
        };
        Some(if secs >= 3600 {
            format!(
                "{title} {}:{:02}:{:02}",
                secs / 3600,
                secs / 60 % 60,
                secs % 60
            )
        } else {
            format!("{title} {}:{:02}", secs / 60, secs % 60)
        })
    }

    pub fn manual_active(&self) -> bool {
        self.manual.is_some()
    }

    pub fn protected_app_name(&self) -> Option<&str> {
        self.protected_block
            .as_ref()
            .and_then(|b| b.app.as_ref())
            .map(|a| a.name.as_str())
            .filter(|n| !n.is_empty())
    }

    /// Returns `(exe, safe_display_name)` when recording is proactively paused for a window's
    /// display-affinity flag (never for DRM streaming services or runtime DXGI access denials).
    pub fn ignorable_blocked_app(&self) -> Option<(String, String)> {
        let state = self.protected_block.as_ref()?;
        if state.from_runtime {
            return None;
        }
        let app = state.app.as_ref()?;
        if app.reason != winutil::ProtectedReason::DisplayAffinity || app.exe.is_empty() {
            return None;
        }
        let name = winutil::safe_app_label(&app.path, &app.exe);
        Some((app.exe.clone(), name))
    }

    pub fn recent_capture_blocks(&self) -> Vec<RecentCaptureBlock> {
        self.recent_blocks.iter().cloned().collect()
    }

    pub(super) fn record_recent_block(
        &mut self,
        state: &ProtectedBlockState,
        runtime_reason: Option<&str>,
    ) {
        let now = Instant::now();
        let (name, exe) = match state.app.as_ref() {
            Some(app) if app.reason == winutil::ProtectedReason::DrmService => {
                (app.name.clone(), app.exe.clone())
            }
            Some(app) => (winutil::safe_app_label(&app.path, &app.exe), app.exe.clone()),
            None => ("Unknown app".to_string(), String::new()),
        };
        let ignorable = !state.from_runtime
            && state
                .app
                .as_ref()
                .is_some_and(|a| a.reason == winutil::ProtectedReason::DisplayAffinity && !a.exe.is_empty());
        let reason = winutil::describe_capture_block(
            state.app.as_ref(),
            state.from_runtime,
            runtime_reason,
        );

        if let Some(front) = self.recent_blocks.front_mut() {
            if front.exe.eq_ignore_ascii_case(&exe)
                && front.name == name
                && front.reason == reason
            {
                front.last_seen = now;
                front.ignorable = ignorable;
                return;
            }
        }
        self.recent_blocks.retain(|b| {
            !(b.exe.eq_ignore_ascii_case(&exe) && b.name == name && b.reason == reason)
        });
        self.recent_blocks.push_front(RecentCaptureBlock {
            name,
            exe,
            reason,
            ignorable,
            last_seen: now,
        });
        self.recent_blocks.truncate(MAX_RECENT_BLOCKS);
    }

    pub fn ignore_blocked_app(&mut self, exe: &str, name: &str) {
        self.mutate_settings(|s| s.ignore_block_app(exe, name));
        let matches = self
            .protected_block
            .as_ref()
            .and_then(|b| b.app.as_ref())
            .is_some_and(|a| a.exe.eq_ignore_ascii_case(exe));
        if matches {
            self.protected_block = None;
            self.block_alert = None;
            self.video_recorder.clear_block();
            self.tray_dirty = true;
            self.check_game(false);
        }
    }

    fn protected_app_for_manual(&self, s: &Settings) -> Option<String> {
        if let Some(name) = self.protected_app_name() {
            return Some(name.to_string());
        }
        if self.protected_block.is_some() {
            return Some("An open app".to_string());
        }
        let ignored = s.ignored_block_exes();
        winutil::find_protected_app(capture_monitor(s), &ignored).map(|a| a.name)
    }

    fn manual_shortcut(&mut self) {
        if self.manual_active() {
            self.stop_manual();
        } else if let Some(app_name) = self.protected_app_for_manual(&self.snapshot_settings()) {
            self.confirm_desktop = None;
            self.show_or_defer_info(
                "Can't record right now",
                &format!("{app_name} prevents screen recording."),
            );
        } else if self.status() == AppStatus::Listening && self.settings.read().use_video_mode() {
            self.start_manual();
        } else if self
            .confirm_desktop
            .take()
            .is_some_and(|at| at.elapsed() < Duration::from_secs(4))
        {
            self.start_manual();
        } else if !self.has_live_prompt() {
            self.confirm_desktop = Some(Instant::now());
            let display = self.settings.read().video_monitor.max(1);
            self.show_info_for(
                "Record desktop?",
                &format!("Press again to record display {display}"),
                Duration::from_secs(4),
            );
        }
    }

    pub fn start_manual(&mut self) {
        if self.setup_pending {
            return;
        }
        self.confirm_desktop = None;
        let s = self.snapshot_settings();
        if let Some(app_name) = self.protected_app_for_manual(&s) {
            self.show_or_defer_info(
                "Can't record right now",
                &format!("{app_name} prevents screen recording."),
            );
            return;
        }
        let desktop = self.status() != AppStatus::Listening || !s.use_video_mode();
        if self.closing_game
            || self.manual.is_some()
            || version::design_preview()
            || (!desktop && !self.can_save_clip_now())
        {
            return;
        }
        let mut manual_settings = s.clone();
        if desktop && manual_settings.uses_app_audio_capture() && manual_settings.capture_active_game_audio {
            let fg = winutil::foreground_window();
            if let Some((_, target)) = resolve_game_with_target(
                &manual_settings,
                fg.as_ref(),
                || capture_monitor(&manual_settings),
                winutil::open_windows,
                &mut self.last_gate_reason,
            ) {
                manual_settings.select_game_target(Some(target));
            }
        }
        match super::video_recorder::manual::Session::begin_with_live_settings(
            self.video_recorder.clone(),
            self.engine.recorder.clone(),
            &manual_settings,
            if desktop {
                None
            } else {
                Some(Arc::clone(&self.settings_snapshot))
            },
            if desktop {
                String::new()
            } else {
                self.game.clone().unwrap_or_default()
            },
            desktop,
        ) {
            Ok(session) => {
                self.recording_started = false;
                self.manual_blocked_app = None;
                self.manual = Some(session);
                self.tray_dirty = true;
            }
            Err(e) => self.show_or_defer_info("Manual recording failed", &e.to_string()),
        }
    }

    pub fn stop_manual(&self) {
        if let Some(session) = &self.manual {
            session
                .stop
                .lock()
                .get_or_insert_with(|| session.clock.elapsed().as_secs_f64());
        }
    }

    fn collect_manual(&mut self, drain: bool) {
        if drain {
            self.stop_manual();
        }
        if !drain
            && !self.recording_started
            && self.manual.as_ref().is_some_and(|m| {
                !m.worker.is_finished() && m.start.lock().is_some() && m.stop.lock().is_none()
            })
        {
            self.recording_started = true;
            self.tray_dirty = true;
            self.show_or_defer_info("Recording started", "Stop from Home or the system tray");
        }
        if !self
            .manual
            .as_ref()
            .is_some_and(|s| drain || s.worker.is_finished())
        {
            return;
        }
        let session = self.manual.take().unwrap();
        let blocked_by = self.manual_blocked_app.take();
        let shared = session.desktop
            && self.status() == AppStatus::Listening
            && self.settings.read().use_video_mode();
        self.pause_confirm = None;
        self.tray_dirty = true;
        self.last_game_check = Instant::now() - Duration::from_secs(2);
        match session.worker.join() {
            Ok(Ok(Some(saved))) => {
                let entry = HistoryEntry {
                    title: String::new(),
                    time: session.time,
                    sound: String::new(),
                    source: "Manual recording".into(),
                    game: session.game,
                    score: 0.,
                    auto: false,
                    length: saved.seconds,
                    status: "saved".into(),
                    file: saved.path.to_string_lossy().into_owned(),
                    why: String::new(),
                    favorite: false,
                    cleanup: None,
                    file_id: None,
                    runtime_id: 0,
                };
                if !self.append_history(entry) {
                    self.show_or_defer_info(
                        "Recording saved outside history",
                        &saved.path.display().to_string(),
                    );
                } else if let Some(app_name) = blocked_by {
                    self.show_or_defer_info(
                        "Recording stopped",
                        &format!(
                            "Saved what was recorded before {app_name} prevented screen recording."
                        ),
                    );
                } else if let Some(reason) = saved.interrupted {
                    self.show_or_defer_info(
                        "Recording stopped early",
                        &format!("Partial video saved. {reason}"),
                    );
                } else {
                    self.show_or_defer_info("Recording saved", "Available in your Library");
                }
            }
            Ok(Ok(None)) => {
                if let Some(app_name) = blocked_by {
                    self.show_or_defer_info(
                        "Can't record right now",
                        &format!("{app_name} prevents screen recording."),
                    );
                } else {
                    self.show_or_defer_info(
                        "Manual recording failed",
                        "Stopped before the first frame was ready.",
                    );
                }
            }
            Ok(Err(e)) => {
                if let Some(app_name) = blocked_by {
                    self.show_or_defer_info(
                        "Can't record right now",
                        &format!("{app_name} prevents screen recording."),
                    );
                } else {
                    self.show_or_defer_info("Manual recording failed", &e.to_string());
                }
            }
            Err(_) => {
                self.show_or_defer_info("Manual recording failed", "The recording worker stopped")
            }
        }
        if shared {
            self.sync_video_recorder();
        }
        if let Some(change) = self.recording_change.take().filter(|c| c.confirmed) {
            self.mutate_settings(|s| {
                RecordingChange::transfer(&change.before, &change.after, Some(s));
            });
        }
    }

    /// Poll on each exit tick. The writer owns the file and can take time to finalize it.
    pub fn manual_exit_ready(&mut self) -> bool {
        self.stop_manual();
        if !self.engine.is_gated() {
            self.engine.set_gated(true);
        }
        if let Some(session) = &self.manual {
            session.share_game_video(&self.video_recorder, false, 0.);
        }
        self.collect_manual(false);
        if self.manual.is_some() {
            return false;
        }
        self.queue_pending_highlight();
        self.queue_accepted_forwards();
        self.drain_screenshots(false);
        while let Ok(res) = self.video_save_rx.try_recv() {
            self.on_video_saved_inner(res, false, false);
        }
        self.poll_history(false);
        let done = !self.has_accepted_unfinished_saves() && self.history_writer.is_none();
        if done {
            self.pending_capture_sync = None;
        }
        done
    }

    pub fn sync_video_recorder(&self) {
        if self.pending_capture_sync.is_some() {
            return;
        }
        let s = self.settings.read().clone();
        self.video_recorder.set_drive_buffer(s.long_buffer_on_drive);
        let should_run = s.use_video_mode()
            && s.running
            && !self.engine.is_gated()
            && self.protected_block.is_none();
        if let Some(session) = self.manual.as_ref().filter(|m| m.desktop) {
            session.share_game_video(
                &self.video_recorder,
                should_run,
                f64::from(s.audio_clip_length) + 3.,
            );
            if should_run {
                return;
            }
        }
        let defer_clear = self.in_flight_video_saves > 0
            || self
                .forward_clips
                .iter()
                .any(|fc| fc.settings.use_video_mode());
        // If capture is stopped with a deferred buffer waiting on in-flight video savers,
        // wait until those savers drain before starting a new stream (which clears the ring).
        if should_run && defer_clear && !self.video_recorder.is_running() {
            return;
        }
        self.video_recorder
            .sync_with_defer_clear(should_run, defer_clear, &s);
    }

    fn sync_buffer_retention(&self) {
        let back = self.settings.read().audio_clip_length as f64;
        let mut earliest: Option<f64> = None;
        let mut consider = |ts: f64| {
            earliest = Some(earliest.map_or(ts, |cur| cur.min(ts)));
        };
        let active_prompt = self.pending.is_some()
            || self.toast.as_ref().is_some_and(|t| {
                !t.is_test && matches!(t.mode, ToastMode::Ask | ToastMode::Pending)
            });
        if active_prompt {
            if let Some(m) = self.moment.as_ref() {
                consider(m.rec_trigger_ts - back);
            }
        }
        for fc in &self.forward_clips {
            consider(fc.start_rec_ts);
        }
        for &start_ts in self.in_flight_save_pins.values() {
            consider(start_ts);
        }
        self.engine.recorder.set_retain_since(earliest);
        // Also here, because an unplugged mic no longer delivers audio to the capture thread.
        if self.settings.read().exclude_mic_from_clips {
            self.engine.recorder.drop_excluded_mics();
        }
        self.video_recorder.set_retain_since(earliest);
    }

    fn latest_buffered_ts(&self, is_video: bool) -> Option<f64> {
        if is_video {
            self.video_recorder
                .latest_buffered_ts()
                .or_else(|| self.engine.recorder.latest_buffered_ts())
        } else {
            self.engine.recorder.latest_buffered_ts()
        }
    }

    fn has_accepted_unfinished_saves(&self) -> bool {
        !self.forward_clips.is_empty()
            || !self.screenshot_workers.is_empty()
            || self.in_flight_video_saves > 0
            || !self.video_save_rx.is_empty()
            || (self.save_queue.is_none()
                && self.video_save_workers.iter().any(|h| !h.is_finished()))
    }

    /// Returns `true` while a queued auto-save countdown, accepted forward clips, or
    /// background video saves have not finished. Does not include unconfirmed `Ask` prompts.
    pub fn has_unfinished_saves(&self) -> bool {
        self.manual.is_some() || self.highlight_pending()
    }

    pub fn highlight_pending(&self) -> bool {
        self.pending.is_some() || self.has_accepted_unfinished_saves()
    }

    fn finish_accepted_saves(&mut self) {
        self.drain_screenshots(true);
        self.queue_accepted_forwards();
        self.drain_clip_queue();
    }

    fn queue_accepted_forwards(&mut self) {
        let pending_forwards = std::mem::take(&mut self.forward_clips);
        if !pending_forwards.is_empty() {
            let now_rec = self.engine.recorder.now_secs();
            for fc in pending_forwards {
                let latest = self.latest_buffered_ts(fc.settings.use_video_mode());
                let available_end = now_rec.max(latest.unwrap_or(now_rec));
                let clamped = fc.target_rec_ts.min(available_end);
                let end_rec_ts = if clamped <= fc.start_rec_ts {
                    fc.target_rec_ts
                } else {
                    clamped
                };
                self.finish_clip_window_with_settings(
                    fc.settings,
                    fc.start_rec_ts,
                    end_rec_ts,
                    &fc.sound_key,
                    &fc.game_name,
                    fc.moment,
                    fc.silent,
                    fc.toast_id,
                );
            }
        }
    }

    fn drain_clip_queue(&mut self) {
        self.save_queue.take();
        let workers = std::mem::take(&mut self.video_save_workers);
        for handle in workers {
            let _ = handle.join();
        }

        while let Ok(res) = self.video_save_rx.try_recv() {
            self.on_video_saved_inner(res, false, false);
        }
        self.in_flight_video_saves = 0;
        self.in_flight_save_pins.clear();
        self.sync_buffer_retention();

        if self.history_dirty {
            self.retry_save_history();
        }
    }

    /// Accept any queued auto-save countdown (`self.pending`), finalize all accepted forward clips
    /// up to the current buffer position, wait for all background video mux threads to finish,
    /// drain results into history, and retry any unsaved history writes. Does not accept unconfirmed
    /// `Ask` prompts. Safe to call repeatedly before quit, update-restart, or teardown.
    pub fn finish_saves(&mut self) {
        self.collect_manual(true);
        self.finish_highlights();
        self.poll_history(true);
    }

    fn finish_highlights(&mut self) {
        self.queue_pending_highlight();
        self.finish_accepted_saves();
    }

    fn queue_pending_highlight(&mut self) {
        if self.pending.take().is_some() {
            self.voice.stop();
            let s = self.settings.read().clone();
            let toast_id = self.toast.as_ref().map(|t| t.id);
            if let Some(moment) = self.moment.take() {
                let sound_key = moment.sound.clone();
                let game_name = moment.game.clone().unwrap_or_default();
                let now_rec = self.engine.recorder.now_secs();
                let back = (s.audio_clip_length as f64).max(1.0);
                let start_rec_ts = moment.rec_trigger_ts - back;
                let target_rec_ts = moment.rec_trigger_ts + s.audio_clip_forward as f64;
                let latest = self.latest_buffered_ts(s.use_video_mode());
                let available_end = now_rec.max(latest.unwrap_or(now_rec));
                let clamped = target_rec_ts.min(available_end);
                let end_rec_ts = if clamped <= start_rec_ts {
                    target_rec_ts
                } else {
                    clamped
                };
                self.finish_clip_window_with_settings(
                    s,
                    start_rec_ts,
                    end_rec_ts,
                    &sound_key,
                    &game_name,
                    Some(moment),
                    false,
                    toast_id,
                );
            }
        }
    }

    pub fn status(&self) -> AppStatus {
        if !self.settings.read().running {
            AppStatus::Paused
        } else if self.protected_block.is_some() {
            AppStatus::Blocked
        } else if self.engine.is_gated() {
            AppStatus::Waiting
        } else {
            AppStatus::Listening
        }
    }

    /// Returns `true` when there is buffered video/audio available to save right now.
    pub fn can_save_clip_now(&self) -> bool {
        if self.status() != AppStatus::Listening {
            return false;
        }
        let s = self.settings.read();
        let now = self.engine.recorder.now_secs();
        let window = now - f64::from(s.audio_clip_length.max(5))..now;
        if s.use_video_mode() {
            self.video_recorder.buffered_range(window).is_some()
        } else {
            let mix = super::recorder::AudioMixConfig::from_settings(&s);
            self.engine
                .recorder
                .buffered_range_with_mix(window, &mix)
                .is_some()
        }
    }

    /// Returns `(count, max_remaining_secs)` while one or more accepted clips are still
    /// capturing their forward window.
    pub fn finishing_clip_progress(&self) -> Option<(usize, u32)> {
        if self.forward_clips.is_empty() {
            return None;
        }
        let now_rec = self.engine.recorder.now_secs();
        let max_rem = self
            .forward_clips
            .iter()
            .map(|fc| (fc.target_rec_ts - now_rec).max(0.0))
            .fold(0.0_f64, f64::max);
        let secs = max_rem.ceil().max(1.0) as u32;
        Some((self.forward_clips.len(), secs))
    }

    pub fn snapshot_settings(&self) -> Settings {
        self.settings.read().clone()
    }

    /// Cheap zero-copy shared snapshot of current settings (one atomic refcount bump).
    pub fn settings_arc(&self) -> Arc<Settings> {
        Arc::clone(&self.settings_snapshot.read())
    }

    fn refresh_settings_snapshot(&self) -> Arc<Settings> {
        let snap = Arc::new(self.settings.read().clone());
        *self.settings_snapshot.write() = Arc::clone(&snap);
        snap
    }

    pub fn snapshot_telemetry(&self) -> std::collections::HashMap<SourceKey, SourceTelemetry> {
        self.engine.snapshot_telemetry()
    }

    pub fn mutate_profile(
        &mut self,
        key: Option<&str>,
        edit: impl FnOnce(&mut config::DetectionProfile),
    ) {
        self.mutate_settings(|s| edit(s.profile_mut(key)));
    }

    pub fn confirm_recording_change(&self) -> bool {
        self.recording_change
            .as_ref()
            .is_some_and(|change| !change.confirmed)
    }

    pub fn resolve_recording_change(&mut self, apply: bool) {
        if !apply {
            self.recording_change = None;
        } else if let Some(change) = &mut self.recording_change {
            change.confirmed = true;
            self.stop_manual();
        }
    }

    pub fn mutate_settings(&mut self, f: impl FnOnce(&mut Settings)) {
        let before = self.settings.read().clone();
        let mut next = before.clone();
        f(&mut next);
        if self.setup_pending {
            next.running = false;
        }
        if let Some(session) = &self.manual {
            if RecordingChange::transfer(&before, &next, None) {
                if !self.recording_change.as_ref().is_some_and(|c| c.confirmed) {
                    self.recording_change = Some(RecordingChange {
                        before,
                        after: next,
                        confirmed: session.stop.lock().is_some(),
                    });
                }
                return;
            }
        }
        {
            let mut s = self.settings.write();
            *s = next;
            if super::version::design_preview() {
                s.running = false;
                drop(s);
                self.refresh_settings_snapshot();
                return;
            }
            if s.cleanup_days != 0
                && (before.cleanup_days == 0 || s.cleanup_days < before.cleanup_days)
            {
                // Give older eligible recordings the full warning window after a shorter selection.
                s.cleanup_earliest = Local::now().timestamp() + 3 * clips::DAY;
            }
        }
        let after = self.refresh_settings_snapshot();
        self.settings_dirty_at = Some(Instant::now());

        // Stop capturing from the previous source immediately while preserving already-buffered
        // footage for in-flight saves; the new source starts as soon as those saves drain.
        if self.has_accepted_unfinished_saves() && RecordingChange::transfer(&before, &after, None)
        {
            let synced = self
                .pending_capture_sync
                .get_or_insert_with(|| before.clone())
                .clone();
            self.queue_accepted_forwards();
            let audio_app_exes_changed = before.audio_apps.len() != after.audio_apps.len()
                || before
                    .audio_apps
                    .iter()
                    .zip(after.audio_apps.iter())
                    .any(|(a, b)| !a.exe.eq_ignore_ascii_case(&b.exe));
            let audio_changed = (before.running && !after.running)
                || before.listen_mic != after.listen_mic
                || before.mic_device != after.mic_device
                || before.outputs != after.outputs
                || before.audio_capture_mode != after.audio_capture_mode
                || before.capture_active_game_audio != after.capture_active_game_audio
                || audio_app_exes_changed
                || (!before.game_only && after.game_only);
            let video_changed = (before.running && !after.running)
                || before.clip_mode != after.clip_mode
                || before.video_monitor != after.video_monitor
                || before.video_display_id != after.video_display_id
                || before.video_resolution != after.video_resolution
                || before.video_fps != after.video_fps
                || before.video_bitrate_mbps != after.video_bitrate_mbps
                || before.video_format != after.video_format
                || (!before.game_only && after.game_only);
            if before.running && !after.running {
                self.cancel_pending();
                self.engine.set_gated(true);
                self.engine.unload_tagger();
            } else if !before.game_only && after.game_only {
                self.engine.set_gated(true);
            }
            if audio_changed {
                self.engine.stop_unwanted_keep_buffers();
            }
            if video_changed {
                self.video_recorder
                    .sync_with_defer_clear(false, true, &synced);
            }
            self.tray_dirty = true;
            return;
        }

        if self.toast.as_ref().is_some_and(|toast| {
            !toast.is_test && matches!(toast.mode, ToastMode::Ask | ToastMode::Pending)
        }) && self.moment.as_ref().is_some_and(|moment| {
            detects_moment(&before, &moment.sound) && !detects_moment(&after, &moment.sound)
        }) {
            self.pending = None;
            self.moment = None;
            self.dismiss_toast();
        }

        let audio_will_clear = before.running && !after.running;
        let video_will_reset = (before.running && !after.running)
            || before.clip_mode != after.clip_mode
            || before.video_monitor != after.video_monitor
            || before.video_display_id != after.video_display_id
            || before.video_resolution != after.video_resolution
            || before.video_fps != after.video_fps
            || before.video_bitrate_mbps != after.video_bitrate_mbps
            || before.video_format != after.video_format;
        if audio_will_clear {
            self.cancel_pending();
        }
        if (audio_will_clear || video_will_reset) && self.has_accepted_unfinished_saves() {
            self.finish_accepted_saves();
        }

        if before.running != after.running
            || before.clip_mode != after.clip_mode
            || before.game_only != after.game_only
            || before.video_monitor != after.video_monitor
            || before.video_display_id != after.video_display_id
        {
            self.check_game(true);
        }
        let audio_app_exes_changed = before.audio_apps.len() != after.audio_apps.len()
            || before
                .audio_apps
                .iter()
                .zip(after.audio_apps.iter())
                .any(|(a, b)| !a.exe.eq_ignore_ascii_case(&b.exe));
        if before.running != after.running
            || before.listen_mic != after.listen_mic
            || before.mic_device != after.mic_device
            || before.outputs != after.outputs
            || before.audio_capture_mode != after.audio_capture_mode
            || before.capture_active_game_audio != after.capture_active_game_audio
            || audio_app_exes_changed
        {
            self.engine.sync();
        }
        if before.clip_mode != after.clip_mode
            || before.running != after.running
            || before.video_monitor != after.video_monitor
            || before.video_display_id != after.video_display_id
            || before.video_resolution != after.video_resolution
            || before.video_fps != after.video_fps
            || before.video_bitrate_mbps != after.video_bitrate_mbps
            || before.video_format != after.video_format
            || before.skip_unchanged_frames != after.skip_unchanged_frames
            || before.long_buffer_on_drive != after.long_buffer_on_drive
            || before.video_capture_cursor != after.video_capture_cursor
            || before.audio_clip_length != after.audio_clip_length
            || before.ignored_block_apps != after.ignored_block_apps
        {
            self.sync_video_recorder();
        }
        if before.audio_clip_length != after.audio_clip_length
            || before.exclude_mic_from_clips != after.exclude_mic_from_clips
        {
            self.sync_buffer_retention();
        }
        if before.tray_status_colors != after.tray_status_colors {
            self.tray_dirty = true;
        }
        if before.running != after.running {
            self.tray_dirty = true;
            if !after.running {
                self.cancel_pending();
                self.engine.unload_tagger();
            }
        }
        if !after.has_active_triggers() && before.has_active_triggers() {
            self.engine.unload_tagger();
        }
        if before.running != after.running
            || before.game_only != after.game_only
            || before.video_monitor != after.video_monitor
            || before.video_display_id != after.video_display_id
            || before.clip_mode != after.clip_mode
            || before.games != after.games
            || before.ignored_games != after.ignored_games
            || before.ignored_block_apps != after.ignored_block_apps
            || before.auto_add_games != after.auto_add_games
        {
            self.check_game(true);
        }
        if (!screenshot_enabled(&before) && screenshot_enabled(&after))
            || before.custom_screenshot_phrases != after.custom_screenshot_phrases
            || before.screenshot_phrases_off != after.screenshot_phrases_off
        {
            // Do not reinterpret speech from before the user enabled screenshots.
            self.voice.reset_stream_and_preroll();
        }
        if before.voice_cancel != after.voice_cancel
            || before.voice_screenshot != after.voice_screenshot
            || before.hype_phrases != after.hype_phrases
            || before.running != after.running
            || before.voice_lite_mode != after.voice_lite_mode
        {
            self.sync_voice_model();
        }
        if before.voice_cancel && !after.voice_cancel {
            self.voice.stop();
        }
        if before.hotkey != after.hotkey
            || before.pause_hotkey != after.pause_hotkey
            || before.recording_hotkey != after.recording_hotkey
            || before.screenshot_hotkey != after.screenshot_hotkey
        {
            self.register_hotkeys();
        }
        if before.pad_button != after.pad_button {
            self.update_pads();
        }
        if (before.position != after.position
            || before.monitor != after.monitor
            || before.popup_size != after.popup_size)
            && self.toast.is_some()
        {
            if let Some(t) = self.toast.as_mut() {
                if t.is_test && t.expires_at.is_some() {
                    let secs = after.popup_seconds.clamp(2, 30) as f64;
                    t.expires_at = Some(Instant::now() + Duration::from_secs_f64(secs));
                }
            }
            self.toast_dirty = true;
        }
        if !before.check_updates && after.check_updates && Updater::supported() {
            self.scheduled_update_at = Some(Instant::now() + Duration::from_millis(500));
        }
    }

    pub fn register_hotkeys(&self) {
        if super::version::design_preview() {
            return;
        }
        let s = self.settings.read();
        self.hotkeys.register(
            &s.hotkey,
            &s.pause_hotkey,
            &s.screenshot_hotkey,
            &s.recording_hotkey,
        );
    }

    pub fn start_record_hotkey(&self, setting: &str) {
        self.hotkeys.start_recording(setting);
    }

    pub fn finish_record_hotkey(&mut self, setting: &str, combo: &str) -> bool {
        if self.hotkeys.take_recording(setting) {
            self.apply_recorded_hotkey(setting, combo);
            // In-window capture only wins if WH_KEYBOARD_LL didn't catch the keypress
            // (e.g. Windows silently unhooked it). Reinstall the global hook immediately.
            self.hotkeys.reinstall_hook();
            true
        } else {
            false
        }
    }

    pub fn cancel_record_hotkey(&self) {
        self.hotkeys.cancel_recording();
    }

    pub fn recording_hotkey(&self) -> Option<String> {
        self.hotkeys.is_recording()
    }

    pub fn update_pads(&self) {
        let has_btn = self.settings.read().pad_button.is_some();
        self.gamepad
            .set_active(has_btn || self.pad_capture_until.is_some());
    }

    pub fn start_pad_capture(&mut self) {
        self.pad_capture_until = Some(Instant::now() + Duration::from_secs(10));
        self.update_pads();
    }

    pub fn stop_pad_capture(&mut self) {
        self.pad_capture_until = None;
        self.update_pads();
    }

    pub fn is_pad_capturing(&self) -> bool {
        self.pad_capture_until.is_some()
    }

    // Preview has no capture loop. Only process test interactions and device discovery.
    pub fn tick_preview_toast(&mut self) {
        while let Ok(event) = self.hotkey_rx.try_recv() {
            if let HotkeyEvent::Recorded { setting, combo } = event {
                self.apply_recorded_hotkey(&setting, &combo);
            }
        }
        while let Ok(event) = self.engine_rx.try_recv() {
            if let EngineEvent::Devices(list) = event {
                self.devices = list;
            }
        }
        self.drain_toast_actions();
        self.expire_toasts();
    }

    fn drain_toast_actions(&mut self) {
        // 5. Drain toast actions (validated against current toast ID)
        while let Ok(act) = self.toast_action_rx.try_recv() {
            match act {
                ToastAction::Clip(id) => {
                    let actionable = self
                        .toast
                        .as_ref()
                        .map(|t| {
                            t.id == id && matches!(t.mode, ToastMode::Ask | ToastMode::Pending)
                        })
                        .unwrap_or(false);
                    if actionable {
                        self.clip();
                    }
                }
                ToastAction::NotFunny(id) => {
                    let actionable = self
                        .toast
                        .as_ref()
                        .map(|t| {
                            t.id == id && matches!(t.mode, ToastMode::Ask | ToastMode::Pending)
                        })
                        .unwrap_or(false);
                    if actionable {
                        self.on_not_funny();
                    }
                }
                ToastAction::Open(id) | ToastAction::Close(id) => {
                    let Some(toast) = self.toast.as_ref().filter(|t| t.id == id) else {
                        continue;
                    };
                    if let Some(entry) = toast
                        .entry_id
                        .filter(|_| matches!(act, ToastAction::Open(_)))
                    {
                        self.open_screenshot =
                            self.history.iter().find(|e| e.runtime_id == entry).cloned();
                        self.dismiss_toast();
                    } else {
                        self.on_toast_close();
                    }
                }
            }
        }
    }

    fn expire_toasts(&mut self) {
        // 8. Toast expiration timer & deferred toast delivery
        if let Some(t) = &self.toast {
            if let Some(exp) = t.expires_at {
                if Instant::now() >= exp {
                    self.dismiss_toast();
                }
            }
        }
        self.deliver_deferred_toasts();
        self.deliver_clipped();
        self.finish_clip_copy();
    }

    /// Wait outside the controller lock. Readiness leaves the event for tick().
    pub fn paused_waiter(&self) -> impl Fn() + 'static {
        let hotkeys = self.hotkey_rx.clone();
        let pads = self.pad_rx.clone();
        let actions = self.toast_action_rx.clone();
        move || {
            let mut inputs = crossbeam_channel::Select::new();
            inputs.recv(&hotkeys);
            inputs.recv(&pads);
            inputs.recv(&actions);
            let _ = inputs.ready_timeout(Duration::from_millis(250));
        }
    }

    /// A full drive or a locked file must not lose the change. Keep trying and say so.
    fn finish_settings_save(&mut self, result: std::io::Result<()>) {
        match result {
            Ok(()) => {
                self.settings_dirty_at = None;
                self.settings_save_failed = false;
            }
            Err(e) => {
                if !self.settings_save_failed {
                    log::warn!("Couldn't save settings, retrying: {e}");
                }
                self.settings_save_failed = true;
                self.settings_dirty_at = Some(Instant::now() + SETTINGS_RETRY);
            }
        }
    }

    pub fn can_idle_in_tray(&self) -> bool {
        !self.settings.read().running
            && self.toast.is_none()
            && self.clipped.is_none()
            && self.clip_copy.is_none()
            && self.pad_capture_until.is_none()
            && self.settings_dirty_at.is_none()
            && self.history_writer.is_none()
            && self.cleanup_job.is_none()
            && !self.closing_game
            && !self.has_unfinished_saves()
    }

    /// Main periodic tick. Paused tray sessions can wait longer between ticks.
    pub fn tick(&mut self, ui_visible: bool) {
        self.poll_history(false);
        if self.setup_pending {
            while let Ok(ev) = self.engine_rx.try_recv() {
                if let EngineEvent::Devices(list) = ev {
                    self.on_devices(list);
                }
            }
            return;
        }
        let (game_only, video_active) = {
            let s = self.settings.read();
            super::crashlog::set_activity(
                !s.running,
                self.engine.is_gated(),
                s.use_video_mode(),
                self.in_flight_video_saves > 0,
            );
            (s.game_only, s.running && s.use_video_mode())
        };
        let runtime_blocked = self.video_recorder.capture_block().is_some()
            || self
                .manual
                .as_ref()
                .is_some_and(|m| m.video.capture_block().is_some());
        // Check the foreground before processing queued triggers or finishing a clip.
        let interval = if game_only {
            Duration::from_millis(150)
        } else if video_active || self.manual.is_some() {
            Duration::from_millis(500)
        } else {
            Duration::from_secs(1)
        };
        if runtime_blocked || self.last_game_check.elapsed() >= interval {
            self.last_game_check = Instant::now();
            self.check_game(ui_visible);
        }
        // 1. Drain engine events
        while let Ok(ev) = self.engine_rx.try_recv() {
            match ev {
                EngineEvent::Devices(list) => self.on_devices(list),
                EngineEvent::Laugh { key, sound } => self.on_laugh(Some(key), &sound, None, None),
                EngineEvent::GroupLaugh { key, sound, others } => {
                    self.on_group_laugh(key, &sound, others)
                }
            }
        }

        // 2. Drain voice events
        while let Ok(ev) = self.voice_rx.try_recv() {
            self.on_voice(ev);
        }

        // 3. Drain hotkey events
        while let Ok(ev) = self.hotkey_rx.try_recv() {
            match ev {
                HotkeyEvent::ManualRecording => self.manual_shortcut(),
                HotkeyEvent::Clip => self.on_hotkey_pressed(),
                HotkeyEvent::Pause => self.toggle_pause(),
                HotkeyEvent::Screenshot => {
                    let s = self.settings_arc();
                    if s.running && !s.screenshot_hotkey.is_empty() {
                        self.take_screenshot(s, "Manual");
                    }
                }
                HotkeyEvent::Recorded { setting, combo } => {
                    self.apply_recorded_hotkey(&setting, &combo)
                }
            }
        }

        // 4. Drain controller events
        while let Ok(btn) = self.pad_rx.try_recv() {
            self.on_pad(btn);
        }

        self.drain_toast_actions();
        self.collect_manual(false);
        // 5c. Drain background video MP4 mux outcomes
        while let Ok(res) = self.video_save_rx.try_recv() {
            self.on_video_saved(res);
        }
        self.video_save_workers.retain(|h| !h.is_finished());
        self.drain_screenshots(false);
        if self.closing_game
            && !self.manual.as_ref().is_some_and(|m| !m.desktop)
            && !self.has_accepted_unfinished_saves()
        {
            self.check_game(ui_visible);
        }
        if !self.has_accepted_unfinished_saves() {
            if let Some(synced) = self.pending_capture_sync.take() {
                let current = self.snapshot_settings();
                if synced.running && !current.running {
                    self.cancel_pending();
                }
                self.check_game(true);
                self.engine.sync();
                self.sync_video_recorder();
                self.sync_voice_model();
                self.tray_dirty = true;
            }
        }

        // 6. Drain updater state
        while let Ok(st) = self.update_rx.try_recv() {
            self.on_update_state(st);
        }

        // 7. Auto-clip pending countdown & forward clip tail recording
        self.tick_pending();
        self.tick_forward_clips();
        self.sync_cancel_listening();

        self.expire_toasts();
        // 10. Pad capture timeout
        if let Some(until) = self.pad_capture_until {
            if Instant::now() >= until {
                self.stop_pad_capture();
            }
        }

        // 11. Periodic timers
        let now = Instant::now();
        if now.duration_since(self.last_health_check) >= Duration::from_secs(10) {
            let gap = now.duration_since(self.last_health_check);
            self.last_health_check = now;
            self.check_health(gap > Duration::from_secs(30));
        }

        if let Some(at) = self.scheduled_update_at {
            if now >= at {
                self.scheduled_update_at = None;
                self.last_update_check = now;
                if self.settings.read().check_updates
                    && !self.update_state.is_busy()
                    && self.update_state.ready_version().is_none()
                {
                    self.updater.check(false);
                }
            }
        } else if now.duration_since(self.last_update_check) >= Duration::from_secs(30 * 60) {
            self.last_update_check = now;
            if self.settings.read().check_updates
                && !self.update_state.is_busy()
                && self.update_state.ready_version().is_none()
            {
                self.updater.check(false);
            }
        }

        // 12. Debounced settings save (400 ms)
        if let Some(dirty_at) = self.settings_dirty_at {
            if now.duration_since(dirty_at) >= Duration::from_millis(400) {
                let s = self.settings.read().clone();
                self.finish_settings_save(config::save(&s));
            }
        }

        // 13. Retry failed clip history persistence automatically without blocking the UI thread
        if self.history_dirty && self.history_writer.is_none() {
            let due = self
                .last_history_retry
                .map(|t| now.duration_since(t) >= Duration::from_secs(5))
                .unwrap_or(true);
            if due {
                self.last_history_retry = Some(now);
                let _ = self.persist();
            }
        }

        if self.models_warm_until.is_some_and(|until| now >= until) {
            self.models_warm_until = None;
            if self.engine.is_gated() {
                self.engine.unload_tagger();
                self.sync_voice_model();
            }
        }

        if self
            .history_unread
            .as_ref()
            .is_some_and(|u| now >= u.retry_at)
        {
            self.retry_unread_history();
        }

        self.poll_cleanup(false);
        if now >= self.next_cleanup
            && self.cleanup_job.is_none()
            && self.history_unread.is_none()
            && !self.history_dirty
            && self.history_writer.is_none()
            && self.settings_dirty_at.is_none()
        {
            let (processed, target) = self.next_cleanup_target(Local::now().timestamp());
            if let Some(target) = target {
                self.cleanup_job = std::thread::Builder::new()
                    .name("recycle-cleanup".into())
                    .spawn(move || recycle_clip_files(vec![target], winutil::move_to_recycle_bin))
                    .ok();
            }
            self.next_cleanup =
                Instant::now() + Duration::from_secs(if processed { 5 } else { 60 });
        }
    }

    // The Recycle Bin can be slow, so the move runs on its own thread.
    fn poll_cleanup(&mut self, wait: bool) {
        if !self
            .cleanup_job
            .as_ref()
            .is_some_and(|job| wait || job.is_finished())
        {
            return;
        }
        if let Ok(result) = self.cleanup_job.take().unwrap().join() {
            self.finish_unsaved_cleanup(&result.removed);
        }
    }

    /// The Library file was locked at startup. Bring its titles and favorites back once it opens.
    fn retry_unread_history(&mut self) {
        let Some(first_new_id) = self.history_unread.as_ref().map(|u| u.first_new_id) else {
            return;
        };
        // One cheap look first. Reading waits briefly on a locked file.
        let path = version::history_path();
        let recovered = match std::fs::File::open(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => None,
            _ => Some(clips::recover_history(&path)).filter(|r| !r.unread),
        };
        let Some(mut recovered) = recovered else {
            self.history_unread = Some(UnreadHistory {
                first_new_id,
                retry_at: Instant::now() + UNREAD_RETRY,
            });
            return;
        };
        let norm = |file: &str| {
            file.trim()
                .trim_start_matches(r"\\?\")
                .replace('/', "\\")
                .to_lowercase()
        };
        let mut old_ids: HashMap<_, _> = self
            .history
            .iter()
            .filter(|e| e.runtime_id < first_new_id)
            .map(|e| ((norm(&e.file), e.time.clone()), e.runtime_id))
            .collect();
        for entry in &mut recovered.items {
            entry.runtime_id = old_ids
                .remove(&(norm(&entry.file), entry.time.clone()))
                .unwrap_or_else(|| {
                    self.next_history_id += 1;
                    self.next_history_id - 1
                });
        }
        let known: HashSet<_> = recovered.items.iter().map(|e| norm(&e.file)).collect();
        let added = std::mem::take(&mut self.history).into_iter().filter(|e| {
            e.runtime_id >= first_new_id && (e.file.is_empty() || !known.contains(&norm(&e.file)))
        });
        recovered.items.extend(added);
        self.history = recovered.items;
        self.history_unread = None;
        self.history_recovered = recovered.warning;
        self.storage_cache.invalidate();
        log::info!("Library file opened after a retry");
        if self.persist() {
            self.mark_history_changed();
        } else {
            self.mark_history_save_failed("Library changes not saved. Retrying automatically.");
        }
    }

    // Limit each pass to one item. A locked or moved clip must not block later clips.
    #[cfg(test)]
    fn cleanup_one(
        &mut self,
        now: i64,
        recycle: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> bool {
        let (processed, target) = self.next_cleanup_target(now);
        if let Some((id, file)) = target {
            if recycle_clip_file(&file, recycle).is_ok() {
                self.finish_unsaved_cleanup(&[id]);
            }
        }
        processed
    }

    fn next_cleanup_target(&mut self, now: i64) -> (bool, Option<(u64, String)>) {
        let (days, earliest) = {
            let s = self.settings.read();
            (s.cleanup_days, s.cleanup_earliest)
        };
        if days == 0 {
            return (false, None);
        }
        let Some(entry) = self.history.iter().find(|e| {
            e.runtime_id > self.cleanup_cursor
                && Some(e.runtime_id) != self.playing_clip
                && e.cleanup_deadline(days, earliest)
                    .is_some_and(|due| due <= now)
        }) else {
            self.cleanup_cursor = 0;
            return (false, None);
        };
        let id = entry.runtime_id;
        self.cleanup_cursor = id;
        if self
            .history
            .iter()
            .any(|other| other.runtime_id != id && same_clip_path(&other.file, &entry.file))
            || !entry
                .cleanup
                .as_ref()
                .is_some_and(|stamp| stamp.matches(&entry.file))
        {
            return (true, None);
        }
        (true, Some((id, entry.file.clone())))
    }
}
