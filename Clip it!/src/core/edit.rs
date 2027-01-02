mod cut;
mod drafts;
mod layers;
mod subtitles_render;
mod trim;
pub use drafts::{
    cached_share_file, clip_edit_badge, clip_edits_rev, clip_path_hash, delete_clip_edit,
    existing_draft_hashes, fold_search_text, is_in_share_cache, load_clip_edit,
    load_clip_subtitle_index, match_subtitle_query, prepare_share_file, prewarm_share_file,
    save_clip_edit, subtitle_token_matches, ClipEditBadge, ClipEditDraft, ClipSubtitleIndex,
    DraftCaption, DraftOverlays, SubtitleSearchHit,
};
pub use layers::{Caption, Cover, Overlays};
#[cfg(test)]
pub(super) fn trim_frame_count(path: &Path, start: f64, end: f64) -> Option<u64> {
    trim::plan(path, start, end, false, false).map(|p| p.video.count)
}

use super::clips::HistoryEntry;
use super::winutil::run_child;
use anyhow::{ensure, Context, Result};
use parking_lot::Mutex;
use serde::Deserialize;
use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};

#[derive(Deserialize, Debug)]
pub struct Edit {
    pub start: f64,
    pub end: f64,
    pub cut: Option<[f64; 2]>,
    pub height: u32,
    /// Largest file to save, in megabytes. 0 means no limit.
    #[serde(default)]
    pub max_mb: u32,
    /// Cut a long clip exactly where asked, even though that means encoding it again.
    #[serde(default)]
    pub exact: bool,
    pub volume: f64,
    pub fade_in: f64,
    pub fade_out: f64,
    #[serde(default = "default_caption_scale")]
    pub speed: f64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub from: f64,
    #[serde(default)]
    pub to: f64,
    #[serde(default)]
    pub position: u8,
    /// Custom caption center in normalized source frame coordinates.
    #[serde(default)]
    pub center: Option<[f64; 2]>,
    #[serde(default = "default_caption_scale")]
    pub caption_scale: f64,
    #[serde(default)]
    pub style: u8,
    #[serde(default)]
    pub overlays: Overlays,
    #[serde(default)]
    pub subtitles: super::subtitles::SubtitleTrack,
    /// Optional normalized video crop `[x, y, w, h]` in `0.0..=1.0`.
    #[serde(default)]
    pub crop: Option<[f64; 4]>,
}

fn default_caption_scale() -> f64 {
    1.0
}

pub const MISSING_FFMPEG: &str =
    "Editing is unavailable because FFmpeg is missing. Reinstall Clip it! to restore editing.";

pub fn ffmpeg_path() -> Option<PathBuf> {
    let path = std::env::current_exe().ok()?.with_file_name("ffmpeg.exe");
    path.is_file().then_some(path)
}

fn ffmpeg() -> Result<Command> {
    let path = ffmpeg_path().context(MISSING_FFMPEG)?;
    let mut cmd = Command::new(path);
    cmd.creation_flags(0x08000000)
        .args(["-nostdin", "-hide_banner", "-nostats"]);
    Ok(cmd)
}

fn push_input(cmd: &mut Command, src: &Path, seek: Option<f64>) {
    cmd.args(["-protocol_whitelist", "file,pipe"]);
    if let Some(ss) = seek {
        cmd.args(["-ss", &format!("{ss:.6}")]);
    }
    cmd.arg("-i").arg(src);
}
pub fn is_audio(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "wav" | "m4a" | "flac" | "mp3" | "ogg" | "opus"
        )
    })
}

impl Edit {
    fn ranges(&self) -> Result<(Vec<[f64; 2]>, f64)> {
        ensure!(
            self.start >= 0. && self.end > self.start && self.end <= 86400.,
            "Invalid trim range"
        );
        ensure!(
            matches!(self.height, 0 | 480 | 720 | 1080)
                && self.max_mb <= 1000
                && (0.5..=2.).contains(&self.speed)
                && (0.0..=2.0).contains(&self.volume)
                && (0.0..=2.).contains(&self.fade_in)
                && (0.0..=2.).contains(&self.fade_out),
            "Invalid output settings"
        );
        ensure!(
            self.text.chars().count() <= 80
                && (self.text.is_empty()
                    || (self.from >= 0. && self.to > self.from && self.to <= 86400.)),
            "Check the caption times"
        );
        ensure!(
            (0.001..=256.).contains(&self.caption_scale),
            "Invalid caption size"
        );
        self.overlays.validate()?;
        self.subtitles.validate()?;
        if let Some([x, y, w, h]) = self.crop {
            ensure!(
                x.is_finite()
                    && y.is_finite()
                    && w.is_finite()
                    && h.is_finite()
                    && x >= 0.0
                    && y >= 0.0
                    && w >= 0.02
                    && h >= 0.02
                    && x + w <= 1.001
                    && y + h <= 1.001,
                "Invalid crop area"
            );
        }
        if let Some(center) = self.center {
            ensure!(
                center.iter().all(|v| (0.0..=1.0).contains(v)),
                "Invalid caption position"
            );
        }
        if let Some([l, r]) = self.cut {
            ensure!(
                self.start < l && l < r && r < self.end,
                "Keep some footage on both sides of the cut"
            );
            Ok((
                vec![[self.start, l], [r, self.end]],
                self.end - self.start - (r - l),
            ))
        } else {
            Ok((vec![[self.start, self.end]], self.end - self.start))
        }
    }

    pub(crate) fn has_crop(&self) -> bool {
        self.crop
            .is_some_and(|[x, y, w, h]| x > 0.001 || y > 0.001 || w < 0.999 || h < 0.999)
    }

    /// Remap editable subtitles onto the output clip's timeline (trim, middle cut, and speed)
    /// while preserving raw word text and all styling toggles so they stay editable after replacing.
    pub fn remap_subtitles_for_output(&self) -> Result<super::subtitles::SubtitleTrack> {
        let (ranges, _) = self.ranges()?;
        let speed = self.speed;
        let mut cues = Vec::new();
        let mut acc = 0.0;
        for [lo, hi] in ranges {
            if hi <= lo + 0.005 {
                continue;
            }
            for cue in &self.subtitles.cues {
                let mut words = Vec::new();
                for w in &cue.words {
                    let text = w.text.trim();
                    if text.is_empty() {
                        continue;
                    }
                    let ov_s = w.start.max(lo);
                    let ov_e = w.end.max(w.start + 0.05).min(hi);
                    if ov_e > ov_s + 0.005 {
                        words.push(super::subtitles::SubtitleWord {
                            text: text.to_string(),
                            start: (acc + (ov_s - lo)) / speed,
                            end: (acc + (ov_e - lo)) / speed,
                        });
                    }
                }
                if words.is_empty() {
                    continue;
                }
                words.sort_by(|a, b| a.start.total_cmp(&b.start));
                let word_start = words.first().unwrap().start;
                let word_end = words.last().unwrap().end;
                let seg_end = (acc + (hi - lo)) / speed;
                let start = if cue.start >= lo && cue.start <= hi {
                    word_start.min((acc + (cue.start - lo)) / speed)
                } else {
                    word_start
                };
                let end = if cue.end >= lo && cue.end <= hi {
                    word_end.max((acc + (cue.end - lo)) / speed)
                } else {
                    word_end
                }
                .max(start + 0.05)
                .min(seg_end);
                if end > start + 0.02 {
                    cues.push(super::subtitles::SubtitleCue { start, end, words });
                }
            }
            acc += hi - lo;
        }
        cues.sort_by(|a, b| a.start.total_cmp(&b.start));
        for i in 0..cues.len().saturating_sub(1) {
            if cues[i].end > cues[i + 1].start {
                cues[i].end = cues[i + 1].start;
            }
        }
        cues.retain(|c| c.end > c.start + 0.02);
        let mut out = self.subtitles.clone();
        out.cues = cues;
        Ok(out)
    }

    /// Remap editable text captions and blur/color covers onto the output clip's timeline
    /// (trim, middle cut, and speed) so they stay editable after Replace original or Save copy.
    pub fn remap_overlays_for_output(&self, overlays: &DraftOverlays) -> Result<DraftOverlays> {
        let (ranges, _) = self.ranges()?;
        let speed = self.speed;
        let map_span = |from: f64, to: f64| -> Option<(f64, f64)> {
            let mut acc = 0.0;
            let mut out_s: Option<f64> = None;
            let mut out_e: Option<f64> = None;
            for &[lo, hi] in &ranges {
                if hi <= lo + 0.005 {
                    continue;
                }
                let ov_s = from.max(lo);
                let ov_e = to.min(hi);
                if ov_e > ov_s + 0.005 {
                    let ms = (acc + (ov_s - lo)) / speed;
                    let me = (acc + (ov_e - lo)) / speed;
                    out_s = Some(out_s.map_or(ms, |cur| cur.min(ms)));
                    out_e = Some(out_e.map_or(me, |cur| cur.max(me)));
                }
                acc += hi - lo;
            }
            let (s, e) = (out_s?, out_e?);
            (e > s + 0.02).then_some((s, e))
        };
        let covers = overlays
            .covers
            .iter()
            .filter_map(|c| {
                let (from, to) = map_span(c.from, c.to)?;
                let mut next = c.clone();
                next.from = from;
                next.to = to;
                Some(next)
            })
            .collect();
        let texts = overlays
            .texts
            .iter()
            .filter(|t| !t.text.trim().is_empty())
            .filter_map(|t| {
                let (from, to) = map_span(t.from, t.to)?;
                let mut next = t.clone();
                next.from = from;
                next.to = to;
                Some(next)
            })
            .collect();
        Ok(DraftOverlays { covers, texts })
    }
}

/// Convert a normalized `[x, y, w, h]` crop into clamped, even-sized pixel `(x, y, w, h)`.
fn crop_rect((sw, sh): (u32, u32), [x, y, w, h]: [f64; 4]) -> (u32, u32, u32, u32) {
    let max_w = (sw & !1).max(2);
    let max_h = (sh & !1).max(2);
    let cw = (((w * sw as f64).round() as u32).clamp(16.min(max_w), max_w) & !1)
        .max(2)
        .min(max_w);
    let ch = (((h * sh as f64).round() as u32).clamp(16.min(max_h), max_h) & !1)
        .max(2)
        .min(max_h);
    let cx = ((x * sw as f64).round() as u32).min(sw.saturating_sub(cw));
    let cy = ((y * sh as f64).round() as u32).min(sh.saturating_sub(ch));
    (cx, cy, cw, ch)
}
#[derive(Debug, Clone, Default, PartialEq)]
struct ProbeInfo {
    duration: Option<f64>,
    start_time: Option<f64>,
    has_video: bool,
    video_index: usize,
    video_codec: Option<String>,
    video_profile: Option<String>,
    video_pix_fmt: Option<String>,
    /// HEVC marked `hvc1`, the only MP4 flavor every player accepts.
    video_hvc1: bool,
    video_dims: Option<(u32, u32)>,
    video_rotation_swaps_dims: bool,
    video_bitrate_kbps: Option<u32>,
    video_fps: Option<f64>,
    has_audio: bool,
    audio_index: usize,
    audio_codec: Option<String>,
    mono: bool,
}

impl ProbeInfo {
    fn video_audio_bitrate(&self) -> &'static str {
        // The bundled AAC encoder can stall at 192k on delayed mono tracks.
        if self.mono {
            "128k"
        } else {
            "192k"
        }
    }

    /// Dimensions after FFmpeg's default autorotate (matching player preview).
    fn display_dims(&self) -> Option<(u32, u32)> {
        self.video_dims.map(|(w, h)| {
            if self.video_rotation_swaps_dims {
                (h, w)
            } else {
                (w, h)
            }
        })
    }

    /// Final even pixel dimensions of the re-encoded output after autorotate, optional crop, resize, and pad.
    #[cfg(test)]
    fn export_dims(&self, target_height: u32) -> Option<(u32, u32)> {
        self.export_dims_for(None, target_height)
    }

    fn export_dims_for(&self, crop: Option<[f64; 4]>, target_height: u32) -> Option<(u32, u32)> {
        let (sw, sh) = self.display_dims()?;
        let (w, h) = match crop {
            Some(c) if c[0] > 0.001 || c[1] > 0.001 || c[2] < 0.999 || c[3] < 0.999 => {
                let (_, _, cw, ch) = crop_rect((sw, sh), c);
                (cw, ch)
            }
            _ => (sw, sh),
        };
        if target_height > 0 && h > target_height {
            let out_h = target_height.div_ceil(2) * 2;
            let out_w = (2 * (w as f64 * out_h as f64 / (2.0 * h as f64)).round() as u32).max(2);
            Some((out_w, out_h))
        } else {
            Some((w.div_ceil(2) * 2, h.div_ceil(2) * 2))
        }
    }

    fn has_even_video_dims(&self) -> bool {
        self.video_dims
            .is_some_and(|(w, h)| w > 0 && h > 0 && w % 2 == 0 && h % 2 == 0)
    }

    fn has_zero_start(&self) -> bool {
        self.start_time.unwrap_or(0.0).abs() <= 1e-3
    }
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in s.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out
}

fn parse_hms_duration(raw: &str) -> Option<f64> {
    let mut parts = raw.trim().split(':');
    let h: f64 = parts.next()?.parse().ok()?;
    let m: f64 = parts.next()?.parse().ok()?;
    let s: f64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !h.is_finite() || !m.is_finite() || !s.is_finite() {
        return None;
    }
    Some(h * 3600.0 + m * 60.0 + s)
}

fn parse_codec_token(field: &str) -> Option<String> {
    let tok = field
        .trim_start()
        .split(|c: char| c.is_whitespace() || c == ',' || c == '(')
        .next()?;
    (!tok.is_empty()).then(|| tok.to_ascii_lowercase())
}

fn parse_video_profile(codec_field: &str) -> Option<String> {
    // AV1 lists its decoder first: "av1 (libdav1d) (Main) (av01 / 0x31307661)".
    let inside = codec_field
        .split('(')
        .skip(1)
        .filter_map(|part| part.split_once(')'))
        .map(|(inside, _)| inside.trim())
        .find(|inside| !inside.starts_with("lib"))?;
    if inside.is_empty() || inside.contains('/') {
        return None;
    }
    Some(inside.to_ascii_lowercase())
}

fn parse_video_dims(fields: &[&str]) -> Option<(u32, u32)> {
    for part in fields.iter().skip(1) {
        let token = part.split_whitespace().next().unwrap_or("");
        if let Some((w_str, h_str)) = token.split_once('x') {
            if !w_str.is_empty()
                && !h_str.is_empty()
                && w_str.bytes().all(|b| b.is_ascii_digit())
                && h_str.bytes().all(|b| b.is_ascii_digit())
            {
                if let (Ok(w), Ok(h)) = (w_str.parse::<u32>(), h_str.parse::<u32>()) {
                    if w > 0 && h > 0 {
                        return Some((w, h));
                    }
                }
            }
        }
    }
    None
}

fn parse_bitrate_kbps(fields: &[&str]) -> Option<u32> {
    for part in fields.iter().skip(1) {
        if let Some(num) = part.trim().strip_suffix("kb/s") {
            if let Ok(v) = num.trim().parse::<u32>() {
                if v > 0 {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// Nominal frame rate. `tbr` stays at the capture rate when still frames were skipped, while
/// `fps` is the average. Timebase-like values ("90k tbr") say nothing about the frame rate.
fn parse_fps(fields: &[&str]) -> Option<f64> {
    ["tbr", "fps"].iter().find_map(|unit| {
        fields
            .iter()
            .skip(1)
            .find_map(|f| f.trim().strip_suffix(unit)?.trim().parse::<f64>().ok())
            .filter(|v| (1. ..=500.).contains(v))
    })
}

fn parse_rotation_degrees(line: &str) -> Option<f64> {
    let lower = line.trim().to_ascii_lowercase();
    if let Some(after) = lower
        .strip_prefix("display matrix:")
        .or_else(|| lower.strip_prefix("displaymatrix:"))
    {
        if let Some((_, deg_part)) = after.split_once("rotation of ") {
            let num = deg_part.split_whitespace().next()?;
            let val: f64 = num.parse().ok()?;
            return val.is_finite().then_some(val);
        }
    }
    if let Some(after) = lower.strip_prefix("rotate") {
        let after = after.trim_start();
        if let Some(val_str) = after.strip_prefix(':') {
            let val: f64 = val_str.trim().parse().ok()?;
            return val.is_finite().then_some(val);
        }
    }
    None
}

/// Cap H.264 re-encode bitrate near the source clip's own bitrate so adding a caption
/// or trimming never inflates a shorter clip to 2x its original file size.
fn reencode_maxrate_kbps(src: &Path, probe: &ProbeInfo) -> Option<u32> {
    let src_kbps = probe.video_bitrate_kbps.or_else(|| {
        let bytes = fs::metadata(src).ok()?.len();
        let dur = probe.duration.filter(|&d| d > 0.25)?;
        let total_kbps = ((bytes as f64 * 8.0) / (dur * 1000.0)).round() as u32;
        let audio_kbps = if probe.has_audio { 192 } else { 0 };
        Some(total_kbps.saturating_sub(audio_kbps).max(500))
    })?;
    let ceiling = if probe.display_dims().is_some_and(|(w, h)| w.max(h) >= 2160) {
        34_500
    } else {
        20_000
    };
    Some(((src_kbps as f64 * 1.15).round() as u32).clamp(2500, ceiling))
}

fn parse_probe(stderr: &str) -> ProbeInfo {
    let mut info = ProbeInfo::default();
    let mut next_video_idx = 0usize;
    let mut next_audio_idx = 0usize;
    let mut in_selected_video = false;
    for line in stderr.lines() {
        let trimmed = line.trim_start();
        if info.duration.is_none() {
            if let Some(rest) = trimmed.strip_prefix("Duration:") {
                for field in split_top_level_commas(rest) {
                    if info.duration.is_none()
                        && !field.starts_with("start:")
                        && !field.starts_with("bitrate:")
                    {
                        info.duration = parse_hms_duration(field);
                    } else if let Some(st) = field.strip_prefix("start:") {
                        if let Ok(val) = st.trim().parse::<f64>() {
                            if val.is_finite() {
                                info.start_time = Some(val);
                            }
                        }
                    }
                }
            }
        }
        if trimmed.starts_with("Input #") || trimmed.starts_with("Output #") {
            in_selected_video = false;
            continue;
        }
        if line.contains("Stream #") {
            in_selected_video = false;
            if let Some((_, after)) = line.split_once("Video:") {
                let idx = next_video_idx;
                next_video_idx += 1;
                if !info.has_video && !line.contains("(attached pic)") {
                    let fields = split_top_level_commas(after);
                    info.has_video = true;
                    info.video_index = idx;
                    info.video_codec = fields.first().and_then(|f| parse_codec_token(f));
                    info.video_profile = fields.first().and_then(|f| parse_video_profile(f));
                    info.video_pix_fmt = fields.get(1).and_then(|f| parse_codec_token(f));
                    info.video_hvc1 = fields.first().is_some_and(|f| f.contains("(hvc1 /"));
                    info.video_dims = parse_video_dims(&fields);
                    info.video_bitrate_kbps = parse_bitrate_kbps(&fields);
                    info.video_fps = parse_fps(&fields);
                    in_selected_video = true;
                }
            } else if let Some((_, after)) = line.split_once("Audio:") {
                let idx = next_audio_idx;
                next_audio_idx += 1;
                if !info.has_audio {
                    info.has_audio = true;
                    info.audio_index = idx;
                    info.audio_codec = parse_codec_token(after);
                    info.mono = split_top_level_commas(after).contains(&"mono");
                }
            }
            continue;
        }
        if in_selected_video {
            if let Some(deg) = parse_rotation_degrees(trimmed) {
                let rot = deg.rem_euclid(360.0);
                info.video_rotation_swaps_dims =
                    (rot - 90.0).abs() < 1.0 || (rot - 270.0).abs() < 1.0;
            }
        }
    }
    info
}

fn audio_modified(e: &Edit) -> bool {
    (e.volume - 1.0).abs() > 1e-6 || e.fade_in > 0.0 || e.fade_out > 0.0
}

fn build_audio_polish_filters(e: &Edit, duration: f64) -> Vec<String> {
    let mut filters = Vec::new();
    if e.speed != 1. {
        filters.push(format!("atempo={},apad,atrim=end={duration:.9}", e.speed));
    }
    if (e.volume - 1.0).abs() > 1e-6 {
        filters.push(format!("volume={:.6}", e.volume));
    }
    if e.fade_in > 0.0 {
        filters.push(format!("afade=t=in:d={:.6}", e.fade_in.min(duration)));
    }
    if e.fade_out > 0.0 {
        let d = e.fade_out.min(duration);
        filters.push(format!(
            "afade=t=out:st={:.6}:d={:.6}",
            (duration - d).max(0.0),
            d
        ));
    }
    filters
}

/// 8-bit HEVC and AV1 keep their format on a fast copy, so they need a player that supports it.
fn is_modern_codec_for_copy(probe: &ProbeInfo) -> bool {
    let supported = match probe.video_codec.as_deref() {
        Some("hevc") => probe.video_hvc1,
        Some("av1") => true,
        _ => false,
    };
    supported
        && probe.video_profile.as_deref() == Some("main")
        && matches!(probe.video_pix_fmt.as_deref(), Some("yuv420p" | "yuvj420p"))
}

fn is_compatible_h264_for_copy(probe: &ProbeInfo) -> bool {
    probe.video_codec.as_deref() == Some("h264")
        && probe
            .video_pix_fmt
            .as_deref()
            .is_some_and(|fmt| matches!(fmt, "yuv420p" | "yuvj420p"))
        && probe.video_profile.as_deref().is_some_and(|prof| {
            matches!(prof, "baseline" | "constrained baseline" | "main" | "high")
        })
}

/// Pre-check for whole-stream video copy eligibility (no start trim, no middle cut,
/// no resize, no caption, 8-bit 4:2:0 H.264, HEVC or AV1). Because `ffmpeg -i` rounds
/// displayed duration to 0.01 s, `try_stream_copy` also verifies against decoded
/// stream timestamps that no video frame or audio sample exists at or after `e.end`.
fn can_copy_video(e: &Edit, audio_only: bool, probe: &ProbeInfo) -> bool {
    !audio_only
        && e.height == 0
        && e.text.trim().is_empty()
        && e.overlays.is_empty()
        && e.subtitles.is_empty()
        && !e.has_crop()
        && e.speed == 1.
        && e.cut.is_none()
        && e.start == 0.0
        && probe.duration.is_some_and(|d| e.end >= d - 0.02)
        && probe.has_zero_start()
        && probe.has_video
        && probe.has_even_video_dims()
        && (is_compatible_h264_for_copy(probe) || is_modern_codec_for_copy(probe))
}

fn can_copy_audio_in_mp4(e: &Edit, probe: &ProbeInfo) -> bool {
    probe.has_audio
        && !audio_modified(e)
        && e.cut.is_none()
        && e.start == 0.0
        && probe.duration.is_some_and(|d| e.end >= d - 0.02)
        && probe.has_zero_start()
        && probe
            .audio_codec
            .as_deref()
            .is_some_and(|c| matches!(c, "aac" | "mp3" | "alac"))
}

/// Plain trims and cuts of a long clip don't change any picture or sound that is kept.
fn can_quick_cut(e: &Edit, audio_only: bool, probe: &ProbeInfo) -> bool {
    !audio_only
        && !e.exact
        && e.height == 0
        && e.text.trim().is_empty()
        && e.overlays.is_empty()
        && e.subtitles.is_empty()
        && !e.has_crop()
        && e.speed == 1.
        && !audio_modified(e)
        && probe.start_time == Some(0.0)
        && probe.has_even_video_dims()
        && (is_compatible_h264_for_copy(probe) || is_modern_codec_for_copy(probe))
        && (!probe.has_audio || probe.audio_codec.as_deref() == Some("aac"))
}

/// Checks whether the source contains any decoded video frame or audio sample at or
/// after `cutoff` seconds. Fast-seeks directly to `cutoff` so it completes in a few
/// milliseconds while catching near-end trims hidden by FFmpeg's 0.01 s duration rounding.
fn has_media_at_or_after(src: &Path, cutoff: f64, probe: &ProbeInfo) -> Result<bool> {
    let mut cmd = ffmpeg()?;
    cmd.args(["-loglevel", "info"]);
    push_input(&mut cmd, src, Some(cutoff));
    let v_spec = format!("0:v:{}", probe.video_index);
    if probe.has_audio {
        let a_spec = format!("0:a:{}", probe.audio_index);
        cmd.args([
            "-filter_complex",
            &format!("[{v_spec}]trim=start=0[v];[{a_spec}]atrim=start=0[a]"),
            "-map",
            "[v]",
            "-map",
            "[a]",
            "-f",
            "null",
            "-",
        ]);
    } else {
        cmd.args([
            "-filter_complex",
            &format!("[{v_spec}]trim=start=0[v]"),
            "-map",
            "[v]",
            "-f",
            "null",
            "-",
        ]);
    }
    let out = run_child(&mut cmd)?;
    if !out.status.success() {
        return Ok(true);
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    Ok(!stderr.contains("Output file is empty"))
}

fn try_stream_copy(
    src: &Path,
    output: &Path,
    e: &Edit,
    duration: f64,
    audio_only: bool,
    muxer: &str,
    probe: &ProbeInfo,
) -> Result<bool> {
    let whole = can_copy_video(e, audio_only, probe) && !has_media_at_or_after(src, e.end, probe)?;
    let expected = if whole {
        None
    } else {
        if audio_only
            || e.height != 0
            || !e.text.trim().is_empty()
            || e.cut.is_some()
            || !e.overlays.is_empty()
            || !e.subtitles.is_empty()
            || e.has_crop()
            || e.speed != 1.
            || probe.start_time != Some(0.0)
            || !probe.has_even_video_dims()
            || !(is_compatible_h264_for_copy(probe)
                // Only end trims. HEVC and AV1 can start on frames that need earlier ones.
                || (e.start == 0.0 && is_modern_codec_for_copy(probe)))
        {
            return Ok(false);
        }
        // AAC needs overlap from the preceding packet when cutting into a track.
        let copy_audio = e.start == 0.0
            && probe.has_audio
            && !audio_modified(e)
            && probe.audio_codec.as_deref() == Some("aac");
        let Some(count) = trim::plan(src, e.start, e.end, copy_audio, false) else {
            return Ok(false);
        };
        Some(count)
    };

    let v_spec = format!("0:v:{}", probe.video_index);
    let mut cmd = ffmpeg()?;
    cmd.args(["-loglevel", "error", "-y"]);
    push_input(&mut cmd, src, expected.as_ref().map(|_| e.start));
    if !whole {
        // Never round an exclusive packet cutoff past a repeating frame time.
        cmd.args([
            "-t",
            &format!("{}us", (duration * 1_000_000.).floor() as u64),
        ]);
    }
    cmd.args(["-map", &v_spec, "-c:v", "copy"]);
    if probe.has_audio {
        let a_spec = format!("0:a:{}", probe.audio_index);
        cmd.args(["-map", &a_spec]);
        if (whole && can_copy_audio_in_mp4(e, probe))
            || expected.as_ref().is_some_and(|p| p.audio.is_some())
        {
            cmd.args(["-c:a", "copy"]);
        } else {
            // Pad any initial audio delay from t=0 into real PCM samples so relative A/V
            // timing stays identical across volume changes, fades, and all players.
            let mut audio_filters = vec!["aresample=async=1:first_pts=0".to_string()];
            if !whole {
                // AAC packet boundaries rarely coincide with video frames.
                audio_filters.push(format!(
                    "atrim=start=0:end={duration:.6},asetpts=PTS-STARTPTS"
                ));
            }
            audio_filters.extend(build_audio_polish_filters(e, duration));
            cmd.args(["-af", &audio_filters.join(",")]);
            cmd.args(["-c:a", "aac", "-b:a", probe.video_audio_bitrate()]);
        }
    }
    cmd.args(["-movflags", "+faststart", "-f", muxer])
        .arg(output);
    let result = run_child(&mut cmd)?;
    if result.status.success()
        && fs::metadata(output).is_ok_and(|m| m.len() > 44)
        && expected.is_none_or(|p| {
            trim::plan(output, 0.0, duration, p.audio.is_some(), true)
                .is_some_and(|copy| p.copied_to(&copy, probe.video_codec.as_deref() == Some("av1")))
        })
    {
        return Ok(true);
    }
    // Keep the reserved temp path until the retry overwrites it with -y.
    log::debug!(
        "Video stream copy fell back to re-encode: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(false)
}

/// Export sizes the hardware encoder recently refused, usually because recording is using it.
/// Going straight to the CPU saves a failed attempt on each following edit.
static REFUSED: Mutex<Vec<((u32, u32), Instant)>> = Mutex::new(Vec::new());
const RETRY_HARDWARE: Duration = Duration::from_secs(600);

fn hardware_refused(size: (u32, u32)) -> bool {
    let mut refused = REFUSED.lock();
    refused.retain(|(_, at)| at.elapsed() < RETRY_HARDWARE);
    refused.iter().any(|(s, _)| *s == size)
}

/// When the graphics card last failed to read a clip that the CPU could read.
static READ_REFUSED: Mutex<Option<Instant>> = Mutex::new(None);

/// AV1 is slow to read on the CPU, so let the graphics card do it.
fn can_read_on_gpu(probe: &ProbeInfo) -> bool {
    probe.video_codec.as_deref() == Some("av1")
        && probe.video_profile.as_deref() == Some("main")
        && probe.video_pix_fmt.as_deref() == Some("yuv420p")
        && READ_REFUSED
            .lock()
            .is_none_or(|at| at.elapsed() >= RETRY_HARDWARE)
}

/// While the CPU also encodes, copying pictures back from the card only pays off on
/// clips that are slow to read. With hardware encoding it helps on all of them.
fn worth_reading_on_gpu(probe: &ProbeInfo, duration: f64) -> bool {
    duration >= 6.0 && probe.video_bitrate_kbps.is_some_and(|kbps| kbps >= 8_000)
}

/// The same export, with the first `max_inputs` inputs read by the graphics card.
fn read_on_gpu(cmd: &Command, max_inputs: usize) -> Command {
    let mut gpu = Command::new(cmd.get_program());
    gpu.creation_flags(0x08000000);
    if let Some(dir) = cmd.get_current_dir() {
        gpu.current_dir(dir);
    }
    // Stop at the first error instead of saving a clip with missing frames.
    gpu.arg("-xerror");
    let mut seen = 0usize;
    for arg in cmd.get_args() {
        // `push_input` starts every input with this option. Only accelerate source video inputs,
        // never software-decoded overlays such as `subtitles.mkv`.
        if arg == "-protocol_whitelist" && seen < max_inputs {
            gpu.args(["-hwaccel", "d3d11va"]);
            seen += 1;
        }
        gpu.arg(arg);
    }
    gpu
}

/// Run an export, reading the first `gpu_inputs` source inputs on the graphics card when > 0.
/// Any problem there repeats the same export with the CPU reading.
fn run_export(
    cmd: &mut Command,
    gpu_inputs: usize,
    complete: impl Fn() -> bool,
) -> std::io::Result<Output> {
    if gpu_inputs == 0 {
        return run_child(cmd);
    }
    let first = run_child(&mut read_on_gpu(cmd, gpu_inputs))?;
    if first.status.success() && complete() {
        log::info!("Exported using hardware AV1 reading");
        return Ok(first);
    }
    log::info!(
        "Hardware AV1 reading unavailable; retrying on CPU: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let second = run_child(cmd)?;
    // Only blame reading once the same job works without it.
    if second.status.success() && complete() {
        *READ_REFUSED.lock() = Some(Instant::now());
    }
    Ok(second)
}

// Small jobs finish on the CPU before many drivers have opened an encoder.
fn hardware_bitrate(
    probe: &ProbeInfo,
    crop: Option<[f64; 4]>,
    height: u32,
    duration: f64,
    cap: Option<u32>,
) -> Option<u32> {
    let (src_w, src_h) = probe.display_dims()?;
    let (out_w, out_h) = probe.export_dims_for(crop, height)?;
    if !(480..=4096).contains(&out_h) || !(320..=4096).contains(&out_w) || duration < 8.0 {
        return None;
    }
    let target = probe
        .video_bitrate_kbps
        .unwrap_or_else(|| cap.map_or(8_000, |limit| (limit as f64 / 1.15).round() as u32));
    let area_ratio =
        ((out_w as f64 * out_h as f64) / (src_w as f64 * src_h as f64).max(1.0)).clamp(0.01, 1.0);
    let kbps = (target as f64 * area_ratio.powf(0.75)).round() as u32;
    (kbps >= 500).then_some(kbps.min(cap.unwrap_or(20_000)))
}

/// Picture and sound settings that keep a clip under a file size.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fit {
    video_kbps: u32,
    audio_kbps: u32,
    height: u32,
    fps: f64,
}

impl Fit {
    /// Lower the resolution before the picture turns blocky.
    fn new(bytes: f64, duration: f64, has_audio: bool) -> Result<Self> {
        // Leave room for the file's own index.
        let total = (bytes * 8. / 1000. / duration.max(0.1) * 0.97) as u32;
        let audio_kbps = match total {
            _ if !has_audio => 0,
            0..400 => 48,
            400..1000 => 96,
            _ => 128,
        };
        let video_kbps = total.saturating_sub(audio_kbps);
        ensure!(
            video_kbps >= 150,
            "This clip is too long to fit. Trim it shorter and try again."
        );
        let (height, fps) = match video_kbps {
            0..600 => (360, 30.),
            600..1500 => (480, 30.),
            1500..4000 => (720, 60.),
            4000..14000 => (1080, 60.),
            _ => (0, 60.),
        };
        Ok(Self {
            video_kbps: video_kbps.min(40_000),
            audio_kbps,
            height,
            fps,
        })
    }
}

/// The smaller of the chosen and suggested heights, where 0 means the original.
fn fit_height(chosen: u32, fit: u32) -> u32 {
    if chosen == 0 || fit == 0 {
        chosen.max(fit)
    } else {
        chosen.min(fit)
    }
}

/// Encode until the result is under `limit` bytes. Easy scenes land well under on the first try.
fn export_to_fit(
    src: &Path,
    output: &Path,
    e: &mut Edit,
    ranges: &[[f64; 2]],
    duration: f64,
    limit: u64,
    probe: &ProbeInfo,
) -> Result<()> {
    let size = || fs::metadata(output).map(|m| m.len());
    let ordinary = reencode_maxrate_kbps(src, probe).unwrap_or(20_000) + 192;
    if ordinary as f64 * 1000. / 8. * duration <= limit as f64 {
        export_reencode(
            src, output, e, ranges, duration, false, "mp4", "mp4", probe, None,
        )?;
        if size()? <= limit {
            return Ok(());
        }
    }
    let mut target = limit as f64 * 0.97;
    let chosen = e.height;
    for _ in 0..3 {
        let fit = Fit::new(target, duration, probe.has_audio)?;
        e.height = fit_height(chosen, fit.height);
        export_reencode(
            src,
            output,
            e,
            ranges,
            duration,
            false,
            "mp4",
            "mp4",
            probe,
            Some(fit),
        )?;
        let bytes = size()?;
        if bytes <= limit {
            return Ok(());
        }
        target *= limit as f64 / bytes as f64 * 0.95;
    }
    anyhow::bail!("Couldn't make this clip small enough. Trim it shorter and try again.")
}

fn export_reencode(
    src: &Path,
    output: &Path,
    e: &Edit,
    ranges: &[[f64; 2]],
    duration: f64,
    audio_only: bool,
    ext: &str,
    muxer: &str,
    probe: &ProbeInfo,
    fit: Option<Fit>,
) -> Result<()> {
    let audio = probe.has_audio;
    let scratch = tempfile::tempdir()?;
    let mut cmd = ffmpeg()?;
    cmd.current_dir(scratch.path())
        .args(["-loglevel", "error", "-y"]);

    let gpu_read = !audio_only && can_read_on_gpu(probe);
    let has_visible_caption =
        !audio_only && (!e.overlays.texts.is_empty() || !e.subtitles.is_empty());
    let cap = if audio_only {
        None
    } else {
        reencode_maxrate_kbps(src, probe)
    };
    // Text is drawn on the CPU. For short captions the hardware startup,
    // NV12 conversion and upload cost more than keeping the frames on CPU.
    let active_crop = if !audio_only && e.has_crop() {
        e.crop
    } else {
        None
    };
    let crop_filter = active_crop.and_then(|c| {
        if let Some(dims) = probe.display_dims() {
            let (cx, cy, cw, ch) = crop_rect(dims, c);
            Some(format!("crop={cw}:{ch}:{cx}:{cy}"))
        } else {
            Some(format!(
                "crop=trunc(iw*{:.6}/2)*2:trunc(ih*{:.6}/2)*2:trunc(iw*{:.6}):trunc(ih*{:.6})",
                c[2], c[3], c[0], c[1]
            ))
        }
    });
    let export_dims = probe.export_dims_for(active_crop, e.height);
    // Hardware encoders miss tight size targets, so those always use the CPU.
    let gpu_rate = if audio_only
        || fit.is_some()
        || (has_visible_caption && duration < 15.0)
        || export_dims.is_some_and(hardware_refused)
    {
        None
    } else {
        hardware_bitrate(probe, active_crop, e.height, duration, cap)
    };
    // Avoid competing full-size decoder and encoder pools on simple HD cuts.
    // Leave x264's automatic threading and quality settings unchanged.
    let limit_decode = !audio_only
        && gpu_rate.is_none()
        && ranges.len() == 1
        && e.height == 0
        && probe.video_codec.as_deref() == Some("h264")
        && probe
            .display_dims()
            .is_some_and(|(w, h)| w <= 1920 && h <= 1080);
    if limit_decode {
        cmd.args(["-filter_complex_threads", "1", "-threads:v", "3"]);
    }

    // Fast-seek each kept segment independently so trimmed-off and cut-out footage is never decoded.
    // Enforce exact end boundaries in the filtergraph (trim/atrim) rather than input `-t`, because
    // input `-t` can measure from the first kept frame when `r_start` falls between video frames
    // and leak the frame sitting at `r_end`. Always pass `-ss` so timestamps share a common origin
    // at `r_start` even for containers with a non-zero start timestamp.
    for &[r_start, _] in ranges {
        push_input(&mut cmd, src, Some(r_start));
    }

    let prepared_subs = if audio_only {
        None
    } else {
        subtitles_render::prepare(&e.subtitles, ranges, export_dims, scratch.path())?
    };
    let sub_input_idx = ranges.len();
    if let Some(ref subs) = prepared_subs {
        push_input(&mut cmd, &subs.mkv_path, None);
    }

    let layers = if audio_only {
        layers::Layers::default()
    } else {
        layers::Layers::prepare(e, export_dims, scratch.path())?
    };
    let source_dims_after_crop = match (probe.display_dims(), active_crop) {
        (Some(dims), Some(c)) => {
            let (_, _, cw, ch) = crop_rect(dims, c);
            Some((cw, ch))
        }
        (dims, _) => dims,
    };
    let resize_filter = if e.height > 0 {
        match (source_dims_after_crop, export_dims) {
            (Some((_, h)), Some((out_w, out_h))) if h > e.height => {
                Some(format!("scale={out_w}:{out_h}"))
            }
            (Some(_), _) => None,
            (None, _) => Some(format!("scale=-2:'min(ih,{})'", e.height)),
        }
    } else {
        None
    };
    let need_pad = resize_filter.is_none() && crop_filter.is_none() && !probe.has_even_video_dims();
    let audio_polish = if audio {
        build_audio_polish_filters(e, duration)
    } else {
        Vec::new()
    };

    // One range of the picture: trimmed, resized and with covers and text drawn on.
    let picture = |n: usize, start: f64, end: f64| {
        let mut filters = vec![format!("trim=start=0:end={:.6}", (end - start).max(1e-3))];
        if gpu_read {
            // The card returns the same picture in another layout. Later filters expect this one.
            filters.push("format=yuv420p".into());
        }
        filters.extend(crop_filter.clone());
        filters.extend(resize_filter.clone());
        if need_pad {
            filters.push("pad=ceil(iw/2)*2:ceil(ih/2)*2".into());
        }
        layers.append(&mut filters, n, start, end);
        format!("[{n}:v:{}]{}", probe.video_index, filters.join(","))
    };

    let mut graph = Vec::new();
    let mut video_map: Option<String>;
    let audio_map: Option<String>;

    if ranges.len() == 1 {
        let [r_start, r_end] = ranges[0];
        let seg_dur = (r_end - r_start).max(1e-3);
        let a_in = format!("0:a:{}", probe.audio_index);

        if !audio_only {
            graph.push(picture(0, r_start, r_end) + "[video]");
            video_map = Some("[video]".into());
        } else {
            video_map = None;
        }

        if audio {
            let mut afilters = Vec::new();
            if !audio_only {
                // Anchor audio to the segment's shared t=0 origin before trimming so delayed
                // audio keeps its exact offset relative to video.
                afilters.push("aresample=async=1:first_pts=0".to_string());
            }
            afilters.push(format!("atrim=start=0:end={seg_dur:.6}"));
            if !audio_only {
                afilters.push("asetpts=PTS-STARTPTS".to_string());
            }
            afilters.extend(audio_polish);
            graph.push(format!("[{a_in}]{}[audio]", afilters.join(",")));
            audio_map = Some("[audio]".into());
        } else {
            audio_map = None;
        }
    } else {
        let v = usize::from(!audio_only);
        let a = usize::from(audio);
        for (n, &[r_start, r_end]) in ranges.iter().enumerate() {
            let seg_dur = (r_end - r_start).max(1e-3);
            if !audio_only {
                graph.push(picture(n, r_start, r_end) + &format!(",setpts=PTS-STARTPTS[v{n}]"));
            }
            if audio {
                let a_in = format!("{n}:a:{}", probe.audio_index);
                if !audio_only {
                    // Pad any leading audio offset to t=0 before trimming so middle cuts preserve
                    // exact A/V sync across both segments instead of resetting audio independently.
                    graph.push(format!(
                        "[{a_in}]aresample=async=1:first_pts=0,atrim=start=0:end={seg_dur:.6},asetpts=PTS-STARTPTS[a{n}]"
                    ));
                } else {
                    graph.push(format!(
                        "[{a_in}]atrim=start=0:end={seg_dur:.6},asetpts=PTS-STARTPTS[a{n}]"
                    ));
                }
            }
        }

        let mut join = String::new();
        for n in 0..ranges.len() {
            if v == 1 {
                join += &format!("[v{n}]");
            }
            if audio {
                join += &format!("[a{n}]");
            }
        }
        join += &format!("concat=n={}:v={v}:a={a}", ranges.len());
        if v == 1 {
            join += "[video]";
        }
        if audio {
            join += if audio_polish.is_empty() {
                "[audio]"
            } else {
                "[mix]"
            };
        }
        graph.push(join);

        if audio && !audio_polish.is_empty() {
            graph.push(format!("[mix]{}[audio]", audio_polish.join(",")));
        }

        video_map = (!audio_only).then(|| "[video]".into());
        audio_map = audio.then(|| "[audio]".into());
    }

    if let (Some(ref subs), Some(ref vmap)) = (&prepared_subs, &video_map) {
        graph.push(format!(
            "{vmap}[{sub_input_idx}:v:0]overlay=x=0:y={}:eof_action=pass[subbed]",
            subs.band_y
        ));
        video_map = Some("[subbed]".into());
    }

    if !audio_only && e.speed != 1. {
        // Apply speed after joining so layer times always refer to source footage.
        // Speeding up packs frames closer together. Keep the clip's own frame rate, since
        // doubled rates like 288 fps make huge files that many players can't keep up with.
        let src_map = video_map.as_deref().unwrap_or("[video]");
        let cap = probe
            .video_fps
            .filter(|_| e.speed > 1.)
            .map_or(String::new(), |fps| format!(",fps={fps}"));
        graph.push(format!(
            "{src_map}settb=AVTB,setpts=(PTS-STARTPTS)/{}{cap}[retimed]",
            e.speed
        ));
        video_map = Some("[retimed]".into());
    }
    if let (Some(fit), Some(map)) = (fit, video_map.as_mut()) {
        if probe
            .video_fps
            .is_none_or(|fps| fps * e.speed.min(1.) > fit.fps + 0.5)
        {
            graph.push(format!("{map}fps={}[paced]", fit.fps));
            *map = "[paced]".into();
        }
    }
    if !graph.is_empty() {
        fs::write(scratch.path().join("graph.txt"), graph.join(";"))?;
        cmd.args(["-/filter_complex", "graph.txt"]);
    }
    if let Some(ref vmap) = video_map {
        cmd.args(["-map", vmap, "-movflags", "+faststart"]);
        if e.speed != 1. {
            cmd.args(["-fps_mode", "vfr", "-enc_time_base:v", "1:60000"]);
        }
    }
    if let Some(ref amap) = audio_map {
        let (codec, bitrate, extra_faststart) = match ext {
            "wav" => ("pcm_s16le", None, false),
            "flac" => ("flac", None, false),
            "m4a" => ("aac", Some("160k"), true),
            _ => ("aac", Some(probe.video_audio_bitrate()), false),
        };
        cmd.args(["-map", amap, "-c:a", codec]);
        if let Some(fit) = fit {
            cmd.args(["-b:a", &format!("{}k", fit.audio_kbps)]);
        } else if let Some(br) = bitrate {
            cmd.args(["-b:a", br]);
        }
        if extra_faststart {
            cmd.args(["-movflags", "+faststart"]);
        }
    }
    let complete = || trim::complete_video(output, duration);
    if video_map.is_some() {
        if let Some(kbps) = gpu_rate {
            // Reuse the exact same seeks, captions, audio and filter graph on retry.
            // FFmpeg opens only hardware MFTs in this mode. Drivers can reject
            // individual sizes or run out of sessions while recording.
            let mut gpu = Command::new(cmd.get_program());
            gpu.creation_flags(0x08000000)
                .current_dir(scratch.path())
                .args(cmd.get_args())
                .args([
                    "-c:v",
                    "h264_mf",
                    "-hw_encoding",
                    "1",
                    "-pix_fmt",
                    "nv12",
                    "-profile:v",
                    "100",
                    "-g",
                    "60",
                    "-bf",
                    "0",
                    "-rate_control",
                    "pc_vbr",
                    "-maxrate",
                    &format!("{}k", (kbps * 115 / 100).min(cap.unwrap_or(20_000))),
                    "-b:v",
                    &format!("{kbps}k"),
                    "-abort_on",
                    "empty_output_stream",
                    "-f",
                    muxer,
                ])
                .arg(output);
            match run_export(&mut gpu, if gpu_read { ranges.len() } else { 0 }, complete) {
                Ok(out) if out.status.success() && complete() => {
                    log::info!("Exported H.264 using hardware encoding");
                    return Ok(());
                }
                Ok(out) if out.status.success() => {
                    log::warn!("Unexpected hardware video duration; retrying on CPU")
                }
                Ok(out) => log::info!(
                    "Hardware export unavailable; retrying on CPU: {}",
                    String::from_utf8_lossy(&out.stderr)
                ),
                Err(err) => log::info!("Hardware export unavailable; retrying on CPU: {err}"),
            }
            // CPU command uses -y, replacing any partial hardware output.
        }
        cmd.args(["-c:v", "libx264", "-threads", "0", "-pix_fmt", "yuv420p"]);
        if let Some(Fit {
            video_kbps: rate, ..
        }) = fit
        {
            cmd.args([
                "-preset",
                "faster",
                "-b:v",
                &format!("{rate}k"),
                "-maxrate",
                &format!("{}k", rate * 3 / 2),
                "-bufsize",
                &format!("{}k", rate * 2),
            ]);
        } else {
            cmd.args(["-preset", "veryfast", "-crf", "21"]);
        }
        if let Some(cap) = cap.filter(|_| fit.is_none()) {
            cmd.args([
                "-maxrate",
                &format!("{cap}k"),
                "-bufsize",
                &format!("{}k", cap * 2),
            ]);
        }
    }
    let gpu_read = gpu_read && worth_reading_on_gpu(probe, duration);
    let result = run_export(
        cmd.args(["-f", muxer]).arg(output),
        if gpu_read { ranges.len() } else { 0 },
        complete,
    )?;
    if !result.status.success() {
        log::warn!("Clip export: {}", String::from_utf8_lossy(&result.stderr));
        anyhow::bail!("Could not encode this clip. The original is unchanged.")
    }
    ensure!(fs::metadata(output)?.len() > 44, "Empty export");
    // Only blame the hardware once the same job works without it.
    // A source whose video ends early fails the length check on both.
    if let Some(size) = export_dims.filter(|_| gpu_rate.is_some() && complete()) {
        let mut refused = REFUSED.lock();
        refused.retain(|(s, _)| *s != size);
        refused.push((size, Instant::now()));
    }
    Ok(())
}

/// Length of a media file in whole seconds, read from its header without decoding it.
pub fn media_length(src: &Path) -> Option<u32> {
    let mut cmd = ffmpeg().ok()?;
    push_input(&mut cmd, src, None);
    let out = run_child(&mut cmd).ok()?;
    let seconds = parse_probe(&String::from_utf8_lossy(&out.stderr)).duration?;
    (seconds > 0.).then(|| seconds.round().max(1.) as u32)
}

pub fn export(entry: HistoryEntry, e: Edit) -> Result<HistoryEntry> {
    let dir = Path::new(&entry.file)
        .parent()
        .unwrap_or(Path::new(""))
        .to_path_buf();
    export_into(entry, e, &dir)
}

/// Render `src` with `e` into a temporary file inside `dir`, returning `(temp_path, ext, duration)`.
fn render_to_temp(
    src: &Path,
    mut e: Edit,
    dir: &Path,
) -> Result<(tempfile::TempPath, &'static str, f64)> {
    layers::include_legacy(&mut e);
    let (ranges, duration) = e.ranges()?;
    let mut duration = duration / e.speed;
    fs::create_dir_all(dir)?;
    let audio_only = is_audio(src);
    let mut probe_cmd = ffmpeg()?;
    push_input(&mut probe_cmd, src, None);
    let probe_out = run_child(&mut probe_cmd)?;
    let probe = parse_probe(&String::from_utf8_lossy(&probe_out.stderr));
    ensure!(!audio_only || probe.has_audio, "No audio track found");
    ensure!(audio_only || probe.has_video, "No video track found");
    let ext = if audio_only {
        match src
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
    let muxer = if ext == "m4a" { "ipod" } else { ext };
    let output = tempfile::Builder::new()
        .prefix(".clip-it-")
        .suffix(".tmp")
        .tempfile_in(dir)?
        .into_temp_path();

    let limit = if audio_only {
        0
    } else {
        u64::from(e.max_mb) * 1_000_000
    };
    // The clip's own index says how large the kept picture is, so a copy that can't fit is
    // never written. AV1 frames may each lose two bytes when copied.
    let too_big = limit > 0
        && e.cut.is_none()
        && trim::plan(src, e.start, e.end, false, false)
            .is_some_and(|p| p.video.bytes().saturating_sub(2 * p.video.count) > limit);
    let mut copied =
        !too_big && try_stream_copy(src, &output, &e, duration, audio_only, muxer, &probe)?;
    if !copied && can_quick_cut(&e, audio_only, &probe) {
        if let Some(seconds) = cut::copy(src, &output, &ranges, limit) {
            (copied, duration) = (true, seconds);
        }
    }
    if copied && (limit == 0 || fs::metadata(&output)?.len() <= limit) {
        // The copy is ready as it is.
    } else if limit > 0 {
        export_to_fit(src, &output, &mut e, &ranges, duration, limit, &probe)?;
    } else {
        export_reencode(
            src, &output, &e, &ranges, duration, audio_only, ext, muxer, &probe, None,
        )?;
    }
    Ok((output, ext, duration))
}

/// Render `src` with `e` atomically to `dest` (used by the share cache for Copy / Drag).
pub(super) fn export_to_path(src: &Path, e: Edit, dest: &Path) -> Result<()> {
    let dir = dest.parent().context("Invalid destination path")?;
    let (output, _, _) = render_to_temp(src, e, dir)?;
    if let Err(err) = output.persist(dest) {
        if dest.is_file() {
            return Ok(());
        }
        return Err(anyhow::anyhow!("Could not save share copy: {}", err.error));
    }
    Ok(())
}

/// Save the edited copy in `dir`. The original is only read.
pub fn export_into(mut entry: HistoryEntry, e: Edit, dir: &Path) -> Result<HistoryEntry> {
    let src = Path::new(&entry.file);
    let (output, ext, duration) = render_to_temp(src, e, dir)?;

    let stem = src
        .file_stem()
        .context("Invalid filename")?
        .to_string_lossy();
    let name = format!(
        "{stem} - edited {}",
        chrono::Local::now().format("%Y%m%d-%H%M%S-%3f")
    );
    let dest = dir.join(format!("{name}.{ext}"));
    output
        .persist_noclobber(&dest)
        .context("Could not save the new copy")?;
    let actual_duration = probe_file_duration(&dest).unwrap_or(duration);
    entry.file = dest.to_string_lossy().into_owned();
    entry.length = actual_duration.round().max(1.) as u32;
    Ok(entry)
}

fn probe_file_duration(path: &Path) -> Option<f64> {
    let mut cmd = ffmpeg().ok()?;
    push_input(&mut cmd, path, None);
    let out = run_child(&mut cmd).ok()?;
    parse_probe(&String::from_utf8_lossy(&out.stderr))
        .duration
        .filter(|&d| d.is_finite() && d > 0.0)
}

// Decode a low-rate mono envelope only when the timeline opens.
pub fn waveform(file: &str) -> Result<Vec<f32>> {
    let mut cmd = ffmpeg()?;
    cmd.args(["-loglevel", "error"]);
    push_input(&mut cmd, Path::new(file), None);
    let out = run_child(cmd.args([
        "-vn", "-t", "3600", "-ac", "1", "-ar", "1000", "-f", "s16le", "pipe:1",
    ]))?;
    ensure!(out.status.success() && out.stdout.len() >= 2);
    let stride = (out.stdout.len() / 2).div_ceil(360) * 2;
    let peaks: Vec<_> = out
        .stdout
        .chunks(stride)
        .map(|chunk| {
            chunk
                .chunks_exact(2)
                .map(|p| i16::from_le_bytes([p[0], p[1]]).unsigned_abs())
                .max()
                .unwrap_or(0) as f32
        })
        .collect();
    let max = peaks.iter().copied().fold(1.0, f32::max);
    Ok(peaks.into_iter().map(|x| (x / max).sqrt()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_edit() -> Edit {
        Edit {
            start: 0.0,
            end: 10.0,
            cut: None,
            height: 0,
            max_mb: 0,
            exact: false,
            volume: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            text: String::new(),
            from: 0.0,
            to: 0.0,
            position: 0,
            caption_scale: 1.0,
            speed: 1.0,
            overlays: Overlays::default(),
            subtitles: Default::default(),
            crop: None,
            center: None,
            style: 0,
        }
    }

    #[test]
    fn fitting_never_raises_the_chosen_resolution() {
        assert_eq!(fit_height(480, 1080), 480);
        assert_eq!(fit_height(1080, 480), 480);
        assert_eq!(fit_height(720, 0), 720);
        assert_eq!(fit_height(0, 720), 720);
        assert_eq!(fit_height(0, 0), 0);
    }

    #[test]
    fn fitting_lowers_quality_with_length_and_refuses_the_impossible() {
        let at = |seconds| Fit::new(20e6, seconds, true).unwrap();
        assert_eq!(
            (
                at(5.).height,
                at(30.).height,
                at(60.).height,
                at(120.).height
            ),
            (0, 1080, 720, 480)
        );
        assert_eq!(at(300.).height, 360);
        for seconds in [5., 30., 60., 120., 300.] {
            let fit = at(seconds);
            assert!(((fit.video_kbps + fit.audio_kbps) as f64) * seconds * 1000. / 8. <= 20e6);
        }
        assert!(Fit::new(20e6, 3600., true)
            .unwrap_err()
            .to_string()
            .contains("too long"));
        assert_eq!(Fit::new(20e6, 30., false).unwrap().audio_kbps, 0);
    }

    #[test]
    fn refused_hardware_size_is_skipped_until_it_expires() {
        assert!(!hardware_refused((1234, 700)));
        REFUSED.lock().push(((1234, 700), Instant::now()));
        assert!(hardware_refused((1234, 700)) && !hardware_refused((1234, 702)));
        if let Some(past) = Instant::now().checked_sub(RETRY_HARDWARE) {
            REFUSED.lock().iter_mut().for_each(|(size, at)| {
                if *size == (1234, 700) {
                    *at = past
                }
            });
            assert!(!hardware_refused((1234, 700)));
        }
    }

    #[test]
    fn only_regular_av1_is_read_on_the_graphics_card() {
        let av1 = ProbeInfo {
            video_codec: Some("av1".into()),
            video_profile: Some("main".into()),
            video_pix_fmt: Some("yuv420p".into()),
            ..Default::default()
        };
        assert!(can_read_on_gpu(&av1));
        assert!(!can_read_on_gpu(&ProbeInfo {
            video_codec: Some("h264".into()),
            ..av1.clone()
        }));
        assert!(!can_read_on_gpu(&ProbeInfo {
            video_pix_fmt: Some("yuv420p10le".into()),
            ..av1.clone()
        }));
        assert!(!can_read_on_gpu(&ProbeInfo {
            video_profile: Some("high".into()),
            ..av1.clone()
        }));

        let at = |kbps| ProbeInfo {
            video_bitrate_kbps: kbps,
            ..av1.clone()
        };
        assert!(worth_reading_on_gpu(&at(Some(14_000)), 10.));
        assert!(!worth_reading_on_gpu(&at(Some(14_000)), 4.));
        assert!(
            !worth_reading_on_gpu(&at(Some(4_400)), 10.) && !worth_reading_on_gpu(&at(None), 10.)
        );

        let mut cmd = Command::new("ffmpeg.exe");
        cmd.current_dir("scratch").arg("-y");
        push_input(&mut cmd, Path::new("a.mp4"), Some(1.0));
        push_input(&mut cmd, Path::new("a.mp4"), Some(5.0));
        let gpu = read_on_gpu(&cmd, 2);
        assert_eq!(gpu.get_current_dir(), Some(Path::new("scratch")));
        let args: Vec<_> = gpu.get_args().map(|a| a.to_str().unwrap()).collect();
        let input = |at| {
            [
                "-hwaccel",
                "d3d11va",
                "-protocol_whitelist",
                "file,pipe",
                "-ss",
                at,
                "-i",
                "a.mp4",
            ]
        };
        assert_eq!(
            args,
            [
                &["-xerror", "-y"][..],
                &input("1.000000"),
                &input("5.000000")
            ]
            .concat()
        );
    }

    /// Point CLIP_IT_AV1_SAMPLE at an AV1 clip of 20 seconds or more. Works on a copy.
    /// Beside an FFmpeg without hardware reading, set CLIP_IT_EXPECT_FALLBACK to check the retry.
    #[test]
    #[ignore = "needs an AV1 clip, a graphics card that reads AV1 and the bundled ffmpeg.exe"]
    fn hardware_av1_reading_matches_the_cpu() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("clip.mp4");
        fs::copy(std::env::var("CLIP_IT_AV1_SAMPLE").unwrap(), &clip).unwrap();
        let mut entry: HistoryEntry =
            serde_json::from_str(r#"{"time":"2026-01-01T00:00:00"}"#).unwrap();
        entry.file = clip.to_string_lossy().into_owned();
        let cover = || {
            serde_json::from_value(serde_json::json!({
            "covers":[{"rect":[0.1,0.1,0.4,0.4],"from":0.5,"to":18.0,"color":"#000000","blur":true}]
        })).unwrap()
        };
        // Every decoded frame, shrunk.
        let frames = |file: &str| {
            let mut cmd = ffmpeg().unwrap();
            let out = run_child(cmd.args([
                "-loglevel",
                "error",
                "-i",
                file,
                "-an",
                "-vf",
                "scale=320:180,format=yuv420p",
                "-c:v",
                "png",
                "-f",
                "image2pipe",
                "pipe:1",
            ]))
            .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
            let mut at: Vec<_> = out
                .stdout
                .windows(8)
                .enumerate()
                .filter(|(_, w)| *w == PNG)
                .map(|(i, _)| i)
                .collect();
            at.push(out.stdout.len());
            at.windows(2)
                .map(|w| {
                    image::load_from_memory(&out.stdout[w[0]..w[1]])
                        .unwrap()
                        .to_rgb8()
                        .into_raw()
                })
                .collect::<Vec<_>>()
        };
        let expect_fallback = std::env::var_os("CLIP_IT_EXPECT_FALLBACK").is_some();
        // Each is long enough to use the card, including the ones the CPU encodes.
        let jobs: [(&str, fn(&mut Edit)); 6] = [
            ("cover", |_| ()),
            ("off-key start", |e| (e.start, e.end) = (3.37, 10.0)),
            ("cut", |e| e.cut = Some([6.2, 11.7])),
            ("720p", |e| e.height = 720),
            ("speed", |e| e.speed = 1.5),
            ("size limit", |e| e.max_mb = 8),
        ];
        for (name, change) in jobs {
            let run = |cpu: bool| {
                *READ_REFUSED.lock() = cpu.then(Instant::now);
                let mut e = Edit {
                    end: 18.0,
                    overlays: cover(),
                    ..base_edit()
                };
                change(&mut e);
                let at = Instant::now();
                let saved = export(entry.clone(), e).unwrap();
                (
                    at.elapsed(),
                    frames(&saved.file),
                    READ_REFUSED.lock().is_some(),
                )
            };
            let (card_time, card, refused) = run(false);
            assert_eq!(refused, expect_fallback, "{name}");
            let (cpu_time, cpu, _) = run(true);
            println!(
                "{name}: card {card_time:.1?}, CPU {cpu_time:.1?}, {} frames",
                card.len()
            );
            assert!(
                !card.is_empty() && card.len() == cpu.len(),
                "{name}: {} and {} frames",
                card.len(),
                cpu.len()
            );
            // Encoders can round differently between runs, so allow a small average difference per frame.
            for (n, (a, b)) in card.iter().zip(&cpu).enumerate() {
                let off: u64 = a
                    .iter()
                    .zip(b)
                    .map(|(a, b)| u64::from(a.abs_diff(*b)))
                    .sum();
                assert!(
                    (off as f64) < a.len() as f64 * 2.,
                    "{name}: frame {n} differs by {}",
                    off as f64 / a.len() as f64
                );
            }
        }
        *READ_REFUSED.lock() = None;
    }

    #[test]
    fn hardware_encoder_selection_accounts_for_export_size() {
        let mut probe = ProbeInfo {
            video_dims: Some((1920, 1080)),
            video_bitrate_kbps: Some(8000),
            ..Default::default()
        };
        assert_eq!(hardware_bitrate(&probe, None, 0, 6., Some(9000)), None);
        assert_eq!(
            hardware_bitrate(&probe, None, 0, 20., Some(9000)),
            Some(8000)
        );
        assert_eq!(
            hardware_bitrate(&probe, None, 720, 20., Some(9000)),
            Some(4355)
        );
        // Narrow crop below 320px width skips hardware encoding, and 9:16 crop scales bitrate down by area.
        assert_eq!(
            hardware_bitrate(&probe, Some([0.4, 0.0, 0.1, 1.0]), 0, 20., Some(9000)),
            None
        );
        let vertical = hardware_bitrate(&probe, Some([0.34, 0.0, 0.3164, 1.0]), 0, 20., Some(9000))
            .expect("9:16 crop of 1080p stays in hardware bounds");
        assert!(
            vertical < 4000 && vertical > 2500,
            "unexpected vertical crop bitrate: {vertical}"
        );
        probe.video_bitrate_kbps = Some(750);
        assert_eq!(
            hardware_bitrate(&probe, None, 0, 20., Some(2500)),
            Some(750)
        );
        probe.video_dims = Some((5120, 1440));
        assert_eq!(hardware_bitrate(&probe, None, 0, 20., None), None);
        assert_eq!(hardware_bitrate(&probe, None, 480, 2., Some(9000)), None);
        assert_eq!(hardware_bitrate(&probe, None, 0, 0.2, None), None);
        assert_eq!(
            hardware_bitrate(&ProbeInfo::default(), None, 0, 6., None),
            None
        );
    }

    #[test]
    fn parse_probe_extracts_codecs_profiles_pix_fmt_and_dimensions() {
        let stderr = r#"
Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'clip.mp4':
  Duration: 00:00:10.00, start: 0.000000, bitrate: 8192 kb/s
  Stream #0:0[0x1](und): Video: h264 (Constrained Baseline) (avc1 / 0x31637661), yuv420p(tv, bt709, progressive), 1920x1080 [SAR 1:1 DAR 16:9], 8000 kb/s, 60 fps
  Stream #0:1[0x2](und): Audio: aac (LC) (mp4a / 0x6134706D), 48000 Hz, stereo, fltp, 192 kb/s
"#;
        let info = parse_probe(stderr);
        assert_eq!(info.duration, Some(10.0));
        assert_eq!(info.start_time, Some(0.0));
        assert!(info.has_video);
        assert_eq!(info.video_index, 0);
        assert_eq!(info.video_codec.as_deref(), Some("h264"));
        assert_eq!(info.video_profile.as_deref(), Some("constrained baseline"));
        assert_eq!(info.video_pix_fmt.as_deref(), Some("yuv420p"));
        assert_eq!(info.video_dims, Some((1920, 1080)));
        assert!(info.has_even_video_dims());
        assert_eq!(info.video_fps, Some(60.0));
        assert_eq!(
            parse_fps(&["h264", "47.3 fps", "144 tbr", "90k tbn"]),
            Some(144.0)
        );
        assert_eq!(parse_fps(&["h264", "59.94 fps", "90k tbr"]), Some(59.94));
        assert!(info.has_audio);
        assert_eq!(info.audio_index, 0);
        assert_eq!(info.audio_codec.as_deref(), Some("aac"));
    }

    #[test]
    fn video_profile_skips_the_decoder_name() {
        for (field, profile) in [
            ("av1 (libdav1d) (Main) (av01 / 0x31307661)", Some("main")),
            ("hevc (Main 10) (hvc1 / 0x31637668)", Some("main 10")),
            ("h264 (High) (avc1 / 0x31637661)", Some("high")),
            ("vp9 (vp09 / 0x39307076)", None),
            ("mjpeg", None),
        ] {
            assert_eq!(parse_video_profile(field).as_deref(), profile);
        }
    }

    #[test]
    fn parse_probe_tracks_real_video_index_past_attached_pic() {
        let stderr = r#"
Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'cover_first.mp4':
  Duration: 00:00:10.00, start: 0.000000, bitrate: 8192 kb/s
  Stream #0:0: Video: mjpeg (Baseline), yuvj420p, 500x500, 90k tbr (attached pic)
  Stream #0:1: Video: h264 (High), yuv420p, 1920x1080, 60 fps
  Stream #0:2: Audio: aac (LC), 48000 Hz, stereo, fltp, 192 kb/s
"#;
        let info = parse_probe(stderr);
        assert!(info.has_video);
        assert_eq!(info.video_index, 1);
        assert_eq!(info.video_codec.as_deref(), Some("h264"));
        assert_eq!(info.video_dims, Some((1920, 1080)));
        assert!(info.has_audio);
        assert_eq!(info.audio_index, 0);
    }

    #[test]
    fn stream_copy_eligibility_respects_all_invariants() {
        let mp4 = ProbeInfo {
            duration: Some(10.0),
            start_time: Some(0.0),
            has_video: true,
            video_index: 0,
            video_codec: Some("h264".into()),
            video_profile: Some("main".into()),
            video_pix_fmt: Some("yuv420p".into()),
            video_hvc1: false,
            video_dims: Some((1920, 1080)),
            video_rotation_swaps_dims: false,
            video_bitrate_kbps: None,
            video_fps: None,
            has_audio: true,
            audio_index: 0,
            audio_codec: Some("aac".into()),
            mono: false,
        };

        let mut e = base_edit();
        assert!(can_copy_video(&e, false, &mp4));
        assert!(can_copy_audio_in_mp4(&e, &mp4));

        // Audio-only edits (volume / fades) still allow whole-stream video copy while re-encoding audio.
        e.volume = 0.5;
        assert!(can_copy_video(&e, false, &mp4));
        assert!(!can_copy_audio_in_mp4(&e, &mp4));

        // End trim disables video stream copy so B-frame GOPs never retain discarded frames.
        e.volume = 1.0;
        e.end = 8.0;
        assert!(!can_copy_video(&e, false, &mp4));
        assert!(!can_copy_audio_in_mp4(&e, &mp4));

        // Even a tiny non-zero start disables video stream copy.
        e.end = 10.0;
        e.start = 0.0001;
        assert!(!can_copy_video(&e, false, &mp4));
        assert!(!can_copy_audio_in_mp4(&e, &mp4));

        // Non-zero container start time disables stream copy.
        e.start = 0.0;
        let nz = ProbeInfo {
            start_time: Some(2.0),
            ..mp4.clone()
        };
        assert!(!can_copy_video(&e, false, &nz));

        // Regular 8-bit HEVC and AV1 can be copied. Anything else falls back to an H.264 re-encode.
        for codec in ["hevc", "av1"] {
            let mut modern = ProbeInfo {
                video_codec: Some(codec.into()),
                video_profile: Some("main".into()),
                video_hvc1: codec == "hevc",
                ..mp4.clone()
            };
            assert!(can_copy_video(&e, false, &modern));
            modern.video_hvc1 = false;
            assert_eq!(can_copy_video(&e, false, &modern), codec == "av1");
            modern.video_hvc1 = true;
            modern.video_pix_fmt = Some("yuv420p10le".into());
            assert!(!can_copy_video(&e, false, &modern));
            modern.video_pix_fmt = Some("yuv420p".into());
            modern.video_profile = Some("main 10".into());
            assert!(!can_copy_video(&e, false, &modern));
        }
        let ten_bit = ProbeInfo {
            video_profile: Some("high 10".into()),
            video_pix_fmt: Some("yuv420p10le".into()),
            ..mp4.clone()
        };
        assert!(!can_copy_video(&e, false, &ten_bit));

        // Resize, caption, cut, or odd dimensions disable video stream copy.
        e.height = 720;
        assert!(!can_copy_video(&e, false, &mp4));
        e.height = 0;
        e.text = "Hello".into();
        assert!(!can_copy_video(&e, false, &mp4));
        e.text.clear();
        e.cut = Some([2.0, 5.0]);
        assert!(!can_copy_video(&e, false, &mp4));

        let odd = ProbeInfo {
            video_dims: Some((1919, 1080)),
            ..mp4.clone()
        };
        e.cut = None;
        assert!(!can_copy_video(&e, false, &odd));
    }

    #[test]
    fn reencode_maxrate_tracks_source_bitrate() {
        let stderr = "\
  Duration: 00:00:40.00, start: 0.000000, bitrate: 6600 kb/s
  Stream #0:0[0x1](und): Video: h264 (High), yuv420p, 1920x1080, 6400 kb/s, 60 fps
  Stream #0:1[0x2](und): Audio: aac (LC), 48000 Hz, stereo, fltp, 192 kb/s
";
        let info = parse_probe(stderr);
        assert_eq!(info.video_bitrate_kbps, Some(6400));
        assert_eq!(
            reencode_maxrate_kbps(Path::new("nonexistent.mp4"), &info),
            Some(7360)
        );
    }

    #[test]
    fn parse_probe_respects_display_matrix_and_rotate_metadata() {
        let portrait = "\
Input #0, mov,mp4,m4a,3gp,3g2,mj2, from 'phone.mp4':
  Duration: 00:00:05.00, start: 0.000000, bitrate: 4000 kb/s
  Stream #0:0[0x1](und): Video: h264 (High), yuv420p, 1920x1080, 3800 kb/s, 30 fps
    Side data:
      Display Matrix: rotation of -90.00 degrees
  Stream #0:1[0x2](und): Audio: aac (LC), 48000 Hz, stereo, fltp, 192 kb/s
";
        let info = parse_probe(portrait);
        assert_eq!(info.video_dims, Some((1920, 1080)));
        assert_eq!(info.display_dims(), Some((1080, 1920)));
        assert_eq!(info.export_dims(0), Some((1080, 1920)));
        assert_eq!(info.export_dims(720), Some((406, 720)));

        let flipped = "\
  Stream #0:0[0x1](und): Video: h264 (High), yuv420p, 320x180, 45 kb/s, 1 fps
    Side data:
      Display Matrix: rotation of -180.00 degrees
";
        assert_eq!(parse_probe(flipped).display_dims(), Some((320, 180)));

        let legacy_tag = "\
  Stream #0:0: Video: h264 (High), yuv420p, 320x180, 45 kb/s, 1 fps
    Metadata:
      rotate          : 270
";
        assert_eq!(parse_probe(legacy_tag).display_dims(), Some((180, 320)));

        let attached_only = "\
  Stream #0:0: Video: mjpeg, yuvj420p, 500x500 (attached pic)
    Side data:
      displaymatrix: rotation of 90.00 degrees
  Stream #0:1: Video: h264 (High), yuv420p, 1280x720, 30 fps
";
        assert_eq!(parse_probe(attached_only).display_dims(), Some((1280, 720)));
    }

    #[test]
    fn crop_rect_validation_and_export_dims() {
        assert_eq!(
            crop_rect((1920, 1080), [0.0, 0.0, 1.0, 1.0]),
            (0, 0, 1920, 1080)
        );
        // 9:16 vertical crop centered on 1920x1080 -> even 608x1080
        let (cx, cy, cw, ch) = crop_rect((1920, 1080), [0.341667, 0.0, 0.316406, 1.0]);
        assert_eq!(cw % 2, 0);
        assert_eq!(ch % 2, 0);
        assert_eq!(ch, 1080);
        assert!(cx + cw <= 1920 && cy + ch <= 1080);

        let probe = parse_probe(
            "  Duration: 00:00:10.00, start: 0.000000, bitrate: 4000 kb/s\n\
             Stream #0:0[0x1](und): Video: h264 (High), yuv420p, 1920x1080, 3800 kb/s, 30 fps\n",
        );
        // Cropping disables stream-copy / quick-cut
        let mut e = Edit {
            start: 0.0,
            end: 10.0,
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
            overlays: Overlays::default(),
            subtitles: Default::default(),
            crop: Some([0.25, 0.0, 0.5, 1.0]),
        };
        assert!(e.has_crop());
        assert!(e.ranges().is_ok());
        assert!(!can_copy_video(&e, false, &probe));
        assert!(!can_quick_cut(&e, false, &probe));
        assert_eq!(probe.export_dims_for(e.crop, 0), Some((960, 1080)));
        assert_eq!(probe.export_dims_for(e.crop, 720), Some((640, 720)));

        // Out-of-bounds or tiny crops fail validation
        e.crop = Some([0.9, 0.0, 0.2, 1.0]);
        assert!(e.ranges().is_err());
        e.crop = Some([0.0, 0.0, 0.005, 1.0]);
        assert!(e.ranges().is_err());
    }

    #[test]
    fn remap_subtitles_for_output_handles_trim_cut_and_speed() {
        use crate::core::subtitles::{SubtitleCue, SubtitleTrack, SubtitleWord};
        let mut track = SubtitleTrack::default();
        track.style = 1;
        track.all_caps = true;
        track.hide_punctuation = true;
        track.cues = vec![
            // Before trim start -> dropped
            SubtitleCue {
                start: 0.5,
                end: 1.5,
                words: vec![SubtitleWord {
                    text: "Dropped".into(),
                    start: 0.5,
                    end: 1.5,
                }],
            },
            // Inside first kept range [2.0, 6.0] -> offset 1.0..2.0, divided by speed 2.0 -> 0.5..1.0
            SubtitleCue {
                start: 3.0,
                end: 4.0,
                words: vec![SubtitleWord {
                    text: "Hello,".into(),
                    start: 3.0,
                    end: 4.0,
                }],
            },
            // Inside middle cut [6.0, 8.0] -> dropped
            SubtitleCue {
                start: 6.5,
                end: 7.5,
                words: vec![SubtitleWord {
                    text: "Cut".into(),
                    start: 6.5,
                    end: 7.5,
                }],
            },
            // Inside second kept range [8.0, 12.0] -> acc=4.0 + (9.0-8.0) = 5.0..6.0, /2.0 -> 2.5..3.0
            SubtitleCue {
                start: 9.0,
                end: 10.0,
                words: vec![SubtitleWord {
                    text: "World!".into(),
                    start: 9.0,
                    end: 10.0,
                }],
            },
        ];
        let e = Edit {
            start: 2.0,
            end: 12.0,
            cut: Some([6.0, 8.0]),
            height: 0,
            max_mb: 0,
            exact: false,
            volume: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            speed: 2.0,
            text: String::new(),
            from: 0.0,
            to: 0.0,
            position: 0,
            center: None,
            caption_scale: 1.0,
            style: 0,
            overlays: Overlays::default(),
            subtitles: track,
            crop: None,
        };
        let mapped = e.remap_subtitles_for_output().unwrap();
        assert_eq!(mapped.style, 1);
        assert!(mapped.all_caps);
        assert!(mapped.hide_punctuation);
        assert_eq!(mapped.cues.len(), 2);
        // Raw punctuation & casing preserved so toggles stay reversible
        assert_eq!(mapped.cues[0].words[0].text, "Hello,");
        assert!((mapped.cues[0].words[0].start - 0.5).abs() < 1e-6);
        assert!((mapped.cues[0].words[0].end - 1.0).abs() < 1e-6);
        assert_eq!(mapped.cues[1].words[0].text, "World!");
        assert!((mapped.cues[1].words[0].start - 2.5).abs() < 1e-6);
        assert!((mapped.cues[1].words[0].end - 3.0).abs() < 1e-6);

        // Verify text & blur/color cover overlays remap identically across trim, cut, and speed.
        let overlays = DraftOverlays {
            covers: vec![
                // Before trim -> dropped
                Cover {
                    rect: [0.1, 0.1, 0.2, 0.2],
                    color: "#000000".into(),
                    blur: true,
                    from: 0.0,
                    to: 1.5,
                },
                // Spans across middle cut [6.0, 8.0] -> kept [4.0, 6.0] + [8.0, 10.0] = [2.0, 6.0] / 2.0 = [1.0, 3.0]
                Cover {
                    rect: [0.1, 0.1, 0.3, 0.3],
                    color: "#000000".into(),
                    blur: true,
                    from: 4.0,
                    to: 10.0,
                },
            ],
            texts: vec![
                // Inside middle cut -> dropped
                DraftCaption {
                    text: "Cut me".into(),
                    color: "#ffffff".into(),
                    style: 0,
                    position: 0,
                    center: None,
                    caption_scale: 1.0,
                    export_center: None,
                    export_scale: None,
                    fades: [0.0, 0.0],
                    ink: None,
                    from: 6.2,
                    to: 7.8,
                },
                // In second kept range [9.0, 11.0] -> [5.0, 7.0] / 2.0 = [2.5, 3.5]
                DraftCaption {
                    text: "Keep me".into(),
                    color: "#ffffff".into(),
                    style: 0,
                    position: 1,
                    center: Some([0.5, 0.5]),
                    caption_scale: 1.1,
                    export_center: Some([0.5, 0.5]),
                    export_scale: Some(1.1),
                    fades: [0.0, 0.0],
                    ink: None,
                    from: 9.0,
                    to: 11.0,
                },
            ],
        };
        let mapped_ov = e.remap_overlays_for_output(&overlays).unwrap();
        assert_eq!(mapped_ov.covers.len(), 1);
        assert!((mapped_ov.covers[0].from - 1.0).abs() < 1e-6);
        assert!((mapped_ov.covers[0].to - 3.0).abs() < 1e-6);
        assert_eq!(mapped_ov.texts.len(), 1);
        assert_eq!(mapped_ov.texts[0].text, "Keep me");
        assert!((mapped_ov.texts[0].from - 2.5).abs() < 1e-6);
        assert!((mapped_ov.texts[0].to - 3.5).abs() < 1e-6);
    }
}
