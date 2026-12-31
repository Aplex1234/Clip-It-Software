//! Global keyboard hotkeys via Win32 `WH_KEYBOARD_LL`.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use crossbeam_channel::Sender;
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU,
    VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_APP,
    WM_KEYDOWN, WM_KEYUP, WM_QUIT, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

const WM_REINSTALL_HOOK: u32 = WM_APP + 1;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct KeyCombo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyEvent {
    Clip,
    Screenshot,
    ManualRecording,
    Pause,
    Recorded { setting: String, combo: String },
}

struct HookState {
    clip: Option<KeyCombo>,
    pause: Option<KeyCombo>,
    screenshot: Option<KeyCombo>,
    manual: Option<KeyCombo>,
    recording: Option<String>,
    held_vks: HashSet<u16>,
    tx: Option<Sender<HotkeyEvent>>,
}

impl HookState {
    fn on_key_down(&mut self, vk: u16, modifiers: (bool, bool, bool, bool)) -> Option<HotkeyEvent> {
        if is_modifier_vk(vk) {
            return None;
        }
        // Suppress keyboard auto-repeat while the trigger key remains held down.
        if !self.held_vks.insert(vk) {
            return None;
        }
        let (ctrl, alt, shift, win) = modifiers;
        if let Some(setting) = self.recording.take() {
            if vk == 0x1B && !ctrl && !alt && !shift && !win {
                return None;
            }
            if let Some(name) = vk_to_name(vk) {
                let combo = format_combo(ctrl, alt, shift, win, &name);
                return Some(HotkeyEvent::Recorded { setting, combo });
            } else {
                self.recording = Some(setting);
                return None;
            }
        }
        let pressed = KeyCombo {
            ctrl,
            alt,
            shift,
            win,
            vk,
        };
        if self.clip.as_ref() == Some(&pressed) {
            Some(HotkeyEvent::Clip)
        } else if self.pause.as_ref() == Some(&pressed) {
            Some(HotkeyEvent::Pause)
        } else if self.screenshot.as_ref() == Some(&pressed) {
            Some(HotkeyEvent::Screenshot)
        } else if self.manual.as_ref() == Some(&pressed) {
            Some(HotkeyEvent::ManualRecording)
        } else {
            None
        }
    }

    fn on_key_up(&mut self, vk: u16) {
        self.held_vks.remove(&vk);
    }
}

static HOOK_STATE: Lazy<Mutex<HookState>> = Lazy::new(|| {
    Mutex::new(HookState {
        clip: None,
        pause: None,
        screenshot: None,
        manual: None,
        recording: None,
        held_vks: HashSet::new(),
        tx: None,
    })
});

/// Lowercase parts of a saved shortcut. The numpad plus key is saved as `num +`, so it is
/// renamed to `num plus` before splitting on the `+` that joins keys.
pub fn hotkey_parts(s: &str) -> Vec<String> {
    s.to_lowercase()
        .replace("num +", "num plus")
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned)
        .collect()
}

pub fn parse_hotkey(s: &str) -> Option<KeyCombo> {
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut win = false;
    let mut vk: Option<u16> = None;

    for part in hotkey_parts(s) {
        match part.as_str() {
            "ctrl" | "control" => ctrl = true,
            "alt" => alt = true,
            "shift" => shift = true,
            "win" | "windows" | "meta" | "cmd" => win = true,
            other => {
                vk = name_to_vk(other);
            }
        }
    }
    vk.map(|vk| KeyCombo {
        ctrl,
        alt,
        shift,
        win,
        vk,
    })
}

pub fn name_to_vk(name: &str) -> Option<u16> {
    let low = name.to_lowercase();
    if low.len() == 1 {
        let ch = low.chars().next().unwrap();
        if ch.is_ascii_alphabetic() {
            return Some(ch.to_ascii_uppercase() as u16);
        }
        if ch.is_ascii_digit() {
            return Some(ch as u16);
        }
    }
    if let Some(rest) = low.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u16>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + (n - 1));
            }
        }
    }
    match low.as_str() {
        "esc" | "escape" => Some(0x1B),
        "enter" | "return" => Some(0x0D),
        "space" => Some(0x20),
        "tab" => Some(0x09),
        "backspace" => Some(0x08),
        "delete" | "del" => Some(0x2E),
        "insert" | "ins" => Some(0x2D),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "page up" | "pgup" => Some(0x21),
        "pagedown" | "page down" | "pgdn" => Some(0x22),
        "up" => Some(0x26),
        "down" => Some(0x28),
        "left" => Some(0x25),
        "right" => Some(0x27),
        "pause" => Some(0x13),
        "print screen" | "printscreen" | "prtsc" => Some(0x2C),
        "scroll lock" | "scrolllock" => Some(0x91),
        "caps lock" | "capslock" => Some(0x14),
        "num lock" | "numlock" => Some(0x90),
        "-" | "minus" => Some(0xBD),
        "=" | "equal" | "plus" => Some(0xBB),
        "[" => Some(0xDB),
        "]" => Some(0xDD),
        "\\" => Some(0xDC),
        ";" => Some(0xBA),
        "'" => Some(0xDE),
        "," => Some(0xBC),
        "." => Some(0xBE),
        "/" => Some(0xBF),
        "`" => Some(0xC0),
        "num 0" | "numpad0" => Some(0x60),
        "num 1" | "numpad1" => Some(0x61),
        "num 2" | "numpad2" => Some(0x62),
        "num 3" | "numpad3" => Some(0x63),
        "num 4" | "numpad4" => Some(0x64),
        "num 5" | "numpad5" => Some(0x65),
        "num 6" | "numpad6" => Some(0x66),
        "num 7" | "numpad7" => Some(0x67),
        "num 8" | "numpad8" => Some(0x68),
        "num 9" | "numpad9" => Some(0x69),
        "num *" | "multiply" => Some(0x6A),
        "num +" | "num plus" | "add" => Some(0x6B),
        "num -" | "subtract" => Some(0x6D),
        "num ." | "decimal" => Some(0x6E),
        "num /" | "divide" => Some(0x6F),
        _ => None,
    }
}

pub fn vk_to_name(vk: u16) -> Option<String> {
    if (0x41..=0x5A).contains(&vk) {
        return Some(((vk as u8) as char).to_ascii_lowercase().to_string());
    }
    if (0x30..=0x39).contains(&vk) {
        return Some(((vk as u8) as char).to_string());
    }
    if (0x70..=0x87).contains(&vk) {
        return Some(format!("f{}", vk - 0x70 + 1));
    }
    let s = match vk {
        0x1B => "esc",
        0x0D => "enter",
        0x20 => "space",
        0x09 => "tab",
        0x08 => "backspace",
        0x2E => "delete",
        0x2D => "insert",
        0x24 => "home",
        0x23 => "end",
        0x21 => "page up",
        0x22 => "page down",
        0x26 => "up",
        0x28 => "down",
        0x25 => "left",
        0x27 => "right",
        0x13 => "pause",
        0x2C => "print screen",
        0xBD => "-",
        0xBB => "=",
        0xDB => "[",
        0xDD => "]",
        0xDC => "\\",
        0xBA => ";",
        0xDE => "'",
        0xBC => ",",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0x60..=0x69 => return Some(format!("num {}", vk - 0x60)),
        0x6A => "num *",
        0x6B => "num +",
        0x6D => "num -",
        0x6E => "num .",
        0x6F => "num /",
        _ => return None,
    };
    Some(s.to_string())
}

fn is_modifier_vk(vk: u16) -> bool {
    matches!(
        vk,
        x if x == VK_CONTROL.0
            || x == VK_LCONTROL.0
            || x == VK_RCONTROL.0
            || x == VK_SHIFT.0
            || x == VK_LSHIFT.0
            || x == VK_RSHIFT.0
            || x == VK_MENU.0
            || x == VK_LMENU.0
            || x == VK_RMENU.0
            || x == VK_LWIN.0
            || x == VK_RWIN.0
    )
}

fn key_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
}

pub fn current_modifiers() -> (bool, bool, bool, bool) {
    let ctrl = key_down(VK_CONTROL) || key_down(VK_LCONTROL) || key_down(VK_RCONTROL);
    let alt = key_down(VK_MENU) || key_down(VK_LMENU) || key_down(VK_RMENU);
    let shift = key_down(VK_SHIFT) || key_down(VK_LSHIFT) || key_down(VK_RSHIFT);
    let win = win_modifier_down();
    (ctrl, alt, shift, win)
}

pub fn win_modifier_down() -> bool {
    key_down(VK_LWIN) || key_down(VK_RWIN)
}

pub fn format_combo(ctrl: bool, alt: bool, shift: bool, win: bool, key: &str) -> String {
    let mut parts = Vec::new();
    if ctrl {
        parts.push("ctrl");
    }
    if alt {
        parts.push("alt");
    }
    if shift {
        parts.push("shift");
    }
    if win {
        parts.push("windows");
    }
    parts.push(key);
    parts.join("+")
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam.0 as u32;
        let info = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let vk = info.vkCode as u16;
        if msg == WM_KEYUP || msg == WM_SYSKEYUP {
            HOOK_STATE.lock().on_key_up(vk);
        } else if (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN) && !is_modifier_vk(vk) {
            let mods = current_modifiers();
            let mut st = HOOK_STATE.lock();
            // Windows calls the hook before updating async state. A released key means we missed key-up.
            if !key_down(VIRTUAL_KEY(vk)) {
                st.on_key_up(vk);
            }
            if let Some(ev) = st.on_key_down(vk, mods) {
                if let Some(tx) = &st.tx {
                    let _ = tx.send(ev);
                }
            }
        }
    }
    CallNextHookEx(Some(HHOOK::default()), code, wparam, lparam)
}

pub struct HotkeyManager {
    thread_id: Arc<Mutex<Option<u32>>>,
    stopped: Arc<AtomicBool>,
}

impl HotkeyManager {
    pub fn start(tx: Sender<HotkeyEvent>) -> Self {
        {
            let mut st = HOOK_STATE.lock();
            st.held_vks.clear();
            st.tx = Some(tx);
        }
        let thread_id = Arc::new(Mutex::new(None));
        let stopped = Arc::new(AtomicBool::new(false));
        let tid_clone = Arc::clone(&thread_id);
        let stop_clone = Arc::clone(&stopped);

        thread::Builder::new()
            .name("hotkey-hook".to_string())
            .spawn(move || unsafe {
                let tid = windows::Win32::System::Threading::GetCurrentThreadId();
                *tid_clone.lock() = Some(tid);
                let mut hhook =
                    match SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) {
                        Ok(h) => Some(h),
                        Err(_) => {
                            log::warn!("SetWindowsHookExW(WH_KEYBOARD_LL) failed");
                            None
                        }
                    };
                let mut msg = MSG::default();
                while !stop_clone.load(Ordering::Relaxed)
                    && GetMessageW(&mut msg, None, 0, 0).as_bool()
                {
                    if msg.message == WM_REINSTALL_HOOK {
                        if let Some(old) = hhook.take() {
                            let _ = UnhookWindowsHookEx(old);
                        }
                        HOOK_STATE.lock().held_vks.clear();
                        match SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) {
                            Ok(new_hook) => {
                                hhook = Some(new_hook);
                                log::info!("Reinstalled WH_KEYBOARD_LL global hotkey hook");
                            }
                            Err(_) => {
                                log::warn!("Failed to reinstall WH_KEYBOARD_LL global hotkey hook");
                            }
                        }
                        continue;
                    }
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                if let Some(h) = hhook.take() {
                    let _ = UnhookWindowsHookEx(h);
                }
            })
            .ok();

        Self { thread_id, stopped }
    }

    pub fn register(&self, clip_hk: &str, pause_hk: &str, screenshot_hk: &str, manual: &str) {
        let mut st = HOOK_STATE.lock();
        st.manual = parse_hotkey(manual);
        st.screenshot = parse_hotkey(screenshot_hk);
        st.clip = if clip_hk.is_empty() {
            None
        } else {
            parse_hotkey(clip_hk)
        };
        st.pause = if pause_hk.is_empty() {
            None
        } else {
            parse_hotkey(pause_hk)
        };
    }

    pub fn start_recording(&self, setting: &str) {
        let mut st = HOOK_STATE.lock();
        // Clear any stale held keys (e.g. missed WM_KEYUP across UAC / elevated windows)
        // so the user's next keypress is never silently ignored during recording.
        st.held_vks.clear();
        st.recording = Some(setting.to_string());
    }

    pub fn take_recording(&self, setting: &str) -> bool {
        let mut st = HOOK_STATE.lock();
        if st.recording.as_deref() == Some(setting) {
            st.recording = None;
            st.held_vks.clear();
            true
        } else {
            false
        }
    }

    pub fn cancel_recording(&self) {
        let mut st = HOOK_STATE.lock();
        st.recording = None;
        st.held_vks.clear();
    }

    pub fn is_recording(&self) -> Option<String> {
        HOOK_STATE.lock().recording.clone()
    }

    /// Reinstall the global `WH_KEYBOARD_LL` hook on its message-loop thread (e.g. after
    /// Windows silently unhooked it and in-window capture caught a shortcut).
    pub fn reinstall_hook(&self) {
        if self.stopped.load(Ordering::Relaxed) {
            return;
        }
        if let Some(tid) = *self.thread_id.lock() {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_REINSTALL_HOOK, WPARAM(0), LPARAM(0));
            }
        }
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        HOOK_STATE.lock().held_vks.clear();
        if let Some(tid) = self.thread_id.lock().take() {
            unsafe {
                let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_hotkey() {
        let c = parse_hotkey("shift+f7").unwrap();
        assert!(c.shift && !c.ctrl && !c.alt && !c.win);
        assert_eq!(c.vk, 0x76); // VK_F7

        let c2 = parse_hotkey("ctrl+alt+p").unwrap();
        assert!(c2.ctrl && c2.alt && !c2.shift);
        assert_eq!(c2.vk, b'P' as u16);
    }

    #[test]
    fn every_recordable_key_survives_being_saved() {
        for vk in 1..=0xFE {
            let Some(name) = vk_to_name(vk) else { continue };
            for ctrl in [false, true] {
                let combo = format_combo(ctrl, false, false, false, &name);
                let parsed = parse_hotkey(&combo).unwrap_or_else(|| panic!("{combo} was lost"));
                assert_eq!((parsed.vk, parsed.ctrl), (vk, ctrl), "{combo}");
            }
        }
    }

    #[test]
    fn test_hotkey_suppresses_auto_repeat_until_key_up() {
        let mut st = HookState {
            clip: parse_hotkey("ctrl+shift+f8"),
            pause: parse_hotkey("ctrl+alt+p"),
            screenshot: parse_hotkey("ctrl+shift+f7"),
            manual: parse_hotkey("ctrl+f9"),
            recording: None,
            held_vks: HashSet::new(),
            tx: None,
        };

        let shot_mods = (true, false, true, false);
        assert_eq!(
            st.on_key_down(0x76, shot_mods),
            Some(HotkeyEvent::Screenshot)
        );
        assert_eq!(st.on_key_down(0x76, shot_mods), None);
        st.on_key_up(0x76);
        let f8 = 0x77;
        let clip_mods = (true, false, true, false);
        assert_eq!(st.on_key_down(f8, clip_mods), Some(HotkeyEvent::Clip));
        // Repeated keydown events while held down must be suppressed
        assert_eq!(st.on_key_down(f8, clip_mods), None);
        assert_eq!(st.on_key_down(f8, clip_mods), None);
        // After key release, pressing again fires once
        st.on_key_up(f8);
        assert_eq!(st.on_key_down(f8, clip_mods), Some(HotkeyEvent::Clip));
        st.on_key_up(f8);

        let p = b'P' as u16;
        let pause_mods = (true, true, false, false);
        assert_eq!(st.on_key_down(p, pause_mods), Some(HotkeyEvent::Pause));
        assert_eq!(st.on_key_down(p, pause_mods), None);
        assert_eq!(st.on_key_down(p, pause_mods), None);
        st.on_key_up(p);
        assert_eq!(st.on_key_down(p, pause_mods), Some(HotkeyEvent::Pause));
    }

    #[test]
    fn test_escape_cancels_shortcut_recording() {
        let mut st = HookState {
            clip: parse_hotkey("ctrl+shift+f8"),
            pause: None,
            screenshot: None,
            manual: None,
            recording: Some("hotkey".to_string()),
            held_vks: HashSet::new(),
            tx: None,
        };

        // Plain Escape cancels recording instead of assigning Escape.
        assert_eq!(st.on_key_down(0x1B, (false, false, false, false)), None);
        assert!(st.recording.is_none());
        st.on_key_up(0x1B);

        // Recording another key still emits Recorded cleanly.
        st.recording = Some("hotkey".to_string());
        assert_eq!(
            st.on_key_down(0x78, (true, false, false, false)),
            Some(HotkeyEvent::Recorded {
                setting: "hotkey".to_string(),
                combo: "ctrl+f9".to_string(),
            })
        );
        assert!(st.recording.is_none());
    }

    #[test]
    fn test_start_recording_clears_stale_held_keys_and_take_recording_is_once() {
        let mgr = HotkeyManager {
            thread_id: Arc::new(Mutex::new(None)),
            stopped: Arc::new(AtomicBool::new(true)),
        };
        {
            let mut st = HOOK_STATE.lock();
            st.held_vks.insert(0x78); // F9 stuck from a missed key-up
        }
        mgr.start_recording("hotkey");
        assert!(HOOK_STATE.lock().held_vks.is_empty());
        assert!(mgr.take_recording("hotkey"));
        assert!(!mgr.take_recording("hotkey"));
    }
}
