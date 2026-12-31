//! System tray icon & context menu via `tray-icon` with dynamic status badging
//! (normal when listening, pause bars when paused, orange dot when waiting/warning).
//!
//! Uses a native Win32 `MsgWaitForMultipleObjects` loop (zero polling lag, zero idle CPU)
//! and `with_menu_on_left_click(false)` so left-click opens the window cleanly while
//! right-click opens the context menu.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use crossbeam_channel::Sender;
use parking_lot::Mutex;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MsgWaitForMultipleObjects, PeekMessageW, PostThreadMessageW,
    TranslateMessage, MSG, PM_REMOVE, QS_ALLINPUT, WM_NULL,
};

use crate::core::controller::AppStatus;
use crate::core::version;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    OpenWindow,
    TogglePause,
    StartRecording(bool),
    StopRecording,
    TestToast,
    RestartToUpdate,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayState {
    pub status: AppStatus,
    pub running: bool,
    pub manual: bool,
    pub colors: bool,
    pub recording_label: Option<String>,
    pub desktop: bool,
    pub game: Option<String>,
    pub blocked_app: Option<String>,
    pub lost_sources: String,
    pub update_ready: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IconState {
    Listening,
    Paused,
    Warning,
    Ready,
    Recording,
    Attention,
}

impl TrayState {
    fn icon(&self) -> IconState {
        if self.colors && self.manual {
            IconState::Recording
        } else if self.status == AppStatus::Paused {
            IconState::Paused
        } else if self.colors {
            if !self.lost_sources.is_empty() || self.status == AppStatus::Blocked {
                IconState::Attention
            } else if self.status == AppStatus::Listening {
                IconState::Ready
            } else {
                IconState::Listening // Waiting for a game is normal.
            }
        } else if matches!(self.status, AppStatus::Waiting | AppStatus::Blocked)
            || !self.lost_sources.is_empty()
        {
            IconState::Warning
        } else {
            IconState::Listening
        }
    }
}

#[cfg(feature = "preview-build")]
const EMBEDDED_ICON_PNG: &[u8] = include_bytes!("../../assets/icon-preview.png");
#[cfg(all(feature = "dev-build", not(feature = "preview-build")))]
const EMBEDDED_ICON_PNG: &[u8] = include_bytes!("../../assets/icon-dev.png");
#[cfg(not(any(feature = "dev-build", feature = "preview-build")))]
const EMBEDDED_ICON_PNG: &[u8] = include_bytes!("../../assets/icon.png");

fn load_base_rgba() -> (Vec<u8>, u32, u32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let size = if size > 0 { size as u32 } else { 16 };
    let icon_rel = if version::PREVIEW {
        "assets/icon-preview.png"
    } else if version::DEV_BUILD {
        "assets/icon-dev.png"
    } else {
        "assets/icon.png"
    };
    let path = version::resource(icon_rel);
    let img = image::open(path).or_else(|_| image::load_from_memory(EMBEDDED_ICON_PNG));
    let rgba = match img {
        Ok(img) => img
            .resize_exact(size, size, image::imageops::FilterType::Lanczos3)
            .to_rgba8(),
        Err(_) => image::RgbaImage::from_fn(size, size, |x, y| {
            let mid = size as f32 * 0.5;
            let distance = (x as f32 + 0.5 - mid).hypot(y as f32 + 0.5 - mid);
            image::Rgba([232, 162, 124, if distance < 0.88 * mid { 255 } else { 0 }])
        }),
    };
    (rgba.into_raw(), size, size)
}

fn badge_pixels(base: &[u8], w: u32, h: u32, state: IconState) -> Vec<u8> {
    use image::{Pixel, Rgba};
    let mut rgba = base.to_vec();
    if state == IconState::Listening {
        return rgba;
    }
    let size = w.min(h) as f32;
    // Odd badge diameters leave a centered gap between the two pause bars.
    let radius = if state == IconState::Paused {
        (size / 4.).round() + 0.5
    } else {
        (size * 0.21).round()
    };
    let stroke = (size / 16.).max(1.);
    let ink = [30, 30, 37];
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 + 0.5 - (w as f32 - radius);
            let dy = y as f32 + 0.5 - (h as f32 - radius);
            let edge = radius - dx.hypot(dy);
            if edge <= -0.5 {
                continue;
            }
            let i = ((y * w + x) * 4) as usize;
            let pixel = Rgba::from_slice_mut(&mut rgba[i..i + 4]);
            let mut layer = |[r, g, b]: [u8; 3], coverage: f32| {
                let alpha = (255. * (coverage + 0.5).clamp(0., 1.)).round() as u8;
                pixel.blend(&Rgba([r, g, b, alpha]));
            };
            if state != IconState::Paused {
                let color = match state {
                    IconState::Ready => [67, 224, 135],
                    IconState::Recording => [255, 55, 65],
                    IconState::Attention => [255, 212, 45],
                    _ => [255, 159, 10],
                };
                layer(ink, edge);
                layer(color, edge - stroke);
            } else {
                layer([255, 246, 235], edge);
                layer(ink, edge - stroke);
                // Align the bars with pixel edges at the smallest taskbar size.
                let bar = stroke.round();
                let gap = if size >= 32. { 3. } else { 1. };
                let horizontal = bar * 0.5 - (dx.abs() - (bar + gap) * 0.5).abs();
                let vertical = (radius * 0.4).floor() + 0.5 - dy.abs();
                layer([255, 255, 255], horizontal.min(vertical));
            }
        }
    }
    rgba
}

fn make_badged_icon(base: &[u8], w: u32, h: u32, state: IconState) -> Option<Icon> {
    let rgba = badge_pixels(base, w, h, state);
    Icon::from_rgba(rgba, w, h).ok()
}

pub struct TrayController {
    pending_state: Arc<Mutex<Option<TrayState>>>,
    stop_flag: Arc<AtomicBool>,
    thread_id: Arc<AtomicU32>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl TrayController {
    #[cfg(debug_assertions)]
    pub fn preview() -> Arc<Self> {
        Arc::new(Self {
            pending_state: Default::default(),
            stop_flag: Default::default(),
            thread_id: Default::default(),
            handle: Default::default(),
        })
    }

    /// Spawns a dedicated Win32 message-loop thread hosting the tray icon & context menu
    /// so it remains 100% responsive even when the main egui window is hidden.
    pub fn start(cmd_tx: Sender<TrayCommand>) -> Arc<Self> {
        let pending_state: Arc<Mutex<Option<TrayState>>> = Arc::new(Mutex::new(None));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let thread_id = Arc::new(AtomicU32::new(0));
        let pending_c = Arc::clone(&pending_state);
        let stop_c = Arc::clone(&stop_flag);
        let tid_c = Arc::clone(&thread_id);

        let handle = std::thread::Builder::new()
            .name("system-tray".to_string())
            .spawn(move || {
                unsafe {
                    tid_c.store(GetCurrentThreadId(), Ordering::Release);
                }

                let (base_rgba, w, h) = load_base_rgba();
                let icon_ready = make_badged_icon(&base_rgba, w, h, IconState::Ready);
                let icon_recording = make_badged_icon(&base_rgba, w, h, IconState::Recording);
                let icon_attention = make_badged_icon(&base_rgba, w, h, IconState::Attention);
                let icon_listening = make_badged_icon(&base_rgba, w, h, IconState::Listening);
                let icon_paused = make_badged_icon(&base_rgba, w, h, IconState::Paused);
                let icon_warning = make_badged_icon(&base_rgba, w, h, IconState::Warning);

                let menu = Menu::new();
                let item_status = MenuItem::new("Listening", false, None);
                let item_update = MenuItem::new("Restart to Update", true, None);
                let item_open = MenuItem::new(format!("Open {}", version::APP_NAME), true, None);
                let item_manual = MenuItem::new("Record", false, None);
                let mut recording = false;
                let mut desktop = false;
                let item_pause = MenuItem::new("Pause Detection", true, None);
                let item_test = MenuItem::new("Show Test Notification", true, None);
                let item_quit = MenuItem::new(format!("Quit {}", version::APP_NAME), true, None);

                let _ = menu.append(&item_status);
                let _ = menu.append(&item_open);
                let _ = menu.append(&PredefinedMenuItem::separator());
                let _ = menu.append(&item_manual);
                let _ = menu.append(&item_pause);
                let _ = menu.append(&item_test);
                let _ = menu.append(&PredefinedMenuItem::separator());
                let _ = menu.append(&item_quit);

                let id_update = item_update.id().clone();
                let id_open = item_open.id().clone();
                let id_pause = item_pause.id().clone();
                let id_test = item_test.id().clone();
                let id_quit = item_quit.id().clone();

                let mut update_item_visible = false;

                let mut builder = TrayIconBuilder::new()
                    .with_menu(Box::new(menu.clone()))
                    .with_menu_on_left_click(false)
                    .with_tooltip(version::APP_NAME);
                if let Some(ic) = icon_listening.clone() {
                    builder = builder.with_icon(ic);
                }
                let tray: TrayIcon = match builder.build() {
                    Ok(t) => t,
                    Err(e) => {
                        log::warn!("Couldn't create system tray icon: {}", e);
                        return;
                    }
                };

                let mut msg = MSG::default();
                let mut last_icon = IconState::Listening;

                while !stop_c.load(Ordering::Acquire) {
                    // Pump all pending Win32 messages immediately for instant click/menu response.
                    unsafe {
                        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }

                    // Drain menu events
                    while let Ok(ev) = MenuEvent::receiver().try_recv() {
                        if ev.id == id_open {
                            let _ = cmd_tx.send(TrayCommand::OpenWindow);
                        } else if ev.id == id_update {
                            let _ = cmd_tx.send(TrayCommand::RestartToUpdate);
                        } else if &ev.id == item_manual.id() {
                            let _ = cmd_tx.send(if recording {
                                TrayCommand::StopRecording
                            } else {
                                TrayCommand::StartRecording(desktop)
                            });
                        } else if ev.id == id_pause {
                            let _ = cmd_tx.send(TrayCommand::TogglePause);
                        } else if ev.id == id_test {
                            let _ = cmd_tx.send(TrayCommand::TestToast);
                        } else if ev.id == id_quit {
                            let _ = cmd_tx.send(TrayCommand::Quit);
                        }
                    }

                    // Drain tray click events
                    while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                        match ev {
                            TrayIconEvent::Click {
                                button: MouseButton::Left,
                                button_state: MouseButtonState::Up,
                                ..
                            }
                            | TrayIconEvent::DoubleClick {
                                button: MouseButton::Left,
                                ..
                            } => {
                                let _ = cmd_tx.send(TrayCommand::OpenWindow);
                            }
                            _ => {}
                        }
                    }

                    // Apply latest state update
                    if let Some(st) = pending_c.lock().take() {
                        recording = st.manual;
                        desktop = st.desktop;
                        item_manual.set_enabled(true);
                        item_manual.set_text(if recording {
                            "Stop recording"
                        } else if desktop {
                            "Record desktop"
                        } else {
                            "Record"
                        });
                        item_pause.set_text(if st.running {
                            "Pause Detection"
                        } else {
                            "Resume Detection"
                        });
                        let status_text = match st.status {
                            AppStatus::Paused => "Paused".to_string(),
                            AppStatus::Waiting => "Waiting for a game".to_string(),
                            AppStatus::Blocked => match &st.blocked_app {
                                Some(app) => format!("Paused · {app} prevents recording"),
                                None => "Paused · App prevents recording".to_string(),
                            },
                            AppStatus::Listening if st.colors => match &st.game {
                                Some(g) => format!("Ready to clip | {g}"),
                                None => "Ready to clip".to_owned(),
                            },
                            AppStatus::Listening => match &st.game {
                                Some(g) => format!("Listening · {}", g),
                                None => "Listening".to_string(),
                            },
                        };
                        let status_text = if recording {
                            st.recording_label
                                .clone()
                                .unwrap_or_else(|| "Manual recording".to_owned())
                        } else {
                            status_text
                        };
                        item_status.set_text(&status_text);
                        // Dynamically show/hide "Restart to Update (vX.Y.Z)" in the tray menu
                        if let Some(ver) = &st.update_ready {
                            item_update.set_text(format!("Restart to Update (v{})", ver));
                            if !update_item_visible {
                                let _ = menu.insert(&item_update, 2);
                                update_item_visible = true;
                            }
                        } else if update_item_visible {
                            let _ = menu.remove(&item_update);
                            update_item_visible = false;
                        }

                        let mut extra = if !st.lost_sources.is_empty() {
                            format!("\nCan't hear: {}", st.lost_sources)
                        } else {
                            String::new()
                        };
                        if let Some(ver) = &st.update_ready {
                            extra.push_str(&format!("\nUpdate v{} ready — restart to apply", ver));
                        }
                        let _ = tray.set_tooltip(Some(format!(
                            "{}\n{}{}",
                            version::APP_NAME,
                            status_text,
                            extra
                        )));

                        let next_icon = st.icon();
                        if next_icon != last_icon {
                            let ic = match next_icon {
                                IconState::Ready => icon_ready.clone(),
                                IconState::Recording => icon_recording.clone(),
                                IconState::Attention => icon_attention.clone(),
                                IconState::Listening => icon_listening.clone(),
                                IconState::Paused => icon_paused.clone(),
                                IconState::Warning => icon_warning.clone(),
                            };
                            if let Some(i) = ic {
                                let _ = tray.set_icon(Some(i));
                                last_icon = next_icon;
                            }
                        }
                    }

                    if stop_c.load(Ordering::Acquire) {
                        break;
                    }

                    // Wait efficiently for the next Win32 message (instant wakeup on click/menu/update/stop)
                    unsafe {
                        let _ = MsgWaitForMultipleObjects(None, false, 100, QS_ALLINPUT);
                    }
                }
                drop(tray);
            })
            .ok();

        Arc::new(Self {
            pending_state,
            stop_flag,
            thread_id,
            handle: Mutex::new(handle),
        })
    }

    fn wake(&self) {
        let tid = self.thread_id.load(Ordering::Acquire);
        if tid != 0 {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_NULL, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn update(&self, state: TrayState) {
        *self.pending_state.lock() = Some(state);
        self.wake();
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::Release);
        self.wake();
    }

    /// Stop the tray thread and wait briefly for it to remove the icon from Windows cleanly.
    pub fn stop_and_wait(&self) {
        self.stop();
        if let Some(h) = self.handle.lock().take() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod badge_tests {
    use super::*;

    #[test]
    fn tray_status_colors_follow_capture_even_when_detection_is_paused() {
        let mut state = TrayState {
            status: AppStatus::Listening,
            running: true,
            manual: false,
            desktop: false,
            colors: false,
            recording_label: None,
            game: None,
            blocked_app: None,
            lost_sources: String::new(),
            update_ready: None,
        };
        assert_eq!(state.icon(), IconState::Listening);
        state.colors = true;
        assert_eq!(state.icon(), IconState::Ready);
        state.lost_sources = "Mic".into();
        assert_eq!(state.icon(), IconState::Attention);
        state.lost_sources.clear();
        state.status = AppStatus::Blocked;
        assert_eq!(state.icon(), IconState::Attention);
        state.colors = false;
        assert_eq!(state.icon(), IconState::Warning);
        state.colors = true;
        state.status = AppStatus::Waiting;
        assert_eq!(state.icon(), IconState::Listening);
        state.status = AppStatus::Paused;
        assert_eq!(state.icon(), IconState::Paused);
        state.manual = true;
        assert_eq!(state.icon(), IconState::Recording);
        state.colors = false;
        assert_eq!(state.icon(), IconState::Paused);
    }

    #[test]
    fn tray_badges_stay_distinct_across_taskbar_sizes() {
        for size in [16, 20, 24, 32, 40, 48] {
            let base = vec![0; (size * size * 4) as usize];
            assert_eq!(badge_pixels(&base, size, size, IconState::Listening), base);
            for (state, color) in [
                (IconState::Ready, [67, 224, 135, 255]),
                (IconState::Recording, [255, 55, 65, 255]),
                (IconState::Attention, [255, 212, 45, 255]),
            ] {
                assert!(badge_pixels(&base, size, size, state)
                    .chunks_exact(4)
                    .any(|p| p == color));
            }
            let paused = badge_pixels(&base, size, size, IconState::Paused);
            let warning = badge_pixels(&base, size, size, IconState::Warning);
            let row = size - size / 4 - 1;
            let start = (row * size * 4) as usize;
            let pixels = &paused[start..start + size as usize * 4];
            let bars = pixels
                .chunks_exact(4)
                .map(|p| p == [255; 4])
                .collect::<Vec<_>>();
            assert_eq!(
                bars.windows(2)
                    .filter(|pair| pair == &[false, true])
                    .count(),
                2
            );
            assert!(warning.chunks_exact(4).any(|p| p == [255, 159, 10, 255]));
            for icon in [&paused, &warning] {
                assert!(icon.chunks_exact(4).any(|p| p[3] > 0 && p[3] < 255));
                assert_eq!(&icon[..start / 2], &base[..start / 2]);
            }
        }
    }
}
