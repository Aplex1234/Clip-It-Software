//! Offline clip subtitle generation powered by NVIDIA Parakeet TDT 0.6B Ultra
//! running locally through Clip it!'s bundled sherpa-onnx runtime.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{anyhow, bail, ensure, Context, Result};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::edit;
use super::sherpa::{OfflineRecognizer, OfflineTranscription};
use super::version;
use super::winutil;

pub const PARAKEET_ULTRA_URL: &str =
    "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-ultra-int8.tar.bz2";
pub const PARAKEET_DOWNLOAD_MB: u32 = 488;
pub const TINYASR_DOWNLOAD_MB: u32 = 207;
pub const COHERE_NANO_DOWNLOAD_MB: u32 = 494;

/// Hugging Face URLs, exact byte sizes, SHA-256 checksums, and filenames for
/// Cohere Transcribe 2.0 Nano (int8, sherpa-onnx two-graph layout, Apache 2.0).
const COHERE_NANO_FILES: &[(&str, &str, u64, &str)] = &[
    (
        "https://huggingface.co/Sporer/sherpa-onnx-cohere-transcribe-2.0-nano-int8/resolve/main/encoder.onnx",
        "encoder.onnx",
        2_434_985,
        "c4ef6ee9a3f15c99b3ee709de848e1336fc1cc4d64480ab2edae7abecf9bf76c",
    ),
    (
        "https://huggingface.co/Sporer/sherpa-onnx-cohere-transcribe-2.0-nano-int8/resolve/main/encoder.onnx.data",
        "encoder.onnx.data",
        371_791_872,
        "3598ea22525ec29c7a4f59b13833fd98c68efb9df9cb84702de1c848307ddece",
    ),
    (
        "https://huggingface.co/Sporer/sherpa-onnx-cohere-transcribe-2.0-nano-int8/resolve/main/decoder.onnx",
        "decoder.onnx",
        452_998,
        "0550d6079c2e8e8dcf459efc915d31592a711d627bf4e480d1ae7bb74d160a4f",
    ),
    (
        "https://huggingface.co/Sporer/sherpa-onnx-cohere-transcribe-2.0-nano-int8/resolve/main/decoder.onnx.data",
        "decoder.onnx.data",
        143_052_800,
        "edcf36a57a2e885e1c1b0af3748481a068bc768226ec23b06d9307e14482a866",
    ),
    (
        "https://huggingface.co/Sporer/sherpa-onnx-cohere-transcribe-2.0-nano-int8/resolve/main/tokens.txt",
        "tokens.txt",
        207_432,
        "21ab6cd6f8e45f78021764f2e904e66434ff3a82508463a7f0a218eada320899",
    ),
];
const COHERE_NANO_VERIFIED_STAMP: &str = "verified-v1.txt";

const TINYASR_VAD_FILE: &str = "silero_vad.onnx";
const TINYASR_LID_FILE: &str = "tinylid.bin";
const TINYASR_PACK_WESTERN: &str = "en-es-it-pt.tzf";
const TINYASR_PACK_SLAVIC: &str = "en-ru-uk.tzf";
const TINYASR_PACK_FR_DE: &str = "fr-de.tzf";
const TINYASR_PACK_ZH: &str = "zh.tzf";
const TINYASR_PACK_JA: &str = "ja.tzf";
const TINYASR_PACK_KO: &str = "ko.tzf";

/// Languages supported across the 6 bundled TinyASR packs (auto-detected per speech segment via TinyLID).
const TINYASR_CANDIDATES: &[&str] = &[
    "en", "es", "it", "pt", "ru", "uk", "fr", "de", "zh", "ja", "ko",
];

/// Hugging Face URLs, compressed byte sizes, SHA-256 checksums, and extracted names for TinyASR
/// (6 regional packs covering 11 languages + Silero VAD + TinyLID auto language detector).
const TINYASR_FILES: &[(&str, &str, u64, &str)] = &[
    (
        "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/en-es-it-pt.tzf.gz",
        TINYASR_PACK_WESTERN,
        32_201_841,
        "7f2dcfcf16abd076769291aff538afa48ae08697c1ec69b90c7b9896f28b2e20",
    ),
    (
        "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/en-ru-uk.tzf.gz",
        TINYASR_PACK_SLAVIC,
        33_400_935,
        "5215d4e6c90b9c119f1267862d83833ba5b6ea9c28c5df4ebefe4265e26f2f53",
    ),
    (
        "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/fr-de.tzf.gz",
        TINYASR_PACK_FR_DE,
        32_274_593,
        "bad824503ae2250abab9004e36e863746e540209e01200a2294314e185a6b226",
    ),
    (
        "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/zh.tzf.gz",
        TINYASR_PACK_ZH,
        37_248_428,
        "533cd1ccf30fc6f4e0308dfa81f80f0323bacc51a927c1850a24e7a8e176bb59",
    ),
    (
        "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/ja.tzf.gz",
        TINYASR_PACK_JA,
        38_764_152,
        "a45ae9ceefd835f445129186d305162ee40a2c7603b2c8bd762e4a51cbb303d7",
    ),
    (
        "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/ko.tzf.gz",
        TINYASR_PACK_KO,
        37_771_646,
        "90628502ceb88b0d06f7d47a0d01f2a2c5be7ff5df940050c8a58837396a24f0",
    ),
    (
        "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/silero_vad.onnx.gz",
        TINYASR_VAD_FILE,
        1_936_861,
        "4f4fd094f7d05a852d037c5c190c91fd2c0b87047f4f788da63ad7322e7fbc13",
    ),
    (
        "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models/tinylid.bin.gz",
        TINYASR_LID_FILE,
        3_877_996,
        "40237963d6012b31ac8a62a3efe887f0a1a1a07ed6dd99bf0b3e48b739029876",
    ),
];
const TINYASR_VERIFIED_STAMP: &str = "verified-v2.txt";

fn tinyasr_pack_for_lang(lang: &str, prefer_slavic_en: bool) -> (&'static str, &'static str) {
    match lang {
        "ru" => (TINYASR_PACK_SLAVIC, "ru"),
        "uk" => (TINYASR_PACK_SLAVIC, "uk"),
        "es" => (TINYASR_PACK_WESTERN, "es"),
        "it" => (TINYASR_PACK_WESTERN, "it"),
        "pt" => (TINYASR_PACK_WESTERN, "pt"),
        "fr" => (TINYASR_PACK_FR_DE, "fr"),
        "de" => (TINYASR_PACK_FR_DE, "de"),
        "zh" => (TINYASR_PACK_ZH, "zh"),
        "ja" => (TINYASR_PACK_JA, "ja"),
        "ko" => (TINYASR_PACK_KO, "ko"),
        _ => (
            if prefer_slavic_en {
                TINYASR_PACK_SLAVIC
            } else {
                TINYASR_PACK_WESTERN
            },
            "en",
        ),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleEngine {
    Parakeet,
    TinyAsr,
    CohereNano,
}

impl SubtitleEngine {
    pub fn from_settings(s: &super::config::Settings) -> Self {
        if s.subtitles_cohere_model {
            Self::CohereNano
        } else if s.subtitles_lite_model {
            Self::TinyAsr
        } else {
            Self::Parakeet
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Parakeet => "regular",
            Self::TinyAsr => "lite",
            Self::CohereNano => "cohere",
        }
    }

    pub fn from_lite(lite: bool) -> Self {
        if lite {
            Self::TinyAsr
        } else {
            Self::Parakeet
        }
    }

    pub fn download_mb(self) -> u32 {
        match self {
            Self::Parakeet => PARAKEET_DOWNLOAD_MB,
            Self::TinyAsr => TINYASR_DOWNLOAD_MB,
            Self::CohereNano => COHERE_NANO_DOWNLOAD_MB,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Parakeet => "Parakeet",
            Self::TinyAsr => "TinyASR",
            Self::CohereNano => "Cohere Transcribe 2 Nano",
        }
    }
}

const MODEL_SR: i32 = 16_000;
const SINGLE_PASS_LIMIT_S: f64 = 50.0;
const CHUNK_TARGET_S: f64 = 42.0;
const CHUNK_SEARCH_S: f64 = 6.0;
const MAX_ARCHIVE_BYTES: u64 = 700 << 20;
const RANGE_CHUNK_BYTES: u64 = 16 * 1024 * 1024;
const RANGE_WORKERS: usize = 6;

/// Exact required files, byte sizes, and SHA-256 checksums for Parakeet TDT 0.6B Ultra (int8).
const MODEL_FILES: &[(&str, u64, &str)] = &[
    (
        "encoder.int8.onnx",
        42_455_741,
        "8acac1919699fbb0e1d10bb60fd502e41929e3850c739534cbc5a6a451720c22",
    ),
    (
        "encoder.int8.weights",
        610_897_920,
        "db43529de7127784ec7caddc94e1fe59bedd9571ac27efbd249d6ffb14e9b53d",
    ),
    (
        "decoder.int8.onnx",
        11_845_274,
        "1fab98fe6c12aded87d2da66272cc9e148d0a0044ce3850a12fe56302ec4a922",
    ),
    (
        "joiner.int8.onnx",
        6_355_277,
        "8a71aaccfdba3d451775507a889afd2257d2e754463fd81095a8c8f290f924c2",
    ),
    (
        "tokens.txt",
        93_939,
        "d58544679ea4bc6ac563d1f545eb7d474bd6cfa467f0a6e2c1dc1c7d37e3c35d",
    ),
];

static DOWNLOAD_LOCK: Lazy<Mutex<()>> = Lazy::new(|| Mutex::new(()));

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedSubtitleDraft {
    size: u64,
    modified_nanos: u128,
    track: SubtitleTrack,
}

fn subtitle_drafts_dir() -> PathBuf {
    version::data_dir().join("subtitle_drafts")
}

fn subtitle_draft_path_in(dir: &Path, clip_path: &Path) -> PathBuf {
    let norm = clip_path
        .to_string_lossy()
        .replace('/', "\\")
        .to_lowercase();
    let hash = Sha256::digest(norm.as_bytes());
    let mut hex = String::with_capacity(hash.len() * 2);
    for b in hash {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    dir.join(format!("{hex}.json"))
}

fn clip_file_stamp(clip_path: &Path) -> Option<(u64, u128)> {
    let meta = fs::metadata(clip_path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let nanos = meta
        .modified()
        .ok()?
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((meta.len(), nanos))
}

fn load_clip_subtitles_in(dir: &Path, clip_path: &Path) -> Option<SubtitleTrack> {
    let (size, modified_nanos) = clip_file_stamp(clip_path)?;
    let raw = fs::read_to_string(subtitle_draft_path_in(dir, clip_path)).ok()?;
    let draft: SavedSubtitleDraft = serde_json::from_str(&raw).ok()?;
    if draft.size != size || draft.modified_nanos != modified_nanos {
        return None;
    }
    if draft.track.is_empty() || draft.track.validate().is_err() {
        return None;
    }
    Some(draft.track)
}

fn save_clip_subtitles_in(dir: &Path, clip_path: &Path, track: &SubtitleTrack) -> Result<()> {
    if track.is_empty() {
        delete_clip_subtitles_in(dir, clip_path);
        return Ok(());
    }
    track.validate()?;
    let Some((size, modified_nanos)) = clip_file_stamp(clip_path) else {
        return Ok(());
    };
    fs::create_dir_all(dir).context("Could not create subtitle drafts folder")?;
    let dest = subtitle_draft_path_in(dir, clip_path);
    let draft = SavedSubtitleDraft {
        size,
        modified_nanos,
        track: track.clone(),
    };
    let json = serde_json::to_vec(&draft).context("Could not encode subtitle draft")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)
        .context("Could not create temporary subtitle draft file")?;
    tmp.write_all(&json)?;
    tmp.flush()?;
    tmp.persist(&dest)
        .map_err(|e| anyhow!("Could not save subtitle draft: {}", e.error))?;
    Ok(())
}

fn delete_clip_subtitles_in(dir: &Path, clip_path: &Path) {
    let _ = fs::remove_file(subtitle_draft_path_in(dir, clip_path));
}

/// Load a clip's auto-saved editable subtitle track if one exists and still matches
/// the clip file's size and modification timestamp.
pub fn load_clip_subtitles(clip_path: &Path) -> Option<SubtitleTrack> {
    load_clip_subtitles_in(&subtitle_drafts_dir(), clip_path)
}

/// Save an editable subtitle track for `clip_path` in a tiny companion JSON file under
/// Clip it!'s data folder. Saving an empty track deletes any existing saved draft.
pub fn save_clip_subtitles(clip_path: &Path, track: &SubtitleTrack) -> Result<()> {
    save_clip_subtitles_in(&subtitle_drafts_dir(), clip_path, track)
}

/// Remove any saved editable subtitle draft for `clip_path`.
pub fn delete_clip_subtitles(clip_path: &Path) {
    delete_clip_subtitles_in(&subtitle_drafts_dir(), clip_path);
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SubtitleWord {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SubtitleCue {
    pub start: f64,
    pub end: f64,
    pub words: Vec<SubtitleWord>,
}

fn default_accent() -> String {
    "#ffe135".into()
}
fn default_color() -> String {
    "#ffffff".into()
}
fn default_y() -> f64 {
    0.84
}
fn default_scale() -> f64 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SubtitleTrack {
    #[serde(default)]
    pub cues: Vec<SubtitleCue>,
    /// 0 = Shorts Pop (active word highlighted + scaled),
    /// 1 = Shorts Pill (colored rounded pill behind active word),
    /// 2 = Classic Outline (clean full line),
    /// 3 = Classic Box (dark rounded box behind full line).
    #[serde(default)]
    pub style: u8,
    #[serde(default = "default_accent")]
    pub accent: String,
    #[serde(default = "default_color")]
    pub color: String,
    #[serde(default = "default_y")]
    pub y: f64,
    #[serde(default = "default_scale")]
    pub scale: f64,
    #[serde(default)]
    pub all_caps: bool,
    #[serde(default)]
    pub hide_punctuation: bool,
}

impl Default for SubtitleTrack {
    fn default() -> Self {
        Self {
            cues: Vec::new(),
            style: 0,
            accent: default_accent(),
            color: default_color(),
            y: default_y(),
            scale: default_scale(),
            all_caps: false,
            hide_punctuation: false,
        }
    }
}

/// Format a subtitle word for display according to the track's casing and punctuation toggles.
pub fn format_word_display(text: &str, all_caps: bool, hide_punctuation: bool) -> String {
    let trimmed = text.trim();
    let cleaned = if hide_punctuation {
        let stripped = trimmed.trim_end_matches(['.', ',', '!', '?', ';', ':', '\u{2026}']);
        if stripped.is_empty() {
            trimmed
        } else {
            stripped
        }
    } else {
        trimmed
    };
    if all_caps {
        cleaned.to_uppercase()
    } else {
        cleaned.to_string()
    }
}

impl SubtitleTrack {
    pub fn is_empty(&self) -> bool {
        self.cues
            .iter()
            .all(|c| c.words.iter().all(|w| w.text.trim().is_empty()))
    }

    pub fn validate(&self) -> Result<()> {
        let valid_hex = |c: &str| {
            c.len() == 7 && c.starts_with('#') && c[1..].bytes().all(|b| b.is_ascii_hexdigit())
        };
        ensure!(self.style <= 3, "Invalid subtitle style");
        ensure!(
            valid_hex(&self.accent) && valid_hex(&self.color),
            "Invalid subtitle color"
        );
        ensure!(
            (0.05..=0.95).contains(&self.y) && (0.4..=2.5).contains(&self.scale),
            "Invalid subtitle layout"
        );
        ensure!(self.cues.len() <= 4000, "Too many subtitle cues");
        let mut total_words = 0usize;
        for c in &self.cues {
            ensure!(
                c.start.is_finite()
                    && c.end.is_finite()
                    && c.start >= 0.0
                    && c.end > c.start
                    && c.end <= 86_400.0,
                "Invalid subtitle cue timing"
            );
            ensure!(c.words.len() <= 64, "Too many words in one subtitle cue");
            total_words += c.words.len();
            ensure!(total_words <= 25_000, "Too many subtitle words");
            for w in &c.words {
                ensure!(
                    w.start.is_finite()
                        && w.end.is_finite()
                        && w.start >= 0.0
                        && w.end >= w.start
                        && w.end <= 86_400.0
                        && w.text.chars().count() <= 80,
                    "Invalid subtitle word"
                );
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub stage: &'static str,
    pub message: String,
    /// 0.0..=1.0, or negative if indeterminate.
    pub fraction: f32,
}

pub fn downloaded_model_dir() -> PathBuf {
    version::data_dir().join("models").join("parakeet-ultra")
}

pub fn downloaded_tinyasr_dir() -> PathBuf {
    version::data_dir().join("models").join("tinyasr-en")
}

pub fn downloaded_cohere_nano_dir() -> PathBuf {
    version::data_dir().join("models").join("cohere-nano")
}

fn downloaded_archive_part() -> PathBuf {
    version::data_dir()
        .join("models")
        .join("parakeet-ultra.tar.bz2.part")
}

pub fn model_dir() -> PathBuf {
    let bundled = version::resource("models/parakeet-ultra");
    if quick_model_check(&bundled) {
        return bundled;
    }
    downloaded_model_dir()
}

pub fn tinyasr_model_dir() -> PathBuf {
    let bundled = version::resource("models/tinyasr-en");
    if quick_tinyasr_check(&bundled) {
        return bundled;
    }
    downloaded_tinyasr_dir()
}

pub fn cohere_nano_model_dir() -> PathBuf {
    let bundled = version::resource("models/cohere-nano");
    if quick_cohere_nano_check(&bundled) {
        return bundled;
    }
    downloaded_cohere_nano_dir()
}

/// Fast existence + exact byte-size check for instant UI status (no 650 MB disk read).
pub fn quick_model_check(dir: &Path) -> bool {
    MODEL_FILES.iter().all(|(name, size, _)| {
        fs::metadata(dir.join(name))
            .map(|m| m.is_file() && m.len() == *size)
            .unwrap_or(false)
    })
}

pub fn quick_tinyasr_check(dir: &Path) -> bool {
    dir.join(TINYASR_VERIFIED_STAMP).is_file()
        && TINYASR_FILES.iter().all(|(_, name, _, _)| {
            fs::metadata(dir.join(name))
                .map(|m| m.is_file() && m.len() > 1024)
                .unwrap_or(false)
        })
}

pub fn quick_cohere_nano_check(dir: &Path) -> bool {
    dir.join(COHERE_NANO_VERIFIED_STAMP).is_file()
        && COHERE_NANO_FILES.iter().all(|(_, name, size, _)| {
            fs::metadata(dir.join(name))
                .map(|m| m.is_file() && m.len() == *size)
                .unwrap_or(false)
        })
}

pub fn is_model_installed() -> bool {
    quick_model_check(&model_dir())
}

pub fn is_engine_installed(engine: SubtitleEngine) -> bool {
    match engine {
        SubtitleEngine::Parakeet => is_model_installed(),
        SubtitleEngine::TinyAsr => quick_tinyasr_check(&tinyasr_model_dir()),
        SubtitleEngine::CohereNano => quick_cohere_nano_check(&cohere_nano_model_dir()),
    }
}

/// Whether a downloaded subtitle model (or partial download) exists in user data and can be deleted.
pub fn model_can_delete() -> bool {
    engine_can_delete(SubtitleEngine::Parakeet)
}

pub fn engine_can_delete(engine: SubtitleEngine) -> bool {
    match engine {
        SubtitleEngine::Parakeet => {
            dir_size_bytes(&downloaded_model_dir()) > 0 || downloaded_archive_part().is_file()
        }
        SubtitleEngine::TinyAsr => dir_size_bytes(&downloaded_tinyasr_dir()) > 0,
        SubtitleEngine::CohereNano => dir_size_bytes(&downloaded_cohere_nano_dir()) > 0,
    }
}

fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        total = total.saturating_add(dir_size_bytes(&entry.path()));
    }
    total
}

/// Approximate size on disk (in MB) of the downloaded subtitle model files.
pub fn model_disk_size_mb() -> u64 {
    engine_disk_size_mb(SubtitleEngine::Parakeet)
}

pub fn engine_disk_size_mb(engine: SubtitleEngine) -> u64 {
    let bytes = match engine {
        SubtitleEngine::Parakeet => dir_size_bytes(&downloaded_model_dir())
            .saturating_add(dir_size_bytes(&downloaded_archive_part())),
        SubtitleEngine::TinyAsr => dir_size_bytes(&downloaded_tinyasr_dir()),
        SubtitleEngine::CohereNano => dir_size_bytes(&downloaded_cohere_nano_dir()),
    };
    if bytes == 0 {
        0
    } else {
        ((bytes + 500_000) / 1_000_000).max(1)
    }
}

/// Delete the downloaded offline subtitle model and any leftover partial archive.
pub fn delete_model() -> Result<()> {
    delete_engine(SubtitleEngine::Parakeet)
}

pub fn delete_engine(engine: SubtitleEngine) -> Result<()> {
    let _guard = DOWNLOAD_LOCK.lock();
    match engine {
        SubtitleEngine::Parakeet => {
            delete_model_paths(&downloaded_model_dir(), &downloaded_archive_part())
        }
        SubtitleEngine::TinyAsr => {
            let dir = downloaded_tinyasr_dir();
            if dir.exists() {
                fs::remove_dir_all(&dir).with_context(|| {
                    "Close any clip currently generating subtitles and try again."
                })?;
            }
            Ok(())
        }
        SubtitleEngine::CohereNano => {
            let dir = downloaded_cohere_nano_dir();
            if dir.exists() {
                fs::remove_dir_all(&dir).with_context(|| {
                    "Close any clip currently generating subtitles and try again."
                })?;
            }
            Ok(())
        }
    }
}

fn delete_model_paths(dir: &Path, archive_part: &Path) -> Result<()> {
    if dir.exists() {
        fs::remove_dir_all(dir)
            .with_context(|| "Close any clip currently generating subtitles and try again.")?;
    }
    if archive_part.exists() {
        let _ = fs::remove_file(archive_part);
    }
    log::info!("Deleted downloaded subtitle model at {}", dir.display());
    Ok(())
}

/// Full SHA-256 verification of all model files.
pub fn verified_model(dir: &Path) -> bool {
    if !quick_model_check(dir) {
        return false;
    }
    let mut buf = vec![0u8; 256 * 1024];
    MODEL_FILES.iter().all(|(name, _, expected)| {
        let Ok(mut file) = fs::File::open(dir.join(name)) else {
            return false;
        };
        let mut hash = Sha256::new();
        loop {
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => hash.update(&buf[..n]),
                Err(_) => return false,
            }
        }
        format!("{:x}", hash.finalize()) == *expected
    })
}

/// Parse total entity length from an HTTP `Content-Range` header (e.g. `bytes 0-0/487805035`).
fn parse_content_range_total(header: &str) -> Option<u64> {
    let (_, total_str) = header.trim().rsplit_once('/')?;
    if total_str == "*" {
        return None;
    }
    total_str.trim().parse::<u64>().ok()
}

/// Partition `[0, total_bytes)` into inclusive `[lo, hi]` byte ranges for parallel download.
fn plan_download_chunks(total_bytes: u64, chunk_size: u64) -> Vec<(u64, u64)> {
    if total_bytes == 0 || chunk_size == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut lo = 0u64;
    while lo < total_bytes {
        let hi = lo.saturating_add(chunk_size - 1).min(total_bytes - 1);
        out.push((lo, hi));
        lo = hi + 1;
    }
    out
}

/// Probe `url` for HTTP Range support and, if supported, download in parallel chunks into `dest_path`.
/// Returns `Ok(true)` if the parallel download completed, or `Ok(false)` to fall back to single-stream.
fn try_download_parallel(
    client: &reqwest::blocking::Client,
    url: &str,
    dest_path: &Path,
    cancel: &Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<bool> {
    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled");
    }

    let probe = match client
        .get(url)
        .header("User-Agent", "ClipIt")
        .header("Range", "bytes=0-0")
        .send()
    {
        Ok(r) => r,
        Err(_) => return Ok(false),
    };

    if probe.status() != reqwest::StatusCode::PARTIAL_CONTENT {
        return Ok(false);
    }

    let total_bytes = probe
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(parse_content_range_total);
    let Some(total_bytes) = total_bytes else {
        return Ok(false);
    };
    if total_bytes < RANGE_CHUNK_BYTES || total_bytes > MAX_ARCHIVE_BYTES {
        return Ok(false);
    }

    // Reuse the resolved CDN URL so workers skip repeated 302 redirects.
    let resolved_url = probe.url().to_string();
    drop(probe);

    {
        let file = fs::File::create(dest_path)?;
        file.set_len(total_bytes)?;
    }

    let chunks = plan_download_chunks(total_bytes, RANGE_CHUNK_BYTES);
    let worker_count = RANGE_WORKERS.min(chunks.len()).max(1);
    let queue = Arc::new(Mutex::new(VecDeque::from(chunks)));
    let downloaded = Arc::new(AtomicU64::new(0));
    let failed = Arc::new(AtomicBool::new(false));
    let first_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    log::info!(
        "Downloading Parakeet TDT 0.6B Ultra ({:.1} MB) using {} parallel Range workers...",
        total_bytes as f64 / 1_000_000.0,
        worker_count
    );

    let mut handles = Vec::with_capacity(worker_count);
    for _ in 0..worker_count {
        let client = client.clone();
        let primary_url = resolved_url.clone();
        let fallback_url = url.to_string();
        let dest = dest_path.to_path_buf();
        let queue = Arc::clone(&queue);
        let downloaded = Arc::clone(&downloaded);
        let cancel = Arc::clone(cancel);
        let failed = Arc::clone(&failed);
        let first_err = Arc::clone(&first_err);

        handles.push(std::thread::spawn(move || {
            let mut file = match OpenOptions::new().write(true).open(&dest) {
                Ok(f) => f,
                Err(e) => {
                    failed.store(true, Ordering::Relaxed);
                    let mut lock = first_err.lock();
                    if lock.is_none() {
                        *lock = Some(format!("opening archive for range write: {e}"));
                    }
                    return;
                }
            };
            let mut buf = vec![0u8; 256 * 1024];

            while !cancel.load(Ordering::Relaxed) && !failed.load(Ordering::Relaxed) {
                let Some((lo, hi)) = queue.lock().pop_front() else {
                    break;
                };
                let expected = hi - lo + 1;
                let mut ok = false;
                let mut last_err = String::new();

                for attempt in 0..3 {
                    if cancel.load(Ordering::Relaxed) || failed.load(Ordering::Relaxed) {
                        return;
                    }
                    let req_url = if attempt == 0 {
                        &primary_url
                    } else {
                        &fallback_url
                    };
                    let mut chunk_written = 0u64;
                    let attempt_res = (|| -> Result<()> {
                        let mut resp = client
                            .get(req_url)
                            .header("User-Agent", "ClipIt")
                            .header("Range", format!("bytes={lo}-{hi}"))
                            .send()?;
                        if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                            bail!("expected 206 Partial Content, got {}", resp.status());
                        }
                        file.seek(SeekFrom::Start(lo))?;
                        let mut writer = BufWriter::with_capacity(256 * 1024, &mut file);
                        loop {
                            if cancel.load(Ordering::Relaxed) || failed.load(Ordering::Relaxed) {
                                bail!("Cancelled");
                            }
                            let n = resp.read(&mut buf)?;
                            if n == 0 {
                                break;
                            }
                            writer.write_all(&buf[..n])?;
                            chunk_written += n as u64;
                            downloaded.fetch_add(n as u64, Ordering::Relaxed);
                            if chunk_written > expected {
                                bail!("range response exceeded requested byte count");
                            }
                        }
                        writer.flush()?;
                        ensure!(
                            chunk_written == expected,
                            "short range read ({chunk_written} / {expected} bytes)"
                        );
                        Ok(())
                    })();

                    match attempt_res {
                        Ok(()) => {
                            ok = true;
                            break;
                        }
                        Err(e) => {
                            if chunk_written > 0 {
                                downloaded.fetch_sub(chunk_written, Ordering::Relaxed);
                            }
                            last_err = e.to_string();
                            if cancel.load(Ordering::Relaxed) {
                                return;
                            }
                            std::thread::sleep(Duration::from_millis(200 * (attempt as u64 + 1)));
                        }
                    }
                }

                if !ok {
                    failed.store(true, Ordering::Relaxed);
                    let mut lock = first_err.lock();
                    if lock.is_none() {
                        *lock = Some(last_err);
                    }
                    return;
                }
            }
        }));
    }

    let mut last_reported = 0u64;
    let total_mb = (total_bytes.max(1)) as f64 / 1_000_000.0;
    while handles.iter().any(|h| !h.is_finished()) {
        std::thread::sleep(Duration::from_millis(80));
        let done = downloaded.load(Ordering::Relaxed).min(total_bytes);
        if done.saturating_sub(last_reported) >= 256 * 1024 || done >= total_bytes {
            last_reported = done;
            let done_mb = done as f64 / 1_000_000.0;
            let frac = (done as f32 / total_bytes.max(1) as f32).clamp(0.0, 1.0);
            on_progress(Progress {
                stage: "downloading",
                message: format!(
                    "Downloading subtitle AI model ({done_mb:.0} / {total_mb:.0} MB)..."
                ),
                fraction: frac * 0.65,
            });
        }
    }

    for h in handles {
        let _ = h.join();
    }

    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled");
    }
    if failed.load(Ordering::Relaxed) {
        if let Some(msg) = first_err.lock().take() {
            log::warn!("Parallel Range download failed ({msg}); falling back to single-stream");
        }
        return Ok(false);
    }

    let file = OpenOptions::new().write(true).open(dest_path)?;
    file.sync_all()?;
    on_progress(Progress {
        stage: "downloading",
        message: format!("Downloading subtitle AI model ({total_mb:.0} / {total_mb:.0} MB)..."),
        fraction: 0.65,
    });
    Ok(true)
}

struct CancelProgressReader<R, F> {
    inner: R,
    cancel: std::sync::Arc<AtomicBool>,
    read_bytes: u64,
    total_bytes: u64,
    last_report: u64,
    on_progress: F,
}

impl<R: Read, F: FnMut(u64, u64)> Read for CancelProgressReader<R, F> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "Cancelled",
            ));
        }
        let n = self.inner.read(buf)?;
        if n > 0 {
            self.read_bytes += n as u64;
            if self.read_bytes.saturating_sub(self.last_report) >= 512 * 1024
                || (self.total_bytes > 0 && self.read_bytes >= self.total_bytes)
            {
                self.last_report = self.read_bytes;
                (self.on_progress)(self.read_bytes, self.total_bytes);
            }
        }
        Ok(n)
    }
}

/// Ensure the requested offline subtitle engine is downloaded and verified on disk.
pub fn ensure_engine(
    engine: SubtitleEngine,
    cancel: &std::sync::Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<PathBuf> {
    match engine {
        SubtitleEngine::Parakeet => ensure_model(cancel, on_progress),
        SubtitleEngine::TinyAsr => ensure_tinyasr_model(cancel, on_progress),
        SubtitleEngine::CohereNano => ensure_cohere_nano_model(cancel, on_progress),
    }
}

/// Ensure Cohere Transcribe 2.0 Nano (int8, sherpa-onnx format) is downloaded and SHA-256 verified.
pub fn ensure_cohere_nano_model(
    cancel: &std::sync::Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<PathBuf> {
    let bundled = version::resource("models/cohere-nano");
    if quick_cohere_nano_check(&bundled) {
        return Ok(bundled);
    }
    let dest = downloaded_cohere_nano_dir();
    if quick_cohere_nano_check(&dest) {
        return Ok(dest);
    }

    let _guard = loop {
        if let Some(g) = DOWNLOAD_LOCK.try_lock() {
            break g;
        }
        if cancel.load(Ordering::Relaxed) {
            bail!("Cancelled");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if quick_cohere_nano_check(&dest) {
        return Ok(dest);
    }
    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled");
    }

    fs::create_dir_all(&dest).context("creating Cohere Nano model folder")?;
    let stage = tempfile::tempdir_in(&dest).context("creating Cohere Nano staging folder")?;
    let total_all: u64 = COHERE_NANO_FILES.iter().map(|(_, _, sz, _)| *sz).sum();
    let total_mb = total_all as f64 / 1_000_000.0;

    on_progress(Progress {
        stage: "downloading",
        message: format!(
            "Downloading Cohere Transcribe 2 Nano (0 / {COHERE_NANO_DOWNLOAD_MB} MB)..."
        ),
        fraction: 0.0,
    });

    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .tcp_keepalive(Duration::from_secs(15))
        .timeout(None)
        .build()?;

    let mut completed_bytes = 0u64;
    for &(url, out_name, expected_size, expected_sha) in COHERE_NANO_FILES {
        if cancel.load(Ordering::Relaxed) {
            bail!("Cancelled");
        }
        let file_path = stage.path().join(out_name);
        let resp = client
            .get(url)
            .header("User-Agent", "ClipIt")
            .send()
            .with_context(|| format!("downloading {out_name}"))?
            .error_for_status()
            .with_context(|| format!("download returned an error for {out_name}"))?;

        let file_total = resp.content_length().unwrap_or(expected_size);
        let base_done = completed_bytes;
        let mut reader = CancelProgressReader {
            inner: resp.take(expected_size.saturating_add(4 << 20)),
            cancel: Arc::clone(cancel),
            read_bytes: 0,
            total_bytes: file_total,
            last_report: 0,
            on_progress: |done: u64, _| {
                let so_far = base_done.saturating_add(done);
                let done_mb = so_far as f64 / 1_000_000.0;
                let frac = (so_far as f32 / total_all.max(1) as f32).clamp(0.0, 1.0);
                on_progress(Progress {
                    stage: "downloading",
                    message: format!(
                        "Downloading Cohere Transcribe 2 Nano ({done_mb:.0} / {total_mb:.0} MB)..."
                    ),
                    fraction: frac * 0.96,
                });
            },
        };

        let mut hasher = Sha256::new();
        let mut out = BufWriter::with_capacity(256 * 1024, fs::File::create(&file_path)?);
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut buf).map_err(|e| {
                if cancel.load(Ordering::Relaxed) {
                    anyhow!("Cancelled")
                } else {
                    anyhow!("Download failed: {e}")
                }
            })?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        out.flush()?;
        drop(out);

        let actual_size = fs::metadata(&file_path)?.len();
        ensure!(
            actual_size == expected_size,
            "Downloaded {out_name} has unexpected size ({actual_size} != {expected_size})"
        );
        let actual_sha = format!("{:x}", hasher.finalize());
        ensure!(
            actual_sha == expected_sha,
            "Downloaded {out_name} failed integrity check"
        );
        completed_bytes = completed_bytes.saturating_add(expected_size);
    }

    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled");
    }

    for &(_, out_name, _, _) in COHERE_NANO_FILES {
        let src = stage.path().join(out_name);
        let dst = dest.join(out_name);
        if dst.exists() {
            let _ = fs::remove_file(&dst);
        }
        fs::rename(&src, &dst).with_context(|| format!("installing {out_name}"))?;
    }
    fs::write(dest.join(COHERE_NANO_VERIFIED_STAMP), b"ok\n")?;

    on_progress(Progress {
        stage: "ready",
        message: "Cohere Transcribe 2 Nano model ready.".into(),
        fraction: 1.0,
    });
    Ok(dest)
}

/// Ensure Telegram's TinyASR English pack + Silero VAD are downloaded, SHA-256 verified, and unpacked.
pub fn ensure_tinyasr_model(
    cancel: &std::sync::Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<PathBuf> {
    let bundled = version::resource("models/tinyasr-en");
    if quick_tinyasr_check(&bundled) {
        return Ok(bundled);
    }
    let dest = downloaded_tinyasr_dir();
    if quick_tinyasr_check(&dest) {
        return Ok(dest);
    }

    let _guard = loop {
        if let Some(g) = DOWNLOAD_LOCK.try_lock() {
            break g;
        }
        if cancel.load(Ordering::Relaxed) {
            bail!("Cancelled");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if quick_tinyasr_check(&dest) {
        return Ok(dest);
    }
    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled");
    }

    fs::create_dir_all(&dest).context("creating TinyASR model folder")?;
    let stage = tempfile::tempdir_in(&dest).context("creating TinyASR staging folder")?;
    let total_all: u64 = TINYASR_FILES.iter().map(|(_, _, sz, _)| *sz).sum();
    let total_mb = total_all as f64 / 1_000_000.0;

    on_progress(Progress {
        stage: "downloading",
        message: format!("Downloading TinyASR subtitle model (0 / {TINYASR_DOWNLOAD_MB} MB)..."),
        fraction: 0.0,
    });

    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .tcp_keepalive(Duration::from_secs(15))
        .timeout(None)
        .build()?;

    let mut completed_bytes = 0u64;
    for &(url, out_name, expected_size, expected_sha) in TINYASR_FILES {
        if cancel.load(Ordering::Relaxed) {
            bail!("Cancelled");
        }
        let gz_path = stage.path().join(format!("{out_name}.gz"));
        let resp = client
            .get(url)
            .header("User-Agent", "ClipIt")
            .send()
            .with_context(|| format!("downloading {out_name}"))?
            .error_for_status()
            .with_context(|| format!("download returned an error for {out_name}"))?;

        let file_total = resp.content_length().unwrap_or(expected_size);
        let base_done = completed_bytes;
        let mut reader = CancelProgressReader {
            inner: resp.take(expected_size.saturating_add(4 << 20)),
            cancel: Arc::clone(cancel),
            read_bytes: 0,
            total_bytes: file_total,
            last_report: 0,
            on_progress: |done: u64, _| {
                let so_far = base_done.saturating_add(done);
                let done_mb = so_far as f64 / 1_000_000.0;
                let frac = (so_far as f32 / total_all.max(1) as f32).clamp(0.0, 1.0);
                on_progress(Progress {
                    stage: "downloading",
                    message: format!(
                        "Downloading TinyASR subtitle model ({done_mb:.0} / {total_mb:.0} MB)..."
                    ),
                    fraction: frac * 0.80,
                });
            },
        };

        let mut hasher = Sha256::new();
        let mut out = BufWriter::with_capacity(256 * 1024, fs::File::create(&gz_path)?);
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = reader.read(&mut buf).map_err(|e| {
                if cancel.load(Ordering::Relaxed) {
                    anyhow!("Cancelled")
                } else {
                    anyhow!("Download failed: {e}")
                }
            })?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        out.flush()?;
        drop(out);

        let actual_size = fs::metadata(&gz_path)?.len();
        ensure!(
            actual_size == expected_size,
            "Downloaded {out_name}.gz has unexpected size ({actual_size} != {expected_size})"
        );
        let actual_sha = format!("{:x}", hasher.finalize());
        ensure!(
            actual_sha == expected_sha,
            "Downloaded {out_name}.gz failed integrity check"
        );
        completed_bytes = completed_bytes.saturating_add(expected_size);

        on_progress(Progress {
            stage: "extracting",
            message: format!("Unpacking {out_name}..."),
            fraction: 0.82 + 0.14 * (completed_bytes as f32 / total_all.max(1) as f32),
        });
        let unpacked_path = stage.path().join(out_name);
        let gz_file = BufReader::with_capacity(256 * 1024, fs::File::open(&gz_path)?);
        let mut decoder = flate2::read::GzDecoder::new(gz_file);
        let mut unpacked_out =
            BufWriter::with_capacity(256 * 1024, fs::File::create(&unpacked_path)?);
        std::io::copy(&mut decoder, &mut unpacked_out)
            .with_context(|| format!("unpacking {out_name}"))?;
        unpacked_out.flush()?;
        drop(unpacked_out);
        let _ = fs::remove_file(&gz_path);
    }

    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled");
    }

    // Move unpacked files into final destination before writing verification stamp.
    for &(_, out_name, _, _) in TINYASR_FILES {
        let src = stage.path().join(out_name);
        let dst = dest.join(out_name);
        if dst.exists() {
            let _ = fs::remove_file(&dst);
        }
        fs::rename(&src, &dst).with_context(|| format!("installing {out_name}"))?;
    }
    fs::write(dest.join(TINYASR_VERIFIED_STAMP), b"ok\n")?;

    on_progress(Progress {
        stage: "ready",
        message: "TinyASR subtitle model ready.".into(),
        fraction: 1.0,
    });
    Ok(dest)
}

/// Ensure Parakeet TDT 0.6B Ultra is downloaded and verified on disk.
pub fn ensure_model(
    cancel: &std::sync::Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<PathBuf> {
    let bundled = version::resource("models/parakeet-ultra");
    if verified_model(&bundled) {
        return Ok(bundled);
    }

    let dest = version::data_dir().join("models").join("parakeet-ultra");
    if quick_model_check(&dest) {
        // Already installed; verify integrity if needed (quick check already matched exact sizes).
        return Ok(dest);
    }

    let _guard = loop {
        if let Some(g) = DOWNLOAD_LOCK.try_lock() {
            break g;
        }
        if cancel.load(Ordering::Relaxed) {
            bail!("Cancelled");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    if verified_model(&dest) {
        return Ok(dest);
    }

    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled");
    }

    fs::create_dir_all(&dest).context("creating subtitle model folder")?;
    let stage = tempfile::tempdir_in(&dest).context("creating staging folder")?;
    let archive_path = stage.path().join("parakeet-ultra.tar.bz2");

    on_progress(Progress {
        stage: "downloading",
        message: format!("Downloading subtitle AI model (0 / {PARAKEET_DOWNLOAD_MB} MB)..."),
        fraction: 0.0,
    });

    log::info!("Downloading Parakeet TDT 0.6B Ultra subtitle model...");
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .tcp_keepalive(Duration::from_secs(15))
        .timeout(None)
        .build()?;

    let downloaded_parallel = try_download_parallel(
        &client,
        PARAKEET_ULTRA_URL,
        &archive_path,
        cancel,
        on_progress,
    )?;

    if !downloaded_parallel {
        let resp = client
            .get(PARAKEET_ULTRA_URL)
            .header("User-Agent", "ClipIt")
            .send()
            .context("downloading subtitle model")?
            .error_for_status()
            .context("subtitle model download returned an error")?;
        let total_bytes = resp
            .content_length()
            .unwrap_or(u64::from(PARAKEET_DOWNLOAD_MB) * 1_000_000);

        let mut reader = CancelProgressReader {
            inner: resp.take(MAX_ARCHIVE_BYTES),
            cancel: Arc::clone(cancel),
            read_bytes: 0,
            total_bytes,
            last_report: 0,
            on_progress: |done: u64, total: u64| {
                let done_mb = done as f64 / 1_000_000.0;
                let total_mb = (total.max(1)) as f64 / 1_000_000.0;
                let frac = (done as f32 / total.max(1) as f32).clamp(0.0, 1.0);
                on_progress(Progress {
                    stage: "downloading",
                    message: format!(
                        "Downloading subtitle AI model ({done_mb:.0} / {total_mb:.0} MB)..."
                    ),
                    fraction: frac * 0.65,
                });
            },
        };
        let out_file = fs::File::create(&archive_path)?;
        let mut out = BufWriter::with_capacity(512 * 1024, out_file);
        std::io::copy(&mut reader, &mut out).map_err(|e| {
            if cancel.load(Ordering::Relaxed) {
                anyhow!("Cancelled")
            } else {
                anyhow!("Download failed: {e}")
            }
        })?;
        out.flush()?;
        out.into_inner()
            .map_err(|e| anyhow!("Flushing model archive failed: {e}"))?
            .sync_all()?;
    }

    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled");
    }

    on_progress(Progress {
        stage: "extracting",
        message: "Unpacking subtitle AI model (one-time setup)...".into(),
        fraction: 0.68,
    });

    let total_unpacked: u64 = MODEL_FILES.iter().map(|(_, sz, _)| *sz).sum();
    let mut unpacked_so_far: u64 = 0;

    {
        let file = BufReader::with_capacity(512 * 1024, fs::File::open(&archive_path)?);
        let bz = bzip2::read::BzDecoder::new(file);
        let mut archive = tar::Archive::new(bz.take(900 << 20));
        let mut buf = vec![0u8; 256 * 1024];
        for entry in archive.entries()? {
            if cancel.load(Ordering::Relaxed) {
                bail!("Cancelled");
            }
            let mut entry = entry?;
            let path = entry.path()?.into_owned();
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(&(_, expected_size, expected_hash)) =
                MODEL_FILES.iter().find(|(n, _, _)| *n == name)
            else {
                continue;
            };
            ensure!(entry.header().entry_type().is_file(), "Expected model file");

            let out_path = stage.path().join(name);
            let mut out = BufWriter::with_capacity(512 * 1024, fs::File::create(&out_path)?);
            let mut hasher = Sha256::new();
            let mut written: u64 = 0;
            let mut last_ping: u64 = 0;
            loop {
                if cancel.load(Ordering::Relaxed) {
                    bail!("Cancelled");
                }
                let n = entry.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])?;
                hasher.update(&buf[..n]);
                written += n as u64;
                unpacked_so_far += n as u64;
                if unpacked_so_far.saturating_sub(last_ping) >= 8 * 1024 * 1024 {
                    last_ping = unpacked_so_far;
                    let pct = ((unpacked_so_far as f64 / total_unpacked.max(1) as f64) * 100.0)
                        .clamp(0.0, 99.0);
                    on_progress(Progress {
                        stage: "extracting",
                        message: format!("Unpacking & verifying subtitle model ({pct:.0}%)..."),
                        fraction: 0.68 + (pct as f32 / 100.0) * 0.30,
                    });
                }
            }
            out.flush()?;
            out.into_inner()
                .map_err(|e| anyhow!("Flushing {name} failed: {e}"))?
                .sync_all()?;
            ensure!(
                written == expected_size,
                "Subtitle model file {name} had unexpected size"
            );
            let actual_hash = format!("{:x}", hasher.finalize());
            ensure!(
                actual_hash == expected_hash,
                "Subtitle model checksum verification failed for {name}"
            );
        }
    }

    let _ = fs::remove_file(&archive_path);
    ensure!(
        quick_model_check(stage.path()),
        "Subtitle model archive was missing required files"
    );

    for (name, _, _) in MODEL_FILES {
        winutil::replace_file_atomic(&stage.path().join(name), &dest.join(name))?;
    }

    on_progress(Progress {
        stage: "extracting",
        message: "Subtitle AI model ready.".into(),
        fraction: 1.0,
    });

    Ok(dest)
}

/// Extract mono 16 kHz float PCM from `src` for a source time range `[start, end]`,
/// streaming raw `s16le` directly from FFmpeg stdout (no temp WAV file I/O, compatible
/// with Clip it!'s slim FFmpeg build), anchored identically to `edit.rs`'s video timeline origin.
fn extract_audio_16k(
    src: &Path,
    start: f64,
    end: f64,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<f32>> {
    let ffmpeg = edit::ffmpeg_path().context(edit::MISSING_FFMPEG)?;
    extract_audio_16k_with_ffmpeg(&ffmpeg, src, start, end, cancel)
}

fn extract_audio_16k_with_ffmpeg(
    ffmpeg: &Path,
    src: &Path,
    start: f64,
    end: f64,
    cancel: &Arc<AtomicBool>,
) -> Result<Vec<f32>> {
    let dur = (end - start).max(0.05);
    let audio_only = edit::is_audio(src);
    let af = if audio_only {
        format!("atrim=start=0:end={dur:.6},asetpts=PTS-STARTPTS")
    } else {
        format!("aresample=async=1:first_pts=0,atrim=start=0:end={dur:.6},asetpts=PTS-STARTPTS")
    };

    let mut cmd = Command::new(ffmpeg);
    cmd.creation_flags(0x08000000)
        .args(["-nostdin", "-hide_banner", "-nostats", "-loglevel", "error"])
        .args(["-protocol_whitelist", "file,pipe"])
        .args(["-ss", &format!("{:.6}", start.max(0.0))])
        .arg("-i")
        .arg(src)
        .args([
            "-map",
            "0:a:0",
            "-vn",
            "-af",
            &af,
            "-ac",
            "1",
            "-ar",
            "16000",
            "-f",
            "s16le",
            "-c:a",
            "pcm_s16le",
            "pipe:1",
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());

    let mut child = cmd.spawn().context("extracting clip audio for subtitles")?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let est_samples = ((dur + 0.5) * MODEL_SR as f64).clamp(1024.0, 16_000.0 * 7200.0) as usize;

    let stdout_reader = std::thread::spawn(move || -> Vec<f32> {
        let mut samples = Vec::with_capacity(est_samples);
        let Some(ref mut pipe) = stdout_pipe else {
            return samples;
        };
        let mut buf = vec![0u8; 64 * 1024];
        let mut rem: Option<u8> = None;
        while let Ok(n) = pipe.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut slice = &buf[..n];
            if let Some(prev) = rem.take() {
                let s = i16::from_le_bytes([prev, slice[0]]);
                samples.push(s as f32 / 32768.0);
                slice = &slice[1..];
            }
            let chunks = slice.chunks_exact(2);
            let leftover = chunks.remainder();
            for c in chunks {
                let s = i16::from_le_bytes([c[0], c[1]]);
                samples.push(s as f32 / 32768.0);
            }
            if let Some(&b) = leftover.first() {
                rem = Some(b);
            }
        }
        samples
    });

    let stderr_reader = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(ref mut pipe) = stderr_pipe {
            let _ = pipe.read_to_string(&mut s);
        }
        s
    });

    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout_reader.join();
            let _ = stderr_reader.join();
            bail!("Cancelled");
        }
        if let Some(st) = child.try_wait()? {
            break st;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let samples = stdout_reader.join().unwrap_or_default();
    let err = stderr_reader.join().unwrap_or_default();

    if !status.success() {
        let lower = err.to_ascii_lowercase();
        if lower.contains("does not contain any stream")
            || lower.contains("matches no streams")
            || lower.contains("stream map '0:a:0'")
        {
            return Ok(Vec::new());
        }
        bail!("Could not read audio from this clip: {}", err.trim());
    }
    Ok(samples)
}

/// Detect active non-silent regions so long dead-air spans in gaming clips skip the 0.6B encoder
/// while preserving exact source timestamps and generous 0.45s context padding around every utterance.
pub fn find_speech_regions(samples: &[f32], sr: usize) -> Vec<(usize, usize)> {
    let total = samples.len();
    if total == 0 || sr == 0 {
        return Vec::new();
    }

    let win = (sr / 20).max(1); // 50 ms RMS window
    let hop = (sr / 40).max(1); // 25 ms hop
    if total <= win {
        let rms = (samples
            .iter()
            .map(|&s| (s as f64) * (s as f64))
            .sum::<f64>()
            / total as f64)
            .sqrt();
        return if rms >= 0.0015 {
            vec![(0, total)]
        } else {
            Vec::new()
        };
    }

    let mut frame_rms = Vec::with_capacity((total - win) / hop + 2);
    let mut pos = 0usize;
    let mut max_rms = 0.0f64;
    while pos + win <= total {
        let energy: f64 = samples[pos..pos + win]
            .iter()
            .map(|&s| (s as f64) * (s as f64))
            .sum();
        let rms = (energy / win as f64).sqrt();
        if rms > max_rms {
            max_rms = rms;
        }
        frame_rms.push(rms);
        pos += hop;
    }

    // Completely silent clip: skip loading the 650 MB model altogether.
    if max_rms < 0.0015 {
        return Vec::new();
    }

    // Conservative silence threshold: 15th-percentile noise floor * 2.5, bounded to [0.0022, 0.006].
    // Never cuts quiet whispers or continuous game audio; only trims genuinely silent dead air.
    let mut sorted = frame_rms.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p15 = sorted[sorted.len() * 15 / 100];
    let thresh = (p15 * 2.5).clamp(0.0022, 0.006);

    let pad_samples = (sr as f64 * 0.45) as usize;
    let min_gap_samples = (sr as f64 * 2.5) as usize;

    let mut regions: Vec<(usize, usize)> = Vec::new();
    let mut in_active = false;
    let mut act_start = 0usize;
    for (fi, &rms) in frame_rms.iter().enumerate() {
        let sample_pos = fi * hop;
        if rms >= thresh {
            if !in_active {
                in_active = true;
                act_start = sample_pos;
            }
        } else if in_active {
            in_active = false;
            let lo = act_start.saturating_sub(pad_samples);
            let hi = (sample_pos + win + pad_samples).min(total);
            regions.push((lo, hi));
        }
    }
    if in_active {
        let lo = act_start.saturating_sub(pad_samples);
        regions.push((lo, total));
    }

    if regions.is_empty() {
        return Vec::new();
    }

    // Merge adjacent active regions separated by less than 2.5s so sentence context stays intact.
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(regions.len());
    for (lo, hi) in regions {
        if let Some(last) = merged.last_mut() {
            if lo <= last.1.saturating_add(min_gap_samples) {
                last.1 = last.1.max(hi);
                continue;
            }
        }
        merged.push((lo, hi));
    }

    // Split any long continuous region (>50s) on quiet pause boundaries.
    let mut chunks = Vec::new();
    for (lo, hi) in merged {
        for (sub_lo, sub_hi) in split_chunks_on_pauses(&samples[lo..hi], sr) {
            chunks.push((lo + sub_lo, lo + sub_hi));
        }
    }
    chunks
}

/// Pad ultra-short slices to >= 0.5s and gently lift very quiet mic recordings
/// without touching normal-volume audio.
fn prepare_chunk_audio<'a>(slice: &'a [f32], min_samples: usize) -> Cow<'a, [f32]> {
    let peak = slice.iter().fold(0.0f32, |acc, &s| acc.max(s.abs()));
    let needs_gain = peak > 0.0015 && peak < 0.20;
    let needs_pad = slice.len() < min_samples;
    if !needs_gain && !needs_pad {
        return Cow::Borrowed(slice);
    }
    let gain = if needs_gain {
        (0.45 / peak).min(12.0)
    } else {
        1.0
    };
    let mut out = Vec::with_capacity(slice.len().max(min_samples));
    if needs_gain {
        out.extend(slice.iter().map(|&s| (s * gain).clamp(-0.98, 0.98)));
    } else {
        out.extend_from_slice(slice);
    }
    if out.len() < min_samples {
        out.resize(min_samples, 0.0);
    }
    Cow::Owned(out)
}

/// Find quiet pause boundaries around every ~42s so long recordings never slice through a word.
pub fn split_chunks_on_pauses(samples: &[f32], sr: usize) -> Vec<(usize, usize)> {
    let total = samples.len();
    if total == 0 {
        return Vec::new();
    }
    let single_limit = (SINGLE_PASS_LIMIT_S * sr as f64) as usize;
    if total <= single_limit {
        return vec![(0, total)];
    }

    let target_step = (CHUNK_TARGET_S * sr as f64) as usize;
    let search_half = (CHUNK_SEARCH_S * sr as f64) as usize;
    let win = (0.12 * sr as f64) as usize; // 120 ms RMS window
    let hop = (0.04 * sr as f64) as usize; // 40 ms hop

    let mut out = Vec::new();
    let mut start = 0usize;
    while start < total {
        if total - start <= single_limit {
            out.push((start, total));
            break;
        }
        let target = start + target_step;
        let lo = target.saturating_sub(search_half).max(start + sr * 10);
        let hi = (target + search_half).min(total.saturating_sub(sr * 5));
        let mut best_pos = target.min(total);
        let mut best_energy = f64::INFINITY;
        let mut pos = lo;
        while pos + win <= hi {
            let energy: f64 = samples[pos..pos + win]
                .iter()
                .map(|&s| (s as f64) * (s as f64))
                .sum();
            if energy < best_energy {
                best_energy = energy;
                best_pos = pos + win / 2;
            }
            pos += hop;
        }
        out.push((start, best_pos));
        start = best_pos;
    }
    out
}

fn should_attach_to_prev_word(clean: &str) -> bool {
    // Standalone trailing punctuation emitted with a SentencePiece space prefix.
    if clean.chars().all(|c| {
        matches!(
            c,
            '.' | ',' | '!' | '?' | ';' | ':' | '\u{2026}' | ')' | ']' | '\u{201d}' | '\u{2019}'
        )
    }) {
        return true;
    }
    // Contraction suffixes occasionally split off with a leading space.
    let lower = clean.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "'s" | "'t"
            | "'re"
            | "'m"
            | "'ve"
            | "'ll"
            | "'d"
            | "n't"
            | "\u{2019}s"
            | "\u{2019}t"
            | "\u{2019}re"
            | "\u{2019}m"
            | "\u{2019}ve"
            | "\u{2019}ll"
            | "\u{2019}d"
            | "n\u{2019}t"
    )
}

fn is_special_token(clean: &str) -> bool {
    matches!(clean, "<unk>" | "<blk>" | "<pad>" | "<s>" | "</s>")
}

/// Merge SentencePiece BPE tokens into clean timed words with capped trailing silence.
pub fn tokens_to_words(tr: &OfflineTranscription, offset_s: f64) -> Vec<SubtitleWord> {
    let mut words: Vec<SubtitleWord> = Vec::new();
    let safe_offset = if offset_s.is_finite() {
        offset_s.max(0.0)
    } else {
        0.0
    };
    for (i, tok) in tr.tokens.iter().enumerate() {
        let raw_ts = tr.timestamps.get(i).copied().unwrap_or(0.0) as f64;
        if !raw_ts.is_finite() {
            continue;
        }
        let ts = (raw_ts.max(0.0) + safe_offset).max(0.0);
        let raw_dur = tr.durations.get(i).copied().unwrap_or(0.08) as f64;
        let clean = tok.trim_start_matches([' ', '\u{2581}']);
        if clean.is_empty() || is_special_token(clean) {
            continue;
        }
        let attach_prev = !words.is_empty() && should_attach_to_prev_word(clean);
        let is_start = !attach_prev
            && (tok.starts_with(' ') || tok.starts_with('\u{2581}') || words.is_empty());
        // Parakeet TDT sometimes folds the silence gap after a word into its token duration.
        let tok_dur = if raw_dur.is_finite() {
            raw_dur.clamp(0.04, 0.35)
        } else {
            0.08
        };
        if is_start {
            words.push(SubtitleWord {
                text: clean.to_string(),
                start: ts,
                end: (ts + tok_dur).max(ts + 0.04),
            });
        } else if let Some(last) = words.last_mut() {
            last.text.push_str(clean);
            last.end = last.end.max(ts + tok_dur);
        }
    }

    // Ensure non-decreasing start times even if the decoder emitted an out-of-order token.
    for i in 1..words.len() {
        if words[i].start < words[i - 1].start {
            words[i].start = words[i - 1].start;
        }
    }

    // Cap each word's natural duration and gently bridge tiny intra-phrase gaps.
    let len = words.len();
    for i in 0..len {
        let char_count = words[i].text.chars().count().max(1) as f64;
        let max_natural = (0.085 * char_count + 0.14).clamp(0.22, 0.78);
        let capped_end =
            (words[i].start + max_natural).min(words[i].end.max(words[i].start + 0.12));
        words[i].end = capped_end.max(words[i].start + 0.08);
    }
    for i in 0..len.saturating_sub(1) {
        let next_start = words[i + 1].start;
        if words[i].end > next_start {
            words[i].end = next_start.max(words[i].start + 0.02);
        } else {
            let gap = next_start - words[i].end;
            if gap > 0.0 && gap <= 0.32 && (next_start - words[i].start) <= 0.85 {
                words[i].end = next_start;
            }
        }
    }

    // Round cleanly to milliseconds and keep word spans strictly non-overlapping.
    for w in &mut words {
        w.start = (w.start * 1000.0).round() / 1000.0;
        w.end = (w.end * 1000.0).round() / 1000.0;
        if w.end <= w.start {
            w.end = ((w.start + 0.04) * 1000.0).round() / 1000.0;
        }
    }
    for i in 0..len.saturating_sub(1) {
        if words[i].end > words[i + 1].start {
            if words[i + 1].start > words[i].start {
                words[i].end = words[i + 1].start;
            } else {
                words[i + 1].start = words[i].end;
                if words[i + 1].end <= words[i + 1].start {
                    words[i + 1].end = ((words[i + 1].start + 0.04) * 1000.0).round() / 1000.0;
                }
            }
        }
    }
    words
}

/// Group timed words into punchy, balanced 3-to-5 word TikTok/Shorts cues (no lonely orphans).
pub fn group_words_into_cues(words: Vec<SubtitleWord>) -> Vec<SubtitleCue> {
    if words.is_empty() {
        return Vec::new();
    }

    // Step 1: Split into natural spoken phrases on pauses (>0.55s) or sentence punctuation.
    let mut phrases: Vec<Vec<SubtitleWord>> = Vec::new();
    let mut current: Vec<SubtitleWord> = Vec::new();
    for w in words {
        if let Some(prev) = current.last() {
            let gap = w.start - prev.end;
            let trimmed_prev = prev
                .text
                .trim_end_matches(['"', '\'', '\u{201d}', '\u{2019}', ')', ']']);
            let ends_sentence = trimmed_prev.ends_with(['.', '!', '?']);
            if gap > 0.55 || ends_sentence {
                phrases.push(std::mem::take(&mut current));
            }
        }
        current.push(w);
    }
    if !current.is_empty() {
        phrases.push(current);
    }

    // Step 2: Balance each phrase into clean 3-5 word chunks (~26 chars max, ~2.4s max).
    let mut cues: Vec<SubtitleCue> = Vec::new();
    for phrase in phrases {
        let n = phrase.len();
        let total_chars: usize =
            phrase.iter().map(|w| w.text.chars().count()).sum::<usize>() + n.saturating_sub(1);
        let total_dur = phrase.last().unwrap().end - phrase.first().unwrap().start;

        if n <= 5 && total_chars <= 28 && total_dur <= 2.6 {
            cues.push(make_cue(phrase));
            continue;
        }

        // Choose balanced bucket count so we never leave a single-word orphan.
        let by_words = n.div_ceil(4);
        let by_chars = total_chars.div_ceil(24);
        let by_dur = (total_dur / 2.2).ceil().max(1.0) as usize;
        let buckets = by_words.max(by_chars).max(by_dur).min(n);

        let mut idx = 0usize;
        for b in 0..buckets {
            let rem_words = n - idx;
            let rem_buckets = buckets - b;
            let take = rem_words.div_ceil(rem_buckets);
            if take == 0 {
                break;
            }
            let slice = phrase[idx..idx + take].to_vec();
            idx += take;
            cues.push(make_cue(slice));
        }
    }

    // Ensure strictly non-overlapping cue ranges and clean rounding.
    for i in 0..cues.len().saturating_sub(1) {
        if cues[i].end > cues[i + 1].start {
            cues[i].end = cues[i + 1].start.max(cues[i].start + 0.05);
        }
    }
    cues
}

fn make_cue(words: Vec<SubtitleWord>) -> SubtitleCue {
    let start = words.first().map(|w| w.start).unwrap_or(0.0);
    let end = words
        .last()
        .map(|w| w.end.max(start + 0.20))
        .unwrap_or(start + 0.20);
    SubtitleCue {
        start: (start * 1000.0).round() / 1000.0,
        end: (end * 1000.0).round() / 1000.0,
        words,
    }
}

/// Generate subtitles for the kept `[start, end]` ranges of `src` (stored in source clip time)
/// using the default Parakeet Ultra engine.
pub fn generate_for_ranges(
    src: &Path,
    ranges: &[[f64; 2]],
    cancel: &std::sync::Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<Vec<SubtitleCue>> {
    generate_for_ranges_with_engine(src, ranges, SubtitleEngine::Parakeet, cancel, on_progress)
}

fn tinyasr_words_to_subtitle_words(
    words: &[tinyasr::Word],
    offset_s: f64,
    out: &mut Vec<SubtitleWord>,
) {
    for w in words {
        let text = w.text.trim();
        if text.is_empty() {
            continue;
        }
        let start = ((offset_s + f64::from(w.start.max(0.0))) * 1000.0).round() / 1000.0;
        let end = ((offset_s + f64::from(w.end.max(w.start))) * 1000.0).round() / 1000.0;
        let end = end.max(((start + 0.04) * 1000.0).round() / 1000.0);
        if w.join {
            if let Some(prev) = out.last_mut() {
                prev.text.push_str(text);
                prev.end = prev.end.max(end);
                continue;
            }
        }
        out.push(SubtitleWord {
            text: text.to_owned(),
            start,
            end,
        });
    }
}

const COHERE_VAD_CHUNK: usize = 512; // 32 ms at 16 kHz (Silero VAD frame size)

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SpeechUtterance {
    /// Tight active speech start in samples (where words actually begin).
    speech_lo: usize,
    /// Tight active speech end in samples (where words actually finish).
    speech_hi: usize,
    /// Slightly padded start in samples fed to the recognizer for clean word onsets.
    pad_lo: usize,
    /// Slightly padded end in samples fed to the recognizer for clean word endings.
    pad_hi: usize,
}

/// Load Silero VAD ONNX bytes for speech segmentation across Parakeet and Cohere Nano.
/// Reuses an existing downloaded copy from any installed subtitle model if available;
/// otherwise downloads the tiny (~1.9 MB) verified `silero_vad.onnx.gz` once into `target_dir`.
fn ensure_silero_vad_bytes(
    target_dir: &Path,
    cancel: &Arc<AtomicBool>,
) -> Result<Option<Vec<u8>>> {
    for candidate in [
        target_dir.join(TINYASR_VAD_FILE),
        downloaded_tinyasr_dir().join(TINYASR_VAD_FILE),
        downloaded_cohere_nano_dir().join(TINYASR_VAD_FILE),
        downloaded_model_dir().join(TINYASR_VAD_FILE),
        version::resource("models/tinyasr-en").join(TINYASR_VAD_FILE),
    ] {
        if fs::metadata(&candidate)
            .map(|m| m.is_file() && m.len() > 100_000)
            .unwrap_or(false)
        {
            if let Ok(bytes) = fs::read(&candidate) {
                return Ok(Some(bytes));
            }
        }
    }

    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled");
    }

    let Some(&(url, out_name, expected_size, expected_sha)) = TINYASR_FILES
        .iter()
        .find(|&&(_, name, _, _)| name == TINYASR_VAD_FILE)
    else {
        return Ok(None);
    };

    let fetch = (|| -> Result<Vec<u8>> {
        fs::create_dir_all(target_dir)?;
        let stage = tempfile::tempdir_in(target_dir)?;
        let gz_path = stage.path().join(format!("{out_name}.gz"));
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(45))
            .build()?;
        let resp = client
            .get(url)
            .header("User-Agent", "ClipIt")
            .send()?
            .error_for_status()?;
        let mut reader = CancelProgressReader {
            inner: resp.take(expected_size.saturating_add(1 << 20)),
            cancel: Arc::clone(cancel),
            read_bytes: 0,
            total_bytes: expected_size,
            last_report: 0,
            on_progress: |_, _| {},
        };
        let mut hasher = Sha256::new();
        let mut out = BufWriter::new(fs::File::create(&gz_path)?);
        let mut buf = [0u8; 32 * 1024];
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        out.flush()?;
        drop(out);

        let actual_size = fs::metadata(&gz_path)?.len();
        ensure!(actual_size == expected_size, "VAD size mismatch");
        let actual_sha = format!("{:x}", hasher.finalize());
        ensure!(actual_sha == expected_sha, "VAD checksum mismatch");

        let unpacked_path = stage.path().join(out_name);
        let gz_file = BufReader::new(fs::File::open(&gz_path)?);
        let mut decoder = flate2::read::GzDecoder::new(gz_file);
        let mut unpacked_out = BufWriter::new(fs::File::create(&unpacked_path)?);
        std::io::copy(&mut decoder, &mut unpacked_out)?;
        unpacked_out.flush()?;
        drop(unpacked_out);

        let bytes = fs::read(&unpacked_path)?;
        let dst = target_dir.join(out_name);
        let _ = winutil::replace_file_atomic(&unpacked_path, &dst);
        Ok(bytes)
    })();

    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled");
    }
    match fetch {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) => {
            log::warn!("Silero VAD unavailable ({e}); using fallback segmentation");
            Ok(None)
        }
    }
}

/// Group per-frame (32 ms) Silero speech probabilities into 5-18s Parakeet chunks,
/// skipping multi-second non-speech game audio (gunshots, footsteps, music) while keeping
/// full sentence context and generous 0.35s edge padding for peak Parakeet accuracy.
fn parakeet_chunks_from_probs(
    probs: &[f32],
    total_samples: usize,
    start_thresh: f32,
    keep_thresh: f32,
) -> Vec<(usize, usize)> {
    if probs.is_empty() || total_samples == 0 {
        return Vec::new();
    }
    const MIN_SILENCE_FRAMES: usize = 38; // ~1.22 s non-speech gap splits chunks
    const MIN_SPEECH_FRAMES: usize = 3; // ~96 ms minimum voice burst
    const PAD_FRAMES: usize = 11; // ~352 ms context margin around speech
    const MAX_CHUNK_FRAMES: usize = 560; // ~17.92 s (stays within Parakeet's 18 s batch limit)
    const SPLIT_MIN_FRAMES: usize = 375; // ~12.0 s earliest dip split

    let mut raw: Vec<(usize, usize)> = Vec::new();
    let mut in_speech = false;
    let mut seg_start = 0usize;
    let mut last_active = 0usize;
    let mut sil_run = 0usize;

    for (fi, &p) in probs.iter().enumerate() {
        if !in_speech {
            if p >= start_thresh {
                in_speech = true;
                seg_start = fi;
                last_active = fi;
                sil_run = 0;
            }
        } else if p >= keep_thresh {
            last_active = fi;
            sil_run = 0;
        } else {
            sil_run += 1;
            if sil_run >= MIN_SILENCE_FRAMES {
                let end = (last_active + 1).min(probs.len());
                if end.saturating_sub(seg_start) >= MIN_SPEECH_FRAMES {
                    raw.push((seg_start, end));
                }
                in_speech = false;
                sil_run = 0;
            }
        }
    }
    if in_speech {
        let end = (last_active + 1).min(probs.len());
        if end.saturating_sub(seg_start) >= MIN_SPEECH_FRAMES {
            raw.push((seg_start, end));
        }
    }
    if raw.is_empty() {
        return Vec::new();
    }

    // Add 0.35s context padding and merge any spans that touch or overlap so Parakeet
    // never decodes the same word twice across adjacent chunks.
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(raw.len());
    for (lo, hi) in raw {
        let p_lo = lo.saturating_sub(PAD_FRAMES);
        let p_hi = (hi + PAD_FRAMES).min(probs.len());
        if let Some(last) = merged.last_mut() {
            if p_lo <= last.1 {
                last.1 = last.1.max(p_hi);
                continue;
            }
        }
        merged.push((p_lo, p_hi));
    }

    // Split any long continuous speech stretch (>18 s) at the quietest 3-frame dip so
    // Parakeet's 4-way parallel batching stays engaged on long clips.
    let mut out = Vec::with_capacity(merged.len());
    for (mut lo, hi) in merged {
        while hi.saturating_sub(lo) > MAX_CHUNK_FRAMES {
            let search_lo = (lo + SPLIT_MIN_FRAMES).min(hi.saturating_sub(24));
            let search_hi = (lo + MAX_CHUNK_FRAMES).min(hi.saturating_sub(24));
            if search_hi <= search_lo {
                break;
            }
            let mut best_f = (search_lo + search_hi) / 2;
            let mut best_score = f32::INFINITY;
            for f in search_lo..=search_hi {
                let prev = probs[f.saturating_sub(1)];
                let cur = probs[f];
                let next = probs[(f + 1).min(probs.len() - 1)];
                let score = (prev + cur + next) / 3.0;
                if score < best_score {
                    best_score = score;
                    best_f = f;
                }
            }
            if best_f <= lo + MIN_SPEECH_FRAMES {
                break;
            }
            let s_lo = (lo * COHERE_VAD_CHUNK).min(total_samples);
            let s_hi = (best_f * COHERE_VAD_CHUNK).min(total_samples);
            if s_hi > s_lo {
                out.push((s_lo, s_hi));
            }
            lo = best_f;
        }
        let s_lo = (lo * COHERE_VAD_CHUNK).min(total_samples);
        let s_hi = (hi * COHERE_VAD_CHUNK).min(total_samples);
        if s_hi > s_lo {
            out.push((s_lo, s_hi));
        }
    }
    out
}

/// High-pass speech-band (~320 Hz+) RMS per 512-sample (32 ms) frame so low game rumbles
/// and desk bumps don't skew speech energy weighting.
fn compute_speech_band_rms(samples: &[f32], frame_len: usize) -> Vec<f32> {
    if samples.is_empty() || frame_len == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(samples.len().div_ceil(frame_len));
    let mut prev_x = 0.0f32;
    let mut prev_y = 0.0f32;
    let alpha = 0.88f32;
    for chunk in samples.chunks(frame_len) {
        if chunk.len() < 64 && !out.is_empty() {
            break;
        }
        let mut sum_sq = 0.0f64;
        for &x in chunk {
            let y = alpha * (prev_y + x - prev_x);
            prev_x = x;
            prev_y = y;
            sum_sq += (y as f64) * (y as f64);
        }
        out.push((sum_sq / chunk.len() as f64).sqrt() as f32);
    }
    out
}

fn compute_silero_probs(vad: &tinyasr::Vad, samples: &[f32]) -> Vec<f32> {
    if samples.is_empty() {
        return Vec::new();
    }
    let mut st = tinyasr::VadState::new();
    let mut probs = Vec::with_capacity(samples.len().div_ceil(COHERE_VAD_CHUNK));
    for chunk in samples.chunks(COHERE_VAD_CHUNK) {
        if chunk.len() == COHERE_VAD_CHUNK {
            probs.push(vad.chunk(&mut st, chunk));
        } else if chunk.len() >= 64 || probs.is_empty() {
            let mut padded = [0.0f32; COHERE_VAD_CHUNK];
            padded[..chunk.len()].copy_from_slice(chunk);
            probs.push(vad.chunk(&mut st, &padded));
        }
    }
    probs
}

/// Segment per-frame (32 ms) speech probabilities into tight natural utterances,
/// splitting on brief pauses (~0.28s) and capping long continuous runs (~7s) on dips
/// so encoder-decoder models without token timestamps stay tightly synced to speech.
fn segment_utterances_from_probs(
    probs: &[f32],
    total_samples: usize,
    start_thresh: f32,
    keep_thresh: f32,
) -> Vec<SpeechUtterance> {
    if probs.is_empty() || total_samples == 0 {
        return Vec::new();
    }
    const MIN_SILENCE_FRAMES: usize = 9; // ~288 ms pause closes an utterance
    const MIN_SPEECH_FRAMES: usize = 3; // ~96 ms minimum utterance
    const MAX_UTT_FRAMES: usize = 220; // ~7.04 s soft max before splitting at a dip
    const SPLIT_MIN_FRAMES: usize = 125; // ~4.0 s earliest dip split
    const SPLIT_MAX_FRAMES: usize = 235; // ~7.52 s latest dip split
    const EDGE_PAD_SAMPLES: usize = (MODEL_SR as usize) * 12 / 100; // 120 ms acoustic margin

    let mut raw: Vec<(usize, usize)> = Vec::new();
    let mut in_speech = false;
    let mut seg_start = 0usize;
    let mut last_active = 0usize;
    let mut sil_run = 0usize;

    for (fi, &p) in probs.iter().enumerate() {
        if !in_speech {
            if p >= start_thresh {
                in_speech = true;
                seg_start = fi.saturating_sub(1);
                last_active = fi;
                sil_run = 0;
            }
        } else if p >= keep_thresh {
            last_active = fi;
            sil_run = 0;
        } else {
            sil_run += 1;
            if sil_run >= MIN_SILENCE_FRAMES {
                let end = (last_active + 2).min(probs.len());
                if end.saturating_sub(seg_start) >= MIN_SPEECH_FRAMES {
                    raw.push((seg_start, end));
                }
                in_speech = false;
                sil_run = 0;
            }
        }
    }
    if in_speech {
        let end = (last_active + 2).min(probs.len());
        if end.saturating_sub(seg_start) >= MIN_SPEECH_FRAMES {
            raw.push((seg_start, end));
        }
    }

    // Split overly long continuous monologues at the quietest 3-frame dip.
    let mut split_frames: Vec<(usize, usize)> = Vec::with_capacity(raw.len());
    for (mut lo, hi) in raw {
        while hi.saturating_sub(lo) > MAX_UTT_FRAMES {
            let search_lo = (lo + SPLIT_MIN_FRAMES).min(hi.saturating_sub(20));
            let search_hi = (lo + SPLIT_MAX_FRAMES).min(hi.saturating_sub(20));
            if search_hi <= search_lo {
                break;
            }
            let mut best_f = (search_lo + search_hi) / 2;
            let mut best_score = f32::INFINITY;
            for f in search_lo..=search_hi {
                let prev = probs[f.saturating_sub(1)];
                let cur = probs[f];
                let next = probs[(f + 1).min(probs.len() - 1)];
                let score = (prev + cur + next) / 3.0;
                if score < best_score {
                    best_score = score;
                    best_f = f;
                }
            }
            if best_f <= lo + MIN_SPEECH_FRAMES {
                break;
            }
            split_frames.push((lo, best_f));
            lo = best_f;
        }
        if hi.saturating_sub(lo) >= MIN_SPEECH_FRAMES {
            split_frames.push((lo, hi));
        }
    }

    // Convert frame ranges into sample bounds + non-overlapping acoustic padding.
    let n = split_frames.len();
    let mut out = Vec::with_capacity(n);
    for (i, &(f_lo, f_hi)) in split_frames.iter().enumerate() {
        let speech_lo = (f_lo * COHERE_VAD_CHUNK).min(total_samples);
        let speech_hi = (f_hi * COHERE_VAD_CHUNK).min(total_samples);
        if speech_hi <= speech_lo {
            continue;
        }
        let prev_hi = if i > 0 {
            (split_frames[i - 1].1 * COHERE_VAD_CHUNK).min(total_samples)
        } else {
            0
        };
        let next_lo = if i + 1 < n {
            (split_frames[i + 1].0 * COHERE_VAD_CHUNK).min(total_samples)
        } else {
            total_samples
        };
        let min_pad_lo = if i > 0 {
            prev_hi + (speech_lo.saturating_sub(prev_hi)) / 2
        } else {
            0
        };
        let max_pad_hi = if i + 1 < n {
            speech_hi + (next_lo.saturating_sub(speech_hi)) / 2
        } else {
            total_samples
        };
        let pad_lo = speech_lo.saturating_sub(EDGE_PAD_SAMPLES).max(min_pad_lo);
        let pad_hi = (speech_hi + EDGE_PAD_SAMPLES).min(max_pad_hi);
        out.push(SpeechUtterance {
            speech_lo,
            speech_hi,
            pad_lo,
            pad_hi,
        });
    }
    out
}

/// Offline fallback utterance segmenter using speech-band RMS when Silero VAD isn't available.
fn segment_utterances_energy(rms_frames: &[f32], total_samples: usize) -> (Vec<SpeechUtterance>, Vec<f32>) {
    if rms_frames.is_empty() || total_samples == 0 {
        return (Vec::new(), Vec::new());
    }
    let max_rms = rms_frames.iter().copied().fold(0.0f32, f32::max);
    if max_rms < 0.002 {
        return (Vec::new(), Vec::new());
    }
    let mut sorted = rms_frames.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p20 = sorted[sorted.len() * 20 / 100];
    let p90 = sorted[sorted.len() * 90 / 100].max(max_rms * 0.35);
    let floor = p20 * 1.6;
    let span = (p90 - floor).max(0.012);
    let pseudo_probs: Vec<f32> = rms_frames
        .iter()
        .map(|&r| ((r - floor) / span).clamp(0.0, 1.0))
        .collect();
    let utts = segment_utterances_from_probs(&pseudo_probs, total_samples, 0.38, 0.20);
    (utts, pseudo_probs)
}

fn build_frame_activity_weights(probs: &[f32], rms_frames: &[f32]) -> Vec<f32> {
    let n = probs.len().min(rms_frames.len());
    if n == 0 {
        return probs.to_vec();
    }
    let mut sorted = rms_frames[..n].to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p95 = sorted[(n * 95 / 100).min(n - 1)].max(0.01);
    let mut weights = Vec::with_capacity(n);
    for i in 0..n {
        let p = probs[i].clamp(0.0, 1.0);
        let norm_rms = (rms_frames[i] / p95).clamp(0.0, 1.0);
        // Brief breaths/pauses inside an utterance get very low weight so words wait
        // across silence instead of drifting uniformly through it.
        let w = if p < 0.20 {
            0.03
        } else {
            (0.30 + 0.70 * p) * (0.35 + 0.65 * norm_rms)
        };
        weights.push(w.max(0.02));
    }
    weights
}

fn word_spoken_and_pause_weight(word: &str, is_last: bool) -> (f64, f64) {
    let alnum = word.chars().filter(|c| c.is_alphanumeric()).count();
    let spoken = (alnum as f64).max(1.5) + 0.55;
    if is_last {
        return (spoken, 0.0);
    }
    let trimmed = word.trim_end_matches(['"', '\'', '\u{201d}', '\u{2019}', ')', ']']);
    let pause = if trimmed.ends_with(['.', '!', '?', '\u{2026}']) {
        1.8
    } else if trimmed.ends_with([',', ';', ':']) {
        0.9
    } else {
        0.0
    };
    (spoken, pause)
}

fn invert_activity_cdf(cdf: &[f64], frac: f64, start_s: f64, frame_dur_s: f64) -> f64 {
    let total = *cdf.last().unwrap_or(&1.0);
    if cdf.len() < 2 || total <= 0.0 {
        return start_s;
    }
    let target = (frac.clamp(0.0, 1.0)) * total;
    let idx = match cdf.binary_search_by(|v| v.total_cmp(&target)) {
        Ok(i) => i,
        Err(i) => i.saturating_sub(1),
    };
    let i = idx.min(cdf.len() - 2);
    let lo = cdf[i];
    let hi = cdf[i + 1];
    let local = if hi > lo {
        ((target - lo) / (hi - lo)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    start_s + (i as f64 + local) * frame_dur_s
}

/// Distribute recognized words across an utterance's active `[speech_lo, speech_hi]` span
/// weighted by per-frame speech activity so words land on actual spoken syllables and wait
/// through brief internal pauses instead of smearing linearly across silence.
fn text_to_activity_weighted_words(
    text: &str,
    range_offset_s: f64,
    speech_lo: usize,
    speech_hi: usize,
    frame_weights: &[f32],
    sr: usize,
) -> Vec<SubtitleWord> {
    let words: Vec<&str> = text.split_whitespace().filter(|w| !w.is_empty()).collect();
    if words.is_empty() || sr == 0 || speech_hi <= speech_lo {
        return Vec::new();
    }
    let start_s = range_offset_s + speech_lo as f64 / sr as f64;
    let end_s = range_offset_s + speech_hi as f64 / sr as f64;
    let dur = (end_s - start_s).max(0.08);

    let f_lo = speech_lo / COHERE_VAD_CHUNK;
    let f_hi = speech_hi.div_ceil(COHERE_VAD_CHUNK).min(frame_weights.len());
    if f_hi <= f_lo {
        return text_to_proportional_words(text, start_s, dur);
    }

    let slice_w = &frame_weights[f_lo..f_hi];
    let mut cdf = Vec::with_capacity(slice_w.len() + 1);
    cdf.push(0.0f64);
    let mut acc = 0.0f64;
    for &w in slice_w {
        acc += (w as f64).max(0.02);
        cdf.push(acc);
    }
    if acc <= 0.0 {
        return text_to_proportional_words(text, start_s, dur);
    }

    let n = words.len();
    let mut weights = Vec::with_capacity(n);
    let mut total_w = 0.0f64;
    for (idx, w) in words.iter().enumerate() {
        let (spoken, pause) = word_spoken_and_pause_weight(w, idx + 1 == n);
        weights.push((spoken, pause));
        total_w += spoken + pause;
    }
    if total_w <= 0.0 {
        return text_to_proportional_words(text, start_s, dur);
    }

    let frame_dur_s = dur / slice_w.len() as f64;
    let mut out: Vec<SubtitleWord> = Vec::with_capacity(n);
    let mut cum = 0.0f64;
    for (idx, w) in words.iter().enumerate() {
        let (spoken, pause) = weights[idx];
        let t0 = invert_activity_cdf(&cdf, cum / total_w, start_s, frame_dur_s);
        let t1 = invert_activity_cdf(&cdf, (cum + spoken) / total_w, start_s, frame_dur_s);
        let mut s = (t0 * 1000.0).round() / 1000.0;
        let mut e = (t1 * 1000.0).round() / 1000.0;
        if let Some(prev) = out.last_mut() {
            if s < prev.end {
                s = prev.end;
            }
        }
        if e <= s {
            e = ((s + 0.04) * 1000.0).round() / 1000.0;
        }
        out.push(SubtitleWord {
            text: (*w).to_owned(),
            start: s,
            end: e,
        });
        cum += spoken + pause;
    }
    out
}

fn text_to_proportional_words(text: &str, offset_s: f64, duration_s: f64) -> Vec<SubtitleWord> {
    let words: Vec<&str> = text.split_whitespace().filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let dur = duration_s.max(0.08);
    let total_weight: f64 = words
        .iter()
        .map(|w| w.chars().count().max(1) as f64)
        .sum();
    let mut cursor = offset_s;
    let mut out = Vec::with_capacity(words.len());
    for (idx, w) in words.iter().enumerate() {
        let weight = w.chars().count().max(1) as f64;
        let slot = (dur * (weight / total_weight)).max(0.04);
        let start = (cursor * 1000.0).round() / 1000.0;
        let end = if idx + 1 == words.len() {
            ((offset_s + dur).max(start + 0.04) * 1000.0).round() / 1000.0
        } else {
            ((cursor + slot) * 1000.0).round() / 1000.0
        };
        out.push(SubtitleWord {
            text: (*w).to_owned(),
            start,
            end: end.max(start + 0.04),
        });
        cursor += slot;
    }
    out
}

/// Generate subtitles for the kept `[start, end]` ranges of `src` using the selected engine.
pub fn generate_for_ranges_with_engine(
    src: &Path,
    ranges: &[[f64; 2]],
    engine: SubtitleEngine,
    cancel: &std::sync::Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<Vec<SubtitleCue>> {
    ensure!(!ranges.is_empty(), "No clip range to transcribe");
    let model_path = ensure_engine(engine, cancel, on_progress)?;

    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled");
    }

    // Extract audio BEFORE loading the model so audio-less clips return instantly.
    on_progress(Progress {
        stage: "extracting_audio",
        message: "Reading clip audio...".into(),
        fraction: 0.04,
    });
    let mut work: Vec<(f64, Vec<f32>, Vec<(usize, usize)>)> = Vec::new();
    let mut total_chunks = 0usize;
    let mut had_audio = false;
    for &[r_start, r_end] in ranges {
        if r_end <= r_start + 0.01 {
            continue;
        }
        if cancel.load(Ordering::Relaxed) {
            bail!("Cancelled");
        }
        let samples = extract_audio_16k(src, r_start, r_end, cancel)?;
        if !samples.is_empty() {
            had_audio = true;
        }
        let chunks = find_speech_regions(&samples, MODEL_SR as usize);
        total_chunks += chunks.len();
        work.push((r_start, samples, chunks));
    }

    if total_chunks == 0 {
        on_progress(Progress {
            stage: "done",
            message: if had_audio {
                "No speech detected.".into()
            } else {
                "No audio track found.".into()
            },
            fraction: 1.0,
        });
        return Ok(Vec::new());
    }

    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled");
    }

    let threads = std::thread::available_parallelism()
        .map(|n| ((n.get() * 2) / 3).clamp(2, 8))
        .unwrap_or(4);

    let mut all_words: Vec<SubtitleWord> = Vec::new();

    match engine {
        SubtitleEngine::TinyAsr => {
            on_progress(Progress {
                stage: "loading",
                message: "Detecting spoken languages (TinyASR)...".into(),
                fraction: 0.08,
            });
            let vad_path = model_path.join(TINYASR_VAD_FILE);
            let vad_bytes = fs::read(&vad_path).context("reading TinyASR VAD model")?;
            let lid_bytes =
                fs::read(model_path.join(TINYASR_LID_FILE)).context("reading TinyLID model")?;
            let mut lid = tinyasr::lid::Model::from_bytes(&lid_bytes)
                .map_err(|e| anyhow!("loading TinyLID language detector: {e}"))?;
            lid.set_vad(&vad_bytes)
                .map_err(|e| anyhow!("attaching VAD to TinyLID: {e}"))?;
            lid.set_threads(threads);

            // Split each kept range into spoken segments and detect the language per segment,
            // so a single clip can switch between languages (e.g. English, Russian, Japanese).
            let mut planned: Vec<(f64, &[f32], String)> = Vec::new();
            let mut has_slavic = false;
            for (r_start, samples, _) in &work {
                if samples.is_empty() {
                    continue;
                }
                if cancel.load(Ordering::Relaxed) {
                    bail!("Cancelled");
                }
                let segs = lid
                    .speech_ranges(samples)
                    .filter(|r| !r.is_empty())
                    .unwrap_or_else(|| vec![(0, samples.len())]);
                for (s, e) in segs {
                    if cancel.load(Ordering::Relaxed) {
                        bail!("Cancelled");
                    }
                    let slice = &samples[s..e];
                    if slice.is_empty() {
                        continue;
                    }
                    let lang = lid
                        .detect(slice, TINYASR_CANDIDATES)
                        .map(|(l, _)| l)
                        .unwrap_or_else(|| "en".to_string());
                    if matches!(lang.as_str(), "ru" | "uk") {
                        has_slavic = true;
                    }
                    let seg_offset = *r_start + (s as f64 / MODEL_SR as f64);
                    planned.push((seg_offset, slice, lang));
                }
            }
            drop(lid);
            drop(lid_bytes);
            drop(vad_bytes);

            let total_samples: usize = planned.iter().map(|(_, s, _)| s.len()).sum();
            let mut done_samples = 0usize;
            // Only load the language packs actually heard in this clip.
            let mut loaded_packs: std::collections::HashMap<&'static str, tinyasr::Models> =
                std::collections::HashMap::new();

            for (seg_offset, slice, lang) in planned {
                if cancel.load(Ordering::Relaxed) {
                    bail!("Cancelled");
                }
                let (pack_file, lang_code) = tinyasr_pack_for_lang(&lang, has_slavic);
                if !loaded_packs.contains_key(pack_file) {
                    on_progress(Progress {
                        stage: "loading",
                        message: format!("Loading TinyASR ({lang_code})..."),
                        fraction: 0.10
                            + 0.85 * (done_samples as f32 / total_samples.max(1) as f32),
                    });
                    let mut models =
                        tinyasr::Models::load_file(model_path.join(pack_file), &vad_path)
                            .map_err(|e| anyhow!("loading TinyASR pack {pack_file}: {e}"))?;
                    models.set_threads(threads);
                    loaded_packs.insert(pack_file, models);
                }
                let models = loaded_packs
                    .get(pack_file)
                    .expect("TinyASR pack was just inserted");
                let mut tr = tinyasr::Transcription::new(models, lang_code, tinyasr::DEFAULT_BEAM)
                    .map_err(|e| anyhow!("starting TinyASR ({lang_code}) transcription: {e}"))?;
                let step = MODEL_SR as usize; // 1s slices for responsive cancel & progress
                for chunk in slice.chunks(step) {
                    if cancel.load(Ordering::Relaxed) {
                        bail!("Cancelled");
                    }
                    tr.push(chunk);
                    for piece in &mut tr {
                        tinyasr_words_to_subtitle_words(&piece, seg_offset, &mut all_words);
                    }
                    done_samples += chunk.len();
                    let frac = (done_samples as f32 / total_samples.max(1) as f32).clamp(0.0, 1.0);
                    on_progress(Progress {
                        stage: "transcribing",
                        message: "Generating subtitles (TinyASR)...".into(),
                        fraction: 0.12 + 0.85 * frac,
                    });
                }
                tr.finish();
                for piece in tr {
                    if cancel.load(Ordering::Relaxed) {
                        bail!("Cancelled");
                    }
                    tinyasr_words_to_subtitle_words(&piece, seg_offset, &mut all_words);
                }
            }
            drop(loaded_packs);
        }
        SubtitleEngine::CohereNano => {
            on_progress(Progress {
                stage: "loading",
                message: "Detecting speech segments (Cohere Nano)...".into(),
                fraction: 0.06,
            });

            // Cohere Transcribe 2 Nano is an encoder-decoder model that does not emit
            // per-token timestamps in sherpa-onnx. Segment speech tightly with Silero VAD
            // (falling back to speech-band energy offline) so words stay locked to real
            // vocal turns instead of drifting across silent or noisy game spans.
            let vad = ensure_silero_vad_bytes(&model_path, cancel)?
                .and_then(|bytes| tinyasr::Vad::from_onnx(&bytes).ok());

            let mut range_weights: Vec<Vec<f32>> = Vec::with_capacity(work.len());
            let mut flat_utterances: Vec<(usize, f64, SpeechUtterance)> = Vec::new();
            for (ri, (r_start, samples, _)) in work.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    bail!("Cancelled");
                }
                let rms_frames = compute_speech_band_rms(samples, COHERE_VAD_CHUNK);
                let (mut utts, weights) = if let Some(ref v) = vad {
                    let probs = compute_silero_probs(v, samples);
                    let mut u = segment_utterances_from_probs(&probs, samples.len(), 0.42, 0.25);
                    if u.is_empty() {
                        // Retry gently for very quiet whispers before giving up on a range.
                        u = segment_utterances_from_probs(&probs, samples.len(), 0.25, 0.14);
                    }
                    let w = build_frame_activity_weights(&probs, &rms_frames);
                    (u, w)
                } else {
                    let (u, pseudo) = segment_utterances_energy(&rms_frames, samples.len());
                    let w = build_frame_activity_weights(&pseudo, &rms_frames);
                    (u, w)
                };
                if utts.is_empty() {
                    // Fallback to energy segmentation if Silero missed heavily filtered/clipped audio.
                    let (eu, _) = segment_utterances_energy(&rms_frames, samples.len());
                    utts = eu;
                }
                range_weights.push(weights);
                for u in utts {
                    flat_utterances.push((ri, *r_start, u));
                }
            }
            drop(vad);

            if flat_utterances.is_empty() {
                on_progress(Progress {
                    stage: "done",
                    message: "No speech detected.".into(),
                    fraction: 1.0,
                });
                return Ok(Vec::new());
            }

            on_progress(Progress {
                stage: "loading",
                message: "Loading Cohere Transcribe 2 Nano...".into(),
                fraction: 0.10,
            });

            let recognizer = OfflineRecognizer::new_cohere_transcribe(
                &model_path.join("tokens.txt"),
                &model_path.join("encoder.onnx"),
                &model_path.join("decoder.onnx"),
                "en",
                true,
                true,
                threads as i32,
            )
            .context("loading Cohere Transcribe 2 Nano model")?;

            let total_utts = flat_utterances.len();
            let min_chunk_samples = (MODEL_SR as usize) / 2;
            for (done_utts, &(ri, r_start, utt)) in flat_utterances.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    bail!("Cancelled");
                }
                let msg = if total_utts == 1 {
                    "Generating subtitles (Cohere Nano)...".into()
                } else {
                    format!(
                        "Generating subtitles ({} of {total_utts})...",
                        done_utts + 1
                    )
                };
                on_progress(Progress {
                    stage: "transcribing",
                    message: msg,
                    fraction: 0.12 + 0.85 * (done_utts as f32 / total_utts.max(1) as f32),
                });

                let samples = &work[ri].1;
                let slice = &samples[utt.pad_lo..utt.pad_hi];
                let prepared = prepare_chunk_audio(slice, min_chunk_samples);
                let tr = recognizer.transcribe(MODEL_SR, &prepared)?;
                if !tr.timestamps.is_empty() && tr.timestamps.len() == tr.tokens.len() {
                    let pad_offset_s = r_start + (utt.pad_lo as f64 / MODEL_SR as f64);
                    all_words.extend(tokens_to_words(&tr, pad_offset_s));
                } else {
                    all_words.extend(text_to_activity_weighted_words(
                        &tr.text,
                        r_start,
                        utt.speech_lo,
                        utt.speech_hi,
                        &range_weights[ri],
                        MODEL_SR as usize,
                    ));
                }
            }
            drop(recognizer);
        }
        SubtitleEngine::Parakeet => {
            on_progress(Progress {
                stage: "loading",
                message: "Detecting speech segments...".into(),
                fraction: 0.06,
            });

            // Use Silero VAD to skip non-speech game audio (gunshots, footsteps, music)
            // before running the 0.6B Parakeet encoder. Falls back cleanly to RMS chunks
            // if the tiny VAD file is unavailable offline.
            let vad = ensure_silero_vad_bytes(&model_path, cancel)?
                .and_then(|bytes| tinyasr::Vad::from_onnx(&bytes).ok());

            let mut flat_chunks: Vec<(f64, &[f32])> = Vec::with_capacity(total_chunks);
            for (r_start, samples, fallback_chunks) in &work {
                if cancel.load(Ordering::Relaxed) {
                    bail!("Cancelled");
                }
                if let Some(ref v) = vad {
                    let probs = compute_silero_probs(v, samples);
                    let mut vad_chunks =
                        parakeet_chunks_from_probs(&probs, samples.len(), 0.35, 0.20);
                    if vad_chunks.is_empty() {
                        // Retry gently so quiet whispers are never dropped.
                        vad_chunks =
                            parakeet_chunks_from_probs(&probs, samples.len(), 0.22, 0.12);
                    }
                    for (c_lo, c_hi) in vad_chunks {
                        let offset_s = *r_start + (c_lo as f64 / MODEL_SR as f64);
                        flat_chunks.push((offset_s, &samples[c_lo..c_hi]));
                    }
                } else {
                    for &(c_lo, c_hi) in fallback_chunks {
                        let offset_s = *r_start + (c_lo as f64 / MODEL_SR as f64);
                        flat_chunks.push((offset_s, &samples[c_lo..c_hi]));
                    }
                }
            }
            drop(vad);

            if flat_chunks.is_empty() {
                on_progress(Progress {
                    stage: "done",
                    message: "No speech detected.".into(),
                    fraction: 1.0,
                });
                return Ok(Vec::new());
            }

            on_progress(Progress {
                stage: "loading",
                message: "Loading offline subtitle AI...".into(),
                fraction: 0.09,
            });

            let recognizer = OfflineRecognizer::new_nemo_transducer(
                &model_path.join("tokens.txt"),
                &model_path.join("encoder.int8.onnx"),
                &model_path.join("decoder.int8.onnx"),
                &model_path.join("joiner.int8.onnx"),
                threads as i32,
            )
            .context("loading Parakeet subtitle model")?;

            let parakeet_total = flat_chunks.len();
            let mut done_chunks = 0usize;
            let min_chunk_samples = (MODEL_SR as usize) / 2; // Pad ultra-short slices to >= 0.5s
            let max_batch_chunk_samples = (MODEL_SR as usize) * 18;
            let mut i = 0usize;
            while i < flat_chunks.len() {
                if cancel.load(Ordering::Relaxed) {
                    bail!("Cancelled");
                }
                // Group up to 4 consecutive similar-length chunks (<=18s each) into one batched decode
                // so ONNX Runtime runs them in parallel without wasting padding on mismatched lengths.
                let mut batch_end = i + 1;
                let first_len = flat_chunks[i].1.len().max(min_chunk_samples);
                if first_len <= max_batch_chunk_samples {
                    let mut min_len = first_len;
                    let mut max_len = first_len;
                    while batch_end < flat_chunks.len() && (batch_end - i) < 4 {
                        let next_len = flat_chunks[batch_end].1.len().max(min_chunk_samples);
                        if next_len > max_batch_chunk_samples {
                            break;
                        }
                        let new_min = min_len.min(next_len);
                        let new_max = max_len.max(next_len);
                        if new_max > new_min * 2 {
                            break;
                        }
                        min_len = new_min;
                        max_len = new_max;
                        batch_end += 1;
                    }
                }

                let batch = &flat_chunks[i..batch_end];
                let msg = if parakeet_total == 1 {
                    "Generating subtitles...".into()
                } else {
                    format!(
                        "Generating subtitles ({} of {parakeet_total})...",
                        done_chunks + 1
                    )
                };
                on_progress(Progress {
                    stage: "transcribing",
                    message: msg,
                    fraction: 0.12 + 0.85 * (done_chunks as f32 / parakeet_total.max(1) as f32),
                });

                let prepared: Vec<Cow<'_, [f32]>> = batch
                    .iter()
                    .map(|&(_, slice)| prepare_chunk_audio(slice, min_chunk_samples))
                    .collect();
                if prepared.len() == 1 {
                    let tr = recognizer.transcribe(MODEL_SR, &prepared[0])?;
                    all_words.extend(tokens_to_words(&tr, batch[0].0));
                } else {
                    let refs: Vec<&[f32]> = prepared.iter().map(|c| c.as_ref()).collect();
                    let trs = recognizer.transcribe_batch(MODEL_SR, &refs)?;
                    for (tr, &(offset_s, _)) in trs.iter().zip(batch.iter()) {
                        all_words.extend(tokens_to_words(tr, offset_s));
                    }
                }
                done_chunks += batch.len();
                i = batch_end;
            }

            // Explicitly drop recognizer before returning so ~1 GB RAM returns to Windows immediately.
            drop(recognizer);
        }
    }

    // Ensure strict monotonicity across chunk/range boundaries.
    all_words.sort_by(|a, b| a.start.total_cmp(&b.start));
    for i in 0..all_words.len().saturating_sub(1) {
        if all_words[i].end > all_words[i + 1].start {
            if all_words[i + 1].start > all_words[i].start {
                all_words[i].end = all_words[i + 1].start;
            } else {
                all_words[i + 1].start = all_words[i].end;
                if all_words[i + 1].end <= all_words[i + 1].start {
                    all_words[i + 1].end =
                        ((all_words[i + 1].start + 0.04) * 1000.0).round() / 1000.0;
                }
            }
        }
    }

    on_progress(Progress {
        stage: "done",
        message: "Subtitles ready.".into(),
        fraction: 1.0,
    });

    Ok(group_words_into_cues(all_words))
}

/// Map a source clip timestamp `t` into the exported timeline (after trim, optional middle cut, and speed).
pub fn map_source_time(t: f64, ranges: &[[f64; 2]], speed: f64) -> Option<f64> {
    let mut acc = 0.0;
    for &[lo, hi] in ranges {
        if t < lo {
            return None;
        }
        if t <= hi {
            return Some((acc + (t - lo)) / speed.max(0.1));
        }
        acc += hi - lo;
    }
    None
}

/// Map a source interval `[s, e]` into the pre-speed kept timeline (trim + optional middle cut).
pub fn clip_interval_to_ranges(s: f64, e: f64, ranges: &[[f64; 2]]) -> Option<(f64, f64)> {
    let mut acc = 0.0;
    for &[lo, hi] in ranges {
        let ov_s = s.max(lo);
        let ov_e = e.min(hi);
        if ov_e > ov_s + 0.005 {
            return Some((acc + (ov_s - lo), acc + (ov_e - lo)));
        }
        acc += hi - lo;
    }
    None
}

/// Format subtitles as standard `.srt` text matching the edited timeline (trim, cut, speed).
/// Words outside kept ranges are excluded, and cues crossing a middle cut split cleanly.
pub fn to_srt(track: &SubtitleTrack, ranges: &[[f64; 2]], speed: f64) -> String {
    let fmt_ts = |secs: f64| {
        let ms = (secs.max(0.0) * 1000.0).round() as u64;
        let h = ms / 3_600_000;
        let m = (ms % 3_600_000) / 60_000;
        let s = (ms % 60_000) / 1_000;
        let rem = ms % 1_000;
        format!("{h:02}:{m:02}:{s:02},{rem:03}")
    };

    let spd = speed.max(0.1);
    let mut entries: Vec<(f64, f64, String)> = Vec::new();
    let mut acc = 0.0;
    for &[lo, hi] in ranges {
        for cue in &track.cues {
            let mut texts = Vec::new();
            let mut s_min = f64::INFINITY;
            let mut e_max = f64::NEG_INFINITY;
            for w in &cue.words {
                let t = format_word_display(&w.text, track.all_caps, track.hide_punctuation);
                if t.is_empty() {
                    continue;
                }
                let ov_s = w.start.max(lo);
                let ov_e = w.end.max(w.start + 0.05).min(hi);
                if ov_e > ov_s + 0.005 {
                    texts.push(t);
                    s_min = s_min.min(acc + (ov_s - lo));
                    e_max = e_max.max(acc + (ov_e - lo));
                }
            }
            if !texts.is_empty() && s_min.is_finite() && e_max.is_finite() {
                let s = s_min / spd;
                let e = (e_max / spd).max(s + 0.08);
                entries.push((s, e, texts.join(" ")));
            }
        }
        acc += hi - lo;
    }

    entries.sort_by(|a, b| a.0.total_cmp(&b.0));
    for i in 0..entries.len().saturating_sub(1) {
        if entries[i].1 > entries[i + 1].0 {
            entries[i].1 = entries[i + 1].0.max(entries[i].0 + 0.02);
        }
    }

    let mut out = String::new();
    for (idx, (s, e, text)) in entries.into_iter().enumerate() {
        out.push_str(&format!(
            "{}\r\n{} --> {}\r\n{text}\r\n\r\n",
            idx + 1,
            fmt_ts(s),
            fmt_ts(e)
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_to_words_caps_trailing_silence() {
        let tr = OfflineTranscription {
            text: "Hello world".into(),
            tokens: vec!["\u{2581}Hel".into(), "lo".into(), "\u{2581}world".into()],
            timestamps: vec![1.0, 1.12, 1.40],
            durations: vec![0.10, 0.10, 6.50], // Parakeet TDT trailing silence bug
        };
        let words = tokens_to_words(&tr, 2.0);
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "Hello");
        assert!((words[0].start - 3.0).abs() < 1e-3);
        assert_eq!(words[1].text, "world");
        assert!(
            words[1].end - words[1].start < 1.0,
            "trailing silence must be capped"
        );
    }

    #[test]
    fn group_words_balances_without_single_word_orphans() {
        let words: Vec<SubtitleWord> = ["I'm", "about", "to", "jump", "on", "his", "ass."]
            .iter()
            .enumerate()
            .map(|(i, w)| SubtitleWord {
                text: (*w).into(),
                start: i as f64 * 0.25,
                end: i as f64 * 0.25 + 0.22,
            })
            .collect();
        let cues = group_words_into_cues(words);
        assert_eq!(cues.len(), 2);
        assert_eq!(cues[0].words.len(), 4);
        assert_eq!(cues[1].words.len(), 3);
    }

    #[test]
    fn pause_splitter_finds_quiet_spot() {
        let sr = 16_000usize;
        let mut samples = vec![0.5_f32; sr * 90];
        // Insert a quiet 0.5s silence at 43.0s
        for s in &mut samples[sr * 43..sr * 43 + sr / 2] {
            *s = 0.0;
        }
        let chunks = split_chunks_on_pauses(&samples, sr);
        assert_eq!(chunks.len(), 2);
        let split_s = chunks[0].1 as f64 / sr as f64;
        assert!(
            (42.9..=43.6).contains(&split_s),
            "expected split inside silence, got {split_s:.2}s"
        );
    }

    #[test]
    fn srt_respects_trim_cut_and_speed() {
        let track = SubtitleTrack {
            cues: vec![
                SubtitleCue {
                    start: 2.0,
                    end: 3.0,
                    words: vec![SubtitleWord {
                        text: "Before".into(),
                        start: 2.0,
                        end: 3.0,
                    }],
                },
                SubtitleCue {
                    start: 6.0,
                    end: 7.0,
                    words: vec![SubtitleWord {
                        text: "CutOut".into(),
                        start: 6.0,
                        end: 7.0,
                    }],
                },
                SubtitleCue {
                    start: 10.0,
                    end: 12.0,
                    words: vec![SubtitleWord {
                        text: "After".into(),
                        start: 10.0,
                        end: 12.0,
                    }],
                },
            ],
            ..Default::default()
        };
        let srt = to_srt(&track, &[[1.0, 5.0], [9.0, 15.0]], 2.0);
        assert!(srt.contains("Before"));
        assert!(!srt.contains("CutOut"));
        assert!(srt.contains("After"));
        // Before: [2..3] in [1..5] -> [1..2] / 2x = 0.5s..1.0s
        assert!(srt.contains("00:00:00,500 --> 00:00:01,000"));
        // After: [10..12] in [9..15] after 4s first seg -> [5..7] / 2x = 2.5s..3.5s
        assert!(srt.contains("00:00:02,500 --> 00:00:03,500"));
    }

    #[test]
    fn srt_splits_cue_crossing_middle_cut_without_leaking_cut_words() {
        let track = SubtitleTrack {
            cues: vec![SubtitleCue {
                start: 4.0,
                end: 10.5,
                words: vec![
                    SubtitleWord {
                        text: "KeepLeft".into(),
                        start: 4.0,
                        end: 4.8,
                    },
                    SubtitleWord {
                        text: "DropMid".into(),
                        start: 6.0,
                        end: 7.0,
                    },
                    SubtitleWord {
                        text: "KeepRight".into(),
                        start: 9.5,
                        end: 10.5,
                    },
                ],
            }],
            ..Default::default()
        };
        let srt = to_srt(&track, &[[1.0, 5.0], [9.0, 12.0]], 1.0);
        assert!(srt.contains("KeepLeft"));
        assert!(!srt.contains("DropMid"));
        assert!(srt.contains("KeepRight"));
        assert!(srt.contains("1\r\n"));
        assert!(srt.contains("2\r\n"));
    }

    #[test]
    fn display_formatting_handles_all_caps_and_punctuation() {
        assert_eq!(format_word_display("that!", true, false), "THAT!");
        assert_eq!(format_word_display("that!", true, true), "THAT");
        assert_eq!(format_word_display("wait,", false, true), "wait");
        assert_eq!(format_word_display("...", false, true), "...");

        let track = SubtitleTrack {
            all_caps: true,
            hide_punctuation: true,
            cues: vec![SubtitleCue {
                start: 1.0,
                end: 2.0,
                words: vec![
                    SubtitleWord {
                        text: "No".into(),
                        start: 1.0,
                        end: 1.3,
                    },
                    SubtitleWord {
                        text: "way!".into(),
                        start: 1.3,
                        end: 2.0,
                    },
                ],
            }],
            ..Default::default()
        };
        let srt = to_srt(&track, &[[0.0, 3.0]], 1.0);
        assert!(srt.contains("NO WAY\r\n"));
    }

    #[test]
    fn tokens_to_words_attaches_stray_punctuation_and_contractions() {
        let tr = OfflineTranscription {
            text: "Don't stop!".into(),
            tokens: vec![
                "\u{2581}Don".into(),
                "\u{2581}'t".into(),
                "\u{2581}stop".into(),
                "\u{2581}!".into(),
                "\u{2581}<unk>".into(),
            ],
            timestamps: vec![0.2, 0.35, 0.6, 0.85, 0.9],
            durations: vec![0.12, 0.08, 0.18, 0.05, 0.05],
        };
        let words = tokens_to_words(&tr, 0.0);
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "Don't");
        assert_eq!(words[1].text, "stop!");
        assert!(words[0].end <= words[1].start);
    }

    #[test]
    fn find_speech_regions_skips_dead_air_and_silent_clips() {
        let sr = 16_000usize;
        // Completely silent clip -> empty (model never loaded).
        let silent = vec![0.0_f32; sr * 10];
        assert!(find_speech_regions(&silent, sr).is_empty());

        // 15s silence + 2s speech + 15s silence + 2s speech + 11s silence = 45s total.
        let mut clip = vec![0.0_f32; sr * 45];
        for i in (sr * 15)..(sr * 17) {
            clip[i] = (i as f32 * 0.05).sin() * 0.25;
        }
        for i in (sr * 32)..(sr * 34) {
            clip[i] = (i as f32 * 0.07).sin() * 0.25;
        }
        let regions = find_speech_regions(&clip, sr);
        assert_eq!(regions.len(), 2, "expected 2 active speech regions");
        assert!(regions[0].0 <= sr * 15 && regions[0].1 >= sr * 17);
        assert!(regions[1].0 <= sr * 32 && regions[1].1 >= sr * 34);
        let kept_samples: usize = regions.iter().map(|(a, b)| b - a).sum();
        assert!(
            kept_samples < sr * 10,
            "expected <10s kept out of 45s, got {:.1}s",
            kept_samples as f64 / sr as f64
        );
    }

    #[test]
    fn range_header_and_chunk_planner_work() {
        assert_eq!(
            parse_content_range_total("bytes 0-0/487805035"),
            Some(487_805_035)
        );
        assert_eq!(parse_content_range_total("bytes 0-0/*"), None);
        assert_eq!(parse_content_range_total("invalid"), None);

        let chunks = plan_download_chunks(50, 20);
        assert_eq!(chunks, vec![(0, 19), (20, 39), (40, 49)]);
        assert!(plan_download_chunks(0, 20).is_empty());
    }

    #[test]
    fn slim_ffmpeg_extracts_subtitle_audio_from_wav_and_mp4() {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let ffmpeg = manifest.join("native").join("ffmpeg").join("ffmpeg.exe");
        assert!(
            ffmpeg.is_file(),
            "bundled slim ffmpeg missing at {}",
            ffmpeg.display()
        );
        let wav = manifest.join("tests").join("data").join("nice_shot.wav");
        assert!(wav.is_file(), "test wav missing at {}", wav.display());

        let cancel = Arc::new(AtomicBool::new(false));
        let wav_samples =
            extract_audio_16k_with_ffmpeg(&ffmpeg, &wav, 0.0, 2.0, &cancel).expect("wav extract");
        assert!(
            wav_samples.len() >= 8_000,
            "expected >=0.5s of PCM from wav, got {} samples",
            wav_samples.len()
        );
        assert!(wav_samples.iter().all(|s| s.is_finite()));
        assert!(
            wav_samples.iter().any(|&s| s.abs() > 0.01),
            "expected non-silent audio from wav"
        );

        // Also build a tiny real MP4 clip (testsrc2 + AAC audio) using the same slim FFmpeg
        // and verify the video filterchain + s16le stdout pipe succeeds end-to-end.
        let tmp = tempfile::tempdir().unwrap();
        let mp4 = tmp.path().join("clip.mp4");
        let status = Command::new(&ffmpeg)
            .creation_flags(0x08000000)
            .args([
                "-nostdin",
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=64x64:rate=10:duration=1.2",
                "-i",
            ])
            .arg(&wav)
            .args([
                "-shortest",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-b:a",
                "64k",
            ])
            .arg(&mp4)
            .status()
            .expect("building synthetic mp4 with slim ffmpeg");
        assert!(
            status.success() && mp4.is_file(),
            "synthetic mp4 build failed"
        );

        let mp4_samples =
            extract_audio_16k_with_ffmpeg(&ffmpeg, &mp4, 0.0, 1.2, &cancel).expect("mp4 extract");
        assert!(
            mp4_samples.len() >= 8_000,
            "expected >=0.5s of PCM from mp4, got {} samples",
            mp4_samples.len()
        );
        assert!(mp4_samples.iter().all(|s| s.is_finite()));
        assert!(
            mp4_samples.iter().any(|&s| s.abs() > 0.01),
            "expected non-silent audio from mp4"
        );
    }

    #[test]
    #[ignore = "requires Parakeet Ultra model directory via PARAKEET_TEST_MODEL_DIR"]
    fn real_parakeet_rust_ffi_transcribes_speech_with_word_timestamps() {
        let dir = PathBuf::from(
            std::env::var("PARAKEET_TEST_MODEL_DIR")
                .expect("set PARAKEET_TEST_MODEL_DIR to extracted Parakeet Ultra folder"),
        );
        assert!(
            verified_model(&dir),
            "Parakeet Ultra SHA-256 verification failed"
        );
        let rec = OfflineRecognizer::new_nemo_transducer(
            &dir.join("tokens.txt"),
            &dir.join("encoder.int8.onnx"),
            &dir.join("decoder.int8.onnx"),
            &dir.join("joiner.int8.onnx"),
            4,
        )
        .expect("OfflineRecognizer load failed");

        for (wav, expected_substr) in [
            ("tests/data/no_wait_come_back.wav", "come back"),
            ("tests/data/nice_shot.wav", "nice shot"),
        ] {
            let wav_path = version::resource(wav);
            let mut r = hound::WavReader::open(&wav_path).unwrap();
            let sr = r.spec().sample_rate as i32;
            let samples: Vec<f32> = r
                .samples::<i16>()
                .map(|s| s.unwrap() as f32 / 32768.0)
                .collect();
            let tr = rec.transcribe(sr, &samples).expect("transcribe failed");
            assert!(
                tr.text.to_lowercase().contains(expected_substr),
                "unexpected transcript for {wav}: {:?}",
                tr.text
            );
            let words = tokens_to_words(&tr, 1.5);
            assert!(words.len() >= 2, "expected timed words for {wav}");
            assert!(words[0].start >= 1.5 && words[0].end > words[0].start);
            let cues = group_words_into_cues(words);
            assert!(!cues.is_empty());
            println!(
                "Rust FFI verified {wav} -> {:?} ({} cues)",
                tr.text,
                cues.len()
            );
        }
    }

    #[test]
    fn delete_model_paths_removes_model_dir_and_partial_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let model = tmp.path().join("parakeet-ultra");
        let part = tmp.path().join("parakeet-ultra.tar.bz2.part");
        fs::create_dir_all(&model).unwrap();
        fs::write(model.join("tokens.txt"), b"hello").unwrap();
        fs::write(&part, b"partial").unwrap();

        assert!(dir_size_bytes(&model) > 0);
        delete_model_paths(&model, &part).unwrap();
        assert!(!model.exists());
        assert!(!part.exists());
    }

    #[test]
    fn tinyasr_words_convert_with_offsets_and_joins() {
        let mut out = Vec::new();
        tinyasr_words_to_subtitle_words(
            &[
                tinyasr::Word {
                    text: "Clip".into(),
                    start: 0.2,
                    end: 0.5,
                    join: false,
                },
                tinyasr::Word {
                    text: "!".into(),
                    start: 0.5,
                    end: 0.55,
                    join: true,
                },
                tinyasr::Word {
                    text: "Nice".into(),
                    start: 1.0,
                    end: 1.0,
                    join: false,
                },
            ],
            2.0,
            &mut out,
        );
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].text, "Clip!");
        assert!((out[0].start - 2.2).abs() < 1e-6);
        assert!((out[0].end - 2.55).abs() < 1e-6);
        assert_eq!(out[1].text, "Nice");
        assert!((out[1].start - 3.0).abs() < 1e-6);
        assert!((out[1].end - 3.04).abs() < 1e-6);
    }

    #[test]
    fn quick_tinyasr_check_requires_stamp_and_all_files() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!quick_tinyasr_check(tmp.path()));
        assert_eq!(TINYASR_FILES.len(), 8);
        let blob = vec![0u8; 2048];
        for &(_, name, _, _) in TINYASR_FILES {
            fs::write(tmp.path().join(name), &blob).unwrap();
        }
        assert!(!quick_tinyasr_check(tmp.path()));
        fs::write(tmp.path().join(TINYASR_VERIFIED_STAMP), b"ok\n").unwrap();
        assert!(quick_tinyasr_check(tmp.path()));
    }

    #[test]
    fn tinyasr_pack_routing_covers_all_eleven_languages() {
        assert_eq!(
            tinyasr_pack_for_lang("en", false),
            (TINYASR_PACK_WESTERN, "en")
        );
        assert_eq!(
            tinyasr_pack_for_lang("en", true),
            (TINYASR_PACK_SLAVIC, "en")
        );
        assert_eq!(
            tinyasr_pack_for_lang("es", false),
            (TINYASR_PACK_WESTERN, "es")
        );
        assert_eq!(
            tinyasr_pack_for_lang("it", false),
            (TINYASR_PACK_WESTERN, "it")
        );
        assert_eq!(
            tinyasr_pack_for_lang("pt", false),
            (TINYASR_PACK_WESTERN, "pt")
        );
        assert_eq!(
            tinyasr_pack_for_lang("ru", true),
            (TINYASR_PACK_SLAVIC, "ru")
        );
        assert_eq!(
            tinyasr_pack_for_lang("uk", true),
            (TINYASR_PACK_SLAVIC, "uk")
        );
        assert_eq!(
            tinyasr_pack_for_lang("fr", false),
            (TINYASR_PACK_FR_DE, "fr")
        );
        assert_eq!(
            tinyasr_pack_for_lang("de", false),
            (TINYASR_PACK_FR_DE, "de")
        );
        assert_eq!(tinyasr_pack_for_lang("zh", false), (TINYASR_PACK_ZH, "zh"));
        assert_eq!(tinyasr_pack_for_lang("ja", false), (TINYASR_PACK_JA, "ja"));
        assert_eq!(tinyasr_pack_for_lang("ko", false), (TINYASR_PACK_KO, "ko"));
    }

    #[test]
    fn proportional_word_timings_cover_chunk_cleanly() {
        let words = text_to_proportional_words("Hello world!", 1.0, 2.0);
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "Hello");
        assert_eq!(words[1].text, "world!");
        assert!((words[0].start - 1.0).abs() < 1e-6);
        assert!(words[0].end <= words[1].start + 1e-3);
        assert!((words[1].end - 3.0).abs() < 1e-3);
    }

    #[test]
    fn cohere_utterance_segmentation_splits_pauses_and_caps_long_runs() {
        // Two distinct utterances separated by a 0.64s (20-frame) pause:
        // frames 10..40 (~0.32s..1.28s) and frames 60..90 (~1.92s..2.88s).
        let mut probs = vec![0.02f32; 120];
        for p in &mut probs[10..40] {
            *p = 0.85;
        }
        for p in &mut probs[60..90] {
            *p = 0.85;
        }
        let total = probs.len() * COHERE_VAD_CHUNK;
        let utts = segment_utterances_from_probs(&probs, total, 0.42, 0.25);
        assert_eq!(utts.len(), 2, "expected 2 separate utterances across 0.64s pause");
        assert!(utts[0].speech_hi < utts[1].speech_lo);
        assert!(
            utts[0].pad_hi <= utts[1].pad_lo,
            "padded windows must never overlap adjacent utterances"
        );

        // Long continuous speech (350 frames = 11.2s) with a breath dip at frame 170
        // should split right at the breath dip rather than creating an 11s chunk.
        let mut long_probs = vec![0.90f32; 350];
        long_probs[169] = 0.30;
        long_probs[170] = 0.26;
        long_probs[171] = 0.30;
        let long_utts = segment_utterances_from_probs(
            &long_probs,
            long_probs.len() * COHERE_VAD_CHUNK,
            0.42,
            0.25,
        );
        assert_eq!(long_utts.len(), 2);
        let split_frame = long_utts[0].speech_hi / COHERE_VAD_CHUNK;
        assert!(
            (168..=172).contains(&split_frame),
            "expected split near dip frame 170, got {split_frame}"
        );
    }

    #[test]
    fn activity_weighted_words_skip_internal_pause_instead_of_smearing() {
        // 100 frames (3.2s): active speech in frames 0..30 and 70..100, quiet breath in 30..70.
        let mut weights = vec![0.03f32; 100];
        for w in &mut weights[0..30] {
            *w = 0.90;
        }
        for w in &mut weights[70..100] {
            *w = 0.90;
        }
        let words = text_to_activity_weighted_words(
            "Nice shot bro!",
            10.0,
            0,
            100 * COHERE_VAD_CHUNK,
            &weights,
            MODEL_SR as usize,
        );
        assert_eq!(words.len(), 3);
        // "Nice" must land inside the first speech burst (~10.0..10.96s),
        // and "bro!" must land inside the second speech burst (~12.24..13.2s).
        assert!(words[0].start >= 10.0 && words[0].end < 11.0);
        assert!(words[2].start >= 12.1 && words[2].end <= 13.25);
    }

    #[test]
    fn parakeet_vad_skips_long_non_speech_and_keeps_short_pauses_merged() {
        // 400 frames (~12.8s):
        // speech at 10..40, short 0.5s breath (16 frames) at 40..56, speech at 56..85,
        // long 5.0s game-SFX gap (156 frames) at 85..241, speech at 241..290.
        let mut probs = vec![0.02f32; 400];
        for p in &mut probs[10..40] {
            *p = 0.85;
        }
        for p in &mut probs[56..85] {
            *p = 0.85;
        }
        for p in &mut probs[241..290] {
            *p = 0.85;
        }
        let total = probs.len() * COHERE_VAD_CHUNK;
        let chunks = parakeet_chunks_from_probs(&probs, total, 0.35, 0.20);
        assert_eq!(
            chunks.len(),
            2,
            "short 0.5s pause should stay merged while 5s non-speech gap is skipped"
        );
        assert!(chunks[0].1 < chunks[1].0, "chunks must not overlap");
        // Combined kept audio should be well under half the 12.8s clip.
        let kept_samples: usize = chunks.iter().map(|(lo, hi)| hi - lo).sum();
        assert!(kept_samples < total / 2);
    }

    #[test]
    fn clip_subtitle_draft_round_trips_and_invalidates_when_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let drafts = dir.path().join("drafts");
        let clip = dir.path().join("Valorant_Clip.mp4");
        fs::write(&clip, b"original clip bytes").unwrap();

        assert!(load_clip_subtitles_in(&drafts, &clip).is_none());

        let track = SubtitleTrack {
            cues: vec![SubtitleCue {
                start: 0.5,
                end: 1.8,
                words: vec![
                    SubtitleWord {
                        text: "No".into(),
                        start: 0.5,
                        end: 0.9,
                    },
                    SubtitleWord {
                        text: "way!".into(),
                        start: 0.9,
                        end: 1.8,
                    },
                ],
            }],
            style: 1,
            accent: "#ff6600".into(),
            color: "#ffffff".into(),
            y: 0.78,
            scale: 1.15,
            all_caps: true,
            hide_punctuation: true,
        };

        save_clip_subtitles_in(&drafts, &clip, &track).unwrap();

        // Reloads identically even when the path uses different casing/slashes.
        let alt_path = PathBuf::from(clip.to_string_lossy().replace('\\', "/").to_lowercase());
        assert_eq!(load_clip_subtitles_in(&drafts, &alt_path), Some(track.clone()));

        // Replacing the underlying file invalidates the old draft automatically.
        fs::write(&clip, b"replaced clip bytes with burned-in subtitles").unwrap();
        assert!(load_clip_subtitles_in(&drafts, &clip).is_none());

        // Saving again against the new file works, and saving an empty track removes it.
        save_clip_subtitles_in(&drafts, &clip, &track).unwrap();
        assert_eq!(load_clip_subtitles_in(&drafts, &clip), Some(track));
        save_clip_subtitles_in(&drafts, &clip, &SubtitleTrack::default()).unwrap();
        assert!(load_clip_subtitles_in(&drafts, &clip).is_none());
        assert!(!subtitle_draft_path_in(&drafts, &clip).exists());
    }
}
