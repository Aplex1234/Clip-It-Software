//! The Microsoft Store build. Windows installs its updates and owns "Start with Windows".

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use windows::core::{HSTRING, PWSTR};
use windows::ApplicationModel::Activation::ActivationKind;
use windows::ApplicationModel::{AppInstance, StartupTask, StartupTaskState};
use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFamilyName;

/// Matches the startup task in installer/store/AppxManifest.xml.
const STARTUP_TASK: &str = "ClipItStartup";
const REFRESH_EVERY: Duration = Duration::from_secs(2);

static STARTS_WITH_WINDOWS: AtomicBool = AtomicBool::new(false);
static LAST_REFRESH: Mutex<Option<Instant>> = Mutex::new(None);
static TASK: Mutex<()> = Mutex::new(());

fn is_on(state: StartupTaskState) -> bool {
    matches!(
        state,
        StartupTaskState::Enabled | StartupTaskState::EnabledByPolicy
    )
}

fn startup_task() -> windows::core::Result<StartupTask> {
    StartupTask::GetAsync(&HSTRING::from(STARTUP_TASK))?.get()
}

fn in_background(work: impl FnOnce() -> windows::core::Result<()> + Send + 'static) {
    let _ = std::thread::Builder::new()
        .name("store-startup".into())
        .spawn(move || {
            let _one_at_a_time = TASK.lock();
            if let Err(e) = work() {
                log::warn!("Windows startup task: {e}");
            }
        });
}

/// The last known state. Asking Windows takes a moment, so the settings page never waits for it.
pub fn startup_enabled() -> bool {
    let mut last = LAST_REFRESH.lock();
    if last.is_none_or(|at| at.elapsed() >= REFRESH_EVERY) {
        *last = Some(Instant::now());
        in_background(|| {
            STARTS_WITH_WINDOWS.store(is_on(startup_task()?.State()?), Ordering::Relaxed);
            Ok(())
        });
    }
    STARTS_WITH_WINDOWS.load(Ordering::Relaxed)
}

pub fn set_startup(on: bool) {
    STARTS_WITH_WINDOWS.store(on, Ordering::Relaxed);
    in_background(move || {
        let task = startup_task()?;
        let state = if on {
            task.RequestEnableAsync()?.get()?
        } else {
            task.Disable()?;
            task.State()?
        };
        log::info!(
            "Start with Windows: asked for {on}, Windows reports state {}",
            state.0
        );
        STARTS_WITH_WINDOWS.store(is_on(state), Ordering::Relaxed);
        // Once someone turns it off in Windows Settings, only they can turn it back on there.
        if on && state == StartupTaskState::DisabledByUser {
            super::winutil::shell_open("ms-settings:startupapps");
        }
        Ok(())
    });
}

/// Windows started the app at sign-in, so it should stay in the tray.
pub fn launched_at_sign_in() -> bool {
    AppInstance::GetActivatedEventArgs()
        .and_then(|args| args.Kind())
        .is_ok_and(|kind| kind == ActivationKind::StartupTask)
}

/// Windows keeps a Store app's %APPDATA% files in a private folder that File Explorer can open.
pub fn private_data_dir() -> Option<PathBuf> {
    let mut len = 256u32;
    let mut name = [0u16; 256];
    unsafe { GetCurrentPackageFamilyName(&mut len, Some(PWSTR(name.as_mut_ptr()))) }
        .ok()
        .ok()?;
    let family = super::winutil::from_wide_slice(&name);
    let local = directories::BaseDirs::new()?.data_local_dir().to_path_buf();
    let dir = local
        .join("Packages")
        .join(family)
        .join(r"LocalCache\Roaming")
        .join(super::version::APP_NAME);
    dir.is_dir().then_some(dir)
}
