//! Audio capture + laugh/sound detection engine (CED-Small AudioSet classifier via sherpa-onnx).

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use crossbeam_channel::Sender;
use parking_lot::{Mutex, RwLock};
use sha2::{Digest, Sha256};

use super::config::Settings;
use super::recorder::{AudioRecorder, SourceKey, SourceKind};
use super::sherpa::AudioTagger;
use super::version;
use super::voice::{VoiceCommands, VoiceSettings};
use super::wasapi::{self, AudioDeviceList, WasapiCapture, CAPTURE_SR};

pub const SR: usize = CAPTURE_SR as usize; // 48_000
pub const MODEL_SR: i32 = 16_000;
pub const HOP: f64 = 0.25;
pub const CHUNK: f64 = 0.05;
pub const KEEP_RATIO: f32 = 0.55;
pub const STALL_SECONDS: f64 = 8.0;
pub const DEFAULT_CHECK_SECS: f64 = 5.0;
pub const GROUP_RATIO: f32 = 0.75;
pub const GROUP_WINDOW: f64 = 1.0;

pub const CED_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/audio-tagging-models/sherpa-onnx-ced-small-audio-tagging-2024-04-19.tar.bz2";

pub struct SoundDef {
    pub key: &'static str,
    pub name: &'static str,
    pub still: &'static str,
    pub hint: &'static str,
    pub labels: &'static [&'static str],
}

pub const SOUNDS: &[SoundDef] = &[
    SoundDef {
        key: "laughter",
        name: "Laughter",
        still: "Still laughing",
        hint: "Laughs, giggles, chuckles and snickers.",
        labels: &[
            "Laughter",
            "Giggle",
            "Snicker",
            "Belly laugh",
            "Chuckle, chortle",
            "Baby laughter",
        ],
    },
    SoundDef {
        key: "cheering",
        name: "Cheering",
        still: "Still cheering",
        hint: "Cheers, whoops and applause.",
        labels: &["Cheering", "Whoop", "Applause"],
    },
    SoundDef {
        key: "shouting",
        name: "Shouting",
        still: "Still shouting",
        hint: "Shouts, yells and bellows.",
        labels: &["Shout", "Yell", "Bellow", "Children shouting"],
    },
    SoundDef {
        key: "screaming",
        name: "Screaming",
        still: "Still screaming",
        hint: "Screams of fright or excitement.",
        labels: &["Screaming", "Squeal"],
    },
    SoundDef {
        key: "gasp",
        name: "Gasp",
        still: "Still going",
        hint: "A sharp breath in, like after a close call.",
        labels: &["Gasp"],
    },
];

pub fn sound_names(key: &str) -> (&'static str, &'static str) {
    for def in SOUNDS {
        if def.key == key {
            return (def.name, def.still);
        }
    }
    match key {
        "hype" => ("Clip phrase", "Clip phrase"),
        "button" => ("Clip button", "Saving"),
        "test" => ("Test clip", "Saving"),
        _ => ("Laughter", "Still laughing"),
    }
}

pub fn label_to_sound(label: &str) -> Option<&'static str> {
    for def in SOUNDS {
        if def.labels.contains(&label) {
            return Some(def.key);
        }
    }
    None
}

pub fn now_unix() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

// The detector reads only complete hops. Shift once, then fill the tail
// directly with each fixed-size capture block as it arrives.
fn push_detection_chunk(window: &mut [f32], mono: &[f32], hop: usize, filled: &mut usize) -> bool {
    if mono.is_empty() || window.is_empty() {
        return false;
    }
    let hop = hop.clamp(1, window.len());
    if *filled < hop && mono.len() <= hop - *filled {
        if *filled == 0 {
            window.copy_within(hop.., 0);
        }
        let start = window.len() - hop + *filled;
        window[start..start + mono.len()].copy_from_slice(mono);
        *filled += mono.len();
        if *filled == hop {
            *filled = 0;
            return true;
        }
        return false;
    }

    // Defensive fallback if an unexpected or oversized chunk ever arrives.
    let wlen = window.len();
    if mono.len() >= wlen {
        window.copy_from_slice(&mono[mono.len() - wlen..]);
        *filled = 0;
        return true;
    }
    let rem = if *filled > 0 && *filled < hop {
        let gap = hop - *filled;
        window[wlen - gap..].copy_from_slice(&mono[..gap]);
        &mono[gap..]
    } else {
        mono
    };
    if !rem.is_empty() {
        window.copy_within(rem.len().., 0);
        window[wlen - rem.len()..].copy_from_slice(rem);
    }
    *filled = 0;
    true
}

/// Downmix interleaved `frames * channels` float32 samples into a reusable mono buffer.
pub fn downmix_into(block: &[f32], channels: usize, mono: &mut Vec<f32>) {
    mono.clear();
    if channels <= 1 {
        mono.extend_from_slice(block);
        return;
    }
    let frames = block.len() / channels;
    mono.reserve(frames);
    if channels == 2 {
        for f in block[..frames * 2].chunks_exact(2) {
            mono.push((f[0] + f[1]) * 0.5);
        }
    } else {
        for f in block[..frames * channels].chunks_exact(channels) {
            let sum: f32 = f.iter().copied().sum();
            mono.push((sum * 0.5).clamp(-1.0, 1.0));
        }
    }
}

/// 48 kHz mono float32 -> 16 kHz mono float32 (exact 3:1 decimation).
pub fn downsample_16k(samples: &[f32]) -> Vec<f32> {
    let n = samples.len() / 3;
    if n == 0 {
        return vec![0.0];
    }
    let mut out = Vec::with_capacity(n);
    for tri in samples[..n * 3].chunks_exact(3) {
        out.push((tri[0] + tri[1] + tri[2]) / 3.0);
    }
    out
}

pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&x| (x as f64) * (x as f64)).sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// Convert raw RMS (0..1) into a perceptual 0..1 meter bar value.
pub fn loudness_meter(rms_val: f32) -> f32 {
    if rms_val <= 1e-6 {
        return 0.0;
    }
    let db = 20.0 * rms_val.log10();
    ((db + 55.0) / 50.0).clamp(0.0, 1.0)
}

static MODEL_DOWNLOAD_LOCK: once_cell::sync::Lazy<Mutex<()>> =
    once_cell::sync::Lazy::new(|| Mutex::new(()));

pub fn verified_ced(dir: &Path) -> bool {
    [
        (
            "model.int8.onnx",
            "ccb9f661014c047e5878a140eda1d816b5579a9ac32a196f062240872e32f489",
        ),
        (
            "class_labels_indices.csv",
            "cdd1049833c4b86127c2773ac0d14a2754b6a6d0d1798002ed5c66e699708429",
        ),
    ]
    .iter()
    .all(|(name, expected)| {
        let Ok(mut file) = fs::File::open(dir.join(name)) else {
            return false;
        };
        let mut hash = Sha256::new();
        std::io::copy(&mut file, &mut hash).is_ok() && format!("{:x}", hash.finalize()) == *expected
    })
}

pub fn ced_model_paths() -> Result<(PathBuf, PathBuf)> {
    let bundled = version::resource("models/ced");
    let b_onnx = bundled.join("model.int8.onnx");
    let b_csv = bundled.join("class_labels_indices.csv");
    if verified_ced(&bundled) {
        return Ok((b_onnx, b_csv));
    }

    let dest = version::data_dir().join("ced");
    let d_onnx = dest.join("model.int8.onnx");
    let d_csv = dest.join("class_labels_indices.csv");

    let _guard = MODEL_DOWNLOAD_LOCK.lock();
    if verified_ced(&dest) {
        return Ok((d_onnx, d_csv));
    }

    log::info!("Downloading CED-Small sound model...");
    fs::create_dir_all(&dest)?;
    let resp = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()?
        .get(CED_URL)
        .header("User-Agent", "ClipIt")
        .send()
        .context("downloading CED-Small archive")?
        .error_for_status()?;
    let stage = tempfile::tempdir_in(&dest)?;
    let bz = bzip2::read::BzDecoder::new(resp.take(64 << 20));
    let mut archive = tar::Archive::new(bz.take(128 << 20));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        if let Some(name @ ("model.int8.onnx" | "class_labels_indices.csv")) =
            path.file_name().and_then(|s| s.to_str())
        {
            anyhow::ensure!(entry.header().entry_type().is_file(), "Expected model file");
            let mut out = fs::File::create_new(stage.path().join(name))?;
            std::io::copy(&mut entry, &mut out)?;
            out.sync_all()?;
        }
    }
    anyhow::ensure!(
        verified_ced(stage.path()),
        "Sound model verification failed"
    );
    for target in [&d_onnx, &d_csv] {
        super::winutil::replace_file_atomic(
            &stage.path().join(target.file_name().unwrap()),
            target,
        )?;
    }
    Ok((d_onnx, d_csv))
}

pub fn classify_with_tagger(
    tagger: &AudioTagger,
    samples_48k: &[f32],
) -> (HashMap<String, f32>, String) {
    let down = downsample_16k(samples_48k);
    let events = tagger.compute(MODEL_SR, &down, 527);
    let mut scores: HashMap<String, f32> = SOUNDS
        .iter()
        .map(|d| (d.key.to_string(), 0.0_f32))
        .collect();
    let mut top = String::new();
    let mut top_score = 0.0_f32;
    for ev in events {
        if let Some(sound_key) = label_to_sound(&ev.name) {
            let entry = scores.entry(sound_key.to_string()).or_insert(0.0);
            let p = ev.prob.clamp(0.0, 1.0);
            // Noisy-OR across sub-labels so split probability mass (e.g. Laughter + Giggle)
            // doesn't drop below threshold when CED spreads confidence across related classes.
            *entry = 1.0 - (1.0 - *entry) * (1.0 - p);
        }
        if ev.prob > top_score {
            top_score = ev.prob;
            top = ev.name;
        }
    }
    (scores, top)
}

/// Number of 0.25s hops required to trigger a sound.
/// Sudden short-burst sounds (screaming, gasp) are capped at 2 hops (0.5s) so quick
/// jumpscare screams aren't dropped by a longer `min_laugh` setting.
pub fn trigger_hops_for(sound: Option<&str>, min_laugh: f64) -> usize {
    let base = (min_laugh / HOP).round().max(1.0) as usize;
    match sound {
        Some("screaming" | "gasp") => base.min(2),
        _ => base,
    }
}

/// Of the enabled trigger sounds that listen to `source`, pick the one with highest `score / level`.
pub fn judge(
    scores: &HashMap<String, f32>,
    source: &str,
    settings: &Settings,
) -> (Option<String>, f32, f32) {
    let mut best: (Option<String>, f32, f32) = (None, 0.0, 0.0);
    let profile = settings.detection();
    for k in settings.active_triggers() {
        if !profile.listens_to(k, source) {
            continue;
        }
        let Some(&score) = scores.get(k) else {
            continue;
        };
        let level = profile.sound_level(k).max(0.01);
        let strength = score / level;
        if best.0.is_none() || strength > best.2 {
            best = (Some(k.clone()), score, strength);
        }
    }
    best
}

/// Fires when >= 75% of the last `need` windows were hits (and the latest window is a hit).
#[derive(Default)]
pub struct TriggerWindow {
    recent: VecDeque<Option<String>>,
}

impl TriggerWindow {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.recent.clear();
    }

    pub fn feed(&mut self, hit: Option<String>, need: usize) -> Option<String> {
        let need = need.max(1);
        self.recent.push_back(hit);
        while self.recent.len() > need {
            self.recent.pop_front();
        }
        if self.recent.len() == need && self.recent.back().and_then(|x| x.as_ref()).is_some() {
            let mut counts: HashMap<&str, usize> = HashMap::new();
            let mut hit_count = 0usize;
            for item in &self.recent {
                if let Some(s) = item {
                    hit_count += 1;
                    *counts.entry(s.as_str()).or_insert(0) += 1;
                }
            }
            let min_hits = ((need as f64) * 0.75).ceil() as usize;
            if hit_count >= min_hits {
                let winner = counts
                    .into_iter()
                    .max_by_key(|&(_, c)| c)
                    .map(|(s, _)| s.to_string());
                self.recent.clear();
                return winner;
            }
        }
        None
    }
}

#[derive(Debug, Clone)]
pub enum SourceLevel {
    Loading,
    Error,
    Score(f32),
}

#[derive(Debug, Clone)]
pub struct SourceTelemetry {
    pub level: SourceLevel,
    pub sound: Option<(String, f32)>,
    pub heard: (String, f32),
    pub volume: f32,
    pub scores: HashMap<String, f32>,
    pub activity_unix: f64,
    pub near_unix: f64,
    pub alive: Instant,
    pub broken_since: Option<f64>,
    pub mix_format: Option<(u32, u16)>,
    pub device_name: String,
    pub channels: usize,
    pub stream_interruptions: u32,
    pub last_error: Option<String>,
    pub exclusion_state: wasapi::LoopbackExclusionState,
}

impl Default for SourceTelemetry {
    fn default() -> Self {
        Self {
            level: SourceLevel::Loading,
            sound: None,
            heard: (String::new(), 0.0),
            volume: 0.0,
            scores: HashMap::new(),
            activity_unix: 0.0,
            near_unix: 0.0,
            alive: Instant::now(),
            broken_since: None,
            mix_format: None,
            device_name: String::new(),
            channels: 0,
            stream_interruptions: 0,
            last_error: None,
            exclusion_state: wasapi::LoopbackExclusionState::Standard,
        }
    }
}

impl SourceTelemetry {
    /// A clean start that remembers an unsolved problem. A listener that keeps stalling would
    /// otherwise look new after every restart and never be reported.
    fn restarted(old: Option<&Self>) -> Self {
        let Some(old) = old else {
            return Self::default();
        };
        Self {
            broken_since: old.broken_since,
            stream_interruptions: old.stream_interruptions,
            last_error: old.last_error.clone(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone)]
pub enum EngineEvent {
    Laugh {
        key: SourceKey,
        sound: String,
    },
    GroupLaugh {
        key: SourceKey,
        sound: String,
        others: Vec<SourceKey>,
    },
    Devices(AudioDeviceList),
}

pub struct Engine {
    settings: Arc<RwLock<Settings>>,
    settings_snapshot: Arc<RwLock<Arc<Settings>>>,
    tx: Sender<EngineEvent>,
    threads: Mutex<HashMap<SourceKey, Arc<AtomicBool>>>,
    /// Active process-loopback `(root_pid, listener_id)` per `SourceKind::App` listener to avoid
    /// double-capturing parent and child processes across different selected apps.
    active_app_pids: Mutex<HashMap<SourceKey, (u32, usize)>>,
    telemetry: Arc<RwLock<HashMap<SourceKey, SourceTelemetry>>>,
    pub calibration: Mutex<Option<super::calibrate::CallSample>>,
    shared_tagger: Mutex<Option<Arc<Mutex<AudioTagger>>>>,
    loading_tagger: Mutex<()>,
    tagger_failed: AtomicBool,
    tagger_generation: AtomicU64,
    gated: Arc<AtomicBool>,
    stalled_restarts: AtomicU64,
    voice: Arc<VoiceCommands>,
    capture_only: bool,
    pub recorder: Arc<AudioRecorder>,
}

/// Windows process-exclusion loopback (`VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK`) captures
/// system-wide audio across all render devices while excluding Clip it!'s own process tree.
/// Only activate it when explicitly enabled AND at most one PC audio output is configured so
/// selecting multiple outputs can never duplicate audio.
pub fn should_use_process_exclusion(s: &Settings, is_loopback: bool) -> bool {
    is_loopback
        && s.exclude_sound_from_clips
        && s.outputs.as_ref().is_some_and(|outs| outs.len() == 1)
}

impl Engine {
    pub fn new(
        settings: Arc<RwLock<Settings>>,
        settings_snapshot: Arc<RwLock<Arc<Settings>>>,
        tx: Sender<EngineEvent>,
        voice: Arc<VoiceCommands>,
    ) -> Arc<Self> {
        Arc::new(Self {
            settings,
            settings_snapshot,
            tx,
            threads: Mutex::new(HashMap::new()),
            active_app_pids: Mutex::new(HashMap::new()),
            telemetry: Arc::new(RwLock::new(HashMap::new())),
            calibration: Mutex::new(None),
            shared_tagger: Mutex::new(None),
            loading_tagger: Mutex::new(()),
            tagger_failed: AtomicBool::new(false),
            tagger_generation: AtomicU64::new(0),
            gated: Arc::new(AtomicBool::new(false)),
            stalled_restarts: AtomicU64::new(0),
            voice,
            capture_only: false,
            recorder: Arc::new(AudioRecorder::new(None)),
        })
    }

    /// A private audio timeline for an explicitly requested desktop session.
    /// No controller event sink, profile mutation, trigger inference or voice input.
    pub(super) fn desktop_audio(mut settings: Settings) -> Arc<Self> {
        settings.running = true;
        settings.audio_clip_length = 5;
        settings.listen_mic &= !settings.exclude_mic_from_clips;
        let mut engine = Self::new(
            Arc::new(RwLock::new(settings.clone())),
            Arc::new(RwLock::new(Arc::new(settings))),
            crossbeam_channel::unbounded().0,
            VoiceCommands::new(crossbeam_channel::unbounded().0),
        );
        Arc::get_mut(&mut engine).unwrap().capture_only = true;
        engine
    }

    /// Update `active_game_target` on a private desktop-audio engine and sync listeners if needed.
    pub(super) fn update_active_game_target(
        self: &Arc<Self>,
        target: Option<super::config::ActiveGameAudio>,
    ) {
        let changed = {
            let mut s = self.settings.write();
            if s.active_game_target == target {
                false
            } else {
                s.select_game_target(target);
                *self.settings_snapshot.write() = Arc::new(s.clone());
                s.uses_app_audio_capture() && s.capture_active_game_audio
            }
        };
        if changed {
            self.sync();
        }
    }

    pub fn is_tagger_loaded(&self) -> bool {
        self.shared_tagger.lock().is_some()
    }

    pub fn stalled_restarts(&self) -> u64 {
        self.stalled_restarts.load(Ordering::Relaxed)
    }

    /// The last attempt to load the sound model failed, so no sound can be detected.
    pub fn sound_model_failed(&self) -> bool {
        self.tagger_failed.load(Ordering::Relaxed)
    }

    /// Return the single shared CED AudioTagger instance, loading it once on demand.
    /// Sharing one instance across mic + speaker threads cuts model RAM usage in half.
    fn get_or_load_tagger(&self) -> Result<Option<Arc<Mutex<AudioTagger>>>> {
        // Only other analysis workers wait for model downloads or native startup.
        let _loading = self.loading_tagger.lock();
        let generation = self.tagger_generation.load(Ordering::Acquire);
        // A listener may have passed its gate check just before game exit.
        if self.is_gated() {
            return Ok(None);
        }
        if let Some(existing) = self.shared_tagger.lock().as_ref() {
            return Ok(Some(Arc::clone(existing)));
        }
        let loaded =
            ced_model_paths().and_then(|(onnx, csv)| AudioTagger::new_ced(&onnx, &csv, 1, 527));
        self.tagger_failed.store(loaded.is_err(), Ordering::Relaxed);
        let tagger = loaded?;
        let shared = Arc::new(Mutex::new(tagger));
        let mut slot = self.shared_tagger.lock();
        if self.is_gated() || generation != self.tagger_generation.load(Ordering::Acquire) {
            return Ok(None);
        }
        *slot = Some(Arc::clone(&shared));
        Ok(Some(shared))
    }

    /// Stop listening and recording, but keep the sound model for a quick return to the game.
    pub fn rest(&self) {
        self.gated.store(true, Ordering::Relaxed);
    }

    pub fn set_gated(&self, gated: bool) {
        self.gated.store(gated, Ordering::Relaxed);
        if gated {
            self.unload_tagger();
        }
    }

    pub fn is_gated(&self) -> bool {
        self.gated.load(Ordering::Relaxed)
    }

    pub fn wanted(&self) -> HashSet<SourceKey> {
        let s = self.settings.read();
        if !s.running {
            return HashSet::new();
        }
        let mut keys = HashSet::new();
        if s.uses_app_audio_capture() {
            for app in &s.audio_apps {
                if !app.exe.trim().is_empty() {
                    keys.insert(SourceKey::app(&app.exe));
                }
            }
            if s.capture_active_game_audio {
                if let Some(ref active) = s.active_game_target {
                    if !active.exe.trim().is_empty() {
                        keys.insert(SourceKey::app(&active.exe));
                    }
                }
            }
        } else if let Some(outputs) = &s.outputs {
            for name in outputs {
                keys.insert(SourceKey::out(name.clone()));
            }
        }
        if s.listen_mic {
            keys.insert(SourceKey::mic(s.mic_device.clone()));
        }
        keys
    }

    /// Immediately stop capturing from sources no longer enabled in settings without
    /// discarding already-buffered audio needed by in-flight clip saves.
    pub fn stop_unwanted_keep_buffers(&self) {
        let wanted = self.wanted();
        self.recorder.freeze_unwanted_sources(&wanted);
        let mut threads = self.threads.lock();
        let existing: Vec<SourceKey> = threads.keys().cloned().collect();
        for key in existing {
            if !wanted.contains(&key) {
                if let Some(stop) = threads.remove(&key) {
                    stop.store(true, Ordering::Release);
                }
                self.active_app_pids.lock().remove(&key);
                self.telemetry.write().remove(&key);
            }
        }
    }

    pub fn sync(self: &Arc<Self>) {
        let wanted = self.wanted();
        self.recorder.set_allowed_sources(&wanted);
        let want_exclusion = {
            let s = self.settings_snapshot.read();
            should_use_process_exclusion(&s, true)
        };
        let mut threads = self.threads.lock();
        let existing: Vec<SourceKey> = threads.keys().cloned().collect();
        for key in existing {
            let needs_exclusion_restart =
                key.kind == SourceKind::Out
                    && !want_exclusion
                    && self.telemetry.read().get(&key).is_some_and(|t| {
                        t.exclusion_state == wasapi::LoopbackExclusionState::Active
                    });
            if !wanted.contains(&key) || needs_exclusion_restart {
                if let Some(stop) = threads.remove(&key) {
                    stop.store(true, Ordering::Release);
                }
                if !wanted.contains(&key) {
                    self.recorder.remove_source(&key);
                    self.active_app_pids.lock().remove(&key);
                }
                self.telemetry.write().remove(&key);
            }
        }
        for key in wanted {
            if !threads.contains_key(&key) {
                let stop = Arc::new(AtomicBool::new(false));
                threads.insert(key.clone(), Arc::clone(&stop));
                {
                    let mut map = self.telemetry.write();
                    let fresh = SourceTelemetry::restarted(map.get(&key));
                    map.insert(key.clone(), fresh);
                }
                let engine = Arc::clone(self);
                static NEXT_LISTENER_ID: std::sync::atomic::AtomicUsize =
                    std::sync::atomic::AtomicUsize::new(1);
                let id = NEXT_LISTENER_ID.fetch_add(1, Ordering::Relaxed);
                let tname = format!(
                    "listen-{}-{id}",
                    match key.kind {
                        SourceKind::Mic => "mic",
                        SourceKind::Out => "out",
                        SourceKind::App => "app",
                    }
                );
                std::thread::Builder::new()
                    .name(tname)
                    .spawn(move || engine.listen_loop(key, id, stop))
                    .ok();
            }
        }
    }

    /// Release the shared CED AudioTagger so ~50 MiB of RAM is returned when sound triggers are off or paused.
    pub fn unload_tagger(&self) {
        self.tagger_generation.fetch_add(1, Ordering::Release);
        let previous = self.shared_tagger.lock().take();
        if previous.is_some() {
            log::info!("unloaded CED-Small audio classifier");
            super::winutil::trim_working_set();
        }
    }

    pub fn stop_all(&self) {
        let mut threads = self.threads.lock();
        for (_, stop) in threads.drain() {
            stop.store(true, Ordering::Relaxed);
        }
        self.recorder.clear();
        self.active_app_pids.lock().clear();
        self.telemetry.write().clear();
        self.unload_tagger();
    }

    pub fn reset_alive(&self) {
        let now = Instant::now();
        let mut map = self.telemetry.write();
        for t in map.values_mut() {
            t.alive = now;
        }
    }

    pub fn restart_stalled(self: &Arc<Self>) -> Vec<SourceKey> {
        let now = Instant::now();
        let active_keys: Vec<SourceKey> = self.threads.lock().keys().cloned().collect();
        let mut stalled = Vec::new();
        {
            let map = self.telemetry.read();
            for k in &active_keys {
                if let Some(t) = map.get(k) {
                    if now.duration_since(t.alive).as_secs_f64() > STALL_SECONDS {
                        stalled.push(k.clone());
                    }
                }
            }
        }
        if !stalled.is_empty() {
            let mut threads = self.threads.lock();
            let mut map = self.telemetry.write();
            let unix = now_unix();
            for k in &stalled {
                self.stalled_restarts.fetch_add(1, Ordering::Relaxed);
                log::warn!(
                    "[{}] no audio for {} s, restarting it",
                    k.short_label(),
                    STALL_SECONDS as u32
                );
                if let Some(stop) = threads.remove(k) {
                    stop.store(true, Ordering::Relaxed);
                }
                if let Some(t) = map.get_mut(k) {
                    t.level = SourceLevel::Error;
                    t.broken_since.get_or_insert(unix);
                    t.alive = now;
                }
            }
            drop(map);
            drop(threads);
            self.sync();
        }
        stalled
    }

    pub fn problems(&self, after_secs: f64) -> Vec<SourceKey> {
        let now = now_unix();
        let active: HashSet<SourceKey> = self.threads.lock().keys().cloned().collect();
        let map = self.telemetry.read();
        let mut out: Vec<SourceKey> = map
            .iter()
            .filter_map(|(k, t)| {
                if active.contains(k) {
                    if let Some(since) = t.broken_since {
                        if now - since >= after_secs {
                            return Some(k.clone());
                        }
                    }
                }
                None
            })
            .collect();
        out.sort_by(|a, b| a.source_id().cmp(&b.source_id()));
        out
    }

    pub fn refresh_devices(&self) {
        let tx = self.tx.clone();
        std::thread::Builder::new()
            .name("devices".to_string())
            .spawn(move || {
                let list = wasapi::list_devices();
                let _ = tx.send(EngineEvent::Devices(list));
            })
            .ok();
    }

    pub fn snapshot_telemetry(&self) -> HashMap<SourceKey, SourceTelemetry> {
        self.telemetry.read().clone()
    }

    pub fn source_peak(&self, key: &SourceKey) -> f32 {
        self.telemetry
            .read()
            .get(key)
            .and_then(|t| t.sound.as_ref().map(|(_, s)| *s))
            .unwrap_or(0.0)
    }

    pub fn last_activity(&self) -> f64 {
        let active: HashSet<SourceKey> = self.threads.lock().keys().cloned().collect();
        self.telemetry
            .read()
            .iter()
            .filter(|(k, _)| active.contains(*k))
            .map(|(_, t)| t.activity_unix)
            .fold(0.0_f64, f64::max)
    }

    pub fn laughing(&self, now: f64) -> bool {
        let tol = self.settings.read().detection().pause_tolerance;
        now - self.last_activity() <= tol
    }

    pub fn max_level(&self) -> f32 {
        let active: HashSet<SourceKey> = self.threads.lock().keys().cloned().collect();
        self.telemetry
            .read()
            .iter()
            .filter(|(k, _)| active.contains(*k))
            .filter_map(|(_, t)| match t.level {
                SourceLevel::Score(v) => Some(v),
                _ => None,
            })
            .fold(0.0_f32, f32::max)
    }

    fn together(&self, key: &SourceKey, now: f64) -> Vec<SourceKey> {
        let active: HashSet<SourceKey> = self.threads.lock().keys().cloned().collect();
        self.telemetry
            .read()
            .iter()
            .filter(|(k, t)| {
                *k != key
                    && active.contains(*k)
                    && k.kind != key.kind
                    && now - t.near_unix <= GROUP_WINDOW
            })
            .map(|(k, _)| k.clone())
            .collect()
    }

    fn resting(&self, key: &SourceKey) -> bool {
        if !self.gated.load(Ordering::Relaxed) {
            return false;
        }
        !(key.kind == SourceKind::Mic && self.voice.is_active())
    }

    fn listen_loop(&self, key: SourceKey, listener_id: usize, stop: Arc<AtomicBool>) {
        wasapi::com_init_thread();
        let label = key.short_label();
        let mut last_error = String::new();

        while !stop.load(Ordering::Relaxed) {
            if self.resting(&key) {
                if !stop.load(Ordering::Acquire) {
                    if let Some(t) = self.telemetry.write().get_mut(&key) {
                        t.alive = Instant::now();
                        t.broken_since = None;
                        t.level = SourceLevel::Score(0.0);
                        t.heard = ("paused".to_string(), 0.0);
                        if key.kind == SourceKind::App {
                            t.device_name = "Paused".to_string();
                        }
                        t.volume = 0.0;
                        t.scores.clear();
                    }
                }
                super::winutil::sleep_interruptible(&stop, Duration::from_millis(250));
                continue;
            }
            if !stop.load(Ordering::Acquire) {
                if let Some(t) = self.telemetry.write().get_mut(&key) {
                    t.alive = Instant::now();
                }
            }

            let is_app = key.kind == SourceKind::App;
            let is_loopback = matches!(key.kind, SourceKind::Out | SourceKind::App);
            let want_exclude = {
                let s = self.settings_snapshot.read();
                should_use_process_exclusion(&s, key.kind == SourceKind::Out)
            };
            // Ensure active_app_pids is always cleaned up for this exact listener_id on exit.
            struct AppPidGuard<'a> {
                map: &'a Mutex<HashMap<SourceKey, (u32, usize)>>,
                key: Option<(SourceKey, usize)>,
            }
            impl Drop for AppPidGuard<'_> {
                fn drop(&mut self) {
                    if let Some((k, lid)) = self.key.take() {
                        let mut guard = self.map.lock();
                        if guard.get(&k).is_some_and(|&(_, cur_id)| cur_id == lid) {
                            guard.remove(&k);
                        }
                    }
                }
            }
            let mut app_target_pid: Option<u32> = None;
            let mut _app_pid_guard = AppPidGuard {
                map: &self.active_app_pids,
                key: None,
            };
            let mut stream = if is_app {
                if !wasapi::process_loopback_supported() {
                    let msg = "Per-app audio requires Windows 10 (20348+) or Windows 11".to_string();
                    if msg != last_error {
                        log::warn!("[{}] {}", label, msg);
                        last_error = msg;
                    }
                    if !stop.load(Ordering::Acquire) {
                        if let Some(t) = self.telemetry.write().get_mut(&key) {
                            t.level = SourceLevel::Error;
                            t.broken_since.get_or_insert_with(now_unix);
                            t.last_error = Some(last_error.clone());
                            t.device_name = "Unsupported Windows version".into();
                        }
                    }
                    super::winutil::sleep_interruptible(&stop, Duration::from_secs(5));
                    continue;
                }
                let snap = super::winutil::snapshot_processes();
                let preferred_pid = self
                    .settings_snapshot
                    .read()
                    .active_game_target
                    .as_ref()
                    .filter(|t| t.exe.eq_ignore_ascii_case(&key.name))
                    .map(|t| t.pid);
                let Some(target_pid) = snap.select_capture_pid_lazy(
                    &key.name,
                    preferred_pid,
                    wasapi::active_audio_pids,
                    std::process::id(),
                ) else {
                    if !stop.load(Ordering::Acquire) {
                        if let Some(t) = self.telemetry.write().get_mut(&key) {
                            t.alive = Instant::now();
                            t.broken_since = None;
                            t.last_error = None;
                            t.level = SourceLevel::Score(0.0);
                            t.heard = ("waiting for app".to_string(), 0.0);
                            t.device_name = "Waiting for app".to_string();
                            t.volume = 0.0;
                            t.scores.clear();
                        }
                    }
                    super::winutil::sleep_interruptible(&stop, Duration::from_millis(1000));
                    continue;
                };
                // Atomically check parent coverage and claim this root PID before opening the
                // stream so simultaneously starting parent+child apps cannot double-capture.
                let covered_by_parent = {
                    let mut pids = self.active_app_pids.lock();
                    let covered = pids.iter().any(|(other_k, &(other_pid, _))| {
                        other_k != &key && snap.is_descendant_of(target_pid, other_pid)
                    });
                    if !covered && !stop.load(Ordering::Acquire) {
                        pids.insert(key.clone(), (target_pid, listener_id));
                        _app_pid_guard.key = Some((key.clone(), listener_id));
                    }
                    covered
                };
                if covered_by_parent {
                    if !stop.load(Ordering::Acquire) {
                        if let Some(t) = self.telemetry.write().get_mut(&key) {
                            t.alive = Instant::now();
                            t.broken_since = None;
                            t.last_error = None;
                            t.level = SourceLevel::Score(0.0);
                            t.heard = ("captured with parent".to_string(), 0.0);
                            t.device_name = "Included in parent app".to_string();
                            t.volume = 0.0;
                        }
                    }
                    super::winutil::sleep_interruptible(&stop, Duration::from_millis(1500));
                    continue;
                }
                if stop.load(Ordering::Acquire) {
                    break;
                }
                match WasapiCapture::open_process_loopback(target_pid, &key.name) {
                    Ok(s) => {
                        app_target_pid = Some(target_pid);
                        s
                    }
                    Err(e) => {
                        drop(_app_pid_guard);
                        let msg = format!("{:#}", e);
                        if msg != last_error {
                            log::warn!("[{}] couldn't start app capture: {}", label, msg);
                            last_error = msg;
                        }
                        if !stop.load(Ordering::Acquire) {
                            if let Some(t) = self.telemetry.write().get_mut(&key) {
                                t.level = SourceLevel::Error;
                                t.broken_since.get_or_insert_with(now_unix);
                                t.last_error = Some(last_error.clone());
                            }
                        }
                        super::winutil::sleep_interruptible(&stop, Duration::from_secs(3));
                        continue;
                    }
                }
            } else {
                match WasapiCapture::open_with_options(&key.name, is_loopback, want_exclude) {
                    Ok(s) => s,
                    Err(e) => {
                        let msg = format!("{:#}", e);
                        if msg != last_error {
                            log::warn!("[{}] couldn't start: {}", label, msg);
                            last_error = msg;
                        }
                        if !stop.load(Ordering::Relaxed) {
                            if let Some(t) = self.telemetry.write().get_mut(&key) {
                                t.level = SourceLevel::Error;
                                t.broken_since.get_or_insert_with(now_unix);
                                t.last_error = Some(last_error.clone());
                                t.exclusion_state = wasapi::LoopbackExclusionState::Standard;
                            }
                        }
                        super::winutil::sleep_interruptible(&stop, Duration::from_secs(3));
                        continue;
                    }
                }
            };
            // Opening can wait on the Windows microphone prompt. A newer listener may have
            // taken over by then, and starting here would cut off its voice commands.
            if stop.load(Ordering::Relaxed) {
                break;
            }
            if let Some(t) = self.telemetry.write().get_mut(&key) {
                t.mix_format = stream.mix_format;
                t.device_name = if is_app {
                    "Capturing".to_string()
                } else {
                    stream.device.name.clone()
                };
                t.channels = stream.channels;
                t.exclusion_state = stream.exclusion_state;
                t.broken_since = None;
                t.last_error = None;
            }

            log::info!("listening on: {}", stream.device.name);
            last_error.clear();

            let follow_default = key.name.is_empty();
            let mut checked_default = Instant::now();
            let chunk_frames = (SR as f64 * CHUNK).round() as usize;
            let mut mono = Vec::with_capacity(chunk_frames);
            let voice_session =
                (key.kind == SourceKind::Mic).then(|| self.voice.begin_mic_session());
            // Keep at most 400 ms of analysis work. Never stall WASAPI or the recording for inference.
            std::thread::scope(|scope| {
                let (tx, rx) = crossbeam_channel::bounded::<(u64, Vec<f32>, bool)>(8);
                let mut sequence = 0u64;
                let analyze = |rx: crossbeam_channel::Receiver<(u64, Vec<f32>, bool)>| {
                    let key = key.clone();
                    let stop = stop.clone();
                    let label = key.short_label();
                    let mut tagger: Option<Arc<Mutex<AudioTagger>>> = None;
                    let mut last_model_error = String::new();
                    let mut retry_model_at = Instant::now();
                    let mut expected = 0;
                    let mut window = vec![0.0_f32; SR];
                    let mut voice_cfg = VoiceSettings::default();
                    let per_hop = (HOP / CHUNK).round() as usize; // 5
                    let hop_tail = chunk_frames * per_hop;
                    let mut filled = 0;
                    let mut trigger = TriggerWindow::new();
                    let mut group_trigger = TriggerWindow::new();
                    let mut near_logged = 0.0_f64;
                    let src_id = key.source_id();
                    let mut previous_game = String::new();
                    let mut previous_triggers = Vec::<String>::new();

                    while let Ok((seq, mono, gated)) = rx.recv() {
                        if stop.load(Ordering::Acquire) {
                            break;
                        }
                        if seq != expected || gated != self.is_gated() {
                            window.fill(0.0);
                            filled = 0;
                            trigger.clear();
                            group_trigger.clear();
                        }
                        expected = seq + 1;
                        if gated != self.is_gated() {
                            continue;
                        }
                        let hop_ready =
                            push_detection_chunk(&mut window, &mono, hop_tail, &mut filled);
                        let maybe_voice = voice_session.is_some() && self.voice.is_ready();
                        if maybe_voice {
                            voice_cfg.sync_from(&self.settings.read());
                        }
                        if maybe_voice {
                            if let Some(session) = voice_session {
                                self.voice.feed_session(session, &mono, gated, &voice_cfg);
                            }
                        }

                        if !hop_ready {
                            continue;
                        }

                        let settings_snap = Arc::clone(&self.settings_snapshot.read());
                        let vol = rms(&window[window.len() - hop_tail..]);

                        if self.resting(&key) {
                            tagger = None;
                            continue;
                        }
                        let active_triggers = settings_snap
                            .active_triggers()
                            .filter(|sound| settings_snap.detection().listens_to(sound, &src_id));
                        if previous_game != settings_snap.active_game
                            || !previous_triggers.iter().eq(active_triggers.clone())
                        {
                            previous_game.clone_from(&settings_snap.active_game);
                            previous_triggers.clear();
                            previous_triggers.extend(active_triggers.cloned());
                            trigger.clear();
                            group_trigger.clear();
                        }
                        // Calibration may target a different profile. Skip inference for
                        // record-only outputs without unloading the mic's shared model.
                        let record_only = previous_triggers.is_empty()
                            && !self
                                .calibration
                                .lock()
                                .as_ref()
                                .is_some_and(|c| c.uses_source(&src_id));
                        if gated || record_only {
                            if gated {
                                tagger = None;
                            }
                            if record_only
                                && tagger.take().is_some()
                                && !settings_snap.has_active_triggers()
                            {
                                self.unload_tagger();
                            }
                            if let Some(t) = self.telemetry.write().get_mut(&key) {
                                t.level = SourceLevel::Score(0.0);
                                t.sound = None;
                                let reason = if gated {
                                    "paused"
                                } else {
                                    "sound detection off"
                                };
                                t.heard = (reason.into(), vol);
                                t.scores.clear();
                                t.activity_unix = 0.0;
                                t.near_unix = 0.0;
                            }
                            trigger.clear();
                            group_trigger.clear();
                            window.fill(0.0);
                            continue;
                        }

                        // Capture, metering, and voice commands run even when sound classification is off.
                        if tagger.is_none() {
                            if Instant::now() < retry_model_at {
                                continue;
                            }
                            if let Some(t) = self.telemetry.write().get_mut(&key) {
                                t.level = SourceLevel::Loading;
                            }
                            match self.get_or_load_tagger() {
                                Ok(Some(loaded)) => tagger = Some(loaded),
                                Ok(None) => continue,
                                Err(e) => {
                                    let msg = format!("{e:#}");
                                    if msg != last_model_error {
                                        log::warn!("[{}] couldn't load classifier: {}", label, msg);
                                        last_model_error = msg;
                                    }
                                    if let Some(t) = self.telemetry.write().get_mut(&key) {
                                        t.level = SourceLevel::Error;
                                    }
                                    retry_model_at = Instant::now() + Duration::from_secs(3);
                                    continue;
                                }
                            }
                        }
                        if rms(&window) < settings_snap.detection().silence_level {
                            if let Some(t) = self.telemetry.write().get_mut(&key) {
                                t.level = SourceLevel::Score(0.0);
                                t.heard = ("silence".to_string(), vol);
                                t.scores.clear();
                            }
                            trigger.clear();
                            group_trigger.clear();
                            continue;
                        }

                        let (scores, top) = {
                            let guard = tagger.as_ref().unwrap().lock();
                            classify_with_tagger(&guard, &window)
                        };
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }

                        let calibrating = self
                            .calibration
                            .lock()
                            .as_mut()
                            .is_some_and(|sample| sample.observe(&src_id, &scores));
                        let (sound_opt, score, strength) = judge(&scores, &src_id, &settings_snap);
                        let unix = now_unix();
                        if let Some(t) = self.telemetry.write().get_mut(&key) {
                            t.level =
                                SourceLevel::Score(strength * settings_snap.detection().threshold);
                            t.sound = sound_opt.as_ref().map(|s| (s.clone(), score));
                            t.scores = scores;
                            t.heard = (top, vol);
                            if strength >= KEEP_RATIO {
                                t.activity_unix = unix;
                            }
                            if strength >= GROUP_RATIO {
                                t.near_unix = unix;
                            }
                        }

                        // Muting sound prompts here leaves manual saves and voice commands intact.
                        if calibrating {
                            trigger.clear();
                            group_trigger.clear();
                            continue;
                        }
                        if settings_snap.detection().group_laughs {
                            let group_need = ((settings_snap.detection().min_laugh / 2.0) / HOP)
                                .round()
                                .max(1.0) as usize;
                            let group_hit = if strength >= GROUP_RATIO {
                                sound_opt.clone()
                            } else {
                                None
                            };
                            if let Some(together_sound) = group_trigger.feed(group_hit, group_need)
                            {
                                let others = self.together(&key, unix);
                                if others.is_empty() && unix - near_logged > 20.0 {
                                    near_logged = unix;
                                    log::info!(
                                        "[{}] {} at {:.2}, but no group source ready",
                                        label,
                                        together_sound,
                                        strength
                                    );
                                }
                                if !others.is_empty() {
                                    log::info!(
                                        "[{}] group {} with {} other(s) (score {:.2})",
                                        label,
                                        together_sound,
                                        others.len(),
                                        score
                                    );
                                    trigger.clear();
                                    let _ = self.tx.send(EngineEvent::GroupLaugh {
                                        key: key.clone(),
                                        sound: together_sound,
                                        others,
                                    });
                                    continue;
                                }
                            }
                        }

                        let trig_need = trigger_hops_for(
                            sound_opt.as_deref(),
                            settings_snap.detection().min_laugh,
                        );
                        let trig_hit = if strength >= 1.0 { sound_opt } else { None };
                        if let Some(heard_sound) = trigger.feed(trig_hit, trig_need) {
                            log::info!("[{}] {} (score {:.2})", label, heard_sound, score);
                            let _ = self.tx.send(EngineEvent::Laugh {
                                key: key.clone(),
                                sound: heard_sound,
                            });
                        }
                    }
                };
                if !self.capture_only {
                    scope.spawn(move || analyze(rx));
                }
                loop {
                    if stop.load(Ordering::Relaxed) {
                        break;
                    }
                    if self.resting(&key) {
                        log::info!("[{}] resting until a game is in front", label);
                        break;
                    }
                    let block = match stream.read_frames(chunk_frames, &stop) {
                        Ok(Some(b)) => b,
                        Ok(None) => break,
                        Err(e) => {
                            log::warn!("[{}] audio stopped: {:#}", label, e);
                            if !stop.load(Ordering::Relaxed) {
                                if let Some(t) = self.telemetry.write().get_mut(&key) {
                                    t.level = SourceLevel::Error;
                                    t.broken_since.get_or_insert_with(now_unix);
                                    t.stream_interruptions += 1;
                                    t.last_error = Some(format!("{e:#}"));
                                }
                            }
                            super::winutil::sleep_interruptible(&stop, Duration::from_secs(2));
                            break;
                        }
                    };

                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    if self.resting(&key) {
                        log::info!("[{}] resting until a game is in front", label);
                        break;
                    }
                    if key.kind == SourceKind::Out
                        && should_use_process_exclusion(&self.settings_snapshot.read(), true)
                            != want_exclude
                    {
                        log::info!(
                            "[{}] restarting loopback to update notification sound exclusion",
                            label
                        );
                        break;
                    }
                    let (keep_secs, running, skip_mic) = {
                        let s = self.settings.read();
                        let skip_mic = !is_loopback && s.exclude_mic_from_clips;
                        (super::config::required_buffer_secs(&s), s.running, skip_mic)
                    };
                    let gated = self.is_gated();
                    if skip_mic && !self.recorder.manual_mic.load(Ordering::Acquire) {
                        // Clips will not contain the mic, so do not hold it in memory either.
                        // Voice commands and sound detection use the live audio below.
                        self.recorder.drop_excluded_mics();
                    } else if running && !gated {
                        self.recorder.feed(
                            &key,
                            &block,
                            stream.channels,
                            keep_secs,
                            Some(stream.chunk_end(self.recorder.epoch())),
                        );
                    }

                    let default_check_secs = if is_app {
                        1.5
                    } else if want_exclude {
                        2.0
                    } else {
                        DEFAULT_CHECK_SECS
                    };
                    if checked_default.elapsed().as_secs_f64() > default_check_secs {
                        checked_default = Instant::now();
                        if let Some(tpid) = app_target_pid {
                            let snap = super::winutil::snapshot_processes();
                            let still_ours = snap.contains_pid(tpid)
                                && snap.exe_for_pid(tpid) == Some(key.name.as_str());
                            let preferred_changed = self
                                .settings_snapshot
                                .read()
                                .active_game_target
                                .as_ref()
                                .filter(|t| t.exe.eq_ignore_ascii_case(&key.name))
                                .is_some_and(|t| {
                                    snap.root_ancestor_for_pid(t.pid, &key.name) != tpid
                                });
                            let covered_by_parent = {
                                let pids = self.active_app_pids.lock();
                                pids.iter().any(|(other_k, &(other_pid, _))| {
                                    other_k != &key && snap.is_descendant_of(tpid, other_pid)
                                })
                            };
                            // For multi-root apps (e.g. separate browser instances), switch if
                            // this root has no active audio session while another root does.
                            let better_audio_root = if still_ours && !preferred_changed {
                                let roots = snap.root_pids_for_exe(&key.name, std::process::id());
                                if roots.len() > 1 {
                                    let active_audio = wasapi::active_audio_pids();
                                    let cur_has_audio = active_audio
                                        .iter()
                                        .any(|&apid| snap.is_descendant_of(apid, tpid));
                                    !cur_has_audio
                                        && roots.iter().any(|&r| {
                                            r != tpid
                                                && active_audio
                                                    .iter()
                                                    .any(|&apid| snap.is_descendant_of(apid, r))
                                        })
                                } else {
                                    false
                                }
                            } else {
                                false
                            };
                            if !still_ours
                                || preferred_changed
                                || covered_by_parent
                                || better_audio_root
                            {
                                log::info!(
                                    "[{}] app process tree changed; refreshing capture",
                                    label
                                );
                                break;
                            }
                        } else if follow_default {
                            if let Ok(def) = wasapi::default_device_info(!is_loopback) {
                                if def.id != stream.device.id {
                                    log::info!("[{}] Windows' default audio device changed", label);
                                    break;
                                }
                            }
                        } else if want_exclude {
                            if let Ok(def) = wasapi::default_device_info(false) {
                                let is_now_default = def.id == stream.device.id;
                                let was_active = stream.exclusion_state
                                    == wasapi::LoopbackExclusionState::Active;
                                let was_not_default = stream.exclusion_state
                                    == wasapi::LoopbackExclusionState::NotDefaultDevice;
                                if (was_active && !is_now_default)
                                    || (was_not_default && is_now_default)
                                {
                                    log::info!(
                                    "[{}] Windows' default speaker changed; updating sound exclusion",
                                    label
                                );
                                    break;
                                }
                            }
                        }
                    }

                    if self.capture_only {
                        if let Some(t) = self.telemetry.write().get_mut(&key) {
                            t.alive = Instant::now();
                            t.broken_since = None;
                        }
                        continue;
                    }
                    downmix_into(&block, stream.channels, &mut mono);

                    let vol_chunk = rms(&mono);
                    if let Some(t) = self.telemetry.write().get_mut(&key) {
                        t.volume = vol_chunk;
                        t.alive = Instant::now();
                        t.broken_since = None;
                    }

                    let _ = tx.try_send((sequence, mono.clone(), gated));
                    sequence += 1;
                }
                drop(tx);
            });
            if let Some(session) = voice_session {
                self.voice.end_mic_session(session);
            }
        }
    }
}

/// Expose whether a bundled or cached CED model exists without triggering a download.
#[cfg(test)]
fn ced_model_ready() -> bool {
    let b = version::resource("models/ced");
    if b.join("model.int8.onnx").is_file() && b.join("class_labels_indices.csv").is_file() {
        return true;
    }
    let d = version::data_dir().join("ced");
    d.join("model.int8.onnx").is_file() && d.join("class_labels_indices.csv").is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detection_hops_match_per_chunk_shifts_across_resets() {
        let frames = (SR as f64 * CHUNK).round() as usize;
        let per_hop = (HOP / CHUNK).round() as usize;
        let mut old = vec![0.0; SR];
        let mut new = old.clone();
        let mut filled = 0;
        for i in 0..100 {
            let block: Vec<_> = (0..frames)
                .map(|j| ((i * frames + j) % 65537) as f32 / 32768.0 - 1.0)
                .collect();
            old.copy_within(frames.., 0);
            old[SR - frames..].copy_from_slice(&block);
            let ready = push_detection_chunk(&mut new, &block, frames * per_hop, &mut filled);
            assert_eq!(ready, (i + 1) % per_hop == 0);
            if ready {
                assert_eq!(new, old);
                if matches!(i, 34 | 39 | 74) {
                    old.fill(0.0);
                    new.fill(0.0);
                }
            }
        }
    }

    #[test]
    fn detection_chunk_guard_handles_empty_short_straddling_and_oversized_blocks() {
        let mut old = vec![0.0f32; 16];
        let mut new = old.clone();
        let mut filled = 0usize;
        let hop = 6usize;

        // Empty block is a no-op
        assert!(!push_detection_chunk(&mut new, &[], hop, &mut filled));
        assert_eq!(filled, 0);

        // Sequence with short, straddling, exact, and oversized blocks
        let seq: Vec<Vec<f32>> = vec![
            vec![1.0, 2.0],
            vec![3.0, 4.0, 5.0, 6.0, 7.0], // straddles hop=6 (gap=4, rem=1)
            vec![8.0, 9.0, 10.0],
            vec![11.0, 12.0, 13.0],               // completes hop=6 cleanly
            (14..34).map(|x| x as f32).collect(), // oversized (> window.len())
            vec![34.0, 35.0, 36.0, 37.0, 38.0, 39.0], // exact hop after reset
        ];
        for block in &seq {
            let mlen = block.len().min(old.len());
            old.copy_within(mlen.., 0);
            let wlen = old.len();
            old[wlen - mlen..].copy_from_slice(&block[block.len() - mlen..]);
            let ready = push_detection_chunk(&mut new, block, hop, &mut filled);
            if ready {
                assert_eq!(new, old);
            }
        }
        assert_eq!(filled, 0);
        assert_eq!(new, old);
    }

    #[test]
    fn test_trigger_window_75_percent_rule() {
        let mut tw = TriggerWindow::new();
        // need=4 -> 3 of 4 hits required, with last being a hit
        assert_eq!(tw.feed(Some("laughter".into()), 4), None);
        assert_eq!(tw.feed(None, 4), None);
        assert_eq!(tw.feed(Some("laughter".into()), 4), None);
        assert_eq!(tw.feed(Some("laughter".into()), 4), Some("laughter".into()));
    }

    #[test]
    fn every_sound_defaults_to_mic_and_output_opt_ins_survive_reload() {
        use super::super::config::SOUND_KEYS;
        let mut s = Settings::from_json_value(&serde_json::json!({
            "triggers": SOUND_KEYS,
            "sound_sources": {},
            "detection_profiles": {"Game": {"triggers": SOUND_KEYS}}
        }))
        .unwrap();
        for game in [None, Some("Game")] {
            s.select_game(game);
            for sound in SOUND_KEYS {
                let scores = HashMap::from([(sound.to_string(), 1.0)]);
                assert_eq!(judge(&scores, "mic", &s).0.as_deref(), Some(*sound));
                assert_eq!(judge(&scores, "out:Speakers", &s).0, None);
            }
        }
        s.defaults
            .set_sound_source("laughter", "out:Speakers", true);
        let saved = serde_json::to_value(&s).unwrap();
        let mut loaded = Settings::from_json_value(&saved).unwrap();
        let p = &mut loaded.defaults;
        assert!(p.listens_to("laughter", "mic"));
        assert!(p.listens_to("laughter", "out:Speakers"));
        assert!(!p.listens_to("cheering", "out:Speakers"));
        assert!(!p.listens_to("laughter", "out:New device"));
        p.set_sound_source("laughter", "mic", false);
        assert!(!p.listens_to("laughter", "mic"));
        assert!(p.listens_to("laughter", "out:Speakers"));
        p.set_sound_source("laughter", "out:Speakers", false);
        assert!(p.listens_to("laughter", "mic"));
        assert!(!p.listens_to("laughter", "out:Speakers"));
    }

    #[test]
    fn test_judge_respects_source_filter_and_levels() {
        let mut s = Settings::default();
        s.defaults.triggers = vec!["laughter".into(), "cheering".into()];
        s.defaults.threshold = 0.30;
        s.defaults.sound_levels.insert("cheering".into(), 0.20);
        s.defaults
            .set_sound_source("laughter", "out:Speakers", true);

        let mut scores = HashMap::new();
        scores.insert("laughter".into(), 0.30); // strength 1.0
        scores.insert("cheering".into(), 0.30); // strength 1.5 (only on mic)

        let (k_mic, _, str_mic) = judge(&scores, "mic", &s);
        assert_eq!(k_mic.as_deref(), Some("cheering"));
        assert!((str_mic - 1.5).abs() < 1e-4);

        let (k_out, _, str_out) = judge(&scores, "out:Speakers", &s);
        assert_eq!(k_out.as_deref(), Some("laughter"));
        assert!((str_out - 1.0).abs() < 1e-4);
    }

    #[test]
    fn judge_uses_the_current_games_sources_and_thresholds() {
        let mut s = Settings::default();
        let profile = s.profile_mut(Some("Horror"));
        profile.triggers = vec!["screaming".into()];
        profile.sound_levels.insert("screaming".into(), 0.5);
        profile
            .sound_sources
            .insert("screaming".into(), vec!["mic".into()]);
        let scores = HashMap::from([("screaming".into(), 0.75), ("laughter".into(), 0.9)]);
        s.select_game(Some("Horror"));
        assert_eq!(judge(&scores, "mic", &s).0, None);
        s.defaults.triggers.push("screaming".into());
        assert_eq!(
            judge(&scores, "mic", &s),
            (Some("screaming".into()), 0.75, 1.5)
        );
        assert_eq!(judge(&scores, "out:Headphones", &s).0, None);
        s.select_game(Some("Other"));
        assert_eq!(judge(&scores, "mic", &s).0.as_deref(), Some("laughter"));
    }

    #[test]
    fn a_device_that_keeps_stalling_is_still_reported_after_a_restart() {
        // This device doesn't exist, so the restarted listener can't recover.
        let key = SourceKey::mic("Clip it! missing test microphone");
        let settings = Settings {
            running: true,
            listen_mic: true,
            mic_device: key.name.clone(),
            outputs: None,
            ..Settings::default()
        };
        let engine = Engine::new(
            Arc::new(RwLock::new(settings.clone())),
            Arc::new(RwLock::new(Arc::new(settings))),
            crossbeam_channel::unbounded().0,
            VoiceCommands::new(crossbeam_channel::unbounded().0),
        );
        engine
            .threads
            .lock()
            .insert(key.clone(), Arc::new(AtomicBool::new(false)));
        let since = now_unix() - 11.0;
        engine.telemetry.write().insert(
            key.clone(),
            SourceTelemetry {
                alive: Instant::now() - Duration::from_secs(9),
                broken_since: Some(since),
                stream_interruptions: 2,
                ..Default::default()
            },
        );
        assert_eq!(engine.restart_stalled(), vec![key.clone()]);
        assert_eq!(engine.telemetry.read()[&key].broken_since, Some(since));
        assert_eq!(engine.telemetry.read()[&key].stream_interruptions, 2);
        assert_eq!(engine.problems(10.0), vec![key.clone()]);
        // Turning everything off forgets the problem.
        engine.stop_all();
        assert!(
            SourceTelemetry::restarted(engine.telemetry.read().get(&key))
                .broken_since
                .is_none()
        );
    }

    #[test]
    fn game_only_releases_and_reloads_shared_classifier() {
        let settings = Settings::default();
        let engine = Engine::new(
            Arc::new(RwLock::new(settings.clone())),
            Arc::new(RwLock::new(Arc::new(settings))),
            crossbeam_channel::unbounded().0,
            VoiceCommands::new(crossbeam_channel::unbounded().0),
        );
        engine.set_gated(true);
        assert!(engine.get_or_load_tagger().unwrap().is_none());
        if !ced_model_ready() {
            return;
        }
        for _ in 0..2 {
            engine.set_gated(false);
            let model = engine.get_or_load_tagger().unwrap().unwrap();
            let weak = Arc::downgrade(&model);
            drop(model);
            assert!(engine.is_tagger_loaded());
            engine.set_gated(true);
            assert!(weak.upgrade().is_none());
            assert!(!engine.is_tagger_loaded());
        }
    }

    #[test]
    fn test_downmix_and_downsample() {
        let stereo = vec![0.2, 0.4, 0.6, 0.8, 1.0, 0.0];
        let mut mono = Vec::new();
        downmix_into(&stereo, 2, &mut mono);
        assert_eq!(mono.len(), 3);
        assert!((mono[0] - 0.3).abs() < 1e-5);
        let d = downsample_16k(&mono);
        assert_eq!(d.len(), 1);
        assert!((d[0] - (0.3 + 0.7 + 0.5) / 3.0).abs() < 1e-5);
    }

    #[test]
    fn test_scream_label_and_short_burst_hops() {
        assert_eq!(label_to_sound("Screaming"), Some("screaming"));
        assert_eq!(label_to_sound("Squeal"), Some("screaming"));
        assert_eq!(trigger_hops_for(Some("laughter"), 1.0), 4);
        assert_eq!(trigger_hops_for(Some("screaming"), 1.0), 2);
        assert_eq!(trigger_hops_for(Some("gasp"), 1.0), 2);
        assert_eq!(trigger_hops_for(Some("screaming"), 0.25), 1);
    }

    #[test]
    fn test_process_exclusion_requires_opt_in_and_single_output() {
        let mut s = Settings::default();
        s.outputs = Some(vec!["Headphones".into()]);
        // Off by default so device-specific capture is preserved unless explicitly opted in.
        assert!(!should_use_process_exclusion(&s, true));
        assert!(!should_use_process_exclusion(&s, false));

        s.exclude_sound_from_clips = true;
        // Opted in + exactly one output: safe to use process-exclusion loopback.
        assert!(should_use_process_exclusion(&s, true));
        // Never applies to microphone capture.
        assert!(!should_use_process_exclusion(&s, false));

        // Multiple outputs: disabled to prevent duplicating audio across selected outputs.
        s.outputs = Some(vec!["Headphones".into(), "Speakers".into()]);
        assert!(!should_use_process_exclusion(&s, true));

        // No outputs: false.
        s.outputs = Some(vec![]);
        assert!(!should_use_process_exclusion(&s, true));
    }

    #[test]
    fn wanted_switches_between_all_outputs_and_per_app_with_active_game_dedup() {
        let mut s = Settings::default();
        s.running = true;
        s.listen_mic = true;
        s.outputs = Some(vec!["Headphones".into()]);
        let settings = Arc::new(RwLock::new(s.clone()));
        let snapshot = Arc::new(RwLock::new(Arc::new(s)));
        let engine = Engine::new(
            Arc::clone(&settings),
            Arc::clone(&snapshot),
            crossbeam_channel::unbounded().0,
            VoiceCommands::new(crossbeam_channel::unbounded().0),
        );

        let all_wanted = engine.wanted();
        assert!(all_wanted.contains(&SourceKey::out("Headphones")));
        assert!(all_wanted.contains(&SourceKey::mic("")));
        assert_eq!(all_wanted.len(), 2);

        {
            let mut w = settings.write();
            w.audio_capture_mode = "apps".into();
            w.capture_active_game_audio = true;
            w.add_audio_app("Discord.exe", "Discord");
            w.select_game_target(Some(crate::core::config::ActiveGameAudio {
                exe: "VALORANT-Win64-Shipping.exe".into(),
                name: "VALORANT".into(),
                pid: 42,
            }));
        }
        let app_wanted = engine.wanted();
        assert!(!app_wanted.contains(&SourceKey::out("Headphones")));
        assert!(app_wanted.contains(&SourceKey::app("discord.exe")));
        assert!(app_wanted.contains(&SourceKey::app("valorant-win64-shipping.exe")));
        assert!(app_wanted.contains(&SourceKey::mic("")));
        assert_eq!(app_wanted.len(), 3);

        // If the active game is also explicitly in audio_apps, HashSet deduplicates it.
        settings
            .write()
            .add_audio_app("valorant-win64-shipping.exe", "VALORANT");
        assert_eq!(engine.wanted().len(), 3);
    }
}
