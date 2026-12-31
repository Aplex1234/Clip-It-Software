use super::windows_list::APP_MUTEX;
use super::*;

/// Create the single-instance mutex. Returns `true` if this process is the primary instance,
/// or `false` if another instance already holds the mutex.
pub fn create_mutex(name: &str) -> bool {
    let w = to_wide(name);
    match unsafe { CreateMutexW(None, false, PCWSTR(w.as_ptr())) } {
        Ok(h) => {
            let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if already {
                unsafe {
                    let _ = CloseHandle(h);
                }
                false
            } else {
                *APP_MUTEX.lock().unwrap() = Some(h.0 as isize);
                true
            }
        }
        Err(_) => true,
    }
}

pub fn release_mutex() {
    if let Some(raw) = APP_MUTEX.lock().unwrap().take() {
        unsafe {
            let _ = CloseHandle(HANDLE(raw as *mut _));
        }
    }
}

/// The file Windows asked us to open, if any. Everything starting with `--` is one of our flags.
pub fn file_argument(args: impl IntoIterator<Item = OsString>) -> Option<PathBuf> {
    args.into_iter()
        .find(|a| !a.is_empty() && !a.to_string_lossy().starts_with("--"))
        .and_then(|a| std::path::absolute(a).ok())
}

pub(super) const SHOW: &[u8] = b"show";
/// Windows paths never exceed 32,767 UTF-16 units.
pub(super) const MAX_MESSAGE: usize = SHOW.len() + 32_767 * 2;

/// `show`, followed by the UTF-16 path of a file to open when there is one.
pub(super) fn encode_show(file: Option<&Path>) -> Vec<u8> {
    let path = file
        .into_iter()
        .flat_map(|f| f.as_os_str().encode_wide())
        .flat_map(u16::to_le_bytes);
    SHOW.iter().copied().chain(path).collect()
}

/// Any program run by this user can write to the pipe. A malformed path only shows the window.
pub(super) fn decode_show(message: &[u8]) -> Option<PathBuf> {
    let path = message.strip_prefix(SHOW)?;
    if path.is_empty() || path.len() % 2 != 0 || message.len() > MAX_MESSAGE {
        return None;
    }
    let wide: Vec<u16> = path
        .chunks_exact(2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .collect();
    (!wide.contains(&0)).then(|| PathBuf::from(OsString::from_wide(&wide)))
}

/// Try to signal an already-running instance via named pipe. Returns `true` if another
/// instance was reached and notified to show its window, and open `file` if given.
pub fn notify_existing_instance(file: Option<&Path>) -> bool {
    notify_pipe(PIPE_NAME, file)
}

pub(super) fn notify_pipe(name: &str, file: Option<&Path>) -> bool {
    let w = to_wide(name);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    let Ok(h) = handle else {
        return false;
    };
    let msg = encode_show(file);
    let mut written = 0u32;
    let ok = unsafe { WriteFile(h, Some(&msg), Some(&mut written), None).is_ok() };
    unsafe {
        let _ = CloseHandle(h);
    }
    ok
}

/// Start a background named-pipe listener so second launches bring this window to the front.
pub fn start_single_instance_server(
    stop: std::sync::Arc<AtomicBool>,
    on_show: impl Fn(Option<PathBuf>) + Send + 'static,
) {
    serve_pipe(PIPE_NAME, stop, on_show);
}

pub(super) fn serve_pipe(
    name: &str,
    stop: std::sync::Arc<AtomicBool>,
    on_show: impl Fn(Option<PathBuf>) + Send + 'static,
) {
    let w = to_wide(name);
    std::thread::Builder::new()
        .name("single-instance".to_string())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let pipe = unsafe {
                    CreateNamedPipeW(
                        PCWSTR(w.as_ptr()),
                        PIPE_ACCESS_INBOUND,
                        PIPE_TYPE_BYTE
                            | PIPE_READMODE_BYTE
                            | PIPE_WAIT
                            | PIPE_REJECT_REMOTE_CLIENTS,
                        4,
                        64,
                        64,
                        0,
                        None,
                    )
                };
                if pipe.is_invalid() {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    continue;
                }
                let h = pipe;
                // An error here can also mean the sender is already connected, so read either way.
                let _ = unsafe { ConnectNamedPipe(h, None) };
                if stop.load(Ordering::Relaxed) {
                    unsafe {
                        let _ = CloseHandle(h);
                    }
                    break;
                }
                // The sender closes its end after one message.
                let mut message = Vec::new();
                let mut buf = [0u8; 4096];
                while message.len() <= MAX_MESSAGE {
                    let mut read = 0u32;
                    let ok = unsafe { ReadFile(h, Some(&mut buf), Some(&mut read), None).is_ok() };
                    if !ok || read == 0 {
                        break;
                    }
                    message.extend_from_slice(&buf[..read as usize]);
                }
                if !message.is_empty() {
                    on_show(decode_show(&message));
                }
                unsafe {
                    let _ = DisconnectNamedPipe(h);
                }
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
        })
        .ok();
}

/// Poke our own inbound pipe during shutdown using write-only access so `ConnectNamedPipe` exits cleanly.
pub fn stop_single_instance_server() {
    let w = to_wide(PIPE_NAME);
    if let Ok(h) = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    } {
        unsafe {
            let _ = CloseHandle(h);
        }
    }
}

pub(super) const RESTARTED: &str = "--restarted=";

/// Start the app again. The new copy waits for this one to end first.
pub fn start_again() -> std::io::Result<()> {
    std::process::Command::new(std::env::current_exe()?)
        .arg(format!("{RESTARTED}{}", std::process::id()))
        .spawn()
        .map(drop)
}

pub(super) fn restarted_from(args: impl IntoIterator<Item = OsString>) -> Option<u32> {
    args.into_iter()
        .find_map(|a| a.to_str()?.strip_prefix(RESTARTED)?.parse().ok())
}

/// After `start_again`: let the old copy finish closing. True when this start is a restart.
pub fn wait_for_previous_copy() -> bool {
    use windows::Win32::System::Threading::{WaitForSingleObject, PROCESS_SYNCHRONIZE};
    let Some(pid) = restarted_from(std::env::args_os().skip(1)) else {
        return false;
    };
    unsafe {
        if let Ok(old) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(old, 15_000);
            let _ = CloseHandle(old);
        }
    }
    true
}

/// Last resort when a normal exit is stuck.
pub fn end_process() -> ! {
    log::logger().flush();
    unsafe {
        let _ = windows::Win32::System::Threading::TerminateProcess(
            windows::Win32::System::Threading::GetCurrentProcess(),
            0,
        );
    }
    std::process::exit(0)
}
