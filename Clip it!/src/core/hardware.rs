//! On-demand only. Match displays by HMONITOR and drivers by adapter LUID.
use super::winutil::{enumerate_monitors, from_wide_slice, read_registry_dword, to_wide};
use windows::core::{Interface, PCWSTR};
use windows::Win32::{
    Graphics::{Dxgi::*, Gdi::HMONITOR},
    System::{Registry::*, SystemInformation::*},
    UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
};

fn string(key: &str, field: &str) -> String {
    let mut buf = [0u16; 512];
    let mut size = std::mem::size_of_val(&buf) as u32;
    unsafe {
        if RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(to_wide(key).as_ptr()),
            PCWSTR(to_wide(field).as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
        .is_ok()
        {
            return from_wide_slice(&buf).trim().to_string();
        }
    }
    "unknown".into()
}

fn driver_versions() -> Vec<(u64, u64)> {
    let mut entries = Vec::new();
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            windows::core::w!("SOFTWARE\\Microsoft\\DirectX"),
            Some(0),
            KEY_READ,
            &mut key,
        )
        .is_err()
        {
            return entries;
        }
        for i in 0..256 {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(
                key,
                i,
                Some(windows::core::PWSTR(name.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
            .is_err()
            {
                break;
            }
            let read = |field: &str| {
                let mut value = 0u64;
                let mut size = 8;
                RegGetValueW(
                    key,
                    PCWSTR(name.as_ptr()),
                    PCWSTR(to_wide(field).as_ptr()),
                    RRF_RT_REG_QWORD,
                    None,
                    Some((&mut value as *mut u64).cast()),
                    Some(&mut size),
                )
                .is_ok()
                .then_some(value)
            };
            if let (Some(id), Some(ver)) = (read("AdapterLuid"), read("DriverVersion")) {
                entries.push((id, ver));
            }
        }
        let _ = RegCloseKey(key);
    }
    entries
}

fn version(v: u64) -> String {
    format!(
        "{}.{}.{}.{}",
        v >> 48,
        (v >> 32) as u16,
        (v >> 16) as u16,
        v as u16
    )
}

pub fn report(lines: &mut Vec<String>) {
    let os = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build = string(os, "CurrentBuildNumber");
    let revision = read_registry_dword(HKEY_LOCAL_MACHINE, os, "UBR")
        .map(|v| v.to_string())
        .unwrap_or_else(|| "?".into());
    let mut product = string(os, "ProductName");
    if build.parse::<u32>().unwrap_or_default() >= 22000 {
        product = product.replace("Windows 10 ", "Windows 11 ");
    }
    lines.push(format!(
        "System: {product} {}, build {build}.{revision}, {}",
        string(os, "DisplayVersion"),
        std::env::consts::ARCH
    ));
    lines.push(format!(
        "CPU: {}",
        string(
            r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
            "ProcessorNameString"
        )
    ));
    let mut displays = Vec::new();
    let mut adapters = 0;
    unsafe {
        let mut mem = MEMORYSTATUSEX {
            dwLength: std::mem::size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        if GlobalMemoryStatusEx(&mut mem).is_ok() {
            lines.push(format!(
                "Physical RAM: {:.1} GiB total, {:.1} GiB available",
                mem.ullTotalPhys as f64 / 1073741824.,
                mem.ullAvailPhys as f64 / 1073741824.
            ));
        }
        let drivers = driver_versions();
        if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
            while let Ok(adapter) = factory.EnumAdapters1(adapters) {
                adapters += 1;
                let Ok(desc) = adapter.GetDesc1() else {
                    continue;
                };
                if desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                    lines.push(format!(
                        "Software adapter: {}",
                        from_wide_slice(&desc.Description)
                    ));
                    continue;
                }
                let id =
                    ((desc.AdapterLuid.HighPart as u64) << 32) | desc.AdapterLuid.LowPart as u64;
                let driver = drivers
                    .iter()
                    .find(|(k, _)| *k == id)
                    .map(|(_, v)| version(*v))
                    .unwrap_or_else(|| "unknown".into());
                lines.push(format!(
                    "GPU {adapters}: {}, driver {driver}, dedicated memory {} MiB",
                    from_wide_slice(&desc.Description),
                    desc.DedicatedVideoMemory >> 20
                ));
                let mut i = 0;
                while let Ok(output) = adapter.EnumOutputs(i) {
                    i += 1;
                    if let Ok(d) = output.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1()) {
                        let hdr = match d.ColorSpace {
                            Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 => "on",
                            Common::DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709 => "off",
                            _ => "unknown",
                        };
                        displays.push((
                            d.Monitor.0 as isize,
                            format!("GPU {adapters}, HDR={hdr}, {} bits/color", d.BitsPerColor),
                        ));
                    }
                }
            }
        }
    }
    if adapters == 0 {
        lines.push("GPU: unavailable".into());
    }
    for m in enumerate_monitors() {
        if m.handle == 0 {
            lines.push("Displays: unavailable".into());
            continue;
        }
        let (mut x, mut y) = (0, 0);
        let scale = if unsafe {
            GetDpiForMonitor(HMONITOR(m.handle as _), MDT_EFFECTIVE_DPI, &mut x, &mut y)
        }
        .is_ok()
        {
            format!("{}%", (x * 100 + 48) / 96)
        } else {
            "unknown".into()
        };
        let extra = displays
            .iter()
            .find(|(h, _)| *h == m.handle)
            .map(|(_, s)| s.as_str())
            .unwrap_or("GPU/HDR unknown");
        lines.push(format!(
            "Display {}{}: {}x{} @ {} Hz, scale {scale}, {extra}",
            m.index,
            if m.primary { " (primary)" } else { "" },
            m.right - m.left,
            m.bottom - m.top,
            m.refresh_hz
        ));
    }
}

#[test]
fn inspect_hardware_report() {
    assert_eq!(version(9007199255733218), "32.0.15.9186");
    let mut lines = Vec::new();
    report(&mut lines);
    println!("{}", lines.join("\n"));
    assert!(lines.iter().any(|l| l.starts_with("Display")));
}
