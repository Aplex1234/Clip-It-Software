use super::windows_list::{BENIGN_OVERLAY_EXES, BROWSER_EXES};
use super::*;

// ============================================================================
// Protected / Capture-Blocking App Detection
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectedReason {
    /// Known DRM streaming app or browser tab (Netflix, Disney+, Prime Video, etc.).
    DrmService,
    /// Window explicitly set WDA_MONITOR or WDA_EXCLUDEFROMCAPTURE.
    DisplayAffinity,
    /// Detected at runtime by DXGI (ProtectedContentMaskedOut or AccessDenied/Unsupported).
    DxgiBlocked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedApp {
    pub name: String,
    pub hwnd: isize,
    pub pid: u32,
    pub exe: String,
    pub path: String,
    pub title: String,
    pub monitor: isize,
    pub reason: ProtectedReason,
    /// Raw Windows `GetWindowDisplayAffinity` flag (0 if not applicable).
    pub affinity: u32,
    /// Triggering window dimensions `(width, height)`, or `(0, 0)` if unknown.
    pub window_size: (i32, i32),
}

/// Plain-language explanation of why a capture block paused Clip it!.
pub fn describe_capture_block(
    app: Option<&ProtectedApp>,
    from_runtime: bool,
    runtime_reason: Option<&str>,
) -> String {
    if from_runtime {
        if app.is_some_and(|a| a.reason == ProtectedReason::DrmService) {
            return "Streaming protection (Windows blocked capture - can't be ignored)".to_string();
        }
        if runtime_reason
            .is_some_and(|r| r.to_ascii_lowercase().contains("protected"))
        {
            return "Protected content on screen (Windows blocked capture - can't be ignored)"
                .to_string();
        }
        return "Windows denied screen capture (can't be ignored)".to_string();
    }
    match app.map(|a| a.reason) {
        Some(ProtectedReason::DrmService) => {
            "Streaming protection (can't be ignored)".to_string()
        }
        Some(ProtectedReason::DisplayAffinity) => {
            let a = app.unwrap();
            let flag = if a.affinity == WDA_MONITOR.0 {
                "black-out flag"
            } else if a.affinity == WDA_EXCLUDEFROMCAPTURE.0 {
                "stream-proof flag"
            } else {
                "capture-block flag"
            };
            if a.window_size.0 > 0 && a.window_size.1 > 0 {
                format!(
                    "Window hid itself from capture ({flag}, {}x{})",
                    a.window_size.0, a.window_size.1
                )
            } else {
                format!("Window hid itself from capture ({flag})")
            }
        }
        Some(ProtectedReason::DxgiBlocked) | None => {
            "Windows denied screen capture (can't be ignored)".to_string()
        }
    }
}

pub(super) fn window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize).min(512) + 1];
        let written = GetWindowTextW(hwnd, &mut buf);
        if written <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..written as usize])
    }
}

pub(super) fn strip_browser_title(raw: &str, exe: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| !matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}'))
        .collect();
    let mut s = cleaned.trim().to_lowercase();

    for suffix in [
        " (incognito)",
        " [inprivate]",
        " - inprivate",
        " (private browsing)",
        " \u{2014} private browsing",
        " - private browsing",
    ] {
        if let Some(prefix) = s.strip_suffix(suffix) {
            s = prefix.trim_end().to_string();
        }
    }

    for suffix in [
        " - microsoft edge",
        " - google chrome",
        " - chromium",
        " \u{2014} mozilla firefox",
        " - mozilla firefox",
        " - brave",
        " - opera gx",
        " - opera",
        " - vivaldi",
        " - arc",
        " - zen browser",
        " - zen",
        " - waterfox",
        " - librewolf",
        " - floorp",
        " - duckduckgo",
    ] {
        if let Some(prefix) = s.strip_suffix(suffix) {
            s = prefix.trim_end().to_string();
            break;
        }
    }

    if exe == "msedge.exe" || exe == "msedge_proxy.exe" {
        // Edge appends e.g. " and 3 more pages - Personal" or " - Profile 1".
        for profile in [" - personal", " - work", " - guest", " - inprivate"] {
            if let Some(prefix) = s.strip_suffix(profile) {
                s = prefix.trim_end().to_string();
                break;
            }
        }
        if let Some(idx) = s.rfind(" - profile ") {
            let tail = &s[idx + " - profile ".len()..];
            if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
                s.truncate(idx);
                s = s.trim_end().to_string();
            }
        }
        if let Some(idx) = s.rfind(" and ") {
            let tail = &s[idx + " and ".len()..];
            let digits_len = tail.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits_len > 0 {
                let rest = &tail[digits_len..];
                if rest.starts_with(" more page") {
                    s.truncate(idx);
                    s = s.trim_end().to_string();
                }
            }
        }
    }

    s
}

pub(super) fn title_matches_site(clean: &str, site: &str, edge_custom_profile: bool) -> bool {
    if clean == site {
        return true;
    }
    for sep in [" - ", " | ", " \u{2014} ", " \u{2013} ", ": "] {
        if clean.ends_with(&format!("{sep}{site}")) {
            return true;
        }
        // Edge appends custom profile names as "Page - Site - ProfileName - Microsoft Edge".
        if edge_custom_profile {
            let needle = format!("{sep}{site} - ");
            if let Some(pos) = clean.rfind(&needle) {
                let tail = &clean[pos + needle.len()..];
                if !tail.is_empty() && !tail.contains(" - ") && !tail.contains(" | ") {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) fn detect_drm_service(exe: &str, path: &str, title: &str) -> Option<&'static str> {
    let exe_l = exe.to_ascii_lowercase();
    let path_l = path.to_ascii_lowercase().replace('/', "\\");

    if exe_l == "netflix.exe" || path_l.contains(r"\windowsapps\4df9e0f8.netflix") {
        return Some("Netflix");
    }
    if exe_l == "primevideo.exe" || path_l.contains(r"\windowsapps\amazonvideo.primevideo") {
        return Some("Prime Video");
    }
    if exe_l == "disneyplus.exe" || path_l.contains(r"\windowsapps\disney.37853fc22b2ce") {
        return Some("Disney+");
    }
    if exe_l == "appletv.exe" || path_l.contains(r"\windowsapps\appleinc.appletvwin") {
        return Some("Apple TV");
    }
    if exe_l == "hulu.exe" || path_l.contains(r"\windowsapps\hulullc.huluplus") {
        return Some("Hulu");
    }
    if exe_l == "video.ui.exe" || path_l.contains(r"\windowsapps\microsoft.zunevideo") {
        return Some("Movies & TV");
    }
    if exe_l.starts_with("powerdvd") {
        return Some("PowerDVD");
    }

    if !BROWSER_EXES.contains(&exe_l.as_str()) {
        return None;
    }

    let clean = strip_browser_title(title, &exe_l);
    if clean.is_empty() {
        return None;
    }
    let edge_profile = exe_l == "msedge.exe" || exe_l == "msedge_proxy.exe";

    if title_matches_site(&clean, "netflix", edge_profile)
        || clean.starts_with("netflix - watch ")
        || clean.starts_with("netflix | ")
    {
        return Some("Netflix");
    }
    if title_matches_site(&clean, "disney+", edge_profile) || clean.starts_with("disney+ | ") {
        return Some("Disney+");
    }
    if title_matches_site(&clean, "prime video", edge_profile)
        || title_matches_site(&clean, "amazon prime video", edge_profile)
        || clean.starts_with("prime video:")
        || clean.starts_with("prime video | ")
    {
        return Some("Prime Video");
    }
    if title_matches_site(&clean, "hulu", edge_profile)
        || clean.starts_with("hulu | ")
        || clean.starts_with("hulu - watch ")
    {
        return Some("Hulu");
    }
    if title_matches_site(&clean, "apple tv+", edge_profile)
        || title_matches_site(&clean, "apple tv", edge_profile)
        || clean.starts_with("apple tv+ | ")
    {
        return Some("Apple TV");
    }
    if title_matches_site(&clean, "peacock", edge_profile)
        || title_matches_site(&clean, "peacock tv", edge_profile)
    {
        return Some("Peacock");
    }
    if title_matches_site(&clean, "paramount+", edge_profile) || clean.starts_with("paramount+ | ")
    {
        return Some("Paramount+");
    }
    if title_matches_site(&clean, "hbo max", edge_profile) || clean.starts_with("max | ") {
        return Some("Max");
    }
    if title_matches_site(&clean, "crunchyroll", edge_profile)
        || clean.starts_with("crunchyroll - watch ")
    {
        return Some("Crunchyroll");
    }

    None
}

pub(super) fn is_benign_overlay_exe(exe: &str) -> bool {
    let exe_l = exe.to_ascii_lowercase();
    BENIGN_OVERLAY_EXES.contains(&exe_l.as_str()) || SYSTEM_EXES.contains(&exe_l.as_str())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn classify_protected_window(
    exe: &str,
    path: &str,
    title: &str,
    affinity: u32,
    ex_style: u32,
    width: i32,
    height: i32,
    monitor: isize,
    target_monitor: Option<isize>,
    ignored_exes: &[String],
) -> Option<(String, ProtectedReason)> {
    // 1. Known DRM streaming apps and browser tabs affect GPU/HDCP pipelines across monitors.
    if let Some(service) = detect_drm_service(exe, path, title) {
        return Some((service.to_string(), ProtectedReason::DrmService));
    }

    if affinity == WDA_NONE.0 {
        return None;
    }

    let exe_l = exe.to_ascii_lowercase();
    if SYSTEM_EXES.contains(&exe_l.as_str())
        || ignored_exes
            .iter()
            .any(|ignored| ignored.eq_ignore_ascii_case(&exe_l))
    {
        return None;
    }

    // A window that blocks capture only blanks itself, so other displays still record normally.
    let on_target = target_monitor.is_none_or(|m| m == monitor);
    let is_small_or_tool = (ex_style
        & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TRANSPARENT.0))
        != 0
        || width < 200
        || height < 150;

    // 2. WDA_MONITOR explicitly forces black-box capture blocking on a substantial app window.
    if affinity == WDA_MONITOR.0 && on_target && !is_small_or_tool {
        let name = friendly_app_name(path, &exe_l, title);
        return Some((name, ProtectedReason::DisplayAffinity));
    }

    // 3. WDA_EXCLUDEFROMCAPTURE on a substantial app window on the captured display.
    if affinity == WDA_EXCLUDEFROMCAPTURE.0
        && !is_small_or_tool
        && !is_benign_overlay_exe(&exe_l)
        && on_target
    {
        let name = friendly_app_name(path, &exe_l, title);
        return Some((name, ProtectedReason::DisplayAffinity));
    }

    None
}

/// Safe, privacy-preserving app name derived only from the executable path or filename
/// (never from a window title, which may contain document names or web pages).
pub fn safe_app_label(path: &str, exe: &str) -> String {
    if !path.is_empty() {
        let desc = game_display_name(path);
        if !desc.is_empty() && !desc.eq_ignore_ascii_case("applicationframehost") {
            return desc;
        }
    }
    Path::new(exe)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| exe.to_string())
}

pub(super) fn friendly_app_name(path: &str, exe: &str, title: &str) -> String {
    if let Some(service) = detect_drm_service(exe, path, title) {
        return service.to_string();
    }
    if !path.is_empty() {
        let desc = game_display_name(path);
        if !desc.is_empty() && !desc.eq_ignore_ascii_case("applicationframehost") {
            return desc;
        }
    }
    let trimmed = title.trim();
    if !trimmed.is_empty() {
        return trimmed.chars().take(48).collect();
    }
    Path::new(exe)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Another app".to_string())
}

/// Returns `true` if Windows is currently on the lock screen or secure desktop (e.g. UAC),
/// where DXGI temporarily denies access without any user app being at fault.
pub fn desktop_is_locked() -> bool {
    match foreground_window() {
        None => true,
        Some(fg) => fg.exe == "lockapp.exe",
    }
}

/// True when `cover` hides everything of `window` that would show on `screen`.
pub(super) fn fully_covered(window: RECT, cover: RECT, screen: RECT) -> bool {
    let left = window.left.max(screen.left);
    let top = window.top.max(screen.top);
    let right = window.right.min(screen.right);
    let bottom = window.bottom.min(screen.bottom);
    left < right
        && top < bottom
        && cover.left <= left
        && cover.top <= top
        && cover.right >= right
        && cover.bottom >= bottom
}

/// Scans visible, non-minimized top-level windows for an app that prevents screen recording
/// (known DRM streaming apps/tabs or windows with display-affinity capture protection).
pub fn find_protected_app(
    target_monitor: Option<isize>,
    ignored_exes: &[String],
) -> Option<ProtectedApp> {
    struct Ctx<'a> {
        me: u32,
        target_monitor: Option<isize>,
        ignored_exes: &'a [String],
        foreground: HWND,
        /// Area of the foreground window once the front-to-back walk has passed it.
        cover: Option<RECT>,
        found: Option<ProtectedApp>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx<'_>);
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || is_cloaked(hwnd) {
            return BOOL(1);
        }
        if !GetWindow(hwnd, GW_OWNER)
            .map(|w| w.0.is_null())
            .unwrap_or(true)
        {
            return BOOL(1);
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() || r.right <= r.left || r.bottom <= r.top {
            return BOOL(1);
        }

        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        // A streaming tab left open behind a full-screen game shows nothing and
        // cannot interfere, so it must not stop the game from being recorded.
        if let Some(cover) = ctx.cover {
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut info).as_bool() && fully_covered(r, cover, info.rcMonitor)
            {
                return BOOL(1);
            }
        }
        if hwnd == ctx.foreground && ex_style & (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) == 0 {
            ctx.cover = Some(r);
        }

        let (pid, path) = window_process_info(hwnd);
        if pid == 0 || pid == ctx.me {
            return BOOL(1);
        }
        let exe = Path::new(&path)
            .file_name()
            .map(|f| f.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if exe.is_empty() {
            return BOOL(1);
        }

        let mut affinity = 0u32;
        let _ = GetWindowDisplayAffinity(hwnd, &mut affinity);
        let title = window_title(hwnd);
        let monitor = hmon.0 as isize;
        let width = r.right - r.left;
        let height = r.bottom - r.top;

        if let Some((name, reason)) = classify_protected_window(
            &exe,
            &path,
            &title,
            affinity,
            ex_style,
            width,
            height,
            monitor,
            ctx.target_monitor,
            ctx.ignored_exes,
        ) {
            ctx.found = Some(ProtectedApp {
                name,
                hwnd: hwnd.0 as isize,
                pid,
                exe,
                path,
                title,
                monitor,
                reason,
                affinity,
                window_size: (width, height),
            });
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        me: std::process::id(),
        target_monitor,
        ignored_exes,
        foreground: unsafe { GetForegroundWindow() },
        cover: None,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut Ctx<'_> as isize));
    }
    ctx.found
}
