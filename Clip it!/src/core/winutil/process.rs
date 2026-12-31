use super::*;

/// Sleep, but wake within 50 ms once `stop` is set.
pub fn sleep_interruptible(stop: &std::sync::atomic::AtomicBool, dur: std::time::Duration) {
    let end = std::time::Instant::now() + dur;
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        let now = std::time::Instant::now();
        if now >= end {
            break;
        }
        std::thread::sleep((end - now).min(std::time::Duration::from_millis(50)));
    }
}

/// What creating the window does for the whole process. Without a window, Windows would report
/// scaled screen sizes to capture and game detection.
pub fn set_dpi_aware() {
    use windows::Win32::UI::HiDpi::{
        SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    // SAFETY: Passing a predefined Win32 DPI awareness context constant has no memory preconditions.
    if let Err(e) =
        unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
    {
        log::warn!("Couldn't follow display scaling: {e}");
    }
}

/// Ask Windows to trim unused resident pages from the process working set
/// (called when hiding to the system tray or unloading heavy AI models).
pub fn trim_working_set() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetProcessWorkingSetSize(
            hprocess: *mut std::ffi::c_void,
            dwminimumworkingsetsize: usize,
            dwmaximumworkingsetsize: usize,
        ) -> i32;
    }
    // SAFETY: `GetCurrentProcess` returns a valid pseudo-handle and `usize::MAX` asks Windows to trim.
    unsafe {
        let h = windows::Win32::System::Threading::GetCurrentProcess();
        let _ = SetProcessWorkingSetSize(h.0, usize::MAX, usize::MAX);
    }
}

/// Current process resident working set in megabytes (queried on demand for diagnostics).
pub fn process_memory_mb() -> Option<f64> {
    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            ppsmemcounters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
    let mut pmc = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        ..Default::default()
    };
    // SAFETY: `pmc.cb` is set to `size_of::<ProcessMemoryCounters>()` and `pmc` is valid for writes.
    let ok = unsafe {
        let h = windows::Win32::System::Threading::GetCurrentProcess();
        K32GetProcessMemoryInfo(h.0, &mut pmc, pmc.cb) != 0
    };
    ok.then_some(pmc.working_set_size as f64 / (1024.0 * 1024.0))
}

pub(super) static CHILDREN_CANCELLED: AtomicBool = AtomicBool::new(false);

/// Holds FFmpeg processes. Windows ends them when Clip it! closes or crashes, so none is left behind.
pub(super) fn child_job() -> Option<HANDLE> {
    use windows::Win32::System::JobObjects::*;
    // SAFETY: `CreateJobObjectW` returns a process-owned handle; `limits` is initialized and sized accurately.
    static JOB: once_cell::sync::Lazy<Option<isize>> = once_cell::sync::Lazy::new(|| unsafe {
        let job = CreateJobObjectW(None, PCWSTR::null()).ok()?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of_val(&limits) as u32;
        let set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size,
        );
        if set.is_err() {
            let _ = CloseHandle(job);
            return None;
        }
        Some(job.0 as isize)
    });
    JOB.map(|raw| HANDLE(raw as *mut _))
}

/// `Command::output`, but the process can be stopped by `cancel_children`.
pub fn run_child(cmd: &mut std::process::Command) -> std::io::Result<std::process::Output> {
    spawn_child(cmd)?.wait_with_output()
}

/// `run_child`, but the process is ended if it takes longer than `limit`.
pub fn run_child_within(
    cmd: &mut std::process::Command,
    limit: std::time::Duration,
) -> std::io::Result<std::process::Output> {
    fn drain(mut pipe: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut data = Vec::new();
            let _ = pipe.read_to_end(&mut data);
            data
        })
    }
    let mut child = spawn_child(cmd)?;
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "took too long",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    let read = |t: Option<std::thread::JoinHandle<Vec<u8>>>| {
        t.and_then(|t| t.join().ok()).unwrap_or_default()
    };
    Ok(std::process::Output {
        status,
        stdout: read(stdout),
        stderr: read(stderr),
    })
}

pub(super) fn spawn_child(cmd: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    use std::process::Stdio;
    let cancelled = || std::io::Error::new(std::io::ErrorKind::Interrupted, "Clip it! is closing");
    if CHILDREN_CANCELLED.load(Ordering::Acquire) {
        return Err(cancelled());
    }
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(job) = child_job() {
        use std::os::windows::io::AsRawHandle;
        let process = HANDLE(child.as_raw_handle());
        // SAFETY: `job` is our process-lifetime job handle and `process` is the live child handle.
        let _ =
            unsafe { windows::Win32::System::JobObjects::AssignProcessToJobObject(job, process) };
    }
    // Closing may have begun between the first check and joining the job.
    if CHILDREN_CANCELLED.load(Ordering::Acquire) {
        cancel_children();
    }
    Ok(child)
}

/// Stop every running export. Used only when the user chooses to close without waiting.
pub fn cancel_children() {
    CHILDREN_CANCELLED.store(true, Ordering::Release);
    if let Some(job) = child_job() {
        // SAFETY: `job` is our process-lifetime job handle; terminating it only stops assigned children.
        let _ = unsafe { windows::Win32::System::JobObjects::TerminateJobObject(job, 1) };
    }
}

/// Closing was called off, so exports may run again.
pub fn allow_children() {
    CHILDREN_CANCELLED.store(false, Ordering::Release);
}
