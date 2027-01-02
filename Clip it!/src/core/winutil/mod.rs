//! Native Windows utilities via the `windows` crate:
//! single-instance mutex & named pipe IPC, Startup registry entry, foreground game detection,
//! process enumeration, elevation checks, shell reveal/open, monitor enumeration, and DWM titlebar.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use once_cell::sync::Lazy;
use windows::core::{implement, Error as WinError, Ref, BOOL, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, E_ABORT, E_ACCESSDENIED,
    HANDLE, HWND, LPARAM, POINT, RECT, S_FALSE, S_OK,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW,
    MonitorFromPoint, MonitorFromWindow, DEVMODEW, DISPLAY_DEVICEW, ENUM_CURRENT_SETTINGS, HDC,
    HMONITOR, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDiskFreeSpaceExW, GetDriveTypeW, GetFileVersionInfoSizeW, GetFileVersionInfoW,
    GetFullPathNameW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, MoveFileExW, ReadFile,
    VerQueryValueW, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_NONE,
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MOVE_FILE_FLAGS, OPEN_EXISTING,
    PIPE_ACCESS_INBOUND,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegQueryValueExW, RegSetKeyValueW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE,
    REG_DWORD, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, CreateMutexW, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::Shell::{
    FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
    IShellItem, SHChangeNotify, SHCreateItemFromParsingName,
    SetCurrentProcessExplicitAppUserModelID, ShellExecuteW, COPYENGINE_E_ACCESSDENIED_READONLY,
    COPYENGINE_E_ACCESS_DENIED_SRC, COPYENGINE_E_SHARING_VIOLATION_SRC,
    COPYENGINE_E_USER_CANCELLED, FILEOPERATION_FLAGS, FOFX_ADDUNDORECORD, FOFX_EARLYFAILURE,
    FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NO_UI, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
    TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, EnumChildWindows, EnumWindows, GetClassNameW,
    GetForegroundWindow, GetWindow, GetWindowDisplayAffinity, GetWindowLongW, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, PostMessageW, SetForegroundWindow, SetWindowPos, ShowWindow, GWL_EXSTYLE,
    GW_OWNER, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SW_HIDE,
    SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR, WDA_NONE, WM_CLOSE,
    WM_PAINT, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = super::version::APP_NAME;
const LEGACY_RUN_VALUE: &str = "Laugh Clipper";
pub const MUTEX_NAME: &str = if super::version::LOCAL_TEST {
    "ClipItRunningTest221"
} else {
    "ClipItRunning"
};
const PIPE_NAME: &str = if super::version::LOCAL_TEST {
    r"\\.\pipe\ClipIt-single-instance-test221"
} else {
    r"\\.\pipe\ClipIt-single-instance"
};

mod instance;
mod monitors;
mod process;
mod protected;
mod recycle;
mod startup;
#[cfg(test)]
mod tests;
mod windows_list;

pub use instance::*;
pub use monitors::*;
pub use process::*;
pub use protected::*;
pub(crate) use recycle::read_registry_dword;
pub use recycle::*;
pub use startup::*;
pub use windows_list::*;

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn from_wide_slice(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn set_app_id(app_id: &str) {
    let w = to_wide(app_id);
    // SAFETY: `w` is a valid null-terminated UTF-16 string for the duration of the call.
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR(w.as_ptr()));
    }
}

/// Atomically replace `dst` with `src` using `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`.
pub fn replace_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    let src_w = to_wide(&src.to_string_lossy());
    let dst_w = to_wide(&dst.to_string_lossy());
    // SAFETY: Both paths are valid null-terminated UTF-16 buffers for the call.
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))
    }
}

/// Atomically move `src` to `dst` without overwriting an existing file.
/// Returns `ErrorKind::AlreadyExists` if `dst` already exists.
pub fn move_file_noclobber(src: &Path, dst: &Path) -> std::io::Result<()> {
    let src_w = to_wide(&src.to_string_lossy());
    let dst_w = to_wide(&dst.to_string_lossy());
    // SAFETY: Both paths are valid null-terminated UTF-16 buffers for the call.
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVE_FILE_FLAGS(0),
        )
        .map_err(|e| {
            let code = e.code();
            if code == ERROR_ALREADY_EXISTS.to_hresult() || code == ERROR_FILE_EXISTS.to_hresult() {
                std::io::Error::new(std::io::ErrorKind::AlreadyExists, e.to_string())
            } else {
                std::io::Error::new(std::io::ErrorKind::Other, e.to_string())
            }
        })
    }
}

/// Open a video, sound or picture in the default app. Anything else is refused,
/// because Windows would run a program or script instead.
pub fn open_file(path: &str) -> bool {
    let file = Path::new(path);
    let media = super::clips::is_clip_media_file(file) || super::clips::is_image(file);
    if !media || !file.is_file() {
        log::warn!("Didn't open a file that isn't a clip or screenshot");
        return false;
    }
    shell_open(path)
}

/// Open a folder in File Explorer.
pub fn open_folder(path: &Path) -> bool {
    // The trailing slash stops Windows from picking `Clips.exe` over a folder named `Clips`.
    path.is_dir() && shell_open(&path.join("").to_string_lossy())
}

/// Open an HTTPS URL in the user's default browser.
pub fn open_url(url: &str) -> bool {
    url.starts_with("https://") && shell_open(url)
}

pub(crate) fn shell_open(path: &str) -> bool {
    let w = to_wide(path);
    let verb = to_wide("open");
    // SAFETY: `verb` and `w` are null-terminated UTF-16 strings; `ShellExecuteW` only reads them during the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    result.0 as isize > 32
}

/// The Windows folder, so its programs are started by full path and never found by name.
fn windows_dir() -> PathBuf {
    let mut buf = [0u16; 260];
    // SAFETY: `buf` is a valid writable stack slice whose length is passed via the `Some(&mut buf)` slice wrapper.
    let len = unsafe {
        windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW(Some(&mut buf))
    } as usize;
    if len == 0 || len >= buf.len() {
        return PathBuf::from(r"C:\Windows");
    }
    PathBuf::from(String::from_utf16_lossy(&buf[..len]))
}

pub(crate) fn powershell() -> Command {
    let mut cmd =
        Command::new(windows_dir().join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    cmd.env_remove("PSModulePath");
    cmd
}

pub fn reveal(path: &str) {
    let _ = Command::new(windows_dir().join("explorer.exe"))
        .arg("/select,")
        .arg(Path::new(path))
        .spawn();
}

#[windows::core::implement(windows::Win32::System::Ole::IDropSource)]
struct FileDropSource;

impl windows::Win32::System::Ole::IDropSource_Impl for FileDropSource_Impl {
    fn QueryContinueDrag(
        &self,
        fescapepressed: windows::core::BOOL,
        grfkeystate: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS,
    ) -> windows::core::HRESULT {
        use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, S_OK};
        use windows::Win32::System::SystemServices::MK_LBUTTON;
        if fescapepressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if (grfkeystate & MK_LBUTTON).0 == 0 {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(
        &self,
        _dweffect: windows::Win32::System::Ole::DROPEFFECT,
    ) -> windows::core::HRESULT {
        windows::Win32::Foundation::DRAGDROP_S_USEDEFAULTCURSORS
    }
}

static OUTGOING_FILE_DRAG: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// True while Clip it! itself is running an outgoing native file drag-and-drop.
pub fn is_outgoing_drag() -> bool {
    OUTGOING_FILE_DRAG.load(std::sync::atomic::Ordering::Acquire)
}

/// Start a native Windows Explorer drag-and-drop operation for `path` (e.g. into Discord or a folder).
pub fn drag_file_out(path: &Path) -> bool {
    use std::sync::atomic::Ordering;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::{
        DoDragDrop, IDropSource, OleInitialize, OleUninitialize, DROPEFFECT, DROPEFFECT_COPY,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    use windows::Win32::UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, WM_LBUTTONUP,
    };

    let Ok(abs) = std::path::absolute(path) else {
        return false;
    };
    if !abs.is_file() {
        return false;
    }
    // `SHCreateItemFromParsingName` rejects `\\?\` extended-length prefixes on standard paths.
    let raw = abs.to_string_lossy();
    let parse_str = raw
        .strip_prefix(r"\\?\")
        .filter(|s| s.len() < 260)
        .unwrap_or(&raw);

    struct DragGuard;
    impl Drop for DragGuard {
        fn drop(&mut self) {
            OUTGOING_FILE_DRAG.store(false, Ordering::Release);
        }
    }
    OUTGOING_FILE_DRAG.store(true, Ordering::Release);
    let _guard = DragGuard;

    unsafe {
        let ole_init = OleInitialize(None).is_ok();
        let item: windows::core::Result<IShellItem> =
            SHCreateItemFromParsingName(&HSTRING::from(parse_str), None);
        let ok = match item.and_then(|si| si.BindToHandler::<_, IDataObject>(None, &BHID_DataObject))
        {
            Ok(data_obj) => {
                let drop_source: IDropSource = FileDropSource.into();
                let mut effect = DROPEFFECT(0);
                DoDragDrop(&data_obj, &drop_source, DROPEFFECT_COPY, &mut effect).is_ok()
            }
            Err(err) => {
                log::warn!("Could not start file drag for {}: {err}", abs.display());
                false
            }
        };
        if ole_init {
            OleUninitialize();
        }
        // `DoDragDrop` consumes WM_LBUTTONUP in its modal loop, so release winit/egui's
        // held primary button if the user already let go of the mouse.
        if (GetAsyncKeyState(i32::from(VK_LBUTTON.0)) as u16 & 0x8000) == 0 {
            let fg = GetForegroundWindow();
            if !fg.is_invalid() {
                let mut pid = 0u32;
                GetWindowThreadProcessId(fg, Some(&mut pid));
                if pid == std::process::id() {
                    let _ = PostMessageW(Some(fg), WM_LBUTTONUP, WPARAM(0), LPARAM(0));
                }
            }
        }
        ok
    }
}

/// A file from the Windows folder, shared with other programs instead of copied into memory.
/// It stays open until the app closes, so use this only for a few files that are always needed.
pub fn map_system_file(path: &str) -> Option<&'static [u8]> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, FILE_MAP_READ, PAGE_READONLY,
    };
    let file = std::fs::File::open(path).ok()?;
    let len = usize::try_from(file.metadata().ok()?.len())
        .ok()
        .filter(|&n| n > 0)?;
    // SAFETY: `file` is an open read-only system file of length `len > 0`. `MapViewOfFile` maps `len`
    // read-only bytes that remain valid for the process lifetime even after the file and mapping handles close.
    unsafe {
        let mapping = CreateFileMappingW(
            HANDLE(file.as_raw_handle()),
            None,
            PAGE_READONLY,
            0,
            0,
            None,
        )
        .ok()?;
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, len);
        let _ = CloseHandle(mapping);
        // The view keeps the file open and unchanged after both handles are closed.
        (!view.Value.is_null()).then(|| std::slice::from_raw_parts(view.Value.cast::<u8>(), len))
    }
}

/// Walks up ancestors if `path` does not exist yet.
pub fn disk_free_space_bytes(path: &Path) -> Option<u64> {
    let mut probe = Some(path);
    let existing = loop {
        match probe {
            Some(p) if p.exists() => break p,
            Some(p) => probe = p.parent(),
            None => return None,
        }
    };
    let wide = to_wide(&existing.to_string_lossy());
    let mut free_avail: u64 = 0;
    // SAFETY: `wide` is null-terminated UTF-16 and `free_avail` is a valid stack `u64` output pointer.
    let ok = unsafe {
        GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free_avail), None, None).is_ok()
    };
    ok.then_some(free_avail)
}
