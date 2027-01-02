//! Persistent non-destructive clip overlays (subtitles, text on screen, blur/color boxes)
//! and baked share-cache management.
//!
//! Video edits (trim, cut, crop, speed, volume, resolution) apply directly to the MP4 when
//! you Replace original or Save copy (shrinking trimmed clips on disk and updating Library
//! thumbnails/lengths). Overlays always stay editable inside Clip it! across originals,
//! replaced clips, and saved copies, and are automatically baked in when you Copy or Drag
//! a clip out to Discord or another app.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::{anyhow, ensure, Context, Result};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::layers::{Caption, Cover, Overlays};
use super::{export_to_path, probe_file_duration, Edit};
use crate::core::subtitles::{self, SubtitleTrack};
use crate::core::version;

static CLIP_EDITS_REV: AtomicU64 = AtomicU64::new(1);
static SHARE_IN_FLIGHT: Lazy<Mutex<HashMap<String, Arc<Mutex<()>>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static SHARE_ACTIVE_KEYS: Lazy<Mutex<HashSet<String>>> = Lazy::new(|| Mutex::new(HashSet::new()));
static PREWARM_QUEUE: Lazy<Mutex<VecDeque<(PathBuf, bool)>>> =
    Lazy::new(|| Mutex::new(VecDeque::new()));
static PREWARM_WORKER_ACTIVE: AtomicBool = AtomicBool::new(false);

const MAX_SHARE_CACHE_ENTRIES: usize = 16;
const MAX_PREWARM_SECS: f64 = 180.0;
const MAX_PREWARM_QUEUE: usize = 4;

fn default_one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DraftCaption {
    pub text: String,
    pub color: String,
    pub style: u8,
    #[serde(default)]
    pub position: u8,
    #[serde(default)]
    pub center: Option<[f64; 2]>,
    #[serde(default = "default_one")]
    pub caption_scale: f64,
    #[serde(default)]
    pub export_center: Option<[f64; 2]>,
    #[serde(default)]
    pub export_scale: Option<f64>,
    #[serde(default)]
    pub fades: [f64; 2],
    #[serde(default)]
    pub ink: Option<[f64; 2]>,
    pub from: f64,
    pub to: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct DraftOverlays {
    #[serde(default)]
    pub covers: Vec<Cover>,
    #[serde(default)]
    pub texts: Vec<DraftCaption>,
}

impl DraftOverlays {
    pub fn is_empty(&self) -> bool {
        self.covers.is_empty() && self.texts.iter().all(|t| t.text.trim().is_empty())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ClipEditDraft {
    #[serde(default)]
    pub overlays: DraftOverlays,
    #[serde(default)]
    pub subtitles: SubtitleTrack,
}

impl ClipEditDraft {
    pub fn has_subtitles(&self) -> bool {
        !self.subtitles.is_empty()
    }

    pub fn has_overlays(&self) -> bool {
        !self.overlays.is_empty()
    }

    pub fn has_active_edits(&self, subtitles_enabled: bool) -> bool {
        self.has_overlays() || (subtitles_enabled && self.has_subtitles())
    }

    pub fn is_empty(&self) -> bool {
        !self.has_active_edits(true)
    }

    pub fn validate(&self) -> Result<()> {
        self.subtitles.validate()?;
        self.to_export_overlays().validate()?;
        Ok(())
    }

    fn to_export_overlays(&self) -> Overlays {
        let texts = self
            .overlays
            .texts
            .iter()
            .filter(|t| !t.text.trim().is_empty())
            .map(|t| {
                let default_y = match t.position {
                    1 => 0.5,
                    2 => 0.13,
                    _ => 0.87,
                };
                Caption {
                    text: t.text.trim().to_string(),
                    color: t.color.clone(),
                    style: t.style,
                    center: t.export_center.or(t.center).unwrap_or([0.5, default_y]),
                    caption_scale: t.export_scale.unwrap_or(t.caption_scale),
                    fades: t.fades,
                    ink: t.ink,
                    from: t.from,
                    to: t.to,
                }
            })
            .collect();
        Overlays {
            covers: self.overlays.covers.clone(),
            texts,
        }
    }

    /// Build a validated `Edit` that bakes only the active overlays onto the full clip.
    pub fn to_export_edit(&self, include_subtitles: bool, clip_duration: f64) -> Result<Edit> {
        ensure!(
            clip_duration.is_finite() && clip_duration > 0.0 && clip_duration <= 86400.0,
            "Invalid clip duration"
        );
        let mut overlays = self.to_export_overlays();
        let kept = |from: f64, to: f64| to > from && to > 0.0 && from < clip_duration;
        overlays.covers.retain(|c| kept(c.from, c.to));
        overlays.texts.retain(|t| kept(t.from, t.to));
        let edit = Edit {
            start: 0.0,
            end: clip_duration,
            cut: None,
            height: 0,
            max_mb: 0,
            exact: false,
            volume: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            speed: 1.0,
            text: String::new(),
            from: 0.0,
            to: 0.0,
            position: 0,
            center: None,
            caption_scale: 1.0,
            style: 0,
            overlays,
            subtitles: if include_subtitles {
                self.subtitles.clone()
            } else {
                SubtitleTrack::default()
            },
            crop: None,
        };
        edit.ranges()?;
        Ok(edit)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ClipEditBadge {
    pub has_subtitles: bool,
    pub has_edits: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SavedClipEdit {
    size: u64,
    modified_nanos: u128,
    draft: ClipEditDraft,
}

/// Monotonic revision counter bumped whenever any clip overlay draft is saved or deleted.
pub fn clip_edits_rev() -> u64 {
    CLIP_EDITS_REV.load(Ordering::Acquire)
}

fn bump_clip_edits_rev() {
    CLIP_EDITS_REV.fetch_add(1, Ordering::AcqRel);
}

fn clip_edits_dir() -> PathBuf {
    version::data_dir().join("clip_edits")
}

fn share_cache_dir() -> PathBuf {
    version::data_dir().join("share_cache")
}

/// True if `path` lives inside Clip it!'s internal share-cache folder (used to prevent self-drops).
pub fn is_in_share_cache(path: &Path) -> bool {
    let dir = normalized_clip_key(&share_cache_dir());
    let candidate = normalized_clip_key(path);
    candidate == dir || candidate.starts_with(&format!("{dir}\\"))
}

fn normalized_clip_key(clip_path: &Path) -> String {
    let raw = clip_path.to_string_lossy();
    let trimmed = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    trimmed.replace('/', "\\").to_lowercase()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    let mut hex = String::with_capacity(hash.len() * 2);
    for b in hash {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn clip_edit_path_in(dir: &Path, clip_path: &Path) -> PathBuf {
    let hex = sha256_hex(normalized_clip_key(clip_path).as_bytes());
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

fn load_clip_edit_in(dir: &Path, clip_path: &Path) -> Option<ClipEditDraft> {
    let (size, modified_nanos) = clip_file_stamp(clip_path)?;
    let raw = fs::read_to_string(clip_edit_path_in(dir, clip_path)).ok()?;
    let saved: SavedClipEdit = serde_json::from_str(&raw).ok()?;
    if saved.size != size || saved.modified_nanos != modified_nanos {
        return None;
    }
    if saved.draft.is_empty() || saved.draft.validate().is_err() {
        return None;
    }
    Some(saved.draft)
}

fn save_clip_edit_in(dir: &Path, clip_path: &Path, draft: &ClipEditDraft) -> Result<()> {
    if draft.is_empty() {
        let _ = fs::remove_file(clip_edit_path_in(dir, clip_path));
        return Ok(());
    }
    draft.validate()?;
    let Some((size, modified_nanos)) = clip_file_stamp(clip_path) else {
        return Ok(());
    };
    fs::create_dir_all(dir).context("Could not create clip edits folder")?;
    let dest = clip_edit_path_in(dir, clip_path);
    let saved = SavedClipEdit {
        size,
        modified_nanos,
        draft: draft.clone(),
    };
    let json = serde_json::to_vec(&saved).context("Could not encode clip edit draft")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)
        .context("Could not create temporary clip edit file")?;
    tmp.write_all(&json)?;
    tmp.flush()?;
    tmp.persist(&dest)
        .map_err(|e| anyhow!("Could not save clip edit draft: {}", e.error))?;
    Ok(())
}

/// Load a clip's saved editable overlays, falling back to any legacy `subtitle_drafts` file.
pub fn load_clip_edit(clip_path: &Path) -> Option<ClipEditDraft> {
    if let Some(draft) = load_clip_edit_in(&clip_edits_dir(), clip_path) {
        return Some(draft);
    }
    let track = subtitles::load_clip_subtitles(clip_path)?;
    Some(ClipEditDraft {
        subtitles: track,
        ..Default::default()
    })
}

/// Save a clip's editable overlays (or delete the file if empty).
/// Always removes any superseded legacy `subtitle_drafts` file and bumps `clip_edits_rev`.
pub fn save_clip_edit(clip_path: &Path, draft: &ClipEditDraft) -> Result<()> {
    save_clip_edit_in(&clip_edits_dir(), clip_path, draft)?;
    subtitles::delete_clip_subtitles(clip_path);
    bump_clip_edits_rev();
    Ok(())
}

/// Delete any saved overlay draft (and legacy subtitle draft) for `clip_path`.
pub fn delete_clip_edit(clip_path: &Path) {
    let _ = fs::remove_file(clip_edit_path_in(&clip_edits_dir(), clip_path));
    subtitles::delete_clip_subtitles(clip_path);
    bump_clip_edits_rev();
}

/// Fast badge summary for Library/Home clip cards.
pub fn clip_edit_badge(clip_path: &Path, subtitles_enabled: bool) -> ClipEditBadge {
    let Some(draft) = load_clip_edit(clip_path) else {
        return ClipEditBadge::default();
    };
    ClipEditBadge {
        has_subtitles: subtitles_enabled && draft.has_subtitles(),
        has_edits: draft.has_active_edits(subtitles_enabled),
    }
}

fn share_cache_dest_in(
    cache_dir: &Path,
    clip_path: &Path,
    stamp: (u64, u128),
    subtitles_enabled: bool,
    draft: &ClipEditDraft,
) -> Result<PathBuf> {
    let mut hasher = Sha256::new();
    hasher.update(normalized_clip_key(clip_path).as_bytes());
    hasher.update(stamp.0.to_le_bytes());
    hasher.update(stamp.1.to_le_bytes());
    hasher.update([u8::from(subtitles_enabled)]);
    let draft_json = serde_json::to_vec(draft).context("Could not hash clip edits")?;
    hasher.update(&draft_json);
    let digest = hasher.finalize();
    let mut key = String::with_capacity(24);
    for b in &digest[..12] {
        use std::fmt::Write as _;
        let _ = write!(&mut key, "{b:02x}");
    }
    let stem = clip_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("clip");
    let ext = if super::is_audio(clip_path) {
        match clip_path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("m4a") => "m4a",
            Some("flac") => "flac",
            _ => "wav",
        }
    } else {
        "mp4"
    };
    Ok(cache_dir.join(key).join(format!("{stem}.{ext}")))
}

fn touch_share_cache_dir(dir: &Path) {
    let _ = fs::write(dir.join(".used"), b"1");
}

fn prune_share_cache_in(
    cache_dir: &Path,
    keep_dir: &Path,
    active_keys: &HashSet<String>,
    max_entries: usize,
) {
    let Ok(entries) = fs::read_dir(cache_dir) else {
        return;
    };
    let mut dirs: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p == keep_dir || !p.is_dir() {
                return None;
            }
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if active_keys.contains(name) {
                    return None;
                }
            }
            let used_time = fs::metadata(p.join(".used"))
                .and_then(|m| m.modified())
                .or_else(|_| e.metadata().and_then(|m| m.modified()))
                .unwrap_or(SystemTime::UNIX_EPOCH);
            Some((used_time, p))
        })
        .collect();
    if dirs.len() < max_entries {
        return;
    }
    dirs.sort_by_key(|(t, _)| *t);
    let to_remove = dirs.len().saturating_sub(max_entries.saturating_sub(1));
    for (_, p) in dirs.into_iter().take(to_remove) {
        let _ = fs::remove_dir_all(p);
    }
}

/// Returns a ready-to-share file immediately if the clip has no active editable overlays
/// OR if a baked copy matching the current overlays is already in the share cache.
/// Returns `None` when a background bake is needed first.
pub fn cached_share_file(clip_path: &Path, subtitles_enabled: bool) -> Option<PathBuf> {
    let abs = std::path::absolute(clip_path).ok()?;
    if !abs.is_file() {
        return None;
    }
    if super::is_audio(&abs) {
        return Some(abs);
    }
    let Some(draft) = load_clip_edit(&abs).filter(|d| d.has_active_edits(subtitles_enabled)) else {
        return Some(abs);
    };
    let stamp = clip_file_stamp(&abs)?;
    let dest =
        share_cache_dest_in(&share_cache_dir(), &abs, stamp, subtitles_enabled, &draft).ok()?;
    if dest.is_file() {
        if let Some(parent) = dest.parent() {
            touch_share_cache_dir(parent);
        }
        Some(dest)
    } else {
        None
    }
}

/// Returns a ready-to-share file with all active overlays baked in (reusing the share cache
/// whenever unchanged). Serializes concurrent bakes for the same cache key.
pub fn prepare_share_file(clip_path: &Path, subtitles_enabled: bool) -> Result<PathBuf> {
    let abs = std::path::absolute(clip_path).context("Couldn't find the clip.")?;
    ensure!(abs.is_file(), "Couldn't find the clip.");
    if super::is_audio(&abs) {
        return Ok(abs);
    }
    let Some(draft) = load_clip_edit(&abs).filter(|d| d.has_active_edits(subtitles_enabled)) else {
        return Ok(abs);
    };
    let stamp = clip_file_stamp(&abs).context("Couldn't read clip metadata.")?;
    let cache_dir = share_cache_dir();
    let dest = share_cache_dest_in(&cache_dir, &abs, stamp, subtitles_enabled, &draft)?;
    let parent = dest.parent().context("Invalid share cache path")?;
    let key_name = parent
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();

    let key_lock = {
        let mut map = SHARE_IN_FLIGHT.lock();
        Arc::clone(
            map.entry(key_name.clone())
                .or_insert_with(|| Arc::new(Mutex::new(()))),
        )
    };
    let _key_guard = key_lock.lock();
    SHARE_ACTIVE_KEYS.lock().insert(key_name.clone());
    struct ActiveGuard(String);
    impl Drop for ActiveGuard {
        fn drop(&mut self) {
            SHARE_ACTIVE_KEYS.lock().remove(&self.0);
        }
    }
    let _active_guard = ActiveGuard(key_name);

    if dest.is_file() {
        touch_share_cache_dir(parent);
        return Ok(dest);
    }
    let clip_duration = probe_file_duration(&abs).context("Could not determine clip length.")?;
    let edit = draft.to_export_edit(subtitles_enabled, clip_duration)?;
    fs::create_dir_all(parent).context("Could not create share cache folder")?;
    export_to_path(&abs, edit, &dest)?;
    touch_share_cache_dir(parent);
    let active = SHARE_ACTIVE_KEYS.lock();
    prune_share_cache_in(&cache_dir, parent, &active, MAX_SHARE_CACHE_ENTRIES);
    Ok(dest)
}

/// Quietly pre-bake a short clip's overlays into the share cache on a single low-priority
/// background worker queue so dragging or copying edited clips into Discord is instant.
/// The worker exits as soon as the queue drains so zero idle threads remain.
pub fn prewarm_share_file(clip_path: PathBuf, subtitles_enabled: bool) {
    if super::is_audio(&clip_path) || cached_share_file(&clip_path, subtitles_enabled).is_some() {
        return;
    }
    {
        let mut q = PREWARM_QUEUE.lock();
        let key = normalized_clip_key(&clip_path);
        q.retain(|(p, _)| normalized_clip_key(p) != key);
        if q.len() >= MAX_PREWARM_QUEUE {
            q.pop_front();
        }
        q.push_back((clip_path, subtitles_enabled));
    }
    if PREWARM_WORKER_ACTIVE
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("share-cache-prewarm".into())
        .spawn(move || {
            #[cfg(windows)]
            unsafe {
                use windows::Win32::System::Threading::{
                    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
                };
                let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
            }
            loop {
                let next = {
                    let mut q = PREWARM_QUEUE.lock();
                    match q.pop_front() {
                        Some(item) => Some(item),
                        None => {
                            PREWARM_WORKER_ACTIVE.store(false, Ordering::Release);
                            None
                        }
                    }
                };
                let Some((path, subs_on)) = next else {
                    break;
                };
                if let Some(dur) = probe_file_duration(&path) {
                    if dur <= MAX_PREWARM_SECS {
                        let _ = prepare_share_file(&path, subs_on);
                    }
                }
            }
        });
    if spawned.is_err() {
        PREWARM_WORKER_ACTIVE.store(false, Ordering::Release);
    }
}

/// Normalize text for fast, forgiving search (case-insensitive, curly apostrophes folded,
/// punctuation stripped, whitespace collapsed).
pub fn fold_search_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    for ch in text.chars() {
        if matches!(ch, '\'' | '\u{2018}' | '\u{2019}') {
            // Drop apostrophes so "dont" matches "don't".
            continue;
        }
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Return the hex draft filename stem used for `clip_path` in `clip_edits/` and `subtitle_drafts/`.
pub fn clip_path_hash(clip_path: &Path) -> String {
    sha256_hex(normalized_clip_key(clip_path).as_bytes())
}

/// Fast set of existing draft file stems so Library subtitle search skips clips without
/// subtitles in memory without touching disk.
pub fn existing_draft_hashes() -> HashSet<String> {
    let mut hashes = HashSet::new();
    for dir in [clip_edits_dir(), version::data_dir().join("subtitle_drafts")] {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if let Some(stem) = name.to_str().and_then(|s| s.strip_suffix(".json")) {
                hashes.insert(stem.to_string());
            }
        }
    }
    hashes
}

#[derive(Debug, Clone)]
pub struct SubtitleSearchCue {
    pub start: f64,
    pub text: String,
    pub folded: String,
    pub words: Vec<(f64, String)>,
}

#[derive(Debug, Clone)]
pub struct ClipSubtitleIndex {
    pub folded_all: String,
    pub cues: Vec<SubtitleSearchCue>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SubtitleSearchHit {
    pub start_secs: f64,
    pub snippet: String,
}

impl ClipSubtitleIndex {
    pub fn from_track(track: &SubtitleTrack) -> Option<Self> {
        if track.is_empty() {
            return None;
        }
        let mut cues = Vec::with_capacity(track.cues.len());
        let mut all_parts = Vec::with_capacity(track.cues.len());
        for cue in &track.cues {
            let mut raw_words = Vec::with_capacity(cue.words.len());
            let mut folded_words = Vec::with_capacity(cue.words.len());
            for w in &cue.words {
                let t = w.text.trim();
                if t.is_empty() {
                    continue;
                }
                raw_words.push(t);
                let f = fold_search_text(t);
                if !f.is_empty() {
                    folded_words.push((w.start.max(0.0), f));
                }
            }
            if raw_words.is_empty() {
                continue;
            }
            let text = raw_words.join(" ");
            let folded = fold_search_text(&text);
            if !folded.is_empty() {
                all_parts.push(folded.clone());
                cues.push(SubtitleSearchCue {
                    start: cue.start.max(0.0),
                    text,
                    folded,
                    words: folded_words,
                });
            }
        }
        if cues.is_empty() {
            return None;
        }
        Some(Self {
            folded_all: all_parts.join(" "),
            cues,
        })
    }
}

/// Load a compact searchable transcript index for `clip_path`, if it has saved subtitles.
pub fn load_clip_subtitle_index(clip_path: &Path) -> Option<ClipSubtitleIndex> {
    let draft = load_clip_edit(clip_path)?;
    ClipSubtitleIndex::from_track(&draft.subtitles)
}

/// True if two folded words are within Damerau-Levenshtein distance <= 1 (1 substitution,
/// insertion, deletion, or adjacent character swap).
fn within_edit_distance_one(a: &str, b: &str) -> bool {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let (n, m) = (ac.len(), bc.len());
    if n.abs_diff(m) > 1 {
        return false;
    }
    let mut i = 0;
    while i < n && i < m && ac[i] == bc[i] {
        i += 1;
    }
    if i == n && i == m {
        return true;
    }
    if n == m {
        // Substitution or adjacent transposition
        if ac[i + 1..] == bc[i + 1..] {
            return true;
        }
        if i + 1 < n && ac[i] == bc[i + 1] && ac[i + 1] == bc[i] && ac[i + 2..] == bc[i + 2..] {
            return true;
        }
        false
    } else if n + 1 == m {
        ac[i..] == bc[i + 1..]
    } else {
        ac[i + 1..] == bc[i..]
    }
}

fn word_matches_folded(haystack: &str, token: &str) -> bool {
    if haystack.contains(token) {
        return true;
    }
    // Forgive 1-character typos on tokens of 4+ chars (including prefix typos on longer words).
    let tlen = token.chars().count();
    if tlen < 4 {
        return false;
    }
    for hw in haystack.split_whitespace() {
        let hlen = hw.chars().count();
        if hlen < tlen.saturating_sub(1) {
            continue;
        }
        if within_edit_distance_one(token, hw) {
            return true;
        }
        if hlen > tlen {
            let prefix: String = hw.chars().take(tlen).collect();
            if within_edit_distance_one(token, &prefix) {
                return true;
            }
        }
    }
    false
}

/// True if a folded query token matches anywhere in `index`.
pub fn subtitle_token_matches(index: &ClipSubtitleIndex, token: &str) -> bool {
    word_matches_folded(&index.folded_all, token)
}

/// Find the best matching subtitle cue and timestamp for the given folded query tokens.
pub fn match_subtitle_query(
    index: &ClipSubtitleIndex,
    tokens: &[String],
) -> Option<SubtitleSearchHit> {
    if tokens.is_empty() {
        return None;
    }
    let phrase = tokens.join(" ");
    let mut best_score = 0usize;
    let mut best: Option<(f64, &SubtitleSearchCue)> = None;

    for cue in &index.cues {
        let mut score = 0usize;
        let mut first_word_start: Option<f64> = None;
        if tokens.len() > 1 && cue.folded.contains(&phrase) {
            score += tokens.len() * 4;
        }
        for tok in tokens {
            if cue.folded.contains(tok.as_str()) {
                score += 3;
            } else if word_matches_folded(&cue.folded, tok) {
                score += 2;
            } else {
                continue;
            }
            if first_word_start.is_none() {
                first_word_start = cue
                    .words
                    .iter()
                    .find(|(_, w)| word_matches_folded(w, tok))
                    .map(|(s, _)| *s);
            }
        }
        if score > best_score {
            best_score = score;
            best = Some((first_word_start.unwrap_or(cue.start), cue));
        }
    }
    let (start_secs, cue) = best?;
    let snippet = cue.text.trim().to_string();
    Some(SubtitleSearchHit {
        start_secs,
        snippet,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::subtitles::{SubtitleCue, SubtitleWord};

    #[test]
    fn clip_edit_draft_round_trips_validates_and_invalidates_on_file_change() {
        let dir = tempfile::tempdir().unwrap();
        let drafts = dir.path().join("clip_edits");
        let clip = dir.path().join("match.mp4");
        fs::write(&clip, b"original clip bytes").unwrap();

        assert!(load_clip_edit_in(&drafts, &clip).is_none());

        let mut draft = ClipEditDraft::default();
        draft.overlays.texts.push(DraftCaption {
            text: "NO WAY".into(),
            color: "#ffffff".into(),
            style: 0,
            position: 2,
            center: Some([0.5, 0.15]),
            caption_scale: 1.2,
            export_center: Some([0.5, 0.2]),
            export_scale: Some(1.0),
            fades: [0.2, 0.2],
            ink: Some([0.0, 3.0]),
            from: 2.5,
            to: 5.0,
        });
        draft.overlays.covers.push(Cover {
            rect: [0.05, 0.05, 0.25, 0.15],
            color: "#000000".into(),
            blur: true,
            from: 2.0,
            to: 15.0,
        });
        draft.subtitles.cues.push(SubtitleCue {
            start: 3.0,
            end: 4.5,
            words: vec![SubtitleWord {
                text: "Clutch!".into(),
                start: 3.0,
                end: 4.5,
            }],
        });

        assert!(draft.has_subtitles());
        assert!(draft.has_overlays());
        assert!(draft.has_active_edits(false));
        assert!(draft.has_active_edits(true));

        save_clip_edit_in(&drafts, &clip, &draft).unwrap();
        assert_eq!(load_clip_edit_in(&drafts, &clip), Some(draft.clone()));

        // Export conversion bakes overlays over the full clip and respects include_subtitles.
        let export_with_subs = draft.to_export_edit(true, 20.0).unwrap();
        assert_eq!(export_with_subs.start, 0.0);
        assert_eq!(export_with_subs.end, 20.0);
        assert!(!export_with_subs.subtitles.is_empty());
        assert_eq!(export_with_subs.overlays.texts.len(), 1);
        assert_eq!(export_with_subs.overlays.texts[0].center, [0.5, 0.2]);
        assert_eq!(export_with_subs.overlays.texts[0].caption_scale, 1.0);
        assert_eq!(export_with_subs.overlays.covers.len(), 1);
        let export_no_subs = draft.to_export_edit(false, 20.0).unwrap();
        assert!(export_no_subs.subtitles.is_empty());

        // Changing the clip invalidates the saved draft.
        fs::write(&clip, b"replaced clip with different bytes!").unwrap();
        assert!(load_clip_edit_in(&drafts, &clip).is_none());

        // Saving an empty draft deletes the file.
        save_clip_edit_in(&drafts, &clip, &draft).unwrap();
        assert!(load_clip_edit_in(&drafts, &clip).is_some());
        let empty = ClipEditDraft::default();
        assert!(empty.is_empty());
        save_clip_edit_in(&drafts, &clip, &empty).unwrap();
        assert!(load_clip_edit_in(&drafts, &clip).is_none());
    }

    #[test]
    fn share_cache_key_changes_when_overlays_or_subtitles_toggle_change() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("share_cache");
        let clip = dir.path().join("funny moment.mp4");
        fs::write(&clip, b"clip bytes").unwrap();
        let stamp = clip_file_stamp(&clip).unwrap();

        let mut draft = ClipEditDraft::default();
        draft.subtitles.cues.push(SubtitleCue {
            start: 1.0,
            end: 2.0,
            words: vec![SubtitleWord {
                text: "Hi".into(),
                start: 1.0,
                end: 2.0,
            }],
        });

        let a = share_cache_dest_in(&cache, &clip, stamp, true, &draft).unwrap();
        let b = share_cache_dest_in(&cache, &clip, stamp, false, &draft).unwrap();
        assert_ne!(a, b);
        assert_eq!(a.file_name().unwrap(), "funny moment.mp4");

        draft.overlays.covers.push(Cover {
            rect: [0.1, 0.1, 0.3, 0.3],
            color: "#000000".into(),
            blur: true,
            from: 0.0,
            to: 5.0,
        });
        let c = share_cache_dest_in(&cache, &clip, stamp, true, &draft).unwrap();
        assert_ne!(a, c);
    }

    #[test]
    fn prune_share_cache_keeps_active_and_newest_entries() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("share_cache");
        fs::create_dir_all(&cache).unwrap();
        let mut created = Vec::new();
        for i in 0..5 {
            let p = cache.join(format!("entry{i}"));
            fs::create_dir_all(&p).unwrap();
            fs::write(p.join("clip.mp4"), b"x").unwrap();
            created.push(p);
        }
        let active = HashSet::from(["entry0".to_string()]);
        prune_share_cache_in(&cache, &created[4], &active, 3);
        let remaining: Vec<_> = fs::read_dir(&cache).unwrap().flatten().collect();
        assert!(remaining.len() <= 4);
        assert!(created[4].exists());
        assert!(created[0].exists());
    }

    #[test]
    fn subtitle_search_matches_prefixes_punctuation_typos_and_picks_timestamp() {
        let mut track = SubtitleTrack::default();
        track.cues = vec![
            SubtitleCue {
                start: 1.0,
                end: 3.0,
                words: vec![
                    SubtitleWord {
                        text: "Don't".into(),
                        start: 1.0,
                        end: 1.5,
                    },
                    SubtitleWord {
                        text: "peek".into(),
                        start: 1.6,
                        end: 2.1,
                    },
                    SubtitleWord {
                        text: "mid!".into(),
                        start: 2.2,
                        end: 2.9,
                    },
                ],
            },
            SubtitleCue {
                start: 12.0,
                end: 15.0,
                words: vec![
                    SubtitleWord {
                        text: "Good".into(),
                        start: 12.0,
                        end: 12.6,
                    },
                    SubtitleWord {
                        text: "morning,".into(),
                        start: 12.7,
                        end: 13.8,
                    },
                    SubtitleWord {
                        text: "chat!".into(),
                        start: 13.9,
                        end: 14.8,
                    },
                ],
            },
        ];
        let idx = ClipSubtitleIndex::from_track(&track).unwrap();

        // Prefix match ("morn" -> "morning,") picks exact word timestamp 12.7
        let hit = match_subtitle_query(&idx, &["morn".into()]).unwrap();
        assert!((hit.start_secs - 12.7).abs() < 1e-6);
        assert_eq!(hit.snippet, "Good morning, chat!");

        // Apostrophe folding ("dont" -> "Don't")
        let hit = match_subtitle_query(&idx, &["dont".into(), "peek".into()]).unwrap();
        assert!((hit.start_secs - 1.0).abs() < 1e-6);

        // 1-char typo tolerance ("mornig" -> "morning")
        assert!(subtitle_token_matches(&idx, "mornig"));
        let hit = match_subtitle_query(&idx, &["mornig".into()]).unwrap();
        assert!((hit.start_secs - 12.7).abs() < 1e-6);

        // Unrelated word does not match
        assert!(!subtitle_token_matches(&idx, "banana"));
    }
}
