//! Built-in rolling audio buffer and WAV clip recorder.
//! Keeps the last N seconds of every active audio source in RAM as interleaved
//! 48 kHz mono or stereo 16-bit PCM (packed without loss), then mixes and writes a `.wav` clip on trigger.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Once};
use std::time::Instant;

use anyhow::{Context, Result};
use chrono::Local;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Media::MediaFoundation::{
    IMFAttributes, IMFMediaBuffer, IMFMediaType, IMFSample, IMFSinkWriter, IMFSourceReader,
    MFAudioFormat_AAC, MFAudioFormat_FLAC, MFAudioFormat_PCM, MFCreateAttributes,
    MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL,
    MFCreateSourceReaderFromURL, MFMediaType_Audio, MFStartup, MFTranscodeContainerType_FLAC,
    MFTranscodeContainerType_MPEG4, MFSTARTUP_NOSOCKET, MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION,
    MF_MT_AAC_PAYLOAD_TYPE, MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE,
    MF_MT_AUDIO_BLOCK_ALIGNMENT, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_READWRITE_DISABLE_CONVERTERS,
    MF_SINK_WRITER_DISABLE_THROTTLING, MF_SOURCE_READER_FIRST_AUDIO_STREAM,
    MF_TRANSCODE_CONTAINERTYPE, MF_VERSION,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use super::config::{self, Settings};
use super::pcm_pack;
use super::winutil;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFormat {
    M4a,
    Flac,
    Wav,
}

impl AudioFormat {
    pub fn from_setting(s: &str) -> Self {
        match s {
            "m4a" => Self::M4a,
            "flac" => Self::Flac,
            _ => Self::Wav,
        }
    }
}

static AUDIO_MF_INIT: Once = Once::new();

fn ensure_audio_mf_started() {
    AUDIO_MF_INIT.call_once(|| unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let _ = MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET);
    });
}

struct AudioComGuard {
    should_uninit: bool,
}

impl Drop for AudioComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn audio_com_init() -> AudioComGuard {
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    AudioComGuard {
        should_uninit: hr.is_ok(),
    }
}

pub const SR: u32 = 48_000;
pub const CHANNELS: usize = 2;
pub const GAP_THRESHOLD: f64 = 0.06;
const OVERLAP_JITTER: f64 = 0.25;
pub const BUFFER_MARGIN: f64 = 3.0;
pub const MAX_BUFFER_SECONDS: f64 = config::MAX_LOOKBACK_SECS as f64 + BUFFER_MARGIN;
pub const HARD_MAX_BUFFER_SECONDS: f64 = 600.0;

static NEXT_TEMP_SEQ: AtomicU64 = AtomicU64::new(1);
static PUBLISH_LOCK: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SourceKey {
    pub kind: SourceKind,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceKind {
    Mic,
    Out,
    App,
}

impl SourceKey {
    pub fn mic(name: impl Into<String>) -> Self {
        Self {
            kind: SourceKind::Mic,
            name: name.into(),
        }
    }

    pub fn out(name: impl Into<String>) -> Self {
        Self {
            kind: SourceKind::Out,
            name: name.into(),
        }
    }

    pub fn app(exe: impl Into<String>) -> Self {
        Self {
            kind: SourceKind::App,
            name: exe.into().trim().to_lowercase(),
        }
    }

    pub fn source_id(&self) -> String {
        match self.kind {
            SourceKind::Mic => "mic".to_string(),
            SourceKind::Out => format!("out:{}", self.name),
            SourceKind::App => format!("app:{}", self.name),
        }
    }

    pub fn short_label(&self) -> String {
        match self.kind {
            SourceKind::Mic => "Your mic".to_string(),
            SourceKind::Out => short_name(&self.name),
            SourceKind::App => Path::new(&self.name)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| self.name.clone()),
        }
    }
}

/// Per-source volume gains applied when mixing buffered audio into saved clips.
/// Detection and voice commands always read raw untouched audio before mixing.
#[derive(Debug, Clone)]
pub struct AudioMixConfig {
    pub include_mic: bool,
    pub mic_gain: f32,
    pub pc_gain: f32,
    pub active_game_exe: Option<String>,
    pub active_game_gain: f32,
    pub app_gains: HashMap<String, f32>,
}

impl AudioMixConfig {
    pub fn unity(include_mic: bool) -> Self {
        Self {
            include_mic,
            mic_gain: 1.0,
            pc_gain: 1.0,
            active_game_exe: None,
            active_game_gain: 1.0,
            app_gains: HashMap::new(),
        }
    }

    pub fn from_settings(s: &Settings) -> Self {
        let mic_gain = (s.mic_clip_volume.clamp(0, 300) as f32) / 100.0;
        let pc_gain = (s.pc_clip_volume.clamp(0, 200) as f32) / 100.0;
        let active_game_gain = (s.active_game_audio_volume.clamp(0, 200) as f32) / 100.0;
        let active_game_exe = s
            .active_game_target
            .as_ref()
            .map(|t| t.exe.trim().to_lowercase())
            .filter(|e| !e.is_empty());
        let app_gains = s
            .audio_apps
            .iter()
            .map(|a| (a.exe.to_lowercase(), (a.volume.clamp(0, 200) as f32) / 100.0))
            .collect();
        Self {
            include_mic: !s.exclude_mic_from_clips && mic_gain > 0.0,
            mic_gain,
            pc_gain,
            active_game_exe,
            active_game_gain,
            app_gains,
        }
    }

    pub fn gain_for(&self, key: &SourceKey) -> f32 {
        match key.kind {
            SourceKind::Mic => {
                if self.include_mic {
                    self.mic_gain.max(0.0)
                } else {
                    0.0
                }
            }
            SourceKind::Out => self.pc_gain.max(0.0),
            SourceKind::App => {
                let exe = key.name.to_lowercase();
                // Any app source not explicitly listed in `audio_apps` came from
                // auto-captured active game audio (including an exiting game whose
                // `active_game_target` just cleared while an in-flight save finishes).
                let rel = self
                    .app_gains
                    .get(&exe)
                    .copied()
                    .unwrap_or(self.active_game_gain);
                (self.pc_gain * rel).max(0.0)
            }
        }
    }
}

/// `'Voice Chat (Elgato Virtual Audio)' -> 'Voice Chat'`
pub fn short_name(device_name: &str) -> String {
    match device_name.split_once(" (") {
        Some((head, _)) => head.to_string(),
        None => device_name.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum MonoCenterMode {
    #[default]
    Stereo,
    UseLeft,
    UseRight,
}

/// Sustained channel-energy detector with hysteresis for 2-channel USB/XLR microphones where
/// only one channel carries voice. Avoids chunk-by-chunk stereo flipping on noise or quiet speech.
#[derive(Debug, Default)]
struct MonoMicDetector {
    ema_l: f32,
    ema_r: f32,
    active_chunks: u32,
    mode: MonoCenterMode,
}

impl MonoMicDetector {
    fn update(&mut self, samples: &[f32]) -> MonoCenterMode {
        let frames = samples.len() / 2;
        if frames == 0 {
            return self.mode;
        }
        let mut sum_l = 0.0_f64;
        let mut sum_r = 0.0_f64;
        let mut peak_l = 0.0_f32;
        let mut peak_r = 0.0_f32;
        for f in samples[..frames * 2].chunks_exact(2) {
            let l = f[0].abs();
            let r = f[1].abs();
            sum_l += (l as f64) * (l as f64);
            sum_r += (r as f64) * (r as f64);
            peak_l = peak_l.max(l);
            peak_r = peak_r.max(r);
        }
        let rms_l = (sum_l / frames as f64).sqrt() as f32;
        let rms_r = (sum_r / frames as f64).sqrt() as f32;

        // Ignore silence / low noise floor so pauses never flip the centering decision.
        if rms_l.max(rms_r) < 0.008 {
            return self.mode;
        }

        if self.active_chunks == 0 {
            self.ema_l = rms_l;
            self.ema_r = rms_r;
        } else {
            const ALPHA: f32 = 0.12;
            self.ema_l = self.ema_l * (1.0 - ALPHA) + rms_l * ALPHA;
            self.ema_r = self.ema_r * (1.0 - ALPHA) + rms_r * ALPHA;
        }
        self.active_chunks = self.active_chunks.saturating_add(1);

        // Strong 4x hysteresis: engage below 5% crosstalk, release only above 20%.
        match self.mode {
            MonoCenterMode::Stereo => {
                let instant_left = self.active_chunks == 1 && peak_l > 0.01 && peak_r < 1e-4;
                let instant_right = self.active_chunks == 1 && peak_r > 0.01 && peak_l < 1e-4;
                let sustained_left =
                    self.active_chunks >= 4 && self.ema_l > 0.012 && self.ema_r < self.ema_l * 0.05;
                let sustained_right =
                    self.active_chunks >= 4 && self.ema_r > 0.012 && self.ema_l < self.ema_r * 0.05;
                if instant_left || sustained_left {
                    self.mode = MonoCenterMode::UseLeft;
                } else if instant_right || sustained_right {
                    self.mode = MonoCenterMode::UseRight;
                }
            }
            MonoCenterMode::UseLeft => {
                if self.ema_r > self.ema_l * 0.20 {
                    self.mode = MonoCenterMode::Stereo;
                }
            }
            MonoCenterMode::UseRight => {
                if self.ema_l > self.ema_r * 0.20 {
                    self.mode = MonoCenterMode::Stereo;
                }
            }
        }
        self.mode
    }
}

/// Convert interleaved f32 audio with `channels` channels into interleaved stereo i16 PCM (`frames * 2`).
pub fn to_stereo_pcm16(samples: &[f32], channels: usize) -> Vec<i16> {
    to_stereo_pcm16_with_mode(samples, channels, MonoCenterMode::Stereo)
}

fn to_stereo_pcm16_with_mode(samples: &[f32], channels: usize, mode: MonoCenterMode) -> Vec<i16> {
    if samples.is_empty() || channels == 0 {
        return Vec::new();
    }
    let frames = samples.len() / channels;
    let mut out = Vec::with_capacity(frames * 2);
    match channels {
        1 => {
            for &s in &samples[..frames] {
                let q = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                out.push(q);
                out.push(q);
            }
        }
        2 => match mode {
            MonoCenterMode::UseLeft => {
                for f in samples[..frames * 2].chunks_exact(2) {
                    let q = (f[0].clamp(-1.0, 1.0) * 32767.0).round() as i16;
                    out.push(q);
                    out.push(q);
                }
            }
            MonoCenterMode::UseRight => {
                for f in samples[..frames * 2].chunks_exact(2) {
                    let q = (f[1].clamp(-1.0, 1.0) * 32767.0).round() as i16;
                    out.push(q);
                    out.push(q);
                }
            }
            MonoCenterMode::Stereo => {
                for f in samples[..frames * 2].chunks_exact(2) {
                    out.push((f[0].clamp(-1.0, 1.0) * 32767.0).round() as i16);
                    out.push((f[1].clamp(-1.0, 1.0) * 32767.0).round() as i16);
                }
            }
        },
        _ => {
            // Surround (5.1 / 7.1): sum and halve so center/dialogue stays full level
            for f in samples[..frames * channels].chunks_exact(channels) {
                let sum: f32 = f.iter().copied().sum();
                let mono = (sum * 0.5).clamp(-1.0, 1.0);
                let q = (mono * 32767.0).round() as i16;
                out.push(q);
                out.push(q);
            }
        }
    }
    out
}

/// Transparent soft-knee peak limiter: linear 1:1 below 0.85, smoothly compressed into
/// (-0.98, 0.98) above 0.85 so a single loud gunshot/peak never squashes the whole clip.
#[inline]
fn soft_limit(v: f32) -> f32 {
    const KNEE: f32 = 0.85;
    const HEADROOM: f32 = 0.13; // KNEE + HEADROOM = 0.98 ceiling
    let a = v.abs();
    if a <= KNEE {
        v
    } else {
        v.signum() * (KNEE + HEADROOM * ((a - KNEE) / HEADROOM).tanh())
    }
}

pub fn safe_slug(text: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut prev_underscore = false;
    for ch in text.trim().chars() {
        if ch.is_alphanumeric() || ch == '_' || ch == '-' {
            out.push(ch);
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
    }
    let trimmed = out.trim_matches('_');
    let truncated: String = trimmed.chars().take(40).collect();
    if truncated.is_empty() {
        fallback.to_string()
    } else {
        truncated
    }
}

/// Sanitize a detected game name into a clean Windows subfolder name (e.g. `"Roblox"`,
/// `"Rocket League"`, or `"Desktop"` when no app was detected).
pub fn game_folder_name(game: &str) -> String {
    let mut out = String::new();
    let mut prev_space = false;
    for ch in game.trim().chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    let trimmed = out.trim().trim_matches('.').trim();
    let capped: String = trimmed.chars().take(60).collect();
    let cleaned = capped.trim().trim_matches('.').trim();
    let upper = cleaned.to_ascii_uppercase();
    let reserved = matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if cleaned.is_empty() || reserved {
        "Desktop".to_string()
    } else {
        cleaned.to_string()
    }
}

/// Generate a collision-free temp file path in `folder` keeping `ext` (e.g. `.mp4` or `.wav`)
/// so concurrent saves in the same second never collide on temp files.
pub fn unique_temp_path(folder: &Path, stem: &str, ext: &str) -> PathBuf {
    let pid = std::process::id();
    loop {
        let seq = NEXT_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = folder.join(format!(".{}.{}-{}.tmp{}", stem, pid, seq, ext));
        if !candidate.exists() {
            return candidate;
        }
    }
}

/// Atomically publish `tmp_path` to a unique final path (`stem{ext}`, `stem_2{ext}`, ...)
/// without overwriting any existing clip, even under concurrent same-second saves.
pub fn publish_unique_file(
    tmp_path: &Path,
    folder: &Path,
    stem: &str,
    ext: &str,
) -> std::io::Result<PathBuf> {
    let _guard = PUBLISH_LOCK.lock();
    let mut n = 1usize;
    loop {
        let candidate = if n == 1 {
            folder.join(format!("{}{}", stem, ext))
        } else {
            folder.join(format!("{}_{}{}", stem, n, ext))
        };
        if candidate.exists() {
            n += 1;
            continue;
        }
        match winutil::move_file_noclobber(tmp_path, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                n += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

#[derive(Clone)]
struct Chunk {
    end_ts: f64,
    // A mic can change layout mid-recording. Preserve each block's original timing.
    channels: usize,
    frames: usize,
    data: ChunkData,
}

#[derive(Clone)]
enum ChunkData {
    Packed(Arc<[u8]>),
    /// Kept as is when packing would not make it smaller.
    Plain(Arc<[i16]>),
}

/// Reused while mixing so unpacking a clip does not allocate for every block.
#[derive(Default)]
struct Unpacked {
    pcm: Vec<i16>,
    scratch: Vec<i32>,
}

impl Chunk {
    fn new(end_ts: f64, channels: usize, pcm: &[i16]) -> Self {
        let data = match pcm_pack::pack(pcm, channels) {
            Some(packed) => ChunkData::Packed(Arc::from(packed)),
            None => ChunkData::Plain(Arc::from(pcm)),
        };
        Self {
            end_ts,
            channels,
            frames: pcm.len() / channels,
            data,
        }
    }

    fn frames(&self) -> usize {
        self.frames
    }

    fn pcm<'a>(&'a self, buf: &'a mut Unpacked) -> &'a [i16] {
        match &self.data {
            ChunkData::Plain(pcm) => pcm,
            ChunkData::Packed(data) => {
                pcm_pack::unpack(
                    data,
                    self.frames,
                    self.channels,
                    &mut buf.pcm,
                    &mut buf.scratch,
                );
                &buf.pcm
            }
        }
    }
}

struct ContiguousRun<'a> {
    start_ts: f64,
    end_ts: f64,
    total_frames: usize,
    parts: Vec<&'a Chunk>,
}

fn joins_run(prev_end: f64, expected_prev_end: f64) -> bool {
    let gap = expected_prev_end - prev_end;
    gap <= GAP_THRESHOLD && -gap <= OVERLAP_JITTER
}

fn contiguous_runs<'a>(chunks: &'a [Chunk]) -> Vec<ContiguousRun<'a>> {
    if chunks.is_empty() {
        return Vec::new();
    }
    let sr = SR as f64;
    let mut runs = Vec::new();

    let last = &chunks[chunks.len() - 1];
    let mut cur_parts: Vec<&'a Chunk> = Vec::with_capacity(chunks.len());
    cur_parts.push(last);
    let mut cur_frames = last.frames();
    let mut run_end = last.end_ts;
    let mut expected_prev_end = run_end - cur_frames as f64 / sr;

    for i in (0..chunks.len() - 1).rev() {
        let c = &chunks[i];
        let frames = c.frames();
        if joins_run(c.end_ts, expected_prev_end) {
            cur_parts.push(c);
            cur_frames += frames;
            expected_prev_end -= frames as f64 / sr;
        } else {
            cur_parts.reverse();
            let dur = cur_frames as f64 / sr;
            let start_ts = run_end - dur;
            runs.push(ContiguousRun {
                start_ts,
                end_ts: run_end,
                total_frames: cur_frames,
                parts: cur_parts,
            });
            cur_parts = vec![c];
            cur_frames = frames;
            run_end = c.end_ts.min(start_ts);
            expected_prev_end = run_end - frames as f64 / sr;
        }
    }

    cur_parts.reverse();
    let dur = cur_frames as f64 / sr;
    runs.push(ContiguousRun {
        start_ts: run_end - dur,
        end_ts: run_end,
        total_frames: cur_frames,
        parts: cur_parts,
    });
    runs.reverse();
    runs
}

pub struct AudioRecorder {
    epoch: Instant,
    buffers: Mutex<HashMap<SourceKey, VecDeque<Chunk>>>,
    mic_detectors: Mutex<HashMap<SourceKey, MonoMicDetector>>,
    allowed: Mutex<Option<HashSet<SourceKey>>>,
    pub(super) manual_since: Mutex<Option<f64>>,
    /// The recording in progress includes the microphone.
    pub(super) manual_mic: AtomicBool,
    retain_since: Mutex<Option<f64>>,
    override_max: Option<f64>,
}

impl AudioRecorder {
    pub fn new(override_max: Option<f64>) -> Self {
        Self {
            epoch: Instant::now(),
            buffers: Mutex::new(HashMap::new()),
            mic_detectors: Mutex::new(HashMap::new()),
            allowed: Mutex::new(None),
            manual_since: Mutex::new(None),
            manual_mic: AtomicBool::new(false),
            retain_since: Mutex::new(None),
            override_max,
        }
    }

    /// Pin rolling buffer retention so audio chunks needed from `since` onward are not evicted
    /// while a delayed prompt or forward clip is waiting to save.
    pub fn set_retain_since(&self, since: Option<f64>) {
        *self.retain_since.lock() = since;
    }

    /// Forget microphones that clips leave out, so they take no memory. Audio that a clip in
    /// progress may still use stays until that clip is done.
    pub(super) fn drop_excluded_mics(&self) {
        if self.retain_since.lock().is_some() || self.manual_mic.load(Ordering::Acquire) {
            return;
        }
        self.buffers.lock().retain(|k, _| k.kind != SourceKind::Mic);
        self.mic_detectors.lock().clear();
    }

    #[cfg(test)]
    pub(crate) fn retain_since_for_test(&self) -> Option<f64> {
        *self.retain_since.lock()
    }

    pub fn latest_buffered_ts(&self) -> Option<f64> {
        let map = self.buffers.lock();
        map.values()
            .filter_map(|buf| buf.back().map(|c| c.end_ts))
            .fold(None, |acc: Option<f64>, ts| {
                Some(acc.map_or(ts, |a| a.max(ts)))
            })
    }

    /// Restrict accepted sources to `keys` and drop any buffers not in `keys` atomically
    /// so stopping listener threads cannot recreate removed buffers.
    pub fn set_allowed_sources(&self, keys: &HashSet<SourceKey>) {
        let mut allowed = self.allowed.lock();
        let mut map = self.buffers.lock();
        map.retain(|k, _| keys.contains(k));
        self.mic_detectors.lock().retain(|k, _| keys.contains(k));
        *allowed = Some(keys.clone());
    }

    /// Stop accepting new audio from sources not in `keys` while preserving already-buffered
    /// audio until in-flight clip saves finish.
    pub fn freeze_unwanted_sources(&self, keys: &HashSet<SourceKey>) {
        let mut allowed = self.allowed.lock();
        *allowed = Some(keys.clone());
    }

    pub fn epoch(&self) -> Instant {
        self.epoch
    }

    pub fn now_secs(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }

    fn keep_seconds(&self, clip_length_secs: f64) -> f64 {
        if let Some(m) = self.override_max {
            return m;
        }
        (clip_length_secs + BUFFER_MARGIN).clamp(5.0, MAX_BUFFER_SECONDS)
    }

    pub fn feed(
        &self,
        key: &SourceKey,
        samples: &[f32],
        channels: usize,
        clip_length_secs: f64,
        now: Option<f64>,
    ) {
        let mode = if key.kind == SourceKind::Mic && channels == 2 {
            self.mic_detectors
                .lock()
                .entry(key.clone())
                .or_default()
                .update(samples)
        } else {
            MonoCenterMode::Stereo
        };
        let mono = key.kind == SourceKind::Mic && (channels == 1 || mode != MonoCenterMode::Stereo);
        let pcm: Vec<i16> = if mono {
            // Only omit the duplicate channel that centering would have produced.
            let side = usize::from(mode == MonoCenterMode::UseRight);
            samples
                .chunks_exact(channels)
                .map(|frame| (frame[side].clamp(-1.0, 1.0) * 32767.0).round() as i16)
                .collect()
        } else {
            to_stereo_pcm16(samples, channels)
        };
        if pcm.is_empty() {
            return;
        }
        let end_ts = now.unwrap_or_else(|| self.now_secs());
        let chunk = Chunk::new(end_ts, if mono { 1 } else { CHANNELS }, &pcm);
        let keep = self.keep_seconds(clip_length_secs);
        let mut cutoff = end_ts - keep;
        for pin in (*self.retain_since.lock())
            .into_iter()
            .chain(*self.manual_since.lock())
        {
            let hard_max = self
                .override_max
                .unwrap_or(HARD_MAX_BUFFER_SECONDS)
                .max(keep);
            let min_cutoff = end_ts - hard_max;
            cutoff = cutoff.min(pin.max(min_cutoff));
        }

        let allowed = self.allowed.lock();
        if let Some(set) = allowed.as_ref() {
            if !set.contains(key) {
                return;
            }
        }
        let mut map = self.buffers.lock();
        let buf = if let Some(buf) = map.get_mut(key) {
            buf
        } else {
            map.entry(key.clone()).or_default()
        };
        buf.push_back(chunk);
        while buf.len() > 1 && buf.front().map(|c| c.end_ts < cutoff).unwrap_or(false) {
            buf.pop_front();
        }
    }

    pub fn remove_source(&self, key: &SourceKey) {
        self.buffers.lock().remove(key);
        self.mic_detectors.lock().remove(key);
    }

    pub fn clear(&self) {
        let _allowed = self.allowed.lock();
        self.buffers.lock().clear();
        self.mic_detectors.lock().clear();
    }

    pub fn buffered_seconds(&self, now: Option<f64>) -> f64 {
        let now = now.unwrap_or_else(|| self.now_secs());
        self.buffered_range(f64::NEG_INFINITY..now)
            .map_or(0.0, |range| range.end - range.start)
    }

    /// The latest contiguous recorded span in this window, across all audio sources.
    pub fn buffered_range(&self, window: Range<f64>) -> Option<Range<f64>> {
        self.buffered_range_for(window, true)
    }

    /// The latest contiguous recorded span in this window, optionally excluding microphone sources.
    pub fn buffered_range_for(&self, window: Range<f64>, include_mic: bool) -> Option<Range<f64>> {
        self.buffered_range_with_mix(window, &AudioMixConfig::unity(include_mic))
    }

    /// The latest contiguous recorded span across sources that will actually be audible under `mix`.
    pub fn buffered_range_with_mix(
        &self,
        window: Range<f64>,
        mix: &AudioMixConfig,
    ) -> Option<Range<f64>> {
        let map = self.buffers.lock();
        let sr = SR as f64;
        let mut runs: Vec<_> = map
            .iter()
            .filter(|(k, _)| mix.gain_for(k) > 0.0)
            .filter_map(|(_, buf)| {
                let mut chunks = buf.iter().rev();
                let last = chunks.next()?;
                let end = last.end_ts.min(window.end);
                if end <= window.start {
                    return None;
                }
                // Match the run reconstruction used by mix_window without copying PCM.
                let mut start = last.end_ts - last.frames() as f64 / sr;
                for chunk in chunks {
                    if start <= window.start || !joins_run(chunk.end_ts, start) {
                        break;
                    }
                    start -= chunk.frames() as f64 / sr;
                }
                let start = start.max(window.start);
                (start < end).then_some(start..end)
            })
            .collect();
        drop(map);
        runs.sort_unstable_by(|a, b| b.end.total_cmp(&a.end));
        let mut runs = runs.into_iter();
        let mut coverage = runs.next()?;
        for run in runs {
            if run.end < coverage.start {
                break;
            }
            coverage.start = coverage.start.min(run.start);
        }
        Some(coverage)
    }

    /// Mix audio across all buffered sources within `[req_start, req_end]` into interleaved stereo i16 PCM.
    #[cfg(test)]
    pub fn mix_window(&self, req_start: f64, req_end: f64) -> Option<(Vec<i16>, f64)> {
        self.mix_window_for(req_start, req_end, true)
    }

    /// Mix audio across buffered sources within `[req_start, req_end]`, optionally excluding microphones.
    pub fn mix_window_for(
        &self,
        req_start: f64,
        req_end: f64,
        include_mic: bool,
    ) -> Option<(Vec<i16>, f64)> {
        self.mix_range_with_mix(req_start, req_end, &AudioMixConfig::unity(include_mic), false)
    }

    /// Mix audio across buffered sources with explicit per-source gains.
    pub fn mix_window_with_mix(
        &self,
        req_start: f64,
        req_end: f64,
        mix: &AudioMixConfig,
    ) -> Option<(Vec<i16>, f64)> {
        self.mix_range_with_mix(req_start, req_end, mix, false)
    }

    /// Fixed timeline for continuous video. Keep silence where inputs were missing.
    #[cfg(test)]
    pub(super) fn mix_recording_block(
        &self,
        start: f64,
        frames: usize,
        include_mic: bool,
    ) -> Vec<i16> {
        self.mix_recording_block_with_mix(start, frames, &AudioMixConfig::unity(include_mic))
    }

    /// Fixed timeline for continuous video with explicit per-source volume gains.
    pub(super) fn mix_recording_block_with_mix(
        &self,
        start: f64,
        frames: usize,
        mix: &AudioMixConfig,
    ) -> Vec<i16> {
        let end = start + frames as f64 / SR as f64;
        self.mix_range_with_mix(start, end, mix, true)
            .map(|(pcm, _)| pcm)
            .unwrap_or_else(|| vec![0; frames * CHANNELS])
    }

    pub(super) fn mix_range_with_mix(
        &self,
        req_start: f64,
        req_end: f64,
        mix: &AudioMixConfig,
        exact: bool,
    ) -> Option<(Vec<i16>, f64)> {
        if req_end <= req_start {
            return None;
        }
        let snapshot: Vec<(f32, Vec<Chunk>)> = {
            let map = self.buffers.lock();
            map.iter()
                .filter_map(|(k, b)| {
                    if b.is_empty() {
                        return None;
                    }
                    let gain = mix.gain_for(k);
                    if gain <= 0.0 {
                        return None;
                    }
                    let chunks = if !exact {
                        b.iter().cloned().collect()
                    } else {
                        let first = b.partition_point(|c| c.end_ts < req_start - OVERLAP_JITTER);
                        b.range(first..)
                            .take_while(|c| {
                                c.end_ts - c.frames() as f64 / SR as f64
                                    <= req_end + OVERLAP_JITTER
                            })
                            .cloned()
                            .collect()
                    };
                    Some((gain, chunks))
                })
                .collect()
        };
        let mut all_runs = Vec::new();
        let mut earliest: Option<f64> = None;
        let mut latest: Option<f64> = None;

        for (gain, chunks) in &snapshot {
            for run in contiguous_runs(chunks) {
                if run.end_ts <= req_start || run.start_ts >= req_end {
                    continue;
                }
                let cs = req_start.max(run.start_ts);
                let ce = req_end.min(run.end_ts);
                earliest = Some(match earliest {
                    Some(e) => e.min(cs),
                    None => cs,
                });
                latest = Some(match latest {
                    Some(l) => l.max(ce),
                    None => ce,
                });
                all_runs.push((*gain, run));
            }
        }

        let (window_start, window_end) = match (earliest, latest) {
            (Some(_), Some(_)) if exact => (req_start, req_end),
            (Some(e), Some(l)) if l > e => (e, l),
            _ => return None,
        };

        let sr = SR as f64;
        let total_frames = ((window_end - window_start) * sr).round().max(1.0) as usize;
        const INV_32768: f32 = 1.0 / 32768.0;
        // Mix in 1-second tiles (375 KiB f32 scratch) instead of allocating a full-clip
        // Vec<f32> (~138 MB at 360 s) alongside the output Vec<i16>.
        const TILE_FRAMES: usize = SR as usize;

        struct ActiveRun<'a> {
            gain: f32,
            parts: Vec<&'a Chunk>,
            src_i0: usize,
            dst_i0: usize,
            count: usize,
        }

        let mut active_runs = Vec::with_capacity(all_runs.len());
        for (gain, run) in all_runs {
            let ov_start = window_start.max(run.start_ts);
            let ov_end = window_end.min(run.end_ts);
            if ov_end <= ov_start {
                continue;
            }
            let src_i0 = ((ov_start - run.start_ts) * sr).round().max(0.0) as usize;
            let dst_i0 = ((ov_start - window_start) * sr).round().max(0.0) as usize;
            let ov_frames = ((ov_end - ov_start) * sr).round().max(0.0) as usize;
            let count = run
                .total_frames
                .saturating_sub(src_i0)
                .min(total_frames.saturating_sub(dst_i0))
                .min(ov_frames);
            if count == 0 {
                continue;
            }
            active_runs.push(ActiveRun {
                gain,
                parts: run.parts,
                src_i0,
                dst_i0,
                count,
            });
        }

        fn mix_tile(
            runs: &[ActiveRun<'_>],
            cursors: &mut [(usize, usize)],
            tile_start: usize,
            tile_len: usize,
            tile_buf: &mut [f32],
            unpacked: &mut Unpacked,
        ) {
            tile_buf.fill(0.0);
            let tile_end = tile_start + tile_len;
            for (run, (part_idx, part_frame_start)) in runs.iter().zip(cursors.iter_mut()) {
                let scale = INV_32768 * run.gain;
                let run_dst_start = run.dst_i0;
                let run_dst_end = run_dst_start + run.count;
                let dst_lo = tile_start.max(run_dst_start);
                let dst_hi = tile_end.min(run_dst_end);
                if dst_lo >= dst_hi {
                    continue;
                }
                let src_lo = run.src_i0 + (dst_lo - run_dst_start);
                let src_hi = run.src_i0 + (dst_hi - run_dst_start);
                while *part_idx < run.parts.len() {
                    let part = run.parts[*part_idx];
                    let p_frames = part.frames();
                    let p_start = *part_frame_start;
                    let p_end = p_start + p_frames;
                    if p_end <= src_lo {
                        *part_frame_start = p_end;
                        *part_idx += 1;
                        continue;
                    }
                    if p_start >= src_hi {
                        break;
                    }
                    let take_start = src_lo.saturating_sub(p_start);
                    let take_end = (src_hi - p_start).min(p_frames);
                    let dst_offset = (dst_lo - tile_start) + (p_start + take_start - src_lo);
                    let n_samples = (take_end - take_start) * CHANNELS;
                    let src_slice =
                        &part.pcm(unpacked)[take_start * part.channels..take_end * part.channels];
                    let dst_slice =
                        &mut tile_buf[dst_offset * CHANNELS..dst_offset * CHANNELS + n_samples];
                    if part.channels == 1 {
                        for (pair, &sample) in dst_slice.chunks_exact_mut(2).zip(src_slice) {
                            let value = sample as f32 * scale;
                            pair[0] += value;
                            pair[1] += value;
                        }
                    } else {
                        for (d, &s) in dst_slice.iter_mut().zip(src_slice) {
                            *d += (s as f32) * scale;
                        }
                    }
                    if p_end <= src_hi {
                        *part_frame_start = p_end;
                        *part_idx += 1;
                    } else {
                        break;
                    }
                }
            }
        }

        let mut tile_buf = vec![0.0_f32; TILE_FRAMES.min(total_frames) * CHANNELS];
        let mut cursors = vec![(0usize, 0usize); active_runs.len()];
        let mut unpacked = Unpacked::default();
        let mut pcm_out = Vec::with_capacity(total_frames * CHANNELS);

        for tile_start in (0..total_frames).step_by(TILE_FRAMES) {
            let tile_len = TILE_FRAMES.min(total_frames - tile_start);
            let slice = &mut tile_buf[..tile_len * CHANNELS];
            mix_tile(
                &active_runs,
                &mut cursors,
                tile_start,
                tile_len,
                slice,
                &mut unpacked,
            );
            pcm_out.extend(
                slice
                    .iter()
                    .map(|&v| (soft_limit(v) * 32767.0).round().clamp(-32768.0, 32767.0) as i16),
            );
        }

        Some((pcm_out, total_frames as f64 / sr))
    }

    #[cfg(test)]
    pub fn save_clip(
        &self,
        settings: &Settings,
        seconds_override: Option<f64>,
        folder_override: Option<&Path>,
        sound: &str,
        game: &str,
        now: Option<f64>,
    ) -> Result<Option<(String, u32)>> {
        let seconds = seconds_override
            .unwrap_or(settings.audio_clip_length as f64)
            .max(1.0);
        let end = now.unwrap_or_else(|| self.now_secs());
        self.save_clip_window(settings, end - seconds, end, folder_override, sound, game)
    }

    pub fn save_clip_window(
        &self,
        settings: &Settings,
        start_ts: f64,
        end_ts: f64,
        folder_override: Option<&Path>,
        _sound: &str,
        game: &str,
    ) -> Result<Option<(String, u32)>> {
        let mix = AudioMixConfig::from_settings(settings);
        let Some((pcm, actual)) = self.mix_window_with_mix(start_ts, end_ts, &mix) else {
            return Ok(None);
        };
        if pcm.is_empty() {
            return Ok(None);
        }

        let base_dir = folder_override
            .map(Path::to_path_buf)
            .unwrap_or_else(|| config::audio_clips_folder(settings));
        let target_dir = base_dir.join(game_folder_name(game));
        fs::create_dir_all(&target_dir)
            .with_context(|| format!("creating {}", target_dir.display()))?;

        let stamp = Local::now().format("%Y-%m-%d_%H-%M-%S").to_string();
        let stem = format!("{}_{}", safe_slug(game, "Desktop"), stamp);
        let fmt = AudioFormat::from_setting(&settings.audio_format);

        let (tmp_path, ext) = match fmt {
            AudioFormat::Wav => {
                let tmp = unique_temp_path(&target_dir, &stem, ".wav");
                if let Err(e) = write_wav_file(&tmp, &pcm) {
                    let _ = fs::remove_file(&tmp);
                    return Err(e);
                }
                (tmp, ".wav")
            }
            AudioFormat::M4a => {
                let tmp = unique_temp_path(&target_dir, &stem, ".m4a");
                match write_mf_audio_file(&tmp, &pcm, AudioFormat::M4a) {
                    Ok(()) => (tmp, ".m4a"),
                    Err(e) => {
                        let _ = fs::remove_file(&tmp);
                        log::warn!("M4A audio encode failed ({e:#}); falling back to WAV");
                        let fallback = unique_temp_path(&target_dir, &stem, ".wav");
                        if let Err(we) = write_wav_file(&fallback, &pcm) {
                            let _ = fs::remove_file(&fallback);
                            return Err(we);
                        }
                        (fallback, ".wav")
                    }
                }
            }
            AudioFormat::Flac => {
                let tmp = unique_temp_path(&target_dir, &stem, ".flac");
                match write_mf_audio_file(&tmp, &pcm, AudioFormat::Flac) {
                    Ok(()) => (tmp, ".flac"),
                    Err(e) => {
                        let _ = fs::remove_file(&tmp);
                        log::warn!("FLAC audio encode failed ({e:#}); falling back to WAV");
                        let fallback = unique_temp_path(&target_dir, &stem, ".wav");
                        if let Err(we) = write_wav_file(&fallback, &pcm) {
                            let _ = fs::remove_file(&fallback);
                            return Err(we);
                        }
                        (fallback, ".wav")
                    }
                }
            }
        };

        let out_path = publish_unique_file(&tmp_path, &target_dir, &stem, ext).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            e
        })?;

        if super::crashlog::DETAILED.load(std::sync::atomic::Ordering::Relaxed) {
            log::info!(
                "saved built-in audio clip: {} ({:.1} s)",
                out_path.display(),
                actual
            );
        } else {
            log::info!("saved built-in audio clip ({:.1} s)", actual);
        }
        Ok(Some((
            out_path.to_string_lossy().into_owned(),
            (actual.round() as u32).max(1),
        )))
    }
}

fn write_wav_file(path: &Path, pcm: &[i16]) -> Result<()> {
    let data_bytes =
        u32::try_from(pcm.len().saturating_mul(2)).context("WAV clip exceeds 4 GiB RIFF limit")?;
    let riff_size = data_bytes
        .checked_add(36)
        .context("WAV clip exceeds 4 GiB RIFF limit")?;
    let block_align = (CHANNELS * 2) as u16;
    let byte_rate = SR * (block_align as u32);

    let mut header = [0u8; 44];
    header[0..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&riff_size.to_le_bytes());
    header[8..12].copy_from_slice(b"WAVE");
    header[12..16].copy_from_slice(b"fmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes());
    header[22..24].copy_from_slice(&(CHANNELS as u16).to_le_bytes());
    header[24..28].copy_from_slice(&SR.to_le_bytes());
    header[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    header[32..34].copy_from_slice(&block_align.to_le_bytes());
    header[34..36].copy_from_slice(&16u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..44].copy_from_slice(&data_bytes.to_le_bytes());

    let file = fs::File::create(path)?;
    let mut writer = std::io::BufWriter::with_capacity(256 * 1024, file);
    writer.write_all(&header)?;
    let mut buf = vec![0u8; 64 * 1024];
    for chunk in pcm.chunks(buf.len() / 2) {
        let bytes = &mut buf[..chunk.len() * 2];
        for (dst, &sample) in bytes.chunks_exact_mut(2).zip(chunk.iter()) {
            dst.copy_from_slice(&sample.to_le_bytes());
        }
        writer.write_all(bytes)?;
    }
    writer.flush()?;
    Ok(())
}

fn write_mf_audio_file(path: &Path, pcm: &[i16], fmt: AudioFormat) -> Result<()> {
    let _com = audio_com_init();
    ensure_audio_mf_started();

    let container = match fmt {
        AudioFormat::M4a => MFTranscodeContainerType_MPEG4,
        AudioFormat::Flac => MFTranscodeContainerType_FLAC,
        AudioFormat::Wav => return write_wav_file(path, pcm),
    };

    let mut attrs_opt: Option<IMFAttributes> = None;
    unsafe { MFCreateAttributes(&mut attrs_opt, 3)? };
    let attrs = attrs_opt.unwrap();
    unsafe {
        attrs.SetUINT32(&MF_READWRITE_DISABLE_CONVERTERS, 0)?;
        attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
        attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &container)?;
    }

    let url = HSTRING::from(path.as_os_str());
    let writer: IMFSinkWriter = unsafe {
        MFCreateSinkWriterFromURL(PCWSTR(url.as_ptr()), None, &attrs)
            .with_context(|| format!("MFCreateSinkWriterFromURL({})", path.display()))?
    };

    let block_align = (CHANNELS * 2) as u32;
    let out_type: IMFMediaType = unsafe { MFCreateMediaType()? };
    unsafe {
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        out_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        out_type.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SR)?;
        out_type.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
        match fmt {
            AudioFormat::M4a => {
                out_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
                out_type.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 20_000)?; // 160 kbps
                out_type.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
                out_type.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?;
            }
            AudioFormat::Flac => {
                out_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_FLAC)?;
                out_type.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)?;
                out_type.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SR * block_align)?;
            }
            AudioFormat::Wav => unreachable!(),
        }
    }

    let in_pcm: IMFMediaType = unsafe { MFCreateMediaType()? };
    unsafe {
        in_pcm.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        in_pcm.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        in_pcm.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        in_pcm.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SR)?;
        in_pcm.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
        in_pcm.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block_align)?;
        in_pcm.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SR * block_align)?;
    }

    let stream_idx = unsafe {
        writer
            .AddStream(&out_type)
            .with_context(|| format!("SinkWriter AddStream({:?})", fmt))?
    };
    unsafe {
        writer
            .SetInputMediaType(stream_idx, &in_pcm, None)
            .context("SinkWriter SetInputMediaType(PCM)")?;
        writer.BeginWriting().context("SinkWriter BeginWriting")?;
    }

    let total_frames = pcm.len() / CHANNELS;
    let chunk_frames = 4800usize; // 100 ms chunks
    let mut frame_pos = 0usize;
    while frame_pos < total_frames {
        let frames = chunk_frames.min(total_frames - frame_pos);
        let sample_slice = &pcm[frame_pos * CHANNELS..(frame_pos + frames) * CHANNELS];
        let byte_len = sample_slice.len() * 2;
        let buf: IMFMediaBuffer = unsafe { MFCreateMemoryBuffer(byte_len as u32)? };
        unsafe {
            let mut ptr = std::ptr::null_mut();
            buf.Lock(&mut ptr, None, None)?;
            std::ptr::copy_nonoverlapping(sample_slice.as_ptr() as *const u8, ptr, byte_len);
            buf.Unlock()?;
            buf.SetCurrentLength(byte_len as u32)?;
        }

        let hns = ((frame_pos as i64) * 10_000_000) / (SR as i64);
        let dur_hns = ((frames as i64) * 10_000_000) / (SR as i64);
        let sample: IMFSample = unsafe { MFCreateSample()? };
        unsafe {
            sample.AddBuffer(&buf)?;
            sample.SetSampleTime(hns)?;
            sample.SetSampleDuration(dur_hns.max(1))?;
            writer
                .WriteSample(stream_idx, &sample)
                .context("SinkWriter WriteSample(audio)")?;
        }
        frame_pos += frames;
    }

    unsafe {
        writer.Finalize().context("SinkWriter Finalize")?;
    }
    Ok(())
}

/// Compute a 40-bar normalized RMS envelope (0.0..=1.0) for an audio clip (`.wav`, `.flac`, `.m4a`).
pub fn wav_envelope(path: &Path, bars: usize) -> Option<Vec<f32>> {
    if bars == 0 || !path.is_file() {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if ext == "wav" {
        wav_file_envelope(path, bars)
    } else {
        mf_audio_envelope(path, bars)
    }
}

fn wav_file_envelope(path: &Path, bars: usize) -> Option<Vec<f32>> {
    let mut reader = hound::WavReader::open(path).ok()?;
    let spec = reader.spec();
    if spec.bits_per_sample != 16 || spec.sample_format != hound::SampleFormat::Int {
        return None;
    }
    // The header gives the length up front, so each bar can be summed while reading.
    // A cut-off file holds fewer samples than its header claims.
    let stored = std::fs::metadata(path).ok()?.len() / 2;
    let step = ((reader.len() as u64).min(stored) as usize / bars).max(1);
    let mut sums = vec![Loudness::default(); bars];
    for (i, sample) in reader
        .samples::<i16>()
        .filter_map(Result::ok)
        .take(step * bars)
        .enumerate()
    {
        sums[i / step].add(sample);
    }
    normalized_envelope(&sums)
}

fn mf_audio_envelope(path: &Path, bars: usize) -> Option<Vec<f32>> {
    let _com = audio_com_init();
    ensure_audio_mf_started();

    let url = HSTRING::from(path.as_os_str());
    let reader: IMFSourceReader =
        unsafe { MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), None).ok()? };
    let pcm_type: IMFMediaType = unsafe { MFCreateMediaType().ok()? };
    unsafe {
        pcm_type
            .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)
            .ok()?;
        pcm_type.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).ok()?;
        pcm_type.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16).ok()?;
        reader
            .SetCurrentMediaType(
                MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                None,
                &pcm_type,
            )
            .ok()?;
    }

    // Containers only estimate the length. Sum short blocks and split them into bars at the end.
    const BLOCK: usize = 480;
    let mut blocks: Vec<Loudness> = Vec::new();
    let mut samples = 0usize;
    const MAX_SAMPLES: usize = 48_000 * 2 * 600; // cap at 10 min stereo
    loop {
        let mut flags = 0u32;
        let mut sample_opt: Option<IMFSample> = None;
        let res = unsafe {
            reader.ReadSample(
                MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32,
                0,
                None,
                Some(&mut flags),
                None,
                Some(&mut sample_opt),
            )
        };
        if res.is_err() {
            break;
        }
        if let Some(sample) = sample_opt {
            if let Ok(buf) = unsafe { sample.ConvertToContiguousBuffer() } {
                unsafe {
                    let mut ptr = std::ptr::null_mut();
                    let mut len = 0u32;
                    if buf.Lock(&mut ptr, None, Some(&mut len)).is_ok() {
                        let bytes = std::slice::from_raw_parts(ptr, len as usize);
                        for pair in bytes.chunks_exact(2) {
                            if samples % BLOCK == 0 {
                                blocks.push(Loudness::default());
                            }
                            samples += 1;
                            if let Some(block) = blocks.last_mut() {
                                block.add(i16::from_le_bytes([pair[0], pair[1]]));
                            }
                        }
                        let _ = buf.Unlock();
                    }
                }
            }
        }
        if (flags & 0x2) != 0 || samples >= MAX_SAMPLES {
            break;
        }
    }
    if blocks.is_empty() {
        return None;
    }
    // Very short clips have fewer blocks than bars, so neighbors share one instead of leaving gaps.
    let sums: Vec<_> = (0..bars)
        .map(|i| {
            let from = i * blocks.len() / bars;
            let to = ((i + 1) * blocks.len() / bars).max(from + 1);
            blocks[from..to]
                .iter()
                .fold(Loudness::default(), |sum, block| sum.merged(block))
        })
        .collect();
    normalized_envelope(&sums)
}

#[derive(Clone, Copy, Default)]
struct Loudness {
    sum_sq: f64,
    count: u32,
}

impl Loudness {
    fn add(&mut self, sample: i16) {
        let f = sample as f64 / 32768.0;
        self.sum_sq += f * f;
        self.count += 1;
    }

    fn merged(self, other: &Self) -> Self {
        Self {
            sum_sq: self.sum_sq + other.sum_sq,
            count: self.count + other.count,
        }
    }
}

fn normalized_envelope(bars: &[Loudness]) -> Option<Vec<f32>> {
    if bars.iter().all(|b| b.count == 0) {
        return None;
    }
    let mut env: Vec<f32> = bars
        .iter()
        .map(|b| (b.sum_sq / b.count.max(1) as f64).sqrt() as f32)
        .collect();
    let max_rms = env.iter().copied().fold(0.0, f32::max);
    if max_rms > 1e-6 {
        for v in &mut env {
            *v = (*v / max_rms).clamp(0.0, 1.0);
        }
    }
    Some(env)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn read_wav_pcm16(path: &Path) -> Option<Vec<i16>> {
        hound::WavReader::open(path)
            .ok()?
            .samples::<i16>()
            .collect::<Result<_, _>>()
            .ok()
    }

    /// The previous whole-file calculation, kept as the reference for the streaming one.
    fn whole_file_envelope(samples: &[i16], bars: usize) -> Vec<f32> {
        let step = (samples.len() / bars).max(1);
        let rms: Vec<f32> = (0..bars)
            .map(|i| {
                let part =
                    &samples[(i * step).min(samples.len())..((i + 1) * step).min(samples.len())];
                let sum: f64 = part.iter().map(|&s| (s as f64 / 32768.0).powi(2)).sum();
                (sum / part.len().max(1) as f64).sqrt() as f32
            })
            .collect();
        let max = rms.iter().copied().fold(0.0, f32::max);
        rms.into_iter()
            .map(|v| {
                if max > 1e-6 {
                    (v / max).clamp(0.0, 1.0)
                } else {
                    v
                }
            })
            .collect()
    }

    #[test]
    fn streamed_envelopes_match_whole_file_results() {
        let dir = tempdir().unwrap();
        for frames in [3usize, 40, 4_801, 96_123] {
            let pcm: Vec<i16> = (0..frames * CHANNELS)
                .map(|i| {
                    ((i as f32 * 0.07).sin() * 28000.0 * (i as f32 / (frames * CHANNELS) as f32))
                        as i16
                })
                .collect();
            let expected = whole_file_envelope(&pcm, 40);
            let wav = dir.path().join(format!("{frames}.wav"));
            let spec = hound::WavSpec {
                channels: CHANNELS as u16,
                sample_rate: SR,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            };
            let mut writer = hound::WavWriter::create(&wav, spec).unwrap();
            pcm.iter().for_each(|&s| writer.write_sample(s).unwrap());
            writer.finalize().unwrap();
            assert_eq!(wav_envelope(&wav, 40).unwrap(), expected, "{frames} frames");
            // Lossless, but bars fall on 5 ms blocks instead of exact samples.
            let got = mf_audio_envelope(&wav, 40).unwrap();
            if frames > 48_000 {
                assert!(
                    got.iter().zip(&expected).all(|(a, b)| (a - b).abs() < 0.03),
                    "{got:?}\n{expected:?}"
                );
            } else if frames > 4_000 {
                assert!(
                    got[2..].iter().all(|v| *v > 0.0),
                    "gaps in a short clip: {got:?}"
                );
            }
            // A file cut off mid-way still fills every bar.
            if frames > 48_000 {
                let bytes = std::fs::read(&wav).unwrap();
                std::fs::write(&wav, &bytes[..bytes.len() / 2]).unwrap();
                assert!(wav_envelope(&wav, 40).unwrap()[39] > 0.5);
            }
        }
    }

    #[test]
    fn compact_mic_matches_legacy_pcm_across_layout_changes_and_tile_boundaries() {
        for side in [0, 1] {
            let rec = AudioRecorder::new(Some(10.0));
            let reference = AudioRecorder::new(Some(10.0));
            let mic = SourceKey::mic("");
            let mut detector = MonoMicDetector::default();
            for i in 0..60 {
                let channels = if i < 16 { 1 } else { 2 };
                let samples: Vec<_> = (0..2400 * channels)
                    .map(|n| {
                        if channels == 2 && i < 28 && n % 2 != side {
                            0.0
                        } else {
                            (n as f32 * 0.047 + i as f32).sin() * 1.05
                        }
                    })
                    .collect();
                let mode = if channels == 2 {
                    detector.update(&samples)
                } else {
                    MonoCenterMode::Stereo
                };
                let ts = (i + 1) as f64 * 0.05;
                rec.feed(&mic, &samples, channels, 10.0, Some(ts));
                let legacy = to_stereo_pcm16_with_mode(&samples, channels, mode);
                reference
                    .buffers
                    .lock()
                    .entry(mic.clone())
                    .or_default()
                    .push_back(Chunk {
                        end_ts: ts,
                        channels: 2,
                        frames: legacy.len() / 2,
                        data: ChunkData::Plain(Arc::from(legacy)),
                    });
            }
            {
                let map = rec.buffers.lock();
                assert_eq!(map[&mic][0].channels, 1);
                assert_eq!(map[&mic][20].channels, 1);
                assert_eq!(map[&mic][59].channels, 2);
            }
            assert_eq!(
                rec.buffered_seconds(Some(3.0)),
                reference.buffered_seconds(Some(3.0))
            );
            for (start, end) in [(0.0, 3.0), (0.413, 2.89)] {
                let actual = rec.mix_window(start, end).unwrap();
                let expected = reference.mix_window(start, end).unwrap();
                assert_eq!(actual.1, expected.1);
                assert_eq!(actual.0.len(), expected.0.len());
                assert!(actual.0 == expected.0);
            }
        }
    }

    #[test]
    fn short_dropout_preserves_video_timeline() {
        let rec = AudioRecorder::new(Some(10.));
        for end in [0.05, 0.20] {
            rec.feed(&SourceKey::mic(""), &vec![0.4; 2400], 1, 10., Some(end));
        }
        let block = rec.mix_recording_block(0., 9600, true);
        assert!(block[4800..14400].iter().all(|s| *s == 0));
        assert_ne!(block[16000], 0);
        assert_ne!(block[100], 0);
    }

    #[test]
    fn scheduling_jitter_stays_contiguous_without_overlap() {
        let rec = AudioRecorder::new(Some(10.));
        let mic = SourceKey::mic("");
        for end in [0.05, 0.125, 0.15, 0.20] {
            rec.feed(&mic, &vec![0.25; 2400], 1, 10., Some(end));
        }
        assert!((rec.buffered_seconds(Some(0.20)) - 0.20).abs() < 1e-6);
        let block = rec.mix_recording_block(0.0, 9600, true);
        let expected = (soft_limit(0.25) * 32767.0).round() as i16;
        assert!(block.iter().all(|&s| (s - expected).abs() <= 2));
    }

    #[test]
    fn recording_blocks_keep_late_audio_and_mic_exclusion() {
        let rec = AudioRecorder::new(Some(10.));
        rec.feed(&SourceKey::mic(""), &vec![0.25; 2400], 1, 10., Some(1.1));
        let block = rec.mix_recording_block(1., 7200, true);
        assert_eq!(block.len(), 14400);
        assert!(block[..4800].iter().all(|&v| v == 0));
        assert!(block[4800..9600].iter().all(|&v| v > 0));
        assert!(block[9600..].iter().all(|&v| v == 0));
        assert!(rec
            .mix_recording_block(1., 7200, false)
            .iter()
            .all(|&v| v == 0));
    }

    #[test]
    fn test_mix_and_save_wav() {
        let rec = AudioRecorder::new(Some(30.0));
        let mic = SourceKey::mic("");
        let out = SourceKey::out("Speakers");

        // Feed 2 seconds of 0.5 constant on mic and 0.25 on out in 50 ms blocks
        let frames_per_block = (SR as usize) / 20; // 2400
        let mic_block = vec![0.5_f32; frames_per_block];
        let out_block = vec![0.25_f32; frames_per_block * 2];

        for i in 1..=40 {
            let ts = i as f64 * 0.05;
            rec.feed(&mic, &mic_block, 1, 30.0, Some(ts));
            rec.feed(&out, &out_block, 2, 30.0, Some(ts));
        }

        let dir = tempdir().unwrap();
        let settings = Settings::default();
        let (path, secs) = rec
            .save_clip(
                &settings,
                Some(2.0),
                Some(dir.path()),
                "laughter",
                "Rocket League",
                Some(2.0),
            )
            .unwrap()
            .unwrap();
        assert_eq!(secs, 2);
        assert!(Path::new(&path).is_file());
        assert!(Path::new(&path)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("Rocket_League_"));
        assert_eq!(
            Path::new(&path)
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str()),
            Some("Rocket League")
        );

        let env = wav_envelope(Path::new(&path), 40).unwrap();
        assert_eq!(env.len(), 40);
    }

    #[test]
    fn test_stalled_audio_buffer_counts_only_captured_samples() {
        let rec = AudioRecorder::new(Some(30.0));
        let mic = SourceKey::mic("");
        let block = vec![0.0; SR as usize / 2];
        for ts in [0.5, 1.0, 4.0, 4.5] {
            rec.feed(&mic, &block, 1, 10.0, Some(ts));
        }
        assert_eq!(rec.buffered_seconds(Some(7.0)), 1.0);
        assert_eq!(rec.buffered_range(4.0..7.0), Some(4.0..4.5));
        assert_eq!(rec.buffered_range(5.0..7.0), None);
    }

    #[test]
    fn test_audio_coverage_tracks_live_sources_after_another_source_stops() {
        let rec = AudioRecorder::new(Some(30.0));
        let mic = SourceKey::mic("");
        let out = SourceKey::out("Speakers");
        let block = vec![0.0; SR as usize];
        for ts in [1.0, 2.0, 3.0] {
            rec.feed(&mic, &block, 1, 10.0, Some(ts));
        }
        rec.feed(&out, &block, 1, 10.0, Some(5.0));
        assert_eq!(rec.buffered_range(0.0..5.0), Some(4.0..5.0));

        rec.remove_source(&out);
        for ts in [3.5, 4.5] {
            rec.feed(&out, &block, 1, 10.0, Some(ts));
        }
        assert_eq!(rec.buffered_range(0.0..5.0), Some(0.0..4.5));
    }

    #[test]
    fn test_game_folder_name_sanitizes_and_defaults() {
        assert_eq!(game_folder_name("Roblox"), "Roblox");
        assert_eq!(game_folder_name("Honkai: Star Rail"), "Honkai Star Rail");
        assert_eq!(game_folder_name(""), "Desktop");
        assert_eq!(game_folder_name("   ...  "), "Desktop");
        assert_eq!(game_folder_name("CON"), "Desktop");
    }

    #[test]
    fn test_peak_normalization_prevents_clipping() {
        let rec = AudioRecorder::new(Some(10.0));
        let k1 = SourceKey::mic("");
        let k2 = SourceKey::out("Headset");
        let block = vec![0.9_f32; SR as usize]; // 1 second at 0.9
        rec.feed(&k1, &block, 1, 10.0, Some(1.0));
        rec.feed(&k2, &block, 1, 10.0, Some(1.0));

        let (pcm, dur) = rec.mix_window(-1.0, 1.0).unwrap();
        assert!((dur - 1.0).abs() < 0.05);
        let max_sample = pcm.iter().map(|s| s.unsigned_abs()).max().unwrap();
        // Normalized to ~0.98 * 32767 = 32112
        assert!(max_sample <= 32200 && max_sample >= 31900);
    }

    #[test]
    fn test_retain_since_preserves_early_audio_through_long_wait() {
        let rec = AudioRecorder::new(None);
        let mic = SourceKey::mic("");
        let block = vec![0.25_f32; SR as usize / 2]; // 0.5s blocks

        // Pin retention from t=0.0 while waiting 80s (far beyond 10s + 15s margin)
        rec.set_retain_since(Some(0.0));
        for i in 1..=160 {
            rec.feed(&mic, &block, 1, 10.0, Some(i as f64 * 0.5));
        }

        let (_, dur) = rec
            .mix_window(0.0, 10.0)
            .expect("early footage must still be buffered while pinned");
        assert!(
            (dur - 10.0).abs() < 0.1,
            "expected full 10s early audio, got {dur}"
        );

        // Once unpinned, normal rolling eviction trims old chunks on next feed
        rec.set_retain_since(None);
        rec.feed(&mic, &block, 1, 10.0, Some(80.5));
        assert!(rec.mix_window(0.0, 10.0).is_none());
    }

    #[test]
    fn test_concurrent_same_second_saves_produce_unique_files() {
        let rec = Arc::new(AudioRecorder::new(Some(30.0)));
        let mic = SourceKey::mic("");
        let block = vec![0.25_f32; SR as usize / 10];
        for i in 1..=20 {
            rec.feed(&mic, &block, 1, 10.0, Some(i as f64 * 0.1));
        }

        let dir = tempdir().unwrap();
        let settings = Settings::default();
        let mut handles = Vec::new();
        for _ in 0..6 {
            let rec_c = Arc::clone(&rec);
            let s_c = settings.clone();
            let dir_p = dir.path().to_path_buf();
            handles.push(std::thread::spawn(move || {
                rec_c
                    .save_clip_window(&s_c, 0.0, 2.0, Some(&dir_p), "laughter", "Rocket League")
                    .expect("save_clip_window should not conflict")
                    .expect("clip should be saved")
                    .0
            }));
        }

        let mut paths = HashSet::new();
        for h in handles {
            let p = h.join().unwrap();
            assert!(Path::new(&p).is_file(), "saved clip must exist: {p}");
            assert!(
                paths.insert(p),
                "concurrent same-second saves must produce unique paths"
            );
        }
        assert_eq!(paths.len(), 6);

        let game_dir = dir.path().join("Rocket League");
        let leftovers: Vec<_> = fs::read_dir(&game_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "no temp files should remain");
    }

    #[test]
    fn test_save_audio_formats_m4a_flac_wav_and_envelopes() {
        let rec = AudioRecorder::new(Some(30.0));
        let mic = SourceKey::mic("");
        // 2 seconds of non-trivial tone so FLAC/AAC compress realistically
        let frames_per_block = (SR as usize) / 20;
        for i in 0..40 {
            let mut block = Vec::with_capacity(frames_per_block);
            for n in 0..frames_per_block {
                let t = ((i * frames_per_block + n) as f32) / (SR as f32);
                block.push((t * 440.0 * std::f32::consts::TAU).sin() * 0.35);
            }
            rec.feed(&mic, &block, 1, 30.0, Some((i + 1) as f64 * 0.05));
        }

        let dir = tempdir().unwrap();
        let mut s_wav = Settings::default();
        s_wav.audio_format = "wav".into();
        let (wav_path, _) = rec
            .save_clip(
                &s_wav,
                Some(2.0),
                Some(dir.path()),
                "laughter",
                "Test",
                Some(2.0),
            )
            .unwrap()
            .unwrap();
        assert!(wav_path.ends_with(".wav"));
        let wav_size = fs::metadata(&wav_path).unwrap().len();

        let mut s_m4a = Settings::default();
        s_m4a.audio_format = "m4a".into();
        let (m4a_path, _) = rec
            .save_clip(
                &s_m4a,
                Some(2.0),
                Some(dir.path()),
                "laughter",
                "Test",
                Some(2.0),
            )
            .unwrap()
            .unwrap();
        assert!(m4a_path.ends_with(".m4a"), "expected .m4a, got {m4a_path}");
        let m4a_size = fs::metadata(&m4a_path).unwrap().len();
        assert!(
            m4a_size < wav_size / 3,
            "m4a ({m4a_size}) should be much smaller than wav ({wav_size})"
        );
        let m4a_env = wav_envelope(Path::new(&m4a_path), 40).expect("m4a envelope");
        assert_eq!(m4a_env.len(), 40);

        let mut s_flac = Settings::default();
        s_flac.audio_format = "flac".into();
        let (flac_path, _) = rec
            .save_clip(
                &s_flac,
                Some(2.0),
                Some(dir.path()),
                "laughter",
                "Test",
                Some(2.0),
            )
            .unwrap()
            .unwrap();
        assert!(
            flac_path.ends_with(".flac"),
            "expected .flac, got {flac_path}"
        );
        let flac_size = fs::metadata(&flac_path).unwrap().len();
        assert!(
            flac_size < wav_size,
            "flac ({flac_size}) should be smaller than wav ({wav_size})"
        );
        let flac_env = wav_envelope(Path::new(&flac_path), 40).expect("flac envelope");
        assert_eq!(flac_env.len(), 40);
    }

    #[test]
    fn test_tiled_mix_soft_limiter_preserves_quiet_sections_and_wav_roundtrip() {
        let rec = AudioRecorder::new(Some(10.0));
        let k1 = SourceKey::mic("");
        let k2 = SourceKey::out("Headset");
        let half_sec = SR as usize / 2;

        // First 2.0 s (tiles 0 and 1): moderate combined level (0.25 + 0.25 = 0.50 <= 0.85 knee)
        let quiet = vec![0.25_f32; half_sec];
        for i in 1..=4 {
            let ts = i as f64 * 0.5;
            rec.feed(&k1, &quiet, 1, 10.0, Some(ts));
            rec.feed(&k2, &quiet, 1, 10.0, Some(ts));
        }
        // Final 0.5 s (tile 2): loud combined spike (0.8 + 0.8 = 1.6) must be soft-limited
        // locally without squashing the earlier quiet dialogue.
        let loud = vec![0.8_f32; half_sec];
        rec.feed(&k1, &loud, 1, 10.0, Some(2.5));
        rec.feed(&k2, &loud, 1, 10.0, Some(2.5));

        let (pcm, dur) = rec.mix_window(0.0, 2.5).expect("mixed audio");
        assert!((dur - 2.5).abs() < 0.01);
        assert_eq!(pcm.len(), (SR as usize * 5 / 2) * CHANNELS);

        // Tile 0 sample stays untouched at 0.50 * 32767 = 16384 (not squashed by the late spike!)
        let early = pcm[100];
        assert!(
            (early - 16384).abs() <= 20,
            "expected untouched early sample ~16384, got {early}"
        );
        // Tile 2 spike is smoothly soft-limited below 0.98 * 32767 = 32112 without clipping
        let late = pcm[pcm.len() - 100];
        assert!(
            late > 31000 && late <= 32113,
            "expected soft-limited late sample in (31000, 32113], got {late}"
        );

        let dir = tempdir().unwrap();
        let wav_path = dir.path().join("roundtrip.wav");
        write_wav_file(&wav_path, &pcm).unwrap();
        let read_back = read_wav_pcm16(&wav_path).expect("valid PCM16 WAV");
        assert_eq!(read_back, pcm);
    }

    #[test]
    fn test_mono_in_stereo_usb_mic_uses_hysteresis_without_fluctuating() {
        let stereo_chunk = |l: f32, r: f32| -> Vec<f32> {
            let mut v = Vec::with_capacity(480);
            for _ in 0..240 {
                v.push(l);
                v.push(r);
            }
            v
        };

        // 1. Left-only 2ch USB/XLR mic locks to UseLeft immediately on digital-silent R,
        // and stays locked during pauses and light crosstalk (no 50ms chatter).
        let mut det = MonoMicDetector::default();
        assert_eq!(
            det.update(&stereo_chunk(0.40, 0.0)),
            MonoCenterMode::UseLeft
        );
        // Quiet noise / pause must NOT flip it back to stereo
        assert_eq!(
            det.update(&stereo_chunk(0.002, 0.002)),
            MonoCenterMode::UseLeft
        );
        // Brief low-level crosstalk (10% of L, below 20% release hysteresis) stays centered
        assert_eq!(
            det.update(&stereo_chunk(0.40, 0.04)),
            MonoCenterMode::UseLeft
        );
        let centered =
            to_stereo_pcm16_with_mode(&stereo_chunk(0.5, 0.0), 2, MonoCenterMode::UseLeft);
        assert!((centered[0] - 16384).abs() <= 2);
        assert!((centered[1] - 16384).abs() <= 2);

        // 2. Sustained stereo audio on both channels releases smoothly back to Stereo.
        for _ in 0..20 {
            det.update(&stereo_chunk(0.30, 0.30));
        }
        assert_eq!(det.mode, MonoCenterMode::Stereo);

        // 3. Desktop loopback always preserves stereo panning.
        let desk = to_stereo_pcm16(&stereo_chunk(0.5, 0.0), 2);
        assert!((desk[0] - 16384).abs() <= 2);
        assert_eq!(desk[1], 0);
    }

    #[test]
    fn excluded_mic_leaves_memory_only_when_nothing_in_progress_needs_it() {
        let rec = AudioRecorder::new(Some(10.0));
        let (mic, out) = (SourceKey::mic("Mic"), SourceKey::out("Speakers"));
        let start = |mic_ts| {
            rec.feed(&mic, &vec![0.4; 2400], 1, 10.0, Some(mic_ts));
            rec.feed(&out, &vec![0.2; 4800], 2, 10.0, Some(mic_ts));
        };
        let has_mic = || rec.buffers.lock().contains_key(&mic);

        // A clip that is still finishing keeps the voice it was started with.
        start(1.0);
        rec.set_retain_since(Some(0.5));
        rec.drop_excluded_mics();
        assert!(has_mic());
        let with_mic = rec.mix_window_for(0.95, 1.0, true).unwrap().0;
        assert!((with_mic[100] - 19660).abs() <= 40);
        rec.set_retain_since(None);

        // So does a recording that includes the mic.
        rec.manual_mic.store(true, Ordering::Release);
        rec.drop_excluded_mics();
        assert!(has_mic());
        rec.manual_mic.store(false, Ordering::Release);

        // Nothing needs it: the mic goes, other sound stays.
        rec.drop_excluded_mics();
        assert!(!has_mic());
        assert!(rec.buffers.lock().contains_key(&out));
        assert!(rec.mix_window_for(0.95, 1.0, false).is_some());

        // Including the mic again picks it up from here on.
        start(1.05);
        assert!(has_mic());
    }

    #[test]
    fn test_exclude_mic_from_clips_filters_mic_only_at_mix_and_save() {
        let rec = AudioRecorder::new(Some(10.0));
        let mic = SourceKey::mic("Mic");
        let out = SourceKey::out("Speakers");
        let half_sec = SR as usize / 2;

        // Mic-only buffer: excluding mic leaves no audio range or mix.
        let mic_sig = vec![0.40_f32; half_sec];
        rec.feed(&mic, &mic_sig, 1, 10.0, Some(1.0));
        assert!(rec.buffered_range_for(0.0..2.0, true).is_some());
        assert!(rec.buffered_range_for(0.0..2.0, false).is_none());
        assert!(rec.mix_window_for(0.0, 2.0, true).is_some());
        assert!(rec.mix_window_for(0.0, 2.0, false).is_none());

        // Add stereo speaker output at 0.20 on both channels.
        let out_sig = vec![0.20_f32; half_sec * 2];
        rec.feed(&out, &out_sig, 2, 10.0, Some(1.0));
        assert!(rec.buffered_range_for(0.0..2.0, false).is_some());

        let (with_mic, _) = rec.mix_window_for(0.5, 1.0, true).expect("mix with mic");
        let (without_mic, _) = rec
            .mix_window_for(0.5, 1.0, false)
            .expect("mix without mic");
        // With mic: 0.40 + 0.20 = 0.60 (~19660); without mic: 0.20 (~6553).
        assert!((with_mic[100] - 19660).abs() <= 40, "got {}", with_mic[100]);
        assert!(
            (without_mic[100] - 6553).abs() <= 40,
            "got {}",
            without_mic[100]
        );

        // save_clip_window respects settings.exclude_mic_from_clips.
        let dir = tempdir().unwrap();
        let mut settings = Settings::default();
        settings.audio_format = "wav".into();
        settings.exclude_mic_from_clips = true;
        let (path, _) = rec
            .save_clip_window(&settings, 0.5, 1.0, Some(dir.path()), "hype", "Game")
            .unwrap()
            .expect("saved audio clip");
        let read_back = read_wav_pcm16(Path::new(&path)).expect("valid wav");
        assert!(
            (read_back[100] - 6553).abs() <= 40,
            "got {}",
            read_back[100]
        );
    }

    #[test]
    fn test_audio_mix_config_separate_mic_pc_and_per_app_volumes() {
        let rec = AudioRecorder::new(None);
        let mic = SourceKey::mic("Mic");
        let out = SourceKey::out("Speakers");
        let discord = SourceKey::app("discord.exe");
        let game = SourceKey::app("valorant-win64-shipping.exe");
        let half_sec = (SR / 2) as usize;

        rec.feed(&mic, &vec![0.20_f32; half_sec], 1, 10.0, Some(1.0));
        rec.feed(&out, &vec![0.30_f32; half_sec * 2], 2, 10.0, Some(1.0));

        // Boost mic to 250% (0.20 * 2.5 = 0.50) and duck PC to 50% (0.30 * 0.5 = 0.15) -> 0.65 (~21299).
        let mut s = Settings::default();
        s.mic_clip_volume = 250;
        s.pc_clip_volume = 50;
        let mix = AudioMixConfig::from_settings(&s);
        let (boosted, _) = rec.mix_window_with_mix(0.5, 1.0, &mix).unwrap();
        assert!((boosted[100] - 21299).abs() <= 50, "got {}", boosted[100]);

        // Muting mic via mic_clip_volume = 0 leaves only PC (0.15 -> ~4915).
        s.mic_clip_volume = 0;
        let muted_mic = AudioMixConfig::from_settings(&s);
        let (pc_only, _) = rec.mix_window_with_mix(0.5, 1.0, &muted_mic).unwrap();
        assert!((pc_only[100] - 4915).abs() <= 50, "got {}", pc_only[100]);

        // Extreme boost (300% mic + 200% PC) stays cleanly soft-limited below full scale (no wraparound).
        s.mic_clip_volume = 300;
        s.pc_clip_volume = 200;
        let hot_mix = AudioMixConfig::from_settings(&s);
        let (hot, _) = rec.mix_window_with_mix(0.5, 1.0, &hot_mix).unwrap();
        assert!(hot[100] > 30000 && hot[100] < 32500, "got {}", hot[100]);

        // Per-app mixing: separate Discord (150%) and active game (50%) volumes, scaled by pc_clip_volume.
        let app_rec = AudioRecorder::new(None);
        app_rec.feed(&discord, &vec![0.20_f32; half_sec * 2], 2, 10.0, Some(1.0));
        app_rec.feed(&game, &vec![0.20_f32; half_sec * 2], 2, 10.0, Some(1.0));
        let mut app_s = Settings::default();
        app_s.audio_capture_mode = "apps".into();
        app_s.pc_clip_volume = 100;
        app_s.active_game_audio_volume = 50;
        app_s.add_audio_app("discord.exe", "Discord");
        app_s.set_audio_app_volume("discord.exe", 150);
        app_s.select_game_target(Some(config::ActiveGameAudio {
            exe: "valorant-win64-shipping.exe".into(),
            name: "VALORANT".into(),
            pid: 99,
        }));
        let app_mix = AudioMixConfig::from_settings(&app_s);
        let (mixed, _) = app_rec.mix_window_with_mix(0.5, 1.0, &app_mix).unwrap();
        // Discord 0.20*1.5 = 0.30 + Game 0.20*0.5 = 0.10 -> 0.40 (~13107).
        assert!((mixed[100] - 13107).abs() <= 50, "got {}", mixed[100]);

        // Clearing active_game_target (game closed right before clip save) still keeps
        // active_game_audio_volume for the buffered game track instead of jumping to 100%.
        app_s.select_game_target(None);
        let after_exit_mix = AudioMixConfig::from_settings(&app_s);
        let (after_exit, _) = app_rec
            .mix_window_with_mix(0.5, 1.0, &after_exit_mix)
            .unwrap();
        assert!(
            (after_exit[100] - 13107).abs() <= 50,
            "got {}",
            after_exit[100]
        );

        // If every buffered source is muted via clip volume sliders, buffered_range_with_mix
        // reports None so audio-only save checks match mix_window_with_mix.
        s.mic_clip_volume = 0;
        s.pc_clip_volume = 0;
        let all_muted = AudioMixConfig::from_settings(&s);
        assert!(rec.buffered_range_with_mix(0.0..2.0, &all_muted).is_none());
        assert!(rec.mix_window_with_mix(0.5, 1.0, &all_muted).is_none());
    }
}
