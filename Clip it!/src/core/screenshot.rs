//! One-shot desktop capture using the video display and resolution with independent quality.
//!
//! Uses DXGI Desktop Duplication with GPU HDR tone-mapping first (matching the video recorder),
//! falling back to classic GDI BitBlt if GPU capture is unavailable, and tracks fallback usage.
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure, Context, Result};
use chrono::Local;
use image::{
    codecs::{jpeg::JpegEncoder, png::PngEncoder},
    imageops, ExtendedColorType, ImageEncoder, RgbImage,
};
use once_cell::sync::Lazy;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
    D3D11_BIND_RENDER_TARGET, D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT, DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput1, IDXGIOutput5,
    IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

use super::{
    config::{self, Settings},
    version,
    video_recorder::{compute_output_size, hdr, VideoRecorder},
    winutil,
};

const MAX_RECENT_FALLBACKS: usize = 20;
const GPU_ACQUIRE_TIMEOUT: Duration = Duration::from_millis(450);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CaptureMethod {
    GpuHdr,
    GpuSdr,
    GpuHdrWindows,
    GdiFallback,
}

impl CaptureMethod {
    pub(crate) fn as_key(self) -> &'static str {
        match self {
            Self::GpuHdr => "gpu_hdr",
            Self::GpuSdr => "gpu_sdr",
            Self::GpuHdrWindows => "gpu_hdr_windows",
            Self::GdiFallback => "gdi_fallback",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::GpuHdr => "GPU (HDR tone-mapped)",
            Self::GpuSdr => "GPU (SDR)",
            Self::GpuHdrWindows => "GPU (HDR via Windows)",
            Self::GdiFallback => "old GDI fallback",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct FallbackEvent {
    pub time: String,
    pub reason: String,
    pub monitor: String,
    pub hdr: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct CaptureStats {
    pub gpu_hdr: u64,
    pub gpu_sdr: u64,
    pub gpu_hdr_windows: u64,
    pub gdi_fallback: u64,
    pub last_method: String,
    pub last_capture_at: String,
    pub recent_fallbacks: Vec<FallbackEvent>,
}

impl CaptureStats {
    pub(crate) fn gpu_total(&self) -> u64 {
        self.gpu_hdr + self.gpu_sdr + self.gpu_hdr_windows
    }

    pub(crate) fn total(&self) -> u64 {
        self.gpu_total() + self.gdi_fallback
    }

    fn record(
        &mut self,
        method: CaptureMethod,
        time: String,
        monitor: String,
        hdr: bool,
        fallback_reason: Option<String>,
    ) {
        match method {
            CaptureMethod::GpuHdr => self.gpu_hdr += 1,
            CaptureMethod::GpuSdr => self.gpu_sdr += 1,
            CaptureMethod::GpuHdrWindows => self.gpu_hdr_windows += 1,
            CaptureMethod::GdiFallback => {
                self.gdi_fallback += 1;
                self.recent_fallbacks.push(FallbackEvent {
                    time: time.clone(),
                    reason: fallback_reason.unwrap_or_else(|| "Unknown GPU error".to_string()),
                    monitor,
                    hdr,
                });
                if self.recent_fallbacks.len() > MAX_RECENT_FALLBACKS {
                    let excess = self.recent_fallbacks.len() - MAX_RECENT_FALLBACKS;
                    self.recent_fallbacks.drain(0..excess);
                }
            }
        }
        self.last_method = method.as_key().to_string();
        self.last_capture_at = time;
    }

    pub(crate) fn format_diagnostics(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.total() == 0 {
            lines.push("  Capture method: no screenshots recorded yet (GPU HDR-safe active)".to_string());
            return lines;
        }
        let mut gpu_detail = format!("{} HDR, {} SDR", self.gpu_hdr, self.gpu_sdr);
        if self.gpu_hdr_windows > 0 {
            gpu_detail.push_str(&format!(", {} HDR-Windows", self.gpu_hdr_windows));
        }
        lines.push(format!(
            "  Capture method: {} GPU ({}) | {} old GDI fallback{}",
            self.gpu_total(),
            gpu_detail,
            self.gdi_fallback,
            if self.gdi_fallback == 1 { "" } else { "s" }
        ));
        if !self.last_method.is_empty() {
            lines.push(format!(
                "  Last capture: {} at {}",
                self.last_method, self.last_capture_at
            ));
        }
        if let Some(last) = self.recent_fallbacks.last() {
            lines.push(format!(
                "  Last GDI fallback: {} ({}, HDR={}): {}",
                last.time, last.monitor, last.hdr, last.reason
            ));
        }
        lines
    }
}

static STATS_CACHE: Lazy<Mutex<Option<CaptureStats>>> = Lazy::new(|| Mutex::new(None));

fn stats_path() -> PathBuf {
    version::data_dir().join("screenshot_capture_stats.json")
}

fn load_stats_from(path: &Path) -> CaptureStats {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_stats_to(path: &Path, stats: &CaptureStats) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(json) = serde_json::to_string_pretty(stats) else {
        return;
    };
    if let Some(parent) = path.parent() {
        if let Ok(mut tmp) = tempfile::NamedTempFile::new_in(parent) {
            use std::io::Write;
            if tmp.write_all(json.as_bytes()).is_ok()
                && tmp.flush().is_ok()
                && tmp.persist(path).is_ok()
            {
                return;
            }
        }
    }
    let _ = std::fs::write(path, json);
}

pub(crate) fn capture_stats() -> CaptureStats {
    let mut guard = STATS_CACHE.lock();
    if let Some(cached) = guard.as_ref() {
        return cached.clone();
    }
    let loaded = load_stats_from(&stats_path());
    *guard = Some(loaded.clone());
    loaded
}

pub(crate) fn reset_capture_stats() {
    let mut guard = STATS_CACHE.lock();
    *guard = Some(CaptureStats::default());
    let _ = std::fs::remove_file(stats_path());
}

fn record_capture(
    method: CaptureMethod,
    monitor: &str,
    hdr: bool,
    fallback_reason: Option<String>,
) -> CaptureStats {
    let path = stats_path();
    let time = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let mut guard = STATS_CACHE.lock();
    let stats = guard.get_or_insert_with(|| load_stats_from(&path));
    stats.record(method, time, monitor.to_string(), hdr, fallback_reason);
    let snap = stats.clone();
    save_stats_to(&path, &snap);
    snap
}

pub(crate) fn diagnostics_lines() -> Vec<String> {
    capture_stats().format_diagnostics()
}

pub(super) struct SavedScreenshot {
    pub path: PathBuf,
    pub clipboard_failed: bool,
}

/// Copies a file so it can be pasted into a chat or folder.
pub(crate) fn copy_file(path: &Path) -> Result<()> {
    let path = std::path::absolute(path)?;
    arboard::Clipboard::new()?.set().file_list(&[path])?;
    Ok(())
}

pub(crate) fn copy_image(image: &image::RgbaImage) -> Result<()> {
    let mut clipboard = arboard::Clipboard::new()?;
    clipboard.set_image(arboard::ImageData {
        width: image.width() as usize,
        height: image.height() as usize,
        bytes: std::borrow::Cow::Borrowed(image.as_raw()),
    })?;
    Ok(())
}

/// Called on a dedicated worker so DPI settings and PNG compression stay off the UI thread.
pub(super) fn save(settings: &Settings, video: Option<&VideoRecorder>) -> Result<SavedScreenshot> {
    unsafe {
        let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let displays = winutil::enumerate_monitors();
    let display = displays
        .iter()
        .find(|m| m.matches_capture(settings.video_monitor, &settings.video_display_id))
        .context("Selected monitor unavailable")?;
    let width = display.right - display.left;
    let height = display.bottom - display.top;
    let name = Local::now()
        .format("Screenshot %Y-%m-%d %H-%M-%S-%3f")
        .to_string();
    let monitor_label = display.display_label();
    let pixels = match capture_gpu_or_video(display.handle, width, height, video) {
        Ok((pixels, method, hdr_active, via_video)) => {
            log::info!(
                "Screenshot captured via {}{} ({width}x{height})",
                method.label(),
                if via_video { " [live recorder]" } else { "" }
            );
            record_capture(method, &monitor_label, hdr_active, None);
            pixels
        }
        Err((err, hdr_active)) => {
            let reason = format!("{err:#}");
            let pixels = capture_gdi(display.left, display.top, width, height)?;
            let stats = record_capture(
                CaptureMethod::GdiFallback,
                &monitor_label,
                hdr_active,
                Some(reason.clone()),
            );
            log::warn!(
                "Screenshot fell back to old GDI method ({reason}); total GDI fallbacks={}",
                stats.gdi_fallback
            );
            pixels
        }
    };
    write_image(
        &config::screenshots_folder(settings),
        &name,
        width as u32,
        height as u32,
        pixels,
        settings,
    )
}

fn capture_gpu_or_video(
    monitor_handle: isize,
    width: i32,
    height: i32,
    video: Option<&VideoRecorder>,
) -> std::result::Result<(Vec<u8>, CaptureMethod, bool, bool), (anyhow::Error, bool)> {
    let mut video_note: Option<String> = None;
    if let Some(video) = video {
        match video.snapshot_frame(monitor_handle, Duration::from_millis(250)) {
            Some(Ok(snap)) if snap.width == width as u32 && snap.height == height as u32 => {
                let method = if snap.hdr_tonemapped {
                    CaptureMethod::GpuHdr
                } else if snap.hdr_active {
                    CaptureMethod::GpuHdrWindows
                } else {
                    CaptureMethod::GpuSdr
                };
                return Ok((snap.pixels, method, snap.hdr_active, true));
            }
            Some(Ok(snap)) => {
                video_note = Some(format!(
                    "live recorder frame {}x{} != monitor {}x{}",
                    snap.width, snap.height, width, height
                ));
            }
            Some(Err(e)) => {
                video_note = Some(format!("live recorder snapshot unavailable: {e:#}"));
            }
            None => {}
        }
    }
    capture_gpu(monitor_handle, width, height)
        .map(|(pixels, method, hdr_active)| (pixels, method, hdr_active, false))
        .map_err(|(err, hdr_active)| {
            let err = match video_note {
                Some(note) => anyhow!("{err:#} ({note})"),
                None => err,
            };
            (err, hdr_active)
        })
}

struct FrameGuard<'a>(&'a IDXGIOutputDuplication);

impl Drop for FrameGuard<'_> {
    fn drop(&mut self) {
        unsafe {
            let _ = self.0.ReleaseFrame();
        }
    }
}

fn find_dxgi_output(monitor_handle: isize) -> Result<(IDXGIAdapter1, IDXGIOutput1, [u16; 32])> {
    let factory: IDXGIFactory1 =
        unsafe { CreateDXGIFactory1().context("CreateDXGIFactory1 failed")? };
    let mut adapter_idx = 0u32;
    while let Ok(adapter) = unsafe { factory.EnumAdapters1(adapter_idx) } {
        adapter_idx += 1;
        let mut out_idx = 0u32;
        while let Ok(output) = unsafe { adapter.EnumOutputs(out_idx) } {
            out_idx += 1;
            let Ok(desc) = (unsafe { output.GetDesc() }) else {
                continue;
            };
            if !desc.AttachedToDesktop.as_bool() {
                continue;
            }
            if desc.Monitor.0 as isize == monitor_handle {
                let output1: IDXGIOutput1 = output
                    .cast()
                    .context("DXGI output does not support IDXGIOutput1")?;
                return Ok((adapter, output1, desc.DeviceName));
            }
        }
    }
    bail!("Monitor not found on any active DXGI adapter")
}

struct ContextLock(Option<ID3D11Multithread>);

impl ContextLock {
    fn enter(context: &ID3D11DeviceContext) -> Self {
        let lock = context.cast::<ID3D11Multithread>().ok();
        if let Some(l) = &lock {
            unsafe {
                l.Enter();
            }
        }
        Self(lock)
    }
}

impl Drop for ContextLock {
    fn drop(&mut self) {
        if let Some(l) = &self.0 {
            unsafe {
                l.Leave();
            }
        }
    }
}

pub(crate) fn readback_bgra(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    source: &ID3D11Texture2D,
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
    };
    let mut staging = None;
    unsafe {
        device
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
            .context("Failed to create GPU staging texture")?;
    }
    let staging = staging.context("CreateTexture2D returned null staging texture")?;
    let _lock = ContextLock::enter(context);
    unsafe {
        context.CopyResource(&staging, source);
    }
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe {
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .context("Failed to map GPU staging texture")?;
    }
    let row_bytes = width as usize * 4;
    let pitch = mapped.RowPitch as usize;
    let copy_res = (|| -> Result<Vec<u8>> {
        ensure!(pitch >= row_bytes, "Unexpected GPU texture row pitch");
        let mut pixels = vec![0u8; row_bytes * height as usize];
        let src_base = mapped.pData.cast::<u8>();
        for y in 0..height as usize {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    src_base.add(y * pitch),
                    pixels.as_mut_ptr().add(y * row_bytes),
                    row_bytes,
                );
            }
        }
        Ok(pixels)
    })();
    unsafe {
        context.Unmap(&staging, 0);
    }
    copy_res
}

fn capture_gpu(
    monitor_handle: isize,
    width: i32,
    height: i32,
) -> std::result::Result<(Vec<u8>, CaptureMethod, bool), (anyhow::Error, bool)> {
    if width <= 0 || height <= 0 {
        return Err((anyhow!("Invalid display size"), false));
    }
    let (adapter, output1, device_name) =
        find_dxgi_output(monitor_handle).map_err(|e| (e, false))?;
    let hdr_active = hdr::is_on(&output1);

    let capture_res = (|| -> Result<(Vec<u8>, CaptureMethod)> {
        let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        let mut device_opt: Option<ID3D11Device> = None;
        let mut context_opt: Option<ID3D11DeviceContext> = None;
        unsafe {
            D3D11CreateDevice(
                &adapter,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&feature_levels),
                D3D11_SDK_VERSION,
                Some(&mut device_opt),
                None,
                Some(&mut context_opt),
            )
            .context("D3D11CreateDevice failed")?;
        }
        let device = device_opt.context("D3D11CreateDevice returned null device")?;
        let context = context_opt.context("D3D11CreateDevice returned null context")?;

        let duplication = unsafe {
            let mut dup = None;
            if hdr_active {
                match output1.cast::<IDXGIOutput5>().and_then(|out| {
                    out.DuplicateOutput1(&device, 0, &[DXGI_FORMAT_R16G16B16A16_FLOAT])
                }) {
                    Ok(d) => dup = Some(d),
                    Err(e) => {
                        log::warn!("HDR screenshot format unavailable, trying standard GPU format: {e}");
                    }
                }
            }
            match dup {
                Some(d) => d,
                None => output1
                    .cast::<IDXGIOutput5>()
                    .and_then(|out| {
                        out.DuplicateOutput1(&device, 0, &[DXGI_FORMAT_B8G8R8A8_UNORM])
                    })
                    .or_else(|_| output1.DuplicateOutput(&device))
                    .context("DXGI DuplicateOutput failed")?,
            }
        };

        let expected_w = width as u32;
        let expected_h = height as u32;
        let deadline = Instant::now() + GPU_ACQUIRE_TIMEOUT;

        loop {
            let remaining_ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 100) as u32;
            let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut resource: Option<IDXGIResource> = None;
            let hr = unsafe {
                duplication.AcquireNextFrame(remaining_ms, &mut frame_info, &mut resource)
            };
            match hr {
                Ok(()) => {
                    let _guard = FrameGuard(&duplication);
                    // Pointer-only wake before any desktop frame is ready; skip and wait.
                    if frame_info.LastPresentTime == 0
                        && frame_info.AccumulatedFrames == 0
                        && frame_info.LastMouseUpdateTime != 0
                        && Instant::now() < deadline
                    {
                        continue;
                    }
                    let Some(res) = resource else {
                        if Instant::now() < deadline {
                            continue;
                        }
                        bail!("DXGI AcquireNextFrame returned no frame resource");
                    };
                    let tex: ID3D11Texture2D = res.cast().context("DXGI resource cast failed")?;
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    unsafe { tex.GetDesc(&mut desc) };
                    ensure!(
                        desc.Width == expected_w && desc.Height == expected_h,
                        "DXGI frame size {}x{} did not match monitor {}x{}",
                        desc.Width,
                        desc.Height,
                        expected_w,
                        expected_h
                    );

                    let (pixels, method) = if desc.Format == DXGI_FORMAT_R16G16B16A16_FLOAT {
                        let rt_desc = D3D11_TEXTURE2D_DESC {
                            Width: expected_w,
                            Height: expected_h,
                            MipLevels: 1,
                            ArraySize: 1,
                            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            SampleDesc: DXGI_SAMPLE_DESC {
                                Count: 1,
                                Quality: 0,
                            },
                            Usage: D3D11_USAGE_DEFAULT,
                            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                            CPUAccessFlags: 0,
                            MiscFlags: 0,
                        };
                        let mut target = None;
                        unsafe {
                            device
                                .CreateTexture2D(&rt_desc, None, Some(&mut target))
                                .context("Failed to create HDR tone-map target")?;
                        }
                        let target = target.context("Null HDR tone-map target")?;
                        let mut tone_map = hdr::ToneMap::new(&device, &target)
                            .context("Failed to initialize HDR tone-map shader")?;
                        let white = tone_map.refresh_white(&device_name);
                        tone_map
                            .draw(&context, &tex, white)
                            .context("HDR tone-map draw failed")?;
                        let pixels =
                            readback_bgra(&device, &context, &target, expected_w, expected_h)?;
                        (pixels, CaptureMethod::GpuHdr)
                    } else if desc.Format == DXGI_FORMAT_B8G8R8A8_UNORM {
                        let pixels =
                            readback_bgra(&device, &context, &tex, expected_w, expected_h)?;
                        let method = if hdr_active {
                            CaptureMethod::GpuHdrWindows
                        } else {
                            CaptureMethod::GpuSdr
                        };
                        (pixels, method)
                    } else {
                        bail!("Unsupported DXGI screenshot format {:?}", desc.Format);
                    };
                    return Ok((pixels, method));
                }
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                    if Instant::now() >= deadline {
                        bail!(
                            "DXGI AcquireNextFrame timed out after {}ms",
                            GPU_ACQUIRE_TIMEOUT.as_millis()
                        );
                    }
                }
                Err(e) => return Err(e).context("DXGI AcquireNextFrame failed"),
            }
        }
    })();

    capture_res
        .map(|(pixels, method)| (pixels, method, hdr_active))
        .map_err(|e| (e, hdr_active))
}

fn capture_gdi(left: i32, top: i32, width: i32, height: i32) -> Result<Vec<u8>> {
    ensure!(width > 0 && height > 0, "Invalid display size");
    let mut pixels = vec![0u8; width as usize * height as usize * 4];
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let screen = GetDC(None);
        ensure!(!screen.is_invalid(), "Cannot access desktop");
        let memory = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, width, height);
        let result = (|| -> Result<()> {
            ensure!(
                !memory.is_invalid() && !bitmap.is_invalid(),
                "Cannot allocate bitmap"
            );
            let previous = SelectObject(memory, bitmap.into());
            ensure!(!previous.is_invalid(), "Cannot select bitmap");
            let copied = BitBlt(
                memory,
                0,
                0,
                width,
                height,
                Some(screen),
                left,
                top,
                SRCCOPY | CAPTUREBLT,
            );
            // GetDIBits requires the bitmap to be deselected first.
            let _ = SelectObject(memory, previous);
            copied.context("Desktop capture failed")?;
            let rows = GetDIBits(
                memory,
                bitmap,
                0,
                height as u32,
                Some(pixels.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            ensure!(rows == height, "Incomplete desktop capture");
            Ok(())
        })();
        let _ = DeleteDC(memory);
        let _ = DeleteObject(bitmap.into());
        ReleaseDC(None, screen);
        result?;
    }
    Ok(pixels)
}

// Repack only our own Low JPEGs. The quantized image data stays unchanged.
fn compact_jpeg(bytes: Vec<u8>) -> Vec<u8> {
    use libjpeg_turbo_rs::{read_coefficients, write_coefficients_optimized};
    match read_coefficients(&bytes).and_then(|c| write_coefficients_optimized(&c)) {
        Ok(smaller) if smaller.len() < bytes.len() => smaller,
        _ => bytes,
    }
}

fn write_image(
    folder: &Path,
    name: &str,
    width: u32,
    height: u32,
    mut pixels: Vec<u8>,
    settings: &Settings,
) -> Result<SavedScreenshot> {
    // Compact GDI's BGRX into RGB in place before resizing or encoding.
    for index in 0..pixels.len() / 4 {
        let src = index * 4;
        let dst = index * 3;
        let (b, g, r) = (pixels[src], pixels[src + 1], pixels[src + 2]);
        pixels[dst..dst + 3].copy_from_slice(&[r, g, b]);
    }
    pixels.truncate(pixels.len() / 4 * 3);
    let source = RgbImage::from_raw(width, height, pixels).context("Invalid bitmap size")?;
    let size = compute_output_size(width, height, &settings.video_resolution);
    let image = if size.1 < height {
        imageops::resize(&source, size.0, size.1, imageops::FilterType::Triangle)
    } else {
        source
    };
    store(folder, name, image, settings)
}

/// Save one video frame beside the other screenshots, at the video's own size.
pub(crate) fn save_frame(settings: &Settings, png: &[u8]) -> Result<PathBuf> {
    let image = image::load_from_memory_with_format(png, image::ImageFormat::Png)?.into_rgb8();
    let name = Local::now()
        .format("Screenshot %Y-%m-%d %H-%M-%S-%3f")
        .to_string();
    Ok(store(
        &config::screenshots_folder(settings),
        &name,
        image,
        settings,
    )?
    .path)
}

fn store(
    folder: &Path,
    name: &str,
    image: RgbImage,
    settings: &Settings,
) -> Result<SavedScreenshot> {
    // JPEG quality follows the screenshot preset. Max preserves every pixel.
    let jpeg_quality = match config::quality_preset(settings.screenshot_quality) {
        2 => Some(75),
        8 => Some(88),
        15 => Some(95),
        _ => None,
    };
    std::fs::create_dir_all(folder)?;
    let path = folder
        .join(name)
        .with_extension(if jpeg_quality.is_some() { "jpg" } else { "png" });
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    {
        use std::io::{BufWriter, Write};
        let mut writer = BufWriter::new(&mut temp);
        let (w, h) = image.dimensions();
        match jpeg_quality {
            Some(75) => {
                let mut bytes = Vec::new();
                JpegEncoder::new_with_quality(&mut bytes, 75).write_image(
                    &image,
                    w,
                    h,
                    ExtendedColorType::Rgb8,
                )?;
                writer.write_all(&compact_jpeg(bytes))?;
            }
            Some(q) => JpegEncoder::new_with_quality(&mut writer, q).write_image(
                &image,
                w,
                h,
                ExtendedColorType::Rgb8,
            )?,
            None => {
                PngEncoder::new(&mut writer).write_image(&image, w, h, ExtendedColorType::Rgb8)?
            }
        }
        writer.flush()?;
    }
    temp.persist_noclobber(&path)?;
    // Clipboard contention must never turn a successful disk save into a failure.
    let clipboard_failed = settings.screenshot_clipboard
        && copy_image(&image::DynamicImage::ImageRgb8(image).into_rgba8()).is_err();
    Ok(SavedScreenshot {
        path,
        clipboard_failed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn low_repacking_preserves_decoded_pixels() {
        for (w, h, noise) in [(1, 1, false), (641, 359, false), (641, 359, true)] {
            let mut seed = 42u32;
            let img = RgbImage::from_fn(w, h, |x, y| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                if noise {
                    image::Rgb([(seed >> 24) as u8, (seed >> 16) as u8, (seed >> 8) as u8])
                } else {
                    image::Rgb([
                        (x / 5) as u8,
                        (y / 3) as u8,
                        if x % 120 < 5 { 230 } else { 20 },
                    ])
                }
            });
            let mut old = Vec::new();
            JpegEncoder::new_with_quality(&mut old, 75)
                .write_image(&img, w, h, ExtendedColorType::Rgb8)
                .unwrap();
            let packed = compact_jpeg(old.clone());
            eprintln!("{w}x{h} noise={noise}: {} -> {}", old.len(), packed.len());
            assert!(packed.len() <= old.len());
            if w > 1 && !noise {
                assert!(packed.len() < old.len());
            }
            assert!(
                image::load_from_memory(&old).unwrap().as_bytes()
                    == image::load_from_memory(&packed).unwrap().as_bytes()
            );
        }
    }

    #[test]
    fn saved_frame_keeps_the_video_size() {
        let dir = tempfile::tempdir().unwrap();
        let settings = Settings {
            screenshot_quality: 25,
            video_resolution: "720p".into(),
            audio_clips_folder: dir.path().to_string_lossy().into_owned(),
            ..Settings::default()
        };
        let mut png = std::io::Cursor::new(Vec::new());
        let frame = RgbImage::from_pixel(64, 1440, image::Rgb([9, 80, 200]));
        frame.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let path = save_frame(&settings, png.get_ref()).unwrap();
        assert!(path.starts_with(dir.path().join("Screenshots")));
        assert!(image::open(path).unwrap().into_rgb8() == frame);
        assert!(save_frame(&settings, b"not a picture").is_err());
    }

    #[test]
    fn screenshot_max_preserves_pixels_and_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Screenshots");
        let settings = Settings {
            screenshot_quality: 25,
            ..Settings::default()
        };
        let save = || {
            write_image(
                &folder,
                "test",
                1,
                2,
                vec![0, 0, 255, 0, 255, 0, 0, 20],
                &settings,
            )
        };
        let saved = save().unwrap();
        assert!(!saved.clipboard_failed);
        let path = saved.path;
        assert!(save().is_err());
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);
        assert_eq!(path.extension().unwrap(), "png");
        let png = image::open(&path).unwrap().to_rgba8();
        assert_eq!(png.dimensions(), (1, 2));
        assert_eq!(png.as_raw(), &[255, 0, 0, 255, 0, 0, 255, 255]);
    }

    #[test]
    fn screenshot_uses_shared_resolution_and_independent_quality() {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = Vec::new();
        for (preset, resolution, expected) in [
            (2, "720p", (72, 720)),
            (8, "720p", (72, 720)),
            (15, "720p", (72, 720)),
            (8, "1080p", (108, 1080)),
            (8, "native", (120, 1200)),
        ] {
            let settings = Settings {
                screenshot_quality: preset,
                video_resolution: resolution.into(),
                ..Settings::default()
            };
            let pixels: Vec<u8> = (0..120 * 1200 * 4).map(|i| (i * 53) as u8).collect();
            let path = write_image(
                dir.path(),
                &format!("{preset}-{resolution}"),
                120,
                1200,
                pixels,
                &settings,
            )
            .unwrap();
            let path = path.path;
            assert_eq!(path.extension().unwrap(), "jpg");
            assert_eq!(image::image_dimensions(&path).unwrap(), expected);
            bytes.push(path.metadata().unwrap().len());
        }
        assert!(bytes[0] < bytes[1] && bytes[1] < bytes[2]);
    }

    #[test]
    fn screenshot_respects_all_resolution_presets_without_upscaling() {
        let dir = tempfile::tempdir().unwrap();
        let tall_pixels = vec![64u8; 120 * 2400 * 4];
        for (resolution, expected) in [
            ("360p", (18, 360)),
            ("480p", (24, 480)),
            ("720p", (36, 720)),
            ("1080p", (54, 1080)),
            ("1440p", (72, 1440)),
            ("2160p", (108, 2160)),
            ("native", (120, 2400)),
        ] {
            let settings = Settings {
                screenshot_quality: 8,
                video_resolution: resolution.into(),
                ..Settings::default()
            };
            let saved = write_image(
                dir.path(),
                &format!("tall-{resolution}"),
                120,
                2400,
                tall_pixels.clone(),
                &settings,
            )
            .unwrap();
            assert_eq!(image::image_dimensions(&saved.path).unwrap(), expected);
        }

        let small_pixels = vec![64u8; 120 * 1080 * 4];
        for resolution in ["1440p", "2160p", "native"] {
            let settings = Settings {
                screenshot_quality: 8,
                video_resolution: resolution.into(),
                ..Settings::default()
            };
            let saved = write_image(
                dir.path(),
                &format!("small-{resolution}"),
                120,
                1080,
                small_pixels.clone(),
                &settings,
            )
            .unwrap();
            assert_eq!(image::image_dimensions(&saved.path).unwrap(), (120, 1080));
        }
    }

    #[test]
    fn capture_stats_persist_and_cap_recent_fallbacks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("screenshot_capture_stats.json");
        let mut stats = CaptureStats::default();
        assert_eq!(stats.total(), 0);
        assert!(stats.format_diagnostics()[0].contains("no screenshots recorded yet"));

        stats.record(
            CaptureMethod::GpuHdr,
            "2026-12-31 20:00:00".into(),
            "Main display".into(),
            true,
            None,
        );
        stats.record(
            CaptureMethod::GpuSdr,
            "2026-12-31 20:00:05".into(),
            "Main display".into(),
            false,
            None,
        );
        for i in 0..25 {
            stats.record(
                CaptureMethod::GdiFallback,
                format!("2026-12-31 20:01:{i:02}"),
                "Main display".into(),
                true,
                Some(format!("reason-{i}")),
            );
        }
        save_stats_to(&path, &stats);
        let reloaded = load_stats_from(&path);
        assert_eq!(reloaded, stats);
        assert_eq!(reloaded.gpu_hdr, 1);
        assert_eq!(reloaded.gpu_sdr, 1);
        assert_eq!(reloaded.gpu_total(), 2);
        assert_eq!(reloaded.gdi_fallback, 25);
        assert_eq!(reloaded.recent_fallbacks.len(), MAX_RECENT_FALLBACKS);
        assert_eq!(reloaded.recent_fallbacks[0].reason, "reason-5");
        assert_eq!(reloaded.recent_fallbacks.last().unwrap().reason, "reason-24");

        let diag = reloaded.format_diagnostics().join("\n");
        assert!(diag.contains("2 GPU (1 HDR, 1 SDR) | 25 old GDI fallbacks"));
        assert!(diag.contains("reason-24"));
    }

    #[test]
    #[ignore = "requires a Windows display"]
    fn live_gpu_screenshot_captures_real_pixels_even_with_second_duplication() {
        unsafe {
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let displays = winutil::enumerate_monitors();
        let display = displays
            .iter()
            .find(|m| m.primary)
            .or_else(|| displays.first())
            .expect("No display found");
        let w = display.right - display.left;
        let h = display.bottom - display.top;

        // Test 1: standalone one-shot GPU screenshot
        let t0 = Instant::now();
        let (pixels, method, hdr_active) =
            capture_gpu(display.handle, w, h).expect("Standalone GPU screenshot failed");
        let elapsed = t0.elapsed();
        let non_zero = pixels.chunks_exact(4).filter(|p| p[0] != 0 || p[1] != 0 || p[2] != 0).count();
        eprintln!(
            "Standalone GPU capture: {}x{}, method={:?}, hdr={}, elapsed={:?}, non_zero_px={}/{}",
            w,
            h,
            method,
            hdr_active,
            elapsed,
            non_zero,
            (w as usize) * (h as usize)
        );
        assert_eq!(pixels.len(), (w as usize) * (h as usize) * 4);
        assert!(non_zero > 0, "Captured frame was completely black!");

        // Test 2: live screenshot while VideoRecorder is actively capturing the same monitor
        let settings = Settings {
            clip_mode: "video".into(),
            video_monitor: display.index,
            video_display_id: if display.primary {
                String::new()
            } else {
                display.display_id()
            },
            ..Settings::default()
        };
        let video = VideoRecorder::new(Instant::now(), &settings);
        video.sync(true, &settings);
        let wait_start = Instant::now();
        while !video.status().active && wait_start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            video.status().active,
            "VideoRecorder did not become active: {:?}",
            video.status().error
        );
        // Give the capture loop a moment to grab its first frame.
        std::thread::sleep(Duration::from_millis(120));

        let t1 = Instant::now();
        let (pixels2, method2, _, via_video) =
            capture_gpu_or_video(display.handle, w, h, Some(&video))
                .expect("Live recorder GPU screenshot failed");
        let elapsed2 = t1.elapsed();
        video.stop();

        let non_zero2 = pixels2
            .chunks_exact(4)
            .filter(|p| p[0] != 0 || p[1] != 0 || p[2] != 0)
            .count();
        eprintln!(
            "Live recorder GPU capture: method={:?}, via_video={}, elapsed={:?}, non_zero_px={}",
            method2, via_video, elapsed2, non_zero2
        );
        assert!(via_video, "Expected snapshot to come from live VideoRecorder");
        assert_eq!(pixels2.len(), (w as usize) * (h as usize) * 4);
        assert!(non_zero2 > 0, "Live recorder captured frame was completely black!");
    }
}
