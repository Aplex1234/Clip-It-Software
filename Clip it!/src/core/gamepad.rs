//! Controller and racing wheel buttons via Windows WinMM Joystick API (`joyGetPosEx`).
//! Keeps working while a game has focus; maps Xbox and PlayStation button labels.

use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, RecvTimeoutError, Sender};
use windows::core::PCWSTR;
use windows::Win32::Media::Multimedia::{
    joyGetDevCapsW, joyGetNumDevs, joyGetPosEx, JOYCAPSW, JOYCAPS_HASPOV, JOYINFOEX,
    JOY_RETURNBUTTONS, JOY_RETURNPOV,
};

#[link(name = "winmm")]
extern "system" {
    fn joyConfigChanged(dw_flags: u32) -> u32;
}
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
    KEY_QUERY_VALUE,
};

use super::config::PadButton;
use super::winutil::{from_wide_slice, to_wide};

const POLL_MS: u64 = 30;
const SCAN_SECS: u64 = 3;

#[derive(Debug, Clone)]
struct PadDevice {
    index: u32,
    id: String,
    name: String,
    has_pov: bool,
}

fn oem_name(device_id: &str) -> String {
    let subkey = format!(
        r"System\CurrentControlSet\Control\MediaProperties\PrivateProperties\Joystick\OEM\{}",
        device_id
    );
    let subkey_w = to_wide(&subkey);
    let val_w = to_wide("OEMName");

    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                root,
                PCWSTR(subkey_w.as_ptr()),
                Some(0),
                KEY_QUERY_VALUE,
                &mut hkey,
            )
            .is_err()
            {
                continue;
            }
            let mut buf = [0u16; 260];
            let mut bytes = (buf.len() * 2) as u32;
            let ok = RegQueryValueExW(
                hkey,
                PCWSTR(val_w.as_ptr()),
                None,
                None,
                Some(buf.as_mut_ptr() as *mut u8),
                Some(&mut bytes),
            );
            let _ = RegCloseKey(hkey);
            if ok.is_ok() {
                let s = from_wide_slice(&buf).trim().to_string();
                if !s.is_empty() {
                    return s;
                }
            }
        }
    }
    String::new()
}

pub fn tidy_name(name: &str) -> String {
    let low = name.to_lowercase();
    if low.contains("xbox") {
        if low.contains("one") {
            "Xbox One controller".to_string()
        } else if low.contains("360") {
            "Xbox 360 controller".to_string()
        } else {
            "Xbox controller".to_string()
        }
    } else {
        name.trim().to_string()
    }
}

fn vendor_id(device_id: &str) -> u16 {
    if device_id.len() >= 8 {
        u16::from_str_radix(&device_id[4..8], 16).unwrap_or(0)
    } else {
        0
    }
}

pub fn button_name(info: &PadButton) -> String {
    let b = info.button.as_str();
    if matches!(b, "up" | "right" | "down" | "left") {
        return format!("D-pad {}", b);
    }
    let mapped = match vendor_id(&info.id) {
        0x045E => match b {
            "1" => Some("A"),
            "2" => Some("B"),
            "3" => Some("X"),
            "4" => Some("Y"),
            "5" => Some("LB"),
            "6" => Some("RB"),
            "7" => Some("View"),
            "8" => Some("Menu"),
            "9" => Some("Left stick"),
            "10" => Some("Right stick"),
            _ => None,
        },
        0x054C => match b {
            "1" => Some("Square"),
            "2" => Some("Cross"),
            "3" => Some("Circle"),
            "4" => Some("Triangle"),
            "5" => Some("L1"),
            "6" => Some("R1"),
            "7" => Some("L2"),
            "8" => Some("R2"),
            "9" => Some("Create"),
            "10" => Some("Options"),
            "11" => Some("L3"),
            "12" => Some("R3"),
            "13" => Some("PS"),
            "14" => Some("Touchpad"),
            _ => None,
        },
        _ => None,
    };
    mapped
        .map(str::to_string)
        .unwrap_or_else(|| format!("Button {}", b))
}

pub fn label(info: &PadButton) -> String {
    let dev = if info.name.is_empty() {
        "controller"
    } else {
        info.name.as_str()
    };
    format!("{} on {}", button_name(info), dev)
}

pub fn same_button(a: &PadButton, b: &PadButton) -> bool {
    a.id == b.id && a.button == b.button && (b.name.is_empty() || a.name == b.name)
}

fn read_buttons(index: u32, has_pov: bool) -> Option<HashSet<String>> {
    let mut info = JOYINFOEX {
        dwSize: std::mem::size_of::<JOYINFOEX>() as u32,
        dwFlags: (JOY_RETURNBUTTONS | if has_pov { JOY_RETURNPOV } else { 0 }) as u32,
        ..Default::default()
    };
    let err = unsafe { joyGetPosEx(index, &mut info) };
    if err != 0 {
        return None;
    }
    let mut down = HashSet::new();
    for n in 0..32u32 {
        if (info.dwButtons & (1u32 << n)) != 0 {
            down.insert((n + 1).to_string());
        }
    }
    if has_pov {
        match info.dwPOV {
            0 => {
                down.insert("up".to_string());
            }
            9000 => {
                down.insert("right".to_string());
            }
            18000 => {
                down.insert("down".to_string());
            }
            27000 => {
                down.insert("left".to_string());
            }
            _ => {}
        }
    }
    Some(down)
}

fn slot_device_id(index: u32) -> Option<String> {
    let mut caps = JOYCAPSW::default();
    let err = unsafe {
        joyGetDevCapsW(
            index as usize,
            &mut caps,
            std::mem::size_of::<JOYCAPSW>() as u32,
        )
    };
    if err != 0 {
        return None;
    }
    let mid = caps.wMid;
    let pid = caps.wPid;
    Some(format!("VID_{:04X}&PID_{:04X}", mid, pid))
}

fn scan_devices() -> Vec<PadDevice> {
    unsafe {
        let _ = joyConfigChanged(0);
    }
    let num = unsafe { joyGetNumDevs() }.min(16);
    let mut found = Vec::new();
    for i in 0..num {
        if read_buttons(i, false).is_none() {
            continue;
        }
        let mut caps = JOYCAPSW::default();
        let err = unsafe {
            joyGetDevCapsW(
                i as usize,
                &mut caps,
                std::mem::size_of::<JOYCAPSW>() as u32,
            )
        };
        if err != 0 {
            continue;
        }
        let mid = caps.wMid;
        let pid = caps.wPid;
        let pname = caps.szPname;
        let dev_id = format!("VID_{:04X}&PID_{:04X}", mid, pid);
        let fallback_name = from_wide_slice(&pname);
        let oem = oem_name(&dev_id);
        let name = tidy_name(if oem.is_empty() { &fallback_name } else { &oem });
        let has_pov = (caps.wCaps & JOYCAPS_HASPOV) != 0;
        found.push(PadDevice {
            index: i,
            id: dev_id,
            name,
            has_pov,
        });
    }
    found
}

enum WatcherState {
    Unused,
    Started(Sender<bool>),
    Stopped,
}

pub struct GamepadWatcher {
    tx: Sender<PadButton>,
    state: Mutex<WatcherState>,
}

impl GamepadWatcher {
    pub fn start(tx: Sender<PadButton>) -> Self {
        Self {
            tx,
            state: Mutex::new(WatcherState::Unused),
        }
    }

    pub fn set_active(&self, on: bool) {
        let mut state = self.state.lock();
        if on && matches!(*state, WatcherState::Unused) {
            let (control, rx) = unbounded();
            let tx = self.tx.clone();
            if let Err(e) = std::thread::Builder::new()
                .name("gamepad-poll".into())
                .spawn(move || watch_buttons(tx, rx, scan_devices))
            {
                log::warn!("Couldn't start gamepad watcher: {e}");
                return;
            }
            *state = WatcherState::Started(control);
        }
        if let WatcherState::Started(control) = &*state {
            let _ = control.send(on);
        }
    }

    pub fn stop(&self) {
        // Dropping the sole control sender wakes both blocking and timed waits.
        *self.state.lock() = WatcherState::Stopped;
    }
}

fn watch_buttons(
    tx: Sender<PadButton>,
    control: Receiver<bool>,
    scan: impl Fn() -> Vec<PadDevice>,
) {
    while let Ok(on) = control.recv() {
        if !on {
            continue;
        }
        let mut last: HashMap<u32, HashSet<String>> = HashMap::new();
        let mut devices = scan();
        let mut last_scan = Instant::now();
        loop {
            if last_scan.elapsed() >= Duration::from_secs(SCAN_SECS) {
                let next = scan();
                last.retain(|idx, _| {
                    devices.iter().any(|old| {
                        old.index == *idx
                            && next
                                .iter()
                                .any(|d| d.index == *idx && d.id == old.id && d.name == old.name)
                    })
                });
                devices = next;
                last_scan = Instant::now();
            }
            for dev in &devices {
                let Some(down) = read_buttons(dev.index, dev.has_pov) else {
                    last.remove(&dev.index);
                    continue;
                };
                let prev = last.insert(dev.index, down.clone());
                if let Some(before) = prev {
                    let mut newly_pressed: Vec<&String> = down.difference(&before).collect();
                    if !newly_pressed.is_empty()
                        && slot_device_id(dev.index).as_deref() != Some(dev.id.as_str())
                    {
                        last.remove(&dev.index);
                        last_scan = Instant::now() - Duration::from_secs(SCAN_SECS);
                        continue;
                    }
                    newly_pressed.sort();
                    for b in newly_pressed {
                        let _ = tx.send(PadButton {
                            id: dev.id.clone(),
                            name: dev.name.clone(),
                            button: b.clone(),
                        });
                    }
                }
            }

            let wait = if devices.is_empty() {
                Duration::from_secs(SCAN_SECS)
            } else {
                Duration::from_millis(POLL_MS)
            };
            match control.recv_timeout(wait) {
                Ok(false) => break,
                Err(RecvTimeoutError::Disconnected) => return,
                Ok(true) | Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unmapped_watcher_starts_no_worker() {
        let (tx, _) = unbounded();
        let watcher = GamepadWatcher::start(tx);
        watcher.set_active(false);
        assert!(matches!(*watcher.state.lock(), WatcherState::Unused));
        watcher.stop();
        watcher.set_active(true);
        assert!(matches!(*watcher.state.lock(), WatcherState::Stopped));
    }

    #[test]
    fn mapping_wakes_an_idle_watcher_and_shutdown_interrupts_rescan() {
        let (tx, _) = unbounded();
        let (control, rx) = unbounded();
        let (scanned, scans) = unbounded();
        let (done, finished) = unbounded();
        let worker = std::thread::spawn(move || {
            watch_buttons(tx, rx, || {
                scanned.send(()).unwrap();
                Vec::new()
            });
            done.send(()).unwrap();
        });
        for _ in 0..2 {
            control.send(true).unwrap();
            scans.recv_timeout(Duration::from_secs(1)).unwrap();
            control.send(false).unwrap();
        }
        control.send(true).unwrap();
        scans.recv_timeout(Duration::from_secs(1)).unwrap();
        drop(control);
        finished.recv_timeout(Duration::from_secs(1)).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn test_button_labels() {
        let xb = PadButton {
            id: "VID_045E&PID_028E".into(),
            name: "Xbox 360 controller".into(),
            button: "3".into(),
        };
        assert_eq!(label(&xb), "X on Xbox 360 controller");

        let ps = PadButton {
            id: "VID_054C&PID_0CE6".into(),
            name: "DualSense".into(),
            button: "2".into(),
        };
        assert_eq!(label(&ps), "Cross on DualSense");

        let dpad = PadButton {
            id: "VID_045E&PID_028E".into(),
            name: "Xbox".into(),
            button: "up".into(),
        };
        assert_eq!(button_name(&dpad), "D-pad up");
    }
}
