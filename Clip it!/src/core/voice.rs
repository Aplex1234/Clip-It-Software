//! Offline voice commands via `sherpa-onnx` C API:
//! - Primary: VoxNexus-ASR-en-24M streaming Zipformer (`models/voxnexus`)
//! - Light mode and fallback: Clip it!'s own small listener for the built-in phrases, and
//!   Zipformer-KWS GigaSpeech 3.3M for phrases the user adds (`models/kws`)
//!
//! Recognizes:
//! - "don't clip" / "do not clip" / "cancel clip" while a popup is up
//! - "screenshot this" to save the selected display as a JPEG or PNG
//! - "clip that" / "clip it" / "save a clip" to clip immediately

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use crossbeam_channel::Sender;
use parking_lot::Mutex;

use super::config::{Settings, SCREENSHOT_PHRASE};
use super::sherpa::{KeywordSpotter, KeywordStream, OnlineRecognizer, OnlineStream};
use super::sound_alikes::sound_alikes;
use super::version;
use super::winutil;

/// "don clip" is how the recognizer sometimes hears a quick "don't clip".
pub const CANCEL_PHRASES: &[&str] = &["don't clip", "do not clip", "cancel clip", "don clip"];
pub use crate::core::config::ALL_VOICE_PHRASES as CLIP_PHRASES;
pub const RATE: i32 = 16_000;
pub const KEYWORDS_SCORE: f32 = 1.5;
pub const KEYWORDS_THRESHOLD: f32 = 0.25;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceKind {
    Cancel,
    Clip,
    Screenshot,
}

const SCREENSHOT_PHRASES: &[&str] = &[SCREENSHOT_PHRASE, "screen shot this"];

/// Both recognizers use the same phrase lists and refresh when either changes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ActivePhrases {
    clips: Vec<String>,
    screenshots: Vec<String>,
}

impl ActivePhrases {
    fn new(settings: &Settings) -> Self {
        let mut screenshots = wanted_screenshot_phrases(settings);
        if screenshots.first().is_some_and(|p| p == SCREENSHOT_PHRASE) {
            screenshots.push("screen shot this".into());
        }
        Self {
            clips: wanted_phrases(settings),
            screenshots,
        }
    }
}

pub fn wanted_screenshot_phrases(settings: &Settings) -> Vec<String> {
    std::iter::once(SCREENSHOT_PHRASE)
        .chain(
            settings
                .custom_screenshot_phrases
                .iter()
                .map(String::as_str),
        )
        .filter(|p| !settings.screenshot_phrases_off.iter().any(|off| off == p))
        .map(str::to_owned)
        .collect()
}

/// A partial transcript can trigger a shorter command before the longer one finishes.
pub fn phrase_conflict(
    phrase: &str,
    screenshot: bool,
    settings: &Settings,
) -> Option<&'static str> {
    let overlaps = |other: &str| contains_phrase(phrase, other) || contains_phrase(other, phrase);
    if CANCEL_PHRASES.iter().any(|p| overlaps(p)) {
        return Some("That overlaps a cancel command. Try another phrase.");
    }
    let clip = CLIP_PHRASES
        .iter()
        .copied()
        .chain(settings.custom_clip_phrases.iter().map(String::as_str));
    let shot = SCREENSHOT_PHRASES.iter().copied().chain(
        settings
            .custom_screenshot_phrases
            .iter()
            .map(String::as_str),
    );
    let same = |other: &str| strip_apostrophe_words(phrase) == strip_apostrophe_words(other);
    if screenshot {
        if clip.into_iter().any(overlaps) {
            return Some("That overlaps a clip command. Try another phrase.");
        }
        if shot.into_iter().any(same) {
            return Some("That screenshot phrase is already listed.");
        }
    } else {
        if shot.into_iter().any(overlaps) {
            return Some("That overlaps a screenshot command. Try another phrase.");
        }
        if clip.into_iter().any(same) {
            return Some("That clip phrase is already listed.");
        }
    }
    None
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct SaveCommands {
    clips: bool,
    screenshots: bool,
}

impl SaveCommands {
    fn any(self) -> bool {
        self.clips || self.screenshots
    }
}

#[derive(Debug, Clone)]
pub struct VoiceHeard {
    pub kind: VoiceKind,
    pub text: String,
}

pub fn asr_model_dir() -> PathBuf {
    version::resource("models/voxnexus")
}

pub fn model_dir() -> PathBuf {
    version::resource("models/kws")
}

pub fn asr_model_files(base: Option<&Path>) -> Option<(PathBuf, PathBuf, PathBuf, PathBuf)> {
    let dir = base.map(Path::to_path_buf).unwrap_or_else(asr_model_dir);
    model_files(Some(&dir))
}

pub fn model_files(base: Option<&Path>) -> Option<(PathBuf, PathBuf, PathBuf, PathBuf)> {
    let dir = base.map(Path::to_path_buf).unwrap_or_else(model_dir);
    let tokens = dir.join("tokens.txt");
    if !tokens.is_file() {
        return None;
    }
    let find_onnx = |prefix: &str| -> Option<PathBuf> {
        let entries: Vec<PathBuf> = fs::read_dir(&dir)
            .ok()?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .collect();
        entries
            .iter()
            .find(|p| {
                let n = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                n.starts_with(prefix) && n.ends_with(".int8.onnx")
            })
            .or_else(|| {
                entries.iter().find(|p| {
                    let n = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
                    n.starts_with(prefix) && n.ends_with(".onnx")
                })
            })
            .cloned()
    };
    let enc = find_onnx("encoder")?;
    let dec = find_onnx("decoder")?;
    let joi = find_onnx("joiner")?;
    Some((tokens, enc, dec, joi))
}

pub fn available() -> bool {
    asr_model_files(None).is_some() || model_files(None).is_some()
}

/// Normalize ASR transcript text: lowercase, keep ASCII alphanumerics and normalize
/// straight/curly apostrophes to `'`, collapse all other punctuation/whitespace to single spaces.
pub fn normalize_transcript(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_space = true;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_space = false;
        } else if matches!(ch, '\'' | '\u{2019}' | '\u{2018}' | '\u{02BC}' | '\u{FF07}') {
            out.push('\'');
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
}

/// Match `phrase` on word boundaries inside normalized `haystack`.
/// Also matches when apostrophes differ (e.g. "don't clip" vs "dont clip").
pub fn contains_phrase(haystack: &str, phrase: &str) -> bool {
    if haystack.is_empty() || phrase.is_empty() {
        return false;
    }
    if word_boundary_contains(haystack, phrase) {
        return true;
    }
    if phrase.contains('\'') || haystack.contains('\'') {
        let h_no_ap = haystack.replace('\'', "");
        let p_no_ap = phrase.replace('\'', "");
        return word_boundary_contains(&h_no_ap, &p_no_ap);
    }
    false
}

fn word_boundary_contains(haystack: &str, needle: &str) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() || nb.len() > hb.len() {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let idx = start + pos;
        let left_ok = idx == 0 || hb[idx - 1] == b' ';
        let end = idx + nb.len();
        let right_ok = end == hb.len() || hb[end] == b' ';
        if left_ok && right_ok {
            return true;
        }
        start = idx + haystack[idx..].chars().next().map_or(1, char::len_utf8);
    }
    false
}

fn is_negation_word(word: &str) -> bool {
    matches!(
        word,
        "dont"
            | "don"
            | "not"
            | "never"
            | "cancel"
            | "didnt"
            | "wont"
            | "cant"
            | "cannot"
            | "shouldnt"
            | "wouldnt"
            | "stop"
    )
}

fn is_negation_bridge(word: &str) -> bool {
    matches!(
        word,
        "even" | "please" | "actually" | "really" | "ever" | "go"
    )
}

fn strip_apostrophe_words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|w| w.replace('\'', ""))
        .filter(|w| !w.is_empty())
        .collect()
}

fn ends_with_negation_prefix(raw: &str) -> bool {
    let norm = normalize_transcript(raw);
    let words = strip_apostrophe_words(&norm);
    if words.is_empty() {
        return false;
    }
    let mut i = words.len();
    let mut bridges = 0usize;
    while i > 0 {
        let w = &words[i - 1];
        if is_negation_word(w) {
            return true;
        }
        if bridges < 2 && is_negation_bridge(w) {
            bridges += 1;
            i -= 1;
        } else {
            break;
        }
    }
    false
}

/// Match `phrase` on word boundaries inside normalized `haystack`, rejecting occurrences
/// that are directly negated (e.g. "don't clip that", "do not save that", "never clip it").
fn contains_unnegated_phrase(haystack: &str, phrase: &str) -> bool {
    if haystack.is_empty() || phrase.is_empty() {
        return false;
    }
    let h_words = strip_apostrophe_words(haystack);
    let p_words = strip_apostrophe_words(phrase);
    if p_words.is_empty() || p_words.len() > h_words.len() {
        return false;
    }
    for i in 0..=(h_words.len() - p_words.len()) {
        if h_words[i..i + p_words.len()] == p_words[..] {
            let negated = (i >= 1 && is_negation_word(&h_words[i - 1]))
                || (i >= 2
                    && is_negation_bridge(&h_words[i - 1])
                    && is_negation_word(&h_words[i - 2]))
                || (i >= 3
                    && is_negation_bridge(&h_words[i - 1])
                    && is_negation_bridge(&h_words[i - 2])
                    && is_negation_word(&h_words[i - 3]));
            if !negated {
                return true;
            }
        }
    }
    false
}

/// Match a live ASR transcript against currently active voice phrases.
/// Cancel / negated phrases always take priority so "don't clip that" never clips
/// even when no popup is currently visible.
fn match_active_phrases(
    raw_text: &str,
    cancel: bool,
    commands: SaveCommands,
    phrases: &ActivePhrases,
) -> Option<VoiceHeard> {
    let norm = normalize_transcript(raw_text);
    if norm.is_empty() {
        return None;
    }
    for p in CANCEL_PHRASES {
        if contains_phrase(&norm, p) {
            return if cancel {
                Some(VoiceHeard {
                    kind: VoiceKind::Cancel,
                    text: if *p == "don clip" { "don't clip" } else { p }.to_string(),
                })
            } else {
                None
            };
        }
    }
    for (enabled, kind, list) in [
        (
            commands.screenshots,
            VoiceKind::Screenshot,
            &phrases.screenshots,
        ),
        (commands.clips, VoiceKind::Clip, &phrases.clips),
    ] {
        if enabled {
            if let Some(p) = list.iter().find(|p| contains_unnegated_phrase(&norm, p)) {
                let text = if kind == VoiceKind::Screenshot && p == "screen shot this" {
                    SCREENSHOT_PHRASE.to_string()
                } else {
                    p.clone()
                };
                return Some(VoiceHeard { kind, text });
            }
        }
    }
    None
}

#[cfg(test)]
pub fn match_transcript(
    raw_text: &str,
    cancel: bool,
    clips: bool,
    settings: &Settings,
) -> Option<VoiceHeard> {
    match_active_phrases(
        raw_text,
        cancel,
        SaveCommands {
            clips,
            screenshots: screenshot_enabled(settings),
        },
        &ActivePhrases::new(settings),
    )
}

/// Lightweight cached snapshot of voice-relevant settings. Synced under the
/// settings read lock with zero allocations when nothing changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoiceSettings {
    pub voice_always_awake: bool,
    pub voice_cancel: bool,
    pub voice_screenshot: bool,
    screenshot_override: Option<bool>,
    pub hype_phrases: bool,
    phrases: ActivePhrases,
    custom_screenshot_phrases: Vec<String>,
    screenshot_phrases_off: Vec<String>,
    custom_clip_phrases: Vec<String>,
    phrases_off: Vec<String>,
    initialized: bool,
}

impl VoiceSettings {
    pub fn from_settings(settings: &Settings) -> Self {
        let mut s = Self::default();
        s.sync_from(settings);
        s
    }

    pub fn sync_from(&mut self, settings: &Settings) {
        self.voice_always_awake = settings.voice_always_awake;
        if self.initialized
            && self.voice_cancel == settings.voice_cancel
            && self.screenshot_override == settings.voice_screenshot
            && self.hype_phrases == settings.hype_phrases
            && self.custom_screenshot_phrases == settings.custom_screenshot_phrases
            && self.screenshot_phrases_off == settings.screenshot_phrases_off
            && self.custom_clip_phrases == settings.custom_clip_phrases
            && self.phrases_off == settings.phrases_off
        {
            return;
        }
        self.voice_cancel = settings.voice_cancel;
        self.screenshot_override = settings.voice_screenshot;
        self.voice_screenshot = screenshot_enabled(settings);
        self.hype_phrases = settings.hype_phrases;
        self.custom_clip_phrases
            .clone_from(&settings.custom_clip_phrases);
        self.phrases_off.clone_from(&settings.phrases_off);
        self.custom_screenshot_phrases
            .clone_from(&settings.custom_screenshot_phrases);
        self.screenshot_phrases_off
            .clone_from(&settings.screenshot_phrases_off);
        self.phrases = ActivePhrases::new(settings);
        self.initialized = true;
    }
}

#[cfg(test)]
pub fn phrase_kind_for(text: &str, settings: &Settings) -> Option<VoiceKind> {
    match_transcript(text, true, true, settings).map(|heard| heard.kind)
}

pub fn screenshot_enabled(settings: &Settings) -> bool {
    settings.voice_screenshot.unwrap_or_else(|| {
        // Preserve existing custom video commands and respect an empty phrase selection.
        settings.hype_phrases
            && !settings
                .custom_clip_phrases
                .iter()
                .any(|p| SCREENSHOT_PHRASES.contains(&p.as_str()))
            && CLIP_PHRASES
                .iter()
                .copied()
                .chain(settings.custom_clip_phrases.iter().map(String::as_str))
                .any(|p| !settings.phrases_off.iter().any(|off| off == p))
    })
}

pub fn wanted_phrases(settings: &Settings) -> Vec<String> {
    let mut out = Vec::new();
    for p in CLIP_PHRASES
        .iter()
        .copied()
        .chain(settings.custom_clip_phrases.iter().map(String::as_str))
    {
        if !p.is_empty()
            && !settings.phrases_off.iter().any(|off| off == p)
            && !out.iter().any(|x| x == p)
        {
            out.push(p.to_string());
        }
    }
    out
}

/// Build the keyword list for KWS fallback from a pre-resolved wanted-phrase list.
/// Always includes cancellation/negation suppressors whenever clip phrases are enabled
/// so "don't clip that" / "don't <phrase>" is consumed instead of triggering a clip.
fn kws_phrases_from_wanted(
    cancel: bool,
    commands: SaveCommands,
    wanted: &ActivePhrases,
) -> Vec<String> {
    let mut phrases = Vec::new();
    let mut push_unique = |p: String| {
        if !p.is_empty() && !phrases.iter().any(|existing| existing == &p) {
            phrases.push(p);
        }
    };
    if cancel || commands.any() {
        for p in CANCEL_PHRASES {
            push_unique((*p).to_string());
        }
    }
    if commands.any() {
        let active = wanted
            .screenshots
            .iter()
            .map(String::as_str)
            .filter(|_| commands.screenshots)
            .chain(
                wanted
                    .clips
                    .iter()
                    .map(String::as_str)
                    .filter(|_| commands.clips),
            );
        for p in active.clone() {
            push_unique(format!("don't {}", p));
            push_unique(format!("do not {}", p));
            push_unique(format!("never {}", p));
        }
        for p in active {
            push_unique(p.to_owned());
        }
    }
    phrases
}

#[cfg(test)]
fn kws_phrases(cancel: bool, clips: bool, settings: &Settings) -> Vec<String> {
    let wanted = ActivePhrases::new(settings);
    kws_phrases_from_wanted(
        cancel,
        SaveCommands {
            clips,
            screenshots: screenshot_enabled(settings),
        },
        &wanted,
    )
}

fn classify_kws_result(
    raw: &str,
    cancel: bool,
    commands: SaveCommands,
    wanted: &ActivePhrases,
) -> Option<VoiceHeard> {
    if raw.trim() == DECOY {
        return None;
    }
    let text = raw.replace('_', " ").trim().to_lowercase();
    match_active_phrases(&text, cancel, commands, wanted)
}

/// Subword pieces and their position in the model vocabulary, most common first.
pub type TokenRanks = HashMap<String, usize>;

pub fn load_token_set(tokens_path: &Path) -> TokenRanks {
    fs::read_to_string(tokens_path)
        .unwrap_or_default()
        .lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let mut parts = line.split_whitespace();
            let token = parts.next()?.to_string();
            Some((
                token,
                parts.next().and_then(|id| id.parse().ok()).unwrap_or(i),
            ))
        })
        .collect()
}

/// Both models use unigram tokenizers whose vocabulary is ordered by likelihood, so the rank
/// stands in for the missing scores. Boosting only works on the exact split a model emits.
fn encode_word_exact(candidate: &str, tokens: &TokenRanks) -> Option<Vec<String>> {
    let chars: Vec<char> = format!("\u{2581}{candidate}").chars().collect();
    let n = chars.len();
    let mut best: Vec<Option<(f32, usize)>> = vec![None; n + 1];
    best[0] = Some((0.0, 0));
    for i in 0..n {
        let Some((cost, _)) = best[i] else { continue };
        let mut piece = String::new();
        for j in (i + 1)..=n {
            piece.push(chars[j - 1]);
            if let Some(&rank) = tokens.get(&piece) {
                let next = cost + 3.0 + ((rank + 1) as f32).ln();
                if best[j].is_none_or(|(c, _)| next < c) {
                    best[j] = Some((next, i));
                }
            }
        }
    }
    let mut out = Vec::new();
    let mut end = n;
    while end > 0 {
        let (_, start) = best[end]?;
        out.push(chars[start..end].iter().collect());
        end = start;
    }
    out.reverse();
    Some(out)
}

/// Split a word the way the model's tokenizer does (with leading SentencePiece U+2581).
/// Handles both uppercase vocabularies (KWS) and lowercase/mixed-case vocabularies (VoxNexus).
/// Checks lowercase before uppercase on ties so lowercase ASR vocabularies get `▁a` rather than `▁A`.
pub fn encode_word(word: &str, token_set: &TokenRanks) -> Option<Vec<String>> {
    let lower = word.to_lowercase();
    let upper = word.to_uppercase();
    let mut best: Option<Vec<String>> = None;
    for cand in [lower.as_str(), upper.as_str(), word] {
        if let Some(toks) = encode_word_exact(cand, token_set) {
            let is_better = match &best {
                None => true,
                Some(prev) => toks.len() < prev.len(),
            };
            if is_better {
                best = Some(toks);
            }
        }
    }
    best
}

/// Adaptive per-keyword boost score and threshold for Zipformer-KWS.
/// Thresholds are low so noisy commands still count. Sound-alike decoys reject near misses.
fn kws_boost_params(token_count: usize) -> (f32, f32) {
    match token_count {
        0..=2 => (1.4, 0.15),
        3..=4 => (2.1, 0.13),
        _ => (2.0, 0.13),
    }
}

/// Build a sherpa-onnx keywords string mapping each phrase to its BPE tokens,
/// adaptive `:score #threshold` tuning, and `@label`.
pub fn encode_keywords(phrases: &[String], token_set: &TokenRanks) -> String {
    let mut lines = Vec::new();
    for phrase in phrases {
        if phrase == "[unk]" {
            continue;
        }
        let mut toks = Vec::new();
        let mut ok = true;
        for w in phrase.split_whitespace() {
            match encode_word(w, token_set) {
                Some(parts) => toks.extend(parts),
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && !toks.is_empty() {
            let (score, threshold) = kws_boost_params(toks.len());
            lines.push(format!(
                "{} :{score:.2} #{threshold:.2} @{}",
                toks.join(" "),
                phrase.replace(' ', "_")
            ));
        }
    }
    lines.join("\n")
}

/// Label for sound-alikes. They compete with real commands and are then discarded.
const DECOY: &str = "__decoy";
/// Longer phrases are distinctive enough without decoys.
const DECOY_MAX_TOKENS: usize = 4;
const MAX_DECOYS: usize = 240;

/// Full keyword list for the Light voice: commands, negations and sound-alike decoys.
fn encode_light_keywords(
    cancel: bool,
    commands: SaveCommands,
    wanted: &ActivePhrases,
    tokens: &TokenRanks,
) -> String {
    let phrases = kws_phrases_from_wanted(cancel, commands, wanted);
    let mut out = encode_keywords(&phrases, tokens);
    let encode = |phrase: &str| -> Option<Vec<String>> {
        let words: Option<Vec<_>> = phrase
            .split_whitespace()
            .map(|w| encode_word(w, tokens))
            .collect();
        Some(words?.concat())
    };
    let mut seen = HashSet::new();
    let active = wanted
        .clips
        .iter()
        .filter(|_| commands.clips)
        .chain(wanted.screenshots.iter().filter(|_| commands.screenshots));
    // "Dude, clip that" sounds like "don't clip that", so listen for it by name.
    for phrase in active.clone() {
        let dude = format!("dude {phrase}");
        if phrases.contains(&dude) {
            continue;
        }
        if let Some(toks) = encode(&dude) {
            // Same total boost as the plain phrase, or "dude, click that" would count too.
            let plain = encode(phrase).map_or(1, |t| t.len());
            let score = kws_boost_params(plain).0 * plain as f32 / toks.len() as f32;
            let threshold = kws_boost_params(toks.len()).1;
            out.push_str(&format!(
                "\n{} :{score:.2} #{threshold:.2} @{}",
                toks.join(" "),
                phrase.replace(' ', "_")
            ));
        }
    }
    for phrase in active {
        let Some(tokens_used) = encode(phrase)
            .map(|t| t.len())
            .filter(|&n| n <= DECOY_MAX_TOKENS)
        else {
            continue;
        };
        // A decoy must never be favored over the command it guards.
        let score = kws_boost_params(tokens_used).0.min(1.76) * 0.85;
        // "Clip the hedges" is not "clip that".
        let unfinished = ["that", "this", "it"]
            .iter()
            .find_map(|w| phrase.strip_suffix(w))
            .filter(|start| start.ends_with(' '))
            .map(|start| format!("{start}the"));
        for decoy in sound_alikes(phrase).into_iter().chain(unfinished) {
            // Never shadow something the user asked for.
            if phrases
                .iter()
                .any(|p| contains_phrase(p, &decoy) || contains_phrase(&decoy, p))
            {
                continue;
            }
            if let Some(toks) = encode(&decoy).filter(|t| !t.is_empty()) {
                if seen.len() < MAX_DECOYS && seen.insert(decoy) {
                    out.push_str(&format!("\n{} :{score:.2} #0.10 @{DECOY}", toks.join(" ")));
                }
            }
        }
    }
    out
}

/// Build the hotword phrase list for streaming ASR (`OnlineRecognizer` with `modified_beam_search`).
/// Includes active clip/screenshot phrases plus cancel phrases so negations ("don't clip")
/// receive matching boost and are never drowned out by positive triggers.
fn asr_hotword_phrases(
    cancel: bool,
    commands: SaveCommands,
    wanted: &ActivePhrases,
) -> Vec<String> {
    let mut phrases = Vec::new();
    let mut push_unique = |p: String| {
        if !p.is_empty() && !phrases.iter().any(|existing| existing == &p) {
            phrases.push(p);
        }
    };
    if cancel || commands.any() {
        for p in CANCEL_PHRASES {
            if *p != "don clip" {
                push_unique((*p).to_string());
            }
        }
    }
    if commands.screenshots {
        for p in &wanted.screenshots {
            push_unique(p.clone());
        }
    }
    if commands.clips {
        for p in &wanted.clips {
            push_unique(p.clone());
        }
    }
    phrases
}

/// Capitalize the first ASCII letter of a word (e.g. "clip" -> "Clip") for sentence-initial
/// BPE hotword boosting in cased ASR models like VoxNexus 24M.
fn capitalize_first(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Encode active phrases into sherpa-onnx streaming ASR hotwords format (BPE tokens + `:score`).
/// Emits both lowercase (mid-sentence) and sentence-capitalized (utterance-initial) variants
/// when they tokenize differently, since VoxNexus emits cased transcripts ("Clip that").
pub fn encode_asr_hotwords(phrases: &[String], token_set: &TokenRanks) -> String {
    let mut lines = Vec::new();
    let mut seen = HashSet::new();
    for phrase in phrases {
        if phrase == "[unk]" {
            continue;
        }
        let words: Vec<&str> = phrase.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        let mut variants: Vec<Vec<String>> = Vec::with_capacity(2);
        // Variant 1: standard (lowercase-preferred) encoding for mid-sentence matches
        let mut lower_toks = Vec::new();
        let mut ok = true;
        for &w in &words {
            match encode_word(w, token_set) {
                Some(parts) => lower_toks.extend(parts),
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if !ok || lower_toks.is_empty() {
            continue;
        }
        variants.push(lower_toks);

        // Variant 2: sentence-capitalized first word for utterance-initial matches ("Clip that")
        let cap_first = capitalize_first(words[0]);
        if let Some(first_parts) = encode_word_exact(&cap_first, token_set) {
            let mut cap_toks = first_parts;
            let mut cap_ok = true;
            for &w in &words[1..] {
                match encode_word(w, token_set) {
                    Some(parts) => cap_toks.extend(parts),
                    None => {
                        cap_ok = false;
                        break;
                    }
                }
            }
            if cap_ok && !cap_toks.is_empty() {
                variants.push(cap_toks);
            }
        }

        // Give each phrase one total boost and share it across its tokens, so capitalization or
        // an awkward split never changes how strongly it is favored. One and two token phrases
        // ("no way") stay gently boosted because everyday speech is full of near misses.
        let tokens = variants.iter().map(Vec::len).min().unwrap_or(0) as f32;
        let total = if tokens >= 3.0 {
            (tokens * 1.35).min(5.4).max(tokens)
        } else {
            tokens * 0.50
        };
        for toks in variants {
            let score = total / toks.len() as f32;
            let line = format!("{} :{score:.2}", toks.join(" "));
            if seen.insert(line.clone()) {
                lines.push(line);
            }
        }
    }
    lines.join("\n")
}

/// 48 kHz mono float32 -> 16 kHz mono float32 (exact 3:1 boxcar decimation) into a reusable buffer.
pub fn downsample_16k_into(chunk48: &[f32], out: &mut Vec<f32>) {
    let n = chunk48.len() / 3;
    out.clear();
    out.reserve(n);
    for tri in chunk48[..n * 3].chunks_exact(3) {
        out.push((tri[0] + tri[1] + tri[2]) / 3.0);
    }
}

// Adaptive silence-gate constants (all sample counts are at 16 kHz).
const PRE_ROLL_SAMPLES: usize = 9_600; // 0.60 s rolling audio memory while asleep
const POPUP_LEAD_SILENCE_SAMPLES: usize = 3_200; // 0.20 s clean silence seeded after clearing pre-popup audio
const SUBFRAME_SAMPLES: usize = 160; // 10 ms activity window (prevents boundary-straddling clicks from waking)
const WAKE_SAMPLES: usize = 1_600; // 0.10 s sustained sound to ignore mechanical key clicks
                                   // Allow a short consonant stop-closure gap (e.g. /p/ in "clip it") after at least 50 ms of
                                   // activity. Quiet samples never count as speech, and the budget is shared across the wake.
const WAKE_GAP_SAMPLES: usize = 1_600; // 100 ms at 16 kHz
/// Light voice listens to the same audio twice: once as is, and once slightly sped up and shifted
/// by half a model step. Each misses different commands, and both share one loaded model.
/// Each entry is the speed and the silence fed first (the model misses words at a stream's start).
const LIGHT_EARS: [(f32, usize); 2] = [(1.0, 9_600), (1.12, 12_160)];
const LIGHT_VETO_SAMPLES: u64 = 7_200; // 0.45 s: a near miss in either ear blocks a command this soon after
const LIGHT_REPEAT_SAMPLES: u64 = 12_800; // 0.80 s: the other ear hearing the same command again
const HANGOVER_SAMPLES: usize = 32_000; // 2.00 s quiet timer before resetting and sleeping
const HP_ALPHA: f32 = 0.94437; // 1st-order high-pass at ~150 Hz (16 kHz sample rate)
const MIN_ABS_RMS: f32 = 0.0010; // ~-60 dB minimum wake level (catches soft/low-gain speech after silence)
const MIN_HOLD_RMS: f32 = 0.0008; // ~-62 dB hold hysteresis
const WAKE_RATIO: f32 = 2.5; // +8.0 dB above room noise floor to wake
const HOLD_RATIO: f32 = 1.8; // +5.1 dB above room noise floor to stay awake / confirm wake
const MAX_NOISE_FLOOR: f32 = 0.35; // allow adapting to loud steady background noise (e.g. 0.07+ RMS)
const NOISE_TAU_DOWN_SECS: f32 = 0.35; // drops rapidly when room gets quiet
const NOISE_TAU_UP_SECS: f32 = 4.0; // adapts slowly to steady fan/AC hum

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VoiceGateStats {
    pub total_chunks: u64,
    pub active_chunks: u64,
    pub gated_chunks: u64,
    pub wakes: u64,
}

#[derive(Debug, Clone)]
pub struct VoiceDiagnostics {
    pub backend: &'static str,
    pub awake: bool,
    pub noise_floor_rms: f32,
    pub wake_threshold_rms: f32,
    pub stats: VoiceGateStats,
    pub session_clip_hits: u64,
    pub session_screenshot_hits: u64,
    pub session_cancel_hits: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GateAction {
    Sleep,
    WakeAndFeed,
    Feed { sleep_after: bool },
}

struct PreRollRing {
    buf: Vec<f32>,
    write_pos: usize,
    len: usize,
}

impl PreRollRing {
    fn new(cap: usize) -> Self {
        Self {
            buf: vec![0.0; cap],
            write_pos: 0,
            len: 0,
        }
    }

    fn clear(&mut self) {
        self.write_pos = 0;
        self.len = 0;
    }

    fn push(&mut self, samples: &[f32]) {
        let cap = self.buf.len();
        if cap == 0 || samples.is_empty() {
            return;
        }
        if samples.len() >= cap {
            self.buf.copy_from_slice(&samples[samples.len() - cap..]);
            self.write_pos = 0;
            self.len = cap;
            return;
        }
        let first = (cap - self.write_pos).min(samples.len());
        self.buf[self.write_pos..self.write_pos + first].copy_from_slice(&samples[..first]);
        let rem = samples.len() - first;
        if rem > 0 {
            self.buf[..rem].copy_from_slice(&samples[first..]);
        }
        self.write_pos = (self.write_pos + samples.len()) % cap;
        self.len = (self.len + samples.len()).min(cap);
    }

    fn drain_into(&mut self, out: &mut Vec<f32>) {
        out.clear();
        if self.len == 0 {
            return;
        }
        let cap = self.buf.len();
        let start = (self.write_pos + cap - self.len) % cap;
        out.reserve(self.len);
        if start < self.write_pos {
            out.extend_from_slice(&self.buf[start..self.write_pos]);
        } else {
            out.extend_from_slice(&self.buf[start..cap]);
            out.extend_from_slice(&self.buf[..self.write_pos]);
        }
        self.clear();
    }
}

struct VoiceGate {
    awake: bool,
    active_samples: usize,
    wake_gap: usize,
    quiet_samples: usize,
    last_seen_gen: u64,
    noise_floor: f32,
    hp_prev_x: f32,
    hp_prev_y: f32,
    preroll: PreRollRing,
    audio16: Vec<f32>,
    replay_buf: Vec<f32>,
    stats: VoiceGateStats,
}

impl VoiceGate {
    fn new() -> Self {
        Self {
            awake: false,
            active_samples: 0,
            wake_gap: 0,
            quiet_samples: 0,
            last_seen_gen: 0,
            noise_floor: MIN_ABS_RMS,
            hp_prev_x: 0.0,
            hp_prev_y: 0.0,
            preroll: PreRollRing::new(PRE_ROLL_SAMPLES),
            audio16: Vec::with_capacity(800),
            replay_buf: Vec::with_capacity(PRE_ROLL_SAMPLES),
            stats: VoiceGateStats::default(),
        }
    }

    fn reset_full(&mut self, current_gen: u64) {
        self.awake = false;
        self.active_samples = 0;
        self.wake_gap = 0;
        self.quiet_samples = 0;
        self.last_seen_gen = current_gen;
        self.noise_floor = MIN_ABS_RMS;
        self.hp_prev_x = 0.0;
        self.hp_prev_y = 0.0;
        self.preroll.clear();
        self.audio16.clear();
        self.replay_buf.clear();
    }

    fn clear_pre_popup_preroll(&mut self) {
        self.preroll.clear();
        self.active_samples = 0;
        self.wake_gap = 0;
        // Seed brief clean silence so the recognizer keeps healthy left-context if the user speaks
        // immediately after the popup opens, without carrying over any pre-popup audio.
        let zeros = [0.0_f32; 800];
        let mut remaining = POPUP_LEAD_SILENCE_SAMPLES;
        while remaining > 0 {
            let n = remaining.min(zeros.len());
            self.preroll.push(&zeros[..n]);
            remaining -= n;
        }
    }

    fn go_to_sleep_keeping_preroll(&mut self) {
        self.awake = false;
        self.active_samples = 0;
        self.wake_gap = 0;
        self.quiet_samples = 0;
    }

    fn finish_sleep(&mut self) {
        self.awake = false;
        self.active_samples = 0;
        self.wake_gap = 0;
        self.quiet_samples = 0;
        self.preroll.clear();
        self.preroll.push(&self.audio16);
    }

    /// Loudness of `audio16[range]` with low hum removed. The filter state carries over.
    #[inline]
    fn highpass_rms(&mut self, range: std::ops::Range<usize>) -> f32 {
        let n = range.len();
        let mut prev_x = self.hp_prev_x;
        let mut prev_y = self.hp_prev_y;
        let mut sum_sq = 0.0_f64;
        for &raw in &self.audio16[range] {
            let x = if raw.is_finite() { raw } else { 0.0 };
            let y = HP_ALPHA * (prev_y + x - prev_x);
            prev_x = x;
            prev_y = y;
            sum_sq += (y as f64) * (y as f64);
        }
        self.hp_prev_x = prev_x;
        self.hp_prev_y = prev_y;
        (sum_sq / n as f64).sqrt() as f32
    }

    fn update_noise_floor(&mut self, rms: f32, n_samples: usize) {
        let dt = n_samples as f32 / RATE as f32;
        if rms <= self.noise_floor {
            let alpha = 1.0 - (-dt / NOISE_TAU_DOWN_SECS).exp();
            self.noise_floor += alpha * (rms - self.noise_floor);
        } else {
            // Clamp upward target so loud speech bursts barely nudge the room floor,
            // while a continuous fan/AC hum smoothly raises the floor over several seconds.
            let target = rms
                .min(self.noise_floor.max(MIN_ABS_RMS) * WAKE_RATIO)
                .min(MAX_NOISE_FLOOR);
            let alpha = 1.0 - (-dt / NOISE_TAU_UP_SECS).exp();
            self.noise_floor =
                (self.noise_floor + alpha * (target - self.noise_floor)).min(MAX_NOISE_FLOOR);
        }
    }

    fn wake_threshold(&self) -> f32 {
        // Use +8 dB in quiet/normal rooms, and taper the margin in loud steady rooms so
        // speech over a loud fan/AC still wakes while steady noise sleeps cleanly.
        (self.noise_floor * WAKE_RATIO)
            .min(self.noise_floor * 1.65 + 0.03)
            .max(MIN_ABS_RMS)
    }

    fn hold_threshold(&self) -> f32 {
        (self.noise_floor * HOLD_RATIO)
            .min(self.noise_floor * 1.35 + 0.016)
            .max(MIN_HOLD_RMS)
    }

    fn observe_inactive(&mut self) {
        let mut offset = 0;
        let total = self.audio16.len();
        while offset < total {
            let end = (offset + SUBFRAME_SAMPLES).min(total);
            let n = end - offset;
            let rms = self.highpass_rms(offset..end);
            self.update_noise_floor(rms, n);
            offset = end;
        }
        self.preroll.push(&self.audio16);
    }

    #[cfg(test)]
    fn step_audio16(&mut self) -> GateAction {
        self.step_with_policy(false)
    }

    /// Evaluate `self.audio16` in 10 ms sub-frames so short mechanical clicks straddling a
    /// 50 ms chunk boundary can never accumulate a full 100 ms wake window.
    fn step_with_policy(&mut self, always_awake: bool) -> GateAction {
        let total = self.audio16.len();
        if total == 0 {
            return GateAction::Sleep;
        }
        self.stats.total_chunks += 1;
        let was_awake = self.awake;
        // Preserve pre-roll on a live switch and keep tracking room noise
        // so turning power saving back on needs no recalibration.
        let mut woke_this_chunk = always_awake && !was_awake;
        if woke_this_chunk {
            self.awake = true;
            self.active_samples = 0;
            self.wake_gap = 0;
        }
        let mut offset = 0;
        while offset < total {
            let end = (offset + SUBFRAME_SAMPLES).min(total);
            let n = end - offset;
            let rms = self.highpass_rms(offset..end);

            let wake_th = self.wake_threshold();
            let hold_th = self.hold_threshold();
            self.update_noise_floor(rms, n);

            if !self.awake {
                let active = if self.active_samples == 0 {
                    self.wake_gap = 0;
                    rms >= wake_th
                } else {
                    rms >= hold_th
                };
                if active {
                    self.active_samples += n;
                    if self.active_samples >= WAKE_SAMPLES {
                        self.awake = true;
                        woke_this_chunk = true;
                        self.active_samples = 0;
                        self.wake_gap = 0;
                        self.quiet_samples = 0;
                    }
                } else if self.active_samples >= WAKE_SAMPLES / 2
                    && self.wake_gap + n <= WAKE_GAP_SAMPLES
                {
                    self.wake_gap += n;
                } else {
                    self.active_samples = 0;
                    self.wake_gap = 0;
                }
            } else if always_awake || rms >= hold_th {
                self.quiet_samples = 0;
            } else {
                self.quiet_samples += n;
            }
            offset = end;
        }

        if woke_this_chunk {
            self.preroll.push(&self.audio16);
            self.preroll.drain_into(&mut self.replay_buf);
            self.stats.active_chunks += 1;
            self.stats.wakes += 1;
            GateAction::WakeAndFeed
        } else if !was_awake {
            self.preroll.push(&self.audio16);
            self.stats.gated_chunks += 1;
            GateAction::Sleep
        } else {
            self.stats.active_chunks += 1;
            GateAction::Feed {
                sleep_after: self.quiet_samples >= HANGOVER_SAMPLES,
            }
        }
    }
}

fn empty_keywords_file(base: &Path) -> PathBuf {
    let p = base.join("keywords.txt");
    if p.is_file() {
        return p;
    }
    let fallback = version::data_dir().join("kws_empty.txt");
    let _ = fs::create_dir_all(version::data_dir());
    if !fallback.is_file() {
        let _ = fs::write(&fallback, "");
    }
    fallback
}

/// What the app's own small model answers, by its label in `clip-listener.txt`.
const LISTENER_CLIPS: &[&str] = &["clip that", "clip it", "save a clip"];
const LISTENER_SCREENSHOTS: &[&str] = &[SCREENSHOT_PHRASE, "screenshot that", "screen shot this"];
const LISTENER_LEAD: usize = 9_600; // 0.60 s of silence before the first sound, as in training
const LISTENER_REPEAT_SAMPLES: u64 = 7_680; // 0.48 s: a flicker inside one command

/// Clip it!'s own Light voice: trained on the built-in phrases only.
struct Listener {
    recognizer: OnlineRecognizer,
    stream: Option<OnlineStream>,
    /// Answers of this stream already handled.
    read: usize,
    clock: u64,
    last_hit: [Option<u64>; 3],
    blocked_at: Option<u64>,
}

impl Listener {
    fn load(dir: &Path) -> anyhow::Result<Self> {
        let recognizer = OnlineRecognizer::small_ctc(
            &dir.join("clip-listener.txt"),
            &dir.join("clip-listener.onnx"),
            1,
        )?;
        Ok(Self {
            recognizer,
            stream: None,
            read: 0,
            clock: 0,
            last_hit: [None; 3],
            blocked_at: None,
        })
    }

    /// Phrases the user added need the keyword spotter as well.
    fn covers(commands: SaveCommands, wanted: &ActivePhrases) -> bool {
        (!commands.clips
            || wanted
                .clips
                .iter()
                .all(|p| LISTENER_CLIPS.contains(&p.as_str())))
            && (!commands.screenshots
                || wanted
                    .screenshots
                    .iter()
                    .all(|p| LISTENER_SCREENSHOTS.contains(&p.as_str())))
    }

    fn knows(phrase: &str) -> bool {
        LISTENER_CLIPS.contains(&phrase) || LISTENER_SCREENSHOTS.contains(&phrase)
    }

    fn stop(&mut self) {
        self.stream = None;
        self.read = 0;
    }

    fn hear(
        &mut self,
        audio16: &[f32],
        cancel: bool,
        commands: SaveCommands,
        wanted: &ActivePhrases,
    ) -> Option<VoiceHeard> {
        self.clock += audio16.len() as u64;
        if self.stream.is_none() {
            match self.recognizer.create_stream() {
                Ok(stream) => {
                    stream.accept_waveform(RATE, &[0.0; LISTENER_LEAD]);
                    self.stream = Some(stream);
                    self.read = 0;
                }
                Err(e) => {
                    log::warn!("Voice stream creation error: {e}");
                    return None;
                }
            }
        }
        let stream = self.stream.as_ref()?;
        stream.accept_waveform(RATE, audio16);
        let mut decoded = false;
        while self.recognizer.is_ready(stream) {
            self.recognizer.decode(stream);
            decoded = true;
        }
        if !decoded {
            return None;
        }
        let all = self.recognizer.get_result(stream);
        let mut heard = None;
        for label in all.split_whitespace().skip(self.read) {
            self.read += 1;
            heard = self
                .judge(&label.replace('_', " "), cancel, commands, wanted)
                .or(heard);
        }
        heard
    }

    /// Applies the user's phrase choices and drops flickers inside one command.
    fn judge(
        &mut self,
        text: &str,
        cancel: bool,
        commands: SaveCommands,
        wanted: &ActivePhrases,
    ) -> Option<VoiceHeard> {
        let kind = if LISTENER_CLIPS.contains(&text) {
            VoiceKind::Clip
        } else if LISTENER_SCREENSHOTS.contains(&text) {
            VoiceKind::Screenshot
        } else {
            VoiceKind::Cancel
        };
        let on = match kind {
            VoiceKind::Cancel => {
                self.blocked_at = Some(self.clock);
                cancel
            }
            VoiceKind::Clip => commands.clips && wanted.clips.iter().any(|p| p == text),
            VoiceKind::Screenshot => {
                commands.screenshots && wanted.screenshots.iter().any(|p| p == text)
            }
        };
        let blocked = kind != VoiceKind::Cancel
            && self
                .blocked_at
                .is_some_and(|t| self.clock - t < LIGHT_VETO_SAMPLES);
        if !on || blocked || !self.first_in(kind, LISTENER_REPEAT_SAMPLES) {
            return None;
        }
        Some(VoiceHeard {
            kind,
            text: text.to_string(),
        })
    }

    /// Notes a command of this kind, unless one already counted within `gap`.
    fn first_in(&mut self, kind: VoiceKind, gap: u64) -> bool {
        let last = &mut self.last_hit[kind as usize];
        if last.is_some_and(|t| self.clock - t < gap) {
            return false;
        }
        *last = Some(self.clock);
        true
    }
}

/// `--check-package`: the bundled model must load and answer.
pub fn check_listener(dir: &Path) -> anyhow::Result<()> {
    let mut listener = Listener::load(dir)?;
    let wanted = ActivePhrases::new(&Settings::default());
    let heard = listener.hear(
        &[0.0; 16_000],
        false,
        SaveCommands {
            clips: true,
            screenshots: true,
        },
        &wanted,
    );
    anyhow::ensure!(
        listener.stream.is_some() && heard.is_none(),
        "The light voice model misbehaves"
    );
    Ok(())
}

fn load_spotter() -> anyhow::Result<Option<(KeywordSpotter, TokenRanks)>> {
    let Some((tokens_p, enc, dec, joi)) = model_files(None) else {
        return Ok(None);
    };
    let empty_kw = empty_keywords_file(&model_dir());
    let spotter = KeywordSpotter::new(
        &tokens_p,
        &enc,
        &dec,
        &joi,
        &empty_kw,
        1,
        KEYWORDS_SCORE,
        KEYWORDS_THRESHOLD,
    )?;
    Ok(Some((spotter, load_token_set(&tokens_p))))
}

struct LightEar {
    stream: KeywordStream,
    speed: f32,
    /// Resampler position and previous sample, carried between chunks.
    pos: f32,
    prev: f32,
}

impl LightEar {
    fn new(
        spotter: &KeywordSpotter,
        keywords: &str,
        speed: f32,
        lead: usize,
    ) -> anyhow::Result<Self> {
        let stream = spotter.create_stream_with_keywords(keywords)?;
        stream.accept_waveform(RATE, &vec![0.0; lead]);
        Ok(Self {
            stream,
            speed,
            pos: 1.0,
            prev: 0.0,
        })
    }

    fn accept(&mut self, samples: &[f32]) {
        if self.speed == 1.0 {
            self.stream.accept_waveform(RATE, samples);
        } else {
            let faster = speed_up(samples, self.speed, &mut self.pos, &mut self.prev);
            self.stream.accept_waveform(RATE, &faster);
        }
    }
}

/// Linear resampling that continues smoothly from one chunk to the next.
fn speed_up(samples: &[f32], speed: f32, pos: &mut f32, prev: &mut f32) -> Vec<f32> {
    let mut out = Vec::with_capacity((samples.len() as f32 / speed) as usize + 2);
    let Some(&last) = samples.last() else {
        return out;
    };
    while (*pos as usize) < samples.len() {
        let i = *pos as usize;
        let from = if i == 0 { *prev } else { samples[i - 1] };
        out.push(from + (samples[i] - from) * pos.fract());
        *pos += speed;
    }
    *pos -= samples.len() as f32;
    *prev = last;
    out
}

/// Decides which detections count when several ears hear the same audio.
#[derive(Default)]
struct EarJudge {
    clock: u64,
    blocked_at: Option<u64>,
    last_hit: Option<(u64, usize)>,
}

impl EarJudge {
    /// `None` is a near miss or a negation that must not save anything.
    fn pick(
        &mut self,
        samples: usize,
        heard: Vec<(usize, Option<VoiceHeard>)>,
    ) -> Option<VoiceHeard> {
        self.clock += samples as u64;
        let now = self.clock;
        if heard.iter().any(|(_, h)| h.is_none()) {
            self.blocked_at = Some(now);
        }
        let blocked = self
            .blocked_at
            .is_some_and(|t| now - t < LIGHT_VETO_SAMPLES);
        let last = self.last_hit;
        let (ear, hit) = heard
            .into_iter()
            .filter_map(|(ear, h)| Some((ear, h?)))
            .filter(|(_, h)| h.kind == VoiceKind::Cancel || !blocked)
            .filter(|(ear, _)| {
                last.is_none_or(|(t, e)| e == *ear || now - t >= LIGHT_REPEAT_SAMPLES)
            })
            .min_by_key(|(_, h)| h.kind != VoiceKind::Cancel)?;
        self.last_hit = Some((now, ear));
        Some(hit)
    }
}

enum LoadedVoice {
    Asr {
        recognizer: OnlineRecognizer,
        tokens: TokenRanks,
        stream: OnlineStream,
        hotwords_key: Option<(SaveCommands, bool, ActivePhrases)>,
        silent_chunks: u32,
        last_gen: u64,
        last_raw: String,
        last_cancel: bool,
        last_commands: SaveCommands,
        last_wanted: ActivePhrases,
    },
    Kws {
        /// Hears the built-in phrases. Missing model: the spotter hears everything.
        listener: Option<Listener>,
        /// Only loaded while a phrase of the user's own is on, or without a listener.
        spotter: Option<(KeywordSpotter, TokenRanks)>,
        ears: Vec<LightEar>,
        judge: EarJudge,
        stream_key: Option<(SaveCommands, bool, ActivePhrases)>,
        keywords: String,
        had_speech: bool,
        silent_chunks: u32,
    },
}

impl LoadedVoice {
    fn reset_stream(&mut self) {
        match self {
            LoadedVoice::Asr {
                recognizer,
                stream,
                silent_chunks,
                last_raw,
                ..
            } => {
                recognizer.reset(stream);
                last_raw.clear();
                *silent_chunks = 0;
            }
            LoadedVoice::Kws {
                listener,
                ears,
                judge,
                had_speech,
                silent_chunks,
                ..
            } => {
                if let Some(l) = listener {
                    l.stop();
                }
                ears.clear();
                *judge = EarJudge::default();
                *had_speech = false;
                *silent_chunks = 0;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceMode {
    Full,
    Light,
}

struct VoiceRuntime {
    mode: VoiceMode,
    loaded: Option<LoadedVoice>,
    gate: VoiceGate,
    session_clip_hits: u64,
    session_screenshot_hits: u64,
    session_cancel_hits: u64,
}

/// Effective KWS stream cache key: ignores `cancel` toggling while save commands stay enabled
/// because `kws_phrases_from_wanted` emits the exact same keyword list (with cancel suppressors),
/// so opening or dismissing a popup mid-"don't clip that" never splits the command. Popups that
/// open while the gate is asleep already start from a clean stream.
fn kws_stream_key_matches(
    existing: Option<&(SaveCommands, bool, ActivePhrases)>,
    cancel: bool,
    commands: SaveCommands,
    wanted: &ActivePhrases,
) -> bool {
    let want_cancel_group = cancel || commands.any();
    existing.is_some_and(|(hc, wc, w)| *hc == commands && *wc == want_cancel_group && w == wanted)
}

pub struct VoiceCommands {
    runtime: Mutex<VoiceRuntime>,
    loading: AtomicBool,
    ready: AtomicBool,
    failed: AtomicBool,
    wanted: AtomicBool,
    active: AtomicBool,
    generation: AtomicU64,
    session_id: AtomicU64,
    tx: Sender<VoiceHeard>,
}

impl VoiceCommands {
    pub fn new(tx: Sender<VoiceHeard>) -> Arc<Self> {
        Arc::new(Self {
            runtime: Mutex::new(VoiceRuntime {
                mode: VoiceMode::Full,
                loaded: None,
                gate: VoiceGate::new(),
                session_clip_hits: 0,
                session_screenshot_hits: 0,
                session_cancel_hits: 0,
            }),
            loading: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            wanted: AtomicBool::new(false),
            active: AtomicBool::new(false),
            generation: AtomicU64::new(0),
            session_id: AtomicU64::new(0),
            tx,
        })
    }

    /// Snapshot voice recognizer & silence-gate health on demand (zero ongoing runtime cost).
    pub fn diagnostics(&self) -> VoiceDiagnostics {
        let rt = self.runtime.lock();
        let backend = match &rt.loaded {
            Some(LoadedVoice::Asr { .. }) => "VoxNexus 24M",
            Some(LoadedVoice::Kws {
                listener: Some(_),
                spotter,
                ..
            }) if rt.mode == VoiceMode::Light => {
                if spotter.is_some() {
                    "Clip it! light voice + custom phrases"
                } else {
                    "Clip it! light voice"
                }
            }
            Some(LoadedVoice::Kws { .. }) if rt.mode == VoiceMode::Light => {
                "Zipformer-KWS (light mode)"
            }
            Some(LoadedVoice::Kws { .. }) => "Zipformer-KWS (fallback)",
            None if self.loading.load(Ordering::Relaxed) => "loading",
            None => "unloaded",
        };
        VoiceDiagnostics {
            backend,
            awake: rt.gate.awake,
            noise_floor_rms: rt.gate.noise_floor,
            wake_threshold_rms: rt.gate.wake_threshold(),
            stats: rt.gate.stats,
            session_clip_hits: rt.session_clip_hits,
            session_screenshot_hits: rt.session_screenshot_hits,
            session_cancel_hits: rt.session_cancel_hits,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Relaxed)
    }

    /// Voice commands are on but their model couldn't be loaded.
    pub fn load_failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
            && self.wanted.load(Ordering::Relaxed)
            && !self.is_loading()
    }

    pub fn is_loading(&self) -> bool {
        self.loading.load(Ordering::Relaxed)
    }

    pub fn set_lite_mode(&self, lite: bool) {
        self.set_mode(if lite {
            VoiceMode::Light
        } else {
            VoiceMode::Full
        });
    }

    pub fn set_mode(&self, mode: VoiceMode) {
        let dropped = {
            let mut rt = self.runtime.lock();
            if rt.mode == mode {
                return;
            }
            rt.mode = mode;
            self.ready.store(false, Ordering::Release);
            let gen = self.generation.load(Ordering::Acquire);
            rt.gate.reset_full(gen);
            rt.loaded.take()
        };
        if dropped.is_some() {
            drop(dropped);
            log::info!("voice model switched to {mode:?}");
            winutil::trim_working_set();
        }
    }

    pub fn start(&self) {
        self.generation.fetch_add(1, Ordering::Release);
        self.active.store(true, Ordering::Release);
    }

    pub fn stop(&self) {
        self.active.store(false, Ordering::Release);
    }

    /// Claim ownership for a newly opened microphone capture session and wipe any prior mic's
    /// partial transcript, buffered pre-roll, and noise floor before the first chunk arrives.
    pub fn begin_mic_session(&self) -> u64 {
        let mut rt = self.runtime.lock();
        let next = self.session_id.fetch_add(1, Ordering::AcqRel) + 1;
        let gen = self.generation.load(Ordering::Acquire);
        if let Some(voice) = rt.loaded.as_mut() {
            voice.reset_stream();
        }
        rt.gate.reset_full(gen);
        next
    }

    /// Release a microphone capture session. Ignored if a newer capture session has already
    /// taken ownership so a retiring listener cannot reset its replacement.
    pub fn end_mic_session(&self, session: u64) {
        let mut rt = self.runtime.lock();
        if self.session_id.load(Ordering::Acquire) != session {
            return;
        }
        let gen = self.generation.load(Ordering::Acquire);
        if let Some(voice) = rt.loaded.as_mut() {
            voice.reset_stream();
        }
        rt.gate.reset_full(gen);
    }

    /// Clear any half-finished transcript and buffered pre-roll (used on unload/tests).
    pub fn reset_stream_and_preroll(&self) {
        let mut rt = self.runtime.lock();
        let gen = self.generation.load(Ordering::Acquire);
        if let Some(voice) = rt.loaded.as_mut() {
            voice.reset_stream();
        }
        rt.gate.reset_full(gen);
    }

    pub fn unload(&self) {
        self.wanted.store(false, Ordering::Release);
        self.active.store(false, Ordering::Release);
        let dropped = {
            let mut rt = self.runtime.lock();
            self.ready.store(false, Ordering::Release);
            let gen = self.generation.load(Ordering::Acquire);
            rt.gate.reset_full(gen);
            rt.loaded.take().is_some()
        };
        if dropped {
            log::info!("unloaded voice commands model");
            winutil::trim_working_set();
        }
    }

    pub fn load(self: &Arc<Self>) {
        {
            // A rapid game restart can coincide with a previous load being discarded.
            let _rt = self.runtime.lock();
            self.wanted.store(true, Ordering::Release);
            if self.ready.load(Ordering::Relaxed)
                || self.loading.load(Ordering::Acquire)
                || !available()
            {
                return;
            }
            self.loading.store(true, Ordering::Release);
        }
        let me = Arc::clone(self);
        std::thread::Builder::new()
            .name("voice-model".to_string())
            .spawn(move || loop {
                let mode = me.runtime.lock().mode;
                let lite = mode == VoiceMode::Light;
                let load_asr = || -> anyhow::Result<Option<(LoadedVoice, &'static str)>> {
                    let Some((tokens_p, enc, dec, joi)) = asr_model_files(None) else {
                        return Ok(None);
                    };
                    let tokens = load_token_set(&tokens_p);
                    let recognizer = OnlineRecognizer::streaming_transducer(
                        &tokens_p, &enc, &dec, &joi, 1, true,
                    )?;
                    let stream = recognizer.create_stream()?;
                    Ok(Some((
                        LoadedVoice::Asr {
                            recognizer,
                            tokens,
                            stream,
                            hotwords_key: None,
                            silent_chunks: 0,
                            last_gen: me.generation.load(Ordering::Relaxed),
                            last_raw: String::new(),
                            last_cancel: false,
                            last_commands: SaveCommands::default(),
                            last_wanted: ActivePhrases::default(),
                        },
                        "VoxNexus 24M",
                    )))
                };
                let load_kws = || -> anyhow::Result<Option<(LoadedVoice, &'static str)>> {
                    let listener = Listener::load(&model_dir())
                        .map_err(|e| {
                            log::warn!("Light voice model: {e}; using the keyword spotter")
                        })
                        .ok();
                    let spotter = if listener.is_none() {
                        load_spotter()?
                    } else {
                        None
                    };
                    if listener.is_none() && spotter.is_none() {
                        return Ok(None);
                    }
                    let backend = match (&listener, lite) {
                        (Some(_), _) => "Clip it! light voice",
                        (None, true) => "Zipformer-KWS (light mode)",
                        (None, false) => "Zipformer-KWS",
                    };
                    Ok(Some((
                        LoadedVoice::Kws {
                            listener,
                            spotter,
                            ears: Vec::new(),
                            judge: EarJudge::default(),
                            stream_key: None,
                            keywords: String::new(),
                            had_speech: false,
                            silent_chunks: 0,
                        },
                        backend,
                    )))
                };
                let res = (|| -> anyhow::Result<(LoadedVoice, &'static str)> {
                    let first = if lite { load_kws()? } else { load_asr()? };
                    let loaded = match first {
                        Some(v) => Some(v),
                        None if lite => {
                            log::warn!(
                                "Light voice mode model missing at {}; using the full voice model",
                                model_dir().display()
                            );
                            load_asr()?
                        }
                        None => load_kws()?,
                    };
                    loaded.ok_or_else(|| anyhow::anyhow!("Voice model files missing"))
                })();
                let mut rt = me.runtime.lock();
                if !me.wanted.load(Ordering::Acquire) {
                    me.loading.store(false, Ordering::Release);
                    drop(rt);
                    drop(res);
                    winutil::trim_working_set();
                    break;
                }
                // Follow the latest selection without starting overlapping model loaders.
                if rt.mode != mode {
                    continue;
                }
                me.failed.store(res.is_err(), Ordering::Relaxed);
                match res {
                    Ok((loaded, backend)) => {
                        rt.loaded = Some(loaded);
                        me.ready.store(true, Ordering::Release);
                        log::info!("voice commands ready ({})", backend);
                    }
                    Err(e) => log::warn!("Couldn't load {mode:?}: {e}"),
                }
                me.loading.store(false, Ordering::Release);
                break;
            })
            .map(drop)
            .unwrap_or_else(|err| {
                self.failed.store(true, Ordering::Relaxed);
                self.loading.store(false, Ordering::Release);
                log::warn!("Couldn't start voice loader: {}", err);
            });
    }

    /// Allocation-free steady-state entry point using a pre-synced `VoiceSettings` snapshot.
    pub fn feed_with_config(&self, chunk48: &[f32], gated: bool, config: &VoiceSettings) {
        self.feed_internal(None, chunk48, gated, config);
    }

    /// Session-scoped steady-state entry point so a retiring mic listener can never feed a
    /// replacement microphone session.
    pub fn feed_session(&self, session: u64, chunk48: &[f32], gated: bool, config: &VoiceSettings) {
        if self.session_id.load(Ordering::Acquire) != session {
            return;
        }
        self.feed_internal(Some(session), chunk48, gated, config);
    }

    fn feed_internal(
        &self,
        session: Option<u64>,
        chunk48: &[f32],
        gated: bool,
        config: &VoiceSettings,
    ) {
        if !self.ready.load(Ordering::Acquire) {
            return;
        }
        let cancel = self.active.load(Ordering::Acquire) && config.voice_cancel;
        let commands = SaveCommands {
            clips: config.hype_phrases && !gated && !config.phrases.clips.is_empty(),
            screenshots: config.voice_screenshot
                && !gated
                && !config.phrases.screenshots.is_empty(),
        };

        let mut rt = self.runtime.lock();
        if let Some(sid) = session {
            if self.session_id.load(Ordering::Acquire) != sid {
                return;
            }
        }
        let VoiceRuntime {
            mode: _,
            loaded,
            gate,
            session_clip_hits,
            session_screenshot_hits,
            session_cancel_hits,
        } = &mut *rt;
        let Some(voice) = loaded.as_mut() else {
            return;
        };

        downsample_16k_into(chunk48, &mut gate.audio16);
        if gate.audio16.is_empty() {
            return;
        }

        let gen = self.generation.load(Ordering::Acquire);
        if gen != gate.last_seen_gen {
            gate.last_seen_gen = gen;
            if !gate.awake {
                // Popup opened while asleep/inactive: discard any pre-popup audio in the pre-roll
                // buffer so a command finished before the popup cannot wake and cancel it.
                gate.clear_pre_popup_preroll();
                voice.reset_stream();
            }
        }

        if !cancel && !commands.any() {
            // Keep pre-roll and noise-floor warm while inactive, and reset any half-finished
            // utterance so stale words can never glue onto speech after voice re-enables.
            gate.observe_inactive();
            if gate.awake {
                voice.reset_stream();
                gate.go_to_sleep_keeping_preroll();
            }
            return;
        }

        let (samples, sleep_after) = match gate.step_with_policy(config.voice_always_awake) {
            GateAction::Sleep => return,
            GateAction::WakeAndFeed => (gate.replay_buf.as_slice(), false),
            GateAction::Feed { sleep_after } => (gate.audio16.as_slice(), sleep_after),
        };

        if let Some(kind) =
            self.process_audio(voice, samples, gen, cancel, commands, &config.phrases)
        {
            match kind {
                VoiceKind::Clip => *session_clip_hits += 1,
                VoiceKind::Screenshot => *session_screenshot_hits += 1,
                VoiceKind::Cancel => *session_cancel_hits += 1,
            }
        }

        if sleep_after {
            voice.reset_stream();
            gate.finish_sleep();
        }
    }

    fn process_audio(
        &self,
        voice: &mut LoadedVoice,
        audio16: &[f32],
        gen: u64,
        cancel: bool,
        commands: SaveCommands,
        wanted: &ActivePhrases,
    ) -> Option<VoiceKind> {
        match voice {
            LoadedVoice::Asr {
                recognizer,
                tokens,
                stream,
                hotwords_key,
                silent_chunks,
                last_gen,
                last_raw,
                last_cancel,
                last_commands,
                last_wanted,
            } => {
                // Keep per-stream hotword boosting synced to the active phrase set.
                // Ignores `cancel` toggling while save commands stay enabled (same invariant as KWS)
                // so opening/dismissing a popup mid-utterance never drops buffered speech.
                let want_cancel_group = cancel || commands.any();
                let hw_matches = hotwords_key.as_ref().is_some_and(|(hc, wc, w)| {
                    *hc == commands && *wc == want_cancel_group && w == wanted
                });
                if !hw_matches {
                    let phrases = asr_hotword_phrases(cancel, commands, wanted);
                    let hw_str = encode_asr_hotwords(&phrases, tokens);
                    let next_stream = if hw_str.is_empty() {
                        recognizer.create_stream()
                    } else {
                        recognizer.create_stream_with_hotwords(&hw_str)
                    };
                    match next_stream {
                        Ok(s) => {
                            *stream = s;
                            *hotwords_key = Some((commands, want_cancel_group, wanted.clone()));
                            last_raw.clear();
                            *silent_chunks = 0;
                        }
                        Err(e) => {
                            log::warn!("ASR hotword stream creation error: {}", e);
                            *hotwords_key = Some((commands, want_cancel_group, wanted.clone()));
                        }
                    }
                }
                // After 1.6s (32 chunks) of dead silence with no pending partial transcript,
                // skip neural decoding until sound resumes (matches rule1_min_trailing_silence = 1.6s).
                let peak = audio16.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
                if peak < 0.001 {
                    *silent_chunks = silent_chunks.saturating_add(1);
                    if *silent_chunks >= 32 && last_raw.is_empty() {
                        if *silent_chunks == 32 {
                            recognizer.reset(stream);
                        }
                        return None;
                    }
                } else {
                    *silent_chunks = 0;
                }
                // Check generation boundary BEFORE feeding audio. If a popup opened while awake
                // in the middle of a negation prefix ("don't" -> popup -> "clip that"), preserve
                // the live stream so the negation isn't dropped into a false clip. Otherwise reset
                // so completed pre-popup speech can never trigger on the new popup.
                if *last_gen != gen {
                    let existing = recognizer.get_result(stream);
                    let existing_norm = normalize_transcript(&existing);
                    let already_cancel = CANCEL_PHRASES
                        .iter()
                        .any(|p| contains_phrase(&existing_norm, p));
                    let preserve_negation = !existing_norm.is_empty()
                        && !already_cancel
                        && ends_with_negation_prefix(&existing_norm);
                    if !preserve_negation {
                        recognizer.reset(stream);
                        last_raw.clear();
                    }
                    *last_gen = gen;
                }
                stream.accept_waveform(RATE, audio16);
                let mut decoded = false;
                while recognizer.is_ready(stream) {
                    recognizer.decode(stream);
                    decoded = true;
                }
                let config_changed =
                    *last_cancel != cancel || *last_commands != commands || last_wanted != wanted;
                if decoded || (config_changed && !last_raw.is_empty()) {
                    let raw = if decoded {
                        recognizer.get_result(stream)
                    } else {
                        last_raw.clone()
                    };
                    if raw != *last_raw || config_changed {
                        let matched = if !raw.is_empty() {
                            match_active_phrases(&raw, cancel, commands, wanted)
                        } else {
                            None
                        };
                        *last_cancel = cancel;
                        *last_commands = commands;
                        if last_wanted != wanted {
                            last_wanted.clone_from(wanted);
                        }
                        if let Some(heard) = matched {
                            let kind = heard.kind;
                            recognizer.reset(stream);
                            last_raw.clear();
                            if kind == VoiceKind::Cancel {
                                self.active.store(false, Ordering::Release);
                            }
                            if super::crashlog::DETAILED.load(Ordering::Relaxed) {
                                log::info!("voice: heard \"{}\"", heard.text);
                            } else {
                                let label = match kind {
                                    VoiceKind::Clip => "clip",
                                    VoiceKind::Cancel => "cancel",
                                    VoiceKind::Screenshot => "screenshot",
                                };
                                log::info!("voice: heard {label} command");
                            }
                            let _ = self.tx.send(heard);
                            return Some(kind);
                        }
                        *last_raw = raw;
                    }
                    if decoded && recognizer.is_endpoint(stream) {
                        recognizer.reset(stream);
                        last_raw.clear();
                    }
                }
            }
            LoadedVoice::Kws {
                listener,
                spotter,
                ears,
                judge,
                stream_key,
                keywords,
                had_speech,
                silent_chunks,
            } => {
                if !kws_stream_key_matches(stream_key.as_ref(), cancel, commands, wanted) {
                    ears.clear();
                    *stream_key = Some((commands, cancel || commands.any(), wanted.clone()));
                    keywords.clear();
                    if listener.is_some() && Listener::covers(commands, wanted) {
                        *spotter = None;
                    } else {
                        if spotter.is_none() {
                            *spotter = load_spotter().unwrap_or_else(|e| {
                                log::warn!("Couldn't load custom phrases: {e}");
                                None
                            });
                        }
                        if let Some((_, tokens)) = spotter {
                            *keywords = encode_light_keywords(cancel, commands, wanted, tokens);
                        }
                    }
                }
                if keywords.is_empty() && listener.is_none() {
                    return None;
                }
                // Reusing a stream after a pause can silently swallow the next command. A new one
                // shares the loaded model and takes a few milliseconds.
                if ears.is_empty() && listener.as_ref().is_none_or(|l| l.stream.is_none()) {
                    *had_speech = false;
                    *silent_chunks = 0;
                }
                if let Some((spotter, _)) = spotter
                    .as_ref()
                    .filter(|_| ears.is_empty() && !keywords.is_empty())
                {
                    let fresh: anyhow::Result<Vec<_>> = LIGHT_EARS
                        .iter()
                        .map(|&(speed, lead)| LightEar::new(spotter, keywords, speed, lead))
                        .collect();
                    match fresh {
                        Ok(fresh) => *ears = fresh,
                        Err(e) => {
                            log::warn!("Voice stream creation error: {}", e);
                            // Try again when the phrases change, not on every audio chunk.
                            keywords.clear();
                            if listener.is_none() {
                                self.active.store(false, Ordering::Release);
                                return None;
                            }
                        }
                    }
                }
                // Skip dead silence before speech starts (prevents Zipformer-KWS left-context
                // silence drift and eliminates idle CPU), while still flushing 1.2s (24 chunks)
                // of trailing silence after speech ends before resetting to idle.
                let peak = audio16.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
                if peak < 0.001 {
                    if !*had_speech {
                        return None;
                    }
                    *silent_chunks = silent_chunks.saturating_add(1);
                    if *silent_chunks >= 24 {
                        if let Some(l) = listener {
                            l.stop();
                        }
                        ears.clear();
                        *had_speech = false;
                        *silent_chunks = 0;
                        return None;
                    }
                } else {
                    *had_speech = true;
                    *silent_chunks = 0;
                }
                let mut detections = Vec::new();
                for (i, ear) in ears.iter_mut().enumerate() {
                    let Some((spotter, _)) = spotter.as_ref() else {
                        break;
                    };
                    ear.accept(audio16);
                    while spotter.is_ready(&ear.stream) {
                        spotter.decode(&ear.stream);
                        let raw = spotter.get_result(&ear.stream);
                        if !raw.is_empty() {
                            // Keep the context for a quick repeat. The next pause starts clean streams.
                            spotter.reset(&ear.stream);
                            *silent_chunks = 0;
                            detections
                                .push((i, classify_kws_result(&raw, cancel, commands, wanted)));
                        }
                    }
                }
                let mut heard = judge.pick(audio16.len(), detections);
                if let Some(l) = listener {
                    let own = l.hear(audio16, cancel, commands, wanted);
                    // The listener decides on the phrases it knows; the spotter only adds the user's own.
                    let custom =
                        heard.filter(|h| h.kind != VoiceKind::Cancel && !Listener::knows(&h.text));
                    heard =
                        own.or_else(|| custom.filter(|h| l.first_in(h.kind, LIGHT_REPEAT_SAMPLES)));
                }
                if let Some(heard) = heard {
                    let kind = heard.kind;
                    if kind == VoiceKind::Cancel {
                        self.active.store(false, Ordering::Release);
                    }
                    if super::crashlog::DETAILED.load(Ordering::Relaxed) {
                        log::info!("voice: heard \"{}\"", heard.text);
                    } else {
                        let label = match kind {
                            VoiceKind::Clip => "clip",
                            VoiceKind::Cancel => "cancel",
                            VoiceKind::Screenshot => "screenshot",
                        };
                        log::info!("voice: heard {label} command");
                    }
                    let _ = self.tx.send(heard);
                    return Some(kind);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIPS_ONLY: SaveCommands = SaveCommands {
        clips: true,
        screenshots: false,
    };

    #[test]
    fn test_phrase_classification() {
        let settings = Settings::default();
        let phrase_kind = |text| phrase_kind_for(text, &settings);
        assert_eq!(phrase_kind("don't clip"), Some(VoiceKind::Cancel));
        assert_eq!(phrase_kind("clip that"), Some(VoiceKind::Clip));
        assert_eq!(phrase_kind("no way"), None);
        assert_eq!(phrase_kind("let's go"), None);
        assert_eq!(phrase_kind("hello world"), None);
    }

    #[test]
    fn custom_screenshot_phrases_refresh_both_recognizers_and_respect_toggles() {
        let mut s = Settings {
            voice_screenshot: Some(true),
            custom_screenshot_phrases: vec!["snap that".into(), "cheese".into()],
            screenshot_phrases_off: vec!["screenshot this".into()],
            ..Settings::default()
        };
        let mut cfg = VoiceSettings::from_settings(&s);
        let only = SaveCommands {
            clips: false,
            screenshots: true,
        };
        for p in ["cheese", "please snap that"] {
            let hit = match_transcript(p, false, false, &s).unwrap();
            assert_eq!(hit.kind, VoiceKind::Screenshot);
        }
        for p in [
            "cheesecake",
            "never snap that",
            "screenshot this",
            "screen shot this",
        ] {
            assert!(match_transcript(p, false, false, &s).is_none());
        }
        let kws = kws_phrases(false, false, &s);
        assert!(kws.contains(&"snap that".to_string()));
        assert!(kws.contains(&"do not snap that".to_string()));
        assert!(!kws.contains(&"screenshot this".to_string()));
        let hit = classify_kws_result("snap_that", false, only, &cfg.phrases).unwrap();
        assert_eq!(
            (hit.kind, hit.text.as_str()),
            (VoiceKind::Screenshot, "snap that")
        );
        let key = (only, true, cfg.phrases.clone());
        s.screenshot_phrases_off.push("snap that".into());
        cfg.sync_from(&s);
        assert!(!kws_stream_key_matches(
            Some(&key),
            false,
            only,
            &cfg.phrases
        ));
        assert!(classify_kws_result("snap_that", false, only, &cfg.phrases).is_none());
        s.custom_screenshot_phrases.clear();
        cfg.sync_from(&s);
        assert!(cfg.phrases.screenshots.is_empty());
        s.screenshot_phrases_off.clear();
        assert_eq!(
            match_transcript("screen shot this", false, false, &s)
                .unwrap()
                .text,
            SCREENSHOT_PHRASE
        );
    }

    #[test]
    fn screenshot_and_clip_commands_cannot_be_confused_in_the_editor() {
        let mut s = Settings::default();
        s.custom_clip_phrases.push("save that".into());
        s.custom_screenshot_phrases.push("snap it".into());
        for p in [
            "clip it",
            "save that",
            "please save that",
            "cancel clip",
            "screen shot this",
            "snap it",
        ] {
            assert!(phrase_conflict(p, true, &s).is_some(), "{p}");
        }
        assert!(phrase_conflict("snap it", false, &s).is_some());
        assert!(phrase_conflict("cheese", true, &s).is_none());
        assert!(phrase_conflict("take a picture", true, &s).is_none());
    }

    #[test]
    fn legacy_screenshot_inheritance_only_applies_at_migration() {
        let mut settings =
            Settings::from_json_value(&serde_json::json!({"hype_phrases":true})).unwrap();
        assert!(screenshot_enabled(&settings));
        settings.phrases_off = wanted_phrases(&settings);
        assert!(screenshot_enabled(&settings));
        let disabled = Settings::from_json_value(&serde_json::json!({
            "hype_phrases": true, "phrases_off": settings.phrases_off
        }))
        .unwrap();
        assert!(!screenshot_enabled(&disabled));
        settings.phrases_off.clear();
        let legacy = Settings::from_json_value(&serde_json::json!({
            "hype_phrases": true, "custom_clip_phrases": ["screenshot this"]
        }))
        .unwrap();
        assert!(!screenshot_enabled(&legacy));
        assert_eq!(
            phrase_kind_for("screenshot this", &legacy),
            Some(VoiceKind::Clip)
        );
        settings.voice_screenshot = Some(false);
        assert!(!screenshot_enabled(&settings));
        assert!(match_transcript("screenshot this", false, true, &settings).is_none());
    }

    #[test]
    fn screenshot_is_independent_and_respects_negation_and_cancel() {
        let mut settings = Settings::default();
        assert!(match_transcript("screenshot this", false, true, &settings).is_none());
        let mut cached = VoiceSettings::from_settings(&settings);
        settings.voice_screenshot = Some(true);
        cached.sync_from(&settings);
        assert!(cached.voice_screenshot && !cached.hype_phrases);
        for raw in [
            "Screenshot this!",
            "please screen shot this",
            "screen-shot this",
        ] {
            let hit = match_transcript(raw, false, false, &settings).unwrap();
            assert_eq!(hit.kind, VoiceKind::Screenshot);
        }
        for raw in [
            "screenshot",
            "screenshot that",
            "don't screenshot this",
            "never ever screen shot this",
            "do not screenshot this",
            "screenshot thistle",
        ] {
            assert!(
                match_transcript(raw, false, true, &settings).is_none(),
                "{raw}"
            );
        }
        assert_eq!(
            phrase_kind_for("don't clip, screenshot this", &settings),
            Some(VoiceKind::Cancel)
        );
        settings.custom_clip_phrases.push("screenshot this".into());
        assert_eq!(
            phrase_kind_for("screenshot this", &settings),
            Some(VoiceKind::Screenshot)
        );
        assert_eq!(
            phrase_kind_for("clip that", &settings),
            Some(VoiceKind::Clip)
        );
        let only = SaveCommands {
            clips: false,
            screenshots: true,
        };
        let keywords = kws_phrases(false, false, &settings);
        assert!(keywords.iter().any(|p| p == "don't screenshot this"));
        assert!(!keywords.iter().any(|p| p == "clip that"));
        assert!(
            classify_kws_result("do_not_screen_shot_this", false, only, &cached.phrases).is_none()
        );
        assert_eq!(
            classify_kws_result("screen_shot_this", false, only, &cached.phrases)
                .unwrap()
                .kind,
            VoiceKind::Screenshot
        );
        let tokens = model_dir().join("tokens.txt");
        if tokens.is_file() {
            let encoded = encode_keywords(&keywords, &load_token_set(&tokens));
            assert!(encoded.contains("@screenshot_this"));
            assert!(encoded.contains("@screen_shot_this"));
        }
    }

    #[test]
    fn save_a_clip_is_a_default_and_respects_opt_out() {
        let mut s = Settings::default();
        let hit = match_transcript("Save a clip!", false, true, &s).unwrap();
        assert_eq!(hit.kind, VoiceKind::Clip);
        assert!(match_transcript("don't save a clip", false, true, &s).is_none());
        assert!(kws_phrases(false, true, &s)
            .iter()
            .any(|p| p == "save a clip"));
        s.phrases_off.push("save a clip".into());
        assert!(match_transcript("save a clip", false, true, &s).is_none());
        assert!(!wanted_phrases(&s).iter().any(|p| p == "save a clip"));
    }

    #[test]
    fn custom_phrases_save_only_when_enabled() {
        let mut s = Settings::default();
        assert_eq!(wanted_phrases(&s), ["clip that", "clip it", "save a clip"]);
        for text in ["no way", "oh my god", "let's go"] {
            assert!(match_transcript(text, false, true, &s).is_none());
        }
        s.custom_clip_phrases.push("oh my god".into());
        assert_eq!(phrase_kind_for("oh my god", &s), Some(VoiceKind::Clip));
        s.phrases_off.push("oh my god".into());
        assert_eq!(phrase_kind_for("oh my god", &s), None);
    }

    #[test]
    fn test_encode_keywords_with_real_tokens_if_present() {
        let p = model_dir().join("tokens.txt");
        if p.is_file() {
            let toks = load_token_set(&p);
            let encoded =
                encode_keywords(&["clip that".to_string(), "don't clip".to_string()], &toks);
            assert!(encoded.contains("@clip_that"));
            assert!(encoded.contains("@don't_clip"));
        }
    }

    #[test]
    fn test_transcript_matching_and_word_boundaries() {
        let mut s = Settings::default();
        s.custom_clip_phrases = vec!["save that".to_string()];

        assert_eq!(normalize_transcript("Yo, Clip That!"), "yo clip that");
        assert!(contains_phrase("yo clip that", "clip that"));
        assert!(!contains_phrase("no wait come back", "no way"));
        assert!(contains_phrase("dont clip", "don't clip"));

        // Cancel takes priority over Clip when popup is active
        let h = match_transcript("No, don't clip that!", true, true, &s).unwrap();
        assert_eq!(h.kind, VoiceKind::Cancel);
        assert_eq!(h.text, "don't clip");

        // Clip phrase inside a sentence
        let h2 = match_transcript("bro clip that right now", false, true, &s).unwrap();
        assert_eq!(h2.kind, VoiceKind::Clip);
        assert_eq!(h2.text, "clip that");

        // Custom clip phrase
        let h3 = match_transcript("please save that.", false, true, &s).unwrap();
        assert_eq!(h3.kind, VoiceKind::Clip);
        assert_eq!(h3.text, "save that");

        // No false positive on "no wait come back"
        assert!(match_transcript("no wait. come back", false, true, &s).is_none());
    }

    #[test]
    fn test_negated_clip_phrases_rejected_even_without_popup() {
        let mut s = Settings::default();
        s.custom_clip_phrases = vec!["save that".to_string()];

        // Negated clip phrases must NOT clip when no popup is visible (cancel = false)
        for phrase in [
            "don't clip that",
            "dont clip that",
            "do not clip that",
            "please don't clip it",
            "cancel clip that",
            "never clip that",
            "don't even clip that",
            "don't save that",
            "do not save that",
            "did not save that",
            "can't clip it",
        ] {
            assert!(
                match_transcript(phrase, false, true, &s).is_none(),
                "expected negated phrase {:?} to be rejected without popup",
                phrase
            );
        }

        // A clipped "don't" heard as "don" must cancel, never clip.
        assert!(match_transcript("don clip it", false, true, &s).is_none());
        let misheard = match_transcript("don clip it", true, true, &s).unwrap();
        assert_eq!(
            (misheard.kind, misheard.text.as_str()),
            (VoiceKind::Cancel, "don't clip")
        );

        // With popup active (cancel = true), cancel phrases still cancel
        let cancel_hit = match_transcript("don't clip that", true, true, &s).unwrap();
        assert_eq!(cancel_hit.kind, VoiceKind::Cancel);
        assert_eq!(cancel_hit.text, "don't clip");

        // Positive exclamations containing "no" still clip
        for phrase in ["oh no, clip that!", "no way, clip that", "bro clip that"] {
            let hit = match_transcript(phrase, false, true, &s)
                .unwrap_or_else(|| panic!("expected {:?} to trigger clip", phrase));
            assert_eq!(hit.kind, VoiceKind::Clip);
            assert_eq!(hit.text, "clip that");
        }
    }

    #[test]
    fn test_curly_apostrophes_and_kws_negative_suppressors() {
        let mut s = Settings::default();
        s.custom_clip_phrases = vec!["save that".to_string()];

        // Curly/typographic apostrophes normalize cleanly to ASCII '\''
        assert_eq!(
            normalize_transcript("Don\u{2019}t clip that!"),
            "don't clip that"
        );
        assert_eq!(
            normalize_transcript("Don\u{2018}t save that"),
            "don't save that"
        );
        assert!(match_transcript("Don\u{2019}t clip that", false, true, &s).is_none());
        assert!(match_transcript("Don\u{2019}t save that", false, true, &s).is_none());
        let cancel_hit = match_transcript("Don\u{2019}t clip that", true, true, &s).unwrap();
        assert_eq!(cancel_hit.kind, VoiceKind::Cancel);

        // KWS fallback loads cancel/negation suppressors even when no popup is active (cancel = false)
        let kws = kws_phrases(false, true, &s);
        assert!(kws.iter().any(|p| p == "don't clip"));
        assert!(kws.iter().any(|p| p == "do not clip"));
        assert!(kws.iter().any(|p| p == "cancel clip"));
        assert!(kws.iter().any(|p| p == "don't clip that"));
        assert!(kws.iter().any(|p| p == "don't save that"));
        assert!(kws.iter().any(|p| p == "do not save that"));
        assert!(kws.iter().any(|p| p == "clip that"));
        assert!(kws.iter().any(|p| p == "save that"));

        // KWS cancel/negated match without popup is consumed without emitting Clip
        let wanted = ActivePhrases::new(&s);
        assert!(classify_kws_result("don't_clip", false, CLIPS_ONLY, &wanted).is_none());
        assert!(classify_kws_result("don't_clip_that", false, CLIPS_ONLY, &wanted).is_none());
        assert!(classify_kws_result("don't_save_that", false, CLIPS_ONLY, &wanted).is_none());
        assert!(
            classify_kws_result("don\u{2019}t_clip_that", false, CLIPS_ONLY, &wanted).is_none()
        );

        // With popup active, cancel emits Cancel; non-negated clip emits Clip
        let c = classify_kws_result("don't_clip", true, CLIPS_ONLY, &wanted).unwrap();
        assert_eq!(c.kind, VoiceKind::Cancel);
        let k = classify_kws_result("clip_that", false, CLIPS_ONLY, &wanted).unwrap();
        assert_eq!(k.kind, VoiceKind::Clip);
        assert_eq!(k.text, "clip that");
    }

    #[test]
    fn preroll_ring_wraps_and_drains_in_order() {
        let mut ring = PreRollRing::new(5);
        ring.push(&[1.0, 2.0, 3.0]);
        ring.push(&[4.0, 5.0, 6.0, 7.0]);
        let mut out = Vec::new();
        ring.drain_into(&mut out);
        assert_eq!(out, vec![3.0, 4.0, 5.0, 6.0, 7.0]);

        // Second drain is empty; pushing more than capacity keeps only the tail.
        ring.drain_into(&mut out);
        assert!(out.is_empty());
        ring.push(&[10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0]);
        ring.drain_into(&mut out);
        assert_eq!(out, vec![12.0, 13.0, 14.0, 15.0, 16.0]);
    }

    #[test]
    fn labs_toggle_applies_live_and_returns_to_sleep_after_silence() {
        let mut settings = Settings::default();
        let mut cfg = VoiceSettings::from_settings(&settings);
        let mut gate = VoiceGate::new();
        gate.audio16 = vec![0.; 800];
        assert_eq!(
            gate.step_with_policy(cfg.voice_always_awake),
            GateAction::Sleep
        );
        settings.voice_always_awake = true;
        cfg.sync_from(&settings);
        assert_eq!(
            gate.step_with_policy(cfg.voice_always_awake),
            GateAction::WakeAndFeed
        );
        assert_eq!(gate.replay_buf.len(), 1600);
        for _ in 0..600 {
            assert_eq!(
                gate.step_with_policy(cfg.voice_always_awake),
                GateAction::Feed { sleep_after: false }
            );
        }
        settings.voice_always_awake = false;
        cfg.sync_from(&settings);
        for i in 1..=40 {
            assert_eq!(
                gate.step_with_policy(cfg.voice_always_awake),
                GateAction::Feed {
                    sleep_after: i == 40
                }
            );
        }
        gate.finish_sleep();
        assert_eq!(
            gate.step_with_policy(cfg.voice_always_awake),
            GateAction::Sleep
        );
    }

    #[test]
    fn short_voice_commands_bridge_a_pause_without_joining_clicks() {
        for (first, gap, second, wakes) in [
            (70, 50, 40, 1),
            (90, 30, 30, 1),
            (60, 90, 40, 1),
            (70, 140, 40, 0),
            (70, 40, 0, 0),
            (25, 20, 25, 0),
        ] {
            let mut gate = VoiceGate::new();
            let mut samples = vec![0.; 16 * (first + gap + second + 100)];
            for i in (0..first * 16).chain((first + gap) * 16..(first + gap + second) * 16) {
                samples[i] = (i as f32 * std::f32::consts::TAU / 16.).sin() * 0.04;
            }
            for chunk in samples.chunks(800) {
                gate.audio16 = chunk.to_vec();
                gate.step_audio16();
            }
            assert_eq!(gate.stats.wakes, wakes, "{first}/{gap}/{second}");
        }

        // Continuous rapid mechanical typing (25 ms clicks every 105 ms) must never wake.
        let mut typing_gate = VoiceGate::new();
        let mut stream = vec![0.0_f32; 16_000];
        for _ in 0..20 {
            for i in 0..400 {
                stream.push((i as f32 * std::f32::consts::TAU * 1200.0 / RATE as f32).sin() * 0.10);
            }
            stream.extend(std::iter::repeat_n(0.0_f32, 1_280)); // 80 ms gap
        }
        for chunk in stream.chunks(800) {
            typing_gate.audio16 = chunk.to_vec();
            typing_gate.step_audio16();
        }
        assert_eq!(
            typing_gate.stats.wakes, 0,
            "rapid 25 ms clicks must not bridge into a wake"
        );
    }

    #[test]
    fn low_gain_short_command_wakes_after_long_silence_while_quiet_hiss_sleeps() {
        let mut gate = VoiceGate::new();
        // 30 s pure silence so noise_floor settles to 0.
        for _ in 0..600 {
            gate.audio16 = vec![0.0; 800];
            assert_eq!(gate.step_audio16(), GateAction::Sleep);
        }
        assert_eq!(gate.stats.wakes, 0);

        // Low-gain two-syllable burst (~0.0022 RMS, ~5% gain) with an 80 ms stop-closure gap.
        let mut samples = vec![0.0_f32; 16 * (60 + 80 + 50 + 100)];
        for i in (0..60 * 16).chain((60 + 80) * 16..(60 + 80 + 50) * 16) {
            samples[i] = (i as f32 * std::f32::consts::TAU * 900.0 / RATE as f32).sin() * 0.003;
        }
        for chunk in samples.chunks(800) {
            gate.audio16 = chunk.to_vec();
            gate.step_audio16();
        }
        assert_eq!(
            gate.stats.wakes, 1,
            "soft two-syllable command after 30 s silence must wake"
        );

        // Steady low-level mic hiss (~0.001 RMS) must adapt and stay asleep with zero wakes.
        let mut hiss_gate = VoiceGate::new();
        let mut seed: u32 = 0x55AA_1234;
        let mut next_hiss = || -> f32 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (((seed >> 9) as f32 / (1u32 << 23) as f32) * 2.0 - 1.0) * 0.0018
        };
        for _ in 0..200 {
            hiss_gate.audio16 = (0..800).map(|_| next_hiss()).collect();
            if let GateAction::Feed { sleep_after: true } = hiss_gate.step_audio16() {
                hiss_gate.finish_sleep();
            }
        }
        assert!(!hiss_gate.awake, "steady low mic hiss must settle asleep");
        let wakes_before = hiss_gate.stats.wakes;
        for _ in 0..400 {
            hiss_gate.audio16 = (0..800).map(|_| next_hiss()).collect();
            assert_eq!(hiss_gate.step_audio16(), GateAction::Sleep);
        }
        assert_eq!(
            hiss_gate.stats.wakes, wakes_before,
            "steady low mic hiss must not false-wake"
        );
    }

    #[test]
    fn voice_gate_sleeps_on_silence_ignores_clicks_adapts_to_fan_and_wakes_on_speech() {
        fn sine_16k(freq: f32, amp: f32, n: usize, offset: usize) -> Vec<f32> {
            (0..n)
                .map(|i| {
                    let t = (offset + i) as f32 / RATE as f32;
                    amp * (2.0 * std::f32::consts::PI * freq * t).sin()
                })
                .collect()
        }

        let mut gate = VoiceGate::new();

        // 1. Pure silence stays asleep with zero wakes.
        for _ in 0..40 {
            gate.audio16 = vec![0.0; 800];
            assert_eq!(gate.step_audio16(), GateAction::Sleep);
        }
        assert_eq!(gate.stats.wakes, 0);
        assert_eq!(gate.stats.gated_chunks, 40);

        // 2. Short 25 ms mechanical keyboard clicks at multiple offsets (including straddling a
        //    50 ms chunk boundary!) must NEVER satisfy the 100 ms wake check.
        for click_start in [0usize, 320, 560, 640, 720] {
            let mut click_gate = VoiceGate::new();
            let mut stream = vec![0.0_f32; 2400]; // 150 ms
            let click = sine_16k(1200.0, 0.12, 400, 0); // 25 ms loud click
            stream[click_start..click_start + click.len()].copy_from_slice(&click);
            for chunk in stream.chunks(800) {
                click_gate.audio16 = chunk.to_vec();
                assert_eq!(
                    click_gate.step_audio16(),
                    GateAction::Sleep,
                    "25 ms click at offset {click_start} should not wake gate"
                );
            }
            assert_eq!(click_gate.stats.wakes, 0);
        }

        // 3. High-pass filter strongly attenuates 60 Hz hum relative to 1 kHz speech.
        let mut hp_low = VoiceGate::new();
        hp_low.audio16 = sine_16k(60.0, 0.05, 800, 0);
        let rms_60hz = hp_low.highpass_rms(0..800);
        let mut hp_voice = VoiceGate::new();
        hp_voice.audio16 = sine_16k(1000.0, 0.05, 800, 0);
        let rms_1khz = hp_voice.highpass_rms(0..800);
        assert!(
            rms_60hz < rms_1khz * 0.45,
            "expected 60 Hz hum ({rms_60hz}) to be strongly attenuated vs 1 kHz ({rms_1khz})"
        );

        // 4. Sustained speech (100 ms = 2 chunks) wakes and replays full 0.6 s pre-roll.
        let mut offset = 0;
        gate.audio16 = sine_16k(800.0, 0.06, 800, offset);
        offset += 800;
        assert_eq!(gate.step_audio16(), GateAction::Sleep);
        gate.audio16 = sine_16k(800.0, 0.06, 800, offset);
        assert_eq!(gate.step_audio16(), GateAction::WakeAndFeed);
        assert_eq!(gate.replay_buf.len(), PRE_ROLL_SAMPLES);
        assert_eq!(gate.stats.wakes, 1);

        // 5. After 2.0 s (40 chunks) of quiet, gate requests sleep_after = true.
        let mut slept = false;
        for i in 0..45 {
            gate.audio16 = vec![0.0; 800];
            if let GateAction::Feed { sleep_after } = gate.step_audio16() {
                if sleep_after {
                    assert!(
                        (39..=40).contains(&i),
                        "should trigger sleep right at ~2.0 s of quiet (got chunk {i})"
                    );
                    gate.finish_sleep();
                    slept = true;
                    break;
                }
            }
        }
        assert!(slept);
        assert!(!gate.awake);

        // 6. Steady broadband fan noise (~0.012 RMS AND loud steady 0.070 RMS!):
        //    both must adapt noise floor, return to sleep, and still wake on speech over that noise.
        for &(noise_amp, speech_amp, label) in &[
            (0.020_f32, 0.09_f32, "moderate fan (~0.012 RMS)"),
            (0.125_f32, 0.25_f32, "loud steady background (~0.070 RMS)"),
        ] {
            let mut fan_gate = VoiceGate::new();
            let mut seed: u32 = 0x1234_5678;
            let mut next_noise = || -> f32 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                let u = ((seed >> 9) as f32 / (1u32 << 23) as f32) * 2.0 - 1.0;
                u * noise_amp
            };
            for _ in 0..400 {
                // 20 seconds of steady background noise
                fan_gate.audio16 = (0..800).map(|_| next_noise()).collect();
                if let GateAction::Feed { sleep_after: true } = fan_gate.step_audio16() {
                    fan_gate.finish_sleep();
                }
            }
            assert!(
                !fan_gate.awake,
                "gate should adapt to {label} and return to sleep (floor={}, hold={})",
                fan_gate.noise_floor,
                fan_gate.hold_threshold()
            );
            let mut woke_over_fan = false;
            for c in 0..4 {
                let tone = sine_16k(900.0, speech_amp, 800, c * 800);
                fan_gate.audio16 = tone.into_iter().map(|s| s + next_noise()).collect();
                if matches!(fan_gate.step_audio16(), GateAction::WakeAndFeed) {
                    woke_over_fan = true;
                    break;
                }
            }
            assert!(woke_over_fan, "speech must still wake gate over {label}");
        }
    }

    #[test]
    fn kws_stream_key_persists_across_popup_close_and_negation_prefix_detection() {
        let wanted = ActivePhrases::new(&Settings::default());
        let key = (CLIPS_ONLY, true, wanted.clone());
        // Closing popup flips cancel to false without changing gen or effective KWS keywords.
        assert!(kws_stream_key_matches(
            Some(&key),
            false,
            CLIPS_ONLY,
            &wanted
        ));
        assert!(kws_stream_key_matches(
            Some(&key),
            true,
            CLIPS_ONLY,
            &wanted
        ));
        // Turning off clip phrases DOES require a new KWS stream.
        assert!(!kws_stream_key_matches(
            Some(&key),
            true,
            SaveCommands::default(),
            &wanted
        ));

        // Negation prefix detection for popup-crossing utterances.
        assert!(ends_with_negation_prefix("don't"));
        assert!(ends_with_negation_prefix("please do not"));
        assert!(ends_with_negation_prefix("don't even"));
        assert!(ends_with_negation_prefix("no don't really"));
        assert!(!ends_with_negation_prefix("don't clip"));
        assert!(!ends_with_negation_prefix("don't clip that"));
        assert!(!ends_with_negation_prefix("nice shot"));
        assert!(!ends_with_negation_prefix(""));
    }

    #[test]
    fn mic_session_ownership_isolates_retiring_listener() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let vc = VoiceCommands::new(tx);
        let s1 = vc.begin_mic_session();
        {
            let mut rt = vc.runtime.lock();
            rt.gate.noise_floor = 0.025;
            rt.gate.preroll.push(&[0.5; 400]);
            rt.gate.awake = true;
        }
        // New microphone session takes ownership -> wipes previous mic's pre-roll & noise floor.
        let s2 = vc.begin_mic_session();
        assert_ne!(s1, s2);
        {
            let rt = vc.runtime.lock();
            assert!(!rt.gate.awake);
            assert_eq!(rt.gate.preroll.len, 0);
            assert_eq!(rt.gate.noise_floor, MIN_ABS_RMS);
        }
        // Put state into session 2, then have retiring session 1 call end_mic_session -> must be ignored.
        {
            let mut rt = vc.runtime.lock();
            rt.gate.preroll.push(&[0.25; 300]);
            rt.gate.awake = true;
        }
        vc.end_mic_session(s1);
        {
            let rt = vc.runtime.lock();
            assert!(
                rt.gate.awake,
                "retiring session must not reset replacement session"
            );
            assert_eq!(rt.gate.preroll.len, 300);
        }
        // Ending active session 2 DOES reset cleanly.
        vc.end_mic_session(s2);
        {
            let rt = vc.runtime.lock();
            assert!(!rt.gate.awake);
            assert_eq!(rt.gate.preroll.len, 0);
        }
    }

    #[test]
    fn test_real_voxnexus_voice_commands_with_silence_gate_accuracy() {
        let Some((tokens, enc, dec, joi)) = asr_model_files(None) else {
            eprintln!("skipping test_real_voxnexus_voice_commands_with_silence_gate_accuracy: models/voxnexus not present");
            return;
        };
        let recognizer = OnlineRecognizer::streaming_transducer(&tokens, &enc, &dec, &joi, 1, true)
            .expect("OnlineRecognizer created");
        let stream = recognizer.create_stream().expect("OnlineStream created");

        let (tx, rx) = crossbeam_channel::unbounded();
        let vc = VoiceCommands::new(tx);
        {
            let mut rt = vc.runtime.lock();
            rt.loaded = Some(LoadedVoice::Asr {
                recognizer,
                tokens: load_token_set(&tokens),
                stream,
                hotwords_key: None,
                silent_chunks: 0,
                last_gen: 0,
                last_raw: String::new(),
                last_cancel: false,
                last_commands: SaveCommands::default(),
                last_wanted: ActivePhrases::default(),
            });
        }
        vc.ready.store(true, Ordering::Release);

        let mut settings = Settings::default();
        settings.hype_phrases = true;
        settings.voice_cancel = true;
        settings.custom_clip_phrases = vec!["let's go".into(), "no way".into()];
        let cfg = VoiceSettings::from_settings(&settings);

        let mut cancel_only_settings = settings.clone();
        cancel_only_settings.hype_phrases = false;
        let cancel_only_cfg = VoiceSettings::from_settings(&cancel_only_settings);

        let read_wav_48k = |name: &str| -> Vec<f32> {
            let path = version::resource(&format!("tests/data/{}", name));
            assert!(
                path.is_file(),
                "required voice test fixture missing: {}",
                path.display()
            );
            let mut reader = hound::WavReader::open(&path)
                .unwrap_or_else(|e| panic!("failed to open fixture {}: {e}", path.display()));
            let spec = reader.spec();
            let samples16: Vec<f32> = match spec.sample_format {
                hound::SampleFormat::Int => {
                    let scale = (1_i64 << (spec.bits_per_sample - 1)) as f32;
                    reader
                        .samples::<i32>()
                        .map(|s| s.unwrap() as f32 / scale)
                        .collect()
                }
                hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap()).collect(),
            };
            let mono16: Vec<f32> = if spec.channels > 1 {
                samples16
                    .chunks(spec.channels as usize)
                    .map(|c| c.iter().sum::<f32>() / c.len() as f32)
                    .collect()
            } else {
                samples16
            };
            let mut out48 = Vec::with_capacity(mono16.len() * 3);
            for s in mono16 {
                out48.push(s);
                out48.push(s);
                out48.push(s);
            }
            out48
        };

        let feed_silence_cfg = |vc: &VoiceCommands, secs: f32, gated: bool, c: &VoiceSettings| {
            let chunks = (secs / 0.05).round() as usize;
            let zero = vec![0.0_f32; 2400];
            for _ in 0..chunks {
                vc.feed_with_config(&zero, gated, c);
            }
        };

        let feed_audio_cfg =
            |vc: &VoiceCommands, audio48: &[f32], scale: f32, noise_amp: f32, c: &VoiceSettings| {
                let mut seed: u32 = 0xCAFE_BABE;
                let mut buf = Vec::with_capacity(2400);
                for chunk in audio48.chunks(2400) {
                    buf.clear();
                    for &s in chunk {
                        let n = if noise_amp > 0.0 {
                            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                            (((seed >> 9) as f32 / (1u32 << 23) as f32) * 2.0 - 1.0) * noise_amp
                        } else {
                            0.0
                        };
                        buf.push(s * scale + n);
                    }
                    if buf.len() < 2400 {
                        buf.resize(2400, 0.0);
                    }
                    vc.feed_with_config(&buf, false, c);
                }
            };

        let clip_that = read_wav_48k("clip_that.wav");
        let dont_clip = read_wav_48k("dont_clip.wav");
        let nice_shot = read_wav_48k("nice_shot.wav");

        // Case 1: 5s total silence -> sudden "clip that" -> 2.5s silence.
        vc.reset_stream_and_preroll();
        feed_silence_cfg(&vc, 5.0, false, &cfg);
        assert!(
            !vc.runtime.lock().gate.awake,
            "should stay asleep during 5s silence"
        );
        feed_audio_cfg(&vc, &clip_that, 1.0, 0.0, &cfg);
        feed_silence_cfg(&vc, 2.5, false, &cfg);
        let heard = rx
            .try_recv()
            .expect("must hear 'clip that' immediately after silence");
        assert_eq!(
            (heard.kind, heard.text.as_str()),
            (VoiceKind::Clip, "clip that")
        );
        assert!(rx.try_recv().is_err());
        assert!(
            !vc.runtime.lock().gate.awake,
            "should return to sleep after 2.5s silence"
        );

        // Case 2: Quiet/soft speech (20% amplitude = -14 dB) after 5s silence.
        feed_silence_cfg(&vc, 5.0, false, &cfg);
        feed_audio_cfg(&vc, &clip_that, 0.20, 0.0, &cfg);
        feed_silence_cfg(&vc, 2.5, false, &cfg);
        let soft = rx
            .try_recv()
            .expect("must still hear quiet 'clip that' after silence");
        assert_eq!(
            (soft.kind, soft.text.as_str()),
            (VoiceKind::Clip, "clip that")
        );

        // Case 3: Steady room fan noise (~0.008 RMS) for 10s -> adapts & sleeps -> "clip that" over fan.
        vc.reset_stream_and_preroll();
        let mut seed: u32 = 0xDEAD_BEEF;
        let mut fan_chunk = vec![0.0_f32; 2400];
        for _ in 0..200 {
            for x in &mut fan_chunk {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                *x = (((seed >> 9) as f32 / (1u32 << 23) as f32) * 2.0 - 1.0) * 0.014;
            }
            vc.feed_with_config(&fan_chunk, false, &cfg);
        }
        assert!(
            !vc.runtime.lock().gate.awake,
            "should sleep during steady fan noise"
        );
        feed_audio_cfg(&vc, &clip_that, 1.0, 0.014, &cfg);
        feed_silence_cfg(&vc, 2.5, false, &cfg);
        let over_fan = rx
            .try_recv()
            .expect("must hear 'clip that' over steady fan noise");
        assert_eq!(
            (over_fan.kind, over_fan.text.as_str()),
            (VoiceKind::Clip, "clip that")
        );

        // Case 4: Popup opens (`vc.start()`) while asleep -> immediate "don't clip".
        vc.reset_stream_and_preroll();
        feed_silence_cfg(&vc, 3.0, false, &cfg);
        assert!(!vc.runtime.lock().gate.awake);
        vc.start();
        feed_audio_cfg(&vc, &dont_clip, 1.0, 0.0, &cfg);
        feed_silence_cfg(&vc, 2.5, false, &cfg);
        let heard = rx
            .try_recv()
            .expect("must hear 'don't clip' when popup opened while asleep");
        assert_eq!(
            (heard.kind, heard.text.as_str()),
            (VoiceKind::Cancel, "don't clip")
        );
        assert!(!vc.is_active(), "cancel must deactivate popup listening");

        // Case 5: Pre-popup completed "don't clip" (cancel-only mode) must NOT cancel a popup
        // that opens afterwards when unrelated speech wakes the gate.
        vc.reset_stream_and_preroll();
        vc.stop();
        feed_audio_cfg(&vc, &dont_clip, 1.0, 0.0, &cancel_only_cfg);
        vc.start();
        feed_audio_cfg(&vc, &nice_shot, 1.0, 0.0, &cancel_only_cfg);
        feed_silence_cfg(&vc, 2.5, false, &cancel_only_cfg);
        assert!(
            rx.try_recv().is_err(),
            "speech completed before popup opened must not cancel the new popup"
        );
        vc.stop();

        // Case 6: Popup opens mid-utterance while awake between "don't" and "clip" -> must NOT
        // drop the negation and falsely trigger a Clip (and should cancel cleanly).
        vc.reset_stream_and_preroll();
        vc.stop();
        feed_silence_cfg(&vc, 1.0, false, &cfg);
        let split = (dont_clip.len() / 2 / 2400).max(1) * 2400;
        feed_audio_cfg(&vc, &dont_clip[..split], 1.0, 0.0, &cfg);
        vc.start();
        feed_audio_cfg(&vc, &dont_clip[split..], 1.0, 0.0, &cfg);
        feed_silence_cfg(&vc, 2.5, false, &cfg);
        if let Ok(ev) = rx.try_recv() {
            assert_eq!(
                ev.kind,
                VoiceKind::Cancel,
                "negated command crossing popup open must never trigger a false Clip (got {:?})",
                ev
            );
        }
        vc.stop();

        // Case 7: Full fixture matrix after 3s silence — zero false positives / zero false negatives.
        let cases: &[(&str, bool, Option<(VoiceKind, &str)>)] = &[
            ("clip_that.wav", false, Some((VoiceKind::Clip, "clip that"))),
            (
                "dont_clip.wav",
                true,
                Some((VoiceKind::Cancel, "don't clip")),
            ),
            ("dont_clip.wav", false, None),
            ("lets_go.wav", false, Some((VoiceKind::Clip, "let's go"))),
            ("no_way.wav", false, Some((VoiceKind::Clip, "no way"))),
            ("no_wait_come_back.wav", false, None),
            ("lets_see.wav", false, None),
            ("nice_shot.wav", false, None),
        ];
        for &(wav, popup, expected) in cases {
            let audio48 = read_wav_48k(wav);
            vc.reset_stream_and_preroll();
            vc.stop();
            feed_silence_cfg(&vc, 3.0, false, &cfg);
            if popup {
                vc.start();
            }
            feed_audio_cfg(&vc, &audio48, 1.0, 0.0, &cfg);
            feed_silence_cfg(&vc, 2.5, false, &cfg);
            let got = rx.try_recv().ok().map(|h| (h.kind, h.text));
            let exp = expected.map(|(k, t)| (k, t.to_string()));
            assert_eq!(got, exp, "gated VoxNexus mismatch on {wav} (popup={popup})");
            assert!(rx.try_recv().is_err(), "unexpected extra event on {wav}");
        }

        // Case 8: Switching voice off (gated = true) resets an awake stream cleanly.
        vc.reset_stream_and_preroll();
        vc.stop();
        feed_silence_cfg(&vc, 1.0, false, &cfg);
        feed_audio_cfg(
            &vc,
            &clip_that[..clip_that.len().min(12_000)],
            1.0,
            0.0,
            &cfg,
        );
        assert!(vc.runtime.lock().gate.awake);
        feed_silence_cfg(&vc, 0.1, true, &cfg);
        assert!(!vc.runtime.lock().gate.awake);

        // Labs keeps enabled commands active through silence, but never overrides capture gating.
        settings.voice_always_awake = true;
        let continuous = VoiceSettings::from_settings(&settings);
        vc.reset_stream_and_preroll();
        feed_silence_cfg(&vc, 6.0, false, &continuous);
        assert!(vc.diagnostics().awake);
        assert!(rx.try_recv().is_err());
        feed_audio_cfg(&vc, &clip_that, 1.0, 0.0, &continuous);
        feed_silence_cfg(&vc, 3.0, false, &continuous);
        assert_eq!(rx.try_recv().unwrap().kind, VoiceKind::Clip);
        assert!(rx.try_recv().is_err());
        assert!(vc.diagnostics().awake);
        feed_silence_cfg(&vc, 0.1, true, &continuous);
        assert!(!vc.diagnostics().awake);
    }

    #[test]
    fn light_voice_mode_loads_keyword_spotter_and_switches_back() {
        if asr_model_files(None).is_none() || model_files(None).is_none() {
            eprintln!("skipping light_voice_mode test: bundled voice models not present");
            return;
        }
        let wait_ready = |vc: &Arc<VoiceCommands>| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while !vc.is_ready() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "voice model did not become ready"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            vc.diagnostics().backend
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        let vc = VoiceCommands::new(tx);

        vc.set_lite_mode(true);
        vc.load();
        assert_eq!(wait_ready(&vc), "Clip it! light voice");

        let mut settings = Settings::default();
        settings.hype_phrases = true;
        let cfg = VoiceSettings::from_settings(&settings);
        let mut reader =
            hound::WavReader::open(version::resource("tests/data/clip_that.wav")).unwrap();
        let spec = reader.spec();
        assert_eq!(spec.sample_rate, 16_000);
        let scale = (1_i64 << (spec.bits_per_sample - 1)) as f32;
        let samples: Vec<f32> = reader
            .samples::<i32>()
            .map(|s| s.unwrap() as f32 / scale)
            .collect();
        let audio48: Vec<f32> = samples
            .chunks(spec.channels as usize)
            .flat_map(|c| [c.iter().sum::<f32>() / c.len() as f32; 3])
            .collect();
        let zero = vec![0.0_f32; 2400];
        for _ in 0..40 {
            vc.feed_with_config(&zero, false, &cfg);
        }
        for chunk in audio48.chunks(2400) {
            let mut buf = chunk.to_vec();
            buf.resize(2400, 0.0);
            vc.feed_with_config(&buf, false, &cfg);
        }
        for _ in 0..50 {
            vc.feed_with_config(&zero, false, &cfg);
        }
        assert_eq!(
            rx.try_recv().expect("light mode heard \"clip that\"").kind,
            VoiceKind::Clip
        );

        // Turning light mode off drops the small model and brings back the full one.
        vc.set_lite_mode(false);
        assert!(!vc.is_ready());
        assert_eq!(vc.diagnostics().backend, "unloaded");
        vc.load();
        assert_eq!(wait_ready(&vc), "VoxNexus 24M");

        settings.voice_cancel = true;
        let cfg = VoiceSettings::from_settings(&settings);
        for (file, kind) in [
            ("clip_that.wav", VoiceKind::Clip),
            ("dont_clip.wav", VoiceKind::Cancel),
        ] {
            vc.reset_stream_and_preroll();
            if kind == VoiceKind::Cancel {
                vc.start();
            }
            let mut wav =
                hound::WavReader::open(version::resource(&format!("tests/data/{file}"))).unwrap();
            assert_eq!(wav.spec(), spec);
            let samples: Vec<_> = wav
                .samples::<i32>()
                .map(|s| s.unwrap() as f32 / scale)
                .collect();
            let mut audio: Vec<_> = samples
                .chunks(spec.channels as usize)
                .flat_map(|c| [c.iter().sum::<f32>() / c.len() as f32; 3])
                .collect();
            audio.resize(audio.len() + 144_000, 0.0);
            for chunk in audio.chunks_exact(2400) {
                vc.feed_with_config(chunk, false, &cfg);
            }
            assert_eq!(rx.try_recv().expect(file).kind, kind);
            assert!(rx.try_recv().is_err());
        }

        // Flipping mid-load never publishes the stale model.
        vc.set_lite_mode(true);
        vc.load();
        vc.set_lite_mode(false);
        vc.load();
        assert_eq!(wait_ready(&vc), "VoxNexus 24M");
        vc.unload();
    }

    /// Earlier detections and silence resets must never make a later command inaudible.
    #[test]
    fn both_voices_hear_commands_after_earlier_detections_and_pauses() {
        for lite in [true, false] {
            let (tx, rx) = crossbeam_channel::unbounded();
            let vc = VoiceCommands::new(tx);
            vc.set_lite_mode(lite);
            vc.load();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            while !vc.is_ready() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "voice model did not become ready"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            let settings = Settings {
                hype_phrases: true,
                ..Settings::default()
            };
            let cfg = VoiceSettings::from_settings(&settings);
            let say = |file: &str, pause: usize| {
                let mut wav =
                    hound::WavReader::open(version::resource(&format!("tests/data/{file}")))
                        .unwrap();
                let mut audio: Vec<f32> = wav
                    .samples::<i16>()
                    .flat_map(|s| [s.unwrap() as f32 / 32768.0; 3])
                    .collect();
                audio.resize(audio.len().next_multiple_of(2400) + pause * 2400, 0.0);
                for chunk in audio.chunks_exact(2400) {
                    vc.feed_with_config(chunk, false, &cfg);
                }
            };
            // A popup opening between "don't" and "clip" must not turn it into a save.
            let mut wav =
                hound::WavReader::open(version::resource("tests/data/dont_clip.wav")).unwrap();
            let mut audio: Vec<f32> = wav
                .samples::<i16>()
                .flat_map(|s| [s.unwrap() as f32 / 32768.0; 3])
                .collect();
            audio.resize(audio.len().next_multiple_of(2400) + 50 * 2400, 0.0);
            for split in 4..12 {
                vc.reset_stream_and_preroll();
                for (n, chunk) in audio.chunks_exact(2400).enumerate() {
                    if n == split {
                        vc.start();
                    }
                    vc.feed_with_config(chunk, false, &cfg);
                }
                vc.stop();
                assert!(
                    rx.try_iter().all(|h| h.kind != VoiceKind::Clip),
                    "lite={lite} split={split}"
                );
            }
            // A command soon after another, while still listening.
            vc.reset_stream_and_preroll();
            for _ in 0..20 {
                vc.feed_with_config(&[0.0; 2400], false, &cfg);
            }
            say("clip_that.wav", 10);
            say("clip_that.wav", 50);
            assert_eq!(rx.try_iter().count(), 2, "lite={lite}");
            for round in 0..3 {
                for file in [
                    "lets_see.wav",
                    "no_wait_come_back.wav",
                    "nice_shot.wav",
                    "dont_clip.wav",
                ] {
                    say(file, 0);
                }
                say("nice_shot.wav", 50);
                assert!(rx.try_recv().is_err());
                say("clip_that.wav", 50);
                let heard: Vec<_> = rx.try_iter().map(|h| h.text).collect();
                assert_eq!(heard, ["clip that"], "lite={lite} round={round}");
            }
            vc.unload();
        }
    }

    #[test]
    fn word_splits_match_each_models_tokenizer() {
        for (dir, word, expected) in [
            ("kws", "cancel", "\u{2581}CAN CE L"),
            ("kws", "insane", "\u{2581}IN S AN E"),
            ("kws", "clip", "\u{2581}C LI P"),
            ("voxnexus", "insane", "\u{2581}in s an e"),
            ("voxnexus", "wait", "\u{2581}w a it"),
            ("voxnexus", "screenshot", "\u{2581}s c re en s ho t"),
        ] {
            let tokens = load_token_set(&version::resource(&format!("models/{dir}/tokens.txt")));
            assert_eq!(
                encode_word(word, &tokens).unwrap().join(" "),
                expected,
                "{dir} {word}"
            );
        }
    }

    #[test]
    fn two_ears_save_once_and_near_misses_or_negations_block_both() {
        let hit = |kind| {
            Some(VoiceHeard {
                kind,
                text: "x".into(),
            })
        };
        let clip = || hit(VoiceKind::Clip);
        let mut j = EarJudge::default();
        assert!(j.pick(800, vec![(0, clip()), (1, clip())]).is_some());
        assert!(
            j.pick(4_800, vec![(1, clip())]).is_none(),
            "same command in the other ear"
        );
        assert!(
            j.pick(4_800, vec![(0, clip())]).is_some(),
            "a quick repeat in the same ear"
        );
        assert!(
            j.pick(12_800, vec![(1, clip())]).is_some(),
            "a later command only the other ear heard"
        );
        assert!(j.pick(16_000, vec![(0, None)]).is_none());
        assert!(
            j.pick(4_800, vec![(1, clip())]).is_none(),
            "blocked by the first ear"
        );
        assert!(j.pick(4_800, vec![(1, clip())]).is_some());
        assert!(j.pick(16_000, vec![(0, None), (1, clip())]).is_none());
        let both = j.pick(16_000, vec![(0, clip()), (1, hit(VoiceKind::Cancel))]);
        assert_eq!(both.unwrap().kind, VoiceKind::Cancel);
    }

    #[test]
    fn listener_respects_choices_negations_and_quick_repeats() {
        let all = SaveCommands {
            clips: true,
            screenshots: true,
        };
        let wanted = ActivePhrases::new(&Settings {
            phrases_off: vec!["clip it".into()],
            ..Settings::default()
        });
        let mut l = Listener::load(&model_dir()).unwrap();
        let mut say = |wait: u64, text: &str, cancel: bool, commands: SaveCommands| {
            l.clock += wait;
            l.judge(text, cancel, commands, &wanted).map(|h| h.kind)
        };
        assert_eq!(say(16_000, "clip that", false, all), Some(VoiceKind::Clip));
        assert_eq!(
            say(3_200, "clip that", false, all),
            None,
            "a flicker inside one command"
        );
        assert_eq!(
            say(9_600, "clip that", false, all),
            Some(VoiceKind::Clip),
            "a quick repeat"
        );
        assert_eq!(
            say(16_000, "clip it", false, all),
            None,
            "turned off by the user"
        );
        assert_eq!(say(0, "save a clip", false, all), Some(VoiceKind::Clip));
        assert_eq!(
            say(16_000, "screenshot this", false, all),
            Some(VoiceKind::Screenshot)
        );
        assert_eq!(
            say(16_000, "screenshot that", false, all),
            None,
            "not one of this user's phrases"
        );
        assert_eq!(
            say(
                16_000,
                "clip that",
                false,
                SaveCommands {
                    clips: false,
                    screenshots: true
                }
            ),
            None
        );
        assert_eq!(
            say(16_000, "cancel clip", false, all),
            None,
            "no popup to cancel"
        );
        assert_eq!(say(3_200, "clip that", false, all), None, "don't clip that");
        assert_eq!(
            say(16_000, "cancel clip", true, all),
            Some(VoiceKind::Cancel)
        );
        assert_eq!(say(16_000, "clip that", false, all), Some(VoiceKind::Clip));
    }

    /// The user's own phrases still work, and a phrase both models hear saves once.
    #[test]
    fn light_voice_adds_the_spotter_only_for_custom_phrases() {
        let all = SaveCommands {
            clips: true,
            screenshots: true,
        };
        let mut settings = Settings {
            hype_phrases: true,
            ..Settings::default()
        };
        settings.custom_screenshot_phrases = vec!["screenshot that".into()];
        assert!(Listener::covers(all, &ActivePhrases::new(&settings)));
        let (tx, rx) = crossbeam_channel::unbounded();
        let vc = VoiceCommands::new(tx);
        vc.set_lite_mode(true);
        vc.load();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !vc.is_ready() {
            assert!(
                std::time::Instant::now() < deadline,
                "voice model did not become ready"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let load = |file: &str| {
            let mut wav =
                hound::WavReader::open(version::resource(&format!("tests/data/{file}"))).unwrap();
            assert_eq!((wav.spec().sample_rate, wav.spec().channels), (16_000, 1));
            let mut audio: Vec<f32> = wav
                .samples::<i16>()
                .flat_map(|s| [s.unwrap() as f32 / 32768.0; 3])
                .collect();
            audio.resize(audio.len().next_multiple_of(2400) + 60 * 2400, 0.0);
            audio
        };
        let (clip, shot) = (load("clip_that.wav"), load("nice_shot.wav"));
        let hear = |audio: &[f32], settings: &Settings| {
            let cfg = VoiceSettings::from_settings(settings);
            for chunk in audio.chunks_exact(2400) {
                vc.feed_with_config(chunk, false, &cfg);
            }
            rx.try_iter().map(|h| h.text).collect::<Vec<_>>()
        };
        let none: [&str; 0] = [];
        assert_eq!(hear(&clip, &settings), ["clip that"]);
        assert_eq!(hear(&shot, &settings), none);
        assert_eq!(vc.diagnostics().backend, "Clip it! light voice");
        settings.custom_clip_phrases = vec!["nice shot".into()];
        assert!(!Listener::covers(all, &ActivePhrases::new(&settings)));
        assert_eq!(hear(&shot, &settings), ["nice shot"]);
        assert_eq!(
            hear(&clip, &settings),
            ["clip that"],
            "both models know it, one save"
        );
        assert_eq!(
            vc.diagnostics().backend,
            "Clip it! light voice + custom phrases"
        );
        settings.phrases_off = vec!["clip that".into(), "clip it".into(), "save a clip".into()];
        assert_eq!(hear(&clip, &settings), none, "turned off for both models");
        settings.custom_clip_phrases.clear();
        settings.phrases_off.clear();
        assert_eq!(hear(&clip, &settings), ["clip that"]);
        assert_eq!(vc.diagnostics().backend, "Clip it! light voice");
        vc.unload();
    }

    #[test]
    fn speeding_up_is_smooth_across_chunks() {
        let x: Vec<f32> = (0..8_000).map(|i| i as f32).collect();
        let (mut pos, mut prev, mut out) = (1.0, 0.0, Vec::new());
        for c in x.chunks(800) {
            out.extend(speed_up(c, 1.12, &mut pos, &mut prev));
        }
        assert!((out.len() as f32 - 8_000.0 / 1.12).abs() < 2.0);
        assert!(out.windows(2).all(|w| (w[1] - w[0] - 1.12).abs() < 0.02));
        assert!(speed_up(&[], 1.12, &mut pos, &mut prev).is_empty());
    }

    #[test]
    fn light_decoys_never_trigger_or_shadow_a_chosen_phrase() {
        let tokens = load_token_set(&version::resource("models/kws/tokens.txt"));
        let settings = Settings {
            custom_clip_phrases: vec!["flip that".into()],
            ..Settings::default()
        };
        let wanted = ActivePhrases::new(&settings);
        let all = SaveCommands {
            clips: true,
            screenshots: true,
        };
        let keywords = encode_light_keywords(true, all, &wanted, &tokens);
        let decoys: Vec<_> = keywords
            .lines()
            .filter(|l| l.ends_with("@__decoy"))
            .collect();
        let line = |phrase: &str| {
            encode_keywords(&[phrase.into()], &tokens)
                .split(" :")
                .next()
                .unwrap()
                .to_string()
        };
        assert!(decoys.iter().any(|l| l.starts_with(&line("click that"))));
        assert!(!decoys.iter().any(|l| l.starts_with(&line("flip that"))));
        assert!(keywords.contains("@never_clip_that"));
        assert!(classify_kws_result(DECOY, true, all, &wanted).is_none());
        assert!(classify_kws_result("never_clip_that", true, all, &wanted).is_none());
    }

    #[test]
    fn light_keywords_stay_quick_with_many_custom_phrases() {
        let tokens = load_token_set(&version::resource("models/kws/tokens.txt"));
        let custom: Vec<String> = "watch this|got him|nice one|big play|oh no|that hit|so good|he is dead|run it|right here|my bad|we won|go again|hold on|love it|too easy|head shot|last one|save me|good game"
            .split('|').map(String::from).collect();
        let settings = Settings {
            custom_clip_phrases: custom,
            ..Settings::default()
        };
        let wanted = ActivePhrases::new(&settings);
        let start = std::time::Instant::now();
        let keywords = encode_light_keywords(
            true,
            SaveCommands {
                clips: true,
                screenshots: true,
            },
            &wanted,
            &tokens,
        );
        let took = start.elapsed();
        println!("{} keywords in {took:?}", keywords.lines().count());
        assert!(keywords.lines().filter(|l| l.ends_with(DECOY)).count() <= MAX_DECOYS);
        assert!(took < std::time::Duration::from_secs(2));
        let (tokens_p, enc, dec, joi) = model_files(None).unwrap();
        let spotter = KeywordSpotter::new(
            &tokens_p,
            &enc,
            &dec,
            &joi,
            &empty_keywords_file(&model_dir()),
            1,
            1.5,
            0.25,
        )
        .unwrap();
        let start = std::time::Instant::now();
        for _ in 0..20 {
            drop(spotter.create_stream_with_keywords(&keywords).unwrap());
        }
        println!("new stream: {:?} each", start.elapsed() / 20);
        assert!(
            contains_phrase("caf\u{e9}", "caf\u{e9}") && !contains_phrase("caf\u{e9}", "\u{e9}")
        );
    }
}
