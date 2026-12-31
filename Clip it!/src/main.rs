#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use clip_it::core;
use clip_it::ui;

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::unbounded;
use eframe::egui;
use parking_lot::Mutex;

use crate::core::config;
use crate::core::controller::Controller;
use crate::core::version;
use crate::core::winutil;
use crate::ui::app_ui::ClipItApp;
use crate::ui::bridge::{build_tray_state, AppBridge};
use crate::ui::toast::ToastOverlay;
use crate::ui::tray::{TrayCommand, TrayController};

/// Run `step` until it returns true. A crash in one pass is logged and the loop carries on,
/// so one bad event can't silently end recording, voice commands and shortcuts.
fn run_guarded(mut step: impl FnMut() -> bool, mut on_crash: impl FnMut(u32)) {
    let mut crashes = 0u32;
    loop {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut step)) {
            Ok(true) => return,
            Ok(false) => crashes = 0,
            Err(_) => {
                crashes = crashes.saturating_add(1);
                on_crash(crashes);
            }
        }
    }
}

#[cfg(test)]
#[test]
fn a_crash_in_one_pass_does_not_end_the_loop() {
    let mut pass = 0;
    let mut seen = Vec::new();
    run_guarded(
        || {
            pass += 1;
            if matches!(pass, 2 | 3 | 5) {
                panic!("test crash")
            }
            pass == 7
        },
        |n| seen.push(n),
    );
    assert_eq!((pass, seen), (7, vec![1, 2, 1]));
}

fn init_logging() {
    let log_dir = version::data_dir();
    let _ = fs::create_dir_all(&log_dir);
    let log_file = version::log_path();
    // Simple size rotation (512 KB, 1 backup)
    if let Ok(meta) = fs::metadata(&log_file) {
        if meta.len() > 512_000 {
            let backup = log_file.with_extension("log.1");
            let _ = fs::remove_file(&backup);
            let _ = fs::rename(&log_file, &backup);
        }
    }

    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_file)
        .ok()
        .map(Mutex::new);

    struct FileLogger {
        file: Option<Mutex<fs::File>>,
    }

    impl log::Log for FileLogger {
        fn enabled(&self, metadata: &log::Metadata) -> bool {
            metadata.level() <= log::Level::Info
        }

        fn log(&self, record: &log::Record) {
            if !self.enabled(record.metadata()) {
                return;
            }
            let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
            let raw = record.args().to_string();
            let message = core::crashlog::sanitize_log_message(&raw);
            let _guard = core::crashlog::LOG_WRITE.lock();
            let line = format!(
                "{} {} {}: {}\n",
                ts,
                record.level(),
                record.target(),
                message
            );
            if let Some(f) = &self.file {
                let _ = f.lock().write_all(line.as_bytes());
            }
            #[cfg(debug_assertions)]
            eprint!("{}", line);
        }

        fn flush(&self) {
            if let Some(f) = &self.file {
                let _ = f.lock().flush();
            }
        }
    }

    let logger = Box::new(FileLogger { file });
    if log::set_boxed_logger(logger).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

#[cfg(feature = "preview-build")]
const EMBEDDED_ICON_PNG: &[u8] = include_bytes!("../assets/icon-preview.png");
#[cfg(all(feature = "dev-build", not(feature = "preview-build")))]
const EMBEDDED_ICON_PNG: &[u8] = include_bytes!("../assets/icon-dev.png");
#[cfg(not(any(feature = "dev-build", feature = "preview-build")))]
const EMBEDDED_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

fn load_window_icon() -> Option<egui::IconData> {
    let icon_rel = if version::PREVIEW {
        "assets/icon-preview.png"
    } else if version::DEV_BUILD {
        "assets/icon-dev.png"
    } else {
        "assets/icon.png"
    };
    let path = version::resource(icon_rel);
    let img = image::open(&path)
        .or_else(|_| image::load_from_memory(EMBEDDED_ICON_PNG))
        .ok()?
        .to_rgba8();
    let (w, h) = img.dimensions();
    let icon = egui::IconData {
        rgba: img.into_raw(),
        width: w,
        height: h,
    };
    Some(icon)
}

#[cfg(debug_assertions)]
fn preview() {
    winutil::set_app_id("ClipIt.DesignPreview");
    let dir = version::data_dir();
    fs::create_dir_all(&dir).expect("create preview directory");
    let settings = config::Settings {
        running: false,
        setup_done: true,
        confirm_delete: fs::read(dir.join("confirm_delete.json"))
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or(true),
        light_mode: fs::read(dir.join("light.json"))
            .ok()
            .and_then(|v| serde_json::from_slice(&v).ok())
            .unwrap_or(true),
        check_updates: false,
        new_look: std::env::args_os().any(|a| a == "--new-look"),
        look_card: std::env::args_os().any(|a| a == "--look-card"),
        audio_clips_folder: dir.join("clips").display().to_string(),
        ..Default::default()
    };
    ui::theme::set_fresh(settings.new_look);
    let ctrl = Arc::new(Mutex::new(Controller::new(settings)));
    let toast = ToastOverlay::start(ctrl.lock().toast_action_tx.clone());
    let bridge = AppBridge::new(ctrl, toast, TrayController::preview(), false);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(version::window_title())
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([920.0, 620.0]);
    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }
    if let Some([x, y, w, h]) = fs::read(dir.join("window.json"))
        .ok()
        .and_then(|data| serde_json::from_slice::<[f32; 4]>(&data).ok())
    {
        viewport = viewport.with_position([x, y]).with_inner_size([w, h]);
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        version::window_title(),
        options,
        Box::new(move |cc| {
            bridge.set_egui_ctx(cc.egui_ctx.clone());
            Ok(Box::new(ClipItApp::new(bridge, false, false)))
        }),
    )
    .expect("open preview");
}

fn check_package() -> anyhow::Result<()> {
    let dir = std::env::current_exe()?.parent().unwrap().to_path_buf();
    for file in [
        "onnxruntime.dll",
        "sherpa-onnx-c-api.dll",
        "ffmpeg.exe",
        "assets/icon.png",
    ] {
        anyhow::ensure!(dir.join(file).metadata()?.len() > 0, "Missing {file}");
    }
    let ced = dir.join("models/ced");
    anyhow::ensure!(core::engine::verified_ced(&ced), "Invalid sound model");
    drop(core::sherpa::AudioTagger::new_ced(
        &ced.join("model.int8.onnx"),
        &ced.join("class_labels_indices.csv"),
        1,
        527,
    )?);
    for name in ["voxnexus", "kws"] {
        let base = dir.join("models").join(name);
        let (tokens, enc, dec, join) = core::voice::model_files(Some(&base))
            .ok_or_else(|| anyhow::anyhow!("Missing {name} files"))?;
        if name == "kws" {
            anyhow::ensure!(base.join("keywords.txt").is_file(), "Missing keywords");
            core::voice::check_listener(&base)?;
            drop(core::sherpa::KeywordSpotter::new(
                &tokens,
                &enc,
                &dec,
                &join,
                &base.join("keywords.txt"),
                1,
                1.0,
                0.25,
            )?);
        } else {
            // Same decoder and boosting path as live listening.
            let voice = core::sherpa::OnlineRecognizer::streaming_transducer(
                &tokens, &enc, &dec, &join, 1, true,
            )?;
            let words = core::voice::load_token_set(&tokens);
            drop(
                voice.create_stream_with_hotwords(&core::voice::encode_asr_hotwords(
                    &["clip that".into()],
                    &words,
                ))?,
            );
        }
    }
    Ok(())
}

fn main() {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--check-package")
    {
        if let Err(err) = check_package() {
            eprintln!("{err:#}");
            std::process::exit(1);
        }
        return;
    }
    #[cfg(debug_assertions)]
    if version::design_preview() {
        return preview();
    }
    // The Store package has its own ID. Replacing it would split the taskbar icon.
    if !version::STORE {
        winutil::set_app_id(version::APP_ID);
    }

    // Claim single-instance ownership atomically via named mutex before starting.
    // If another instance already owns it, retry IPC briefly so concurrent launches wake it cleanly.
    let restarted = winutil::wait_for_previous_copy();
    let file = winutil::file_argument(std::env::args_os().skip(1));
    let first_preview = version::PREVIEW && winutil::create_mutex("ClipItPreviewRunning");
    let first_copy = winutil::create_mutex(winutil::MUTEX_NAME);
    // Only one Clip it! may record at a time. Waking the regular app instead would look like
    // Preview had opened without its changes.
    if first_preview && !first_copy {
        winutil::show_message(version::APP_NAME, "Clip it! is already running, and only one can record at a time.\n\nRight-click Scout in the system tray, choose Quit, then open Preview again.");
        return;
    }
    if !first_copy {
        let mut took_over = false;
        for _ in 0..if file.is_some() { 100 } else { 12 } {
            if winutil::notify_existing_instance(file.as_deref()) {
                break;
            }
            // The other copy may be closing. Take its place rather than lose the file.
            took_over = file.is_some() && winutil::create_mutex(winutil::MUTEX_NAME);
            if took_over {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if !took_over {
            return;
        }
    }

    init_logging();
    core::crashlog::install(version::log_path());
    log::info!("{} {} (Rust) starting", version::APP_NAME, version::VERSION);
    let (settings, loaded_existing) = config::load();
    let first_run = !loaded_existing;
    ui::theme::set_fresh(true);
    if version::ALLOW_RELEASE_UPDATES && version::is_packaged() {
        winutil::migrate_startup();
    }

    let show_setup = first_run
        || !settings.setup_done
        || (version::LOCAL_TEST && std::env::args_os().any(|a| a == "--show-setup"));
    let start_minimized_arg = std::env::args_os().any(|a| a == "--minimized")
        || (version::STORE && core::store::launched_at_sign_in());
    let timed_test = version::LOCAL_TEST && std::env::args_os().any(|a| a == "--five-minute-test");
    let start_hidden = !timed_test
        && !restarted
        && !show_setup
        && file.is_none()
        && (start_minimized_arg || settings.start_minimized);

    // Only a fresh process can install. Tray restores and relaunch IPC never get here.
    // The relaunch would forget a file to open, so that update waits for the next start.
    if core::updater::startup::installing()
        || (!show_setup
            && file.is_none()
            && settings.install_on_startup()
            && core::updater::startup::apply_if_ready(start_hidden))
    {
        return;
    }
    // Light tray startup: skip the window until it is first opened. Everything else starts as usual.
    let tray_only = start_hidden && settings.lazy_tray_ui;
    if tray_only {
        winutil::set_dpi_aware();
    }
    core::crashlog::begin_session();
    let _ = std::thread::Builder::new()
        .name("open-with".into())
        .spawn(winutil::register_open_with);
    let ctrl = Arc::new(Mutex::new(Controller::startup(settings)));
    let toast_action_tx = ctrl.lock().toast_action_tx.clone();
    let toast_overlay = ToastOverlay::start(toast_action_tx);

    let (tray_cmd_tx, tray_cmd_rx) = unbounded();
    let tray = TrayController::start(tray_cmd_tx);
    let bridge = AppBridge::new(
        Arc::clone(&ctrl),
        Arc::clone(&toast_overlay),
        Arc::clone(&tray),
        start_hidden,
    );
    if let Some(file) = file {
        bridge.open_files(vec![file]);
    }

    // Single-instance IPC server brings window to front immediately (even when hidden in tray)
    let ipc_stop = Arc::new(AtomicBool::new(false));
    {
        let b = Arc::clone(&bridge);
        let stop = Arc::clone(&ipc_stop);
        winutil::start_single_instance_server(stop, move |file| {
            b.show_window();
            if let Some(file) = file {
                b.open_files(vec![file]);
            }
        });
    }

    // Dedicated instant tray command dispatcher (0% idle CPU, <1ms response even while hidden!)
    {
        let b = Arc::clone(&bridge);
        std::thread::Builder::new()
            .name("tray-dispatch".to_string())
            .spawn(move || {
                run_guarded(
                    || {
                        let Ok(cmd) = tray_cmd_rx.recv() else {
                            return true;
                        };
                        if b.is_quitting() {
                            return true;
                        }
                        if b.exit_pending() {
                            // Choosing Quit again is how someone asks what is taking so long.
                            if matches!(cmd, TrayCommand::OpenWindow | TrayCommand::Quit) {
                                b.show_window();
                            }
                            return false;
                        }
                        match cmd {
                            TrayCommand::OpenWindow => {
                                b.show_window();
                            }
                            TrayCommand::StartRecording(desktop) => {
                                let mut c = b.ctrl.lock();
                                if build_tray_state(&c).desktop == desktop {
                                    c.start_manual();
                                }
                            }
                            TrayCommand::StopRecording => b.ctrl.lock().stop_manual(),
                            TrayCommand::TogglePause => {
                                b.ctrl.lock().toggle_pause();
                                b.sync_tray_now();
                            }
                            TrayCommand::TestToast => {
                                b.try_test_notification();
                            }
                            TrayCommand::RestartToUpdate => {
                                b.schedule_exit(ui::bridge::ExitAction::Restart);
                            }
                            TrayCommand::Quit => {
                                b.schedule_exit(ui::bridge::ExitAction::Quit);
                            }
                        }
                        false
                    },
                    |crashes| {
                        log::error!("The tray menu recovered from a crash ({crashes} in a row)")
                    },
                );
            })
            .ok();
    }

    // Keep capture responsive, with interruptible waits when paused in the tray.
    let bg_handle = {
        let b = Arc::clone(&bridge);
        let ipc_stop_bg = Arc::clone(&ipc_stop);
        std::thread::Builder::new()
            .name("controller-tick".to_string())
            .spawn(move || {
                let wait_paused = b.ctrl.lock().paused_waiter();
                let mut draining = false;
                let mut tray_timer = None::<std::time::Instant>;
                let mut deadline =
                    timed_test.then(|| std::time::Instant::now() + Duration::from_secs(300));
                let mut asked_to_close = false;
                run_guarded(
                    || {
                        if b.is_quitting() {
                            return true;
                        }
                        if deadline.is_some_and(|end| std::time::Instant::now() >= end) {
                            deadline = None;
                            b.schedule_exit(ui::bridge::ExitAction::Quit);
                        }
                        let vis = b.is_visible();
                        let (
                            toast_update,
                            tray_update,
                            want_quit,
                            idle,
                            open_shot,
                            restart,
                            pressed,
                        ) = {
                            let mut c = b.ctrl.lock();
                            let presses = c.hotkey_presses;
                            if b.exit_pending() {
                                if !draining && c.manual_exit_ready() {
                                    c.end_capture_session();
                                    draining = true;
                                }
                            } else {
                                draining = false;
                                c.tick(vis);
                            }

                            let tu = if c.toast_dirty {
                                c.toast_dirty = false;
                                let s = c.snapshot_settings();
                                Some((
                                    c.visible_toast(),
                                    s.monitor,
                                    s.position.clone(),
                                    s.popup_size.clone(),
                                ))
                            } else {
                                None
                            };

                            let tru = if c.tray_dirty
                                || tray_timer.is_some_and(|t| t.elapsed() >= Duration::from_secs(1))
                            {
                                c.tray_dirty = false;
                                let state = build_tray_state(&c);
                                tray_timer = state
                                    .recording_label
                                    .as_ref()
                                    .map(|_| std::time::Instant::now());
                                Some(state)
                            } else {
                                None
                            };

                            let restart = !draining && c.take_update_restart();
                            (
                                tu,
                                tru,
                                c.quit_requested,
                                !vis && !draining && !restart && c.can_idle_in_tray(),
                                c.open_screenshot.take(),
                                restart,
                                c.hotkey_presses != presses,
                            )
                        };

                        if pressed && vis {
                            b.repaint();
                        }
                        if let Some((toast, mon, pos, size)) = toast_update {
                            b.toast.sync(toast, mon, &pos, &size);
                        }
                        if let Some(entry) = open_shot {
                            *b.open_screenshot.lock() = Some(entry);
                            b.show_window();
                        }
                        if let Some(ts) = tray_update {
                            b.tray.update(ts);
                        }
                        if restart && !want_quit {
                            b.schedule_exit(ui::bridge::ExitAction::Restart);
                        }
                        if want_quit || (draining && b.exit_ready()) {
                            ipc_stop_bg.store(true, Ordering::SeqCst);
                            b.request_quit();
                            return true;
                        }
                        if !b.exit_pending() {
                            asked_to_close = false;
                        } else if !asked_to_close && b.is_hidden() && b.exit_slow() {
                            // Quit from the tray has no window to show the choice in.
                            asked_to_close = true;
                            b.show_window();
                        }

                        if idle {
                            wait_paused();
                        } else {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        false
                    },
                    |crashes| {
                        log::error!("The main loop recovered from a crash ({crashes} in a row)");
                        std::thread::sleep(Duration::from_millis(250 * u64::from(crashes.min(20))));
                        if crashes == 5 {
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                b.ctrl.lock().show_info(
                                    "Clip it! hit a problem",
                                    "Restart it if clips stop saving",
                                );
                                b.sync_toast_now();
                            }));
                        }
                    },
                );
            })
            .ok()
    };

    let open_window = !tray_only || {
        // The updater restores the old version unless a start is confirmed.
        core::updater::startup::signal_healthy_startup();
        log::info!("started in the tray without a window");
        winutil::trim_working_set();
        bridge.wait_until_window_or_quit()
    };
    let mut open_failed = false;
    if open_window {
        let mut viewport = egui::ViewportBuilder::default()
            .with_title(version::APP_NAME)
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([920.0, 620.0]);
        if let Some(icon) = load_window_icon() {
            viewport = viewport.with_icon(Arc::new(icon));
        }

        let options = eframe::NativeOptions {
            viewport,
            ..Default::default()
        };

        let bridge_ui = Arc::clone(&bridge);
        let window_ready = Arc::new(AtomicBool::new(false));
        let ready = Arc::clone(&window_ready);
        let result = eframe::run_native(
            version::APP_NAME,
            options,
            Box::new(move |cc| {
                ui::theme::apply_theme(&cc.egui_ctx);
                bridge_ui.set_egui_ctx(cc.egui_ctx.clone());
                let app = ClipItApp::new(bridge_ui, start_hidden && !tray_only, show_setup);
                core::updater::startup::signal_healthy_startup();
                ready.store(true, Ordering::SeqCst);
                Ok(Box::new(app))
            }),
        );
        if let Err(e) = result {
            open_failed = !window_ready.load(Ordering::SeqCst);
            log::error!(
                "The window {}: {e}",
                if open_failed {
                    "couldn't open"
                } else {
                    "stopped"
                }
            );
        }
    }

    // Fallback clean shutdown if run_native returns normally, or no window was ever opened
    ipc_stop.store(true, Ordering::SeqCst);
    bridge.perform_shutdown();
    if let Some(h) = bg_handle {
        let _ = h.join();
    }

    // Without this the app would close without a word, for example on a PC with no graphics driver.
    // Recording has stopped by now. An update that can't open exits quietly so the old version returns.
    if open_failed && !core::updater::startup::update_unconfirmed() {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(version::APP_NAME)
            .set_description("Clip it! couldn't open its window. It needs a graphics driver with OpenGL 2.0 or newer. Update your graphics driver and try again.")
            .show();
    }
}
