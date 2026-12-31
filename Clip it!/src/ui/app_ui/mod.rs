//! Pure-Rust `egui` desktop UI for Clip it!.
//! Draws the window and its pages in either look, on top of `src/core/`.

mod home;
mod library;
mod modals;
mod settings_capture;
mod settings_detection;
mod settings_games;
mod settings_general;
mod widgets;
use widgets::*;
#[cfg(test)]
mod tests;

use std::collections::HashMap;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Local;
use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind,
    Vec2,
};
use parking_lot::Mutex;

use crate::core::calibrate::{CallSample, Report, CALL_TIME};
use crate::core::clips::{self, format_when, HistoryEntry};
use crate::core::config::{
    self, audio_clips_folder, clean_phrase, hotkey_label, quality_preset, GameEntry, Settings,
    MAX_LOOKBACK_SECS,
};
use crate::core::controller::{recycle_clip_files, AppStatus, BulkRecycle, Controller};
use crate::core::engine::{loudness_meter, sound_names, SOUNDS};
use crate::core::gamepad;
use crate::core::hotkey;
use crate::core::recorder::{AudioFormat, SourceKey, SourceKind};
use crate::core::screenshot;
use crate::core::sounds::{self, SOUND_CUES};
use crate::core::updater::{UpdateState, Updater};
use crate::core::version;
use crate::core::video_recorder::{supported_video_formats, VideoCodec, VideoStatus};
use crate::core::voice::{self, CLIP_PHRASES};
use crate::core::whatsnew;
use crate::core::winutil;

use super::bridge::AppBridge;
use super::onboarding;
use super::theme::{
    self, card_frame, centered_labels, check_chip, chip_pill, col_acc, col_acc2, col_acc_dim,
    col_acc_line, col_bg, col_card, col_danger, col_hover, col_line, col_line2, col_line3,
    col_raise, col_side, col_sub_bg, col_t1, col_t2, col_t3, col_warn, col_warn_bg, combo_box,
    danger_button, ghost_button, hotkey_button, icon_square_button, mini_level_meter,
    multi_combo_box, paint_clip_thumbnail, paint_hairline, paint_icon, panel_card, primary_button,
    radius_sm, secondary_button, setting_row, snapping_slider_u32, text_button_row, tick_item,
    toggle_switch, Icon,
};
use super::toast::show_display_badges;

/// What a clip card in the new look adds around its picture, on both sides together.
const CLIP_PADDING: f32 = 14.;
const NAV_ICON_X: f32 = 24.0;
const NAV_TEXT_X: f32 = 48.0;
const NAV_TRAILING: f32 = 14.0;
const UPDATE_CHECK_FEEDBACK: Duration = Duration::from_millis(1300);

fn manual_check_visible(state: &UpdateState, started_at: Option<Instant>, now: Instant) -> bool {
    matches!(state, UpdateState::Checking { manual: true })
        || started_at.is_some_and(|start| now < start + UPDATE_CHECK_FEEDBACK)
}

fn update_spin_rotation(started_at: Instant, now: Instant) -> f32 {
    let turns = (now - started_at).as_secs_f32() / UPDATE_CHECK_FEEDBACK.as_secs_f32();
    turns * std::f32::consts::TAU * 2.0
}

fn clip_length_label(seconds: u32) -> String {
    if seconds >= 60 && seconds % 60 == 0 {
        format!("{seconds}s ({}m)", seconds / 60)
    } else {
        format!("{seconds}s")
    }
}

pub(super) fn egui_key_to_hotkey_name(key: egui::Key) -> Option<&'static str> {
    use egui::Key;
    Some(match key {
        Key::A => "a",
        Key::B => "b",
        Key::C => "c",
        Key::D => "d",
        Key::E => "e",
        Key::F => "f",
        Key::G => "g",
        Key::H => "h",
        Key::I => "i",
        Key::J => "j",
        Key::K => "k",
        Key::L => "l",
        Key::M => "m",
        Key::N => "n",
        Key::O => "o",
        Key::P => "p",
        Key::Q => "q",
        Key::R => "r",
        Key::S => "s",
        Key::T => "t",
        Key::U => "u",
        Key::V => "v",
        Key::W => "w",
        Key::X => "x",
        Key::Y => "y",
        Key::Z => "z",
        Key::Num0 => "0",
        Key::Num1 => "1",
        Key::Num2 => "2",
        Key::Num3 => "3",
        Key::Num4 => "4",
        Key::Num5 => "5",
        Key::Num6 => "6",
        Key::Num7 => "7",
        Key::Num8 => "8",
        Key::Num9 => "9",
        Key::F1 => "f1",
        Key::F2 => "f2",
        Key::F3 => "f3",
        Key::F4 => "f4",
        Key::F5 => "f5",
        Key::F6 => "f6",
        Key::F7 => "f7",
        Key::F8 => "f8",
        Key::F9 => "f9",
        Key::F10 => "f10",
        Key::F11 => "f11",
        Key::F12 => "f12",
        Key::F13 => "f13",
        Key::F14 => "f14",
        Key::F15 => "f15",
        Key::F16 => "f16",
        Key::F17 => "f17",
        Key::F18 => "f18",
        Key::F19 => "f19",
        Key::F20 => "f20",
        Key::F21 => "f21",
        Key::F22 => "f22",
        Key::F23 => "f23",
        Key::F24 => "f24",
        Key::Space => "space",
        Key::Enter => "enter",
        Key::Tab => "tab",
        Key::Backspace => "backspace",
        Key::Delete => "delete",
        Key::Insert => "insert",
        Key::Home => "home",
        Key::End => "end",
        Key::PageUp => "page up",
        Key::PageDown => "page down",
        Key::ArrowUp => "up",
        Key::ArrowDown => "down",
        Key::ArrowLeft => "left",
        Key::ArrowRight => "right",
        Key::Minus => "-",
        Key::Equals | Key::Plus => "=",
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::Backslash => "\\",
        Key::Semicolon => ";",
        Key::Quote => "'",
        Key::Comma => ",",
        Key::Period => ".",
        Key::Slash => "/",
        Key::Backtick => "`",
        _ => return None,
    })
}

fn recording_prompt_label(ctx: &egui::Context) -> String {
    let (h_ctrl, h_alt, h_shift, h_win) = hotkey::current_modifiers();
    let (e_ctrl, e_alt, e_shift) =
        ctx.input(|i| (i.modifiers.ctrl, i.modifiers.alt, i.modifiers.shift));
    let mut parts = Vec::new();
    if h_ctrl || e_ctrl {
        parts.push("Ctrl");
    }
    if h_alt || e_alt {
        parts.push("Alt");
    }
    if h_shift || e_shift {
        parts.push("Shift");
    }
    if h_win {
        parts.push("Win");
    }
    if parts.is_empty() {
        "Press keys…".to_string()
    } else {
        format!("{} + …", parts.join(" + "))
    }
}

const CHOICE_WIDTH: f32 = 236.;
fn resolution_options(height: u32) -> Vec<(&'static str, &'static str)> {
    config::VIDEO_RESOLUTIONS
        .into_iter()
        .filter(|value| {
            value
                .strip_suffix('p')
                .and_then(|v| v.parse::<u32>().ok())
                .is_none_or(|limit| limit <= height)
        })
        .map(|value| {
            let label = match value {
                "2160p" => "2160p (4K)",
                "native" => "Native",
                other => other,
            };
            (label, value)
        })
        .collect()
}

/// "bottom-center" as people write it: "Bottom center".
fn sentence(id: &str) -> String {
    let mut text = id.replace('-', " ");
    if let Some(first) = text.get_mut(..1) {
        first.make_ascii_uppercase();
    }
    text
}

fn choice<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &str,
    current: &mut T,
    options: &[(&str, T)],
) -> bool {
    let old = *current;
    let label = options
        .iter()
        .find(|(_, v)| *v == old)
        .map_or("Unavailable", |x| x.0);
    combo_box(ui, id, CHOICE_WIDTH, label, |ui| {
        for &(label, value) in options {
            ui.selectable_value(current, value, label);
        }
    });
    old != *current
}

/// Two choices: side by side in the new look, a dropdown in the standard one.
fn two_way(ui: &mut egui::Ui, id: &str, current: &mut bool, options: &[(&str, bool); 2]) -> bool {
    if !theme::fresh() {
        return choice(ui, id, current, options);
    }
    theme::switcher(
        ui,
        CHOICE_WIDTH,
        current,
        &options.map(|(label, value)| (value, label)),
    )
}

fn clip_length_control(
    ui: &mut egui::Ui,
    seconds: &mut u32,
    range: std::ops::RangeInclusive<u32>,
    step: u32,
) -> bool {
    let back = *range.end() > 60;
    let old = *seconds;
    let presets: &[u32] = if back {
        &[5, 10, 15, 30, 45, 60, 90, 120, 180, 240, 300, 360]
    } else {
        &[0, 5, 10, 15, 20, 30, 45, 60]
    };
    let name = |v: u32| {
        if v == 0 {
            "Off".to_owned()
        } else if back {
            clip_length_label(v)
        } else {
            format!("{v}s")
        }
    };
    let id = ui.id().with(("custom_seconds", back));
    let mut custom =
        ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false) || !presets.contains(&old);
    let label = if custom {
        "Custom".to_owned()
    } else {
        name(old)
    };
    combo_box(
        ui,
        ("length", back),
        if custom { 112. } else { CHOICE_WIDTH },
        &label,
        |ui| {
            for &v in presets {
                if ui.selectable_label(!custom && v == old, name(v)).clicked() {
                    *seconds = v;
                    custom = false;
                }
            }
            if ui.selectable_label(custom, "Custom...").clicked() {
                custom = true;
            }
        },
    );
    ui.data_mut(|d| d.insert_temp(id, custom));
    if custom {
        ui.add_sized(
            [76., 30.],
            egui::DragValue::new(seconds)
                .range(range.clone())
                .suffix("s")
                .update_while_editing(false),
        )
        .on_hover_text("Type seconds or drag to adjust.");
        if ui.available_width() > 260. {
            ui.spacing_mut().slider_width = 132.;
            snapping_slider_u32(ui, seconds, range, step);
        }
    }
    old != *seconds
}

fn relative_size_badge(target: f64, current: f64) -> String {
    if (target - current).abs() < 1e-6 {
        return String::new();
    }
    let ratio = target / current;
    if ratio >= 1.95 {
        return format!("~{}\u{00d7} bigger", ratio.round() as u32);
    }
    let pct = (((ratio - 1.0).abs() * 20.0).round() as u32 * 5).clamp(5, 95);
    let direction = if ratio < 1.0 { "smaller" } else { "bigger" };
    format!("~{pct}% {direction}")
}

fn recording_choices<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    title: &str,
    separator: bool,
    current: &mut T,
    options: &[(T, &str, &str)],
    weight: fn(T) -> f64,
    size_hint: Option<&str>,
) -> bool {
    let selected = *current;
    let subtitle = options
        .iter()
        .find(|opt| opt.0 == selected)
        .map(|opt| opt.2);
    setting_row(ui, title, subtitle, false, separator, |ui| {
        let label = options
            .iter()
            .find(|x| x.0 == selected)
            .map_or("Unavailable", |x| x.1);
        combo_box(ui, title, CHOICE_WIDTH, label, |ui| {
            for &(value, name, description) in options {
                let note = relative_size_badge(weight(value), weight(selected));
                let hit = ui.selectable_value(current, value, name);
                if !note.is_empty() {
                    ui.painter().text(
                        hit.rect.right_center() - Vec2::new(9., 0.),
                        Align2::RIGHT_CENTER,
                        note,
                        FontId::proportional(12.),
                        col_t3(),
                    );
                }
                hit.on_hover_ui(|ui| {
                    ui.label(description);
                    if let Some(hint) = size_hint {
                        ui.label(hint);
                    }
                });
            }
        });
    });
    *current != selected
}

fn video_format_weight(codec: VideoCodec) -> f64 {
    match codec {
        VideoCodec::H264 => 1.00,
        VideoCodec::Hevc => 0.65,
        VideoCodec::Av1 => 0.55,
    }
}

fn setup_quality_options(current: u32) -> &'static [(&'static str, u32)] {
    // Keep an existing Max setting visible when reopening the guide.
    const LEVELS: &[(&str, u32)] = &[("Low", 2), ("Medium", 8), ("High", 15), ("Max", 25)];
    if current == 25 {
        LEVELS
    } else {
        &LEVELS[..3]
    }
}

fn video_quality_weight(preset_mbps: u32) -> f64 {
    // Include ~0.2 Mbps AAC audio so relative comparisons stay accurate even at Low quality.
    preset_mbps as f64 + 0.2
}

// Rounded relative sizes from a mix of five UI, illustration and video-frame captures.
fn screenshot_quality_weight(preset: u32) -> f64 {
    match preset {
        2 => 0.6,
        15 => 1.45,
        25 => 2.2,
        _ => 1.,
    }
}

fn audio_format_weight(fmt: AudioFormat) -> f64 {
    match fmt {
        AudioFormat::M4a => 160.0,
        AudioFormat::Flac => 850.0,
        AudioFormat::Wav => 1536.0,
    }
}

fn paint_cleanup_warning(p: &egui::Painter, rect: Rect, seconds: i64) -> Rect {
    let label = match seconds {
        ..=0 => "Cleanup due".to_owned(),
        1..=3599 => "Deletes in <1h".to_owned(),
        3600..=86399 => format!("Deletes in {}h", (seconds + 3599) / 3600),
        86400 => "Deletes in 1 day".to_owned(),
        _ => format!(
            "Deletes in {} days",
            (seconds + clips::DAY - 1) / clips::DAY
        ),
    };
    let galley = p.layout_no_wrap(label, FontId::proportional(12.0), col_warn());
    let badge = Rect::from_min_size(
        rect.min + Vec2::splat(8.0),
        Vec2::new(galley.size().x + 33.0, 23.0),
    );
    p.rect_filled(badge, 5, col_warn_bg());
    p.rect_stroke(
        badge,
        5,
        Stroke::new(1.0_f32, col_warn().gamma_multiply(0.55)),
        StrokeKind::Inside,
    );
    let center = badge.left_center() + Vec2::new(13.0, 0.0);
    p.circle_stroke(center, 6.0, Stroke::new(1.2_f32, col_warn()));
    p.line_segment(
        [center - Vec2::new(0.0, 3.4), center + Vec2::new(0.0, 0.8)],
        Stroke::new(1.4_f32, col_warn()),
    );
    p.circle_filled(center + Vec2::new(0.0, 2.9), 0.85, col_warn());
    p.galley(
        badge.left_center() + Vec2::new(25.0, -galley.size().y / 2.0),
        galley,
        col_warn(),
    );
    badge
}

/// Part of the Quality page: a card in the new look, a plain heading in the standard one.
fn quality_section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    if theme::fresh() {
        panel_card(ui, title, None, |_| {}, body);
    } else {
        ui.label(RichText::new(title).strong().size(15.));
        body(ui);
    }
}

/// How tall a page's title row is.
fn header_height() -> f32 {
    theme::look(58., 46.)
}

/// The card behind a clip's picture and name.
fn clip_card(selected: bool) -> egui::Frame {
    let (margin, idle) = theme::look((6, col_line()), (4, col_bg()));
    let frame = card_frame()
        .inner_margin(egui::Margin::same(margin))
        .stroke(Stroke::new(
            1.0_f32,
            if selected { col_acc() } else { idle },
        ));
    if theme::fresh() {
        frame
    } else {
        frame.fill(col_bg())
    }
}

fn library_columns(width: f32, maximized: bool) -> usize {
    if width >= 1180.0 || (maximized && width >= 960.0) {
        3
    } else if width >= 596.0 {
        2
    } else {
        1
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(debug_assertions, derive(serde::Serialize, serde::Deserialize))]
enum NavPage {
    Home,
    Library,
    Capture,
    Video,
    Audio,
    Storage,
    Voice,
    Detection,
    Settings(SettingsTab),
    WhatsNew,
}
impl NavPage {
    fn is_setting(self) -> bool {
        !matches!(self, Self::Home | Self::Library) && !(version::PREVIEW && self == Self::WhatsNew)
    }
}

struct Preference {
    page: NavPage,
    group: &'static str,
    title: &'static str,
    note: &'static str,
    icon: Icon,
    keywords: &'static str,
}
impl Preference {
    fn matches(&self, query: &str) -> bool {
        let index = format!("{} {} {}", self.group, self.title, self.keywords).to_lowercase();
        query
            .split_whitespace()
            .all(|word| index.contains(&word.to_lowercase()))
    }
}

const PREFERENCES: &[Preference] = &[
    Preference{page:NavPage::Capture,group:"Capture",title:"Recording",note:"What gets saved, and how long each clip is.",icon:Icon::Record,keywords:"video mode audio only wav m4a flac length duration before after lookback long buffer drive disk ssd memory ram gpu skip unchanged frames idle desktop"},
    Preference{page:NavPage::Video,group:"Capture",title:"Quality",note:"How sharp clips and screenshots look.",icon:Icon::Quality,keywords:"video quality screenshot screen shot low medium high max display screen monitor resolution 360p 480p 720p 1080p 1440p 2160p 4k native fps frame rate format bitrate codec av1 hevc h264 mouse cursor"},
    Preference{page:NavPage::Audio,group:"Capture",title:"Audio",note:"Which sounds end up in your clips.",icon:Icon::Audio,keywords:"voice microphone speakers sound output input devices volume mic level headset headphones refresh"},
    Preference{page:NavPage::Storage,group:"Capture",title:"Storage",note:"Where clips live, and when old ones go.",icon:Icon::Folder,keywords:"screenshot screen shot copy clipboard paste library clips folder path location files disk space auto-delete cleanup recycle bin retention days copy videos automatically"},
    Preference{page:NavPage::Detection,group:"Clipping",title:"Detection",note:"The sounds that make a clip for you.",icon:Icon::Detection,keywords:"trigger sounds laughter sensitivity threshold timing sources cooldown calibration profiles auto-save automatic wait delay"},
    Preference{page:NavPage::Voice,group:"Clipping",title:"Voice commands",note:"Clip things just by saying so.",icon:Icon::Microphone,keywords:"speech phrases cancel clip offline screenshot screen shot picture png jpeg"},
    Preference{page:NavPage::Settings(SettingsTab::Games),group:"Clipping",title:"Games",note:"Let each game have its own sound settings.",icon:Icon::Games,keywords:"apps profiles game only monitor active ignore"},
    Preference{page:NavPage::Settings(SettingsTab::Shortcuts),group:"App",title:"Shortcuts",note:"Save the moment without leaving your game.",icon:Icon::Shortcuts,keywords:"screenshot screen shot video editor undo redo keys hotkey keyboard controller gamepad save pause"},
    Preference{page:NavPage::Settings(SettingsTab::Notifications),group:"App",title:"Notifications",note:"The popup you see when a clip is ready.",icon:Icon::Notification,keywords:"screenshot screen shot popup position size small medium large display monitor sound cues volume test exclude clips hide popups in games quiet fullscreen no popup blocked blocking protected netflix prevents recording"},
    Preference{page:NavPage::Settings(SettingsTab::General),group:"App",title:"General",note:"Looks, startup and updates.",icon:Icon::Gear,keywords:"theme dark light appearance tray icon status colors timer recording delete clips confirmation favorites startup start windows light tray startup minimized memory ram updates diagnostics logs setup version changelog release privacy policy data"},
    Preference{page:NavPage::Settings(SettingsTab::Labs),group:"App",title:"Labs",note:"Early experimental features. Some may not work right, change or go away.",icon:Icon::Labs,keywords:"subtitles captions transcript speech model parakeet delete remove voice recognition commands silence sleep always awake listening cpu accuracy mic microphone exclude mute audio clips light lite model memory ram"},
];
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(debug_assertions, derive(serde::Serialize, serde::Deserialize))]
enum SettingsTab {
    Shortcuts,
    Notifications,
    Games,
    General,
    Labs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HistoryGameFilter {
    All,
    Game(String),
    NoGame,
}

impl HistoryGameFilter {
    fn matches(&self, entry: &HistoryEntry) -> bool {
        match self {
            Self::All => true,
            Self::Game(game) => entry.game.trim() == game,
            Self::NoGame => entry.game.trim().is_empty(),
        }
    }

    fn label(&self) -> &str {
        match self {
            Self::All => "All apps",
            Self::Game(name) => name,
            Self::NoGame => "Desktop",
        }
    }

    fn from_setting(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            None => Self::All,
            Some("") => Self::NoGame,
            Some(name) => Self::Game(name.to_owned()),
        }
    }

    fn to_setting(&self) -> Option<String> {
        match self {
            Self::All => None,
            Self::NoGame => Some(String::new()),
            Self::Game(name) => Some(name.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PhraseEditor {
    Clips,
    Screenshots,
}

enum SubLabMsg {
    Progress { message: String, fraction: f32 },
    Done,
    Failed { cancelled: bool, error: String },
}

enum SubtitlesLabModal {
    Confirm,
    Downloading {
        message: String,
        fraction: f32,
        cancel: Arc<std::sync::atomic::AtomicBool>,
        rx: crossbeam_channel::Receiver<SubLabMsg>,
    },
    Error(String),
    ConfirmDelete {
        size_mb: u64,
    },
    DeleteError(String),
}

impl PhraseEditor {
    fn lists_mut(self, s: &mut Settings) -> (&mut Vec<String>, &mut Vec<String>) {
        match self {
            Self::Clips => (&mut s.custom_clip_phrases, &mut s.phrases_off),
            Self::Screenshots => (
                &mut s.custom_screenshot_phrases,
                &mut s.screenshot_phrases_off,
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LibrarySort {
    Newest,
    Largest,
    Smallest,
}

impl LibrarySort {
    fn label(self) -> &'static str {
        match self {
            Self::Newest => "Newest",
            Self::Largest => "Largest",
            Self::Smallest => "Smallest",
        }
    }

    fn from_setting(value: &str) -> Self {
        match value {
            "largest" => Self::Largest,
            "smallest" => Self::Smallest,
            _ => Self::Newest,
        }
    }

    fn to_setting(self) -> &'static str {
        match self {
            Self::Newest => "newest",
            Self::Largest => "largest",
            Self::Smallest => "smallest",
        }
    }
}

fn library_game_popup_height(choice_count: usize) -> f32 {
    ((choice_count as f32 * 32.0) + 12.0).clamp(176.0, 440.0)
}

fn format_library_size(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1_000_000_000.0)
    } else if bytes < 1_000 {
        format!("{bytes} B")
    } else if bytes < 1_000_000 {
        format!("{:.0} KB", bytes as f64 / 1_000.0)
    } else {
        format!("{:.1} MB", bytes as f64 / 1_000_000.0)
    }
}

fn format_storage_summary(summary: clips::StorageSummary) -> String {
    let used = format_library_size(summary.used_bytes);
    match summary.free_bytes {
        Some(free) => format!("{used} used \u{00b7} {} free", format_library_size(free)),
        None => format!("{used} used"),
    }
}

fn call_summary_short(moments: usize) -> String {
    if moments == 1 {
        "1 match".into()
    } else {
        format!("{moments} matches")
    }
}

fn call_summary(moments: usize) -> String {
    match moments {
        0 => "No matches".into(),
        1..=4 => call_summary_short(moments),
        _ => format!(
            "{moments} matches · about every {} s",
            (CALL_TIME.as_secs_f64() / moments as f64).round()
        ),
    }
}

fn finishing_progress_label(progress: (usize, u32)) -> String {
    let (count, secs) = progress;
    if count <= 1 {
        format!("Finishing clip \u{00b7} {secs}s remaining")
    } else {
        format!("Finishing {count} clips \u{00b7} {secs}s remaining")
    }
}

/// The write rate depends only on the chosen quality, so say what it is on this PC.
fn long_buffer_note(settings: &Settings) -> String {
    let now = if settings.audio_clip_length <= 60 {
        " You keep 1 minute or less, so it isn't needed right now."
    } else {
        ""
    };
    format!("Uses much less RAM when you keep more than 1 minute. Older footage waits in a temporary file that's deleted when you pause or quit. Using an SSD is best.{now}")
}

fn copy_clip_file(file: &str) -> &'static str {
    let Ok(path) = std::path::absolute(file) else {
        return "Couldn't find the clip.";
    };
    if !path.is_file() {
        return "Couldn't find the clip.";
    }
    match screenshot::copy_file(&path) {
        Ok(()) => "Clip copied to clipboard.",
        Err(_) => "Couldn't copy the clip. Try again.",
    }
}

fn clip_menu_row(ui: &mut egui::Ui, label: &str, destructive: bool) -> bool {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 31.), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 6, col_hover());
    }
    ui.painter().text(
        rect.left_center() + Vec2::new(11., 0.),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(13.),
        if destructive { col_danger() } else { col_t1() },
    );
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn clip_action_target(ui: &mut egui::Ui) -> (Rect, egui::Response) {
    let (rect, hit) = ui.allocate_exact_size(Vec2::splat(32.), Sense::click());
    if hit.hovered() || hit.has_focus() {
        ui.painter().rect_filled(rect, 7, col_hover());
    }
    (rect, hit.on_hover_cursor(egui::CursorIcon::PointingHand))
}

fn favorite_button(ui: &mut egui::Ui, favorite: bool) -> bool {
    let label = if favorite {
        "Remove from favorites"
    } else {
        "Add to favorites"
    };
    let (rect, hit) = clip_action_target(ui);
    hit.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, favorite, label)
    });
    let color = if favorite || hit.hovered() {
        col_acc()
    } else {
        col_t3()
    };
    let c = rect.center();
    // Mirror a cubic curve for a rounded lobe and a clean, short point.
    let points = (0..48)
        .map(|i| {
            let (sign, u) = if i < 24 {
                (1., i as f32 / 24.)
            } else {
                (-1., (48 - i) as f32 / 24.)
            };
            let v = 1. - u;
            c + Vec2::new(
                sign * (3. * v * v * u * 6. + 3. * v * u * u * 13.),
                -3.5 * v * v * v - 3. * v * v * u * 11. - 3. * v * u * u + 7. * u * u * u,
            )
        })
        .collect::<Vec<_>>();
    if favorite {
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(c, color);
        for (i, point) in points.iter().enumerate() {
            mesh.colored_vertex(*point, color);
            mesh.add_triangle(0, i as u32 + 1, (i as u32 + 1) % 48 + 1);
        }
        ui.painter().add(mesh);
    }
    ui.painter().add(egui::Shape::closed_line(
        points,
        Stroke::new(1.5_f32, color),
    ));
    hit.on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(label)
        .clicked()
}

/// New pages rise into place. Returns how far along that is, from 0 to 1.
fn page_arrival(ctx: &egui::Context, page: NavPage) -> f32 {
    const TIME: f64 = 0.28;
    let id = egui::Id::new("page_arrival");
    let now = ctx.input(|i| i.time);
    let since = match ctx.data(|d| d.get_temp::<(NavPage, f64)>(id)) {
        Some((shown, since)) if shown == page => since,
        before => {
            let since = if before.is_some() && winutil::animations_enabled() {
                now
            } else {
                now - TIME
            };
            ctx.data_mut(|d| d.insert_temp(id, (page, since)));
            since
        }
    };
    let left = 1. - ((now - since) / TIME).clamp(0., 1.) as f32;
    if left > 0. {
        ctx.request_repaint();
    }
    1. - left.powi(3)
}

/// What Home offers right now. Each look draws these in its own order and style.
#[derive(Debug, Default, PartialEq)]
struct HomeActions {
    resume: bool,
    pause: bool,
    /// Shown when set, and clickable when true.
    save: Option<bool>,
    stop: Option<bool>,
    record: Option<&'static str>,
}

impl HomeActions {
    /// `save` is whether a clip could be saved, if saving applies at all.
    /// `record` is whether a manual recording would capture the desktop, if one can start.
    fn new(
        running: bool,
        recording: Option<&str>,
        save: Option<bool>,
        record: Option<bool>,
    ) -> Self {
        if let Some(state) = recording {
            return Self {
                save,
                stop: Some(state != "Saving\u{2026}"),
                ..Self::default()
            };
        }
        let desktop = record.map(|desktop| {
            if desktop || !running {
                "Record desktop"
            } else {
                "Record"
            }
        });
        if running {
            Self {
                pause: true,
                save,
                record: desktop,
                ..Self::default()
            }
        } else {
            Self {
                resume: true,
                record: desktop,
                ..Self::default()
            }
        }
    }
}

fn home_action(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let p = ui.painter().clone();
    let (rect, hit) = ui.allocate_exact_size(Vec2::new(144., 42.), Sense::click());
    hit.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label));
    let down = hit.is_pointer_button_down_on();
    let r = rect.translate(Vec2::new(0., if down { 1. } else { 0. }));
    p.rect_filled(
        r,
        10,
        if down {
            col_acc()
        } else if hit.hovered() {
            theme::tone(
                Color32::from_rgb(255, 205, 173),
                Color32::from_rgb(145, 56, 22),
            )
        } else {
            col_acc2()
        },
    );
    if hit.has_focus() {
        theme::focus_ring(&p, r, 10);
    }
    p.text(
        r.center(),
        Align2::CENTER_CENTER,
        label,
        theme::sidebar_font(ui.ctx(), 15.),
        col_bg(),
    );
    hit.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn save_disabled_reason(status: AppStatus) -> &'static str {
    match status {
        AppStatus::Paused => "Resume detection to start buffering.",
        AppStatus::Waiting => "Waiting for a game before buffering.",
        AppStatus::Blocked => "Paused while an open app prevents screen recording.",
        AppStatus::Listening => "Waiting for buffered footage.",
    }
}

fn sort_library_entries(
    entries: &mut [usize],
    history: &[HistoryEntry],
    sort: LibrarySort,
    sizes: &FileSizes,
) {
    entries.sort_by(|&i, &j| {
        let (a, b) = (&history[i], &history[j]);
        let newest_first = || {
            b.time
                .cmp(&a.time)
                .then_with(|| b.runtime_id.cmp(&a.runtime_id))
        };
        match sort {
            LibrarySort::Newest => newest_first(),
            LibrarySort::Largest | LibrarySort::Smallest => {
                let a_size = sizes
                    .get(&a.file)
                    .copied()
                    .flatten()
                    .map(|(bytes, _)| bytes);
                let b_size = sizes
                    .get(&b.file)
                    .copied()
                    .flatten()
                    .map(|(bytes, _)| bytes);
                let size_order = match (a_size, b_size) {
                    (Some(a_size), Some(b_size)) => match sort {
                        LibrarySort::Largest => b_size.cmp(&a_size),
                        LibrarySort::Smallest => a_size.cmp(&b_size),
                        LibrarySort::Newest => unreachable!(),
                    },
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                };
                size_order.then_with(newest_first)
            }
        }
    });
}

#[derive(Default)]
struct LibrarySearch {
    query: String,
    day: Option<chrono::NaiveDate>,
    // Runtime IDs are unique for the session. Only the title can change in place.
    index: HashMap<u64, (String, String)>,
}

impl LibrarySearch {
    fn filter(
        &mut self,
        entries: &mut Vec<usize>,
        history: &[HistoryEntry],
        today: chrono::NaiveDate,
    ) {
        if self.query.trim().is_empty() {
            self.index.clear();
            return;
        }
        if self.day != Some(today) || self.index.len() > entries.len() + 32 {
            self.index.clear();
            self.day = Some(today);
        }
        let query = self.query.to_lowercase();
        let words: Vec<_> = query.split_whitespace().collect();
        entries.retain(|&i| {
            let entry = &history[i];
            let make = || (entry.title.clone(), entry.search_text(today));
            let item = self.index.entry(entry.runtime_id).or_insert_with(make);
            if item.0 != entry.title {
                *item = make();
            }
            words.iter().all(|word| item.1.contains(word))
        });
    }

    fn field(&mut self, ui: &mut egui::Ui, width: f32, shortcuts: bool) {
        let id = ui.make_persistent_id("library_search");
        let focus =
            shortcuts && ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F));
        if focus {
            ui.memory_mut(|m| m.request_focus(id));
        }
        let focused = ui.memory(|m| m.has_focus(id));
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::hover());
        if focus {
            ui.scroll_to_rect(rect, Some(egui::Align::Center));
        }
        let painter = ui.painter();
        painter.rect_filled(rect, radius_sm(), col_card());
        painter.rect_stroke(
            rect,
            radius_sm(),
            Stroke::new(1.0_f32, if focused { col_acc() } else { col_line2() }),
            StrokeKind::Inside,
        );
        let center = rect.left_center() + Vec2::new(15.0, -1.0);
        let line = Stroke::new(1.5_f32, col_t2());
        painter.circle_stroke(center, 5.0, line);
        painter.line_segment([center + Vec2::splat(3.5), center + Vec2::splat(7.0)], line);
        let inner = rect.shrink2(Vec2::new(29.0, 2.0));
        let mut input = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let response = input
            .add(
                egui::TextEdit::singleline(&mut self.query)
                    .id(id)
                    .frame(false)
                    .desired_width(inner.width())
                    .char_limit(160)
                    .vertical_align(egui::Align::Center)
                    .hint_text(RichText::new("Search title, app or date").color(col_t2())),
            )
            .on_hover_text("Search clips (Ctrl+F)");
        // egui releases keyboard focus before dispatching Escape to a text field.
        if shortcuts
            && (focused || response.lost_focus())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.query.clear();
        }
        if !self.query.is_empty() {
            let c = rect.right_center() - Vec2::new(15.0, 0.0);
            let clear = ui
                .interact(
                    Rect::from_center_size(c, Vec2::splat(24.0)),
                    id.with("clear"),
                    Sense::click(),
                )
                .on_hover_text("Clear search (Esc)");
            if clear.hovered() {
                ui.painter().circle_filled(c, 10.0, col_hover());
            }
            for v in [Vec2::new(4.0, 4.0), Vec2::new(4.0, -4.0)] {
                ui.painter().line_segment([c - v, c + v], line);
            }
            if clear.clicked() {
                self.query.clear();
                ui.memory_mut(|m| m.request_focus(id));
            }
        }
    }
}

fn game_choices(entries: &[&HistoryEntry]) -> Vec<(HistoryGameFilter, usize)> {
    let mut counts = HashMap::new();
    for entry in entries {
        *counts.entry(entry.game.trim()).or_insert(0usize) += 1;
    }
    let mut games: Vec<_> = counts
        .into_iter()
        .map(|(name, count)| {
            let game = if name.is_empty() {
                HistoryGameFilter::NoGame
            } else {
                HistoryGameFilter::Game(name.to_owned())
            };
            (game, count)
        })
        .collect();
    games.sort_by_cached_key(|(game, count)| {
        (std::cmp::Reverse(*count), game.label().to_lowercase())
    });
    games.insert(0, (HistoryGameFilter::All, entries.len()));
    games
}

fn meter_hint(status: AppStatus) -> Option<&'static str> {
    match status {
        AppStatus::Paused => Some("Resume recording to check audio levels."),
        AppStatus::Waiting => Some("Levels appear when a game is in front."),
        AppStatus::Blocked => {
            Some("Clipping is paused while an open app prevents screen recording.")
        }
        AppStatus::Listening => None,
    }
}

fn output_choices(connected: &[String], selected: &[String]) -> Vec<String> {
    let mut names = connected.to_vec();
    for device in selected {
        if !names.contains(device) {
            names.push(device.clone());
        }
    }
    names
}

fn connected_outputs(selected: &[String], connected: &[String]) -> usize {
    selected
        .iter()
        .filter(|name| connected.contains(name))
        .count()
}

fn voice_summary(settings: &Settings, available: bool) -> &'static str {
    let save = voice::screenshot_enabled(settings)
        || (settings.hype_phrases && !voice::wanted_phrases(settings).is_empty());
    match (save, settings.voice_cancel) {
        (false, false) if settings.hype_phrases => "Off · No phrases selected",
        (false, false) => "Off",
        _ if !settings.listen_mic => "Unavailable · Microphone off",
        _ if !available => "Unavailable · Speech model missing",
        (true, true) => "Save and cancel by voice",
        (true, false) => "Save by voice",
        (false, true) => "Cancel by voice",
    }
}

fn voice_needs_mic(settings: &Settings) -> bool {
    !settings.listen_mic
        && (settings.voice_cancel
            || voice::screenshot_enabled(settings)
            || (settings.hype_phrases && !voice::wanted_phrases(settings).is_empty()))
}

fn profile_label(key: Option<&str>) -> &str {
    match key {
        None => "Default",
        Some("") => "Desktop",
        Some(name) => name,
    }
}

struct SetupModal {
    step: u8,
    furthest: u8,
    editing: bool,
    first_run: bool,
    scene: onboarding::Scene,
}

impl SetupModal {
    fn new(first_run: bool) -> Self {
        Self {
            step: 0,
            furthest: 0,
            editing: false,
            first_run,
            scene: onboarding::Scene::new(),
        }
    }
}

fn setup_total_clip_duration(before: u32, after: u32) -> u32 {
    before.saturating_add(after)
}

const SETUP_DEVICE_WIDTH: f32 = 240.;

/// The headline, explanation and Scout's mood for each page of the guide.
fn setup_words(
    step: u8,
    settings: &Settings,
    t: f32,
) -> ((String, String), &'static str, onboarding::Mood) {
    use onboarding::Mood;
    let words = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    match step {
        0 => {
            let secs = settings.audio_clip_length;
            let length = match secs {
                60 => "minute.".to_owned(),
                s if s > 60 && s % 60 == 0 => format!("{} minutes.", s / 60),
                s => format!("{s} seconds."),
            };
            (
                words("Save the last", &length),
                "Clip it! is always ready, so you never miss the good part.",
                Mood::Calm,
            )
        }
        1 => (
            words("Hear it", "all."),
            "Your mic, your game and your friends in voice chat.",
            Mood::Calm,
        ),
        2 => {
            let on = SOUNDS
                .iter()
                .filter(|s| {
                    settings.defaults.sound_detection_enabled
                        && settings.defaults.triggers.iter().any(|k| k == s.key)
                })
                .collect::<Vec<_>>();
            let Some(sound) = on.get((t / 1.9) as usize % on.len().max(1)) else {
                return (
                    words("Auto-clip", "is off."),
                    "Pick a sound to clip moments automatically.",
                    Mood::Calm,
                );
            };
            let (word, mood) = match sound.key {
                "laughter" => ("laughs.", Mood::Happy),
                "cheering" => ("cheers.", Mood::Happy),
                "shouting" => ("shouts.", Mood::Wide),
                "screaming" => ("screams.", Mood::Wide),
                _ => ("gasps.", Mood::Wide),
            };
            (
                words("Auto-clip", word),
                "Pick the sounds that should save a clip.",
                mood,
            )
        }
        3 => (
            words("Just say", "“clip that.”"),
            "Save a clip without touching your keyboard.",
            Mood::Calm,
        ),
        4 => (
            words("Clip it", "your way."),
            "Choose when to ask first and when to listen.",
            Mood::Calm,
        ),
        _ => (
            words("You’re", "all set."),
            "Here’s a quick recap. You can change any of this later.",
            Mood::Happy,
        ),
    }
}

fn setup_choice_card(
    ui: &mut egui::Ui,
    width: f32,
    title: &str,
    subtitle: &str,
    selected: bool,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 64.0), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, title)
    });
    let lit = ui.ctx().animate_bool(response.id, selected);
    onboarding::card_back(ui, rect, lit, response.hovered() || response.has_focus());
    let painter = ui.painter();
    let left = rect.left() + 14.0;
    painter.text(
        Pos2::new(left, rect.center().y - 10.0),
        Align2::LEFT_CENTER,
        title,
        onboarding::font(ui.ctx(), 14.0, true),
        col_t1(),
    );
    painter.text(
        Pos2::new(left, rect.center().y + 11.0),
        Align2::LEFT_CENTER,
        subtitle,
        FontId::proportional(12.0),
        col_t2(),
    );
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

// Keep missing paths in history so a move back restores the original entry.
// File checks run off the UI thread, including for clips outside the viewport.
type FileSizes = HashMap<String, Option<(u64, Option<std::time::SystemTime>)>>;

struct LibraryFiles {
    sizes: FileSizes,
    revision: u64,
    requests: crossbeam_channel::Sender<Vec<String>>,
    results: crossbeam_channel::Receiver<FileSizes>,
    pending: bool,
    last_check: Option<Instant>,
    checked_revision: Option<u64>,
    pending_full: bool,
    focused: bool,
}

impl Default for LibraryFiles {
    fn default() -> Self {
        let (requests, paths) = crossbeam_channel::bounded::<Vec<String>>(1);
        let (sender, results) = crossbeam_channel::bounded(1);
        std::thread::spawn(move || {
            while let Ok(batch) = paths.recv() {
                let sizes = batch
                    .into_iter()
                    .map(|path| {
                        let size = std::fs::metadata(&path)
                            .ok()
                            .filter(|m| m.is_file())
                            .map(|m| (m.len(), m.modified().ok()));
                        (path, size)
                    })
                    .collect::<FileSizes>();
                if sender.send(sizes).is_err() {
                    break;
                }
            }
        });
        Self {
            sizes: HashMap::new(),
            revision: 0,
            requests,
            results,
            pending: false,
            last_check: None,
            checked_revision: None,
            pending_full: false,
            focused: false,
        }
    }
}

impl LibraryFiles {
    fn refresh(
        &mut self,
        history: &[HistoryEntry],
        revision: u64,
        showing_clips: bool,
        focused: bool,
    ) -> Vec<String> {
        // Catch external moves on return without rescanning on rapid focus changes.
        if focused
            && !self.focused
            && self
                .last_check
                .is_some_and(|at| at.elapsed() >= Duration::from_secs(2))
        {
            self.last_check = None;
        }
        self.focused = focused;
        let mut changed = Vec::new();
        if let Ok(next) = self.results.try_recv() {
            let mut new_path = false;
            for (path, size) in &next {
                match self.sizes.get(path) {
                    None => new_path = true,
                    Some(old) if old != size => changed.push(path.clone()),
                    _ => {}
                }
            }
            if new_path
                || !changed.is_empty()
                || (self.pending_full && self.sizes.len() != next.len())
            {
                self.revision = self.revision.wrapping_add(1);
            }
            if self.pending_full {
                self.sizes = next;
            } else {
                self.sizes.extend(next);
            }
            self.pending = false;
        }
        if self.pending || !showing_clips {
            return changed;
        }
        let full = self
            .last_check
            .is_none_or(|at| at.elapsed() >= Duration::from_secs(30));
        if full || self.checked_revision != Some(revision) {
            let paths = history
                .iter()
                .filter(|e| e.is_kept() && !e.file.is_empty())
                .filter(|e| full || !self.sizes.contains_key(&e.file))
                .map(|e| e.file.clone())
                .collect::<Vec<_>>();
            if paths.is_empty() {
                if full && !self.sizes.is_empty() {
                    self.revision = self.revision.wrapping_add(1);
                    self.sizes.clear();
                }
            } else {
                if self.requests.try_send(paths).is_err() {
                    return changed;
                }
                self.pending = true;
                self.pending_full = full;
            }
            self.checked_revision = Some(revision);
            if full {
                self.last_check = Some(Instant::now());
            }
        }
        changed
    }

    fn visible(&self, entry: &HistoryEntry) -> bool {
        entry.is_kept()
            && ((entry.file.is_empty() && entry.status == "bookmarked")
                || self.sizes.get(&entry.file).is_some_and(Option::is_some))
    }
}

// Indices refer to the current history snapshot. Replace them together whenever
// the snapshot, file availability/size, or preview visibility changes.
#[derive(Default)]
struct LibraryCache {
    revisions: Option<(u64, u64)>,
    hidden: std::collections::HashSet<u64>,
    visible: Arc<Vec<usize>>,
    results: Option<LibraryResults>,
}

#[derive(Clone, PartialEq, Eq)]
struct LibraryFilters {
    favorites: bool,
    edited: bool,
    screenshots: bool,
    game: HistoryGameFilter,
    sort: LibrarySort,
}

struct LibraryResults {
    query: String,
    today: chrono::NaiveDate,
    filters: LibraryFilters,
    choices: Vec<(HistoryGameFilter, usize)>,
    rows: Arc<Vec<usize>>,
}

impl LibraryCache {
    fn refresh_visible(
        &mut self,
        history: &[HistoryEntry],
        revision: u64,
        files: &LibraryFiles,
        hidden: &std::collections::HashSet<u64>,
    ) -> Arc<Vec<usize>> {
        let revisions = (revision, files.revision);
        if self.revisions != Some(revisions) || &self.hidden != hidden {
            self.visible = Arc::new(
                history
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| files.visible(e) && !hidden.contains(&e.runtime_id))
                    .map(|(i, _)| i)
                    .collect(),
            );
            self.revisions = Some(revisions);
            self.hidden.clone_from(hidden);
            self.results = None;
        }
        Arc::clone(&self.visible)
    }

    fn results(
        &mut self,
        history: &[HistoryEntry],
        sizes: &FileSizes,
        search: &mut LibrarySearch,
        today: chrono::NaiveDate,
        filters: &mut LibraryFilters,
    ) -> &LibraryResults {
        if self
            .results
            .as_ref()
            .is_none_or(|r| r.query != search.query || r.today != today || r.filters != *filters)
        {
            if !self.visible.is_empty()
                && !self
                    .visible
                    .iter()
                    .any(|&i| filters.game.matches(&history[i]))
            {
                filters.game = HistoryGameFilter::All;
            }
            let mut rows: Vec<_> = self.visible.iter().rev().copied().collect();
            search.filter(&mut rows, history, today);
            rows.retain(|&i| {
                (!filters.favorites || history[i].favorite)
                    && (!filters.edited || history[i].is_edited())
                    && (!filters.screenshots || history[i].is_screenshot())
            });
            // Counts include other games so switching filters stays possible.
            let choices = game_choices(&rows.iter().map(|&i| &history[i]).collect::<Vec<_>>());
            rows.retain(|&i| filters.game.matches(&history[i]));
            sort_library_entries(&mut rows, history, filters.sort, sizes);
            self.results = Some(LibraryResults {
                query: search.query.clone(),
                today,
                filters: filters.clone(),
                choices,
                rows: Arc::new(rows),
            });
        }
        self.results.as_ref().unwrap()
    }
}

fn fps_label(fps: u32) -> &'static str {
    match fps {
        30 => "30 fps",
        60 => "60 fps",
        120 => "120 fps",
        240 => "240 fps",
        _ => "360 fps",
    }
}

/// Selected rate, the options this display supports, and a hint. Rates above the
/// display's refresh rate are hidden because they'd only repeat frames.
fn frame_rate_choices(saved: u32, refresh_hz: u32) -> (u32, Vec<(&'static str, u32)>, String) {
    let choices = config::video_fps_choices(refresh_hz);
    let fps = config::capture_fps(saved, refresh_hz);
    let hint = format!("Records at {fps} fps. Higher rates use more GPU.");
    (
        fps,
        choices
            .into_iter()
            .map(|fps| (fps_label(fps), fps))
            .collect(),
        hint,
    )
}

#[derive(Clone)]
struct UnsavedDelete {
    ids: Vec<u64>,
    bytes: u64,
    scope: Option<String>,
}

fn clip_count(n: usize) -> String {
    if n == 1 {
        "1 clip".into()
    } else {
        format!("{n} clips")
    }
}

fn delete_unsaved_label(filter: &HistoryGameFilter) -> String {
    match filter {
        HistoryGameFilter::All => "Delete Unsaved Clips".into(),
        f if f.label().chars().count() <= 18 => format!("Delete Unsaved {} Clips", f.label()),
        _ => "Delete Unsaved Clips".into(),
    }
}

fn delete_unsaved_scope(filter: &HistoryGameFilter, searching: bool) -> Option<String> {
    match (filter, searching) {
        (HistoryGameFilter::All, false) => None,
        (HistoryGameFilter::All, true) => {
            Some("Only clips matching your search are included.".into())
        }
        (f, false) => Some(format!("Only {} clips are included.", f.label())),
        (f, true) => Some(format!(
            "Only {} clips matching your search are included.",
            f.label()
        )),
    }
}

fn phrase_reset_message(custom: usize) -> String {
    match custom {
        0 => "The default phrases will all be turned back on.".to_owned(),
        1 => "The phrase you added will be removed and the defaults turned back on. You can't undo this.".to_owned(),
        n => format!("The {n} phrases you added will be removed and the defaults turned back on. You can't undo this."),
    }
}

fn unsaved_delete_message(r: &BulkRecycle, saved: bool) -> String {
    let mut msg = if r.recycled > 0 {
        format!("Moved {} to the Recycle Bin.", clip_count(r.recycled))
    } else if !r.removed.is_empty() {
        format!("Removed {} from the Library.", clip_count(r.removed.len()))
    } else {
        String::new()
    };
    match r.failed {
        0 => {}
        1 => msg += " 1 clip couldn't be moved and stays in your Library.",
        n => msg += &format!(" {n} clips couldn't be moved and stay in your Library."),
    }
    if !saved {
        msg += " Library changes will be saved automatically.";
    }
    msg.trim_start().to_owned()
}

struct DeleteJob {
    /// The outcome, and whether the Library itself saved.
    done: crossbeam_channel::Receiver<(BulkRecycle, bool)>,
    /// Clips that were protected and never sent to the Recycle Bin.
    refused: usize,
    kind: DeleteKind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeleteKind {
    /// "Delete unsaved clips" reports what it did.
    Unsaved,
    /// Several chosen clips. Only failures need a message.
    Chosen,
    Single,
}

struct PendingSuspend {
    token: u64,
    started_at: Instant,
    timed_out: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RestoreModalAction {
    None,
    Retry,
    Discard,
}

fn suspended_restore_modal_copy(
    err: &super::player::RestoreFailure,
    title: &str,
    dirty: bool,
    active_export: bool,
    pending_exit: Option<super::bridge::ExitAction>,
) -> (&'static str, String, &'static str) {
    let heading = match err {
        super::player::RestoreFailure::Missing => "Clip file unavailable",
        super::player::RestoreFailure::Replaced => "Original clip was replaced",
        super::player::RestoreFailure::WebViewFailed(_) => "Couldn't reopen editor",
    };
    let subject = if dirty {
        "Your unsaved edits are still being kept here."
    } else if active_export {
        "An export is still running in the background."
    } else {
        "Your editor session is still being kept here."
    };
    let body = match err {
        super::player::RestoreFailure::Missing => format!(
            "The file for \"{title}\" couldn't be found. {subject} Move the original clip back and click Retry, or discard this session."
        ),
        super::player::RestoreFailure::Replaced => format!(
            "A different file is now at the location for \"{title}\", so your edits won't be applied to it. {subject} Restore the original file and click Retry, or discard this session."
        ),
        super::player::RestoreFailure::WebViewFailed(_) => format!(
            "The clip editor couldn't start for \"{title}\". {subject} Click Retry to try again, or discard this session."
        ),
    };
    let discard_label = match (dirty, pending_exit) {
        (true, Some(super::bridge::ExitAction::Quit)) => "Discard & Quit",
        (true, Some(super::bridge::ExitAction::Restart | super::bridge::ExitAction::Relaunch)) => {
            "Discard & Restart"
        }
        (true, None) => "Discard edits",
        (false, Some(super::bridge::ExitAction::Quit)) => "Close & Quit",
        (false, Some(super::bridge::ExitAction::Restart | super::bridge::ExitAction::Relaunch)) => {
            "Close & Restart"
        }
        (false, None) => "Close editor",
    };
    (heading, body, discard_label)
}

// Only suppress the current occurrence. Identical failed saves have different runtime IDs.
#[derive(Default)]
struct DismissedWarnings(HashMap<&'static str, (String, u64)>);

impl DismissedWarnings {
    fn filter(&mut self, checks: &mut Vec<crate::core::controller::HealthCheck>, last_id: u64) {
        self.0.retain(|key, (message, id)| {
            (*key != "last" || *id == last_id)
                && checks
                    .iter()
                    .any(|c| c.key == *key && c.ok == Some(false) && c.message == *message)
        });
        checks.retain(|c| !self.0.contains_key(c.key));
    }
}

pub struct ClipItApp {
    dismissed_warnings: DismissedWarnings,
    bridge: Arc<AppBridge>,
    ctrl: Arc<Mutex<Controller>>,
    start_hidden: bool,
    frames_rendered: u8,
    theme_applied: bool,
    was_open: bool,

    page: NavPage,
    workspace: NavPage,
    last_setting: NavPage,
    settings_search: String,
    library_search: LibrarySearch,
    library_filters: LibraryFilters,
    assign_game: Option<(Vec<u64>, String, bool)>,
    rename_clip: Option<(u64, String, bool)>,
    sound_import_error: Option<String>,
    library_game_popup_open: bool,
    folder_sync: crate::core::library_folder::FolderSync,
    library_files: LibraryFiles,
    clip_lengths: clips::ClipLengthCache,
    library_cache: LibraryCache,
    history_snapshot: Option<(u64, Arc<Vec<HistoryEntry>>)>,
    hotkey_presses: u32,
    sound_tuning: Option<&'static str>,
    running_apps_cache: Vec<winutil::AppWindow>,
    show_running_apps: bool,
    status_banner: Option<(String, Instant)>,
    announced_update_version: Option<String>,
    show_update_popup_once: bool,
    up_to_date_until: Option<Instant>,
    manual_update_started_at: Option<Instant>,

    setup_modal: Option<SetupModal>,
    /// When the closing swipe began.
    setup_swipe: Option<f64>,
    editing_profile: Option<String>,
    calibration_report: Option<Report>,
    whats_new_releases: Option<Vec<whatsnew::ReleaseEntry>>,
    player: Option<super::player::Player>,
    pending_suspend: Option<PendingSuspend>,
    suspended_editor: Option<super::player::SuspendedEditor>,
    pending_page: Option<NavPage>,
    pending_exit: Option<super::bridge::ExitAction>,
    selecting: bool,
    game_query: String,
    selected: std::collections::HashSet<u64>,
    hidden_preview: std::collections::HashSet<u64>,
    delete_selection: Vec<u64>,
    preview_recording: bool,
    open_editor: bool,
    preview_clip: Option<HistoryEntry>,
    /// A file from Explorer waiting to open, and whether the user was asked about unsaved edits.
    pending_file: Option<(HistoryEntry, bool)>,
    /// `preview_clip` came from Explorer.
    opened_from_windows: bool,
    screenshot_preview: Option<super::screenshot_editor::Viewer>,
    skip_confirmation: bool,
    /// Unsaved clips in the current Library view, from the last frame.
    confirm_delete_unsaved: Option<UnsavedDelete>,
    delete_jobs: Vec<DeleteJob>,
    screenshot_copy: Option<crossbeam_channel::Receiver<bool>>,
    phrase_editor: Option<PhraseEditor>,
    privacy_open: bool,
    subtitles_lab_modal: Option<SubtitlesLabModal>,
    confirm_phrase_reset: bool,
    new_phrase_input: String,
    new_phrase_error: Option<String>,
    thumb_textures: HashMap<String, ThumbTexture>,
}

/// Uploaded video thumbnail plus the decode tier it came from and when it was last drawn.
struct ThumbTexture {
    handle: egui::TextureHandle,
    tier: usize,
    last_used: u64,
    bytes: usize,
}

const MAX_THUMB_TEXTURES: usize = 96;
/// GPU memory budget for uploaded thumbnails; thumbnails drawn this frame are never evicted.
const MAX_THUMB_TEXTURE_BYTES: usize = 64 * 1024 * 1024;

/// How much wider than the card a frame must be decoded when the cover fit crops its
/// sides (e.g. an ultrawide clip in a 16:9 card), so the visible part stays sharp.
fn thumb_crop_factor(tex: Vec2, display: Vec2) -> f32 {
    let tex_ar = tex.x / tex.y.max(1.0);
    let rect_ar = display.x / display.y.max(1.0);
    if tex_ar.is_finite() && rect_ar > 0.0 {
        (tex_ar / rect_ar).clamp(1.0, 4.0)
    } else {
        1.0
    }
}

impl ClipItApp {
    pub fn new(bridge: Arc<AppBridge>, start_hidden: bool, show_setup: bool) -> Self {
        let ctrl = Arc::clone(&bridge.ctrl);
        let (show_update_popup_once, saved_settings) = {
            let c = ctrl.lock();
            (
                matches!(c.update_state, UpdateState::Error { manual: true, .. }),
                c.snapshot_settings(),
            )
        };

        Self {
            bridge,
            ctrl,
            start_hidden,
            frames_rendered: 0,
            theme_applied: false,
            was_open: !start_hidden,
            page: NavPage::Home,
            workspace: NavPage::Home,
            last_setting: NavPage::Capture,
            settings_search: String::new(),
            library_search: LibrarySearch::default(),
            library_filters: LibraryFilters {
                game: HistoryGameFilter::from_setting(
                    saved_settings.library_game_filter.as_deref(),
                ),
                sort: LibrarySort::from_setting(&saved_settings.library_sort),
                favorites: saved_settings.library_favorites_only,
                edited: saved_settings.library_edited_only,
                screenshots: saved_settings.library_screenshots_only,
            },
            rename_clip: None,
            assign_game: None,
            sound_import_error: None,
            library_game_popup_open: false,
            folder_sync: Default::default(),
            library_files: LibraryFiles::default(),
            clip_lengths: Default::default(),
            library_cache: LibraryCache::default(),
            history_snapshot: None,
            hotkey_presses: 0,
            sound_tuning: None,
            running_apps_cache: Vec::new(),
            show_running_apps: false,
            dismissed_warnings: Default::default(),
            status_banner: None,
            announced_update_version: None,
            show_update_popup_once,
            up_to_date_until: None,
            manual_update_started_at: None,
            setup_modal: if show_setup {
                Some(SetupModal::new(!saved_settings.setup_done))
            } else {
                None
            },
            setup_swipe: None,
            editing_profile: None,
            calibration_report: None,
            whats_new_releases: None,
            player: None,
            pending_suspend: None,
            suspended_editor: None,
            pending_page: None,
            pending_exit: None,
            selecting: false,
            game_query: String::new(),
            selected: Default::default(),
            hidden_preview: Default::default(),
            delete_selection: Vec::new(),
            preview_recording: false,
            open_editor: false,
            preview_clip: None,
            pending_file: None,
            opened_from_windows: false,
            screenshot_preview: None,
            skip_confirmation: false,
            confirm_delete_unsaved: None,
            delete_jobs: Vec::new(),
            confirm_phrase_reset: false,
            screenshot_copy: None,
            phrase_editor: None,
            privacy_open: false,
            subtitles_lab_modal: None,
            new_phrase_input: String::new(),
            new_phrase_error: None,
            thumb_textures: HashMap::new(),
        }
    }

    fn video_thumb_texture(
        &mut self,
        ctx: &egui::Context,
        thumb_cache: &clips::VideoThumbnailCache,
        path: &str,
        display: Vec2,
    ) -> Option<(egui::TextureId, Vec2)> {
        if path.is_empty() {
            return None;
        }
        let pass = ctx.cumulative_pass_nr();
        let current = self.thumb_textures.get_mut(path).map(|t| {
            t.last_used = pass;
            (t.tier, t.handle.id(), t.handle.size_vec2())
        });
        // Decode at the tier matching the card's on-screen size in physical pixels, so
        // the GPU only ever shrinks the frame by under 2x and never stretches it up.
        let tier = clips::thumbnail_tier(
            display.x * current.map_or(1.0, |(_, _, size)| thumb_crop_factor(size, display)),
        );
        if let Some((have, id, size)) = current {
            if have == tier {
                return Some((id, size));
            }
        }
        // Keep showing the previous size while the new tier decodes in the background.
        let Some(thumb) = thumb_cache.get_or_load_sized(path, tier) else {
            return current.map(|(_, id, size)| (id, size));
        };
        let image =
            egui::ColorImage::from_rgba_unmultiplied([thumb.width, thumb.height], &thumb.rgba);
        let handle = ctx.load_texture(
            format!("vthumb:{path}"),
            image,
            egui::TextureOptions::LINEAR,
        );
        let res = (handle.id(), handle.size_vec2());
        self.thumb_textures.insert(
            path.to_string(),
            ThumbTexture {
                handle,
                tier,
                last_used: pass,
                bytes: thumb.width * thumb.height * 4,
            },
        );
        self.trim_thumb_textures(pass);
        Some(res)
    }

    /// Evict least-recently-drawn thumbnails until both the count and byte budgets fit,
    /// keeping everything drawn during `pass`.
    fn trim_thumb_textures(&mut self, pass: u64) {
        let mut total: usize = self.thumb_textures.values().map(|t| t.bytes).sum();
        if self.thumb_textures.len() <= MAX_THUMB_TEXTURES && total <= MAX_THUMB_TEXTURE_BYTES {
            return;
        }
        let mut stale: Vec<(u64, String, usize)> = self
            .thumb_textures
            .iter()
            .filter(|(_, t)| t.last_used < pass)
            .map(|(k, t)| (t.last_used, k.clone(), t.bytes))
            .collect();
        stale.sort_unstable_by_key(|&(used, _, _)| used);
        for (_, key, bytes) in stale {
            if self.thumb_textures.len() <= MAX_THUMB_TEXTURES && total <= MAX_THUMB_TEXTURE_BYTES {
                break;
            }
            self.thumb_textures.remove(&key);
            total -= bytes;
        }
    }

    fn selecting_clips(&self) -> bool {
        match self.page {
            NavPage::Library => self.selecting,
            NavPage::Home => !self.selected.is_empty(),
            _ => false,
        }
    }

    fn clip_footer(&mut self, ui: &mut egui::Ui, entry: &HistoryEntry, meta: &str, exists: bool) {
        let id = entry.runtime_id;
        let title = entry.display_title();
        ui.push_id(("footer", id), |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(
                    Vec2::new(
                        ui.available_width() - if self.selecting_clips() { 0. } else { 84. },
                        46.0,
                    ),
                    Sense::hover(),
                );

                let text = rect.shrink2(Vec2::new(5., 0.));
                centered_labels(ui, text, &title, Some(meta), true);
                if ui
                    .interact(rect, ui.id().with("select"), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Click to select")
                    .clicked()
                    && !self.selected.remove(&id)
                {
                    self.selected.insert(id);
                    if self.page == NavPage::Library {
                        self.selecting = true;
                    }
                }
                if self.selecting_clips() {
                    return;
                }
                ui.spacing_mut().item_spacing.x = 8.;
                if favorite_button(ui, entry.favorite) {
                    let result = self.ctrl.lock().toggle_favorite(id);
                    if let Err(err) = result {
                        self.flash(err);
                    }
                }
                let (dots, trigger) = clip_action_target(ui);
                trigger.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Clip actions")
                });
                ui.painter().text(
                    dots.center(),
                    Align2::CENTER_CENTER,
                    "•••",
                    FontId::proportional(15.),
                    col_t2(),
                );
                let trigger = trigger.on_hover_text("Clip actions");
                let popup = ui.id().with("actions");
                if trigger.clicked() {
                    ui.memory_mut(|m| m.toggle_popup(popup));
                }
                let mut anchor = trigger.clone();
                let right = trigger
                    .rect
                    .right()
                    .min(ui.ctx().screen_rect().right() - 16.);
                anchor.rect.min.x = (right - 158.).max(12.);
                anchor.rect.max.x = right;
                let menu_height = 242.;
                let side = if trigger.rect.bottom() + menu_height > ui.ctx().screen_rect().bottom()
                {
                    egui::AboveOrBelow::Above
                } else {
                    egui::AboveOrBelow::Below
                };
                egui::popup_above_or_below_widget(
                    ui,
                    popup,
                    &anchor,
                    side,
                    egui::PopupCloseBehavior::CloseOnClick,
                    |ui| {
                        ui.spacing_mut().item_spacing.y = 2.;
                        if exists && entry.is_screenshot() {
                            if clip_menu_row(ui, "Edit screenshot", false) {
                                self.screenshot_preview = Some(
                                    super::screenshot_editor::Viewer::new(entry.clone(), true),
                                );
                            }
                            if clip_menu_row(ui, "Copy", false) && self.screenshot_copy.is_none() {
                                let path = entry.file.clone();
                                let ctx = ui.ctx().clone();
                                let (tx, rx) = crossbeam_channel::bounded(1);
                                match self.bridge.start_export(move || {
                                    let copied = image::open(path).is_ok_and(|img| {
                                        screenshot::copy_image(&img.into_rgba8()).is_ok()
                                    });
                                    let _ = tx.send(copied);
                                    ctx.request_repaint();
                                }) {
                                    Ok(()) => self.screenshot_copy = Some(rx),
                                    Err(message) => self.flash(message),
                                }
                            }
                        } else if exists {
                            if clip_menu_row(ui, "Edit clip", false) {
                                self.open_editor = true;
                                self.preview_clip = Some(entry.clone());
                            }
                            if clip_menu_row(ui, "Copy clip", false) {
                                self.flash(copy_clip_file(&entry.file));
                            }
                        }
                        if clip_menu_row(ui, "Assign game", false) {
                            self.assign_game = Some((vec![id], entry.game.clone(), true));
                        }
                        if clip_menu_row(ui, "Rename", false) {
                            self.rename_clip = Some((id, title, true));
                        }
                        if exists && clip_menu_row(ui, "Show in folder", false) {
                            winutil::reveal(&entry.file);
                        }
                        ui.separator();
                        if clip_menu_row(ui, "Delete", true) {
                            self.delete_selection = vec![id];
                        }
                    },
                );
            });
        });
    }

    fn selection_bar<'a>(
        &mut self,
        ui: &mut egui::Ui,
        visible: impl ExactSizeIterator<Item = &'a HistoryEntry> + Clone,
    ) {
        self.selected
            .retain(|id| visible.clone().any(|e| e.runtime_id == *id));
        if self.deleting_many() {
            ui.spinner();
            ui.label("Moving clips to the Recycle Bin…");
            return;
        }
        if self.selected.is_empty() && !self.selecting {
            if !self.hidden_preview.is_empty()
                && ui.button("Restore hidden preview clips").clicked()
            {
                self.hidden_preview.clear();
            }
            return;
        }
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), 46.),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.label(theme::title(
                    ui.ctx(),
                    format!("{} selected", self.selected.len()),
                    17.,
                    17.,
                ));
                let all = self.selected.len() == visible.len();
                let label = if all {
                    "Deselect all".to_owned()
                } else {
                    format!("Select all ({})", visible.len())
                };
                if ghost_button(ui, None, &label, 32., false).clicked() {
                    if all {
                        self.selected.clear();
                    } else {
                        self.selected.extend(visible.clone().map(|e| e.runtime_id));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if secondary_button(ui, None, "Cancel", 32.).clicked()
                        || (!self.asking_about_clips()
                            && self.setup_modal.is_none()
                            && self.phrase_editor.is_none()
                            && !ui.memory(|m| m.any_popup_open())
                            && !self.page.is_setting()
                            && ui.input(|i| i.key_pressed(egui::Key::Escape)))
                    {
                        self.selecting = false;
                        self.selected.clear();
                    }
                    if !self.selected.is_empty()
                        && secondary_button(ui, None, "Assign game", 32.).clicked()
                    {
                        self.assign_game =
                            Some((self.selected.iter().copied().collect(), String::new(), true));
                    }
                    // The bulk delete targets exactly what the filters and search show.
                    let unsaved = visible.clone().filter(|e| {
                        !e.favorite
                            && !e.is_manual_recording()
                            && !e.is_edited()
                            && !e.is_screenshot()
                            && !e.is_imported()
                    });

                    if self.page == NavPage::Library
                        && unsaved.clone().next().is_some()
                        && self.selected.is_empty()
                        && !version::design_preview()
                        && !self.deleting_many()
                    {
                        if ghost_button(
                            ui,
                            None,
                            &delete_unsaved_label(&self.library_filters.game),
                            26.,
                            true,
                        )
                        .on_hover_text("Keep favorites, screenshots, imports and edited copies.")
                        .clicked()
                        {
                            self.confirm_delete_unsaved = Some(UnsavedDelete {
                                ids: unsaved.clone().map(|e| e.runtime_id).collect(),
                                bytes: unsaved
                                    .filter_map(|e| {
                                        self.library_files
                                            .sizes
                                            .get(&e.file)
                                            .copied()
                                            .flatten()
                                            .map(|(bytes, _)| bytes)
                                    })
                                    .sum(),
                                scope: delete_unsaved_scope(
                                    &self.library_filters.game,
                                    !self.library_search.query.trim().is_empty(),
                                ),
                            });
                        }
                        return;
                    }
                    if ui
                        .add_enabled_ui(!self.selected.is_empty(), |ui| {
                            danger_button(ui, Some(Icon::Trash), "Delete", 32.)
                        })
                        .inner
                        .on_disabled_hover_text("Select a clip first")
                        .clicked()
                    {
                        self.delete_selection = visible
                            .filter(|e| self.selected.contains(&e.runtime_id))
                            .map(|e| e.runtime_id)
                            .collect();
                    }
                });
            },
        );
    }

    fn set_delete_confirmation(&self, ask: bool) {
        self.ctrl.lock().mutate_settings(|s| s.confirm_delete = ask);
        #[cfg(debug_assertions)]
        if version::design_preview() {
            let _ = std::fs::write(
                version::data_dir().join("confirm_delete.json"),
                ask.to_string(),
            );
        }
    }

    fn confirm_selection(&mut self, ctx: &egui::Context) {
        if self.delete_selection.is_empty() {
            return;
        }
        let preview = version::design_preview();
        let ctrl = self.ctrl.lock();
        let ask = ctrl.settings.read().confirm_delete;
        let entries = ctrl
            .history
            .iter()
            .filter(|e| self.delete_selection.contains(&e.runtime_id))
            .collect::<Vec<_>>();
        let favorites = entries
            .iter()
            .filter(|e| e.favorite)
            .map(|e| e.runtime_id)
            .collect::<Vec<_>>();
        let title = entries
            .first()
            .map(|e| e.display_title())
            .unwrap_or_default();
        let has_screenshots = entries.iter().any(|e| e.is_screenshot());
        drop(ctrl);
        let count = self.delete_selection.len();
        let mut delete = !ask && favorites.is_empty();
        if !delete {
            let mut cancel = false;
            let modal = egui::Modal::new(egui::Id::new("delete_selected"))
                .frame(theme::dialog_frame(22))
                .show(ctx, |ui| {
                    ui.set_width(348.);
                    let heading = match (count, favorites.len()) {
                        (1, 0) if has_screenshots => "Delete screenshot?".to_owned(),
                        (1, _) if has_screenshots => "Delete favorite screenshot?".to_owned(),
                        _ if has_screenshots => format!("Delete {count} items?"),
                        (1, 0) => "Delete clip?".to_owned(),
                        (1, _) => "Delete favorite clip?".to_owned(),
                        _ => format!("Delete {count} clips?"),
                    };
                    ui.label(theme::title(ui.ctx(), heading, 20., 20.));
                    ui.add_space(6.);
                    if count == 1 {
                        ui.add(egui::Label::new(RichText::new(&title).color(col_t1())).truncate())
                            .on_hover_text(&title);
                    } else if !favorites.is_empty() {
                        let n = favorites.len();
                        ui.label(
                            RichText::new(if n == 1 {
                                "Includes 1 favorite.".to_owned()
                            } else {
                                format!("Includes {n} favorites.")
                            })
                            .color(col_acc()),
                        );
                    }
                    ui.label(
                        RichText::new(if preview {
                            "Preview only. Your files will stay where they are."
                        } else {
                            "Moves to the Windows Recycle Bin."
                        })
                        .color(col_t2()),
                    );
                    if favorites.is_empty() {
                        ui.add_space(10.);
                        theme::checkbox(
                            ui,
                            &mut self.skip_confirmation,
                            "Don’t ask again for non-favorites",
                        );
                    }
                    ui.add_space(16.);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        delete = danger_button(ui, None, "Delete", 34.).clicked();
                        cancel = secondary_button(ui, None, "Cancel", 34.).clicked();
                    });
                });
            if cancel || modal.should_close() {
                self.skip_confirmation = false;
                self.delete_selection.clear();
                return;
            }
        }
        if delete {
            if self.skip_confirmation && favorites.is_empty() {
                self.set_delete_confirmation(false);
            }
            self.skip_confirmation = false;
            let ids = std::mem::take(&mut self.delete_selection);
            if self
                .preview_clip
                .as_ref()
                .is_some_and(|e| ids.contains(&e.runtime_id))
            {
                self.preview_clip = None;
            }
            if preview {
                self.hidden_preview.extend(ids);
                self.selected.clear();
                self.selecting = false;
                return;
            }
            let targets = self.ctrl.lock().chosen_clip_files(&ids, &favorites);
            let refused = ids.len() - targets.len();
            self.selected.retain(|id| !ids.contains(id));
            let kind = if ids.len() > 1 {
                DeleteKind::Chosen
            } else {
                DeleteKind::Single
            };
            self.start_delete(ctx, targets, refused, kind);
        }
    }

    fn trigger_restart_update(&mut self) {
        self.bridge
            .schedule_exit(super::bridge::ExitAction::Restart);
    }

    fn check_for_updates(&mut self, update_state: &UpdateState) -> bool {
        if !update_state.is_busy()
            && !matches!(
                update_state,
                UpdateState::Available(_) | UpdateState::ReadyToInstall { .. }
            )
        {
            let mut ctrl = self.ctrl.lock();
            self.up_to_date_until = None;
            self.manual_update_started_at = Some(Instant::now());
            ctrl.update_state = UpdateState::Checking { manual: true };
            ctrl.updater.check(true);
            return true;
        }
        false
    }

    fn flash(&mut self, msg: impl Into<String>) {
        self.status_banner = Some((msg.into(), Instant::now() + Duration::from_secs(4)));
    }

    fn open_capture_folder(&mut self, settings: &Settings, screenshots: bool) {
        let folder = if screenshots {
            config::screenshots_folder(settings)
        } else {
            audio_clips_folder(settings)
        };
        self.open_folder(&folder);
    }

    fn open_folder(&mut self, folder: &Path) {
        if std::fs::create_dir_all(folder).is_err() || !winutil::open_folder(folder) {
            self.flash("Couldn't open the folder.");
        }
    }

    /// Whether a rename, game choice or delete question about clips is open.
    /// Callers add the other windows that matter to them, since those differ.
    fn asking_about_clips(&self) -> bool {
        self.rename_clip.is_some()
            || self.assign_game.is_some()
            || !self.delete_selection.is_empty()
            || self.confirm_delete_unsaved.is_some()
    }
}

impl eframe::App for ClipItApp {
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.bridge.perform_shutdown();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(debug_assertions)]
        if !self.theme_applied && version::design_preview() {
            self.page = std::fs::read(version::data_dir().join("page.json"))
                .ok()
                .and_then(|data| serde_json::from_slice(&data).ok())
                .unwrap_or(NavPage::Home);
        }
        if version::design_preview() {
            self.ctrl.lock().tick_preview_toast();
            self.bridge.sync_toast_now();
        }
        let light = self.ctrl.lock().settings.read().light_mode;
        if !self.theme_applied || theme::light() != light {
            self.theme_applied = true;
            theme::set_light(light);
            theme::apply_theme(ctx);
            if let Some(hwnd) = winutil::find_own_main_window(version::window_title()) {
                winutil::style_dark_titlebar(hwnd, !light);
            }
            ctx.request_repaint();
        }

        // Capture Win32 HWND + dark titlebar once the native window exists.
        if self.frames_rendered < 4 {
            let _ = self.bridge.ensure_hwnd();
            self.frames_rendered = self.frames_rendered.saturating_add(1);
            // Hide on frame 2 (after eframe's first-frame `set_visible(true)`) when start_hidden is set.
            if self.start_hidden && self.frames_rendered == 2 {
                self.bridge.hide_to_tray(Some(ctx));
                winutil::trim_working_set();
            }
            // Created by a tray click: Windows opens it behind the game unless asked again.
            if self.frames_rendered == 2
                && self.bridge.take_opened_from_tray()
                && !self.bridge.is_hidden()
            {
                self.bridge.show_window();
            }
        }

        if self.bridge.is_quitting() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        // Intercept window X button -> hide to tray unless Quit was requested
        if ctx.input(|i| i.viewport().close_requested()) && !self.bridge.is_quitting() {
            if version::design_preview() {
                #[cfg(debug_assertions)]
                ctx.input(|i| {
                    let v = i.viewport();
                    if let (Some(outer), Some(inner)) = (v.outer_rect, v.inner_rect) {
                        let bounds = [outer.left(), outer.top(), inner.width(), inner.height()];
                        if let Ok(data) = serde_json::to_vec(&bounds) {
                            let _ = std::fs::write(version::data_dir().join("window.json"), data);
                        }
                    }
                });
                return;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.setup_modal.as_ref().is_some_and(|m| m.first_run) {
                self.bridge.schedule_exit(super::bridge::ExitAction::Quit);
            } else {
                self.bridge.hide_to_tray(Some(ctx));
            }
        }

        if self.bridge.exit_pending() {
            self.cancel_pending_suspend(false);
            if let Some(player) = self.player.take() {
                player.pause();
            }
            if self.suspended_editor.take().is_some() {
                self.ctrl.lock().playing_clip = None;
            }
            self.pending_page = None;
            self.pending_exit = None;
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(ui.available_height() * 0.42);
                    ui.spinner();
                    if self.bridge.closing_now() {
                        ui.heading("Closing…");
                        return;
                    }
                    ui.heading(if self.bridge.updating() {
                        "Getting the update ready…"
                    } else {
                        "Finishing saves before closing…"
                    });
                    if self.bridge.exit_slow() {
                        ui.add_space(10.);
                        ui.label(RichText::new(if self.bridge.updating() {
                            "This is taking a while. The update is still being checked."
                        } else {
                            "This is taking a while. An export or recording may still be saving."
                        }).color(col_t2()));
                        ui.add_space(14.);
                        if secondary_button(ui, None, "Close without waiting", 34.)
                            .on_hover_text(
                                "Drops unfinished exports. Recordings and original clips are kept.",
                            )
                            .clicked()
                        {
                            self.bridge.close_without_waiting();
                        }
                    }
                });
            });
            ctx.request_repaint_after(Duration::from_millis(100));
            return;
        }

        let is_minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
        let effectively_open = !self.bridge.is_hidden() && !is_minimized;
        self.bridge.set_visible_state(effectively_open);

        if self.page == NavPage::Settings(SettingsTab::Shortcuts)
            && self.was_open
            && (!effectively_open || !winutil::is_foreground_window(self.bridge.ensure_hwnd()))
        {
            self.cancel_shortcut_capture();
        }
        if !effectively_open {
            if self.was_open {
                self.was_open = false;
                self.library_files.focused = false;
                self.begin_hide_player(ctx);
                self.thumb_textures.clear();
                onboarding::release_art(ctx);
                self.ctrl.lock().thumb_cache.clear();
                winutil::trim_working_set();
                self.bridge.settle_hidden_event_loop();
            } else {
                self.poll_pending_suspend(ctx);
            }
            // Never schedule `request_repaint_after` while hidden or minimized: on Windows,
            // `eframe` enters `ControlFlow::Poll` when a repaint timer expires for an invisible
            // HWND, pinning a full CPU core at 100%. Background detection, tray, hotkeys, and
            // `show_window()` wake the UI thread directly when needed.
            return;
        }
        self.was_open = true;
        self.cancel_pending_suspend(true);

        // Snapshot state once per frame for smooth non-blocking rendering
        let (
            settings,
            status,
            game,
            devices,
            telemetry,
            mut health,
            all_history,
            update_state,
            rec_hk,
            pad_capturing,
            video_status,
            wav_cache,
            thumb_cache,
            storage_cache,
            voice_ready,
            voice_loading,
            can_save_clip,
            finishing_progress,
            saving_clip,
        ) = {
            let c = self.ctrl.lock();
            self.hotkey_presses = c.hotkey_presses;
            (
                c.settings_arc(),
                c.status(),
                c.game.clone(),
                c.devices.clone(),
                c.snapshot_telemetry(),
                c.health_checks(),
                {
                    if self
                        .history_snapshot
                        .as_ref()
                        .is_none_or(|(rev, _)| *rev != c.history_revision)
                    {
                        self.history_snapshot =
                            Some((c.history_revision, Arc::new(c.history.clone())));
                    }
                    Arc::clone(&self.history_snapshot.as_ref().unwrap().1)
                },
                c.update_state.clone(),
                c.recording_hotkey(),
                c.is_pad_capturing(),
                c.video_recorder.status(),
                c.wav_cache.clone(),
                c.thumb_cache.clone(),
                c.storage_cache.clone(),
                c.voice.is_ready(),
                c.voice.is_loading(),
                c.can_save_clip_now(),
                c.finishing_clip_progress(),
                c.highlight_pending(),
            )
        };

        self.dismissed_warnings
            .filter(&mut health, all_history.last().map_or(0, |e| e.runtime_id));
        let window_focused = ctx.input(|i| i.focused);
        let needs_fast_repaint = (window_focused
            && (matches!(self.page, NavPage::Home | NavPage::Audio)
                || self.setup_modal.as_ref().is_some_and(|m| m.step == 1)))
            || rec_hk.is_some()
            || pad_capturing
            || update_state.is_busy();
        ctx.request_repaint_after(Duration::from_millis(if needs_fast_repaint {
            50
        } else if window_focused {
            250
        } else {
            500
        }));

        if let Some((_, exp)) = &self.status_banner {
            if Instant::now() >= *exp {
                self.status_banner = None;
            }
        }

        let dropped: Vec<_> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path.clone().unwrap_or_default())
                .collect()
        });
        if !dropped.is_empty() {
            self.bridge.open_files(dropped);
        }
        let opened = self.bridge.opened_file.lock().take();
        match opened {
            Some(Ok(entry)) => self.pending_file = Some((entry, false)),
            Some(Err(message)) => match &self.player {
                Some(player) => player.notify(message),
                None => self.flash(message),
            },
            None => (),
        }
        // A clicked popup opens the same way as a dropped file, so unsaved edits are asked about.
        if let Some(entry) = self.bridge.open_screenshot.lock().take() {
            self.pending_file = Some((entry, false));
        }
        use super::player::{Action, Player};
        if let Some(exit) = self.bridge.take_exit_request() {
            if let Some(viewer) = &mut self.screenshot_preview {
                viewer.request_exit(exit);
            } else if let Some(suspended) = self.suspended_editor.as_mut() {
                suspended.reconcile_export_result(&self.bridge);
                if self.pending_page.is_none()
                    && self.pending_exit.is_none()
                    && suspended.can_exit_without_confirm()
                {
                    let was_full = suspended.full;
                    let notice = suspended.take_pending_notice();
                    self.suspended_editor = None;
                    self.ctrl.lock().playing_clip = None;
                    self.bridge.set_editing(false);
                    if was_full {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                    }
                    if let Some(msg) = notice {
                        self.flash(msg);
                    }
                    self.bridge.schedule_exit(exit);
                } else if self.pending_page.is_none() && self.pending_exit.is_none() {
                    suspended.pending_leave = true;
                    self.pending_exit = Some(exit);
                }
            } else if let Some(p) = self.player.as_mut() {
                if self.pending_page.is_none() && self.pending_exit.is_none() && p.request_leave() {
                    self.pending_exit = Some(exit);
                }
            } else {
                self.bridge.set_editing(false);
                self.bridge.schedule_exit(exit);
            }
        }
        if self.player.is_none() && !self.bridge.exit_pending() {
            if let Some(mut suspended) = self.suspended_editor.take() {
                suspended.reconcile_export_result(&self.bridge);
                if suspended.restore_error.is_some() {
                    // Retain failed restore until the user explicitly chooses Retry or Discard.
                    self.suspended_editor = Some(suspended);
                } else {
                    let clips_dir = audio_clips_folder(&settings);
                    match super::player::resolve_suspended_entry(
                        &suspended.entry,
                        &suspended.identity,
                        &all_history,
                        Some(&clips_dir),
                    ) {
                        Ok((resolved, path_changed)) => {
                            suspended.entry = resolved;
                            if path_changed {
                                self.folder_sync.retry();
                            }
                            match Player::restore(_frame, suspended, ctx, &self.bridge) {
                                Ok(player) => {
                                    self.ctrl.lock().playing_clip = Some(player.entry.runtime_id);
                                    self.player = Some(player);
                                }
                                Err((err, suspended)) => {
                                    log::warn!("Suspended editor restore failed: {err:?}");
                                    self.handle_suspended_restore_failure(ctx, suspended, err);
                                }
                            }
                        }
                        Err(err) => {
                            log::warn!("Suspended editor file resolution failed: {err:?}");
                            self.handle_suspended_restore_failure(ctx, suspended, err);
                        }
                    }
                }
            } else if let Some(entry) = self.preview_clip.take() {
                let from_windows = std::mem::take(&mut self.opened_from_windows);
                if clip_exists(&entry) {
                    match Player::new(
                        _frame,
                        entry.clone(),
                        ctx,
                        &self.bridge,
                        std::mem::take(&mut self.open_editor),
                    ) {
                        Ok(player) => {
                            self.ctrl.lock().playing_clip = Some(entry.runtime_id);
                            self.player = Some(player);
                        }
                        Err(err) => {
                            log::warn!("Player unavailable: {err}");
                            // Clip it! may be the default app, and would be asked to open it again.
                            if from_windows {
                                self.flash("Couldn't open this file.");
                            } else {
                                self.flash("Player unavailable. Opening in Windows.");
                                winutil::open_file(&entry.file);
                            }
                        }
                    }
                }
            }
        }
        self.open_pending_file(ctx);
        if let Some(p) = self.player.as_mut() {
            let action = p.tick(ctx, &self.bridge);
            if matches!(action, Action::StayInEditor) {
                self.pending_page = None;
                self.pending_exit = None;
                ctx.request_repaint();
            }
            if matches!(action, Action::Close | Action::Delete) {
                self.bridge.set_editing(false);
                if let Some(page) = self.pending_page.take() {
                    self.page = page;
                }
                if let Some(exit) = self.pending_exit.take() {
                    self.bridge.schedule_exit(exit);
                }
                if p.full {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                }
                if matches!(action, Action::Delete) {
                    self.delete_selection = vec![p.entry.runtime_id];
                }
                self.close_visible_player();
                ctx.request_repaint();
            } else if p.was_replaced() && self.pending_page.is_none() && self.pending_exit.is_none()
            {
                // Reopen on the edited version, now that it took the original's place.
                let full = p.full;
                let replacement = p.take_replacement();
                self.bridge.set_editing(false);
                self.close_visible_player();
                if let Some((entry, message)) = replacement {
                    let id = entry.runtime_id;
                    match Player::new(_frame, entry, ctx, &self.bridge, false) {
                        Ok(mut player) => {
                            player.full = full;
                            player.set_notice(message);
                            self.ctrl.lock().playing_clip = Some(id);
                            self.player = Some(player);
                        }
                        Err(err) => {
                            log::warn!("Couldn't reopen the replaced clip: {err}");
                            if full {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                            }
                            self.flash(message);
                        }
                    }
                }
                ctx.request_repaint();
            } else if p.full {
                p.fit(ctx.screen_rect(), ctx.pixels_per_point());
                return;
            }
        }

        self.poll_deletes();
        if let Some(rx) = &self.screenshot_copy {
            match rx.try_recv() {
                Err(crossbeam_channel::TryRecvError::Empty) => (),
                result => {
                    self.screenshot_copy = None;
                    self.flash(if matches!(result, Ok(true)) {
                        "Screenshot copied to clipboard."
                    } else {
                        "Couldn't copy the screenshot. Try again."
                    });
                }
            }
        }
        // A copy may finish after its WebView closes. Keep feedback until a
        // workspace is visible, and give each export its own time on screen.
        if self.player.is_none()
            && self.suspended_editor.is_none()
            && !self.page.is_setting()
            && self.status_banner.is_none()
            && self.setup_modal.is_none()
            && self.delete_selection.is_empty()
        {
            let result = self.bridge.exports_done.lock().pop_front();
            if let Some(result) = result {
                self.flash(result.message);
            }
        }
        let replaced = std::mem::take(&mut *self.bridge.replaced_files.lock());
        for path in replaced {
            self.library_files.last_check = None;
            self.thumb_textures.remove(&path);
            self.clip_lengths.invalidate(&path);
            thumb_cache.invalidate(&path);
            wav_cache.invalidate(&path);
        }
        let showing_clips = matches!(self.page, NavPage::Home | NavPage::Library);
        let revision = self.history_snapshot.as_ref().unwrap().0;
        if showing_clips && !saving_clip && !version::design_preview() {
            if let Some(update) = self.folder_sync.poll(&settings, revision, &all_history) {
                if let Some(entries) = update {
                    let mut ctrl = self.ctrl.lock();
                    if ctrl.history_revision == revision
                        && ctrl.settings_arc().audio_clips_folder == settings.audio_clips_folder
                        && !ctrl.highlight_pending()
                    {
                        let mut entries = entries;
                        let invalidate = std::mem::take(&mut entries.invalidate);
                        ctrl.apply_folder_history(entries);
                        drop(ctrl);
                        if !invalidate.is_empty() {
                            self.library_files.last_check = None;
                            for path in invalidate {
                                self.thumb_textures.remove(&path);
                                thumb_cache.invalidate(&path);
                                self.clip_lengths.invalidate(&path);
                                wav_cache.invalidate(&path);
                            }
                        }
                    } else {
                        self.folder_sync.retry();
                    }
                } else {
                    // A file can return to an already indexed path without a history change.
                    self.library_files.last_check = None;
                }
            }
        }
        let changed = self.library_files.refresh(
            &all_history,
            self.history_snapshot.as_ref().unwrap().0,
            matches!(self.page, NavPage::Home | NavPage::Library),
            window_focused,
        );
        if !changed.is_empty() {
            for path in changed {
                self.thumb_textures.remove(&path);
                self.clip_lengths.invalidate(&path);
                thumb_cache.invalidate(&path);
                wav_cache.invalidate(&path);
            }
            storage_cache.invalidate();
        }
        let visible = self.library_cache.refresh_visible(
            &all_history,
            self.history_snapshot.as_ref().unwrap().0,
            &self.library_files,
            &self.hidden_preview,
        );
        let before_nav = self.page;
        if !self.page.is_setting() {
            self.workspace = self.page;
        }
        // The editor is a page of its own on a plain background.
        let fresh = theme::fresh();
        let scenic = fresh && self.player.is_none();
        if scenic {
            onboarding::backdrop(ctx);
        } else if fresh {
            // The sidebar is see-through, so it needs something behind it.
            ctx.layer_painter(egui::LayerId::background()).rect_filled(
                ctx.screen_rect(),
                0,
                col_bg(),
            );
        }
        if let Some(destination) = sidebar(ctx, self.workspace, visible.len(), |ui| {
            if !version::STORE {
                self.ui_sidebar_updates(ui, &update_state, settings.install_on_startup());
            }
        }) {
            let page = if destination.is_setting() {
                self.last_setting
            } else {
                destination
            };
            self.navigate(page);
        }
        if !self.page.is_setting() {
            self.workspace = self.page;
        }
        let workspace = self.workspace;

        // ---------- Main Content Panel ----------
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(if scenic {
                        Color32::TRANSPARENT
                    } else {
                        col_bg()
                    })
                    .inner_margin(egui::Margin {
                        left: 28,
                        right: 28,
                        top: 22,
                        bottom: 24,
                    }),
            )
            .show(ctx, |ui| {
                if let Some(player) = self.player.as_mut() {
                    player.fit(ui.max_rect(), ctx.pixels_per_point());
                    return;
                }
                if let Some((msg, _)) = self
                    .status_banner
                    .as_ref()
                    .filter(|_| !self.page.is_setting())
                {
                    egui::Frame::new()
                        .fill(col_raise())
                        .stroke(Stroke::new(1.0_f32, col_acc_line()))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let (dot, _) =
                                    ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                ui.painter().circle_filled(dot.center(), 3.5, col_acc());
                                ui.label(RichText::new(msg).size(12.5).color(col_t1()));
                            });
                        });
                    ui.add_space(12.0);
                }

                let max_width: f32 = 1480.;

                let width = ui.available_width().min(max_width);
                ui.vertical_centered(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(width, ui.available_height()),
                        egui::Layout::top_down(egui::Align::LEFT),
                        |ui| {
                            ui.set_width(width);
                            if fresh {
                                let arrival = page_arrival(ctx, workspace);
                                ui.set_opacity(arrival);
                                ui.add_space((1. - arrival) * 18.);
                            }

                            egui::ScrollArea::vertical()
                                .id_salt(workspace)
                                .auto_shrink([false, false])
                                .show(ui, |ui| match workspace {
                                    NavPage::Home => self.ui_home(
                                        ui,
                                        &settings,
                                        status,
                                        game.as_deref(),
                                        &telemetry,
                                        &health,
                                        &all_history,
                                        &visible,
                                        &wav_cache,
                                        &thumb_cache,
                                        can_save_clip,
                                        finishing_progress,
                                    ),
                                    NavPage::Library => self.ui_history(
                                        ui,
                                        &settings,
                                        &all_history,
                                        &wav_cache,
                                        &thumb_cache,
                                        &storage_cache,
                                    ),
                                    NavPage::WhatsNew if version::PREVIEW => self.ui_whats_new(ui),
                                    _ => unreachable!("invalid workspace page"),
                                });
                        },
                    );
                });
            });
        if self.page.is_setting() {
            let capturing = rec_hk.is_some() || pad_capturing;
            self.settings_dialog(ctx, capturing, |app, ui| match app.page {
                NavPage::Video | NavPage::Storage => app.ui_capture(ui, &settings, &video_status, &storage_cache),
                NavPage::Capture => {
                    theme::group(ui, |ui| app.ui_capture(ui, &settings, &video_status, &storage_cache));
                }
                NavPage::Audio => {
                    ui.horizontal(|ui| {
                        if secondary_button(ui, Some(Icon::Refresh), "Refresh devices", 30.).clicked() {
                            app.ctrl.lock().engine.refresh_devices();
                            app.flash("Audio device list refreshed.");
                        }
                    });
                    ui.add_space(10.);
                    app.capture_audio(ui, &settings, &devices, &telemetry);
                }
                NavPage::Detection => app.ui_detection(ui, &settings),
                NavPage::Voice => app.ui_voice_detection(ui, &settings, voice_ready, voice_loading),
                NavPage::Settings(SettingsTab::Games) => {
                    app.ui_games(ui, &settings, game.as_deref())
                }
                NavPage::Settings(SettingsTab::Shortcuts) => {
                    app.ui_shortcuts(ui, &settings, &rec_hk, pad_capturing)
                }
                NavPage::Settings(SettingsTab::Notifications) => {
                    app.ui_notification(ui, &settings, &devices, &telemetry)
                }
                NavPage::Settings(SettingsTab::General) => {
                    app.ui_general(ui, &settings, &update_state)
                }
                NavPage::Settings(SettingsTab::Labs) => {
                    theme::group(ui, |ui| {
                        let mut subs_on = settings.subtitles_lab;
                        let model_ready = crate::core::subtitles::is_model_installed();
                        let can_delete = crate::core::subtitles::model_can_delete();
                        let subs_note = if subs_on && model_ready {
                            "Word-by-word captions in the clip editor. Offline speech model installed."
                        } else if model_ready {
                            "Word-by-word captions in the clip editor. Offline speech model installed on this PC."
                        } else if subs_on {
                            "Word-by-word captions in the clip editor. Downloads the 488 MB offline speech model when you generate."
                        } else {
                            "Word-by-word captions in the clip editor. Uses a one-time 488 MB offline speech model."
                        };
                        setting_row(
                            ui,
                            "Subtitles",
                            Some(subs_note),
                            false,
                            true,
                            |ui| {
                                if toggle_switch(ui, &mut subs_on).changed() {
                                    if subs_on {
                                        if model_ready {
                                            app.ctrl.lock().mutate_settings(|s| s.subtitles_lab = true);
                                        } else {
                                            app.subtitles_lab_modal = Some(SubtitlesLabModal::Confirm);
                                        }
                                    } else {
                                        app.ctrl.lock().mutate_settings(|s| s.subtitles_lab = false);
                                    }
                                }
                                if can_delete {
                                    ui.add_space(6.);
                                    if secondary_button(ui, Some(Icon::Trash), "Delete model", 28.)
                                        .on_hover_text("Delete the downloaded offline speech model to free disk space")
                                        .clicked()
                                    {
                                        app.subtitles_lab_modal = Some(SubtitlesLabModal::ConfirmDelete {
                                            size_mb: crate::core::subtitles::model_disk_size_mb(),
                                        });
                                    }
                                }
                            },
                        );
                        let mut awake = settings.voice_always_awake;
                        setting_row(
                            ui,
                            "Keep voice recognition active",
                            Some("May catch more commands after silence. Uses more CPU while you’re quiet."),
                            false,
                            true,
                            |ui| {
                                if toggle_switch(ui, &mut awake).changed() {
                                    app.ctrl.lock().mutate_settings(|s| s.voice_always_awake = awake);
                                }
                            },
                        );
                        let mut lite = settings.voice_lite_mode;
                        setting_row(
                            ui,
                            "Light voice mode",
                            Some("Uses about half the memory and hears \"clip that\" more often. May save a clip by accident now and then. Phrases you add yourself work less reliably."),
                            false,
                            true,
                            |ui| {
                                if toggle_switch(ui, &mut lite).changed() {
                                    app.ctrl.lock().mutate_settings(|s| s.voice_lite_mode = lite);
                                }
                            },
                        );
                        let mut exclude_mic = settings.exclude_mic_from_clips;
                        setting_row(
                            ui,
                            "Exclude mic from saved clips",
                            Some("Still listens for voice commands and sounds, without recording your voice."),
                            false,
                            false,
                            |ui| {
                                if toggle_switch(ui, &mut exclude_mic).changed() {
                                    app.ctrl.lock().mutate_settings(|s| s.exclude_mic_from_clips = exclude_mic);
                                }
                            },
                        );
                    });
                }
                NavPage::WhatsNew => app.ui_whats_new(ui),
                _ => unreachable!(),
            });
        }
        #[cfg(debug_assertions)]
        if version::design_preview() && before_nav != self.page && !cfg!(test) {
            if let Ok(data) = serde_json::to_vec(&self.page) {
                let _ = std::fs::write(version::data_dir().join("page.json"), data);
            }
        }
        if (rec_hk.is_some()
            || pad_capturing
            || before_nav == NavPage::Settings(SettingsTab::Shortcuts))
            && self.page != NavPage::Settings(SettingsTab::Shortcuts)
        {
            self.cancel_shortcut_capture();
        }

        if self.player.is_none()
            && winutil::restore_keyboard_focus_if_foreground(self.bridge.ensure_hwnd())
        {
            ctx.request_repaint();
        }

        // Modals

        if let Some(viewer) = &mut self.screenshot_preview {
            if viewer.show(ctx, &self.bridge) {
                self.screenshot_preview = None;
            }
        }
        self.ui_suspended_restore_modal(ctx);
        self.confirm_selection(ctx);
        self.ui_rename_clip(ctx);
        self.ui_assign_game(ctx);
        self.ui_delete_unsaved_modal(ctx);
        self.ui_phrases_modal(ctx, &settings);
        self.ui_privacy_modal(ctx);
        self.ui_subtitles_lab_modal(ctx);
        self.ui_setup_modal(ctx, &settings, &devices, &telemetry);
        let pending = self.ctrl.lock().confirm_recording_change();
        if pending {
            let mut apply = false;
            let mut cancel = false;
            let dialog = egui::Modal::new(egui::Id::new("recording_change"))
                .frame(theme::question_frame())
                .show(ctx, |ui| {
                    ui.set_width(390.);
                    ui.spacing_mut().item_spacing.y = 14.;
                    ui.label(theme::title(ui.ctx(), "Stop recording to apply this change?", 17., 17.));
                    ui.label(RichText::new("Your recording will be saved to the Library before the setting changes.").color(col_t2()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        apply = danger_button(ui, None, "Stop and apply", 32.).clicked();
                        cancel = secondary_button(ui, None, "Keep recording", 32.).clicked();
                    });
                });
            if apply || cancel || dialog.should_close() {
                self.ctrl.lock().resolve_recording_change(apply);
            }
        }
        if self.setup_modal.is_none()
            && self.player.is_none()
            && ctx.input(|i| !i.raw.hovered_files.is_empty())
        {
            paint_drop_hint(ctx);
        }
    }
}

impl ClipItApp {
    fn ui_sidebar_updates(
        &mut self,
        ui: &mut egui::Ui,
        update_state: &UpdateState,
        auto_install: bool,
    ) {
        let now = Instant::now();
        let checking = manual_check_visible(update_state, self.manual_update_started_at, now);
        let display_state = if checking {
            UpdateState::Checking { manual: true }
        } else {
            update_state.clone()
        };
        let rotation = self
            .manual_update_started_at
            .map(|start| update_spin_rotation(start, now))
            .unwrap_or(0.0);
        if checking {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
        } else if self
            .manual_update_started_at
            .is_some_and(|start| now >= start + UPDATE_CHECK_FEEDBACK)
        {
            self.manual_update_started_at = None;
        }
        let mut announce = std::mem::take(&mut self.show_update_popup_once);
        if let UpdateState::ReadyToInstall {
            version,
            startup_ready,
            ..
        } = &display_state
        {
            if self.announced_update_version.as_deref() != Some(version.as_str()) {
                self.announced_update_version = Some(version.clone());
                announce = !(auto_install && *startup_ready);
            }
        } else if version::is_portable() {
            if let UpdateState::Available(info) = &display_state {
                if self.announced_update_version.as_deref() != Some(info.version.as_str()) {
                    self.announced_update_version = Some(info.version.clone());
                    announce = true;
                }
            }
        }

        let hint = if checking {
            "Checking for updates…"
        } else if matches!(&display_state, UpdateState::ReadyToInstall { .. }) {
            "Update ready"
        } else if version::is_portable() && matches!(&display_state, UpdateState::Available(_)) {
            "Update available"
        } else {
            "Check for updates"
        };
        let success = matches!(&display_state, UpdateState::UpToDate { .. })
            && self.up_to_date_until.is_some_and(|end| end > now);
        let button = sidebar_update_footer(ui, hint, success, checking, rotation);
        let popup_id = button.id.with("update-popover");
        if checking {
            return;
        }
        if button.clicked() {
            let opening = !ui.memory(|mem| mem.is_popup_open(popup_id));
            ui.memory_mut(|mem| mem.toggle_popup(popup_id));
            if opening {
                self.up_to_date_until = None;
                if self.check_for_updates(&display_state) {
                    ui.ctx().request_repaint();
                    return;
                }
            }
        } else if announce {
            ui.memory_mut(|mem| mem.open_popup(popup_id));
        }

        if matches!(&display_state, UpdateState::UpToDate { .. }) {
            if ui.memory(|mem| mem.is_popup_open(popup_id)) {
                ui.memory_mut(|mem| mem.close_popup());
                self.up_to_date_until = Some(now + Duration::from_secs(3));
                ui.ctx().request_repaint();
            }
            return;
        }
        match update_popover(ui, popup_id, &button, &display_state) {
            Some(UpdatePopoverAction::Download) => self.ctrl.lock().updater.download_latest(),
            Some(UpdatePopoverAction::Restart) => self.trigger_restart_update(),
            Some(UpdatePopoverAction::OpenPage(url)) => {
                winutil::open_url(&url);
            }
            None => {}
        }
    }

    fn settings_dialog(
        &mut self,
        ctx: &egui::Context,
        capturing: bool,
        body: impl FnOnce(&mut Self, &mut egui::Ui),
    ) {
        let nested = self.phrase_editor.is_some()
            || self.setup_modal.is_some()
            || self.privacy_open
            || self.subtitles_lab_modal.is_some();
        let size = (ctx.screen_rect().size() - Vec2::new(72., 64.)).min(Vec2::new(1000., 668.));
        let mut close = false;
        let was_searching = !self.settings_search.is_empty();
        let modal = egui::Modal::new(egui::Id::new("preferences"))
            .backdrop_color(Color32::from_black_alpha(163))
            .frame(
                egui::Frame::new()
                    .fill(theme::tone(
                        theme::look(
                            Color32::from_rgb(0x16, 0x13, 0x1A),
                            Color32::from_rgb(24, 25, 30),
                        ),
                        Color32::from_rgb(255, 255, 255),
                    ))
                    .stroke(Stroke::new(1.0_f32, col_line2()))
                    .shadow(if theme::fresh() {
                        theme::float_shadow()
                    } else {
                        egui::Shadow::NONE
                    })
                    .corner_radius(theme::look(20, 16)),
            )
            .show(ctx, |ui| {
                ui.set_min_size(size);
                ui.set_max_size(size);
                let bounds = Rect::from_min_size(ui.min_rect().min, size);
                let split = bounds.left() + if size.x < 900. { 196. } else { 218. };
                let rail = bounds.with_max_x(split);
                ui.painter().rect_filled(
                    rail,
                    CornerRadius {
                        nw: theme::look(19, 15),
                        sw: theme::look(19, 15),
                        ne: 0,
                        se: 0,
                    },
                    theme::tone(
                        theme::look(
                            Color32::from_rgb(0x11, 0x0E, 0x14),
                            Color32::from_rgb(17, 18, 22),
                        ),
                        theme::look(
                            Color32::from_rgb(0xF8, 0xF1, 0xEB),
                            Color32::from_rgb(242, 243, 245),
                        ),
                    ),
                );
                ui.painter()
                    .vline(split, bounds.y_range(), Stroke::new(1.0_f32, col_line()));
                let layout = egui::Layout::top_down(egui::Align::LEFT);
                let mut nav = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rail.shrink2(Vec2::new(12., 14.)))
                        .layout(layout),
                );
                nav.spacing_mut().item_spacing.y = 3.;
                nav.add_space(4.);
                nav.horizontal(|ui| {
                    ui.add_space(6.);
                    ui.label(theme::title(ui.ctx(), "Settings", 20., 20.));
                });
                nav.add_space(10.);
                let field = nav.add(
                    egui::TextEdit::singleline(&mut self.settings_search)
                        .hint_text(if theme::fresh() {
                            RichText::new("Search settings").color(col_t3())
                        } else {
                            RichText::new("Search settings")
                        })
                        .margin(egui::Margin::symmetric(10, 8))
                        .desired_width(f32::INFINITY),
                );
                let enter = field.lost_focus() && nav.input(|i| i.key_pressed(egui::Key::Enter));
                nav.add_space(5.);
                let mut next = None;
                egui::ScrollArea::vertical()
                    .id_salt("categories")
                    .auto_shrink([false, false])
                    .show(&mut nav, |ui| {
                        let mut group = "";
                        for pref in PREFERENCES {
                            if !self.settings_search.is_empty()
                                && !pref.matches(&self.settings_search)
                            {
                                continue;
                            }
                            if group != pref.group {
                                group = pref.group;
                                ui.add_space(8.);
                                ui.horizontal(|ui| {
                                    ui.add_space(7.);
                                    ui.label(
                                        RichText::new(group.to_uppercase())
                                            .size(10.5)
                                            .strong()
                                            .color(col_t3()),
                                    );
                                });
                                ui.add_space(2.);
                            }
                            let active = self.page == pref.page;
                            let active_fill = theme::look(
                                col_acc_dim(),
                                theme::tone(
                                    Color32::from_rgb(60, 43, 35),
                                    Color32::from_rgb(251, 227, 214),
                                ),
                            );
                            let h = if size.y < 600. { 30. } else { 36. };
                            let (r, hit) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), h),
                                Sense::click(),
                            );
                            let hit = hit.on_hover_cursor(egui::CursorIcon::PointingHand);
                            if active || hit.hovered() || hit.has_focus() {
                                ui.painter().rect_filled(
                                    r,
                                    theme::look(10, 7),
                                    if active { active_fill } else { col_hover() },
                                );
                            }
                            let color = if active {
                                col_acc2()
                            } else if hit.hovered() {
                                col_t1()
                            } else {
                                theme::look(
                                    col_t2(),
                                    theme::tone(
                                        Color32::from_rgb(194, 194, 203),
                                        Color32::from_rgb(57, 62, 73),
                                    ),
                                )
                            };
                            paint_icon(
                                ui.painter(),
                                Rect::from_center_size(
                                    r.left_center() + Vec2::new(19., 0.),
                                    Vec2::splat(17.),
                                ),
                                pref.icon,
                                color,
                            );
                            ui.painter().text(
                                r.left_center() + Vec2::new(37., 0.),
                                Align2::LEFT_CENTER,
                                pref.title,
                                if theme::fresh() {
                                    theme::sidebar_font(ui.ctx(), 13.5)
                                } else {
                                    FontId::proportional(14.)
                                },
                                color,
                            );
                            hit.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::WidgetType::SelectableLabel,
                                    true,
                                    active,
                                    pref.title,
                                )
                            });
                            if hit.clicked() || (enter && next.is_none()) {
                                next = Some(pref.page);
                            }
                        }
                        if group.is_empty() {
                            ui.label("No matching settings");
                        }
                        if !self.settings_search.is_empty()
                            && ghost_button(ui, None, "Clear search", 28., false).clicked()
                        {
                            self.settings_search.clear();
                        }
                    });
                if let Some(page) = next {
                    ctx.memory_mut(|m| m.close_popup());
                    self.cancel_shortcut_capture();
                    self.status_banner = None;
                    self.settings_search.clear();
                    self.show_running_apps = false;
                    self.page = page;
                }
                let (title, note, icon) = PREFERENCES.iter().find(|p| p.page == self.page).map_or(
                    ("What's New", "What changed in each version.", Icon::Refresh),
                    |p| (p.title, p.note, p.icon),
                );
                let top = bounds.top();
                let inset = if size.x < 900. { 22. } else { 32. };
                let head = bounds.with_min_x(split).with_max_y(
                    top + if size.y < 600. || !theme::fresh() {
                        68.
                    } else {
                        88.
                    },
                );
                if theme::fresh() {
                    onboarding::header_glow(ui.painter(), head.shrink(1.));
                    let badge = Rect::from_center_size(
                        head.left_center() + Vec2::new(inset + 21., 0.),
                        Vec2::splat(42.),
                    );
                    ui.painter().rect(
                        badge,
                        13,
                        col_acc_dim(),
                        Stroke::new(1.0_f32, col_acc_line()),
                        StrokeKind::Inside,
                    );
                    paint_icon(ui.painter(), badge.shrink(11.), icon, col_acc2());
                    let words = head.left_center() + Vec2::new(inset + 56., 0.);
                    ui.painter().text(
                        words - Vec2::new(0., 10.),
                        Align2::LEFT_CENTER,
                        title,
                        theme::heading_font(ui.ctx(), 21.),
                        col_t1(),
                    );
                    ui.painter().text(
                        words + Vec2::new(0., 13.),
                        Align2::LEFT_CENTER,
                        note,
                        FontId::proportional(13.),
                        col_t2(),
                    );
                } else {
                    ui.painter().text(
                        head.left_center() + Vec2::new(inset, 0.),
                        Align2::LEFT_CENTER,
                        title,
                        FontId::proportional(22.),
                        col_t1(),
                    );
                    ui.painter().hline(
                        head.x_range(),
                        head.bottom(),
                        Stroke::new(1.0_f32, col_line()),
                    );
                }
                let center = head.right_center() - Vec2::new(34., 0.);
                let x = Rect::from_center_size(center, Vec2::splat(34.));
                let hit = ui
                    .interact(x, ui.id().with("close"), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                if hit.hovered() || hit.has_focus() {
                    ui.painter().rect_filled(x, 8, col_hover());
                }
                for dy in [-6., 6.] {
                    let v = Vec2::new(6., dy);
                    ui.painter()
                        .line_segment([center - v, center + v], Stroke::new(1.7_f32, col_t1()));
                }
                ui.painter().text(
                    center - Vec2::new(26., 0.),
                    Align2::RIGHT_CENTER,
                    "Esc",
                    FontId::proportional(12.),
                    col_t3(),
                );
                close = hit.on_hover_text("Close settings").clicked();
                let content = bounds
                    .with_min_x(split)
                    .with_min_y(head.bottom())
                    .shrink2(Vec2::new(inset, theme::look(0., 14.)));
                let mut pane =
                    ui.new_child(egui::UiBuilder::new().max_rect(content).layout(layout));
                pane.set_clip_rect(content);
                egui::ScrollArea::vertical()
                    .id_salt(("settings_body", self.page))
                    .auto_shrink([false, false])
                    .show(&mut pane, |ui| {
                        ui.set_width(ui.available_width());
                        if let Some((message, _)) = &self.status_banner {
                            ui.label(RichText::new(message).color(col_acc2()));
                        }
                        body(self, ui);
                        ui.add_space(theme::look(24., 14.));
                    });
            });
        if !nested && (close || !modal.any_popup_open) {
            if !capturing && modal.should_close() {
                if was_searching && !modal.backdrop_response.clicked() {
                    self.settings_search.clear();
                } else {
                    close = true;
                }
            }
            if close {
                ctx.memory_mut(|m| m.close_popup());
                self.cancel_shortcut_capture();
                self.last_setting = if self.page == NavPage::WhatsNew {
                    NavPage::Settings(SettingsTab::General)
                } else {
                    self.page
                };
                self.settings_search.clear();
                self.navigate(self.workspace);
            }
        }
    }

    fn cancel_pending_suspend(&mut self, resume_view: bool) {
        if self.pending_suspend.take().is_some() {
            if let Some(player) = self.player.as_mut() {
                if player.cancel_suspend(resume_view) {
                    self.pending_page = None;
                    self.pending_exit = None;
                }
            }
        }
    }

    fn finish_hidden_close(
        &mut self,
        ctx: &egui::Context,
        player: super::player::Player,
        delete: bool,
    ) {
        self.bridge.set_editing(false);
        if delete {
            self.pending_page = None;
            self.pending_exit = None;
            self.delete_selection = vec![player.entry.runtime_id];
        } else {
            if let Some(page) = self.pending_page.take() {
                self.page = page;
            }
            if let Some(exit) = self.pending_exit.take() {
                self.bridge.schedule_exit(exit);
            }
        }
        if player.full {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        drop(player);
        self.ctrl.lock().playing_clip = None;
    }

    fn finalize_suspended_player(&mut self, player: super::player::Player) {
        let keep_editor = self.bridge.editing()
            || player.is_editing()
            || self.pending_page.is_some()
            || self.pending_exit.is_some();
        if keep_editor {
            let pending_leave = self.pending_page.is_some() || self.pending_exit.is_some();
            self.bridge.set_editing(true);
            let suspended = player.into_suspended(pending_leave);
            self.ctrl.lock().playing_clip = Some(suspended.entry.runtime_id);
            self.suspended_editor = Some(suspended);
        } else {
            drop(player);
            self.ctrl.lock().playing_clip = None;
        }
    }

    fn begin_hide_player(&mut self, ctx: &egui::Context) {
        self.cancel_pending_suspend(false);
        let Some(mut player) = self.player.take() else {
            return;
        };
        match player.drain_for_suspend(ctx, &self.bridge) {
            super::player::Action::StayInEditor => {
                self.pending_page = None;
                self.pending_exit = None;
            }
            super::player::Action::Close => {
                self.finish_hidden_close(ctx, player, false);
                return;
            }
            super::player::Action::Delete => {
                self.finish_hidden_close(ctx, player, true);
                return;
            }
            super::player::Action::Stay => {}
        }
        let keep_editor = self.bridge.editing()
            || player.is_editing()
            || self.pending_page.is_some()
            || self.pending_exit.is_some();
        if !keep_editor {
            player.pause();
            drop(player);
            self.ctrl.lock().playing_clip = None;
            return;
        }
        if !player.is_loaded() {
            player.pause();
            self.finalize_suspended_player(player);
            return;
        }
        if let Some(token) = player.begin_suspend(ctx, &self.bridge) {
            self.pending_suspend = Some(PendingSuspend {
                token,
                started_at: Instant::now(),
                timed_out: false,
            });
            self.player = Some(player);
        } else {
            // Could not start the ordered flush handshake; keep the paused player
            // alive rather than risking loss of unsynced edits.
            log::warn!("Editor suspend handshake could not start; keeping paused editor alive");
            self.player = Some(player);
        }
    }

    fn poll_pending_suspend(&mut self, ctx: &egui::Context) {
        let Some(token) = self.pending_suspend.as_ref().map(|p| p.token) else {
            return;
        };
        let Some(player) = self.player.as_mut() else {
            self.pending_suspend = None;
            return;
        };
        match player.poll_suspend(token, ctx, &self.bridge) {
            super::player::SuspendPoll::Acked { stayed } => {
                self.pending_suspend = None;
                if stayed {
                    self.pending_page = None;
                    self.pending_exit = None;
                }
                if let Some(player) = self.player.take() {
                    self.finalize_suspended_player(player);
                }
                winutil::trim_working_set();
                self.bridge.settle_hidden_event_loop();
            }
            super::player::SuspendPoll::Close => {
                self.pending_suspend = None;
                if let Some(player) = self.player.take() {
                    self.finish_hidden_close(ctx, player, false);
                }
                winutil::trim_working_set();
                self.bridge.settle_hidden_event_loop();
            }
            super::player::SuspendPoll::Delete => {
                self.pending_suspend = None;
                if let Some(player) = self.player.take() {
                    self.finish_hidden_close(ctx, player, true);
                }
                winutil::trim_working_set();
                self.bridge.settle_hidden_event_loop();
            }
            super::player::SuspendPoll::Waiting => {
                if let Some(pending) = self.pending_suspend.as_mut() {
                    if !pending.timed_out
                        && pending.started_at.elapsed() >= super::player::SUSPEND_ACK_TIMEOUT
                    {
                        pending.timed_out = true;
                        log::warn!(
                            "Editor suspend ack timed out; keeping paused WebView alive to protect unsaved edits"
                        );
                        self.bridge.settle_hidden_event_loop();
                    }
                }
            }
        }
    }

    fn handle_suspended_restore_failure(
        &mut self,
        ctx: &egui::Context,
        mut suspended: super::player::SuspendedEditor,
        err: super::player::RestoreFailure,
    ) {
        if suspended.full {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        if suspended.has_unsaved_work() {
            suspended.restore_error = Some(err);
            self.bridge.set_editing(true);
            self.ctrl.lock().playing_clip = Some(suspended.entry.runtime_id);
            self.suspended_editor = Some(suspended);
            return;
        }
        self.bridge.set_editing(false);
        self.ctrl.lock().playing_clip = None;
        if let Some(page) = self.pending_page.take() {
            self.page = page;
        }
        if let Some(exit) = self.pending_exit.take() {
            self.bridge.schedule_exit(exit);
        }
        let notice = match err {
            super::player::RestoreFailure::Missing => "This clip is no longer available.",
            super::player::RestoreFailure::Replaced => {
                "This clip was replaced by a different file."
            }
            super::player::RestoreFailure::WebViewFailed(_) => "Couldn't reopen the clip editor.",
        };
        self.flash(notice);
    }

    fn ui_suspended_restore_modal(&mut self, ctx: &egui::Context) {
        let Some(suspended) = self.suspended_editor.as_ref() else {
            return;
        };
        let Some(err) = suspended.restore_error.as_ref() else {
            return;
        };
        let title = suspended.entry.display_title();
        let dirty = suspended.is_dirty();
        let active_export = suspended.has_active_export();
        let notice = suspended.pending_notice().map(str::to_owned);
        let (heading, body, discard_label) =
            suspended_restore_modal_copy(err, &title, dirty, active_export, self.pending_exit);

        let mut action = RestoreModalAction::None;
        egui::Modal::new(egui::Id::new("suspended_editor_restore"))
            .frame(theme::dialog_frame(22))
            .show(ctx, |ui| {
                ui.set_width(388.);
                ui.label(theme::title(ui.ctx(), heading, 20., 20.));
                ui.add_space(8.);
                ui.add(egui::Label::new(RichText::new(body).color(col_t2())).wrap());
                if dirty && active_export {
                    ui.add_space(6.);
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "An export is still running in the background and will finish even if you discard your draft.",
                            )
                            .size(12.0)
                            .color(col_acc()),
                        )
                        .wrap(),
                    );
                }
                if let Some(msg) = &notice {
                    ui.add_space(6.);
                    ui.add(
                        egui::Label::new(RichText::new(msg).size(12.0).color(col_acc())).wrap(),
                    );
                }
                ui.add_space(18.);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary_button(ui, None, "Retry", 34.).clicked() {
                        action = RestoreModalAction::Retry;
                    }
                    if danger_button(ui, None, discard_label, 34.).clicked() {
                        action = RestoreModalAction::Discard;
                    }
                });
            });

        match action {
            RestoreModalAction::Retry => {
                if let Some(suspended) = self.suspended_editor.as_mut() {
                    suspended.restore_error = None;
                }
                ctx.request_repaint();
            }
            RestoreModalAction::Discard => {
                let notice = self
                    .suspended_editor
                    .as_mut()
                    .and_then(|s| s.take_pending_notice());
                let was_full = self.suspended_editor.as_ref().is_some_and(|s| s.full);
                self.suspended_editor = None;
                self.ctrl.lock().playing_clip = None;
                self.bridge.set_editing(false);
                if was_full {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
                }
                if let Some(page) = self.pending_page.take() {
                    self.page = page;
                }
                if let Some(exit) = self.pending_exit.take() {
                    self.bridge.schedule_exit(exit);
                }
                if let Some(msg) = notice {
                    self.flash(msg);
                }
                ctx.request_repaint();
            }
            RestoreModalAction::None => {}
        }
    }

    fn close_visible_player(&mut self) {
        self.cancel_pending_suspend(false);
        if let Some(player) = self.player.take() {
            drop(player);
            self.ctrl.lock().playing_clip = None;
            // Tray cleanup already trims after releasing its thumbnail caches.
            winutil::trim_working_set();
        }
    }

    fn navigate(&mut self, page: NavPage) {
        if let Some(p) = self.player.as_mut() {
            if self.bridge.editing() || p.is_editing() {
                if self.pending_page.is_none() && self.pending_exit.is_none() && p.request_leave() {
                    self.pending_page = Some(page);
                }
                return;
            }
        }
        if self.suspended_editor.is_some() {
            return;
        }
        self.selected.clear();
        self.selecting = false;
        self.status_banner = None;
        self.show_running_apps = false;
        self.page = page;
        self.close_visible_player();
        self.preview_clip = None;
    }

    /// Open a file from Explorer on the Library page once nothing needs an answer first.
    fn open_pending_file(&mut self, ctx: &egui::Context) {
        let Some((entry, asked)) = self.pending_file.take() else {
            return;
        };
        if self.setup_modal.is_some()
            || self.suspended_editor.is_some()
            || self.phrase_editor.is_some()
            || self.privacy_open
            || self.subtitles_lab_modal.is_some()
            || self.asking_about_clips()
            || self.ctrl.lock().confirm_recording_change()
        {
            self.pending_file = Some((entry, asked));
            return;
        }
        if let Some(viewer) = &mut self.screenshot_preview {
            match viewer.give_way(asked) {
                Some(true) => {
                    self.screenshot_preview = None;
                    self.bridge.set_editing(false);
                }
                Some(false) => return,
                None => {
                    // Still saving or copying means the question hasn't been asked yet.
                    self.pending_file = Some((entry, viewer.asking_to_discard()));
                    return;
                }
            }
        }
        let mut full = false;
        if let Some(player) = &self.player {
            if super::player::same_path(&player.entry.file, &entry.file) {
                return;
            }
            full = player.full;
        }
        if !asked || self.player.is_none() {
            self.navigate(NavPage::Library);
        }
        if self.player.is_some() {
            // Still open means it has unsaved edits. Choosing to stay clears both of these.
            if self.pending_page.is_some() || self.pending_exit.is_some() {
                self.pending_file = Some((entry, true));
            }
            return;
        }
        if full {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        if entry.is_screenshot() {
            self.screenshot_preview = Some(super::screenshot_editor::Viewer::new(entry, false));
        } else {
            self.preview_clip = Some(entry);
            self.opened_from_windows = true;
        }
        ctx.request_repaint();
    }

    fn view_header(
        &self,
        ui: &mut egui::Ui,
        title: &str,
        subtitle: &str,
        right: impl FnOnce(&mut egui::Ui),
    ) {
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), header_height()),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = theme::look(0.0, 1.0);
                    ui.label(theme::title(ui.ctx(), title, 29., 24.));
                    ui.label(
                        RichText::new(subtitle)
                            .size(12.5)
                            .color(theme::look(col_t2(), col_t3())),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
            },
        );
        ui.add_space(16.0);
    }
}

/// Headings start with `#`. Every other line is a bullet.
fn show_note_lines(ui: &mut egui::Ui, lines: &[String]) {
    for line in lines {
        if let Some(heading) = line.strip_prefix('#') {
            ui.add(egui::Label::new(RichText::new(heading).strong().color(col_t1())).wrap());
        } else {
            ui.horizontal_top(|ui| {
                ui.label(RichText::new("•").size(14.0).color(col_acc()));
                ui.add(egui::Label::new(RichText::new(line).size(14.0).color(col_t2())).wrap());
            });
        }
    }
}

fn show_release_notes(ui: &mut egui::Ui, releases: &[whatsnew::ReleaseEntry]) {
    if releases.is_empty() {
        ui.label(RichText::new("No release notes are available.").color(col_t2()));
        return;
    }

    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 12.0;
        for release in releases {
            card_frame()
                .inner_margin(egui::Margin::symmetric(20, 16))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 7.0;
                    ui.horizontal(|ui| {
                        let name = if version::PREVIEW {
                            release.version.clone()
                        } else {
                            format!("v{}", release.version)
                        };
                        ui.label(theme::title(ui.ctx(), name, 17., 17.));
                        if release.version == version::VERSION {
                            chip_pill(ui, "Current", true, false);
                        }
                    });
                    ui.add_space(3.0);
                    show_note_lines(ui, &release.lines);
                });
        }
    });
}
