use super::*;

#[derive(Debug, Clone)]
pub struct MonitorRect {
    pub handle: isize,
    pub index: usize,
    pub primary: bool,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub work_left: i32,
    pub work_top: i32,
    pub work_right: i32,
    pub work_bottom: i32,
    pub refresh_hz: u32,
}

/// Current refresh rate of a display (`\\.\DISPLAY1`, null-terminated). 60 when unknown.
pub fn display_refresh_hz(device: &[u16]) -> u32 {
    if !device.contains(&0) {
        return 60;
    }
    let mut mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: `device` is verified null-terminated above and `mode.dmSize` matches `DEVMODEW`.
    let ok =
        unsafe { EnumDisplaySettingsW(PCWSTR(device.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) };
    // 0 and 1 mean "hardware default".
    if ok.as_bool() && mode.dmDisplayFrequency > 1 {
        mode.dmDisplayFrequency
    } else {
        60
    }
}

impl MonitorRect {
    pub fn display_id(&self) -> String {
        if self.handle == 0 {
            return String::new();
        }
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        let mut device = DISPLAY_DEVICEW {
            cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        // SAFETY: `info.monitorInfo.cbSize` and `device.cb` are set to their exact struct sizes,
        // and `szDevice` is a fixed null-terminated UTF-16 buffer populated by `GetMonitorInfoW`.
        unsafe {
            if !GetMonitorInfoW(HMONITOR(self.handle as _), &mut info.monitorInfo).as_bool() {
                return String::new();
            }
            // EDD_GET_DEVICE_INTERFACE_NAME returns a device path, not a desktop slot.
            if EnumDisplayDevicesW(PCWSTR(info.szDevice.as_ptr()), 0, &mut device, 1).as_bool()
                && device.DeviceID[0] != 0
            {
                return from_wide_slice(&device.DeviceID);
            }
        }
        from_wide_slice(&info.szDevice)
    }

    /// Display 1 is always Windows' main display and follows it. An `id` pins one physical display.
    pub fn matches_capture(&self, index: usize, id: &str) -> bool {
        self.handle != 0
            && if id.is_empty() {
                self.index == index
            } else {
                self.display_id() == id
            }
    }

    pub fn display_label(&self) -> String {
        if self.primary {
            format!("{} · Main", self.index)
        } else {
            format!("{}", self.index)
        }
    }
}

/// All connected displays sorted primary-first, then by x, then y (matching `sorted_screens()`).
pub fn enumerate_monitors() -> Vec<MonitorRect> {
    unsafe extern "system" fn proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let out = &mut *(lparam.0 as *mut Vec<MonitorRect>);
        let mut ex = MONITORINFOEXW::default();
        ex.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut ex as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            let mi = ex.monitorInfo;
            out.push(MonitorRect {
                handle: hmon.0 as isize,
                index: 0,
                primary: (mi.dwFlags & 1) != 0, // MONITORINFOF_PRIMARY
                left: mi.rcMonitor.left,
                top: mi.rcMonitor.top,
                right: mi.rcMonitor.right,
                bottom: mi.rcMonitor.bottom,
                work_left: mi.rcWork.left,
                work_top: mi.rcWork.top,
                work_right: mi.rcWork.right,
                work_bottom: mi.rcWork.bottom,
                refresh_hz: display_refresh_hz(&ex.szDevice),
            });
        }
        BOOL(1)
    }

    // SAFETY: `lparam` carries a valid `&mut Vec<MonitorRect>` for the synchronous duration of
    // `EnumDisplayMonitors`, and `ex.monitorInfo.cbSize` is initialized to `size_of::<MONITORINFOEXW>()`.
    let mut list = Vec::<MonitorRect>::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(proc), LPARAM(&mut list as *mut _ as isize));
    }
    list.sort_by_key(|m| (!m.primary, m.left, m.top));
    for (i, m) in list.iter_mut().enumerate() {
        m.index = i + 1;
    }
    if list.is_empty() {
        list.push(MonitorRect {
            handle: 0,
            index: 1,
            primary: true,
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
            work_left: 0,
            work_top: 0,
            work_right: 1920,
            work_bottom: 1040,
            refresh_hz: 60,
        });
    }
    list
}

/// Handle of the current main display, without enumerating the others.
pub fn main_monitor() -> isize {
    // SAFETY: `MonitorFromPoint` is a stateless Win32 query with no pointer arguments.
    unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) }.0 as isize
}

/// Refresh rate of the 1-based display `index` from `enumerate_monitors`, 60 when unknown.
#[cfg(test)]
pub fn monitor_refresh_hz(index: usize) -> u32 {
    enumerate_monitors()
        .get(index.saturating_sub(1))
        .map_or(60, |m| m.refresh_hz)
}
