use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::core::version;

const SESSION_FILE: &str = "session.json";

pub static DETAILED: AtomicBool = AtomicBool::new(false);
pub static LOG_WRITE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn looks_like_parenthesized_suffix(rest: &str) -> bool {
    // `rest` starts with `" ("`.
    // Keep parenthesized path segments such as `D:\Videos (Personal)\Family\Holiday`
    // or `D:\Videos (Personal)` while stopping before trailing log metadata such as
    // ` (15.0 s, 1920x1080 @ 60 fps)`.
    let after_open = &rest[2..];
    let Some(close_rel) = after_open.find(')') else {
        return false;
    };
    let inside = &after_open[..close_rel];
    let after_close = &after_open[close_rel + 1..];
    // If the path continues with a separator after `)`, this `(...)` is a folder name.
    if after_close.starts_with('\\') || after_close.starts_with('/') {
        return false;
    }
    // Metadata suffixes on saved-clip logs start with a duration like `(15.0 s...)`.
    let trimmed = inside.trim_start();
    trimmed.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && (trimmed.contains(" s,") || trimmed.ends_with(" s"))
}

fn redact_paths(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        let prev_byte = i.checked_sub(1).map(|p| bytes[p]);
        let at_boundary = prev_byte.is_none()
            || matches!(
                prev_byte,
                Some(b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\'' | b'(' | b'=' | b'[')
            );
        let is_drive = at_boundary
            && i + 2 < bytes.len()
            && bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && (bytes[i + 2] == b'\\' || bytes[i + 2] == b'/');
        let is_unc = at_boundary
            && i + 2 < bytes.len()
            && bytes[i] == b'\\'
            && bytes[i + 1] == b'\\'
            && bytes[i + 2] != b'\\'
            && bytes[i + 2] != b' ';
        if is_drive || is_unc {
            let mut end = i + if is_drive { 3 } else { 2 };
            let opened_by_paren = prev_byte == Some(b'(');
            let opened_by_bracket = prev_byte == Some(b'[');
            let opened_by_single_quote = prev_byte == Some(b'\'');
            let mut paren_depth: usize = usize::from(opened_by_paren);

            while end < bytes.len() {
                let rest = &input[end..];
                if rest.starts_with(" to Recycle Bin")
                    || rest.starts_with(" before Recycle Bin")
                    || (rest.starts_with(" (") && looks_like_parenthesized_suffix(rest))
                {
                    break;
                }
                let ch = rest.chars().next().unwrap();
                match ch {
                    '\n' | '\r' | '"' | '|' | ';' => break,
                    ']' if opened_by_bracket => break,
                    '\'' if opened_by_single_quote => {
                        let next_byte = bytes.get(end + 1).copied();
                        let ends_quote = next_byte.is_none()
                            || matches!(
                                next_byte,
                                Some(
                                    b' ' | b'\t' | b'\n' | b'\r' | b':' | b',' | b';' | b')' | b']'
                                )
                            );
                        if ends_quote {
                            break;
                        }
                    }
                    ':' if bytes.get(end + 1) == Some(&b' ') => break,
                    '(' => paren_depth += 1,
                    ')' => {
                        if paren_depth == 0 {
                            break;
                        }
                        paren_depth -= 1;
                        if opened_by_paren && paren_depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                end += ch.len_utf8();
            }
            while end > i && bytes[end - 1].is_ascii_whitespace() {
                end -= 1;
            }
            out.push_str("[path]");
            i = end;
        } else {
            let ch = input[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Remove personal details (paths, device names, game titles, spoken phrases) from routine logs
/// while keeping error reasons, versions, and status details readable for troubleshooting.
pub fn sanitize_log_message(message: &str) -> String {
    if DETAILED.load(Ordering::Relaxed) {
        return message.to_owned();
    }
    if message.starts_with("listening on: ") {
        return "listening on: [device]".to_owned();
    }
    if message.starts_with("auto-added game: ") {
        return "auto-added game: [game]".to_owned();
    }
    if message.starts_with("clip button: ") {
        return "clip button: [controller]".to_owned();
    }
    if message.starts_with("voice: heard \"") {
        return "voice: heard [phrase]".to_owned();
    }
    if message.starts_with("clip (you said ") {
        return "clip (voice phrase)".to_owned();
    }
    if message.starts_with("clip cancelled by voice (") {
        return "clip cancelled by voice".to_owned();
    }
    if message.starts_with("accepted clip cancelled by voice (") {
        return "accepted clip cancelled by voice".to_owned();
    }
    let normalized = if let Some(rest) = message.strip_prefix("Couldn't undo clip after \"") {
        if let Some((_, err)) = rest.split_once("\": ") {
            format!("Couldn't undo clip after voice phrase: {err}")
        } else {
            "Couldn't undo clip after voice phrase".to_owned()
        }
    } else if let Some(rest) = message.strip_prefix('[') {
        if let Some((bracket, tail)) = rest.split_once("] ") {
            let lower = bracket.to_ascii_lowercase();
            if lower == "mic" || lower == "speaker" || lower == "source" {
                message.to_owned()
            } else {
                format!("[source] {tail}")
            }
        } else {
            message.to_owned()
        }
    } else {
        message.to_owned()
    };

    let mut clean = redact_paths(&normalized);
    if let Ok(user) = std::env::var("USERNAME") {
        if user.len() >= 3 {
            let needle = format!("\\{user}\\");
            if clean.contains(&needle) {
                clean = clean.replace(&needle, "\\[user]\\");
            }
        }
    }
    clean
}

pub fn clear_logs() -> std::io::Result<()> {
    let _guard = LOG_WRITE.lock();
    let path = version::log_path();
    for file in [
        path.with_extension("log.1"),
        path.with_file_name("last-fault.txt"),
        path,
    ] {
        match OpenOptions::new().write(true).truncate(true).open(file) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => (),
        }
    }
    Ok(())
}

static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct SessionMarker {
    version: String,
    started_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UncleanShutdown {
    SameVersion {
        version: String,
        started_at: String,
    },
    DifferentVersion {
        prev_version: String,
        started_at: String,
        current_version: String,
    },
    Unreadable,
}

pub fn install(log_path: PathBuf) {
    let _ = LOG_PATH.set(log_path);
    install_panic_hook();
    #[cfg(windows)]
    install_exception_filter();
}

static ACTIVITY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static PREVIOUS: OnceLock<String> = OnceLock::new();

pub fn set_activity(paused: bool, gated: bool, video: bool, saving: bool) {
    let value = if saving {
        1
    } else if paused {
        2
    } else if gated {
        3
    } else if video {
        4
    } else {
        5
    };
    ACTIVITY.store(value, std::sync::atomic::Ordering::Relaxed);
}

fn record_fault(detail: &str) {
    let Some(path) = LOG_PATH.get() else { return };
    let activity = match ACTIVITY.load(std::sync::atomic::Ordering::Relaxed) {
        1 => "saving video",
        2 => "paused",
        3 => "waiting for game",
        4 => "video mode",
        5 => "audio mode",
        _ => "starting",
    };
    let text = format!(
        "{} | v{} | {} | {}",
        chrono::Local::now().to_rfc3339(),
        version::VERSION,
        activity,
        detail.trim().chars().take(1000).collect::<String>()
    );
    let _ = fs::write(path.with_file_name("last-fault.txt"), text);
}

pub fn report() -> String {
    use std::io::Read;
    let mut fault = String::new();
    if let Ok(file) = fs::File::open(version::log_path().with_file_name("last-fault.txt")) {
        let _ = file.take(8192).read_to_string(&mut fault);
    }
    format!(
        "Previous session: {}\nLast panic or exception: {}",
        PREVIOUS.get().map(String::as_str).unwrap_or("unknown"),
        if fault.is_empty() {
            "none recorded"
        } else {
            fault.trim()
        }
    )
}

pub fn begin_session() {
    let previous = match begin_session_in(&version::data_dir(), version::VERSION) {
        None => "no unclean shutdown detected".into(),
        Some(UncleanShutdown::Unreadable) => "unreadable session marker".into(),
        Some(UncleanShutdown::SameVersion {
            version,
            started_at,
        })
        | Some(UncleanShutdown::DifferentVersion {
            prev_version: version,
            started_at,
            ..
        }) => format!("unclean exit, v{version}, started {started_at} (cause unknown)"),
    };
    let _ = PREVIOUS.set(previous);
}

pub fn end_session() {
    end_session_in(&version::data_dir());
}

pub fn begin_session_in(dir: &Path, current_version: &str) -> Option<UncleanShutdown> {
    let marker_path = dir.join(SESSION_FILE);
    let previous = if marker_path.exists() {
        match fs::read_to_string(&marker_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<SessionMarker>(&raw).ok())
        {
            Some(prev) if prev.version == current_version => {
                log::warn!(
                    "Previous session (v{}, started {}) ended without a clean shutdown (crash, forced close, Windows shutdown or update).",
                    prev.version,
                    prev.started_at
                );
                Some(UncleanShutdown::SameVersion {
                    version: prev.version,
                    started_at: prev.started_at,
                })
            }
            Some(prev) => {
                log::info!(
                    "Previous session (v{}, started {}) ended without a clean shutdown (crash, forced close, Windows shutdown or update).",
                    prev.version,
                    prev.started_at
                );
                Some(UncleanShutdown::DifferentVersion {
                    prev_version: prev.version,
                    started_at: prev.started_at,
                    current_version: current_version.to_string(),
                })
            }
            None => {
                log::warn!(
                    "Previous session marker was present but unreadable; previous session may have ended without a clean shutdown."
                );
                Some(UncleanShutdown::Unreadable)
            }
        }
    } else {
        None
    };

    let _ = fs::create_dir_all(dir);
    let fresh = SessionMarker {
        version: current_version.to_string(),
        started_at: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
    };
    if let Ok(json) = serde_json::to_string(&fresh) {
        let _ = fs::write(&marker_path, json);
    }

    previous
}

pub fn end_session_in(dir: &Path) {
    let _ = fs::remove_file(dir.join(SESSION_FILE));
}

fn format_panic_message(thread_name: &str, location: &str, message: &str) -> String {
    format!(
        "CRASH: panic on thread '{}' at {}: {}",
        thread_name, location, message
    )
}

fn format_exception_line(timestamp: &str, code: u32, location: &str, thread_id: u32) -> String {
    format!(
        "{} ERROR clip_it::crash: CRASH: Windows exception 0x{:08X} at {} (thread {})\n",
        timestamp, code, location, thread_id
    )
}

fn install_panic_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let current = std::thread::current();
        let thread_name = current.name().unwrap_or("<unnamed>");
        let location = info
            .location()
            .map(|loc| format!("{}:{}", loc.file(), loc.line()))
            .unwrap_or_else(|| "<unknown>".to_string());
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            *s
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.as_str()
        } else {
            "<non-string panic payload>"
        };

        let safe_msg = sanitize_log_message(msg);
        let detail = format_panic_message(thread_name, &location, &safe_msg);
        record_fault(&detail);
        log::error!("{}", detail);

        #[cfg(debug_assertions)]
        {
            let bt = std::backtrace::Backtrace::force_capture();
            log::error!("CRASH: backtrace:\n{}", bt);
        }

        log::logger().flush();
        prev(info);
    }));
}

#[cfg(windows)]
fn extract_file_name_from_wide(wide: &[u16]) -> Option<String> {
    if wide.is_empty() {
        return None;
    }
    let start = wide
        .iter()
        .rposition(|&c| c == b'\\' as u16 || c == b'/' as u16)
        .map(|i| i + 1)
        .unwrap_or(0);
    let tail = &wide[start..];
    if tail.is_empty() {
        return None;
    }
    Some(String::from_utf16_lossy(tail))
}

#[cfg(windows)]
fn install_exception_filter() {
    use windows::Win32::System::Diagnostics::Debug::SetUnhandledExceptionFilter;
    unsafe {
        SetUnhandledExceptionFilter(Some(unhandled_exception_filter));
    }
}

#[cfg(windows)]
unsafe extern "system" fn unhandled_exception_filter(
    exception_info: *const windows::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS,
) -> i32 {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::Diagnostics::Debug::EXCEPTION_CONTINUE_SEARCH;
    use windows::Win32::System::LibraryLoader::{
        GetModuleFileNameW, GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
        GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    };
    use windows::Win32::System::SystemInformation::GetLocalTime;
    use windows::Win32::System::Threading::GetCurrentThreadId;

    if !exception_info.is_null() {
        let record = (*exception_info).ExceptionRecord;
        if !record.is_null() {
            let code = (*record).ExceptionCode.0 as u32;
            let addr = (*record).ExceptionAddress as usize;
            let thread_id = GetCurrentThreadId();

            let mut hmodule = HMODULE::default();
            let location = if GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR(addr as *const u16),
                &mut hmodule,
            )
            .is_ok()
            {
                let mut buf = [0u16; 520];
                let len = GetModuleFileNameW(Some(hmodule), &mut buf) as usize;
                let offset = addr.saturating_sub(hmodule.0 as usize);
                if len > 0 && len <= buf.len() {
                    if let Some(name) = extract_file_name_from_wide(&buf[..len]) {
                        format!("{}+0x{:X}", name, offset)
                    } else {
                        format!("0x{:X}", addr)
                    }
                } else {
                    format!("0x{:X}", addr)
                }
            } else {
                format!("0x{:X}", addr)
            };

            let st = GetLocalTime();
            let ts = format!(
                "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
                st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond
            );
            let line = format_exception_line(&ts, code, &location, thread_id);
            record_fault(&format!(
                "Windows exception 0x{code:08X} at {location} (thread {thread_id})"
            ));

            if let Some(path) = LOG_PATH.get() {
                if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
                    let _ = file.write_all(line.as_bytes());
                    let _ = file.flush();
                }
            }
        }
    }

    EXCEPTION_CONTINUE_SEARCH
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_format_exception_line_module_and_raw() {
        let line = format_exception_line(
            "2026-12-13 15:00:00",
            0xC0000005,
            "onnxruntime.dll+0x1A2B3",
            4321,
        );
        assert_eq!(
            line,
            "2026-12-13 15:00:00 ERROR clip_it::crash: CRASH: Windows exception 0xC0000005 at onnxruntime.dll+0x1A2B3 (thread 4321)\n"
        );

        let fallback =
            format_exception_line("2026-12-13 15:00:01", 0xC000001D, "0x7FF612340000", 99);
        assert_eq!(
            fallback,
            "2026-12-13 15:00:01 ERROR clip_it::crash: CRASH: Windows exception 0xC000001D at 0x7FF612340000 (thread 99)\n"
        );
    }

    #[test]
    fn test_format_panic_message() {
        let line = format_panic_message("controller-tick", "src/core/controller.rs:42", "boom");
        assert!(line.starts_with("CRASH:"));
        assert_eq!(
            line,
            "CRASH: panic on thread 'controller-tick' at src/core/controller.rs:42: boom"
        );
    }

    #[cfg(windows)]
    #[test]
    fn test_extract_file_name_from_wide() {
        let full: Vec<u16> = r"C:\Program Files\Clip it!\onnxruntime.dll"
            .encode_utf16()
            .collect();
        assert_eq!(
            extract_file_name_from_wide(&full).as_deref(),
            Some("onnxruntime.dll")
        );

        let bare: Vec<u16> = "clip-it.exe".encode_utf16().collect();
        assert_eq!(
            extract_file_name_from_wide(&bare).as_deref(),
            Some("clip-it.exe")
        );

        assert_eq!(extract_file_name_from_wide(&[]), None);
    }

    #[test]
    fn test_session_marker_clean_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join(SESSION_FILE);

        assert!(!marker.exists());
        assert_eq!(begin_session_in(dir.path(), "2.20.0"), None);
        assert!(marker.exists());

        end_session_in(dir.path());
        assert!(!marker.exists());

        assert_eq!(begin_session_in(dir.path(), "2.20.0"), None);
        assert!(marker.exists());
    }

    #[test]
    fn test_session_marker_detects_same_and_different_version_unclean_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join(SESSION_FILE);

        assert_eq!(begin_session_in(dir.path(), "2.19.0"), None);
        let raw = fs::read_to_string(&marker).unwrap();
        let first: SessionMarker = serde_json::from_str(&raw).unwrap();
        assert_eq!(first.version, "2.19.0");

        // Crash on same version (no end_session_in called)
        assert_eq!(
            begin_session_in(dir.path(), "2.19.0"),
            Some(UncleanShutdown::SameVersion {
                version: "2.19.0".to_string(),
                started_at: first.started_at.clone(),
            })
        );

        // Update to newer version without clean shutdown
        let prev = begin_session_in(dir.path(), "2.20.0");
        match prev {
            Some(UncleanShutdown::DifferentVersion {
                prev_version,
                current_version,
                ..
            }) => {
                assert_eq!(prev_version, "2.19.0");
                assert_eq!(current_version, "2.20.0");
            }
            other => panic!("expected DifferentVersion, got {:?}", other),
        }

        let updated: SessionMarker =
            serde_json::from_str(&fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(updated.version, "2.20.0");
    }

    #[test]
    fn test_session_marker_handles_corrupt_file() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join(SESSION_FILE);
        fs::write(&marker, "{not valid json").unwrap();

        assert_eq!(
            begin_session_in(dir.path(), "2.20.0"),
            Some(UncleanShutdown::Unreadable)
        );
        let repaired: SessionMarker =
            serde_json::from_str(&fs::read_to_string(&marker).unwrap()).unwrap();
        assert_eq!(repaired.version, "2.20.0");
    }

    #[test]
    fn test_sanitize_log_message_redacts_personal_info_but_keeps_errors() {
        DETAILED.store(false, Ordering::Relaxed);
        assert_eq!(
            sanitize_log_message(
                r"Couldn't read C:\Users\Player\AppData\Roaming\Clip it!\settings.json: Access is denied"
            ),
            "Couldn't read [path]: Access is denied"
        );
        assert_eq!(
            sanitize_log_message(
                r"saved built-in video clip: D:\Videos\Clip it!\FIFA_2026.mp4 (15.0 s, 1920x1080 @ 60 fps)"
            ),
            "saved built-in video clip: [path] (15.0 s, 1920x1080 @ 60 fps)"
        );
        assert_eq!(
            sanitize_log_message("listening on: Headset Microphone (HyperX Cloud)"),
            "listening on: [device]"
        );
        assert_eq!(
            sanitize_log_message(
                "[Headphones (Sony)] process-exclusion active (Clip it! audio excluded)"
            ),
            "[source] process-exclusion active (Clip it! audio excluded)"
        );
        assert_eq!(
            sanitize_log_message("[Headphones (Sony)] audio stopped: device invalidated"),
            "[source] audio stopped: device invalidated"
        );
        assert_eq!(
            sanitize_log_message("auto-added game: EA SPORTS FC 26 (fc26.exe)"),
            "auto-added game: [game]"
        );
        assert_eq!(
            sanitize_log_message("Update download/verify failed: HTTP 503"),
            "Update download/verify failed: HTTP 503"
        );
        assert_eq!(
            sanitize_log_message(r#"voice: heard "clip that""#),
            "voice: heard [phrase]"
        );
    }

    #[test]
    fn test_sanitize_log_message_handles_utf8_and_punctuation_in_paths() {
        DETAILED.store(false, Ordering::Relaxed);
        assert_eq!(
            sanitize_log_message(
                r"Couldn't read C:\Users\José\Videos\Pokémon\clip.mp4: Access is denied"
            ),
            "Couldn't read [path]: Access is denied"
        );
        assert_eq!(
            sanitize_log_message(r"moved clip file to Recycle Bin: D:\クリップ\日本語\🎮_clip.mp4"),
            "moved clip file to Recycle Bin: [path]"
        );
        assert_eq!(
            sanitize_log_message(
                r"moved clip file to Recycle Bin: D:\Videos (Personal)\Family\Holiday\clip.mp4"
            ),
            "moved clip file to Recycle Bin: [path]"
        );
        assert_eq!(
            sanitize_log_message(
                r"saved built-in video clip: D:\Videos (Personal)\Sam's Clips, 2026\FIFA.mp4 (15.0 s, 1920x1080 @ 60 fps)"
            ),
            "saved built-in video clip: [path] (15.0 s, 1920x1080 @ 60 fps)"
        );
        assert_eq!(
            sanitize_log_message(
                r"Couldn't inspect clip file D:\Sam's Clips, 2026\FIFA (1)\goal.mp4 before Recycle Bin move: locked"
            ),
            "Couldn't inspect clip file [path] before Recycle Bin move: locked"
        );
        assert_eq!(
            sanitize_log_message(r"failed opening (D:\Videos (Personal)\clip.mp4) due to lock"),
            "failed opening ([path]) due to lock"
        );
    }
}
