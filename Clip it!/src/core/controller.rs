//! Central application controller: wires together the audio engine, voice commands,
//! global hotkeys, controller buttons, game detection, clip history,
//! auto-clip countdown, health checks, diagnostics, and native toast overlay state.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Local;
use crossbeam_channel::{unbounded, Receiver, Sender};
use parking_lot::RwLock;

use super::clips::{
    self, HistoryEntry, StorageCache,
    VideoThumbnailCache, WavEnvelopeCache,
};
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
        if let Some(newer) = super::updater::replacement_for(&self.feed, &self.version, info.is_installer, true) {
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
                log::info!("moved clip file to Recycle Bin: {}", file);
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && !p.exists() => {
                log::info!("clip file was already missing before Recycle Bin move: {}", file);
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
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => {
            log::warn!("Couldn't inspect clip file {} before Recycle Bin move: {}", file, e);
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

#[derive(Debug, Clone)]
struct ProtectedBlockState {
    app: Option<winutil::ProtectedApp>,
    since: Instant,
    /// Last check that still found the app, so a page change can't flap capture.
    last_seen: Instant,
    foreground_at_block: Option<(u32, String)>,
}

pub(crate) fn protected_warning_message(app_name: Option<&str>) -> String {
    match app_name.filter(|n| !n.is_empty()) {
        Some(name) => format!(
            "{name} is open and prevents screen recording. Close or minimize it to resume clipping."
        ),
        None => {
            "An open app prevents screen recording. Close or minimize it to resume clipping."
                .to_string()
        }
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
            Self::WriteError { is_video: true } => ("Clip didn't save", "Couldn't write video file"),
            Self::WriteError { is_video: false } => ("Clip didn't save", "Couldn't write audio file"),
            Self::QueueFull => ("Clip couldn't be saved", "Too many clips waiting to finish. Check storage speed."),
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
    if window.pid == std::process::id() { return (None, "Clip it! window"); }
    if exe.is_empty() { return (None, "executable unavailable"); }
    if winutil::SYSTEM_EXES.contains(&window.exe.as_str()) { return (None, "system window"); }
    if s.ignored_games.iter().any(|g| g.exe == exe) { return (None, "ignored game"); }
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
    if !s.auto_add_games { return (None, "untracked, automatic detection off"); }
    let reason = if window.minecraft_java {
        "Minecraft Java window"
    } else if winutil::is_library_game(&window.path) {
        "game library path"
    } else {
        return (None, "untracked, no game library or Minecraft match");
    };
    (Some(GameEntry { exe: exe.to_owned(), name: window.game_name() }), reason)
}

/// Display 1 follows Windows' main display, so a new monitor or a different port keeps recording.
/// Any other display is remembered by identity because its number changes with the layout.
fn pin_display(settings: &mut Settings) {
    if settings.video_monitor <= 1 {
        settings.video_display_id.clear();
    } else if settings.video_display_id.is_empty() {
        if let Some(m) = winutil::enumerate_monitors().iter().find(|m| m.index == settings.video_monitor) {
            settings.video_display_id = m.display_id();
        }
    }
}

fn capture_monitor(settings: &Settings) -> Option<isize> {
    let monitors = winutil::enumerate_monitors();
    monitors
        .iter().find(|m| m.matches_capture(settings.video_monitor, &settings.video_display_id))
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

fn resolve_game(
    settings: &Settings,
    foreground: Option<&AppWindow>,
    target: impl FnOnce() -> Option<isize>,
    open_windows: impl FnOnce() -> Vec<AppWindow>,
    last_gate: &mut Option<(String, &'static str)>,
) -> Option<GameEntry> {
    if let Some(fg) = foreground {
        let (game, reason) = classify_window(settings, fg);
        let wrong_display = game.is_some() && settings.game_only && settings.use_video_mode()
            && target() != Some(fg.monitor);
        if settings.game_only && fg.pid != std::process::id() {
            let reason = if wrong_display { "recognized game on a different display" } else { reason };
            if !last_gate.as_ref().is_some_and(|(exe, why)| exe == &fg.exe && *why == reason) {
                *last_gate = Some((fg.exe.clone(), reason));
            }
        }
        if game.is_some() && !wrong_display {
            return game;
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
        .find_map(|w| detect_game_window(settings, w))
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
        let detail = format!("{source}: {} (key {}) -> {} ({reason})",
            w.exe, w.game_key(), label.as_deref().unwrap_or("Desktop"));
        (label, detail)
    };
    if let Some(fg) = foreground.filter(|w| w.monitor == target) {
        return describe(fg, "foreground");
    }
    match open_windows().iter().find(|w| w.monitor == target && !w.minimized) {
        Some(top) => describe(top, "top visible window on capture display"),
        None => (None, "Desktop (no visible window on capture display)".into()),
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
        fields!(running, game_only, clip_mode, video_monitor, video_display_id, video_resolution, video_fps,
            video_bitrate_mbps, video_format, listen_mic, exclude_mic_from_clips,
            outputs, mic_device, exclude_sound_from_clips);
        changed
    }
}

impl Controller {
    pub fn startup(mut settings: Settings) -> Self {
        pin_display(&mut settings);
        let pending = !settings.setup_done;
        Self::initialize(settings, pending)
    }

    pub fn new(settings: Settings) -> Self { Self::initialize(settings, false) }

    pub fn complete_setup(&mut self) {
        if !self.setup_pending { return; }
        self.setup_pending = false;
        self.mutate_settings(|s| { s.setup_done = true; s.running = true; });
        self.register_hotkeys();
        self.update_pads();
    }

    fn initialize(mut settings: Settings, setup_pending: bool) -> Self {
        if setup_pending { settings.running = false; }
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
        let clips::Recovered { items: mut history, warning: history_recovered, unread: history_unread } =
            clips::recover_history(&version::history_path());
        let mut next_history_id = 1u64;
        for entry in &mut history {
            entry.runtime_id = next_history_id;
            next_history_id += 1;
        }

        let now = Instant::now();
        let started_at_iso = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let mut ctrl = Self {
            setup_pending, save_queue: None,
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
            history_writer: None, history_pending: false, history_recovered,
            history_dirty: false,
            history_revision: 0,
            playing_clip: None,
            next_cleanup: now + Duration::from_secs(60),
            cleanup_cursor: 0,
            cleanup_job: None,
            history_unread: history_unread.then_some(UnreadHistory { first_new_id: next_history_id, retry_at: now + UNREAD_RETRY }),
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
        super::updater::startup::confirm_install(result.as_ref()
            .filter(|r| r.status == "applied").map(|r| r.target_version.as_str()));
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
            ctrl.show_or_defer_info("Library file is busy", "Your titles and favorites are safe. Trying again.");
        } else if history_recovered {
            ctrl.show_or_defer_info("Library history damaged", "Some titles or favorites may be missing.");
        }
        if setup_pending { ctrl.engine.refresh_devices(); return ctrl; }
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
        if !want_voice || (self.engine.is_gated() && self.models_warm_until.is_none()
            && !(s.voice_cancel && self.voice.is_active())) {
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
        let Some(start) = *session.start.lock() else { return Some("Starting\u{2026}".into()) };
        let secs = (session.clock.elapsed().as_secs_f64() - start) as u64;
        let title = if session.desktop { "Recording desktop" } else { "Recording" };
        Some(if secs >= 3600 {
            format!("{title} {}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
        } else {
            format!("{title} {}:{:02}", secs / 60, secs % 60)
        })
    }

    pub fn manual_active(&self) -> bool { self.manual.is_some() }

    pub fn protected_app_name(&self) -> Option<&str> {
        self.protected_block
            .as_ref()
            .and_then(|b| b.app.as_ref())
            .map(|a| a.name.as_str())
            .filter(|n| !n.is_empty())
    }

    fn protected_app_for_manual(&self, s: &Settings) -> Option<String> {
        if let Some(name) = self.protected_app_name() {
            return Some(name.to_string());
        }
        if self.protected_block.is_some() {
            return Some("An open app".to_string());
        }
        winutil::find_protected_app(capture_monitor(s)).map(|a| a.name)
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
        } else if self.confirm_desktop.take().is_some_and(|at| at.elapsed() < Duration::from_secs(4)) {
            self.start_manual();
        } else if !self.has_live_prompt() {
            self.confirm_desktop = Some(Instant::now());
            let display = self.settings.read().video_monitor.max(1);
            self.show_info_for("Record desktop?", &format!("Press again to record display {display}"), Duration::from_secs(4));
        }
    }

    pub fn start_manual(&mut self) {
        if self.setup_pending { return; }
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
        if self.closing_game || self.manual.is_some() || version::design_preview() || (!desktop && !self.can_save_clip_now()) {
            return;
        }
        match super::video_recorder::manual::Session::begin(
            self.video_recorder.clone(), self.engine.recorder.clone(), &s,
            if desktop { String::new() } else { self.game.clone().unwrap_or_default() }, desktop,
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
            session.stop.lock().get_or_insert_with(|| session.clock.elapsed().as_secs_f64());
        }
    }

    fn collect_manual(&mut self, drain: bool) {
        if drain { self.stop_manual(); }
        if !drain && !self.recording_started && self.manual.as_ref().is_some_and(|m|
            !m.worker.is_finished() && m.start.lock().is_some() && m.stop.lock().is_none())
        {
            self.recording_started = true;
            self.tray_dirty = true;
            self.show_or_defer_info("Recording started", "Stop from Home or the system tray");
        }
        if !self.manual.as_ref().is_some_and(|s| drain || s.worker.is_finished()) { return; }
        let session = self.manual.take().unwrap();
        let blocked_by = self.manual_blocked_app.take();
        let shared = session.desktop && self.status() == AppStatus::Listening && self.settings.read().use_video_mode();
        self.pause_confirm = None;
        self.tray_dirty = true;
        self.last_game_check = Instant::now() - Duration::from_secs(2);
        match session.worker.join() {
            Ok(Ok(Some(saved))) => {
                let entry = HistoryEntry {
                    title: String::new(), time: session.time, sound: String::new(),
                    source: "Manual recording".into(), game: session.game, score: 0.,
                    auto: false, length: saved.seconds, status: "saved".into(),
                    file: saved.path.to_string_lossy().into_owned(), why: String::new(),
                    favorite: false, cleanup: None, file_id: None, runtime_id: 0,
                };
                if !self.append_history(entry) {
                    self.show_or_defer_info("Recording saved outside history", &saved.path.display().to_string());
                } else if let Some(app_name) = blocked_by {
                    self.show_or_defer_info(
                        "Recording stopped",
                        &format!("Saved what was recorded before {app_name} prevented screen recording."),
                    );
                } else if let Some(reason) = saved.interrupted {
                    self.show_or_defer_info("Recording stopped early", &format!("Partial video saved. {reason}"));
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
                    self.show_or_defer_info("Manual recording failed", "Stopped before the first frame was ready.");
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
            Err(_) => self.show_or_defer_info("Manual recording failed", "The recording worker stopped"),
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
        if !self.engine.is_gated() { self.engine.set_gated(true); }
        if let Some(session) = &self.manual {
            session.share_game_video(&self.video_recorder, false, 0.);
        }
        self.collect_manual(false);
        if self.manual.is_some() { return false; }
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
            session.share_game_video(&self.video_recorder, should_run, f64::from(s.audio_clip_length) + 3.);
            if should_run { return; }
        }
        let defer_clear = self.in_flight_video_saves > 0 || self.forward_clips.iter().any(|fc| fc.settings.use_video_mode());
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
            || self
                .toast
                .as_ref()
                .is_some_and(|t| !t.is_test && matches!(t.mode, ToastMode::Ask | ToastMode::Pending));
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
            || (self.save_queue.is_none() && self.video_save_workers.iter().any(|h| !h.is_finished()))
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
            self.engine
                .recorder
                .buffered_range_for(window, !s.exclude_mic_from_clips)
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
        self.recording_change.as_ref().is_some_and(|change| !change.confirmed)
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
        if self.setup_pending { next.running = false; }
        if let Some(session) = &self.manual {
            if RecordingChange::transfer(&before, &next, None) {
                if !self.recording_change.as_ref().is_some_and(|c| c.confirmed) {
                    self.recording_change = Some(RecordingChange {
                        before, after: next, confirmed: session.stop.lock().is_some(),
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
            if s.cleanup_days != 0 && (before.cleanup_days == 0 || s.cleanup_days < before.cleanup_days) {
                // Give older eligible recordings the full warning window after a shorter selection.
                s.cleanup_earliest = Local::now().timestamp() + 3 * clips::DAY;
            }
        }
        let after = self.refresh_settings_snapshot();
        self.settings_dirty_at = Some(Instant::now());

        // Stop capturing from the previous source immediately while preserving already-buffered
        // footage for in-flight saves; the new source starts as soon as those saves drain.
        if self.has_accepted_unfinished_saves() && RecordingChange::transfer(&before, &after, None) {
            let synced = self
                .pending_capture_sync
                .get_or_insert_with(|| before.clone())
                .clone();
            self.queue_accepted_forwards();
            let audio_changed = (before.running && !after.running)
                || before.listen_mic != after.listen_mic
                || before.mic_device != after.mic_device
                || before.outputs != after.outputs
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
                self.video_recorder.sync_with_defer_clear(false, true, &synced);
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
        if before.running != after.running
            || before.listen_mic != after.listen_mic
            || before.mic_device != after.mic_device
            || before.outputs != after.outputs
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
        if before.hotkey != after.hotkey || before.pause_hotkey != after.pause_hotkey
            || before.recording_hotkey != after.recording_hotkey
            || before.screenshot_hotkey != after.screenshot_hotkey {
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
        self.hotkeys.register(&s.hotkey, &s.pause_hotkey, &s.screenshot_hotkey, &s.recording_hotkey);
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
        while let Ok(event)=self.engine_rx.try_recv() {
            if let EngineEvent::Devices(list)=event { self.devices=list; }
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
                    let Some(toast) = self.toast.as_ref().filter(|t| t.id == id) else { continue };
                    if let Some(entry) = toast.entry_id.filter(|_| matches!(act, ToastAction::Open(_))) {
                        self.open_screenshot = self.history.iter().find(|e| e.runtime_id == entry).cloned();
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
                if let EngineEvent::Devices(list) = ev { self.on_devices(list); }
            }
            return;
        }
        let (game_only, video_active) = {
            let s = self.settings.read();
            super::crashlog::set_activity(!s.running, self.engine.is_gated(), s.use_video_mode(),
                self.in_flight_video_saves > 0);
            (s.game_only, s.running && s.use_video_mode())
        };
        let runtime_blocked = self.video_recorder.capture_block().is_some()
            || self.manual.as_ref().is_some_and(|m| m.video.capture_block().is_some());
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

        if self.history_unread.as_ref().is_some_and(|u| now >= u.retry_at) {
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
            self.next_cleanup = Instant::now() + Duration::from_secs(if processed { 5 } else { 60 });
        }
    }

    // The Recycle Bin can be slow, so the move runs on its own thread.
    fn poll_cleanup(&mut self, wait: bool) {
        if !self.cleanup_job.as_ref().is_some_and(|job| wait || job.is_finished()) {
            return;
        }
        if let Ok(result) = self.cleanup_job.take().unwrap().join() {
            self.finish_unsaved_cleanup(&result.removed);
        }
    }

    /// The Library file was locked at startup. Bring its titles and favorites back once it opens.
    fn retry_unread_history(&mut self) {
        let Some(first_new_id) = self.history_unread.as_ref().map(|u| u.first_new_id) else { return };
        // One cheap look first. Reading waits briefly on a locked file.
        let path = version::history_path();
        let recovered = match std::fs::File::open(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => None,
            _ => Some(clips::recover_history(&path)).filter(|r| !r.unread),
        };
        let Some(mut recovered) = recovered else {
            self.history_unread = Some(UnreadHistory { first_new_id, retry_at: Instant::now() + UNREAD_RETRY });
            return;
        };
        let norm = |file: &str| {
            file.trim().trim_start_matches(r"\\?\").replace('/', "\\").to_lowercase()
        };
        let mut old_ids: HashMap<_, _> = self.history.iter()
            .filter(|e| e.runtime_id < first_new_id)
            .map(|e| ((norm(&e.file), e.time.clone()), e.runtime_id))
            .collect();
        for entry in &mut recovered.items {
            entry.runtime_id = old_ids.remove(&(norm(&entry.file), entry.time.clone())).unwrap_or_else(|| {
                self.next_history_id += 1;
                self.next_history_id - 1
            });
        }
        let known: HashSet<_> = recovered.items.iter().map(|e| norm(&e.file)).collect();
        let added = std::mem::take(&mut self.history).into_iter()
            .filter(|e| e.runtime_id >= first_new_id && (e.file.is_empty() || !known.contains(&norm(&e.file))));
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
    fn cleanup_one(&mut self, now: i64, recycle: impl FnOnce(&Path) -> std::io::Result<()>) -> bool {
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
            e.runtime_id > self.cleanup_cursor && Some(e.runtime_id) != self.playing_clip
                && e.cleanup_deadline(days, earliest).is_some_and(|due| due <= now)
        }) else {
            self.cleanup_cursor = 0;
            return (false, None);
        };
        let id = entry.runtime_id;
        self.cleanup_cursor = id;
        if self.history.iter().any(|other| other.runtime_id != id && same_clip_path(&other.file, &entry.file))
            || !entry.cleanup.as_ref().is_some_and(|stamp| stamp.matches(&entry.file))
        {
            return (true, None);
        }
        (true, Some((id, entry.file.clone())))
    }

    fn on_devices(&mut self, list: AudioDeviceList) {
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

    fn check_health(&mut self, slept: bool) {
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
            let mut list = vec![
                HealthCheck {
                    key: "sources",
                    ok: Some(!self.engine.wanted().is_empty() || !s.running),
                    message:
                        "Nothing to listen to. Turn on your mic or some PC audio on the Audio page."
                            .into(),
                },
                HealthCheck {
                    key: "audio",
                    ok: Some(lost_str.is_empty()),
                    message: format!(
                        "Can't hear {}. Check it's plugged in and not in use by something else.",
                        lost_str
                    ),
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
            checks.push(HealthCheck { key: "history-recovery", ok: Some(false),
                message: "Library history was unreadable. Some titles or favorites may be missing.".into() });
        }
        if self.history_dirty && self.history_unread.is_none() {
            checks.push(HealthCheck {
                key: "history",
                ok: Some(false),
                message: self
                    .history_save_error
                    .clone()
                    .unwrap_or_else(|| {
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
        if let Some((_, time)) = self.kept_clip.as_ref().filter(|(id, _)| self.history.iter().any(|e| e.runtime_id == *id)) {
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
        if self.recording_health.display_missing() && !checks.iter().any(|c| c.key == "video" && c.ok == Some(false)) {
            checks.push(HealthCheck { key: "display", ok: Some(false),
                message: "The display you chose to record is disconnected. Reconnect it or choose another in Video settings.".into() });
        }
        if s.running && !self.engine.is_gated() {
            self.recording_health.warnings(&mut checks, s.use_video_mode(), &s);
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

        let video = s.use_video_mode().then(|| self.video_recorder.diagnostics());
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
            if c.key == "video" && video.as_ref().is_some_and(|v| !v.status.active && v.status.error.is_none()) {
                if let Some(reason) = video.as_ref().and_then(|v| v.status.last_restart.as_deref()) {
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
        super::hardware::report(&mut lines);
        lines.push(String::new());
        lines.push(super::crashlog::report());
        lines.push(String::new());
        lines.push("Updates:".into());
        let state = match &self.update_state {
            UpdateState::Idle => "idle".into(),
            UpdateState::Checking { .. } => "checking".into(),
            UpdateState::UpToDate { .. } => "up to date".into(),
            UpdateState::Available(info) => format!("{} available", info.version),
            UpdateState::Downloading { version, progress } => format!("downloading {version} ({progress}%)"),
            UpdateState::ReadyToInstall { version, startup_ready, .. } =>
                format!("{version} downloaded ({})", if *startup_ready && s.install_on_startup() {"next launch"} else {"manual install"}),
            UpdateState::Installing { version } => format!("installing {version}"),
            UpdateState::Unsupported { .. } => "unsupported".into(),
            UpdateState::Error { .. } => "failed".into(),
        };
        lines.push(format!("  {state} | automatic checks: {} | install on startup: {}", s.check_updates, s.install_on_startup()));
        lines.push(super::updater::startup::history());
        lines.push(String::new());
        lines.push("Game detection:".into());
        lines.push(format!("  Active game: {} | auto-add: {} | game only: {} | capture gated: {}",
            self.game.as_deref().unwrap_or("none"), s.auto_add_games, s.game_only, self.engine.is_gated()));
        if s.game_only {
            if let Some((exe, reason)) = &self.last_gate_reason {
                lines.push(format!("  Last foreground app outside Clip it!: {exe} ({reason})"));
            }
        }
        if let Some(last) = &self.last_clip_decision {
            lines.push(format!("  Last video trigger: {last}"));
        }
        if let Some(v) = &video {
            lines.push(String::new());
            lines.push("Video:".into());
            lines.push(format!("  Requested: display {}, {}, {} fps, {} Mbps, {}, cursor: {}",
                s.video_monitor, s.video_resolution, s.video_fps, s.video_bitrate_mbps, s.video_format, s.video_capture_cursor));
            lines.extend(v.status.report(v.codec));
            lines.push(format!("  Buffer: {:.1} s, {:.1} MiB, {} packets, {} keyframes",
                v.buffered_secs, v.buffer_mb, v.buffered_packets, v.buffered_keyframes));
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
                            _ if entry.is_edited() || entry.is_imported() || entry.is_screenshot()
                                || entry.is_manual_recording() => sess_other += 1,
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
                    entry.time, entry.status, entry.source, entry.sound, game, entry.length, ext, why
                ));
            }
        }

        // Live audio & sound detection telemetry (already maintained in memory — zero extra cost).
        let telemetry = self.engine.snapshot_telemetry();
        let wanted = self.engine.wanted();
        let mut source_keys: Vec<SourceKey> = wanted.iter().cloned().collect();
        source_keys.sort_by(|a, b| a.source_id().cmp(&b.source_id()));
        let active_profile = if !s.active_game.is_empty()
            && s.detection_profiles.contains_key(&s.active_game)
        {
            s.active_game.as_str()
        } else {
            "Default"
        };
        let now_inst = Instant::now();
        let now_u = super::engine::now_unix();
        lines.push(String::new());
        lines.push("Audio & Detection:".to_string());
        let device_list = |names: &[String]| if names.is_empty() { "none listed".into() } else { names.join(", ") };
        lines.push(format!("  Microphones: {}", device_list(&self.devices.mics)));
        lines.push(format!("  Outputs: {}", device_list(&self.devices.speakers)));
        if !self.devices.default_speaker.is_empty() {
            lines.push(format!("  Default output: {}", self.devices.default_speaker));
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
                    super::engine::SourceLevel::Score(v) => format!("score={:.2}", v),
                    super::engine::SourceLevel::Loading => "loading".into(),
                    super::engine::SourceLevel::Error => "error".into(),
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
                    let mix = t.mix_format.map(|(hz,ch)| format!("{hz} Hz, {ch} ch"))
                        .unwrap_or_else(|| "process loopback".into());
                    lines.push(format!("    {} | mix: {mix} | capture: {} Hz, {} ch | exclusion: {:?}",
                        t.device_name, super::wasapi::CAPTURE_SR, t.channels, t.exclusion_state));
                }
                if let Some(err) = &t.last_error {
                    lines.push(format!("    Stream interruptions: {} | last error: {err}", t.stream_interruptions));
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
        lines.push("Settings:".to_string());
        lines.push(format!("  Lookback: {} s | forward: {} s | cleanup: {} days",
            s.audio_clip_length, s.audio_clip_forward, s.cleanup_days));
        if !s.use_video_mode() {
            lines.push(format!("  Audio format: {}", s.audio_format));
        }
        lines.push(format!("  Auto clip: {} | delay: {} s | max wait: {} s",
            s.auto_clip, s.clip_delay, s.max_wait));
        lines.push(format!("  Hotkeys: clip {:?}, pause {:?}, gamepad {:?}",
            s.hotkey, s.pause_hotkey, s.pad_button));
        lines.push(format!("  Triggers: {:?} | mic: {} | group laughs: {}",
            s.active_triggers().collect::<Vec<_>>(), s.listen_mic, s.detection().group_laughs));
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
                                l.contains(" WARN ")
                                    || l.contains(" ERROR ")
                                    || l.contains("PANIC")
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

    /// Freeze both sources before draining saves. Never record additional footage
    /// just to complete the forward part of a clip after a capture boundary.
    pub fn end_capture_session(&mut self) {
        self.stop_manual();
        self.collect_manual(true);
        self.end_game_replay();
    }

    fn end_game_replay(&mut self) {
        if let Some(session) = &self.manual {
            session.share_game_video(&self.video_recorder, false, 0.);
        }
        self.engine.set_gated(true);
        self.voice.stop();
        let settings = self.snapshot_settings();
        self.video_recorder.sync_with_defer_clear(false, true, &settings);
        if self.pending.is_none() && self.toast.as_ref().is_some_and(|t| t.mode == ToastMode::Ask) {
            self.dismiss_toast();
        }
        self.finish_highlights();
        self.video_recorder.stop();
        self.engine.recorder.clear();
    }

    /// Freeze capture at a game boundary and queue pending/forward clips without blocking
    /// the controller mutex. Returns `true` if background saves or a game manual recording
    /// are still finishing and must be polled on later ticks before clearing buffers.
    fn begin_game_replay_close(&mut self, settings: &Settings) -> bool {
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
        self.video_recorder.sync_with_defer_clear(false, true, settings);
        if self.pending.is_none() && self.toast.as_ref().is_some_and(|t| t.mode == ToastMode::Ask) {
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
        let game = if s.running {
            resolve_game(
                &s,
                foreground.as_ref(),
                || capture_monitor(&s),
                winutil::open_windows,
                &mut self.last_gate_reason,
            )
            .map(|game| {
                if !s.games.iter().any(|g| g.exe == game.exe) {
                    log::info!("auto-added game: {} ({})", game.name, game.exe);
                    self.settings.write().track_game(game.clone());
                    self.refresh_settings_snapshot();
                    self.settings_dirty_at = Some(Instant::now());
                }
                game.name
            })
        } else {
            None
        };

        let want_video = s.running && s.use_video_mode() && (!s.game_only || game.is_some());
        let check_protected = want_video || self.manual.is_some();
        let target_mon = check_protected.then(|| capture_monitor(&s)).flatten();
        let mut block_seen = false;
        let next_block = if check_protected {
            let proactive = winutil::find_protected_app(target_mon);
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
                })
            } else if let Some(rt) = runtime {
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
                let still_open =
                    elapsed < Duration::from_secs(20) && (elapsed < Duration::from_secs(3) || fg_same);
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
                let exe = next_block.as_ref().and_then(|b| b.app.as_ref()).map_or("an open app", |a| a.exe.as_str());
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

        self.protected_block = next_block;
        if block_changed {
            self.tray_dirty = true;
        }
        let leaving = !block_seen
            && self.protected_block.as_ref().is_some_and(|b| b.last_seen.elapsed() < BLOCK_RELEASE);
        self.notify_block(Instant::now(), leaving);

        let gated = s.running && ((s.game_only && game.is_none()) || now_blocked);
        let gated_changed = gated != self.engine.is_gated();
        if game != self.game || gated_changed || block_changed || finished_closing {
            if s.running
                && !self.engine.is_gated()
                && (gated || (s.game_only && self.game.is_some()))
            {
                if self.begin_game_replay_close(&s) {
                    return;
                }
            }
            self.settings.write().select_game(game.as_deref());
            self.refresh_settings_snapshot();
            self.game = game;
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

    fn blocking_app(&self) -> String {
        self.protected_app_name().filter(|n| !n.is_empty()).unwrap_or("An open app").to_string()
    }

    /// One popup once a block has lasted a few seconds, and one reminder if it goes on.
    /// `leaving` means the app is already gone and clipping is about to resume.
    fn notify_block(&mut self, now: Instant, leaving: bool) {
        let Some((since, shown)) = self.block_alert else { return };
        if leaving || shown >= 2 || now.duration_since(since) < BLOCK_NOTICE_DELAY
            || self.toast.is_some() || !self.settings.read().block_notice
        {
            return;
        }
        let app = self.blocking_app();
        if self.block_notice.as_ref().is_some_and(|(name, at)| *name == app && now.duration_since(*at) < BLOCK_NOTICE_GAP) {
            return;
        }
        self.show_info_for("Clipping paused", &format!("{app} is blocking Clip it! from recording."), Duration::from_secs(5));
        self.block_notice = Some((app, now));
        self.block_alert = Some((since, shown + 1));
    }

    /// Asking for a clip always gets an answer, even with the popups above turned off.
    fn explain_blocked_clip(&mut self) {
        if self.protected_block.is_none() || !self.settings.read().running || self.has_live_prompt() {
            return;
        }
        let title = "Can't clip right now";
        let shown = Duration::from_secs(4);
        let subtitle = format!("{} is blocking Clip it! from recording.", self.blocking_app());
        if let Some(t) = self.toast.as_mut().filter(|t| t.title == title && t.subtitle == subtitle) {
            t.expires_at = Some(Instant::now() + shown);
        } else {
            self.show_info_for(title, &subtitle, shown);
        }
    }

    fn same_hotkey(a: &str, b: &str) -> bool {
        let a = a.trim();
        let b = b.trim();
        if a.is_empty() || b.is_empty() {
            return false;
        }
        match (super::hotkey::parse_hotkey(a), super::hotkey::parse_hotkey(b)) {
            (Some(ka), Some(kb)) => ka == kb,
            _ => a.eq_ignore_ascii_case(b),
        }
    }

    fn apply_recorded_hotkey(&mut self, setting: &str, combo: &str) {
        let s = self.settings_arc();
        if matches!(setting, "editor_undo" | "editor_redo")
            && super::hotkey::parse_hotkey(combo).is_none_or(|k| matches!(k.vk, 0x13 | 0x14 | 0x1B | 0x2C | 0x60..=0x6F | 0x90 | 0x91)) {
            self.show_or_defer_info("Choose another shortcut", "Use a letter, number or function key.");
            self.register_hotkeys();
            return;
        }
        let shortcuts = [
            ("hotkey", &s.hotkey, "Clip shortcut"),
            ("pause_hotkey", &s.pause_hotkey, "Pause / Resume"),
            ("recording_hotkey", &s.recording_hotkey, "Start / stop recording"),
            ("screenshot_hotkey", &s.screenshot_hotkey, "Screenshot"),
            ("editor_undo", &s.editor_undo, "Undo edit"),
            ("editor_redo", &s.editor_redo, "Redo edit"),
        ];
        if let Some((_, _, label)) = shortcuts.iter().find(|(key, value, _)| {
            *key != setting && Self::same_hotkey(combo, value)
        }) {
            self.show_or_defer_info("Shortcut already in use",
                &format!("{} is already used for {label}", hotkey_label(combo)));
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
            if self.confirm_recording_change() || self.recording_change.as_ref().is_some_and(|c| c.confirmed) { return; }
            if !self.pause_confirm.take().is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
                if !self.has_live_prompt() {
                    self.pause_confirm = Some(Instant::now());
                    self.show_info_for("This will end the recording", "Repeat within 5 seconds to stop, save and change detection.", Duration::from_secs(5));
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

    fn on_hotkey_pressed(&mut self) {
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

    fn on_pad(&mut self, info: PadButton) {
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

    fn clip_app(&mut self) -> Option<String> {
        let settings = self.settings_arc();
        if !settings.use_video_mode() {
            return self.game.clone();
        }
        let (name, reason) = match capture_monitor(&settings) {
            Some(target) => video_clip_decision(&settings, target,
                winutil::foreground_window().as_ref(), winutil::open_windows),
            None => (None, "Desktop (capture display unavailable)".into()),
        };
        self.last_clip_decision = Some(format!("{} | display {} | {reason}",
            chrono::Local::now().format("%H:%M:%S"), settings.video_monitor));
        name
    }

    fn on_laugh(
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
            sound_profile: s.detection_profiles.contains_key(&s.active_game)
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

    fn on_group_laugh(&mut self, key: SourceKey, sound: &str, others: Vec<SourceKey>) {
        let mut keys = vec![key.clone()];
        for o in others {
            if !keys.contains(&o) {
                keys.push(o);
            }
        }
        keys.sort_by_key(|k| k.kind != super::recorder::SourceKind::Mic);
        let (sname, _) = sound_names(sound);
        let title = if sound == "laughter" {
            "Group laugh".to_string()
        } else {
            format!("Group {}", sname.to_lowercase())
        };
        let names: Vec<String> = keys
            .iter()
            .map(|k| {
                if k.kind == super::recorder::SourceKind::Mic {
                    "You".to_string()
                } else {
                    k.short_label()
                }
            })
            .collect();
        self.on_laugh(Some(key), sound, Some(title), Some(names.join(" + ")));
    }

    fn on_voice(&mut self, ev: VoiceHeard) {
        let settings = self.settings_arc();
        match ev.kind {
            VoiceKind::Cancel if settings.voice_cancel => self.on_voice_cancel(&ev.text),
            VoiceKind::Clip
                if settings.hype_phrases && wanted_phrases(&settings).contains(&ev.text) =>
            {
                if super::crashlog::DETAILED.load(std::sync::atomic::Ordering::Relaxed) {
                    log::info!("clip (you said {:?})", ev.text);
                } else {
                    log::info!("clip (voice command)");
                }
                self.clip_voice("Your mic", "hype");
            }
            VoiceKind::Screenshot
                if screenshot_enabled(&settings)
                    && super::voice::wanted_screenshot_phrases(&settings).contains(&ev.text)
                    && settings.listen_mic
                    && self.status() == AppStatus::Listening =>
            {
                self.take_screenshot(settings, "Voice");
            }
            _ => {}
        }
    }

    fn take_screenshot(&mut self, settings: Arc<Settings>, source: &'static str) {
        if self.screenshot_workers.len() >= 3 {
            self.show_or_defer_info("Still saving screenshots", "Try again in a moment");
            return;
        }
        let game = self.clip_app().unwrap_or_default();
        let time = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        match std::thread::Builder::new()
            .name("screenshot".into())
            .spawn(move || {
                let saved = super::screenshot::save(&settings)?;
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
                Ok(ScreenshotResult { entry, clipboard_failed: saved.clipboard_failed })
            })
        {
            Ok(worker) => self.screenshot_workers.push(worker),
            Err(err) => self.screenshot_failed(err.into()),
        }
    }

    fn screenshot_failed(&mut self, error: anyhow::Error) {
        log::warn!("Screenshot failed: {error:#}");
        self.show_or_defer_info("Screenshot failed", "Check your monitor and clips folder");
    }

    fn drain_screenshots(&mut self, wait: bool) {
        // Preserve capture order when several saves finish between ticks.
        while self.screenshot_workers.first().is_some_and(|w| wait || w.is_finished()) {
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
                        self.show_or_defer_info("Screenshot taken", "Saved to Library. Clipboard unavailable.");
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

    fn tick_pending(&mut self) {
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

    fn tick_forward_clips(&mut self) {
        if self.forward_clips.is_empty() {
            return;
        }
        let now_rec = self.engine.recorder.now_secs();
        let mut ready = Vec::new();
        let mut remaining = Vec::new();
        for fc in self.forward_clips.drain(..) {
            let caught_up = !fc.settings.use_video_mode() || self.video_recorder.latest_buffered_ts()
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
    fn finish_audio_clip_window(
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
    fn finish_clip_window_with_settings(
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

    fn queue_save(&mut self, job: SaveJob) -> Result<(), QueueSaveError> {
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

    fn on_video_saved(&mut self, res: VideoSaveResult) {
        self.on_video_saved_inner(res, true, true);
    }

    fn on_video_saved_inner(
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
    fn handle_save_outcome(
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
                    self.show_or_defer_info("Clip was saved", "Couldn't move it to the Recycle Bin");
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
                    if let Some(t) = self.toast.as_mut().filter(|t| Some(t.id) == toast_id && t.mode == ToastMode::Saved) {
                        t.entry_id = saved_id;
                    }
                } else if let Some(id) = saved_id.filter(|_| history_ok) {
                    let notice = self.clipped.get_or_insert_with(|| ClippedNotice { ids: Vec::new(), since: Instant::now() });
                    notice.ids.push(id);
                    notice.since = Instant::now();
                }
                if let Some(w) = self.cancel_window.as_mut().filter(|w| commit != 0 && w.commit == commit) {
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
    fn copy_new_clip(&mut self, path: &str) {
        let earlier = self.clip_copy.take();
        let path = std::path::PathBuf::from(path);
        self.clip_copy = std::thread::Builder::new()
            .name("clip-copy".into())
            .spawn(move || {
                if let Some(earlier) = earlier {
                    let _ = earlier.join();
                }
                super::screenshot::copy_file(&path)
                    .inspect_err(|e| log::warn!("Couldn't copy the new clip: {e:#}"))
                    .is_ok()
            })
            .ok();
    }

    fn finish_clip_copy(&mut self) {
        if let Some(copy) = self.clip_copy.take_if(|c| c.is_finished()) {
            if !copy.join().unwrap_or(false) {
                self.show_or_defer_info("Clip saved", "Couldn't copy it to the clipboard");
            }
        }
    }

    pub fn clip(&mut self) {
        self.clip_inner(false);
    }

    fn clip_inner(&mut self, quiet: bool) {
        self.voice.stop();
        self.pending = None;
        self.last_prompt_unix = now_unix();
        let s = self.settings.read().clone();
        let toast_id = self.toast.as_ref()
            .filter(|t| !quiet || t.mode == ToastMode::ClipAck)
            .map(|t| t.id);
        let is_test = self.moment.is_none()
            && self
                .toast
                .as_ref()
                .is_some_and(|t| t.is_test && matches!(t.mode, ToastMode::Ask | ToastMode::Pending));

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
            let waiting_for_video = s.use_video_mode() && now_rec < target_rec_ts + 1.0
                && self.video_recorder.latest_buffered_ts().is_none_or(|end| end < target_rec_ts);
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

    // One writer per controller. Coalesce changes while it runs; never publish stale snapshots out of order.
    fn persist(&mut self) -> bool {
        if self.history_unread.is_some() {
            return false;
        }
        if self.history_writer.is_some() {
            self.history_pending = true;
            return true;
        }
        let path = version::history_path();
        let items = self.history.clone();
        match std::thread::Builder::new()
            .name("library-write".into())
            .spawn(move || clips::save_history_to(&items, &path))
        {
            Ok(worker) => {
                self.history_writer = Some(worker);
                true
            }
            Err(_) => false,
        }
    }

    fn poll_history(&mut self, wait: bool) {
        while self
            .history_writer
            .as_ref()
            .is_some_and(|w| wait || w.is_finished())
        {
            let saved = self.history_writer.take().unwrap().join().unwrap_or(false);
            if std::mem::take(&mut self.history_pending) {
                if self.persist() {
                    continue;
                }
            } else if saved {
                let was_dirty = self.history_dirty;
                self.mark_history_saved();
                if was_dirty {
                    log::info!("clip history saved after retry");
                }
                break;
            }
            let was_dirty = self.history_dirty;
            self.mark_history_save_failed("Library changes not saved. Retrying automatically.");
            if !was_dirty {
                self.show_or_defer_info("Library history not saved", "Retrying automatically");
            }
        }
    }

    pub fn has_unsaved_history(&self) -> bool {
        self.history_dirty
    }

    fn mark_history_changed(&mut self) {
        self.history_revision += 1;
    }

    fn mark_history_saved(&mut self) {
        self.history_revision += 1;
        self.history_dirty = false;
        self.history_recovered = false;
        self.history_save_error = None;
        self.last_history_retry = None;
    }

    fn mark_history_save_failed(&mut self, msg: impl Into<String>) {
        self.history_revision += 1;
        self.history_dirty = true;
        self.history_save_error = Some(msg.into());
        self.last_history_retry = Some(Instant::now());
    }

    /// Retry persisting in-memory clip history to disk after an earlier write failure.
    pub fn retry_save_history(&mut self) -> bool {
        if !self.history_dirty {
            return true;
        }
        self.last_history_retry = Some(Instant::now());
        if !self.persist() {
            return false;
        }
        self.poll_history(true);
        !self.history_dirty
    }

    fn warn_history_save_failure(&mut self, toast_id: Option<u64>) {
        if let Some(t) = self.toast.as_mut() {
            if toast_id.is_some() && Some(t.id) == toast_id && t.mode == ToastMode::Saved {
                t.subtitle = "Saved file · history write failed (retrying)".to_string();
                t.expires_at = Some(Instant::now() + Duration::from_secs(4));
                self.toast_dirty = true;
                return;
            }
            let same_clip_ack =
                toast_id.is_some() && Some(t.id) == toast_id && t.mode == ToastMode::ClipAck;
            if !same_clip_ack
                && matches!(
                    t.mode,
                    ToastMode::Ask
                        | ToastMode::Pending
                        | ToastMode::Saving
                        | ToastMode::ClipAck
                        | ToastMode::Failed
                        | ToastMode::Info
                )
            {
                return;
            }
        }
        self.show_info(
            "History didn't save",
            "Clip file saved, but history couldn't be updated. Retrying…",
        );
    }

    #[cfg(test)]
    fn record_history(&mut self, status: &str, path: &str) -> bool {
        let m = self.moment.take();
        self.record_history_for(m, status, path)
    }

    fn record_history_for(&mut self, m: Option<Moment>, status: &str, path: &str) -> bool {
        let game = m.as_ref().and_then(|x| x.game.clone()).unwrap_or_default();
        let entry = HistoryEntry {
            time: Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
            sound: m
                .as_ref()
                .map(|x| x.sound.clone())
                .unwrap_or_else(|| "laughter".to_string()),
            source: m.as_ref().map(|x| x.source.clone()).unwrap_or_default(),
            game,
            score: (m.as_ref().map(|x| x.peak).unwrap_or(0.0) * 100.0).round() / 100.0,
            auto: m.as_ref().map(|x| x.auto).unwrap_or(false),
            length: m.as_ref().map(|x| x.length).unwrap_or(0),
            status: status.to_string(),
            file: path.to_string(),
            why: m.as_ref().map(|x| x.why.clone()).unwrap_or_default(),
            favorite: false,
            file_id: None,
            cleanup: if status == "saved" {
                clips::CleanupStamp::new(path, Local::now().timestamp())
            } else {
                None
            },
            title: String::new(),
            runtime_id: 0,
        };
        self.append_history(entry)
    }

    pub(crate) fn apply_folder_history(&mut self, update: super::library_folder::Update) {
        let super::library_folder::Update { mut entries, .. } = update;
        for entry in &mut entries {
            if entry.runtime_id == 0 {
                entry.runtime_id = self.next_history_id;
                self.next_history_id += 1;
            }
        }
        self.history = entries;
        self.storage_cache.invalidate();
        if self.persist() {
            self.mark_history_changed();
        } else {
            self.mark_history_save_failed("Couldn't save folder changes. Retrying automatically.");
        }
    }

    fn append_history(&mut self, mut entry: HistoryEntry) -> bool {
        entry.file_id = super::library_folder::file_id(Path::new(&entry.file));
        self.history.retain(|e| !e.is_imported() || !same_clip_path(&e.file, &entry.file));
        entry.runtime_id = self.next_history_id;
        self.next_history_id += 1;
        self.history.push(entry);
        self.storage_cache.invalidate();
        if self.persist() {
            self.mark_history_changed();
            true
        } else {
            self.mark_history_save_failed(
                "Couldn't update clip history. Will retry automatically.",
            );
            false
        }
    }

    /// Add a picture saved from a clip to the Library.
    pub fn register_frame(&mut self, file: &Path, game: String) -> bool {
        self.append_history(HistoryEntry {
            time: Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
            game,
            file: file.to_string_lossy().into_owned(),
            sound: "screenshot".into(),
            source: "Saved frame".into(),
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
        })
    }

    pub fn register_edit(&mut self, mut entry: HistoryEntry) -> bool {
        entry.file_id = super::library_folder::file_id(Path::new(&entry.file));
        self.history.retain(|e| !e.is_imported() || !same_clip_path(&e.file, &entry.file));
        entry.runtime_id = self.next_history_id;
        entry.time = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        entry.status = "saved".into();
        if !entry.title.is_empty() && !entry.is_edited() {
            entry.title = format!(
                "{} (edit)",
                entry.title.chars().take(113).collect::<String>()
            );
        }
        entry.cleanup = None;
        entry.source = "Edited copy".into();
        entry.auto = false;
        entry.favorite = false;
        self.next_history_id += 1;
        self.history.push(entry);
        self.storage_cache.invalidate();
        if self.persist() {
            self.mark_history_changed();
            true
        } else {
            self.mark_history_save_failed(
                "Edited clip saved, but clip history couldn't be updated. Retrying automatically.",
            );
            false
        }
    }

    /// The Library entry an edit may take over. None when it's gone or another entry uses the same file.
    pub fn replaceable_clip(&self, id: u64) -> Option<HistoryEntry> {
        let entry = self.history.iter().find(|e| e.runtime_id == id && e.is_kept() && !e.file.is_empty())?;
        let shared = self.history.iter().any(|e| e.runtime_id != id && same_clip_path(&e.file, &entry.file));
        (!shared).then(|| entry.clone())
    }

    /// Point the original's Library entry at its edited version. It keeps its place, title and heart.
    pub fn register_replacement(&mut self, original: HistoryEntry, edited: &HistoryEntry, file: &Path) -> (HistoryEntry, bool) {
        let id = original.runtime_id;
        let path = file.to_string_lossy().into_owned();
        let file_id = super::library_folder::file_id(file);
        // A folder check during the swap may have listed the edited file as a new import.
        self.history.retain(|e| {
            e.runtime_id == id || !e.is_imported()
                || !(same_clip_path(&e.file, &path) || same_clip_path(&e.file, &edited.file)
                    || (file_id.is_some() && e.file_id == file_id))
        });
        self.thumb_cache.invalidate(&original.file);
        self.wav_cache.invalidate(&original.file);
        let pos = self.history.iter().position(|e| e.runtime_id == id).unwrap_or_else(|| {
            let at = self.history.iter().position(|e| e.time > original.time).unwrap_or(self.history.len());
            self.history.insert(at, original);
            at
        });
        let entry = &mut self.history[pos];
        if entry.is_imported() && entry.title.is_empty() {
            entry.title = entry.display_title();
        }
        entry.file = path;
        entry.file_id = file_id;
        entry.length = edited.length;
        entry.status = "saved".into();
        // Edited clips are never cleaned up automatically.
        entry.source = "Edited copy".into();
        entry.cleanup = None;
        let entry = entry.clone();
        self.storage_cache.invalidate();
        let saved = self.persist();
        if saved {
            self.mark_history_changed();
        } else {
            self.mark_history_save_failed(
                "Original replaced, but clip history couldn't be updated. Retrying automatically.",
            );
        }
        (entry, saved)
    }

    pub fn assign_game(&mut self, ids: &[u64], name: &str) -> Result<(), String> {
        let name = name.trim();
        if name.chars().count() > 120 || name.chars().any(char::is_control) {
            return Err("Use a game name of up to 120 characters.".into());
        }
        let ids: std::collections::HashSet<_> = ids.iter().copied().collect();
        let previous: Vec<_> = self.history.iter().enumerate()
            .filter(|(_, e)| ids.contains(&e.runtime_id))
            .map(|(i, e)| (i, e.game.clone())).collect();
        if ids.is_empty() || previous.len() != ids.len() {
            return Err("Your selection changed. Please select the clips again.".into());
        }
        for (i, _) in &previous { self.history[*i].game = name.to_owned(); }
        if !self.persist() {
            for (i, old) in previous { self.history[i].game = old; }
            return Err("Couldn't save the game assignment.".into());
        }
        self.mark_history_changed();
        Ok(())
    }

    pub fn rename_clip(&mut self, id: u64, title: &str) -> Result<(), String> {
        let title = title.trim();
        if title.chars().count() > 120 || title.chars().any(char::is_control) {
            return Err("Use a single line of up to 120 characters.".into());
        }
        let entry = self.history
            .iter_mut()
            .find(|e| e.runtime_id == id)
            .ok_or("This clip is no longer in the Library.")?;
        let previous = std::mem::replace(&mut entry.title, title.to_owned());
        if !self.persist() {
            self.history.iter_mut().find(|e| e.runtime_id == id).unwrap().title = previous;
            return Err("Could not save the new title.".into());
        }
        self.mark_history_changed();
        Ok(())
    }

    pub fn toggle_favorite(&mut self, runtime_id: u64) -> Result<bool, String> {
        let Some(pos) = self
            .history
            .iter()
            .position(|e| e.runtime_id == runtime_id && e.is_kept())
        else {
            return Err("This clip is no longer in the library.".into());
        };
        let previous = self.history[pos].clone();
        let updated = &mut self.history;
        let favorite = !updated[pos].favorite;
        updated[pos].favorite = favorite;
        if !favorite {
            if let Some(stamp) = &mut updated[pos].cleanup {
                stamp.recorded = Local::now().timestamp();
            }
        }
        // Removing a heart must not immediately evict the clip the user wants to manage.
        if !self.persist() {
            self.history[pos] = previous;
            return Err("Couldn't save favorites. Check the app data folder.".into());
        }
        self.mark_history_changed();
        Ok(favorite)
    }

    /// Clips "Delete unsaved clips" may recycle. Favorites, edited copies, the clip
    /// that's playing and any file a protected entry also uses always stay.
    pub fn unsaved_clip_files(&self, ids: &[u64]) -> Vec<(u64, String)> {
        let protected: Vec<&str> = self
            .history
            .iter()
            .filter(|e| (e.favorite || e.is_manual_recording() || e.is_edited() || e.is_screenshot() || e.is_imported()) && !e.file.is_empty())
            .map(|e| e.file.as_str())
            .collect();
        let ids: HashSet<u64> = ids.iter().copied().collect();
        self.history
            .iter()
            .filter(|e| {
                ids.contains(&e.runtime_id)
                    && e.is_kept()
                    && !e.favorite
                    && !e.is_edited()
                    && !e.is_screenshot()
                    && !e.is_manual_recording()
                    && !e.is_imported()
                    && Some(e.runtime_id) != self.playing_clip
                    && (e.file.is_empty() || !protected.iter().any(|p| same_clip_path(p, &e.file)))
            })
            .map(|e| (e.runtime_id, e.file.clone()))
            .collect()
    }

    /// Files the user chose to delete. Favorites need their own confirmation, and a
    /// file another favorite also uses always stays.
    pub fn chosen_clip_files(&self, ids: &[u64], confirmed_favorites: &[u64]) -> Vec<(u64, String)> {
        ids.iter()
            .filter_map(|id| self.history.iter().find(|e| e.runtime_id == *id))
            .filter(|e| {
                (!e.favorite || confirmed_favorites.contains(&e.runtime_id))
                    && (e.file.is_empty()
                        || !self.history.iter().any(|o| {
                            o.runtime_id != e.runtime_id && o.favorite && same_clip_path(&o.file, &e.file)
                        }))
            })
            .map(|e| (e.runtime_id, e.file.clone()))
            .collect()
    }

    /// Drop Library entries whose files `recycle_clip_files` already handled.
    pub fn finish_unsaved_cleanup(&mut self, removed: &[u64]) -> bool {
        let removed: HashSet<u64> = removed.iter().copied().collect();
        let before = self.history.len();
        for entry in self.history.iter().filter(|e| removed.contains(&e.runtime_id)) {
            self.thumb_cache.invalidate(&entry.file);
        }
        self.history.retain(|e| !removed.contains(&e.runtime_id));
        if self.history.len() == before {
            return true;
        }
        self.storage_cache.invalidate();
        if self.persist() {
            self.mark_history_changed();
            true
        } else {
            self.mark_history_save_failed(
                "Clips moved to the Recycle Bin, but clip history couldn't be saved. Retrying automatically.",
            );
            false
        }
    }

    /// Move a single clip file to the Windows Recycle Bin (if present) and remove it from history.
    /// Fails safely with both the file and history intact if the file cannot be recycled.
    pub fn delete_clip(&mut self, runtime_id: u64) -> Result<bool, String> {
        self.delete_clip_with(runtime_id, winutil::move_to_recycle_bin)
    }

    fn delete_clip_with(
        &mut self,
        runtime_id: u64,
        recycle: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> Result<bool, String> {
        self.recycle_entry(runtime_id, false, recycle)
    }

    fn recycle_entry(
        &mut self,
        runtime_id: u64,
        confirmed_favorite: bool,
        recycle: impl FnOnce(&Path) -> std::io::Result<()>,
    ) -> Result<bool, String> {
        let Some(pos) = self.history.iter().position(|e| e.runtime_id == runtime_id) else {
            return Ok(false);
        };
        let entry = self.history[pos].clone();
        if (entry.favorite && !confirmed_favorite)
            || (!entry.file.is_empty()
                && self
                    .history
                    .iter()
                    .any(|e| e.runtime_id != runtime_id && e.favorite && same_clip_path(&e.file, &entry.file)))
        {
            return Err("Remove this clip from Favorites before deleting it.".into());
        }
        let deleted_file = recycle_clip_file(&entry.file, recycle)?;
        self.thumb_cache.invalidate(&entry.file);
        self.history.remove(pos);
        self.storage_cache.invalidate();
        if self.persist() {
            self.mark_history_changed();
            Ok(deleted_file)
        } else {
            let msg = if deleted_file {
                "Clip file was moved to the Recycle Bin, but clip history couldn't be saved. Retrying automatically."
            } else {
                "Clip was removed, but clip history couldn't be saved. Retrying automatically."
            };
            self.mark_history_save_failed(msg);
            Err(msg.to_string())
        }
    }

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

    fn has_live_prompt(&self) -> bool {
        self.pending.is_some()
            || self.toast.as_ref().is_some_and(|t| {
                !t.is_test
                    && matches!(
                        t.mode,
                        ToastMode::Ask | ToastMode::Pending | ToastMode::Saving | ToastMode::ClipAck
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

    fn quiet_now(&self) -> bool {
        let s = self.settings.read();
        s.quiet_in_games && over_game(&s, winutil::foreground_window().as_ref())
    }

    fn show_toast(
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
            ToastMode::ClipAck | ToastMode::ScreenshotAck => Some(Instant::now() + Duration::from_secs(2)),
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
    fn show_clip_ack(&mut self, remaining: f64, chime: bool) {
        self.show_ack(ToastMode::ClipAck, "Clipping", chime);
        if remaining <= CLIP_ACK_HOLD {
            if let Some(toast) = &mut self.toast {
                // Replaced once the clip saves. The spare time covers a slow save.
                toast.expires_at = Some(Instant::now() + Duration::from_secs_f64(remaining.max(0.0) + 5.0));
            }
        }
    }

    /// Show one "Clipped" for the clips that just saved, never on top of a question or an error.
    fn deliver_clipped(&mut self) {
        let saving = self.in_flight_video_saves > 0;
        if self.clipped.is_none() {
            if !saving {
                self.instant_clip = None;
            } else if self.toast.is_none() && self.instant_clip.is_some_and(|t| t.elapsed() >= SLOW_SAVE) {
                self.show_clip_ack(0.0, false);
            }
            return;
        }
        let now = self.engine.recorder.now_secs();
        if saving || self.forward_clips.iter().any(|fc| fc.target_rec_ts - now <= CLIP_ACK_HOLD) {
            return;
        }
        if let Some(toast) = &self.toast {
            let own_clip_recording = self.forward_clips.iter().any(|fc| fc.toast_id == Some(toast.id));
            if toast.mode != ToastMode::ClipAck || own_clip_recording {
                if self.clipped.as_ref().is_some_and(|n| n.since.elapsed() >= CLIPPED_STALE) {
                    self.clipped = None;
                    self.instant_clip = None;
                }
                return;
            }
        }
        let chime = self.instant_clip.take().is_some();
        let Some(mut notice) = self.clipped.take() else { return };
        // "Don't clip" may have removed some of them.
        notice.ids.retain(|id| self.history.iter().any(|e| e.runtime_id == *id));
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

    fn confirm_screenshot(&mut self, notice: ScreenshotNotice) {
        if self.has_live_prompt() || self.toast.as_ref().is_some_and(|t| t.mode == ToastMode::Failed) {
            if self.deferred_toasts.len() < 8 {
                self.deferred_toasts.push_back(DeferredToast::Screenshot(notice));
            }
            return;
        }
        self.show_ack(ToastMode::ScreenshotAck, "Screenshot taken", true);
        if let Some(toast) = &mut self.toast {
            toast.entry_id = Some(notice.entry_id);
        }
    }

    fn show_ack(&mut self, mode: ToastMode, title: &str, chime: bool) {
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

    fn show_info_for(&mut self, title: &str, subtitle: &str, shown: Duration) {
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
    fn note_kept_clip(&mut self, id: u64) {
        self.kept_clip = Some((id, Local::now().format("%-I:%M %p").to_string()));
    }

    fn show_or_defer_info(&mut self, title: &str, subtitle: &str) {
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

    fn enqueue_deferred_failure(&mut self, kind: ClipFailureKind) {
        if self.deferred_toasts.len() < 8 {
            self.deferred_toasts.push_back(DeferredToast::Failed(kind));
        }
    }

    fn show_failed_toast(&mut self, kind: ClipFailureKind) {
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

    fn deliver_deferred_toasts(&mut self) {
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

    fn apply_toast_saved(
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

    fn apply_toast_failed(&mut self, toast_id: Option<u64>, kind: ClipFailureKind) {
        let instant = self.instant_clip.take().is_some();
        let secs = self.settings.read().popup_seconds.max(2) as u64;
        let (title, subtitle) = kind.text();
        let expires_at = Some(Instant::now() + Duration::from_secs(secs));

        if let Some(t) = self.toast.as_mut() {
            if (toast_id.is_some() && Some(t.id) == toast_id) || (instant && t.mode == ToastMode::ClipAck) {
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

    fn on_voice_cancel(&mut self, text: &str) {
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
            if super::crashlog::DETAILED.load(std::sync::atomic::Ordering::Relaxed) {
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
                    if super::crashlog::DETAILED.load(std::sync::atomic::Ordering::Relaxed) {
                        log::warn!("Couldn't undo clip after \"{}\": {}", text, e);
                    } else {
                        log::warn!("Couldn't undo clip after voice command: {}", e);
                    }
                    self.note_kept_clip(id);
                    self.show_info_for("Clip was saved", "Couldn't move it to the Recycle Bin", CANCEL_TOAST);
                    return;
                }
            }
        } else {
            // Still being written. Discard it as soon as it's ready.
            self.cancelled_commits.insert(window.commit);
            said
        };
        if super::crashlog::DETAILED.load(std::sync::atomic::Ordering::Relaxed) {
            log::info!("accepted clip cancelled by voice (\"{}\")", text);
        } else {
            log::info!("accepted clip cancelled by voice");
        }
        self.show_info_for("Clip not saved", &subtitle, CANCEL_TOAST);
    }

    /// Listen for "don't clip" while a popup is up and while an accepted clip can still be undone.
    fn sync_cancel_listening(&mut self) {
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
            (true, Some(prof)) => format!("{} threshold raised to {:.0}% · {}", sname, new * 100.0, prof),
            (true, None) => format!("{} threshold raised to {:.0}%", sname, new * 100.0),
            (false, Some(prof)) => format!("{} threshold is already at maximum · {}", sname, prof),
            (false, None) => format!("{} threshold is already at maximum", sname),
        };
        self.show_info("Got it", &message);
    }

    fn on_update_state(&mut self, st: UpdateState) {
        use super::updater::startup::record_check;
        match &st {
            UpdateState::Checking { .. } => record_check("started"),
            UpdateState::UpToDate { .. } => record_check("up to date"),
            UpdateState::Available(info) => record_check(&format!("{} available", info.version)),
            UpdateState::Error { .. } if matches!(self.update_state, UpdateState::Checking { .. }) => record_check("failed"),
            _ => {}
        }
        if let UpdateState::Error { message, .. } = &st {
            let (stage, target) = match &self.update_state {
                UpdateState::Downloading { version, .. } => ("download or verification", version.as_str()),
                UpdateState::Available(info) => ("download or verification", info.version.as_str()),
                _ => ("check", "unknown"),
            };
            super::updater::startup::failure(stage, target, message);
        }
        let ready_changed = self.update_state.ready_version() != st.ready_version();
        if let UpdateState::Error { manual: false, .. } = &st {
            if self.settings.read().check_updates {
                self.scheduled_update_at = Some(Instant::now() + Duration::from_secs(30 * 60));
            }
        }
        if matches!(st, UpdateState::Error { .. } | UpdateState::Unsupported { .. } | UpdateState::UpToDate { .. }) {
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
            super::updater::startup::failure("manual install", &version, "Unverified staged package");
            log::warn!(
                "Refusing to apply unverified update path {}; re-checking updates",
                path
            );
            self.update_failed("Staged update could not be verified. Please check for updates again.".into());
            return None;
        };
        Some(UpdateRestart { path, version, staged, feed: version::update_feed_config() })
    }

    /// Second step. True once everything is saved and the update may be launched.
    pub fn approve_update_restart(&mut self, update: &UpdateRestart, check: UpdateCheck) -> bool {
        match check {
            UpdateCheck::Newer(newer) => {
                let next = newer.version.clone();
                super::updater::startup::forget_pending(&update.version);
                if self.updater.start_download(newer, update.feed.clone()) {
                    self.restart_after_download = Some(next.clone());
                    self.update_state = UpdateState::Downloading { version: next, progress: 0 };
                    self.tray_dirty = true;
                } else {
                    self.update_failed("Couldn't start the newer update. Please check again.".into());
                }
                return false;
            }
            UpdateCheck::Missing => {
                log::warn!("Downloaded update missing at {}; re-downloading", update.path);
                self.updater.download_latest();
                return false;
            }
            UpdateCheck::Invalid(e) => {
                super::updater::startup::failure("manual verification", &update.version, &e);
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
    pub fn finish_update_restart(&mut self, update: UpdateRestart, launched: anyhow::Result<()>) -> bool {
        let version = update.version;
        match launched {
            Ok(()) => {
                super::updater::startup::record_install(&version);
                log::info!("Applying update v{} and restarting", version);
                self.update_state = UpdateState::Installing { version };
                self.tray_dirty = true;
                self.quit_requested = true;
                true
            }
            Err(e) => {
                log::warn!("Couldn't start update apply: {}", e);
                super::updater::startup::failure("manual install", &version, &e.to_string());
                winutil::create_mutex(winutil::MUTEX_NAME);
                self.update_failed(e.to_string());
                false
            }
        }
    }

    fn update_failed(&mut self, message: String) {
        self.update_state = UpdateState::Error { manual: true, message };
        self.tray_dirty = true;
    }

    pub fn shutdown(&mut self) {
        self.finish_saves();
        self.poll_cleanup(true);
        self.retry_unread_history();
        self.poll_history(true);
        if self.history_dirty { self.retry_save_history(); self.poll_history(true); }
        self.video_recorder.stop();
        self.gamepad.stop();
        self.engine.stop_all();
        self.hotkeys.stop();
        let s = self.settings.read().clone();
        let _ = config::save(&s);
        winutil::release_mutex();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::recorder::SR;
    use once_cell::sync::Lazy;
    use parking_lot::Mutex as TestMutex;
    use super::clips::load_history;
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
            let feed = ["CLIP_IT_UPDATE_MANIFEST", "CLIP_IT_FEED_URL", "CLIP_IT_REPO"]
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
        let mut ctrl = Controller::new(Settings::default());
        ctrl.engine.stop_all();
        ctrl.hotkeys.stop();
        ctrl.gamepad.stop();
        ctrl.video_recorder.stop();
        ctrl.history.clear();
        assert!(ctrl.record_history("saved", file.to_str().unwrap()));
        ctrl.poll_history(true);
        ctrl.history = load_history();
        ctrl.history[0].runtime_id = 1;
        let start = ctrl.history[0].cleanup.as_ref().unwrap().recorded;
        let due = start + 30 * clips::DAY;
        assert_eq!(ctrl.history[0].cleanup_deadline(7, 0), Some(start + 7 * clips::DAY));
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
        assert!(ctrl.cleanup_one(due, |path| std::fs::rename(path, tmp.path().join("bin.wav"))));
        assert!(!file.exists());
        ctrl.poll_history(true);
        assert!(load_history().is_empty());
    }

    #[test]
    fn preview_test_notification_can_be_dismissed() {
        let _iso = ScopedAppData::new();
        let mut ctrl = Controller::new(Settings { running: false, ..Settings::default() });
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
        let mut ctrl = Controller::new(Settings { running: false, ..Settings::default() });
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
        assert_eq!((entry.runtime_id, entry.length, entry.title.as_str()), (id, 9, "Best one"));
        assert!(entry.favorite && entry.is_edited() && entry.cleanup.is_none());
        assert!(entry.file_id.is_some() && entry.file_id != old_id);

        ctrl.record_history("saved", file.to_str().unwrap());
        assert!(ctrl.replaceable_clip(id).is_none(), "shared files are never replaced");
    }

    #[test]
    fn explicit_favorite_confirmation_does_not_bypass_other_favorites() {
        let _iso = ScopedAppData::new();
        let tmp = tempdir().unwrap();
        let file = tmp.path().join("favorite.wav");
        std::fs::write(&file, b"test").unwrap();
        let mut ctrl = Controller::new(Settings { running: false, ..Settings::default() });
        ctrl.history.clear();
        ctrl.record_history("saved", file.to_str().unwrap());
        let id = ctrl.history.last().unwrap().runtime_id;
        ctrl.toggle_favorite(id).unwrap();
        assert!(ctrl.delete_clip(id).is_err());
        ctrl.record_history("saved", file.to_str().unwrap());
        let other = ctrl.history.last().unwrap().runtime_id;
        ctrl.toggle_favorite(other).unwrap();
        assert!(ctrl.recycle_entry(id, true, |_| panic!("shared file")).is_err());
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
        let mut ctrl = Controller::new(Settings::default());
        ctrl.engine.stop_all();
        ctrl.hotkeys.stop();
        ctrl.gamepad.stop();
        ctrl.video_recorder.stop();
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
        assert!(load_history()[0].display_title().starts_with("Desktop \u{00b7} "));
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

        let mut ctrl = Controller::new(settings);
        ctrl.video_recorder.stop();
        ctrl.engine.stop_all();
        ctrl.hotkeys.stop();
        ctrl.gamepad.stop();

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
        let mut settings = Settings::default();
        settings.running = true;
        settings.clip_mode = "audio".into();
        settings.audio_clips_folder = clips.path().to_string_lossy().into_owned();
        settings.defaults.cooldown = 0.0;
        settings.auto_clip = true;
        settings.clip_delay = 5.0;
        settings.sound_cue = false;

        let mut ctrl = Controller::new(settings);
        ctrl.engine.stop_all();
        ctrl.hotkeys.stop();
        ctrl.gamepad.stop();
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
        let now = ctrl.engine.recorder.now_secs();
        let block = vec![0.25; SR as usize / 20];
        for i in 0..20 {
            ctrl.engine
                .recorder
                .feed(&mic, &block, 1, 30.0, Some(now - (19 - i) as f64 * 0.05));
        }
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
        let mut settings = Settings::default();
        settings.running = true;
        settings.clip_mode = "audio".into();
        settings.audio_clip_length = 4;
        settings.audio_clip_forward = 2;
        settings.audio_clips_folder = dir.path().to_string_lossy().into_owned();
        settings.defaults.cooldown = 0.0;

        let mut ctrl = Controller::new(settings);
        ctrl.engine.stop_all();
        ctrl.hotkeys.stop();
        ctrl.gamepad.stop();

        // Feed 6 seconds of audio spanning t = 0..6s (anchor at t = 4s -> window [0, 6])
        let mic = SourceKey::mic("");
        let block = vec![0.25_f32; SR as usize / 20]; // 50 ms
        for i in 1..=120 {
            ctrl.engine
                .recorder
                .feed(&mic, &block, 1, 10.0, Some(i as f64 * 0.05));
        }

        // Anchor at t = 4.0 -> [0.0, 6.0] = 6s clip (4s back + 2s forward)
        let moment = Moment {
            key: Some(mic),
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
        let mut settings = Settings::default();
        settings.running = true;
        settings.clip_mode = "audio".into();
        settings.audio_clip_length = 2;
        settings.audio_clip_forward = 2;
        settings.audio_clips_folder = dir.path().to_string_lossy().into_owned();
        settings.sound_cue = false;

        let mut ctrl = Controller::new(settings);
        ctrl.engine.stop_all();
        ctrl.hotkeys.stop();
        ctrl.gamepad.stop();
        ctrl.game = Some("Roblox".into());

        // Seed 2 seconds of audio before saying "save that"
        let mic = SourceKey::mic("");
        let block = vec![0.25_f32; SR as usize / 20];
        for i in 1..=40 {
            ctrl.engine
                .recorder
                .feed(&mic, &block, 1, 10.0, Some(i as f64 * 0.05));
        }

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
        for i in 41..=80 {
            ctrl.engine
                .recorder
                .feed(&mic, &block, 1, 10.0, Some(i as f64 * 0.05));
        }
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
        let mut settings = Settings::default();
        settings.running = true;
        settings.clip_mode = "audio".into();
        settings.audio_clip_length = 2;
        settings.audio_clip_forward = 2;
        settings.audio_clips_folder = dir.path().to_string_lossy().into_owned();
        settings.sound_cue = false;
        settings.voice_cancel = true;
        let mut ctrl = make_test_controller(settings);
        ctrl.history.clear();
        let mic = SourceKey::mic("");
        let block = vec![0.25_f32; SR as usize / 20];
        for i in 1..=40 {
            ctrl.engine.recorder.feed(&mic, &block, 1, 10.0, Some(i as f64 * 0.05));
        }
        let cancel = || VoiceHeard { kind: VoiceKind::Cancel, text: "don't clip".into() };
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
            assert_eq!((t.mode, t.title.as_str()), (ToastMode::Info, "Clip not saved"));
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
        assert!(ctrl.voice.is_active(), "must keep listening until the clip is written");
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
        assert_eq!(ctrl.toast.as_ref().unwrap().subtitle, "Moved to the Recycle Bin");
        assert!(ctrl.history.is_empty() && !Path::new(&file).exists());

        // 4. Video still being written when cancelled: discarded on arrival, never listed.
        let late = dir.path().join("late.mp4");
        std::fs::write(&late, b"mp4").unwrap();
        ctrl.cancelled_commits.insert(99);
        prompt(&mut ctrl);
        let mut m = ctrl.moment.take();
        m.as_mut().unwrap().commit = 99;
        ctrl.dismiss_toast();
        ctrl.handle_save_outcome(true, "", m, true, None, Ok(Some((late.to_string_lossy().into(), 4))), false);
        assert!(ctrl.history.is_empty() && !late.exists() && ctrl.cancelled_commits.is_empty());

        // 5. The same, but Windows won't recycle the file: it's listed, and the app says so.
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::write(&late, b"mp4").unwrap();
        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&late).unwrap();
        ctrl.cancelled_commits.insert(100);
        prompt(&mut ctrl);
        let mut m = ctrl.moment.take();
        m.as_mut().unwrap().commit = 100;
        ctrl.dismiss_toast();
        ctrl.handle_save_outcome(true, "", m, true, None, Ok(Some((late.to_string_lossy().into(), 4))), false);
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
        let report = super::super::updater::UpdateApplyResult {
            status: "rolled_back".to_string(),
            target_version: "9.9.9".to_string(),
            message: "Update v9.9.9 failed on startup and was rolled back.".to_string(),
        };
        std::fs::write(
            updates.join("last-update-result.json"),
            serde_json::to_string(&report).unwrap(),
        )
        .unwrap();

        let mut settings = Settings::default();
        settings.running = false;
        let mut ctrl = Controller::new(settings);
        ctrl.video_recorder.stop();
        ctrl.engine.stop_all();
        ctrl.hotkeys.stop();
        ctrl.gamepad.stop();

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
        super::super::updater::startup::record_install("99.0.0");
        super::super::updater::startup::confirm_install(None);
        assert!(!updates.join("last-success.txt").exists());
        super::super::updater::startup::record_install(version::VERSION);
        super::super::updater::startup::confirm_install(None);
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
        use crate::ui::{bridge::{AppBridge, ExitAction}, toast::ToastOverlay, tray::TrayController};
        let _iso = ScopedAppData::new();
        let updates = version::updates_dir();
        std::fs::create_dir_all(&updates).unwrap();
        let package = updates.join("ClipIt-Update-98.0.0.exe");

        for (latest, quit) in [("98.0.0", false), ("99.0.0", false), ("98.0.0", true)] {
            std::fs::write(&package, b"not the real update").unwrap();
            let info = ReleaseInfo {
                version: "98.0.0".into(), asset_name: "ClipIt-Setup.exe".into(), url: String::new(), size: 0,
                page: String::new(), sha256: "b".repeat(64), is_installer: true, manual: true,
            };
            let mut ctrl = make_test_controller(Settings { running: false, ..Settings::default() });
            ctrl.updater.stage_for_test(&package, info);
            ctrl.update_state = UpdateState::ReadyToInstall {
                startup_ready: false, path: package.display().to_string(), version: "98.0.0".into(),
                page: String::new(), is_installer: true,
            };
            let feed = slow_update_server(latest, Duration::from_millis(1200));
            std::fs::write(version::user_feed_config_path(), serde_json::json!({ "channel": version::UPDATE_CHANNEL, "feed_url": feed }).to_string()).unwrap();
            assert!(matches!(version::update_feed_config(), version::UpdateFeedConfig::ManifestUrl { url, .. } if url == feed));

            let toast = ToastOverlay::start(ctrl.toast_action_tx.clone());
            let b = AppBridge::new(Arc::new(parking_lot::Mutex::new(ctrl)), toast, TrayController::preview(), true);
            b.schedule_exit(ExitAction::Restart);
            let worker = { let b = Arc::clone(&b); std::thread::spawn(move || b.exit_ready()) };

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
            assert!(started.elapsed() >= Duration::from_secs(1), "the slow check really ran");
            assert!(longest < Duration::from_millis(500), "the app was stuck for {longest:?}");
            assert!(!worker.join().unwrap(), "nothing to install, so the app stays open");

            let c = b.ctrl.lock();
            assert!(!c.quit_requested);
            if quit {
                assert!(package.is_file() && c.update_state.ready_version().is_some(), "quitting leaves the update for later");
            } else if latest == "99.0.0" {
                assert!(!b.exit_pending() && package.is_file());
                assert_eq!(c.restart_after_download.as_deref(), Some("99.0.0"));
                assert!(matches!(&c.update_state, UpdateState::Downloading { version, .. } if version == "99.0.0"));
            } else {
                assert!(!b.exit_pending() && !package.exists(), "a damaged download is removed");
                assert!(matches!(&c.update_state, UpdateState::Error { message, .. } if message.contains("SHA-256")));
            }
            drop(c);
            b.toast.stop();
        }
    }

    #[test]
    fn setup_blocks_capture_and_manual_start() {
        let _iso = ScopedAppData::new();
        let mut ctrl = Controller::startup(Settings::default());
        ctrl.mutate_settings(|s| { s.running = true; s.game_only = false; });
        ctrl.start_manual();
        ctrl.tick(true);
        assert!(ctrl.engine.wanted().is_empty());
        assert!(!ctrl.video_recorder.is_running());
        assert!(!ctrl.manual_active());
    }

    #[test]
    fn excluding_an_unplugged_mic_frees_it_once_saves_finish() {
        let _iso = ScopedAppData::new();
        let mut ctrl = make_test_controller(Settings { running: false, ..Settings::default() });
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
        let settings = Settings { running: false, clip_mode: "video".into(), ..Settings::default() };
        let mut ctrl = make_test_controller(settings.clone());
        let target = ctrl.engine.recorder.now_secs();
        ctrl.forward_clips.push(PendingForwardClip {
            start_rec_ts: target - 2.0, target_rec_ts: target,
            sound_key: "clip".into(), game_name: String::new(), moment: None,
            silent: true, toast_id: None, settings,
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
        let mut ctrl = make_test_controller(Settings { running: false, ..Settings::default() });
        for file in ["goal.mp4", "save.mp4"] {
            ctrl.append_history(serde_json::from_value(serde_json::json!({
                "file": file, "time": "today", "status": "imported", "favorite": true
            })).unwrap());
        }
        let ids: Vec<_> = ctrl.history.iter().map(|e| e.runtime_id).collect();
        ctrl.assign_game(&ids, " EA SPORTS FC 26 ").unwrap();
        ctrl.poll_history(true);
        let saved = load_history();
        assert!(saved.iter().all(|e| e.is_imported() && e.favorite && e.game == "EA SPORTS FC 26"));
        assert_eq!(saved[0].file, "goal.mp4");
        ctrl.assign_game(&ids[..1], "").unwrap();
        ctrl.poll_history(true);
        assert!(load_history()[0].game.is_empty());
    }

    #[test]
    fn clip_queue_drains_in_order() {
        let _iso = ScopedAppData::new();
        let mut ctrl = make_test_controller(Settings { running: false, ..Settings::default() });
        let (tx, rx) = unbounded();
        for i in 0..8 {
            let out = tx.clone();
            ctrl.queue_save(Box::new(move || { out.send(i).unwrap(); })).unwrap();
        }
        ctrl.drain_clip_queue();
        assert!(rx.try_iter().eq(0..8));
    }

    fn make_test_controller(settings: Settings) -> Controller {
        let ctrl = Controller::new(settings);
        ctrl.video_recorder.stop();
        ctrl.engine.stop_all();
        ctrl.hotkeys.stop();
        ctrl.gamepad.stop();
        ctrl
    }

    #[test]
    fn main_display_is_followed_and_other_displays_are_pinned() {
        // Profiles saved by earlier builds may have pinned the main display's identity.
        let mut s = Settings { video_monitor: 1, video_display_id: "old monitor".into(), ..Settings::default() };
        pin_display(&mut s);
        assert!(s.video_display_id.is_empty());
        let main = winutil::enumerate_monitors()[0].clone();
        if main.handle != 0 {
            assert_eq!(capture_monitor(&s), Some(main.handle));
            assert_eq!(winutil::main_monitor(), main.handle);
        }
        let mut s = Settings { video_monitor: 2, video_display_id: "second monitor".into(), ..Settings::default() };
        pin_display(&mut s);
        assert_eq!(s.video_display_id, "second monitor");
        assert_eq!(capture_monitor(&s), None);
    }

    #[test]
    fn unplugged_display_is_announced_once_even_while_waiting_for_a_game() {
        let _iso = ScopedAppData::new();
        let mut ctrl = make_test_controller(Settings {
            running: true, game_only: true, clip_mode: "video".into(),
            video_monitor: 2, video_display_id: "unplugged".into(), ..Settings::default()
        });
        ctrl.engine.set_gated(true);
        let s = ctrl.settings_arc();
        ctrl.check_display(false, &s);
        assert!(ctrl.toast.is_none());
        ctrl.check_display(false, &s);
        assert_eq!(ctrl.toast.take().unwrap().title, "Not recording: display disconnected");
        assert!(ctrl.health_checks().iter().any(|c| c.key == "display"));
        ctrl.check_display(false, &s);
        assert!(ctrl.toast.is_none());
        ctrl.mutate_settings(|s| { s.video_monitor = 1; s.video_display_id.clear(); });
        let s = ctrl.settings_arc();
        ctrl.check_display(false, &s);
        assert!(!ctrl.health_checks().iter().any(|c| c.key == "display"));
    }

    #[test]
    fn recording_monitor_leaves_paused_gated_and_pending_sessions_alone() {
        let _iso = ScopedAppData::new();
        let mut ctrl = make_test_controller(Settings {
            running: false, clip_mode: "video".into(), ..Settings::default()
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
            running: false, hype_phrases: true, game_only: true,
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
        if !super::super::voice::available() {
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
        if !super::super::voice::available() {
            return;
        }
        let mut ctrl = make_test_controller(Settings {
            running: false, hype_phrases: true, game_only: true, ..Settings::default()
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
        assert!(ctrl.engine.is_gated() && !ctrl.voice.is_active(), "capture and listening still stop at once");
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
            title: title.into(), time: format!("2026-01-01T12:00:{:02}", title.len()), sound: "laughter".into(),
            source: "Your mic".into(), game: String::new(), score: 0.9, auto: false, length: 10,
            status: "saved".into(), file, why: String::new(), favorite, cleanup: None, file_id: None, runtime_id: 0,
        };
        // The backup is one save behind: it misses the newest favorite and still has a deleted clip.
        assert!(clips::save_history_to(&[entry(clip("a.mp4"), "Old", false), entry(clip("gone.mp4"), "Deleted", false)], &path));
        assert!(clips::save_history_to(&[entry(clip("a.mp4"), "Old", true), entry(clip("b.mp4"), "Newest", true)], &path));
        let before = std::fs::read(&path).unwrap();
        let backup = path.with_extension("backup.json");
        let backup_before = std::fs::read(&backup).unwrap();

        let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        let mut ctrl = make_test_controller(Settings { running: false, ..Settings::default() });
        assert!(ctrl.history_unread.is_some());
        // The folder scan finds both clips again without their titles, and a new clip arrives.
        ctrl.append_history(HistoryEntry { status: "imported".into(), ..entry(clip("b.mp4"), "", false) });
        ctrl.append_history(entry(clip("new.mp4"), "New clip", false));
        assert!(ctrl.toggle_favorite(ctrl.history[0].runtime_id).is_err());
        ctrl.retry_unread_history();
        assert!(ctrl.history_unread.is_some() && ctrl.history_dirty);
        drop(lock);
        assert_eq!(std::fs::read(&path).unwrap(), before, "a busy Library file must stay as it was");
        assert_eq!(std::fs::read(&backup).unwrap(), backup_before);

        ctrl.retry_unread_history();
        ctrl.poll_history(true);
        assert!(ctrl.history_unread.is_none() && !ctrl.history_dirty && !ctrl.history_recovered);
        let titles = |items: &[HistoryEntry]| items.iter().map(|e| (e.title.clone(), e.favorite)).collect::<Vec<_>>();
        let expected = vec![("Old".to_owned(), true), ("Newest".to_owned(), true), ("New clip".to_owned(), false)];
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
        let picked = |confirmed: &[u64]| ctrl.chosen_clip_files(&ids, confirmed).iter().map(|t| t.0).collect::<Vec<_>>();
        assert_eq!(picked(&[]), vec![ids[0], ids[4]]);
        assert_eq!(picked(&[ids[1]]), vec![ids[0], ids[1], ids[4]]);
        // The file another favorite uses stays, even when both were confirmed.
        assert_eq!(picked(&[ids[1], ids[3]]), vec![ids[0], ids[1], ids[3], ids[4]]);
    }

    #[test]
    fn screenshot_confirmation_waits_for_clip_prompts() {
        let _iso = ScopedAppData::new();
        let mut ctrl = make_test_controller(Settings { sound_cue: false, ..Settings::default() });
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
        ctrl.on_voice(VoiceHeard { kind: VoiceKind::Screenshot, text: "removed phrase".into() });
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
            custom_screenshot_phrases: std::env::var("CLIP_IT_TEST_SHOT_PHRASE").into_iter().collect(),
            sound_cue: false,
            hype_phrases: video,
            audio_clips_folder: dir.path().to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let mut ctrl = make_test_controller(settings.clone());
        if video {
            ctrl.sync_video_recorder();
        }
        let mut wav =
            hound::WavReader::open(std::env::var("CLIP_IT_SCREENSHOT_WAV").unwrap()).unwrap();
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
        ctrl.toast_action_tx.send(ToastAction::Open(ack.id)).unwrap();
        ctrl.drain_toast_actions();
        assert!(ctrl.toast.is_none());
        assert_eq!(ctrl.open_screenshot.take().unwrap().file, ctrl.history[0].file);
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
        assert!(ctrl.delete_clip_with(id, |p| std::fs::rename(p, dir.path().join("bin.jpg"))).unwrap());
        ctrl.poll_history(true);
        assert!(load_history().is_empty());
    }

    #[test]
    fn capture_boundary_finishes_accepted_clips_and_blocks_new_triggers() {
        let _iso = ScopedAppData::new();
        let dir = tempdir().unwrap();
        let mut settings = Settings::default();
        settings.running = true;
        settings.clip_mode = "audio".into();
        settings.audio_clip_length = 2;
        settings.audio_clip_forward = 60;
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
        let mut settings = Settings::default();
        settings.running = true;
        settings.clip_mode = "audio".into();
        settings.audio_clip_length = 2;
        settings.audio_clip_forward = 10;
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
        let mut settings = Settings::default();
        settings.running = true;
        settings.clip_mode = "audio".into();
        settings.audio_clip_length = 4;
        settings.audio_clip_forward = 0;
        settings.auto_clip = false;
        settings.popup_seconds = 15;
        settings.defaults.cooldown = 0.0;
        settings.audio_clips_folder = dir.path().to_string_lossy().into_owned();
        settings.sound_cue = false;

        let mut ctrl = make_test_controller(settings);
        let mic = SourceKey::mic("");

        // Feed loud audio (0.6) in [0..4s] and quiet audio (0.05) in [4..12s]
        let loud = vec![0.6_f32; SR as usize / 20];
        let quiet = vec![0.05_f32; SR as usize / 20];
        for i in 1..=80 {
            ctrl.engine
                .recorder
                .feed(&mic, &loud, 1, 30.0, Some(i as f64 * 0.05));
        }
        for i in 81..=240 {
            ctrl.engine
                .recorder
                .feed(&mic, &quiet, 1, 30.0, Some(i as f64 * 0.05));
        }

        // Detected laugh at original trigger t = 4.0, confirmed later (e.g. after 6s delay)
        ctrl.on_laugh(Some(mic), "laughter", None, None);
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
        let mut settings = Settings::default();
        settings.running = true;
        settings.clip_mode = "audio".into();
        settings.audio_clip_length = 2;
        settings.audio_clip_forward = 0;
        settings.audio_clips_folder = dir.path().to_string_lossy().into_owned();
        settings.sound_cue = false;

        let mut ctrl = make_test_controller(settings);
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
        let mic = SourceKey::mic("");
        let block = vec![0.25_f32; SR as usize / 20];
        let now = ctrl.engine.recorder.now_secs();
        for i in 0..40 {
            ctrl.engine
                .recorder
                .feed(&mic, &block, 1, 30.0, Some(now - (39 - i) as f64 * 0.05));
        }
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
        ctrl.on_laugh(Some(mic), "laughter", None, None);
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
        let mut ctrl = make_test_controller(Settings {
            running: true,
            clip_mode: "audio".into(),
            audio_clip_length: 2,
            audio_clip_forward: forward,
            audio_clips_folder: dir.to_string_lossy().into_owned(),
            sound_cue: false,
            ..Settings::default()
        });
        ctrl.history.clear();
        let now = ctrl.engine.recorder.now_secs();
        for i in 0..40 {
            ctrl.engine.recorder.feed(&SourceKey::mic(""), &vec![0.25_f32; SR as usize / 20], 1, 30.0,
                Some(now - (39 - i) as f64 * 0.05));
        }
        ctrl
    }

    /// Finish the oldest clip that is still recording, as if its last seconds had passed.
    fn save_next(ctrl: &mut Controller, result: Result<Option<(String, u32)>, String>) {
        let fc = ctrl.forward_clips.remove(0);
        ctrl.in_flight_video_saves += 1;
        ctrl.on_video_saved(VideoSaveResult {
            is_video: false, save_id: 0, game_name: String::new(), moment: fc.moment,
            silent: fc.silent, toast_id: fc.toast_id, result,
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
        let (id, until) = ctrl.toast.as_ref().map(|t| (t.id, t.expires_at.unwrap())).unwrap();
        assert_eq!(pill(&ctrl), Some("Clipping"));
        assert!(until > Instant::now() + Duration::from_secs(4), "must stay up until the clip saves");
        save_next(&mut ctrl, saved("a.wav"));
        assert_eq!(pill(&ctrl), Some("Clipped"));
        assert_eq!(ctrl.toast.as_ref().unwrap().id, id, "same pill, not a second popup");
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
            assert!(ctrl.history.is_empty(), "{label} must wait for the time after the press");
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
        assert!(ctrl.toast.as_ref().unwrap().expires_at.unwrap() <= Instant::now() + Duration::from_secs(2));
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
            is_video: false, save_id: 0, game_name: String::new(), moment: None,
            silent: true, toast_id: None, result: Err("disk full".into()),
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
        assert_eq!(pill(&ctrl), Some("Clipping"), "this pill belongs to the newer clip");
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
        ctrl.on_voice(VoiceHeard { kind: VoiceKind::Cancel, text: "don't clip".into() });
        assert_eq!(pill(&ctrl), Some("Clip not saved"));
        ctrl.dismiss_toast();
        ctrl.expire_toasts();
        assert!(ctrl.toast.is_none());

        // Deleted before its turn came.
        ctrl.clipped = Some(ClippedNotice { ids: vec![u64::MAX], since: Instant::now() });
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
        for (action, opens) in [(ToastAction::Open as fn(u64) -> ToastAction, true), (ToastAction::Close, false)] {
            ctrl.clip_now("Hotkey", "button", Some("Audio clip"), false);
            ctrl.drain_clip_queue();
            ctrl.expire_toasts();
            let toast = ctrl.toast.as_ref().unwrap();
            assert_eq!((toast.mode, toast.title.as_str()), (ToastMode::Saved, "Clip saved"));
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
        settings.track_game(GameEntry { exe: "game.exe".into(), name: "Game".into() });
        assert!(over_game(&settings, Some(&game)));
        assert!(!over_game(&settings, Some(&app_window("notes.exe", 1))));
        assert!(!over_game(&settings, None));

        let mut ctrl = make_test_controller(settings);
        ctrl.show_toast(ToastMode::Ask, "Your mic", "laughter", false, None);
        assert!(ctrl.visible_toast().is_some(), "off by default");
        ctrl.toast.as_mut().unwrap().quiet = true;
        assert!(ctrl.visible_toast().is_none());
        assert!(ctrl.has_live_prompt(), "a hidden question can still be answered");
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
        let copied = arboard::Clipboard::new().unwrap().get().file_list().unwrap();
        assert!(copied.len() == 1 && copied[0].ends_with("second.wav"), "{copied:?}");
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
        assert_eq!(video_clip_game(&settings, 1, Some(&launcher), || vec![forge.clone()]), None);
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
        let t1 = ctrl.toast.as_ref().expect("info toast for duplicate pause hotkey");
        assert_eq!(t1.mode, ToastMode::Info);
        assert!(t1.title.contains("Shortcut"));

        ctrl.dismiss_toast();

        // Reject clip hotkey matching pause_hotkey (including canonical case/order equivalence)
        ctrl.apply_recorded_hotkey("hotkey", "ALT+CTRL+P");
        assert_eq!(ctrl.snapshot_settings().hotkey, "ctrl+shift+f8");
        let t2 = ctrl.toast.as_ref().expect("info toast for duplicate clip hotkey");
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
        assert_eq!(fav_matches.len(), 1, "returning video must not create duplicate history");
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
        assert_eq!(regular_matches.len(), 1, "returning regular video must not duplicate history");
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
        let kept: Vec<_> = reloaded_after_return.history.iter().filter(|e| e.is_kept()).collect();
        assert_eq!(kept.len(), 3);
        assert!(kept.iter().any(|e| e.game == "Valorant"));
    }

    #[test]
    fn manual_recording_confirmation_keeps_settings_until_worker_finishes() {
        let _iso = ScopedAppData::new();
        let mut ctrl = make_test_controller(Settings { running: false, ..Settings::default() });
        let (tx, rx) = crossbeam_channel::bounded(1);
        let stop = Arc::new(parking_lot::Mutex::new(None));
        ctrl.manual = Some(super::super::video_recorder::manual::Session {
            video: ctrl.video_recorder.clone(), desktop: false, clock: Instant::now(),
            game: String::new(), time: String::new(),
            start: Arc::new(parking_lot::Mutex::new(Some(0.))), stop: stop.clone(),
            worker: std::thread::spawn(move || { let _ = rx.recv_timeout(Duration::from_secs(3)); Ok(None) }),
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
            if ctrl.manual_exit_ready() { break; }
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
        for name in ["plain", "locked", "favorite", "edited", "playing", "old-version", "gone"] {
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
            ctrl.history.iter().map(|e| e.runtime_id).collect::<Vec<_>>(),
            vec![ids[1], ids[2], ids[3], ids[4]]
        );
        for name in ["locked", "favorite", "edited", "playing"] {
            assert!(dir.path().join(format!("{name}.wav")).exists(), "{name} must stay");
        }
        assert!(bin.join("plain.wav").exists() && bin.join("old-version.wav").exists());
    }

    #[test]
    fn failed_settings_save_warns_and_retries() {
        let _iso = ScopedAppData::new();
        // Already picked, so the PC's device list arriving can't save early.
        let mut ctrl = make_test_controller(Settings { outputs: Some(Vec::new()), ..Settings::default() });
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
        assert!(file.is_file(), "clip file must stay on disk after recycle failure");
        assert_eq!(std::fs::read(&file).unwrap(), payload);
        assert_eq!(ctrl.history.len(), 1, "in-memory history must remain intact");
        assert_eq!(ctrl.history[0].runtime_id, id);
        ctrl.poll_history(true);
        assert_eq!(load_history().len(), 1, "persisted history.json must remain intact");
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
        let mut ctrl = make_test_controller(Settings { running: false, ..Settings::default() });
        assert!(ctrl.can_idle_in_tray());
        let wait = ctrl.paused_waiter();
        ctrl.toast_action_tx.send(ToastAction::Clip(42)).unwrap();
        wait();
        assert!(matches!(ctrl.toast_action_rx.try_recv(), Ok(ToastAction::Clip(42))));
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
        assert!(Arc::ptr_eq(&a, &b), "unchanged reads should share the same Arc<Settings>");

        ctrl.mutate_settings(|s| s.audio_clip_length = 45);
        let c = ctrl.settings_arc();
        assert!(!Arc::ptr_eq(&a, &c), "mutation must publish a fresh Arc<Settings>");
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
        assert!(ctrl.toast.is_none(), "repeat retry failure must not spam another toast");

        std::fs::remove_dir(&hist_path).unwrap();
        assert!(ctrl.retry_save_history());
        assert!(!ctrl.history_dirty);
        assert!(!ctrl.history_recovered, "clean save should clear the recovery banner");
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
        assert!(ctrl.history_recovered, "queuing a write must not clear recovery banner");
        ctrl.poll_history(true);
        assert!(ctrl.history_dirty);
        assert!(ctrl.history_recovered);
        ctrl.dismiss_toast();

        ctrl.rename_clip(1, "Top bins").unwrap();
        assert!(ctrl.history_dirty, "starting a new write must not clear dirty flag");
        ctrl.poll_history(true);
        assert!(ctrl.history_dirty);
        assert!(ctrl.toast.is_none(), "subsequent failed edits must not spam toasts");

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
        ctrl.engine.recorder.feed(&mic, &block, 1, 30.0, Some(now - 1.0));
        assert!(ctrl.engine.recorder.latest_buffered_ts().is_some());

        ctrl.in_flight_video_saves = 1;
        ctrl.mutate_settings(|s| s.listen_mic = false);
        assert!(ctrl.pending_capture_sync.is_some());
        // Already-buffered audio stays available for the in-flight clip save...
        assert!(ctrl.engine.recorder.latest_buffered_ts().is_some());
        // ...but new samples from the disabled mic are rejected immediately.
        ctrl.engine.recorder.feed(&mic, &block, 1, 30.0, Some(now + 1.0));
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
        let mut ctrl = make_test_controller(Settings { running: false, hotkey: "f9".into(), ..Settings::default() });
        ctrl.settings.write().running = true;
        ctrl.refresh_settings_snapshot();
        let block = |ctrl: &mut Controller| {
            ctrl.video_recorder.set_capture_block_for_test(Some(crate::core::video_recorder::CaptureBlock {
                app: Some(winutil::ProtectedApp {
                    name: "Netflix".into(), hwnd: 0, pid: 4242, exe: "chrome.exe".into(), title: "Netflix".into(),
                    monitor: 1, reason: winutil::ProtectedReason::DxgiBlocked,
                }),
                reason: "test".into(),
            }));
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
        assert_eq!(popup(&mut ctrl, 4, false), Some(String::new()), "waits its turn");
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
        assert_eq!((first.title.as_str(), Some(first.subtitle)), ("Can't clip right now", named));
        ctrl.on_hotkey_pressed();
        assert_eq!(ctrl.toast.take().unwrap().id, first.id, "pressing again keeps the same popup");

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
                title: "Netflix - Microsoft Edge".into(),
                monitor: 1,
                reason: winutil::ProtectedReason::DrmService,
            }),
            since: Instant::now(),
            last_seen: Instant::now(),
            foreground_at_block: None,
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
        ctrl.video_recorder
            .set_capture_block_for_test(Some(crate::core::video_recorder::CaptureBlock {
                app: None,
                reason: "Display capture denied".into(),
            }));
        ctrl.check_game(false);
        assert_eq!(ctrl.status(), AppStatus::Blocked);
        assert_eq!(ctrl.protected_app_name(), None);
        assert!(ctrl.video_recorder.capture_block().is_none());

        // Simulate cooldown expiry so clipping resumes automatically.
        let block = ctrl.protected_block.as_mut().unwrap();
        block.since = Instant::now() - Duration::from_secs(25);
        ctrl.check_game(false);
        assert_eq!(ctrl.status(), AppStatus::Blocked, "a page change must not flap capture");
        ctrl.protected_block.as_mut().unwrap().last_seen = Instant::now() - Duration::from_secs(25);
        ctrl.check_game(false);
        assert_eq!(ctrl.status(), AppStatus::Listening);
        ctrl.video_recorder.stop();
        ctrl.engine.stop_all();
    }
}
