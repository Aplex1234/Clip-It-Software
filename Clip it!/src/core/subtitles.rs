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
use std::time::Duration;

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

/// Fast existence + exact byte-size check for instant UI status (no 650 MB disk read).
pub fn quick_model_check(dir: &Path) -> bool {
    MODEL_FILES.iter().all(|(name, size, _)| {
        fs::metadata(dir.join(name))
            .map(|m| m.is_file() && m.len() == *size)
            .unwrap_or(false)
    })
}

pub fn is_model_installed() -> bool {
    quick_model_check(&model_dir())
}

/// Whether a downloaded subtitle model (or partial download) exists in user data and can be deleted.
pub fn model_can_delete() -> bool {
    dir_size_bytes(&downloaded_model_dir()) > 0 || downloaded_archive_part().is_file()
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
    let bytes = dir_size_bytes(&downloaded_model_dir())
        .saturating_add(dir_size_bytes(&downloaded_archive_part()));
    if bytes == 0 {
        0
    } else {
        ((bytes + 500_000) / 1_000_000).max(1)
    }
}

/// Delete the downloaded offline subtitle model and any leftover partial archive.
pub fn delete_model() -> Result<()> {
    let _guard = DOWNLOAD_LOCK.lock();
    delete_model_paths(&downloaded_model_dir(), &downloaded_archive_part())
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

/// Generate subtitles for the kept `[start, end]` ranges of `src` (stored in source clip time).
pub fn generate_for_ranges(
    src: &Path,
    ranges: &[[f64; 2]],
    cancel: &std::sync::Arc<AtomicBool>,
    on_progress: &mut dyn FnMut(Progress),
) -> Result<Vec<SubtitleCue>> {
    ensure!(!ranges.is_empty(), "No clip range to transcribe");
    let model_path = ensure_model(cancel, on_progress)?;

    if cancel.load(Ordering::Relaxed) {
        bail!("Cancelled");
    }

    // Extract audio BEFORE loading the ~650 MB Parakeet model so audio-less clips
    // return instantly without touching model RAM.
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

    on_progress(Progress {
        stage: "loading",
        message: "Loading offline subtitle AI...".into(),
        fraction: 0.08,
    });

    let threads = std::thread::available_parallelism()
        .map(|n| ((n.get() * 2) / 3).clamp(2, 8) as i32)
        .unwrap_or(4);

    let recognizer = OfflineRecognizer::new_nemo_transducer(
        &model_path.join("tokens.txt"),
        &model_path.join("encoder.int8.onnx"),
        &model_path.join("decoder.int8.onnx"),
        &model_path.join("joiner.int8.onnx"),
        threads,
    )
    .context("loading Parakeet subtitle model")?;

    let mut flat_chunks: Vec<(f64, &[f32])> = Vec::with_capacity(total_chunks);
    for (r_start, samples, chunks) in &work {
        for &(c_lo, c_hi) in chunks {
            let offset_s = *r_start + (c_lo as f64 / MODEL_SR as f64);
            flat_chunks.push((offset_s, &samples[c_lo..c_hi]));
        }
    }

    let mut all_words: Vec<SubtitleWord> = Vec::new();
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
        let msg = if total_chunks == 1 {
            "Generating subtitles...".into()
        } else {
            format!(
                "Generating subtitles ({} of {total_chunks})...",
                done_chunks + 1
            )
        };
        on_progress(Progress {
            stage: "transcribing",
            message: msg,
            fraction: 0.12 + 0.85 * (done_chunks as f32 / total_chunks as f32),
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
    use std::time::Instant;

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
    #[ignore = "benchmarks real Parakeet TDT 0.6B Ultra speed & accuracy"]
    fn benchmark_parakeet_tuning() {
        let dir = PathBuf::from(
            std::env::var("PARAKEET_TEST_MODEL_DIR")
                .expect("set PARAKEET_TEST_MODEL_DIR to extracted Parakeet Ultra folder"),
        );

        let load_wav = |rel: &str| -> Vec<f32> {
            let mut r = hound::WavReader::open(version::resource(rel)).unwrap();
            r.samples::<i16>()
                .map(|s| s.unwrap() as f32 / 32768.0)
                .collect()
        };
        let w1 = load_wav("tests/data/no_wait_come_back.wav");
        let w2 = load_wav("tests/data/nice_shot.wav");
        let w3 = load_wav("tests/data/lets_go.wav");
        let w4 = load_wav("tests/data/clip_that.wav");

        // Build a realistic 45s gaming clip: 12s silence + w1 + 10s silence + w2 + 10s silence + w3 + 8s silence + w4.
        let sr = MODEL_SR as usize;
        let mut gaming_clip = Vec::new();
        gaming_clip.resize(sr * 12, 0.0);
        gaming_clip.extend_from_slice(&w1);
        gaming_clip.resize(gaming_clip.len() + sr * 10, 0.0);
        gaming_clip.extend_from_slice(&w2);
        gaming_clip.resize(gaming_clip.len() + sr * 10, 0.0);
        gaming_clip.extend_from_slice(&w3);
        gaming_clip.resize(gaming_clip.len() + sr * 8, 0.0);
        gaming_clip.extend_from_slice(&w4);
        let clip_dur = gaming_clip.len() as f64 / sr as f64;
        println!("Synthetic gaming clip duration: {clip_dur:.2}s");

        // 1) Thread count sweep on the full 45s clip (untrimmed)
        for threads in [2, 4, 6, 8, 12] {
            let t0 = Instant::now();
            let rec = OfflineRecognizer::new_nemo_transducer(
                &dir.join("tokens.txt"),
                &dir.join("encoder.int8.onnx"),
                &dir.join("decoder.int8.onnx"),
                &dir.join("joiner.int8.onnx"),
                threads,
            )
            .unwrap();
            let load_ms = t0.elapsed().as_millis();
            let t1 = Instant::now();
            let tr = rec.transcribe(MODEL_SR, &gaming_clip).unwrap();
            let dec_ms = t1.elapsed().as_millis();
            println!(
                "threads={threads:2} | load={load_ms:4}ms | full_45s_decode={dec_ms:4}ms | text={:?}",
                tr.text
            );
        }

        // 2) Compare untrimmed vs silence-trimmed sequential vs silence-trimmed batch (at threads=6)
        let rec = OfflineRecognizer::new_nemo_transducer(
            &dir.join("tokens.txt"),
            &dir.join("encoder.int8.onnx"),
            &dir.join("decoder.int8.onnx"),
            &dir.join("joiner.int8.onnx"),
            6,
        )
        .unwrap();

        let regions = find_speech_regions(&gaming_clip, sr);
        let kept_s: f64 = regions
            .iter()
            .map(|(a, b)| (b - a) as f64 / sr as f64)
            .sum();
        println!(
            "Silence trimming kept {} regions ({kept_s:.2}s / {clip_dur:.2}s)",
            regions.len()
        );

        let t_seq = Instant::now();
        let mut seq_words = Vec::new();
        for &(lo, hi) in &regions {
            let audio = prepare_chunk_audio(&gaming_clip[lo..hi], sr / 2);
            let tr = rec.transcribe(MODEL_SR, &audio).unwrap();
            seq_words.extend(tokens_to_words(&tr, lo as f64 / sr as f64));
        }
        let seq_ms = t_seq.elapsed().as_millis();
        let seq_text: String = seq_words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        println!(
            "trimmed_seq={seq_ms:4}ms | words={} | text={seq_text:?}",
            seq_words.len()
        );

        let t_batch = Instant::now();
        let slices: Vec<Cow<'_, [f32]>> = regions
            .iter()
            .map(|&(lo, hi)| prepare_chunk_audio(&gaming_clip[lo..hi], sr / 2))
            .collect();
        let slice_refs: Vec<&[f32]> = slices.iter().map(|c| c.as_ref()).collect();
        let batch_res = rec.transcribe_batch(MODEL_SR, &slice_refs).unwrap();
        let batch_ms = t_batch.elapsed().as_millis();
        let batch_text: String = batch_res
            .iter()
            .map(|t| t.text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        println!("trimmed_batch={batch_ms:4}ms | text={batch_text:?}");

        // 3) Quiet mic test (0.03x = -30 dB) with vs without prepare_chunk_audio normalization
        let quiet: Vec<f32> = w1.iter().map(|&s| s * 0.03).collect();
        let tr_quiet_raw = rec.transcribe(MODEL_SR, &quiet).unwrap();
        let quiet_norm = prepare_chunk_audio(&quiet, sr / 2);
        let tr_quiet_norm = rec.transcribe(MODEL_SR, &quiet_norm).unwrap();
        println!(
            "quiet_0.03x | raw={:?} | norm={:?}",
            tr_quiet_raw.text, tr_quiet_norm.text
        );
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
}
