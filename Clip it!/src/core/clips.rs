//! Clip history storage (`%APPDATA%\Clip it!\history.json`)
//! + statistics + background WAV waveform envelope cache.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;

use chrono::{DateTime, Local, NaiveDate, NaiveDateTime};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use super::library_folder::{file_id, normalized};
use super::recorder::wav_envelope;
use super::thumbnail_disk::DiskCache;
use super::version;
use super::video_recorder::{extract_video_thumbnail, VideoThumbnail};

const VIDEO_EXTS: &[&str] = &[".mp4", ".mkv", ".mov", ".webm"];
const AUDIO_EXTS: &[&str] = &[".wav", ".m4a", ".flac", ".mp3", ".ogg", ".opus"];
const IMAGE_EXTS: &[&str] = &[".jpg", ".jpeg", ".png"];

/// Every file type the player and the screenshot viewer can open.
pub fn media_extensions() -> impl Iterator<Item = &'static str> {
    VIDEO_EXTS
        .iter()
        .chain(AUDIO_EXTS)
        .chain(IMAGE_EXTS)
        .copied()
}

/// The first of `paths` that can be opened, or a message saying why none can.
/// Paths can come from other programs, so only existing regular files are accepted.
pub fn openable_file(paths: &[PathBuf]) -> Result<&Path, &'static str> {
    let mut problem = "Clip it! can't open this. Try a video, image or sound file.";
    for path in paths {
        let supported = is_clip_media_file(path) || is_image(path);
        // Only drives and network folders, never pipes or devices.
        let on_disk = matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(
            p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_) | Prefix::UNC(..) | Prefix::VerbatimUNC(..)));
        if !supported || !path.is_absolute() || !on_disk {
            continue;
        }
        match fs::metadata(path) {
            Ok(meta) if meta.is_file() => return Ok(path),
            Ok(_) => (),
            Err(_) => problem = "Couldn't find that file. It may have been moved or deleted.",
        }
    }
    Err(problem)
}

/// The Library entry for `path`, or a temporary one that isn't part of the Library.
pub fn entry_for_file(path: &Path, history: &[HistoryEntry]) -> HistoryEntry {
    let file = path.to_string_lossy().into_owned();
    let id = file_id(path);
    let name = normalized(&file);
    let kept = || history.iter().rev().filter(|e| e.is_kept());
    let known = kept().find(|e| normalized(&e.file) == name).or_else(|| {
        // The same file reached through another drive letter or a short name.
        kept().find(|e| id.is_some() && e.file_id == id && file_id(Path::new(&e.file)) == id)
    });
    if let Some(entry) = known {
        return entry.clone();
    }
    let modified = fs::metadata(path)
        .and_then(|m| m.modified())
        .map_or_else(|_| Local::now(), Into::into);
    HistoryEntry {
        title: path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        time: modified.format("%Y-%m-%dT%H:%M:%S").to_string(),
        sound: String::new(),
        source: String::new(),
        game: String::new(),
        score: 0.0,
        auto: false,
        length: 0,
        status: "imported".into(),
        file,
        why: String::new(),
        favorite: false,
        cleanup: None,
        file_id: id,
        runtime_id: 0,
    }
}

pub(super) fn is_image(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| IMAGE_EXTS.iter().any(|e| ext.eq_ignore_ascii_case(&e[1..])))
}

pub const DAY: i64 = 86_400;

/// Only recordings created by versions with automatic cleanup have this stamp.
/// A file substituted at the same path must not inherit an old deadline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CleanupStamp {
    pub recorded: i64,
    bytes: u64,
    modified: std::time::SystemTime,
}

impl CleanupStamp {
    pub fn new(path: &str, recorded: i64) -> Option<Self> {
        let meta = fs::symlink_metadata(path).ok()?;
        if !meta.is_file() || !Path::new(path).is_absolute() || !is_clip_media_file(Path::new(path))
        {
            return None;
        }
        Some(Self {
            recorded,
            bytes: meta.len(),
            modified: meta.modified().ok()?,
        })
    }

    pub fn matches(&self, path: &str) -> bool {
        Self::new(path, self.recorded)
            .is_some_and(|current| current.bytes == self.bytes && current.modified == self.modified)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    pub time: String,
    #[serde(default = "default_sound")]
    pub sound: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub score: f32,
    #[serde(default)]
    pub auto: bool,
    #[serde(default)]
    pub length: u32,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub file: String,
    #[serde(default)]
    pub why: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup: Option<CleanupStamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_id: Option<String>,
    #[serde(skip)]
    pub runtime_id: u64,
}

fn default_sound() -> String {
    "laughter".to_string()
}

impl HistoryEntry {
    /// False for a file that was only opened from elsewhere on the PC.
    pub fn in_library(&self) -> bool {
        self.runtime_id != 0
    }

    pub fn is_screenshot(&self) -> bool {
        is_image(Path::new(&self.file))
    }

    pub fn cleanup_deadline(&self, days: u32, earliest: i64) -> Option<i64> {
        if !matches!(days, 7 | 14 | 30)
            || self.favorite
            || self.is_edited()
            || self.is_manual_recording()
            || self.status != "saved"
        {
            return None;
        }
        let start = self.cleanup.as_ref()?.recorded;
        (start > 0).then(|| start.saturating_add(i64::from(days) * DAY).max(earliest))
    }

    pub fn is_manual_recording(&self) -> bool {
        self.source == "Manual recording"
    }

    pub fn is_imported(&self) -> bool {
        self.status == "imported"
    }

    pub fn is_edited(&self) -> bool {
        self.source == "Edited copy"
    }

    pub fn display_title(&self) -> String {
        if !self.title.trim().is_empty() {
            return self.title.clone();
        }
        if self.is_imported() {
            if let Some(name) = Path::new(&self.file).file_stem() {
                return name.to_string_lossy().into_owned();
            }
        }
        let app = self.game.trim();
        let app = if app.is_empty() { "Desktop" } else { app };
        match parse_entry_dt(&self.time) {
            Some(dt) => format!("{app} \u{00b7} {}", dt.format("%b %-d, %-I:%M %p")),
            None => app.to_owned(),
        }
    }

    pub fn search_text(&self, today: NaiveDate) -> String {
        let app = self.game.trim();
        let app = if app.is_empty() { "Desktop" } else { app };
        let name = Path::new(&self.file)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy();
        let mut text = format!("{} {} {} {}", self.title, app, self.time, name);
        if self.is_screenshot() {
            text.push_str(" screenshot screenshots screen shot");
        }
        if let Some(dt) = parse_entry_dt(&self.time) {
            text.push_str(
                &dt.format(" %A %B %-d %Y %b %-d, %-I:%M %p %m/%d/%Y %-m/%-d/%Y")
                    .to_string(),
            );
            match (today - dt.date()).num_days() {
                0 => text.push_str(" today"),
                1 => text.push_str(" yesterday"),
                _ => {}
            }
        }
        text.to_lowercase()
    }

    pub fn is_kept(&self) -> bool {
        matches!(
            self.status.as_str(),
            "saved" | "unchecked" | "bookmarked" | "imported"
        )
    }
}

pub fn load_history() -> Vec<HistoryEntry> {
    load_history_from(&version::history_path())
}

pub fn load_history_from(path: &Path) -> Vec<HistoryEntry> {
    recover_history(path).items
}

#[derive(Default)]
pub(super) struct Recovered {
    pub items: Vec<HistoryEntry>,
    /// The file was missing pieces, or its backup had to stand in for it.
    pub warning: bool,
    /// The file is there but could not be opened. Saving now would replace good data.
    pub unread: bool,
}

/// Another program can hold the file for a moment, so give it a few quick chances.
fn read_with_retry(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut tries = 0;
    loop {
        match fs::read(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound && tries < 4 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
            result => return result,
        }
    }
}

pub(super) fn recover_history(path: &Path) -> Recovered {
    let backup = path.with_extension("backup.json");
    let fallback = || {
        fs::read(&backup)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<HistoryEntry>>(&b).ok())
    };
    let raw = match read_with_retry(path) {
        Ok(bytes) => bytes,
        Err(e) => {
            let unread = e.kind() != std::io::ErrorKind::NotFound;
            return match fallback() {
                Some(items) => Recovered {
                    items,
                    warning: true,
                    unread,
                },
                None => Recovered {
                    items: vec![],
                    warning: unread,
                    unread,
                },
            };
        }
    };
    if let Ok(items) = serde_json::from_slice(&raw) {
        return Recovered {
            items,
            ..Default::default()
        };
    }
    let mut items = fallback().unwrap_or_default();
    // Parse each complete object independently so a malformed entry cannot hide later clips.
    let mut indexes: HashMap<_, _> = items
        .iter()
        .enumerate()
        .map(|(i, e)| ((e.file.clone(), e.time.clone()), i))
        .collect();
    let mut start = 0;
    let mut depth = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (i, byte) in raw.iter().copied().enumerate() {
        if escaped {
            escaped = false;
            continue;
        }
        match byte {
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            b'{' if !quoted => {
                if depth == 0 {
                    start = i;
                }
                depth += 1;
            }
            b'}' if !quoted && depth > 0 => {
                depth -= 1;
                if depth != 0 {
                    continue;
                }
                let Ok(entry) = serde_json::from_slice::<HistoryEntry>(&raw[start..=i]) else {
                    continue;
                };
                let key = (entry.file.clone(), entry.time.clone());
                if let Some(&index) = indexes.get(&key) {
                    items[index] = entry;
                } else {
                    indexes.insert(key, items.len());
                    items.push(entry);
                }
            }
            _ => (),
        }
    }
    Recovered {
        items,
        warning: true,
        unread: false,
    }
}

#[test]
fn damaged_history_keeps_complete_entries_and_original() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.json");
    fs::write(
        &path,
        br#"[{"time":"a","favorite":true},{"time":bad},{"time":"c","title":"} ok"},{"time":"b""#,
    )
    .unwrap();
    let Recovered {
        items,
        warning,
        unread,
    } = recover_history(&path);
    assert!(!unread);
    assert!(warning && items[0].favorite);
    assert_eq!(items[1].title, "} ok");
    assert!(save_history_to(&items, &path));
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    assert!(save_history_to(&items, &path));
    fs::write(&path, b"bad").unwrap();
    assert!(recover_history(&path).items[0].favorite);
}

pub fn save_history_to(items: &[HistoryEntry], path: &Path) -> bool {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    match fs::read(path) {
        Ok(previous) => {
            let dest = if serde_json::from_slice::<Vec<HistoryEntry>>(&previous).is_ok() {
                path.with_extension("backup.json")
            } else {
                path.with_extension(format!(
                    "damaged-{}.json",
                    Local::now().timestamp_nanos_opt().unwrap_or_default()
                ))
            };
            let stage = path.with_extension("backup.tmp");
            if fs::write(&stage, previous)
                .and_then(|_| super::winutil::replace_file_atomic(&stage, &dest))
                .is_err()
            {
                return false;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(_) => return false,
    }
    let tmp = path.with_extension("tmp");
    let result = serde_json::to_vec_pretty(items)
        .map_err(std::io::Error::other)
        .and_then(|json| fs::write(&tmp, json))
        .and_then(|_| super::winutil::replace_file_atomic(&tmp, path));
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        log::warn!("Couldn't save clip history: {}", e);
        return false;
    }
    true
}

fn parse_entry_dt(iso: &str) -> Option<NaiveDateTime> {
    NaiveDateTime::parse_from_str(iso, "%Y-%m-%dT%H:%M:%S")
        .ok()
        .or_else(|| {
            DateTime::parse_from_rfc3339(iso)
                .ok()
                .map(|d| d.naive_local())
        })
}

pub fn format_when(iso: &str) -> String {
    let Some(dt) = parse_entry_dt(iso) else {
        return iso.to_string();
    };
    let today = Local::now().date_naive();
    let delta = (today - dt.date()).num_days();
    let day = match delta {
        0 => "Today".to_string(),
        1 => "Yesterday".to_string(),
        _ => dt.format("%a %e %b").to_string().replace("  ", " "),
    };
    format!("{}, {}", day, dt.format("%-I:%M %p"))
}

const FAILED_RETRY_TTL: std::time::Duration = std::time::Duration::from_secs(2);
const MAX_NON_MISSING_FAILURES: u8 = 2;

enum AsyncCacheEntry<T> {
    Loading {
        gen: u64,
        non_missing_failures: u8,
    },
    Ready(T),
    Failed {
        at: std::time::Instant,
        missing: bool,
        non_missing_failures: u8,
    },
}

struct AsyncCacheState<T> {
    entries: HashMap<String, AsyncCacheEntry<T>>,
    /// Completed entries only. In-flight loads are never eviction candidates.
    last_used: HashMap<String, u64>,
    tick: u64,
    next_gen: u64,
    retry_ttl: std::time::Duration,
}

impl<T> Default for AsyncCacheState<T> {
    fn default() -> Self {
        Self {
            entries: HashMap::new(),
            last_used: HashMap::new(),
            tick: 0,
            next_gen: 0,
            retry_ttl: FAILED_RETRY_TTL,
        }
    }
}

enum CacheLookup<T> {
    Hit(T),
    Pending,
    StartLoad(u64),
    ProbeMissing(std::time::Instant),
}

impl<T: Clone> AsyncCacheState<T> {
    fn clear(&mut self) {
        self.entries.clear();
        self.last_used.clear();
    }

    fn invalidate(&mut self, path: &str) {
        self.entries.remove(path);
        self.last_used.remove(path);
    }

    fn touch(&mut self, path: &str) {
        self.tick += 1;
        self.last_used.insert(path.to_string(), self.tick);
    }

    /// Drop least-recently-used ready entries (never `keep`) until their total size,
    /// as measured by `bytes`, fits within `budget`.
    fn trim_ready_bytes(&mut self, keep: &str, budget: usize, bytes: impl Fn(&T) -> usize) {
        let mut total = 0usize;
        let mut victims: Vec<(u64, &String, usize)> = Vec::new();
        for (key, entry) in &self.entries {
            if let AsyncCacheEntry::Ready(val) = entry {
                let size = bytes(val);
                total += size;
                if key != keep {
                    victims.push((self.last_used.get(key).copied().unwrap_or(0), key, size));
                }
            }
        }
        if total <= budget {
            return;
        }
        victims.sort_unstable_by_key(|&(used, _, _)| used);
        let mut evict = Vec::new();
        for (_, key, size) in victims {
            if total <= budget {
                break;
            }
            total -= size;
            evict.push(key.clone());
        }
        for key in evict {
            self.invalidate(&key);
        }
    }

    fn lookup_or_start(&mut self, path: &str, max_entries: usize) -> CacheLookup<T> {
        let non_missing_failures = match self.entries.get(path) {
            Some(AsyncCacheEntry::Ready(val)) => {
                let hit = val.clone();
                self.touch(path);
                return CacheLookup::Hit(hit);
            }
            Some(AsyncCacheEntry::Loading { .. }) => return CacheLookup::Pending,
            Some(AsyncCacheEntry::Failed {
                at,
                missing,
                non_missing_failures,
            }) => {
                if *missing {
                    return CacheLookup::ProbeMissing(*at);
                }
                if *non_missing_failures >= MAX_NON_MISSING_FAILURES
                    || at.elapsed() < self.retry_ttl
                {
                    return CacheLookup::Pending;
                }
                *non_missing_failures
            }
            None => 0,
        };
        self.begin_load(path, max_entries, non_missing_failures)
            .map_or(CacheLookup::Pending, CacheLookup::StartLoad)
    }

    fn retry_after_return(
        &mut self,
        path: &str,
        expected_failed_at: std::time::Instant,
        max_entries: usize,
    ) -> Option<u64> {
        match self.entries.get(path) {
            Some(AsyncCacheEntry::Failed {
                at, missing: true, ..
            }) if *at == expected_failed_at => self.begin_load(path, max_entries, 0),
            None => self.begin_load(path, max_entries, 0),
            _ => None,
        }
    }

    fn begin_load(
        &mut self,
        path: &str,
        max_entries: usize,
        non_missing_failures: u8,
    ) -> Option<u64> {
        if self.entries.len() >= max_entries && !self.entries.contains_key(path) {
            // If every slot is loading, let the next UI pass retry.
            let oldest = self
                .last_used
                .iter()
                .min_by_key(|(_, tick)| **tick)?
                .0
                .clone();
            self.invalidate(&oldest);
        }
        self.last_used.remove(path);
        self.next_gen = self.next_gen.wrapping_add(1).max(1);
        let gen = self.next_gen;
        self.entries.insert(
            path.to_string(),
            AsyncCacheEntry::Loading {
                gen,
                non_missing_failures,
            },
        );
        Some(gen)
    }

    fn is_loading(&self, path: &str, gen: u64) -> bool {
        matches!(
            self.entries.get(path),
            Some(AsyncCacheEntry::Loading { gen: g, .. }) if *g == gen
        )
    }

    fn cancel_load(&mut self, path: &str, gen: u64) {
        if self.is_loading(path, gen) {
            self.entries.remove(path);
        }
    }

    fn finish_load(&mut self, path: String, gen: u64, value: Option<T>, missing: bool) {
        let Some(AsyncCacheEntry::Loading {
            gen: g,
            non_missing_failures,
        }) = self.entries.get(&path)
        else {
            return;
        };
        if *g != gen {
            return;
        }
        let next_failures = if missing {
            0
        } else {
            non_missing_failures.saturating_add(1)
        };
        self.touch(&path);
        let next = match value {
            Some(v) => AsyncCacheEntry::Ready(v),
            None => AsyncCacheEntry::Failed {
                at: std::time::Instant::now(),
                missing,
                non_missing_failures: next_failures,
            },
        };
        self.entries.insert(path, next);
    }
}

fn lookup_or_schedule<T: Clone>(
    inner: &Mutex<AsyncCacheState<T>>,
    key: &str,
    path: &str,
    max_entries: usize,
) -> (Option<T>, Option<u64>) {
    let lookup = inner.lock().lookup_or_start(key, max_entries);
    match lookup {
        CacheLookup::Hit(val) => (Some(val), None),
        CacheLookup::Pending => (None, None),
        CacheLookup::StartLoad(gen) => (None, Some(gen)),
        CacheLookup::ProbeMissing(failed_at) => {
            if !Path::new(path).is_file() {
                return (None, None);
            }
            let gen = inner.lock().retry_after_return(key, failed_at, max_entries);
            (None, gen)
        }
    }
}

/// Asynchronous cache for 40-bar `.wav` waveform envelopes shown in History.
#[derive(Clone)]
pub struct WavEnvelopeCache {
    inner: Arc<Mutex<AsyncCacheState<Vec<f32>>>>,
    tx: crossbeam_channel::Sender<(String, u64)>,
}

impl Default for WavEnvelopeCache {
    fn default() -> Self {
        Self::with_loader(|path| wav_envelope(path, 40))
    }
}

impl WavEnvelopeCache {
    const CAPACITY: usize = 128;

    fn with_loader(loader: impl Fn(&Path) -> Option<Vec<f32>> + Send + Sync + 'static) -> Self {
        let inner = Arc::new(Mutex::new(AsyncCacheState::<Vec<f32>>::default()));
        let (tx, rx) = crossbeam_channel::bounded::<(String, u64)>(Self::CAPACITY);
        let loader = Arc::new(loader);
        // Decoding is CPU-heavy. Share two workers across all cards.
        for index in 0..2 {
            let inner = inner.clone();
            let rx = rx.clone();
            let loader = loader.clone();
            if let Err(err) = std::thread::Builder::new()
                .name(format!("wav-env-{index}"))
                .spawn(move || {
                    while let Ok((path, gen)) = rx.recv() {
                        if !inner.lock().is_loading(&path, gen) {
                            continue;
                        }
                        let p = Path::new(&path);
                        let existed_before = p.is_file();
                        let env = loader(p);
                        let missing = env.is_none() && (!existed_before || !p.is_file());
                        inner.lock().finish_load(path, gen, env, missing);
                    }
                })
            {
                log::warn!("Could not start waveform worker: {err}");
            }
        }
        Self { inner, tx }
    }

    pub fn invalidate(&self, path: &str) {
        self.inner.lock().invalidate(path);
    }

    pub fn get_or_load(&self, path: &str) -> Option<Vec<f32>> {
        let lower = path.to_lowercase();
        if !AUDIO_EXTS.iter().any(|ext| lower.ends_with(ext)) {
            return None;
        }
        let (hit, job_gen) = lookup_or_schedule(&self.inner, path, path, Self::CAPACITY);
        if hit.is_some() {
            return hit;
        }
        let gen = job_gen?;

        // Never block rendering on a full queue. The next lookup can retry.
        if self.tx.try_send((path.to_owned(), gen)).is_err() {
            self.inner.lock().cancel_load(path, gen);
        }
        None
    }
}

/// Lengths of files whose history entry has none, such as imported videos.
/// Read on one background worker, only for cards that are actually drawn.
pub struct ClipLengthCache {
    inner: Arc<Mutex<AsyncCacheState<u32>>>,
    tx: crossbeam_channel::Sender<(String, u64)>,
}

impl Default for ClipLengthCache {
    fn default() -> Self {
        Self::with_loader(super::edit::media_length)
    }
}

impl ClipLengthCache {
    const CAPACITY: usize = 1024;

    fn with_loader(loader: impl Fn(&Path) -> Option<u32> + Send + 'static) -> Self {
        let inner = Arc::new(Mutex::new(AsyncCacheState::<u32>::default()));
        let (tx, rx) = crossbeam_channel::bounded::<(String, u64)>(Self::CAPACITY);
        let state = inner.clone();
        if let Err(err) = std::thread::Builder::new()
            .name("clip-lengths".into())
            .spawn(move || {
                while let Ok((path, gen)) = rx.recv() {
                    if !state.lock().is_loading(&path, gen) {
                        continue;
                    }
                    let length = loader(Path::new(&path));
                    let missing = length.is_none() && !Path::new(&path).is_file();
                    state.lock().finish_load(path, gen, length, missing);
                }
            })
        {
            log::warn!("Could not start clip length worker: {err}");
        }
        Self { inner, tx }
    }

    pub fn invalidate(&self, path: &str) {
        self.inner.lock().invalidate(path);
    }

    pub fn get_or_load(&self, path: &str) -> Option<u32> {
        let (hit, job_gen) = lookup_or_schedule(&self.inner, path, path, Self::CAPACITY);
        if hit.is_some() {
            return hit;
        }
        let gen = job_gen?;
        if self.tx.try_send((path.to_owned(), gen)).is_err() {
            self.inner.lock().cancel_load(path, gen);
        }
        None
    }
}

/// Decode widths for video thumbnails. Cards ask for the smallest width that covers
/// their on-screen size in physical pixels, so small Library cards stay cheap while
/// large Home cards and high-DPI screens still get a sharp frame.
pub const THUMB_WIDTH_TIERS: [usize; 4] = [480, 960, 1440, 1920];
/// Width used when the display size is unknown (e.g. prewarming a just-saved clip).
pub const THUMB_DEFAULT_WIDTH: usize = THUMB_WIDTH_TIERS[1];

/// Smallest thumbnail tier at least `display_px` physical pixels wide (capped at the largest).
pub fn thumbnail_tier(display_px: f32) -> usize {
    let need = if display_px.is_finite() {
        display_px.ceil().max(0.0) as usize
    } else {
        0
    };
    THUMB_WIDTH_TIERS
        .iter()
        .copied()
        .find(|&w| w >= need)
        .unwrap_or(THUMB_WIDTH_TIERS[THUMB_WIDTH_TIERS.len() - 1])
}

/// Upper bound on decoded RGBA held by `VideoThumbnailCache` (the newest frame is
/// always kept even if it alone exceeds this). A 1920px tier frame is ~8 MB.
const THUMB_CACHE_BYTES: usize = 48 * 1024 * 1024;

fn thumb_key(path: &str, width: usize) -> String {
    format!("{path}|{width}")
}

/// Asynchronous cache for decoded video clip thumbnails shown in History & Preview.
/// Two workers bound simultaneous decoder sessions while keeping the UI responsive.
#[derive(Clone)]
pub struct VideoThumbnailCache {
    disk: Option<Arc<DiskCache>>,
    inner: Arc<Mutex<AsyncCacheState<Arc<VideoThumbnail>>>>,
    tx: crossbeam_channel::Sender<(String, String, usize, u64)>,
}

impl Default for VideoThumbnailCache {
    fn default() -> Self {
        let disk = if cfg!(test) || version::design_preview() {
            None
        } else {
            directories::BaseDirs::new().map(|base| {
                DiskCache::new(
                    base.cache_dir()
                        .join(version::APP_NAME)
                        .join("thumbnails-v1"),
                )
            })
        };
        Self::with_disk(disk, |path, width| {
            if !is_image(path) {
                return extract_video_thumbnail(path, width);
            }
            let image = image::open(path).ok()?;
            let edge = width as u32;
            let rgba = if image.width() > edge || image.height() > edge {
                image.thumbnail(edge, edge).into_rgba8()
            } else {
                image.into_rgba8()
            };
            Some(VideoThumbnail {
                width: rgba.width() as usize,
                height: rgba.height() as usize,
                rgba: rgba.into_raw(),
            })
        })
    }
}

impl VideoThumbnailCache {
    #[cfg(test)]
    fn with_loader<F>(loader: F) -> Self
    where
        F: Fn(&Path, usize) -> Option<VideoThumbnail> + Send + Sync + 'static,
    {
        Self::with_disk(None, loader)
    }

    fn with_disk<F>(disk: Option<DiskCache>, loader: F) -> Self
    where
        F: Fn(&Path, usize) -> Option<VideoThumbnail> + Send + Sync + 'static,
    {
        let inner = Arc::new(Mutex::new(AsyncCacheState::<Arc<VideoThumbnail>>::default()));
        let (tx, rx) = crossbeam_channel::unbounded::<(String, String, usize, u64)>();
        let loader = Arc::new(loader);
        let disk = disk.map(Arc::new);
        for index in 0..2 {
            let inner = inner.clone();
            let loader = loader.clone();
            let disk = disk.clone();
            let rx = rx.clone();
            std::thread::Builder::new()
                .name(format!("video-thumbs-{index}"))
                .spawn(move || {
                    while let Ok((key, path, width, gen)) = rx.recv() {
                        if !inner.lock().is_loading(&key, gen) {
                            continue;
                        }
                        let p = Path::new(&path);
                        let existed_before = p.is_file();
                        let entry = disk.as_ref().and_then(|d| d.entry(p, width));
                        let cached = entry.as_ref().and_then(|e| e.read());
                        let hit = cached.is_some();
                        let thumb = cached.or_else(|| loader(p, width));
                        let missing = thumb.is_none() && (!existed_before || !p.is_file());
                        let pending = match (&disk, &entry, &thumb) {
                            (Some(d), Some(e), Some(t)) if !hit => d.prepare(e, t),
                            _ => None,
                        };
                        let mut st = inner.lock();
                        if !st.is_loading(&key, gen) {
                            continue;
                        }
                        // Publish only after checking the generation. An invalidation during
                        // decoding must also discard the temporary disk copy.
                        if let (Some(e), Some(temp)) = (entry, pending) {
                            e.publish(temp);
                        }
                        st.finish_load(key.clone(), gen, thumb.map(Arc::new), missing);
                        st.trim_ready_bytes(&key, THUMB_CACHE_BYTES, |t| t.rgba.len());
                    }
                })
                .ok();
        }
        Self { inner, tx, disk }
    }

    pub fn clear(&self) {
        self.inner.lock().clear();
    }

    pub fn invalidate(&self, path: &str) {
        let mut inner = self.inner.lock();
        for width in THUMB_WIDTH_TIERS {
            inner.invalidate(&thumb_key(path, width));
            if let Some(disk) = &self.disk {
                disk.remove(Path::new(path), width);
            }
        }
    }

    pub fn get_or_load(&self, path: &str) -> Option<Arc<VideoThumbnail>> {
        self.get_or_load_sized(path, THUMB_DEFAULT_WIDTH)
    }

    /// Like `get_or_load`, but decodes at the tier covering `width` physical pixels.
    pub fn get_or_load_sized(&self, path: &str, width: usize) -> Option<Arc<VideoThumbnail>> {
        let lower = path.to_lowercase();
        if !VIDEO_EXTS.iter().any(|ext| lower.ends_with(ext)) && !is_image(Path::new(path)) {
            return None;
        }
        let width = thumbnail_tier(width as f32);
        let key = thumb_key(path, width);
        let (hit, job_gen) = lookup_or_schedule(&self.inner, &key, path, 48);
        if hit.is_some() {
            return hit;
        }
        let gen = job_gen?;
        if self
            .tx
            .send((key.clone(), path.to_string(), width, gen))
            .is_err()
        {
            self.inner.lock().cancel_load(&key, gen);
        }
        None
    }
}

/// Storage snapshot for the clips folder: bytes used by recordings and remaining disk space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageSummary {
    pub used_bytes: u64,
    pub free_bytes: Option<u64>,
}

pub(super) fn is_clip_media_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let lower = format!(".{}", ext.to_ascii_lowercase());
    AUDIO_EXTS.contains(&lower.as_str()) || VIDEO_EXTS.contains(&lower.as_str())
}

fn sum_clip_bytes(dir: &Path, depth: u8) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_file() {
            if is_clip_media_file(&path) || is_image(&path) {
                if let Ok(meta) = entry.metadata() {
                    total = total.saturating_add(meta.len());
                }
            }
        } else if ft.is_dir() && depth < 3 {
            total = total.saturating_add(sum_clip_bytes(&path, depth + 1));
        }
    }
    total
}

/// Measure total recording storage inside `folder` and remaining disk space on its volume.
pub fn measure_clips_storage(folder: &Path) -> StorageSummary {
    let used_bytes = if folder.is_dir() {
        sum_clip_bytes(folder, 0)
    } else {
        0
    };
    let free_bytes = super::winutil::disk_free_space_bytes(folder);
    StorageSummary {
        used_bytes,
        free_bytes,
    }
}

type StorageJob = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct StorageCacheInner {
    worker: Option<crossbeam_channel::Sender<StorageJob>>,
    folder: std::path::PathBuf,
    summary: Option<StorageSummary>,
    updated_at: Option<std::time::Instant>,
    refreshing: bool,
    generation: u64,
}

/// Asynchronous cache for clips folder storage usage and free disk space.
#[derive(Clone, Default)]
pub struct StorageCache {
    inner: Arc<Mutex<StorageCacheInner>>,
}

impl StorageCache {
    pub fn invalidate(&self) {
        let mut st = self.inner.lock();
        st.updated_at = None;
        st.generation = st.generation.wrapping_add(1);
    }

    pub fn get_or_refresh(&self, folder: &Path) -> Option<StorageSummary> {
        self.get_or_refresh_with(folder, measure_clips_storage)
    }

    fn get_or_refresh_with<F>(&self, folder: &Path, measure: F) -> Option<StorageSummary>
    where
        F: FnOnce(&Path) -> StorageSummary + Send + 'static,
    {
        // Saves, edits and deletions invalidate immediately. Only external changes
        // need a periodic folder walk while Library or Storage is open.
        const TTL: std::time::Duration = std::time::Duration::from_secs(120);
        let mut st = self.inner.lock();
        let same_folder = st.folder == folder;
        let fresh = same_folder && st.updated_at.is_some_and(|at| at.elapsed() < TTL);
        let cached = if same_folder { st.summary } else { None };
        if !fresh && !st.refreshing {
            st.folder = folder.to_path_buf();
            if !same_folder {
                st.summary = None;
                st.updated_at = None;
                st.generation = st.generation.wrapping_add(1);
            }
            let gen = st.generation;
            st.refreshing = true;
            let folder_owned = folder.to_path_buf();
            let inner = Arc::clone(&self.inner);
            // Start lazily. The receiver exits when the last cache handle drops.
            if st.worker.is_none() {
                let (tx, rx) = crossbeam_channel::bounded::<StorageJob>(1);
                if std::thread::Builder::new()
                    .name("clip-storage".to_string())
                    .spawn(move || {
                        while let Ok(job) = rx.recv() {
                            job();
                        }
                    })
                    .is_ok()
                {
                    st.worker = Some(tx);
                }
            }
            let job = Box::new(move || {
                let summary = measure(&folder_owned);
                let mut st = inner.lock();
                if st.folder == folder_owned && st.generation == gen {
                    st.summary = Some(summary);
                    st.updated_at = Some(std::time::Instant::now());
                }
                st.refreshing = false;
            });
            if st
                .worker
                .as_ref()
                .is_none_or(|tx| tx.try_send(job).is_err())
            {
                st.worker = None;
                st.refreshing = false;
                st.updated_at = Some(std::time::Instant::now());
            }
        }
        cached
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn openable_file_takes_the_first_supported_file() {
        let dir = tempfile::tempdir().unwrap();
        let make = |name: &str| {
            let path = dir.path().join(name);
            fs::write(&path, b"x").unwrap();
            path
        };
        let (notes, clip, photo) = (
            make("notes.txt"),
            make("クリップ 1.MP4"),
            make("photo.JPEG"),
        );
        let folder = dir.path().join("folder.mp4");
        fs::create_dir(&folder).unwrap();
        let missing = dir.path().join("gone.wav");

        let mixed = [
            notes.clone(),
            folder.clone(),
            missing.clone(),
            clip.clone(),
            photo.clone(),
        ];
        assert_eq!(openable_file(&mixed), Ok(clip.as_path()));
        assert_eq!(openable_file(&[photo.clone()]), Ok(photo.as_path()));
        for bad in [
            vec![],
            vec![notes],
            vec![folder],
            vec![dir.path().to_path_buf()],
            vec!["clip.mp4".into()],
            vec![r"\\.\pipe\x.mp4".into()],
            vec!["//./pipe/x.mp4".into()],
            vec![r"\\?\pipe\x.mp4".into()],
            vec![r"\\?\GLOBALROOT\x.mp4".into()],
        ] {
            assert!(
                openable_file(&bad).unwrap_err().contains("can't open"),
                "{bad:?}"
            );
        }
        assert!(openable_file(&[missing])
            .unwrap_err()
            .contains("Couldn't find"));
        for ext in media_extensions() {
            let path = make(&format!("a{ext}"));
            assert_eq!(openable_file(&[path.clone()]), Ok(path.as_path()));
        }
    }

    #[test]
    fn opened_files_reuse_their_library_entry_and_others_stay_outside() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("Holiday.mp4");
        fs::write(&clip, b"video").unwrap();
        let outside = entry_for_file(&clip, &[]);
        assert!(!outside.in_library() && !outside.is_screenshot());
        assert_eq!(outside.display_title(), "Holiday");
        assert!(parse_entry_dt(&outside.time).is_some());

        let saved = HistoryEntry {
            title: "Goal".into(),
            favorite: true,
            runtime_id: 7,
            status: "saved".into(),
            ..outside
        };
        let shouted = PathBuf::from(clip.to_string_lossy().to_uppercase());
        assert_eq!(entry_for_file(&shouted, &[saved.clone()]).runtime_id, 7);
        let link = dir.path().join("Same file.mp4");
        fs::hard_link(&clip, &link).unwrap();
        assert_eq!(entry_for_file(&link, &[saved.clone()]).title, "Goal");
        let dropped = HistoryEntry {
            status: "discarded".into(),
            ..saved
        };
        assert!(!entry_for_file(&clip, &[dropped]).in_library());
    }

    #[test]
    fn all_clips_survive_reload_beyond_old_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let old: HistoryEntry = serde_json::from_str(r#"{"time":"old","status":"saved"}"#).unwrap();
        assert!(!old.favorite);
        let mut history = vec![old; 1000];
        history[0].favorite = true;
        for entry in &mut history[..600] {
            entry.game = "Roblox".into();
        }
        assert!(save_history_to(&history, &path));
        let loaded = load_history_from(&path);
        assert!(loaded[0].favorite);
        assert_eq!(loaded.len(), 1000);
        assert_eq!(loaded.iter().filter(|e| e.game == "Roblox").count(), 600);
        assert!(loaded.iter().all(|e| e.cleanup_deadline(30, 0).is_none()));
    }

    #[test]
    fn test_history_roundtrip_and_stats() {
        let dir = tempdir().unwrap();
        let p = dir.path().join("history.json");
        let now = Local::now().format("%Y-%m-%dT%H:%M:%S").to_string();
        let items = vec![
            HistoryEntry {
                time: now.clone(),
                sound: "laughter".into(),
                source: "Your mic".into(),
                game: "Valorant".into(),
                score: 0.72,
                auto: false,
                length: 30,
                status: "saved".into(),
                file: "clip1.wav".into(),
                why: String::new(),
                favorite: false,
                cleanup: None,
                file_id: None,
                title: String::new(),
                runtime_id: 1,
            },
            HistoryEntry {
                time: now,
                sound: "laughter".into(),
                source: "Your mic".into(),
                game: "Valorant".into(),
                score: 0.40,
                auto: false,
                length: 0,
                status: "not_funny".into(),
                file: String::new(),
                why: String::new(),
                favorite: false,
                cleanup: None,
                file_id: None,
                title: String::new(),
                runtime_id: 2,
            },
        ];
        save_history_to(&items, &p);
        let loaded = load_history_from(&p);
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded.iter().filter(|e| e.is_kept()).count(), 1);
        assert!(loaded
            .iter()
            .any(|e| e.game == "Valorant" && (e.score - 0.72).abs() < 1e-4));
    }

    #[test]
    fn display_title_uses_readable_app_and_time() {
        let mut entry: HistoryEntry = serde_json::from_str(
            r#"{"time":"2026-12-11T15:39:04","game":"PowerPoint","status":"saved"}"#,
        )
        .unwrap();
        assert_eq!(entry.display_title(), "PowerPoint \u{00b7} Dec 11, 3:39 PM");

        entry.game.clear();
        assert_eq!(entry.display_title(), "Desktop \u{00b7} Dec 11, 3:39 PM");

        entry.title = "Custom highlight".into();
        assert_eq!(entry.display_title(), "Custom highlight");
    }

    #[test]
    fn measure_clips_storage_counts_media_and_disk_space() {
        let dir = tempdir().unwrap();
        let sub = dir.path().join("Desktop");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("a.mp4"), vec![0u8; 1000]).unwrap();
        fs::write(sub.join("b.wav"), vec![0u8; 250]).unwrap();
        fs::write(sub.join("ignore.txt"), vec![0u8; 9999]).unwrap();
        fs::write(sub.join("external.png"), vec![0u8; 9999]).unwrap();
        let shots = dir.path().join("Screenshots");
        fs::create_dir(&shots).unwrap();
        fs::write(shots.join("one.jpg"), vec![0u8; 50]).unwrap();
        fs::write(shots.join("two.png"), vec![0u8; 100]).unwrap();

        let summary = measure_clips_storage(dir.path());
        assert_eq!(summary.used_bytes, 11399);
        assert!(summary.free_bytes.is_some_and(|free| free > 0));
    }

    #[test]
    fn storage_reuses_worker_and_skips_repeated_folder_walks() {
        use std::time::{Duration, Instant};
        let dir = tempdir().unwrap();
        let cache = StorageCache::default();
        let scan = || {
            let (tx, rx) = crossbeam_channel::bounded(1);
            cache.get_or_refresh_with(dir.path(), move |folder| {
                tx.send(std::thread::current().id()).unwrap();
                measure_clips_storage(folder)
            });
            let id = rx.recv_timeout(Duration::from_secs(2)).unwrap();
            let start = Instant::now();
            while cache.inner.lock().refreshing {
                assert!(start.elapsed() < Duration::from_secs(2));
                std::thread::sleep(Duration::from_millis(5));
            }
            id
        };
        let worker = scan();
        cache.inner.lock().updated_at = Some(Instant::now() - Duration::from_secs(60));
        assert!(cache.get_or_refresh(dir.path()).is_some());
        assert!(cache.inner.lock().updated_at.unwrap().elapsed() >= Duration::from_secs(60));
        cache.invalidate();
        assert_eq!(scan(), worker);
        cache.inner.lock().updated_at = Some(Instant::now() - Duration::from_secs(121));
        assert_eq!(scan(), worker);
    }

    #[test]
    fn storage_and_cache_reflect_video_moved_out_and_returned_to_same_path() {
        let clips_dir = tempdir().unwrap();
        let outside_dir = tempdir().unwrap();
        let game_dir = clips_dir.path().join("Valorant");
        fs::create_dir_all(&game_dir).unwrap();

        let video_path = game_dir.join("Valorant_2026-12-13_13-00-00.mp4");
        let outside_path = outside_dir.path().join("Valorant_2026-12-13_13-00-00.mp4");
        let keep_path = game_dir.join("other.mp4");
        fs::write(&video_path, vec![1u8; 4096]).unwrap();
        fs::write(&keep_path, vec![2u8; 1024]).unwrap();

        assert_eq!(measure_clips_storage(clips_dir.path()).used_bytes, 5120);

        // Move video outside the clips folder.
        fs::rename(&video_path, &outside_path).unwrap();
        assert_eq!(measure_clips_storage(clips_dir.path()).used_bytes, 1024);

        // Start a storage refresh while the video is outside, pause it mid-flight,
        // return the video to the exact same path, and invalidate before the stale scan finishes.
        let cache = StorageCache::default();
        let (entered_tx, entered_rx) = crossbeam_channel::bounded::<()>(1);
        let (release_tx, release_rx) = crossbeam_channel::bounded::<()>(1);
        assert_eq!(
            cache.get_or_refresh_with(clips_dir.path(), move |folder| {
                let stale = measure_clips_storage(folder);
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                stale
            }),
            None
        );
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("initial storage scan should start");

        // Return video to exact same path and invalidate while the stale scan is still running.
        fs::rename(&outside_path, &video_path).unwrap();
        assert_eq!(measure_clips_storage(clips_dir.path()).used_bytes, 5120);
        cache.invalidate();
        let _ = release_tx.send(());

        // Wait until the invalidated stale scan exits and the cache refreshes to 5120 bytes.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let mut refreshed = None;
        while std::time::Instant::now() < deadline {
            if let Some(summary) = cache.get_or_refresh(clips_dir.path()) {
                if summary.used_bytes == 5120 {
                    refreshed = Some(summary);
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            refreshed.map(|s| s.used_bytes),
            Some(5120),
            "StorageCache must discard stale pre-return scan and refresh to returned bytes"
        );
    }

    #[test]
    fn thumbnails_survive_clear_and_restart_and_reject_stale_or_damaged_entries() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempdir().unwrap();
        let root = dir.path().join("cache");
        let path = dir.path().join("sample.mp4");
        fs::write(&path, b"video").unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let open = || {
            let counter = calls.clone();
            VideoThumbnailCache::with_disk(Some(DiskCache::new(root.clone())), move |p, _| {
                counter.fetch_add(1, Ordering::SeqCst);
                let byte = *fs::read(p).ok()?.first()?;
                Some(VideoThumbnail {
                    width: 2,
                    height: 1,
                    rgba: vec![byte; 8],
                })
            })
        };
        let get = |cache: &VideoThumbnailCache, width| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                if let Some(t) = cache.get_or_load_sized(path.to_str().unwrap(), width) {
                    let again = cache
                        .get_or_load_sized(path.to_str().unwrap(), width)
                        .unwrap();
                    assert!(Arc::ptr_eq(&t, &again));
                    return t.rgba.clone();
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        let cache = open();
        assert_eq!(get(&cache, 480), vec![b'v'; 8]);
        cache.clear();
        assert_eq!(get(&cache, 480), vec![b'v'; 8]);
        drop(cache);
        let cache = open();
        assert_eq!(get(&cache, 480), vec![b'v'; 8]);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let file = fs::read_dir(&root).unwrap().next().unwrap().unwrap().path();
        let mut damaged = fs::read(&file).unwrap();
        *damaged.last_mut().unwrap() ^= 1;
        fs::write(file, damaged).unwrap();
        cache.clear();
        assert_eq!(get(&cache, 480), vec![b'v'; 8]);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        fs::write(&path, b"changed").unwrap();
        cache.clear();
        assert_eq!(get(&cache, 480), vec![b'c'; 8]);
        assert_eq!(get(&cache, 960), vec![b'c'; 8]);
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        cache.invalidate(path.to_str().unwrap());
        assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    }

    #[test]
    fn clip_lengths_load_in_the_background_and_refresh_when_a_file_changes() {
        use std::sync::atomic::{AtomicU32, Ordering};
        let length = Arc::new(AtomicU32::new(1093));
        let source = length.clone();
        let cache = ClipLengthCache::with_loader(move |_| Some(source.load(Ordering::SeqCst)));
        let wait = || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if let Some(found) = cache.get_or_load("imported.mp4") {
                    return found;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        assert_eq!(wait(), 1093);
        length.store(20, Ordering::SeqCst);
        assert_eq!(wait(), 1093);
        cache.invalidate("imported.mp4");
        assert_eq!(wait(), 20);
    }

    #[test]
    fn thumbnail_workers_can_decode_two_different_clips_concurrently() {
        use std::time::Duration;
        let (entered, started) = crossbeam_channel::unbounded();
        let (release, wait) = crossbeam_channel::unbounded::<()>();
        let cache = VideoThumbnailCache::with_loader(move |_, _| {
            entered.send(()).unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(5));
            None
        });
        cache.get_or_load("first.mp4");
        cache.get_or_load("second.mp4");
        for _ in 0..2 {
            started.recv_timeout(Duration::from_secs(2)).unwrap();
        }
        drop(release);
    }

    #[test]
    fn screenshot_thumbnails_keep_aspect_ratio_for_both_formats() {
        let dir = tempdir().unwrap();
        let cache = VideoThumbnailCache::default();
        for file in ["capture.jpg", "capture.png"] {
            let path = dir.path().join(file);
            image::RgbImage::new(640, 360).save(&path).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                if let Some(thumb) = cache.get_or_load_sized(path.to_str().unwrap(), 480) {
                    assert_eq!((thumb.width, thumb.height), (480, 270));
                    assert_eq!(thumb.rgba.len(), 480 * 270 * 4);
                    break;
                }
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }

    #[test]
    fn video_thumbnail_cache_recovers_after_move_out_and_return_to_same_path() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let clips_dir = tempdir().unwrap();
        let outside_dir = tempdir().unwrap();
        let video_path = clips_dir.path().join("clip.mp4");
        let outside_path = outside_dir.path().join("clip.mp4");
        let path_str = video_path.to_string_lossy().into_owned();

        let calls = Arc::new(AtomicUsize::new(0));
        let calls_bg = Arc::clone(&calls);
        let cache = VideoThumbnailCache::with_loader(move |p, _| {
            calls_bg.fetch_add(1, Ordering::SeqCst);
            if p.is_file() {
                Some(VideoThumbnail {
                    width: 2,
                    height: 2,
                    rgba: vec![255; 16],
                })
            } else {
                None
            }
        });

        // Start with the video moved outside its folder.
        fs::write(&outside_path, b"fake mp4").unwrap();
        assert!(cache.get_or_load(&path_str).is_none());

        // Wait for the failed missing-file load to finish.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if calls.load(Ordering::SeqCst) >= 1 {
                let is_failed = matches!(
                    cache
                        .inner
                        .lock()
                        .entries
                        .get(&thumb_key(&path_str, THUMB_DEFAULT_WIDTH)),
                    Some(AsyncCacheEntry::Failed { missing: true, .. })
                );
                if is_failed {
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Repeated lookups while still missing must not spam background decodes.
        assert!(cache.get_or_load(&path_str).is_none());
        assert!(cache.get_or_load(&path_str).is_none());
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Return the video to the exact same path: cache must recover automatically without clear().
        fs::rename(&outside_path, &video_path).unwrap();
        let mut loaded = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if let Some(thumb) = cache.get_or_load(&path_str) {
                loaded = Some(thumb);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let thumb = loaded.expect("thumbnail cache should recover once video returns");
        assert_eq!((thumb.width, thumb.height), (2, 2));
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Per-path invalidate forces a fresh load without dropping unrelated cached entries.
        let other_path = clips_dir.path().join("other.mp4");
        fs::write(&other_path, b"other").unwrap();
        let other_str = other_path.to_string_lossy().into_owned();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if cache.get_or_load(&other_str).is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(cache.get_or_load(&other_str).is_some());

        cache.invalidate(&path_str);
        assert!(cache.get_or_load(&other_str).is_some());
        let mut reloaded = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if let Some(thumb) = cache.get_or_load(&path_str) {
                reloaded = Some(thumb);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(reloaded.is_some());
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn video_thumbnail_cache_invalidate_drops_stale_in_flight_failure() {
        let clips_dir = tempdir().unwrap();
        let video_path = clips_dir.path().join("racy.mp4");
        let path_str = video_path.to_string_lossy().into_owned();

        let (entered_tx, entered_rx) = crossbeam_channel::bounded::<()>(1);
        let (release_tx, release_rx) = crossbeam_channel::bounded::<()>(1);
        let first_attempt = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let first_bg = Arc::clone(&first_attempt);
        let cache = VideoThumbnailCache::with_loader(move |p, _| {
            if first_bg.swap(false, std::sync::atomic::Ordering::SeqCst) {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
                None
            } else if p.is_file() {
                Some(VideoThumbnail {
                    width: 4,
                    height: 3,
                    rgba: vec![128; 4 * 3 * 4],
                })
            } else {
                None
            }
        });

        // Kick off an in-flight decode while file is missing.
        assert!(cache.get_or_load(&path_str).is_none());
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("first decode attempt should start");

        // File returns, caller invalidates and requests a fresh load before attempt 1 finishes.
        fs::write(&video_path, b"returned mp4").unwrap();
        cache.invalidate(&path_str);
        assert!(cache.get_or_load(&path_str).is_none());
        let _ = release_tx.send(());

        let mut loaded = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if let Some(thumb) = cache.get_or_load(&path_str) {
                loaded = Some(thumb);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let thumb = loaded.expect("stale in-flight failure must not overwrite post-return load");
        assert_eq!((thumb.width, thumb.height), (4, 3));
    }

    #[test]
    fn waveform_workers_limit_parallelism_and_skip_invalidated_jobs() {
        use std::time::Duration;
        let (started, events) = crossbeam_channel::unbounded();
        let (release, gate) = crossbeam_channel::unbounded();
        let timeout = Duration::from_secs(3);
        let cache = WavEnvelopeCache::with_loader(move |path| {
            started.send(path.to_owned()).unwrap();
            gate.recv_timeout(timeout).unwrap();
            Some(vec![0.5; 40])
        });
        for path in ["a.wav", "b.wav", "removed.wav", "last.wav"] {
            assert!(cache.get_or_load(path).is_none());
        }
        let mut first = [
            events.recv_timeout(timeout).unwrap(),
            events.recv_timeout(timeout).unwrap(),
        ];
        first.sort();
        assert_eq!(first, [Path::new("a.wav"), Path::new("b.wav")]);
        assert!(events.recv_timeout(Duration::from_millis(100)).is_err());
        cache.invalidate("removed.wav");
        release.send(()).unwrap();
        assert_eq!(events.recv_timeout(timeout).unwrap(), Path::new("last.wav"));
        release.send(()).unwrap();
        release.send(()).unwrap();
        let deadline = std::time::Instant::now() + timeout;
        for path in ["a.wav", "b.wav", "last.wav"] {
            while cache.get_or_load(path).is_none() {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        assert!(!cache.inner.lock().entries.contains_key("removed.wav"));
    }

    #[test]
    fn wav_envelope_cache_recovers_after_move_out_and_return_to_same_path() {
        let clips_dir = tempdir().unwrap();
        let outside_dir = tempdir().unwrap();
        let wav_path = clips_dir.path().join("clip.wav");
        let outside_path = outside_dir.path().join("clip.wav");
        let path_str = wav_path.to_string_lossy().into_owned();

        // Create a valid tiny PCM16 WAV file in the outside directory first.
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 8000,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        {
            let mut writer = hound::WavWriter::create(&outside_path, spec).unwrap();
            for i in 0..800 {
                let sample = ((i as f32 * 0.1).sin() * 12_000.0) as i16;
                writer.write_sample(sample).unwrap();
            }
            writer.finalize().unwrap();
        }

        let cache = WavEnvelopeCache::default();
        assert!(cache.get_or_load(&path_str).is_none());

        // Wait for the failed missing-file attempt to settle.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if matches!(
                cache.inner.lock().entries.get(&path_str),
                Some(AsyncCacheEntry::Failed { missing: true, .. })
            ) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(matches!(
            cache.inner.lock().entries.get(&path_str),
            Some(AsyncCacheEntry::Failed { missing: true, .. })
        ));

        // Return WAV file to exact same path and verify automatic recovery.
        fs::rename(&outside_path, &wav_path).unwrap();
        let mut loaded = None;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if let Some(env) = cache.get_or_load(&path_str) {
                loaded = Some(env);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let env = loaded.expect("WavEnvelopeCache should recover after file returns");
        assert_eq!(env.len(), 40);

        cache.invalidate(&path_str);
        assert!(!cache.inner.lock().entries.contains_key(&path_str));
    }

    #[test]
    fn corrupt_media_bounds_retries_until_invalidate_or_clear() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        let clips_dir = tempdir().unwrap();
        let corrupt_path = clips_dir.path().join("corrupt.mp4");
        let corrupt_str = corrupt_path.to_string_lossy().into_owned();
        fs::write(&corrupt_path, b"not a valid mp4").unwrap();

        let calls = Arc::new(AtomicUsize::new(0));
        let allow_decode = Arc::new(AtomicBool::new(false));
        let calls_bg = Arc::clone(&calls);
        let allow_bg = Arc::clone(&allow_decode);
        let cache = VideoThumbnailCache::with_loader(move |p, _| {
            calls_bg.fetch_add(1, Ordering::SeqCst);
            if p.is_file() && allow_bg.load(Ordering::SeqCst) {
                Some(VideoThumbnail {
                    width: 2,
                    height: 2,
                    rgba: vec![200; 16],
                })
            } else {
                None
            }
        });
        cache.inner.lock().retry_ttl = Duration::from_millis(25);

        let wait_non_missing_failures = |expected: u8| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                let matched = matches!(
                    cache
                        .inner
                        .lock()
                        .entries
                        .get(&thumb_key(&corrupt_str, THUMB_DEFAULT_WIDTH)),
                    Some(AsyncCacheEntry::Failed {
                        missing: false,
                        non_missing_failures,
                        ..
                    }) if *non_missing_failures == expected
                );
                if matched {
                    return;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            panic!("timed out waiting for non_missing_failures == {expected}");
        };

        // Initial decode attempt fails on present-but-corrupt media.
        assert!(cache.get_or_load(&corrupt_str).is_none());
        wait_non_missing_failures(1);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Before retry TTL elapses, no retry is scheduled.
        assert!(cache.get_or_load(&corrupt_str).is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // After retry TTL elapses, exactly one retry runs.
        std::thread::sleep(Duration::from_millis(40));
        assert!(cache.get_or_load(&corrupt_str).is_none());
        wait_non_missing_failures(2);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Even well after retry TTL elapses again, corrupt media does not keep retrying.
        std::thread::sleep(Duration::from_millis(50));
        assert!(cache.get_or_load(&corrupt_str).is_none());
        assert!(cache.get_or_load(&corrupt_str).is_none());
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        // Explicit invalidate resets the failure bound so a repaired/replaced file loads.
        allow_decode.store(true, Ordering::SeqCst);
        cache.invalidate(&corrupt_str);
        let mut loaded = None;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Some(thumb) = cache.get_or_load(&corrupt_str) {
                loaded = Some(thumb);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(loaded.is_some());
        assert_eq!(calls.load(Ordering::SeqCst), 3);

        // Exhaust retries again, then confirm clear() also unblocks loading.
        allow_decode.store(false, Ordering::SeqCst);
        cache.invalidate(&corrupt_str);
        assert!(cache.get_or_load(&corrupt_str).is_none());
        wait_non_missing_failures(1);
        std::thread::sleep(Duration::from_millis(40));
        assert!(cache.get_or_load(&corrupt_str).is_none());
        wait_non_missing_failures(2);
        std::thread::sleep(Duration::from_millis(50));
        assert!(cache.get_or_load(&corrupt_str).is_none());
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(calls.load(Ordering::SeqCst), 5);

        allow_decode.store(true, Ordering::SeqCst);
        cache.clear();
        let mut recovered = None;
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Some(thumb) = cache.get_or_load(&corrupt_str) {
                recovered = Some(thumb);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(recovered.is_some());
        assert_eq!(calls.load(Ordering::SeqCst), 6);
    }

    #[test]
    fn thumbnail_tier_covers_displayed_physical_width() {
        // Library card at 100% DPI stays on the cheap tier.
        assert_eq!(thumbnail_tier(0.0), 480);
        assert_eq!(thumbnail_tier(360.0), 480);
        assert_eq!(thumbnail_tier(480.0), 480);
        // Same card at 150% / 200% DPI needs a sharper decode.
        assert_eq!(thumbnail_tier(480.5), 960);
        assert_eq!(thumbnail_tier(360.0 * 2.0), 960);
        // Home lead card (up to 930 logical px) at 100% and 150%.
        assert_eq!(thumbnail_tier(930.0), 960);
        assert_eq!(thumbnail_tier(930.0 * 1.5), 1440);
        // Huge displays are capped so memory stays bounded.
        assert_eq!(thumbnail_tier(5000.0), 1920);
        assert_eq!(thumbnail_tier(f32::NAN), 480);
        for w in [1.0, 300.0, 700.0, 1000.0, 1500.0, 1920.0] {
            assert!(
                thumbnail_tier(w) as f32 >= w,
                "tier must not upscale a {w}px card"
            );
        }
    }

    #[test]
    fn video_thumbnail_cache_loads_each_tier_and_invalidates_all() {
        let clips_dir = tempdir().unwrap();
        let video_path = clips_dir.path().join("tiers.mp4");
        fs::write(&video_path, b"fake mp4").unwrap();
        let path_str = video_path.to_string_lossy().into_owned();

        let requested = Arc::new(Mutex::new(Vec::<usize>::new()));
        let requested_bg = Arc::clone(&requested);
        let cache = VideoThumbnailCache::with_loader(move |_, width| {
            requested_bg.lock().push(width);
            Some(VideoThumbnail {
                width,
                height: width * 9 / 16,
                rgba: Vec::new(),
            })
        });
        let wait = |width: usize| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while std::time::Instant::now() < deadline {
                if let Some(t) = cache.get_or_load_sized(&path_str, width) {
                    return t;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("timed out waiting for {width}px thumbnail");
        };

        assert_eq!(wait(300).width, 480);
        assert_eq!(wait(1000).width, 1440);
        assert_eq!(cache.get_or_load(&path_str).map(|t| t.width), None);
        assert_eq!(wait(THUMB_DEFAULT_WIDTH).width, 960);
        // Requests snapping to an already-cached tier never decode again.
        assert_eq!(wait(400).width, 480);
        assert_eq!(*requested.lock(), vec![480, 1440, 960]);

        cache.invalidate(&path_str);
        assert!(cache.inner.lock().entries.is_empty());
        assert_eq!(wait(300).width, 480);
        assert_eq!(requested.lock().len(), 4);
    }

    #[test]
    fn count_limit_evicts_only_the_oldest_completed_entry() {
        let mut st = AsyncCacheState::<u8>::default();
        let pending = st.begin_load("pending", 3, 0).unwrap();
        for key in ["a", "b"] {
            let gen = st.begin_load(key, 3, 0).unwrap();
            st.finish_load(key.into(), gen, Some(1), false);
        }
        assert!(matches!(st.lookup_or_start("a", 3), CacheLookup::Hit(1)));
        assert!(matches!(
            st.lookup_or_start("c", 3),
            CacheLookup::StartLoad(_)
        ));
        assert!(st.entries.contains_key("a"));
        assert!(!st.entries.contains_key("b"));
        assert!(st.is_loading("pending", pending));
        assert_eq!(st.entries.len(), 3);
    }

    #[test]
    fn full_cache_retries_after_load_and_protects_in_flight_retries() {
        let mut st = AsyncCacheState::<u8>::default();
        let gen = st.begin_load("a", 1, 0).unwrap();
        assert!(matches!(st.lookup_or_start("b", 1), CacheLookup::Pending));
        st.finish_load("a".into(), gen, None, true);
        let CacheLookup::ProbeMissing(at) = st.lookup_or_start("a", 1) else {
            panic!()
        };
        let retry = st.retry_after_return("a", at, 1).unwrap();
        assert!(matches!(st.lookup_or_start("b", 1), CacheLookup::Pending));
        st.finish_load("a".into(), retry, None, true);
        assert!(matches!(
            st.lookup_or_start("b", 1),
            CacheLookup::StartLoad(_)
        ));
        assert_eq!(st.entries.len(), 1);
    }

    #[test]
    fn trim_ready_bytes_evicts_least_recently_used_but_keeps_newest() {
        let mut st = AsyncCacheState::<Vec<u8>>::default();
        for key in ["a", "b", "c"] {
            let gen = st.begin_load(key, 48, 0).unwrap();
            st.finish_load(key.to_string(), gen, Some(vec![0; 10]), false);
        }
        assert!(matches!(st.lookup_or_start("a", 48), CacheLookup::Hit(_)));
        st.trim_ready_bytes("c", 20, Vec::len);
        assert!(st.entries.contains_key("a") && st.entries.contains_key("c"));
        assert!(!st.entries.contains_key("b") && !st.last_used.contains_key("b"));
        // A single oversized newest entry is still kept.
        st.trim_ready_bytes("c", 5, Vec::len);
        assert_eq!(st.entries.len(), 1);
        assert!(st.entries.contains_key("c"));
    }
}
