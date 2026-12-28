//! Pure-Rust `egui` desktop UI for Clip it!.
//! Draws the window and its pages in either look, on top of `src/core/`.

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
use crate::core::config::{self, audio_clips_folder, clean_phrase, quality_preset, hotkey_label, GameEntry, Settings, MAX_LOOKBACK_SECS};
use crate::core::controller::{recycle_clip_files, AppStatus, BulkRecycle, Controller};
use crate::core::engine::{
    loudness_meter, sound_names, SOUNDS,
};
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
    self, card_frame, centered_labels, check_chip, chip_pill, combo_box,
    danger_button, ghost_button, hotkey_button, icon_square_button,
    mini_level_meter, multi_combo_box, paint_clip_thumbnail, paint_hairline, paint_icon,
    panel_card, primary_button, secondary_button, setting_row,
    snapping_slider_u32, tick_item, text_button_row, toggle_switch, Icon, col_acc, col_acc2, col_acc_dim, col_acc_line,
    col_danger, col_bg, col_card, col_hover, col_line, col_line2, col_line3, radius_sm, col_raise, col_side, col_sub_bg, col_t1, col_t2, col_t3,
    col_warn, col_warn_bg,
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
    let (e_ctrl, e_alt, e_shift) = ctx.input(|i| (i.modifiers.ctrl, i.modifiers.alt, i.modifiers.shift));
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
    config::VIDEO_RESOLUTIONS.into_iter()
        .filter(|value| value.strip_suffix('p').and_then(|v| v.parse::<u32>().ok())
            .is_none_or(|limit| limit <= height))
        .map(|value| {
            let label = match value {
                "2160p" => "2160p (4K)",
                "native" => "Native",
                other => other,
            };
            (label, value)
        }).collect()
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
    theme::switcher(ui, CHOICE_WIDTH, current, &options.map(|(label, value)| (value, label)))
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
    if current == 25 { LEVELS } else { &LEVELS[..3] }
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
        _ => format!("Deletes in {} days", (seconds + clips::DAY - 1) / clips::DAY),
    };
    let galley = p.layout_no_wrap(label, FontId::proportional(12.0), col_warn());
    let badge = Rect::from_min_size(rect.min + Vec2::splat(8.0), Vec2::new(galley.size().x + 33.0, 23.0));
    p.rect_filled(badge, 5, col_warn_bg());
    p.rect_stroke(badge, 5, Stroke::new(1.0_f32, col_warn().gamma_multiply(0.55)), StrokeKind::Inside);
    let center = badge.left_center() + Vec2::new(13.0, 0.0);
    p.circle_stroke(center, 6.0, Stroke::new(1.2_f32, col_warn()));
    p.line_segment([center - Vec2::new(0.0, 3.4), center + Vec2::new(0.0, 0.8)], Stroke::new(1.4_f32, col_warn()));
    p.circle_filled(center + Vec2::new(0.0, 2.9), 0.85, col_warn());
    p.galley(badge.left_center() + Vec2::new(25.0, -galley.size().y / 2.0), galley, col_warn());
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
    let frame = card_frame().inner_margin(egui::Margin::same(margin))
        .stroke(Stroke::new(1.0_f32, if selected { col_acc() } else { idle }));
    if theme::fresh() { frame } else { frame.fill(col_bg()) }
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
    Preference{page:NavPage::Capture,group:"Capture",title:"Recording",note:"What gets saved, and how long each clip is.",icon:Icon::Record,keywords:"video mode audio only wav m4a flac length duration before after lookback long buffer drive disk ssd memory ram"},
    Preference{page:NavPage::Video,group:"Capture",title:"Quality",note:"How sharp clips and screenshots look.",icon:Icon::Quality,keywords:"video quality screenshot screen shot low medium high max display screen monitor resolution 360p 480p 720p 1080p 1440p 2160p 4k native fps frame rate format bitrate codec av1 hevc h264 mouse cursor"},
    Preference{page:NavPage::Audio,group:"Capture",title:"Audio",note:"Which sounds end up in your clips.",icon:Icon::Audio,keywords:"voice microphone speakers sound output input devices volume mic level headset headphones refresh"},
    Preference{page:NavPage::Storage,group:"Capture",title:"Storage",note:"Where clips live, and when old ones go.",icon:Icon::Folder,keywords:"screenshot screen shot copy clipboard paste library clips folder path location files disk space auto-delete cleanup recycle bin retention days copy videos automatically"},
    Preference{page:NavPage::Detection,group:"Clipping",title:"Detection",note:"The sounds that make a clip for you.",icon:Icon::Detection,keywords:"trigger sounds laughter sensitivity threshold timing sources cooldown calibration profiles auto-save automatic wait delay"},
    Preference{page:NavPage::Voice,group:"Clipping",title:"Voice commands",note:"Clip things just by saying so.",icon:Icon::Microphone,keywords:"speech phrases cancel clip offline screenshot screen shot picture png jpeg"},
    Preference{page:NavPage::Settings(SettingsTab::Games),group:"Clipping",title:"Games",note:"Let each game have its own sound settings.",icon:Icon::Games,keywords:"apps profiles game only monitor active ignore"},
    Preference{page:NavPage::Settings(SettingsTab::Shortcuts),group:"App",title:"Shortcuts",note:"Save the moment without leaving your game.",icon:Icon::Shortcuts,keywords:"screenshot screen shot video editor undo redo keys hotkey keyboard controller gamepad save pause"},
    Preference{page:NavPage::Settings(SettingsTab::Notifications),group:"App",title:"Notifications",note:"The popup you see when a clip is ready.",icon:Icon::Notification,keywords:"screenshot screen shot popup position size small medium large display monitor sound cues volume test exclude clips hide popups in games quiet fullscreen no popup blocked blocking protected netflix prevents recording"},
    Preference{page:NavPage::Settings(SettingsTab::General),group:"App",title:"General",note:"Looks, startup and updates.",icon:Icon::Gear,keywords:"theme dark light appearance tray icon status colors timer recording delete clips confirmation favorites startup start windows light tray startup minimized memory ram updates diagnostics logs setup version changelog release privacy policy data"},
    Preference{page:NavPage::Settings(SettingsTab::Labs),group:"App",title:"Labs",note:"Early experimental features. Some may not work right, change or go away.",icon:Icon::Labs,keywords:"new look design redesign style restart voice recognition commands silence sleep always awake listening cpu accuracy mic microphone exclude mute audio clips light lite model memory ram gpu video skip unchanged frames idle desktop"},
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

impl PhraseEditor {
    fn lists_mut(self, s: &mut Settings) -> (&mut Vec<String>, &mut Vec<String>) {
        match self {
            Self::Clips => (&mut s.custom_clip_phrases, &mut s.phrases_off),
            Self::Screenshots => (&mut s.custom_screenshot_phrases, &mut s.screenshot_phrases_off),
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
    let now = if settings.audio_clip_length <= 60 { " You keep 1 minute or less, so it isn't needed right now." } else { "" };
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
            let since = if before.is_some() && winutil::animations_enabled() { now } else { now - TIME };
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
    fn new(running: bool, recording: Option<&str>, save: Option<bool>, record: Option<bool>) -> Self {
        if let Some(state) = recording {
            return Self { save, stop: Some(state != "Saving\u{2026}"), ..Self::default() };
        }
        let desktop = record.map(|desktop| if desktop || !running { "Record desktop" } else { "Record" });
        if running {
            Self { pause: true, save, record: desktop, ..Self::default() }
        } else {
            Self { resume: true, record: desktop, ..Self::default() }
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
                let a_size = sizes.get(&a.file).copied().flatten().map(|(bytes, _)| bytes);
                let b_size = sizes.get(&b.file).copied().flatten().map(|(bytes, _)| bytes);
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
    fn filter(&mut self, entries: &mut Vec<usize>, history: &[HistoryEntry], today: chrono::NaiveDate) {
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
        let focus = shortcuts && ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F));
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
        painter.rect_stroke(rect, radius_sm(), Stroke::new(1.0_f32, if focused { col_acc() } else { col_line2() }), StrokeKind::Inside);
        let center = rect.left_center() + Vec2::new(15.0, -1.0);
        let line = Stroke::new(1.5_f32, col_t2());
        painter.circle_stroke(center, 5.0, line);
        painter.line_segment([center + Vec2::splat(3.5), center + Vec2::splat(7.0)], line);
        let inner = rect.shrink2(Vec2::new(29.0, 2.0));
        let mut input = ui.new_child(egui::UiBuilder::new().max_rect(inner)
            .layout(egui::Layout::left_to_right(egui::Align::Center)));
        let response = input.add(egui::TextEdit::singleline(&mut self.query)
            .id(id).frame(false).desired_width(inner.width()).char_limit(160)
            .vertical_align(egui::Align::Center)
            .hint_text(RichText::new("Search title, app or date").color(col_t2())))
            .on_hover_text("Search clips (Ctrl+F)");
        // egui releases keyboard focus before dispatching Escape to a text field.
        if shortcuts && (focused || response.lost_focus())
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.query.clear();
        }
        if !self.query.is_empty() {
            let c = rect.right_center() - Vec2::new(15.0, 0.0);
            let clear = ui.interact(Rect::from_center_size(c, Vec2::splat(24.0)), id.with("clear"), Sense::click())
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
        AppStatus::Blocked => Some("Clipping is paused while an open app prevents screen recording."),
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
    selected.iter().filter(|name| connected.contains(name)).count()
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
fn setup_words(step: u8, settings: &Settings, t: f32) -> ((String, String), &'static str, onboarding::Mood) {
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
            (words("Save the last", &length), "Clip it! is always ready, so you never miss the good part.", Mood::Calm)
        }
        1 => (words("Hear it", "all."), "Your mic, your game and your friends in voice chat.", Mood::Calm),
        2 => {
            let on = SOUNDS.iter().filter(|s| settings.defaults.sound_detection_enabled && settings.defaults.triggers.iter().any(|k| k == s.key)).collect::<Vec<_>>();
            let Some(sound) = on.get((t / 1.9) as usize % on.len().max(1)) else {
                return (words("Auto-clip", "is off."), "Pick a sound to clip moments automatically.", Mood::Calm);
            };
            let (word, mood) = match sound.key {
                "laughter" => ("laughs.", Mood::Happy),
                "cheering" => ("cheers.", Mood::Happy),
                "shouting" => ("shouts.", Mood::Wide),
                "screaming" => ("screams.", Mood::Wide),
                _ => ("gasps.", Mood::Wide),
            };
            (words("Auto-clip", word), "Pick the sounds that should save a clip.", mood)
        }
        3 => (words("Just say", "“clip that.”"), "Save a clip without touching your keyboard.", Mood::Calm),
        4 => (words("Clip it", "your way."), "Choose when to ask first and when to listen.", Mood::Calm),
        _ => (words("You’re", "all set."), "Here’s a quick recap. You can change any of this later.", Mood::Happy),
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
    response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, title));
    let lit = ui.ctx().animate_bool(response.id, selected);
    onboarding::card_back(ui, rect, lit, response.hovered() || response.has_focus());
    let painter = ui.painter();
    let left = rect.left() + 14.0;
    painter.text(Pos2::new(left, rect.center().y - 10.0), Align2::LEFT_CENTER, title, onboarding::font(ui.ctx(), 14.0, true), col_t1());
    painter.text(Pos2::new(left, rect.center().y + 11.0), Align2::LEFT_CENTER, subtitle, FontId::proportional(12.0), col_t2());
    response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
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
        if focused && !self.focused
            && self.last_check.is_some_and(|at| at.elapsed() >= Duration::from_secs(2))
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
            if new_path || !changed.is_empty() || (self.pending_full && self.sizes.len() != next.len()) {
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
        let full = self.last_check.is_none_or(|at| at.elapsed() >= Duration::from_secs(30));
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
            self.visible = Arc::new(history.iter().enumerate()
                .filter(|(_, e)| files.visible(e) && !hidden.contains(&e.runtime_id))
                .map(|(i, _)| i)
                .collect());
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
        if self.results.as_ref().is_none_or(|r| {
            r.query != search.query || r.today != today || r.filters != *filters
        }) {
            if !self.visible.is_empty()
                && !self.visible.iter().any(|&i| filters.game.matches(&history[i]))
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
        choices.into_iter().map(|fps| (fps_label(fps), fps)).collect(),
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
        (HistoryGameFilter::All, true) => Some("Only clips matching your search are included.".into()),
        (f, false) => Some(format!("Only {} clips are included.", f.label())),
        (f, true) => Some(format!("Only {} clips matching your search are included.", f.label())),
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
        (true, Some(super::bridge::ExitAction::Restart | super::bridge::ExitAction::Relaunch)) => "Discard & Restart",
        (true, None) => "Discard edits",
        (false, Some(super::bridge::ExitAction::Quit)) => "Close & Quit",
        (false, Some(super::bridge::ExitAction::Restart | super::bridge::ExitAction::Relaunch)) => "Close & Restart",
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
                && checks.iter().any(|c| c.key == *key && c.ok == Some(false) && c.message == *message)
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
                game: HistoryGameFilter::from_setting(saved_settings.library_game_filter.as_deref()),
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
            selecting:false,
            game_query:String::new(),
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
                        ui.available_width()
                            - if self.selecting_clips() {
                                0.
                            } else {
                                84.
                            },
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
                trigger.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Clip actions"));
                ui.painter().text(
                    dots.center(), Align2::CENTER_CENTER, "•••", FontId::proportional(15.), col_t2(),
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
                let side = if trigger.rect.bottom() + menu_height > ui.ctx().screen_rect().bottom() {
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
                                self.screenshot_preview = Some(super::screenshot_editor::Viewer::new(entry.clone(), true));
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
                ui.label(theme::title(ui.ctx(), format!("{} selected", self.selected.len()), 17., 17.));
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
                    if !self.selected.is_empty() && secondary_button(ui, None, "Assign game", 32.).clicked() {
                        self.assign_game = Some((self.selected.iter().copied().collect(), String::new(), true));
                    }
                    // The bulk delete targets exactly what the filters and search show.
                    let unsaved = visible.clone().filter(|e| !e.favorite && !e.is_manual_recording() && !e.is_edited() && !e.is_screenshot() && !e.is_imported());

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
                                        self.library_files.sizes.get(&e.file).copied().flatten().map(|(bytes, _)| bytes)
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
            if self.preview_clip.as_ref().is_some_and(|e| ids.contains(&e.runtime_id)) {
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
            let kind = if ids.len() > 1 { DeleteKind::Chosen } else { DeleteKind::Single };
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
        if version::design_preview(){
            self.ctrl.lock().tick_preview_toast();
            self.bridge.sync_toast_now();
        }
        let light=self.ctrl.lock().settings.read().light_mode;
        if !self.theme_applied || theme::light()!=light {
            self.theme_applied=true;
            theme::set_light(light);
            theme::apply_theme(ctx);
            if let Some(hwnd)=winutil::find_own_main_window(version::window_title()){
                winutil::style_dark_titlebar(hwnd,!light);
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
            if self.frames_rendered == 2 && self.bridge.take_opened_from_tray() && !self.bridge.is_hidden() {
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
                            .on_hover_text("Drops unfinished exports. Recordings and original clips are kept.")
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

        self.dismissed_warnings.filter(&mut health, all_history.last().map_or(0, |e| e.runtime_id));
        let window_focused = ctx.input(|i| i.focused);
        let needs_fast_repaint = (window_focused
            && (matches!(self.page, NavPage::Home | NavPage::Audio) || self.setup_modal.as_ref().is_some_and(|m| m.step == 1)))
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

        let dropped: Vec<_> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path.clone().unwrap_or_default()).collect());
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
            } else if p.was_replaced() && self.pending_page.is_none() && self.pending_exit.is_none() {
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
        if self.player.is_none() && self.suspended_editor.is_none() && !self.page.is_setting() && self.status_banner.is_none()
            && self.setup_modal.is_none() && self.delete_selection.is_empty() {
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
            ctx.layer_painter(egui::LayerId::background()).rect_filled(ctx.screen_rect(), 0, col_bg());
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
            .frame(egui::Frame::new().fill(if scenic { Color32::TRANSPARENT } else { col_bg() }).inner_margin(egui::Margin {
                left: 28,
                right: 28,
                top: 22,
                bottom: 24,
            }))
            .show(ctx, |ui| {
                if let Some(player) = self.player.as_mut() {
                    player.fit(ui.max_rect(), ctx.pixels_per_point());
                    return;
                }
                if let Some((msg, _)) = self.status_banner.as_ref().filter(|_| !self.page.is_setting()) {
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
                        app.look_setting(ui, &settings);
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
                        let mut skip = settings.skip_unchanged_frames;
                        setting_row(
                            ui,
                            "Skip unchanged frames",
                            Some("Uses less GPU when the screen is still. Audio keeps recording and motion is captured at your usual frame rate."),
                            false,
                            true,
                            |ui| {
                                if toggle_switch(ui, &mut skip).changed() {
                                    app.ctrl.lock().mutate_settings(|s| s.skip_unchanged_frames = skip);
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
        if self.setup_modal.is_none() && self.player.is_none() && ctx.input(|i| !i.raw.hovered_files.is_empty()) {
            paint_drop_hint(ctx);
        }
    }
}

impl ClipItApp {
    fn ui_sidebar_updates(&mut self, ui: &mut egui::Ui, update_state: &UpdateState, auto_install: bool) {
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
        if let UpdateState::ReadyToInstall { version, startup_ready, .. } = &display_state {
            if self.announced_update_version.as_deref() != Some(version.as_str()) {
                self.announced_update_version = Some(version.clone());
                announce = !(auto_install && *startup_ready);
            }
        }

        let hint = if checking {
            "Checking for updates…"
        } else if matches!(&display_state, UpdateState::ReadyToInstall { .. }) {
            "Update ready"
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
            None => {}
        }
    }

    fn settings_dialog(
        &mut self,
        ctx: &egui::Context,
        capturing: bool,
        body: impl FnOnce(&mut Self, &mut egui::Ui),
    ) {
        let nested = self.phrase_editor.is_some() || self.setup_modal.is_some() || self.privacy_open;
        let size = (ctx.screen_rect().size() - Vec2::new(72., 64.)).min(Vec2::new(1000., 668.));
        let mut close = false;
        let was_searching = !self.settings_search.is_empty();
        let modal = egui::Modal::new(egui::Id::new("preferences"))
            .backdrop_color(Color32::from_black_alpha(163))
            .frame(
                egui::Frame::new()
                    .fill(theme::tone(
                        theme::look(Color32::from_rgb(0x16, 0x13, 0x1A), Color32::from_rgb(24, 25, 30)),
                        Color32::from_rgb(255, 255, 255),
                    ))
                    .stroke(Stroke::new(1.0_f32, col_line2()))
                    .shadow(if theme::fresh() { theme::float_shadow() } else { egui::Shadow::NONE })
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
                        theme::look(Color32::from_rgb(0x11, 0x0E, 0x14), Color32::from_rgb(17, 18, 22)),
                        theme::look(Color32::from_rgb(0xF8, 0xF1, 0xEB), Color32::from_rgb(242, 243, 245)),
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
                        .hint_text(if theme::fresh() { RichText::new("Search settings").color(col_t3()) } else { RichText::new("Search settings") })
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
                            let active_fill = theme::look(col_acc_dim(),
                                theme::tone(Color32::from_rgb(60, 43, 35), Color32::from_rgb(251, 227, 214)));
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
                                theme::look(col_t2(), theme::tone(Color32::from_rgb(194, 194, 203), Color32::from_rgb(57, 62, 73)))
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
                                if theme::fresh() { theme::sidebar_font(ui.ctx(), 13.5) } else { FontId::proportional(14.) },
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
                let (title, note, icon) = PREFERENCES
                    .iter()
                    .find(|p| p.page == self.page)
                    .map_or(("What's New", "What changed in each version.", Icon::Refresh), |p| (p.title, p.note, p.icon));
                let top = bounds.top();
                let inset = if size.x < 900. { 22. } else { 32. };
                let head = bounds.with_min_x(split).with_max_y(top + if size.y < 600. || !theme::fresh() { 68. } else { 88. });
                if theme::fresh() {
                    onboarding::header_glow(ui.painter(), head.shrink(1.));
                    let badge = Rect::from_center_size(head.left_center() + Vec2::new(inset + 21., 0.), Vec2::splat(42.));
                    ui.painter().rect(badge, 13, col_acc_dim(), Stroke::new(1.0_f32, col_acc_line()), StrokeKind::Inside);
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
                    ui.painter().text(head.left_center() + Vec2::new(inset, 0.), Align2::LEFT_CENTER, title, FontId::proportional(22.), col_t1());
                    ui.painter().hline(head.x_range(), head.bottom(), Stroke::new(1.0_f32, col_line()));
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
            super::player::RestoreFailure::WebViewFailed(_) => {
                "Couldn't reopen the clip editor."
            }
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
        self.selecting=false;
        self.status_banner=None;
        self.show_running_apps = false;
        self.page = page;
        self.close_visible_player();
        self.preview_clip = None;
    }

    /// Open a file from Explorer on the Library page once nothing needs an answer first.
    fn open_pending_file(&mut self, ctx: &egui::Context) {
        let Some((entry, asked)) = self.pending_file.take() else { return };
        if self.setup_modal.is_some() || self.suspended_editor.is_some() || self.phrase_editor.is_some() || self.privacy_open
            || self.asking_about_clips() || self.ctrl.lock().confirm_recording_change()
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
                    ui.label(RichText::new(subtitle).size(12.5).color(theme::look(col_t2(), col_t3())));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), right);
            },
        );
        ui.add_space(16.0);
    }

    // ==================== HOME VIEW ====================

    #[allow(clippy::too_many_arguments)]
    fn ui_home(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        status: AppStatus,
        game: Option<&str>,
        telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
        health: &[crate::core::controller::HealthCheck],
        history: &[HistoryEntry],
        visible: &[usize],
        wav_cache: &clips::WavEnvelopeCache,
        thumb_cache: &clips::VideoThumbnailCache,
        can_save_clip: bool,
        finishing_progress: Option<(usize, u32)>,
    ) {
        let seconds = settings.audio_clip_length;
        const READY: &str = "Ready to clip";
        let fresh = theme::fresh();
        let good = theme::look(col_acc(), Color32::from_rgb(89, 210, 154));
        let (label, color) = match status {
            _ if self.preview_recording => (READY, good),
            AppStatus::Waiting => theme::look(("Waiting for a game", col_acc()), ("Waiting for game", col_warn())),
            AppStatus::Blocked => ("Clipping paused", col_warn()),
            AppStatus::Paused => theme::look(("Clip it! is paused", col_acc()), ("Paused", col_t3())),
            AppStatus::Listening => {
                let c = self.ctrl.lock();
                let now = c.engine.recorder.now_secs();
                let window = now - f64::from(seconds)..now;
                let range = if settings.use_video_mode() {
                    c.video_recorder.buffered_range(window)
                } else {
                    c.engine
                        .recorder
                        .buffered_range_for(window, !settings.exclude_mic_from_clips)
                };
                if settings.use_video_mode() && c.video_recorder.status().error.is_some()
                    || range.as_ref().is_some_and(|r| now - r.end > 1.0)
                {
                    ("Capture interrupted", col_danger())
                } else if range.is_none() {
                    ("Starting capture", theme::look(col_acc(), col_warn()))
                } else {
                    (READY, good)
                }
            }
        };
        let sources = build_sources_summary(settings, telemetry);
        let mode = if settings.use_video_mode() {
            "Screen + audio"
        } else {
            "Audio only"
        };
        let detail = finishing_progress
            .map(finishing_progress_label)
            .unwrap_or_else(|| {
                format!(
                    "{}{}  ·  {}  ·  {} lookback",
                    game.map_or(String::new(), |g| format!("{g}  ·  ")),
                    mode,
                    sources,
                    clip_length_label(seconds)
                )
            });
        let running = settings.running || self.preview_recording;
        let live = label == READY;
        let recording = self.ctrl.lock().recording_label();
        let desktop_record = !settings.use_video_mode() || status != AppStatus::Listening;
        let offer_record = (desktop_record || live)
            && status != AppStatus::Blocked
            && !version::design_preview();
        let actions = HomeActions::new(
            running,
            recording.as_deref(),
            (status == AppStatus::Listening || self.preview_recording)
                .then_some(can_save_clip || self.preview_recording),
            offer_record.then_some(desktop_record),
        );
        let mut start_record = false;
        let mut stop_record = false;
        if recording.is_some() { ui.ctx().request_repaint_after(Duration::from_millis(200)); }
        let preview = version::design_preview();
        let hotkey = hotkey_label(&settings.hotkey);
        let wide = ui.available_width() > 780.;
        let mut toggle = false;
        let mut save = false;
        let save_id = ui.id().with("last_home_save");
        // Seed feedback from the complete history, before asynchronous file checks.
        let newest = self.history_snapshot.as_ref().and_then(|(_, entries)| entries.last());
        let latest = newest.map(|e| e.runtime_id);
        let now = ui.input(|i| i.time);
        let (prior, mut feedback) = ui
            .data_mut(|d| d.get_temp::<(Option<u64>, f64)>(save_id))
            .unwrap_or((latest, -10.));
        if latest > prior
            && newest

                .is_some_and(|e| e.status == "saved" && !e.is_edited())
        {
            feedback = now;
        }
        let saved = recording.is_none() && now - feedback < 1.7;
        let stop = theme::look(".", "");
        let headline = if let Some(text) = &recording {
            text.clone()
        } else if saved {
            if preview {
                "Preview only"
            } else if newest.is_some_and(HistoryEntry::is_manual_recording) {
                "Recording saved"
            } else if newest.is_some_and(HistoryEntry::is_screenshot) {
                "Screenshot taken"
            } else {
                "Clip saved"
            }
            .to_owned() + stop
        } else {
            format!("{label}{stop}")
        };
        let color = if !fresh { color } else if recording.is_some() { col_danger() } else if saved { col_acc() } else { color };
        let detail = if saved && preview {
            "No file was written".to_owned()
        } else {
            detail
        };
        let recent: Vec<_> = visible.iter().rev().take(3).map(|&i| &history[i]).collect();
        let width = ui.available_width();
        let split = width >= 860. && recent.len() >= 3;
        let gap = 22.;
        // Two 16:9 previews plus the extra footer line up with the large preview.
        let lead = if split {
            ((width - gap) * 2. + theme::look((52. + CLIP_PADDING + gap) * 16. / 9. - CLIP_PADDING, (62. + gap) * 16. / 9.)) / 3.
        } else {
            width
        };
        let side = width - lead - gap;

        let level = telemetry
            .values()
            .filter(|s| s.alive.elapsed().as_secs() < 2)
            .map(|s| loudness_meter(s.volume))
            .fold(0.0_f32, f32::max);
        let level = if self.preview_recording {
            0.48 + 0.22 * (now as f32 * 3.8).sin()
        } else {
            level
        };
        let level = ui.ctx().animate_value_with_time(ui.id().with("level"), level, 0.12);
        if fresh {
            ui.add_space(if wide { 10. } else { 0. });
            let (hero, _) = ui.allocate_exact_size(Vec2::new(width, 158.), Sense::hover());
            let stage = if wide { 214. } else { 164. };
            let scout = Pos2::new(hero.left() + stage * 0.5, hero.center().y + 4.);
            let awake = running || recording.is_some();
            if let Some(cue) = onboarding::buddy(ui, scout, stage * 0.62, level, awake, saved) {
                sounds::play_chime(settings.sound_volume, &settings.sound_device, cue);
            }
            let column = hero.with_min_x(hero.left() + stage + if wide { 20. } else { 10. });
            let title = onboarding::headline(
                ui.painter(),
                column.min + Vec2::new(0., 2.),
                column.width(),
                if wide { 42. } else { 34. },
                &headline,
                color,
            );
            let line = ui.painter().layout_job({
                let mut job = egui::text::LayoutJob::simple_singleline(detail, FontId::proportional(13.5), col_t2());
                job.wrap = egui::text::TextWrapping::truncate_at_width(column.width());
                job
            });
            ui.painter().galley(Pos2::new(column.left() + 1., column.top() + 62.), line, col_t2());
            if preview && self.preview_recording && !saved {
                ui.painter().text(
                    title.right_center() + Vec2::new(12., 4.),
                    Align2::LEFT_CENTER,
                    "Preview",
                    FontId::proportional(12.),
                    col_t3(),
                );
            }
            // Hold the key on screen down long enough to see, however short the real press was.
            let press_id = ui.id().with("shortcut_press");
            let (seen, mut until) = ui.data(|d| d.get_temp::<(u32, f64)>(press_id)).unwrap_or((self.hotkey_presses, 0.));
            if seen != self.hotkey_presses {
                until = now + 0.15;
            }
            ui.data_mut(|d| d.insert_temp(press_id, (self.hotkey_presses, until)));
            let shortcut_held = now < until;
            if shortcut_held {
                ui.ctx().request_repaint();
            }
            let bar = Rect::from_min_size(Pos2::new(column.left(), column.top() + 100.), Vec2::new(column.width(), 44.));
            ui.scope_builder(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                ui.spacing_mut().item_spacing.x = 10.;
                use onboarding::key_button;
                if actions.resume {
                    toggle = key_button(ui, None, "Resume", 146., true, false).clicked();
                }
                if let Some(enabled) = actions.save {
                    let mut action = |label: &str, width: f32, held: bool| {
                        save |= ui
                            .add_enabled_ui(enabled, |ui| key_button(ui, None, label, width, true, held))
                            .inner
                            .on_disabled_hover_text(save_disabled_reason(status))
                            .clicked();
                    };
                    action("Save clip", 146., false);
                    if !settings.hotkey.is_empty() && wide {
                        action(&hotkey, 48., shortcut_held);
                    }
                }
                if let Some(enabled) = actions.stop {
                    stop_record = ui.add_enabled_ui(enabled, |ui| key_button(ui, None, "Stop", 0., false, false)).inner.clicked();
                }
                if let Some(label) = actions.record {
                    start_record = key_button(ui, None, label, 0., false, false).clicked();
                }
                if actions.pause {
                    toggle = key_button(ui, Some(Icon::Pause), "Pause", 0., false, false).clicked();
                }
            });
        } else {
            ui.add_space(if wide { 20. } else { 8. });
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = if split { gap } else { 0. };
                ui.allocate_ui_with_layout(
                    Vec2::new(width, 70.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing.x = 12.;
                        let (mark, _) = ui.allocate_exact_size(Vec2::splat(64.), Sense::hover());
                        let p = ui.painter();
                        if saved {
                            let c = mark.center();
                            p.circle_filled(c, 25., col_acc());
                            p.add(egui::Shape::line(
                                vec![
                                    c + Vec2::new(-11., 0.),
                                    c + Vec2::new(-3., 8.),
                                    c + Vec2::new(12., -8.),
                                ],
                                Stroke::new(3.5_f32, col_bg()),
                            ));
                        } else {
                            // The two tallest strokes double as the pause symbol.
                            for (i, base) in [5., 12., 22., 40., 24., 13., 28., 36., 18., 10., 5.]
                                .into_iter()
                                .enumerate()
                            {
                                let center = mark.center() + Vec2::new((i as f32 - 5.) * 5.7, 0.);
                                let height = if live {
                                    let phase = (now as f32 * 9. + i as f32 * 1.6).sin();
                                    base * (0.45 + level * (0.78 + 0.35 * phase))
                                } else if i == 4 || i == 6 {
                                    32.
                                } else {
                                    4.
                                };
                                let ink = if live {
                                    col_acc2()
                                } else if i == 4 || i == 6 {
                                    color
                                } else {
                                    col_line3()
                                };
                                p.rect_filled(
                                    Rect::from_center_size(center, Vec2::new(4., height.max(4.))),
                                    2,
                                    ink,
                                );
                            }
                        }
                        let action_space = if recording.is_some() {
                            if status == AppStatus::Listening { 274. } else { 120. }
                        } else if offer_record && running && live {
                            if desktop_record { 424. } else { 374. }
                        } else if offer_record { 330. } else if running { 286. } else { 160. };
                        let (text, _) = ui.allocate_exact_size(
                            Vec2::new((ui.available_width() - action_space).max(120.), 66.),
                            Sense::hover(),
                        );
                        if recording.as_ref().is_some_and(|s| s.starts_with("Recording")) {
                            ui.painter().circle_filled(mark.right_top() + Vec2::new(-4., 8.), 5., col_danger());
                        }
                        let title = ui.painter().text(
                            text.left_center(),
                            Align2::LEFT_CENTER,
                            &headline,
                            theme::sidebar_font(ui.ctx(), if headline.len() > 20 && text.width() < 380. {
                                (text.width() / (headline.len() as f32 * 0.55)).clamp(15., 26.)
                            } else if wide { 31. } else { 26. }),
                            col_t1(),
                        );
                        if preview && self.preview_recording && !saved {
                            ui.painter().text(
                                title.right_center() + Vec2::new(12., 2.),
                                Align2::LEFT_CENTER,
                                "Preview",
                                FontId::proportional(12.),
                                col_t3(),
                            );
                        }
                        ui.interact(text, ui.id().with("capture_details"), Sense::hover())
                            .on_hover_text(detail);

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.;
                            if actions.resume {
                                toggle = home_action(ui, "Resume").clicked();
                            }
                            if let Some(enabled) = actions.stop {
                                stop_record = ui.add_enabled_ui(enabled, |ui| secondary_button(ui, None, "Stop", 42.)).inner.clicked();
                            }
                            if actions.pause {
                                toggle = secondary_button(ui, Some(Icon::Pause), "Pause", 42.).clicked();
                            }
                            if let Some(label) = actions.record {
                                start_record = secondary_button(ui, None, label, 42.).clicked();
                            }
                            if let Some(enabled) = actions.save {
                                save = ui
                                    .add_enabled_ui(enabled, |ui| home_action(ui, "Save clip"))
                                    .inner
                                    .on_disabled_hover_text(save_disabled_reason(status))
                                    .on_hover_text(&hotkey)
                                    .clicked();
                            }
                        });
                    },
                );
            });
        }
        if start_record {
            let mut c = self.ctrl.lock();
            if desktop_record == (c.status() != AppStatus::Listening || !c.snapshot_settings().use_video_mode()) {
                c.start_manual();
            }
        }
        if stop_record { self.ctrl.lock().stop_manual(); }
        if toggle {
            if preview {
                self.preview_recording = !self.preview_recording;
            } else {
                self.ctrl.lock().mutate_settings(|s| s.running = !s.running);
            }
            feedback = -10.;
        }
        if save {
            if preview {
                feedback = now;
            } else {
                self.ctrl
                    .lock()
                    .clip_now("Manual", "button", Some("Manual clip"), true);
            }
        }
        ui.data_mut(|d| d.insert_temp(save_id, (latest.max(prior), feedback)));
        if fresh {
            ui.add_space(if wide { 12. } else { 4. });
        } else {
            ui.add_space(if wide { 22. } else { 10. });
            paint_hairline(ui, col_line());
        }

        // Optional compact health-check alert strip
        let bad_checks: Vec<_> = health.iter().filter(|h| h.ok == Some(false)).collect();
        if !bad_checks.is_empty() {
            ui.add_space(12.0);
            egui::Frame::new()
                .fill(col_warn_bg())
                .stroke(Stroke::new(1.0_f32, theme::look(
                    theme::tone(Color32::from_rgb(0x55, 0x40, 0x22), Color32::from_rgb(0xEB, 0xCF, 0x98)), Color32::from_rgb(0x46, 0x38, 0x22))))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin { left: 14, right: 6, top: 5, bottom: 5 })
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        let width = ui.available_width();
                        let joined = bad_checks
                            .iter()
                            .map(|h| h.message.as_str())
                            .collect::<Vec<_>>()
                            .join("  ·  ");
                        let text = ui.painter().layout(joined, FontId::proportional(12.), col_warn(), (width - 57.).max(1.));
                        let height = text.size().y.max(26.);
                        ui.set_height(height);
                        let (body, _) = ui.allocate_exact_size(Vec2::new(width - 26. - ui.spacing().item_spacing.x, height), Sense::hover());
                        let center = body.left_center();
                        paint_icon(ui.painter(), Rect::from_center_size(center + Vec2::new(7.5, 0.), Vec2::splat(15.)), Icon::Alert, col_warn());
                        ui.painter().galley(center + Vec2::new(23., -text.size().y * 0.5), text, col_warn());
                        if theme::close_button(ui, 26., "Dismiss warning", col_warn()).clicked() {
                            let id = history.last().map_or(0, |e| e.runtime_id);
                            for check in &bad_checks {
                                self.dismissed_warnings.0.insert(check.key, (check.message.clone(), id));
                            }
                        }
                    });
                });
        }

        if settings.look_card && !fresh {
            ui.add_space(16.);
            if let Some(yes) = onboarding::look_card(ui, recording.is_none()) {
                self.ctrl.lock().mutate_settings(|s| {
                    s.look_card = false;
                    s.new_look = yes;
                });
                if yes {
                    self.bridge.schedule_exit(super::bridge::ExitAction::Relaunch);
                } else {
                    onboarding::release_art(ui.ctx());
                }
            }
            ui.add_space(8.);
        }

        // The selection tools replace the headings in the same slot, so all
        // thumbnails and their click targets stay still as selection changes.
        self.selected.retain(|id| recent.iter().any(|e| e.runtime_id == *id));
        let heading_font = if fresh { theme::heading_font(ui.ctx(), 17.) } else { theme::sidebar_font(ui.ctx(), 18.) };
        let heading = |ui: &mut egui::Ui, label: &str| {
            ui.label(RichText::new(label).font(heading_font.clone()).color(col_t1()));
        };
        if !recent.is_empty() || !self.hidden_preview.is_empty() {
            ui.add_space(4.);
            let (slot, _) = ui.allocate_exact_size(Vec2::new(width, 46.), Sense::hover());
            let mut bar = ui.new_child(
                egui::UiBuilder::new().max_rect(slot).layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            if !self.selected.is_empty() {
                self.selection_bar(&mut bar, recent.iter().copied());
            } else {
                bar.allocate_ui_with_layout(
                    slot.size(),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        if !recent.is_empty() {
                            heading(ui, if recent[0].is_screenshot() { "Latest screenshot" } else { "Latest clip" });
                        }
                        if !self.hidden_preview.is_empty() && ui.button("Restore hidden preview clips").clicked() {
                            self.hidden_preview.clear();
                        }
                        if split {
                            ui.painter().text(
                                slot.left_center() + Vec2::new(lead + gap, 0.),
                                Align2::LEFT_CENTER,
                                "Earlier",
                                heading_font.clone(),
                                col_t1(),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ghost_button(ui, Some(Icon::ArrowRight), "Open Library", 28., false).clicked() {
                                self.navigate(NavPage::Library);
                            }
                        });
                    },
                );
            }
        }
        if recent.is_empty() {
            let note = match (running, status) {
                (false, _) => "Resume recording to capture your first clip.",
                (true, AppStatus::Waiting) => "Open a game to start recording your first moment.",
                (true, AppStatus::Blocked) => "Close or minimize the app preventing screen recording to resume.",
                (true, _) => "Use Save clip to keep your first moment.",
            };
            if fresh {
                onboarding::empty_state(ui, "No clips yet.", note, false);
            } else {
                ui.vertical_centered(|ui| {
                    ui.add_space(52.);
                    heading(ui, "No clips yet");
                    ui.label(RichText::new(note).color(col_t2()));
                });
            }
        } else if split {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                ui.allocate_ui_with_layout(
                    Vec2::new(lead, 0.),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(lead);
                        ui.spacing_mut().item_spacing = Vec2::new(8., 6.);
                        self.render_recording_card(ui, recent[0], lead, wav_cache, thumb_cache);
                    },
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(side, 0.),
                    egui::Layout::top_down(egui::Align::LEFT),
                    |ui| {
                        ui.set_width(side);
                        ui.spacing_mut().item_spacing = Vec2::new(8., 6.);
                        self.render_recording_card(ui, recent[1], side, wav_cache, thumb_cache);
                        ui.add_space(gap - 12.);
                        self.render_recording_card(ui, recent[2], side, wav_cache, thumb_cache);
                    },
                );
            });
        } else {
            let w = width.min(930.);
            self.render_recording_card(ui, recent[0], w, wav_cache, thumb_cache);
            if recent.len() > 1 {
                ui.add_space(12.);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 12.;
                    for clip in &recent[1..] {
                        self.render_recording_card(
                            ui,
                            clip,
                            (w - 12.) / 2.,
                            wav_cache,
                            thumb_cache,
                        );
                    }
                });
            }
        }
    }

    fn render_recording_card(
        &mut self,
        ui: &mut egui::Ui,
        entry: &HistoryEntry,
        width: f32,
        wav_cache: &clips::WavEnvelopeCache,
        thumb_cache: &clips::VideoThumbnailCache,
    ) {
        let exists = !entry.file.is_empty();

        let time = format_when(&entry.time);
        let meta = format!(
            "{} · {time}",
            clip_kind(entry)
        );

        // A vertical scope keeps the card contents vertical inside the horizontal grid.
        ui.allocate_ui_with_layout(
            Vec2::new(width, 0.0),
            egui::Layout::top_down(egui::Align::LEFT),
            |ui| {
                ui.set_width(width);
                clip_card(self.selected.contains(&entry.runtime_id))
                    .show(ui, |ui| {
                        let inner_width = ui.available_width();
                        ui.spacing_mut().item_spacing.y = 6.0;
                        let thumb_h = inner_width * 9.0 / 16.0;
                        self.recording_thumbnail(
                            ui,
                            entry,
                            Vec2::new(inner_width, thumb_h),
                            exists,
                            wav_cache,
                            thumb_cache,
                            None,
                        );
                        self.clip_footer(ui, entry, &meta, exists);
                    });
            },
        );
    }

    fn recording_thumbnail(
        &mut self,
        ui: &mut egui::Ui,
        entry: &HistoryEntry,
        size: Vec2,
        exists: bool,
        wav_cache: &clips::WavEnvelopeCache,
        thumb_cache: &clips::VideoThumbnailCache,
        expires_in: Option<i64>,
    ) {
        let format = clip_format(entry);
        let screenshot = entry.is_screenshot();
        let is_audio = crate::core::edit::is_audio(Path::new(&entry.file));
        let wave = if exists && is_audio {
            wav_cache.get_or_load(&entry.file).unwrap_or_default()
        } else {
            Vec::new()
        };
        let thumb = if exists && !is_audio {
            let display = size * ui.ctx().pixels_per_point();
            self.video_thumb_texture(ui.ctx(), thumb_cache, &entry.file, display)
        } else {
            None
        };
        let preview_available = if is_audio {
            !wave.is_empty()
        } else {
            thumb.is_some()
        };
        let selecting = self.selecting_clips();
        let sense = if exists || selecting {
            Sense::click()
        } else {
            Sense::hover()
        };
        // Imported files have no recorded length, so read it from the file itself.
        let length = if entry.length == 0 && exists && !screenshot {
            self.clip_lengths.get_or_load(&entry.file).unwrap_or(0)
        } else {
            entry.length
        };
        let (rect, response) = ui.allocate_exact_size(size, sense);
        paint_clip_thumbnail(
            ui.painter(),
            rect,
            is_audio,
            exists && preview_available && !selecting && !screenshot,
            &wave,
            thumb,
            format,
            &clip_duration(length),
            exists && response.hovered(),
            false,
        );
        if !preview_available {
            if screenshot {
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, "Screenshot",
                    FontId::proportional(14.), col_t2());
            } else {
                paint_library_preview_fallback(ui.painter(), rect, is_audio, exists);
            }
        }
        if selecting {
            let checked = self.selected.contains(&entry.runtime_id);
            let c = rect.left_top() + Vec2::splat(21.);
            ui.painter().circle_filled(
                c,
                11.,
                if checked {
                    col_acc()
                } else {
                    Color32::from_black_alpha(155)
                },
            );
            ui.painter()
                .circle_stroke(c, 11., Stroke::new(1.5_f32, Color32::WHITE));
            if checked {
                ui.painter().add(egui::Shape::line(
                    vec![
                        c + Vec2::new(-5., 0.),
                        c + Vec2::new(-1., 4.),
                        c + Vec2::new(6., -4.),
                    ],
                    Stroke::new(2.2_f32, col_bg()),
                ));
            }
            if response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
                && !self.selected.remove(&entry.runtime_id)
            {
                self.selected.insert(entry.runtime_id);
            }
            return;
        }
        let response = if let Some(seconds) = expires_in.filter(|s| *s <= 3 * clips::DAY) {
            paint_cleanup_warning(ui.painter(), rect, seconds);
            response.on_hover_text("Moves to the Recycle Bin. Click the heart to keep this clip.")
        } else {
            response
        };
        if exists
            && response
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .clicked()
        {
            if screenshot {
                self.screenshot_preview = Some(super::screenshot_editor::Viewer::new(entry.clone(), false));
            } else {
                self.preview_clip = Some(entry.clone());
            }
        }
    }

    // ==================== LIBRARY VIEW ====================

    fn cleanup_picker(&self, ui: &mut egui::Ui, settings: &Settings) {
        let label = |d| match d {
            7 => "7 days",
            14 => "14 days",
            30 => "30 days",
            _ => "Never",
        };
        let mut days = settings.cleanup_days;
        combo_box(ui, "auto_delete", CHOICE_WIDTH, label(days), |ui| {
            for value in [0, 7, 14, 30] {
                ui.selectable_value(&mut days, value, label(value));
            }
        });

        if days != settings.cleanup_days {
            self.ctrl.lock().mutate_settings(|s| s.cleanup_days = days);
        }
    }

    fn cleanup_setting(&self, ui: &mut egui::Ui, settings: &Settings) {
        let title = if settings.use_video_mode() {
            "Auto-delete new clips"
        } else {
            "Auto-delete new audio clips"
        };
        setting_row(ui, title,
            Some(if settings.cleanup_days == 0 {
                "Off: keeps all clips until you delete them."
            } else if !settings.use_video_mode() {
                "Only new audio and video clips go to the Recycle Bin. Manual recordings, favorites, screenshots and edited copies stay."
            } else {
                "Only new clips go to the Recycle Bin. Manual recordings, favorites, screenshots and edited copies stay."
            }),
            false, !theme::fresh(), |ui| self.cleanup_picker(ui, settings));
    }

    fn ui_history(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        history: &[HistoryEntry],
        wav_cache: &clips::WavEnvelopeCache,
        thumb_cache: &clips::VideoThumbnailCache,
        storage_cache: &clips::StorageCache,
    ) {
        let mut open_folder_clicked = false;

        let folder = audio_clips_folder(settings);
        let count = self.library_cache.visible.len();
        let header = ui.available_rect_before_wrap();
        ui.allocate_space(Vec2::new(ui.available_width(), header_height()));
        ui.add_space(theme::look(14., 16.));

        ui.scope(|ui| {
            let today = Local::now().date_naive();
            let has_clips = count != 0;
            if !has_clips {
                self.library_search = LibrarySearch::default();
            }
            let was_popup_open = self.library_game_popup_open;
            let mut popup_is_open = false;
            let mut prefs_changed = false;
            if has_clips {
                let width = ui.available_width();
                let inline = width >= 835.;
                let shortcuts = !self.page.is_setting() && !self.asking_about_clips() && self.screenshot_preview.is_none();
                if !inline {
                    self.library_search.field(ui, width, shortcuts);
                    ui.add_space(4.0);
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().interact_size.y = 29.0;
                    if inline {
                        self.library_search.field(ui, (width - 585.).min(420.), shortcuts);
                    }
                    let choices = &self.library_cache.results(
                        history,
                        &self.library_files.sizes,
                        &mut self.library_search,
                        today,
                        &mut self.library_filters,
                    ).choices;

                    theme::dropdown("library_game")
                        .width(156.)
                        .height(library_game_popup_height(choices.len()))
                        .truncate()
                        .selected_text(self.library_filters.game.label())
                        .show_ui(ui, |ui| {
                            popup_is_open = true;
                            ui.spacing_mut().item_spacing.y = 4.0;
                            ui.set_min_height((choices.len().min(5) * 32 - 4) as f32);
                            for (game, count) in choices {
                                let label = game.label();
                                let active = self.library_filters.game == *game;
                                let (rect, row) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 28.0),
                                    Sense::click(),
                                );
                                let color = if active { col_acc() } else { col_t1() };
                                if active || row.hovered() {
                                    ui.painter().rect_filled(
                                        rect,
                                        CornerRadius::same(5),
                                        if active { col_raise() } else { col_hover() },
                                    );
                                }
                                if active && !was_popup_open {
                                    row.scroll_to_me(Some(egui::Align::Center));
                                }
                                let mut job = egui::text::LayoutJob::simple(
                                    label.into(),
                                    FontId::proportional(13.0),
                                    color,
                                    rect.width(),
                                );
                                job.wrap.max_width = (rect.width() - 68.0).max(1.0);
                                job.wrap.max_rows = 1;
                                job.wrap.break_anywhere = true;
                                let text = ui.painter().layout_job(job);
                                let truncated = text.elided;
                                ui.painter().galley(
                                    Pos2::new(
                                        rect.left() + 10.0,
                                        rect.center().y - text.size().y / 2.0,
                                    ),
                                    text,
                                    color,
                                );
                                if row.clicked() {
                                    if self.library_filters.game != *game {
                                        self.library_filters.game = game.clone();
                                        prefs_changed = true;
                                    }
                                    ui.close_menu();
                                }
                                ui.painter().text(
                                    Pos2::new(row.rect.right() - 10.0, row.rect.center().y),
                                    Align2::RIGHT_CENTER,
                                    count.to_string(),
                                    FontId::proportional(12.0),
                                    col_t2(),
                                );
                                if truncated {
                                    row.on_hover_text(label);
                                }
                            }
                        });
                    theme::dropdown("library_sort")
                        .width(108.)
                        .selected_text(self.library_filters.sort.label())
                        .show_ui(ui, |ui| {
                            for sort in [
                                LibrarySort::Newest,
                                LibrarySort::Largest,
                                LibrarySort::Smallest,
                            ] {
                                if ui
                                    .selectable_value(&mut self.library_filters.sort, sort, sort.label())
                                    .changed()
                                {
                                    prefs_changed = true;
                                }
                            }
                        });
                    let filters = &mut self.library_filters;
                    let mut toggle = |name: &str, active: &mut bool| {
                        if theme::filter_chip(ui, name, *active) {
                            *active = !*active;
                            prefs_changed = true;
                        }
                    };
                    toggle("Favorites", &mut filters.favorites);
                    toggle("Edited", &mut filters.edited);
                    toggle("Screenshots", &mut filters.screenshots);
                });
                ui.add_space(12.0);
            }
            if prefs_changed {
                let next_sort = self.library_filters.sort.to_setting().to_string();
                let next_game = self.library_filters.game.to_setting();
                let next_fav = self.library_filters.favorites;
                let next_edited = self.library_filters.edited;
                let next_screenshots = self.library_filters.screenshots;
                self.ctrl.lock().mutate_settings(|s| {
                    s.library_sort = next_sort;
                    s.library_game_filter = next_game;
                    s.library_favorites_only = next_fav;
                    s.library_edited_only = next_edited;
                    s.library_screenshots_only = next_screenshots;
                });
            }
            self.library_game_popup_open = popup_is_open;

            // A toolbar click can change the filters after the dropdown was drawn.
            let filtered = Arc::clone(&self.library_cache.results(
                history,
                &self.library_files.sizes,
                &mut self.library_search,
                today,
                &mut self.library_filters,
            ).rows);

            if filtered.is_empty() && !self.deleting_many() {
                self.selecting = false;
                self.selected.clear();
            }
            let mut toolbar = ui.new_child(egui::UiBuilder::new()
                .max_rect(header.with_max_y(header.top()+header_height()))
                .layout(egui::Layout::top_down(egui::Align::LEFT)));
            if self.selecting || self.deleting_many() {
                self.selection_bar(&mut toolbar, filtered.iter().map(|&i| &history[i]));
            } else {
                let mut select = false;
                let n = filtered.len();
                let count_label = match (self.library_filters.screenshots, n) {
                    (true, 1) => "1 screenshot".to_owned(),
                    (true, _) => format!("{n} screenshots"),
                    (false, _) if n != count => format!("{n} of {count} items"),
                    (false, 1) => "1 item".to_owned(),
                    _ => format!("{n} items"),
                };
                let subtitle = storage_cache.get_or_refresh(&folder)
                    .map(|summary| format!("{count_label}   ·   {}", format_storage_summary(summary)))
                    .unwrap_or(count_label);
                self.view_header(&mut toolbar, "Library", &subtitle, |ui| {
                    select = ui.add_enabled_ui(!filtered.is_empty(),|ui| secondary_button(ui, None, "Select", 32.)).inner.clicked();
                    open_folder_clicked = ghost_button(ui, Some(Icon::Folder), "Open folder", 32., false).clicked();
                });
                if select { self.selecting = true; }
                if open_folder_clicked {
                    self.open_capture_folder(settings, self.library_filters.screenshots);
                }
                if !self.hidden_preview.is_empty() && ui.button("Restore hidden preview clips").clicked() {
                    self.hidden_preview.clear();
                }
            }

            if filtered.is_empty() {
                let note = if self.library_filters.screenshots {
                                "No screenshots match. Turn off Screenshots to see other clips."
                            } else if !self.library_search.query.trim().is_empty() {
                                "No clips match your search and filters. Try a different title, app or date."
                            } else if self.library_filters.edited {
                                "No edited clips match these filters. Turn off Edited to see originals."
                            } else if self.library_filters.favorites {
                                "No favorites here yet. Click the heart beside a clip to add it."
                            } else {
                                "Your clips and screenshots will appear here."
                            };
                if theme::fresh() {
                    onboarding::empty_state(ui, if has_clips { "No matches." } else { "No clips yet." }, note, true);
                } else {
                    egui::Frame::new().inner_margin(egui::Margin::same(20)).show(ui, |ui| {
                        ui.label(RichText::new(note).size(13.0).color(col_t3()));
                    });
                }
            } else {
                self.library_grid(ui, history, &filtered, wav_cache, thumb_cache, settings);
            if !self.selected.is_empty() {ui.add_space(72.);}
            }
        });
    }

    fn library_grid(
        &mut self,
        ui: &mut egui::Ui,
        history: &[HistoryEntry],
        clips: &[usize],
        wav_cache: &clips::WavEnvelopeCache,
        thumb_cache: &clips::VideoThumbnailCache,
        settings: &Settings,
    ) {
        let width = ui.available_width();
        let large_window = ui.input(|i| {
            i.viewport().fullscreen.unwrap_or(false) || i.viewport().maximized.unwrap_or(false)
        });
        let columns = library_columns(width, large_window);
        let gap = 16.0;
        let card_width = (width - gap * (columns - 1) as f32) / columns as f32;
        let frame = clip_card(false);
        let padding = frame.total_margin().sum();
        let inner_width = card_width - padding.x;
        let thumbnail = Vec2::new(inner_width, inner_width * 9.0 / 16.0);
        let card_spacing = 6.0;
        let card_height = thumbnail.y + 46.0 + card_spacing + padding.y;

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(gap);
            for row in clips.chunks(columns) {
                let row_size = Vec2::new(width, card_height);
                // Skip file and thumbnail lookups for rows outside the viewport.
                if !ui.is_rect_visible(Rect::from_min_size(ui.next_widget_position(), row_size)) {
                    ui.allocate_space(row_size);
                    continue;
                }
                ui.horizontal_top(|ui| {
                    for &i in row {
                        let entry = &history[i];
                        ui.push_id(entry.runtime_id, |ui| {
                            ui.allocate_ui_with_layout(
                                Vec2::new(card_width, card_height),
                                egui::Layout::top_down(egui::Align::LEFT),
                                |ui| {
                                    ui.set_width(card_width);
                                    clip_card(self.selected.contains(&entry.runtime_id))
                                        .show(ui, |ui| {
                                            ui.set_width(inner_width);
                                            ui.spacing_mut().item_spacing =
                                                Vec2::splat(card_spacing);
                                            let size_bytes = self
                                                .library_files
                                                .sizes
                                                .get(&entry.file)
                                                .copied()
                                                .flatten()
                                                .map(|(bytes, _)| bytes);
                                            let exists = size_bytes.is_some();
                                            let size_label = size_bytes
                                                .map(format_library_size)
                                                .unwrap_or_default();
                                            self.recording_thumbnail(
                                                ui,
                                                entry,
                                                thumbnail,
                                                exists,
                                                wav_cache,
                                                thumb_cache,
                                                entry
                                                    .cleanup_deadline(
                                                        settings.cleanup_days,
                                                        settings.cleanup_earliest,
                                                    )
                                                    .map(|due| due - Local::now().timestamp()),
                                            );

                                            let meta = format!(
                                                "{}  ·  {}  ·  {}",
                                                format_when(&entry.time),
                                                clip_kind(entry),
                                                size_label
                                            );
                                            self.clip_footer(ui, entry, &meta, exists);
                                        });
                                },
                            );
                        });
                    }
                });
            }
        });
    }

    // ==================== CAPTURE VIEW ====================

    fn ui_capture(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        video_status: &VideoStatus,

        storage_cache: &clips::StorageCache,
    ) {
        ui.spacing_mut().item_spacing.y = 6.;
        if self.page == NavPage::Storage {
            let folder = audio_clips_folder(settings);
            let folder_str = folder.to_string_lossy().into_owned();
            let summary = storage_cache.get_or_refresh(&folder).map(format_storage_summary);
            let fresh = theme::fresh();
            let folder_row = |app: &mut Self, ui: &mut egui::Ui| setting_row(ui, "Clips folder", fresh.then_some(folder_str.as_str()), false, true, |ui| {
                if !settings.audio_clips_folder.is_empty()
                    && ghost_button(ui, None, "Reset", 28.0, false).clicked()
                {
                    app.ctrl
                        .lock()
                        .mutate_settings(|cfg| cfg.audio_clips_folder.clear());
                }
                if secondary_button(ui, None, "Open folder", 28.0).clicked() {
                    app.open_folder(&folder);
                }
                if secondary_button(ui, None, "Choose folder…", 28.0).clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        let s = p.to_string_lossy().into_owned();
                        app.ctrl
                            .lock()
                            .mutate_settings(|cfg| cfg.audio_clips_folder = s);
                    }
                }
            });
            if fresh {
                panel_card(ui, "Clips", summary.as_deref(), |_| {}, |ui| {
                    folder_row(self, ui);
                    self.cleanup_setting(ui, settings);
                });
                ui.add_space(8.);
            } else {
                if let Some(summary) = summary {
                    ui.label(RichText::new("Clip storage").strong().size(16.));
                    ui.label(RichText::new(summary).color(col_t2()));
                    ui.add_space(10.);
                    paint_hairline(ui, col_line());
                    ui.add_space(8.);
                }
                self.cleanup_setting(ui, settings);
                ui.label(RichText::new(&folder_str).size(12.).color(col_t2()));
                folder_row(self, ui);
            }
            let (mut clips, mut shots) = (settings.clip_clipboard, settings.screenshot_clipboard);
            let mut copy_rows = |ui: &mut egui::Ui| {
                setting_row(ui, "Copy clips to clipboard", None, false, true, |ui| {
                    if toggle_switch(ui, &mut clips).changed() {
                        self.ctrl.lock().mutate_settings(|s| s.clip_clipboard = clips);
                    }
                });
                setting_row(ui, "Copy screenshots to clipboard", None, false, false, |ui| {
                    if toggle_switch(ui, &mut shots).changed() {
                        self.ctrl.lock().mutate_settings(|s| s.screenshot_clipboard = shots);
                    }
                });
            };
            const COPY_NOTE: &str = "Paste new clips and screenshots right after you take them. Each one replaces what you copied before.";
            if fresh {
                panel_card(ui, "Clipboard", Some(COPY_NOTE), |_| {}, copy_rows);
            } else {
                ui.add_space(16.);
                ui.label(RichText::new("Clipboard").strong().size(16.));
                ui.label(RichText::new(COPY_NOTE).color(col_t2()));
                ui.add_space(10.);
                paint_hairline(ui, col_line());
                ui.add_space(8.);
                copy_rows(ui);
            }
            return;
        }
        if self.page == NavPage::Video {
            let mons = winutil::enumerate_monitors();
            quality_section(ui, "Videos and screenshots", |ui| {
            let current_lbl = mons
                .iter().find(|m| m.matches_capture(settings.video_monitor, &settings.video_display_id))
                .map(|m| m.display_label())
                .unwrap_or_else(|| format!("Monitor {} (disconnected)", settings.video_monitor));
            setting_row(
                ui,
                "Capture display",
                Some("Main follows the main display set in Windows."),
                false,
                true,
                |ui| {
                    combo_box(
                        ui,
                        "video_monitor_combo",
                        CHOICE_WIDTH,
                        &current_lbl,
                        |ui| {
                            for m in &mons {
                                if ui
                                    .selectable_label(
                                        m.matches_capture(settings.video_monitor, &settings.video_display_id),
                                        m.display_label(),
                                    )
                                    .clicked()
                                {
                                    let idx = m.index;
                                    self.ctrl.lock().mutate_settings(|s| { 
                                        s.video_monitor = idx;
                                        s.video_display_id = if m.primary { String::new() } else { m.display_id() };
                                    });
                                }
                            }
                        },
                    );
                    if secondary_button(ui, None, "Identify", 28.0).clicked() {
                        show_display_badges();
                    }
                },
            );

            let display = mons.iter().find(|m| m.matches_capture(settings.video_monitor, &settings.video_display_id));
            let options = resolution_options(display.map_or(0, |m| (m.bottom - m.top) as u32));
            // An existing higher cap already records at native size on a smaller display.
            let mut resolution = options.iter().find(|(_, value)| *value == settings.video_resolution)
                .map_or("native", |(_, value)| *value);
            let resolution_note = display
                .map(|m| {
                    let (width, height) = crate::core::video_recorder::compute_output_size(
                        (m.right - m.left) as u32, (m.bottom - m.top) as u32, resolution,
                    );
                    format!("{width} × {height} on this display.")
                })
                .unwrap_or_else(|| "Native keeps your screen's full resolution.".to_owned());
            setting_row(
                ui,
                "Resolution",
                Some(&resolution_note),
                false,
                true,
                |ui| {
                    if choice(ui, "resolution", &mut resolution, &options) {
                        self.ctrl.lock().mutate_settings(|s| {
                            s.video_resolution = resolution.to_owned();
                        });
                    }
                },
            );

            let mut quality = settings.screenshot_quality;
            if recording_choices(
                ui, "Screenshot quality", !theme::fresh(), &mut quality,
                &[
                    (2, "Low", "Smaller JPEGs to save space."),
                    (8, "Medium", "Balances detail and file size."),
                    (15, "High", "More detail in larger JPEGs."),
                    (25, "Max", "Lossless PNG at the selected resolution."),
                ],
                screenshot_quality_weight,
                Some("Estimates only. Sizes vary by image, especially for PNG."),
            ) {
                self.ctrl.lock().mutate_settings(|s| s.screenshot_quality = quality);
            }

            });
            ui.add_space(8.);
            if !theme::fresh() {
                paint_hairline(ui, col_line());
                ui.add_space(12.);
            }
            quality_section(ui, "Video only", |ui| {
            if !settings.use_video_mode() {
                text_button_row(ui, 28., |ui| {
                    ui.label(RichText::new("Audio-only mode is on.").color(col_t2()));
                    if secondary_button(ui, None, "Enable video", 28.).clicked() {
                        self.ctrl.lock().mutate_settings(|s| s.clip_mode = "video".into());
                    }
                });
                return;
            }
            let mut bitrate_preset = quality_preset(settings.video_bitrate_mbps);
            if recording_choices(
                ui,
                "Video quality",
                true,
                &mut bitrate_preset,
                &[
                    (2, "Low", "Smaller files with less detail."),
                    (8, "Medium", "Balances detail and file size."),
                    (15, "High", "More detail and larger files."),
                    (25, "Max", "Most detail and largest video files."),
                ],
                video_quality_weight,
                None,
            ) {
                self.ctrl.lock().mutate_settings(|s| {
                    s.video_bitrate_mbps = bitrate_preset;
                });
            }

            let refresh_hz = mons
                .iter().find(|m| m.matches_capture(settings.video_monitor, &settings.video_display_id))
                .or_else(|| mons.first())
                .map_or(60, |m| m.refresh_hz);
            let (mut fps_val, fps_options, fps_hint) =
                frame_rate_choices(settings.video_fps, refresh_hz);
            setting_row(ui, "Frame rate", Some(&fps_hint), false, true, |ui| {
                if choice(ui, "fps", &mut fps_val, &fps_options) {
                    self.ctrl.lock().mutate_settings(|s| s.video_fps = fps_val);
                }
            });

            let supported = supported_video_formats();
            let saved_codec = VideoCodec::from_setting(&settings.video_format);
            let mut active_codec = match saved_codec {
                VideoCodec::Av1 if supported.av1 => VideoCodec::Av1,
                VideoCodec::Hevc if supported.hevc => VideoCodec::Hevc,
                _ => VideoCodec::H264,
            };
            let mut formats = vec![(
                VideoCodec::H264,
                "Standard (H.264)",
                "MP4 with broad compatibility.",
            )];
            if supported.av1 {
                formats.push((VideoCodec::Av1, "AV1", "Smaller MP4s at similar quality."));
            }
            if supported.hevc {
                formats.push((VideoCodec::Hevc, "HEVC", "Limited playback in older apps."));
            }
            if recording_choices(
                ui,
                "Video format",
                true,
                &mut active_codec,
                &formats,
                video_format_weight,
                None,
            ) {
                let next = active_codec.as_str().to_string();
                self.ctrl.lock().mutate_settings(|s| {
                    s.video_format = next;
                });
            }

            let mut cursor = settings.video_capture_cursor;
            setting_row(
                ui,
                "Show mouse cursor",
                Some("Include your cursor in recorded video clips."),
                false,
                !theme::fresh(),
                |ui| {
                    if toggle_switch(ui, &mut cursor).changed() {
                        self.ctrl
                            .lock()
                            .mutate_settings(|s| s.video_capture_cursor = cursor);
                    }
                },
            );
            });
            return;
        }
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 3.;
            if theme::fresh() {
                ui.add_space(10.);
                onboarding::clip_preview(ui, settings.audio_clip_length, settings.audio_clip_forward, 0.);
                ui.add_space(6.);
            }
            let mut record_video = settings.use_video_mode();
            let blocked_app = self.ctrl.lock().protected_app_name().map(str::to_string);
            let is_blocked = self.ctrl.lock().status() == AppStatus::Blocked;
            let video_sub = if record_video {
                if is_blocked {
                    match blocked_app {
                        Some(app) => format!("Paused: {app} prevents screen recording."),
                        None => "Paused: an open app prevents screen recording.".to_string(),
                    }
                } else if let Some(err) = &video_status.error {
                    format!("Screen capture error: {err}")
                } else if video_status.active && !video_status.encoder_name.is_empty() {
                    format!(
                        "{}×{} · {} fps · {}",
                        video_status.width,
                        video_status.height,
                        video_status.fps,
                        video_status.encoder_name,
                    )
                } else {
                    "Saves screen and audio as MP4.".to_string()
                }
            } else {
                match AudioFormat::from_setting(&settings.audio_format) {
                    AudioFormat::M4a => "Saves audio-only M4A clips.".to_string(),
                    AudioFormat::Flac => "Saves audio-only FLAC clips.".to_string(),
                    AudioFormat::Wav => "Saves audio-only WAV clips.".to_string(),
                }
            };
            setting_row(ui, "Recording mode", Some(&video_sub), false, true, |ui| {
                if two_way(ui, "recording_mode", &mut record_video, &[("Screen + audio", true), ("Audio only", false)]) {
                    let next = if record_video { "video" } else { "audio" }.to_string();
                    self.ctrl.lock().mutate_settings(|s| s.clip_mode = next);
                }
            });

            let mut back_len = settings.audio_clip_length;
            setting_row(
                ui,
                "Before the moment",
                Some("How much to keep from the past."),
                false,
                true,
                |ui| {
                    if clip_length_control(ui, &mut back_len, 5..=MAX_LOOKBACK_SECS, 30) {
                        self.ctrl
                            .lock()
                            .mutate_settings(|s| s.audio_clip_length = back_len);
                    }
                },
            );

            let mut fwd_len = settings.audio_clip_forward;
            let fwd_sub = if fwd_len == 0 {
                format!(
                    "Stop at the trigger. Total length is {}.",
                    clip_length_label(back_len)
                )
            } else {
                format!(
                    "Recorded after it starts. Total length is {}.",
                    clip_length_label(back_len + fwd_len)
                )
            };
            setting_row(ui, "After the moment", Some(&fwd_sub), false, true, |ui| {
                if clip_length_control(ui, &mut fwd_len, 0..=60, 10) {
                    self.ctrl
                        .lock()
                        .mutate_settings(|s| s.audio_clip_forward = fwd_len);
                }
            });

            if settings.use_video_mode() {
                let mut on_drive = settings.long_buffer_on_drive;
                setting_row(ui, "Keep long buffers on your drive", Some(&long_buffer_note(settings)), false, !theme::fresh(), |ui| {
                    if toggle_switch(ui, &mut on_drive).changed() {
                        self.ctrl.lock().mutate_settings(|s| s.long_buffer_on_drive = on_drive);
                    }
                });
            }

            if !settings.use_video_mode() {
                let mut audio_fmt = AudioFormat::from_setting(&settings.audio_format);
                if recording_choices(
                    ui,
                    "Audio format",
                    false,
                    &mut audio_fmt,
                    &[
                        (AudioFormat::M4a, "M4A", "Smallest files for sharing."),
                        (
                            AudioFormat::Flac,
                            "FLAC",
                            "Smaller files with no quality loss.",
                        ),
                        (
                            AudioFormat::Wav,
                            "WAV",
                            "Uncompressed audio. Largest files.",
                        ),
                    ],
                    audio_format_weight,
                    None,
                ) {
                    let next = match audio_fmt {
                        AudioFormat::M4a => "m4a",
                        AudioFormat::Flac => "flac",
                        AudioFormat::Wav => "wav",
                    }
                    .to_string();
                    self.ctrl.lock().mutate_settings(|s| {
                        s.audio_format = next;
                    });
                }
            }
        });
    }

    fn capture_audio(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        devices: &crate::core::wasapi::AudioDeviceList,
        telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
    ) {
        let hint = meter_hint(self.ctrl.lock().status());
        let mut listen_mic = settings.listen_mic;
        let mic_on = settings.listen_mic;
        panel_card(
            ui,
            "Microphone",
            None,
            |ui| {
                if toggle_switch(ui, &mut listen_mic).changed() {
                    self.ctrl
                        .lock()
                        .mutate_settings(|s| s.listen_mic = listen_mic);
                }
            },
            |ui| {
                if mic_on {
                    let selected_label = if settings.mic_device.is_empty() {
                        "Windows default".to_string()
                    } else {
                        settings.mic_device.clone()
                    };
                    setting_row(ui, "Microphone device", None, false, true, |ui| {
                        combo_box(ui, "mic_device_combo", CHOICE_WIDTH, &selected_label, |ui| {
                            if ui
                                .selectable_label(settings.mic_device.is_empty(), "Windows default")
                                .clicked()
                            {
                                self.ctrl.lock().mutate_settings(|s| s.mic_device.clear());
                            }
                            for mic in &devices.mics {
                                if ui
                                    .selectable_label(&settings.mic_device == mic, mic)
                                    .clicked()
                                {
                                    let m = mic.clone();
                                    self.ctrl.lock().mutate_settings(|s| s.mic_device = m);
                                }
                            }
                        });
                    });

                    let mic_key = SourceKey::mic(settings.mic_device.clone());
                    let lvl = telemetry
                        .get(&mic_key)
                        .map(|t| loudness_meter(t.volume))
                        .unwrap_or(0.0);
                    setting_row(
                        ui,
                        "Mic level",
                        hint.or(Some("Speak to check your microphone.")),
                        false,
                        false,
                        |ui| {
                            mini_level_meter(ui, lvl, 180.0);
                        },
                    );
                } else {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(20, 12))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("Microphone listening is turned off.")
                                    .size(12.0)
                                    .color(col_t3()),
                            );
                        });
                }
            },
        );
        if theme::fresh() { ui.add_space(8.); }
        panel_card(
            ui,
            "PC audio outputs",
            Some("Choose which outputs to record. Set sound triggers in Detection."),
            |_| {},
            |ui| {
                let current_outs = settings.outputs.clone().unwrap_or_default();
                let outputs = output_choices(&devices.speakers, &current_outs);
                if outputs.is_empty() {
                    egui::Frame::new()
                        .inner_margin(egui::Margin::symmetric(20, 14))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("No output devices detected.")
                                    .size(12.5)
                                    .color(col_t3()),
                            );
                        });
                    return;
                }

                let count = outputs.len();
                for (i, spk) in outputs.iter().enumerate() {
                    let connected = devices.speakers.contains(spk);


                    let mut checked = current_outs.contains(spk);
                    let out_key = SourceKey::out(spk.clone());
                    let lvl = telemetry
                        .get(&out_key)
                        .map(|t| loudness_meter(t.volume))
                        .unwrap_or(0.0);

                    setting_row(ui, spk, if !connected {Some("Disconnected · Turn off to remove")} else if checked {hint} else {None}, false, i + 1 < count, |ui| {
                        if toggle_switch(ui, &mut checked).changed() {
                            let spk_name = spk.clone();
                            self.ctrl.lock().mutate_settings(|s| {
                                let list = s.outputs.get_or_insert_with(Vec::new);
                                if checked {
                                    if !list.contains(&spk_name) {
                                        list.push(spk_name);
                                    }
                                } else {
                                    list.retain(|x| x != &spk_name);
                                }
                            });
                        }
                        if checked && connected && hint.is_none() {
                            ui.add_space(10.0);
                            mini_level_meter(ui, lvl, 140.0);
                        }
                    });
                }
            },
        );
    }

    // ==================== DETECTION VIEW ====================

    fn ui_detection(&mut self, ui: &mut egui::Ui, settings: &Settings) {
        let sound_detection=settings.has_active_triggers();

        let mut names: Vec<_> = settings.games.iter().map(|g| g.name.as_str()).collect();
        names.sort_by_cached_key(|name| (name.to_lowercase(), *name));
        names.dedup();
        if self
            .editing_profile
            .as_deref()
            .is_some_and(|k| !k.is_empty() && !names.contains(&k))
        {
            self.editing_profile = None;
        }
        let active = settings.active_game.as_str();
        let current = profile_label(Some(active));
        let active_label = if !sound_detection {
            format!("Active: {current} (sounds off)")
        } else if settings.detection_profiles.contains_key(active) {
            format!("Active: {current} (Custom)")
        } else {
            format!("Active: {current} (Default)")
        };
        egui::Frame::new().inner_margin(egui::Margin::symmetric(0, 12)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().interact_size.y = 29.0;
                ui.add_sized([78.0, 29.0], egui::Label::new(RichText::new("Sound profile").size(13.0).color(col_t1())));
                theme::dropdown("detection_profile").width(CHOICE_WIDTH).height(260.0)
                    .truncate().selected_text(profile_label(self.editing_profile.as_deref()))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.editing_profile, None, "Default");
                        ui.selectable_value(&mut self.editing_profile, Some(String::new()), "Desktop");
                        for name in names {
                            ui.selectable_value(&mut self.editing_profile, Some(name.to_owned()), name);
                        }
                    });
                if secondary_button(ui, Some(Icon::Plus), "Add game", 28.0).clicked() {
                    self.toggle_game_picker(settings);
                }
                let selected = self.editing_profile.as_deref();
                if selected.is_some_and(|key| settings.detection_profiles.contains_key(key))
                    && ghost_button(ui, None, "Use default", 28.0, false)
                        .on_hover_text("Remove this profile's custom sound settings and follow Default again.")
                        .clicked() {
                    self.ctrl.lock().mutate_settings(|s| {
                        Arc::make_mut(&mut s.detection_profiles).remove(selected.unwrap());
                    });
                }
                if let Some(name) = selected.filter(|k| !k.is_empty()) {
                    let mut matches = settings.games.iter().filter(|g| g.name == name);
                    if let Some(game) = matches.next() {
                        if ghost_button(ui, None, "Not a game", 28.0, true)
                            .on_hover_text("Remove from profiles. You can undo this in Games.")
                            .clicked()
                        {
                            if matches.next().is_some() {
                                // Shared display name. Let the user choose the executable.
                                self.navigate(NavPage::Settings(SettingsTab::Games));
                            } else {
                                self.ctrl.lock().mutate_settings(|s| s.ignore_game(&game.exe));
                                self.editing_profile = None;
                            }
                        }
                    }
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 14.;
                ui.label(RichText::new(active_label).size(12.0).color(col_acc2()));
                let note = match self.editing_profile.as_deref() {
                    None => "Turn a sound off here to mute it everywhere.",
                    Some("") if settings.game_only => "Capture pauses outside games. Change this in Games.",
                    Some("") => "Applies when no game is open.",
                    Some(_) => "Changes apply only to this game.",
                };
                ui.label(RichText::new(note).size(12.0).color(col_t3()));
            });
        });
        ui.add_space(8.0);
        self.game_picker(ui, true);
        let editing = self.editing_profile.clone();
        let key = editing.as_deref();
        let profile = settings.profile(key);

        ui.spacing_mut().item_spacing.y = 16.0;

        let mut avail_sources: Vec<(String, String)> = Vec::new();
        if settings.listen_mic {
            avail_sources.push(("mic".to_string(), "Your mic".to_string()));
        }
        for out in settings.outputs.as_deref().unwrap_or(&[]) {
            avail_sources.push((
                format!("out:{}", out),
                crate::core::recorder::short_name(out),
            ));
        }

        let default_sounds_on = settings.defaults.sound_detection_enabled;
        let editing_custom = key.is_some();
        let overridden_by_default = editing_custom && !default_sounds_on;
        let effective_sounds_on = if overridden_by_default {
            false
        } else {
            profile.sound_detection_enabled
        };
        let mut sounds_on = effective_sounds_on;
        panel_card(
            ui,
            "Trigger sounds",
            Some(if overridden_by_default {
                "Off in Default. Turn Trigger sounds on in Default first."
            } else if !profile.sound_detection_enabled {
                if editing_custom {
                    "Sound detection is off for this profile."
                } else {
                    "Sound detection is off for all profiles."
                }
            } else {
                "Mic only by default. Use the gear to add PC audio for each sound."
            }),
            |ui| {
                ui.add_enabled_ui(!overridden_by_default, |ui| {
                    if toggle_switch(ui, &mut sounds_on)
                        .on_hover_text(if overridden_by_default {
                            "Turn Trigger sounds on in Default first"
                        } else if editing_custom {
                            "Enable sound detection for this profile"
                        } else {
                            "Enable sound detection across all profiles"
                        })
                        .changed()
                    {
                        self.ctrl
                            .lock()
                            .mutate_profile(key, |s| s.sound_detection_enabled = sounds_on);
                    }
                });
            },
            |ui| {
                if !effective_sounds_on {
                    ui.disable();
                }
                for (idx, def) in SOUNDS.iter().enumerate() {
                    let blocked =
                        editing_custom && !settings.defaults.triggers.iter().any(|t| t == def.key);
                    let mut enabled = settings.triggers_for(key).any(|t| t == def.key);
                    let is_last = idx + 1 == SOUNDS.len();
                    let expanded = enabled && self.sound_tuning == Some(def.key);

                    setting_row(
                        ui,
                        def.name,
                        Some(if blocked { "Off in Default" } else { def.hint }),
                        false,
                        expanded || !is_last,
                        |ui| {
                            if blocked {
                                ui.disable();
                            }
                            if toggle_switch(ui, &mut enabled).changed() {
                                let k = def.key.to_string();
                                self.ctrl.lock().mutate_profile(key, |s| {
                                    if enabled {
                                        if !s.triggers.contains(&k) {
                                            s.triggers.push(k);
                                        }
                                    } else {
                                        s.triggers.retain(|x| x != &k);
                                    }
                                });
                            }
                            if enabled
                                && icon_square_button(ui, Icon::Gear, 26.0, "Tune this sound")
                                    .clicked()
                            {
                                self.sound_tuning = if expanded { None } else { Some(def.key) };
                            }
                        },
                    );

                    if enabled && self.sound_tuning == Some(def.key) {
                        let mut lvl = profile.sound_level(def.key);
                        let has_sources = !avail_sources.is_empty();
                        setting_row(
                            ui,
                            "Sensitivity threshold",
                            None,
                            true,
                            has_sources || !is_last,
                            |ui| {
                                ui.label(
                                    RichText::new(format!("{:.0}%", lvl * 100.0))
                                        .size(12.0)
                                        .color(col_t1()),
                                );
                                if ui
                                    .add(
                                        egui::Slider::new(&mut lvl, 0.05..=0.90)
                                            .step_by(0.01)
                                            .show_value(false),
                                    )
                                    .changed()
                                {
                                    let k = def.key.to_string();
                                    self.ctrl.lock().mutate_profile(key, |s| {
                                        s.sound_levels.insert(k, (lvl * 100.0).round() / 100.0);
                                    });
                                }
                            },
                        );

                        if has_sources {
                            egui::Frame::new()
                                .fill(col_sub_bg())
                                .inner_margin(egui::Margin {
                                    left: 36,
                                    right: 20,
                                    top: 8,
                                    bottom: 8,
                                })
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.scope(|ui| {
                                        ui.spacing_mut().interact_size.y = 28.0;
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(RichText::new("Sources").size(12.0).color(col_t2()));
                                            for (src_id, label) in &avail_sources {
                                                let mut on = profile.listens_to(def.key, src_id);
                                                if check_chip(ui, label, &mut on).changed() {
                                                    self.ctrl.lock().mutate_profile(key, |s| {
                                                        s.set_sound_source(def.key, src_id, on);
                                                    });
                                                }
                                            }
                                        });
                                    });
                                });
                            if !is_last {
                                paint_hairline(ui, col_line());
                            }
                        }
                    }
                }
            },
        );

        ui.add_space(10.0);
        let mut auto = settings.auto_clip;
        let auto_on = settings.auto_clip;
        let auto_sub = if sound_detection {
            "Automatically saves clips after a detected sound stops. Voice commands and hotkeys always save without asking."
        } else {
            "Only applies to automatic sound triggers above (voice commands and hotkeys always save without asking)."
        };
        panel_card(
            ui,
            "Auto-save detected sounds",
            Some(auto_sub),
            |ui| {
                if toggle_switch(ui, &mut auto).changed() {
                    self.ctrl.lock().mutate_settings(|s| s.auto_clip = auto);
                }
            },
            |ui| {
                if auto_on {
                    let mut delay = settings.clip_delay;
                    setting_row(ui, "Extra seconds after sound stops", None, false, true, |ui| {
                        ui.label(
                            RichText::new(format!("{:.1} s", delay))
                                .size(12.0)
                                .color(col_t1()),
                        );
                        if ui
                            .add(
                                egui::Slider::new(&mut delay, 0.0..=30.0)
                                    .step_by(0.5)
                                    .show_value(false),
                            )
                            .changed()
                        {
                            self.ctrl.lock().mutate_settings(|s| s.clip_delay = delay);
                        }
                    });
                    let mut max_w_s = settings.max_wait;
                    setting_row(
                        ui,
                        "Max wait before saving",
                        Some("0 = wait until the sound stops"),
                        false,
                        false,
                        |ui| {
                            let lbl = if max_w_s <= 0.01 {
                                "None".to_string()
                            } else {
                                format!("{:.0} s", max_w_s)
                            };
                            ui.label(RichText::new(lbl).size(12.0).color(col_t1()));
                            if ui
                                .add(
                                    egui::Slider::new(&mut max_w_s, 0.0..=120.0)
                                        .step_by(1.0)
                                        .show_value(false),
                                )
                                .changed()
                            {
                                self.ctrl.lock().mutate_settings(|s| s.max_wait = max_w_s);
                            }
                        },
                    );
                }
            },
        );
        ui.add_space(6.0);

        egui::Frame::new().show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::CollapsingHeader::new(
                RichText::new("Advanced timing & sensitivity")
                    .strong()
                    .color(col_t1()),
            )
            .show_unindented(ui, |ui| {
                ui.scope(|ui| {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    self.ui_call_calibration(ui, settings, key);
                });
                let mut thr = profile.threshold;
                setting_row(
                    ui,
                    "Default trigger threshold",
                    Some("Applies unless a sound has its own threshold."),
                    false,
                    true,
                    |ui| {
                        ui.label(
                            RichText::new(format!("{:.0}%", thr * 100.0))
                                .size(12.0)
                                .color(col_t1()),
                        );
                        if ui
                            .add(
                                egui::Slider::new(&mut thr, 0.05..=0.90)
                                    .step_by(0.01)
                                    .show_value(false),
                            )
                            .changed()
                        {
                            self.ctrl.lock().mutate_profile(key, |s| {
                                s.threshold = (thr * 100.0).round() / 100.0
                            });
                        }
                    },
                );

                let mut min_l = profile.min_laugh;
                setting_row(ui, "Min laugh duration", None, false, true, |ui| {
                    ui.label(
                        RichText::new(format!("{:.2} s", min_l))
                            .size(12.0)
                            .color(col_t1()),
                    );
                    if ui
                        .add(
                            egui::Slider::new(&mut min_l, 0.25..=5.0)
                                .step_by(0.25)
                                .show_value(false),
                        )
                        .changed()
                    {
                        self.ctrl
                            .lock()
                            .mutate_profile(key, |s| s.min_laugh = min_l);
                    }
                });

                let mut ptol = profile.pause_tolerance;
                setting_row(ui, "Pause tolerance", None, false, true, |ui| {
                    ui.label(RichText::new(format!("{:.2} s", ptol)).size(12.0).color(col_t1()));
                    if ui
                        .add(
                            egui::Slider::new(&mut ptol, 0.25..=5.0)
                                .step_by(0.25)
                                .show_value(false),
                        )
                        .changed()
                    {
                        self.ctrl
                            .lock()
                            .mutate_profile(key, |s| s.pause_tolerance = ptol);
                    }
                });

                let mut cd = profile.cooldown;
                setting_row(ui, "Cooldown between popups", None, false, true, |ui| {
                    ui.label(RichText::new(format!("{:.0} s", cd)).size(12.0).color(col_t1()));
                    if ui
                        .add(
                            egui::Slider::new(&mut cd, 0.0..=120.0)
                                .step_by(1.0)
                                .show_value(false),
                        )
                        .changed()
                    {
                        self.ctrl.lock().mutate_profile(key, |s| s.cooldown = cd);
                    }
                });

                let mut grp = profile.group_laughs;
                setting_row(
                    ui,
                    "Group laughs",
                    Some("Works when you select your mic and another source for detection."),
                    false,
                    false,
                    |ui| {
                        if toggle_switch(ui, &mut grp).changed() {
                            self.ctrl
                                .lock()
                                .mutate_profile(key, |s| s.group_laughs = grp);
                        }
                    },
                );
            });
        });
    }

    fn ui_voice_detection(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        voice_ready: bool,
        voice_loading: bool,
    ) {
        let avail = voice::available();
        panel_card(
            ui,
            "Offline voice commands",
            Some(if voice_needs_mic(settings) {
                "Turn on the microphone in Audio to use voice commands."
            } else if settings.voice_lite_mode {
                "Runs locally on this PC."
            } else {
                "Runs locally on this PC. Powered by VoxNexus."
            }),
            |ui| {
                if !settings.voice_cancel && !settings.hype_phrases && !voice::screenshot_enabled(settings) {
                    chip_pill(ui, "Voice off", false, false);
                } else if voice_needs_mic(settings) {
                    chip_pill(ui, "Mic off", false, true);
                } else if !avail {
                    chip_pill(ui, "Model missing", false, true);
                } else if voice_loading {
                    chip_pill(ui, "Loading…", false, false);
                } else if voice_ready {
                    chip_pill(ui, "Speech model: Ready", true, false);
                } else if self.ctrl.lock().voice.load_failed() {
                    chip_pill(ui, "Couldn’t load", false, true);
                }
            },
            |ui| {
                let mut vc = settings.voice_cancel;
                setting_row(
                    ui,
                    "Say \"don't clip\" to cancel",
                    Some("While a popup is up."),
                    false,
                    true,
                    |ui| {
                        if toggle_switch(ui, &mut vc).changed() {
                            self.ctrl.lock().mutate_settings(|s| s.voice_cancel = vc);
                        }
                    },
                );

                for (target, title, mut listen, phrases) in [
                    (PhraseEditor::Clips, "Clip phrases", settings.hype_phrases, voice::wanted_phrases(settings)),
                    (PhraseEditor::Screenshots, "Screenshot phrases", voice::screenshot_enabled(settings),
                        voice::wanted_screenshot_phrases(settings)),
                ] {
                    let summary = match phrases.as_slice() {
                        [] => "No phrases selected".to_owned(),
                        [one] => format!("Say \"{one}\""),
                        [first, rest @ ..] => format!("\"{first}\" and {} more", rest.len()),
                    };
                    ui.push_id(title, |ui| {
                        setting_row(ui, title, Some(&summary), false, target == PhraseEditor::Clips, |ui| {
                            if toggle_switch(ui, &mut listen).changed() {
                                self.ctrl.lock().mutate_settings(|s| match target {
                                    PhraseEditor::Clips => s.hype_phrases = listen,
                                    PhraseEditor::Screenshots => s.voice_screenshot = Some(listen),
                                });
                            }
                            if secondary_button(ui, None, "Edit phrases…", 28.).clicked() {
                                self.phrase_editor = Some(target);
                                self.new_phrase_input.clear();
                                self.new_phrase_error = None;
                            }
                        });
                    });
                }
            },
        );
        ui.add_space(12.);
        text_button_row(ui, 28., |ui| {
            ui.label(RichText::new("Find your screenshots in Library under Screenshots.").color(col_t2()));
            if ghost_button(ui, Some(Icon::Folder), "Open folder", 28., false).clicked() {
                self.open_capture_folder(settings, true);
            }
        });
        if settings.voice_cancel {
            ui.label(RichText::new("Say “don’t clip” to cancel a prompt.").color(col_t2()));
        }
        if !settings.listen_mic && secondary_button(ui, None, "Open Audio", 30.).clicked() {
            self.navigate(NavPage::Audio);
        }
    }

    // ==================== GAMES VIEW ====================

    fn toggle_game_picker(&mut self, settings: &Settings) {
        self.show_running_apps = !self.show_running_apps;
        self.game_query.clear();
        if self.show_running_apps {
            self.running_apps_cache = winutil::running_apps()
                .into_iter()
                .filter(|app| !settings.games.iter().any(|g| g.exe == app.game_key()))
                .collect();
        }
    }

    fn game_picker(&mut self, ui: &mut egui::Ui, edit_after: bool) {
        if !self.show_running_apps {
            return;
        }
        let mut cancel = false;
        let mut browse = false;
        let mut picked = None;
        panel_card(
            ui,
            "Choose a running game",
            Some("Or browse for a game that is closed."),

            |ui| {
                cancel = ghost_button(ui, None, "Cancel", 28.0, false).clicked();
                browse=secondary_button(ui,Some(Icon::Folder),"Browse",28.).clicked();
            },
            |ui| {
                ui.add_space(8.);
                ui.add(egui::TextEdit::singleline(&mut self.game_query).hint_text("Search running apps").desired_width(f32::INFINITY));
                let query=self.game_query.trim().to_lowercase();
                if self.running_apps_cache.is_empty(){ui.label("No other apps are open.");}

                egui::ScrollArea::vertical()
                    .max_height(230.0)
                    .show(ui, |ui| {
                        for (idx, app) in self.running_apps_cache.iter().enumerate() {
                            let name = app.game_name();
                            let path = &app.path;
                            if !query.is_empty() && !name.to_lowercase().contains(&query)
                                && !path.to_lowercase().contains(&query) {
                                continue;
                            }
                            let exe = app.game_key();
                            setting_row(
                                ui,
                                &name,
                                Some(exe),
                                false,
                                idx + 1 < self.running_apps_cache.len(),
                                |ui| {
                                    if ghost_button(ui, Some(Icon::Plus), "Add", 26.0, false)
                                        .on_hover_text(path)
                                        .clicked()
                                    {
                                        picked = Some(GameEntry {
                                            exe: exe.to_owned(),
                                            name: name.clone(),
                                        });
                                    }
                                },
                            );
                        }
                    });
            },
        );
        if browse {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("Executables", &["exe"])
                .pick_file()
            {
                if let Some(file) = path.file_name() {
                    picked = Some(GameEntry {
                        exe: file.to_string_lossy().to_lowercase(),
                        name: winutil::game_display_name(&path.to_string_lossy()),
                    });
                }
            }
        }
        if let Some(game) = picked {
            if winutil::SYSTEM_EXES.contains(&game.exe.as_str())
                || std::env::current_exe()
                    .ok()
                    .and_then(|p| p.file_name().map(|f| f.to_string_lossy().to_lowercase()))
                    .is_some_and(|exe| exe == game.exe)
            {
                self.flash("Choose a game instead of a system app or Clip it!");
                return;
            }
            let mut ctrl = self.ctrl.lock();
            ctrl.mutate_settings(|s| s.track_game(game.clone()));
            if edit_after {
                self.editing_profile = ctrl
                    .snapshot_settings()
                    .games
                    .iter()
                    .find(|g| g.exe == game.exe)
                    .map(|g| g.name.clone());
            }
            self.show_running_apps = false;
        } else if cancel {
            self.show_running_apps = false;
        }
        ui.add_space(8.0);
    }

    fn ui_games(&mut self, ui: &mut egui::Ui, settings: &Settings, game: Option<&str>) {
        let mut add = false;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(if settings.game_only {
                    "Only the game in front can start capture."
                } else {
                    "Open games switch sound profiles."
                })
                .color(col_t2()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                add = secondary_button(ui, Some(Icon::Plus), "Add game", 32.).clicked();
            });
        });
        if add {
            self.toggle_game_picker(settings);
        }

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 16.0;
            self.game_picker(ui, false);
            panel_card(
                ui,
                "Game detection",
                None,
                |ui| {
                    if let Some(g) = game {
                        chip_pill(ui, &format!("Playing: {}", g), true, false);
                    } else {
                        chip_pill(ui, "No game detected", false, false);
                    }
                },
                |ui| {
                    let mut game_only = settings.game_only;
                    setting_row(
                        ui,
                        "Only listen while a game is in front",
                        Some("Pause capture when you switch away."),
                        false,
                        true,
                        |ui| {
                            if toggle_switch(ui, &mut game_only).changed() {
                                self.ctrl
                                    .lock()
                                    .mutate_settings(|s| s.game_only = game_only);
                            }
                        },
                    );

                    let mut auto_add = settings.auto_add_games;
                    setting_row(
                        ui,
                        "Automatically add games",
                        Some("Steam, Epic, Xbox, Riot, GOG, Roblox and other PC games."),
                        false,
                        false,
                        |ui| {
                            if toggle_switch(ui, &mut auto_add).changed() {
                                self.ctrl
                                    .lock()
                                    .mutate_settings(|s| s.auto_add_games = auto_add);
                            }
                        },
                    );
                },
            );

            let count_txt = format!("{} tracked", settings.games.len());
            panel_card(
                ui,
                "Tracked games",
                Some(&count_txt),
                |_| {},
                |ui| {
                    if settings.games.is_empty() {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(20, 16))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("No games added yet.")
                                        .size(12.5)
                                        .color(col_t3()),
                                );
                            });
                    } else {
                        let mut remove_exe: Option<String> = None;
                        let n = settings.games.len();
                        for (i, g) in settings.games.iter().enumerate() {
                            setting_row(ui, &g.name, Some(&g.exe), false, i + 1 < n, |ui| {
                                if ghost_button(ui, None, "Not a game", 26.0, true).clicked() {
                                    remove_exe = Some(g.exe.clone());
                                }
                            });
                        }
                        if let Some(exe) = remove_exe {
                            self.ctrl.lock().mutate_settings(|s| s.ignore_game(&exe));
                        }
                    }
                },
            );
            if !settings.ignored_games.is_empty() {
                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::CollapsingHeader::new(format!(
                        "Ignored apps ({})",
                        settings.ignored_games.len()
                    ))
                    .id_salt("ignored_apps")
                    .show(ui, |ui| {
                        for game in &settings.ignored_games {
                            setting_row(ui, &game.name, Some(&game.exe), false, false, |ui| {
                                if ghost_button(ui, None, "Restore as game", 26.0, false).clicked()
                                {
                                    self.ctrl
                                        .lock()
                                        .mutate_settings(|s| s.track_game(game.clone()));
                                }
                            });
                        }
                    });
                });
            }
        });
    }

    // ==================== SHORTCUTS VIEW ====================

    fn cancel_shortcut_capture(&self) {
        let mut c = self.ctrl.lock();
        if c.recording_hotkey().is_some() {
            c.cancel_record_hotkey();
        }
        if c.is_pad_capturing() {
            c.stop_pad_capture();
        }
    }

    fn ui_shortcuts(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        rec_hk: &Option<String>,
        pad_capturing: bool,
    ) {
        if pad_capturing && ui.ctx().input(|i| i.key_pressed(egui::Key::Escape)) {
            self.ctrl.lock().stop_pad_capture();
        }

        // Direct in-window key capture backs up the global WH_KEYBOARD_LL hook so recording
        // works reliably even if Windows drops the low-level hook or focus flickers on Alt/Win.
        if let Some(setting) = rec_hk.as_deref() {
            let captured = ui.ctx().input(|i| {
                let mut cancel = false;
                let mut combo: Option<String> = None;
                for ev in &i.events {
                    if let egui::Event::Key {
                        key,
                        physical_key,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    } = ev
                    {
                        let win = hotkey::win_modifier_down();
                        if *key == egui::Key::Escape
                            && !modifiers.ctrl
                            && !modifiers.alt
                            && !modifiers.shift
                            && !win
                        {
                            cancel = true;
                            break;
                        }
                        if let Some(name) = egui_key_to_hotkey_name(physical_key.unwrap_or(*key)) {
                            combo = Some(hotkey::format_combo(
                                modifiers.ctrl,
                                modifiers.alt,
                                modifiers.shift,
                                win,
                                name,
                            ));
                            break;
                        }
                    }
                }
                (cancel, combo)
            });
            if captured.0 {
                self.ctrl.lock().cancel_record_hotkey();
            } else if let Some(combo) = captured.1 {
                self.ctrl.lock().finish_record_hotkey(setting, &combo);
            }
        }

        let live_prompt = if rec_hk.is_some() {
            recording_prompt_label(ui.ctx())
        } else {
            String::new()
        };

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = theme::look(16., 5.);

            panel_card(
                ui,
                "Keyboard hotkeys",
                Some(theme::look("Click a key, then press the new one. Esc cancels.", "Click a key, then press the new combination (Esc to cancel).")),
                |_| {},
                |ui| {
                    for (key, title, value, hint) in [
                        ("hotkey", "Clip hotkey", &settings.hotkey, Some("Saves the current buffer while listening.")),
                        ("recording_hotkey", "Start / stop recording", &settings.recording_hotkey,
                            Some("Press twice to confirm when starting desktop recording outside normal video capture.")),
                        ("screenshot_hotkey", "Screenshot hotkey", &settings.screenshot_hotkey,
                            Some("Capture your selected display, even with your mic off.")),
                        ("pause_hotkey", "Pause / resume hotkey", &settings.pause_hotkey, None),
                        ("editor_undo", "Undo edit", &settings.editor_undo, Some("While editing videos and screenshots.")),
                        ("editor_redo", "Redo edit", &settings.editor_redo, Some("Restore the last edit you undid.")),
                    ] {
                        let recording = rec_hk.as_deref() == Some(key);
                        let label = if recording {
                            live_prompt.clone()
                        } else {
                            hotkey_label(value)
                        };
                        ui.push_id(key, |ui| {
                            setting_row(ui, title, hint, false, key != "editor_redo", |ui| {
                                if !value.is_empty() && ghost_button(ui, None, "Clear", 28., false).clicked() {
                                    self.cancel_shortcut_capture();
                                    self.ctrl.lock().mutate_settings(|s| {
                                        match key {
                                            "hotkey" => s.hotkey.clear(),
                                            "recording_hotkey" => s.recording_hotkey.clear(),
                                            "screenshot_hotkey" => s.screenshot_hotkey.clear(),
                                            "editor_undo" => s.editor_undo.clear(),
                                            "editor_redo" => s.editor_redo.clear(),
                                            _ => s.pause_hotkey.clear(),
                                        }
                                    });
                                }
                                let resp = hotkey_button(ui, &label, recording);
                                if resp.clicked() {
                                    resp.surrender_focus();
                                    self.cancel_shortcut_capture();
                                    if !recording {
                                        self.ctrl.lock().start_record_hotkey(key);
                                    }
                                }
                            });
                        });
                    }
                },
            );

            panel_card(
                ui,
                "Controller / racing wheel button",
                None,
                |_| {},
                |ui| {
                    let lbl = if pad_capturing {
                        "Press a button…".to_string()
                    } else if let Some(b) = &settings.pad_button {
                        gamepad::label(b)
                    } else {
                        "Not set".to_string()
                    };
                    setting_row(
                        ui,
                        "Button",
                        Some("Gamepad or racing wheel input."),
                        false,
                        true,
                        |ui| {
                            if settings.pad_button.is_some()
                                && ghost_button(ui, None, "Clear", 28.0, false).clicked()
                            {
                                self.cancel_shortcut_capture();
                                self.ctrl.lock().mutate_settings(|s| s.pad_button = None);
                            }
                            if hotkey_button(ui, &lbl, pad_capturing).clicked() {
                                if pad_capturing {
                                    self.ctrl.lock().stop_pad_capture();
                                } else {
                                    self.cancel_shortcut_capture();
                                    self.ctrl.lock().start_pad_capture();
                                }
                            }
                        },
                    );

                    let mut pad_mode: u8 = if settings.pad_mode == "always" { 1 } else { 0 };
                    setting_row(ui, "Works", None, false, false, |ui| {
                        if choice(
                            ui,
                            "pad_mode",
                            &mut pad_mode,
                            &[("While a popup shows", 0), ("Any time", 1)],
                        ) {
                            let val = if pad_mode == 1 { "always" } else { "popup" }.to_string();
                            self.ctrl.lock().mutate_settings(|s| s.pad_mode = val);
                        }
                    });
                },
            );
        });
    }

    // ==================== NOTIFICATION VIEW ====================

    fn ui_notification(
        &mut self,
        ui: &mut egui::Ui,
        settings: &Settings,
        devices: &crate::core::wasapi::AudioDeviceList,
        telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
    ) {
        let mut test_notify = false;
        ui.horizontal(|ui| {
            if secondary_button(ui, Some(Icon::Notification), "Show Test Notification", 30.0)
                .clicked()
            {
                test_notify = true;
            }
        });

        if theme::fresh() { ui.add_space(8.); }
        if test_notify {
            if !self.bridge.try_test_notification() {
                self.flash("Finish the current clip or dismiss its notification before testing.");
            }
        }

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 16.0;

            panel_card(
                ui,
                "Display & position",
                None,
                |_| {},
                |ui| {
                    let mons = winutil::enumerate_monitors();
                    let current_lbl = mons
                        .get(settings.monitor.saturating_sub(1))
                        .map(|m| m.display_label())
                        .unwrap_or_else(|| format!("Monitor {}", settings.monitor));
                    setting_row(ui, "Monitor", None, false, true, |ui| {

                        combo_box(ui, "monitor_combo", CHOICE_WIDTH, &current_lbl, |ui| {
                            for m in &mons {
                                if ui
                                    .selectable_label(
                                        settings.monitor == m.index,
                                        m.display_label(),
                                    )
                                    .clicked()
                                {
                                    let idx = m.index;
                                    self.ctrl.lock().mutate_settings(|s| s.monitor = idx);
                                    self.bridge.sync_toast_now();
                                }
                            }
                        });
                        if secondary_button(ui, None, "Identify Displays", 28.0).clicked() {
                            show_display_badges();
                        }
                    });

                    // Interactive 3x3 dark screen position picker
                    ui.scope(|ui| {
                        ui.spacing_mut().interact_size.y = 112.0;
                        setting_row(
                            ui,
                            "Popup position",
                            Some(&if theme::fresh() { sentence(&settings.position) } else { settings.position.clone() }),
                            false,
                            true,
                            |ui| {
                                let grid = [
                                    ["top-left", "top-center", "top-right"],
                                    ["middle-left", "center", "middle-right"],
                                    ["bottom-left", "bottom-center", "bottom-right"],
                                ];
                                ui.allocate_ui_with_layout(
                                    Vec2::new(176.0, 110.0),
                                    egui::Layout::top_down(egui::Align::LEFT),
                                    |ui| {
                                        egui::Frame::new()
                                            .fill(col_bg())
                                            .stroke(Stroke::new(1.0_f32, col_line2()))
                                            .corner_radius(CornerRadius::same(radius_sm()))
                                            .inner_margin(egui::Margin::same(7))
                                            .show(ui, |ui| {
                                                ui.spacing_mut().item_spacing = Vec2::splat(5.0);
                                                ui.spacing_mut().interact_size.y = 28.0;
                                                for row in grid {
                                                    ui.horizontal(|ui| {
                                                        for pos in row {
                                                            let active = settings.position == pos;
                                                            let (r, resp) = ui.allocate_exact_size(
                                                                Vec2::new(50.0, 28.0),
                                                                Sense::click(),
                                                            );
                                                            if resp.clicked() {
                                                                let p = pos.to_string();
                                                                self.ctrl.lock().mutate_settings(
                                                                    |s| s.position = p,
                                                                );
                                                                self.bridge.sync_toast_now();
                                                            }
                                                            let p = ui.painter();
                                                            let fill = if active {
                                                                col_acc_dim()
                                                            } else if resp.hovered() {
                                                                col_raise()
                                                            } else {
                                                                Color32::TRANSPARENT
                                                            };
                                                            let stroke = if active {
                                                                col_acc_line()
                                                            } else if resp.hovered() {
                                                                col_line3()
                                                            } else {
                                                                col_line2()
                                                            };
                                                            p.rect_filled(
                                                                r,
                                                                CornerRadius::same(5),
                                                                fill,
                                                            );
                                                            p.rect_stroke(
                                                                r,
                                                                CornerRadius::same(5),
                                                                Stroke::new(1.0_f32, stroke),
                                                                StrokeKind::Inside,
                                                            );
                                                            if active {
                                                                p.rect_filled(
                                                                    r.shrink2(Vec2::new(10.0, 7.0)),
                                                                    CornerRadius::same(3),
                                                                    col_acc(),
                                                                );
                                                            }
                                                            let _ = resp
                                                                .on_hover_cursor(
                                                                    egui::CursorIcon::PointingHand,
                                                                )
                                                                .on_hover_text(pos);
                                                        }
                                                    });
                                                }
                                            });
                                    },
                                );
                            },
                        );
                    });

                    let mut size_idx: u8 = match settings.popup_size.as_str() {
                        "small" => 0,
                        "large" => 2,
                        "xlarge" => 3,
                        _ => 1,
                    };
                    setting_row(ui, "Popup size", None, false, true, |ui| {
                        if choice(
                            ui,
                            "popup_size",
                            &mut size_idx,
                            &[("Small", 0), ("Medium", 1), ("Large", 2), ("Extra large", 3)],
                        ) {
                            let val = match size_idx {
                                0 => "small",
                                2 => "large",
                                3 => "xlarge",
                                _ => "medium",
                            }
                            .to_string();
                            self.ctrl.lock().mutate_settings(|s| s.popup_size = val);
                            self.bridge.sync_toast_now();
                        }
                    });

                    let mut secs = settings.popup_seconds;
                    setting_row(ui, "Popup duration", None, false, true, |ui| {
                        ui.label(RichText::new(format!("{} s", secs)).size(12.0).color(col_t1()));
                        if ui
                            .add(egui::Slider::new(&mut secs, 3..=30).show_value(false))
                            .changed()
                        {
                            self.ctrl.lock().mutate_settings(|s| s.popup_seconds = secs);
                        }
                    });

                    let mut quiet = settings.quiet_in_games;
                    let note = if settings.sound_cue {
                        "Clips and screenshots only play the sound while you're in a game. Problems still show."
                    } else {
                        "No popup for clips and screenshots while you're in a game. Turn on Sound cue below to hear them."
                    };
                    setting_row(ui, "Hide popups in games", Some(note), false, true, |ui| {
                        if toggle_switch(ui, &mut quiet).changed() {
                            self.ctrl.lock().mutate_settings(|s| s.quiet_in_games = quiet);
                        }
                    });

                    let mut blocked = settings.block_notice;
                    let note = "Names the app, like Netflix. Repeats at most once every 10 minutes.";
                    setting_row(ui, "Tell me when something blocks recording", Some(note), false, !theme::fresh(), |ui| {
                        if toggle_switch(ui, &mut blocked).changed() {
                            self.ctrl.lock().mutate_settings(|s| s.block_notice = blocked);
                        }
                    });
                },
            );

            let mut cue = settings.sound_cue;
            let cue_on = settings.sound_cue;
            panel_card(
                ui,
                "Sound cue",
                Some("Play a short sound when a popup appears."),
                |ui| {
                    if toggle_switch(ui, &mut cue).changed() {
                        self.ctrl.lock().mutate_settings(|s| s.sound_cue = cue);
                    }
                },
                |ui| {
                    if cue_on {
                        let has_custom = !settings.custom_sound_name.is_empty();
                        let cur_name = if settings.sound_name == "custom" {
                            settings.custom_sound_name.as_str()
                        } else { SOUND_CUES
                            .iter()
                            .find(|(k, _)| *k == settings.sound_name)
                            .map(|(_, l)| *l)
                            .unwrap_or("Soft chime") };
                        setting_row(ui, "Sound", None, false, true, |ui| {
                            combo_box(ui, "cue_sound_combo", CHOICE_WIDTH, cur_name, |ui| {
                                if has_custom {
                                    if ui.selectable_label(settings.sound_name == "custom", "Custom sound")
                                        .on_hover_text(&settings.custom_sound_name).clicked() {
                                        self.ctrl.lock().mutate_settings(|s| s.sound_name = "custom".into());
                                        self.sound_import_error = None;
                                    }
                                    ui.separator();
                                }
                                for &(k, l) in SOUND_CUES {
                                    if ui
                                        .selectable_label(settings.sound_name == k, l)
                                        .clicked()
                                    {
                                        let name = k.to_string();
                                        self.ctrl
                                            .lock()
                                            .mutate_settings(|s| s.sound_name = name);
                                    }
                                }
                            });
                        });

                        let button = if has_custom { "Replace sound\u{2026}" } else { "Choose file\u{2026}" };
                        setting_row(ui, "Custom sound", Some("WAV, MP3 or FLAC. Up to 3 seconds and 5 MB."), false, true, |ui| {
                            if secondary_button(ui, Some(Icon::Folder), button, 28.0)
                                .on_hover_text("Choose a short mono or stereo clip. A copy is saved on this PC.")
                                .clicked() {
                                if let Some(path) = rfd::FileDialog::new()
                                    .set_title("Choose a notification sound")
                                    .add_filter("Short audio", &["wav","mp3","flac"]).pick_file() {
                                    match sounds::import_sound(&path) {
                                        Ok(filename) => {
                                            self.ctrl.lock().mutate_settings(|s| {
                                                s.sound_name = "custom".into();
                                                s.custom_sound_name = filename;
                                            });
                                            self.sound_import_error = None;
                                            self.status_banner = Some(("Custom sound selected. Use Play Test Sound to preview it.".into(), Instant::now() + Duration::from_secs(4)));
                                        }
                                        Err(message) => self.sound_import_error = Some(message.to_owned()),
                                    }
                                }
                            }
                        });
                        if let Some(message) = &self.sound_import_error {
                            egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 8)).show(ui, |ui| {
                                ui.label(RichText::new(message).color(col_warn()).size(12.0));
                            });
                        }
                        let mut vol = settings.sound_volume;
                        setting_row(ui, "Volume", None, false, true, |ui| {
                            ui.label(RichText::new(format!("{}%", vol)).size(12.0).color(col_t1()));
                            if ui
                                .add(egui::Slider::new(&mut vol, 0..=100).show_value(false))
                                .changed()
                            {
                                self.ctrl.lock().mutate_settings(|s| s.sound_volume = vol);
                            }
                        });

                        let dev_lbl = if settings.sound_device.is_empty() {
                            "Windows default".to_string()
                        } else {
                            settings.sound_device.clone()
                        };
                        setting_row(ui, "Output device", None, false, true, |ui| {
                            if secondary_button(ui, Some(Icon::Play), "Play Test Sound", 28.0)
                                .clicked()
                            {
                                sounds::play_chime(
                                    settings.sound_volume,
                                    &settings.sound_device,
                                    &settings.sound_name,
                                );
                            }
                            combo_box(ui, "cue_output_combo", CHOICE_WIDTH, &dev_lbl, |ui| {
                                if ui
                                    .selectable_label(
                                        settings.sound_device.is_empty(),
                                        "Windows default",
                                    )
                                    .clicked()
                                {
                                    self.ctrl
                                        .lock()
                                        .mutate_settings(|s| s.sound_device.clear());
                                }
                                for spk in &devices.speakers {
                                    if ui
                                        .selectable_label(&settings.sound_device == spk, spk)
                                        .clicked()
                                    {
                                        let d = spk.clone();
                                        self.ctrl
                                            .lock()
                                            .mutate_settings(|s| s.sound_device = d);
                                    }
                                }
                            });
                        });

                        let mut excl = settings.exclude_sound_from_clips;
                        setting_row(
                            ui,
                            "Keep out of recorded clips",
                            Some("Hides the sound cue from clips while you still hear it (records all PC audio when on)."),
                            false,
                            false,
                            |ui| {
                                if toggle_switch(ui, &mut excl).changed() {
                                    self.ctrl
                                        .lock()
                                        .mutate_settings(|s| s.exclude_sound_from_clips = excl);
                                }
                            },
                        );
                        if settings.exclude_sound_from_clips {
                            use crate::core::wasapi::LoopbackExclusionState;
                            let outs = settings.outputs.as_deref().unwrap_or(&[]);
                            let warning_msg = if outs.len() > 1 {
                                Some("To use this, keep only 1 PC output turned on in Audio (or pick a different output device above).")
                            } else if outs.len() == 1 {
                                let state = telemetry
                                    .get(&SourceKey::out(outs[0].clone()))
                                    .map(|t| t.exclusion_state)
                                    .unwrap_or(LoopbackExclusionState::Standard);
                                match state {
                                    LoopbackExclusionState::NotDefaultDevice => {
                                        Some("To use this, select your default PC output in Audio (or pick a different output device above).")
                                    }
                                    LoopbackExclusionState::Unavailable => {
                                        Some("Not available on this PC — try picking a different output device above.")
                                    }
                                    LoopbackExclusionState::Active
                                    | LoopbackExclusionState::Standard => None,
                                }
                            } else {
                                None
                            };
                            if let Some(msg) = warning_msg {
                                egui::Frame::new()
                                    .inner_margin(egui::Margin {
                                        left: 20,
                                        right: 20,
                                        top: 0,
                                        bottom: 10,
                                    })
                                    .show(ui, |ui| {
                                        ui.label(RichText::new(msg).size(11.5).color(col_warn()));
                                    });
                            }
                        }
                    } else {
                        egui::Frame::new()
                            .inner_margin(egui::Margin::symmetric(20, 12))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new("Sound cue is disabled.").size(12.0).color(col_t3()),
                                );
                            });
                    }
                },
            );
        });
    }

    // ==================== GENERAL VIEW ====================

    fn appearance_picker(&self, ui: &mut egui::Ui, settings: &Settings) {
        let mut light = settings.light_mode;
        setting_row(ui, "Appearance", None, false, theme::fresh(), |ui| {
            if two_way(ui, "appearance", &mut light, &[("Dark", false), ("Light", true)]) {
                self.ctrl.lock().mutate_settings(|s| s.light_mode = light);
                #[cfg(debug_assertions)]
                if version::design_preview() {
                    let _ =
                        std::fs::write(version::data_dir().join("light.json"), light.to_string());
                }
                ui.ctx().request_repaint();
            }
        });
    }
    /// Labs: pick the look. Only the one chosen at startup is loaded, so switching restarts the app.
    fn look_setting(&self, ui: &mut egui::Ui, settings: &Settings) {
        let mut new_look = settings.new_look;
        let waiting = new_look != theme::fresh();
        let note = match (waiting, new_look) {
            (false, _) => "Scout, warmer colors and bolder pages. Clip it! restarts to switch.",
            (true, true) => "Restart Clip it! to see the new look.",
            (true, false) => "Restart Clip it! to go back to the standard look.",
        };
        setting_row(ui, "New look", Some(note), false, true, |ui| {
            if toggle_switch(ui, &mut new_look).changed() {
                self.ctrl.lock().mutate_settings(|s| {
                    s.new_look = new_look;
                    s.look_card = false;
                });
            }
            if waiting {
                ui.add_space(6.);
                if primary_button(ui, None, "Restart now", 30.).clicked() {
                    self.bridge.schedule_exit(super::bridge::ExitAction::Relaunch);
                }
            }
        });
    }

    fn ui_general(&mut self, ui: &mut egui::Ui, settings: &Settings, update_state: &UpdateState) {
        let mut confirm = settings.confirm_delete;
        theme::group(ui, |ui| {
            self.appearance_picker(ui, settings);
            let mut colors = settings.tray_status_colors;
            setting_row(
                ui,
                "Color-coded system tray icon",
                Some("Green when ready, red while recording, yellow for warnings. Hover to see recording time."),
                false,
                true,
                |ui| {
                    if toggle_switch(ui, &mut colors).changed() {
                        self.ctrl.lock().mutate_settings(|s| s.tray_status_colors = colors);
                    }
                },
            );
            setting_row(
                ui,
                "Confirm before deleting clips",
                Some("Favorites always ask for confirmation."),
                false,
                false,
                |ui| {
                    if toggle_switch(ui, &mut confirm).changed() {
                        self.set_delete_confirmation(confirm);
                    }
                },
            );
        });
        if theme::fresh() { ui.add_space(8.); }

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
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 16.0;

            panel_card(
                ui,
                "Startup",
                None,
                |_| {},
                |ui| {
                    let mut start_win = winutil::startup_enabled();
                    setting_row(
                        ui,
                        "Start with Windows",
                        Some("Opens quietly in the system tray when you sign in."),
                        false,
                        true,
                        |ui| {
                            if toggle_switch(ui, &mut start_win).changed() {
                                winutil::set_startup(start_win);
                            }
                        },
                    );
                    let mut min = settings.start_minimized;
                    setting_row(
                        ui,
                        "Start in system tray when opened manually",
                        Some("Hide the main window when you launch Clip it! yourself."),
                        false,
                        true,
                        |ui| {
                            if toggle_switch(ui, &mut min).changed() {
                                self.ctrl
                                    .lock()
                                    .mutate_settings(|s| s.start_minimized = min);
                            }
                        },
                    );
                    let mut lazy = settings.lazy_tray_ui;
                    setting_row(
                        ui,
                        "Light tray startup",
                        Some("Uses less memory when Clip it! starts in the tray. The window takes a moment to open the first time. Applies the next time it starts."),
                        false,
                        false,
                        |ui| {
                            if toggle_switch(ui, &mut lazy).changed() {
                                self.ctrl
                                    .lock()
                                    .mutate_settings(|s| s.lazy_tray_ui = lazy);
                            }
                        },
                    );
                },
            );

            let ver_sub = format!("{} v{}", version::APP_NAME, version::VERSION);
            panel_card(
                ui,
                "Updates",
                Some(&ver_sub),
                |_| {},
                |ui| {
                    if Updater::supported() {
                        let mut chk = settings.check_updates;
                        setting_row(
                            ui,
                            "Check for updates automatically",
                            None,
                            false,
                            true,
                            |ui| {
                                if toggle_switch(ui, &mut chk).changed() {
                                    self.ctrl.lock().mutate_settings(|s| s.check_updates = chk);
                                }
                            },
                        );

                        let mut auto = settings.auto_install_updates;
                        ui.add_enabled_ui(chk, |ui| {
                            setting_row(
                                ui,
                                "Automatically install updates on startup",
                                Some("Install downloaded updates before recording starts."),
                                false,
                                true,
                                |ui| {
                                    if toggle_switch(ui, &mut auto).changed() {
                                        self.ctrl.lock().mutate_settings(|s| s.auto_install_updates = auto);
                                    }
                                },
                            );
                        });

                        let status_note = match &display_state {
                            UpdateState::Idle => "Ready to check for updates.".to_string(),
                            UpdateState::Unsupported { .. } => {
                                "Updates only run in packaged releases.".to_string()
                            }
                            UpdateState::Checking { .. } => {
                                format!("Looking for a newer version than v{}.", version::VERSION)
                            }
                            UpdateState::UpToDate { .. } => "You're up to date.".to_string(),
                            UpdateState::Available(info) => {
                                format!("Version {} is available.", info.version)
                            }
                            UpdateState::Downloading { version, progress } => {
                                format!("Downloading v{}… {}%", version, progress)
                            }
                            UpdateState::ReadyToInstall { version, startup_ready: true, .. } if chk && auto => {
                                format!("Version {version} will install the next time Clip it! starts.")
                            }
                            UpdateState::ReadyToInstall { version, .. } => {
                                format!(
                                    "Version {} downloaded and ready — restart to apply.",
                                    version
                                )
                            }
                            UpdateState::Installing { version } => {
                                format!("Restarting to apply v{}…", version)
                            }
                            UpdateState::Error { message, .. } => format!("Error: {}", message),
                        };

                        setting_row(
                            ui,
                            "Current status",
                            Some(&status_note),
                            false,
                            true,
                            |ui| {
                                match &display_state {
                                    UpdateState::ReadyToInstall { .. } => {
                                        if primary_button(ui, None, "Restart to Update", 28.0)
                                            .clicked()
                                        {
                                            self.trigger_restart_update();
                                        }
                                    }
                                    UpdateState::Available(_) => {
                                        if primary_button(ui, None, "Download Update", 28.0)
                                            .clicked()
                                        {
                                            self.ctrl.lock().updater.download_latest();
                                        }
                                    }
                                    _ => {}
                                }
                                if checking {
                                    update_check_indicator(ui, "Checking…", rotation);
                                } else if !display_state.is_busy()
                                    && !matches!(
                                        &display_state,
                                        UpdateState::Available(_)
                                            | UpdateState::ReadyToInstall { .. }
                                    )
                                    && secondary_button(ui, Some(Icon::Refresh), "Check Now", 28.0)
                                        .clicked()
                                {
                                    self.check_for_updates(&display_state);
                                }
                            },
                        );
                    } else {
                        setting_row(
                            ui,
                            if version::STORE { "Automatic updates" } else { "Update feed" },
                            Some(&Updater::unsupported_reason()),
                            false,
                            true,
                            |_| {},
                        );
                    }
                    setting_row(ui, "What's New", None, false, false, |ui| {
                        if secondary_button(ui, None, "View Changelog", 28.0).clicked() {
                            self.status_banner = None;
                            self.page = NavPage::WhatsNew;
                        }
                    });
                },
            );

            panel_card(
                ui,
                "Privacy",
                None,
                |_| {},
                |ui| {
                    setting_row(
                        ui,
                        "Privacy policy",
                        Some("Your clips and voice stay on this PC."),
                        false,
                        false,
                        |ui| {
                            if secondary_button(ui, None, "View Policy", 28.0).clicked() {
                                self.privacy_open = true;
                            }
                        },
                    );
                },
            );

            panel_card(
                ui,
                "Tools & diagnostics",
                None,
                |_| {},
                |ui| {
                    setting_row(
                        ui,
                        "Setup guide",
                        Some("Walk through clip mode and audio sources again."),
                        false,
                        true,
                        |ui| {
                            if secondary_button(ui, None, "Run Setup Guide", 28.0).clicked() {
                                self.setup_modal = Some(SetupModal::new(false));
                            }
                        },
                    );

                    setting_row(
                        ui, "Detailed logs", Some("Includes folder, device and game names until you quit."),
                        false, true, |ui| {
                            let flag = &crate::core::crashlog::DETAILED;
                            let mut enabled = flag.load(std::sync::atomic::Ordering::Relaxed);
                            if theme::checkbox(ui, &mut enabled, "Enable").changed() {
                                flag.store(enabled, std::sync::atomic::Ordering::Relaxed);
                            }
                            if secondary_button(ui, None, "Clear logs", 28.0).clicked() {
                                self.flash(if crate::core::crashlog::clear_logs().is_ok() {
                                    "Logs cleared."
                                } else { "Could not clear logs." });
                            }
                        },
                    );

                    setting_row(
                        ui,
                        "Diagnostics",
                        Some("Useful when reporting a bug."),
                        false,
                        false,
                        |ui| {
                            if secondary_button(ui, None, "Open Data / Logs Folder", 28.0).clicked()
                            {
                                let dir = version::data_dir();
                                let _ = std::fs::create_dir_all(&dir);
                                let store = version::STORE.then(crate::core::store::private_data_dir).flatten();
                                self.open_folder(&store.unwrap_or(dir));
                            }
                            if secondary_button(ui, None, "Copy Diagnostics", 28.0).clicked() {
                                let diag = self.ctrl.lock().diagnostics();
                                ui.ctx().copy_text(diag);
                                self.flash("Diagnostics copied to clipboard.");
                            }
                        },
                    );
                },
            );
        });
    }

    fn ui_whats_new(&mut self, ui: &mut egui::Ui) {
        if version::PREVIEW {
            self.view_header(ui, "What's new", "Changes in this Preview build", |_| {});
            let notes = self.whats_new_releases.get_or_insert_with(whatsnew::preview_notes);
            show_release_notes(ui, notes);
            return;
        }
        let mut back = false;
        ui.horizontal(|ui| {
            back = secondary_button(ui, None, "Back to General", 30.0).clicked();
        });
        if back {
            self.page = NavPage::Settings(SettingsTab::General);
        }
        // Both the sidebar and General settings can open this page.
        let releases = self
            .whats_new_releases
            .get_or_insert_with(whatsnew::all_releases);
        show_release_notes(ui, releases);
    }

    // ==================== MODALS ====================

    fn ui_assign_game(&mut self, ctx: &egui::Context) {
        let Some((ids, mut name, focus)) = self.assign_game.take() else { return };
        let games: Vec<(String, usize)> = {
            let c = self.ctrl.lock();
            let settings = c.settings_arc();
            let mut by_key: HashMap<String, (String, usize)> = HashMap::new();
            for g in &settings.games {
                let trimmed = g.name.trim();
                if !trimmed.is_empty() {
                    by_key
                        .entry(trimmed.to_lowercase())
                        .or_insert_with(|| (trimmed.to_owned(), 0));
                }
            }
            for e in &c.history {
                let trimmed = e.game.trim();
                if !trimmed.is_empty() {
                    let entry = by_key
                        .entry(trimmed.to_lowercase())
                        .or_insert_with(|| (trimmed.to_owned(), 0));
                    if e.is_kept() {
                        entry.1 += 1;
                    }
                }
            }
            let mut list: Vec<(String, usize)> = by_key.into_values().collect();
            list.sort_by_cached_key(|(g, _)| g.to_lowercase());
            list
        };
        let mut save = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::new("assign_game"))
            .frame(theme::dialog_frame(24))
            .show(ctx, |ui| {
                ui.set_width(440.);
                ui.spacing_mut().item_spacing.y = 0.;

                // Header
                let heading = if ids.len() == 1 {
                    "Assign game".to_owned()
                } else {
                    format!("Assign game to {} clips", ids.len())
                };
                ui.label(theme::title(ui.ctx(), heading, 18., 18.));
                ui.add_space(4.);
                ui.label(
                    RichText::new("Group clips in your Library without moving any files.")
                        .size(12.5)
                        .color(col_t2()),
                );

                ui.add_space(16.);

                // Search / custom game name input
                let input = egui::TextEdit::singleline(&mut name)
                    .id(egui::Id::new("assign_game_input"))
                    .desired_width(f32::INFINITY)
                    .min_size(Vec2::new(0., 36.))
                    .margin(egui::Margin::symmetric(12, 9))
                    .char_limit(120)
                    .hint_text(
                        RichText::new("Search games or type a new name...").color(col_t3()),
                    )
                    .show(ui);
                if focus {
                    winutil::restore_keyboard_focus_if_foreground(self.bridge.ensure_hwnd());
                    input.response.request_focus();
                    let mut state = input.state;
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(name.chars().count()),
                        )));
                    state.store(ctx, input.response.id);
                }
                if !name.trim().is_empty()
                    && input.response.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                {
                    save = true;
                }

                ui.add_space(12.);

                let trimmed = name.trim().to_owned();
                let query = trimmed.to_lowercase();
                let exact_match = !query.is_empty()
                    && games.iter().any(|(g, _)| g.eq_ignore_ascii_case(&query));
                let filter = !query.is_empty() && !focus && !exact_match;
                let visible: Vec<&(String, usize)> = games
                    .iter()
                    .filter(|(g, _)| !filter || g.to_lowercase().contains(&query))
                    .collect();

                // Recessed game list container
                egui::Frame::new()
                    .fill(col_sub_bg())
                    .stroke(Stroke::new(1.0_f32, col_line()))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::same(6))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .max_height(220.)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.spacing_mut().item_spacing.y = 3.;
                                if !trimmed.is_empty() && !exact_match {
                                    let row_w = ui.available_width();
                                    let (rect, resp) = ui.allocate_exact_size(
                                        Vec2::new(row_w, 36.),
                                        Sense::click(),
                                    );
                                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                    if ui.is_rect_visible(rect) {
                                        let bg = if resp.hovered() {
                                            col_acc_dim().linear_multiply(1.25)
                                        } else {
                                            col_acc_dim()
                                        };
                                        ui.painter().rect(
                                            rect,
                                            CornerRadius::same(8),
                                            bg,
                                            Stroke::new(1.0_f32, col_acc_line()),
                                            StrokeKind::Inside,
                                        );
                                        let icon_rect = Rect::from_center_size(
                                            Pos2::new(rect.left() + 20., rect.center().y),
                                            Vec2::splat(14.),
                                        );
                                        paint_icon(ui.painter(), icon_rect, Icon::Plus, col_acc());
                                        let mut create_job = egui::text::LayoutJob::single_section(
                                            format!("Create \"{trimmed}\""),
                                            egui::TextFormat {
                                                font_id: FontId::proportional(13.5),
                                                color: col_acc2(),
                                                ..Default::default()
                                            },
                                        );
                                        create_job.wrap = egui::text::TextWrapping {
                                            max_width: (rect.width() - 48.).max(40.),
                                            max_rows: 1,
                                            break_anywhere: true,
                                            overflow_character: Some('…'),
                                        };
                                        let create_galley = ui.painter().layout_job(create_job);
                                        ui.painter().galley(
                                            Pos2::new(
                                                rect.left() + 36.,
                                                rect.center().y - create_galley.size().y * 0.5,
                                            ),
                                            create_galley,
                                            Color32::TRANSPARENT,
                                        );
                                    }
                                    if resp.clicked() {
                                        save = true;
                                    }
                                }

                                for (game, count) in &visible {
                                    let selected = !trimmed.is_empty()
                                        && trimmed.eq_ignore_ascii_case(game);
                                    let row_w = ui.available_width();
                                    let (rect, resp) = ui.allocate_exact_size(
                                        Vec2::new(row_w, 36.),
                                        Sense::click(),
                                    );
                                    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                                    if ui.is_rect_visible(rect) {
                                        if selected {
                                            ui.painter().rect(
                                                rect,
                                                CornerRadius::same(8),
                                                col_acc_dim(),
                                                Stroke::new(1.0_f32, col_acc_line()),
                                                StrokeKind::Inside,
                                            );
                                        } else if resp.hovered() {
                                            ui.painter().rect_filled(
                                                rect,
                                                CornerRadius::same(8),
                                                col_hover(),
                                            );
                                        }
                                        let icon_rect = Rect::from_center_size(
                                            Pos2::new(rect.left() + 20., rect.center().y),
                                            Vec2::splat(14.),
                                        );
                                        paint_icon(
                                            ui.painter(),
                                            icon_rect,
                                            Icon::Games,
                                            if selected { col_acc() } else { col_t3() },
                                        );

                                        let right_pad = if selected { 32. } else { 12. };
                                        let badge = match *count {
                                            0 => String::new(),
                                            1 => "1 clip".to_owned(),
                                            n => format!("{n} clips"),
                                        };
                                        let badge_x = rect.right() - right_pad;
                                        let mut max_name_w = (badge_x - (rect.left() + 36.)).max(40.);
                                        if !badge.is_empty() {
                                            let badge_galley = ui.painter().layout_no_wrap(
                                                badge,
                                                FontId::proportional(11.5),
                                                if selected { col_acc2() } else { col_t3() },
                                            );
                                            let bw = badge_galley.size().x;
                                            max_name_w = (max_name_w - bw - 10.).max(40.);
                                            ui.painter().galley(
                                                Pos2::new(
                                                    badge_x - bw,
                                                    rect.center().y - badge_galley.size().y * 0.5,
                                                ),
                                                badge_galley,
                                                Color32::TRANSPARENT,
                                            );
                                        }

                                        let mut job = egui::text::LayoutJob::single_section(
                                            game.clone(),
                                            egui::TextFormat {
                                                font_id: FontId::proportional(13.5),
                                                color: if selected { col_acc2() } else { col_t1() },
                                                ..Default::default()
                                            },
                                        );
                                        job.wrap = egui::text::TextWrapping {
                                            max_width: max_name_w,
                                            max_rows: 1,
                                            break_anywhere: true,
                                            overflow_character: Some('…'),
                                        };
                                        let galley = ui.painter().layout_job(job);
                                        ui.painter().galley(
                                            Pos2::new(
                                                rect.left() + 36.,
                                                rect.center().y - galley.size().y * 0.5,
                                            ),
                                            galley,
                                            Color32::TRANSPARENT,
                                        );

                                        if selected {
                                            let cx = rect.right() - 16.;
                                            let cy = rect.center().y;
                                            ui.painter().add(egui::Shape::line(
                                                vec![
                                                    Pos2::new(cx - 4.5, cy + 0.2),
                                                    Pos2::new(cx - 1.2, cy + 3.5),
                                                    Pos2::new(cx + 4.8, cy - 3.3),
                                                ],
                                                Stroke::new(1.8_f32, col_acc()),
                                            ));
                                        }
                                    }
                                    if resp.double_clicked() {
                                        name.clone_from(game);
                                        save = true;
                                    } else if resp.clicked() {
                                        name.clone_from(game);
                                    }
                                }

                                if visible.is_empty() && trimmed.is_empty() {
                                    ui.add_space(16.);
                                    ui.vertical_centered(|ui| {
                                        ui.label(
                                            RichText::new("No games yet — type a name above to create one.")
                                                .size(12.5)
                                                .color(col_t3()),
                                        );
                                    });
                                    ui.add_space(16.);
                                }
                            });
                    });

                ui.add_space(16.);
                paint_hairline(ui, col_line());
                ui.add_space(14.);

                // Footer actions
                ui.horizontal(|ui| {
                    if ghost_button(ui, None, "Move to Desktop", 32., false).clicked() {
                        name.clear();
                        save = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.;
                        save |= ui
                            .add_enabled_ui(!name.trim().is_empty(), |ui| {
                                primary_button(ui, None, "Save", 32.)
                            })
                            .inner
                            .clicked();
                        cancel = secondary_button(ui, None, "Cancel", 32.).clicked();
                    });
                });
            });
        if save {
            let game = games
                .iter()
                .find(|(g, _)| g.eq_ignore_ascii_case(name.trim()))
                .map_or(name.trim(), |(g, _)| g.as_str());
            let (result, dirty) = {
                let mut ctrl = self.ctrl.lock();
                (ctrl.assign_game(&ids, game), ctrl.has_unsaved_history())
            };
            match result {
                Ok(()) => {
                    self.selected.clear();
                    self.selecting = false;
                    let group = if game.is_empty() { "Desktop" } else { game };
                    if dirty {
                        self.flash(format!("Grouped under {group} (waiting to save Library)."));
                    } else {
                        self.flash(format!("Grouped under {group}."));
                    }
                }
                Err(err) => self.flash(err),
            }
        } else if !cancel && !modal.should_close() {
            self.assign_game = Some((ids, name, false));
        }
    }

    fn ui_rename_clip(&mut self, ctx: &egui::Context) {
        let Some((id, mut title, focus)) = self.rename_clip.take() else {
            return;
        };
        let mut save = false;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::new("rename_clip"))
            .frame(theme::dialog_frame(24))
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.spacing_mut().item_spacing.y = 12.0;
                ui.label(theme::title(ui.ctx(), "Rename", 18., 18.));
                let input = egui::TextEdit::singleline(&mut title)
                    .id(egui::Id::new("rename_clip_input"))
                    .desired_width(f32::INFINITY)
                    .min_size(Vec2::new(0.0, 36.0))
                    .margin(egui::Margin::symmetric(12, 9))
                    .char_limit(120)
                    .hint_text(RichText::new("Automatic title").color(col_t3()))
                    .show(ui);
                if focus {
                    winutil::restore_keyboard_focus_if_foreground(self.bridge.ensure_hwnd());
                    input.response.request_focus();
                    let mut state = input.state;
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(title.chars().count()),
                        )));
                    state.store(ctx, input.response.id);
                }
                save = input.response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.label(
                    RichText::new(
                        "Leave blank to restore the automatic title. The file name stays the same.",
                    )
                    .size(12.5)
                    .color(col_t2()),
                );
                ui.add_space(2.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    save |= primary_button(ui, None, "Save", 32.0).clicked();
                    cancel = secondary_button(ui, None, "Cancel", 32.0).clicked();
                });
            });
        if save {
            let (result, dirty) = {
                let mut ctrl = self.ctrl.lock();
                (ctrl.rename_clip(id, &title), ctrl.has_unsaved_history())
            };
            match result {
                Ok(()) => {
                    if dirty {
                        self.flash("Clip title updated (waiting to save Library).");
                    } else {
                        self.flash("Clip title updated.");
                    }
                }
                Err(err) => self.flash(err),
            }
        } else if !cancel && !modal.should_close() {
            self.rename_clip = Some((id, title, false));
        }
    }

    fn ui_delete_unsaved_modal(&mut self, ctx: &egui::Context) {
        let Some(req) = self.confirm_delete_unsaved.clone() else {
            return;
        };
        let mut confirm = false;
        let mut cancel = false;
        let dialog = egui::Modal::new(egui::Id::new("delete_unsaved"))
            .frame(theme::question_frame())
            .show(ctx, |ui| {
                ui.set_width(400.0);
                ui.spacing_mut().item_spacing.y = 14.0;
                ui.label(theme::title(ui.ctx(), format!("Move {} to the Recycle Bin?", clip_count(req.ids.len())), 18., 17.));
                let mut body = String::from(
                    "They'll be removed from your Library and your clips folder. Manual recordings, favorites, screenshots and edited copies stay.",
                );
                if let Some(scope) = &req.scope {
                    body = format!("{scope} {body}");
                }
                ui.label(RichText::new(body).size(13.0).color(col_t2()));
                let mut note = String::from("You can restore clips from the Windows Recycle Bin.");
                if req.bytes > 0 {
                    note = format!("Frees about {}. {note}", format_library_size(req.bytes));
                }
                ui.label(RichText::new(note).size(12.5).color(col_t3()));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    confirm = danger_button(ui, Some(Icon::Trash), "Move to Recycle Bin", 30.0)
                        .clicked();
                    cancel = secondary_button(ui, None, "Cancel", 30.0).clicked();
                });
            });
        if confirm {
            self.start_delete_unsaved(ctx, &req.ids);
        }
        if confirm || cancel || dialog.should_close() {
            self.confirm_delete_unsaved = None;
        }
    }

    fn start_delete_unsaved(&mut self, ctx: &egui::Context, ids: &[u64]) {
        // Re-check against the live Library: a clip favorited since the click stays.
        let targets = self.ctrl.lock().unsaved_clip_files(ids);
        if targets.is_empty() {
            self.flash("Nothing to delete. Manual recordings, favorites, screenshots and edited copies stay.");
            return;
        }
        self.start_delete(ctx, targets, 0, DeleteKind::Unsaved);
    }

    fn deleting_many(&self) -> bool {
        self.delete_jobs.iter().any(|job| job.kind != DeleteKind::Single)
    }

    /// The Recycle Bin can take seconds on a slow drive, so the window never waits for it.
    /// Quitting waits for this job, and the Library updates even while the window is hidden.
    fn start_delete(&mut self, ctx: &egui::Context, targets: Vec<(u64, String)>, refused: usize, kind: DeleteKind) {
        let (tx, done) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        let ctrl = Arc::clone(&self.ctrl);
        let started = self.bridge.start_export(move || {
            let result = recycle_clip_files(targets, winutil::move_to_recycle_bin);
            let saved = ctrl.lock().finish_unsaved_cleanup(&result.removed);
            let _ = tx.send((result, saved));
            ctx.request_repaint();
        });
        match started {
            Ok(()) => self.delete_jobs.push(DeleteJob { done, refused, kind }),
            Err(_) => self.flash("Could not start deleting clips. Try again."),
        }
    }

    fn poll_deletes(&mut self) {
        let mut i = 0;
        while i < self.delete_jobs.len() {
            let outcome = match self.delete_jobs[i].done.try_recv() {
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    i += 1;
                    continue;
                }
                result => result.ok(),
            };
            let DeleteJob { refused, kind, .. } = self.delete_jobs.remove(i);
            self.library_files.last_check = None;
            if kind != DeleteKind::Single {
                self.selected.clear();
                self.selecting = false;
            }
            let Some((result, saved)) = outcome else {
                self.flash("Deleting clips stopped early. Check your Library.");
                continue;
            };
            if self.preview_clip.as_ref().is_some_and(|p| result.removed.contains(&p.runtime_id)) {
                self.preview_clip = None;
            }
            let failed = result.failed + refused;
            if kind == DeleteKind::Unsaved {
                self.flash(unsaved_delete_message(&result, saved));
            } else if failed > 0 {
                self.flash(format!("Could not delete {}.", clip_count(failed)));
            }
        }
    }

    fn ui_privacy_modal(&mut self, ctx: &egui::Context) {
        if !self.privacy_open {
            return;
        }
        let dialog = egui::Modal::new(egui::Id::new("privacy_policy"))
            .frame(theme::question_frame())
            .show(ctx, |ui| {
                ui.set_width(560.);
                ui.label(theme::title(ui.ctx(), "Privacy policy", 20., 20.));
                ui.add_space(6.);
                let height = (ctx.screen_rect().height() - 220.).clamp(160., 440.);
                egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 7.;
                    show_note_lines(ui, &whatsnew::privacy_policy());
                });
                ui.add_space(12.);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    primary_button(ui, None, "Done", 30.).clicked()
                }).inner
            });
        if dialog.inner || dialog.should_close() {
            self.privacy_open = false;
        }
    }

    fn ui_phrases_modal(&mut self, ctx: &egui::Context, settings: &Settings) {
        let Some(target) = self.phrase_editor else {
            self.confirm_phrase_reset = false;
            return;
        };
        let screenshot = target == PhraseEditor::Screenshots;
        let (defaults, custom, off, listening) = if screenshot {
            (&[config::SCREENSHOT_PHRASE][..], &settings.custom_screenshot_phrases,
                &settings.screenshot_phrases_off, voice::screenshot_enabled(settings))
        } else {
            (CLIP_PHRASES, &settings.custom_clip_phrases, &settings.phrases_off, settings.hype_phrases)
        };
        // The question on top closes first.
        if !self.confirm_phrase_reset && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.phrase_editor = None;
            self.new_phrase_error = None;
            return;
        }

        let mut close_modal = false;
        let mut try_add = false;
        let mut remove_phrase: Option<String> = None;
        let mut toggle_off: Option<(String, bool)> = None;
        let mut reset_defaults = false;

        egui::Modal::new(egui::Id::new("clip_phrases"))

            .frame(theme::dialog_frame(20))
            .show(ctx, |ui| {
                ui.set_width(480.);
                ui.heading(if screenshot { "Screenshot phrases" } else { "Clip phrases" });
                ui.spacing_mut().item_spacing.y = 12.0;
                ui.label(
                    RichText::new(match (screenshot, listening) {
                        (true, true) => "Say any checked word or phrase to take a screenshot.",
                        (true, false) => "Turn on Screenshot phrases in Voice commands to use these.",
                        (false, true) => "Say any checked word or phrase to save a clip.",
                        (false, false) => "Turn on Clip phrases in Voice commands to use these.",
                    })
                        .size(12.5)
                        .color(col_t2()),
                );

                // Add phrase input row
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let input_w = (ui.available_width() - 74.0).max(180.0);
                    let resp = ui.add_sized(
                        Vec2::new(input_w, 30.0),
                        egui::TextEdit::singleline(&mut self.new_phrase_input)
                            .hint_text(RichText::new(if screenshot { "e.g. snap that" } else { "e.g. save that" }).color(col_t3()))
                            .margin(egui::Margin::symmetric(10, 6)),
                    );
                    if resp.changed() {
                        self.new_phrase_error = None;
                    }
                    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        try_add = true;
                    }
                    if primary_button(ui, None, "Save", 30.0).clicked() {
                        try_add = true;
                    }
                });

                if let Some(err) = &self.new_phrase_error {
                    ui.label(RichText::new(err).size(12.0).color(col_warn()));
                }
                ui.label(
                    RichText::new("Added phrases are experimental. They may be less accurate and use a bit more system resources.")
                        .size(12.0)
                        .color(col_t3()),
                );

                paint_hairline(ui, col_line());

                egui::ScrollArea::vertical().max_height(180.).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.horizontal_wrapped(|ui| {
                        for &p in defaults {
                            let mut on = !off.iter().any(|x| x == p);
                            if check_chip(ui, &format!("\"{}\"", p), &mut on).changed() {
                                toggle_off = Some((p.to_string(), on));
                            }
                        }
                        for p in custom {
                            let mut on = !off.iter().any(|x| x == p);
                            let (toggled, removed) = removable_phrase_chip(ui, p, &mut on);
                            if toggled {
                                toggle_off = Some((p.clone(), on));
                            }
                            if removed {
                                remove_phrase = Some(p.clone());
                            }
                        }
                    });
                });

                ui.add_space(4.0);
                let has_changes = !custom.is_empty() || !off.is_empty();
                ui.horizontal(|ui| {
                    if has_changes
                        && ghost_button(ui, None, "Reset defaults", 30.0, false).clicked()
                    {
                        self.confirm_phrase_reset = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if primary_button(ui, None, "Done", 30.0).clicked() {
                            close_modal = true;
                        }
                    });
                });
            });

        if self.confirm_phrase_reset {
            let mut cancel = false;
            let dialog = egui::Modal::new(egui::Id::new("reset_phrases"))
                .frame(theme::question_frame())
                .show(ctx, |ui| {
                    ui.set_width(360.);
                    ui.label(theme::title(ui.ctx(), "Reset phrases?", 20., 20.));
                    ui.add_space(6.);
                    ui.label(RichText::new(phrase_reset_message(custom.len())).color(col_t2()));
                    ui.add_space(16.);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        reset_defaults = danger_button(ui, None, "Reset", 34.).clicked();
                        cancel = secondary_button(ui, None, "Cancel", 34.).clicked();
                    });
                });
            if reset_defaults || cancel || dialog.should_close() {
                self.confirm_phrase_reset = false;
            }
        }

        if try_add {
            let cleaned = clean_phrase(&self.new_phrase_input);
            if !cleaned.chars().any(|c| c.is_ascii_alphanumeric()) {
                self.new_phrase_error = Some("Enter a word or short phrase first.".to_string());
            } else if let Some(reason) = voice::phrase_conflict(&cleaned, screenshot, settings) {
                self.new_phrase_error = Some(reason.to_owned());
            } else {
                self.ctrl.lock().mutate_settings(|s| {
                    let (custom, off) = target.lists_mut(s);
                    off.retain(|x| x != &cleaned);
                    custom.push(cleaned);
                });
                self.new_phrase_input.clear();
                self.new_phrase_error = None;
            }
        }
        if let Some((phrase, on)) = toggle_off {
            self.ctrl.lock().mutate_settings(|s| {
                let (_, off) = target.lists_mut(s);
                if on {
                    off.retain(|x| x != &phrase);
                } else if !off.contains(&phrase) {
                    off.push(phrase);
                }
            });
        }
        if let Some(phrase) = remove_phrase {
            self.ctrl.lock().mutate_settings(|s| {
                let (custom, off) = target.lists_mut(s);
                custom.retain(|x| x != &phrase);
                off.retain(|x| x != &phrase);
            });
            self.new_phrase_error = None;
        }
        if reset_defaults {
            self.ctrl.lock().mutate_settings(|s| {
                let (custom, off) = target.lists_mut(s);
                custom.clear();
                off.clear();
            });
            self.new_phrase_error = None;
        }
        if close_modal {
            self.phrase_editor = None;
            self.new_phrase_error = None;
        }
    }

    fn ui_setup_modal(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
        devices: &crate::core::wasapi::AudioDeviceList,
        telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
    ) {
        if let Some(began) = self.setup_swipe {
            let p = (ctx.input(|i| i.time) - began) / onboarding::SWIPE;
            if p >= 0.5 {
                self.setup_modal = None;
                onboarding::release_guide_art(ctx);
            }
            if p < 1. {
                onboarding::swipe(ctx, p as f32);
                ctx.request_repaint();
            } else {
                self.setup_swipe = None;
            }
        }
        let Some(mut modal) = self.setup_modal.take() else {
            return;
        };
        let t = modal.scene.tick(ctx);
        let screen = ctx.screen_rect();
        let mut keep_open = true;

        let response = egui::Modal::new(egui::Id::new("setup-guide"))
            .backdrop_color(Color32::TRANSPARENT)
            .frame(egui::Frame::NONE)
            .show(ctx, |ui| {
                ui.set_min_size(screen.size());
                ui.set_max_size(screen.size());
                modal.scene.background(ui.painter(), screen, t);

                if modal.scene.welcoming() {
                    if modal.scene.welcome(ui, screen, t) {
                        modal.scene.enter(t);
                    }
                } else {
                    // Wide windows keep the words and the card together.
                    let stage = Rect::from_center_size(screen.center(), Vec2::new(screen.width().min(1320.), screen.height().min(860.)));
                    let card_size = Vec2::new((stage.width() * 0.54).clamp(500., 620.), (stage.height() - 56.).min(564.));
                    let card = Rect::from_center_size(
                        Pos2::new(stage.right() - stage.width() * 0.035 - card_size.x / 2., stage.center().y), card_size);
                    let left = stage.left() + stage.width() * 0.05;
                    let column = Rect::from_min_max(Pos2::new(left, card.top()), Pos2::new(card.left() - 30., card.bottom()));
                    let (headline, note, mood) = setup_words(modal.step, settings, t);
                    modal.scene.side(ui, screen, column, t, [&headline.0, &headline.1], note, mood);
                    keep_open = self.setup_card(ui, card, &mut modal, settings, devices, telemetry, t);
                }
                if let Some(cue) = modal.scene.poke(ui, t) {
                    sounds::play_chime(settings.sound_volume, &settings.sound_device, cue);
                }
                if !modal.first_run {
                    let corner = Rect::from_min_size(Pos2::new(screen.right() - 44., screen.top() + 10.), Vec2::splat(32.));
                    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(corner));
                    if theme::close_button(&mut ui, 32., "Close setup", Color32::from_rgb(0xE8, 0xDD, 0xD8)).clicked() {
                        keep_open = false;
                    }
                }
            });

        if !modal.first_run && response.should_close() {
            keep_open = false;
        }
        if keep_open {
            self.setup_modal = Some(modal);
        }
    }

    /// The settings half of the guide. Returns false once the guide should close.
    #[allow(clippy::too_many_arguments)]
    fn setup_card(
        &mut self,
        ui: &mut egui::Ui,
        card: Rect,
        modal: &mut SetupModal,
        settings: &Settings,
        devices: &crate::core::wasapi::AudioDeviceList,
        telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
        t: f32,
    ) -> bool {
        let arrived = modal.scene.card(t);
        let card = card.translate(Vec2::new((1. - arrived) * card.width() * 0.9, 0.));
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(card.shrink2(Vec2::new(26., 22.))));
        ui.set_opacity(arrived);
        ui.painter().add(egui::Shadow { offset: [0, 18], blur: 60, spread: 4, color: Color32::from_black_alpha(150) }.as_shape(card, 20));
        ui.painter().rect(card, 20, col_card(), Stroke::new(1.0_f32, col_line2()), StrokeKind::Inside);

        let before = modal.step;
        let labels = ["Clips", "Audio", "Sounds", "Voice", "Behavior", "Ready"];
        if let Some(step) = onboarding::progress(&mut ui, &labels, modal.step as usize, modal.furthest as usize) {
            modal.step = step as u8;
            modal.editing = false;
        }
        ui.add_space(12.);

        let footer = 58.;
        let content = ui.available_rect_before_wrap();
        let content = content.with_max_y(content.bottom() - footer);
        let (shift, shown) = modal.scene.slide(t);
        let mut body = ui.new_child(egui::UiBuilder::new().max_rect(content.translate(Vec2::new(shift, 0.))));
        body.multiply_opacity(shown);
        body.shrink_clip_rect(content.expand2(Vec2::new(24., 0.)));
        let (edit_step, audio_sources_available) = egui::ScrollArea::vertical()
            .id_salt(("setup_step", modal.step))
            .auto_shrink(false)
            .show(&mut body, |ui| {
                ui.spacing_mut().item_spacing.y = 2.;
                self.setup_step(ui, modal, settings, devices, telemetry, t)
            })
            .inner;

        let mut open = true;
        let bar = Rect::from_min_max(Pos2::new(content.left(), content.bottom() + 14.), Pos2::new(content.right(), content.bottom() + footer));
        let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::right_to_left(egui::Align::Center)));
        let next = match modal.step {
            5 => "Start clipping",
            _ if modal.editing => "Back to summary",
            _ => "Next",
        };
        let can_advance = modal.step != 1 || settings.use_video_mode() || audio_sources_available;
        let clicked = ui.add_enabled_ui(can_advance, |ui| {
            onboarding::big_button(ui, next, Vec2::new(if next == "Next" { 118. } else { 178. }, 42.)).clicked()
        }).inner;
        if clicked && self.setup_swipe.is_none() {
            if modal.step == 5 {
                self.ctrl.lock().complete_setup();
                if modal.scene.still() {
                    open = false;
                } else {
                    self.setup_swipe = Some(ui.input(|i| i.time));
                }
            } else {
                modal.step = if modal.editing { 5 } else { modal.step + 1 };
                modal.editing = false;
            }
        }
        if modal.step > 0 && ghost_button(&mut ui, None, "Back", 42., false).clicked() {
            modal.editing = false;
            modal.step -= 1;
        }
        if let Some(step) = edit_step {
            modal.step = step;
            modal.editing = true;
        }
        modal.furthest = modal.furthest.max(modal.step);
        if modal.step != before {
            modal.scene.step_to(t, modal.step > before);
        }
        open
    }

    /// One page of settings. Returns a page to edit, and whether there is anything to record from.
    fn setup_step(
        &mut self,
        ui: &mut egui::Ui,
        modal: &SetupModal,
        settings: &Settings,
        devices: &crate::core::wasapi::AudioDeviceList,
        telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
        t: f32,
    ) -> (Option<u8>, bool) {
        let hint = meter_hint(self.ctrl.lock().status());
        let mut audio_sources_available = settings.listen_mic ||
            connected_outputs(settings.outputs.as_deref().unwrap_or_default(), &devices.speakers) > 0;
        let startup_enabled = winutil::startup_enabled();
        let mut edit_step = None;
        match modal.step {
            0 => {
                onboarding::clip_preview(ui, settings.audio_clip_length, settings.audio_clip_forward, t);
                ui.add_space(8.);
                let mut back_len=settings.audio_clip_length;
                let mut forward_len=settings.audio_clip_forward;
                setting_row(ui,"Before the moment",None,false,false,|ui|{
                    if clip_length_control(ui,&mut back_len,5..=MAX_LOOKBACK_SECS,30){self.ctrl.lock().mutate_settings(|s|s.audio_clip_length=back_len);}
                });
                setting_row(ui,"After the moment",Some(&format!("Up to {} per clip",clip_length_label(setup_total_clip_duration(back_len,forward_len)))),false,false,|ui|{
                    if clip_length_control(ui,&mut forward_len,0..=60,10){self.ctrl.lock().mutate_settings(|s|s.audio_clip_forward=forward_len);}
                });
                self.cleanup_setting(ui,settings);

                if settings.use_video_mode() {
                    let mut quality = quality_preset(settings.video_bitrate_mbps);
                    let options = setup_quality_options(quality);
                    if version::LOCAL_TEST {
                        static FIRST_VIEW: std::sync::Once = std::sync::Once::new();
                        FIRST_VIEW.call_once(|| log::info!("Setup guide opened on Clips with video quality options: {options:?}"));
                    }
                    setting_row(ui, "Video quality", Some("Higher quality uses more storage."), false, false, |ui| {
                        if choice(ui, "setup_quality", &mut quality, options) {
                            self.ctrl.lock().mutate_settings(|s| s.video_bitrate_mbps = quality);
                        }
                    });

                    let monitors = winutil::enumerate_monitors();
                    let refresh_hz = monitors
                        .iter()
                        .find(|m| m.matches_capture(settings.video_monitor, &settings.video_display_id))
                        .or_else(|| monitors.first())
                        .map_or(60, |m| m.refresh_hz);
                    let (mut fps_now, fps_options, fps_hint) =
                        frame_rate_choices(settings.video_fps, refresh_hz);
                    setting_row(ui,"Frame rate",Some(&fps_hint),false,false,|ui|{
                        if choice(ui,"setup_fps",&mut fps_now,&fps_options){self.ctrl.lock().mutate_settings(|s|s.video_fps=fps_now);}
                    });

                }
            }
            1 => {
                let mut mic_enabled = settings.listen_mic;
                setting_row(
                    ui,
                    "Your microphone",
                    Some("Records your voice."),
                    false,
                    true,
                    |ui| {
                        if toggle_switch(ui, &mut mic_enabled).changed() {
                            self.ctrl.lock().mutate_settings(|s| {
                                s.listen_mic = mic_enabled;
                            });
                        }
                    },
                );
                if mic_enabled {
                    let mic_label = if settings.mic_device.is_empty() {
                        "Windows default".to_string()
                    } else {
                        settings.mic_device.clone()
                    };
                    setting_row(
                        ui,
                        "Microphone device",
                        None,
                        true,
                        true,
                        |ui| {
                            combo_box(
                                ui,
                                "setup_mic_device",
                                SETUP_DEVICE_WIDTH,
                                &mic_label,
                                |ui| {
                                    if ui
                                        .selectable_label(
                                            settings.mic_device.is_empty(),
                                            "Windows default",
                                        )
                                        .clicked()
                                    {
                                        self.ctrl
                                            .lock()
                                            .mutate_settings(|s| s.mic_device.clear());
                                    }
                                    for mic in &devices.mics {
                                        if ui
                                            .selectable_label(
                                                settings.mic_device == *mic,
                                                mic,
                                            )
                                            .clicked()
                                        {
                                            let name = mic.clone();
                                            self.ctrl.lock().mutate_settings(|s| {
                                                s.mic_device = name;
                                            });
                                        }
                                    }
                                },
                            );
                        },
                    );
                    let mic_level = telemetry
                        .get(&SourceKey::mic(settings.mic_device.clone()))
                        .map(|source| loudness_meter(source.volume))
                        .unwrap_or(0.0);
                    setting_row(
                        ui,
                        "Mic level",
                        if modal.first_run { Some("Microphone starts after setup.") } else { hint.or(Some("Speak to check your microphone.")) },
                        true,
                        true,
                        |ui| mini_level_meter(ui, mic_level, 130.0),
                    );
                }

                let mut selected_outputs = settings.outputs.clone().unwrap_or_default();
                let outputs = output_choices(&devices.speakers, &selected_outputs);
                let label = match selected_outputs.as_slice() {
                    [] => "Off".to_owned(),
                    [one] => one.clone(),
                    many => format!("{} devices", many.len()),
                };
                setting_row(ui, "PC / game audio", Some("Where you hear games and voice chat."), false, true, |ui| {
                    let opened = multi_combo_box(ui, "setup_outputs", SETUP_DEVICE_WIDTH, &label, |ui| {
                        if outputs.is_empty() {
                            ui.label(RichText::new("No output devices found.").color(col_t3()));
                        }
                        for name in &outputs {
                            let on = selected_outputs.contains(name);
                            let shown = if devices.speakers.contains(name) { name.clone() } else { format!("Disconnected · {name}") };
                            if tick_item(ui, &shown, on) {
                                if on {
                                    selected_outputs.retain(|item| item != name);
                                } else {
                                    selected_outputs.push(name.clone());
                                }
                                self.ctrl.lock().mutate_settings(|s| s.outputs = Some(selected_outputs.clone()));
                            }
                        }
                    });
                    if opened {
                        // Picks up headphones plugged in while the guide is open.
                        self.ctrl.lock().engine.refresh_devices();
                    }
                });
                if connected_outputs(&selected_outputs, &devices.speakers) > 0 {
                    let level = selected_outputs.iter()
                        .filter_map(|name| telemetry.get(&SourceKey::out(name.clone())))
                        .map(|source| loudness_meter(source.volume))
                        .fold(0., f32::max);
                    let note = if modal.first_run { "PC audio starts after setup." } else { hint.unwrap_or("Play something to check your PC audio.") };
                    setting_row(ui, "PC level", Some(note), true, true, |ui| mini_level_meter(ui, level, 130.));
                }
                audio_sources_available =
                    mic_enabled || connected_outputs(&selected_outputs, &devices.speakers) > 0;
                if !audio_sources_available {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Choose a microphone or a connected output to record audio.",
                        )
                        .size(11.5)
                        .color(col_warn()),
                    );
                }
            }
            2 => {
                ui.spacing_mut().item_spacing.y = 7.;
                for (index, sound) in SOUNDS.iter().enumerate() {
                    let enabled = settings.defaults.sound_detection_enabled
                        && settings.defaults.triggers.iter().any(|trigger| trigger == sound.key);
                    if onboarding::sound_card(ui, sound.name, sound.hint, enabled, index, t) {
                        let key = sound.key.to_string();
                        self.ctrl.lock().mutate_settings(|s| {
                            if !s.defaults.sound_detection_enabled {
                                s.defaults.triggers.clear();
                            }
                            if enabled {
                                s.defaults.triggers.retain(|item| item != &key);
                            } else if !s.defaults.triggers.contains(&key) {
                                s.defaults.triggers.push(key);
                            }
                            s.defaults.sound_detection_enabled = !s.defaults.triggers.is_empty();
                        });
                    }
                }
                ui.label(
                    RichText::new(
                        "You can adjust sensitivity or customize these per game later in Detection.",
                    )
                    .size(11.5)
                    .color(col_t3()),
                );

            }
            3 => {
                onboarding::phrases(ui, &["“Clip that”", "“Clip it”", "“Save a clip”"], t);
                ui.label(RichText::new("Works offline on this PC. You can customize phrases in Voice commands.").color(col_t2()));
                ui.add_space(14.);

                let voice_available = voice::available();
                let voice_enabled = settings.listen_mic && voice_available;
                let mut clip_phrases = settings.hype_phrases;
                setting_row(
                    ui,
                    "Listen for clip phrases",
                    Some("Say a selected phrase to save hands-free."),
                    false,
                    true,
                    |ui| {
                        let changed = ui
                            .add_enabled_ui(voice_enabled, |ui| {
                                toggle_switch(ui, &mut clip_phrases).changed()
                            })
                            .inner;
                        if changed {
                            self.ctrl.lock().mutate_settings(|s| {
                                s.hype_phrases = clip_phrases;
                            });
                        }
                    },
                );
                let mut voice_cancel = settings.voice_cancel;
                setting_row(
                    ui,
                    "Say “don’t clip” to cancel",
                    Some("Cancel a sound-triggered clip during its countdown."),
                    false,
                    false,
                    |ui| {
                        let changed = ui
                            .add_enabled_ui(voice_enabled, |ui| {
                                toggle_switch(ui, &mut voice_cancel).changed()
                            })
                            .inner;
                        if changed {
                            self.ctrl.lock().mutate_settings(|s| {
                                s.voice_cancel = voice_cancel;
                            });
                        }
                    },
                );
                if !settings.listen_mic {
                    text_button_row(ui, 26., |ui| {
                        ui.label(
                            RichText::new("Voice commands need your microphone.")
                                .size(11.5)
                                .color(col_t3()),
                        );
                        if secondary_button(ui, None, "Turn mic on", 26.0)
                            .clicked()
                        {
                            self.ctrl
                                .lock()
                                .mutate_settings(|s| s.listen_mic = true);
                        }
                    });
                }
                if !voice_available {
                    ui.label(
                        RichText::new("Speech model unavailable on this device.")
                            .size(11.5)
                            .color(col_t3()),
                    );
                }
            }
            4 => {
                let card_width = (ui.available_width() - 8.0) * 0.5;
                let mut auto_save = settings.auto_clip;
                ui.horizontal(|ui| {
                    if setup_choice_card(
                        ui,
                        card_width,
                        "Ask me first",
                        "Show a popup for sound triggers",
                        !auto_save,
                    ) {
                        auto_save = false;
                        self.ctrl
                            .lock()
                            .mutate_settings(|s| s.auto_clip = false);
                    }
                    if setup_choice_card(
                        ui,
                        card_width,
                        "Auto-save",
                        "Save sound triggers automatically",
                        auto_save,
                    ) {
                        auto_save = true;
                        self.ctrl
                            .lock()
                            .mutate_settings(|s| s.auto_clip = true);
                    }
                });
                if settings.hype_phrases {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(
                            "Voice clip phrases save immediately. “Ask me first” only applies to sound triggers.",
                        )
                        .size(11.5)
                        .color(col_acc2()),
                    );
                }

                ui.add_space(14.0);
                let mut game_only = settings.game_only;
                ui.horizontal(|ui| {
                    if setup_choice_card(
                        ui,
                        card_width,
                        "Games and desktop",
                        "Listen in games and outside them",
                        !game_only,
                    ) {
                        game_only = false;
                        self.ctrl
                            .lock()
                            .mutate_settings(|s| s.game_only = false);
                    }
                    if setup_choice_card(
                        ui,
                        card_width,
                        "Game in front only",
                        "Pause when you switch away",
                        game_only,
                    ) {
                        game_only = true;
                        self.ctrl
                            .lock()
                            .mutate_settings(|s| s.game_only = true);
                    }
                });
                ui.add_space(14.0);
                let mut starts_with_windows = startup_enabled;
                setting_row(
                    ui,
                    "Start with Windows",
                    Some("Open quietly in the background when you sign in."),
                    false,
                    false,
                    |ui| {
                        if toggle_switch(ui, &mut starts_with_windows).changed() {
                            winutil::set_startup(starts_with_windows);
                        }
                    },
                );
                self.appearance_picker(ui,settings);
            }
            _ => {
                let recording = if settings.use_video_mode() {
                    match VideoCodec::from_setting(&settings.video_format) {
                        VideoCodec::H264 => "Screen video (.mp4)",
                        VideoCodec::Av1 => "Screen video (AV1 · .mp4)",
                        VideoCodec::Hevc => "Screen video (HEVC · .mp4)",
                    }
                } else {
                    match AudioFormat::from_setting(&settings.audio_format) {
                        AudioFormat::M4a => "Audio only (.m4a)",
                        AudioFormat::Flac => "Audio only (.flac)",
                        AudioFormat::Wav => "Audio only (.wav)",
                    }
                };
                let monitor_summary = if settings.use_video_mode() {
                    let monitors = winutil::enumerate_monitors();
                    let selected = monitors
                        .iter()
                        .find(|monitor| monitor.matches_capture(settings.video_monitor, &settings.video_display_id));
                    let display = selected
                        .filter(|_| monitors.len() > 1)
                        .map(|monitor| format!(" · {}", monitor.display_label()))
                        .unwrap_or_else(|| if selected.is_none() { " · Display disconnected".to_string() } else { String::new() });
                    let fps = config::capture_fps(
                        settings.video_fps,
                        selected.or_else(|| monitors.first()).map_or(60, |m| m.refresh_hz),
                    );
                    format!("{display} · {fps} fps")
                } else {
                    String::new()
                };
                let recording_summary = format!(
                    "{}{} · {} before + {}s after",
                    recording,
                    monitor_summary,
                    clip_length_label(settings.audio_clip_length),
                    settings.audio_clip_forward
                );
                setting_row(
                    ui,
                    "Recording",
                    Some(&recording_summary),
                    false,
                    true,
                    |ui| {
                        if secondary_button(ui, None, "Edit", 28.0).clicked() {
                            edit_step = Some(0);
                        }
                    },
                );

                let mic_summary = if settings.listen_mic {
                    if settings.mic_device.is_empty() {
                        "Microphone (Windows default)".to_string()
                    } else {
                        format!("Microphone ({})", settings.mic_device)
                    }
                } else {
                    "Microphone off".to_string()
                };
                let output_count = connected_outputs(settings.outputs.as_deref().unwrap_or_default(), &devices.speakers);

                let audio_summary = format!(
                    "{} · {} PC output{}",
                    mic_summary,
                    output_count,
                    if output_count == 1 { "" } else { "s" }
                );
                setting_row(
                    ui,
                    "Audio",
                    Some(&audio_summary),
                    false,
                    true,
                    |ui| {
                        if secondary_button(ui, None, "Edit", 28.0).clicked() {
                            edit_step = Some(1);
                        }
                    },
                );

                let mut trigger_names: Vec<String> = Vec::new();
                if settings.defaults.sound_detection_enabled {
                    for sound in SOUNDS {
                        if settings
                            .defaults
                            .triggers
                            .iter()
                            .any(|trigger| trigger == sound.key)
                        {
                            trigger_names.push(sound.name.to_string());
                        }
                    }
                }

                let trigger_summary = if trigger_names.is_empty() {
                    "No sound triggers".to_string()
                } else {
                    trigger_names.join(" · ")
                };
                setting_row(
                    ui,
                    "Triggers",
                    Some(&trigger_summary),
                    false,
                    true,
                    |ui| {
                        if secondary_button(ui, None, "Edit", 28.0).clicked() {
                            edit_step = Some(2);
                        }
                    },
                );
                let voice_summary = voice_summary(settings, voice::available());


                setting_row(ui,"Voice commands",Some(voice_summary),false,false,|ui|{
                    if secondary_button(ui,None,"Edit",28.).clicked(){edit_step=Some(3);}
                });
                let behavior_summary = format!(
                    "{} · {} · {}",
                    if settings.auto_clip {
                        "Auto-save"
                    } else {
                        "Ask first"
                    },
                    if settings.game_only {
                        "Game in front only"
                    } else {
                        "Games and desktop"
                    },
                    if startup_enabled {
                        "Starts with Windows"
                    } else {
                        "Doesn’t start with Windows"
                    }
                );
                setting_row(
                    ui,
                    "Behavior",
                    Some(&behavior_summary),
                    false,
                    true,
                    |ui| {
                        if secondary_button(ui, None, "Edit", 28.0).clicked() {
                        edit_step = Some(4);
                        }
                    },
                );

                ui.add_space(6.);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.;
                    onboarding::keycap(ui, &hotkey_label(&settings.hotkey), 32.);
                    ui.label(RichText::new("saves a clip anytime.").size(13.5).color(col_t1()));
                });
                ui.label(
                    RichText::new(
                        if settings.use_video_mode() && settings.long_buffer_on_drive {
                            "After you click Start clipping, Clip it! keeps recording your screen and the audio you chose, until you pause or quit. Only clips you save are kept. It stays in the system tray when you close this window. Run this guide again from General settings anytime."
                        } else if settings.use_video_mode() {
                            "After you click Start clipping, Clip it! keeps recording your screen and the audio you chose in memory, until you pause or quit. Only clips you save are kept. It stays in the system tray when you close this window. Run this guide again from General settings anytime."
                        } else {
                            "After you click Start clipping, Clip it! keeps recording the audio you chose in memory, until you pause or quit. Only clips you save are kept. It stays in the system tray when you close this window. Run this guide again from General settings anytime."
                        },
                    )
                    .size(11.5)
                    .color(col_t3()),
                );
            }
        }
        (edit_step, audio_sources_available)
    }

    fn ui_call_calibration(&mut self, ui: &mut egui::Ui, settings: &Settings, key: Option<&str>) {
        let engine = Arc::clone(&self.ctrl.lock().engine);
        let mut session = engine.calibration.lock();
        if let Some(sample) = session.as_ref() {
            let remaining = sample.remaining();
            if !remaining.is_zero() {
                let secs = remaining.as_secs_f64().ceil() as u64;
                let title = format!(
                    "Calibrating {} · {}:{:02} left",
                    profile_label(sample.target()),
                    secs / 60,
                    secs % 60
                );
                let received = sample.has_scores();
                drop(session);
                let hint =
                    if engine.is_gated() || !settings.running || !settings.has_active_triggers() {
                        "No active detection. Resume listening or cancel and try again."
                    } else if !received && secs < 285 {
                        "No audio detected yet. Check the inputs for this profile."
                    } else {
                        "Talk and play normally. Sound alerts and auto-clips are paused."
                    };
                let mut cancel = false;
                setting_row(ui, &title, Some(hint), false, false, |ui| {
                    cancel = secondary_button(ui, None, "Cancel", 28.0).clicked();
                });
                let progress = 1.0 - remaining.as_secs_f32() / CALL_TIME.as_secs_f32();
                mini_level_meter(ui, progress, ui.available_width());
                if cancel {
                    *engine.calibration.lock() = None;
                }
                return;
            }
            let done = session.take().unwrap();
            drop(session);
            self.calibration_report = Some(done.finish());
        } else {
            drop(session);
        }

        if let Some(report) = &self.calibration_report {
            let valid = report.still_matches(settings);
            let data = report.rows.iter().any(|row| row.observed);
            let changes = report.rows.iter().any(|row| row.suggested > row.current);
            let title = format!(
                "5-minute call · {}",
                profile_label(report.target.as_deref())
            );
            let hint = if !valid {
                "This profile changed. Start a new sample to update it."
            } else if !data {
                "No audio detected. Check your inputs and try again."
            } else if changes {
                "Higher thresholds reduce routine triggers. Review before applying."
            } else if report.rows.iter().any(|row| row.moments >= 4) {
                "Frequent matches stayed strong. Try limiting the sound to your mic."
            } else {
                "Only occasional matches. Keep your current thresholds."
            };
            let mut apply = false;
            let mut discard = false;
            setting_row(ui, &title, Some(hint), false, true, |ui| {
                discard = theme::close_button(ui, 28., "Close report", col_t1()).clicked();
                if changes && valid {
                    apply = primary_button(ui, None, "Apply", 28.0).clicked();
                }
            });
            if data {
                for row in &report.rows {
                    let summary = if row.observed {
                        call_summary(row.moments)
                    } else {
                        "No audio from selected inputs".into()
                    };
                    setting_row(
                        ui,
                        sound_names(&row.sound).0,
                        Some(&summary),
                        true,
                        false,
                        |ui| {
                            let label = if row.suggested > row.current {
                                format!(
                                    "{:.0}% → {:.0}% · {} after",
                                    row.current * 100.0,
                                    row.suggested * 100.0,
                                    call_summary_short(row.remaining)
                                )
                            } else {
                                format!("{:.0}% · unchanged", row.current * 100.0)
                            };
                            ui.label(RichText::new(label).color(col_t2()).size(12.0));
                        },
                    );
                }
                ui.label(RichText::new("Estimated sound matches before popup cooldown. Simultaneous inputs count once.").color(col_t3()).size(11.5));
            }
            if apply {
                self.ctrl.lock().mutate_settings(|s| report.apply(s));
                self.flash("Applied call calibration.");
            }
            if apply || discard {
                self.calibration_report = None;
            }
            paint_hairline(ui, col_line());
            return;
        }

        let sources = engine.wanted();
        let has_input = settings.triggers_for(key).any(|sound| {
            sources.iter().any(|src| settings.profile(key).listens_to(sound, &src.source_id()))
        });
        let unavailable = if !settings.running || engine.is_gated() {
            Some("Resume detection before calibration.")
        } else if !settings.has_active_triggers() || settings.triggers_for(key).next().is_none() {
            Some("Enable sounds in the active and selected profiles first.")
        } else if !has_input {
            Some("Select an audio input for this profile before starting.")
        } else {
            None
        };
        setting_row(
            ui,
            "5-minute call calibration",
            Some(unavailable.unwrap_or("Find sounds that trigger too often during a normal call.")),
            false,
            false,
            |ui| {
                if ui
                    .add_enabled_ui(unavailable.is_none(), |ui| {
                        secondary_button(ui, None, "Start", 28.0).clicked()
                    })
                    .inner
                {
                    *engine.calibration.lock() = Some(CallSample::new(settings, key));
                }
            },
        );
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.label(RichText::new("Sound alerts and auto-clips pause during the sample. Calibration saves no audio.").size(11.5).color(col_t3()));
        });
        ui.add_space(6.0);
        paint_hairline(ui, col_line());
    }
}

/// Headings start with `#`. Every other line is a bullet.
fn show_note_lines(ui: &mut egui::Ui, lines: &[String]) {
    for line in lines {
        if let Some(heading) = line.strip_prefix('#') {
            ui.add(
                egui::Label::new(RichText::new(heading).strong().color(col_t1())).wrap(),
            );
        } else {
            ui.horizontal_top(|ui| {
                ui.label(RichText::new("•").size(14.0).color(col_acc()));
                ui.add(
                    egui::Label::new(RichText::new(line).size(14.0).color(col_t2()))
                        .wrap(),
                );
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
                        let name = if version::PREVIEW { release.version.clone() } else { format!("v{}", release.version) };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dismissals_expire_on_recovery_or_a_new_failed_save() {
        use crate::core::controller::HealthCheck;
        let mut dismissed = DismissedWarnings::default();
        let last = HealthCheck { key: "last", ok: Some(false), message: "Failed".into() };
        let audio = HealthCheck { key: "audio", ok: Some(false), message: "Disconnected".into() };
        dismissed.0.insert("last", (last.message.clone(), 4));
        dismissed.0.insert("audio", (audio.message.clone(), 4));
        let mut checks = vec![last.clone(), audio.clone()];
        dismissed.filter(&mut checks, 4);
        assert!(checks.is_empty());
        checks.extend([last, audio.clone()]);
        dismissed.filter(&mut checks, 5);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].key, "last");
        dismissed.filter(&mut Vec::new(), 5);
        let mut checks = vec![audio];
        dismissed.filter(&mut checks, 5);
        assert_eq!(checks.len(), 1);
    }

    #[test]
    fn thumbnail_decode_size_covers_cropped_cards() {
        let card = Vec2::new(800.0, 450.0);
        assert_eq!(thumb_crop_factor(Vec2::new(960.0, 540.0), card), 1.0);
        // Portrait / 4:3 frames crop top and bottom, so width already fills the card.
        assert_eq!(thumb_crop_factor(Vec2::new(720.0, 960.0), card), 1.0);
        // A 21:9 frame shows only its middle 75%, so it needs a wider decode.
        let ultrawide = thumb_crop_factor(Vec2::new(2560.0, 1080.0), card);
        assert!((ultrawide - 4.0 / 3.0).abs() < 0.01);
        assert_eq!(clips::thumbnail_tier(card.x * ultrawide), 1440);
        assert_eq!(thumb_crop_factor(Vec2::new(10_000.0, 1.0), card), 4.0);
        assert_eq!(thumb_crop_factor(Vec2::new(960.0, 540.0), Vec2::ZERO), 1.0);
    }

    #[test]
    fn library_reuses_rows_and_updates_filters_counts_and_dates() {
        let entry: HistoryEntry = serde_json::from_value(serde_json::json!({
            "time":"2026-12-11T12:00:00", "status":"saved", "game":"Arena"
        })).unwrap();
        let mut history: Vec<_> = (0..500)
            .map(|i| HistoryEntry { runtime_id: i, file: format!("{i}.mp4"), ..entry.clone() })
            .collect();
        history[0].game = "Race".into();
        history[0].file = "Race.JPG".into();
        history[2].file = "Arena.png".into();
        history[0].favorite = true;
        history[1].favorite = true;
        history[1].source = "Edited copy".into();
        let mut files = LibraryFiles::default();
        for e in &history {
            files.sizes.insert(e.file.clone(), Some((e.runtime_id + 1, None)));
        }
        let mut cache = LibraryCache::default();
        let mut search = LibrarySearch::default();
        let mut filters = LibraryFilters {
            favorites: false, edited: false, screenshots: false, game: HistoryGameFilter::All, sort: LibrarySort::Newest,
        };
        let mut day = chrono::NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
        let hidden = std::collections::HashSet::new();
        let visible = cache.refresh_visible(&history, 1, &files, &hidden);
        macro_rules! rows {
            () => {
                Arc::clone(&cache.results(&history, &files.sizes, &mut search, day, &mut filters).rows)
            };
        }
        let first = rows!();
        assert_eq!(first.len(), 500);
        assert_eq!(first[0], 499);
        for _ in 0..100 {
            assert!(Arc::ptr_eq(&visible, &cache.refresh_visible(&history, 1, &files, &hidden)));
            assert!(Arc::ptr_eq(&first, &rows!()));
        }
        filters.sort = LibrarySort::Smallest;
        assert_eq!(rows!()[0], 0);
        filters.screenshots = true;
        assert_eq!(rows!().as_slice(), &[0, 2]);
        assert_eq!(clip_format(&history[2]), "Screenshot");
        filters.screenshots = false;
        search.query = "screenshots".into();
        assert_eq!(rows!().as_slice(), &[0, 2]);
        search.query.clear();
        filters.favorites = true;
        filters.screenshots = true;
        assert_eq!(rows!().as_slice(), &[0]);
        filters.screenshots = false;
        assert_eq!(rows!().as_slice(), &[0, 1]);
        filters.game = HistoryGameFilter::Game("Race".into());
        assert_eq!(rows!().as_slice(), &[0]);
        let choices = &cache.results.as_ref().unwrap().choices;
        assert_eq!(choices[0].1, 2);
        assert_eq!(choices.len(), 3);
        filters.game = HistoryGameFilter::All;
        filters.edited = true;
        assert_eq!(rows!().as_slice(), &[1]);
        filters.edited = false;
        search.query = "today".into();
        assert_eq!(rows!().len(), 2);
        day = day.succ_opt().unwrap();
        assert!(rows!().is_empty());
        search.query = "finish".into();
        assert!(rows!().is_empty());
        history[0].title = "Finish".into();
        cache.refresh_visible(&history, 2, &files, &hidden);
        assert_eq!(rows!().as_slice(), &[0]);
        cache.refresh_visible(&history, 2, &files, &[0].into());
        assert!(rows!().is_empty());
        cache.refresh_visible(&history, 2, &files, &hidden);
        assert_eq!(rows!().as_slice(), &[0]);
        history.remove(0);
        cache.refresh_visible(&history, 3, &files, &hidden);
        search.query.clear();
        assert_eq!(rows!().as_slice(), &[0]);
        assert_eq!(history[rows!()[0]].runtime_id, 1);
    }

    #[test]
    fn library_scans_only_new_paths_between_full_checks() {
        let entry: HistoryEntry = serde_json::from_value(serde_json::json!({
            "time":"", "file":"", "status":"saved"
        }))
        .unwrap();
        let history: Vec<_> = (0..501)
            .map(|i| HistoryEntry { file: format!("{i}.mp4"), ..entry.clone() })
            .collect();
        let (requests, batches) = crossbeam_channel::bounded(1);
        let (done, results) = crossbeam_channel::bounded(1);
        let mut files = LibraryFiles { requests, results, ..LibraryFiles::default() };

        files.refresh(&history[..500], 1, false, true);
        assert!(batches.is_empty());
        files.refresh(&history[..500], 1, true, true);
        let first = batches.try_recv().unwrap();
        assert_eq!(first.len(), 500);
        files.refresh(&history, 2, true, true);
        assert!(batches.is_empty());
        done.send(first.into_iter().map(|p| (p, Some((10, None)))).collect()).unwrap();
        files.refresh(&history, 2, true, true);
        assert_eq!(batches.try_recv().unwrap(), ["500.mp4"]);
        done.send(HashMap::from([("500.mp4".into(), Some((20, None)))])).unwrap();
        files.refresh(&history, 2, true, true);
        assert_eq!(files.sizes.len(), 501);
        assert_eq!(files.revision, 2);

        files.last_check = Some(Instant::now() - Duration::from_secs(15));
        files.refresh(&history, 3, true, true); // title or favorite change
        assert!(batches.is_empty());
        files.refresh(&history, 3, true, false);
        files.refresh(&history, 3, false, true); // refocused in Settings
        assert!(batches.is_empty());
        files.refresh(&history, 3, true, true);
        assert_eq!(batches.try_recv().unwrap().len(), 501);
        done.send(files.sizes.clone()).unwrap();
        files.refresh(&history, 3, true, true);
        assert_eq!(files.revision, 2, "identical scans must preserve cached rows");
        let mut resized = files.sizes.clone();
        resized.insert("500.mp4".into(), Some((1, None)));
        files.last_check = None;
        files.refresh(&history, 3, true, true);
        batches.try_recv().unwrap();
        done.send(resized).unwrap();
        files.refresh(&history, 3, true, true);
        assert_eq!(files.revision, 3);
    }

    #[test]
    fn moved_clip_disappears_and_returns_with_its_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recording.mp4");
        let away = dir.path().join("elsewhere.mp4");
        std::fs::write(&path, b"video").unwrap();
        let entry: HistoryEntry = serde_json::from_value(serde_json::json!({
            "time":"", "file":path, "status":"saved", "title":"Sunset", "favorite":true
        }))
        .unwrap();
        let mut files = LibraryFiles::default();
        let mut check = |expected, restored| {
            let previous_revision = files.revision;
            files.last_check = None;
            files.refresh(std::slice::from_ref(&entry), 0, true, true);
            let start = Instant::now();
            let mut changed = false;
            while files.pending {
                assert!(start.elapsed() < Duration::from_secs(2));
                std::thread::sleep(Duration::from_millis(5));
                changed |= !files.refresh(std::slice::from_ref(&entry), 0, true, true).is_empty();
            }
            assert_eq!(changed, restored);
            assert_eq!(files.revision, previous_revision + 1);
            assert_eq!(files.visible(&entry), expected);
        };
        check(true, false);
        std::fs::rename(&path, &away).unwrap();
        check(false, true);
        std::fs::rename(&away, &path).unwrap();
        check(true, true);
        assert!(entry.favorite);
        assert_eq!(entry.title, "Sunset");
    }

    #[test]
    fn setup_total_clip_duration_sums_before_and_after_safely() {
        assert_eq!(setup_total_clip_duration(30, 15), 45);
        assert_eq!(setup_total_clip_duration(60, 0), 60);
        assert_eq!(setup_total_clip_duration(u32::MAX, 1), u32::MAX);
    }

    #[test]
    fn refresh_stays_inside_the_button_at_every_angle() {
        let ctx = egui::Context::default();
        let rect = Rect::from_center_size(Pos2::new(70.0, 70.0), Vec2::splat(18.0));
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.debug_painter();
            for step in 0..24 {
                theme::paint_icon_rotated(
                    &painter,
                    rect,
                    Icon::Refresh,
                    col_t1(),
                    std::f32::consts::TAU * step as f32 / 24.0,
                );
            }
        });
        assert!(!output.shapes.is_empty());
        for shape in output.shapes {
            assert!(rect
                .expand(2.0)
                .contains_rect(shape.shape.visual_bounding_rect()));
        }
    }

    #[test]
    fn manual_update_feedback_has_a_minimum_duration_and_keeps_slow_checks_visible() {
        let started = Instant::now();
        let fast_result = UpdateState::UpToDate { manual: true };
        assert!(manual_check_visible(
            &fast_result,
            Some(started),
            started + Duration::from_millis(1200)
        ));
        assert!(!manual_check_visible(
            &fast_result,
            Some(started),
            started + UPDATE_CHECK_FEEDBACK
        ));
        assert!(manual_check_visible(
            &UpdateState::Checking { manual: true },
            Some(started),
            started + Duration::from_secs(5)
        ));
        assert!(
            (update_spin_rotation(started, started + Duration::from_millis(650))
                - std::f32::consts::TAU)
                .abs()
                < 0.01
        );
    }

    #[test]
    fn sidebar_opens_settings_without_expanding_the_workspace() {
        for height in [620.0, 1010.0] {
            let ctx = egui::Context::default();
            theme::apply_theme(&ctx);
            let render = |page, events| {
                let mut destination = None;
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(
                            Pos2::ZERO,
                            Vec2::new(920.0, height),
                        )),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        destination = sidebar(ctx, page, 3, |ui| {
                            sidebar_update_footer(ui, "Check for updates", false, false, 0.0);
                        });
                    },
                );
                (output, destination)
            };
            let label = |output: &egui::FullOutput, name: &str| {
                output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(t) if t.galley.job.text == name => Some((
                            Rect::from_min_size(t.pos, t.galley.size()),
                            t.fallback_color,
                        )),
                        _ => None,
                    })
                    .expect("sidebar label missing")
            };
            let (output, _) = render(NavPage::Library, vec![]);
            let pos = label(&output, "Settings").0.center();
            if version::PREVIEW {
                let notes = label(&output, "What's new").0;
                assert!(notes.bottom() < pos.y);
                assert!(!NavPage::WhatsNew.is_setting());
            } else {
                assert!(NavPage::WhatsNew.is_setting());
            }
            assert!(pos.y > height - 180.);
            assert!(output.shapes.iter().all(|s| !matches!(&s.shape,egui::Shape::Text(t) if matches!(t.galley.text(),"Capture"|"Detection"|"General"|"Shortcuts"))));

            let click = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            let (_, destination) = render(
                NavPage::Library,
                vec![egui::Event::PointerMoved(pos), click(true), click(false)],
            );
            assert_eq!(destination, Some(NavPage::Capture));
        }
    }

    #[test]
    fn update_popover_keeps_sidebar_layout_and_footer_alignment() {
        let ctx = egui::Context::default();
        theme::apply_theme(&ctx);
        let mut footer = Rect::NOTHING;
        let mut settings = Rect::NOTHING;
        let mut closed_layout = None;
        for open in [false, true, true] {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 620.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::SidePanel::left("test sidebar")
                        .exact_width(232.0)
                        .show(ctx, |ui| {
                            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                                let button = sidebar_update_footer(
                                    ui,
                                    "Check for updates",
                                    open,
                                    false,
                                    0.0,
                                );
                                footer = button.rect;
                                let id = button.id.with("update-popover");
                                if open {
                                    ui.memory_mut(|mem| mem.open_popup(id));
                                }
                                update_popover(
                                    ui,
                                    id,
                                    &button,
                                    &UpdateState::Checking { manual: true },
                                );
                                (settings, _) = ui.allocate_exact_size(
                                    Vec2::new(ui.available_width(), 34.0),
                                    Sense::hover(),
                                );
                            });
                        });
                },
            );
            let version_text = format!("v{}", version::VERSION);
            let text_bounds = |label: &str| {
                output.shapes.iter().find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == label => {
                        Some(Rect::from_min_size(text.pos, text.galley.size()))
                    }
                    _ => None,
                })
            };
            let version_text = text_bounds(&version_text).expect("footer version is visible");
            assert!((version_text.center().y - footer.center().y).abs() <= 1.0);
            if open {
                assert_eq!(closed_layout, Some((footer, settings)));
                let inline = text_bounds("Up to date").unwrap();
                assert!(inline.left() > footer.right() && inline.right() < version_text.left());
                assert!((footer.center().x - settings.left() - NAV_ICON_X).abs() <= 0.5);
                assert!((inline.left() - settings.left() - NAV_TEXT_X).abs() <= 0.5);
                assert!((version_text.right() - settings.right() + NAV_TRAILING).abs() <= 1.0);
                if let Some(result_text) = text_bounds("Checking for updates…") {
                    assert!(result_text.bottom() <= footer.top());
                    assert!(result_text.top() >= footer.top() - 50.0);
                    return;
                }
            } else {
                closed_layout = Some((footer, settings));
            }
        }
        panic!("update result should be visible above the refresh button");
    }

    #[test]
    fn library_orders_sizes_with_unavailable_files_last() {
        let entries: Vec<HistoryEntry> = ["small", "missing", "large"]
            .into_iter()
            .map(|file| serde_json::from_value(serde_json::json!({"file":file,"time":""})).unwrap())
            .collect();
        let mut rows: Vec<_> = (0..entries.len()).collect();
        let sizes = HashMap::from([
            ("large".into(), Some((1_100_000_000, None))),
            ("small".into(), Some((2_350_000, None))),
        ]);
        sort_library_entries(&mut rows, &entries, LibrarySort::Largest, &sizes);
        assert_eq!(entries[rows[0]].file, "large");
        assert_eq!(entries[rows[2]].file, "missing");
        sort_library_entries(&mut rows, &entries, LibrarySort::Smallest, &sizes);
        assert_eq!(entries[rows[0]].file, "small");
        assert_eq!(entries[rows[2]].file, "missing");
        assert_eq!(format_library_size(12_300), "12 KB");
        assert_eq!(format_library_size(2_400_000), "2.4 MB");
        assert_eq!(format_library_size(1_100_000_000), "1.1 GB");
    }

    #[test]
    fn audio_cards_use_their_own_format() {
        for (file, label) in [("one.m4a", "M4A"), ("two.Flac", "FLAC"), ("three.wav", "WAV")] {
            let entry: HistoryEntry = serde_json::from_value(serde_json::json!({"file": file, "time": ""})).unwrap();
            assert_eq!(clip_format(&entry), label);
            assert!(crate::core::edit::is_audio(Path::new(file)));
        }
    }

    #[test]
    fn unavailable_outputs_stay_removable_but_do_not_count() {
        let selected = vec!["Headset".into(), "Speakers".into()];
        let connected = vec!["Speakers".into()];
        assert_eq!(output_choices(&connected, &selected), ["Speakers", "Headset"]);
        assert_eq!(connected_outputs(&selected, &connected), 1);
        assert_eq!(connected_outputs(&selected, &[]), 0);
        assert!(meter_hint(AppStatus::Paused).is_some());
        assert!(meter_hint(AppStatus::Waiting).is_some());
        assert!(meter_hint(AppStatus::Blocked).is_some());
        assert!(meter_hint(AppStatus::Listening).is_none());
    }

    #[test]
    fn setup_only_promises_available_commands() {
        let mut s = Settings { hype_phrases: true, listen_mic: false, ..Settings::default() };
        assert!(voice_summary(&s, true).contains("Microphone off"));
        s.listen_mic = true;
        assert!(voice_summary(&s, false).contains("missing"));
        assert_eq!(voice_summary(&s, true), "Save by voice");
        s.phrases_off = voice::wanted_phrases(&s);
        assert!(voice_summary(&s, true).contains("No phrases"));
    }

    #[test]
    fn voice_warning_follows_mic_and_enabled_commands() {
        let mut settings = Settings::default();
        settings.listen_mic = false;
        assert!(!voice_needs_mic(&settings));
        settings.voice_screenshot = Some(true);
        assert!(voice_needs_mic(&settings));
        settings.listen_mic = true;
        assert_eq!(voice_summary(&settings, true), "Save by voice");
        settings.listen_mic = false;
        settings.voice_screenshot = Some(false);
        settings.hype_phrases = true;
        assert!(voice_needs_mic(&settings));
        settings.phrases_off = voice::wanted_phrases(&settings);
        assert!(!voice_needs_mic(&settings));
        settings.voice_cancel = true;
        assert!(voice_needs_mic(&settings));
        settings.listen_mic = true;
        assert!(!voice_needs_mic(&settings));
    }

    #[test]
    fn search_matches_renamed_clips_apps_and_dates_and_refreshes() {
        let mut entry: HistoryEntry = serde_json::from_value(serde_json::json!({
            "time": "2026-12-11T15:39:00", "game": "Roblox", "title": "Big Win", "status": "saved"
        })).unwrap();
        entry.runtime_id = 7;
        let mut search = LibrarySearch::default();
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
        let mut matches = |entry: &HistoryEntry, day, q: &str| {
            search.query = q.into();
            let mut entries = vec![0];
            search.filter(&mut entries, std::slice::from_ref(entry), day);
            !entries.is_empty()
        };
        for q in [" WIN  big ", "robl win", "Dec 11", "December 11", "12/11/2026", "2026-12-11", "today", "3:39 PM"] {
            assert!(matches(&entry, today, q), "{q}");
        }
        assert!(!matches(&entry, today, "Roblox yesterday"));
        assert!(matches(&entry, today.succ_opt().unwrap(), "yesterday"));
        entry.title = "Final".into();
        assert!(!matches(&entry, today.succ_opt().unwrap(), "win"));
        assert!(matches(&entry, today.succ_opt().unwrap(), "final"));
        entry.game.clear();
        entry.runtime_id = 8;
        assert!(matches(&entry, today, "desktop"));
        assert!(matches(&entry, today, "  "));
    }

    #[test]
    fn resolution_menu_follows_the_selected_display_height() {
        for (height, expected) in [(0, 1), (768, 4), (1080, 5), (1440, 6), (2160, 7), (2880, 7)] {
            let choices = resolution_options(height);
            assert_eq!(choices.len(), expected);
            assert_eq!(choices.last(), Some(&("Native", "native")));
            assert_eq!(choices.iter().any(|(_, v)| *v == "1440p"), height >= 1440);
            assert_eq!(choices.iter().any(|(_, v)| *v == "2160p"), height >= 2160);
        }
    }

    #[test]
    fn quality_menu_exposes_and_selects_every_resolution() {
        let ctx = egui::Context::default();
        theme::apply_theme(&ctx);
        let mut selected = "1080p";
        let mut render = |events| {
            let input = egui::RawInput { events, ..Default::default() };
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    choice(ui, "resolution", &mut selected, &resolution_options(2160));
                });
            });
            (output, selected)
        };
        let click = |pos| {
            let button = |pressed| egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: Default::default(),
            };
            vec![egui::Event::PointerMoved(pos), button(true), button(false)]
        };
        render(vec![]);
        for (label, value) in resolution_options(2160) {
            render(click(Pos2::new(100., 22.)));
            render(vec![]);
            let (output, _) = render(vec![]);
            let pos = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == label && t.pos.y > 40. => {
                    Some(t.pos + t.galley.size() * 0.5)
                }
                _ => None,
            }).unwrap_or_else(|| panic!("missing {label}"));
            assert_eq!(render(click(pos)).1, value);
            render(vec![]);
        }
    }

    #[test]
    fn library_search_keyboard_and_clear_control() {
        let ctx = egui::Context::default();
        let mut search = LibrarySearch::default();
        let key = |key, modifiers| egui::Event::Key {
            key, physical_key: None, pressed: true, repeat: false, modifiers,
        };
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput { events, ..Default::default() };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        search.field(ui, 280.0, true);
                        assert!(ui.next_widget_position().x >= 280.0);
                    });
                });
            });
            search.query.clone()
        };
        frame(vec![]);
        frame(vec![key(egui::Key::F, egui::Modifiers::CTRL)]);
        assert_eq!(frame(vec![egui::Event::Text("Test".into())]), "Test");
        assert_eq!(frame(vec![key(egui::Key::Escape, egui::Modifiers::NONE)]), "");
        frame(vec![key(egui::Key::F, egui::Modifiers::CTRL)]);
        frame(vec![egui::Event::Text("Test".into())]);
        let pos = Pos2::new(273.0, 23.0);
        for pressed in [true, false] {
            frame(vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
            }]);
        }
        assert_eq!(frame(vec![]), "");
    }

    #[test]
    fn library_counts_kept_clips_by_frequency_then_name() {
        let entries: Vec<HistoryEntry> = [
            ("Roblox", "saved"),
            ("Fortnite", "saved"),
            (" Roblox ", "unchecked"),
            ("", "saved"),
            ("Fortnite", "failed"),
            ("Fortnite", "not_funny"),
        ]
        .into_iter()
        .map(|(game, status)| {
            serde_json::from_value(serde_json::json!({
                "time":"", "game":game, "status":status
            }))
            .unwrap()
        })
        .collect();
        let choices = game_choices(
            &entries
                .iter()
                .filter(|entry| entry.is_kept())
                .collect::<Vec<_>>(),
        );
        assert_eq!(
            choices
                .iter()
                .map(|(g, n)| (g.label(), *n))
                .collect::<Vec<_>>(),
            [
                ("All apps", 4),
                ("Roblox", 2),
                ("Desktop", 1),
                ("Fortnite", 1)
            ]
        );
    }

    #[test]
    fn library_grid_uses_three_columns_at_fullscreen_width() {
        assert_eq!(library_columns(570.0, false), 1);
        assert_eq!(library_columns(990.0, false), 2);
        assert_eq!(library_columns(990.0, true), 3);
        assert_eq!(library_columns(1350.0, false), 3);
        assert_eq!(library_columns(680.0, true), 2);
    }

    #[test]
    fn changelog_wraps_long_notes_within_the_scroll_view() {
        let ctx = egui::Context::default();
        theme::apply_theme(&ctx);
        let line =
            "A long release note must remain readable all the way to the last word. ".repeat(4);
        let releases = [whatsnew::ReleaseEntry {
            version: version::VERSION.to_string(),
            lines: vec![line.clone()],
        }];
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320.0, 480.0))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let scroll = egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| show_release_notes(ui, &releases));
                    assert!(scroll.content_size.x <= scroll.inner_rect.width() + 1.0);
                });
            },
        );
        let (text, clip) = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == line => {
                    Some((text, shape.clip_rect))
                }
                _ => None,
            })
            .expect("release note should be painted");
        assert!(text.galley.rows.len() > 1);
        assert!(text.pos.x >= clip.left());
        assert!(text.pos.x + text.galley.size().x <= clip.right() + 1.0);
    }

    #[test]
    fn calibration_summary_uses_five_minute_interval() {
        assert_eq!(call_summary(60), "60 matches · about every 5 s");
        assert_eq!(call_summary(1), "1 match");
        assert_eq!(call_summary(0), "No matches");
    }

    #[test]
    fn library_filter_and_sort_setting_roundtrip() {
        assert_eq!(HistoryGameFilter::from_setting(None), HistoryGameFilter::All);
        assert_eq!(
            HistoryGameFilter::from_setting(Some("")),
            HistoryGameFilter::NoGame
        );
        assert_eq!(HistoryGameFilter::NoGame.label(), "Desktop");
        assert_eq!(
            HistoryGameFilter::from_setting(Some("Roblox")),
            HistoryGameFilter::Game("Roblox".into())
        );
        assert_eq!(HistoryGameFilter::All.to_setting(), None);
        assert_eq!(HistoryGameFilter::NoGame.to_setting().as_deref(), Some(""));
        assert_eq!(
            HistoryGameFilter::Game("Roblox".into()).to_setting().as_deref(),
            Some("Roblox")
        );

        for sort in [LibrarySort::Newest, LibrarySort::Largest, LibrarySort::Smallest] {
            assert_eq!(LibrarySort::from_setting(sort.to_setting()), sort);
        }
    }

    #[test]
    fn frame_rates_follow_the_display() {
        let (fps, options, hint) = frame_rate_choices(240, 60);
        assert_eq!(fps, 60, "a 60 Hz display records at its top rate");
        assert_eq!(options, [("30 fps", 30), ("60 fps", 60)]);
        assert!(hint.contains("60 fps"));
        let (_, _, hint) = frame_rate_choices(60, 240);
        assert!(hint.contains("60 fps") && !hint.contains("240"));
        let (fps, options, hint) = frame_rate_choices(240, 239);
        assert_eq!(fps, 240);
        assert_eq!(options.last(), Some(&("240 fps", 240)));
        assert!(hint.contains("240 fps"));
        assert_eq!(frame_rate_choices(360, 165).0, 120);
    }

    #[test]
    fn delete_unsaved_labels_follow_filters_and_report_failures() {
        let roblox = HistoryGameFilter::Game("Roblox".into());
        assert_eq!(delete_unsaved_label(&HistoryGameFilter::All), "Delete Unsaved Clips");
        assert_eq!(delete_unsaved_label(&roblox), "Delete Unsaved Roblox Clips");
        assert_eq!(
            delete_unsaved_label(&HistoryGameFilter::Game("A Very Long Game Name Here".into())),
            "Delete Unsaved Clips"
        );
        assert_eq!(delete_unsaved_scope(&HistoryGameFilter::All, false), None);
        assert_eq!(
            delete_unsaved_scope(&roblox, true).as_deref(),
            Some("Only Roblox clips matching your search are included.")
        );

        let done = BulkRecycle { removed: vec![1, 2, 3], recycled: 3, failed: 0 };
        assert_eq!(unsaved_delete_message(&done, true), "Moved 3 clips to the Recycle Bin.");
        let partial = BulkRecycle { removed: vec![1], recycled: 1, failed: 2 };
        assert_eq!(
            unsaved_delete_message(&partial, true),
            "Moved 1 clip to the Recycle Bin. 2 clips couldn't be moved and stay in your Library."
        );
        let none = BulkRecycle { removed: vec![], recycled: 0, failed: 1 };
        assert_eq!(
            unsaved_delete_message(&none, false),
            "1 clip couldn't be moved and stays in your Library. Library changes will be saved automatically."
        );
    }

    #[test]
    fn finishing_progress_and_storage_labels() {
        assert_eq!(
            finishing_progress_label((1, 8)),
            "Finishing clip \u{00b7} 8s remaining"
        );
        assert_eq!(
            finishing_progress_label((2, 5)),
            "Finishing 2 clips \u{00b7} 5s remaining"
        );
        assert_eq!(
            format_storage_summary(clips::StorageSummary {
                used_bytes: 1_200_000_000,
                free_bytes: Some(50_000_000_000),
            }),
            "1.2 GB used \u{00b7} 50.0 GB free"
        );
    }

    #[test]
    fn player_html_keeps_mute_icon_and_spacebar_on_range_inputs() {
        let html = include_str!("player.html");
        assert!(html.contains(r#"icon(muted ? "sound" : "silent")"#));
        assert!(html.contains(r#"input:not([type="range"])"#));
        assert!(html.contains("function prepareSuspend(token)"));
        assert!(html.contains(r#"send("suspend_ack:" + token)"#));
        assert!(html.contains("function resumeSuspend()"));
        assert!(html.contains("flushDraft(true)"));
    }

    #[test]
    fn suspended_restore_modal_copy_covers_missing_replaced_webview_and_exit_actions() {
        use crate::ui::{bridge::ExitAction, player::RestoreFailure};
        let (h, b, d) = suspended_restore_modal_copy(
            &RestoreFailure::Missing,
            "My Clip",
            true,
            false,
            None,
        );
        assert_eq!(h, "Clip file unavailable");
        assert!(b.contains("My Clip") && b.contains("unsaved edits"));
        assert_eq!(d, "Discard edits");

        let (h, b, d) = suspended_restore_modal_copy(
            &RestoreFailure::Replaced,
            "My Clip",
            true,
            true,
            Some(ExitAction::Quit),
        );
        assert_eq!(h, "Original clip was replaced");
        assert!(b.contains("different file"));
        assert_eq!(d, "Discard & Quit");

        let (h, _, d) = suspended_restore_modal_copy(
            &RestoreFailure::WebViewFailed("init error".into()),
            "My Clip",
            false,
            true,
            Some(ExitAction::Restart),
        );
        assert_eq!(h, "Couldn't reopen editor");
        assert_eq!(d, "Close & Restart");
    }
}

fn sidebar(
    ctx: &egui::Context,
    current: NavPage,
    clips: usize,
    updates: impl FnOnce(&mut egui::Ui),
) -> Option<NavPage> {
    let mut destination = None;
    egui::SidePanel::left("sidebar")
        .resizable(false)
        .exact_width(232.0)
        // See-through in the new look, so the glow carries on behind it.
        .frame(egui::Frame::new().fill(theme::look(theme::tone(Color32::from_black_alpha(92), Color32::from_white_alpha(130)), col_side())).inner_margin(egui::Margin {
            left: 14,
            right: 14,
            top: 20,
            bottom: 14,
        }))
        .show(ctx, |ui| {
            let edge = ui.max_rect().right() + 13.5;
            ui.painter()
                .vline(edge, ui.clip_rect().y_range(), Stroke::new(1.0_f32, col_line()));
            ui.spacing_mut().item_spacing.y = 6.0;
            let compact = ui.available_height() < 650.0;
            let (brand, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::hover());
            let mark = brand.left_center() + Vec2::new(NAV_ICON_X, 0.0);
            if theme::fresh() {
                onboarding::logo(ui.painter(), mark - Vec2::new(0.0, 1.0), 42.0);
            } else {
                theme::paint_brand_logo(ui.painter(), Rect::from_center_size(mark, Vec2::splat(44.0)));
            }
            let title_rect = ui.painter().text(
                brand.left_center() + Vec2::new(NAV_TEXT_X + 5.0, -1.0),
                Align2::LEFT_CENTER,
                version::BRAND_NAME,
                if theme::fresh() { theme::heading_font(ctx, 22.0) } else { theme::sidebar_font(ctx, 23.0) },
                col_t1(),
            );
            if version::DEV_BUILD || version::PREVIEW {
                let pill = Rect::from_min_size(
                    Pos2::new(title_rect.right() + 8.0, brand.center().y - 9.0),
                    Vec2::new(if version::PREVIEW { 60.0 } else { 36.0 }, 18.0),
                );
                let fill = theme::tone(
                    Color32::from_rgba_unmultiplied(235, 68, 72, 34),
                    Color32::from_rgba_unmultiplied(220, 48, 54, 24),
                );
                let stroke = theme::tone(
                    Color32::from_rgba_unmultiplied(235, 68, 72, 110),
                    Color32::from_rgba_unmultiplied(210, 45, 50, 95),
                );
                let text_col = theme::tone(
                    Color32::from_rgb(245, 112, 115),
                    Color32::from_rgb(196, 38, 44),
                );
                let (fill, stroke, text_col) = if version::PREVIEW {
                    (Color32::from_rgb(32, 93, 205), Color32::from_rgb(65, 129, 238), Color32::WHITE)
                } else { (fill, stroke, text_col) };
                ui.painter().rect(
                    pill,
                    CornerRadius::same(5),
                    fill,
                    Stroke::new(1.0_f32, stroke),
                    StrokeKind::Inside,
                );
                ui.painter().text(
                    pill.center() + Vec2::new(0.0, 0.5),
                    Align2::CENTER_CENTER,
                    if version::PREVIEW { "PREVIEW" } else { "DEV" },
                    FontId::proportional(10.5),
                    text_col,
                );
            }
            ui.add_space(if compact { 14. } else { 24. });

            let mut item = |ui: &mut egui::Ui, page: NavPage, icon: Icon, label: &str| {
                let active = current == page;

                let badge = (page == NavPage::Library && clips > 0).then_some(clips);
                if nav_item(ui, icon, label, active, badge).clicked() {
                    destination = Some(page);
                }
            };
            item(ui, NavPage::Home, Icon::Home, "Home");
            item(ui, NavPage::Library, Icon::Library, "Library");

            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                updates(ui);
                ui.add_space(8.0);
                paint_hairline(ui, col_line());
                ui.add_space(6.0);
                item(ui, NavPage::Capture, Icon::Gear, "Settings");
                if version::PREVIEW {
                    item(ui, NavPage::WhatsNew, Icon::Changelog, "What's new");
                }
            });
        });
    destination
}

fn nav_item(
    ui: &mut egui::Ui,
    icon: Icon,
    label: &str,
    active: bool,
    badge: Option<usize>,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(
            ui.available_width(),
            if ui.ctx().screen_rect().height() < 780. {
                31.
            } else {
                42.
            },
        ),
        Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, active, label)
    });
    let painter = ui.painter();
    let color = if active {
        if theme::fresh() {
            painter.rect(rect, CornerRadius::same(12), col_acc_dim(), Stroke::new(1.0_f32, col_acc_line()), StrokeKind::Inside);
        } else {
            painter.rect_filled(rect, CornerRadius::same(10), theme::tone(Color32::from_rgb(55, 41, 34), Color32::from_rgb(251, 227, 214)));
        }
        col_acc2()
    } else if response.hovered() || response.has_focus() {
        painter.rect_filled(rect, CornerRadius::same(theme::look(12, 10)), col_hover());
        col_t1()
    } else {
        theme::look(col_t2(), theme::tone(Color32::from_rgb(183, 185, 195), Color32::from_rgb(68, 73, 83)))
    };
    if response.has_focus() {
        painter.rect_stroke(
            rect,
            CornerRadius::same(10),
            Stroke::new(1.0_f32, col_acc()),
            StrokeKind::Inside,
        );
    }
    paint_icon(
        painter,
        Rect::from_center_size(
            rect.left_center() + Vec2::new(NAV_ICON_X, 0.0),
            Vec2::splat(21.0),
        ),
        icon,
        color,
    );
    painter.text(
        rect.left_center() + Vec2::new(NAV_TEXT_X, -1.0),
        Align2::LEFT_CENTER,
        label,
        if theme::fresh() {
            theme::sidebar_font(ui.ctx(), 14.5)
        } else if active {
            theme::sidebar_font(ui.ctx(), 15.0)
        } else {
            FontId::proportional(15.0)
        },
        color,
    );
    if let Some(count) = badge {
        painter.text(
            rect.right_center() - Vec2::new(NAV_TRAILING, 1.0),
            Align2::RIGHT_CENTER,
            count.to_string(),
            FontId::proportional(13.0),
            if active { col_acc2() } else { col_t3() },
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn sidebar_update_footer(
    ui: &mut egui::Ui,
    hint: &str,
    success: bool,
    checking: bool,
    rotation: f32,
) -> egui::Response {
    let row = Vec2::new(ui.available_width(), 26.0);
    ui.allocate_ui_with_layout(
        row,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            let left = ui.max_rect().left();
            let right = ui.max_rect().right() - NAV_TRAILING;
            ui.add_space(NAV_ICON_X - row.y * 0.5);
            let (hit, button) = ui.allocate_exact_size(Vec2::splat(row.y), Sense::click());
            let button = button.on_hover_cursor(egui::CursorIcon::PointingHand);
            let color = if button.hovered() || button.has_focus() {
                col_t1()
            } else {
                col_t2()
            };
            theme::paint_icon_rotated(
                ui.painter(),
                Rect::from_center_size(hit.center(), Vec2::splat(18.0)),
                Icon::Refresh,
                color,
                rotation,
            );
            let button = if checking || success {
                button
            } else {
                button.on_hover_text(hint)
            };
            let text_y = button.rect.center().y - 1.0;
            if checking || success {
                ui.painter().text(
                    Pos2::new(left + NAV_TEXT_X, text_y),
                    Align2::LEFT_CENTER,
                    if checking {
                        "Checking…"
                    } else {
                        "Up to date"
                    },
                    FontId::proportional(12.0),
                    col_t2(),
                );
            }
            ui.painter().text(
                Pos2::new(right, text_y),
                Align2::RIGHT_CENTER,
                format!("v{}", version::VERSION),
                FontId::proportional(12.0),
                col_t3(),
            );
            button
        },
    )
    .inner
}

fn update_check_indicator(ui: &mut egui::Ui, label: &str, rotation: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(103.0, 28.0), Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(radius_sm()), col_raise());
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(radius_sm()),
            Stroke::new(1.0_f32, col_line2()),
            StrokeKind::Inside,
        );
        let icon_rect = Rect::from_center_size(
            Pos2::new(rect.left() + 18.0, rect.center().y),
            Vec2::splat(17.0),
        );
        theme::paint_icon_rotated(ui.painter(), icon_rect, Icon::Refresh, col_t2(), rotation);
        ui.painter().text(
            Pos2::new(icon_rect.right() + 5.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(12.0),
            col_t2(),
        );
    }
}

enum UpdatePopoverAction {
    Download,
    Restart,
}

fn update_popover(
    ui: &egui::Ui,
    id: egui::Id,
    button: &egui::Response,
    state: &UpdateState,
) -> Option<UpdatePopoverAction> {
    egui::popup::popup_above_or_below_widget(
        ui,
        id,
        button,
        egui::AboveOrBelow::Above,
        egui::popup::PopupCloseBehavior::CloseOnClickOutside,
        |ui| {
            ui.set_width(220.0);
            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                let title = match state {
                    UpdateState::Idle | UpdateState::Checking { .. } => {
                        "Checking for updates…".into()
                    }
                    UpdateState::UpToDate { .. } => "You're up to date.".into(),
                    UpdateState::Available(info) => format!("Update available · v{}", info.version),
                    UpdateState::Downloading { version, progress } => {
                        format!("Downloading v{version} · {progress}%")
                    }
                    UpdateState::ReadyToInstall { version, .. } => {
                        format!("Update ready · v{version}")
                    }
                    UpdateState::Installing { .. } => "Restarting to update…".into(),
                    UpdateState::Unsupported { .. } => "Update feed unavailable".into(),
                    UpdateState::Error { .. } => "Couldn't check for updates".into(),
                };
                ui.add(egui::Label::new(RichText::new(title).size(12.0).color(col_t1())).wrap());

                match state {
                    UpdateState::Available(_) => {
                        secondary_button(ui, Some(Icon::Download), "Download Update", 28.0)
                            .clicked()
                            .then_some(UpdatePopoverAction::Download)
                    }
                    UpdateState::ReadyToInstall { .. } => {
                        primary_button(ui, None, "Restart to Update", 28.0)
                            .clicked()
                            .then_some(UpdatePopoverAction::Restart)
                    }
                    UpdateState::Downloading { progress, .. } => {
                        ui.add(egui::ProgressBar::new(*progress as f32 / 100.0).desired_height(4.0));
                        None
                    }
                    UpdateState::Unsupported { .. } | UpdateState::Error { .. } => {
                        let detail = match state {
                            UpdateState::Error { message, .. } => message.clone(),
                            _ => Updater::unsupported_reason(),
                        };
                        egui::ScrollArea::vertical()
                            .max_height(80.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(detail).size(11.5).color(col_t2()))
                                        .wrap(),
                                );
                            });
                        None
                    }
                    _ => None,
                }
            })
            .inner
        },
    )
    .flatten()
}

fn build_sources_summary(
    settings: &Settings,
    telemetry: &HashMap<SourceKey, crate::core::engine::SourceTelemetry>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if settings.listen_mic {
        parts.push("Mic".to_string());
    }
    let outs = settings.outputs.as_deref().unwrap_or(&[]);
    if let Some(first) = outs.first() {
        parts.push(crate::core::recorder::short_name(first));
    }
    if outs.len() > 1 {
        parts.push(format!("+{}", outs.len() - 1));
    }
    if parts.is_empty() && !telemetry.is_empty() {
        let mics = telemetry
            .keys()
            .filter(|k| k.kind == SourceKind::Mic)
            .count();
        let loops = telemetry.len().saturating_sub(mics);
        return format!("{} mic · {} outputs", mics, loops);
    }
    if parts.is_empty() {
        "No active sources".to_string()
    } else {
        parts.join(" + ")
    }
}

fn paint_drop_hint(ctx: &egui::Context) {
    let screen = ctx.screen_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("drop_hint")));
    painter.rect_filled(screen, 0, col_bg().gamma_multiply(0.88));
    painter.rect_stroke(screen.shrink(14.), 14, Stroke::new(2.0_f32, col_acc()), StrokeKind::Inside);
    painter.text(screen.center(), Align2::CENTER_CENTER, "Drop to open",
        if theme::fresh() { theme::heading_font(ctx, 30.) } else { FontId::proportional(24.) }, col_t1());
}

fn clip_exists(entry: &HistoryEntry) -> bool {
    !entry.file.is_empty() && Path::new(&entry.file).is_file()
}

fn paint_library_preview_fallback(
    painter: &egui::Painter,
    rect: Rect,
    is_audio: bool,
    file_available: bool,
) {
    let painter = painter.with_clip_rect(rect);
    let compact = rect.height() < 140.0;
    let icon_radius = if compact { 14.0 } else { 21.0 };
    let icon_center = Pos2::new(
        rect.center().x,
        rect.center().y - if compact { 20.0 } else { 26.0 },
    );
    painter.circle_filled(icon_center, icon_radius + 7.0, col_raise());
    painter.circle_stroke(
        icon_center,
        icon_radius + 7.0,
        Stroke::new(1.0_f32, col_acc_line()),
    );
    paint_icon(
        &painter,
        Rect::from_center_size(icon_center, Vec2::splat(icon_radius)),
        if file_available {
            Icon::Play
        } else if is_audio {
            Icon::Audio
        } else {
            Icon::Video
        },
        col_acc2(),
    );

    let title = if !file_available {
        "Recording unavailable"
    } else if is_audio {
        "Audio clip"
    } else {
        "Video clip"
    };
    let hint = if !file_available {
        "File moved or deleted"
    } else if is_audio {
        "Open to listen"
    } else {
        "Open to watch"
    };
    let title_y = rect.center().y + if compact { 13.0 } else { 19.0 };
    painter.text(
        Pos2::new(rect.center().x, title_y),
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(if compact { 11.5 } else { 14.0 }),
        col_t2(),
    );
    painter.text(
        Pos2::new(rect.center().x, title_y + if compact { 17.0 } else { 21.0 }),
        Align2::CENTER_CENTER,
        hint,
        FontId::proportional(if compact { 9.5 } else { 11.5 }),
        col_t3(),
    );
}

fn clip_format(entry: &HistoryEntry) -> &str {
    if entry.is_screenshot() {
        return "Screenshot";
    }
    match Path::new(&entry.file)
        .extension()
        .and_then(|ext| ext.to_str())
    {
        Some(ext) if ext.eq_ignore_ascii_case("wav") => "WAV",
        Some(ext) if ext.eq_ignore_ascii_case("m4a") => "M4A",
        Some(ext) if ext.eq_ignore_ascii_case("flac") => "FLAC",
        Some(ext) if ext.eq_ignore_ascii_case("mp3") => "MP3",
        Some(ext) if ext.eq_ignore_ascii_case("ogg") => "OGG",
        Some(ext) if ext.eq_ignore_ascii_case("opus") => "Opus",
        Some(ext) if ext.eq_ignore_ascii_case("mp4") => "MP4",
        Some(ext) if ext.eq_ignore_ascii_case("mkv") => "MKV",
        Some(ext) if ext.eq_ignore_ascii_case("mov") => "MOV",
        Some(ext) if ext.eq_ignore_ascii_case("webm") => "WEBM",
        _ => "",
    }
}

/// What a clip is, or what saved it. Shown under its title on Home and in the Library.
fn clip_kind(entry: &HistoryEntry) -> &str {
    if entry.is_screenshot() && entry.is_edited() {
        "Edited screenshot"
    } else if entry.is_screenshot() {
        "Screenshot"
    } else if entry.is_edited() {
        "Edited"
    } else if entry.is_manual_recording() {
        "Recording"
    } else if entry.is_imported() && !entry.game.is_empty() {
        &entry.game
    } else if entry.is_imported() {
        "Imported"
    } else {
        sound_names(&entry.sound).0
    }
}

fn clip_duration(length: u32) -> String {
    if length > 0 {
        format_duration(length)
    } else {
        String::new()
    }
}

fn removable_phrase_chip(ui: &mut egui::Ui, phrase: &str, checked: &mut bool) -> (bool, bool) {
    let label = format!("\"{}\"", phrase);
    let font = FontId::proportional(12.0);
    let galley = ui.painter().layout_no_wrap(label.clone(), font.clone(), col_t1());
    let close_w = 20.0;
    let w = galley.size().x + 30.0 + close_w;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 28.0), Sense::click());
    let close_rect = Rect::from_min_max(
        Pos2::new(rect.right() - close_w - 2.0, rect.top()),
        rect.max,
    );
    let pointer_in_close = resp
        .hover_pos()
        .map(|p| close_rect.contains(p))
        .unwrap_or(false);

    let mut toggled = false;
    let mut removed = false;
    if resp.clicked() {
        let clicked_close = ui
            .ctx()
            .pointer_interact_pos()
            .map(|p| close_rect.contains(p))
            .unwrap_or(false);
        if clicked_close {
            removed = true;
        } else {
            *checked = !*checked;
            toggled = true;
        }
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *checked, &label));

    if ui.is_rect_visible(rect) {
        theme::paint_check_chip(ui, rect, &resp, &label, font, 25.0, *checked);

        let cy = rect.center().y;
        let p = ui.painter();
        let x_col = if pointer_in_close {
            crate::ui::theme::col_danger()
        } else {
            col_t3()
        };
        p.text(
            Pos2::new(close_rect.center().x, cy),
            Align2::CENTER_CENTER,
            "\u{00d7}",
            FontId::proportional(13.5),
            x_col,
        );
    }

    let _ = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    (toggled, removed)
}

fn format_duration(secs: u32) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod format_ui_tests {
    use super::*;

    #[test]
    fn home_offers_the_right_actions() {
        let idle = HomeActions::new(false, None, Some(true), Some(false));
        assert_eq!(idle, HomeActions { resume: true, record: Some("Record desktop"), ..Default::default() });
        let live = HomeActions::new(true, None, Some(false), Some(false));
        assert_eq!(live, HomeActions { pause: true, save: Some(false), record: Some("Record"), ..Default::default() });
        // A manual recording can run while detection is paused, and can't be stopped twice.
        for running in [true, false] {
            let busy = HomeActions::new(running, Some("Saving\u{2026}"), None, Some(true));
            assert_eq!(busy, HomeActions { stop: Some(false), ..Default::default() });
            assert_eq!(HomeActions::new(running, Some("Recording 0:04"), None, None).stop, Some(true));
        }
    }

    #[test]
    fn an_imported_clip_is_labeled_with_its_game() {
        let mut entry: HistoryEntry = serde_json::from_value(serde_json::json!({
            "time": "2026-12-11T15:39:00", "status": "imported"
        })).unwrap();
        assert_eq!(clip_kind(&entry), "Imported");
        entry.game = "Roblox".into();
        assert_eq!(clip_kind(&entry), "Roblox");
    }

    #[test]
    fn card_lengths_cover_short_clips_and_long_imports() {
        assert_eq!(clip_duration(0), "");
        assert_eq!(clip_duration(30), "0:30");
        assert_eq!(clip_duration(1093), "18:13");
        assert_eq!(clip_duration(3725), "1:02:05");
    }

    #[test]
    fn forward_limit_displays_seconds_only() {
        let ctx = egui::Context::default();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut back = 60;
                let mut forward = 60;
                clip_length_control(ui, &mut back, 5..=MAX_LOOKBACK_SECS, 30);
                clip_length_control(ui, &mut forward, 0..=60, 10);
            });
        });
        let labels: Vec<_> = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
            _ => None,
        }).collect();
        assert!(labels.contains(&"60s (1m)") && labels.contains(&"60s"), "{labels:?}");
    }

    #[test]
    fn exact_minutes_also_show_minutes() {
        assert_eq!(clip_length_label(60), "60s (1m)");
        assert_eq!(clip_length_label(120), "120s (2m)");
        assert_eq!(clip_length_label(124), "124s");
        assert_eq!(clip_length_label(360), "360s (6m)");
    }

    #[test]
    fn relative_comparisons_adapt_to_current_selection() {
        // Video format: H.264 vs AV1 / HEVC
        assert_eq!(
            relative_size_badge(video_format_weight(VideoCodec::Av1), video_format_weight(VideoCodec::H264)),
            "~45% smaller"
        );
        assert_eq!(
            relative_size_badge(video_format_weight(VideoCodec::H264), video_format_weight(VideoCodec::Av1)),
            "~80% bigger"
        );
        assert_eq!(
            relative_size_badge(video_format_weight(VideoCodec::Hevc), video_format_weight(VideoCodec::H264)),
            "~35% smaller"
        );

        // Video size estimates at Medium vs Low / Max
        assert_eq!(
            relative_size_badge(video_quality_weight(2), video_quality_weight(8)),
            "~75% smaller"
        );
        assert_eq!(
            relative_size_badge(video_quality_weight(25), video_quality_weight(8)),
            "~3\u{00d7} bigger"
        );
        assert_eq!(quality_preset(4), 2);
        assert_eq!(quality_preset(8), 8);
        assert_eq!(quality_preset(15), 15);
        assert_eq!(quality_preset(25), 25);

        // Audio format: WAV vs M4A / FLAC
        assert_eq!(
            relative_size_badge(audio_format_weight(AudioFormat::M4a), audio_format_weight(AudioFormat::Wav)),
            "~90% smaller"
        );
        assert_eq!(
            relative_size_badge(audio_format_weight(AudioFormat::Flac), audio_format_weight(AudioFormat::Wav)),
            "~45% smaller"
        );
        assert_eq!(
            relative_size_badge(audio_format_weight(AudioFormat::Wav), audio_format_weight(AudioFormat::M4a)),
            "~10\u{00d7} bigger"
        );
    }
}
