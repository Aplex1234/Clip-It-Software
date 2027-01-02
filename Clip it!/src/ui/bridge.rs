//! Shared window-lifecycle & shutdown bridge between the main `eframe` UI thread,
//! the system tray dispatcher, the single-instance IPC server, and the background controller loop.
//!
//! Why this exists: on Windows, hiding an `eframe`/`winit` window (`ShowWindow(SW_HIDE)`)
//! stops `WM_PAINT` delivery, which stops `App::update()` from running until the window is
//! shown again via Win32. Routing Show/Restore and Quit through `AppBridge` guarantees that
//! tray clicks, single-instance relaunches, and Quit/Update-Restart always respond instantly
//! even while the window is hidden in the system tray.

use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui;
use parking_lot::{Condvar, Mutex};

use crate::core::clips::{self, HistoryEntry};
use crate::core::controller::Controller;
use crate::core::winutil;

use super::toast::ToastOverlay;
use super::tray::{TrayController, TrayState};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExitAction {
    Quit,
    /// Close and install the downloaded update.
    Restart,
    /// Close and open the same version again.
    Relaunch,
}

#[derive(Default)]
struct SaveJobs {
    exports: Vec<std::thread::JoinHandle<()>>,
    exit: Option<ExitAction>,
    exit_at: Option<Instant>,
    editing: bool,
    confirm_exit: Option<ExitAction>,
}

impl SaveJobs {
    fn request_exit(&mut self, action: ExitAction) -> bool {
        if self.editing {
            self.confirm_exit.get_or_insert(action);
            return false;
        }
        self.exit.get_or_insert(action);
        self.exit_at.get_or_insert_with(Instant::now);
        true
    }

    fn start(&mut self, work: impl FnOnce() + Send + 'static) -> Result<(), &'static str> {
        if self.exit.is_some() {
            return Err("Clip it! is closing. No new export started.");
        }
        self.exports.retain(|job| !job.is_finished());
        let handle = std::thread::Builder::new()
            .name("clip-export".into())
            .spawn(work)
            .map_err(|_| "Could not start the export. Try again.")?;
        self.exports.push(handle);
        Ok(())
    }

    fn ready(&self) -> Option<ExitAction> {
        let action = self.exit?;
        self.exports
            .iter()
            .all(|job| job.is_finished())
            .then_some(action)
    }
}

/// Offer to close without waiting after this long.
const EXIT_SLOW: Duration = Duration::from_secs(20);
/// Nothing has answered for this long, so a clean exit can no longer happen.
const EXIT_STUCK: Duration = Duration::from_secs(180);
/// A tray start has settled after this long, so memory used only for starting can go.
const TRAY_SETTLED: Duration = Duration::from_secs(3);
/// Time to tidy up after the user chose not to wait.
const CLOSE_NOW: Duration = Duration::from_secs(10);

pub struct AppBridge {
    pub open_screenshot: Mutex<Option<HistoryEntry>>,
    /// A file from Explorer that is ready to open, or why it can't be.
    pub(super) opened_file: Mutex<Option<Result<HistoryEntry, &'static str>>>,
    open_requests: AtomicU64,
    jobs: Mutex<SaveJobs>,
    /// Clips whose file was swapped for an edited version, so cached pictures and lengths are stale.
    pub(super) replaced_files: Arc<Mutex<Vec<String>>>,
    pub(super) exports_done: Arc<Mutex<std::collections::VecDeque<super::player::ExportResult>>>,
    pub ctrl: Arc<Mutex<Controller>>,
    pub toast: Arc<ToastOverlay>,
    pub tray: Arc<TrayController>,
    main_hwnd: AtomicIsize,
    window_hidden: AtomicBool,
    window_visible: AtomicBool,
    quit_flag: AtomicBool,
    shutdown_done: AtomicBool,
    exit_watched: AtomicBool,
    /// A restart is checking and starting its update.
    updating: AtomicBool,
    close_now: Mutex<Option<Instant>>,
    relaunch: AtomicBool,
    egui_ctx: Mutex<Option<egui::Context>>,
    /// Wakes the main thread while it has no window yet.
    wake: (Mutex<()>, Condvar),
    opened_from_tray: AtomicBool,
    settle_gen: AtomicU64,
}

impl AppBridge {
    pub fn new(
        ctrl: Arc<Mutex<Controller>>,
        toast: Arc<ToastOverlay>,
        tray: Arc<TrayController>,
        start_hidden: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            jobs: Mutex::new(SaveJobs::default()),
            open_screenshot: Mutex::new(None),
            opened_file: Mutex::new(None),
            open_requests: AtomicU64::new(0),
            replaced_files: Default::default(),
            exports_done: Default::default(),
            ctrl,
            toast,
            tray,
            main_hwnd: AtomicIsize::new(0),
            window_hidden: AtomicBool::new(start_hidden),
            window_visible: AtomicBool::new(!start_hidden),
            quit_flag: AtomicBool::new(false),
            shutdown_done: AtomicBool::new(false),
            exit_watched: AtomicBool::new(false),
            updating: AtomicBool::new(false),
            close_now: Mutex::new(None),
            relaunch: AtomicBool::new(false),
            egui_ctx: Mutex::new(None),
            wake: Default::default(),
            opened_from_tray: AtomicBool::new(false),
            settle_gen: AtomicU64::new(0),
        })
    }

    pub fn set_egui_ctx(&self, ctx: egui::Context) {
        *self.egui_ctx.lock() = Some(ctx);
        let _ = self.ensure_hwnd();
    }

    pub fn ensure_hwnd(&self) -> isize {
        let cur = self.main_hwnd.load(Ordering::Acquire);
        if cur != 0 {
            return cur;
        }
        if let Some(hwnd) = winutil::find_own_main_window(crate::core::version::window_title()) {
            let raw = hwnd.0 as isize;
            if raw != 0 {
                winutil::style_dark_titlebar(hwnd, !super::theme::light());
                self.main_hwnd.store(raw, Ordering::Release);
                return raw;
            }
        }
        0
    }

    pub fn is_hidden(&self) -> bool {
        self.window_hidden.load(Ordering::Acquire)
    }

    pub fn is_visible(&self) -> bool {
        self.window_visible.load(Ordering::Acquire)
    }

    pub fn set_visible_state(&self, visible: bool) {
        let prev = self.window_visible.swap(visible, Ordering::SeqCst);
        if visible && !prev {
            self.wake_main();
        }
    }

    pub fn is_quitting(&self) -> bool {
        self.quit_flag.load(Ordering::SeqCst)
    }

    /// Light tray startup: park the main thread until the window is wanted (true) or the app
    /// is quitting (false).
    pub fn wait_until_window_or_quit(&self) -> bool {
        let settled = Instant::now() + TRAY_SETTLED;
        let mut trimmed = false;
        let mut lock = self.wake.0.lock();
        loop {
            if self.is_quitting() {
                return false;
            }
            if !self.is_hidden() {
                self.opened_from_tray.store(true, Ordering::Release);
                return true;
            }
            if trimmed {
                self.wake.1.wait(&mut lock);
            } else if self.wake.1.wait_until(&mut lock, settled).timed_out() {
                trimmed = true;
                winutil::trim_working_set();
            }
        }
    }

    /// Taking the lock means a waiter has either seen the new state or is already listening.
    fn wake_main(&self) {
        drop(self.wake.0.lock());
        self.wake.1.notify_all();
    }

    /// True once, for a window that was created by opening it from the tray.
    pub fn take_opened_from_tray(&self) -> bool {
        self.opened_from_tray.swap(false, Ordering::AcqRel)
    }

    /// Hide the main window to the system tray.
    pub fn hide_to_tray(self: &Arc<Self>, ctx: Option<&egui::Context>) {
        let hwnd = self.ensure_hwnd();
        self.window_hidden.store(true, Ordering::SeqCst);
        self.window_visible.store(false, Ordering::SeqCst);
        if let Some(c) = ctx {
            c.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        } else if hwnd != 0 {
            winutil::hide_window(hwnd);
        }
        self.settle_hidden_event_loop();
    }

    /// Work around an `eframe 0.31` + `winit` Windows quirk where hiding/minimizing a focused
    /// window triggers `Focused(false)` or `CloseRequested`'s second repaint pass after `SW_HIDE`,
    /// leaving `winit` stuck in `ControlFlow::Poll` (100% of one CPU core) because Windows never
    /// synthesizes `WM_PAINT` for a hidden HWND. Posting `WM_PAINT` directly lets `winit` deliver
    /// `RedrawRequested` once so `eframe` returns `EventResult::Wait` (`ControlFlow::Wait`, 0% CPU).
    pub fn settle_hidden_event_loop(self: &Arc<Self>) {
        let gen = self.settle_gen.fetch_add(1, Ordering::AcqRel) + 1;
        self.wake_main();
        let b = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("tray-settle".to_string())
            .spawn(move || {
                for delay_ms in [60u64, 190u64, 350u64] {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                    if b.is_quitting()
                        || b.is_visible()
                        || b.settle_gen.load(Ordering::Acquire) != gen
                    {
                        return;
                    }
                    let hwnd = b.ensure_hwnd();
                    if hwnd != 0 {
                        winutil::post_paint_window(hwnd);
                    }
                }
                // Wait until startup or hide transitions settle, then trim unused working-set
                // pages once while hidden (matching light tray startup).
                let deadline = Instant::now() + TRAY_SETTLED;
                let mut lock = b.wake.0.lock();
                loop {
                    if b.is_quitting()
                        || b.is_visible()
                        || b.settle_gen.load(Ordering::Acquire) != gen
                    {
                        return;
                    }
                    if b.wake.1.wait_until(&mut lock, deadline).timed_out() {
                        break;
                    }
                }
                drop(lock);
                if !b.is_quitting()
                    && !b.is_visible()
                    && b.settle_gen.load(Ordering::Acquire) == gen
                {
                    winutil::trim_working_set();
                }
            });
    }

    /// Immediately un-hide, restore, and focus the main window from any thread.
    pub fn show_window(&self) {
        let hwnd = self.ensure_hwnd();
        self.window_hidden.store(false, Ordering::SeqCst);
        self.window_visible.store(true, Ordering::SeqCst);
        self.wake_main();

        // Directly un-hide and focus via Win32 first so `WM_PAINT` wakes eframe immediately!
        if hwnd != 0 {
            winutil::show_and_focus_window(hwnd);
        }

        if let Some(ctx) = self.egui_ctx.lock().as_ref() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.request_repaint();
        }
    }

    /// Open the first supported file in the app. Checked on its own thread, since a network
    /// drive can take a while to answer.
    pub fn open_files(self: &Arc<Self>, paths: Vec<std::path::PathBuf>) {
        let request = self.open_requests.fetch_add(1, Ordering::SeqCst) + 1;
        let b = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("open-file".into())
            .spawn(move || {
                let result = clips::openable_file(&paths).map(|path| {
                    let history = b.ctrl.lock().history.clone();
                    clips::entry_for_file(path, &history)
                });
                // A slow network file must not replace one opened after it.
                if b.open_requests.load(Ordering::SeqCst) != request {
                    return;
                }
                *b.opened_file.lock() = Some(result);
                // A hidden window picks this up when it is shown.
                if b.is_visible() {
                    b.repaint();
                }
            });
    }

    pub fn repaint(&self) {
        if let Some(ctx) = self.egui_ctx.lock().as_ref() {
            ctx.request_repaint();
        }
    }

    /// Push the latest controller state to the system tray immediately.
    pub fn sync_tray_now(&self) {
        let ts = {
            let mut c = self.ctrl.lock();
            c.tray_dirty = false;
            build_tray_state(&c)
        };
        self.tray.update(ts);
    }

    /// A preview must never take over a real prompt or pending save.
    pub fn try_test_notification(&self) -> bool {
        let mut c = self.ctrl.lock();
        if c.has_unfinished_saves() || c.toast.as_ref().is_some_and(|t| !t.is_test) {
            return false;
        }
        c.test_toast();
        drop(c);
        self.sync_toast_now();
        true
    }

    // Exports outlive their player window. Keep their handles until the file
    // and its Library entry are complete, even if the user navigates away.
    pub fn start_export(&self, work: impl FnOnce() + Send + 'static) -> Result<(), &'static str> {
        let mut jobs = self.jobs.lock();
        if self.is_quitting() {
            return Err("Clip it! is closing. No new export started.");
        }
        jobs.start(work)
    }

    pub fn set_editing(&self, editing: bool) {
        self.jobs.lock().editing = editing;
    }

    pub fn editing(&self) -> bool {
        self.jobs.lock().editing
    }

    pub fn take_exit_request(&self) -> Option<ExitAction> {
        self.jobs.lock().confirm_exit.take()
    }

    pub fn schedule_exit(self: &Arc<Self>, action: ExitAction) {
        let mut jobs = self.jobs.lock();
        let approved = jobs.request_exit(action);
        drop(jobs);
        if !approved {
            self.show_window();
            return;
        }
        self.watch_exit();
        if self.is_visible() {
            if let Some(ctx) = self.egui_ctx.lock().as_ref() {
                ctx.request_repaint();
            }
        }
    }

    pub fn exit_pending(&self) -> bool {
        self.jobs.lock().exit.is_some()
    }

    /// Closing has taken long enough that an export may be stuck.
    pub fn exit_slow(&self) -> bool {
        let jobs = self.jobs.lock();
        jobs.exit.is_some() && jobs.exit_at.is_some_and(|at| at.elapsed() >= EXIT_SLOW)
    }

    pub fn updating(&self) -> bool {
        self.updating.load(Ordering::SeqCst)
    }

    pub fn closing_now(&self) -> bool {
        self.close_now.lock().is_some()
    }

    /// The user chose not to wait. Stop unfinished exports, then close as usual.
    /// Original clips are never touched by an export.
    pub fn close_without_waiting(&self) {
        self.close_now.lock().get_or_insert_with(Instant::now);
        log::warn!("Closing without waiting for unfinished exports");
        winutil::cancel_children();
    }

    /// Quit must always end. Leave a normal exit alone and step in only when it stops responding.
    fn watch_exit(self: &Arc<Self>) {
        if self.exit_watched.swap(true, Ordering::SeqCst) {
            return;
        }
        let b = Arc::clone(self);
        let watching = std::thread::Builder::new()
            .name("exit-watch".into())
            .spawn(move || {
                let mut responsive = Instant::now();
                let mut recording = false;
                loop {
                    std::thread::sleep(Duration::from_millis(500));
                    if !b.is_quitting() {
                        if !b.exit_pending() {
                            b.exit_watched.store(false, Ordering::SeqCst);
                            return;
                        }
                        if let Some(c) = b.ctrl.try_lock_for(Duration::from_millis(500)) {
                            // The update runs without the lock, so a free lock says nothing about it.
                            if !b.updating() {
                                responsive = Instant::now();
                            }
                            recording = c.manual_active();
                        }
                    }
                    // Closing early drops exports. A recording still gets time to finish its file.
                    let limit = if recording { EXIT_STUCK } else { CLOSE_NOW };
                    let forced = b.close_now.lock().is_some_and(|at| at.elapsed() >= limit);
                    if forced || responsive.elapsed() >= EXIT_STUCK {
                        log::error!("Clip it! could not finish closing, so it was ended");
                        winutil::end_process();
                    }
                }
            });
        if watching.is_err() {
            self.exit_watched.store(false, Ordering::SeqCst);
        }
    }

    /// Called by the controller loop, including when the app is in the tray.
    /// Capture has stopped. Leave the controller available to finishing exports.
    pub fn exit_ready(&self) -> bool {
        let Some(action) = self.jobs.lock().ready() else {
            return false;
        };
        let mut c = self.ctrl.lock();
        if c.has_unfinished_saves() {
            c.finish_saves();
        }
        drop(c);
        if action == ExitAction::Restart && !self.restart_into_update() {
            {
                let mut c = self.ctrl.lock();
                // A shutdown that began meanwhile must not start capture again.
                if self.is_quitting() {
                    return false;
                }
                c.check_game(self.is_visible());
            }
            {
                let mut jobs = self.jobs.lock();
                jobs.exit = None;
                jobs.exit_at = None;
            }
            if self.close_now.lock().take().is_some() {
                winutil::allow_children();
            }
            self.sync_tray_now();
            return false;
        }
        self.relaunch
            .store(action == ExitAction::Relaunch, Ordering::SeqCst);
        true
    }

    /// The controller is locked only between the slow steps, so the window keeps responding.
    /// Shutdown sets the quit flag before it takes that lock, so the flag is checked under it.
    fn restart_into_update(&self) -> bool {
        let Some(update) = self.ctrl.lock().begin_update_restart() else {
            return false;
        };
        self.updating.store(true, Ordering::SeqCst);
        let check = update.check();
        let approved = {
            let mut c = self.ctrl.lock();
            !self.is_quitting() && c.approve_update_restart(&update, check)
        };
        let started = approved && {
            let launched = update.launch();
            self.ctrl.lock().finish_update_restart(update, launched)
        };
        self.updating.store(false, Ordering::SeqCst);
        started
    }

    /// Push the latest toast state to the native overlay immediately.
    pub fn sync_toast_now(&self) {
        let update = {
            let mut c = self.ctrl.lock();
            if c.toast_dirty {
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
            }
        };
        if let Some((toast, mon, pos, size)) = update {
            self.toast.sync(toast, mon, &pos, &size);
        }
    }

    /// Idempotent clean shutdown: removes tray icon, stops audio/hotkeys/gamepad/toast/IPC,
    /// saves settings, releases single-instance mutex, and flushes logs.
    pub fn perform_shutdown(&self) {
        if self.shutdown_done.swap(true, Ordering::SeqCst) {
            return;
        }
        self.quit_flag.store(true, Ordering::SeqCst);
        let exports = std::mem::take(&mut self.jobs.lock().exports);
        for job in exports {
            if job.join().is_err() {
                log::error!("An editor export stopped unexpectedly");
            }
        }
        if !crate::core::version::design_preview() {
            winutil::stop_single_instance_server();
        }
        self.toast.stop();
        self.tray.stop_and_wait();
        self.ctrl.lock().shutdown();
        crate::core::crashlog::end_session();
        log::info!("Clip it! stopped cleanly");
        // Everything is saved, so the next copy can start.
        if self.relaunch.load(Ordering::SeqCst) {
            if let Err(e) = winutil::start_again() {
                log::error!("Clip it! couldn't open itself again: {e}");
            }
        }
        log::logger().flush();
    }

    /// Request an immediate clean exit (works reliably whether window is visible or hidden).
    pub fn request_quit(self: &Arc<Self>) {
        if self.quit_flag.swap(true, Ordering::SeqCst) {
            return;
        }
        let hwnd = self.ensure_hwnd();
        self.perform_shutdown();
        self.wake_main();

        if let Some(ctx) = self.egui_ctx.lock().as_ref() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
        }
        if hwnd != 0 {
            winutil::post_close_window(hwnd);
        }

        // If the window was hidden in the tray, Windows won't pump `WM_PAINT` for eframe to
        // process `ViewportCommand::Close`. Since `perform_shutdown()` already completed cleanly
        // above (settings saved, tray icon removed, mutex released, logs flushed), exit cleanly
        // after a short grace period so Quit NEVER hangs.
        std::thread::Builder::new()
            .name("quit-watchdog".to_string())
            .spawn(|| {
                std::thread::sleep(Duration::from_millis(200));
                std::process::exit(0);
            })
            .ok();
    }
}

pub fn build_tray_state(c: &Controller) -> TrayState {
    let s = c.snapshot_settings();
    let lost = c
        .source_problems
        .iter()
        .map(|k| k.short_label())
        .collect::<Vec<_>>()
        .join(", ");
    TrayState {
        status: c.status(),
        running: s.running,
        manual: c.manual_active(),
        colors: s.tray_status_colors,
        recording_label: if s.tray_status_colors {
            c.recording_label()
        } else {
            None
        },
        desktop: !s.use_video_mode() || c.status() != crate::core::controller::AppStatus::Listening,
        game: c.game.clone(),
        blocked_app: c.protected_app_name().map(str::to_string),
        lost_sources: lost,
        update_ready: c.update_state.ready_version().map(str::to_string),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tray_bridge() -> Arc<AppBridge> {
        let ctrl = Controller::new(crate::core::config::Settings {
            running: false,
            ..Default::default()
        });
        let toast = ToastOverlay::start(ctrl.toast_action_tx.clone());
        AppBridge::new(
            Arc::new(Mutex::new(ctrl)),
            toast,
            TrayController::preview(),
            true,
        )
    }

    #[test]
    fn a_tray_start_without_a_window_wakes_for_open_or_quit() {
        for quit in [false, true] {
            let b = tray_bridge();
            let waiter = Arc::clone(&b);
            let (tx, rx) = std::sync::mpsc::channel();
            let main =
                std::thread::spawn(move || tx.send(waiter.wait_until_window_or_quit()).unwrap());
            assert!(
                rx.recv_timeout(Duration::from_millis(150)).is_err(),
                "nothing asked for the window yet"
            );
            // Everything the tray can reach copes without a window.
            b.settle_hidden_event_loop();
            b.hide_to_tray(None);
            b.sync_tray_now();
            assert!(b.is_hidden() && !b.is_visible());
            assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
            if quit {
                // request_quit() also ends the process, so take its last two steps.
                b.quit_flag.store(true, Ordering::SeqCst);
                b.wake_main();
            } else {
                b.show_window();
            }
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(!quit));
            main.join().unwrap();
            assert_eq!(b.take_opened_from_tray(), !quit);
            assert!(!b.take_opened_from_tray());
            b.toast.stop();
        }
    }

    #[test]
    fn opening_before_the_wait_is_not_missed_and_quit_wins() {
        let b = tray_bridge();
        b.show_window();
        assert!(b.wait_until_window_or_quit());
        b.open_files(vec!["missing.mp4".into()]);
        let end = Instant::now() + Duration::from_secs(5);
        while b.opened_file.lock().is_none() {
            assert!(
                Instant::now() < end,
                "the file is kept for the window's first frame"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        b.quit_flag.store(true, Ordering::SeqCst);
        assert!(!b.wait_until_window_or_quit());
        b.toast.stop();
    }

    #[test]
    fn editing_defers_quit_and_restart_until_confirmed() {
        for action in [ExitAction::Quit, ExitAction::Restart, ExitAction::Relaunch] {
            let mut jobs = SaveJobs {
                editing: true,
                ..Default::default()
            };
            assert!(!jobs.request_exit(action));
            assert!(jobs.confirm_exit.take() == Some(action));
            assert!(jobs.ready().is_none());
            // Keep editing, save again, then explicitly approve leaving.
            jobs.start(|| {}).unwrap();
            jobs.exports.pop().unwrap().join().unwrap();
            assert!(jobs.ready().is_none());
            jobs.editing = false;
            assert!(jobs.request_exit(action));
            assert!(jobs.ready() == Some(action));
        }
    }

    #[test]
    fn closing_starts_its_clock_once_approved() {
        let mut jobs = SaveJobs {
            editing: true,
            ..Default::default()
        };
        assert!(!jobs.request_exit(ExitAction::Quit) && jobs.exit_at.is_none());
        jobs.editing = false;
        assert!(jobs.request_exit(ExitAction::Quit));
        let first = jobs.exit_at.unwrap();
        assert!(jobs.request_exit(ExitAction::Quit));
        assert_eq!(
            jobs.exit_at,
            Some(first),
            "asking again must not restart the wait"
        );
    }

    #[test]
    fn exit_and_restart_wait_for_every_export_and_block_new_jobs() {
        for action in [ExitAction::Quit, ExitAction::Restart, ExitAction::Relaunch] {
            let mut jobs = SaveJobs::default();
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            jobs.start(move || rx.recv().unwrap()).unwrap();
            jobs.start(|| {}).unwrap();
            assert!(jobs.ready().is_none());
            jobs.exit = Some(action);
            assert!(jobs.start(|| panic!("late export")).is_err());
            assert!(jobs.ready().is_none());
            tx.send(()).unwrap();
            for job in jobs.exports.drain(..) {
                job.join().unwrap();
            }
            assert!(jobs.ready() == Some(action));
        }
    }
}
